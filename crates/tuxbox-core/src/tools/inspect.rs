//! Time, regular expressions and characters.

use anyhow::{Context, Result, anyhow, bail};
use fancy_regex::{Error as RegexError, RegexBuilder};
use jiff::{Timestamp, ZonedDateTime, civil, fmt::rfc2822, tz::TimeZone};

use super::counted;
use crate::job::{Job, Mark, Output, Row, Tone};

/// `(id, name)` of every zone, with this computer's first.
pub fn time_zones() -> Vec<(String, String)> {
    let system = TimeZone::system();
    let mine = system.iana_name().unwrap_or("UTC").to_owned();
    let mut zones = vec![(String::new(), format!("This computer ({mine})")), ("UTC".into(), "UTC".into())];
    let names = jiff::tz::db().available().map(|name| name.to_string());
    zones.extend(
        names
            .filter(|name| name.contains('/') && !name.starts_with("Etc/"))
            .map(|name| (name.clone(), name.replace('_', " "))),
    );
    zones
}

/// `3 days ago` or `in 2 hours`.
pub fn relative(time: Timestamp, now: Timestamp) -> String {
    let seconds = time.as_second() - now.as_second();
    let units = [
        ("year", 31_556_952),
        ("month", 2_629_746),
        ("day", 86_400),
        ("hour", 3600),
        ("minute", 60),
        ("second", 1),
    ];
    let Some((unit, length)) = units.into_iter().find(|(_, length)| seconds.abs() >= *length) else {
        return "right now".into();
    };
    let count = seconds.abs() / length;
    let plural = if count == 1 { "" } else { "s" };
    if seconds < 0 { format!("{count} {unit}{plural} ago") } else { format!("in {count} {unit}{plural}") }
}

/// Reads Unix times in any unit, and dates in the formats programs and people write.
fn parse_time(text: &str, zone: &TimeZone) -> Result<(Timestamp, &'static str)> {
    if text.eq_ignore_ascii_case("now") {
        return Ok((Timestamp::now(), "the current time"));
    }
    if let Ok(number) = text.parse::<i64>() {
        return Ok(match number.unsigned_abs() {
            0..100_000_000_000 => (Timestamp::from_second(number)?, "seconds"),
            100_000_000_000..100_000_000_000_000 => (Timestamp::from_millisecond(number)?, "milliseconds"),
            100_000_000_000_000..100_000_000_000_000_000 => {
                (Timestamp::from_microsecond(number)?, "microseconds")
            }
            _ => (Timestamp::from_nanosecond(number.into())?, "nanoseconds"),
        });
    }
    if let Ok(seconds) = text.parse::<f64>() {
        return Ok((Timestamp::from_microsecond((seconds * 1e6) as i64)?, "seconds"));
    }
    if let Ok(time) = text.parse::<Timestamp>() {
        return Ok((time, "a date with an offset"));
    }
    if let Ok(time) = text.parse::<ZonedDateTime>() {
        return Ok((time.timestamp(), "a date with a time zone"));
    }
    if let Ok(time) = rfc2822::parse(text) {
        return Ok((time.timestamp(), "an email or web date"));
    }
    let local = text.parse::<civil::DateTime>().or_else(|_| {
        ["%d/%m/%Y %H:%M:%S", "%d/%m/%Y %H:%M", "%Y-%m-%d %H:%M", "%b %d, %Y %H:%M", "%B %d, %Y %H:%M"]
            .iter()
            .find_map(|format| civil::DateTime::strptime(format, text).ok())
            .or_else(|| {
                ["%d/%m/%Y", "%b %d, %Y", "%B %d, %Y", "%d %B %Y"]
                    .iter()
                    .find_map(|format| civil::Date::strptime(format, text).ok())
                    .map(|date| date.to_datetime(civil::Time::midnight()))
            })
            .context("This isn’t a time TuxBox knows. Try 1767225600 or 2026-01-01 09:30")
    })?;
    Ok((zone.to_timestamp(local)?, "a local date"))
}

pub fn timestamp(job: &Job) -> Result<Output> {
    let text = job.text.trim();
    if text.is_empty() {
        return Ok(Output::default());
    }
    let zone = match job.settings.get("zone") {
        "" => TimeZone::system(),
        name => TimeZone::get(name).with_context(|| format!("There is no time zone called {name}"))?,
    };
    let (time, kind) = parse_time(text, &zone)?;
    let local = time.to_zoned_datetime(zone);
    let utc = time.to_zoned_datetime(TimeZone::UTC);
    let week = local.date().iso_week_date();
    Ok(Output::default()
        .row("Date", local.strftime("%A, %-d %B %Y, %H:%M:%S").to_string())
        .row("From now", relative(time, Timestamp::now()))
        .row("Seconds", time.as_second().to_string())
        .row("Milliseconds", time.as_millisecond().to_string())
        .row("ISO 8601", local.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string())
        .row("ISO 8601, UTC", time.to_string())
        .row("RFC 2822", rfc2822::to_string(&local)?)
        .row("HTTP", utc.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string())
        .row("Week", format!("{} of {}", week.week(), week.year()))
        .row("Day of the year", local.day_of_year().to_string())
        .note(format!("Read as {kind}.")))
}

const MOST_ROWS: usize = 500;

pub fn test_regex(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let pattern = s.get("pattern");
    if pattern.is_empty() {
        return Ok(Output::text(&job.text));
    }
    let slow = |error: RegexError| match error {
        RegexError::RuntimeError(_) => {
            anyhow!(
                "This pattern takes too long on this text. Look for repeats inside repeats, such as (a+)+"
            )
        }
        other => anyhow!("{other}"),
    };
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(s.on("i"))
        .multi_line(s.on("m"))
        .dot_matches_new_line(s.on("s"))
        .verbose_mode(s.on("x"))
        .build()
        .map_err(|error| anyhow!("{error}"))?;
    let names: Vec<_> = regex.capture_names().map(|name| name.map(str::to_owned)).collect();
    let mut output = Output::text(&job.text);
    let mut count = 0;
    for captures in regex.captures_iter(&job.text) {
        job.monitor.check()?;
        let captures = captures.map_err(slow)?;
        let whole = captures.get(0).context("a match has a group 0")?;
        count += 1;
        output.marks.push(Mark { range: whole.start()..whole.end(), tone: Tone::Good });
        if output.rows.len() < MOST_ROWS {
            output = output.row(format!("Match {count}"), whole.as_str());
            for (index, name) in names.iter().enumerate().skip(1) {
                if let Some(group) = captures.get(index) {
                    let label =
                        name.as_ref().map_or_else(|| format!("  Group {index}"), |name| format!("  {name}"));
                    output = output.row(label, group.as_str());
                }
            }
        }
    }
    let replacement = s.get("replace");
    if !replacement.is_empty() {
        let replaced = regex.try_replacen(&job.text, 0, replacement).map_err(slow)?;
        output
            .rows
            .insert(0, Row { label: "Replaced".into(), value: replaced.into_owned(), tone: Tone::Plain });
    }
    Ok(output.note(match count {
        0 => "No matches.".into(),
        1 => "1 match.".into(),
        count => format!("{count} matches."),
    }))
}

/// Characters that take no space or only change how others are shown.
fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
        || c.is_control() && !matches!(c, '\n' | '\r' | '\t')
}

/// Letters of other alphabets that look the same as a Latin letter.
fn looks_like(c: char) -> Option<char> {
    const SAME: &[(&str, &str)] =
        &[("АВЕЅІЈКМНОРСТХаеоѕіјрсух", "ABESIJKMHOPCTXaeosijpcyx"), ("ΑΒΕΖΗΙΚΜΝΟΡΤΥΧο", "ABEZHIKMNOPTYXo")];
    if let 'Ａ'..='Ｚ' | 'ａ'..='ｚ' | '０'..='９' = c {
        return char::from_u32(c as u32 - 0xfee0);
    }
    SAME.iter().find_map(|(from, to)| {
        from.chars().zip(to.chars()).find(|(other, _)| *other == c).map(|(_, latin)| latin)
    })
}

pub fn unicode(job: &Job) -> Result<Output> {
    let text = job.text.as_str();
    // Emoji use the joiner on purpose, so only report it elsewhere.
    let mut before = ' ';
    let hidden = |c: char, before: char| is_hidden(c) && !(c == '\u{200d}' && before as u32 > 0x2190);
    let has_latin = text.chars().any(|c| c.is_ascii_alphabetic());
    let mut output = Output::default();
    let (mut hidden_count, mut fake_count) = (0, 0);
    let mut clean = String::new();
    for c in text.chars() {
        let name =
            unicode_names2::name(c).map_or_else(|| "Control character".into(), |name| name.to_string());
        let mut buffer = [0; 4];
        let bytes = c
            .encode_utf8(&mut buffer)
            .bytes()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        let (mut tone, mut remark) = (Tone::Plain, String::new());
        if hidden(c, before) {
            hidden_count += 1;
            (tone, remark) = (Tone::Bad, ", hidden".into());
        } else {
            clean.push(c);
        }
        if let Some(latin) = looks_like(c).filter(|_| has_latin) {
            fake_count += 1;
            (tone, remark) = (Tone::Bad, format!(", looks like {latin}"));
        }
        if output.rows.len() < MOST_ROWS {
            let shown = if c.is_whitespace() || is_hidden(c) { String::new() } else { format!("{c}  ") };
            output = output.toned(
                format!("{shown}U+{:04X}", c as u32),
                format!("{name}, UTF-8 {bytes}{remark}"),
                tone,
            );
        }
        before = c;
    }
    if job.settings.on("clean") {
        output.text = Some(clean);
    }
    let characters = text.chars().count();
    let shown =
        if characters > MOST_ROWS { format!(" Showing the first {MOST_ROWS}.") } else { String::new() };
    Ok(output.note(match (hidden_count, fake_count) {
        (0, 0) => {
            format!("{}. None are hidden or look like another.{shown}", counted(characters, "character"))
        }
        _ => format!(
            "{characters} characters: {hidden_count} hidden, {fake_count} look like another letter.{shown}"
        ),
    }))
}

/// Used by tools that take a pattern of their own.
pub fn regex(pattern: &str, ignore_case: bool) -> Result<fancy_regex::Regex> {
    match RegexBuilder::new(pattern).case_insensitive(ignore_case).build() {
        Ok(regex) => Ok(regex),
        Err(error) => bail!("The pattern isn’t valid: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_times_in_any_unit_and_format() {
        let zone = TimeZone::get("America/Sao_Paulo").unwrap();
        for text in [
            "1767225600",
            "1767225600000",
            "1767225600000000",
            "1767225600000000000",
            "2026-01-01T00:00:00Z",
            "Thu, 01 Jan 2026 00:00:00 GMT",
            "2025-12-31 21:00",
            "31/12/2025 21:00",
            "2025-12-31T21:00[America/Sao_Paulo]",
        ] {
            assert_eq!(parse_time(text, &zone).unwrap().0.as_second(), 1_767_225_600, "{text}");
        }
        assert!(parse_time("soon", &zone).is_err());
    }

    #[test]
    fn says_how_far_away_a_time_is() {
        let now = Timestamp::from_second(1_000_000).unwrap();
        let at = |offset: i64| relative(Timestamp::from_second(1_000_000 + offset).unwrap(), now);
        assert_eq!([at(-90_000), at(7200), at(0)], ["1 day ago", "in 2 hours", "right now"]);
    }

    #[test]
    fn finds_hidden_and_look_alike_characters() {
        assert!(is_hidden('\u{200b}') && !is_hidden('a') && !is_hidden('\n'));
        assert_eq!((looks_like('а'), looks_like('a'), looks_like('Ｚ')), (Some('a'), None, Some('Z')));
    }
}
