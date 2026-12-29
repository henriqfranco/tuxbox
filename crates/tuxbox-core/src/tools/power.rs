//! Batteries, and staying awake.

use std::{
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use jiff::{ToSpan, ZonedDateTime, civil::Time};

pub use super::platform::power::Awake;
use super::platform::power::{batteries, is_plugged_in};
use crate::job::{Job, Output, Tone};

pub fn battery(_: &Job) -> Result<Output> {
    let result = batteries()?;
    Ok(if result.rows.is_empty() {
        result.note("This computer has no battery, and no connected accessory reports one.")
    } else {
        result
    })
}

impl Output {
    /// Adds how much of its original capacity a battery has, from 0 to 1.
    pub(super) fn health(self, part: f64) -> Self {
        let health = (part * 100.0).min(100.0);
        let (verdict, tone) = match health {
            80.0.. => ("good", Tone::Good),
            60.0..80.0 => ("worn, but fine", Tone::Plain),
            _ => ("worn out, think about a new battery", Tone::Bad),
        };
        self.toned("Health", format!("{health:.0}% of its original capacity, {verdict}"), tone)
    }
}

/// Seconds until the next time the clock shows `time`.
fn seconds_until(time: &str, now: &ZonedDateTime) -> Result<u64> {
    let time = Time::strptime("%H:%M", time.trim()).ok().context("Write the time as 18:30")?;
    let mut end = now.with().time(time).build()?;
    if end <= *now {
        end = end.checked_add(1.day())?;
    }
    Ok((end.timestamp().as_second() - now.timestamp().as_second()) as u64)
}

pub fn keep_awake(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let now = ZonedDateTime::now();
    let limit = match s.get("duration") {
        "0" => None,
        "time" => Some(seconds_until(s.get("until"), &now)?),
        minutes => Some(minutes.parse::<u64>()? * 60),
    };
    let plugged = || !s.on("plugged") || is_plugged_in();
    ensure!(plugged(), "This computer isn’t plugged in");
    let _awake = Awake::new(s.on("display"), "Keep Awake is on")?;
    job.monitor.message(match limit {
        None => "Awake until you stop it".into(),
        Some(seconds) => {
            format!("Awake until {}", now.checked_add((seconds as i64).seconds())?.strftime("%H:%M"))
        }
    });
    let start = Instant::now();
    while !job.monitor.is_cancelled() {
        if let Some(limit) = limit {
            job.monitor.progress(start.elapsed().as_secs_f32() / limit as f32);
            if start.elapsed().as_secs() >= limit {
                break;
            }
        }
        if !plugged() {
            return Ok(
                Output::default().note("Stopped, because the computer was unplugged. It can sleep again.")
            );
        }
        thread::sleep(Duration::from_millis(250));
    }
    Ok(Output::default().note("The computer can sleep again."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_next_time_of_day() {
        let now: ZonedDateTime = "2026-03-01T17:00[UTC]".parse().unwrap();
        assert_eq!(seconds_until("18:30", &now).unwrap(), 5400);
        assert_eq!(seconds_until("16:00", &now).unwrap(), 23 * 3600);
        assert!(seconds_until("25:00", &now).is_err());
    }
}
