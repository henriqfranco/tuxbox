//! Finding out why a downloaded app doesn't open.

use std::{
    env,
    fs::{self, File},
    os::windows::fs::FileExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
            STGM_READ,
        },
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{HSTRING, Interface},
};

use super::{company, internet_mark, windows_folder};
use crate::{
    engine::{install_with_winget, which},
    job::{Job, Monitor, Output, extension},
    tools::{report::Report, size},
};

/// The file that a shortcut opens. Shortcuts to Store apps have none.
pub fn shortcut_target(shortcut: &Path) -> Option<PathBuf> {
    let mut path = [0; 1024];
    // SAFETY: the buffer brings its length, and everything is released when it goes out of scope.
    unsafe {
        // Fails if this thread is set up already, which is just as good.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(shortcut), STGM_READ).ok()?;
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
    }
    let path = String::from_utf16_lossy(&path);
    let path = path.split('\0').next().unwrap_or_default();
    (!path.is_empty()).then(|| super::expand(path).into())
}

/// What the header of a program says.
#[derive(Debug, PartialEq)]
struct Program {
    machine: u16,
    /// The files with code that it can't start without.
    libraries: Vec<String>,
}

const X86: u16 = 0x14c;
const X86_64: u16 = 0x8664;
const ARM64: u16 = 0xaa64;

fn read<const N: usize>(file: &File, at: u64) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    (file.seek_read(&mut bytes, at).ok()? == N).then_some(bytes)
}

fn u16_at(file: &File, at: u64) -> Option<u16> {
    read(file, at).map(u16::from_le_bytes)
}

fn u32_at(file: &File, at: u64) -> Option<u32> {
    read(file, at).map(u32::from_le_bytes)
}

/// Reads the header that every program for Windows starts with. Returns nothing for other files.
fn program(file: &File) -> Option<Program> {
    if &read::<2>(file, 0)? != b"MZ" {
        return None;
    }
    let header = u64::from(u32_at(file, 0x3c)?);
    if &read::<4>(file, header)? != b"PE\0\0" {
        return None;
    }
    let machine = u16_at(file, header + 4)?;
    let sections = u64::from(u16_at(file, header + 6)?);
    let options = header + 24;
    let table = options + u64::from(u16_at(file, header + 20)?);
    // Places are given as they are in memory, and the sections tell where that is in the file.
    let in_file = |place: u32| {
        (0..sections).map(|index| table + index * 40).find_map(|section| {
            let start = u32_at(file, section + 12)?;
            let offset =
                place.checked_sub(start).filter(|offset| u32_at(file, section + 16) > Some(*offset))?;
            Some(u64::from(u32_at(file, section + 20)?) + u64::from(offset))
        })
    };
    let is_64_bit = u16_at(file, options)? == 0x20b;
    let imports = u32_at(file, options + if is_64_bit { 120 } else { 104 }).and_then(in_file);
    let mut libraries = Vec::new();
    // Each entry has 20 bytes, and the last one is empty. The limit is for broken files.
    for index in 0..4096 {
        let place =
            imports.and_then(|start| u32_at(file, start + index * 20 + 12)).filter(|place| *place != 0);
        let Some(name) = place.and_then(in_file) else { break };
        let bytes = (name..name + 260).map_while(|at| read::<1>(file, at).filter(|byte| byte[0] != 0));
        libraries.push(bytes.map(|byte| byte[0] as char).collect());
    }
    Some(Program { machine, libraries })
}

fn missing_libraries(file: &Path, program: &Program) -> Vec<String> {
    let windows = windows_folder();
    let system = windows.join(if program.machine == X86 { "SysWOW64" } else { "System32" });
    let mut folders = vec![file.parent().map(Path::to_owned).unwrap_or_default(), system, windows];
    folders.extend(env::split_paths(&super::saved_path()));
    let exists = |name: &String| {
        // Names such as api-ms-win-core are not files. Windows sends them on to its own.
        let name = name.to_ascii_lowercase();
        name.starts_with("api-ms-")
            || name.starts_with("ext-ms-")
            || folders.iter().any(|folder| folder.join(&name).exists())
    };
    program.libraries.iter().filter(|name| !exists(name)).cloned().collect()
}

/// Libraries that come with Visual C++, which many programs forget to bring.
fn is_runtime(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["vcruntime140", "msvcp140", "concrt140", "vcomp140", "mfc140"]
        .iter()
        .any(|start| name.starts_with(start))
}

fn check(path: &Path, repair: bool, monitor: &Monitor) -> Result<Output> {
    let meta = path.metadata()?;
    if meta.is_dir() {
        bail!("Choose the app’s program file, not its folder");
    }
    let mut report = Report::new(repair);
    let kind = extension(path);
    let other = match kind.as_str() {
        "deb" | "rpm" | "appimage" | "flatpakref" | "snap" => Some("a Linux app"),
        "dmg" | "pkg" => Some("a Mac app"),
        "apk" => Some("an Android app"),
        _ => None,
    };
    let [_, origin] = super::origin(path);
    report.output = std::mem::take(&mut report.output)
        .row(
            "Downloaded from",
            origin.unwrap_or_else(|| "Not recorded. Only open it if you trust where you got it".into()),
        )
        .row("Size", size(meta.len()));
    if let Some(other) = other {
        let output = report.output.row("Kind", format!("This is {other}, which can’t run on Windows"));
        return Ok(output.note("Look for a Windows version on the maker’s website."));
    }
    let program = program(&File::open(path)?);
    let is_known = matches!(
        kind.as_str(),
        "msi"
            | "msix"
            | "appx"
            | "msixbundle"
            | "appxbundle"
            | "bat"
            | "cmd"
            | "ps1"
            | "vbs"
            | "js"
            | "jar"
            | "lnk"
    );
    if program.is_none() && !is_known {
        if kind == "exe" {
            report.bad("File", "This isn’t a complete program. Download it again");
            return Ok(report.finish());
        }
        bail!("This isn’t a program, installer or shortcut");
    }

    if let Some(maker) = company(path) {
        report.output = std::mem::take(&mut report.output).row("Made by", maker);
    }
    if internet_mark(path).exists() {
        let problem = "Windows holds it back, because it is from the internet";
        report.fix("Blocked", problem, "Windows trusts the file now", || {
            Ok(fs::remove_file(internet_mark(path))?)
        })?;
    } else {
        report.good("Blocked", "Windows doesn’t hold it back");
    }

    if let Some(program) = &program {
        // A program inside an emulator is told what the emulator pretends, which is what counts here.
        let is_arm = env::consts::ARCH == "aarch64"
            || env::var("PROCESSOR_ARCHITEW6432").is_ok_and(|name| name == "ARM64");
        match program.machine {
            X86 => report.good("Processor", "A 32-bit program, which this computer can run"),
            X86_64 => report.good("Processor", "A 64-bit program, which this computer can run"),
            ARM64 if is_arm => report.good("Processor", "Made for ARM, like this computer"),
            ARM64 => report.bad("Processor", "Made for ARM computers. Download the version for x64"),
            _ => report.bad("Processor", "Made for a processor this computer doesn’t have"),
        }
        let missing = missing_libraries(path, program);
        let (runtime, others): (Vec<_>, Vec<_>) = missing.into_iter().partition(|name| is_runtime(name));
        if !runtime.is_empty() {
            let problem = "The Visual C++ runtime from Microsoft is missing";
            report.fix("Runtime", problem, "the runtime is installed", || {
                let kind = if program.machine == X86 { "x86" } else { "x64" };
                install_with_winget(&format!("Microsoft.VCRedist.2015+.{kind}"), monitor)
            })?;
        }
        if !others.is_empty() {
            let names = others.join(", ");
            report.bad(
                "Libraries",
                format!("Missing: {names}. Unpack or install the app again, with all its files"),
            );
        } else if runtime.is_empty() {
            report.good("Libraries", "All there");
        }
    }
    match kind.as_str() {
        "lnk" => match shortcut_target(path) {
            Some(target) if target.exists() => report.good("Opens", target.display().to_string()),
            Some(target) => {
                report.bad("Opens", format!("{}, which doesn’t exist any more", target.display()));
            }
            None => report.good("Opens", "An app from the Microsoft Store, or a part of Windows"),
        },
        "jar" if which("java").is_none() => report.bad("Runs with", "Java, which isn’t installed"),
        "jar" => report.good("Runs with", "Java"),
        "ps1" => {
            report.output = std::mem::take(&mut report.output)
                .row("Runs with", "PowerShell. A double click only shows the text. Right-click it to run it");
        }
        _ => {}
    }
    Ok(report.finish())
}

pub fn run(job: &Job) -> Result<Output> {
    job.each(|file: &Path| check(file, !job.preview, &job.monitor).context("Couldn’t check this file"))
}

#[cfg(test)]
mod tests {
    use super::{super::system_program, *};
    use crate::job::Tone;

    #[test]
    fn reads_what_a_program_needs() {
        let program = program(&File::open(env::current_exe().unwrap()).unwrap()).unwrap();
        assert_eq!(program.machine, X86_64);
        assert!(program.libraries.iter().any(|name| name.eq_ignore_ascii_case("kernel32.dll")));
        let broken = Program { machine: X86_64, libraries: vec!["none.dll".into(), "kernel32.dll".into()] };
        assert_eq!(missing_libraries(Path::new(r"C:\a.exe"), &broken), ["none.dll"]);
    }

    #[test]
    fn lets_go_of_a_download() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("setup.exe");
        fs::copy(system_program("notepad.exe"), &file).unwrap();
        fs::write(internet_mark(&file), "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://a.b/\r\n").unwrap();
        let is_blocked = || {
            let output = check(&file, false, &Monitor::default()).unwrap();
            output.rows.iter().any(|row| row.label == "Blocked" && row.tone == Tone::Bad)
        };
        assert!(is_blocked());
        check(&file, true, &Monitor::default()).unwrap();
        assert!(!is_blocked());
        assert!(file.exists());
        fs::write(&file, "<html>").unwrap();
        let output = check(&file, false, &Monitor::default()).unwrap();
        assert!(output.rows.iter().any(|row| row.label == "File"));
    }

    #[test]
    fn follows_shortcuts() {
        let folder = tempfile::tempdir().unwrap();
        let (file, target) = (folder.path().join("a.lnk"), system_program("notepad.exe"));
        // SAFETY: only makes a file.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(target.as_path())).unwrap();
            link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(file.as_path()), true).unwrap();
        }
        let found = shortcut_target(&file).unwrap().display().to_string();
        assert!(found.eq_ignore_ascii_case(&target.display().to_string()));
    }
}
