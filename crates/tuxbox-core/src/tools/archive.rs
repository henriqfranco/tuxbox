//! Packing and unpacking archives.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};

use super::{counted, platform, size};
use crate::{
    engine::SEVENZIP,
    job::{Job, Output, file_name, unused},
};

/// The name without its archive extension, if it is a kind `tar` opens.
fn tar_name(name: &str) -> Option<&str> {
    let lower = name.to_lowercase();
    [".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst"]
        .iter()
        .find(|end| lower.ends_with(**end))
        .map(|end| &name[..name.len() - end.len()])
}

/// 7-Zip only takes a password as an argument. An empty one keeps it from asking.
fn password(job: &Job) -> String {
    // shortcut: other users of this computer could see it while 7-Zip runs, use a library if that ever matters.
    format!("-p{}", job.settings.get("password"))
}

/// 7-Zip's messages are long. These are the ones people run into.
fn explain(error: anyhow::Error) -> anyhow::Error {
    let text = error.to_string();
    if text.contains("Wrong password") || text.contains("encrypted") {
        error.context("The password is missing or wrong")
    } else if text.contains("Unsupported Method") {
        error.context("This archive needs another package. For RAR, install 7zip-rar")
    } else if text.contains("Cannot open the file as") || text.contains("Is not archive") {
        anyhow!("This isn’t an archive, or it’s damaged. To put files into one, choose “Pack”")
    } else {
        error
    }
}

/// `(name, size)` of everything in the archive.
fn list(job: &Job, file: &Path) -> Result<Vec<(String, u64)>> {
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if tar_name(&name).is_some() {
        let text = job.monitor.exec(platform::tar().arg("-tf").arg(file))?;
        return Ok(String::from_utf8_lossy(&text).lines().map(|line| (line.to_owned(), 0)).collect());
    }
    let text = job
        .monitor
        .exec(SEVENZIP.command()?.args(["l", "-slt", "-ba", &password(job), "--"]).arg(file))
        .map_err(explain)?;
    let mut items: Vec<(String, u64)> = Vec::new();
    for line in String::from_utf8_lossy(&text).lines() {
        if let Some(path) = line.strip_prefix("Path = ") {
            items.push((path.to_owned(), 0));
        } else if let (Some(bytes), Some(item)) = (line.strip_prefix("Size = "), items.last_mut()) {
            item.1 = bytes.parse().unwrap_or(0);
        }
    }
    Ok(items)
}

fn unpack(job: &Job, file: &Path) -> Result<PathBuf> {
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let tar = tar_name(&name);
    let title = tar.map_or_else(|| crate::job::stem(file), str::to_owned);
    // Unpack next to the final place first, so a failure leaves nothing behind.
    let work = tempfile::Builder::new().prefix(".unpacking-").tempdir_in(job.out.path()?)?;
    if tar.is_some() {
        // GNU tar refuses absolute paths and “..” by itself.
        let mut tar = platform::tar();
        tar.args(["--no-same-owner", "--exclude=__MACOSX", "--exclude=.DS_Store", "-xf"])
            .arg(file)
            .arg("-C")
            .arg(work.path());
        job.monitor.exec(&mut tar)?;
    } else {
        let mut seven = SEVENZIP.command()?;
        seven.args(["x", "-y", "-bd", "-xr!__MACOSX", "-xr!.DS_Store", &password(job)]);
        seven.arg(format!("-o{}", work.path().display())).arg("--").arg(file);
        job.monitor.exec(&mut seven).map_err(explain)?;
    }
    check_links(work.path(), work.path())?;
    let entries: Vec<_> = fs::read_dir(work.path())?.collect::<std::io::Result<_>>()?;
    ensure!(!entries.is_empty(), "This archive is empty");
    // An archive with a single folder doesn't need another folder around it.
    let (content, title) = match &entries[..] {
        [only] if only.file_type()?.is_dir() => {
            (only.path(), only.file_name().to_string_lossy().into_owned())
        }
        _ => (work.path().to_owned(), title),
    };
    let target = unused(&job.out.path()?.join(title));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The folder for the work is private, and one that can't be written to can't be moved.
        let mode =
            if content == work.path() { 0o755 } else { content.metadata()?.permissions().mode() | 0o700 };
        fs::set_permissions(&content, PermissionsExt::from_mode(mode))?;
    }
    fs::rename(&content, &target)?;
    if content == work.path() {
        // It has moved, so there is nothing left to remove.
        drop(work.keep());
    }
    Ok(target)
}

/// Refuses links that lead out of the unpacked folder.
fn check_links(folder: &Path, root: &Path) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = fs::read_link(entry.path())?;
            let depth = folder.strip_prefix(root)?.components().count() as i64;
            let stays = target.is_relative()
                && target
                    .components()
                    .try_fold(depth, |depth, part| match part {
                        std::path::Component::ParentDir if depth == 0 => None,
                        std::path::Component::ParentDir => Some(depth - 1),
                        std::path::Component::CurDir => Some(depth),
                        _ => Some(depth + 1),
                    })
                    .is_some();
            if !stays {
                bail!(
                    "This archive has a link to {}, outside its own folder. It wasn’t unpacked",
                    target.display()
                );
            }
        } else if kind.is_dir() {
            check_links(&entry.path(), root)?;
        }
    }
    Ok(())
}

fn pack(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let format = s.get("format");
    let name = match s.get("name").trim() {
        "" => crate::job::stem(&job.files[0]),
        name => file_name(name),
    };
    let mut names = HashSet::new();
    if let Some(twice) = job.files.iter().find(|file| !names.insert(file.file_name())) {
        let name = twice.file_name().unwrap_or_default().display();
        bail!("Two of these are called {name}, and an archive can only hold one. Rename the other first");
    }
    let out = job.out.file(format!("{name}.{format}"))?;
    if format == "tar.gz" {
        ensure!(s.get("password").is_empty(), "TAR.GZ can’t have a password. Choose ZIP or 7z");
        let mut tar = platform::tar();
        tar.arg("-czf").arg(&out);
        // The archive can be inside one of the folders, but not inside itself.
        for inside in job.files.iter().filter_map(|file| out.strip_prefix(file.parent()?).ok()) {
            let pattern = Path::new("./").join(inside).display().to_string();
            tar.arg(format!("--exclude={}", pattern.replace(['*', '?', '[', '\\'], "?")));
        }
        for file in &job.files {
            tar.arg("-C").arg(file.parent().context("The whole disk can’t be packed")?);
            tar.arg(Path::new("./").join(file.file_name().context("This has no name")?));
        }
        job.monitor.exec(&mut tar)?;
    } else {
        let mut seven = SEVENZIP.command()?;
        seven.args(["a", "-bd", &format!("-t{format}")]);
        if !s.get("password").is_empty() {
            seven.arg(password(job));
            // Also hide the file names, which ZIP can't do.
            seven.arg(if format == "zip" { "-mem=AES256" } else { "-mhe=on" });
        }
        job.monitor.exec(seven.arg("--").arg(&out).args(&job.files)).map_err(explain)?;
    }
    let bytes = out.metadata()?.len();
    Ok(Output::files([out]).note(format!("The archive is {}.", size(bytes))))
}

pub fn run(job: &Job) -> Result<Output> {
    if job.settings.is("mode", "create") {
        if job.preview {
            return Ok(Output::default().note(format!("{} to pack.", counted(job.files.len(), "item"))));
        }
        return pack(job);
    }
    job.each(|file| {
        ensure!(file.is_file(), "Folders can’t be unpacked. Choose Pack instead");
        if !job.preview {
            return Ok(Output::files([unpack(job, file)?]));
        }
        let items = list(job, file)?;
        let total: u64 = items.iter().map(|(_, bytes)| bytes).sum();
        let note = if total > 0 {
            format!("{}, {} unpacked", counted(items.len(), "item"), size(total))
        } else {
            counted(items.len(), "item")
        };
        let rows = items
            .into_iter()
            .map(|(name, bytes)| (name, if bytes > 0 { size(bytes) } else { String::new() }));
        Ok(rows.fold(Output::default().note(note), |output, (name, bytes)| output.row(name, bytes)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[cfg(unix)]
    #[test]
    fn links_must_stay_inside() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir(root.join("sub")).unwrap();
        symlink("../ok.txt", root.join("sub/fine")).unwrap();
        assert!(check_links(root, root).is_ok());
        for target in ["../../evil", "/etc/passwd", "a/../../../evil"] {
            let link = root.join("sub/bad");
            symlink(target, &link).unwrap();
            assert!(check_links(root, root).is_err(), "{target}");
            fs::remove_file(link).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn packs_and_unpacks_awkward_folders() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let (sealed, twin) = (home.path().join("a/sealed"), home.path().join("b/sealed"));
        for folder in [&sealed, &twin] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("x.txt"), "x").unwrap();
        }
        fs::set_permissions(&sealed, PermissionsExt::from_mode(0o555)).unwrap();
        let settings = [("mode", "create"), ("format", "tar.gz")];
        let mut job = Job::for_test("zip-unzip", &settings, &home.path().join("b"));
        job.files = vec![sealed.clone(), twin];
        assert!(run(&job).unwrap_err().to_string().contains("Two of these are called sealed"));
        // The archive goes into the folder that is packed.
        job.files = vec![sealed, home.path().join("b")];
        let archive = run(&job).unwrap().files.remove(0);
        let mut job = Job::for_test("zip-unzip", &[], &home.path().join("out"));
        job.files = vec![archive];
        let folder = run(&job).unwrap().files.remove(0);
        assert!(folder.join("sealed/x.txt").is_file() && folder.join("b/sealed/x.txt").is_file());
        assert!(!folder.join("b/sealed.tar.gz").exists());
        // One folder on its own is moved out of the work folder.
        let only = home.path().join("only.tar");
        let folder = home.path().join("a");
        assert!(
            platform::tar()
                .arg("-cf")
                .arg(&only)
                .arg("-C")
                .arg(&folder)
                .arg("sealed")
                .status()
                .unwrap()
                .success()
        );
        job.files = vec![only];
        let folder = run(&job).unwrap().files.remove(0);
        assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        fs::set_permissions(home.path().join("a/sealed"), PermissionsExt::from_mode(0o755)).unwrap();
        fs::set_permissions(home.path().join("out/sealed.tar 2"), PermissionsExt::from_mode(0o755)).ok();
    }

    #[test]
    fn knows_tar_names() {
        assert_eq!(tar_name("My.Files.tar.GZ"), Some("My.Files"));
        assert_eq!(tar_name("photo.gz"), None);
    }
}
