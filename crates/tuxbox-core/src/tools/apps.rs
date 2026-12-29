//! What installed apps leave behind, and removing both.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::Result;

pub use super::platform::apps::*;
use super::storage;
use crate::{engine::which, job::Monitor};

pub fn simple(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leftover {
    pub path: PathBuf,
    pub size: u64,
}

pub fn find_in(home: &Path, names: &HashSet<String>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for (folder, dot) in places(home) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let trimmed = name.trim_end_matches(".conf").trim_end_matches(".desktop");
            if name.starts_with('.') != dot {
                continue;
            }
            let own = simple(trimmed);
            if names.contains(&own) {
                found.push(entry.path());
            } else if names.iter().any(|name| name.split_once('/').is_some_and(|(maker, _)| maker == own)) {
                let inside = fs::read_dir(entry.path()).into_iter().flatten().flatten();
                let is_app = |app: &fs::DirEntry| {
                    names.contains(&format!("{own}/{}", simple(&app.file_name().to_string_lossy())))
                };
                found.extend(inside.filter(is_app).map(|app| app.path()));
            }
        }
    }
    found.sort();
    found
}

fn measured(paths: Vec<PathBuf>) -> Vec<Leftover> {
    paths.into_iter().map(|path| Leftover { size: storage::disk_usage(&path), path }).collect()
}

/// Settings, caches and data of an app.
pub fn leftovers(app: &App) -> Vec<Leftover> {
    dirs::home_dir().map(|home| measured(find_in(&home, &folder_names(app)))).unwrap_or_default()
}

/// Folders of apps that aren't installed any more, unused for half a year.
pub fn orphans() -> Vec<Leftover> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    let known = installed_names();
    let is_old = |path: &Path| {
        let changed = |path: &Path| path.metadata().and_then(|meta| meta.modified()).ok();
        let newest = fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| changed(&entry.path()))
            .chain(changed(path))
            .max();
        newest
            .and_then(|time| SystemTime::now().duration_since(time).ok())
            .is_some_and(|age| age > Duration::from_secs(180 * 86_400))
    };
    let mut found = Vec::new();
    // Names in the home folder itself are too often the user's own.
    for (folder, _) in places(&home).into_iter().filter(|(_, dot)| !dot) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let part = simple(name.rsplit('.').next().unwrap_or_default());
            let in_use = known.contains(&simple(&name))
                || known.contains(&part)
                || SHARED.contains(&part.as_str())
                || which(&name.to_lowercase()).is_some();
            if entry.path().is_dir() && !name.starts_with('.') && !in_use && is_old(&entry.path()) {
                found.push(entry.path());
            }
        }
    }
    let mut found = measured(found);
    found.sort_by_key(|leftover| std::cmp::Reverse(leftover.size));
    found
}

/// Uninstalls the app and moves the chosen leftovers to the Trash.
pub fn uninstall(app: &App, leftovers: &[PathBuf], monitor: &Monitor) -> Result<()> {
    monitor.message(format!("Removing {}", app.name));
    remove(app, monitor)?;
    Ok(trash::delete_all(leftovers.iter().filter(|path| path.exists()))?)
}
