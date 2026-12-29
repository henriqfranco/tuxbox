//! Pictures drawn as SVG: watermarks, screenshot frames, annotations and signatures.

use std::{
    io::Cursor,
    sync::{Arc, LazyLock},
};

use anyhow::{Context, Result};
use base64::{Engine, prelude::BASE64_STANDARD};
use image::{DynamicImage, ImageFormat, RgbaImage};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{
        Options, Tree,
        fontdb::{Database, Family, Query},
    },
};

use crate::tool::Settings;

static FONTS: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    // Text without a font would be left out without a word.
    let default = Query { families: &[Family::SansSerif], ..Query::default() };
    if fonts.query(&default).is_none() {
        let name = fonts.faces().find(|face| !face.monospaced).map(|face| face.families[0].0.clone());
        fonts.set_sans_serif_family(name.unwrap_or_default());
    }
    Arc::new(fonts)
});

/// Draws an SVG at `width` × `height` pixels.
pub fn render(svg: &str, width: u32, height: u32) -> Result<RgbaImage> {
    let options = Options { fontdb: FONTS.clone(), ..Options::default() };
    let tree = Tree::from_str(svg, &options)?;
    let mut pixels = Pixmap::new(width, height).context("The picture is empty or too large")?;
    let scale =
        Transform::from_scale(width as f32 / tree.size().width(), height as f32 / tree.size().height());
    resvg::render(&tree, scale, &mut pixels.as_mut());
    let straight = pixels.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    });
    RgbaImage::from_raw(width, height, straight.collect()).context("size mismatch")
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn data_uri(image: &DynamicImage) -> Result<String> {
    let mut png = Vec::new();
    image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
    Ok(format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png)))
}

pub enum Background {
    Gradient([&'static str; 2]),
    Color(String),
    Image(DynamicImage),
    None,
}

/// Puts a screenshot on a background. Padding, radius and shadow are percentages.
pub fn frame(
    shot: &DynamicImage,
    background: &Background,
    aspect: Option<f64>,
    padding: f64,
    radius: f64,
    shadow: f64,
) -> Result<RgbaImage> {
    let (w, h) = (shot.width() as f64, shot.height() as f64);
    let side = w.min(h);
    let pad = w.max(h) * padding / 100.0;
    let (mut width, mut height) = (w + pad * 2.0, h + pad * 2.0);
    if let Some(aspect) = aspect {
        (width, height) = (width.max(height * aspect), height.max(width / aspect));
    }
    let (x, y) = ((width - w) / 2.0, (height - h) / 2.0);
    let backdrop = match background {
        Background::None => String::new(),
        Background::Color(color) => format!(r#"<rect width="100%" height="100%" fill="{}"/>"#, escape(color)),
        Background::Gradient([from, to]) => format!(
            r#"<linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop stop-color="{from}"/><stop offset="1" stop-color="{to}"/></linearGradient><rect width="100%" height="100%" fill="url(#g)"/>"#
        ),
        Background::Image(image) => format!(
            r#"<image width="{width}" height="{height}" preserveAspectRatio="xMidYMid slice" href="{}"/>"#,
            data_uri(image)?
        ),
    };
    let r = side * radius / 100.0;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{backdrop}
<filter id="s" x="-20%" y="-20%" width="140%" height="150%"><feGaussianBlur stdDeviation="{blur}"/></filter>
<clipPath id="c"><rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}"/></clipPath>
<rect x="{x}" y="{sy}" width="{w}" height="{h}" rx="{r}" fill="#0b1118" fill-opacity="{opacity}" filter="url(#s)"/>
<image x="{x}" y="{y}" width="{w}" height="{h}" clip-path="url(#c)" href="{shot}"/></svg>"##,
        blur = side * 0.03,
        sy = y + side * 0.015,
        opacity = shadow / 100.0 * 0.8,
        shot = data_uri(shot)?,
    );
    render(&svg, width.round() as u32, height.round() as u32)
}

/// A transparent picture holding only the watermark, as large as what it goes on.
pub fn watermark(width: u32, height: u32, logo: Option<&DynamicImage>, s: &Settings) -> Result<RgbaImage> {
    let (w, h) = (width as f64, height as f64);
    let size = w.min(h) * s.number("size") / 100.0;
    let margin = w.min(h) * s.number("margin") / 100.0;
    let opacity = s.number("opacity") / 100.0;
    let position = s.get("position");
    // `mark` draws with its left, middle or right edge at x and its vertical middle at y.
    let mark = |x: f64, y: f64, anchor: &str| -> Result<String> {
        Ok(match logo {
            Some(logo) => {
                let (lh, lw) = (size * 2.0, size * 2.0 * logo.width() as f64 / logo.height() as f64);
                let left = match anchor {
                    "start" => x,
                    "end" => x - lw,
                    _ => x - lw / 2.0,
                };
                format!(
                    r#"<image x="{left}" y="{}" width="{lw}" height="{lh}" opacity="{opacity}" href="{}"/>"#,
                    y - lh / 2.0,
                    data_uri(logo)?
                )
            }
            None => format!(
                r##"<text x="{x}" y="{}" font-family="Ubuntu Sans, Segoe UI, Noto Sans, sans-serif" font-weight="600" font-size="{size}" text-anchor="{anchor}" fill="{}" stroke="#000" stroke-opacity=".25" stroke-width="{}" paint-order="stroke" opacity="{opacity}">{}</text>"##,
                y + size * 0.35,
                escape(s.get("color")),
                size * 0.06,
                escape(s.get("text"))
            ),
        })
    };
    let half = if logo.is_some() { size } else { size * 0.6 };
    let body = if position == "tiled" {
        let mark_width = match logo {
            Some(logo) => size * 2.0 * logo.width() as f64 / logo.height() as f64,
            None => size * 0.6 * s.get("text").chars().count() as f64,
        };
        let (step_x, step_y) = (mark_width + size * 3.0, half * 2.0 + size * 3.0);
        format!(
            r#"<pattern id="t" width="{step_x}" height="{step_y}" patternUnits="userSpaceOnUse" patternTransform="rotate(-30)">{}</pattern><rect width="100%" height="100%" fill="url(#t)"/>"#,
            mark(step_x / 2.0, step_y / 2.0, "middle")?
        )
    } else {
        let (x, anchor) = if position.ends_with("left") {
            (margin, "start")
        } else if position.ends_with("right") {
            (w - margin, "end")
        } else {
            (w / 2.0, "middle")
        };
        let y = if position.starts_with("top") {
            margin + half
        } else if position.starts_with("bottom") {
            h - margin - half
        } else {
            h / 2.0
        };
        mark(x, y, anchor)?
    };
    render(
        &format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{body}</svg>"#),
        width,
        height,
    )
}

/// Something drawn on a screenshot. Coordinates are pixels of the image.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub shape: Shape,
    pub points: Vec<[f64; 2]>,
    pub color: String,
    pub width: f64,
    pub text: String,
    pub shadow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    Arrow,
    Line,
    Rectangle,
    Ellipse,
    Text,
    Highlight,
    Step,
    Pen,
    Blur,
    Crop,
}

impl Annotation {
    /// Left, top, width and height.
    pub fn bounds(&self) -> [f64; 4] {
        let edge = |axis: usize, pick: fn(f64, f64) -> f64| {
            self.points.iter().map(|p| p[axis]).reduce(pick).unwrap_or(0.0)
        };
        let (x, y) = (edge(0, f64::min), edge(1, f64::min));
        [x, y, edge(0, f64::max) - x, edge(1, f64::max) - y]
    }

    /// `step` is the number shown by numbered steps.
    fn svg(&self, step: usize) -> String {
        let (Some([x1, y1]), Some([x2, y2])) = (self.points.first(), self.points.last()) else {
            return String::new();
        };
        let [x, y, w, h] = self.bounds();
        let (color, width) = (escape(&self.color), self.width);
        let stroke = format!(
            r#"fill="none" stroke="{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round""#
        );
        let body = match self.shape {
            Shape::Line => format!(r#"<path d="M{x1} {y1}L{x2} {y2}" {stroke}/>"#),
            Shape::Arrow => {
                let angle = (y2 - y1).atan2(x2 - x1);
                let head = (width * 4.0).min((x2 - x1).hypot(y2 - y1));
                let wing = |turn: f64| (x2 - head * (angle + turn).cos(), y2 - head * (angle + turn).sin());
                let ((ax, ay), (bx, by)) = (wing(0.45), wing(-0.45));
                let (nx, ny) = (x2 - head * 0.7 * angle.cos(), y2 - head * 0.7 * angle.sin());
                format!(
                    r#"<path d="M{x1} {y1}L{nx} {ny}" {stroke}/><path d="M{x2} {y2}L{ax} {ay}L{bx} {by}Z" fill="{color}" stroke="{color}" stroke-width="{}" stroke-linejoin="round"/>"#,
                    width * 0.4
                )
            }
            Shape::Rectangle => {
                format!(r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{width}" {stroke}/>"#)
            }
            Shape::Ellipse => {
                format!(
                    r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}" {stroke}/>"#,
                    x + w / 2.0,
                    y + h / 2.0,
                    w / 2.0,
                    h / 2.0
                )
            }
            Shape::Highlight => {
                format!(
                    r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{color}" fill-opacity=".38"/>"#
                )
            }
            Shape::Pen => format!(r#"<path d="{}" {stroke}/>"#, smooth(&self.points)),
            Shape::Text => {
                let size = width * 6.0;
                let lines: String = self
                    .text
                    .lines()
                    .enumerate()
                    .map(|(i, line)| {
                        format!(
                            r#"<tspan x="{x1}" y="{}">{}</tspan>"#,
                            y1 + size * (0.9 + i as f64 * 1.25),
                            escape(line)
                        )
                    })
                    .collect();
                format!(
                    r#"<text font-family="Ubuntu Sans, Segoe UI, Noto Sans, sans-serif" font-weight="600" font-size="{size}" fill="{color}">{lines}</text>"#
                )
            }
            Shape::Step => {
                let r = width * 4.0;
                format!(
                    r##"<circle cx="{x1}" cy="{y1}" r="{r}" fill="{color}"/><text x="{x1}" y="{}" text-anchor="middle" font-family="Ubuntu Sans, Segoe UI, Noto Sans, sans-serif" font-weight="700" font-size="{}" fill="#fff">{step}</text>"##,
                    y1 + r * 0.38,
                    r * 1.1
                )
            }
            // Both change the picture itself, in `annotate`.
            Shape::Blur | Shape::Crop => String::new(),
        };
        if self.shadow { format!(r#"<g filter="url(#shadow)">{body}</g>"#) } else { body }
    }
}

/// A curve that passes halfway between the points, which hides how far apart they are.
fn smooth(points: &[[f64; 2]]) -> String {
    let [[x, y], rest @ ..] = points else { return String::new() };
    let mut path = format!("M{x} {y}");
    for pair in rest.windows(2) {
        let ([x1, y1], [x2, y2]) = (pair[0], pair[1]);
        path += &format!("Q{x1} {y1} {} {}", (x1 + x2) / 2.0, (y1 + y2) / 2.0);
    }
    // A dot is a line to where it started.
    let [x, y] = rest.last().unwrap_or(&points[0]);
    path + &format!("L{x} {y}")
}

/// Draws `annotations` as a transparent picture that covers a `width` × `height` image.
pub fn annotations_svg(annotations: &[Annotation], width: u32, height: u32) -> String {
    let mut steps = 0;
    let body: String = annotations
        .iter()
        .map(|annotation| {
            steps += usize::from(annotation.shape == Shape::Step);
            annotation.svg(steps)
        })
        .collect();
    let blur = (width.max(height) as f64 / 400.0).max(1.0);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><filter id="shadow" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="{blur}" stdDeviation="{blur}" flood-color="#000" flood-opacity=".45"/></filter>{body}</svg>"##
    )
}

/// Applies `annotations` to the full-size image.
pub fn annotate(image: &DynamicImage, annotations: &[Annotation]) -> Result<DynamicImage> {
    let (width, height) = (image.width(), image.height());
    let mut pixels = image.to_rgba8();
    let share =
        |[x, y, w, h]: [f64; 4]| [x / width as f64, y / height as f64, w / width as f64, h / height as f64];
    for blur in annotations.iter().filter(|annotation| annotation.shape == Shape::Blur) {
        super::images::cover(&mut pixels, share(blur.bounds()), "blur", 80.0);
    }
    let drawing = render(&annotations_svg(annotations, width, height), width, height)?;
    image::imageops::overlay(&mut pixels, &drawing, 0, 0);
    let result = DynamicImage::from(pixels);
    Ok(match annotations.iter().rfind(|annotation| annotation.shape == Shape::Crop) {
        Some(crop) => {
            let [x, y, w, h] = crop.bounds().map(|side| side.max(0.0) as u32);
            result.crop_imm(x, y, w.max(1), h.max(1))
        }
        None => result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_shows_without_the_wanted_font() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><text y="30" font-family="Missing, sans-serif" font-size="30">Hi</text></svg>"#;
        assert!(render(svg, 80, 40).unwrap().pixels().any(|pixel| pixel.0[3] > 0));
    }

    #[test]
    fn framing_adds_padding_and_keeps_the_picture() {
        let shot = DynamicImage::from(RgbaImage::from_pixel(100, 50, image::Rgba([200, 10, 10, 255])));
        let framed = frame(&shot, &Background::Color("#00ff00".into()), Some(1.0), 10.0, 0.0, 0.0).unwrap();
        assert_eq!((framed.width(), framed.height()), (120, 120));
        assert_eq!(framed.get_pixel(2, 2).0, [0, 255, 0, 255]);
        assert_eq!(framed.get_pixel(60, 60).0, [200, 10, 10, 255]);
    }

    #[test]
    fn annotations_are_numbered_escaped_and_cropped() {
        let image = DynamicImage::from(RgbaImage::from_pixel(80, 60, image::Rgba([255; 4])));
        let mark = |shape, points: &[[f64; 2]]| Annotation {
            shape,
            points: points.to_vec(),
            color: "#ff0000".into(),
            width: 2.0,
            text: "<&>".into(),
            shadow: false,
        };
        let marks = [
            mark(Shape::Step, &[[10.0, 10.0]]),
            mark(Shape::Step, &[[30.0, 10.0]]),
            mark(Shape::Text, &[[5.0, 30.0]]),
            mark(Shape::Rectangle, &[[20.0, 20.0], [60.0, 50.0]]),
            mark(Shape::Crop, &[[20.0, 20.0], [60.0, 50.0]]),
        ];
        let svg = annotations_svg(&marks, 80, 60);
        assert!(svg.contains(">2</text>") && svg.contains("&lt;&amp;&gt;"));
        let result = annotate(&image, &marks).unwrap();
        assert_eq!((result.width(), result.height()), (40, 30));
        assert_eq!(result.to_rgba8().get_pixel(20, 0).0, [255, 0, 0, 255]);
    }
}
