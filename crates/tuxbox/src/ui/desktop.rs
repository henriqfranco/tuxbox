//! Things that only the desktop may do, and asks you about first: looking at the screen and finding your location.

use std::time::Duration;

use anyhow::Result;
use gpui::AsyncWindowContext;
use image::RgbaImage;

use super::platform::desktop::screenshot;
pub use super::platform::desktop::{Cast, location, pick_color};

/// Takes a picture of everything after some seconds, or lets you choose an area or window first.
/// `hide` keeps this window out of it.
pub async fn capture(
    choose: bool,
    hide: bool,
    delay: u64,
    cx: &mut AsyncWindowContext,
) -> Result<Option<RgbaImage>> {
    if hide {
        cx.update(|window, _| window.minimize_window())?;
    }
    // The window takes a moment to get out of the way.
    let wait = Duration::from_secs(delay) + Duration::from_millis(if hide { 400 } else { 0 });
    cx.background_executor().timer(wait).await;
    let picture = screenshot(choose, cx).await;
    if hide {
        cx.update(|window, _| window.activate_window())?;
    }
    picture
}
