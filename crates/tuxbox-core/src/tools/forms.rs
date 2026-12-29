//! Reading, filling in, creating and flattening PDF forms.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use image::GrayImage;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat, dictionary};

use super::pdf::{self, Word};
use crate::{
    engine::PDFTOCAIRO,
    job::{Job, Output},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    Check,
    Choice(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    pub name: String,
    pub kind: Kind,
    /// `true` or `false` for a checkbox.
    pub value: String,
    pub page: u32,
    /// In fractions of the page as shown.
    pub area: [f64; 4],
}

fn text(object: &Object) -> String {
    match object {
        Object::Name(name) => String::from_utf8_lossy(name).into_owned(),
        other => lopdf::decode_text_string(other).unwrap_or_default(),
    }
}

fn text_object(value: &str) -> Object {
    let utf16 = value.encode_utf16().flat_map(u16::to_be_bytes);
    if value.is_ascii() {
        Object::string_literal(value)
    } else {
        Object::String([0xfe, 0xff].into_iter().chain(utf16).collect(), StringFormat::Hexadecimal)
    }
}

/// A form field and its place on the page, with what it inherits from its parents filled in.
struct Widget {
    id: ObjectId,
    /// The field that holds the value. Radio buttons share one.
    owner: ObjectId,
    field: FormField,
    /// The name of a checkbox's or radio button's "on" state.
    on: Option<Vec<u8>>,
    radio: bool,
}

fn widgets(document: &Document) -> Vec<Widget> {
    let mut found = Vec::new();
    for (number, page) in document.get_pages() {
        let annotations = document
            .get_dictionary(page)
            .and_then(|page| page.get(b"Annots"))
            .and_then(|list| document.dereference(list));
        let Ok((_, Object::Array(annotations))) = annotations else { continue };
        for id in annotations.iter().filter_map(|item| item.as_reference().ok()) {
            found.extend(widget(document, number, page, id));
        }
    }
    found
}

fn widget(document: &Document, number: u32, page: ObjectId, id: ObjectId) -> Option<Widget> {
    let dict = document.get_dictionary(id).ok()?;
    if dict.get(b"Subtype").and_then(Object::as_name).ok()? != b"Widget" {
        return None;
    }
    let (mut names, mut chain, mut next) = (Vec::new(), vec![id], Some(dict));
    while let Some(node) = next {
        names.extend(node.get(b"T").ok().map(text));
        next = node
            .get(b"Parent")
            .and_then(Object::as_reference)
            .ok()
            .filter(|parent| !chain.contains(parent))
            .and_then(|parent| {
                chain.push(parent);
                document.get_dictionary(parent).ok()
            });
    }
    names.reverse();
    let get = |key: &[u8]| {
        chain.iter().find_map(|id| {
            Some((*id, document.dereference(document.get_dictionary(*id).ok()?.get(key).ok()?).ok()?.1))
        })
    };
    let owner = chain
        .iter()
        .copied()
        .find(|id| document.get_dictionary(*id).is_ok_and(|dict| dict.has(b"T")))
        .unwrap_or(id);
    let flags = get(b"Ff").and_then(|(_, flags)| flags.as_i64().ok()).unwrap_or(0);
    let mut value = get(b"V").map(|(_, value)| text(value)).unwrap_or_default();
    let (mut on, mut radio) = (None, false);
    let kind = match get(b"FT")?.1.as_name().ok()? {
        b"Tx" => Kind::Text,
        // Bit 17 marks plain push buttons, bit 16 radio buttons.
        b"Btn" if flags & (1 << 16) == 0 => {
            radio = flags & (1 << 15) != 0;
            let states = document
                .get_dict_in_dict(dict, b"AP")
                .and_then(|states| document.get_dict_in_dict(states, b"N"));
            on = states
                .ok()
                .and_then(|states| states.iter().map(|(name, _)| name.clone()).find(|name| name != b"Off"));
            let state = String::from_utf8_lossy(on.as_deref().unwrap_or(b"Yes")).into_owned();
            value = (value == state).to_string();
            Kind::Check
        }
        b"Ch" => {
            let options = get(b"Opt").and_then(|(_, list)| list.as_array().ok()).into_iter().flatten();
            // An option is either its text, or a pair of export value and text.
            Kind::Choice(
                options
                    .map(|option| {
                        option.as_array().ok().and_then(|pair| pair.last()).map_or_else(|| text(option), text)
                    })
                    .collect(),
            )
        }
        _ => return None,
    };
    let rect: Vec<f32> =
        dict.get(b"Rect").and_then(Object::as_array).ok()?.iter().filter_map(|n| n.as_float().ok()).collect();
    let area = pdf::area(document, page, rect.try_into().ok()?);
    Some(Widget {
        id,
        owner,
        on,
        radio,
        field: FormField { name: names.join("."), kind, value, page: number, area },
    })
}

pub fn fields(document: &Document) -> Vec<FormField> {
    widgets(document).into_iter().map(|widget| widget.field).collect()
}

/// Sets the values, given in the order of [`fields`].
pub fn fill(document: &mut Document, values: &[String]) -> Result<()> {
    let widgets = widgets(document);
    ensure!(widgets.len() == values.len(), "The form changed while it was being filled in");
    for (widget, value) in widgets.iter().zip(values) {
        if widget.field.kind == Kind::Check {
            let checked = value == "true";
            let on = widget.on.clone().unwrap_or(b"Yes".to_vec());
            let state = Object::Name(if checked { on } else { b"Off".to_vec() });
            document.get_dictionary_mut(widget.id)?.set("AS", state.clone());
            // Turning one radio button off must not clear the one that was turned on.
            if checked || !widget.radio {
                document.get_dictionary_mut(widget.owner)?.set("V", state);
            }
        } else if *value != widget.field.value {
            document.get_dictionary_mut(widget.owner)?.set("V", text_object(value));
            // Viewers draw the new value themselves once the old picture of it is gone.
            document.get_dictionary_mut(widget.id)?.remove(b"AP");
        }
    }
    if let Some(form) = form(document)? {
        form.set("NeedAppearances", true);
    }
    Ok(())
}

fn form(document: &mut Document) -> Result<Option<&mut Dictionary>> {
    Ok(match document.catalog()?.get(b"AcroForm").cloned() {
        Ok(Object::Reference(id)) => Some(document.get_dictionary_mut(id)?),
        Ok(_) => Some(document.catalog_mut()?.get_mut(b"AcroForm")?.as_dict_mut()?),
        Err(_) => None,
    })
}

/// Saves `document` with its answers drawn onto the pages, where they can't be changed.
pub fn flatten(job: &Job, document: &mut Document, source: &Path) -> Result<PathBuf> {
    let work = tempfile::tempdir()?;
    let filled = work.path().join("filled.pdf");
    document.save(&filled)?;
    let out = job.out.named_after(source, "pdf")?;
    job.monitor.exec(PDFTOCAIRO.command()?.arg("-pdf").arg(filled).arg(&out))?;
    Ok(out)
}

/// Adds new empty fields to the document.
pub fn add_fields(document: &mut Document, new: &[FormField]) -> Result<()> {
    let pages = document.get_pages();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let mut taken: Vec<String> = fields(document).into_iter().map(|field| field.name).collect();
    let mut created = Vec::new();
    for field in new {
        let page = *pages.get(&field.page).context("The page is gone")?;
        let rect = pdf::rectangle(document, page, field.area);
        let (width, height) = (rect[2] - rect[0], rect[3] - rect[1]);
        let base = if field.name.is_empty() { "Field" } else { &field.name };
        let name = (1..)
            .map(|n| if n == 1 { base.to_owned() } else { format!("{base} {n}") })
            .find(|name| !taken.contains(name));
        let name = name.expect("there is always another number");
        let mut dict = dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "F" => 4, "P" => page, "T" => text_object(&name),
            "Rect" => rect.iter().map(|n| Object::Real(f64::from(*n))).collect::<Vec<_>>(),
        };
        taken.push(name);
        if field.kind == Kind::Check {
            let bounds = || vec![0.into(), 0.into(), Object::Real(width.into()), Object::Real(height.into())];
            let mut state = |content: String| {
                document.add_object(Stream::new(
                    dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bounds() },
                    content.into(),
                ))
            };
            let (w, h) = (width, height);
            let tick = format!(
                "{} w 1 J 1 j {} {} m {} {} l {} {} l S",
                w * 0.12,
                w * 0.2,
                h * 0.5,
                w * 0.42,
                h * 0.25,
                w * 0.8,
                h * 0.78
            );
            let states = dictionary! { "Yes" => state(tick), "Off" => state(String::new()) };
            dict.set("FT", "Btn");
            dict.set("V", "Off");
            dict.set("AS", "Off");
            dict.set("AP", dictionary! { "N" => states });
        } else {
            dict.set("FT", "Tx");
            dict.set(
                "DA",
                Object::string_literal(format!("/Helv {:.1} Tf 0 g", (height * 0.7).clamp(6.0, 12.0))),
            );
            // Tall fields take several lines.
            dict.set("Ff", if height > 30.0 { 1 << 12 } else { 0 });
        }
        let id = document.add_object(dict);
        let mut annotations = match document.get_dictionary(page)?.get(b"Annots") {
            Ok(list) => document.dereference(list)?.1.as_array()?.clone(),
            Err(_) => Vec::new(),
        };
        annotations.push(id.into());
        document.get_dictionary_mut(page)?.set("Annots", annotations);
        created.push(Object::from(id));
    }
    let fonts = dictionary! { "Font" => dictionary! { "Helv" => font } };
    match form(document)? {
        Some(form) => {
            let mut all = form.get(b"Fields").and_then(Object::as_array).cloned().unwrap_or_default();
            all.extend(created);
            form.set("Fields", all);
            if !form.has(b"DR") {
                form.set("DR", fonts);
            }
        }
        None => {
            let form = document
                .add_object(dictionary! { "Fields" => created, "DR" => fonts, "NeedAppearances" => true });
            document.catalog_mut()?.set("AcroForm", form);
        }
    }
    Ok(())
}

const DPI: u32 = 100;

/// Finds lines to write on, empty boxes and checkbox squares on a page drawn at [`DPI`].
fn blanks(page: &GrayImage) -> Vec<(Kind, [u32; 4])> {
    let (width, height) = page.dimensions();
    let dark = |x: u32, y: u32| page.get_pixel(x, y)[0] < 160;
    let empty = |x: u32, y: u32, w: u32, h: u32| {
        (y..(y + h).min(height)).all(|y| (x..(x + w).min(width)).all(|x| page.get_pixel(x, y)[0] > 200))
    };
    // Every dark horizontal run that is long enough to be a line or the edge of a checkbox.
    let mut runs: Vec<[u32; 3]> = Vec::new();
    for y in 1..height {
        let mut x = 0;
        while x < width {
            let start = x;
            while x < width && dark(x, y) {
                x += 1;
            }
            // Only the first row of a thick line counts.
            if x - start >= 9 && !(start..x).all(|x| dark(x, y - 1)) {
                runs.push([start, y, x - start]);
            }
            x += 1;
        }
    }
    let mut found: Vec<(Kind, [u32; 4])> = Vec::new();
    for (i, &[x, y, w]) in runs.iter().enumerate() {
        let similar = |a: u32, b: u32| a.abs_diff(b) <= 3;
        let side = |x: u32, to: u32| {
            (y..to).filter(|y| (x.saturating_sub(2)..(x + 3).min(width)).any(|x| dark(x, *y))).count() as u32
        };
        // The bottom edge of a box whose top edge is this line.
        let bottom = runs[i + 1..].iter().find(|[bx, by, bw]| {
            similar(*bx, x) && similar(*bw, w) && by - y >= 9 && by - y < 120 && {
                let tall = (by - y) * 9 / 10;
                side(x, *by) >= tall && side(x + w - 1, *by) >= tall
            }
        });
        if let Some([_, by, _]) = bottom {
            let h = by - y;
            if w > 8 && h > 8 && empty(x + 4, y + 4, w - 8, h - 8) {
                let square = w <= 32 && similar(w, h);
                if square || (w >= 40 && h >= 12) {
                    found.push((if square { Kind::Check } else { Kind::Text }, [x, y, w, h]));
                }
            }
        } else if w >= DPI / 2 && y > 18 && empty(x, y - 16, w, 14) {
            found.push((Kind::Text, [x, y - 17, w, 17]));
        }
    }
    // The bottom edge of a box looks like a line to write on.
    let boxes = found.clone();
    found.retain(|(_, a)| {
        !boxes.iter().any(|(_, b)| {
            a != b
                && a[0] + 4 >= b[0]
                && a[1] + 4 >= b[1]
                && a[0] + a[2] <= b[0] + b[2] + 4
                && a[1] + a[3] <= b[1] + b[3] + 4
        })
    });
    found
}

/// The words next to a blank: to its right for a checkbox, otherwise to its left or above it.
fn label(words: &[Word], kind: &Kind, [x, y, w, h]: [f64; 4]) -> String {
    let middle = y + h / 2.0;
    let on_line =
        |word: &&Word| word.area[1] < middle + h * 0.5 && word.area[1] + word.area[3] > middle - h * 0.5;
    let mut near: Vec<&Word> = if *kind == Kind::Check {
        words.iter().filter(on_line).filter(|word| word.area[0] >= x + w * 0.5).take(5).collect()
    } else {
        let left: Vec<_> =
            words.iter().filter(on_line).filter(|word| word.area[0] + word.area[2] <= x + 0.01).collect();
        left[left.len().saturating_sub(4)..].to_vec()
    };
    if near.is_empty() {
        near = words
            .iter()
            .filter(|word| {
                word.area[0] >= x - 0.02
                    && word.area[0] < x + w
                    && (0.0..0.03).contains(&(y - word.area[1] - word.area[3]))
            })
            .take(5)
            .collect();
    }
    let text = near
        .iter()
        .map(|word| word.text.trim_matches(|c: char| c == '_' || c == ':'))
        .collect::<Vec<_>>()
        .join(" ");
    text.trim().to_owned()
}

/// Finds the blanks of a flat form and names them after their labels.
pub fn detect(job: &Job, file: &Path) -> Result<Vec<FormField>> {
    let work = tempfile::tempdir()?;
    let mut fields = Vec::new();
    let all_words = pdf::all_words(&job.monitor, file)?;
    for (index, picture) in pdf::render(&job.monitor, file, work.path(), DPI, None)?.iter().enumerate() {
        let picture = image::open(picture)?.into_luma8();
        let (width, height) = (picture.width() as f64, picture.height() as f64);
        let page = index as u32 + 1;
        let words = all_words.get(index).map_or(&[][..], Vec::as_slice);
        for (kind, [x, y, w, h]) in blanks(&picture) {
            let area = [x as f64 / width, y as f64 / height, w as f64 / width, h as f64 / height];
            let (middle_x, middle_y) = (area[0] + area[2] / 2.0, area[1] + area[3] / 2.0);
            // The inside of a large letter looks like a checkbox.
            let in_letter = words.iter().any(|Word { text, area: [x, y, w, h], .. }| {
                text.contains(char::is_alphanumeric)
                    && (*x..x + w).contains(&middle_x)
                    && (*y..y + h).contains(&middle_y)
            });
            if in_letter && kind == Kind::Check {
                continue;
            }
            fields.push(FormField {
                name: label(words, &kind, area),
                kind,
                value: String::new(),
                page,
                area,
            });
        }
    }
    Ok(fields)
}

pub fn make_fillable(job: &Job) -> Result<Output> {
    job.each(|file| {
        let mut document = pdf::open(file, "")?;
        let found = detect(job, file)?;
        ensure!(!found.is_empty(), "No blanks were found on these pages");
        add_fields(&mut document, &found)?;
        let out = pdf::save(job, &mut document, file)?;
        Ok(Output::files([out]).note(format!("{} fields added", found.len())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lines_boxes_and_checkboxes_but_not_text() {
        let mut page = GrayImage::from_pixel(400, 300, image::Luma([255]));
        let mut line = |x: u32, y: u32, w: u32, h: u32| {
            (y..y + h).for_each(|y| (x..x + w).for_each(|x| page.put_pixel(x, y, image::Luma([0]))))
        };
        line(100, 50, 200, 2);
        for (x, y, w, h) in [(50, 100, 14, 14), (100, 150, 200, 40)] {
            line(x, y, w, 1);
            line(x, y + h, w, 1);
            line(x, y, 1, h);
            line(x + w - 1, y, 1, h);
        }
        // A word is made of short runs.
        (0..8).for_each(|i| line(20 + i * 8, 250, 5, 8));
        let mut kinds: Vec<_> =
            blanks(&page).into_iter().map(|(kind, [x, y, ..])| (kind == Kind::Check, x, y)).collect();
        kinds.sort();
        assert_eq!(kinds, [(false, 100, 33), (false, 100, 150), (true, 50, 100)]);
    }

    #[test]
    fn new_fields_can_be_read_and_filled() {
        let mut document = pdf::tests::sample(1);
        let blank = |name: &str, kind, y| FormField {
            name: name.into(),
            kind,
            value: String::new(),
            page: 1,
            area: [0.1, y, 0.3, 0.03],
        };
        add_fields(
            &mut document,
            &[
                blank("Name", Kind::Text, 0.1),
                blank("Agree", Kind::Check, 0.2),
                blank("Name", Kind::Text, 0.3),
            ],
        )
        .unwrap();
        fill(&mut document, &["Zoë".into(), "true".into(), String::new()]).unwrap();
        let read: Vec<_> = fields(&document).into_iter().map(|field| (field.name, field.value)).collect();
        assert_eq!(
            read,
            [
                ("Name".into(), "Zoë".into()),
                ("Agree".into(), "true".into()),
                ("Name 2".into(), String::new())
            ]
        );
    }
}
