//! Pictures of files: photos, frames of a video and pages of a PDF.

use std::{path::Path, sync::Arc};

use anyhow::{Context as _, Result};
use gpui::{App, RenderImage, Window};
use image::{DynamicImage, Frame, RgbaImage};
use smallvec::smallvec;
use tuxbox_core::{
    Monitor,
    job::extension,
    tools::{images, media, pdf},
};

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    /// The size of the original, which may be larger than `image`.
    pub width: u32,
    pub height: u32,
}

impl Picture {
    pub fn new(image: &DynamicImage) -> Self {
        Self { width: image.width(), height: image.height(), image: to_render(image.to_rgba8()) }
    }

    /// Frees the copy on the graphics card.
    pub fn release(&self, cx: &mut App) {
        cx.drop_image(self.image.clone(), None);
    }
}

pub fn to_render(mut image: RgbaImage) -> Arc<RenderImage> {
    // GPUI draws BGRA.
    image.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Arc::new(RenderImage::new(smallvec![Frame::new(image)]))
}

/// How large a picture has to be to look sharp in this window.
pub fn sharp(window: &Window) -> u32 {
    let size = window.viewport_size();
    (size.width.max(size.height).as_f32() * window.scale_factor()).clamp(800.0, 3000.0) as u32
}

/// The frame of a video at `seconds`, at most `side` pixels wide and high.
pub fn frame(path: &Path, seconds: f64, side: u32) -> Result<DynamicImage> {
    let scale = format!("scale='min({side},iw)':'min({side},ih)':force_original_aspect_ratio=decrease");
    let mut command = media::ffmpeg()?;
    command.args(["-ss", &seconds.max(0.0).to_string()]).arg("-i").arg(path);
    command.args(["-frames:v", "1", "-vf", &scale, "-f", "image2pipe", "-c:v", "png", "-"]);
    let png = Monitor::default().exec(&mut command)?;
    image::load_from_memory(&png).context("There is no picture at this time")
}

/// A picture of any file that has one, at most `side` pixels wide and high.
pub fn load(path: &Path, side: u32) -> Result<Picture> {
    if media::is_video(path) {
        return Ok(Picture::new(&frame(path, 0.0, side)?));
    }
    if extension(path) == "pdf" {
        return Ok(Picture::new(&pdf::render_page(path, 1, side)?));
    }
    let image = images::open(path)?;
    let (width, height) = (image.width(), image.height());
    Ok(Picture { width, height, ..Picture::new(&images::fit(image, side)) })
}
