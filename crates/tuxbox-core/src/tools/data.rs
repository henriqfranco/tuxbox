//! JSON, CSV, Markdown tables and byte encodings.

use std::{fs, path::Path};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::Serialize;
use serde_json::{Map, Value, ser::PrettyFormatter};

use super::counted;
use crate::job::{Job, Output, extension};

/// The typed text, or the text of the first file.
fn source(job: &Job) -> Result<String> {
    match job.files.first() {
        Some(file) => fs::read_to_string(file).context("This file isn’t text"),
        None => Ok(job.text.clone()),
    }
}

/// `serde_json`'s message without its own position, which is shown up front instead.
fn parse_json(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|error| {
        let message = error.to_string();
        let reason = message.split(" at line").next().unwrap_or_default();
        anyhow!("Line {}, column {}: {reason}", error.line(), error.column())
    })
}

fn pretty(value: &Value, indent: &str) -> Result<String> {
    let mut bytes = Vec::new();
    let formatter = PrettyFormatter::with_indent(indent.as_bytes());
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, formatter))?;
    Ok(String::from_utf8(bytes)?)
}

pub fn format_json(job: &Job) -> Result<Output> {
    let text = source(job)?;
    if text.trim().is_empty() {
        return Ok(Output::default());
    }
    let mut value = parse_json(&text)?;
    if job.settings.on("sort") {
        value.sort_all_objects();
    }
    let result = match job.settings.get("indent") {
        "none" => value.to_string(),
        "tab" => pretty(&value, "\t")?,
        "4" => pretty(&value, "    ")?,
        _ => pretty(&value, "  ")?,
    };
    let note = format!(
        "Valid JSON. {} before, {} now.",
        super::size(text.len() as u64),
        super::size(result.len() as u64)
    );
    Ok(Output::text(result).note(note))
}

fn mime(file: Option<&Path>) -> &'static str {
    match file.map(extension).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("woff2") => "font/woff2",
        Some("json") => "application/json",
        Some("css") => "text/css",
        Some("html") => "text/html",
        Some("txt") | None => "text/plain;charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn wrap(text: String, width: usize) -> String {
    if width == 0 {
        return text;
    }
    let bytes: Vec<_> = text.as_bytes().chunks(width).map(String::from_utf8_lossy).collect();
    bytes.join("\n")
}

fn decode(text: &str, format: &str) -> Result<Vec<u8>> {
    // Accept data URIs, line breaks, and the separators hex dumps use.
    let text = match text.trim().strip_prefix("data:") {
        Some(uri) => uri.split_once(',').context("This data URI has no data")?.1,
        None => text,
    };
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if format == "base64" {
        let standard = clean.trim_end_matches('=').replace('+', "-").replace('/', "_");
        return URL_SAFE_NO_PAD.decode(standard).map_err(|error| anyhow!("This isn’t valid Base64: {error}"));
    }
    let (radix, width) = if format == "hex" { (16, 2) } else { (2, 8) };
    let digits: String = clean
        .replace("0x", "")
        .replace("\\x", "")
        .chars()
        .filter(|c| !matches!(c, ':' | ',' | '-'))
        .collect();
    if let Some(bad) = digits.chars().find(|c| !c.is_digit(radix)) {
        bail!("“{bad}” isn’t a {format} digit");
    }
    ensure!(
        digits.len().is_multiple_of(width),
        "A digit is missing: bytes have {width} {format} digits each"
    );
    digits
        .as_bytes()
        .chunks(width)
        .map(|byte| Ok(u8::from_str_radix(std::str::from_utf8(byte)?, radix)?))
        .collect()
}

/// A file extension for bytes that are not text.
fn sniff(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'%', b'P', b'D', b'F', ..] => "pdf",
        [b'P', b'K', 3, 4, ..] => "zip",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => "bin",
    }
}

pub fn convert_bytes(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let format = s.get("format");
    if s.is("mode", "decode") {
        let bytes = decode(&source(job)?, format)?;
        return Ok(match String::from_utf8(bytes) {
            Ok(text) if job.preview => Output::text(text),
            decoded => {
                let bytes = decoded.map_or_else(|error| error.into_bytes(), String::into_bytes);
                let extension = if std::str::from_utf8(&bytes).is_ok() { "txt" } else { sniff(&bytes) };
                let out = job.out.file(format!("Decoded.{extension}"))?;
                fs::write(&out, &bytes)?;
                Output::files([out]).note(format!("Decoded {}.", super::size(bytes.len() as u64)))
            }
        });
    }
    let bytes = match job.files.first() {
        Some(file) => {
            // shortcut: the result is shown as text, so files are read whole; stream to a file if larger ones matter.
            ensure!(fs::metadata(file)?.len() <= 50_000_000, "This file is larger than 50 MB");
            fs::read(file)?
        }
        None => job.text.clone().into_bytes(),
    };
    let encoded = match format {
        "hex" => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        "binary" => bytes.iter().map(|byte| format!("{byte:08b}")).collect(),
        _ if s.on("url") => URL_SAFE_NO_PAD.encode(&bytes),
        _ => STANDARD.encode(&bytes),
    };
    let text = if s.on("data_uri") && format == "base64" {
        format!(
            "data:{};base64,{}",
            mime(job.files.first().map(|file| file.as_path())),
            STANDARD.encode(&bytes)
        )
    } else {
        wrap(encoded, s.number("wrap") as usize)
    };
    if job.preview {
        return Ok(Output::text(text));
    }
    let out = job.out.file("Encoded.txt")?;
    fs::write(&out, text)?;
    Ok(Output::files([out]))
}

/// A table with named columns. Missing cells are null.
struct Table {
    names: Vec<String>,
    rows: Vec<Vec<Value>>,
}

fn typed(cell: &str) -> Value {
    match cell {
        "" => Value::Null,
        "true" | "TRUE" | "True" => true.into(),
        "false" | "FALSE" | "False" => false.into(),
        // Leading zeros and plus signs mean an identifier or a phone number.
        _ if cell.trim_start_matches('-').starts_with('0')
            && !matches!(cell.trim_start_matches('-').as_bytes().get(1), None | Some(b'.')) =>
        {
            cell.into()
        }
        _ => match serde_json::from_str(cell) {
            Ok(number @ Value::Number(_)) => number,
            _ => cell.into(),
        },
    }
}

/// The separator that splits the first lines into the same number of columns, the more the better.
fn detect_delimiter(text: &str) -> u8 {
    let columns = |delimiter: u8| {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(false)
            .flexible(true)
            .from_reader(text.as_bytes());
        let counts: Vec<_> =
            reader.records().take(10).filter_map(Result::ok).map(|record| record.len()).collect();
        if counts.windows(2).all(|pair| pair[0] == pair[1]) {
            counts.first().copied().unwrap_or(0)
        } else {
            0
        }
    };
    // The last of equal maximums wins, so the most common separator comes last.
    (*b"|\t;,").into_iter().max_by_key(|delimiter| columns(*delimiter)).unwrap_or(b',')
}

fn with_names(mut rows: Vec<Vec<String>>, header: bool, types: bool) -> Table {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut names = if header && !rows.is_empty() { rows.remove(0) } else { Vec::new() };
    names.extend((names.len()..width).map(|i| format!("column {}", i + 1)));
    let value = |cell: String| if types { typed(&cell) } else { cell.into() };
    Table { names, rows: rows.into_iter().map(|row| row.into_iter().map(value).collect()).collect() }
}

fn read_table(text: &str, delimiter: &str, header: bool, types: bool) -> Result<Table> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with(['[', '{']) {
        let items = match parse_json(text)? {
            Value::Array(items) => items,
            object => vec![object],
        };
        let mut names: Vec<String> = Vec::new();
        for name in items.iter().filter_map(Value::as_object).flat_map(Map::keys) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        let width = items.iter().filter_map(Value::as_array).map(Vec::len).max().unwrap_or(0);
        names.extend((names.len()..width).map(|i| format!("column {}", i + 1)));
        if names.is_empty() {
            names.push("value".into());
        }
        let row = |item| match item {
            Value::Object(mut object) => {
                names.iter().map(|name| object.remove(name).unwrap_or_default()).collect()
            }
            Value::Array(cells) => cells,
            other => vec![other],
        };
        let rows = items.into_iter().map(row).collect();
        return Ok(Table { names, rows });
    }
    if text.starts_with('|') && text.lines().nth(1).is_some_and(|line| line.contains("---")) {
        let cells = |line: &str| {
            let line = line.trim().trim_start_matches('|').replace("\\|", "\u{1}");
            line.trim_end_matches('|').split('|').map(|cell| cell.trim().replace('\u{1}', "|")).collect()
        };
        let rows = text.lines().enumerate().filter(|(i, _)| *i != 1).map(|(_, line)| cells(line)).collect();
        return Ok(with_names(rows, true, types));
    }
    let delimiter = if delimiter == "auto" { detect_delimiter(text) } else { delimiter.as_bytes()[0] };
    let mut reader =
        csv::ReaderBuilder::new().delimiter(delimiter).has_headers(false).from_reader(text.as_bytes());
    let rows = reader.records().map(|record| match record {
        Ok(record) => Ok(record.iter().map(str::to_owned).collect()),
        Err(error) => Err(match error.kind() {
            csv::ErrorKind::UnequalLengths { pos, expected_len, len } => anyhow!(
                "Line {}: {len} columns, but the rows before have {expected_len}",
                pos.as_ref().map_or(0, |pos| pos.line())
            ),
            _ => anyhow!(error.to_string()),
        }),
    });
    Ok(with_names(rows.collect::<Result<_>>()?, header, types))
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn convert_table(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let text = source(job)?;
    if text.trim().is_empty() {
        return Ok(Output::default());
    }
    let Table { names, rows } = read_table(&text, s.get("delimiter"), s.on("header"), s.on("typed"))?;
    let note = format!("{}, {}", counted(rows.len(), "row"), counted(names.len(), "column"));
    let result = match s.get("to") {
        "json" => {
            let object = |row: Vec<Value>| {
                let cells = row.into_iter().chain(std::iter::repeat(Value::Null));
                Value::Object(names.iter().cloned().zip(cells).collect())
            };
            pretty(&rows.into_iter().map(object).collect(), "  ")?
        }
        "markdown" => {
            let line = |cells: Vec<String>| {
                let cells: Vec<_> =
                    cells.iter().map(|cell| cell.replace('|', "\\|").replace('\n', "<br>")).collect();
                format!("| {} |\n", cells.join(" | "))
            };
            let mut result = line(names.clone()) + &line(vec!["---".into(); names.len()]);
            rows.iter().for_each(|row| result += &line(row.iter().map(cell).collect()));
            result
        }
        format => {
            let delimiter = if format == "tsv" { b'\t' } else { b',' };
            let mut writer =
                csv::WriterBuilder::new().delimiter(delimiter).flexible(true).from_writer(Vec::new());
            writer.write_record(&names)?;
            for row in &rows {
                writer.write_record(row.iter().map(cell))?;
            }
            String::from_utf8(writer.into_inner()?)?
        }
    };
    Ok(Output::text(result.trim_end()).note(note))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> String {
        let Table { names, rows } = read_table(text, "auto", true, true).unwrap();
        rows.into_iter()
            .map(|row| Value::Object(names.iter().cloned().zip(row).collect()).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn reads_every_kind_of_table() {
        assert_eq!(
            json("id;name\n007;\"a;b\"\n1.50;true"),
            "{\"id\":\"007\",\"name\":\"a;b\"}\n{\"id\":1.50,\"name\":true}"
        );
        assert_eq!(json("| a | b |\n|---|---|\n| x \\| y | 2 |"), r#"{"a":"x | y","b":2}"#);
        assert_eq!(json(r#"[{"a":1},{"b":[2]}]"#), "{\"a\":1,\"b\":null}\n{\"a\":null,\"b\":[2]}");
        let error = read_table("a,b\n1,2\n3", ",", true, true).err().unwrap();
        assert_eq!(error.to_string(), "Line 3: 1 columns, but the rows before have 2");
    }

    #[test]
    fn json_keeps_numbers_exact_and_points_at_errors() {
        let text = r#"{"b":12345678901234567890123,"a":1.10}"#;
        assert_eq!(parse_json(text).unwrap().to_string(), text);
        assert!(parse_json("{\n  \"a\": ,\n}").unwrap_err().to_string().starts_with("Line 2, column 8:"));
    }

    #[test]
    fn decodes_what_people_paste() {
        assert_eq!(
            decode("aGk_\n", "base64").unwrap(),
            decode("data:text/plain;base64,aGk/", "base64").unwrap()
        );
        assert_eq!(decode("0x48:69", "hex").unwrap(), b"Hi");
        assert_eq!(decode("01001000 01101001", "binary").unwrap(), b"Hi");
        assert!(decode("abc", "hex").is_err() && decode("zz", "hex").is_err() && decode("é", "hex").is_err());
    }
}
