//! Text typed into the tools, kept for a week in case the app closes.

use std::{collections::HashMap, fs, path::PathBuf};

use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use tuxbox_core::engine::{data_dir, write_private};

/// What people type here is secret more often than not.
const NEVER_KEPT: [&str; 2] = ["jwt-decoder", "hash-generator"];

/// Longer texts are pasted rather than typed, and writing them again with every key would be slow.
const LONGEST: usize = 100_000;

#[derive(Clone, Serialize, Deserialize)]
struct Draft {
    text: String,
    time: Timestamp,
}

#[derive(Default)]
pub struct Drafts(HashMap<String, Draft>);

fn file() -> PathBuf {
    data_dir().join("drafts.json")
}

impl Drafts {
    pub fn load() -> Self {
        let all: HashMap<String, Draft> =
            fs::read(file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self(fresh(all, Timestamp::now()))
    }

    pub fn get(&self, tool: &str) -> Option<&str> {
        self.0.get(tool).map(|draft| draft.text.as_str())
    }

    /// Losing a draft is not worth bothering anyone, so errors are ignored.
    pub fn set(&mut self, tool: &str, text: &str) {
        if NEVER_KEPT.contains(&tool) {
            return;
        }
        if text.trim().is_empty() || text.len() > LONGEST {
            self.0.remove(tool);
        } else {
            self.0.insert(tool.to_owned(), Draft { text: text.to_owned(), time: Timestamp::now() });
        }
        if let Ok(bytes) = serde_json::to_vec(&self.0) {
            write_private(&file(), &bytes).ok();
        }
    }
}

fn fresh(mut drafts: HashMap<String, Draft>, now: Timestamp) -> HashMap<String, Draft> {
    let oldest = now.checked_sub((7 * 24).hours()).unwrap_or(Timestamp::MIN);
    drafts.retain(|_, draft| draft.time >= oldest);
    drafts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgets_after_a_week() {
        let now: Timestamp = "2026-05-10T12:00:00Z".parse().unwrap();
        let draft = |time: &str| Draft { text: "x".into(), time: time.parse().unwrap() };
        let all = [("old", draft("2026-05-03T11:59:59Z")), ("new", draft("2026-05-03T12:00:01Z"))];
        let kept = fresh(all.into_iter().map(|(id, draft)| (id.to_owned(), draft)).collect(), now);
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["new"]);
    }
}
