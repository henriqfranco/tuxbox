//! Brightness, contrast and volume of displays.

use std::{fs, path::Path};

use anyhow::{Context, Result, bail};

use crate::{
    engine::DDCUTIL,
    job::Monitor,
    tool::{Board, Item, ItemControl},
    tools::output,
};

pub static BOARD: Board = Board { note: "", load, set };

/// What monitors call their controls.
const CONTROLS: [(&str, &str); 3] = [("10", "Brightness"), ("12", "Contrast"), ("62", "Volume")];
const BACKLIGHTS: &str = "/sys/class/backlight";

fn ddcutil(args: &[&str]) -> Result<String> {
    let text = Monitor::default().exec(DDCUTIL.command()?.args(args))?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// `(bus, name)` of each display in the output of `ddcutil detect --terse`.
fn parse_displays(text: &str) -> Vec<(String, String)> {
    let mut displays = Vec::new();
    for part in text.split("\n\n").filter(|part| part.trim_start().starts_with("Display")) {
        let get = |key: &str| part.lines().find_map(|line| line.trim().strip_prefix(key)).map(str::trim);
        if let Some(bus) = get("I2C bus:").and_then(|bus| bus.strip_prefix("/dev/i2c-")) {
            // “DEL:DELL U2720Q:serial”
            let name =
                get("Monitor:").and_then(|monitor| monitor.split(':').nth(1)).filter(|name| !name.is_empty());
            displays.push((bus.to_owned(), name.unwrap_or("Display").to_owned()));
        }
    }
    displays
}

/// The current and highest value in a line such as `VCP 10 C 75 100`.
fn parse_value(text: &str, code: &str) -> Option<(f64, f64)> {
    let line = text.lines().find(|line| line.starts_with(&format!("VCP {code} ")))?;
    let mut numbers = line.split(' ').skip(3).map(|number| number.parse::<f64>());
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

fn load() -> Result<Vec<Item>> {
    let slider = |id: String, group: &str, name: &str, value: f64, max: f64| Item {
        id,
        group: group.into(),
        name: name.into(),
        detail: String::new(),
        control: ItemControl::Slider {
            min: 0.0,
            max,
            step: 1.0,
            unit: if max == 100.0 { "%" } else { "" },
            value,
        },
    };
    let mut items = Vec::new();
    for entry in fs::read_dir(BACKLIGHTS).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let number =
            |file: &str| fs::read_to_string(entry.path().join(file)).ok()?.trim().parse::<f64>().ok();
        if let (Some(value), Some(max)) = (number("brightness"), number("max_brightness")) {
            items.push(slider(
                format!("backlight {name}"),
                "Built-in display",
                "Brightness",
                (value / max * 100.0).round(),
                100.0,
            ));
        }
    }
    let has_backlight = !items.is_empty();
    let detected = match ddcutil(&["detect", "--terse"]) {
        Ok(text) => text,
        // The built-in display works without ddcutil.
        Err(_) if has_backlight => return Ok(items),
        Err(error) => return Err(error),
    };
    for (bus, name) in parse_displays(&detected) {
        let mut args = vec!["--bus", &bus, "--terse", "getvcp"];
        args.extend(CONTROLS.map(|(code, _)| code));
        // Fails if one control is missing, so read the output either way.
        let result = DDCUTIL.command()?.args(&args).output()?;
        let text = String::from_utf8_lossy(&result.stdout);
        for (code, label) in CONTROLS {
            if let Some((value, max)) = parse_value(&text, code).filter(|(_, max)| *max > 0.0) {
                items.push(slider(format!("{bus} {code}"), &name, label, value, max));
            }
        }
    }
    if items.is_empty() {
        bail!(
            "No display answered. Turn on DDC/CI in the display’s own menu. \
             If it’s on already, allow your account to reach displays with “sudo usermod -aG i2c $USER”, then log in again"
        );
    }
    Ok(items)
}

fn set(id: &str, value: &str) -> Result<()> {
    let value: f64 = value.parse().context("Not a number")?;
    let (target, code) = id.split_once(' ').context("There is no such control")?;
    if target == "backlight" {
        let folder = Path::new(BACKLIGHTS).join(code);
        let max: f64 = fs::read_to_string(folder.join("max_brightness"))?.trim().parse()?;
        // Never all the way down, or a laptop screen goes black.
        let level = format!("{:.0}", (value / 100.0 * max).max(1.0));
        let session = "/org/freedesktop/login1/session/auto";
        let args = [
            "call",
            "org.freedesktop.login1",
            session,
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            "backlight",
            code,
            &level,
        ];
        return output("busctl", &args).map(drop);
    }
    ddcutil(&["--bus", target, "--noverify", "setvcp", code, &format!("{value:.0}")]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ddcutil() {
        let text = "Display 1\n   I2C bus:  /dev/i2c-5\n   DRM connector: card1-DP-1\n   Monitor:  DEL:DELL U2720Q:ABC\n\nInvalid display\n   I2C bus:  /dev/i2c-6\n";
        assert_eq!(parse_displays(text), [("5".to_owned(), "DELL U2720Q".to_owned())]);
        let values = "VCP 10 C 75 100\nVCP 62 ERR\n";
        assert_eq!((parse_value(values, "10"), parse_value(values, "62")), (Some((75.0, 100.0)), None));
    }
}
