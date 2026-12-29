//! Batteries and staying awake.

use std::{fs, marker::PhantomData};

use anyhow::{Result, ensure};
use windows::{
    Devices::Enumeration::{DeviceInformation, DeviceInformationKind},
    Foundation::IReference,
    Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, SYSTEM_POWER_STATUS,
        SetThreadExecutionState,
    },
    core::{HSTRING, Interface},
};
use windows_collections::IIterable;

use super::{elements, system_program, text_in};
use crate::{
    engine::command,
    job::{Monitor, Output, Tone},
};

const NO_BATTERY: u8 = 128;

fn status() -> Option<SYSTEM_POWER_STATUS> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: Windows fills in the status.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    Some(status)
}

/// What Windows knows about the wear of the batteries. Its report has capacities in mWh.
fn read_report(report: &str, mut result: Output) -> Output {
    for battery in elements(report, "Battery") {
        let number = |name: &str| text_in(battery, name)?.parse::<f64>().ok();
        let design = number("DesignCapacity").filter(|design| *design > 0.0);
        if let (Some(full), Some(design)) = (number("FullChargeCapacity"), design) {
            result = result.health(full / design);
        }
        if let Some(cycles) = number("CycleCount").filter(|cycles| *cycles > 0.0) {
            result = result.row("Charge cycles", format!("{cycles:.0}"));
        }
        for (label, name) in [("Type", "Chemistry"), ("Made by", "Manufacturer"), ("Model", "Id")] {
            if let Some(value) = text_in(battery, name).filter(|value| !value.is_empty()) {
                result = result.row(label, value);
            }
        }
    }
    result
}

/// Mice, keyboards and headphones that say how much they have left.
fn accessories() -> windows::core::Result<Vec<(String, u8)>> {
    const CHARGE: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";
    const CONNECTED: &str = "{83DA6326-97A6-4088-9453-A1923F573B29} 15";
    let wanted: IIterable<HSTRING> = vec![HSTRING::from(CHARGE), HSTRING::from(CONNECTED)].into();
    let bluetooth = HSTRING::from("System.Devices.DeviceInstanceId:~<\"BTH\"");
    let kind = DeviceInformationKind::Device;
    let devices =
        DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&bluetooth, &wanted, kind)?;
    let mut found = Vec::new();
    for device in devices.join()? {
        let values = device.Properties()?;
        let get = |name: &str| values.Lookup(&HSTRING::from(name)).ok();
        let charge = get(CHARGE).and_then(|value| value.cast::<IReference<u8>>().ok()?.Value().ok());
        let connected = get(CONNECTED).and_then(|value| value.cast::<IReference<bool>>().ok()?.Value().ok());
        if let (Some(charge), Some(true)) = (charge, connected) {
            found.push((device.Name()?.to_string(), charge));
        }
    }
    Ok(found)
}

pub fn batteries() -> Result<Output> {
    let mut result = Output::default();
    if let Some(status) = status().filter(|status| status.BatteryFlag & NO_BATTERY == 0) {
        let work = tempfile::tempdir()?;
        let file = work.path().join("battery.xml");
        let mut powercfg = command(system_program("powercfg.exe"));
        powercfg.args(["/batteryreport", "/xml", "/output"]).arg(&file);
        // Without a report there is still the charge.
        if Monitor::default().exec(&mut powercfg).is_ok() {
            result = read_report(&fs::read_to_string(&file)?, result);
        }
        if status.BatteryLifePercent <= 100 {
            result = result.row("Charge", format!("{}%", status.BatteryLifePercent));
        }
        result = result.row("Status", if status.ACLineStatus == 1 { "Plugged in" } else { "Discharging" });
    }
    for (name, charge) in accessories().unwrap_or_default() {
        result = result.toned(name, format!("{charge}%"), if charge < 20 { Tone::Bad } else { Tone::Plain });
    }
    Ok(result)
}

pub fn is_plugged_in() -> bool {
    status().is_none_or(|status| status.ACLineStatus != 0 || status.BatteryFlag & NO_BATTERY != 0)
}

/// Keeps the computer awake until dropped, or until this program ends in any way.
/// Windows ties it to the thread, so it can't move to another one.
pub struct Awake(PhantomData<*const ()>);

impl Awake {
    pub fn new(display: bool, _: &str) -> Result<Self> {
        let screen = if display { ES_DISPLAY_REQUIRED } else { Default::default() };
        // SAFETY: only changes a state of this thread.
        let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | screen) };
        ensure!(before.0 != 0, "Windows didn’t allow the computer to stay awake");
        Ok(Self(PhantomData))
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_battery_report() {
        let report = "<BatteryReport><Batteries><Battery><Id>DELL X</Id><Manufacturer>BYD</Manufacturer>\
                      <Chemistry>LiP</Chemistry><DesignCapacity>50000</DesignCapacity>\
                      <FullChargeCapacity>40000</FullChargeCapacity><CycleCount>312</CycleCount></Battery></Batteries>\
                      <RecentUsage><UsageEntry/></RecentUsage></BatteryReport>";
        let rows = read_report(report, Output::default()).rows;
        assert!(rows[0].value.starts_with("80%"));
        assert_eq!((rows[1].value.as_str(), rows[4].value.as_str()), ("312", "DELL X"));
    }

    #[test]
    fn stays_awake() {
        drop(Awake::new(true, "").unwrap());
    }
}
