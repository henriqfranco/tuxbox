//! What stands in the way of an app, and what was done about it.

use anyhow::Result;

use crate::job::{Output, Tone};

pub struct Report {
    pub output: Output,
    /// Whether to repair what can be repaired.
    pub repair: bool,
    problems: usize,
}

impl Report {
    pub fn new(repair: bool) -> Self {
        Self { output: Output::default(), repair, problems: 0 }
    }

    pub fn good(&mut self, label: &str, value: impl Into<String>) {
        self.output = std::mem::take(&mut self.output).toned(label, value, Tone::Good);
    }

    pub fn bad(&mut self, label: &str, value: impl Into<String>) {
        self.problems += 1;
        self.output = std::mem::take(&mut self.output).toned(label, value, Tone::Bad);
    }

    pub fn fix(
        &mut self,
        label: &str,
        problem: &str,
        solution: &str,
        repair: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.repair {
            repair()?;
            self.good(label, format!("Fixed: {solution}"));
        } else {
            self.bad(label, format!("{problem}. TuxBox can fix this"));
        }
        Ok(())
    }

    /// Everything that was found, and what it means.
    pub fn finish(self) -> Output {
        let note = match self.problems {
            0 if self.repair => "The app should open now.",
            0 => "Nothing stands in the way of this app.",
            _ if self.repair => "Some things need your help. See above.",
            _ => "This is why the app doesn’t open.",
        };
        self.output.note(note)
    }
}
