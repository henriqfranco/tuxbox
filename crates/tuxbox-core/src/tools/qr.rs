//! Creating QR codes, and reading QR and bar codes.

use std::{collections::HashSet, fs, path::Path};

use anyhow::{Context, Result, anyhow, bail};
use rxing::{
    BarcodeFormat, EncodeHints, Writer, common::BitMatrix, helpers::detect_multiple_in_luma,
    qrcode::QRCodeWriter,
};

use super::{images, overlay};
use crate::job::{Job, Output, Tone};

/// The text phones understand as a Wi-Fi network.
pub fn wifi(network: &str, password: &str, security: &str, hidden: bool) -> String {
    let escape = |text: &str| {
        text.chars()
            .flat_map(|c| if r#"\;,:""#.contains(c) { vec!['\\', c] } else { vec![c] })
            .collect::<String>()
    };
    let password = if security == "nopass" { String::new() } else { format!("P:{};", escape(password)) };
    let hidden = if hidden { "H:true;" } else { "" };
    format!("WIFI:T:{security};S:{};{password}{hidden};", escape(network))
}

fn encode(text: &str, correction: &str) -> Result<BitMatrix> {
    let hints = EncodeHints {
        ErrorCorrection: Some(correction.to_owned()),
        CharacterSet: Some("UTF-8".into()),
        Margin: Some("2".into()),
        ..EncodeHints::default()
    };
    QRCodeWriter.encode_with_hints(text, &BarcodeFormat::QR_CODE, 0, 0, &hints).map_err(|error| {
        match text.len() {
            1000.. => anyhow!("This is too much text for a QR code"),
            _ => anyhow!("{error}"),
        }
    })
}

/// A sharp code at any size.
pub fn svg(text: &str, correction: &str, size: u32, color: &str, background: &str) -> Result<String> {
    let code = encode(text, correction)?;
    let side = code.getWidth();
    let mut path = String::new();
    for y in 0..code.getHeight() {
        let mut x = 0;
        while x < side {
            let run = (x..side).take_while(|x| code.get(*x, y)).count() as u32;
            if run > 0 {
                path += &format!("M{x} {y}h{run}v1h-{run}z");
            }
            x += run.max(1);
        }
    }
    let (color, background) = (overlay::escape(color), overlay::escape(background));
    Ok(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><rect width="{side}" height="{side}" fill="{background}"/><path fill="{color}" d="{path}"/></svg>"#
    ))
}

/// Every code in a picture, as `(kind, content)`.
pub fn read(picture: &image::DynamicImage) -> Vec<(String, String)> {
    let gray = images::fit(picture.clone(), 2000).to_luma8();
    let (width, height) = gray.dimensions();
    // Light codes on a dark background are only found after inverting.
    let mut inverted = gray.clone();
    image::imageops::invert(&mut inverted);
    let found = [gray, inverted]
        .into_iter()
        .find_map(|image| detect_multiple_in_luma(image.into_raw(), width, height).ok());
    let mut seen = HashSet::new();
    let codes = found.unwrap_or_default().into_iter().map(|code| {
        let kind = format!("{:?}", code.getBarcodeFormat()).replace('_', " ");
        (kind, code.getText().to_owned())
    });
    codes.filter(|(_, text)| seen.insert(text.clone())).collect()
}

fn read_file(file: &Path) -> Result<Output> {
    let codes = read(&images::open(file)?);
    if codes.is_empty() {
        bail!("There is no QR or bar code in this picture, or it’s too small to read");
    }
    let text = codes.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("\n");
    Ok(codes.iter().fold(Output::text(text), |output, (kind, text)| output.row(kind.as_str(), text.as_str())))
}

/// Contrast below this is hard to scan.
fn is_hard_to_scan([r, g, b, _]: [u8; 4], [r2, g2, b2, _]: [u8; 4]) -> bool {
    let light = |r: u8, g: u8, b: u8| 0.3 * r as f64 + 0.59 * g as f64 + 0.11 * b as f64;
    light(r2, g2, b2) - light(r, g, b) < 100.0
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    if !job.files.is_empty() {
        return job.each(read_file);
    }
    let text = if s.is("kind", "wifi") {
        wifi(s.get("network"), s.get("password"), s.get("security"), s.on("hidden"))
    } else {
        job.text.clone()
    };
    if job.text.trim().is_empty() && s.is("kind", "text")
        || s.get("network").is_empty() && s.is("kind", "wifi")
    {
        return Ok(Output::default());
    }
    let size = s.number("size") as u32;
    let svg = svg(&text, s.get("correction"), size, s.get("color"), s.get("background"))?;
    let out = job.out.file(format!("QR code.{}", s.get("format")))?;
    if s.is("format", "svg") {
        fs::write(&out, svg)?;
    } else {
        overlay::render(&svg, size, size)?.save(&out).context("Couldn’t save the picture")?;
    }
    let output = Output::files([out]);
    Ok(if is_hard_to_scan(s.color("color"), s.color("background")) {
        output.toned("Colors", "Use a dark color on a light background, or phones may not read it", Tone::Bad)
    } else {
        output
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_writes() {
        let text = wifi("Café; 5G", "p:a\\ss", "WPA", true);
        assert_eq!(text, r"WIFI:T:WPA;S:Café\; 5G;P:p\:a\\ss;H:true;;");
        for (color, background) in [("#000000", "#ffffff"), ("#ffffff", "#102030")] {
            let picture =
                overlay::render(&svg(&text, "H", 400, color, background).unwrap(), 400, 400).unwrap();
            assert_eq!(read(&picture.into()), [("QR CODE".to_owned(), text.clone())]);
        }
        assert!(read(&image::DynamicImage::new_luma8(100, 100)).is_empty());
    }
}
