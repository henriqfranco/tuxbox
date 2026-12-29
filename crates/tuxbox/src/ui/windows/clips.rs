//! Watches the clipboard.

use anyhow::Result;
use clipboard_win::{
    Clipboard,
    raw::{get_vec, is_format_avail, register_format},
};
use windows::{
    Win32::{
        System::DataExchange::AddClipboardFormatListener,
        UI::WindowsAndMessaging::{
            CreateWindowExW, GetMessageW, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE,
            WM_CLIPBOARDUPDATE,
        },
    },
    core::w,
};

/// Whether a password manager marked what is on the clipboard now.
fn is_secret() -> bool {
    let format =
        |name| register_format(name).map(|format| format.get()).filter(|format| is_format_avail(*format));
    if format("ExcludeClipboardContentFromMonitorProcessing").or(format("Clipboard Viewer Ignore")).is_some()
    {
        return true;
    }
    let mut allowed = Vec::new();
    format("CanIncludeInClipboardHistory").is_some_and(|format| {
        let _open = Clipboard::new_attempts(10);
        // Zero means no. What can't be read had better stay out as well.
        get_vec(format, &mut allowed).is_err() || allowed.iter().all(|byte| *byte == 0)
    })
}

/// Calls `copied` for every copy that isn't a secret, until it returns `false`.
pub fn watch(copied: impl Fn() -> bool) -> Result<()> {
    // SAFETY: a window without a surface, only to receive messages. Windows removes it when this thread ends.
    unsafe {
        let (style, kind) = (WINDOW_STYLE(0), w!("STATIC"));
        let (parent, extra) = (Some(HWND_MESSAGE), WINDOW_EX_STYLE(0));
        let window = CreateWindowExW(extra, kind, None, style, 0, 0, 0, 0, parent, None, None, None)?;
        AddClipboardFormatListener(window)?;
    }
    let mut message = MSG::default();
    // SAFETY: `message` outlives the call.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message == WM_CLIPBOARDUPDATE && !is_secret() && !copied() {
            break;
        }
    }
    Ok(())
}
