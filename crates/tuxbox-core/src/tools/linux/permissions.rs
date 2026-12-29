//! Permissions that apps were given through the desktop portal.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::{
    job::{Job, Output, Tone},
    tool::Choices,
    tools::output,
};

/// Tables of the permission store. Cameras and microphones share one.
pub const KINDS: Choices = &[
    ("all", "All of them"),
    ("devices", "Camera and microphone"),
    ("location", "Location"),
    ("screenshot", "Screenshots and colors"),
    ("screencast", "Screen recording"),
    ("remote-desktop", "Control of the mouse and keyboard"),
    ("notifications", "Notifications"),
    ("background", "Running in the background"),
    ("wallpaper", "Wallpaper"),
];

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";

fn call(method: &str, args: &[&str]) -> Result<Value> {
    let signature = "s".repeat(args.len());
    let mut all = vec![
        "--user",
        "--json=short",
        "call",
        STORE,
        "/org/freedesktop/impl/portal/PermissionStore",
        STORE,
        method,
        &signature,
    ];
    all.extend(args);
    let text = output("busctl", &all).context("Your desktop has no permission store")?;
    Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text)? })
}

struct Entry {
    table: &'static str,
    label: &'static str,
    id: String,
    app: String,
    value: String,
}

fn entries() -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (table, label) in &KINDS[1..] {
        // A table doesn't exist until an app asks for the first time.
        let Ok(ids) = call("List", &[table]) else { continue };
        for id in ids["data"][0].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let Ok(found) = call("Lookup", &[table, id]) else { continue };
            for (app, values) in found["data"][0].as_object().into_iter().flatten() {
                let values: Vec<_> =
                    values.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                entries.push(Entry {
                    table,
                    label,
                    id: id.to_owned(),
                    app: app.clone(),
                    value: values.join(", "),
                });
            }
        }
    }
    Ok(entries)
}

/// Apps outside of Flatpak and Snap all count as one, without a name.
fn app_name(app: &str) -> &str {
    if app.is_empty() { "Apps without a sandbox" } else { app }
}

pub fn apps() -> Vec<(String, String)> {
    let apps: BTreeSet<_> = entries().unwrap_or_default().into_iter().map(|entry| entry.app).collect();
    let named = apps.into_iter().map(|app| (format!("app:{app}"), app_name(&app).to_owned()));
    std::iter::once((String::new(), "Every app".into())).chain(named).collect()
}

pub fn reset(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut chosen = entries()?;
    chosen.retain(|entry| {
        (s.get("app").is_empty() || s.get("app") == format!("app:{}", entry.app))
            && (s.is("kind", "all") || s.is("kind", entry.table))
    });
    let mut result = Output::default();
    for entry in &chosen {
        if !job.preview {
            call("DeletePermission", &[entry.table, &entry.id, &entry.app])?;
        }
        let tone = if entry.value.contains("no") { Tone::Bad } else { Tone::Plain };
        let label = app_name(&entry.app);
        result = result.toned(
            label,
            format!("{}: {}", entry.label, if entry.value.is_empty() { "set" } else { &entry.value }),
            tone,
        );
    }
    Ok(match (chosen.len(), job.preview) {
        (0, _) => result.note("There is nothing to reset. No app was given or refused this."),
        (count, true) => result.note(format!("{count} answers are saved.")),
        (count, false) => result.note(format!("Forgot {count} answers. The apps ask again next time.")),
    })
}
