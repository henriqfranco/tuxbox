//! Permissions that Windows asked you about.

use std::collections::BTreeMap;

use anyhow::Result;
use windows_registry::CURRENT_USER;

use super::store_name;
use crate::{
    job::{Job, Output, Tone},
    tool::Choices,
};

pub const KINDS: Choices = &[
    ("all", "All of them"),
    ("webcam", "Camera"),
    ("microphone", "Microphone"),
    ("location", "Location"),
    ("graphicsCaptureProgrammatic", "Screenshots and recordings"),
    ("userNotificationListener", "Reading your notifications"),
    ("userAccountInformation", "Your name and picture"),
    ("contacts", "Contacts"),
    ("appointments", "Calendar"),
    ("email", "Email"),
    ("phoneCallHistory", "Phone calls"),
    ("documentsLibrary", "Documents"),
    ("picturesLibrary", "Pictures"),
    ("videosLibrary", "Videos"),
    ("musicLibrary", "Music"),
    ("broadFileSystemAccess", "All your files"),
    ("radios", "Turning Bluetooth and Wi-Fi on and off"),
];

const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

struct Entry {
    kind: &'static str,
    label: &'static str,
    app: String,
    allowed: bool,
}

/// Every app that got an answer. Programs from outside the Store share a single one, so they are left out.
fn entries(store: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (kind, label) in &KINDS[1..] {
        let Ok(key) = CURRENT_USER.open(format!(r"{store}\{kind}")) else { continue };
        for app in key.keys().into_iter().flatten() {
            let answer = key.open(&app).and_then(|key| key.get_string("Value")).unwrap_or_default();
            if app != "NonPackaged" && matches!(answer.as_str(), "Allow" | "Deny") {
                entries.push(Entry { kind, label, app, allowed: answer == "Allow" });
            }
        }
    }
    entries
}

pub fn apps() -> Vec<(String, String)> {
    let apps: BTreeMap<_, _> =
        entries(STORE).into_iter().map(|entry| (store_name(&entry.app), entry.app)).collect();
    let named = apps.into_iter().map(|(name, app)| (format!("app:{app}"), name));
    std::iter::once((String::new(), "Every app".into())).chain(named).collect()
}

pub fn reset(job: &Job) -> Result<Output> {
    reset_in(STORE, job)
}

fn reset_in(store: &str, job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut chosen = entries(store);
    chosen.retain(|entry| {
        (s.get("app").is_empty() || s.get("app") == format!("app:{}", entry.app))
            && (s.is("kind", "all") || s.is("kind", entry.kind))
    });
    let mut result = Output::default();
    for Entry { kind, label, app, allowed } in &chosen {
        if !job.preview {
            let key = CURRENT_USER.options().write().open(format!(r"{store}\{kind}\{app}"))?;
            key.set_string("Value", "Prompt")?;
        }
        let (answer, tone) = if *allowed { ("allowed", Tone::Plain) } else { ("refused", Tone::Bad) };
        result = result.toned(store_name(app), format!("{label}: {answer}"), tone);
    }
    let note = match (chosen.len(), job.preview) {
        (0, _) => "There is nothing to reset. No app was given or refused this.".into(),
        (count, true) => format!("{count} answers are saved."),
        (count, false) => format!("Forgot {count} answers. The apps ask again next time."),
    };
    Ok(result.note(format!(
        "{note} Programs from outside the Microsoft Store don’t ask one by one. You find them in the Windows settings."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgets_answers() {
        let store = format!(r"Software\TuxBox test {}", std::process::id());
        let camera = CURRENT_USER.create(format!(r"{store}\webcam\Maker.PhotoApp_x")).unwrap();
        camera.set_string("Value", "Deny").unwrap();
        let program = CURRENT_USER.create(format!(r"{store}\webcam\NonPackaged")).unwrap();
        program.set_string("Value", "Allow").unwrap();
        let out = tempfile::tempdir().unwrap();
        let job = Job::for_test("reset-permissions", &[("kind", "webcam")], out.path());
        let output = reset_in(&store, &job).unwrap();
        assert_eq!((output.rows.len(), output.rows[0].label.as_str()), (1, "Photo App"));
        assert_eq!(camera.get_string("Value").unwrap(), "Prompt");
        assert_eq!(program.get_string("Value").unwrap(), "Allow");
        CURRENT_USER.remove_tree(&store).unwrap();
    }
}
