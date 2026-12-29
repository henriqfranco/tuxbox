//! Finding files with identical content.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::Result;
use sha2::{Digest, Sha256};

use super::{TRASH, platform::storage::file_id, size};
use crate::job::{Job, Monitor, Output, Tone};

#[derive(Clone, Debug, PartialEq)]
pub struct Copy {
    pub path: PathBuf,
    pub modified: SystemTime,
}

/// Two or more files with the same content.
#[derive(Clone, Debug)]
pub struct Group {
    pub size: u64,
    pub copies: Vec<Copy>,
}

impl Group {
    /// The copy to keep, as an index. `folder` counts for the rule "folder".
    pub fn keeper(&self, rule: &str, folder: &Path) -> usize {
        let best = |key: &dyn Fn(&Copy) -> (std::time::Duration, usize)| {
            (0..self.copies.len()).min_by_key(|index| key(&self.copies[*index])).unwrap_or(0)
        };
        let age = |copy: &Copy| copy.modified.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let length = |copy: &Copy| copy.path.as_os_str().len();
        match rule {
            "newest" => best(&|copy| (std::time::Duration::MAX - age(copy), length(copy))),
            "shortest" => best(&|copy| (std::time::Duration::ZERO, length(copy))),
            "folder" if !folder.as_os_str().is_empty() => best(&|copy| {
                (std::time::Duration::from_secs(!copy.path.starts_with(folder) as u64), length(copy))
            }),
            _ => best(&|copy| (age(copy), length(copy))),
        }
    }
}

fn collect(
    path: &Path,
    smallest: u64,
    hidden: bool,
    monitor: &Monitor,
    sizes: &mut HashMap<u64, Vec<Copy>>,
) -> Result<()> {
    monitor.check()?;
    let Ok(meta) = fs::symlink_metadata(path) else { return Ok(()) };
    if meta.is_dir() {
        let Ok(entries) = fs::read_dir(path) else { return Ok(()) };
        for entry in entries.flatten() {
            if hidden || !entry.file_name().to_string_lossy().starts_with('.') {
                collect(&entry.path(), smallest, hidden, monitor, sizes)?;
            }
        }
    } else if meta.is_file() && meta.len() >= smallest.max(1) {
        let copy =
            Copy { path: path.to_owned(), modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH) };
        sizes.entry(meta.len()).or_default().push(copy);
    }
    Ok(())
}

const PART: u64 = 1 << 16;

/// A hash of the first and last 64 KB, which tells most different files apart quickly.
fn quick_hash(path: &Path, size: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    (&mut file).take(PART).read_to_end(&mut bytes)?;
    if size > PART {
        file.seek(SeekFrom::Start(size.saturating_sub(PART).max(PART)))?;
        file.take(PART).read_to_end(&mut bytes)?;
    }
    Ok(Sha256::digest(&bytes).to_vec())
}

fn full_hash(path: &Path, monitor: &Monitor) -> Result<Vec<u8>> {
    let (mut file, mut hash, mut chunk) = (File::open(path)?, Sha256::new(), vec![0; 1 << 18]);
    loop {
        monitor.check()?;
        match file.read(&mut chunk)? {
            0 => return Ok(hash.finalize().to_vec()),
            n => hash.update(&chunk[..n]),
        }
    }
}

fn split(
    copies: Vec<Copy>,
    hash: impl Fn(&Path) -> Result<Vec<u8>>,
    monitor: &Monitor,
) -> Result<Vec<Vec<Copy>>> {
    let mut groups: HashMap<Vec<u8>, Vec<Copy>> = HashMap::new();
    for copy in copies {
        monitor.check()?;
        // A file that can't be read can't be compared, so leave it alone.
        if let Ok(hash) = hash(&copy.path) {
            groups.entry(hash).or_default().push(copy);
        }
    }
    monitor.check()?;
    Ok(groups.into_values().filter(|group| group.len() > 1).collect())
}

/// Files under `places` with the same content, the biggest savings first.
pub fn find(places: &[PathBuf], smallest: u64, hidden: bool, monitor: &Monitor) -> Result<Vec<Group>> {
    monitor.message("Looking for files of the same size");
    let mut sizes = HashMap::new();
    for place in places {
        collect(place, smallest, hidden, monitor, &mut sizes)?;
    }
    let mut candidates: Vec<_> = sizes.into_iter().filter(|(_, copies)| copies.len() > 1).collect();
    let total: u64 = candidates.iter().map(|(size, copies)| size * copies.len() as u64).sum();
    let mut done = 0;
    let mut groups = Vec::new();
    for (size, copies) in &mut candidates {
        done += *size * copies.len() as u64;
        // Folders inside each other list files twice, and hard links are one file with two names.
        copies.sort_by(|a, b| a.path.cmp(&b.path));
        let mut seen = HashSet::new();
        copies.retain(|copy| file_id(&copy.path).is_ok_and(|id| seen.insert(id)));
        monitor.message(format!("Comparing files of {}", self::size(*size)));
        for similar in split(std::mem::take(copies), |path| Ok(quick_hash(path, *size)?), monitor)? {
            let same = if *size <= 2 * PART {
                vec![similar]
            } else {
                split(similar, |path| full_hash(path, monitor), monitor)?
            };
            groups.extend(same.into_iter().map(|copies| Group { size: *size, copies }));
        }
        monitor.progress(done as f32 / total as f32);
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.size * (group.copies.len() as u64 - 1)));
    Ok(groups)
}

/// Moves the chosen copies to the Trash, and returns them. A copy only goes if another one stays, and both are
/// still what they were.
pub fn remove(groups: &[Group], chosen: &HashSet<PathBuf>) -> Result<Vec<PathBuf>> {
    let mut gone = Vec::new();
    for group in groups {
        let is_unchanged = |copy: &&Copy| {
            copy.path.symlink_metadata().is_ok_and(|meta| {
                meta.len() == group.size && meta.modified().is_ok_and(|time| time == copy.modified)
            })
        };
        let (extra, kept): (Vec<_>, Vec<_>) =
            group.copies.iter().filter(is_unchanged).partition(|copy| chosen.contains(&copy.path));
        if !kept.is_empty() {
            gone.extend(extra.into_iter().map(|copy| copy.path.clone()));
        }
    }
    trash::delete_all(&gone)?;
    Ok(gone)
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let groups = find(&job.files, (s.number("smallest") * 1e6) as u64, s.on("hidden"), &job.monitor)?;
    let mut output = Output::default();
    let (mut extra, mut freed) = (HashSet::new(), 0);
    for group in &groups {
        let keep = group.keeper(s.get("keep"), Path::new(s.get("folder")));
        for (index, copy) in group.copies.iter().enumerate() {
            let path = copy.path.display().to_string();
            if index == keep {
                output = output.toned(format!("Keep, {}", size(group.size)), path, Tone::Good);
            } else {
                output = output.row("Extra copy", path);
                extra.insert(copy.path.clone());
                freed += group.size;
            }
        }
    }
    if extra.is_empty() {
        return Ok(output.note("There are no duplicates here."));
    }
    let found = match extra.len() {
        1 => format!("1 extra copy takes up {}.", size(freed)),
        copies => format!("{copies} extra copies take up {}.", size(freed)),
    };
    if !s.on("trash") {
        return Ok(output.note(found));
    }
    remove(&groups, &extra)?;
    Ok(output.note(format!("{found} They are in the {TRASH} now.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_real_duplicates_and_always_keeps_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        // Same size, same start and end, different middle.
        let mut big = vec![7u8; 300_000];
        fs::write(path("a.bin"), &big).unwrap();
        fs::write(path("copy of a.bin"), &big).unwrap();
        big[150_000] = 8;
        fs::write(path("different.bin"), &big).unwrap();
        fs::write(path(".hidden.bin"), &big).unwrap();
        fs::hard_link(path("a.bin"), path("link.bin")).unwrap();
        fs::write(path("empty"), "").unwrap();
        fs::write(path("empty 2"), "").unwrap();

        let places = [folder.path().to_owned(), path("a.bin")];
        let groups = find(&places, 0, false, &Monitor::default()).unwrap();
        let names: Vec<_> = groups
            .iter()
            .map(|group| group.copies.iter().map(|copy| copy.path.clone()).collect::<Vec<_>>())
            .collect();
        assert_eq!(names, [vec![path("a.bin"), path("copy of a.bin")]]);
        assert_eq!(find(&places, 0, true, &Monitor::default()).unwrap().len(), 2);
        assert_eq!(groups[0].keeper("shortest", Path::new("")), 0);
        assert_eq!(groups[0].keeper("folder", folder.path()), 0);
        // Nothing goes if no copy would stay, or if a file changed since.
        let all: HashSet<_> = groups[0].copies.iter().map(|copy| copy.path.clone()).collect();
        assert!(remove(&groups, &all).unwrap().is_empty());
        fs::write(path("copy of a.bin"), "new").unwrap();
        assert!(remove(&groups, &HashSet::from([path("copy of a.bin")])).unwrap().is_empty());
    }
}
