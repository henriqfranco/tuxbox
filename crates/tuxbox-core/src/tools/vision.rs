//! Finding faces and cutting out subjects, on this computer.

use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use image::{DynamicImage, Rgba, RgbaImage, imageops};
use rustface::ImageData;
use tract_onnx::prelude::*;

use super::images::fit;
use crate::engine::CUTOUT_MODEL;

/// Faces as x, y, width and height, as fractions of the image.
pub fn faces(image: &DynamicImage) -> Result<Vec<[f64; 4]>> {
    let model = rustface::read_model(&include_bytes!("../../assets/seeta_fd_frontal_v1.0.bin")[..])?;
    let mut detector = rustface::create_detector_with_model(model);
    detector.set_min_face_size(20);
    detector.set_score_thresh(2.0);
    detector.set_pyramid_scale_factor(0.8);
    detector.set_slide_window_step(4, 4);
    let gray = fit(image.clone(), 1280).to_luma8();
    let (width, height) = (gray.width() as f64, gray.height() as f64);
    let found = detector.detect(&ImageData::new(&gray, gray.width(), gray.height()));
    Ok(found
        .iter()
        .map(|face| {
            let face = face.bbox();
            // The detector's box stops at the eyebrows and chin, so take in the whole head.
            let (margin_x, margin_y) = (face.width() as f64 * 0.12, face.height() as f64 * 0.2);
            let x = ((face.x() as f64 - margin_x) / width).clamp(0.0, 1.0);
            let y = ((face.y() as f64 - margin_y) / height).clamp(0.0, 1.0);
            let w = ((face.width() as f64 + margin_x * 2.0) / width).min(1.0 - x);
            let h = ((face.height() as f64 + margin_y * 2.0) / height).min(1.0 - y);
            [x, y, w, h]
        })
        .collect())
}

type Network = Arc<TypedRunnableModel>;

/// The network takes a moment to load, so it stays in memory once it has been used.
fn network() -> Result<Network> {
    static NETWORK: OnceLock<Network> = OnceLock::new();
    static LOADING: Mutex<()> = Mutex::new(());
    let _guard = LOADING.lock().unwrap();
    if let Some(network) = NETWORK.get() {
        return Ok(network.clone());
    }
    let network = tract_onnx::onnx()
        .model_for_path(CUTOUT_MODEL.path()?)?
        .with_input_fact(0, f32::fact([1, 3, SIDE, SIDE]).into())?
        .into_optimized()?
        .into_runnable()?;
    Ok(NETWORK.get_or_init(|| network).clone())
}

const SIDE: usize = 320;

/// Makes everything but the main subject transparent.
pub fn cut_out(image: &DynamicImage) -> Result<RgbaImage> {
    let network = network()?;
    let small = image.resize_exact(SIDE as u32, SIDE as u32, imageops::FilterType::Lanczos3).to_rgb8();
    let brightest = small.iter().copied().max().unwrap_or(255).max(1) as f32;
    let input = tract_ndarray::Array4::from_shape_fn((1, 3, SIDE, SIDE), |(_, channel, y, x)| {
        let (mean, deviation) = [(0.485, 0.229), (0.456, 0.224), (0.406, 0.225)][channel];
        (small.get_pixel(x as u32, y as u32)[channel] as f32 / brightest - mean) / deviation
    });
    let output = network.run(tvec!(Tensor::from(input).into()))?;
    let output = output[0].cast_to::<f32>()?;
    let scores = output.try_as_plain_ram()?.as_slice::<f32>()?.to_vec();
    let low = scores.iter().copied().fold(f32::INFINITY, f32::min);
    let high = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mask = scores.iter().map(|score| ((score - low) / (high - low).max(1e-6) * 255.0) as u8).collect();
    let mask = image::GrayImage::from_raw(SIDE as u32, SIDE as u32, mask).context("unexpected mask size")?;
    let mask = imageops::resize(&mask, image.width(), image.height(), imageops::FilterType::CatmullRom);
    let mut pixels = image.to_rgba8();
    for (Rgba([.., alpha]), mask) in pixels.pixels_mut().zip(mask.pixels()) {
        *alpha = (*alpha as u16 * mask[0] as u16 / 255) as u8;
    }
    Ok(pixels)
}
