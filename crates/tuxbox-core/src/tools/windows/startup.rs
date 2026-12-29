//! Apps and services that start by themselves.

use std::{env, fs, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

use super::{company, program, run_as_admin, store_name, system_program};
use crate::tool::{Board, Item, ItemControl};

pub static BOARD: Board = Board {
    note: "Things for everyone who uses this computer need an administrator’s permission. \
           Tasks of the Task Scheduler are not in this list.",
    load,
    set,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
/// Where Windows remembers what was turned off, also when that happens in the Task Manager.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
const STORE_TASKS: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

const AT_LOGIN: &str = "Opens when you log in";

fn root(name: &str) -> &'static Key {
    if name == "HKLM" { LOCAL_MACHINE } else { CURRENT_USER }
}

/// The first byte is odd for everything that is turned off.
fn is_approved(hive: &str, kind: &str, name: &str) -> bool {
    let value = root(hive).open(format!(r"{APPROVED}\{kind}")).and_then(|key| key.get_value(name));
    value.map_or(true, |value| value.first().is_none_or(|first| first % 2 == 0))
}

fn item(id: String, group: &str, name: &str, runs: &str, on: bool) -> Item {
    let maker = company(&program(runs)).map(|company| format!("Made by {company}. ")).unwrap_or_default();
    Item {
        id,
        group: group.into(),
        name: name.into(),
        detail: format!("{maker}Runs {runs}"),
        control: ItemControl::Switch(on),
    }
}

fn load() -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for (hive, kind, path) in [("HKCU", "Run", RUN), ("HKLM", "Run", RUN), ("HKLM", "Run32", RUN_32)] {
        let Ok(key) = root(hive).open(path) else { continue };
        for (name, value) in key.values()? {
            let Ok(runs) = String::try_from(value) else { continue };
            let on = is_approved(hive, kind, &name);
            items.push(item(format!("{hive}|{kind}|{name}"), AT_LOGIN, &name, &runs, on));
        }
    }
    for (hive, place) in [("HKCU", "APPDATA"), ("HKLM", "ProgramData")] {
        let folder = PathBuf::from(env::var_os(place).unwrap_or_default());
        let folder = folder.join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        for file in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let on = is_approved(hive, "StartupFolder", &name);
            let runs = super::fix::shortcut_target(&file.path()).unwrap_or(file.path());
            let title = crate::job::stem(&file.path());
            let id = format!("{hive}|StartupFolder|{name}");
            items.push(item(id, AT_LOGIN, &title, &runs.display().to_string(), on));
        }
    }
    items.extend(store_tasks());
    items.extend(services()?);
    items.sort_by_key(|item| (item.group.clone(), item.name.to_lowercase()));
    Ok(items)
}

/// Apps from the Store have their own list. 2 stands for on, and 1 for turned off by the user.
fn store_tasks() -> Vec<Item> {
    let mut items = Vec::new();
    let Ok(families) = CURRENT_USER.open(STORE_TASKS) else { return items };
    for family in families.keys().into_iter().flatten() {
        let Ok(app) = families.open(&family) else { continue };
        for task in app.keys().into_iter().flatten() {
            let state = app.open(&task).ok().filter(|key| key.get_u32("UserEnabledStartupOnce").is_ok());
            let Some(state) = state.and_then(|key| key.get_u32("State").ok()) else { continue };
            items.push(Item {
                id: format!(r"store|{family}\{task}"),
                group: AT_LOGIN.into(),
                name: store_name(&family),
                detail: "From the Microsoft Store".into(),
                control: ItemControl::Switch(state == 2),
            });
        }
    }
    items
}

/// Services that start with the computer and don't belong to Windows.
fn services() -> Result<Vec<Item>> {
    const AUTOMATIC: u32 = 2;
    const DISABLED: u32 = 4;
    let all = LOCAL_MACHINE.open(SERVICES)?;
    let windows = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    let service = |id: String| {
        let entry = all.open(&id).ok()?;
        // Drivers have other types.
        let is_program = entry.get_u32("Type").ok()? & 0x30 != 0;
        let start = entry.get_u32("Start").ok().filter(|start| matches!(*start, AUTOMATIC | DISABLED))?;
        let runs = entry.get_string("ImagePath").ok()?;
        let path = program(&runs).to_string_lossy().to_lowercase();
        // Defender is a part of Windows, even if it is somewhere else.
        if !is_program || path.starts_with(&windows) || path.contains(r"\windows defender\") {
            return None;
        }
        let name = entry.get_string("DisplayName").ok().filter(|name| !name.starts_with('@'));
        let name = name.unwrap_or_else(|| id.clone());
        Some(item(format!("service||{id}"), "Runs in the background", &name, &runs, start == AUTOMATIC))
    };
    Ok(all.keys()?.filter_map(service).collect())
}

fn set(id: &str, value: &str) -> Result<()> {
    let on = value == "true";
    if let Some(task) = id.strip_prefix("store|") {
        let key = CURRENT_USER.options().write().open(format!(r"{STORE_TASKS}\{task}"))?;
        return Ok(key.set_u32("State", if on { 2 } else { 1 })?);
    }
    let mut parts = id.splitn(3, '|');
    let (Some(hive), Some(kind), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
        bail!("There is no such item")
    };
    // The name becomes a part of a command that runs with an administrator's rights.
    let is_plain = !name.contains('"') && !name.ends_with('\\') && !name.contains(char::is_control);
    if hive == "service" {
        ensure!(
            is_plain && LOCAL_MACHINE.open(format!(r"{SERVICES}\{name}")).is_ok(),
            "There is no such service"
        );
        let start = if on { "auto" } else { "disabled" };
        return run_as_admin(&system_program("sc.exe"), &format!("config \"{name}\" start= {start}"));
    }
    ensure!(matches!(kind, "Run" | "Run32" | "StartupFolder"), "There is no such item");
    let state = [if on { 2 } else { 3 }, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    if hive == "HKCU" {
        let key = CURRENT_USER.create(format!(r"{APPROVED}\{kind}"))?;
        return Ok(key.set_bytes(name, Type::Bytes, &state)?);
    }
    ensure!(hive == "HKLM" && is_plain, "This item can only be changed in the Task Manager");
    let state = crate::engine::hex(&state);
    let args = format!(r#"add "HKLM\{APPROVED}\{kind}" /v "{name}" /t REG_BINARY /d {state} /f"#);
    run_as_admin(&system_program("reg.exe"), &args).context("The item stays as it was")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_items_off_and_on() {
        let name = format!("TuxBox test {}", std::process::id());
        let run = CURRENT_USER.create(RUN).unwrap();
        run.set_string(&name, r#""C:\Windows\System32\notepad.exe" /x"#).unwrap();
        let id = format!("HKCU|Run|{name}");
        let is_on = || {
            let item = load().unwrap().into_iter().find(|item| item.id == id).unwrap();
            item.control == ItemControl::Switch(true)
        };
        assert!(is_on());
        set(&id, "false").unwrap();
        assert!(!is_on());
        set(&id, "true").unwrap();
        assert!(is_on());
        run.remove_value(&name).unwrap();
        CURRENT_USER.create(format!(r"{APPROVED}\Run")).unwrap().remove_value(&name).unwrap();
        assert!(set("service||a\" & calc", "false").is_err());
    }
}
