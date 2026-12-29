//! What only the Windows program needs around the app: a console, and a place in the PATH.
#![allow(unsafe_code)] // The Windows API has no safe interface.

use std::env;

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, SetConsoleCtrlHandler},
        UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE},
    },
    core::{BOOL, w},
};
use windows_registry::{CURRENT_USER, Type};

/// Prints to the terminal that started this. Apps with windows don't get one by themselves.
pub fn attach_console() {
    // SAFETY: takes nothing but a number. Without a terminal, or with one already, this just fails.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.ok();
}

/// Lets Ctrl+C stop the tool instead of the program.
pub fn watch_console() -> Result<()> {
    unsafe extern "system" fn stop(_: u32) -> BOOL {
        crate::cli::stop();
        true.into()
    }
    // SAFETY: the function lives forever, and Windows calls it on a thread of its own.
    Ok(unsafe { SetConsoleCtrlHandler(Some(stop), true) }?)
}

/// `path` without `folder`.
fn without(path: &str, folder: &str) -> String {
    let is_other = |part: &&str| !part.trim_end_matches('\\').eq_ignore_ascii_case(folder);
    path.split(';').filter(is_other).collect::<Vec<_>>().join(";")
}

/// Puts the folder of this program into the PATH of this user or takes it out, so “tuxbox” works in terminals.
pub fn set_in_path(on: bool) -> Result<()> {
    const PATH: &str = "Path";
    let program = env::current_exe()?;
    let folder = program.parent().and_then(|folder| folder.to_str()).context("the program is in a folder")?;
    let key = CURRENT_USER.create("Environment")?;
    let old = match key.get_type(PATH) {
        // Anything that can't be read has to stay as it is, so only a missing value counts as empty.
        Ok(Type::String | Type::ExpandString) => key.get_string(PATH)?,
        Ok(_) => anyhow::bail!("The PATH in the registry isn’t text"),
        Err(error) if error.code().0 as u32 == 0x8007_0002 => String::new(),
        Err(error) => return Err(error.into()),
    };
    let mut new = without(&old, folder);
    if on {
        if !new.is_empty() && !new.ends_with(';') {
            new.push(';');
        }
        new += folder;
    }
    if new == old {
        return Ok(());
    }
    // This kind may have variables such as %USERPROFILE% in it, which many programs add.
    key.set_expand_string(PATH, new)?;
    let what = LPARAM(w!("Environment").as_ptr() as isize);
    // SAFETY: the text lives forever. New terminals only see the change if Windows hears about it.
    unsafe {
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), what, SMTO_ABORTIFHUNG, 1000, None)
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_its_own_folder_out_of_the_path() {
        let path = r"%USERPROFILE%\bin;C:\Apps\TuxBox\;C:\Apps\TuxBox 2;;D:\x";
        assert_eq!(without(path, r"c:\apps\tuxbox"), r"%USERPROFILE%\bin;C:\Apps\TuxBox 2;;D:\x");
        assert_eq!(without("", r"C:\x"), "");
    }
}
