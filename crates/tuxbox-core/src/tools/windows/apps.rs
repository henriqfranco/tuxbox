//! Installed apps and how to remove them: programs with an uninstaller and apps from the Store.

use std::{
    collections::HashSet,
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use windows::{
    ApplicationModel::PackageSignatureKind,
    Management::Deployment::PackageManager,
    Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        },
        UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW},
    },
    core::HSTRING,
};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use super::system_program;
use crate::{engine::command, job::Monitor, tools::apps::simple};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Its place in the registry, and the command that removes it.
    Program { for_everyone: bool, key: String, command: String },
    /// The full name of its package.
    Store(String),
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Program { for_everyone: true, .. } => "For everyone",
            Self::Program { .. } => "Only for you",
            Self::Store(_) => "Microsoft Store",
        }
    }
}

#[derive(Clone, Debug)]
pub struct App {
    pub id: String,
    pub name: String,
    /// Who made it.
    pub comment: String,
    pub source: Source,
    /// The picture, or the program that has it and which one it is.
    icon: String,
    folder: PathBuf,
}

const ICON: i32 = 64;

/// Saves a picture out of a program as a PNG file.
fn save_icon(program: &Path, index: i32, target: &Path) -> Result<()> {
    let mut name = [0; 260];
    let text = HSTRING::from(program);
    ensure!(text.len() < name.len(), "The path is too long");
    name[..text.len()].copy_from_slice(&text);
    let mut icons = [HICON::default()];
    let mut pixels = vec![0u8; (ICON * ICON * 4) as usize];
    // SAFETY: the buffer has room for every pixel, and everything that Windows created is released.
    unsafe {
        let count = PrivateExtractIconsW(&name, index, ICON, ICON, Some(&mut icons), None, 0);
        ensure!(count == 1 && !icons[0].is_invalid(), "There is no icon");
        let mut info = ICONINFO::default();
        GetIconInfo(icons[0], &mut info)?;
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ICON,
                // Negative for rows from top to bottom.
                biHeight: -ICON,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let screen = GetDC(None);
        let buffer = Some(pixels.as_mut_ptr().cast());
        GetDIBits(screen, info.hbmColor, 0, ICON as u32, buffer, &mut header, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        let _ = (DeleteObject(info.hbmColor.into()), DeleteObject(info.hbmMask.into()));
        DestroyIcon(icons[0])?;
    }
    // Very old icons have no transparency.
    let is_opaque = pixels.chunks(4).all(|pixel| pixel[3] == 0);
    for pixel in pixels.chunks_mut(4) {
        pixel.swap(0, 2);
        if is_opaque {
            pixel[3] = 255;
        }
    }
    let image = RgbaImage::from_raw(ICON as u32, ICON as u32, pixels).context("the size is right")?;
    fs::create_dir_all(target.parent().context("the file is in a folder")?)?;
    Ok(image.save(target)?)
}

impl App {
    /// The picture for this app. Those inside programs are saved as a file first.
    pub fn icon_file(&self) -> Option<PathBuf> {
        let (path, index) = match self.icon.rsplit_once(',') {
            Some((path, index)) if index.trim().parse::<i32>().is_ok() => (path, index.trim().parse().ok()?),
            _ => (self.icon.as_str(), 0),
        };
        let path = PathBuf::from(super::expand(path.trim().trim_matches('"')));
        if self.icon.is_empty() || !path.is_file() {
            return None;
        }
        if crate::job::extension(&path) == "png" {
            return Some(path);
        }
        let mut hasher = DefaultHasher::new();
        (&path, index, path.metadata().and_then(|meta| meta.modified()).ok()).hash(&mut hasher);
        let target = env::temp_dir().join(format!("tuxbox-icons/{:016x}.png", hasher.finish()));
        (target.is_file() || save_icon(&path, index, &target).is_ok()).then_some(target)
    }
}

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

fn programs(root: &Key, for_everyone: bool, place: &str) -> Vec<App> {
    let Ok(folder) = root.open(place) else { return Vec::new() };
    let ids = folder.keys().into_iter().flatten();
    ids.filter_map(|id| {
        let entry = folder.open(&id).ok()?;
        let get = |name: &str| entry.get_string(name).unwrap_or_default().trim().to_owned();
        let is_part = entry.get_u32("SystemComponent") == Ok(1)
            || !get("ParentKeyName").is_empty()
            || get("ReleaseType").contains("Update")
            || get("ReleaseType") == "Hotfix";
        let quiet = get("QuietUninstallString");
        let command = if entry.get_u32("WindowsInstaller") == Ok(1) {
            format!("msiexec.exe /x {id} /passive /norestart")
        } else if quiet.is_empty() {
            get("UninstallString")
        } else {
            quiet
        };
        if is_part || get("DisplayName").is_empty() || command.is_empty() {
            return None;
        }
        Some(App {
            name: get("DisplayName"),
            comment: get("Publisher"),
            icon: get("DisplayIcon"),
            folder: get("InstallLocation").trim_matches('"').into(),
            source: Source::Program { for_everyone, key: format!(r"{place}\{id}"), command },
            id,
        })
    })
    .collect()
}

fn store_apps() -> windows::core::Result<Vec<App>> {
    // An empty name stands for whoever runs this.
    let packages = PackageManager::new()?.FindPackagesByUserSecurityId(&HSTRING::new())?;
    let app = |package: windows::ApplicationModel::Package| {
        let is_part = package.IsFramework()?
            || package.IsResourcePackage()?
            || package.SignatureKind()? == PackageSignatureKind::System;
        let id = package.Id()?;
        let name = package.DisplayName()?.to_string();
        windows::core::Result::Ok((!is_part && !name.is_empty()).then_some(App {
            id: id.FamilyName()?.to_string(),
            name,
            comment: package.PublisherDisplayName()?.to_string(),
            icon: package.Logo().and_then(|logo| logo.RawUri()).unwrap_or_default().to_string(),
            source: Source::Store(id.FullName()?.to_string()),
            folder: PathBuf::new(),
        }))
    };
    Ok(packages.into_iter().filter_map(|package| app(package).ok().flatten()).collect())
}

pub fn list() -> Vec<App> {
    let mut apps = programs(LOCAL_MACHINE, true, UNINSTALL);
    apps.extend(programs(LOCAL_MACHINE, true, UNINSTALL_32));
    apps.extend(programs(CURRENT_USER, false, UNINSTALL));
    apps.extend(store_apps().unwrap_or_default());
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name && a.source.label() == b.source.label());
    apps
}

/// Names that many apps share, or that belong to Windows.
pub const SHARED: &[&str] = &[
    "adobe",
    "amd",
    "apps",
    "assembly",
    "cache",
    "comms",
    "common",
    "config",
    "connecteddevicesplatform",
    "crashdumps",
    "d3dscache",
    "data",
    "default",
    "diagnostics",
    "elevateddiagnostics",
    "google",
    "identities",
    "intel",
    "isolatedstorage",
    "java",
    "microsoft",
    "microsofthelp",
    "node",
    "nvidia",
    "nvidiacorporation",
    "packagecache",
    "packages",
    "peerdistrepub",
    "placeholdertilelogofolder",
    "programs",
    "publishers",
    "python",
    "setup",
    "squirreltemp",
    "temp",
    "tiledatalayer",
    "toastnotificationmanagercompat",
    "update",
    "virtualstore",
    "windows",
];

/// Folder names that belong to the app and to nothing else. `maker/app` is a folder inside another one.
pub fn folder_names(app: &App) -> HashSet<String> {
    // “Mozilla Firefox (x64 en-US)” and “7-Zip 26.06” without the version.
    let is_version = |word: &&str| {
        word.starts_with('(') || word.contains('.') && word.starts_with(|c: char| c.is_ascii_digit())
    };
    let words: Vec<_> = app.name.split_whitespace().take_while(|word| !is_version(word)).collect();
    let maker = app.comment.split([' ', ',']).next().unwrap_or_default();
    let full = simple(&words.concat());
    let short = match words.split_first() {
        Some((first, rest)) if !rest.is_empty() && simple(first) == simple(maker) => simple(&rest.concat()),
        _ => full.clone(),
    };
    let folder = app.folder.file_name().unwrap_or_default().to_string_lossy();
    let own = [full, short.clone(), simple(&folder)];
    let own = own.into_iter().filter(|name| name.len() > 2 && !SHARED.contains(&name.as_str()));
    let nested =
        [format!("{}/{short}", simple(maker))].into_iter().filter(|name| name.len() > short.len() + 1);
    own.chain(nested.filter(|_| !short.is_empty())).collect()
}

/// Where apps keep things, and whether names there start with a dot.
pub fn places(home: &Path) -> Vec<(PathBuf, bool)> {
    let places =
        [("AppData/Roaming", false), ("AppData/Local", false), ("AppData/LocalLow", false), ("", true)];
    places.map(|(place, dot)| (home.join(place), dot)).into()
}

/// Names of everything that is installed, also without an uninstaller.
pub fn installed_names() -> HashSet<String> {
    let apps = list();
    let mut known: HashSet<String> = apps.iter().flat_map(folder_names).collect();
    // A folder is often named after the maker.
    known.extend(apps.iter().map(|app| simple(app.comment.split([' ', ',']).next().unwrap_or_default())));
    let places = ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"].map(env::var_os).into_iter().flatten();
    let own = dirs::data_local_dir().map(|dir| dir.join("Programs"));
    for place in places.map(PathBuf::from).chain(own) {
        let folders = fs::read_dir(place).into_iter().flatten().flatten();
        known.extend(folders.map(|folder| simple(&folder.file_name().to_string_lossy())));
    }
    known
}

/// Uninstallers here only remove their own app.
pub fn also_removed(_: &App) -> Result<Vec<String>> {
    Ok(Vec::new())
}

/// Uninstalls the app, but leaves its settings.
pub fn remove(app: &App, monitor: &Monitor) -> Result<()> {
    match &app.source {
        Source::Store(name) => {
            let result = PackageManager::new()?.RemovePackageAsync(&HSTRING::from(name))?.join()?;
            let error = result.ErrorText()?;
            ensure!(error.is_empty(), "{error}");
        }
        Source::Program { for_everyone, key, command: uninstaller } => {
            let root = if *for_everyone { LOCAL_MACHINE } else { CURRENT_USER };
            let mut shell = command(system_program("cmd.exe"));
            // The shell can start programs that ask for permission. The command is a line of text already.
            shell.raw_arg(format!("/d /s /c \"start \"\" /wait {uninstaller}\""));
            let result = monitor.exec(&mut shell);
            if monitor.is_cancelled() {
                bail!(crate::job::Cancelled);
            }
            // Most uninstallers go on in a copy of themselves, so their entry tells when they are done.
            let started = Instant::now();
            while root.open(key).is_ok() {
                monitor.check()?;
                if started.elapsed() > Duration::from_secs(3) {
                    result.as_ref().map_err(|error| anyhow::anyhow!("The uninstaller stopped. {error}"))?;
                    monitor.message("Finish in the window of the uninstaller");
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::apps::find_in;

    #[test]
    fn leftovers_only_match_whole_names() {
        let app = App {
            id: "x".into(),
            name: "Example Paint 2.1 (x64)".into(),
            comment: "Example Inc.".into(),
            icon: String::new(),
            source: Source::Store(String::new()),
            folder: r"C:\Program Files\Paint Box\".into(),
        };
        let home = tempfile::tempdir().unwrap();
        let folders = [
            "AppData/Local/Example/Paint",
            "AppData/Local/Other/Paint",
            "AppData/Local/PaintBox",
            "AppData/Roaming/paint",
            "AppData/Roaming/paintings",
            ".examplepaint",
            "Documents/paint",
        ];
        for folder in folders {
            fs::create_dir_all(home.path().join(folder)).unwrap();
        }
        let found = find_in(home.path(), &folder_names(&app));
        let mut names: Vec<_> = found
            .iter()
            .map(|path| path.strip_prefix(home.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        names.sort();
        let expected = [
            ".examplepaint",
            "AppData/Local/Example/Paint",
            "AppData/Local/PaintBox",
            "AppData/Roaming/paint",
        ];
        assert_eq!(names, expected);
    }

    #[test]
    fn removes_a_program_with_its_own_uninstaller() {
        let id = format!("tuxbox-test-{}", std::process::id());
        let key = format!(r"{UNINSTALL}\{id}");
        let entry = CURRENT_USER.create(&key).unwrap();
        entry.set_string("DisplayName", "TuxBox test").unwrap();
        entry.set_string("DisplayIcon", system_program("notepad.exe").to_str().unwrap()).unwrap();
        entry.set_string("UninstallString", format!(r#"reg.exe delete "HKCU\{key}" /f"#)).unwrap();
        let find = || list().into_iter().find(|app| app.id == id);
        let app = find().unwrap();
        let icon = image::open(app.icon_file().unwrap()).unwrap().into_rgba8();
        assert!(icon.pixels().any(|pixel| pixel.0[3] > 0));
        remove(&app, &Monitor::default()).unwrap();
        assert!(find().is_none());
    }
}
