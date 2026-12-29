//! Copying things that GPUI can't put on the clipboard under Wayland: pictures and files.

use std::path::PathBuf;

use anyhow::Result;
use gpui::{App, Window};
use gpui_component::{WindowExt, notification::Notification};
use image::RgbaImage;

use super::widgets::fail;

pub fn set_image(image: &RgbaImage) -> Result<()> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    Ok(arboard::Clipboard::new()?.set_image(arboard::ImageData {
        width,
        height,
        bytes: image.as_raw().into(),
    })?)
}

pub fn set_files(files: &[PathBuf]) -> Result<()> {
    Ok(arboard::Clipboard::new()?.set().file_list(files)?)
}

pub fn report(result: Result<()>, window: &mut Window, cx: &mut App) {
    match result {
        Ok(()) => window.push_notification(Notification::success("Copied"), cx),
        Err(error) => fail(&error, window, cx),
    }
}
