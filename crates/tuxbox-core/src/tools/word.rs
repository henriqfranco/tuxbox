//! Rebuilding headings, paragraphs and lists from a PDF.

use std::{fmt::Write as _, fs, io::Write as _, path::Path};

use anyhow::{Result, anyhow};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{
    ocr,
    pdf::{lines, unescape},
};
use crate::{
    engine::PDFTOHTML,
    job::{Cancelled, Job, Output},
};

#[derive(Clone, Debug, PartialEq)]
enum Block {
    /// Level 1 to 3.
    Heading(u8, String),
    Paragraph(String),
    Item(String),
    /// PNG or JPEG data with its size in points.
    Photo {
        data: Vec<u8>,
        extension: String,
        width: f64,
        height: f64,
    },
    PageBreak,
}

#[derive(Clone, Debug)]
struct Line {
    top: f64,
    left: f64,
    height: f64,
    size: f64,
    bold: bool,
    text: String,
}

fn attribute<'a>(tag: &'a str, name: &str) -> &'a str {
    tag.split_once(&format!(" {name}=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map_or("", |(value, _)| value)
}

/// Removes tags such as `<b>`, which pdftohtml puts around text.
fn plain(html: &str) -> String {
    let mut inside = false;
    let text: String = html
        .chars()
        .filter(|c| {
            inside |= *c == '<';
            let keep = !inside;
            inside &= *c != '>';
            keep
        })
        .collect();
    unescape(&text)
}

/// The lines and photos of each page, from `pdftohtml -xml`.
fn parse(xml: &str, folder: &Path) -> Vec<(Vec<Line>, Vec<Block>)> {
    let mut pages: Vec<(Vec<Line>, Vec<Block>)> = Vec::new();
    let mut sizes = std::collections::HashMap::new();
    for row in xml.lines().map(str::trim) {
        let number = |name| attribute(row, name).parse::<f64>().unwrap_or(0.0);
        if row.starts_with("<page ") {
            pages.push(Default::default());
        } else if row.starts_with("<fontspec ") {
            sizes.insert(attribute(row, "id").to_owned(), number("size"));
        } else if row.starts_with("<image ")
            && let Some((_, photos)) = pages.last_mut()
        {
            let path = folder.join(Path::new(attribute(row, "src")).file_name().unwrap_or_default());
            if let Ok(data) = fs::read(&path) {
                let extension = crate::job::extension(&path);
                // pdftohtml measures in pixels at 108 dpi.
                photos.push(Block::Photo {
                    data,
                    extension,
                    width: number("width") / 1.5,
                    height: number("height") / 1.5,
                });
            }
        } else if row.starts_with("<text ")
            && let Some((lines, _)) = pages.last_mut()
            && let Some((_, html)) = row.split_once('>')
        {
            let html = html.trim_end_matches("</text>");
            let text = plain(html);
            if text.trim().is_empty() {
                continue;
            }
            let size = sizes.get(attribute(row, "font")).copied().unwrap_or(12.0);
            let line = Line {
                top: number("top"),
                left: number("left"),
                height: number("height"),
                size,
                bold: html.starts_with("<b>") && html.ends_with("</b>"),
                text,
            };
            // Pieces of the same line continue it.
            match lines.last_mut() {
                Some(last) if (last.top - line.top).abs() < last.height * 0.5 && line.left >= last.left => {
                    if !last.text.ends_with(' ') && !line.text.starts_with(' ') {
                        last.text.push(' ');
                    }
                    last.text.push_str(&line.text);
                    last.bold &= line.bold;
                }
                _ => lines.push(line),
            }
        }
    }
    pages
}

/// The text after a bullet or number that starts a list item.
fn list_item(text: &str) -> Option<&str> {
    let text = text.trim_start();
    if let Some(rest) = text.strip_prefix(['•', '◦', '▪', '●', '‣', '–', '-', '*']) {
        return rest.starts_with(' ').then(|| rest.trim());
    }
    None
}

fn starts_numbered(text: &str) -> bool {
    text.trim_start().split_once(['.', ')']).is_some_and(|(number, rest)| {
        !number.is_empty()
            && number.len() <= 3
            && number.chars().all(|c| c.is_ascii_digit())
            && rest.starts_with(' ')
    })
}

/// The size most of the text is set in.
fn body_size<'a>(lines: impl Iterator<Item = &'a Line>) -> f64 {
    let mut count = std::collections::BTreeMap::<u64, usize>::new();
    lines.for_each(|line| *count.entry(line.size as u64).or_default() += line.text.len());
    count.into_iter().max_by_key(|(_, length)| *length).map_or(12.0, |(size, _)| size as f64)
}

fn blocks(lines: &[Line], body: f64) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut previous: Option<&Line> = None;
    for line in lines {
        let text = line.text.trim();
        let level = match line.size / body {
            ratio if ratio >= 1.7 => 1,
            ratio if ratio >= 1.35 => 2,
            ratio if ratio >= 1.12 => 3,
            _ if line.bold && text.len() < 80 && !text.ends_with('.') => 3,
            _ => 0,
        };
        let continues = previous.is_some_and(|last| {
            let gap = line.top - last.top;
            gap > 0.0 && gap < last.height.max(line.height) * 1.55 && (last.size - line.size).abs() < 0.6
        });
        if let Some(item) = list_item(&line.text) {
            blocks.push(Block::Item(item.into()));
        } else if let (true, false, Some(open)) = (continues, starts_numbered(text), blocks.last_mut())
            && (matches!(open, Block::Heading(l, _) if *l == level)
                || matches!(open, Block::Paragraph(_) | Block::Item(_)) && level == 0)
        {
            let (Block::Heading(_, all) | Block::Paragraph(all) | Block::Item(all)) = open else {
                unreachable!()
            };
            // A word that was split at the end of a line becomes whole again.
            if all.ends_with('-') && text.starts_with(char::is_lowercase) {
                all.pop();
            } else {
                all.push(' ');
            }
            all.push_str(text);
        } else if level > 0 {
            blocks.push(Block::Heading(level, text.into()));
        } else {
            blocks.push(Block::Paragraph(text.into()));
        }
        previous = Some(line);
    }
    blocks
}

fn xml_escape(text: &str) -> String {
    let allowed: String = text.chars().filter(|c| !c.is_control()).collect();
    super::overlay::escape(&allowed)
}

fn docx(blocks: &[Block], out: &Path) -> Result<()> {
    let mut zip = ZipWriter::new(fs::File::create(out)?);
    let mut add = |name: &str, data: &[u8]| -> Result<()> {
        zip.start_file(name, SimpleFileOptions::default())?;
        Ok(zip.write_all(data)?)
    };
    let (mut body, mut links, mut photos) = (String::new(), String::new(), 0);
    for block in blocks {
        let styled = |style: &str, text: &str| {
            let text = xml_escape(text);
            format!(
                r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
            )
        };
        match block {
            Block::Heading(level, text) => body += &styled(&format!("Heading{level}"), text),
            Block::Paragraph(text) => body += &styled("Normal", text),
            Block::Item(text) => body += &styled("ListBullet", text),
            Block::PageBreak => body += r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#,
            Block::Photo { data, extension, width, height } => {
                photos += 1;
                add(&format!("word/media/photo{photos}.{extension}"), data)?;
                write!(
                    links,
                    r#"<Relationship Id="photo{photos}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/photo{photos}.{extension}"/>"#
                )?;
                // Word measures pictures in 1/12700 of a point, and the text is 451 points wide.
                let fit = (451.0 / width).min(1.0) * 12700.0;
                let (w, h) = ((width * fit) as u64, (height * fit) as u64);
                write!(
                    body,
                    r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="{w}" cy="{h}"/><wp:docPr id="{photos}" name="Photo {photos}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{photos}" name="Photo {photos}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="photo{photos}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
                )?;
            }
        }
    }
    const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    add("[Content_Types].xml", format!(r#"{HEAD}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpg" ContentType="image/jpeg"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#).as_bytes())?;
    add("_rels/.rels", format!(r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="doc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#).as_bytes())?;
    add("word/_rels/document.xml.rels", format!(r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="styles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="numbering" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>{links}</Relationships>"#).as_bytes())?;
    let heading = |level: u8, size: u8| {
        format!(
            r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="280" w:after="80"/><w:outlineLvl w:val="{}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#,
            level - 1
        )
    };
    add("word/styles.xml", format!(r#"{HEAD}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:cs="Calibri"/><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:spacing w:after="140" w:line="276" w:lineRule="auto"/></w:pPr></w:style>{}{}{}<w:style w:type="paragraph" w:styleId="ListBullet"><w:name w:val="List Bullet"/><w:basedOn w:val="Normal"/><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr><w:spacing w:after="60"/></w:pPr></w:style></w:styles>"#, heading(1, 40), heading(2, 30), heading(3, 25)).as_bytes())?;
    add("word/numbering.xml", format!(r#"{HEAD}<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:pPr><w:ind w:left="500" w:hanging="280"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#).as_bytes())?;
    add("word/document.xml", format!(r#"{HEAD}<w:document {W} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#).as_bytes())?;
    zip.finish()?;
    Ok(())
}

fn rtf(blocks: &[Block]) -> String {
    let escape = |text: &str| {
        text.chars().fold(String::new(), |mut out, c| {
            match c {
                '\\' | '{' | '}' => out.extend(['\\', c]),
                ' '..='~' => out.push(c),
                _ => c
                    .encode_utf16(&mut [0; 2])
                    .iter()
                    .for_each(|unit| out += &format!("\\u{}?", *unit as i16)),
            }
            out
        })
    };
    let body: String = blocks
        .iter()
        .map(|block| match block {
            Block::Heading(level, text) => {
                format!("{{\\pard\\sb240\\sa80\\b\\fs{} {}\\par}}\n", 46 - level * 6, escape(text))
            }
            Block::Paragraph(text) => format!("{{\\pard\\sa140 {}\\par}}\n", escape(text)),
            Block::Item(text) => {
                format!("{{\\pard\\fi-280\\li500\\sa60 \\bullet\\tab {}\\par}}\n", escape(text))
            }
            Block::PageBreak => "\\page\n".into(),
            Block::Photo { .. } => String::new(),
        })
        .collect();
    format!("{{\\rtf1\\ansi\\deff0{{\\fonttbl{{\\f0 Calibri;}}}}\\fs22\n{body}}}")
}

fn txt(blocks: &[Block]) -> String {
    let lines = blocks.iter().filter_map(|block| match block {
        Block::Heading(_, text) | Block::Paragraph(text) => Some(format!("{text}\n")),
        Block::Item(text) => Some(format!("• {text}")),
        Block::PageBreak => Some("\u{c}".into()),
        Block::Photo { .. } => None,
    });
    lines.collect::<Vec<_>>().join("\n")
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let work = tempfile::tempdir()?;
        let xml = work.path().join("page");
        // Without a password check here, pdftohtml's own message would be shown.
        super::pdf::open(file, "")?;
        let mut command = PDFTOHTML.command()?;
        command.args(["-xml", "-q", "-nodrm", "-fmt", "png"]);
        command.args((!s.on("photos") || !s.is("format", "docx")).then_some("-i"));
        job.monitor.exec(command.arg(file).arg(&xml)).map_err(|error| {
            // It says nothing itself.
            if error.is::<Cancelled>() { error } else { anyhow!("This PDF is damaged") }
        })?;
        let xml_text = fs::read(xml.with_extension("xml"))?;
        let mut pages = parse(&String::from_utf8_lossy(&xml_text), work.path());
        if s.on("scans") && pages.iter().any(|(text, _)| text.is_empty()) {
            let read = ocr::read_pdf(job, file, "auto", false)?;
            for ((text, photos), (words, recognized)) in pages.iter_mut().zip(read) {
                if !recognized {
                    continue;
                }
                // The scan itself is what was just read.
                photos.clear();
                for (index, line) in lines(&words).lines().enumerate() {
                    let height = 14.0;
                    text.push(Line {
                        top: index as f64 * height,
                        left: 0.0,
                        height,
                        size: 12.0,
                        bold: false,
                        text: line.into(),
                    });
                }
            }
        }
        let body = body_size(pages.iter().flat_map(|(lines, _)| lines));
        let mut all = Vec::new();
        for (index, (lines, photos)) in pages.into_iter().enumerate() {
            if index > 0 && s.on("breaks") {
                all.push(Block::PageBreak);
            }
            all.extend(blocks(&lines, body));
            all.extend(photos);
        }
        let out = job.out.named_after(file, s.get("format"))?;
        match s.get("format") {
            "rtf" => fs::write(&out, rtf(&all))?,
            "txt" => fs::write(&out, txt(&all))?,
            _ => docx(&all, &out)?,
        }
        Ok(Output::files([out]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<page number="1" width="900" height="1200">
        <fontspec id="0" size="24" family="A"/>
        <fontspec id="1" size="12" family="A"/>
        <text top="50" left="80" width="200" height="28" font="0"><b>Lease &amp; terms</b></text>
        <text top="100" left="80" width="400" height="14" font="1">The tenant agrees to the con-</text>
        <text top="116" left="80" width="400" height="14" font="1">ditions below, as <i>written</i></text>
        <text top="116" left="480" width="40" height="14" font="1">here.</text>
        <text top="160" left="90" width="400" height="14" font="1">• Pay rent</text>
        <text top="176" left="90" width="400" height="14" font="1">• Be kind {}</text>"#;

    #[test]
    fn rebuilds_the_structure() {
        let pages = parse(XML, Path::new("/nonexistent"));
        let blocks = blocks(&pages[0].0, body_size(pages[0].0.iter()));
        assert_eq!(
            blocks,
            [
                Block::Heading(1, "Lease & terms".into()),
                Block::Paragraph("The tenant agrees to the conditions below, as written here.".into()),
                Block::Item("Pay rent".into()),
                Block::Item("Be kind {}".into()),
            ]
        );
        assert!(rtf(&blocks).contains("Be kind \\{\\}"));
    }
}
