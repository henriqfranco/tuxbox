//! The clipboard history: what is kept, and for how long.

use std::{fs, path::PathBuf};

use anyhow::Result;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    engine::{data_dir, write_private},
    tool::parse_color,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Text,
    Link,
    Color,
    Files,
    Image,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub kind: Kind,
    /// The copied text, file paths by line, or the path of the saved picture.
    pub content: String,
    pub time: Timestamp,
    pub pinned: bool,
}

/// What a piece of copied text is.
pub fn kind_of(text: &str) -> Kind {
    let text = text.trim();
    let is_hex = |text: &str| text.starts_with('#') && parse_color(text).is_some();
    let is_function =
        ["rgb(", "rgba(", "hsl(", "hsla(", "oklch("].iter().any(|start| text.starts_with(start))
            && text.ends_with(')');
    if !text.contains(char::is_whitespace)
        && Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
    {
        Kind::Link
    } else if is_hex(text) || is_function && text.lines().count() == 1 {
        Kind::Color
    } else if !text.is_empty() && text.lines().all(|line| line.starts_with("file:///")) {
        Kind::Files
    } else {
        Kind::Text
    }
}

/// The newest first.
#[derive(Default)]
pub struct History {
    pub clips: Vec<Clip>,
    file: PathBuf,
}

/// Longer texts are more likely a whole document than something to paste again.
const LONGEST: usize = 1_000_000;

impl History {
    pub fn open() -> Self {
        Self::open_at(data_dir().join("clipboard/history.json"))
    }

    fn open_at(file: PathBuf) -> Self {
        let clips =
            fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { clips, file }
    }

    /// Where copied pictures are kept.
    pub fn pictures(&self) -> PathBuf {
        self.file.with_file_name("pictures")
    }

    /// Adds a clip, or moves it to the top if it was there already.
    pub fn add(&mut self, kind: Kind, content: String, time: Timestamp) -> bool {
        if content.trim().is_empty()
            || content.len() > LONGEST
            || self.clips.first().is_some_and(|clip| clip.content == content)
        {
            return false;
        }
        let pinned = self.clips.iter().any(|clip| clip.content == content && clip.pinned);
        self.clips.retain(|clip| clip.content != content);
        self.clips.insert(0, Clip { kind, content, time, pinned });
        true
    }

    /// Drops clips that are too old or too many. Pinned ones stay.
    pub fn prune(&mut self, most: usize, days: i64, now: Timestamp) {
        let oldest = now - SignedDuration::from_hours(24 * days);
        let mut kept = 0;
        let mut dropped = Vec::new();
        self.clips.retain(|clip| {
            kept += usize::from(!clip.pinned);
            let keep = clip.pinned || kept <= most && clip.time >= oldest;
            if !keep {
                dropped.push(clip.clone());
            }
            keep
        });
        dropped.iter().for_each(Self::forget_picture);
    }

    fn forget_picture(clip: &Clip) {
        if clip.kind == Kind::Image {
            fs::remove_file(&clip.content).ok();
        }
    }

    pub fn remove(&mut self, content: &str) {
        self.clips.retain(|clip| {
            if clip.content == content {
                Self::forget_picture(clip);
            }
            clip.content != content
        });
    }

    /// Removes everything that isn't pinned.
    pub fn clear(&mut self) {
        self.prune(0, 0, Timestamp::now());
    }

    pub fn search(&self, words: &str, kind: Option<Kind>) -> Vec<Clip> {
        let words = words.to_lowercase();
        let matches = |clip: &&Clip| {
            kind.is_none_or(|kind| clip.kind == kind)
                && (words.is_empty()
                    || clip.kind != Kind::Image && clip.content.to_lowercase().contains(&words))
        };
        let (mut pinned, others): (Vec<_>, Vec<_>) =
            self.clips.iter().filter(matches).cloned().partition(|clip| clip.pinned);
        pinned.extend(others);
        pinned
    }

    pub fn save(&self) -> Result<()> {
        write_private(&self.file, &serde_json::to_vec(&self.clips)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_what_was_copied() {
        let kinds = [
            "https://a.com/x",
            "see https://a.com",
            "#f0a020",
            "rgb(1, 2, 3)",
            "#hash tag",
            "file:///a\nfile:///b",
        ]
        .map(kind_of);
        assert_eq!(kinds, [Kind::Link, Kind::Text, Kind::Color, Kind::Color, Kind::Text, Kind::Files]);
    }

    #[test]
    fn keeps_pins_and_forgets_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("clips/history.json");
        let mut history = History::open_at(file.clone());
        let at = |second| Timestamp::from_second(second).unwrap();
        for (second, text) in [(1, "old"), (2, "pinned"), (3, "new"), (4, "newer")] {
            history.add(Kind::Text, text.into(), at(second));
        }
        assert!(!history.add(Kind::Text, "newer".into(), at(5)), "copying twice adds nothing");
        history.clips[2].pinned = true;
        history.add(Kind::Text, "new".into(), at(6));
        history.prune(2, 1, at(7));
        let contents = |clips: &[Clip]| clips.iter().map(|clip| clip.content.clone()).collect::<Vec<_>>();
        assert_eq!(contents(&history.clips), ["new", "newer", "pinned"]);
        assert_eq!(contents(&history.search("NEW", None)), ["new", "newer"]);
        assert_eq!(contents(&history.search("", None))[0], "pinned");
        history.save().unwrap();
        assert_eq!(History::open_at(file).clips, history.clips);
        history.clear();
        assert_eq!(contents(&history.clips), ["pinned"]);
    }
}
