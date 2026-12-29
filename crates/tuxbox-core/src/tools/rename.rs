//! Renaming many files, with a preview and a way back.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};
use jiff::{Timestamp, tz::TimeZone};

use super::counted;
use super::inspect;
use crate::{
    job::{Job, Output, Tone, file_name},
    tool::Settings,
};

/// The name and the extension with its dot. Names like `.bashrc` have no extension.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot @ 1..) => name.split_at(dot),
        _ => (name, ""),
    }
}

fn capitalize(text: &str) -> String {
    let mut start = true;
    let mut result = String::new();
    for c in text.to_lowercase().chars() {
        if start {
            result.extend(c.to_uppercase())
        } else {
            result.push(c)
        }
        start = matches!(c, ' ' | '-' | '_' | '(');
    }
    result
}

fn new_name(path: &Path, index: usize, s: &Settings) -> Result<String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (stem, extension) = split(&name);
    let stem = match s.get("mode") {
        "replace" if s.get("find").is_empty() => stem.to_owned(),
        "replace" => {
            let find = if s.on("regex") {
                s.get("find").to_owned()
            } else {
                fancy_regex::escape(s.get("find")).into_owned()
            };
            let with =
                if s.on("regex") { s.get("replace").to_owned() } else { s.get("replace").replace('$', "$$") };
            inspect::regex(&find, s.on("ignore_case"))?.try_replacen(stem, 0, with.as_str())?.into_owned()
        }
        "add" => format!("{}{stem}{}", s.get("before"), s.get("after")),
        "format" => {
            let number = format!(
                "{:0width$}",
                s.number("start") as usize + index,
                width = s.number("digits") as usize
            );
            let modified = path.metadata().and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            let date = Timestamp::try_from(modified)?
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d")
                .to_string();
            s.get("pattern").replace("{name}", stem).replace("{n}", &number).replace("{date}", &date)
        }
        _ => match s.get("case") {
            "upper" => stem.to_uppercase(),
            "title" => capitalize(stem),
            "dashes" => stem
                .to_lowercase()
                .split([' ', '_'])
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-"),
            _ => stem.to_lowercase(),
        },
    };
    Ok(format!("{}{extension}", stem.trim()))
}

/// Names that Windows can't store, or would store under another name without saying so.
fn is_refused(name: &str) -> bool {
    let device = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let is_port = |kind: &str| {
        device.strip_prefix(kind).is_some_and(|number| matches!(number.as_bytes(), [b'0'..=b'9']))
    };
    file_name(name) != name
        || name.contains(char::is_control)
        || name.ends_with(['.', ' '])
        || ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str())
        || is_port("COM")
        || is_port("LPT")
}

/// The same for paths that lead to the same file. Case makes no difference on Windows.
fn key(path: &Path) -> PathBuf {
    if cfg!(windows) { path.to_string_lossy().to_lowercase().into() } else { path.to_owned() }
}

/// Why a file can't get its new name.
fn problem(
    from: &Path,
    to: &Path,
    sources: &HashSet<PathBuf>,
    taken: &HashSet<PathBuf>,
) -> Option<&'static str> {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    if name.is_empty()
        || name == ".."
        || name.starts_with('.') && !from.file_name().unwrap_or_default().to_string_lossy().starts_with('.')
    {
        Some("The name would be empty or hidden")
    } else if to.parent() != from.parent() {
        Some("A name can’t have a / in it")
    } else if cfg!(windows) && is_refused(&name) {
        Some("Windows doesn’t allow this name")
    } else if name.len() > 255 {
        Some("The name is too long")
    } else if taken.contains(&key(to)) {
        Some("Another file gets the same name")
    } else if fs::symlink_metadata(to).is_ok() && !sources.contains(&key(to)) {
        Some("A file with this name already exists")
    } else {
        None
    }
}

/// Moves files in two steps, so names can be swapped. Puts everything back if one of them fails.
pub fn move_all(moves: &[(PathBuf, PathBuf)]) -> Result<()> {
    let steps = moves.iter().enumerate().map(|(index, (from, to))| {
        let middle = from.with_file_name(format!(".tuxbox-{}-{index}", std::process::id()));
        (from, middle, to)
    });
    let steps: Vec<_> = steps.collect();
    let mut done: Vec<(&Path, &Path)> = Vec::new();
    let first = steps.iter().map(|(from, middle, _)| (from.as_path(), middle.as_path()));
    let second = steps.iter().map(|(_, middle, to)| (middle.as_path(), to.as_path()));
    for (from, to) in first.chain(second) {
        let free = fs::symlink_metadata(to).is_err();
        let moved = if free {
            fs::rename(from, to).map_err(anyhow::Error::from)
        } else {
            Err(anyhow::anyhow!("a file is in the way"))
        };
        if let Err(error) = moved {
            for (from, to) in done.into_iter().rev() {
                fs::rename(to, from).with_context(|| format!("Couldn’t put {} back", from.display()))?;
            }
            return Err(error.context(format!("Couldn’t rename to {}. Nothing was changed", to.display())));
        }
        done.push((from, to));
    }
    Ok(())
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut files = job.files.clone();
    match s.get("sort") {
        "name" => {
            files.sort_by_key(|file| file.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
        }
        "date" => files.sort_by_key(|file| file.metadata().and_then(|meta| meta.modified()).ok()),
        _ => {}
    }
    let mut moves = Vec::new();
    for (index, file) in files.iter().enumerate() {
        moves.push((file.clone(), file.with_file_name("x").with_file_name(new_name(file, index, s)?)));
    }
    let sources: HashSet<_> = files.iter().map(|file| key(file)).collect();
    let mut taken = HashSet::new();
    let mut output = Output::default();
    let mut problems = 0;
    for (from, to) in &moves {
        let problem = problem(from, to, &sources, &taken);
        taken.insert(key(to));
        problems += usize::from(problem.is_some());
        let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        output = match problem {
            Some(problem) => output.toned(name(from), format!("{} ({problem})", name(to)), Tone::Bad),
            None if from == to => output.row(name(from), "No change"),
            None => output.toned(name(from), name(to), Tone::Good),
        };
    }
    moves.retain(|(from, to)| from != to);
    if job.preview {
        return Ok(output.note(match problems {
            0 => format!("{} of {} files get a new name.", moves.len(), files.len()),
            count => format!("{count} names don’t work. Nothing can be renamed yet."),
        }));
    }
    if problems > 0 {
        bail!("{problems} names don’t work, so nothing was renamed");
    }
    ensure!(!moves.is_empty(), "All files already have these names");
    move_all(&moves)?;
    output.note = Some(format!("Renamed {}.", counted(moves.len(), "file")));
    output.moved = moves;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog,
        job::{Monitor, OutputDir},
    };

    fn rename(files: &[PathBuf], settings: &[(&str, &str)], preview: bool) -> Result<Output> {
        let tool = catalog::find("batch-rename").unwrap();
        let settings = tool.settings(settings.iter().map(|(key, value)| (*key, value.to_string())))?;
        let job = Job {
            files: files.to_vec(),
            text: String::new(),
            settings,
            out: OutputDir::new("/nonexistent"),
            monitor: Monitor::default(),
            preview,
        };
        job.run(tool)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn renames_swaps_and_undoes() {
        let folder = tempfile::tempdir().unwrap();
        let files: Vec<_> = ["1.txt", "2.txt"].iter().map(|name| folder.path().join(name)).collect();
        for (file, content) in files.iter().zip(["one", "two"]) {
            fs::write(file, content).unwrap();
        }
        // 1 becomes 2 and 2 becomes 3, so the first new name is still in use when it starts.
        let settings = [("mode", "format"), ("pattern", "{n}"), ("start", "2"), ("digits", "1")];
        rename(&files, &settings, true).unwrap();
        assert_eq!(names(folder.path()), ["1.txt", "2.txt"], "a preview changes nothing");
        let output = rename(&files, &settings, false).unwrap();
        assert_eq!(names(folder.path()), ["2.txt", "3.txt"]);
        assert_eq!(fs::read_to_string(folder.path().join("2.txt")).unwrap(), "one");
        move_all(&output.moved.iter().map(|(from, to)| (to.clone(), from.clone())).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), "one");
    }

    #[test]
    fn never_overwrites_or_leaves_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let files: Vec<_> = ["a.txt", "b.txt"].iter().map(|name| folder.path().join(name)).collect();
        files.iter().for_each(|file| fs::write(file, "").unwrap());
        fs::write(folder.path().join("taken.txt"), "").unwrap();
        for pattern in ["same", "../{n}", "", "taken"] {
            let used = if pattern == "taken" { &files[..1] } else { &files[..] };
            assert!(rename(used, &[("mode", "format"), ("pattern", pattern)], false).is_err(), "{pattern}");
        }
        assert_eq!(names(folder.path()), ["a.txt", "b.txt", "taken.txt"]);
    }

    #[test]
    fn changes_only_the_case() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.txt");
        fs::write(&file, "").unwrap();
        rename(&[file], &[("mode", "case"), ("case", "upper")], false).unwrap();
        assert_eq!(names(folder.path()), ["A.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn knows_the_names_that_windows_refuses() {
        for name in ["a:b.txt", "what?", "nul", "NUL.txt", "com1.log", "end.", "end "] {
            assert!(is_refused(name), "{name}");
        }
        for name in ["a.txt", "null.txt", "com.txt", "com12.txt", "console"] {
            assert!(!is_refused(name), "{name}");
        }
    }

    #[test]
    fn replaces_text_literally_or_as_a_pattern() {
        let name = |settings: &[(&str, &str)]| {
            let settings = catalog::find("batch-rename")
                .unwrap()
                .settings(settings.iter().map(|(k, v)| (*k, v.to_string())))
                .unwrap();
            new_name(Path::new("/x/IMG_01 (a.b).tar.jpg"), 0, &settings).unwrap()
        };
        assert_eq!(name(&[("find", "(a.b)"), ("replace", "$1")]), "IMG_01 $1.tar.jpg");
        assert_eq!(
            name(&[("find", r"img_(\d+)"), ("replace", "$1-x"), ("regex", "true"), ("ignore_case", "true")]),
            "01-x (a.b).tar.jpg"
        );
        assert_eq!(name(&[("mode", "case"), ("case", "dashes")]), "img-01-(a.b).tar.jpg");
    }
}
