//! Installed apps and how to remove them: packages, snaps, Flatpaks and shortcuts of your own.

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

use crate::{
    engine::{command, which},
    job::{Monitor, stem},
    tools::{apps::simple, output},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A package of the distribution.
    Package(String),
    Snap(String),
    Flatpak(String),
    /// Something in the home folder, such as an AppImage.
    Local,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Package(_) => "Package",
            Self::Snap(_) => "Snap",
            Self::Flatpak(_) => "Flatpak",
            Self::Local => "In your home folder",
        }
    }
}

#[derive(Clone, Debug)]
pub struct App {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub icon: String,
    pub source: Source,
    desktop_file: PathBuf,
    program: String,
}

impl App {
    /// The picture for this app, from the usual places of the icon theme specification.
    pub fn icon_file(&self) -> Option<PathBuf> {
        if self.icon.starts_with('/') {
            return Some(PathBuf::from(&self.icon)).filter(|path| path.is_file());
        }
        let data = [
            dirs::data_dir().unwrap_or_default(),
            dirs::data_dir().unwrap_or_default().join("flatpak/exports/share"),
            "/var/lib/flatpak/exports/share".into(),
            "/usr/local/share".into(),
            "/usr/share".into(),
        ];
        let sizes = ["128x128", "256x256", "512x512", "scalable", "96x96", "64x64", "48x48", "32x32"];
        let in_theme = data.iter().flat_map(|data| {
            sizes.iter().flat_map(move |size| {
                let kind = if *size == "scalable" { "svg" } else { "png" };
                ["hicolor", "Yaru", "Adwaita", "breeze"]
                    .map(|theme| data.join(format!("icons/{theme}/{size}/apps/{}.{kind}", self.icon)))
            })
        });
        let loose =
            ["png", "svg"].map(|kind| PathBuf::from(format!("/usr/share/pixmaps/{}.{kind}", self.icon)));
        in_theme.chain(loose).find(|path| path.is_file())
    }
}

/// The `[Desktop Entry]` part of a .desktop file.
pub fn desktop_entry(text: &str) -> HashMap<&str, &str> {
    let lines = text.lines().map(str::trim).skip_while(|line| *line != "[Desktop Entry]").skip(1);
    lines
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect()
}

/// The program an `Exec` line starts, without wrappers such as `env A=B`.
pub fn program(exec: &str) -> String {
    let mut words = exec
        .split_whitespace()
        .filter(|word| *word != "env" && *word != "/usr/bin/env" && !word.contains('='));
    match exec.strip_prefix('"').and_then(|rest| rest.split_once('"')) {
        Some((quoted, _)) => quoted.to_owned(),
        None => words.next().unwrap_or_default().to_owned(),
    }
}

/// Which package each file belongs to.
pub fn owners(paths: &[PathBuf]) -> HashMap<PathBuf, String> {
    if paths.is_empty() {
        return HashMap::new();
    }
    // These fail when a single file has no owner, but still answer for the others.
    let ask = |program: &str, args: &[&str]| {
        let result = command(program).args(args).args(paths).env("LC_ALL", "C").output();
        String::from_utf8_lossy(&result.map(|output| output.stdout).unwrap_or_default()).into_owned()
    };
    if which("dpkg-query").is_some() {
        let text = ask("dpkg-query", &["-S"]);
        let entry = |line: &str| {
            let (package, path) = line.split_once(": ")?;
            Some((PathBuf::from(path), package.split([',', ':']).next()?.to_owned()))
        };
        text.lines().filter_map(entry).collect()
    } else if which("rpm").is_some() {
        let text = ask("rpm", &["-qf", "--qf", "%{NAME}\n"]);
        // One line for each file, in order.
        paths
            .iter()
            .cloned()
            .zip(text.lines().map(str::to_owned))
            .filter(|(_, package)| !package.contains(' '))
            .collect()
    } else {
        // “/usr/x is owned by package 1.0-1”
        let text = ask("pacman", &["-Qo"]);
        let entry = |line: &str| {
            let (path, package) = line.split_once(" is owned by ")?;
            Some((PathBuf::from(path), package.split(' ').next()?.to_owned()))
        };
        text.lines().filter_map(entry).collect()
    }
}

pub fn list() -> Vec<App> {
    let data = env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let mut folders: Vec<PathBuf> = dirs::data_dir().into_iter().collect();
    folders.extend(env::split_paths(&data));
    folders.extend(["/var/lib/snapd/desktop", "/var/lib/flatpak/exports/share"].map(PathBuf::from));
    folders.extend(dirs::data_dir().map(|dir| dir.join("flatpak/exports/share")));
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for file in folders
        .iter()
        .flat_map(|folder| fs::read_dir(folder.join("applications")).into_iter().flatten().flatten())
    {
        let path = file.path();
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let entry = desktop_entry(&text);
        let get = |key: &str| entry.get(key).copied().unwrap_or_default().to_owned();
        if path.extension().is_none_or(|extension| extension != "desktop")
            || get("Type") != "Application"
            || get("NoDisplay") == "true"
            || get("Hidden") == "true"
            || !seen.insert(file.file_name())
        {
            continue;
        }
        let source = if !get("X-Flatpak").is_empty() {
            Source::Flatpak(get("X-Flatpak"))
        } else if !get("X-SnapInstanceName").is_empty() {
            Source::Snap(get("X-SnapInstanceName"))
        } else if path.starts_with("/var/lib/snapd") {
            Source::Snap(stem(&path).split('_').next().unwrap_or_default().to_owned())
        } else if dirs::home_dir().is_some_and(|home| path.starts_with(home)) {
            Source::Local
        } else {
            Source::Package(String::new())
        };
        apps.push(App {
            id: stem(&path),
            name: get("Name"),
            comment: get("Comment"),
            icon: get("Icon"),
            source,
            program: program(&get("Exec")),
            desktop_file: path,
        });
    }
    let files: Vec<_> = apps
        .iter()
        .filter(|app| matches!(app.source, Source::Package(_)))
        .map(|app| app.desktop_file.clone())
        .collect();
    let owners = owners(&files);
    for app in &mut apps {
        if let Source::Package(package) = &mut app.source {
            *package = owners.get(&app.desktop_file).cloned().unwrap_or_default();
        }
    }
    // Without an owner there is nothing to uninstall it with.
    apps.retain(|app| app.source != Source::Package(String::new()));
    apps.sort_by_key(|app| app.name.to_lowercase());
    // Some apps install a second entry under another file name.
    apps.dedup_by(|a, b| a.name == b.name && a.source == b.source);
    apps
}

/// Launchers and runtimes that many apps share.
pub const SHARED: &[&str] = &[
    "flatpak",
    "snap",
    "python",
    "python3",
    "java",
    "bash",
    "electron",
    "wine",
    "perl",
    "node",
    "gnome",
    "applications",
    "config",
    "cache",
    "default",
];

/// Folder names that belong to the app and to nothing else.
pub fn folder_names(app: &App) -> HashSet<String> {
    let program = Path::new(&app.program).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let package = match &app.source {
        Source::Package(name) | Source::Snap(name) | Source::Flatpak(name) => name.as_str(),
        Source::Local => "",
    };
    // “org.gnome.Maps” keeps its settings in “maps” or under its full name.
    let last =
        if app.id.matches('.').count() >= 2 { app.id.rsplit('.').next().unwrap_or_default() } else { "" };
    [app.id.as_str(), last, &program, package, package.trim_end_matches("-stable"), &app.name]
        .into_iter()
        .map(simple)
        .filter(|name| name.len() > 2 && !SHARED.contains(&name.as_str()))
        .collect()
}

/// Where apps keep things, and whether names there start with a dot.
pub fn places(home: &Path) -> Vec<(PathBuf, bool)> {
    let places = [
        (".config", false),
        (".cache", false),
        (".local/share", false),
        (".local/state", false),
        (".var/app", false),
        ("snap", false),
        ("", true),
    ];
    places.map(|(place, dot)| (home.join(place), dot)).into()
}

/// Names of everything that is installed, also without a window.
pub fn installed_names() -> HashSet<String> {
    let mut known: HashSet<String> = list().iter().flat_map(folder_names).collect();
    for (program, args) in [
        ("dpkg-query", &["-W", "-f=${Package}\n"][..]),
        ("rpm", &["-qa", "--qf", "%{NAME}\n"]),
        ("pacman", &["-Qq"]),
        ("snap", &["list"]),
        ("flatpak", &["list", "--columns=application"]),
    ] {
        let text =
            if which(program).is_some() { output(program, args).unwrap_or_default() } else { String::new() };
        known.extend(text.lines().filter_map(|line| line.split_whitespace().next()).map(simple));
    }
    known
}

/// Removing any of these can leave a computer without a desktop or network.
fn is_vital(package: &str) -> bool {
    package.ends_with("-desktop")
        || package.ends_with("-desktop-minimal")
        || [
            "gnome-shell",
            "gdm3",
            "gdm",
            "sddm",
            "plasma-workspace",
            "systemd",
            "network-manager",
            "NetworkManager",
            "sudo",
            "bash",
            "apt",
            "dnf",
            "pacman",
            "snapd",
            "nautilus",
            "libc6",
            "glibc",
            "ubuntu-session",
        ]
        .contains(&package)
}

/// Everything the package manager would remove along with the app.
pub fn also_removed(app: &App) -> Result<Vec<String>> {
    let Source::Package(package) = &app.source else { return Ok(Vec::new()) };
    if which("apt-get").is_none() {
        return Ok(Vec::new());
    }
    let plan = output("apt-get", &["-s", "remove", package])?;
    let names =
        plan.lines().filter_map(|line| line.strip_prefix("Remv ")).filter_map(|line| line.split(' ').next());
    Ok(names.filter(|name| name != package).map(str::to_owned).collect())
}

/// Uninstalls the app, but leaves its settings.
pub fn remove(app: &App, monitor: &Monitor) -> Result<()> {
    let run = |program: &str, args: &[&str]| monitor.exec(command(program).args(args)).map(drop);
    match &app.source {
        Source::Package(package) => {
            let vital = also_removed(app)?.into_iter().chain([package.clone()]).find(|name| is_vital(name));
            if let Some(vital) = vital {
                bail!("This would also remove {vital}, which your desktop needs. Nothing was changed");
            }
            if which("apt-get").is_some() {
                run("pkexec", &["apt-get", "purge", "-y", package])?;
            } else if which("dnf").is_some() {
                // Unlike dnf, rpm and pacman refuse if other programs need this one.
                run("pkexec", &["rpm", "--erase", package])?;
            } else {
                run("pkexec", &["pacman", "-R", "--noconfirm", package])?;
            }
        }
        Source::Snap(name) => run("snap", &["remove", name])?,
        Source::Flatpak(id) => run("flatpak", &["uninstall", "-y", "--noninteractive", id])?,
        Source::Local => {
            let program = Path::new(&app.program);
            let is_own = dirs::home_dir().is_some_and(|home| program.starts_with(home)) && program.is_file();
            trash::delete_all([app.desktop_file.as_path()].into_iter().chain(is_own.then_some(program)))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::apps::find_in;

    fn app() -> App {
        App {
            id: "org.example.Paint".into(),
            name: "Paint Box".into(),
            comment: String::new(),
            icon: String::new(),
            source: Source::Package("paint-stable".into()),
            desktop_file: PathBuf::new(),
            program: "/usr/bin/python3".into(),
        }
    }

    #[test]
    fn leftovers_only_match_whole_names() {
        let home = tempfile::tempdir().unwrap();
        let folders = [
            ".config/Paint",
            ".config/paintings",
            ".config/python3",
            ".cache/org.example.Paint",
            ".local/share/paint-box",
            ".paint",
            "Paint",
            "Documents/paint",
        ];
        for folder in folders {
            fs::create_dir_all(home.path().join(folder)).unwrap();
        }
        let found = find_in(home.path(), &folder_names(&app()));
        let names: Vec<_> =
            found.iter().map(|path| path.strip_prefix(home.path()).unwrap().to_str().unwrap()).collect();
        assert_eq!(names, [".cache/org.example.Paint", ".config/Paint", ".local/share/paint-box", ".paint"]);
    }

    #[test]
    fn reads_desktop_files() {
        let entry = desktop_entry(
            "# x\n[Desktop Entry]\nName=A\nExec = env X=1 /opt/a b\n[Desktop Action new]\nName=B\n",
        );
        assert_eq!((entry["Name"], program(entry["Exec"]).as_str()), ("A", "/opt/a"));
        assert_eq!(program("\"/opt/My App/run\" %U"), "/opt/My App/run");
    }

    #[test]
    fn keeps_the_desktop() {
        assert!(is_vital("ubuntu-desktop") && is_vital("gnome-shell") && !is_vital("gimp"));
    }
}
