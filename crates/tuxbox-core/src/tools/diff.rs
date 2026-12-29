//! Line-by-line comparison with the changed words picked out.

use std::{fs, ops::Range};

use anyhow::{Context, Result};
use similar::{Algorithm, DiffOp, capture_diff_slices};
use unicode_segmentation::UnicodeSegmentation;

use super::counted;
use crate::job::{Job, Mark, Output, Tone};

#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    /// Starting from 1.
    pub line: usize,
    pub text: String,
    /// The parts of a changed line that differ, in bytes.
    pub changed: Vec<Range<usize>>,
}

/// One row of the side-by-side view.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffRow {
    pub old: Option<Side>,
    pub new: Option<Side>,
    pub equal: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Ignore {
    pub space: bool,
    pub case: bool,
}

impl Ignore {
    fn key(self, text: &str) -> String {
        let text =
            if self.space { text.split_whitespace().collect::<Vec<_>>().join(" ") } else { text.to_owned() };
        if self.case { text.to_lowercase() } else { text }
    }
}

/// Which bytes differ between two versions of a line.
fn changed_words(old: &str, new: &str, ignore: Ignore) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let words =
        |text| -> Vec<(usize, &str)> { UnicodeSegmentation::split_word_bound_indices(text).collect() };
    let (old, new) = (words(old), words(new));
    let keys = |words: &[(usize, &str)]| words.iter().map(|(_, word)| ignore.key(word)).collect::<Vec<_>>();
    let range = |words: &[(usize, &str)], start: usize, len: usize| {
        let last = words[start + len - 1];
        words[start].0..last.0 + last.1.len()
    };
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for op in capture_diff_slices(Algorithm::Myers, &keys(&old), &keys(&new)) {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let (a, b) = (op.old_range(), op.new_range());
        left.extend((!a.is_empty()).then(|| range(&old, a.start, a.len())));
        right.extend((!b.is_empty()).then(|| range(&new, b.start, b.len())));
    }
    (left, right)
}

pub fn compare(old: &str, new: &str, ignore: Ignore) -> Vec<DiffRow> {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let keys = |lines: &[&str]| lines.iter().map(|line| ignore.key(line)).collect::<Vec<_>>();
    let side = |lines: &[&str], index: usize| Side {
        line: index + 1,
        text: lines[index].to_owned(),
        changed: Vec::new(),
    };
    let mut rows = Vec::new();
    for op in capture_diff_slices(Algorithm::Patience, &keys(&old), &keys(&new)) {
        let equal = matches!(op, DiffOp::Equal { .. });
        let (a, b) = (op.old_range(), op.new_range());
        for offset in 0..a.len().max(b.len()) {
            let mut left = (offset < a.len()).then(|| side(&old, a.start + offset));
            let mut right = (offset < b.len()).then(|| side(&new, b.start + offset));
            if !equal && let (Some(left), Some(right)) = (&mut left, &mut right) {
                (left.changed, right.changed) = changed_words(&left.text, &right.text, ignore);
            }
            rows.push(DiffRow { old: left, new: right, equal });
        }
    }
    rows
}

/// The changed rows with `context` rows around them, as separate parts.
pub fn hunks(rows: &[DiffRow], context: usize) -> Vec<Range<usize>> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    for index in (0..rows.len()).filter(|index| !rows[*index].equal) {
        let part = index.saturating_sub(context)..(index + context + 1).min(rows.len());
        match parts.last_mut() {
            Some(last) if last.end >= part.start => last.end = part.end,
            _ => parts.push(part),
        }
    }
    parts
}

/// The unified format that `patch` and code hosts understand.
pub fn unified(rows: &[DiffRow]) -> String {
    let mut text = String::new();
    for hunk in hunks(rows, 3) {
        let part = &rows[hunk.clone()];
        let position = |side: fn(&DiffRow) -> Option<&Side>| {
            let count = part.iter().filter_map(side).count();
            let first = part.iter().find_map(side).map(|side| side.line);
            // An empty side is positioned after the line before it.
            let line = first.unwrap_or_else(|| rows[..hunk.start].iter().filter_map(side).count());
            format!("{line},{count}")
        };
        text +=
            &format!("@@ -{} +{} @@\n", position(|row| row.old.as_ref()), position(|row| row.new.as_ref()));
        for block in part.chunk_by(|a, b| a.equal == b.equal) {
            if block[0].equal {
                block
                    .iter()
                    .filter_map(|row| row.new.as_ref())
                    .for_each(|side| text += &format!(" {}\n", side.text));
            } else {
                block
                    .iter()
                    .filter_map(|row| row.old.as_ref())
                    .for_each(|side| text += &format!("-{}\n", side.text));
                block
                    .iter()
                    .filter_map(|row| row.new.as_ref())
                    .for_each(|side| text += &format!("+{}\n", side.text));
            }
        }
    }
    text
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let read =
        |index: usize| fs::read_to_string(&job.files[index]).context("Only text files can be compared");
    let (old, new) = match job.files.len() {
        0 => (job.text.clone(), s.get("other").to_owned()),
        1 => (read(0)?, s.get("other").to_owned()),
        _ => (read(0)?, read(1)?),
    };
    let rows = compare(&old, &new, Ignore { space: s.on("ignore_space"), case: s.on("ignore_case") });
    let changed = || rows.iter().filter(|row| !row.equal);
    let (removed, added) = (
        changed().filter(|row| row.old.is_some()).count(),
        changed().filter(|row| row.new.is_some()).count(),
    );
    if removed + added == 0 {
        return Ok(Output::default().note("Both texts are the same."));
    }
    let text = unified(&rows);
    let mut position = 0;
    let marks = text.split_inclusive('\n').filter_map(|line| {
        let range = position..position + line.len();
        position = range.end;
        let tone = match line.as_bytes()[0] {
            b'-' => Tone::Bad,
            b'+' => Tone::Good,
            _ => return None,
        };
        Some(Mark { range, tone })
    });
    let marks = marks.collect();
    Ok(Output { text: Some(text), marks, ..Output::default() }
        .note(format!("{} added, {removed} removed.", counted(added, "line"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_out_changed_words() {
        let rows = compare("same\nthe red car\nend", "same\nthe blue car\nend", Ignore::default());
        assert_eq!(rows.iter().map(|row| row.equal).collect::<Vec<_>>(), [true, false, true]);
        let (old, new) = (rows[1].old.as_ref().unwrap(), rows[1].new.as_ref().unwrap());
        assert_eq!((&old.text[old.changed[0].clone()], &new.text[new.changed[0].clone()]), ("red", "blue"));
    }

    #[test]
    fn ignores_what_it_is_told_to() {
        let same = |ignore| compare("a  b", "A b", ignore).iter().all(|row| row.equal);
        assert!(same(Ignore { space: true, case: true }));
        assert!(!same(Ignore { space: true, case: false }));
    }

    #[test]
    fn writes_the_unified_format() {
        let old: String = (1..=9).map(|n| format!("{n}\n")).collect();
        let rows = compare(&old, &old.replace("5\n", "5\nnew\n"), Ignore::default());
        assert_eq!(unified(&rows), "@@ -3,6 +3,7 @@\n 3\n 4\n 5\n+new\n 6\n 7\n 8\n");
        assert_eq!(unified(&compare("", "a", Ignore::default())), "@@ -0,0 +1,1 @@\n+a\n");
    }
}
