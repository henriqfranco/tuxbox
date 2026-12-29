//! Drives that can be removed.

use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::Result;
use rustix::fs::{Advice, OFlags, fadvise};
use serde_json::Value;

use crate::tools::output;

/// `direct` goes past the memory cache, which not every file system can do.
pub fn open(path: &Path, direct: bool) -> std::io::Result<File> {
    let flags = if direct { OFlags::DIRECT.bits() as i32 } else { 0 };
    OpenOptions::new().read(true).write(true).custom_flags(flags).open(path)
}

/// Makes sure that the next read comes from the drive.
pub fn forget(file: &File) -> std::io::Result<()> {
    Ok(fadvise(file, 0, None, Advice::DontNeed)?)
}

pub struct Drive {
    /// Tells this drive from others.
    pub path: String,
    pub name: String,
    mounts: Vec<(String, PathBuf)>,
    is_disc: bool,
}

fn parse_drives(list: &Value) -> Vec<Drive> {
    fn mounts(device: &Value, found: &mut Vec<(String, PathBuf)>) {
        let path = device["path"].as_str().unwrap_or_default();
        let places = device["mountpoints"].as_array().into_iter().flatten().filter_map(Value::as_str);
        found.extend(places.map(|place| (path.to_owned(), PathBuf::from(place))));
        device["children"].as_array().into_iter().flatten().for_each(|child| mounts(child, found));
    }
    let devices = list["blockdevices"].as_array().into_iter().flatten();
    devices
        .filter_map(|device| {
            let kind = device["type"].as_str()?;
            let is_removable = device["rm"] == true || device["hotplug"] == true || device["tran"] == "usb";
            let mut places = Vec::new();
            mounts(device, &mut places);
            // A computer that runs from a USB stick must not eject it.
            let is_system = places.iter().any(|(_, place)| {
                ["/", "/boot", "/boot/efi", "/home", "/usr", "/var", "[SWAP]"]
                    .iter()
                    .any(|system| place == Path::new(system))
            });
            let has_disc = kind != "rom" || !places.is_empty();
            if !matches!(kind, "disk" | "rom")
                || !is_removable
                || is_system
                || !has_disc
                || device["size"] == "0B"
            {
                return None;
            }
            let label = places
                .first()
                .and_then(|(_, place)| place.file_name())
                .map(|name| name.to_string_lossy().into_owned());
            let model = device["model"].as_str().unwrap_or("Drive").trim().to_owned();
            let name = format!("{} ({})", label.unwrap_or(model), device["size"].as_str().unwrap_or("?"));
            Some(Drive {
                path: device["path"].as_str()?.to_owned(),
                name,
                mounts: places,
                is_disc: kind == "rom",
            })
        })
        .collect()
}

/// Every drive that can be unplugged.
pub fn drives() -> Vec<Drive> {
    let list = output("lsblk", &["-J", "-o", "PATH,MODEL,SIZE,RM,HOTPLUG,TRAN,MOUNTPOINTS,TYPE"])
        .unwrap_or_default();
    parse_drives(&serde_json::from_str(&list).unwrap_or_default())
}

/// Names of programs with something open below `place`.
fn users(place: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for process in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let folder = process.path();
        let links = fs::read_dir(folder.join("fd")).into_iter().flatten().flatten().map(|entry| entry.path());
        let uses = links
            .chain([folder.join("cwd")])
            .any(|link| fs::read_link(link).is_ok_and(|target| target.starts_with(place)));
        if uses && let Ok(name) = fs::read_to_string(folder.join("comm")) {
            names.push(name.trim().to_owned());
        }
    }
    names.sort();
    names.dedup();
    names
}

pub fn eject(drive: &Drive) -> Result<()> {
    for (device, place) in &drive.mounts {
        output("udisksctl", &["unmount", "--no-user-interaction", "-b", device]).map_err(
            |error| match users(place) {
                names if names.is_empty() => error,
                names => {
                    error.context(format!("Still in use by {}. Close it and try again", names.join(", ")))
                }
            },
        )?;
    }
    if drive.is_disc {
        return output("eject", &[&drive.path]).map(drop);
    }
    // Card readers can't be powered off. Unmounting was enough for them.
    output("udisksctl", &["power-off", "--no-user-interaction", "-b", &drive.path]).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_removable_drives_are_offered() {
        let disk = |path: &str, usb: bool, place: Value| {
            json!({"path": path, "type": "disk", "rm": false, "hotplug": usb, "tran": if usb { "usb" } else { "nvme" },
            "size": "64G", "model": "Stick", "mountpoints": [null], "children": [{"path": format!("{path}1"), "mountpoints": [place]}]})
        };
        let list = json!({"blockdevices": [disk("/dev/nvme0", false, json!("/")), disk("/dev/sda", true, json!("/media/me/PHOTOS")), disk("/dev/sdb", true, json!("/"))]});
        let drives = parse_drives(&list);
        assert_eq!(drives.len(), 1);
        assert_eq!(
            (drives[0].name.as_str(), &drives[0].mounts[0].0),
            ("PHOTOS (64G)", &"/dev/sda1".to_owned())
        );
    }
}
