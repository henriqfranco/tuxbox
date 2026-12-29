//! Translation that keeps subtitles, Word documents and web pages intact.

use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde_json::json;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    llm::{chat, system, user},
    office,
    pdf::unescape,
};
use crate::{
    job::{Job, Output, extension, stem},
    tool::Choices,
};

pub const LANGUAGES: Choices = &[
    ("English", "English"),
    ("Portuguese", "Portuguese"),
    ("Spanish", "Spanish"),
    ("French", "French"),
    ("German", "German"),
    ("Italian", "Italian"),
    ("Dutch", "Dutch"),
    ("Polish", "Polish"),
    ("Ukrainian", "Ukrainian"),
    ("Russian", "Russian"),
    ("Turkish", "Turkish"),
    ("Arabic", "Arabic"),
    ("Hindi", "Hindi"),
    ("Chinese", "Chinese"),
    ("Japanese", "Japanese"),
    ("Korean", "Korean"),
];
pub const FROM_LANGUAGES: Choices = &[
    ("auto", "Detect"),
    ("English", "English"),
    ("Portuguese", "Portuguese"),
    ("Spanish", "Spanish"),
    ("French", "French"),
    ("German", "German"),
    ("Italian", "Italian"),
    ("Dutch", "Dutch"),
    ("Polish", "Polish"),
    ("Ukrainian", "Ukrainian"),
    ("Russian", "Russian"),
    ("Turkish", "Turkish"),
    ("Arabic", "Arabic"),
    ("Hindi", "Hindi"),
    ("Chinese", "Chinese"),
    ("Japanese", "Japanese"),
    ("Korean", "Korean"),
];

/// Translates each line on its own, so there are exactly as many as before.
fn translate(job: &Job, lines: &[String]) -> Result<Vec<String>> {
    let s = &job.settings;
    let from = if s.is("from", "auto") { String::new() } else { format!(" from {}", s.get("from")) };
    let rules = format!(
        "Translate every item of the JSON array{from} to {}. Items follow each other, so use the others for context. \
         Keep names, numbers, links and tags like <i> or {{\\an8}} as they are. \
         Answer with a JSON array of the same length that holds only the translations.",
        s.get("to")
    );
    let ask = |items: &[&String]| -> Result<Vec<String>> {
        let shape = json!({ "type": "array", "items": { "type": "string" }, "minItems": items.len(), "maxItems": items.len() });
        let messages = [system(&rules), user(serde_json::to_string(items)?)];
        Ok(serde_json::from_str(&chat(&job.monitor, s.get("model"), &messages, Some(shape), |_| {})?)?)
    };
    let mut result = lines.to_vec();
    let wanted: Vec<usize> =
        (0..lines.len()).filter(|i| lines[*i].chars().any(char::is_alphabetic)).collect();
    let mut done = 0;
    while done < wanted.len() {
        let mut letters = 0;
        let batch = wanted[done..].iter().take(20).take_while(|i| {
            letters += lines[**i].len();
            letters < 3000
        });
        let batch: Vec<usize> = batch.copied().collect();
        // A line longer than a whole batch goes on its own.
        let batch = if batch.is_empty() { vec![wanted[done]] } else { batch };
        let items: Vec<_> = batch.iter().map(|i| &lines[*i]).collect();
        let translated = match ask(&items) {
            Ok(answer) if answer.len() == items.len() => answer,
            Err(error) if error.is::<crate::job::Cancelled>() => return Err(error),
            // Small models sometimes merge lines. One at a time, they can't.
            _ => items
                .iter()
                .map(|item| Ok(ask(&[*item])?.into_iter().next().unwrap_or_else(|| (*item).clone())))
                .collect::<Result<_>>()?,
        };
        for (index, text) in batch.iter().zip(translated) {
            result[*index] = text;
        }
        done += batch.len();
        job.monitor.progress(done as f32 / wanted.len() as f32);
    }
    Ok(result)
}

/// Whether a line of an SRT or WebVTT file is text, rather than a number, time or setting.
fn spoken_lines(text: &str) -> Vec<bool> {
    let mut in_cue = false;
    text.lines()
        .map(|line| {
            if line.contains("-->") {
                in_cue = true;
                false
            } else {
                in_cue &= !line.trim().is_empty();
                in_cue
            }
        })
        .collect()
}

fn translate_subtitles(job: &Job, text: &str) -> Result<String> {
    let spoken = spoken_lines(text);
    let lines: Vec<String> =
        text.lines().zip(&spoken).filter(|(_, spoken)| **spoken).map(|(line, _)| line.to_owned()).collect();
    let mut translated = translate(job, &lines)?.into_iter();
    let merged = text
        .lines()
        .zip(spoken)
        .map(|(line, spoken)| if spoken { translated.next().unwrap_or_default() } else { line.to_owned() });
    Ok(merged.collect::<Vec<_>>().join("\n") + "\n")
}

/// Text between tags, as byte ranges. Scripts and styles are left out.
fn text_nodes(html: &str) -> Vec<std::ops::Range<usize>> {
    let mut nodes = Vec::new();
    let mut position = 0;
    while let Some(open) = html[position..].find('<').map(|i| i + position) {
        if !html[position..open].trim().is_empty() {
            nodes.push(position..open);
        }
        let Some(close) = html[open..].find('>').map(|i| i + open + 1) else { return nodes };
        let tag = html[open + 1..close - 1].split_whitespace().next().unwrap_or("").to_lowercase();
        position = match tag.as_str() {
            "script" | "style" => html[close..].find(&format!("</{tag}")).map_or(html.len(), |i| i + close),
            _ => close,
        };
    }
    if !html[position..].trim().is_empty() {
        nodes.push(position..html.len());
    }
    nodes
}

fn replace_ranges(text: &str, ranges: &[std::ops::Range<usize>], new: &[String]) -> String {
    let (mut result, mut position) = (String::new(), 0);
    for (range, new) in ranges.iter().zip(new) {
        result.push_str(&text[position..range.start]);
        result.push_str(new);
        position = range.end;
    }
    result + &text[position..]
}

fn translate_html(job: &Job, html: &str) -> Result<String> {
    let nodes = text_nodes(html);
    let texts: Vec<_> = nodes.iter().map(|range| unescape(&html[range.clone()])).collect();
    let translated = translate(job, &texts)?;
    let padded = texts.iter().zip(translated).map(|(old, new)| {
        // Spaces next to a tag are part of the layout.
        let start = &old[..old.len() - old.trim_start().len()];
        let end = &old[old.trim_end().len()..];
        format!("{start}{}{end}", super::overlay::escape(new.trim()))
    });
    Ok(replace_ranges(html, &nodes, &padded.collect::<Vec<_>>()))
}

/// The text ranges of each paragraph in Word's `document.xml`.
fn paragraphs(xml: &str) -> Vec<Vec<std::ops::Range<usize>>> {
    let mut all = Vec::new();
    let mut position = 0;
    while let Some(end) = xml[position..].find("</w:p>").map(|i| i + position) {
        let mut ranges = Vec::new();
        let mut at = position;
        while let Some(tag) = xml[at..end].find("<w:t").map(|i| i + at) {
            let Some(start) = xml[tag..end].find('>').map(|i| i + tag + 1) else { break };
            let name_ends = matches!(xml.as_bytes()[tag + 4], b'>' | b' ');
            at = start;
            if name_ends
                && !xml[tag..start].ends_with("/>")
                && let Some(close) = xml[start..end].find("</w:t>").map(|i| i + start)
            {
                ranges.push(start..close);
                at = close;
            }
        }
        if !ranges.is_empty() {
            all.push(ranges);
        }
        position = end + 6;
    }
    all
}

/// Translates paragraph by paragraph. The translation takes on the look of the paragraph's first words.
fn translate_docx(job: &Job, source: &Path, out: &Path) -> Result<()> {
    let mut archive = ZipArchive::new(fs::File::open(source)?)?;
    let mut result = ZipWriter::new(fs::File::create(out)?);
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        if name != "word/document.xml" {
            result.raw_copy_file(entry)?;
            continue;
        }
        let mut xml = String::new();
        entry.read_to_string(&mut xml)?;
        let paragraphs = paragraphs(&xml);
        let texts: Vec<_> = paragraphs
            .iter()
            .map(|ranges| ranges.iter().map(|range| unescape(&xml[range.clone()])).collect::<String>())
            .collect();
        let translated = translate(job, &texts)?;
        let ranges = paragraphs.concat();
        let new: Vec<String> = paragraphs
            .iter()
            .zip(translated)
            .flat_map(|(ranges, text)| {
                let mut parts = vec![String::new(); ranges.len()];
                parts[0] = super::overlay::escape(&text);
                parts
            })
            .collect();
        result.start_file(name, SimpleFileOptions::default())?;
        result.write_all(replace_ranges(&xml, &ranges, &new).as_bytes())?;
    }
    result.finish()?;
    Ok(())
}

pub fn run(job: &Job) -> Result<Output> {
    if job.files.is_empty() {
        ensure!(!job.text.trim().is_empty(), "Paste some text or open a document first");
        let lines: Vec<_> = job.text.lines().map(str::to_owned).collect();
        return Ok(Output::text(translate(job, &lines)?.join("\n")));
    }
    let language = job.settings.get("to").to_owned();
    job.each(|file| {
        let kind = extension(file);
        let name = |extension: &str| job.out.file(format!("{} ({language}).{extension}", stem(file)));
        let read = || fs::read_to_string(file).context("This file isn’t text");
        let out = match kind.as_str() {
            "srt" | "vtt" => {
                let out = name(&kind)?;
                fs::write(&out, translate_subtitles(job, &read()?)?)?;
                out
            }
            "html" | "htm" => {
                let out = name(&kind)?;
                fs::write(&out, translate_html(job, &read()?)?)?;
                out
            }
            "docx" => {
                let out = name("docx")?;
                translate_docx(job, file, &out)?;
                out
            }
            "odt" | "rtf" | "doc" => {
                // Word's format is the one that can be edited, so go through it and back.
                let work = tempfile::tempdir()?;
                let word = office::convert(job, file, "docx", work.path())?;
                let translated = work.path().join("translated.docx");
                translate_docx(job, &word, &translated)?;
                let out = name(&kind)?;
                fs::copy(office::convert(job, &translated, &kind, work.path())?, &out)?;
                out
            }
            _ => {
                let lines: Vec<_> = office::read_text(job, file)?.lines().map(str::to_owned).collect();
                let out = name("txt")?;
                fs::write(&out, translate(job, &lines)?.join("\n"))?;
                out
            }
        };
        let text = if matches!(kind.as_str(), "docx" | "odt" | "rtf" | "doc") {
            None
        } else {
            fs::read_to_string(&out).ok()
        };
        Ok(Output { text, ..Output::files([out]) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_keep_numbers_and_times() {
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nHello\n<i>there</i>\n\n2\n00:00:03,000 --> 00:00:04,000\n42 is it\n";
        let spoken: Vec<_> =
            srt.lines().zip(spoken_lines(srt)).filter(|(_, spoken)| *spoken).map(|(line, _)| line).collect();
        assert_eq!(spoken, ["Hello", "<i>there</i>", "42 is it"]);
        let vtt = "WEBVTT\n\nNOTE by me\n\n00:01.000 --> 00:02.000\nHi";
        assert_eq!(spoken_lines(vtt), [false, false, false, false, false, true]);
    }

    #[test]
    fn finds_the_text_of_pages_and_documents() {
        let html = "<style>a{}</style><p>One <b>two</b></p><script>x<y</script> three";
        let texts: Vec<_> = text_nodes(html).into_iter().map(|range| &html[range]).collect();
        assert_eq!(texts, ["One ", "two", " three"]);
        let xml = r#"<w:p><w:tab/><w:r><w:t>Hel</w:t></w:r><w:r><w:t xml:space="preserve">lo </w:t></w:r></w:p><w:p/><w:p><w:t/><w:t>B</w:t></w:p>"#;
        let texts: Vec<Vec<_>> =
            paragraphs(xml).into_iter().map(|p| p.into_iter().map(|range| &xml[range]).collect()).collect();
        assert_eq!(texts, [vec!["Hel", "lo "], vec!["B"]]);
        assert_eq!(replace_ranges("a1b2", &[1..2, 3..4], &["X".into(), String::new()]), "aXb");
    }
}
