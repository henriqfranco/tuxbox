//! Batteries and staying awake.

use std::{
    fs,
    path::Path,
    process::{Child, Stdio},
};

use anyhow::{Context, Result};

use super::desktop::is_gnome;
use crate::{
    engine::{command, which},
    job::{Output, Tone},
};

const SUPPLIES: &str = "/sys/class/power_supply";

fn supplies(root: &Path) -> Vec<impl Fn(&str) -> Option<String> + use<>> {
    let entries = fs::read_dir(root).into_iter().flatten().flatten();
    entries
        .map(|entry| {
            let folder = entry.path();
            move |name: &str| {
                fs::read_to_string(folder.join(name))
                    .ok()
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
            }
        })
        .collect()
}

fn read_batteries(root: &Path) -> Output {
    let mut result = Output::default();
    for get in supplies(root) {
        let number = |name: &str| get(name)?.parse::<f64>().ok();
        let charge = get("capacity").map(|percent| format!("{percent}%"));
        if get("type").as_deref() != Some("Battery") {
            continue;
        }
        if get("scope").as_deref() == Some("Device") {
            // Mice, keyboards and headphones.
            let low = number("capacity").is_some_and(|percent| percent < 20.0);
            let charge = charge.or_else(|| get("capacity_level")).unwrap_or_else(|| "Unknown".into());
            result = result.toned(
                get("model_name").unwrap_or_else(|| "Accessory".into()),
                charge,
                if low { Tone::Bad } else { Tone::Plain },
            );
            continue;
        }
        // Some batteries report energy, others charge.
        let full = number("energy_full").or_else(|| number("charge_full"));
        let design = number("energy_full_design").or_else(|| number("charge_full_design"));
        if let (Some(full), Some(design)) = (full, design.filter(|design| *design > 0.0)) {
            result = result.health(full / design);
        }
        if let Some(cycles) = number("cycle_count").filter(|cycles| *cycles > 0.0) {
            result = result.row("Charge cycles", format!("{cycles:.0}"));
        }
        for (label, value) in [
            ("Charge", charge),
            ("Status", get("status")),
            ("Power", number("power_now").map(|power| format!("{:.1} W", power / 1e6))),
            ("Voltage", number("voltage_now").map(|voltage| format!("{:.1} V", voltage / 1e6))),
            ("Type", get("technology").filter(|technology| technology != "Unknown")),
            ("Made by", get("manufacturer")),
            ("Model", get("model_name")),
        ] {
            if let Some(value) = value {
                result = result.row(label, value);
            }
        }
    }
    result
}

pub fn batteries() -> Result<Output> {
    Ok(read_batteries(Path::new(SUPPLIES)))
}

pub fn is_plugged_in() -> bool {
    has_power(Path::new(SUPPLIES))
}

fn has_power(root: &Path) -> bool {
    let supplies = supplies(root);
    let has_battery = supplies
        .iter()
        .any(|get| get("type").as_deref() == Some("Battery") && get("scope").as_deref() != Some("Device"));
    !has_battery || supplies.iter().any(|get| get("online").as_deref() == Some("1"))
}

/// Keeps the computer awake until dropped, or until this program ends in any way.
pub struct Awake(Child);

impl Awake {
    pub fn new(display: bool, reason: &str) -> Result<Self> {
        let mut inhibit = if is_gnome() && which("gnome-session-inhibit").is_some() {
            let mut gnome = command("gnome-session-inhibit");
            gnome.args(["--reason", reason, "--inhibit", if display { "idle:suspend" } else { "suspend" }]);
            gnome
        } else if which("kde-inhibit").is_some() {
            let mut kde = command("kde-inhibit");
            kde.args(if display { &["--power", "--screenSaver"][..] } else { &["--power"] });
            kde
        } else {
            let mut systemd = command("systemd-inhibit");
            systemd.args([
                "--who=TuxBox",
                &format!("--why={reason}"),
                if display { "--what=sleep:idle" } else { "--what=sleep" },
            ]);
            systemd
        };
        // Waits for this program, so the block is lifted even after a crash.
        inhibit.args(["tail", "--pid", &std::process::id().to_string(), "-f", "/dev/null"]);
        let child = inhibit.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        Ok(Self(child.context("Your desktop has no way to stay awake")?))
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // The program that holds the block may be a child of ours that waits for `tail`.
        command("pkill").args(["-P", &self.0.id().to_string()]).status().ok();
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_batteries() {
        let root = tempfile::tempdir().unwrap();
        let add = |name: &str, files: &[(&str, &str)]| {
            let folder = root.path().join(name);
            fs::create_dir(&folder).unwrap();
            files
                .iter()
                .for_each(|(name, value)| fs::write(folder.join(name), format!("{value}\n")).unwrap());
        };
        assert!(has_power(root.path()), "a computer without a battery always is");
        add(
            "BAT0",
            &[
                ("type", "Battery"),
                ("energy_full", "40000000"),
                ("energy_full_design", "50000000"),
                ("cycle_count", "312"),
                ("capacity", "55"),
            ],
        );
        add("mouse", &[("type", "Battery"), ("scope", "Device"), ("model_name", "MX"), ("capacity", "15")]);
        add("AC", &[("type", "Mains"), ("online", "0")]);
        assert!(!has_power(root.path()));
        let rows = read_batteries(root.path()).rows;
        let find = |label: &str| rows.iter().find(|row| row.label == label).unwrap();
        assert!(find("Health").value.starts_with("80%"));
        assert_eq!((find("Charge cycles").value.as_str(), find("MX").tone), ("312", Tone::Bad));
    }
}
