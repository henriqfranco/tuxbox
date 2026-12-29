//! What takes up space on Windows.

use std::{
    env,
    fs::{File, Metadata},
    io,
    os::windows::{fs::MetadataExt, io::AsRawHandle},
    path::Path,
};

use windows::{
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetDiskFreeSpaceExW, GetFileInformationByHandle},
        UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW},
    },
    core::{HSTRING, PCWSTR},
};

use super::system_program;
use crate::tools::storage::{CleanUp, Hog, Node};

/// Other drives inside a folder look like links here, and links are never followed.
pub fn drive(_: &Metadata) -> u64 {
    0
}

/// Bytes that a file uses on its drive. Files that are only in the cloud use none.
pub fn used(meta: &Metadata) -> u64 {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    if meta.file_attributes() & (OFFLINE | RECALL_ON_DATA_ACCESS) == 0 { meta.len() } else { 0 }
}

/// Tells files that have several names from others.
/// shortcut: these files count once for each name, which makes the Windows folder look a few GB too large. Use the
/// file index once Rust offers it without opening every file.
pub fn linked(_: &Metadata) -> Option<u64> {
    None
}

/// The drive and number of a file, which are the same for all of its names.
pub fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    let file = File::open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open, and Windows fills in the rest.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    let number = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber.into(), number))
}

/// `(total, free)` bytes of the drive that holds `path`.
pub fn space(path: &Path) -> io::Result<(u64, u64)> {
    let (mut total, mut free) = (0, 0);
    // SAFETY: Windows fills in both numbers.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(path), Some(&mut free), Some(&mut total), None)? };
    Ok((total, free))
}

const CACHES: &[(&str, &str)] = &[
    ("AppData/Local/Google/Chrome/User Data/Default/Cache", "Google Chrome"),
    ("AppData/Local/Microsoft/Edge/User Data/Default/Cache", "Microsoft Edge"),
    ("AppData/Local/BraveSoftware/Brave-Browser/User Data/Default/Cache", "Brave"),
    ("AppData/Local/Mozilla/Firefox/Profiles", "Firefox"),
    ("AppData/Local/D3DSCache", "graphics"),
    ("AppData/Local/NVIDIA/DXCache", "NVIDIA graphics"),
    ("AppData/Local/CrashDumps", "crash reports"),
    ("AppData/Local/npm-cache", "npm"),
    ("AppData/Local/Yarn/Cache", "Yarn"),
    ("AppData/Local/pip/cache", "pip"),
    ("AppData/Local/uv/cache", "uv"),
    ("AppData/Local/go-build", "Go"),
];

/// The Recycle Bin, caches and leftovers. `home` is a scan of the home folder.
pub fn hogs(folder: &Path, home: &Node) -> Vec<Hog> {
    let mut hogs = Vec::new();
    let mut bin = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: Windows fills in the sizes, for all drives together.
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut bin) }.is_ok() {
        hogs.push(Hog {
            name: "Recycle Bin".into(),
            why: "Files you deleted already",
            size: bin.i64Size as u64,
            clean_up: CleanUp::EmptyTrash,
        });
    }
    let find = |path: &str| home.at(&path.split('/').map(str::to_owned).collect::<Vec<_>>());
    for (place, name) in CACHES {
        if let Some(cache) = find(place) {
            // The folders of Firefox hold more than the cache, but here in Local only things it can create again.
            hogs.push(Hog {
                name: format!("Cache of {name}"),
                why: "Temporary files. Close the app first. It creates what it needs again",
                size: cache.size,
                clean_up: CleanUp::Trash(vec![folder.join(place)]),
            });
        }
    }
    let cleaner = |size, name: &str, why| Hog {
        name: name.into(),
        why,
        size,
        clean_up: CleanUp::Run(vec![system_program("cleanmgr.exe").display().to_string()]),
    };
    if let Some(temporary) = find("AppData/Local/Temp") {
        // Programs that are running have files open in there, which Windows knows to leave alone.
        hogs.push(cleaner(
            temporary.size,
            "Temporary files",
            "Opens Disk Cleanup, which knows what is still in use",
        ));
    }
    let system = env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let old = Path::new(&format!(r"{system}\Windows.old")).to_owned();
    if old.is_dir() {
        let size = crate::tools::storage::disk_usage(&old);
        hogs.push(cleaner(
            size,
            "Your last version of Windows",
            "Opens Disk Cleanup. After that you can’t go back to it",
        ));
    }
    hogs
}
