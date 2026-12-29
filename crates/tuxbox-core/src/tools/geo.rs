//! Places on a map: coordinate formats, distances, search and map tiles.

use std::{
    f64::consts::PI,
    fs,
    sync::LazyLock,
    thread,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};
use fancy_regex::Regex;
use serde_json::Value;

use super::counted;
use crate::job::{Job, Monitor, Output, unused};

/// OpenStreetMap asks every app to identify itself. Set this to the app's name and home page before publishing.
const USER_AGENT: &str = "desktop-map-viewer/0.1";

/// Latitude and longitude in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

impl Place {
    pub fn new(latitude: f64, longitude: f64) -> Result<Self> {
        ensure!(latitude.abs() <= 90.0, "A latitude is between −90 and 90");
        ensure!(longitude.abs() <= 180.0, "A longitude is between −180 and 180");
        Ok(Self { latitude, longitude })
    }

    /// Position on the square world map, from 0 to 1.
    pub fn project(self) -> (f64, f64) {
        let sine = self.latitude.to_radians().sin().clamp(-0.9999, 0.9999);
        ((self.longitude + 180.0) / 360.0, 0.5 - ((1.0 + sine) / (1.0 - sine)).ln() / (4.0 * PI))
    }

    pub fn unproject(x: f64, y: f64) -> Self {
        let latitude = (PI * (1.0 - 2.0 * y)).sinh().atan().to_degrees();
        Self { latitude, longitude: (x.rem_euclid(1.0)) * 360.0 - 180.0 }
    }

    /// Meters along the surface of the earth.
    pub fn distance(self, other: Self) -> f64 {
        let (a, b) = (self.latitude.to_radians(), other.latitude.to_radians());
        let half = |from: f64, to: f64| ((to - from) / 2.0).sin().powi(2);
        let h =
            half(a, b) + a.cos() * b.cos() * half(self.longitude.to_radians(), other.longitude.to_radians());
        2.0 * 6_371_008.8 * h.sqrt().asin()
    }

    pub fn decimal(self) -> String {
        format!("{:.6}, {:.6}", self.latitude, self.longitude)
    }

    fn degrees(self, seconds: bool) -> String {
        let part = |value: f64, sides: [char; 2]| {
            let side = sides[usize::from(value < 0.0)];
            if seconds {
                // Round first, so 59.96 seconds becomes a full minute.
                let tenths = (value.abs() * 36_000.0).round() as u64;
                format!(
                    "{}°{:02}′{:04.1}″{side}",
                    tenths / 36_000,
                    tenths / 600 % 60,
                    (tenths % 600) as f64 / 10.0
                )
            } else {
                let tiny = (value.abs() * 600_000.0).round() as u64;
                format!("{}°{:07.4}′{side}", tiny / 600_000, (tiny % 600_000) as f64 / 10_000.0)
            }
        };
        format!("{} {}", part(self.latitude, ['N', 'S']), part(self.longitude, ['E', 'W']))
    }

    /// Zone, band letter, easting and northing. Not defined near the poles.
    fn utm(self) -> Option<(u32, char, f64, f64)> {
        let Self { latitude, longitude } = self;
        if !(-80.0..84.0).contains(&latitude) {
            return None;
        }
        let mut zone = ((longitude + 180.0) / 6.0).floor() as u32 % 60 + 1;
        // Norway and Svalbard have wider zones.
        if (56.0..64.0).contains(&latitude) && (3.0..12.0).contains(&longitude) {
            zone = 32;
        } else if latitude >= 72.0 && (0.0..42.0).contains(&longitude) {
            zone = [31, 33, 35, 37][((longitude + 3.0) / 12.0) as usize];
        }
        let band = "CDEFGHJKLMNPQRSTUVWXX".chars().nth(((latitude + 80.0) / 8.0) as usize)?;
        // Krüger's series on the WGS 84 ellipsoid, accurate to less than a millimeter.
        let (radius, flattening, scale) = (6_378_137.0, 1.0 / 298.257_223_563, 0.9996);
        let n: f64 = flattening / (2.0 - flattening);
        let meridian = radius / (1.0 + n) * (1.0 + n.powi(2) / 4.0 + n.powi(4) / 64.0);
        let alpha = [
            n / 2.0 - 2.0 * n.powi(2) / 3.0 + 5.0 * n.powi(3) / 16.0,
            13.0 * n.powi(2) / 48.0 - 3.0 * n.powi(3) / 5.0,
            61.0 * n.powi(3) / 240.0,
        ];
        let sine = latitude.to_radians().sin();
        let east = (longitude - (zone as f64 * 6.0 - 183.0)).to_radians();
        let root = 2.0 * n.sqrt() / (1.0 + n);
        let t = (sine.atanh() - root * (root * sine).atanh()).sinh();
        let (xi, eta) = (t.atan2(east.cos()), (east.sin() / (1.0 + t * t).sqrt()).atanh());
        let terms = || alpha.iter().zip(1..).map(|(a, j)| (a, 2.0 * j as f64));
        let x = eta + terms().map(|(a, j)| a * (j * xi).cos() * (j * eta).sinh()).sum::<f64>();
        let y = xi + terms().map(|(a, j)| a * (j * xi).sin() * (j * eta).cosh()).sum::<f64>();
        let south = if latitude < 0.0 { 10_000_000.0 } else { 0.0 };
        Some((zone, band, 500_000.0 + scale * meridian * x, south + scale * meridian * y))
    }

    fn mgrs(self) -> Option<String> {
        let (zone, band, x, y) = self.utm()?;
        let columns = ["ABCDEFGH", "JKLMNPQR", "STUVWXYZ"][(zone as usize - 1) % 3];
        let column = columns.chars().nth((x / 100_000.0) as usize - 1)?;
        let shift = if zone.is_multiple_of(2) { 5 } else { 0 };
        let row = "ABCDEFGHJKLMNPQRSTUV".chars().nth(((y / 100_000.0) as usize + shift) % 20)?;
        Some(format!(
            "{zone:02}{band} {column}{row} {:05.0} {:05.0}",
            (x % 100_000.0).floor(),
            (y % 100_000.0).floor()
        ))
    }

    fn plus_code(self) -> String {
        let steps =
            |value: f64, range: f64| ((value * 8000.0 + 1e-6) as u64).min((range * 8000.0) as u64 - 1);
        let (mut a, mut b) =
            (steps(self.latitude + 90.0, 180.0), steps((self.longitude + 180.0) % 360.0, 360.0));
        let mut code = Vec::new();
        for _ in 0..5 {
            code.push(PLUS_CODE[(b % 20) as usize]);
            code.push(PLUS_CODE[(a % 20) as usize]);
            (a, b) = (a / 20, b / 20);
        }
        code.insert(2, b'+');
        code.iter().rev().map(|byte| *byte as char).collect()
    }

    fn geohash(self) -> String {
        let (mut latitude, mut longitude) = ((-90.0, 90.0), (-180.0, 180.0));
        let mut half = |east: bool| {
            let (value, range) =
                if east { (self.longitude, &mut longitude) } else { (self.latitude, &mut latitude) };
            let middle = (range.0 + range.1) / 2.0;
            let upper = value >= middle;
            if upper {
                range.0 = middle
            } else {
                range.1 = middle
            }
            usize::from(upper)
        };
        (0..9)
            .map(|letter| (0..5).fold(0, |bits, bit| bits << 1 | half((letter * 5 + bit) % 2 == 0)))
            .map(|index| b"0123456789bcdefghjkmnpqrstuvwxyz"[index] as char)
            .collect()
    }

    /// The place in all eight formats, as `(name, value)`.
    pub fn formats(self) -> Vec<(&'static str, String)> {
        let utm = self.utm().map(|(zone, band, x, y)| format!("{zone}{band} {x:.0} {y:.0}"));
        let none = || "Not defined near the poles".to_owned();
        vec![
            ("Decimal", self.decimal()),
            ("Degrees, minutes, seconds", self.degrees(true)),
            ("Degrees, minutes", self.degrees(false)),
            ("UTM", utm.unwrap_or_else(none)),
            ("MGRS", self.mgrs().unwrap_or_else(none)),
            ("Plus Code", self.plus_code()),
            ("Geohash", self.geohash()),
            ("Link", format!("geo:{:.6},{:.6}", self.latitude, self.longitude)),
        ]
    }

    /// Reads decimal numbers, degrees, map links and full Plus Codes.
    pub fn parse(text: &str) -> Result<Self> {
        static LINKS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
            [
                r"!3d(-?[\d.]+)!4d(-?[\d.]+)",
                r"mlat=(-?[\d.]+)&mlon=(-?[\d.]+)",
                r"map=[\d.]+/(-?[\d.]+)/(-?[\d.]+)",
                r"(?:geo:|@|[?&](?:q|ll|query|center|destination|daddr|coordinate)=)(-?[\d.]+),\+?(-?[\d.]+)",
                r"^\s*([-+]?\d+(?:\.\d+)?)\s*[,;\s]\s*([-+]?\d+(?:\.\d+)?)\s*$",
            ]
            .map(|pattern| Regex::new(pattern).expect("valid"))
            .into()
        });
        let clean = text.trim().replace("%2C", ",").replace('−', "-");
        for pattern in LINKS.iter() {
            if let Ok(Some(found)) = pattern.captures(clean.as_str()) {
                return Self::new(found[1].parse()?, found[2].parse()?);
            }
        }
        let upper = clean.to_uppercase();
        if upper.len() == 11 && upper.as_bytes()[8] == b'+' {
            let digits: Option<Vec<_>> = upper
                .bytes()
                .filter(|b| *b != b'+')
                .map(|b| PLUS_CODE.iter().position(|c| *c == b))
                .collect();
            let digits = digits.context("This isn’t a valid Plus Code")?;
            let value = |skip: usize| {
                digits.iter().skip(skip).step_by(2).fold(0, |sum, digit| sum * 20 + digit) as f64
            };
            return Self::new((value(0) + 0.5) / 8000.0 - 90.0, (value(1) + 0.5) / 8000.0 - 180.0);
        }
        Self::parse_degrees(&upper).context("These aren’t coordinates TuxBox knows. Try 48.8584, 2.2945")
    }

    fn parse_degrees(text: &str) -> Option<Self> {
        let side_first = text.starts_with(['N', 'S', 'E', 'W']);
        let mut values = Vec::new();
        let mut numbers: Vec<f64> = Vec::new();
        let mut side = None;
        let finish = |numbers: &mut Vec<f64>, side: char| -> Option<(char, f64)> {
            let valid = (1..=3).contains(&numbers.len()) && numbers[1..].iter().all(|part| *part < 60.0);
            let value = numbers.drain(..).rev().fold(0.0, |sum, part| sum / 60.0 + part);
            valid.then_some((side, value))
        };
        let mut digits = String::new();
        for c in text.chars().chain([' ']) {
            if c.is_ascii_digit() || c == '.' {
                digits.push(c);
                continue;
            }
            if !digits.is_empty() {
                numbers.push(std::mem::take(&mut digits).parse().ok()?);
            }
            if matches!(c, 'N' | 'S' | 'E' | 'W') {
                if !side_first {
                    values.push(finish(&mut numbers, c)?);
                } else if let Some(before) = side.replace(c) {
                    values.push(finish(&mut numbers, before)?);
                }
            }
        }
        if let Some(side) = side {
            values.push(finish(&mut numbers, side)?);
        }
        let find = |plus: char, minus: char| {
            values
                .iter()
                .find(|(side, _)| *side == plus || *side == minus)
                .map(|(side, value)| if *side == minus { -value } else { *value })
        };
        (values.len() == 2).then(|| Self::new(find('N', 'S')?, find('E', 'W')?).ok())?
    }
}

const PLUS_CODE: &[u8; 20] = b"23456789CFGHJMPQRVWX";

/// Converts a line, and looks up what is missing: the address of coordinates, or the coordinates of an address.
fn look_up(line: &str, monitor: &Monitor) -> Result<(Place, String)> {
    // OpenStreetMap allows one search per second.
    monitor.check()?;
    thread::sleep(Duration::from_millis(1100));
    match Place::parse(line) {
        Ok(place) => Ok((place, address(place).unwrap_or_default())),
        Err(_) => {
            let (address, place) = search(line)?.into_iter().next().context("Not found")?;
            Ok((place, address))
        }
    }
}

pub fn run(job: &Job) -> Result<Output> {
    let text = match job.files.first() {
        Some(file) => fs::read_to_string(file).context("This file isn’t text")?,
        None => job.text.clone(),
    };
    let lines: Vec<_> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    ensure!(!lines.is_empty(), "Enter at least one place");
    let online = job.settings.on("addresses");
    let convert = |line: &str| {
        if online { look_up(line, &job.monitor) } else { Ok((Place::parse(line)?, String::new())) }
    };
    if let [line] = lines[..] {
        let (place, address) = convert(line)?;
        let output = Output::default();
        let output = if address.is_empty() { output } else { output.row("Address", address) };
        return Ok(place.formats().into_iter().fold(output, |output, (name, value)| output.row(name, value)));
    }
    let mut table = csv::Writer::from_writer(Vec::new());
    let names = Place { latitude: 0.0, longitude: 0.0 }.formats().into_iter().map(|(name, _)| name);
    table.write_record(["Input", "Address"].into_iter().chain(names))?;
    for (index, line) in lines.iter().enumerate() {
        job.monitor.check()?;
        job.monitor.progress(index as f32 / lines.len() as f32);
        let cells = match convert(line) {
            Ok((place, address)) => {
                [address].into_iter().chain(place.formats().into_iter().map(|(_, value)| value)).collect()
            }
            Err(error) => {
                let mut cells = vec![String::new(); 9];
                cells[0] = error.to_string();
                cells
            }
        };
        table.write_record([line.to_string()].into_iter().chain(cells))?;
    }
    let text = String::from_utf8(table.into_inner()?)?;
    let out = job.out.file("Coordinates.csv")?;
    fs::write(&out, &text)?;
    Ok(Output { text: Some(text), ..Output::files([out]) }.note(counted(lines.len(), "place")))
}

fn get(url: &str) -> Result<ureq::Body> {
    // One agent for everything, so that map tiles share a connection.
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
        let config = ureq::Agent::config_builder().user_agent(USER_AGENT);
        config.timeout_global(Some(Duration::from_secs(20))).build().into()
    });
    Ok(AGENT.get(url).call().context("The map needs an internet connection")?.into_body())
}

/// Finds places by name with OpenStreetMap.
pub fn search(name: &str) -> Result<Vec<(String, Place)>> {
    let mut url = url::Url::parse("https://nominatim.openstreetmap.org/search?format=jsonv2&limit=6")?;
    url.query_pairs_mut().append_pair("q", name);
    let found: Vec<Value> = serde_json::from_str(&get(url.as_str())?.read_to_string()?)?;
    let place = |item: &Value| {
        let number = |key: &str| item[key].as_str()?.parse::<f64>().ok();
        Some((item["display_name"].as_str()?.to_owned(), Place::new(number("lat")?, number("lon")?).ok()?))
    };
    Ok(found.iter().filter_map(place).collect())
}

/// The address at a place, from OpenStreetMap.
pub fn address(place: Place) -> Result<String> {
    let Place { latitude, longitude } = place;
    let url = format!(
        "https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={latitude:.6}&lon={longitude:.6}"
    );
    let found: Value = serde_json::from_str(&get(&url)?.read_to_string()?)?;
    Ok(found["display_name"].as_str().context("There is no address here")?.to_owned())
}

/// A 256-pixel PNG map tile, kept for 30 days.
pub fn tile(zoom: u32, x: u32, y: u32) -> Result<Vec<u8>> {
    let cache =
        dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join(format!("tuxbox/tiles/{zoom}/{x}/{y}.png"));
    let is_fresh = |time: SystemTime| time.elapsed().is_ok_and(|age| age < Duration::from_secs(30 * 86_400));
    if cache.metadata().and_then(|meta| meta.modified()).is_ok_and(is_fresh) {
        return Ok(fs::read(cache)?);
    }
    let bytes = get(&format!("https://tile.openstreetmap.org/{zoom}/{x}/{y}.png"))?.read_to_vec()?;
    if let Some(folder) = cache.parent() {
        fs::create_dir_all(folder)?;
        // Written under another name first, because several tiles load at once.
        let partial = unused(&cache.with_extension("part"));
        fs::write(&partial, &bytes)?;
        fs::rename(partial, cache)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOWER: Place = Place { latitude: 48.8584, longitude: 2.2945 };

    #[test]
    fn writes_every_format() {
        let formats: Vec<_> = TOWER.formats().into_iter().map(|(_, value)| value).collect();
        assert_eq!(formats[1], "48°51′30.2″N 2°17′40.2″E");
        assert_eq!(formats[2], "48°51.5040′N 2°17.6700′E");
        assert!(formats[3].starts_with("31U 4482") && formats[3].contains(" 54119"), "{}", formats[3]);
        assert!(formats[4].starts_with("31U DQ 482"), "{}", formats[4]);
        assert_eq!(formats[5], "8FW4V75V+9R");
        assert!(formats[6].starts_with("u09tunq"), "{}", formats[6]);
        assert_eq!(Place::new(-33.8568, 151.2153).unwrap().mgrs().unwrap()[..6].to_owned(), "56H LH");
    }

    #[test]
    fn reads_what_people_paste() {
        for text in [
            "48.8584, 2.2945",
            "48.8584 2.2945",
            "geo:48.8584,2.2945",
            "48°51′30.24″N 2°17′40.2″E",
            "N 48 51 30.24, E 2 17 40.2",
            "48° 51.504' N, 2° 17.67' E",
            "https://www.google.com/maps/@48.8584,2.2945,17z",
            "8fw4v75v+9r",
            "https://www.openstreetmap.org/#map=18/48.8584/2.2945",
            "https://maps.google.com/?q=48.8584%2C2.2945",
        ] {
            let place = Place::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(place.distance(TOWER) < 15.0, "{text}: {place:?}");
        }
        for text in ["", "Paris", "91, 0", "10, 200", "48°70′N 2°E", "1 2 3"] {
            assert!(Place::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn maps_and_measures() {
        let (x, y) = TOWER.project();
        assert!(Place::unproject(x, y).distance(TOWER) < 0.01);
        let london = Place::new(51.5007, -0.1246).unwrap();
        assert!((london.distance(TOWER) - 340_500.0).abs() < 1000.0);
    }
}
