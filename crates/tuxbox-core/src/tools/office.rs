//! Converting documents with LibreOffice, and web pages and Markdown with a browser.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use pulldown_cmark::{Options, Parser, html};
use url::Url;

use super::{
    ocr,
    pdf::{self, paper},
    text, web,
};
use crate::{
    engine::{LIBREOFFICE, data_dir},
    job::{Cancelled, Job, Output, extension, stem},
};

pub const DOCUMENTS: &[&str] = &["docx", "doc", "odt", "rtf", "html", "htm", "txt", "md", "markdown"];
/// Everything [`read_text`] understands.
pub const READABLE: &[&str] = &[
    "pdf", "docx", "doc", "odt", "rtf", "html", "htm", "txt", "md", "markdown", "csv", "json", "srt", "vtt",
    "log",
];

/// Converts `file` with LibreOffice and returns the new file, which is in `folder`.
fn soffice(job: &Job, file: &Path, target: &str, folder: &Path) -> Result<PathBuf> {
    let mut command = LIBREOFFICE.command()?;
    // A profile of its own lets this work while LibreOffice is open.
    let folder_of_profile = data_dir().join("libreoffice");
    fs::create_dir_all(&folder_of_profile)?;
    // LibreOffice refuses to share a profile, so conversions take turns, even between the app and the command line.
    let turn = fs::File::create(folder_of_profile.join("turn.lock"))?;
    while turn.try_lock().is_err() {
        job.monitor.check()?;
        std::thread::sleep(Duration::from_millis(100));
    }
    let profile = Url::from_directory_path(&folder_of_profile).ok().context("no data folder")?;
    command.arg(format!("-env:UserInstallation={profile}"));
    command.args(["--headless", "--norestore", "--convert-to", target, "--outdir"]).arg(folder).arg(file);
    // What it prints when it fails is of no use to anyone.
    if let Err(error) = job.monitor.exec(&mut command)
        && error.is::<Cancelled>()
    {
        return Err(error);
    }
    let out = folder.join(format!("{}.{}", stem(file), target.split(':').next().unwrap_or(target)));
    ensure!(out.is_file(), "LibreOffice couldn’t read this file");
    Ok(out)
}

fn markdown(text: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut body = String::new();
    html::push_html(&mut body, Parser::new_ext(text, options));
    body
}

/// LibreOffice reads Markdown as HTML.
fn office_source(file: &Path, folder: &Path) -> Result<PathBuf> {
    if !matches!(extension(file).as_str(), "md" | "markdown") {
        return Ok(file.to_owned());
    }
    let page = folder.join(format!("{}.html", stem(file)));
    let body = markdown(&text::read(file)?);
    fs::write(
        &page,
        format!("<!doctype html><meta charset=utf-8><body style=\"font-family:sans-serif\">{body}"),
    )?;
    Ok(page)
}

/// Converts a text document to another format with LibreOffice.
pub fn convert(job: &Job, file: &Path, format: &str, folder: &Path) -> Result<PathBuf> {
    let target = match format {
        "txt" => "txt:Text (encoded):UTF8",
        "html" => "html:HTML (StarWriter)",
        "docx" => "docx:MS Word 2007 XML",
        "doc" => "doc:MS Word 97",
        "odt" => "odt:writer8",
        "rtf" => "rtf:Rich Text Format",
        other => other,
    };
    soffice(job, file, target, folder)
}

pub fn convert_documents(job: &Job) -> Result<Output> {
    let format = job.settings.get("format");
    let work = tempfile::tempdir()?;
    job.each(|file| {
        let out = job.out.named_after(file, format)?;
        if format == "html" && matches!(extension(file).as_str(), "md" | "markdown") {
            fs::write(
                &out,
                format!("<!doctype html>\n<meta charset=\"utf-8\">\n{}", markdown(&text::read(file)?)),
            )?;
        } else {
            let made = convert(job, &office_source(file, work.path())?, format, work.path())?;
            fs::copy(made, &out)?;
        }
        Ok(Output::files([out]))
    })
}

pub fn to_pdf(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let target = if s.on("notes") {
        r#"pdf:impress_pdf_Export:{"ExportNotesPages":{"type":"boolean","value":"true"}}"#
    } else {
        "pdf"
    };
    let work = tempfile::tempdir()?;
    job.each(|file| {
        let made = soffice(job, &office_source(file, work.path())?, target, work.path())?;
        let mut document = pdf::open(&made, "")?;
        if let Some(size) = paper(s.get("paper")) {
            pdf::fit_pages(&mut document, size)?;
        }
        Ok(Output::files([pdf::save(job, &mut document, file)?]))
    })
}

/// The address inside a saved link: `.url`, `.desktop` or `.webloc`.
fn saved_link(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find_map(|line| line.strip_prefix("URL="));
    let element =
        || text.split_once("<string>")?.1.split_once("</string>").map(|(link, _)| pdf::unescape(link));
    line.map(str::to_owned).or_else(element)
}

pub fn web_to_pdf(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut pages = Vec::new();
    for link in job.text.split_whitespace() {
        let url = web::address(link)?;
        let name = format!(
            "{}{}",
            url.host_str().unwrap_or("page"),
            url.path().trim_end_matches('/').replace('/', " ")
        );
        pages.push((name, url));
    }
    for file in &job.files {
        let address = match extension(file).as_str() {
            "html" | "htm" | "mhtml" => Url::from_file_path(file).ok().context("not a file")?,
            _ => saved_link(&text::read(file)?)
                .and_then(|link| web::address(&link).ok())
                .context("There is no web address in this file")?,
        };
        pages.push((stem(file), address));
    }
    if pages.is_empty() {
        bail!("Paste a web address first");
    }
    let mut files = Vec::new();
    for (index, (name, address)) in pages.iter().enumerate() {
        job.monitor.message(name.as_str());
        job.monitor.progress(index as f32 / pages.len() as f32);
        let out = job.out.file(format!("{}.pdf", name.chars().take(120).collect::<String>()))?;
        fs::write(&out, web::pdf(address, &job.monitor)?)?;
        let mut document = pdf::open(&out, "")?;
        if s.is("layout", "long") {
            document = pdf::stack_pages(&document)?;
        } else if let Some(size) = paper(s.get("paper")) {
            pdf::fit_pages(&mut document, size)?;
        }
        document.compress();
        document.save(&out)?;
        files.push(out);
    }
    Ok(Output::files(files))
}

const CLEAN: &str = "body{font:11pt/1.6 'Source Serif 4','Noto Serif','Liberation Serif',Cambria,serif;color:#1b2733}\
    h1,h2,h3,h4{font-family:'Ubuntu Sans','Segoe UI','Noto Sans',sans-serif;line-height:1.25;margin:1.6em 0 .5em}h1{font-size:22pt;margin-top:0}\
    h2{font-size:15pt}h3{font-size:12pt}a{color:#1d5f8a}blockquote{border-left:2pt solid #c5ced6;color:#55636f}";
const GITHUB: &str = "body{font:10.5pt/1.5 'Noto Sans','Liberation Sans','Segoe UI',sans-serif;color:#1f2328}\
    h1,h2{border-bottom:1px solid #d1d9e0;padding-bottom:.3em}h1{font-size:20pt}h2{font-size:15pt}h3{font-size:12.5pt}\
    a{color:#0969da}blockquote{border-left:.25em solid #d1d9e0;color:#59636e}tr:nth-child(2n){background:#f6f8fa}";
const SHARED: &str = "body{margin:0;overflow-wrap:anywhere}img{max-width:100%}pre,code{font-family:'Ubuntu Mono','Noto Sans Mono',Consolas,monospace;font-size:.9em}\
    code{background:#eff2f5;padding:.15em .35em;border-radius:3pt}pre{background:#f6f8fa;padding:10pt;border-radius:4pt;white-space:pre-wrap;break-inside:avoid}\
    pre code{background:none;padding:0}blockquote{margin:1em 0;padding:0 1em}table{border-collapse:collapse;margin:1em 0}\
    th,td{border:1px solid #d1d9e0;padding:4pt 9pt;text-align:left}tr,img{break-inside:avoid}h1,h2,h3{break-after:avoid}hr{border:0;border-top:1px solid #d1d9e0}";

pub fn markdown_to_pdf(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let style = if s.is("style", "github") { GITHUB } else { CLEAN };
    job.each(|file| {
        let body = markdown(&text::read(file)?);
        let base = Url::from_file_path(file).ok().context("not a file")?;
        // Next to the result, because a sandboxed browser can't read the usual place for temporary files.
        let page = job.out.file(format!("{}.html", stem(file)))?;
        fs::write(
            &page,
            format!(
                "<!doctype html><meta charset=utf-8><base href=\"{base}\"><title>{}</title><style>@page{{size:{};margin:22mm 20mm}}{SHARED}{style}</style>{body}",
                super::overlay::escape(&stem(file)),
                s.get("paper"),
            ),
        )?;
        let printed = Url::from_file_path(&page).ok().context("not a file");
        let printed = printed.and_then(|page| web::pdf(&page, &job.monitor));
        fs::remove_file(&page)?;
        let out = job.out.named_after(file, "pdf")?;
        fs::write(&out, printed?)?;
        Ok(Output::files([out]))
    })
}

/// The text of any readable document. Scanned PDFs are recognized.
pub fn read_text(job: &Job, file: &Path) -> Result<String> {
    Ok(read_pages(job, file)?.join("\n\n"))
}

/// The text of each page. Formats without pages count as one.
pub fn read_pages(job: &Job, file: &Path) -> Result<Vec<String>> {
    match extension(file).as_str() {
        "pdf" => {
            Ok(ocr::read_pdf(job, file, "auto", false)?.iter().map(|(words, _)| pdf::lines(words)).collect())
        }
        "docx" | "doc" | "odt" | "rtf" | "html" | "htm" => {
            let work = tempfile::tempdir()?;
            let text = fs::read_to_string(convert(job, file, "txt", work.path())?)?;
            Ok(vec![text.trim_start_matches('\u{feff}').to_owned()])
        }
        _ => Ok(vec![text::read(file)?]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_saved_links() {
        assert_eq!(
            saved_link("[InternetShortcut]\r\nURL=https://a.b/c\r\n").as_deref(),
            Some("https://a.b/c")
        );
        assert_eq!(
            saved_link("<dict><key>URL</key><string>https://a.b/?x=1&amp;y</string></dict>").as_deref(),
            Some("https://a.b/?x=1&y")
        );
        assert_eq!(saved_link("nothing"), None);
    }
}
