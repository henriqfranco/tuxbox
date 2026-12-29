//! Image tools. ImageMagick reads and writes the formats, the pixel work happens here.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgba, RgbaImage, imageops};
use img_parts::{jpeg::Jpeg, png::Png, webp::WebP};

use super::{media, overlay, pdf, video, vision};
use crate::{
    engine::MAGICK,
    job::{Job, Output, extension},
    tool::{Category, Control, Field, Tool},
};

pub const IMAGES: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "webp", "avif", "tif", "tiff", "gif", "bmp", "psd", "dng", "cr2",
    "cr3", "nef", "arw", "raf", "orf", "rw2",
];
const WATERMARKABLE: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "webp", "avif", "tif", "tiff", "bmp", "pdf", "mp4", "mov", "m4v",
    "mkv", "webm",
];

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Images, id, name, summary)
}

pub const COVER_STYLE: Field =
    Field::choice("style", "Cover with", &[("blur", "Blur"), ("pixelate", "Pixels"), ("black", "Black box")]);
pub const COVER_STRENGTH: Field =
    Field::number("strength", "Strength", (10.0, 100.0, 5.0), 60.0, "%").when("style", &["blur", "pixelate"]);
const KEEP_METADATA: Field = Field::toggle("metadata", "Keep camera, date and location details", true);

pub const TOOLS: &[Tool] = &[
    tool("screenshot", "Screenshot", "Take a picture of an area, a window, a display or a long page.")
        .fields(&[
            Field::choice(
                "what",
                "Capture",
                &[("choose", "Area or window"), ("screen", "Full screen"), ("page", "Whole web page")],
            ),
            Field::text("address", "Web address", "example.com").when("what", &["page"]),
            Field::choice(
                "width",
                "As seen on a",
                &[("1280", "Computer"), ("768", "Tablet"), ("390", "Phone")],
            )
            .when("what", &["page"]),
            Field::choice("delay", "Wait", &[("0", "No"), ("3", "3 s"), ("5", "5 s"), ("10", "10 s")])
                .when("what", &["choose", "screen"]),
            Field::toggle("hide", "Hide TuxBox first", true).when("what", &["choose", "screen"]),
            Field::choice("format", "Save as", &[("png", "PNG"), ("jpg", "JPEG")]),
        ]),
    tool("blur-faces", "Blur Faces", "Hide every face in a photo behind a blur, pixels or a black box.")
        .files(IMAGES)
        .fields(&[COVER_STYLE, COVER_STRENGTH])
        .job("Blur Faces", blur_faces)
        .preview(),
    tool(
        "beautify-screenshot",
        "Beautify Screenshot",
        "Put a screenshot on a soft background, with a shadow around it.",
    )
    .files(IMAGES)
    .fields(&[
        Field::choice(
            "background",
            "Background",
            &[
                ("dusk", "Dusk"),
                ("glacier", "Glacier"),
                ("meadow", "Meadow"),
                ("ember", "Ember"),
                ("slate", "Slate"),
                ("color", "Solid color"),
                ("image", "Image"),
                ("none", "Transparent"),
            ],
        ),
        Field::new("color", "Color", Control::Color("#dfe7ee")).when("background", &["color"]),
        Field::new("image", "Image", Control::File(IMAGES)).when("background", &["image"]),
        Field::choice(
            "aspect",
            "Shape",
            &[
                ("auto", "Automatic"),
                ("16:9", "16:9"),
                ("4:3", "4:3"),
                ("1:1", "1:1"),
                ("4:5", "4:5"),
                ("9:16", "9:16"),
            ],
        ),
        Field::number("padding", "Padding", (0.0, 40.0, 1.0), 10.0, "%"),
        Field::number("radius", "Corner radius", (0.0, 10.0, 0.5), 2.0, "%"),
        Field::number("shadow", "Shadow", (0.0, 100.0, 5.0), 50.0, "%"),
    ])
    .job("Beautify", beautify)
    .preview(),
    tool(
        "remove-image-background",
        "Remove Background",
        "Separate people and things from what is behind them.",
    )
    .files(IMAGES)
    .fields(&[
        Field::choice(
            "background",
            "Background",
            &[("none", "Transparent"), ("white", "White"), ("color", "Color")],
        ),
        Field::new("color", "Color", Control::Color("#f0a020")).when("background", &["color"]),
        Field::toggle("crop", "Crop to the subject", false),
    ])
    .job("Remove Background", remove_background)
    .preview(),
    tool("convert-images", "Convert Images", "Convert between JPEG, PNG, HEIC, TIFF, WebP and AVIF.")
        .files(IMAGES)
        .fields(&[
            Field::choice(
                "format",
                "Format",
                &[
                    ("jpg", "JPEG"),
                    ("png", "PNG"),
                    ("heic", "HEIC"),
                    ("tiff", "TIFF"),
                    ("webp", "WebP"),
                    ("avif", "AVIF"),
                ],
            ),
            Field::number("quality", "Quality", (10.0, 100.0, 5.0), 90.0, "%")
                .when("format", &["jpg", "heic", "webp", "avif"]),
            KEEP_METADATA,
        ])
        .job("Convert", convert),
    tool("compress-images", "Compress Images", "Make pictures take less space and still look the same.")
        .files(IMAGES)
        .fields(&[
            Field::choice("quality", "Quality", &[("low", "Low"), ("medium", "Medium"), ("high", "High")])
                .starting_with("medium"),
            Field::choice(
                "format",
                "Save as",
                &[("keep", "Same format"), ("jpg", "JPEG"), ("webp", "WebP"), ("heic", "HEIC")],
            ),
            KEEP_METADATA,
        ])
        .job("Compress", compress),
    tool("resize-images", "Resize Images", "Set a new size in percent or pixels, for many pictures at once.")
        .files(IMAGES)
        .fields(&[
            Field::choice(
                "by",
                "Resize by",
                &[("longest", "Longest side"), ("percent", "Percentage"), ("size", "Size")],
            ),
            Field::number("longest", "Longest side", (16.0, 20000.0, 1.0), 1600.0, "px")
                .when("by", &["longest"]),
            Field::number("percent", "Percentage", (1.0, 400.0, 1.0), 50.0, "%").when("by", &["percent"]),
            Field::number("width", "Width", (1.0, 20000.0, 1.0), 1200.0, "px").when("by", &["size"]),
            Field::number("height", "Height", (1.0, 20000.0, 1.0), 800.0, "px").when("by", &["size"]),
            Field::toggle("keep", "Keep proportions", true).when("by", &["size"]),
            Field::toggle("enlarge", "Enlarge smaller images", false).when("by", &["longest", "size"]),
        ])
        .job("Resize", resize),
    tool("rotate-images", "Rotate Images", "Turn or mirror a whole batch of pictures.")
        .files(IMAGES)
        .fields(&[
            Field::choice(
                "turn",
                "Rotate",
                &[("90", "Right"), ("270", "Left"), ("180", "180°"), ("0", "None")],
            ),
            Field::toggle("flip_h", "Flip horizontally", false),
            Field::toggle("flip_v", "Flip vertically", false),
        ])
        .job("Rotate", rotate)
        .preview(),
    tool(
        "remove-image-metadata",
        "Remove Metadata",
        "Delete where, when and with which camera a photo was taken.",
    )
    .files(IMAGES)
    .fields(&[Field::toggle("orientation", "Keep which way up they are", true)])
    .job("Remove Metadata", remove_metadata),
    tool("color-picker", "Color Picker", "Get the color under the pointer as HEX, RGB, HSL or code.")
        .one_file(IMAGES),
    tool("redact-image", "Redact Image", "Hide parts of a picture so that nobody can bring them back.")
        .one_file(IMAGES)
        .fields(&[COVER_STYLE, COVER_STRENGTH]),
    tool(
        "annotate-screenshot",
        "Annotate Screenshot",
        "Point things out with arrows, boxes, text and numbers.",
    )
    .one_file(IMAGES),
    tool("add-watermark", "Watermark", "Mark photos, PDFs and videos with your name or logo.")
        .files(WATERMARKABLE)
        .fields(&[
            Field::choice("kind", "Watermark", &[("text", "Text"), ("logo", "Logo")]),
            Field::text("text", "Text", "© Your Name").when("kind", &["text"]),
            Field::new("color", "Color", Control::Color("#ffffff")).when("kind", &["text"]),
            Field::new("logo", "Logo", Control::File(&["png", "jpg", "jpeg", "svg", "webp"]))
                .when("kind", &["logo"]),
            Field::choice(
                "position",
                "Position",
                &[
                    ("top-left", "Top left"),
                    ("top", "Top"),
                    ("top-right", "Top right"),
                    ("center", "Middle"),
                    ("bottom-left", "Bottom left"),
                    ("bottom", "Bottom"),
                    ("bottom-right", "Bottom right"),
                    ("tiled", "Tiled"),
                ],
            )
            .starting_with("bottom-right"),
            Field::number("size", "Size", (1.0, 50.0, 1.0), 5.0, "%"),
            Field::number("margin", "Margin", (0.0, 20.0, 1.0), 3.0, "%"),
            Field::number("opacity", "Opacity", (5.0, 100.0, 5.0), 70.0, "%"),
        ])
        .job("Add Watermark", watermark)
        .preview(),
];

/// Runs ImageMagick with the arguments added by `args`.
pub fn magick(job: &Job, args: impl FnOnce(&mut Command)) -> Result<Vec<u8>> {
    let mut command = MAGICK.command()?;
    args(&mut command);
    let program = job.monitor.exec(&mut command);
    program.map_err(|error| {
        let text = error.to_string();
        if text.contains("no encode delegate") {
            anyhow!("This computer can’t write that format yet. For HEIC, install the libheif x265 plugin")
        } else if text.contains("exhausted") || text.contains("exceeds limit") {
            anyhow!("This picture is bigger than ImageMagick allows on this computer")
        } else if text.contains("@ error/") && !text.contains("No space left") {
            anyhow!("This picture is damaged, or in a format that can’t be read here")
        } else {
            error
        }
    })
}

pub fn not_a_picture(path: &Path) -> anyhow::Error {
    anyhow!("{} isn’t a picture, or it’s damaged", path.file_name().unwrap_or_default().display())
}

/// Opens any image the right way up.
pub fn open(path: &Path) -> Result<DynamicImage> {
    let decode = || -> Result<DynamicImage> {
        let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    };
    decode().or_else(|_| {
        let output = MAGICK.command()?.arg(first_frame(path)).args(["-auto-orient", "png:-"]).output()?;
        image::load_from_memory_with_format(&output.stdout, ImageFormat::Png).map_err(|_| not_a_picture(path))
    })
}

/// Shrinks to fit within `side`. Smaller images stay as they are.
pub fn fit(image: DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) > side { image.thumbnail(side, side) } else { image }
}

/// Only the first picture of animations and layered files.
fn first_frame(path: &Path) -> String {
    format!("{}[0]", path.display())
}

/// Saves `image` in the format of `source`, or as PNG if that format can't be written here.
pub fn save_like(job: &Job, image: &DynamicImage, source: &Path) -> Result<PathBuf> {
    let extension = extension(source);
    let out = match extension.as_str() {
        "jpg" | "jpeg" => {
            let out = job.out.named_after(source, &extension)?;
            let file = std::io::BufWriter::new(fs::File::create(&out)?);
            image
                .to_rgb8()
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(file, 93))?;
            return Ok(out);
        }
        "webp" | "tif" | "tiff" | "bmp" => job.out.named_after(source, &extension)?,
        _ => job.out.named_after(source, "png")?,
    };
    if extension == "bmp" {
        DynamicImage::from(image.to_rgb8()).save(&out)?
    } else {
        image.save(&out)?
    }
    Ok(out)
}

/// Covers part of an image. `area` is x, y, width and height as fractions of the image.
pub fn cover(image: &mut RgbaImage, area: [f64; 4], style: &str, strength: f64) {
    let (width, height) = (image.width() as f64, image.height() as f64);
    let x = (area[0] * width).floor().clamp(0.0, width) as u32;
    let y = (area[1] * height).floor().clamp(0.0, height) as u32;
    let w = ((area[2] * width).ceil() as u32).min(image.width() - x);
    let h = ((area[3] * height).ceil() as u32).min(image.height() - y);
    if w == 0 || h == 0 {
        return;
    }
    let patch = match style {
        "black" => RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255])),
        // Throwing away detail before scaling back up is what makes both styles impossible to undo.
        _ => {
            let block = (w.min(h) as f64 * strength / 100.0 / 3.0).max(4.0);
            let small = |side: u32| ((side as f64 / block).round() as u32).clamp(1, side);
            let part = imageops::crop_imm(image, x, y, w, h).to_image();
            let tiny = imageops::resize(&part, small(w), small(h), imageops::FilterType::Triangle);
            let filter = if style == "blur" {
                imageops::FilterType::CatmullRom
            } else {
                imageops::FilterType::Nearest
            };
            imageops::resize(&tiny, w, h, filter)
        }
    };
    imageops::replace(image, &patch, x as i64, y as i64);
}

fn blur_faces(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut found = 0;
    let output = job.each(|file| {
        let image = open(file)?;
        let faces = vision::faces(&image)?;
        if faces.is_empty() && !job.preview {
            let copy = job.out.file(file.file_name().context("no file name")?)?;
            fs::copy(file, &copy)?;
            return Ok(Output::files([copy]));
        }
        found += faces.len();
        let mut pixels = image.into_rgba8();
        for face in faces {
            cover(&mut pixels, face, s.get("style"), s.number("strength"));
        }
        Ok(Output::files([save_like(job, &pixels.into(), file)?]))
    })?;
    Ok(output.note(match found {
        0 => "No faces found".into(),
        1 => "1 face covered".into(),
        n => format!("{n} faces covered"),
    }))
}

fn beautify(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let background = match s.get("background") {
        "color" => overlay::Background::Color(s.get("color").to_owned()),
        "image" => {
            let path = Path::new(s.get("image"));
            ensure!(path.is_file(), "Choose a background image first");
            overlay::Background::Image(open(path)?)
        }
        "none" => overlay::Background::None,
        name => overlay::Background::Gradient(match name {
            "glacier" => ["#d7e9f2", "#6fa3bf"],
            "meadow" => ["#e3edc8", "#7fa66f"],
            "ember" => ["#f7c873", "#c9543c"],
            "slate" => ["#4c5d6e", "#1b2733"],
            _ => ["#f2b8a2", "#5c6794"],
        }),
    };
    let aspect = s
        .get("aspect")
        .split_once(':')
        .and_then(|(w, h)| Some(w.parse::<f64>().ok()? / h.parse::<f64>().ok()?));
    job.each(|file| {
        let framed = overlay::frame(
            &open(file)?,
            &background,
            aspect,
            s.number("padding"),
            s.number("radius"),
            s.number("shadow"),
        )?;
        let out = job.out.named_after(file, "png")?;
        framed.save(&out)?;
        Ok(Output::files([out]))
    })
}

fn remove_background(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let mut cutout = vision::cut_out(&open(file)?)?;
        if s.on("crop") {
            let solid = || cutout.enumerate_pixels().filter(|(_, _, pixel)| pixel[3] > 25);
            let x = solid().map(|(x, ..)| x).min().context("No subject found in this photo")?;
            let y = solid().map(|(_, y, _)| y).min().unwrap_or(0);
            let right = solid().map(|(x, ..)| x).max().unwrap_or(0);
            let bottom = solid().map(|(_, y, _)| y).max().unwrap_or(0);
            cutout = imageops::crop_imm(&cutout, x, y, right - x + 1, bottom - y + 1).to_image();
        }
        if !s.is("background", "none") {
            let color = if s.is("background", "white") { [255; 4] } else { s.color("color") };
            let mut solid = RgbaImage::from_pixel(cutout.width(), cutout.height(), Rgba(color));
            imageops::overlay(&mut solid, &cutout, 0, 0);
            cutout = solid;
        }
        let out = job.out.named_after(file, "png")?;
        cutout.save(&out)?;
        Ok(Output::files([out]))
    })
}

/// Removes everything but the color profile, which is needed to show the colors correctly.
fn strip_unless(command: &mut Command, keep: bool) {
    if !keep {
        command.args(["+profile", "!icc,!icm,*", "+set", "comment"]);
    }
}

fn convert(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each_at_once(|file| {
        let out = job.out.named_after(file, s.get("format"))?;
        magick(job, |command| {
            command.arg(first_frame(file)).arg("-auto-orient");
            if s.is("format", "jpg") {
                command.args(["-background", "white", "-alpha", "remove"]);
            }
            strip_unless(command, s.on("metadata"));
            if !matches!(s.get("format"), "png" | "tiff") {
                command.args(["-quality", s.get("quality")]);
            }
            command.arg(&out);
        })?;
        Ok(Output::files([out]))
    })
}

fn compress(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let quality = match s.get("quality") {
        "high" => "85",
        "low" => "55",
        _ => "72",
    };
    let saved = AtomicU64::new(0);
    let output = job.each_at_once(|file| {
        let format = if s.is("format", "keep") { extension(file) } else { s.get("format").to_owned() };
        let out = job.out.named_after(file, &format)?;
        magick(job, |command| {
            command.arg(first_frame(file)).arg("-auto-orient");
            if format == "jpg" {
                command.args(["-background", "white", "-alpha", "remove"]);
            }
            strip_unless(command, s.on("metadata"));
            if format == "png" {
                // PNG has no quality setting. Fewer colors is what makes it smaller.
                if !s.is("quality", "high") {
                    command.args([
                        "-dither",
                        "FloydSteinberg",
                        "-colors",
                        if s.is("quality", "low") { "64" } else { "256" },
                    ]);
                }
                command.args(["-define", "png:compression-level=9"]);
            } else {
                command.args(["-quality", quality]);
            }
            command.arg(&out);
        })?;
        let (before, after) = (fs::metadata(file)?.len(), fs::metadata(&out)?.len());
        if after >= before {
            return Ok(Output::files([job.out.original(file, out)?]));
        }
        saved.fetch_add(before - after, Ordering::Relaxed);
        Ok(Output::files([out]))
    })?;
    Ok(output.note(video::saved_note(saved.into_inner())))
}

/// Formats that can be read but not written are saved as JPEG.
fn writable_extension(file: &Path) -> String {
    match extension(file).as_str() {
        "heic" | "heif" | "psd" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2" => {
            "jpg".into()
        }
        other => other.into(),
    }
}

fn resize(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let only_shrink = if s.on("enlarge") { "" } else { ">" };
    let geometry = match s.get("by") {
        "percent" => format!("{}%", s.get("percent")),
        "size" if s.on("keep") => format!("{}x{}{only_shrink}", s.get("width"), s.get("height")),
        "size" => format!("{}x{}!", s.get("width"), s.get("height")),
        _ => format!("{0}x{0}{only_shrink}", s.get("longest")),
    };
    job.each_at_once(|file| {
        let out = job.out.named_after(file, &writable_extension(file))?;
        magick(job, |command| {
            command
                .arg(first_frame(file))
                .args(["-auto-orient", "-resize", &geometry, "-quality", "92"])
                .arg(&out);
        })?;
        Ok(Output::files([out]))
    })
}

fn rotate(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each_at_once(|file| {
        let out = job.out.named_after(file, &writable_extension(file))?;
        magick(job, |command| {
            command.arg(first_frame(file)).args(["-auto-orient", "-rotate", s.get("turn")]);
            command.args(s.on("flip_h").then_some("-flop")).args(s.on("flip_v").then_some("-flip"));
            command.args(["-quality", "95"]).arg(&out);
        })?;
        Ok(Output::files([out]))
    })
}

/// The smallest EXIF block that holds only the orientation.
fn orientation_exif(orientation: u8) -> Vec<u8> {
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
    exif
}

/// Removes metadata without touching the pixels. Returns `None` for formats this can't be done for.
fn strip_metadata(bytes: Vec<u8>, extension: &str, keep_orientation: bool) -> Result<Option<Vec<u8>>> {
    use img_parts::ImageEXIF;
    let orientation = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()?
        .into_decoder()
        .and_then(|mut decoder| decoder.orientation())
        .map_or(1, |orientation| orientation.to_exif());
    let exif = (keep_orientation && orientation > 1).then(|| orientation_exif(orientation).into());
    let mut out = Vec::new();
    match extension {
        "jpg" | "jpeg" => {
            let mut jpeg = Jpeg::from_bytes(bytes.into())?;
            // APP1 holds EXIF and XMP, APP13 holds IPTC, COM holds comments.
            jpeg.segments_mut().retain(|segment| !matches!(segment.marker(), 0xe1 | 0xed | 0xfe));
            jpeg.set_exif(exif);
            jpeg.encoder().write_to(&mut out)?;
        }
        "png" => {
            let mut png = Png::from_bytes(bytes.into())?;
            png.chunks_mut()
                .retain(|chunk| !matches!(&chunk.kind(), b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME"));
            png.set_exif(exif);
            png.encoder().write_to(&mut out)?;
        }
        "webp" => {
            let mut webp = WebP::from_bytes(bytes.into())?;
            webp.remove_chunks_by_id(*b"XMP ");
            webp.set_exif(exif);
            webp.encoder().write_to(&mut out)?;
        }
        _ => return Ok(None),
    }
    Ok(Some(out))
}

fn remove_metadata(job: &Job) -> Result<Output> {
    job.each_at_once(|file| {
        let keep = job.settings.on("orientation");
        let clean = strip_metadata(fs::read(file)?, &extension(file), keep);
        if let Some(clean) = clean.map_err(|_| not_a_picture(file))? {
            let out = job.out.file(file.file_name().context("no file name")?)?;
            fs::write(&out, clean)?;
            return Ok(Output::files([out]));
        }
        let out = job.out.named_after(file, &writable_extension(file))?;
        magick(job, |command| {
            command
                .arg(first_frame(file))
                .args(keep.then_some("-auto-orient"))
                .args(["-strip", "-quality", "95"])
                .arg(&out);
        })?;
        Ok(Output::files([out]))
    })
}

fn watermark(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let logo = if s.is("kind", "logo") {
        let path = Path::new(s.get("logo"));
        ensure!(path.is_file(), "Choose a logo first");
        Some(open(path)?)
    } else {
        if s.get("text").trim().is_empty() {
            bail!("Type the watermark text first");
        }
        None
    };
    let mark = |width, height| overlay::watermark(width, height, logo.as_ref(), s);
    let work = tempfile::tempdir()?;
    job.each(|file| {
        if extension(file) == "pdf" {
            let mut document = pdf::open(file, "")?;
            for page in document.get_pages().into_values() {
                let [_, _, width, height] = pdf::page_box(&document, page);
                pdf::stamp(
                    &mut document,
                    page,
                    &mark(width as u32 * 2, height as u32 * 2)?,
                    [0.0, 0.0, 1.0, 1.0],
                )?;
            }
            return pdf::save(job, &mut document, file).map(|out| Output::files([out]));
        }
        let overlay = work.path().join("mark.png");
        if media::is_video(file) {
            let info = media::probe(file)?;
            let (width, height) = info.size().context("This file has no picture")?;
            mark(width, height)?.save(&overlay)?;
            let out = job.out.named_after(file, "mp4")?;
            let mut command = media::ffmpeg()?;
            command.arg("-i").arg(file).arg("-i").arg(&overlay);
            command.args([
                "-filter_complex",
                "[0:v][1:v]overlay,scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p",
            ]);
            command.args([
                "-map",
                "0:a?",
                "-c:v",
                "libx264",
                "-crf",
                "19",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ]);
            media::run(job, file, info.duration, command.arg(&out))?;
            return Ok(Output::files([out]));
        }
        let image = open(file)?;
        mark(image.width(), image.height())?.save(&overlay)?;
        let out = job.out.named_after(file, &writable_extension(file))?;
        magick(job, |command| {
            command.arg(first_frame(file)).arg("-auto-orient").arg(&overlay);
            command.args(["-compose", "over", "-composite", "-quality", "93"]).arg(&out);
        })?;
        Ok(Output::files([out]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covering_hides_the_details_and_nothing_else() {
        let checker =
            RgbaImage::from_fn(40, 40, |x, y| Rgba(if (x + y) % 2 == 0 { [255; 4] } else { [0, 0, 0, 255] }));
        for style in ["black", "blur", "pixelate"] {
            let mut image = checker.clone();
            cover(&mut image, [0.25, 0.25, 0.5, 0.5], style, 100.0);
            assert_eq!(image.get_pixel(5, 5), checker.get_pixel(5, 5), "{style}");
            let (a, b) = (image.get_pixel(20, 20)[0], image.get_pixel(21, 20)[0]);
            assert!(a.abs_diff(b) < 30, "{style} still shows the pattern");
            // Reaching past the edge must not panic.
            cover(&mut image, [0.9, 0.9, 0.5, 0.5], style, 10.0);
        }
    }

    #[test]
    fn metadata_goes_and_orientation_stays() {
        let mut bytes = Vec::new();
        RgbaImage::new(4, 2).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        let mut png = Png::from_bytes(bytes.into()).unwrap();
        img_parts::ImageEXIF::set_exif(&mut png, Some(orientation_exif(6).into()));
        png.chunks_mut().insert(1, img_parts::png::PngChunk::new(*b"tEXt", "Author\0me".into()));
        let tagged = png.encoder().bytes().to_vec();
        let clean = |keep| strip_metadata(tagged.clone(), "png", keep).unwrap().unwrap();
        let has = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
        assert!(has(&tagged, b"Author") && !has(&clean(true), b"Author"));
        assert!(has(&clean(true), b"eXIf") && !has(&clean(false), b"eXIf"));
    }
}
