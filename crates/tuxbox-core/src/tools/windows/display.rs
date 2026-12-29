//! Brightness, contrast and volume of displays.

use anyhow::{Context, Result, ensure};
use windows::Win32::{
    Devices::Display::{
        DestroyPhysicalMonitors, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
        GetVCPFeatureAndVCPFeatureReply, PHYSICAL_MONITOR, SetVCPFeature,
    },
    Graphics::Gdi::HMONITOR,
};
use windows_capture::monitor::Monitor as Screen;

use super::system_program;
use crate::{
    engine::command,
    job::Monitor,
    tool::{Board, Item, ItemControl},
};

pub static BOARD: Board = Board { note: "", load, set };

/// What monitors call their controls.
const CONTROLS: [(u8, &str); 3] = [(0x10, "Brightness"), (0x12, "Contrast"), (0x62, "Volume")];

/// Calls `run` with every external display and its name.
fn each_display(mut run: impl FnMut(usize, &str, &PHYSICAL_MONITOR)) {
    let mut index = 0;
    for screen in Screen::enumerate().unwrap_or_default() {
        let name = screen.name().ok().filter(|name| !name.is_empty()).unwrap_or_else(|| "Display".into());
        let screen = HMONITOR(screen.as_raw_hmonitor());
        // SAFETY: the list has the length that Windows gave, and is released at the end.
        unsafe {
            let mut count = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(screen, &mut count).is_err() {
                continue;
            }
            let mut displays = vec![PHYSICAL_MONITOR::default(); count as usize];
            if GetPhysicalMonitorsFromHMONITOR(screen, &mut displays).is_err() {
                continue;
            }
            for display in &displays {
                run(index, &name, display);
                index += 1;
            }
            DestroyPhysicalMonitors(&displays).ok();
        }
    }
}

/// Runs a line of PowerShell, the only way to the brightness of built-in displays.
fn powershell(script: &str) -> Result<String> {
    let mut shell = command(system_program(r"WindowsPowerShell\v1.0\powershell.exe"));
    let text = Monitor::default().exec(shell.args(["-NoProfile", "-NonInteractive", "-Command", script]))?;
    Ok(String::from_utf8_lossy(&text).trim().to_owned())
}

const BUILT_IN: &str = "built-in";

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
    let script = "(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness).CurrentBrightness";
    if let Some(value) = powershell(script).ok().and_then(|text| text.lines().next()?.trim().parse().ok()) {
        items.push(slider(BUILT_IN.into(), "Built-in display", "Brightness", value, 100.0));
    }
    each_display(|index, name, display| {
        for (code, label) in CONTROLS {
            let (mut value, mut max) = (0, 0);
            let handle = display.hPhysicalMonitor;
            // SAFETY: Windows fills in both numbers. The structure can be unaligned, so its handle was copied.
            let answer =
                unsafe { GetVCPFeatureAndVCPFeatureReply(handle, code, None, &mut value, Some(&mut max)) };
            if answer != 0 && max > 0 {
                items.push(slider(format!("{index} {code}"), name, label, value.into(), max.into()));
            }
        }
    });
    ensure!(!items.is_empty(), "No display answered. Turn on DDC/CI in the display’s own menu");
    Ok(items)
}

fn set(id: &str, value: &str) -> Result<()> {
    let value: f64 = value.parse().context("Not a number")?;
    if id == BUILT_IN {
        let script = format!(
            "Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods | \
             Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{ Timeout = 0; Brightness = {:.0} }}",
            value.clamp(0.0, 100.0)
        );
        return powershell(&script).map(drop);
    }
    let (wanted, code) = id.split_once(' ').context("There is no such control")?;
    let (wanted, code): (usize, u8) = (wanted.parse()?, code.parse()?);
    let mut answer = 0;
    each_display(|index, _, display| {
        if index == wanted {
            // SAFETY: the handle is good while this runs.
            answer = unsafe { SetVCPFeature(display.hPhysicalMonitor, code, value as u32) };
        }
    });
    ensure!(answer != 0, "The display didn’t answer");
    Ok(())
}
