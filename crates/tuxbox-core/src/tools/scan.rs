//! Turning photos of paper into straight, evenly lit pages.

use std::path::Path;

use anyhow::Result;
use image::{DynamicImage, GrayImage, imageops};

use super::{
    images::{self, fit, magick},
    ocr,
    pdf::{self, Sheet, paper},
};
use crate::job::{Job, Output};

type Corners = [(f64, f64); 4];

/// The brightness that best separates paper from background (Otsu's method).
fn threshold(image: &GrayImage) -> u8 {
    let mut histogram = [0f64; 256];
    image.pixels().for_each(|pixel| histogram[pixel[0] as usize] += 1.0);
    let total: f64 = histogram.iter().sum();
    let sum: f64 = histogram.iter().enumerate().map(|(value, count)| value as f64 * count).sum();
    let (mut dark, mut dark_sum, mut best) = (0.0, 0.0, (0.0, 255));
    for (value, count) in histogram.iter().enumerate() {
        dark += count;
        dark_sum += value as f64 * count;
        if dark == 0.0 || dark == total {
            continue;
        }
        let gap = dark_sum / dark - (sum - dark_sum) / (total - dark);
        let spread = dark * (total - dark) * gap * gap;
        if spread > best.0 {
            best = (spread, value);
        }
    }
    best.1 as u8
}

/// The corners of the sheet of paper in a photo, as fractions, clockwise from the top left.
pub fn find_page(photo: &DynamicImage) -> Option<Corners> {
    let small = imageops::blur(&fit(photo.clone(), 500).to_luma8(), 2.0);
    let (width, height) = small.dimensions();
    let limit = threshold(&small);
    let mut seen = vec![false; (width * height) as usize];
    let mut sheet: Vec<(u32, u32)> = Vec::new();
    for start in small.enumerate_pixels().filter(|(_, _, pixel)| pixel[0] > limit).map(|(x, y, _)| (x, y)) {
        let mut open = vec![start];
        let mut area = Vec::new();
        while let Some((x, y)) = open.pop() {
            let visited = &mut seen[(y * width + x) as usize];
            if *visited || small.get_pixel(x, y)[0] <= limit {
                continue;
            }
            *visited = true;
            area.push((x, y));
            open.extend((x > 0).then(|| (x - 1, y)));
            open.extend((y > 0).then(|| (x, y - 1)));
            open.extend((x + 1 < width).then_some((x + 1, y)));
            open.extend((y + 1 < height).then_some((x, y + 1)));
        }
        if area.len() > sheet.len() {
            sheet = area;
        }
    }
    let corner = |score: fn(f64, f64) -> f64| {
        sheet
            .iter()
            .map(|(x, y)| (*x as f64, *y as f64))
            .min_by(|a, b| score(a.0, a.1).total_cmp(&score(b.0, b.1)))
    };
    let corners =
        [corner(|x, y| x + y)?, corner(|x, y| y - x)?, corner(|x, y| -x - y)?, corner(|x, y| x - y)?];
    let area = (0..4)
        .map(|i| (corners[i], corners[(i + 1) % 4]))
        .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
        .sum::<f64>()
        .abs()
        / 2.0;
    let whole = (width * height) as f64;
    // Paper fills a good part of the photo and is bright nearly everywhere inside its outline.
    let is_paper = area > whole * 0.2 && sheet.len() as f64 > area * 0.75;
    is_paper.then(|| corners.map(|(x, y)| (x / (width - 1) as f64, y / (height - 1) as f64)))
}

fn clean(job: &Job, photo: &Path, out: &Path) -> Result<()> {
    let s = &job.settings;
    let image = images::open(photo)?;
    let (w, h) = (image.width() as f64, image.height() as f64);
    let corners = if s.on("edges") { find_page(&image) } else { None };
    // A little inside of the paper, so that no edge of the desk is left.
    let inset = |value: f64, middle: f64| middle + (value - middle) * 0.985;
    let corners = corners.map(|corners| {
        let middle =
            (corners.map(|c| c.0).iter().sum::<f64>() / 4.0, corners.map(|c| c.1).iter().sum::<f64>() / 4.0);
        corners.map(|(x, y)| (inset(x, middle.0) * w, inset(y, middle.1) * h))
    });
    let (width, height) = corners.map_or((w, h), |[a, b, c, d]| {
        let length = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).hypot(p.1 - q.1);
        (length(a, b).max(length(d, c)), length(a, d).max(length(b, c)))
    });
    magick(job, |command| {
        command.arg(format!("{}[0]", photo.display())).arg("-auto-orient");
        if let Some([a, b, c, d]) = corners {
            command.args([
                "-set",
                "option:distort:viewport",
                &format!("{width:.0}x{height:.0}+0+0"),
                "-distort",
                "Perspective",
            ]);
            command.arg(format!(
                "{},{} 0,0 {},{} {width},0 {},{} {width},{height} {},{} 0,{height}",
                a.0, a.1, b.0, b.1, c.0, c.1, d.0, d.1
            ));
            command.arg("+repage");
        }
        if !s.is("look", "color") {
            command.args(["-colorspace", "Gray"]);
        }
        // Dividing by a blurred copy removes shadows and uneven light.
        command.args(["(", "+clone", "-resize", "400x400>", "-blur", "0x12"]);
        command.args(["-resize", &format!("{width:.0}x{height:.0}!"), ")"]);
        command.args(["-compose", "DivideDst", "-composite", "-level", "15%,96%"]);
        if s.is("look", "bw") {
            command.args(["-threshold", "68%"]);
        }
        command.args(["-quality", "90"]).arg(out);
    })?;
    Ok(())
}

pub fn run(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let work = tempfile::tempdir()?;
    let mut pages = Vec::new();
    for (index, photo) in job.files.iter().enumerate() {
        job.monitor.check()?;
        job.monitor.progress(index as f32 / job.files.len() as f32);
        let page = work.path().join(format!("{index}.{}", if s.is("look", "bw") { "png" } else { "jpg" }));
        clean(job, photo, &page)?;
        pages.push(page);
    }
    let mut document = pdf::from_images(&pages, Sheet { paper: paper(s.get("paper")), ..Sheet::default() })?;
    if s.on("searchable") {
        // The text layer covers the page, so read the page as it ended up on the paper.
        let draft = work.path().join("draft.pdf");
        document.save(&draft)?;
        let read = ocr::read_pdf(job, &draft, "auto", true)?;
        let font = pdf::invisible_font(&mut document);
        for (page, (words, _)) in document.get_pages().into_values().zip(&read) {
            pdf::add_text_layer(&mut document, page, font, words)?;
        }
    }
    Ok(Output::files([pdf::save(job, &mut document, &job.files[0])?]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::MAGICK;

    #[test]
    fn finds_a_tilted_page() {
        // A light quadrilateral on a dark desk.
        let corners = [(100.0, 60.0), (420.0, 90.0), (400.0, 380.0), (80.0, 340.0)];
        let inside = |x: f64, y: f64| {
            (0..4).all(|i| {
                let (a, b): ((f64, f64), (f64, f64)) = (corners[i], corners[(i + 1) % 4]);
                (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0) > 0.0
            })
        };
        let photo = GrayImage::from_fn(500, 400, |x, y| {
            image::Luma([if inside(x as f64, y as f64) { 230 } else { 50 }])
        });
        let found = find_page(&photo.into()).unwrap();
        for (found, real) in found.iter().zip(corners) {
            assert!(
                (found.0 * 499.0 - real.0).abs() < 8.0 && (found.1 * 399.0 - real.1).abs() < 8.0,
                "{found:?} {real:?}"
            );
        }
        assert!(find_page(&GrayImage::from_pixel(100, 100, image::Luma([90])).into()).is_none());
    }

    #[test]
    fn evens_out_the_light() {
        if MAGICK.command().is_err() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        // A page that gets darker to the right, with a dark line of text.
        let photo = GrayImage::from_fn(405, 303, |x, y| {
            let paper = 240 - x as u8 / 4;
            image::Luma([if (150..154).contains(&y) { paper / 6 } else { paper }])
        });
        let (before, after) = (folder.path().join("a.png"), folder.path().join("b.png"));
        photo.save(&before).unwrap();
        for look in ["gray", "bw"] {
            let settings = [("look", look), ("edges", "false")];
            clean(&Job::for_test("scan-document", &settings, folder.path()), &before, &after).unwrap();
            let page = image::open(&after).unwrap().into_luma8();
            for x in [5, 200, 400] {
                assert!(page.get_pixel(x, 152)[0] < 90, "the text at {x} is gone");
                assert!(page.get_pixel(x, 60)[0] > 240, "the paper at {x} is dark");
            }
        }
    }
}
