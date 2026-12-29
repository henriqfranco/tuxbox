//! PDF and document tools.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use image::GrayImage;
use lopdf::{
    Permissions,
    encryption::{EncryptionState, EncryptionVersion, crypt_filters::Aes256CryptFilter},
};

use super::{
    forms,
    images::{self, IMAGES},
    ocr, office,
    pdf::{self, PDF, Sheet, paper},
    scan, video, word,
};
use crate::{
    engine::GHOSTSCRIPT,
    job::{Cancelled, Job, Output, Tone, extension, file_name, stem},
    tool::{Category, Control, Field, Tool},
};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Docs, id, name, summary)
}

const PDF_AND_IMAGES: &[&str] =
    &["pdf", "jpg", "jpeg", "png", "heic", "heif", "webp", "avif", "tif", "tiff", "gif", "bmp"];
const PAPER: Field = Field::choice("paper", "Paper", &[("a4", "A4"), ("letter", "Letter")]);
const ANY_PAPER: Field =
    Field::choice("paper", "Paper", &[("keep", "As in the file"), ("a4", "A4"), ("letter", "Letter")]);

pub const TOOLS: &[Tool] = &[
    tool("scan-document", "Scan Document", "Turn photos of paper into one clean, straightened PDF.")
        .files(IMAGES)
        .fields(&[
            Field::choice(
                "look",
                "Look",
                &[("color", "Color"), ("gray", "Grayscale"), ("bw", "Black & white")],
            ),
            Field::choice(
                "paper",
                "Page size",
                &[("a4", "A4"), ("letter", "Letter"), ("fit", "Same as the photo")],
            ),
            Field::toggle("edges", "Find the paper and straighten it", true),
            Field::toggle("searchable", "Make the text searchable", false),
        ])
        .job("Save PDF", scan::run),
    tool("redact-pdf", "Redact PDF", "Black out text or areas, and delete what was underneath.")
        .one_file(PDF)
        .fields(&[Field::toggle("keep_text", "Keep other text selectable", true)]),
    tool(
        "make-pdf-fillable",
        "Fill & Flatten Forms",
        "Fill in PDF forms, make flat ones fillable, and flatten the answers.",
    )
    .files(PDF)
    .job("Make Fillable", forms::make_fillable)
    .screen(),
    tool(
        "make-pdf-searchable",
        "Make PDF Searchable",
        "Read scanned pages, so their text can be searched and copied.",
    )
    .files(PDF)
    .fields(&[
        Field::choice(
            "existing",
            "Pages with text",
            &[("keep", "Leave as they are"), ("again", "Read again")],
        ),
        ocr::LANGUAGE,
    ])
    .job("Make Searchable", ocr::make_searchable),
    tool("pdf-to-word", "PDF to Word", "Get an editable DOCX that keeps headings and lists.")
        .files(PDF)
        .fields(&[
            Field::choice(
                "format",
                "Format",
                &[("docx", "Word"), ("rtf", "Rich text"), ("txt", "Plain text")],
            ),
            Field::toggle("breaks", "Keep the page breaks", false),
            Field::toggle("scans", "Read scanned pages", true),
            Field::toggle("photos", "Include photos", true).when("format", &["docx"]),
        ])
        .job("Convert", word::run),
    tool("sign-pdf", "Sign PDF", "Put a drawn or typed signature anywhere on a page.").one_file(PDF),
    tool("merge-pdfs", "Merge PDFs", "Put PDFs and pictures together in one file.")
        .several(PDF_AND_IMAGES)
        .fields(&[
            Field::text("name", "File name", "Merged"),
            Field::toggle("bookmarks", "Bookmark every file", false),
        ])
        .job("Merge", merge),
    tool("split-pdf", "Split PDF", "Make several files out of one, by page or by range.")
        .files(PDF)
        .fields(&[
            Field::choice(
                "mode",
                "Split",
                &[("every", "Every page"), ("few", "Every few pages"), ("ranges", "Custom ranges")],
            ),
            Field::number("count", "Pages per file", (2.0, 500.0, 1.0), 2.0, "").when("mode", &["few"]),
            Field::text("ranges", "Ranges", "1-3, 4-8, 9-").when("mode", &["ranges"]),
        ])
        .job("Split", split),
    tool("organize-pdf", "Organize PDF", "Move, turn and delete pages while you look at them.")
        .one_file(PDF)
        .fields(&[Field::new("order", "Pages", Control::PageOrder)])
        .job("Export PDF", organize),
    tool("delete-pdf-pages", "Delete Pages", "Take pages out and keep the rest.")
        .one_file(PDF)
        .fields(&[Field::new("pages", "Pages to delete", Control::Pages)])
        .job("Delete Pages", delete_pages),
    tool("extract-pdf-pages", "Extract Pages", "Copy some of the pages into a file of their own.")
        .one_file(PDF)
        .fields(&[
            Field::new("pages", "Pages to keep", Control::Pages),
            Field::toggle("separate", "Save each page as its own file", false),
        ])
        .job("Extract", extract_pages),
    tool("images-to-pdf", "Images to PDF", "Put pictures into one PDF, each on a page.")
        .files(IMAGES)
        .fields(&[
            Field::choice(
                "paper",
                "Page size",
                &[("fit", "Same as the image"), ("a4", "A4"), ("letter", "Letter")],
            ),
            Field::choice(
                "orientation",
                "Orientation",
                &[("auto", "Automatic"), ("portrait", "Portrait"), ("landscape", "Landscape")],
            )
            .when("paper", &["a4", "letter"]),
            Field::number("margin", "Margin", (0.0, 50.0, 1.0), 0.0, "mm"),
        ])
        .job("Create PDF", images_to_pdf),
    tool("crop-pdf", "Crop PDF", "Cut the edges off pages, or keep only the label you want to print.")
        .files(PDF)
        .fields(&[
            Field::choice(
                "mode",
                "Crop to",
                &[("area", "Selected area"), ("size", "Fixed size"), ("trim", "Trim margins")],
            ),
            Field::new("region", "Area", Control::Region).when("mode", &["area"]),
            Field::choice(
                "size",
                "Size",
                &[("288x432", "4 × 6 in"), ("298x420", "A6"), ("420x595", "A5"), ("595x842", "A4")],
            )
            .when("mode", &["size"]),
            Field::choice(
                "corner",
                "Starting from",
                &[("top-left", "Top left"), ("top-right", "Top right"), ("center", "Middle")],
            )
            .when("mode", &["size"]),
            Field::text("pages", "Pages", "All, or 1-3, 5"),
        ])
        .job("Crop", crop),
    tool("compress-pdf", "Compress PDF", "Shrink a PDF by saving its pictures at a lower quality.")
        .files(PDF)
        .fields(&[
            Field::choice("quality", "Quality", &[("low", "Low"), ("medium", "Medium"), ("high", "High")])
                .starting_with("medium"),
            Field::toggle("text", "Keep text selectable", true),
        ])
        .job("Compress", compress),
    tool("add-pdf-password", "Add Password", "Lock a PDF, and choose whether it can be printed or copied.")
        .files(PDF)
        .fields(&[
            Field::new("password", "Password", Control::Secret),
            Field::toggle("print", "Allow printing", true),
            Field::toggle("copy", "Allow copying", true),
        ])
        .job("Add Password", add_password),
    tool("remove-pdf-password", "Remove Password", "Unlock a PDF whose password you know.")
        .files(PDF)
        .fields(&[Field::new("password", "Current password", Control::Secret)])
        .job("Remove Password", remove_password),
    tool("pdf-to-images", "PDF to Images", "Turn each page into a PNG, JPEG or HEIC picture.")
        .files(PDF)
        .fields(&[
            Field::choice("format", "Format", &[("png", "PNG"), ("jpg", "JPEG"), ("heic", "HEIC")]),
            Field::choice("dpi", "Resolution", &[("72", "72 dpi"), ("150", "150 dpi"), ("300", "300 dpi")])
                .starting_with("150"),
        ])
        .job("Convert", to_images),
    tool(
        "convert-documents",
        "Convert Documents",
        "Convert between DOCX, ODT, RTF, HTML, text and Markdown.",
    )
    .files(office::DOCUMENTS)
    .fields(&[Field::choice(
        "format",
        "Format",
        &[
            ("docx", "Word"),
            ("odt", "OpenDocument"),
            ("rtf", "Rich text"),
            ("html", "HTML"),
            ("txt", "Plain text"),
            ("md", "Markdown"),
            ("doc", "Word 97"),
        ],
    )])
    .job("Convert", office::convert_documents),
    tool("word-to-pdf", "Word to PDF", "Make PDFs from DOCX, ODT, RTF and text files.")
        .files(office::DOCUMENTS)
        .fields(&[ANY_PAPER])
        .job("Convert", office::to_pdf),
    tool(
        "powerpoint-to-pdf",
        "PowerPoint to PDF",
        "Make PDFs from presentations, with or without the notes.",
    )
    .files(&["pptx", "ppt", "odp", "pps", "ppsx", "key"])
    .fields(&[Field::toggle("notes", "Include presenter notes", false)])
    .job("Convert", office::to_pdf),
    tool("excel-to-pdf", "Excel to PDF", "Make PDFs from XLSX, ODS and CSV files.")
        .files(&["xlsx", "xls", "ods", "csv", "tsv", "numbers"])
        .fields(&[ANY_PAPER])
        .job("Convert", office::to_pdf),
    tool("web-page-to-pdf", "Web Page to PDF", "Keep a copy of a website, split into pages or in one piece.")
        .text_or_files(
            "Paste web addresses, one per line",
            &["html", "htm", "mhtml", "url", "desktop", "webloc"],
        )
        .fields(&[
            Field::choice("layout", "Layout", &[("pages", "Pages"), ("long", "One long page")]),
            PAPER.when("layout", &["pages"]),
        ])
        .job("Save as PDF", office::web_to_pdf),
    tool("markdown-to-pdf", "Markdown to PDF", "Make neatly set PDFs from Markdown files.")
        .files(&["md", "markdown", "txt"])
        .fields(&[Field::choice("style", "Style", &[("clean", "Clean"), ("github", "GitHub-like")]), PAPER])
        .job("Convert", office::markdown_to_pdf),
];

fn merge(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut documents = Vec::new();
    for file in &job.files {
        job.monitor.check()?;
        documents.push(match extension(file).as_str() {
            "pdf" => pdf::open(file, "")?,
            _ => pdf::from_images(std::slice::from_ref(file), Sheet::default())?,
        });
    }
    let titles: Vec<_> = job.files.iter().map(|file| stem(file)).collect();
    let mut merged = pdf::merge(documents, s.on("bookmarks").then_some(&titles[..]))?;
    let name = file_name(s.get("name").trim());
    let name = if name.is_empty() { "Merged".to_owned() } else { name };
    // The extension is added to the end, so names with a dot stay whole.
    Ok(Output::files([pdf::save(job, &mut merged, Path::new(&format!("{name}.pdf")))?]))
}

fn split(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let document = pdf::open(file, "")?;
        let count = document.get_pages().len() as u32;
        let all: Vec<u32> = (1..=count).collect();
        let parts = match s.get("mode") {
            "few" => all.chunks(s.number("count") as usize).map(<[u32]>::to_vec).collect(),
            "ranges" => pdf::page_ranges(s.get("ranges"), count)?,
            _ => all.chunks(1).map(<[u32]>::to_vec).collect(),
        };
        ensure!(!parts.is_empty(), "Type the page ranges first, such as 1-3, 4-");
        let digits = count.to_string().len();
        let mut files = Vec::new();
        for pages in parts {
            job.monitor.check()?;
            let (first, last) = (pages[0], pages[pages.len() - 1]);
            let label = if first == last {
                format!("page {first:0digits$}")
            } else {
                format!("pages {first:0digits$}-{last:0digits$}")
            };
            let mut part = pdf::select(&document, &unturned(&pages))?;
            files.push(pdf::save(job, &mut part, Path::new(&format!("{}, {label}.pdf", stem(file))))?);
            job.file_progress(file, last as f32 / count as f32);
        }
        Ok(Output::files(files))
    })
}

fn unturned(pages: &[u32]) -> Vec<(u32, i64)> {
    pages.iter().map(|page| (*page, 0)).collect()
}

fn organize(job: &Job) -> Result<Output> {
    let file = &job.files[0];
    let document = pdf::open(file, "")?;
    let order = pdf::page_order(job.settings.get("order")).context("Arrange the pages first")?;
    Ok(Output::files([pdf::save(job, &mut pdf::select(&document, &order)?, file)?]))
}

/// The pages chosen in the `pages` setting.
fn chosen_pages(job: &Job, count: u32) -> Result<Vec<u32>> {
    let pages = pdf::page_ranges(job.settings.get("pages"), count)?.concat();
    ensure!(!pages.is_empty(), "Select some pages first");
    Ok(pages)
}

fn delete_pages(job: &Job) -> Result<Output> {
    let file = &job.files[0];
    let document = pdf::open(file, "")?;
    let count = document.get_pages().len() as u32;
    let gone = chosen_pages(job, count)?;
    let kept: Vec<u32> = (1..=count).filter(|page| !gone.contains(page)).collect();
    ensure!(!kept.is_empty(), "Keep at least one page");
    Ok(Output::files([pdf::save(job, &mut pdf::select(&document, &unturned(&kept))?, file)?]))
}

fn extract_pages(job: &Job) -> Result<Output> {
    let file = &job.files[0];
    let document = pdf::open(file, "")?;
    let pages = chosen_pages(job, document.get_pages().len() as u32)?;
    if !job.settings.on("separate") {
        return Ok(Output::files([pdf::save(job, &mut pdf::select(&document, &unturned(&pages))?, file)?]));
    }
    let save = |page: &u32| {
        let name = format!("{}, page {page}.pdf", stem(file));
        pdf::save(job, &mut pdf::select(&document, &[(*page, 0)])?, Path::new(&name))
    };
    Ok(Output::files(pages.iter().map(save).collect::<Result<Vec<_>>>()?))
}

fn images_to_pdf(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let sheet = Sheet {
        paper: paper(s.get("paper")),
        landscape: match s.get("orientation") {
            "portrait" => Some(false),
            "landscape" => Some(true),
            _ => None,
        },
        margin: s.number("margin") as f32 * 72.0 / 25.4,
    };
    let mut document = pdf::from_images(&job.files, sheet)?;
    Ok(Output::files([pdf::save(job, &mut document, &job.files[0])?]))
}

/// The part of a page that isn't blank, with a little room around it.
fn content_area(page: &GrayImage) -> Option<[f64; 4]> {
    let ink = || page.enumerate_pixels().filter(|(_, _, pixel)| pixel[0] < 245);
    let (left, right) = (ink().map(|p| p.0).min()?, ink().map(|p| p.0).max()?);
    let (top, bottom) = (ink().map(|p| p.1).min()?, ink().map(|p| p.1).max()?);
    let (w, h) = (page.width() as f64, page.height() as f64);
    let room = w.max(h) * 0.01;
    let x = ((left as f64 - room) / w).max(0.0);
    let y = ((top as f64 - room) / h).max(0.0);
    Some([x, y, ((right as f64 + room) / w).min(1.0) - x, ((bottom as f64 + room) / h).min(1.0) - y])
}

fn crop(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let region = video::region(s.get("region"))?;
    ensure!(!s.is("mode", "area") || region.is_some(), "Select an area first");
    let work = tempfile::tempdir()?;
    job.each(|file| {
        let mut document = pdf::open(file, "")?;
        let pages = document.get_pages();
        let chosen = match s.get("pages").trim() {
            "" | "all" | "All" => pages.keys().copied().collect(),
            _ => chosen_pages(job, pages.len() as u32)?,
        };
        for number in chosen {
            let page = pages[&number];
            let area = match s.get("mode") {
                "trim" => {
                    let picture = pdf::render(&job.monitor, file, work.path(), 72, Some((number, number)))?;
                    // A blank page has no margins to trim.
                    content_area(&image::open(&picture[0])?.into_luma8()).unwrap_or([0.0, 0.0, 1.0, 1.0])
                }
                "size" => {
                    let (width, height) = pdf::shown_size(&document, page);
                    let (w, h) = s.get("size").split_once('x').context("unknown size")?;
                    let (w, h) = (
                        (w.parse::<f64>()? / width as f64).min(1.0),
                        (h.parse::<f64>()? / height as f64).min(1.0),
                    );
                    match s.get("corner") {
                        "top-right" => [1.0 - w, 0.0, w, h],
                        "center" => [(1.0 - w) / 2.0, (1.0 - h) / 2.0, w, h],
                        _ => [0.0, 0.0, w, h],
                    }
                }
                _ => region.context("Select an area first")?,
            };
            pdf::crop(&mut document, page, area)?;
        }
        Ok(Output::files([pdf::save(job, &mut document, file)?]))
    })
}

fn compress(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let (dpi, quality) = match s.get("quality") {
        "high" => ("200", "0.4"),
        "low" => ("96", "1.3"),
        _ => ("144", "0.76"),
    };
    let mut saved = 0;
    let output = job.each(|file| {
        let out = job.out.named_after(file, "pdf")?;
        if s.on("text") {
            let mut command = GHOSTSCRIPT.command()?;
            command.args(["-sDEVICE=pdfwrite", "-dCompatibilityLevel=1.6", "-dNOPAUSE", "-dBATCH", "-dQUIET", "-dSAFER"]);
            for kind in ["Color", "Gray"] {
                command.args([
                    format!("-dDownsample{kind}Images=true"),
                    format!("-d{kind}ImageDownsampleType=/Bicubic"),
                    format!("-d{kind}ImageResolution={dpi}"),
                    format!("-d{kind}ImageDownsampleThreshold=1.1"),
                    format!("-dAutoFilter{kind}Images=false"),
                    format!("-d{kind}ImageFilter=/DCTEncode"),
                ]);
            }
            command.arg(format!("-sOutputFile={}", out.display().to_string().replace('%', "%%")));
            command.arg("-c").arg(format!(
                "<< /ColorImageDict << /QFactor {quality} /Blend 1 /HSamples [2 1 1 2] /VSamples [2 1 1 2] >> /GrayImageDict << /QFactor {quality} /Blend 1 /HSamples [2 1 1 2] /VSamples [2 1 1 2] >> >> setdistillerparams"
            ));
            job.monitor.exec(command.arg("-f").arg(file)).map_err(|error| {
                // Says what is wrong with the file, which Ghostscript doesn't.
                if error.is::<Cancelled>() { error } else { pdf::open(file, "").err().unwrap_or(error) }
            })?;
            // It also makes an empty page out of an empty file.
            ensure!(fs::metadata(file)?.len() > 0, "This file is empty");
        } else {
            let work = tempfile::tempdir()?;
            let pages = pdf::render(&job.monitor, file, work.path(), dpi.parse()?, None)?;
            let mut document = pdf::open(file, "")?;
            let level = if s.is("quality", "low") { 45 } else { 65 };
            for (page, picture) in document.get_pages().into_values().zip(pages) {
                pdf::replace_with_image(&mut document, page, pdf::jpeg(&image::open(picture)?, level)?)?;
            }
            document.prune_objects();
            document.save(&out)?;
        }
        let (before, after) = (fs::metadata(file)?.len(), fs::metadata(&out)?.len());
        if after >= before {
            fs::copy(file, &out)?;
        }
        saved += before.saturating_sub(after);
        Ok(Output::files([out]))
    })?;
    Ok(output.note(video::saved_note(saved)))
}

fn add_password(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let password = s.get("password");
    ensure!(!password.is_empty(), "Type a password first");
    let mut permissions = Permissions::all();
    if !s.on("print") {
        permissions.remove(Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY);
    }
    if !s.on("copy") {
        permissions.remove(Permissions::COPYABLE);
    }
    // Opening with the owner password lifts the limits, so with limits it has to be a different one.
    let owner = if permissions.is_all() {
        password.to_owned()
    } else {
        crate::engine::hex(&rand::random::<[u8; 16]>())
    };
    job.each(|file| {
        let mut document = pdf::open(file, "")?;
        document.prune_objects();
        document.compress();
        if document.trailer.get(b"ID").is_err() {
            let id = lopdf::Object::string_literal(rand::random::<[u8; 16]>().to_vec());
            document.trailer.set("ID", vec![id.clone(), id]);
        }
        let key: [u8; 32] = rand::random();
        document.encrypt(&EncryptionState::try_from(EncryptionVersion::V5 {
            encrypt_metadata: true,
            crypt_filters: [(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter) as _)].into(),
            file_encryption_key: &key,
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: &owner,
            user_password: password,
            permissions,
        })?)?;
        let out = job.out.named_after(file, "pdf")?;
        document.save(&out)?;
        Ok(Output::files([out]))
    })
}

fn remove_password(job: &Job) -> Result<Output> {
    job.each(|file| {
        let mut document = pdf::open(file, job.settings.get("password"))?;
        if !document.was_encrypted() {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            return Ok(Output::default().toned(name, "Has no password", Tone::Plain));
        }
        document.trailer.remove(b"Encrypt");
        Ok(Output::files([pdf::save(job, &mut document, file)?]))
    })
}

fn to_images(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let format = s.get("format");
    let work = tempfile::tempdir()?;
    job.each(|file| {
        let pages = pdf::render(&job.monitor, file, work.path(), s.get("dpi").parse()?, None)?;
        // A document with several pages gets its own folder.
        let folder = if pages.len() > 1 { Some(job.out.file(stem(file))?) } else { None };
        if let Some(folder) = &folder {
            fs::create_dir(folder)?;
        }
        let digits = pages.len().to_string().len();
        let mut files: Vec<PathBuf> = Vec::new();
        for (index, page) in pages.iter().enumerate() {
            let out = match &folder {
                Some(folder) => folder.join(format!("Page {:0digits$}.{format}", index + 1)),
                None => job.out.named_after(file, format)?,
            };
            match format {
                "png" => drop(fs::copy(page, &out)?),
                _ => drop(images::magick(job, |command| {
                    command.arg(page).args(["-quality", "90"]).arg(&out);
                })?),
            }
            files.push(out);
        }
        Ok(Output::files(files))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_content_of_a_page() {
        let page = GrayImage::from_fn(100, 200, |x, y| {
            image::Luma([if (20..60).contains(&x) && (50..100).contains(&y) { 0 } else { 255 }])
        });
        let [x, y, w, h] = content_area(&page).unwrap();
        assert!(
            (x - 0.18).abs() < 0.01
                && (y - 0.24).abs() < 0.01
                && (w - 0.43).abs() < 0.02
                && (h - 0.265).abs() < 0.01
        );
        assert_eq!(content_area(&GrayImage::from_pixel(10, 10, image::Luma([255]))), None);
    }
}
