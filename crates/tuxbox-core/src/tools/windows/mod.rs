//! Everything that works in a way of its own on Windows, which is called directly where Rust has no safe way.
#![allow(unsafe_code)]

use std::{
    env,
    ffi::{OsString, c_void},
    fs,
    io::{PipeReader, PipeWriter, pipe},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    slice,
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            Environment::ExpandEnvironmentStringsW,
            Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::{HSTRING, PCWSTR, w},
};
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use crate::engine::command;

pub mod apps;
pub mod desktop;
pub mod disks;
pub mod display;
pub mod fix;
pub mod keyboard;
pub mod network;
pub mod permissions;
pub mod power;
pub mod recorder;
pub mod startup;
pub mod storage;

/// The page that a file was downloaded from, and the address of the file, as recorded by the browser.
pub fn origin(file: &Path) -> [Option<String>; 2] {
    let mark = fs::read_to_string(internet_mark(file)).unwrap_or_default();
    ["ReferrerUrl=", "HostUrl="]
        .map(|key| mark.lines().find_map(|line| line.strip_prefix(key)).map(|url| url.trim().to_owned()))
}

/// Windows notes in here that a file came from the internet, and asks before opening it.
fn internet_mark(file: &Path) -> PathBuf {
    let mut mark = file.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    mark.into()
}

/// The one that comes with Windows. Others on the `PATH` take the colon after the drive for the name of a computer.
pub fn tar() -> Command {
    command(system_program("tar.exe"))
}

/// Ends what a program started, and what that started, which would go on without it here.
pub fn end_helpers(child: &Child) {
    let id = child.id().to_string();
    command(system_program("taskkill.exe")).args(["/t", "/f", "/pid", &id]).output().ok();
}

/// Starts a browser and returns the ends of the pipes for talking to it. The browser that is open already stays out of
/// this, because `profile` is a folder of its own.
pub fn start_browser(
    browser: &Path,
    args: &[&str],
    profile: &Path,
) -> Result<(Child, PipeWriter, PipeReader)> {
    let ((their_input, input), (output, their_output)) = (pipe()?, pipe()?);
    let theirs = [their_input.as_raw_handle(), their_output.as_raw_handle()];
    for end in theirs {
        // SAFETY: the pipes are open. The browser may only use what is marked like this.
        unsafe { SetHandleInformation(HANDLE(end), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }?;
    }
    let mut browser = command(browser);
    browser.args(args).arg(format!("--user-data-dir={}", profile.display()));
    browser.arg(format!("--remote-debugging-io-pipes={},{}", theirs[0].addr(), theirs[1].addr()));
    browser.arg("about:blank").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Ok((browser.spawn()?, input, output))
}

/// Puts the values of variables such as `%SystemRoot%` in.
fn expand(text: &str) -> String {
    let source = HSTRING::from(text);
    // SAFETY: the buffer has the length that Windows asked for.
    unsafe {
        let mut buffer = vec![0; ExpandEnvironmentStringsW(&source, None) as usize];
        let length = ExpandEnvironmentStringsW(&source, Some(&mut buffer)) as usize;
        String::from_utf16_lossy(&buffer[..length.saturating_sub(1)])
    }
}

/// The `PATH` that programs started from now on get. Ours is from when TuxBox was started.
pub fn saved_path() -> OsString {
    let machine = LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    let paths = [machine, CURRENT_USER.open("Environment")];
    let paths = paths.iter().flatten().filter_map(|key| key.get_string("Path").ok());
    paths.map(|path| expand(&path)).collect::<Vec<_>>().join(";").into()
}

/// Runs a program to the end, after Windows asked for permission.
pub fn run_as_admin(program: &Path, args: &str) -> Result<()> {
    let (file, args) = (HSTRING::from(program), HSTRING::from(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    let mut code = 0;
    // SAFETY: the texts live until the call returns, and the process stays open until its code was read.
    unsafe {
        ShellExecuteExW(&mut info).context("This needs your permission")?;
        WaitForSingleObject(info.hProcess, INFINITE);
        let result = GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess)?;
        result?;
    }
    ensure!(code == 0, "Windows didn’t allow the change (error {code})");
    Ok(())
}

fn windows_folder() -> PathBuf {
    env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()).into()
}

fn system_program(name: &str) -> PathBuf {
    windows_folder().join("System32").join(name)
}

/// Who made a program, as written in its file.
fn company(program: &Path) -> Option<String> {
    let file = HSTRING::from(program);
    // SAFETY: the pointers lead into `data`, which outlives them, and Windows gives their lengths.
    unsafe {
        let mut data = vec![0u8; GetFileVersionInfoSizeW(&file, None) as usize];
        if data.is_empty() {
            return None;
        }
        GetFileVersionInfoW(&file, None, data.len() as u32, data.as_mut_ptr().cast()).ok()?;
        let find = |what: &str| {
            let (mut at, mut length): (*mut c_void, u32) = (null_mut(), 0);
            let what = HSTRING::from(what);
            let found = VerQueryValueW(data.as_ptr().cast(), &what, &mut at, &mut length).as_bool();
            (found && !at.is_null() && length > 0).then_some((at, length as usize))
        };
        let (at, _) = find(r"\VarFileInfo\Translation").filter(|(_, length)| *length >= 4)?;
        let [language, page] = at.cast::<[u16; 2]>().read_unaligned();
        let (at, length) = find(&format!(r"\StringFileInfo\{language:04x}{page:04x}\CompanyName"))?;
        let text = String::from_utf16_lossy(slice::from_raw_parts(at.cast::<u16>(), length));
        let name = text.split('\0').next().unwrap_or_default().trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
}

/// The program in a command line, without its options.
fn program(command: &str) -> PathBuf {
    let command = expand(command.trim());
    if let Some((quoted, _)) = command.strip_prefix('"').and_then(|rest| rest.split_once('"')) {
        return quoted.into();
    }
    // Paths with spaces are not always quoted, so the end of the name decides.
    let end = command.to_ascii_lowercase().find(".exe").map(|at| at + 4);
    command[..end.unwrap_or_else(|| command.find(' ').unwrap_or(command.len()))].into()
}

/// A readable name for a Store app such as `Microsoft.WindowsCamera_8wekyb3d8bbwe`.
fn store_name(family: &str) -> String {
    let name = family.split('_').next().unwrap_or_default();
    let name = name.rsplit('.').next().unwrap_or_default();
    let mut result = String::new();
    let mut before = None;
    for c in name.chars() {
        if c.is_uppercase() && before.is_some_and(char::is_lowercase) {
            result.push(' ');
        }
        result.push(c);
        before = Some(c);
    }
    result
}

/// What is inside every element called `name`, one after the other.
fn elements<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = &'a str> + use<'a> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let start = rest.find(&open)? + open.len();
        let end = start + rest[start..].find(&close)?;
        let inside = &rest[start..end];
        rest = &rest[end + close.len()..];
        Some(inside)
    })
}

/// The text of the first element called `name`.
fn text_in(xml: &str, name: &str) -> Option<String> {
    let text = elements(xml, name).next()?.trim();
    let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    Some(text.replace("&amp;", "&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_in_a_command() {
        let path = |command| program(command).display().to_string();
        assert_eq!(path(r#""C:\Program Files\A B\a.exe" --start"#), r"C:\Program Files\A B\a.exe");
        assert_eq!(path(r"C:\Program Files\A B\a.EXE /min"), r"C:\Program Files\A B\a.EXE");
        assert_eq!(path("rundll32 x,y"), "rundll32");
        assert!(!path(r"%SystemRoot%\a.exe").contains('%'));
    }

    #[test]
    fn reads_where_a_file_came_from() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.exe");
        fs::write(&file, "").unwrap();
        assert_eq!(origin(&file), [None, None]);
        fs::write(internet_mark(&file), "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://a.b/c\r\n").unwrap();
        assert_eq!(origin(&file), [None, Some("https://a.b/c".into())]);
    }

    #[test]
    fn reads_names() {
        assert_eq!(store_name("Microsoft.WindowsCamera_8wekyb3d8bbwe"), "Windows Camera");
        let xml = "<a><name>R&amp;D &lt;5G&gt;</name></a><a><name>x</name></a>";
        assert_eq!(elements(xml, "a").count(), 2);
        assert_eq!(text_in(xml, "name").unwrap(), "R&D <5G>");
    }

    #[test]
    fn knows_who_made_a_program() {
        assert!(company(&system_program("kernel32.dll")).is_some());
        assert_eq!(company(Path::new(r"C:\none.exe")), None);
    }
}
