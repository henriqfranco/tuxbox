//! Desktop settings that GNOME keeps in GSettings.

use std::{collections::HashMap, env, fs, thread, time::Duration};

use anyhow::{Context, Result, ensure};

use super::power::Awake;
use crate::{
    engine::data_dir,
    job::{Job, Output},
    tool::{Board, Choices, Item, ItemControl},
    tools::output,
};

pub fn is_gnome() -> bool {
    env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|desktop| desktop.split(':').any(|name| name.eq_ignore_ascii_case("gnome")))
}

#[derive(Clone, Copy)]
enum Kind {
    /// The values for on and off, as GSettings writes them.
    Switch(&'static str, &'static str),
    /// From, to, step and unit.
    Slider(f64, f64, f64, &'static str),
    Choice(Choices),
}

struct Preference {
    group: &'static str,
    name: &'static str,
    detail: &'static str,
    schema: &'static str,
    key: &'static str,
    kind: Kind,
}

const ON: Kind = Kind::Switch("true", "false");
const OFF: Kind = Kind::Switch("false", "true");

const fn preference(
    group: &'static str,
    name: &'static str,
    detail: &'static str,
    schema: &'static str,
    key: &'static str,
    kind: Kind,
) -> Preference {
    Preference { group, name, detail, schema, key, kind }
}

const DOCK: &str = "org.gnome.shell.extensions.dash-to-dock";
const ICONS: &str = "org.gnome.shell.extensions.ding";
const INTERFACE: &str = "org.gnome.desktop.interface";
const WINDOWS: &str = "org.gnome.desktop.wm.preferences";
const MUTTER: &str = "org.gnome.mutter";
const FILES: &str = "org.gnome.nautilus.preferences";
const CHOOSER: &str = "org.gtk.gtk4.Settings.FileChooser";
const POINTER: &str = "org.gnome.desktop.peripherals.mouse";
const TOUCHPAD: &str = "org.gnome.desktop.peripherals.touchpad";

const HIDDEN_SETTINGS: &[Preference] = &[
    preference(
        "Dock",
        "Click an app again to minimize it",
        "",
        DOCK,
        "click-action",
        Kind::Switch("'minimize-or-previews'", "'focus-or-appspread'"),
    ),
    preference("Dock", "Show the Trash", "", DOCK, "show-trash", ON),
    preference("Dock", "Show connected drives", "", DOCK, "show-mounts", ON),
    preference("Dock", "Stretch to the edges of the screen", "", DOCK, "extend-height", ON),
    preference("Dock", "Icon size", "", DOCK, "dash-max-icon-size", Kind::Slider(16.0, 64.0, 4.0, "px")),
    preference("Desktop", "Show your home folder", "", ICONS, "show-home", ON),
    preference("Desktop", "Show the Trash", "", ICONS, "show-trash", ON),
    preference("Windows", "New windows open in the center", "", MUTTER, "center-new-windows", ON),
    preference(
        "Windows",
        "Dialogs move on their own",
        "Instead of being attached to their window",
        MUTTER,
        "attach-modal-dialogs",
        OFF,
    ),
    preference(
        "Windows",
        "Minimize and maximize buttons",
        "",
        WINDOWS,
        "button-layout",
        Kind::Switch("':minimize,maximize,close'", "':close'"),
    ),
    preference(
        "Windows",
        "Middle-click a title bar to minimize",
        "",
        WINDOWS,
        "action-middle-click-titlebar",
        Kind::Switch("'minimize'", "'none'"),
    ),
    preference(
        "Windows",
        "Resize with Super and the right mouse button",
        "",
        WINDOWS,
        "resize-with-right-button",
        ON,
    ),
    preference(
        "Windows",
        "Focus follows the mouse",
        "The window under the pointer gets what you type",
        WINDOWS,
        "focus-mode",
        Kind::Switch("'sloppy'", "'click'"),
    ),
    preference("Windows", "Workspaces span all displays", "", MUTTER, "workspaces-only-on-primary", OFF),
    preference("Top bar", "Seconds in the clock", "", INTERFACE, "clock-show-seconds", ON),
    preference("Top bar", "Weekday in the clock", "", INTERFACE, "clock-show-weekday", ON),
    preference(
        "Top bar",
        "Week numbers in the calendar",
        "",
        "org.gnome.desktop.calendar",
        "show-weekdate",
        ON,
    ),
    preference("Top bar", "Battery percentage", "", INTERFACE, "show-battery-percentage", ON),
    preference(
        "Files",
        "Folders before files",
        "Also in Open and Save windows",
        CHOOSER,
        "sort-directories-first",
        ON,
    ),
    preference(
        "Files",
        "Show hidden files",
        "Files whose names start with a dot",
        CHOOSER,
        "show-hidden",
        ON,
    ),
    preference("Files", "Offer to create links", "In the right-click menu", FILES, "show-create-link", ON),
    preference(
        "Files",
        "Offer to delete permanently",
        "In the right-click menu, without the Trash",
        FILES,
        "show-delete-permanently",
        ON,
    ),
    preference(
        "Files",
        "Open drives when they are connected",
        "",
        "org.gnome.desktop.media-handling",
        "automount-open",
        ON,
    ),
    preference(
        "Look and sound",
        "Animations",
        "Turn off for a snappier desktop",
        INTERFACE,
        "enable-animations",
        ON,
    ),
    preference("Look and sound", "Show the pointer when you press Ctrl", "", INTERFACE, "locate-pointer", ON),
    preference("Look and sound", "Hot corner opens the overview", "", INTERFACE, "enable-hot-corners", ON),
    preference(
        "Look and sound",
        "Text size",
        "",
        INTERFACE,
        "text-scaling-factor",
        Kind::Slider(0.75, 2.0, 0.05, "×"),
    ),
    preference(
        "Look and sound",
        "Volume above 100%",
        "For quiet videos. It can distort",
        "org.gnome.desktop.sound",
        "allow-volume-above-100-percent",
        ON,
    ),
    preference("Look and sound", "Alert sounds", "", "org.gnome.desktop.sound", "event-sounds", ON),
    preference(
        "Privacy",
        "Remember recent files",
        "",
        "org.gnome.desktop.privacy",
        "remember-recent-files",
        ON,
    ),
    preference(
        "Privacy",
        "Show notifications on the lock screen",
        "",
        "org.gnome.desktop.notifications",
        "show-in-lock-screen",
        ON,
    ),
];

const ACCELERATION: Choices = &[("'default'", "Automatic"), ("'flat'", "Off"), ("'adaptive'", "On")];

const MOUSE_SETTINGS: &[Preference] = &[
    preference(
        "Mouse",
        "Natural scrolling",
        "Content follows the wheel, as on a phone",
        POINTER,
        "natural-scroll",
        ON,
    ),
    preference("Mouse", "Pointer speed", "", POINTER, "speed", Kind::Slider(-1.0, 1.0, 0.05, "")),
    preference(
        "Mouse",
        "Acceleration",
        "Off moves the pointer exactly as far as your hand",
        POINTER,
        "accel-profile",
        Kind::Choice(ACCELERATION),
    ),
    preference("Mouse", "Press both buttons for a middle click", "", POINTER, "middle-click-emulation", ON),
    preference("Mouse", "Left-handed", "Swaps the buttons", POINTER, "left-handed", ON),
    preference(
        "Mouse",
        "Time for a double click",
        "",
        POINTER,
        "double-click",
        Kind::Slider(100.0, 1000.0, 50.0, "ms"),
    ),
    preference(
        "Mouse",
        "Middle click pastes",
        "Turn off if you paste by accident",
        INTERFACE,
        "gtk-enable-primary-paste",
        ON,
    ),
    preference("Mouse", "Pointer size", "", INTERFACE, "cursor-size", Kind::Slider(16.0, 96.0, 8.0, "px")),
    preference("Touchpad", "Natural scrolling", "Set apart from the mouse", TOUCHPAD, "natural-scroll", ON),
    preference("Touchpad", "Pointer speed", "", TOUCHPAD, "speed", Kind::Slider(-1.0, 1.0, 0.05, "")),
    preference("Touchpad", "Tap to click", "", TOUCHPAD, "tap-to-click", ON),
    preference("Touchpad", "Ignore touches while typing", "", TOUCHPAD, "disable-while-typing", ON),
];

pub static HIDDEN: Board =
    Board { note: "", load: || load(HIDDEN_SETTINGS), set: |id, value| set(HIDDEN_SETTINGS, id, value) };
pub static MOUSE: Board = Board {
    note: "GNOME has no setting for wheel speed or smooth scrolling, so those can’t be changed here.",
    load: || load(MOUSE_SETTINGS),
    set: |id, value| set(MOUSE_SETTINGS, id, value),
};

/// Everything GSettings knows, as `schema key` to value.
fn all_values() -> Result<HashMap<String, String>> {
    let list = output("gsettings", &["list-recursively"]).context("These settings need the GNOME desktop")?;
    let entry = |line: &str| {
        let mut parts = line.splitn(3, ' ');
        Some((format!("{} {}", parts.next()?, parts.next()?), parts.next()?.to_owned()))
    };
    Ok(list.lines().filter_map(entry).collect())
}

fn load(preferences: &[Preference]) -> Result<Vec<Item>> {
    let values = all_values()?;
    let item = |p: &Preference| {
        let id = format!("{} {}", p.schema, p.key);
        // Settings of extensions that aren't installed don't exist.
        let value = values.get(&id)?;
        let control = match p.kind {
            // Several values can mean “off”, but only one is what this switch turns on.
            Kind::Switch(on, _) if p.key == "button-layout" => {
                ItemControl::Switch(on.contains("minimize") && value.contains("minimize"))
            }
            Kind::Switch(on, _) => ItemControl::Switch(value == on),
            Kind::Slider(min, max, step, unit) => {
                let value = value.rsplit(' ').next()?.parse().ok()?;
                ItemControl::Slider { min, max, step, unit, value }
            }
            Kind::Choice(choices) => ItemControl::Choice { choices, value: value.clone() },
        };
        Some(Item { id, group: p.group.into(), name: p.name.into(), detail: p.detail.into(), control })
    };
    let items: Vec<_> = preferences.iter().filter_map(item).collect();
    ensure!(!items.is_empty(), "These settings need the GNOME desktop");
    Ok(items)
}

fn set(preferences: &[Preference], id: &str, value: &str) -> Result<()> {
    let preference = preferences
        .iter()
        .find(|p| format!("{} {}", p.schema, p.key) == id)
        .context("There is no such setting")?;
    let value = match preference.kind {
        Kind::Switch(on, off) => {
            if value == "true" {
                on
            } else {
                off
            }
        }
        _ => value,
    };
    output("gsettings", &["set", preference.schema, preference.key, value]).map(drop)
}

/// What presentation mode changed, so it can be put back even after a crash.
fn saved_state() -> std::path::PathBuf {
    data_dir().join("presentation.json")
}

/// Puts the desktop back the way it was before presentation mode.
pub fn restore() -> Result<()> {
    let Ok(text) = fs::read_to_string(saved_state()) else { return Ok(()) };
    let changes: Vec<[String; 3]> = serde_json::from_str(&text)?;
    for [schema, key, value] in &changes {
        output("gsettings", &["set", schema, key, value])?;
    }
    Ok(fs::remove_file(saved_state())?)
}

/// `'a'` removed from `['a', 'b']`.
fn without(list: &str, name: &str) -> String {
    let items = list.trim_matches(['[', ']']).split(", ").filter(|item| item.trim_matches('\'') != name);
    format!("[{}]", items.collect::<Vec<_>>().join(", "))
}

pub fn present(job: &Job) -> Result<Output> {
    let s = &job.settings;
    restore()?;
    let values = all_values()?;
    let mut changes: Vec<(&str, &str, String)> = Vec::new();
    if s.on("icons")
        && let Some(list) = values.get("org.gnome.shell enabled-extensions")
    {
        changes.push(("org.gnome.shell", "enabled-extensions", without(list, "ding@rastersoft.com")));
    }
    if s.on("dock") {
        for (key, value) in [("dock-fixed", "false"), ("intellihide", "false"), ("autohide", "true")] {
            changes.push((DOCK, key, value.into()));
        }
    }
    if s.on("notifications") {
        changes.push(("org.gnome.desktop.notifications", "show-banners", "false".into()));
    }
    changes.retain(|(schema, key, _)| values.contains_key(&format!("{schema} {key}")));
    let before: Vec<_> =
        changes.iter().map(|(schema, key, _)| [schema, *key, &values[&format!("{schema} {key}")]]).collect();
    fs::create_dir_all(data_dir())?;
    fs::write(saved_state(), serde_json::to_string(&before)?)?;
    let _awake = if s.on("awake") { Some(Awake::new(true, "Presentation Mode is on")?) } else { None };
    let applied = changes
        .iter()
        .try_for_each(|(schema, key, value)| output("gsettings", &["set", schema, key, value]).map(drop));
    if applied.is_ok() {
        job.monitor.message("Presenting. Stop when you’re done");
        while !job.monitor.is_cancelled() {
            thread::sleep(Duration::from_millis(200));
        }
    }
    restore()?;
    applied?;
    Ok(Output::default().note("Your desktop is back the way it was."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_one_extension_off_the_list() {
        assert_eq!(without("['a@x', 'b@y']", "a@x"), "['b@y']");
        assert_eq!(without("['a@x']", "a@x"), "[]");
    }

    #[test]
    fn every_setting_is_listed_once() {
        for list in [HIDDEN_SETTINGS, MOUSE_SETTINGS] {
            let ids: std::collections::HashSet<_> = list.iter().map(|p| (p.schema, p.key)).collect();
            assert_eq!(ids.len(), list.len());
        }
    }
}
