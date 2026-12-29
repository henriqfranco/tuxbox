//! Reading, writing and comparing colors.

use image::{DynamicImage, imageops::FilterType};

use crate::tool::parse_color;

/// OKLab, where equal distances look equally different.
type Lab = [f64; 3];

fn linear(value: u8) -> f64 {
    let value = f64::from(value) / 255.0;
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

fn encoded(value: f64) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let value = if value <= 0.003_130_8 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 };
    (value * 255.0).round() as u8
}

fn to_lab([r, g, b]: [u8; 3]) -> Lab {
    let [r, g, b] = [r, g, b].map(linear);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_994_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

fn from_lab([l, a, b]: Lab) -> [u8; 3] {
    let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701_0 * short,
    ]
    .map(encoded)
}

/// Hue in degrees, saturation and lightness from 0 to 1.
fn hsl([r, g, b]: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = [r, g, b].map(|value| f64::from(value) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (light, range) = ((max + min) / 2.0, max - min);
    if range == 0.0 {
        return [0.0, 0.0, light];
    }
    let hue = if max == r {
        (g - b) / range
    } else if max == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    [(hue * 60.0).rem_euclid(360.0), range / (1.0 - (2.0 * light - 1.0).abs()), light]
}

fn from_hsl([hue, saturation, light]: [f64; 3]) -> [u8; 3] {
    let reach = saturation * light.min(1.0 - light);
    [0.0, 8.0, 4.0].map(|offset| {
        let k = (offset + hue / 30.0).rem_euclid(12.0);
        let value = light - reach * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (value * 255.0).round() as u8
    })
}

/// Reads hex colors and the CSS functions rgb, hsl and oklch.
pub fn parse(text: &str) -> Option<[u8; 4]> {
    let text = text.trim().to_lowercase();
    let Some((name, rest)) = text.split_once('(') else { return parse_color(&text) };
    let parts: Vec<&str> = rest
        .strip_suffix(')')?
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    // `whole` is what 100% stands for.
    let number = |index: usize, whole: f64| -> Option<f64> {
        let part = parts.get(index)?;
        let value = match part.strip_suffix('%') {
            Some(percent) => percent.parse::<f64>().ok()? / 100.0 * whole,
            None => part.trim_end_matches("deg").parse().ok()?,
        };
        value.is_finite().then_some(value)
    };
    let alpha = if parts.len() > 3 { number(3, 1.0)? } else { 1.0 };
    let [r, g, b] = match name {
        "rgb" | "rgba" => {
            [number(0, 255.0)?, number(1, 255.0)?, number(2, 255.0)?].map(|value| value.round() as u8)
        }
        "hsl" | "hsla" => from_hsl([number(0, 360.0)?, number(1, 1.0)?.min(1.0), number(2, 1.0)?.min(1.0)]),
        "oklch" => {
            let (chroma, hue) = (number(1, 0.4)?, number(2, 360.0)?.to_radians());
            from_lab([number(0, 1.0)?, chroma * hue.cos(), chroma * hue.sin()])
        }
        _ => return None,
    };
    Some([r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8])
}

pub fn hex([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 { format!("#{r:02X}{g:02X}{b:02X}") } else { format!("#{r:02X}{g:02X}{b:02X}{a:02X}") }
}

/// The color in every format, as `(name, value)`.
pub fn formats(color: [u8; 4]) -> Vec<(&'static str, String)> {
    let [r, g, b, a] = color;
    let trim = |text: String| text.trim_end_matches('0').trim_end_matches('.').to_owned();
    let alpha = trim(format!("{:.2}", f64::from(a) / 255.0));
    let (end, comma) = match a {
        255 => (String::new(), String::new()),
        _ => (format!(" / {alpha}"), format!(", {alpha}")),
    };
    let [hue, saturation, light] = hsl([r, g, b]);
    let (saturation, percent) = (saturation * 100.0, light * 100.0);
    let [l, x, y] = to_lab([r, g, b]);
    let chroma = x.hypot(y);
    // The hue of a grey is only noise.
    let angle = if chroma < 0.0005 { 0.0 } else { y.atan2(x).to_degrees().rem_euclid(360.0) };
    let unit = |value: u8| format!("{:.3}", f64::from(value) / 255.0);
    let opacity = if a == 255 { String::new() } else { format!(", opacity: {alpha}") };
    vec![
        ("HEX", hex(color)),
        ("RGB", format!("rgb({r} {g} {b}{end})")),
        ("HSL", format!("hsl({hue:.0} {saturation:.0}% {percent:.0}%{end})")),
        ("OKLCH", format!("oklch({:.1}% {chroma:.3} {angle:.1}{end})", l * 100.0)),
        ("Tailwind", format!("[{}]", hex(color).to_lowercase())),
        ("Qt", format!("QColor({r}, {g}, {b}{})", if a == 255 { String::new() } else { format!(", {a}") })),
        ("GTK", format!("rgb{}({r}, {g}, {b}{comma})", if a == 255 { "" } else { "a" })),
        ("SwiftUI", format!("Color(red: {}, green: {}, blue: {}{opacity})", unit(r), unit(g), unit(b))),
    ]
}

/// The WCAG 2 contrast ratio, from 1 to 21.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let light = |[r, g, b]: [u8; 3]| 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b) + 0.05;
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// The main colors of a picture, the most common first.
pub fn palette(image: &DynamicImage, count: usize) -> Vec<[u8; 3]> {
    let small = image.resize(96, 96, FilterType::Triangle).to_rgba8();
    let pixels: Vec<Lab> =
        small.pixels().filter(|pixel| pixel[3] > 127).map(|p| to_lab([p[0], p[1], p[2]])).collect();
    let distance = |a: &Lab, b: &Lab| a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
    let Some(first) = pixels.first() else { return Vec::new() };
    // Start with colors that are far apart, so that a small bright spot isn't lost in a large plain area.
    let mut centers = vec![*first];
    while centers.len() < count {
        let gap = |pixel: &Lab| centers.iter().map(|center| distance(pixel, center)).fold(f64::MAX, f64::min);
        let Some(farthest) = pixels.iter().max_by(|a, b| gap(a).total_cmp(&gap(b))) else { break };
        if gap(farthest) < 0.0004 {
            break;
        }
        centers.push(*farthest);
    }
    let mut sizes = vec![0; centers.len()];
    for _ in 0..12 {
        let mut sums = vec![([0.0; 3], 0usize); centers.len()];
        for pixel in &pixels {
            let nearest = (0..centers.len())
                .min_by(|a, b| distance(pixel, &centers[*a]).total_cmp(&distance(pixel, &centers[*b])))
                .unwrap_or(0);
            let (sum, count) = &mut sums[nearest];
            sum.iter_mut().zip(pixel).for_each(|(sum, value)| *sum += value);
            *count += 1;
        }
        for (index, (sum, count)) in sums.into_iter().enumerate().filter(|(_, (_, count))| *count > 0) {
            centers[index] = sum.map(|value| value / count as f64);
            sizes[index] = count;
        }
    }
    let mut order: Vec<_> = (0..centers.len()).collect();
    order.sort_by_key(|index| std::cmp::Reverse(sizes[*index]));
    order.into_iter().map(|index| from_lab(centers[index])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_css_format_reads_back() {
        for color in
            [[240, 160, 32, 255], [18, 52, 86, 255], [255, 255, 255, 255], [0, 0, 0, 255], [9, 200, 77, 128]]
        {
            for (name, text) in formats(color).into_iter().take(4) {
                let read = parse(&text).unwrap_or_else(|| panic!("{text}"));
                // HSL and OKLCH are rounded for people.
                let close = read.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 3);
                assert!(close, "{name} {text} became {read:?} instead of {color:?}");
            }
        }
        assert_eq!(parse("rgba(1, 2, 3, 0.5)"), Some([1, 2, 3, 128]));
        assert_eq!(parse("rgb(100% 0% 0%)"), Some([255, 0, 0, 255]));
        assert_eq!((parse("lab(1 2 3)"), parse("rgb(1)"), parse("blue")), (None, None, None));
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((contrast([0; 3], [255; 3]) - 21.0).abs() < 1e-9);
        assert!((contrast([0x76; 3], [255; 3]) - 4.54).abs() < 0.01);
    }

    #[test]
    fn finds_the_main_colors() {
        let mut picture = image::RgbImage::from_pixel(100, 100, image::Rgb([250, 250, 250]));
        (0..100).for_each(|x| (0..20).for_each(|y| picture.put_pixel(x, y, image::Rgb([200, 30, 30]))));
        let colors = palette(&picture.into(), 5);
        assert!(colors[0].iter().all(|value| value.abs_diff(250) < 4), "{colors:?}");
        assert!(colors.iter().any(|c| c[0].abs_diff(200) < 6 && c[1].abs_diff(30) < 10), "{colors:?}");
        assert!(palette(&DynamicImage::new_rgba8(4, 4), 5).is_empty());
    }
}
