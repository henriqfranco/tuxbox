//! Finds newer versions of TuxBox on GitHub and puts them in the place of this one.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::{
    engine::{data_dir, download},
    job::Monitor,
};

const NEWEST: &str = "https://api.github.com/repos/henriqfranco/tuxbox/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Package>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Package {
    name: String,
    size: u64,
    /// Such as “sha256:c190…”.
    digest: String,
    browser_download_url: String,
}

/// A version that is newer than this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    package: Package,
}

/// Asks GitHub for a newer version.
pub fn check() -> Result<Option<Update>> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
    let answer = agent.get(NEWEST).call().and_then(|mut answer| answer.body_mut().read_to_string());
    let release = serde_json::from_str(&answer.context("Couldn’t ask GitHub for the newest version")?)?;
    newer(release, env!("CARGO_PKG_VERSION"), &package_ending()?)
}

fn newer(release: Release, current: &str, ending: &str) -> Result<Option<Update>> {
    // Anything that isn't a plain version, such as “0.3.0-beta”, counts as older than all others.
    let numbers =
        |version: &str| version.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<u32>>>();
    let version = release.tag_name.trim_start_matches('v').to_owned();
    if numbers(&version) <= numbers(current) {
        return Ok(None);
    }
    let package = release.assets.into_iter().find(|package| package.name.ends_with(ending));
    let package = package.with_context(|| format!("TuxBox {version} has no download for this system"))?;
    Ok(Some(Update { version, package }))
}

/// How the name of the download ends that suits this copy.
fn package_ending() -> Result<String> {
    let kind = match () {
        () if cfg!(target_os = "linux") => ".tar.gz",
        () if has_installer(&program()?) => "-setup.exe",
        () => ".zip",
    };
    Ok(format!("-{}-{}{kind}", env::consts::OS, env::consts::ARCH))
}

/// Whether the Windows installer put this copy here, rather than someone who unpacked it.
fn has_installer(program: &Path) -> bool {
    program.with_file_name("uninstall.exe").is_file()
}

/// Where this program is.
fn program() -> Result<PathBuf> {
    let program = env::current_exe()?;
    // Linux adds this once another version was installed over the running one.
    let path = program.to_str().and_then(|path| path.strip_suffix(" (deleted)"));
    Ok(path.map(PathBuf::from).unwrap_or(program))
}

/// Where a download waits until it is installed.
fn folder() -> PathBuf {
    data_dir().join("update")
}

impl Update {
    pub fn megabytes(&self) -> u64 {
        self.package.size.div_ceil(1_000_000)
    }

    /// Downloads the new version. [`install`] does the rest.
    pub fn download(&self, monitor: &Monitor) -> Result<()> {
        clean_up();
        fs::create_dir_all(folder())?;
        let Package { size, digest, browser_download_url: url, .. } = &self.package;
        let sha256 = digest.strip_prefix("sha256:").context("GitHub didn’t say how to check the download")?;
        download(&format!("TuxBox {}", self.version), url, *size, sha256, &folder().join(DOWNLOAD), monitor)?;
        unpack(monitor)
    }
}

/// What the download is called here. The Windows installer knows this name, asks nothing then and starts TuxBox again.
const DOWNLOAD: &str = if cfg!(windows) { "TuxBox-update.exe" } else { "TuxBox.tar.gz" };

#[cfg(target_os = "linux")]
fn unpack(monitor: &Monitor) -> Result<()> {
    let mut tar = crate::engine::command("tar");
    monitor.exec(tar.arg("-xzf").arg(folder().join(DOWNLOAD)).arg("-C").arg(folder())).map(drop)
}

#[cfg(windows)]
fn unpack(_: &Monitor) -> Result<()> {
    if has_installer(&program()?) {
        return Ok(());
    }
    let archive = fs::File::open(folder().join(DOWNLOAD))?;
    Ok(zip::ZipArchive::new(archive)?.extract(folder())?)
}

/// Puts the downloaded version in the place of this one. Returns what to start as soon as this one has quit.
#[cfg(target_os = "linux")]
pub fn install() -> Result<PathBuf> {
    let (program, new) = (program()?, folder().join("TuxBox"));
    let installed = dirs::home_dir().and_then(|home| home.join(".local/bin/tuxbox").canonicalize().ok());
    if installed.as_ref() == Some(&program) {
        // Also renews the icon and the menu entry.
        Monitor::default().exec(crate::engine::command("sh").arg(new.join("install.sh")))?;
    } else {
        replace(&new.join("tuxbox"), &program)?;
    }
    Ok(program)
}

/// Puts the downloaded version in the place of this one. Returns what to start as soon as this one has quit.
#[cfg(windows)]
pub fn install() -> Result<PathBuf> {
    let program = program()?;
    if has_installer(&program) {
        // It can't replace a program that runs.
        return Ok(folder().join(DOWNLOAD));
    }
    replace(&folder().join("TuxBox").join("tuxbox.exe"), &program)?;
    Ok(program)
}

/// Puts `new` in the place of `program`, which is running.
// shortcut: leaves the files next to the program as they are, replace those too when a version changes them
fn replace(new: &Path, program: &Path) -> Result<()> {
    let old = program.with_extension(OLD);
    let next = program.with_extension("part");
    let swap = || {
        // Copying can fail halfway, so it doesn't touch the program yet.
        fs::copy(new, &next)?;
        // Windows can rename a program that runs, but not write over it.
        fs::rename(program, &old)?;
        fs::rename(&next, program).inspect_err(|_| drop(fs::rename(&old, program)))
    };
    swap().with_context(|| format!("Couldn’t replace {}", program.display()))
}

const OLD: &str = "before-update";

/// Removes what an update left behind. On Windows, that only works after the old version has quit.
pub fn clean_up() {
    fs::remove_dir_all(folder()).ok();
    if let Ok(program) = program() {
        fs::remove_file(program.with_extension(OLD)).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_newer_versions() {
        let found = |tag: &str, current: &str| {
            let answer = format!(
                r#"{{"tag_name": "{tag}", "name": "TuxBox", "assets": [
                    {{"name": "TuxBox-9-windows-x86_64.zip", "size": 1, "digest": "sha256:1", "browser_download_url": "a"}},
                    {{"name": "TuxBox-9-linux-x86_64.tar.gz", "size": 37967002, "digest": "sha256:2", "browser_download_url": "b"}}
                ]}}"#
            );
            newer(serde_json::from_str(&answer).unwrap(), current, "-linux-x86_64.tar.gz").unwrap()
        };
        let update = found("v0.10.0", "0.9.1").unwrap();
        assert_eq!((update.version.as_str(), update.megabytes()), ("0.10.0", 38));
        assert_eq!(update.package.browser_download_url, "b");
        assert!(found("v1.0.0", "0.9.1").is_some());
        for old in ["v0.9.1", "v0.9.0", "v0.9.2-beta", "nightly", ""] {
            assert_eq!(found(old, "0.9.1"), None, "{old}");
        }
        let release = Release { tag_name: "v2.0.0".into(), assets: Vec::new() };
        assert!(newer(release, "1.0.0", ".zip").is_err());
    }

    #[test]
    fn replaces_a_program_or_leaves_it_alone() {
        let folder = tempfile::tempdir().unwrap();
        let [new, program] = ["new", "tuxbox"].map(|name| folder.path().join(name));
        fs::write(&program, "old").unwrap();
        assert!(replace(&new, &program).is_err());
        assert_eq!(fs::read_to_string(&program).unwrap(), "old");
        fs::write(&new, "new").unwrap();
        replace(&new, &program).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), "new");
    }
}
