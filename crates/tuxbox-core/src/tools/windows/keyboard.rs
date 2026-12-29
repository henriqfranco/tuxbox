//! Ignoring the keyboard while it is being cleaned.

use std::{
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, HHOOK, MSG, PM_REMOVE, PeekMessageW, SetWindowsHookExW,
        UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
    },
};

use crate::job::{Job, Output};

/// Swallows every key that goes down. Those that were down already may still come up.
///
/// # Safety
/// Windows calls it with what a keyboard hook expects.
unsafe extern "system" fn ignore(code: i32, message: WPARAM, key: LPARAM) -> LRESULT {
    if code >= 0 && matches!(message.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        return LRESULT(1);
    }
    // SAFETY: hands over what came in.
    unsafe { CallNextHookEx(None, code, message, key) }
}

/// Holds the keyboard until dropped, or until this program ends in any way.
struct Lock(HHOOK);

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: the hook was set by this program.
        unsafe { UnhookWindowsHookEx(self.0) }.ok();
    }
}

pub fn run(job: &Job) -> Result<Output> {
    let seconds: u64 = job.settings.get("seconds").parse()?;
    // SAFETY: the function has the form of a keyboard hook and is there as long as the program.
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ignore), None, 0) };
    let _lock = Lock(hook.context("Windows didn’t allow the keyboard to be locked")?);
    let start = Instant::now();
    while start.elapsed().as_secs() < seconds && !job.monitor.is_cancelled() {
        // Windows only calls the hook while this thread asks for messages.
        let mut message = MSG::default();
        // SAFETY: Windows fills in the message.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        let left = seconds.saturating_sub(start.elapsed().as_secs());
        job.monitor.message(format!("Locked. {left} seconds left"));
        job.monitor.progress(start.elapsed().as_secs_f32() / seconds as f32);
        thread::sleep(Duration::from_millis(10));
    }
    Ok(Output::default().note("The keyboard works again."))
}
