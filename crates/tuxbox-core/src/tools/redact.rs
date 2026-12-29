//! Removing parts of a PDF for good.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use image::DynamicImage;

use super::{
    images,
    pdf::{self, Word},
};
use crate::job::Job;

/// Areas in fractions of the page as shown, by page number.
pub type Boxes = BTreeMap<u32, Vec<[f64; 4]>>;

fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// Turns every page with a box into a picture with the box burned in, so nothing is left underneath.
pub fn redact(job: &Job, file: &Path, boxes: &Boxes, keep_text: bool) -> Result<PathBuf> {
    ensure!(boxes.values().any(|areas| !areas.is_empty()), "Mark something to redact first");
    let mut document = pdf::open(file, "")?;
    let font = pdf::invisible_font(&mut document);
    let work = tempfile::tempdir()?;
    let pages = document.get_pages();
    for (index, (number, areas)) in boxes.iter().filter(|(_, areas)| !areas.is_empty()).enumerate() {
        job.monitor.progress(index as f32 / boxes.len() as f32);
        let picture = pdf::render(&job.monitor, file, work.path(), 200, Some((*number, *number)))?;
        let mut pixels = image::open(&picture[0])?.into_rgba8();
        for area in areas {
            images::cover(&mut pixels, *area, "black", 100.0);
        }
        let page = pages[number];
        pdf::replace_with_image(&mut document, page, pdf::jpeg(&DynamicImage::from(pixels), 88)?)?;
        if keep_text {
            let mut words = pdf::words(file, *number)?;
            words.retain(|word| !areas.iter().any(|area| overlaps(*area, word.area)));
            pdf::add_text_layer(&mut document, page, font, &words)?;
        }
    }
    // All of these can hold a copy of what was just removed.
    document.trailer.remove(b"Info");
    let catalog = document.catalog_mut()?;
    for key in
        ["Metadata", "AcroForm", "Names", "StructTreeRoot", "Outlines", "PieceInfo", "OpenAction", "AA"]
    {
        catalog.remove(key.as_bytes());
    }
    pdf::save(job, &mut document, file)
}

/// Makes words that were read from a picture a bit larger, because the edge of a letter often sticks out.
pub fn with_room(mut words: Vec<Word>) -> Vec<Word> {
    for Word { text, area: [x, y, width, height], .. } in &mut words {
        let (beside, above) = (*width / text.chars().count().max(1) as f64 / 4.0, *height / 8.0);
        (*x, *width) = (*x - beside, *width + beside * 2.0);
        (*y, *height) = (*y - above, *height + above * 2.0);
    }
    words
}

/// Where `phrase` appears, ignoring case and punctuation around words.
pub fn find(words: &[Word], phrase: &str) -> Vec<[f64; 4]> {
    let wanted: Vec<_> = phrase.split_whitespace().map(str::to_lowercase).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let matches = words.windows(wanted.len()).filter(|part| match &wanted[..] {
        [one] => part[0].text.to_lowercase().contains(one),
        _ => part.iter().zip(&wanted).all(|(word, wanted)| {
            word.text.to_lowercase().trim_matches(|c: char| c.is_ascii_punctuation())
                == wanted.trim_matches(|c: char| c.is_ascii_punctuation())
        }),
    });
    matches.flat_map(|part| part.iter().map(|word| word.area)).collect()
}

/// Whether a word can be part of a phone, card or account number.
fn is_number(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation())
}

/// Whether a word starts an account number such as DE89 3704 0044 0532 0130 00.
fn starts_iban(text: &str) -> bool {
    let text = text.as_bytes();
    text.len() >= 4
        && text[..2].iter().all(u8::is_ascii_uppercase)
        && text[2..4].iter().all(u8::is_ascii_digit)
}

/// Email addresses, links, and phone, card and account numbers.
pub fn private_details(words: &[Word]) -> Vec<[f64; 4]> {
    // Dates and amounts are shorter.
    const DIGITS: usize = 8;
    let mut found = Vec::new();
    for line in words.chunk_by(|a, b| a.line == b.line) {
        let mut rest = line;
        while let Some((word, next)) = rest.split_first() {
            let text = &word.text;
            let email =
                text.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.'));
            // Long numbers are often split into several words.
            let account = starts_iban(text);
            let more = next.iter().take_while(|word| {
                is_number(&word.text)
                    || account && word.text.len() <= 4 && word.text.bytes().all(|b| b.is_ascii_uppercase())
            });
            let run = &rest[..=more.count()];
            let digits = run.iter().flat_map(|word| word.text.chars()).filter(char::is_ascii_digit).count();
            if (is_number(text) || account) && digits >= DIGITS {
                found.push(union(run));
                rest = &rest[run.len()..];
                continue;
            }
            if email || text.contains("://") || text.starts_with("www.") {
                found.push(word.area);
            }
            rest = next;
        }
    }
    found
}

/// Every line of text as one area.
pub fn text_lines(words: &[Word]) -> Vec<[f64; 4]> {
    words.chunk_by(|a, b| a.line == b.line).map(union).collect()
}

fn union(words: &[Word]) -> [f64; 4] {
    let left = words.iter().map(|w| w.area[0]).fold(1.0, f64::min);
    let top = words.iter().map(|w| w.area[1]).fold(1.0, f64::min);
    let right = words.iter().map(|w| w.area[0] + w.area[2]).fold(0.0, f64::max);
    let bottom = words.iter().map(|w| w.area[1] + w.area[3]).fold(0.0, f64::max);
    [left, top, right - left, bottom - top]
}

#[cfg(test)]
mod tests {
    use lopdf::dictionary;

    use super::*;

    fn words(text: &str) -> Vec<Word> {
        let lines = text
            .lines()
            .enumerate()
            .flat_map(|(line, row)| row.split(' ').enumerate().map(move |(i, w)| (line, i, w)));
        lines
            .map(|(line, i, text)| Word {
                text: text.into(),
                area: [i as f64 / 10.0, line as f64 / 10.0, 0.08, 0.05],
                line,
            })
            .collect()
    }

    #[test]
    fn nothing_is_left_of_what_was_redacted() {
        if crate::engine::PDFTOPPM.path().is_err() || crate::engine::PDFTOTEXT.path().is_err() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let mut document = lopdf::Document::with_version("1.5");
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let text = b"BT /F1 20 Tf 50 700 Td (Secret42) Tj 0 -300 Td (Public17) Tj ET".to_vec();
        let content = document.add_object(lopdf::Stream::new(dictionary! {}, text));
        let pages = document.new_object_id();
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        let tree = dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 };
        document.objects.insert(pages, tree.into());
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let info = dictionary! { "Title" => lopdf::Object::string_literal("Secret42") };
        let info = document.add_object(info);
        document.trailer.set("Info", info);
        let file = folder.path().join("in.pdf");
        document.save(&file).unwrap();

        let areas = find(&pdf::words(&file, 1).unwrap(), "secret42");
        assert_eq!(areas.len(), 1);
        let job = Job::for_test("redact-pdf", &[], &folder.path().join("out"));
        let out = redact(&job, &file, &[(1, areas)].into(), true).unwrap();
        let left: Vec<_> = pdf::words(&out, 1).unwrap().into_iter().map(|word| word.text).collect();
        assert_eq!(left, ["Public17"]);
        let mut document = lopdf::Document::load(&out).unwrap();
        document.decompress();
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        assert!(!bytes.windows(8).any(|part| part == b"Secret42"));
    }

    #[test]
    fn scanned_words_get_room_on_every_side() {
        let [x, y, width, height] = with_room(words("a 1234"))[1].area;
        assert!(x < 0.1 && x + width > 0.18 && y < 0.0 && y + height > 0.05);
        assert!(x > 0.09 && x + width < 0.19, "but not over the next word");
    }

    #[test]
    fn finds_phrases_and_private_details() {
        let words = words(
            "Dear Jane Doe,\ncall +49 170 1234567 now\nor mail jane@doe.com\n\
             see you in 2024\npay GB29 NWBK 6016 1331 9268 19 today",
        );
        assert_eq!(find(&words, "jane doe"), [words[1].area, words[2].area]);
        assert_eq!(find(&words, "JANE").len(), 2);
        assert!(find(&words, " ").is_empty());
        let private: Vec<_> = private_details(&words)
            .iter()
            .map(|area| area.map(|side| (side * 100.0).round() as i32))
            .collect();
        assert_eq!(private, [[10, 10, 28, 5], [20, 20, 8, 5], [10, 40, 58, 5]]);
    }
}
