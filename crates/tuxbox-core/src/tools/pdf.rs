//! Reading, rearranging and drawing on PDF files.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use image::{DynamicImage, RgbaImage};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

use super::images;
use crate::{
    engine::{PDFTOPPM, PDFTOTEXT},
    job::{Job, Monitor, extension},
};

pub const PDF: &[&str] = &["pdf"];

/// Paper sizes in points.
pub const A4: (f32, f32) = (595.0, 842.0);
pub const LETTER: (f32, f32) = (612.0, 792.0);

pub fn paper(name: &str) -> Option<(f32, f32)> {
    match name {
        "a4" => Some(A4),
        "letter" => Some(LETTER),
        _ => None,
    }
}

pub fn open(path: &Path, password: &str) -> Result<Document> {
    let name = path.file_name().unwrap_or_default().display();
    let document = match Document::load_with_password(path, password) {
        Err(lopdf::Error::Decryption(_) | lopdf::Error::InvalidPassword) if password.is_empty() => {
            bail!("{name} is protected. Use Remove Password first")
        }
        Err(lopdf::Error::Decryption(_) | lopdf::Error::InvalidPassword) => {
            bail!("That password doesn’t open {name}")
        }
        Err(lopdf::Error::IO(error)) => {
            return Err(error).with_context(|| format!("Couldn’t read {name}"));
        }
        other => other.map_err(|_| anyhow!("{name} isn’t a PDF, or it’s damaged"))?,
    };
    ensure!(!document.get_pages().is_empty(), "{name} has no pages");
    Ok(document)
}

/// Writes `document` to the job's folder, named after `source`.
pub fn save(job: &Job, document: &mut Document, source: &Path) -> Result<PathBuf> {
    let out = job.out.named_after(source, "pdf")?;
    document.prune_objects();
    document.compress();
    document.save(&out)?;
    Ok(out)
}

fn inherited<'a>(document: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = document.get_dictionary(page).ok()?;
    // Page trees are shallow. The limit is for files whose tree loops.
    for _ in 0..64 {
        if let Ok(value) = node.get(key) {
            return document.dereference(value).ok().map(|(_, value)| value);
        }
        node = document.get_dictionary(node.get(b"Parent").and_then(Object::as_reference).ok()?).ok()?;
    }
    None
}

/// Copies what a page inherits from its parents onto the page itself.
fn inherit(document: &mut Document, page: ObjectId) -> Result<()> {
    for key in ["Resources", "MediaBox", "CropBox", "Rotate"] {
        if let Some(value) = inherited(document, page, key.as_bytes()).cloned() {
            document.get_dictionary_mut(page)?.set(key, value);
        }
    }
    Ok(())
}

/// The visible part of a page before rotation: left, bottom, width and height in points.
pub fn page_box(document: &Document, page: ObjectId) -> [f32; 4] {
    let read = |key: &[u8]| {
        let corners: Vec<f32> = inherited(document, page, key)?
            .as_array()
            .ok()?
            .iter()
            .filter_map(|n| document.dereference(n).ok()?.1.as_float().ok())
            .collect();
        let [x1, y1, x2, y2] = corners[..] else { return None };
        ((x1 - x2).abs() > 1.0 && (y1 - y2).abs() > 1.0)
            .then(|| [x1.min(x2), y1.min(y2), (x1 - x2).abs(), (y1 - y2).abs()])
    };
    read(b"CropBox").or_else(|| read(b"MediaBox")).unwrap_or([0.0, 0.0, LETTER.0, LETTER.1])
}

/// How far the page is turned clockwise when shown: 0, 90, 180 or 270.
pub fn rotation(document: &Document, page: ObjectId) -> i64 {
    inherited(document, page, b"Rotate").and_then(|turn| turn.as_i64().ok()).unwrap_or(0).rem_euclid(360)
}

/// Width and height of the page as shown, in points.
pub fn shown_size(document: &Document, page: ObjectId) -> (f32, f32) {
    let [_, _, width, height] = page_box(document, page);
    if rotation(document, page) % 180 == 90 { (height, width) } else { (width, height) }
}

/// Maps a point on the page as shown, from its top left corner in fractions, to PDF coordinates.
fn point(document: &Document, page: ObjectId, u: f64, v: f64) -> (f64, f64) {
    let [left, bottom, width, height] = page_box(document, page).map(f64::from);
    let (x, y) = match rotation(document, page) {
        90 => (v, u),
        180 => (1.0 - u, v),
        270 => (1.0 - v, 1.0 - u),
        _ => (u, 1.0 - v),
    };
    (left + x * width, bottom + y * height)
}

/// The matrix that puts a unit square on `area`, which is given in fractions of the page as shown.
fn placement(document: &Document, page: ObjectId, [x, y, w, h]: [f64; 4]) -> [f64; 6] {
    let origin = point(document, page, x, y + h);
    let right = point(document, page, x + w, y + h);
    let up = point(document, page, x, y);
    [right.0 - origin.0, right.1 - origin.1, up.0 - origin.0, up.1 - origin.1, origin.0, origin.1]
}

/// `area` as a PDF rectangle.
pub fn rectangle(document: &Document, page: ObjectId, [x, y, w, h]: [f64; 4]) -> [f32; 4] {
    let (a, b) = (point(document, page, x, y), point(document, page, x + w, y + h));
    [a.0.min(b.0) as f32, a.1.min(b.1) as f32, a.0.max(b.0) as f32, a.1.max(b.1) as f32]
}

/// The reverse of [`rectangle`].
pub fn area(document: &Document, page: ObjectId, [x1, y1, x2, y2]: [f32; 4]) -> [f64; 4] {
    let [left, bottom, width, height] = page_box(document, page);
    let shown = |x: f32, y: f32| {
        let (x, y) = (((x - left) / width) as f64, ((y - bottom) / height) as f64);
        match rotation(document, page) {
            90 => (y, x),
            180 => (1.0 - x, y),
            270 => (1.0 - y, 1.0 - x),
            _ => (x, 1.0 - y),
        }
    };
    let (a, b) = (shown(x1, y1), shown(x2, y2));
    [a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs()]
}

fn numbers(values: &[f32]) -> Object {
    Object::Array(values.iter().map(|value| Object::Real(f64::from(*value))).collect())
}

fn matrix(m: [f64; 6]) -> String {
    m.map(|n| format!("{n:.4}")).join(" ")
}

/// Wraps what is on the page between `before` and `after`.
fn wrap_contents(document: &mut Document, page: ObjectId, before: &str, after: &str) -> Result<()> {
    let mut parts = vec![document.add_object(Stream::new(dictionary! {}, before.as_bytes().to_vec()))];
    parts.extend(document.get_page_contents(page));
    parts.push(document.add_object(Stream::new(dictionary! {}, after.as_bytes().to_vec())));
    let contents: Vec<Object> = parts.into_iter().map(Object::Reference).collect();
    document.get_dictionary_mut(page)?.set("Contents", contents);
    Ok(())
}

fn image_object(document: &mut Document, image: &RgbaImage) -> ObjectId {
    let dict = |space: &str| {
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => space, "BitsPerComponent" => 8,
            "Width" => image.width() as i64, "Height" => image.height() as i64,
        }
    };
    let mut picture =
        Stream::new(dict("DeviceRGB"), image.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect());
    if image.pixels().any(|pixel| pixel[3] < 255) {
        let mask = Stream::new(dict("DeviceGray"), image.pixels().map(|pixel| pixel[3]).collect());
        picture.dict.set("SMask", document.add_object(mask));
    }
    document.add_object(picture)
}

/// Draws `image` on top of the page. `area` is in fractions of the page as shown.
pub fn stamp(document: &mut Document, page: ObjectId, image: &RgbaImage, area: [f64; 4]) -> Result<()> {
    inherit(document, page)?;
    let object = image_object(document, image);
    let name = format!("TuxBox{}", object.0);
    document.add_xobject(page, name.as_bytes(), object)?;
    let place = matrix(placement(document, page, area));
    wrap_contents(document, page, "q\n", &format!("\nQ\nq {place} cm /{name} Do Q\n"))
}

/// A word and where it is, in fractions of the page as shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub area: [f64; 4],
    /// Words with the same number are on the same line.
    pub line: usize,
}

/// Joins words into lines of text.
pub fn lines(words: &[Word]) -> String {
    let mut text = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            text.push(if words[i - 1].line == word.line { ' ' } else { '\n' });
        }
        text.push_str(&word.text);
    }
    text
}

/// The font of invisible text: every character is an empty box half as wide as it is tall.
pub fn invisible_font(document: &mut Document) -> ObjectId {
    let font = include_bytes!("../../assets/glyphless.ttf").to_vec();
    let length = font.len() as i64;
    let file = document.add_object(Stream::new(dictionary! { "Length1" => length }, font));
    let descriptor = document.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => "GlyphLessFont", "Flags" => 5, "ItalicAngle" => 0,
        "Ascent" => 1000, "Descent" => -1, "CapHeight" => 1000, "StemV" => 80,
        "FontBBox" => numbers(&[0.0, 0.0, 500.0, 1000.0]), "FontFile2" => file,
    });
    let glyphs = document.add_object(Stream::new(dictionary! {}, [0, 1].repeat(65536)));
    let system = dictionary! {
        "Registry" => Object::string_literal("Adobe"), "Ordering" => Object::string_literal("Identity"), "Supplement" => 0,
    };
    let descendant = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "GlyphLessFont", "CIDSystemInfo" => system,
        "FontDescriptor" => descriptor, "DW" => 500, "CIDToGIDMap" => glyphs,
    });
    let unicode = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Identity def /CMapType 2 def \
                   1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0000> <FFFF> <0000> endbfrange \
                   endcmap end end";
    let unicode = document.add_object(Stream::new(dictionary! {}, unicode.into()));
    document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "GlyphLessFont", "Encoding" => "Identity-H",
        "DescendantFonts" => vec![descendant.into()], "ToUnicode" => unicode,
    })
}

/// Puts selectable but invisible text over the page.
pub fn add_text_layer(document: &mut Document, page: ObjectId, font: ObjectId, words: &[Word]) -> Result<()> {
    inherit(document, page)?;
    let mut content = String::from("\nQ\nBT 3 Tr /TuxBoxText 1 Tf\n");
    for word in words {
        let codes: Vec<u16> = word.text.encode_utf16().collect();
        let mut place = placement(document, page, word.area);
        // At size 1 a character is half a unit wide, so squeeze the word into its box.
        let width = codes.len().max(1) as f64 / 2.0;
        place[0] /= width;
        place[1] /= width;
        let hex: String = codes.iter().chain(&[32]).map(|code| format!("{code:04X}")).collect();
        content += &format!("{} Tm <{hex}> Tj\n", matrix(place));
    }
    content += "ET\n";
    let resources = match document.get_or_create_resources(page)? {
        Object::Reference(id) => {
            let id = *id;
            document.get_dictionary_mut(id)?
        }
        resources => resources.as_dict_mut()?,
    };
    let fonts = match resources.get(b"Font").cloned() {
        Ok(Object::Reference(id)) => document.get_dictionary_mut(id)?,
        Ok(Object::Dictionary(_)) => resources.get_mut(b"Font")?.as_dict_mut()?,
        _ => {
            resources.set("Font", dictionary! {});
            resources.get_mut(b"Font")?.as_dict_mut()?
        }
    };
    fonts.set("TuxBoxText", font);
    wrap_contents(document, page, "q\n", &content)
}

/// Replaces everything on a page with a picture of the same size.
pub fn replace_with_image(document: &mut Document, page: ObjectId, picture: Stream) -> Result<()> {
    let (width, height) = shown_size(document, page);
    let parent = document.get_dictionary(page)?.get(b"Parent")?.clone();
    let mut fresh = image_page(document, picture, (width, height), [0.0, 0.0, width, height]);
    fresh.set("Parent", parent);
    document.set_object(page, fresh);
    Ok(())
}

/// A page with one picture. `frame` is where it goes: left, bottom, width and height in points.
fn image_page(
    document: &mut Document,
    picture: Stream,
    (width, height): (f32, f32),
    frame: [f32; 4],
) -> Dictionary {
    let picture = document.add_object(picture);
    let [x, y, w, h] = frame;
    let content = document
        .add_object(Stream::new(dictionary! {}, format!("q {w} 0 0 {h} {x} {y} cm /Image Do Q").into()));
    dictionary! {
        "Type" => "Page", "MediaBox" => numbers(&[0.0, 0.0, width, height]), "Contents" => content,
        "Resources" => dictionary! { "XObject" => dictionary! { "Image" => picture } },
    }
}

/// Encodes a picture for a PDF as JPEG.
pub fn jpeg(image: &DynamicImage, quality: u8) -> Result<Stream> {
    let mut data = Vec::new();
    image
        .to_rgb8()
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality))?;
    Ok(jpeg_stream(data, image.width(), image.height(), "DeviceRGB"))
}

fn jpeg_stream(data: Vec<u8>, width: u32, height: u32, space: &str) -> Stream {
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => space, "BitsPerComponent" => 8,
        "Width" => width as i64, "Height" => height as i64, "Filter" => "DCTDecode",
    };
    Stream::new(dict, data).with_compression(false)
}

/// How images become pages.
#[derive(Clone, Copy, Default)]
pub struct Sheet {
    /// Without a paper size, each page is as large as its image.
    pub paper: Option<(f32, f32)>,
    /// Turn the paper sideways. `None` follows the image.
    pub landscape: Option<bool>,
    /// In points.
    pub margin: f32,
}

/// Makes a document with one page per image.
pub fn from_images(paths: &[PathBuf], sheet: Sheet) -> Result<Document> {
    let mut document = Document::with_version("1.5");
    let mut kids = Vec::new();
    for path in paths {
        let image = images::open(path)?;
        let raw = image::ImageReader::open(path)?.with_guessed_format()?;
        // A JPEG that is already the right way up goes in as it is.
        let as_is = raw.format() == Some(image::ImageFormat::Jpeg)
            && image::image_dimensions(path)? == (image.width(), image.height())
            && image.color() == image::ColorType::Rgb8
            && !matches!(extension(path).as_str(), "heic" | "heif");
        let picture = if as_is && upright(path) {
            jpeg_stream(fs::read(path)?, image.width(), image.height(), "DeviceRGB")
        } else if image.color().has_alpha() || extension(path) == "png" {
            let flat = flatten(&image);
            Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
                    "Width" => flat.width() as i64, "Height" => flat.height() as i64,
                },
                flat.into_raw(),
            )
        } else {
            jpeg(&image, 92)?
        };
        let (iw, ih) = (image.width() as f32, image.height() as f32);
        let landscape = sheet.landscape.unwrap_or(iw > ih);
        // Images without a paper size are shown at 144 dpi, about their size on a screen.
        let (width, height) = match sheet.paper {
            None => (iw / 2.0 + sheet.margin * 2.0, ih / 2.0 + sheet.margin * 2.0),
            Some((w, h)) => {
                if landscape {
                    (h, w)
                } else {
                    (w, h)
                }
            }
        };
        let scale = ((width - sheet.margin * 2.0) / iw).min((height - sheet.margin * 2.0) / ih);
        let (w, h) = (iw * scale, ih * scale);
        let page = image_page(
            &mut document,
            picture,
            (width, height),
            [(width - w) / 2.0, (height - h) / 2.0, w, h],
        );
        kids.push(document.add_object(page));
    }
    set_pages(&mut document, &kids)?;
    Ok(document)
}

fn upright(path: &Path) -> bool {
    use image::ImageDecoder;
    let decoder = image::ImageReader::open(path)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())
        .and_then(|r| r.into_decoder().ok());
    decoder.is_some_and(|mut decoder| {
        decoder.orientation().is_ok_and(|o| o == image::metadata::Orientation::NoTransforms)
    })
}

fn flatten(image: &DynamicImage) -> image::RgbImage {
    let mut white = RgbaImage::from_pixel(image.width(), image.height(), image::Rgba([255; 4]));
    image::imageops::overlay(&mut white, &image.to_rgba8(), 0, 0);
    DynamicImage::from(white).into_rgb8()
}

/// Makes `pages` the pages of the document, in that order.
fn set_pages(document: &mut Document, pages: &[ObjectId]) -> Result<()> {
    let kids: Vec<Object> = pages.iter().map(|page| Object::Reference(*page)).collect();
    let root =
        document.add_object(dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids });
    for page in pages {
        document.get_dictionary_mut(*page)?.set("Parent", root);
    }
    match document.catalog_mut() {
        Ok(catalog) => catalog.set("Pages", root),
        Err(_) => {
            let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
            document.trailer.set("Root", catalog);
        }
    }
    Ok(())
}

/// A new document with these pages of `document`: page number and how far to turn it clockwise.
pub fn select(document: &Document, pages: &[(u32, i64)]) -> Result<Document> {
    ensure!(!pages.is_empty(), "No pages are left");
    let mut result = document.clone();
    let numbered = result.get_pages();
    let mut chosen = Vec::new();
    for (number, turn) in pages {
        let id = *numbered.get(number).with_context(|| format!("There is no page {number}"))?;
        inherit(&mut result, id)?;
        // A page that is used twice needs a copy, because it can only have one parent.
        let turned = (rotation(document, id) + turn).rem_euclid(360);
        let id =
            if chosen.contains(&id) { result.add_object(result.get_dictionary(id)?.clone()) } else { id };
        result.get_dictionary_mut(id)?.set("Rotate", turned);
        chosen.push(id);
    }
    set_pages(&mut result, &chosen)?;
    if chosen.len() != numbered.len() {
        // These point at pages by reference, which would keep removed pages inside the file.
        for key in ["Outlines", "Names", "Dests", "StructTreeRoot", "PageLabels", "OpenAction", "Threads"] {
            result.catalog_mut()?.remove(key.as_bytes());
        }
        for id in numbered.values().filter(|id| !chosen.contains(id)) {
            result.objects.remove(id);
        }
    }
    result.prune_objects();
    Ok(result)
}

/// Joins documents. With `titles`, each document gets a bookmark.
pub fn merge(documents: Vec<Document>, titles: Option<&[String]>) -> Result<Document> {
    let mut result = Document::with_version("1.7");
    let mut pages = Vec::new();
    for (index, mut document) in documents.into_iter().enumerate() {
        document.renumber_objects_with(result.max_id + 1);
        let numbered: Vec<_> = document.get_pages().into_values().collect();
        for page in &numbered {
            inherit(&mut document, *page)?;
        }
        if let (Some(titles), Some(first)) = (titles, numbered.first()) {
            result.add_bookmark(lopdf::Bookmark::new(titles[index].clone(), [0.0; 3], 0, *first), None);
        }
        pages.extend(numbered);
        result.max_id = document.max_id;
        result.objects.extend(document.objects);
    }
    set_pages(&mut result, &pages)?;
    if titles.is_some()
        && let Some(outline) = result.build_outline()
    {
        result.catalog_mut()?.set("Outlines", outline);
    }
    Ok(result)
}

/// Cuts a page down to `area`, in fractions of the page as shown.
pub fn crop(document: &mut Document, page: ObjectId, area: [f64; 4]) -> Result<()> {
    let bounds = numbers(&rectangle(document, page, area));
    let dict = document.get_dictionary_mut(page)?;
    for key in ["TrimBox", "BleedBox", "ArtBox"] {
        dict.remove(key.as_bytes());
    }
    dict.set("MediaBox", bounds.clone());
    dict.set("CropBox", bounds);
    Ok(())
}

/// Scales every page to fit on `paper`, keeping its orientation.
pub fn fit_pages(document: &mut Document, paper: (f32, f32)) -> Result<()> {
    for page in document.get_pages().into_values() {
        inherit(document, page)?;
        let [x, y, w, h] = page_box(document, page);
        let (width, height) = if w > h { (paper.1, paper.0) } else { paper };
        let scale = (width / w).min(height / h);
        let (dx, dy) = ((width - w * scale) / 2.0 - x * scale, (height - h * scale) / 2.0 - y * scale);
        wrap_contents(document, page, &format!("q {scale} 0 0 {scale} {dx} {dy} cm\n"), "\nQ\n")?;
        for annotation in document.get_page_annotations_mut(page).unwrap_or_default() {
            let Ok(rect) = annotation.get(b"Rect").and_then(Object::as_array) else { continue };
            let moved: Vec<f32> = rect
                .iter()
                .filter_map(|n| n.as_float().ok())
                .zip([dx, dy, dx, dy])
                .map(|(n, d)| n * scale + d)
                .collect();
            annotation.set("Rect", numbers(&moved));
        }
        let dict = document.get_dictionary_mut(page)?;
        dict.remove(b"CropBox");
        dict.set("MediaBox", numbers(&[0.0, 0.0, width, height]));
    }
    Ok(())
}

/// Stacks all pages into a single tall one.
pub fn stack_pages(document: &Document) -> Result<Document> {
    let mut result = document.clone();
    let pages: Vec<_> = result.get_pages().into_values().collect();
    let boxes: Vec<_> = pages.iter().map(|page| page_box(&result, *page)).collect();
    let (width, height) =
        (boxes.iter().map(|b| b[2]).fold(0.0, f32::max), boxes.iter().map(|b| b[3]).sum::<f32>());
    let (mut content, mut top, mut forms) = (String::new(), height, Dictionary::new());
    for (i, (page, [x, y, w, h])) in pages.iter().zip(boxes).enumerate() {
        inherit(&mut result, *page)?;
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => numbers(&[x, y, x + w, y + h]),
            "Resources" => result.get_dictionary(*page)?.get(b"Resources").cloned().unwrap_or(dictionary! {}.into()),
        };
        let form = Stream::new(dict, result.get_page_content(*page));
        forms.set(format!("Page{i}"), result.add_object(form));
        top -= h;
        content += &format!("q 1 0 0 1 {} {} cm /Page{i} Do Q\n", -x, top - y);
    }
    let content = result.add_object(Stream::new(dictionary! {}, content.into()));
    let page = result.add_object(dictionary! {
        "Type" => "Page", "MediaBox" => numbers(&[0.0, 0.0, width, height]), "Contents" => content,
        "Resources" => dictionary! { "XObject" => forms },
    });
    set_pages(&mut result, &[page])?;
    for key in ["Outlines", "Names", "Dests", "StructTreeRoot"] {
        result.catalog_mut()?.remove(key.as_bytes());
    }
    result.prune_objects();
    Ok(result)
}

/// Reads pages like `1-3,8,10-` as one list per part.
pub fn page_ranges(text: &str, count: u32) -> Result<Vec<Vec<u32>>> {
    let parse = |part: &str| -> Option<Vec<u32>> {
        let number = |text: &str, empty: u32| {
            if text.trim().is_empty() { Some(empty) } else { text.trim().parse().ok() }
        };
        let (first, last) = match part.split_once('-') {
            Some((first, last)) => (number(first, 1)?, number(last, count)?),
            None => (part.trim().parse().ok()?, part.trim().parse().ok()?),
        };
        (first >= 1 && first <= last && last <= count).then(|| (first..=last).collect())
    };
    text.split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            parse(part)
                .with_context(|| format!("“{}” isn’t a page range in a {count}-page document", part.trim()))
        })
        .collect()
}

/// Reads pages in a new order, such as `3,1r90,2`.
pub fn page_order(text: &str) -> Result<Vec<(u32, i64)>> {
    let parse = |part: &str| {
        let (page, turn) = part.split_once('r').unwrap_or((part, "0"));
        Some((page.trim().parse().ok()?, turn.trim().parse().ok().filter(|turn| turn % 90 == 0)?))
    };
    text.split(',')
        .map(|part| parse(part).with_context(|| format!("“{part}” isn’t a page like 3 or 3r90")))
        .collect()
}

/// Draws pages as PNG files in `folder`, in page order.
pub fn render(
    monitor: &Monitor,
    file: &Path,
    folder: &Path,
    dpi: u32,
    pages: Option<(u32, u32)>,
) -> Result<Vec<PathBuf>> {
    let mut command = PDFTOPPM.command()?;
    command.args(["-png", "-cropbox", "-r", &dpi.to_string()]);
    if let Some((first, last)) = pages {
        command.args(["-f", &first.to_string(), "-l", &last.to_string()]);
    }
    let prefix = tempfile::Builder::new().prefix("pages").tempdir_in(folder)?.keep();
    monitor.exec(command.arg(file).arg(prefix.join("page"))).map_err(damaged)?;
    let mut files: Vec<_> = fs::read_dir(prefix)?.flatten().map(|entry| entry.path()).collect();
    files.sort();
    Ok(files)
}

/// Draws one page so that its longer side is `side` pixels.
pub fn render_page(file: &Path, page: u32, side: u32) -> Result<DynamicImage> {
    let (page, side) = (page.to_string(), side.to_string());
    let mut command = PDFTOPPM.command()?;
    command.args(["-png", "-cropbox", "-singlefile", "-f", &page, "-l", &page, "-scale-to", &side]).arg(file);
    Ok(image::load_from_memory(&Monitor::default().exec(&mut command)?)?)
}

/// What Poppler prints about a broken file only means something to its makers.
fn damaged(error: anyhow::Error) -> anyhow::Error {
    if error.to_string().contains("Syntax Error") { anyhow!("This PDF is damaged") } else { error }
}

/// The words of a page and where they are.
pub fn words(file: &Path, page: u32) -> Result<Vec<Word>> {
    let page = page.to_string();
    let mut command = PDFTOTEXT.command()?;
    command.args(["-bbox-layout", "-cropbox", "-f", &page, "-l", &page]).arg(file).arg("-");
    let xml = Monitor::default().exec(&mut command).map_err(damaged)?;
    Ok(parse_words(&String::from_utf8_lossy(&xml)).pop().unwrap_or_default())
}

/// The words of every page, which is much faster than asking for one page after the other.
pub fn all_words(monitor: &Monitor, file: &Path) -> Result<Vec<Vec<Word>>> {
    let mut command = PDFTOTEXT.command()?;
    let xml = monitor.exec(command.args(["-bbox-layout", "-cropbox"]).arg(file).arg("-")).map_err(damaged)?;
    Ok(parse_words(&String::from_utf8_lossy(&xml)))
}

/// The words in the output of pdftotext, by page.
fn parse_words(xml: &str) -> Vec<Vec<Word>> {
    let attribute = |tag: &str, name: &str| -> Option<f64> {
        tag.split_once(&format!("{name}=\""))?.1.split_once('"')?.0.parse().ok()
    };
    let (mut pages, mut size, mut line) = (Vec::<Vec<Word>>::new(), (1.0, 1.0), 0);
    for tag in xml.lines().map(str::trim) {
        if tag.starts_with("<page ") {
            pages.push(Vec::new());
            size = (attribute(tag, "width").unwrap_or(1.0), attribute(tag, "height").unwrap_or(1.0));
        } else if tag.starts_with("<line ") {
            line += 1;
        } else if let Some(words) = pages.last_mut()
            && let Some(rest) = tag.strip_prefix("<word ")
            && let Some((head, text)) = rest.split_once('>')
            && let [Some(x1), Some(y1), Some(x2), Some(y2)] =
                ["xMin", "yMin", "xMax", "yMax"].map(|name| attribute(head, name))
        {
            let text = unescape(text.trim_end_matches("</word>"));
            let area = [x1 / size.0, y1 / size.1, (x2 - x1) / size.0, (y2 - y1) / size.1];
            words.push(Word { text, area, line });
        }
    }
    pages
}

pub fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A document whose pages say “Page 1”, “Page 2” and so on.
    pub fn sample(pages: usize) -> Document {
        let mut document = Document::with_version("1.5");
        let font = document
            .add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let ids: Vec<_> = (1..=pages)
            .map(|n| {
                let text = format!("BT /F1 24 Tf 72 700 Td (Page {n} secret) Tj ET");
                let content = document.add_object(Stream::new(dictionary! {}, text.into()));
                document.add_object(dictionary! {
                    "Type" => "Page", "MediaBox" => numbers(&[0.0, 0.0, 600.0, 800.0]), "Contents" => content,
                    "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                })
            })
            .collect();
        set_pages(&mut document, &ids).unwrap();
        document
    }

    fn texts(document: &Document) -> Vec<String> {
        (1..=document.get_pages().len() as u32)
            .map(|n| document.extract_text(&[n]).unwrap().trim().to_owned())
            .collect()
    }

    #[test]
    fn selects_reorders_and_really_removes_pages() {
        let mut picked = select(&sample(3), &[(3, 0), (1, 90), (1, 0)]).unwrap();
        assert_eq!(texts(&picked), ["Page 3 secret", "Page 1 secret", "Page 1 secret"]);
        let pages = picked.get_pages();
        assert_eq!((rotation(&picked, pages[&2]), rotation(&picked, pages[&3])), (90, 0));
        let mut bytes = Vec::new();
        picked.save_to(&mut bytes).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("Page 2"), "the removed page is still in the file");
        assert!(select(&sample(1), &[(2, 0)]).is_err());
    }

    #[test]
    fn merges_in_order_with_bookmarks() {
        let merged = merge(vec![sample(1), sample(2)], Some(&["A".into(), "B".into()])).unwrap();
        assert_eq!(texts(&merged), ["Page 1 secret", "Page 1 secret", "Page 2 secret"]);
        assert!(merged.catalog().unwrap().has(b"Outlines"));
    }

    #[test]
    fn areas_survive_rotation() {
        for turn in [0, 90, 180, 270] {
            let document = select(&sample(1), &[(1, turn)]).unwrap();
            let page = document.get_pages()[&1];
            let wanted = [0.1, 0.2, 0.3, 0.1];
            let back = area(&document, page, rectangle(&document, page, wanted));
            assert!(back.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1e-5), "{turn}: {back:?}");
        }
    }

    #[test]
    fn reads_page_lists() {
        assert_eq!(page_ranges("1-2, 4,6-", 7).unwrap(), [vec![1, 2], vec![4], vec![6, 7]]);
        assert!(
            page_ranges("0", 7).is_err() && page_ranges("5-3", 7).is_err() && page_ranges("8", 7).is_err()
        );
        assert_eq!(page_order("3,1r90").unwrap(), [(3, 0), (1, 90)]);
        assert!(page_order("1r45").is_err());
    }
}
