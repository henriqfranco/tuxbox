//! A second start through a local connection, shortcuts from Windows, and the login through the registry.

use std::{
    env, fs,
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use async_channel::Sender;
use tuxbox_core::engine::{data_dir, hex};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, VK_SPACE, VK_V},
        WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, GetMessageW, MSG, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
        },
    },
};
use windows_registry::CURRENT_USER;

use crate::ui::Open;

/// What the running copy says once it takes over.
const ANSWER: &str = "tuxbox";

/// The port of the running copy, and a secret that shows that both belong to the same user.
fn meeting_point() -> PathBuf {
    data_dir().join("running.json")
}

/// Hands `open` to the copy that is running already. Fails if there is none.
pub fn hand_over(open: &Open) -> Result<()> {
    offer(open, &meeting_point())
}

fn offer(open: &Open, meeting_point: &Path) -> Result<()> {
    let (port, secret): (u16, String) = serde_json::from_slice(&fs::read(meeting_point)?)?;
    let address = (Ipv4Addr::LOCALHOST, port).into();
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(250))?;
    // The running copy can only come to the front if the one you just started lets it.
    // SAFETY: takes nothing but a number.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) }.ok();
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(&serde_json::to_vec(&(secret, open))?)?;
    stream.shutdown(Shutdown::Write)?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    ensure!(answer == ANSWER, "Another program uses the port now");
    Ok(())
}

/// Passes on what other copies hand over, forever.
pub fn receive(send: &Sender<Open>) -> Result<()> {
    fs::create_dir_all(data_dir())?;
    accept(send, &meeting_point())
}

fn accept(send: &Sender<Open>, meeting_point: &Path) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let secret = hex(&rand::random::<[u8; 16]>());
    fs::write(meeting_point, serde_json::to_vec(&(listener.local_addr()?.port(), &secret))?)?;
    for mut stream in listener.incoming().flatten() {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut bytes = Vec::new();
        if (&stream).take(1 << 20).read_to_end(&mut bytes).is_ok()
            && let Ok((given, open)) = serde_json::from_slice::<(String, Open)>(&bytes)
            && given == secret
        {
            stream.write_all(ANSWER.as_bytes()).ok();
            if send.send_blocking(open).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Gives the shortcuts back to Windows when it is dropped.
struct Keys(u32);

impl Drop for Keys {
    fn drop(&mut self) {
        // SAFETY: only posts a message. If the thread is gone already, this just fails.
        unsafe { PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0)) }.ok();
    }
}

/// Registers the shortcuts that work in every app, and calls `pressed` for them.
pub async fn shortcuts(mut pressed: impl FnMut(Open)) -> Result<()> {
    let (send, events) = async_channel::unbounded();
    let (started, thread) = async_channel::bounded(1);
    thread::spawn(move || {
        // SAFETY: only reads the number of this thread.
        started.send_blocking(unsafe { GetCurrentThreadId() }).ok();
        if let Err(error) = wait_for_keys(&send) {
            send.send_blocking(Err(error)).ok();
        }
    });
    let _keys = Keys(thread.recv().await?);
    while let Ok(event) = events.recv().await {
        pressed(event?);
    }
    Ok(())
}

fn wait_for_keys(send: &Sender<Result<Open>>) -> Result<()> {
    const CLIPBOARD: i32 = 2;
    let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    for (id, key, name) in [(1, VK_SPACE, "Ctrl Alt Space"), (CLIPBOARD, VK_V, "Ctrl Alt V")] {
        // SAFETY: without a window, the messages go to this thread, which gives the keys back when it ends.
        unsafe { RegisterHotKey(None, id, modifiers, key.0.into()) }.with_context(|| {
            format!("Another app uses {name} already. Close it, then turn the shortcuts on again")
        })?;
    }
    let mut message = MSG::default();
    // SAFETY: `message` outlives the call.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message == WM_HOTKEY {
            let open =
                if message.wParam.0 == CLIPBOARD as usize { Open::clipboard() } else { Open::search() };
            send.send_blocking(Ok(open))?;
        }
    }
    Ok(())
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where the Task Manager remembers what you turned off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "TuxBox";

pub fn starts_at_login() -> bool {
    CURRENT_USER.open(RUN).is_ok_and(|key| key.get_string(NAME).is_ok())
}

pub fn set_starts_at_login(on: bool) -> Result<()> {
    let run = CURRENT_USER.create(RUN)?;
    if !on {
        return Ok(run.remove_value(NAME)?);
    }
    let program = env::current_exe()?;
    let program = program.to_str().context("The path of TuxBox isn’t valid text")?;
    CURRENT_USER.create(APPROVED)?.remove_value(NAME).ok();
    Ok(run.set_string(NAME, format!("\"{program}\" background"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_over_to_the_running_copy() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("running.json");
        let running = place.clone();
        let open = Open { tool: Some("qr-code".into()), ..Open::default() };
        assert!(offer(&open, &place).is_err());
        let (send, received) = async_channel::unbounded();
        thread::spawn(move || accept(&send, &running));
        while offer(&open, &place).is_err() {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(received.recv_blocking().unwrap(), open);
        // Without the secret, nothing gets through.
        let (port, _): (u16, String) = serde_json::from_slice(&fs::read(&place).unwrap()).unwrap();
        fs::write(&place, serde_json::to_vec(&(port, "guess")).unwrap()).unwrap();
        assert!(offer(&open, &place).is_err());
        assert!(received.is_empty());
    }
}
