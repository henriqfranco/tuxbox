//! Drives that can be removed.

use std::{
    env,
    ffi::c_void,
    fs::{File, OpenOptions},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_Parent, CM_Request_Device_EjectW, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
            SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
            SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
            SetupDiGetDeviceInterfaceDetailW,
        },
        Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            BusTypeUsb, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, GetDriveTypeW, GetLogicalDrives,
            GetVolumeInformationW,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_EJECT_MEDIA,
                IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
                STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
                StorageDeviceProperty,
            },
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::tools::{size, storage::space};

/// `direct` goes past the memory cache, which not every file system can do.
pub fn open(path: &Path, direct: bool) -> std::io::Result<File> {
    let flags = if direct { FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_WRITE_THROUGH.0 } else { 0 };
    OpenOptions::new().read(true).write(true).custom_flags(flags).open(path)
}

/// Files that were opened to go past the memory cache leave nothing there.
pub fn forget(_: &File) -> std::io::Result<()> {
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Sticks and cards.
    Media,
    /// Hard disks and SSDs in a case.
    Disk,
    Disc,
}

pub struct Drive {
    /// Tells this drive from others.
    pub path: String,
    pub name: String,
    /// `E:`, and more if it is divided.
    letters: Vec<String>,
    kind: Kind,
    number: u32,
}

/// Asks a device something, or tells it to do something. `None` stands for nothing to say or hear.
///
/// # Safety
/// `I` and `O` have to be what `code` expects.
unsafe fn control<I, O: Default>(device: &File, code: u32, input: Option<&I>) -> windows::core::Result<O> {
    let mut output = O::default();
    let out = (size_of::<O>() > 0).then_some((&raw mut output).cast::<c_void>());
    let (send, length) = input.map_or((None, 0), |input| (Some((&raw const *input).cast()), size_of::<I>()));
    let handle = HANDLE(device.as_raw_handle());
    // SAFETY: both lengths are those of the values, and the caller chose the right types.
    unsafe {
        let mut received = 0;
        DeviceIoControl(
            handle,
            code,
            send,
            length as u32,
            out,
            size_of::<O>() as u32,
            Some(&mut received),
            None,
        )?;
    }
    Ok(output)
}

/// Opens a drive or volume itself. No rights are enough to ask about it.
fn device(path: &str, rights: u32) -> std::io::Result<File> {
    OpenOptions::new().access_mode(rights).share_mode(3).open(path)
}

fn number(device: &File) -> Option<u32> {
    // SAFETY: these are the types of this question.
    let answer =
        unsafe { control::<(), STORAGE_DEVICE_NUMBER>(device, IOCTL_STORAGE_GET_DEVICE_NUMBER, None) };
    answer.ok().map(|answer| answer.DeviceNumber)
}

fn is_usb(device: &File) -> bool {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    // SAFETY: these are the types of this question.
    let answer = unsafe {
        control::<_, STORAGE_DEVICE_DESCRIPTOR>(device, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query))
    };
    answer.is_ok_and(|answer| answer.BusType == BusTypeUsb)
}

/// Every drive that can be unplugged.
pub fn drives() -> Vec<Drive> {
    let system = env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    // SAFETY: only asks for a number.
    let present = unsafe { GetLogicalDrives() };
    let mut drives: Vec<Drive> = Vec::new();
    for letter in (b'A'..=b'Z').filter(|letter| present >> (letter - b'A') & 1 == 1) {
        let letter = format!("{}:", letter as char);
        let root = HSTRING::from(format!(r"{letter}\"));
        let mut label = [0; 261];
        // SAFETY: the text ends with a zero.
        let kind = match unsafe { GetDriveTypeW(&root) } {
            2 => Kind::Media,
            3 => Kind::Disk,
            5 => Kind::Disc,
            _ => continue,
        };
        // SAFETY: the buffer brings its length. Without a card or disc there is no volume.
        if unsafe { GetVolumeInformationW(&root, Some(&mut label), None, None, None, None) }.is_err() {
            continue;
        }
        let Ok(volume) = device(&format!(r"\\.\{letter}"), 0) else { continue };
        let Some(number) = number(&volume) else { continue };
        if kind == Kind::Disk && !is_usb(&volume) {
            continue;
        }
        let id = format!("{} {number}", if kind == Kind::Disc { "disc" } else { "disk" });
        if let Some(drive) = drives.iter_mut().find(|drive| drive.path == id) {
            drive.letters.push(letter);
            continue;
        }
        let label = String::from_utf16_lossy(&label);
        let label = label.split('\0').next().filter(|label| !label.is_empty()).unwrap_or("Drive");
        let total = space(Path::new(&format!(r"{letter}\"))).map_or(0, |(total, _)| total);
        let name = format!("{label} ({letter} {})", size(total));
        drives.push(Drive { path: id, name, letters: vec![letter], kind, number });
    }
    // A computer that runs from a USB stick must not eject it.
    drives.retain(|drive| !drive.letters.iter().any(|letter| letter.eq_ignore_ascii_case(&system)));
    drives
}

const BUSY: &str = "Still in use. Close the files and windows of this drive and try again";

pub fn eject(drive: &Drive) -> Result<()> {
    if drive.kind == Kind::Disk {
        return unplug(drive.number);
    }
    let open = |letter: &String| device(&format!(r"\\.\{letter}"), GENERIC_READ.0 | GENERIC_WRITE.0);
    let volumes = drive.letters.iter().map(open).collect::<Result<Vec<_>, _>>().context(BUSY)?;
    // SAFETY: none of these say or hear anything.
    unsafe {
        for volume in &volumes {
            if drive.kind == Kind::Media {
                volume.sync_all().ok();
            }
            // Virus scanners look at a drive for a moment.
            let mut tries = 0..10;
            while let Err(error) = control::<(), ()>(volume, FSCTL_LOCK_VOLUME, None) {
                if tries.next().is_none() {
                    return Err(anyhow::Error::from(error).context(BUSY));
                }
                thread::sleep(Duration::from_millis(200));
            }
            control::<(), ()>(volume, FSCTL_DISMOUNT_VOLUME, None).context(BUSY)?;
        }
        if let Some(volume) = volumes.first() {
            let ejected = control::<(), ()>(volume, IOCTL_STORAGE_EJECT_MEDIA, None);
            // Many sticks can't, but nothing is open on them any more.
            if drive.kind == Kind::Disc {
                ejected.context("The disc didn’t come out")?;
            }
        }
    }
    Ok(())
}

/// Turns the device off, as “Safely Remove Hardware” does.
fn unplug(wanted: u32) -> Result<()> {
    // SAFETY: every structure has its size set, the buffer has the length that Windows is told, and the list is freed.
    unsafe {
        let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
        let list = SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), PCWSTR::null(), None, flags)?;
        let mut found = None;
        for index in 0.. {
            let mut disk = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(list, None, &GUID_DEVINTERFACE_DISK, index, &mut disk).is_err() {
                break;
            }
            // Numbers of 8 bytes, because the structure at the start has to be aligned.
            let mut buffer = [0u64; 256];
            let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info =
                SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            let length = size_of_val(&buffer) as u32;
            if SetupDiGetDeviceInterfaceDetailW(list, &disk, Some(detail), length, None, Some(&mut info))
                .is_err()
            {
                continue;
            }
            let path = PCWSTR((&raw const (*detail).DevicePath).cast()).to_string().unwrap_or_default();
            if device(&path, 0).ok().and_then(|disk| number(&disk)) == Some(wanted) {
                found = Some(info.DevInst);
                break;
            }
        }
        SetupDiDestroyDeviceInfoList(list)?;
        let (disk, mut case) = (found.context("The drive is gone already")?, 0);
        if CM_Get_Parent(&mut case, disk, 0) != CR_SUCCESS {
            bail!("Windows doesn’t know how to turn this drive off");
        }
        let (mut veto, mut by) = (Default::default(), [0; 260]);
        if CM_Request_Device_EjectW(case, Some(&mut veto), Some(&mut by), 0) != CR_SUCCESS || veto.0 != 0 {
            bail!(BUSY);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_offers_the_system_drive() {
        let system = env::var("SystemDrive").unwrap();
        assert!(drives().iter().all(|drive| !drive.letters.contains(&system)));
    }
}
