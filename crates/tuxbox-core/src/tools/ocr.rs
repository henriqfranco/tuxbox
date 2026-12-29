//! Reading text in pictures with Tesseract.

use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use anyhow::{Context, Result};

use super::{
    images::{self, IMAGES},
    pdf::{self, Word},
};
use crate::{
    engine::TESSERACT,
    job::{Job, Output, extension, several},
    tool::{Control, Field},
};

pub const LANGUAGE: Field = Field::new("language", "Language", Control::Dynamic(languages));

/// The installed languages as `(code, name)`.
fn languages() -> Vec<(String, String)> {
    let list = TESSERACT.command().ok().and_then(|mut command| command.arg("--list-langs").output().ok());
    let list = list.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    let codes = list.lines().skip(1).map(str::trim).filter(|code| !code.is_empty() && *code != "osd");
    std::iter::once(("auto".into(), "All installed".into()))
        .chain(codes.map(|code| (code.into(), code.into())))
        .collect()
}

/// Reads the words in an image file.
pub fn recognize(job: &Job, image: &Path, language: &str) -> Result<Vec<Word>> {
    let mut command = TESSERACT.command()?;
    let language = if matches!(language, "" | "auto") {
        let installed: Vec<_> = languages().into_iter().skip(1).map(|(code, _)| code).collect();
        installed.join("+")
    } else {
        language.to_owned()
    };
    // Tesseract can't open every format, so give it a picture it knows.
    let work = tempfile::tempdir()?;
    let png = work.path().join("page.png");
    let source = if matches!(extension(image).as_str(), "png") {
        image
    } else {
        images::open(image)?.into_rgb8().save(&png)?;
        &png
    };
    command.arg(source).arg("-");
    if !language.is_empty() {
        command.args(["-l", &language]);
    }
    let size = image::image_dimensions(source).map_err(|_| images::not_a_picture(image))?;
    let table = job.monitor.exec(command.args(["--psm", "3", "tsv"])).map_err(|error| {
        if error.to_string().contains("pixRead") { images::not_a_picture(image) } else { error }
    })?;
    Ok(parse_table(&String::from_utf8_lossy(&table), size))
}

fn parse_table(table: &str, (width, height): (u32, u32)) -> Vec<Word> {
    let (mut words, mut line, mut position) = (Vec::new(), 0, None);
    for row in table.lines().skip(1) {
        let columns: Vec<_> = row.split('\t').collect();
        let &[level, _, block, paragraph, row, _, x, y, w, h, confidence, text] = &columns[..] else {
            continue;
        };
        let confident = confidence.parse::<f64>().is_ok_and(|confidence| confidence > 20.0);
        if level != "5" || !confident || text.trim().is_empty() {
            continue;
        }
        if position.replace((block, paragraph, row)) != Some((block, paragraph, row)) {
            line += 1;
        }
        let part = |value: &str, whole: u32| value.parse::<f64>().unwrap_or(0.0) / whole as f64;
        words.push(Word {
            text: text.into(),
            area: [part(x, width), part(y, height), part(w, width), part(h, height)],
            line,
        });
    }
    words
}

/// The words of every page. Pages without text are read as pictures.
pub fn read_pdf(job: &Job, file: &Path, language: &str, again: bool) -> Result<Vec<(Vec<Word>, bool)>> {
    let count = pdf::open(file, "")?.get_pages().len();
    let work = tempfile::tempdir()?;
    let mut words = pdf::all_words(&job.monitor, file)?;
    words.resize_with(count, Vec::new);
    let done = AtomicUsize::new(0);
    several(count, |index| {
        job.monitor.check()?;
        if !words[index].is_empty() && !again {
            return Ok((words[index].clone(), false));
        }
        let page = index as u32 + 1;
        let picture = pdf::render(&job.monitor, file, work.path(), 300, Some((page, page)))?;
        let picture = picture.first().context("This PDF is damaged")?;
        let read = recognize(job, picture, language)?;
        // Hundreds of these would fill the disk.
        fs::remove_file(picture)?;
        job.file_progress(file, (done.fetch_add(1, Ordering::Relaxed) + 1) as f32 / count as f32);
        Ok((read, true))
    })?
    .into_iter()
    .collect()
}

pub const READABLE: &[&str] =
    &["pdf", "jpg", "jpeg", "png", "heic", "heif", "webp", "avif", "tif", "tiff", "gif", "bmp"];

pub fn extract_text(job: &Job) -> Result<Output> {
    let language = job.settings.get("language");
    job.each(|file| {
        let text = if extension(file) == "pdf" {
            let pages = read_pdf(job, file, language, false)?;
            pages.iter().map(|(words, _)| pdf::lines(words)).collect::<Vec<_>>().join("\n\n")
        } else {
            debug_assert!(IMAGES.contains(&extension(file).as_str()));
            pdf::lines(&recognize(job, file, language)?)
        };
        anyhow::ensure!(!text.trim().is_empty(), "No text found");
        let out = job.out.named_after(file, "txt")?;
        fs::write(&out, &text)?;
        Ok(Output { files: vec![out], ..Output::text(text) })
    })
}

pub fn make_searchable(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let mut document = pdf::open(file, "")?;
        let read = read_pdf(job, file, s.get("language"), s.is("existing", "again"))?;
        let font = pdf::invisible_font(&mut document);
        let mut added = 0;
        for (page, (words, recognized)) in document.get_pages().into_values().zip(&read) {
            if *recognized && !words.is_empty() {
                pdf::add_text_layer(&mut document, page, font, words)?;
                added += 1;
            }
        }
        let out = pdf::save(job, &mut document, file)?;
        Ok(Output::files([out]).note(match added {
            0 => "Every page already had text".into(),
            1 => "1 page is now searchable".into(),
            n => format!("{n} pages are now searchable"),
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_words_into_lines() {
        let table = "header\n\
            5\t1\t1\t1\t1\t1\t10\t20\t30\t10\t96.0\tHello\n\
            5\t1\t1\t1\t1\t2\t50\t20\t30\t10\t91.5\tworld\n\
            5\t1\t1\t1\t2\t1\t10\t40\t30\t10\t5\tnoise\n\
            5\t1\t1\t1\t2\t2\t10\t40\t30\t10\t88\tagain";
        let words = parse_table(table, (100, 100));
        assert_eq!(pdf::lines(&words), "Hello world\nagain");
        assert_eq!(words[0].area, [0.1, 0.2, 0.3, 0.1]);
    }
}
