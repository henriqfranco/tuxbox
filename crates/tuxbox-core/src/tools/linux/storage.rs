//! What takes up space on Linux.

use std::{fs::Metadata, io, os::unix::fs::MetadataExt, path::Path};

use rustix::fs::statvfs;

use crate::{
    engine::which,
    tools::storage::{CleanUp, Hog, Node, disk_usage},
};

/// The drive that something is on.
pub fn drive(meta: &Metadata) -> u64 {
    meta.dev()
}

/// Bytes that a file uses on its drive.
pub fn used(meta: &Metadata) -> u64 {
    meta.blocks() * 512
}

/// Tells files that have several names from others.
pub fn linked(meta: &Metadata) -> Option<u64> {
    (meta.nlink() > 1).then(|| meta.ino())
}

/// The drive and number of a file, which are the same for all of its names.
pub fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    let meta = path.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

/// `(total, free)` bytes of the drive that holds `path`.
pub fn space(path: &Path) -> io::Result<(u64, u64)> {
    let stats = statvfs(path)?;
    Ok((stats.f_blocks * stats.f_frsize, stats.f_bavail * stats.f_frsize))
}

/// The Trash, caches and logs. `home` is a scan of the home folder.
pub fn hogs(folder: &Path, home: &Node) -> Vec<Hog> {
    let mut hogs = Vec::new();
    let find = |path: &str| home.at(&path.split('/').map(str::to_owned).collect::<Vec<_>>());
    if let Some(trash) = find(".local/share/Trash") {
        hogs.push(Hog {
            name: "Trash".into(),
            why: "Files you deleted already",
            size: trash.size,
            clean_up: CleanUp::EmptyTrash,
        });
    }
    for cache in find(".cache").into_iter().flat_map(|cache| &cache.children).filter(|child| child.is_dir) {
        let path = folder.join(".cache").join(&cache.name);
        hogs.push(Hog {
            name: format!("Cache of {}", cache.name),
            why: "Temporary files. The app creates what it needs again",
            size: cache.size,
            clean_up: CleanUp::Trash(vec![path]),
        });
    }
    let command = |words: &[&str]| CleanUp::Run(words.iter().map(|word| word.to_string()).collect());
    if which("apt-get").is_some() {
        let size = disk_usage(Path::new("/var/cache/apt/archives"));
        hogs.push(Hog {
            name: "Downloaded packages".into(),
            why: "Already installed, so not needed any more",
            size,
            clean_up: command(&["pkexec", "apt-get", "clean"]),
        });
    }
    let size = disk_usage(Path::new("/var/log/journal")).saturating_sub(200_000_000);
    hogs.push(Hog {
        name: "System logs".into(),
        why: "Keeps the latest 200 MB",
        size,
        clean_up: command(&["pkexec", "journalctl", "--vacuum-size=200M"]),
    });
    hogs
}
