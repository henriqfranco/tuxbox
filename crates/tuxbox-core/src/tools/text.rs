//! Text and speech tools.

use std::{collections::HashMap, fs, path::Path};

use anyhow::{Result, ensure};
use encoding_rs::{Encoding, WINDOWS_1252};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    images::IMAGES,
    llm,
    media::MEDIA,
    ocr, office, speech,
    translate::{self, FROM_LANGUAGES, LANGUAGES},
};
use crate::{
    job::{Job, Output},
    tool::{Category, Control, Field, Tool},
};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Text, id, name, summary)
}

pub const TOOLS: &[Tool] = &[
    tool("transcribe", "Transcribe", "Get what is said in a recording or video as text, with times.")
        .files(MEDIA)
        .fields(&[
            speech::LANGUAGE,
            Field::choice(
                "format",
                "Save as",
                &[("txt", "Text"), ("times", "Text with times"), ("srt", "Subtitles (SRT)")],
            ),
        ])
        .job("Transcribe", speech::run_transcribe),
    tool("summarize", "Summarize", "Summarize text and documents with a language model on this computer.")
        .text_or_files("Paste something long, or drop a file", office::READABLE)
        .fields(&[
            Field::choice(
                "length",
                "Length",
                &[("short", "Short"), ("medium", "Medium"), ("detailed", "Detailed")],
            )
            .starting_with("medium"),
            Field::choice(
                "style",
                "Style",
                &[("paragraph", "Paragraph"), ("points", "Key points"), ("tldr", "One line")],
            ),
            llm::MODEL,
        ])
        .job("Summarize", llm::summarize),
    tool("extract-text", "Extract Text", "Get the text out of pictures and scans.")
        .files(ocr::READABLE)
        .fields(&[ocr::LANGUAGE])
        .job("Extract Text", ocr::extract_text),
    tool("capture-text", "Capture Text", "Copy text that can’t be selected, straight from the screen.")
        .files(IMAGES)
        .fields(&[
            ocr::LANGUAGE,
            Field::toggle("copy", "Copy the text right away", true),
            Field::toggle("hide", "Hide TuxBox first", true),
        ]),
    tool("translate", "Translate", "Put text, documents and subtitles into another language.")
        .text_or_files("Paste text, or drop documents or subtitles", office::READABLE)
        .fields(&[
            Field::choice("from", "From", FROM_LANGUAGES),
            Field::choice("to", "To", LANGUAGES),
            llm::MODEL,
        ])
        .job("Translate", translate::run),
    tool(
        "text-to-speech",
        "Text to Speech",
        "Have text, documents and PDFs read aloud, or save it as audio.",
    )
    .text_or_files("Write or paste something, or drop a file", office::READABLE)
    .fields(&[
        Field::new("voice", "Voice", Control::Dynamic(speech::voices)),
        Field::number("speed", "Speed", (0.5, 2.5, 0.1), 1.0, "×"),
        Field::number("pitch", "Pitch", (0.0, 99.0, 1.0), 50.0, ""),
        Field::choice(
            "format",
            "Then",
            &[("play", "Play it"), ("mp3", "Save MP3"), ("m4a", "Save M4A"), ("wav", "Save WAV")],
        ),
    ])
    .job("Read Aloud", speech::run_speak),
    tool(
        "ask-a-document",
        "Ask a Document",
        "Ask about a document. The answers name the pages they come from.",
    )
    .one_file(office::READABLE)
    .fields(&[llm::MODEL]),
    tool("word-counter", "Word Counter", "See how long a text is, in words, characters and sentences.")
        .text_or_files("Write or paste something, or drop a file", office::READABLE)
        .job("Count", count_words)
        .live(),
    tool(
        "case-converter",
        "Case Converter",
        "Switch between UPPERCASE, Title Case, camelCase, snake_case and more.",
    )
    .text("Type or paste text")
    .job("Convert", convert_case)
    .live(),
];

/// Reads a text file. Without a mark at its start, what isn't UTF-8 comes from an older Windows program.
pub fn read(file: &Path) -> Result<String> {
    let bytes = fs::read(file)?;
    let marked = Encoding::for_bom(&bytes).is_some();
    if !marked && std::str::from_utf8(&bytes).is_ok() {
        return Ok(String::from_utf8(bytes)?);
    }
    ensure!(marked || !bytes.contains(&0), "This file isn’t text");
    Ok(WINDOWS_1252.decode(&bytes).0.into_owned())
}

/// The typed text, or the text of the dropped documents.
pub fn input(job: &Job) -> Result<String> {
    if job.files.is_empty() {
        return Ok(job.text.clone());
    }
    let texts = job.files.iter().map(|file| office::read_text(job, file)).collect::<Result<Vec<_>>>()?;
    Ok(texts.join("\n\n"))
}

const ABBREVIATIONS: &[&str] = &[
    "e.g.", "i.e.", "mr.", "mrs.", "ms.", "dr.", "prof.", "st.", "vs.", "etc.", "no.", "fig.", "approx.",
    "sr.", "sra.", "z.b.",
];

/// Whether a sentence is over after this word, which is so for “it.” and “it?”)” but not for “e.g.”
fn ends_sentence(word: &str) -> bool {
    let word = word.trim().trim_end_matches(['"', '\'', ')', ']', '”', '’', '»']).to_lowercase();
    word.ends_with(['.', '!', '?', '…', '。', '！', '？'])
        && !ABBREVIATIONS.contains(&word.trim_start_matches(['(', '[', '"', '“', '«']))
}

fn sentences(text: &str) -> usize {
    let mut open = false;
    let mut count = 0;
    for word in text.split_whitespace() {
        open |= word.contains(char::is_alphanumeric);
        if open && ends_sentence(word) {
            count += 1;
            open = false;
        }
    }
    count + usize::from(open)
}

const FILLER: &[&str] = &[
    "the", "and", "for", "that", "with", "this", "are", "was", "but", "not", "you", "your", "have", "has",
    "from", "they", "will", "can", "its", "it's", "our", "their", "which", "were", "been", "would", "there",
    "what", "when", "que", "não", "uma", "para", "com", "por", "mas", "dos", "das", "los", "las", "una",
    "del", "und", "der", "die", "das", "les", "des", "est", "pas",
];

fn duration(words: usize, per_minute: usize) -> String {
    let seconds = (words * 60).div_ceil(per_minute);
    if seconds < 60 { format!("{seconds} s") } else { format!("{} min {} s", seconds / 60, seconds % 60) }
}

fn count_words(job: &Job) -> Result<Output> {
    let text = input(job)?;
    let words: Vec<_> = text.unicode_words().collect();
    let letters: usize = words.iter().map(|word| word.chars().count()).sum();
    let mut uses: HashMap<String, usize> = HashMap::new();
    words.iter().for_each(|word| *uses.entry(word.to_lowercase()).or_default() += 1);
    let unique = uses.len();
    let mut common: Vec<_> = uses
        .into_iter()
        .filter(|(word, count)| *count > 1 && word.chars().count() > 2 && !FILLER.contains(&word.as_str()))
        .collect();
    common.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let most_used: Vec<_> = common.iter().take(8).map(|(word, count)| format!("{word} ({count})")).collect();
    let spaces = text.graphemes(true).filter(|g| g.trim().is_empty()).count();
    let characters = text.graphemes(true).count();
    let average = if words.is_empty() { 0.0 } else { letters as f64 / words.len() as f64 };
    Ok(Output::default()
        .row("Words", words.len().to_string())
        .row("Characters", characters.to_string())
        .row("Without spaces", (characters - spaces).to_string())
        .row("Sentences", sentences(&text).to_string())
        .row("Paragraphs", text.split("\n\n").filter(|part| !part.trim().is_empty()).count().to_string())
        .row("Lines", text.lines().count().to_string())
        .row("Unique words", unique.to_string())
        .row("Average word length", format!("{average:.1}"))
        .row("Size", super::size(text.len() as u64))
        .row("Time to read", duration(words.len(), 238))
        .row("Time to say", duration(words.len(), 150))
        .row("Most used", if most_used.is_empty() { "–".into() } else { most_used.join(", ") }))
}

/// Splits text and identifiers into words: `getHTTPResponse` is get, HTTP, Response.
fn split_words(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let letters: Vec<char> = text.chars().collect();
    for (i, &c) in letters.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| letters[i]);
        let after = letters.get(i + 1);
        let starts_word = c.is_uppercase()
            && before.is_some_and(|b| {
                b.is_lowercase()
                    || b.is_numeric()
                    || (b.is_uppercase() && after.is_some_and(|a| a.is_lowercase()))
            });
        if c == '\'' || c == '’' {
            continue;
        }
        if !c.is_alphanumeric() || starts_word {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            words.last_mut().expect("never empty").push(c);
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

const SMALL_WORDS: &[&str] = &[
    "a", "an", "and", "as", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "per", "the", "to",
    "up", "via", "vs",
];

/// Names like iPhone and NASA have capitals after the first letter and stay as they are.
fn is_name(word: &str) -> bool {
    word.chars().skip(1).any(char::is_uppercase)
}

fn title_case(line: &str) -> String {
    let shouting = !line.chars().any(char::is_lowercase);
    let count = line.split_whitespace().count();
    let mut seen = 0;
    line.split_inclusive(char::is_whitespace)
        .map(|part| {
            let word = part.trim_end();
            seen += usize::from(!word.is_empty());
            if is_name(word) && !shouting {
                return part.to_owned();
            }
            let lower = part.to_lowercase();
            if SMALL_WORDS.contains(&word.to_lowercase().as_str()) && seen > 1 && seen < count {
                return lower;
            }
            // Capitalize after a hyphen or an opening quote too.
            let mut capital = true;
            let mut result = String::new();
            for c in lower.chars() {
                if capital && c.is_alphabetic() {
                    result.extend(c.to_uppercase())
                } else {
                    result.push(c)
                }
                capital = c == '-' || capital && !c.is_alphanumeric();
            }
            result
        })
        .collect()
}

fn sentence_case(text: &str) -> String {
    let shouting = !text.chars().any(char::is_lowercase);
    let mut starts = true;
    text.split_inclusive(char::is_whitespace)
        .map(|part| {
            let keep = !shouting && (is_name(part) || part.trim_end() == "I");
            let mut new = if keep { part.to_owned() } else { part.to_lowercase() };
            if starts && !keep {
                new = capitalized(&new);
            }
            if !part.trim().is_empty() {
                starts = ends_sentence(part);
            }
            starts |= part.ends_with('\n');
            new
        })
        .collect()
}

fn convert_case(job: &Job) -> Result<Output> {
    let text = job.text.as_str();
    let by_line = |convert: &dyn Fn(&str) -> String| text.lines().map(convert).collect::<Vec<_>>().join("\n");
    let joined = |separator: &str, convert: &dyn Fn(usize, &str) -> String| {
        by_line(&|line| {
            let words = split_words(line);
            words.iter().enumerate().map(|(i, word)| convert(i, word)).collect::<Vec<_>>().join(separator)
        })
    };
    let lower = |_: usize, word: &str| word.to_lowercase();
    let mut up = true;
    let alternating = text.chars().flat_map(|c| {
        up ^= c.is_alphabetic();
        if up { c.to_uppercase().collect::<Vec<_>>() } else { c.to_lowercase().collect() }
    });
    let inverse = text.chars().flat_map(|c| {
        if c.is_uppercase() { c.to_lowercase().collect::<Vec<_>>() } else { c.to_uppercase().collect() }
    });
    Ok(Output::default()
        .row("UPPERCASE", text.to_uppercase())
        .row("lowercase", text.to_lowercase())
        .row("Title Case", by_line(&title_case))
        .row("Sentence case", sentence_case(text))
        .row(
            "camelCase",
            joined("", &|i, word| {
                if i == 0 { word.to_lowercase() } else { capitalized(&word.to_lowercase()) }
            }),
        )
        .row("PascalCase", joined("", &|_, word| capitalized(&word.to_lowercase())))
        .row("snake_case", joined("_", &lower))
        .row("CONSTANT_CASE", joined("_", &|_, word| word.to_uppercase()))
        .row("kebab-case", joined("-", &lower))
        .row("dot.case", joined(".", &lower))
        .row("aLtErNaTiNg", alternating.collect::<String>())
        .row("iNVERSE", inverse.collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_files_of_older_programs() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.csv");
        let read = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            super::read(&file).ok()
        };
        assert_eq!(read("São".as_bytes()).unwrap(), "São");
        assert_eq!(read(b"\xef\xbb\xbfS\xc3\xa3o").unwrap(), "São");
        assert_eq!(read(b"S\xe3o").unwrap(), "São");
        assert_eq!(read(b"\xff\xfeS\0\xe3\0o\0").unwrap(), "São");
        assert_eq!(read(b"\x7fELF\0\xff"), None);
    }

    #[test]
    fn splits_identifiers() {
        assert_eq!(split_words("getHTTPResponse"), ["get", "HTTP", "Response"]);
        assert_eq!(split_words("user_id2Name, don't"), ["user", "id2", "Name", "dont"]);
    }

    #[test]
    fn title_and_sentence_case_respect_names() {
        assert_eq!(
            title_case("the history of the iPhone and well-being"),
            "The History of the iPhone and Well-Being"
        );
        assert_eq!(title_case("THE END OF IT"), "The End of It");
        assert_eq!(
            sentence_case("hello World. I think NASA Knows. yes"),
            "Hello world. I think NASA knows. Yes"
        );
    }

    #[test]
    fn abbreviations_do_not_end_sentences() {
        assert_eq!(sentences("Use tools, e.g. Rust. It works! Does it?"), 3);
        assert_eq!(sentences("Apples, pears etc."), 1);
        assert_eq!(sentences(""), 0);
    }
}
