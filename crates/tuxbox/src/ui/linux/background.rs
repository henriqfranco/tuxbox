//! A second start through a socket, shortcuts through the portal, and the login through a desktop file.

use std::{
    env, fs,
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context as _, Result};
use ashpd::{
    AppID,
    desktop::global_shortcuts::{GlobalShortcuts, NewShortcut},
};
use async_channel::Sender;
use futures_util::StreamExt;

use crate::ui::{APP_ID, Open};

fn socket() -> Result<PathBuf> {
    dirs::runtime_dir().map(|folder| folder.join("tuxbox.sock")).context("There is no runtime folder")
}

/// Hands `open` to the copy that is running already. Fails if there is none.
pub fn hand_over(open: &Open) -> Result<()> {
    let mut stream = UnixStream::connect(socket()?)?;
    stream.write_all(&serde_json::to_vec(open)?)?;
    Ok(())
}

/// Passes on what other copies hand over, forever.
pub fn receive(send: &Sender<Open>) -> Result<()> {
    let socket = socket()?;
    // Nobody answered there, so it is left over.
    fs::remove_file(&socket).ok();
    for mut stream in UnixListener::bind(&socket)?.incoming().flatten() {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut bytes = Vec::new();
        if stream.read_to_end(&mut bytes).is_ok()
            && let Ok(open) = serde_json::from_slice::<Open>(&bytes)
            && send.send_blocking(open).is_err()
        {
            break;
        }
    }
    Ok(())
}

/// Asks the desktop for shortcuts that work in every app, and calls `pressed` for them.
pub async fn shortcuts(pressed: impl FnMut(Open)) -> Result<()> {
    bind(pressed).await.context("Your desktop didn’t set up the shortcuts")
}

async fn bind(mut pressed: impl FnMut(Open)) -> Result<()> {
    // Without this, the desktop can't tell which app asks.
    ashpd::register_host_app(AppID::try_from(APP_ID)?).await.ok();
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let shortcuts = [
        NewShortcut::new("search", "Search the tools").preferred_trigger("CTRL+ALT+space"),
        NewShortcut::new("clipboard", "Show the clipboard history").preferred_trigger("CTRL+ALT+v"),
    ];
    let mut events = portal.receive_activated().await?;
    portal.bind_shortcuts(&session, &shortcuts, None, Default::default()).await?.response()?;
    while let Some(shortcut) = events.next().await {
        pressed(if shortcut.shortcut_id() == "clipboard" { Open::clipboard() } else { Open::search() });
    }
    Ok(())
}

fn autostart_file() -> Option<PathBuf> {
    dirs::config_dir().map(|folder| folder.join(format!("autostart/{APP_ID}.desktop")))
}

pub fn starts_at_login() -> bool {
    autostart_file().is_some_and(|file| file.exists())
}

pub fn set_starts_at_login(on: bool) -> Result<()> {
    let file = autostart_file().context("There is no settings folder")?;
    if !on {
        return Ok(fs::remove_file(file)?);
    }
    let program = env::current_exe()?;
    // Quotes, backslashes, dollars and percent signs have a meaning in desktop files.
    let program = program.to_str().context("The path of TuxBox isn’t valid text")?;
    let program =
        program.replace('\\', r"\\\\").replace('"', r#"\\""#).replace('$', r"\\$").replace('%', "%%");
    fs::create_dir_all(file.parent().context("the file is in a folder")?)?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=TuxBox\nIcon={APP_ID}\nExec=\"{program}\" background\nNoDisplay=true\n"
    );
    Ok(fs::write(file, entry)?)
}
