//! Sorting a folder of downloads.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use jiff::{Timestamp, tz::TimeZone};
use url::Url;

use super::counted;
use super::{platform, rename::move_all};
use crate::job::{Job, Output, extension, unused};

/// The website a file came from, as recorded by the browser.
fn source(file: &Path) -> Option<String> {
    let [page, file] = platform::origin(file).map(|address| Url::parse(&address?).ok());
    // The page says more than the server the file came from, which is often a storage service.
    let url = page.or(file)?;
    Some(site_name(url.host_str()?))
}

/// `mail.google.com` is Google, `news.bbc.co.uk` is Bbc.
fn site_name(host: &str) -> String {
    let parts: Vec<_> = host.split('.').collect();
    if parts.len() < 2 || parts.iter().all(|part| part.parse::<u8>().is_ok()) {
        return host.to_owned();
    }
    let short_second =
        matches!(parts[parts.len() - 2], "co" | "com" | "org" | "net" | "gov" | "edu" | "ac" | "gob");
    let index = parts.len() - if parts.len() > 2 && short_second { 3 } else { 2 };
    let mut name = parts[index].to_owned();
    if name.is_ascii() {
        name[..1].make_ascii_uppercase();
    }
    name
}

fn kind(file: &Path) -> &'static str {
    match extension(file).as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "avif" | "svg" | "tif" | "tiff" | "bmp"
        | "psd" | "raw" => "Images",
        "mp4" | "mkv" | "mov" | "webm" | "avi" | "m4v" => "Videos",
        "mp3" | "m4a" | "wav" | "flac" | "ogg" | "opus" | "aac" => "Audio",
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "epub" | "pages" => "Documents",
        "xls" | "xlsx" | "ods" | "csv" | "tsv" | "numbers" => "Spreadsheets",
        "ppt" | "pptx" | "odp" | "key" => "Presentations",
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" => "Archives",
        "deb" | "rpm" | "appimage" | "flatpakref" | "snap" | "iso" | "img" | "run" | "exe" | "dmg"
        | "msi" => "Installers",
        "ttf" | "otf" | "woff" | "woff2" => "Fonts",
        _ => "Other",
    }
}

fn month(file: &Path) -> Option<String> {
    let modified = Timestamp::try_from(file.metadata().ok()?.modified().ok()?).ok()?;
    Some(modified.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m").to_string())
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let folder = match s.get("folder") {
        "" => dirs::download_dir().context("You have no Downloads folder. Choose another one")?,
        folder => PathBuf::from(folder),
    };
    ensure!(folder.is_dir() && Some(&folder) != dirs::home_dir().as_ref(), "Choose a folder with downloads");
    let mut groups: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut unknown = 0;
    for entry in fs::read_dir(&folder)?.flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        let unfinished = matches!(extension(&path).as_str(), "part" | "crdownload" | "download" | "tmp");
        if !entry.file_type()?.is_file() || name.starts_with('.') || unfinished {
            continue;
        }
        let group = match s.get("by") {
            "kind" => Some(kind(&path).to_owned()),
            "month" => month(&path),
            _ => source(&path),
        };
        match group {
            Some(group) => groups.entry(group).or_default().push(path),
            None => unknown += 1,
        }
    }
    let mut output = Output::default();
    let mut moves = Vec::new();
    for (group, mut files) in groups {
        files.sort();
        let names: Vec<_> =
            files.iter().map(|file| file.file_name().unwrap_or_default().to_string_lossy()).collect();
        let more = if names.len() > 3 { format!(" and {} more", names.len() - 3) } else { String::new() };
        output =
            output.row(format!("{group} ({})", files.len()), names[..names.len().min(3)].join(", ") + &more);
        for file in files {
            let target = unused(&folder.join(&group).join(file.file_name().unwrap_or_default()));
            moves.push((file, target));
        }
    }
    let left = match unknown {
        0 => String::new(),
        count => format!(
            " {count} stay where they are, because their website isn’t recorded. Firefox never does this, so sort by kind instead."
        ),
    };
    if job.preview || moves.is_empty() {
        return Ok(output.note(format!("{} to move.{left}", counted(moves.len(), "file"))));
    }
    for (_, target) in &moves {
        fs::create_dir_all(target.parent().context("a target is inside a folder")?)?;
    }
    move_all(&moves)?;
    output.note = Some(format!("Moved {}.{left}", counted(moves.len(), "file")));
    output.moved = moves;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_websites() {
        for (host, name) in [
            ("mail.google.com", "Google"),
            ("news.bbc.co.uk", "Bbc"),
            ("github.com", "Github"),
            ("192.168.0.1", "192.168.0.1"),
            ("localhost", "localhost"),
        ] {
            assert_eq!(site_name(host), name);
        }
    }
}
