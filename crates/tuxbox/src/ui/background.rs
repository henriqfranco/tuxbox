//! What reaches the app from outside its window: a second start, global shortcuts and the login.

use std::thread;

use gpui::App;
#[cfg(target_os = "linux")]
use gpui_component::{WindowExt, notification::Notification};

use super::{
    AppState, Open, open_window,
    platform::background::{receive, shortcuts},
    widgets::fail,
};

pub use super::platform::background::{hand_over, set_starts_at_login, starts_at_login};

/// Waits for other copies of the app to hand over what they were started with.
pub fn listen(cx: &mut App) {
    let (send, received) = async_channel::unbounded();
    thread::spawn(move || {
        // Without this, every start opens a window of its own.
        if let Err(error) = receive(&send) {
            eprintln!("Other copies of TuxBox can’t be reached: {error:#}");
        }
    });
    cx.spawn(async move |cx| {
        while let Ok(open) = received.recv().await {
            cx.update(|cx| show(open, cx));
        }
    })
    .detach();
}

/// Shows `open` in the window, or in a new one if it was closed.
pub fn show(open: Open, cx: &mut App) {
    let window = AppState::global(cx).window.clone();
    let shown = window.is_some_and(|(window, shell)| {
        let open = open.clone();
        window
            .update(cx, |_, window, cx| {
                shell.update(cx, |shell, cx| shell.open(open, window, cx)).ok();
                window.activate_window();
            })
            .is_ok()
    });
    if !shown {
        open_window(open, cx);
    }
}

/// Listens to the shortcuts that work in every app, or stops, depending on the settings.
pub fn update_shortcuts(cx: &mut App) {
    let on = AppState::global(cx).config.shortcuts;
    if on == AppState::global(cx).shortcuts.is_some() {
        return;
    }
    let task = on.then(|| {
        cx.spawn(async move |cx| {
            let Err(error) = shortcuts(|open| cx.update(|cx| show(open, cx))).await else { return };
            cx.update(|cx| {
                AppState::configure(cx, |config| config.shortcuts = false);
                let Some((window, _)) = AppState::global(cx).window.clone() else { return };
                window
                    .update(cx, |_, window, cx| {
                        fail(&error, window, cx);
                        #[cfg(target_os = "linux")]
                        window.push_notification(
                            Notification::info(
                                "You can add shortcuts for “tuxbox open --search” in your system settings instead",
                            ),
                            cx,
                        );
                    })
                    .ok();
                // This ends the task that is running here, so it comes last.
                AppState::global_mut(cx).shortcuts = None;
            });
        })
    });
    AppState::global_mut(cx).shortcuts = task;
}
