//! Apps and services that start by themselves.

use std::{collections::HashMap, env, fs, path::PathBuf};

use anyhow::{Context, Result};

use super::apps::{desktop_entry, owners, program};
use crate::{
    tool::{Board, Item, ItemControl},
    tools::output,
};

pub static BOARD: Board = Board { note: "", load, set };

/// Autostart entries by file name. Those of the user replace those of the system.
fn autostart_files() -> HashMap<String, PathBuf> {
    let system = env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    let folders = env::split_paths(&system).collect::<Vec<_>>().into_iter().rev().chain(dirs::config_dir());
    let entries =
        folders.flat_map(|folder| fs::read_dir(folder.join("autostart")).into_iter().flatten().flatten());
    entries
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .filter(|(name, _)| name.ends_with(".desktop"))
        .collect()
}

fn is_for(entry: &HashMap<&str, &str>, desktops: &str) -> bool {
    let lists = |key: &str| {
        entry.get(key).map(|list| {
            list.split(';').any(|name| !name.is_empty() && desktops.split(':').any(|desktop| desktop == name))
        })
    };
    lists("OnlyShowIn").unwrap_or(true) && !lists("NotShowIn").unwrap_or(false)
}

fn is_on(entry: &HashMap<&str, &str>) -> bool {
    entry.get("Hidden") != Some(&"true") && entry.get("X-GNOME-Autostart-enabled") != Some(&"false")
}

fn load() -> Result<Vec<Item>> {
    let desktops = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut found = Vec::new();
    for (id, path) in autostart_files() {
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let entry = desktop_entry(&text);
        if is_for(&entry, &desktops) {
            let name = entry.get("Name").copied().unwrap_or(&id).to_owned();
            let what = program(entry.get("Exec").copied().unwrap_or_default());
            found.push(("Opens when you log in", id, path, name, what, is_on(&entry)));
        }
    }
    let units = output(
        "systemctl",
        &[
            "--user",
            "list-unit-files",
            "--type=service,timer",
            "--state=enabled,masked",
            "--no-legend",
            "--plain",
        ],
    )
    .unwrap_or_default();
    let units: Vec<_> = units.lines().filter_map(|line| line.split_whitespace().next()).collect();
    let mut args = vec!["--user", "show", "--property=Id,Description,FragmentPath,UnitFileState"];
    args.extend(&units);
    let details = if units.is_empty() { String::new() } else { output("systemctl", &args)? };
    for unit in details.split("\n\n") {
        let get = |key: &str| {
            unit.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default()
        };
        if !get("Id").is_empty() {
            let id = get("Id").to_owned();
            let what = id.clone();
            found.push((
                "Runs in the background",
                id,
                get("FragmentPath").into(),
                get("Description").into(),
                what,
                get("UnitFileState") != "masked",
            ));
        }
    }
    let owners = owners(&found.iter().map(|(_, _, path, ..)| path.clone()).collect::<Vec<_>>());
    let mut items: Vec<_> = found
        .into_iter()
        .map(|(group, id, path, name, what, on)| {
            let origin = match owners.get(&path) {
                Some(package) => format!("Came with {package}"),
                None if dirs::home_dir().is_some_and(|home| path.starts_with(home)) => {
                    "Added in your home folder".into()
                }
                None => "Not from a package".into(),
            };
            Item {
                id,
                group: group.into(),
                name,
                detail: format!("{origin}. Runs {what}"),
                control: ItemControl::Switch(on),
            }
        })
        .collect();
    items.sort_by_key(|item| (item.group.clone(), item.name.to_lowercase()));
    Ok(items)
}

/// Sets `key` in the `[Desktop Entry]` part.
fn with_key(text: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let start = lines.iter().position(|line| line.trim() == "[Desktop Entry]").map_or(0, |index| index + 1);
    let end = lines[start..]
        .iter()
        .position(|line| line.starts_with('['))
        .map_or(lines.len(), |index| index + start);
    let new = format!("{key}={value}");
    match lines[start..end]
        .iter()
        .position(|line| line.split('=').next().is_some_and(|name| name.trim() == key))
    {
        Some(index) => lines[start + index] = new,
        None => lines.insert(start, new),
    }
    lines.join("\n") + "\n"
}

fn set(id: &str, value: &str) -> Result<()> {
    let on = value == "true";
    if let Some(path) = autostart_files().get(id) {
        let mut text = with_key(&fs::read_to_string(path)?, "Hidden", if on { "false" } else { "true" });
        if on && desktop_entry(&text).contains_key("X-GNOME-Autostart-enabled") {
            text = with_key(&text, "X-GNOME-Autostart-enabled", "true");
        }
        // A file of the user wins over the one of the system, which stays as it is.
        let folder = dirs::config_dir().context("You have no settings folder")?.join("autostart");
        fs::create_dir_all(&folder)?;
        return Ok(fs::write(folder.join(id), text)?);
    }
    if on {
        output("systemctl", &["--user", "unmask", id])?;
        // Units enabled for everyone start again by themselves.
        let state = output("systemctl", &["--user", "is-enabled", id]).unwrap_or_default();
        if state.trim() != "enabled" {
            output("systemctl", &["--user", "enable", id])?;
        }
    } else {
        // Disabling doesn't work for units that are enabled for everyone. Masking always does.
        output("systemctl", &["--user", "mask", id])
            .or_else(|_| output("systemctl", &["--user", "disable", id]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_one_key_in_the_right_place() {
        let text = "[Desktop Entry]\nName=A\nHidden=false\n[Desktop Action x]\nHidden=9\n";
        assert_eq!(with_key(text, "Hidden", "true"), text.replace("Hidden=false", "Hidden=true"));
        assert_eq!(
            with_key("[Desktop Entry]\nName=A\n", "Hidden", "true"),
            "[Desktop Entry]\nHidden=true\nName=A\n"
        );
    }

    #[test]
    fn respects_other_desktops() {
        let entry = |text| is_for(&desktop_entry(text), "ubuntu:GNOME");
        assert!(entry("[Desktop Entry]\n") && entry("[Desktop Entry]\nOnlyShowIn=KDE;GNOME;\n"));
        assert!(
            !entry("[Desktop Entry]\nOnlyShowIn=KDE;\n") && !entry("[Desktop Entry]\nNotShowIn=GNOME;\n")
        );
    }
}
