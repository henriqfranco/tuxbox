//! Ignoring the keyboard while it is being cleaned.

use std::{
    env,
    io::Read,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use evdev::{AbsoluteAxisCode, Device, KeyCode};

use crate::{
    engine::command,
    job::{Job, Output},
};

/// The hidden command that runs with administrator rights.
pub const HELPER: &str = "lock-keyboard";

/// Runs as root. Holds every keyboard for `seconds`, or until standard input closes.
pub fn hold(seconds: u64, touchpad: bool) -> Result<()> {
    ensure!((1..=120).contains(&seconds), "The keyboard can be locked for up to 2 minutes");
    let is_wanted = |device: &Device| {
        let keyboard = device
            .supported_keys()
            .is_some_and(|keys| keys.contains(KeyCode::KEY_A) && keys.contains(KeyCode::KEY_ENTER));
        let pad = touchpad
            && device
                .supported_absolute_axes()
                .is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_MT_POSITION_X))
            && device.supported_keys().is_some_and(|keys| keys.contains(KeyCode::BTN_TOOL_FINGER));
        keyboard || pad
    };
    let mut held: Vec<_> = evdev::enumerate().map(|(_, device)| device).filter(is_wanted).collect();
    ensure!(!held.is_empty(), "No keyboard was found");
    // Wait until the Enter that confirmed the password is released, or it would repeat forever.
    thread::sleep(Duration::from_millis(500));
    for device in &mut held {
        device.grab().context("Another program is holding the keyboard")?;
    }
    println!("locked");
    thread::spawn(|| {
        let _ = std::io::stdin().read(&mut [0]);
        std::process::exit(0);
    });
    // The system lets go of the devices when this program ends.
    thread::sleep(Duration::from_secs(seconds));
    Ok(())
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let seconds: u64 = s.get("seconds").parse()?;
    job.monitor.message("Waiting for your permission");
    let mut child = command("pkexec")
        .arg(env::current_exe()?)
        .args([HELPER, s.get("seconds"), s.get("touchpad")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Locking the keyboard needs pkexec")?;
    // Its first output is the sign that the keyboard is locked.
    let mut stdout = child.stdout.take().context("stdout is piped")?;
    let locked = thread::spawn(move || stdout.read(&mut [0; 16]).is_ok_and(|n| n > 0));
    let mut start = None;
    loop {
        if job.monitor.is_cancelled() {
            // Closing its input is the way to stop a program of another user.
            drop(child.stdin.take());
            return Ok(Output::default().note("The keyboard works again."));
        }
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(Output::default().note("The keyboard works again."));
            }
            bail!("The keyboard wasn’t locked, because permission was denied or no keyboard was found");
        }
        if start.is_none() && locked.is_finished() {
            start = Some(Instant::now());
        }
        if let Some(start) = start {
            let left = seconds.saturating_sub(start.elapsed().as_secs());
            job.monitor.message(format!("Locked. {left} seconds left"));
            job.monitor.progress(start.elapsed().as_secs_f32() / seconds as f32);
        }
        thread::sleep(Duration::from_millis(100));
    }
}
