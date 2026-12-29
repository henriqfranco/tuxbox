//! What takes up space.

use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};
use rayon::prelude::*;

pub use super::platform::storage::space;
use super::{
    platform::storage::{self as platform, drive, linked, used},
    size,
};
use crate::{
    engine::command,
    job::{Job, Monitor, Output},
};

/// Files smaller than this are only counted, which keeps millions of them out of memory.
const SMALL: u64 = 1_000_000;

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    /// Files inside, at any depth.
    pub files: u64,
    /// The biggest first. Small files are missing here.
    pub children: Vec<Node>,
}

impl Node {
    /// The folder at `path` below this one.
    pub fn at(&self, path: &[String]) -> Option<&Node> {
        path.iter().try_fold(self, |node, name| node.children.iter().find(|child| child.name == *name))
    }

    /// Takes something out after it was deleted.
    pub fn remove(&mut self, path: &[String]) {
        let Some((name, rest)) = path.split_first() else { return };
        let Some(index) = self.children.iter().position(|child| child.name == *name) else { return };
        let before = (self.children[index].size, self.children[index].files);
        let after = if rest.is_empty() {
            self.children.remove(index);
            (0, 0)
        } else {
            self.children[index].remove(rest);
            (self.children[index].size, self.children[index].files)
        };
        self.size -= before.0 - after.0;
        self.files -= before.1 - after.1;
        self.children.sort_by_key(|node| Reverse(node.size));
    }
}

struct Scan<'a> {
    monitor: &'a Monitor,
    drive: u64,
    /// Files with several names count once.
    linked: Mutex<HashSet<u64>>,
}

impl Scan<'_> {
    fn folder(&self, path: &Path, name: String) -> Node {
        let entries: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().collect();
        let (mut small, mut count) = (0, 0);
        let mut folders = Vec::new();
        let mut children = Vec::new();
        for entry in entries {
            let Ok(meta) = entry.metadata() else { continue };
            // Other drives have their own totals.
            if meta.is_dir() && drive(&meta) == self.drive {
                folders.push((entry.path(), entry.file_name().to_string_lossy().into_owned()));
            } else if !meta.is_dir() && linked(&meta).is_none_or(|id| self.linked.lock().unwrap().insert(id))
            {
                let size = used(&meta);
                count += 1;
                if size < SMALL {
                    small += size;
                } else {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    children.push(Node { name, size, files: 1, ..Node::default() });
                }
            }
        }
        if !self.monitor.is_cancelled() {
            children.par_extend(folders.into_par_iter().map(|(path, name)| self.folder(&path, name)));
        }
        children.sort_by_key(|node| Reverse(node.size));
        Node {
            name,
            size: small + children.iter().map(|child| child.size).sum::<u64>(),
            is_dir: true,
            files: count + children.iter().filter(|child| child.is_dir).map(|child| child.files).sum::<u64>(),
            children,
        }
    }
}

pub fn scan(folder: &Path, monitor: &Monitor) -> Result<Node> {
    let meta = folder.metadata().with_context(|| format!("Couldn’t open {}", folder.display()))?;
    monitor.message(format!("Scanning {}", folder.display()));
    let scan = Scan { monitor, drive: drive(&meta), linked: Mutex::default() };
    let node = scan.folder(folder, folder.display().to_string());
    monitor.check()?;
    Ok(node)
}

/// Bytes on the disk used by a file or folder.
pub fn disk_usage(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => scan(path, &Monitor::default()).map_or(0, |node| node.size),
        Ok(meta) => used(&meta),
        Err(_) => 0,
    }
}

/// The biggest files, as paths.
pub fn largest(root: &Path, node: &Node, count: usize) -> Vec<(PathBuf, u64)> {
    fn collect(path: &Path, node: &Node, found: &mut Vec<(PathBuf, u64)>) {
        for child in &node.children {
            let path = path.join(&child.name);
            if child.is_dir { collect(&path, child, found) } else { found.push((path, child.size)) }
        }
    }
    let mut found = Vec::new();
    collect(root, node, &mut found);
    found.sort_by_key(|found| Reverse(found.1));
    found.truncate(count);
    found
}

#[derive(Clone, Debug, PartialEq)]
pub enum CleanUp {
    /// These can go to the Trash.
    Trash(Vec<PathBuf>),
    EmptyTrash,
    /// Needs a program, which asks for permission by itself where needed.
    Run(Vec<String>),
}

/// Something that takes a lot of space and is safe to remove.
#[derive(Clone, Debug)]
pub struct Hog {
    pub name: String,
    pub why: &'static str,
    pub size: u64,
    pub clean_up: CleanUp,
}

/// Folders that build tools create again, next to the file that proves it.
const REBUILT: &[(&str, &str, &str)] = &[
    ("node_modules", "package.json", "Comes back with npm install"),
    ("target", "Cargo.toml", "Comes back with cargo build"),
    (".venv", "pyproject.toml", "A Python environment, which can be created again"),
    (".gradle", "build.gradle", "Comes back with the next Gradle build"),
    ("DerivedData", "Package.swift", "Comes back with the next build"),
];

fn rebuilt(root: &Path, node: &Node, hogs: &mut Vec<Hog>) {
    for child in node.children.iter().filter(|child| child.is_dir) {
        let path = root.join(&child.name);
        match REBUILT.iter().find(|(name, proof, _)| *name == child.name && root.join(proof).is_file()) {
            Some((_, _, why)) if child.size > 50 * SMALL => {
                let project = root.file_name().unwrap_or_default().to_string_lossy();
                hogs.push(Hog {
                    name: format!("{} in {project}", child.name),
                    why,
                    size: child.size,
                    clean_up: CleanUp::Trash(vec![path]),
                });
            }
            Some(_) => {}
            None => rebuilt(&path, child, hogs),
        }
    }
}

/// Things in the home folder and system that can go. `home` is a scan of the home folder.
pub fn hogs(folder: &Path, home: &Node) -> Vec<Hog> {
    let mut hogs = platform::hogs(folder, home);
    if let Some(downloads) = dirs::download_dir() {
        let is_old = |path: &Path| {
            let used = path.metadata().and_then(|meta| meta.modified()).ok();
            used.and_then(|time| SystemTime::now().duration_since(time).ok())
                .is_some_and(|age| age > Duration::from_secs(180 * 86_400))
        };
        let old: Vec<_> = fs::read_dir(&downloads)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_old(path))
            .collect();
        let size = old.iter().map(|path| disk_usage(path)).sum();
        hogs.push(Hog {
            name: "Old downloads".into(),
            why: "Not changed in six months. Look through them first",
            size,
            clean_up: CleanUp::Trash(old),
        });
    }
    rebuilt(folder, home, &mut hogs);
    hogs.retain(|hog| hog.size > 50 * SMALL);
    hogs.sort_by_key(|hog| std::cmp::Reverse(hog.size));
    hogs
}

pub fn clean_up(what: &CleanUp, monitor: &Monitor) -> Result<()> {
    match what {
        CleanUp::Trash(paths) => Ok(trash::delete_all(paths)?),
        CleanUp::EmptyTrash => Ok(trash::os_limited::purge_all(trash::os_limited::list()?)?),
        CleanUp::Run(words) => {
            let (program, args) = words.split_first().context("a command has a program")?;
            monitor.exec(command(program).args(args)).map(drop)
        }
    }
}

/// The folder from the settings, or the home folder.
pub fn chosen_folder(job: &Job) -> Result<PathBuf> {
    let folder = match job.settings.get("folder") {
        "" => dirs::home_dir().context("You have no home folder")?,
        folder => PathBuf::from(folder),
    };
    ensure!(folder.is_dir(), "{} isn’t a folder", folder.display());
    Ok(folder)
}

pub fn run(job: &Job) -> Result<Output> {
    let folder = chosen_folder(job)?;
    let node = scan(&folder, &job.monitor)?;
    let (total, free) = space(&folder)?;
    let mut output = Output::default();
    for child in node.children.iter().take(15) {
        output = output.row(
            if child.is_dir { format!("{}/", child.name) } else { child.name.clone() },
            size(child.size),
        );
    }
    for (path, bytes) in largest(&folder, &node, 10) {
        output = output.row(format!("Large file, {}", size(bytes)), path.display().to_string());
    }
    Ok(output.note(format!(
        "{} in {} files. {} of {} is free.",
        size(node.size),
        node.files,
        size(free),
        size(total)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_folders_and_counts_links_once() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::create_dir_all(path("project/node_modules/x")).unwrap();
        fs::write(path("project/package.json"), "{}").unwrap();
        fs::write(path("project/node_modules/x/big"), vec![1; 60_000_000]).unwrap();
        fs::write(path("movie"), vec![1; 5_000_000]).unwrap();
        // Windows doesn’t tell which files have several names.
        if cfg!(unix) {
            fs::hard_link(path("movie"), path("same movie")).unwrap();
        }
        let node = scan(folder.path(), &Monitor::default()).unwrap();
        assert!((65_000_000..66_000_000).contains(&node.size), "{}", node.size);
        assert_eq!((node.files, node.children[0].name.as_str()), (3, "project"));
        assert_eq!(largest(folder.path(), &node, 1)[0].0, path("project/node_modules/x/big"));
        let mut hogs = Vec::new();
        rebuilt(folder.path(), &node, &mut hogs);
        assert_eq!(hogs[0].clean_up, CleanUp::Trash(vec![path("project/node_modules")]));
        let mut node = node;
        node.remove(&["project".into(), "node_modules".into()]);
        assert_eq!((node.files, node.children[0].name.contains("movie")), (2, true));
        assert!(node.size < 6_000_000, "{}", node.size);
    }
}
