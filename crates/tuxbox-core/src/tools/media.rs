//! FFmpeg helpers shared by the video and audio tools.

use std::{
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use crate::{
    engine::{FFMPEG, FFPROBE},
    job::{Job, Output, extension},
    tool::Field,
};

pub const VIDEO: &[&str] =
    &["mp4", "mov", "m4v", "mkv", "webm", "avi", "mpg", "mpeg", "ts", "mts", "wmv", "flv", "3gp", "ogv"];
pub const AUDIO: &[&str] = &["mp3", "m4a", "wav", "flac", "aiff", "aif", "ogg", "opus", "aac", "wma", "oga"];
pub const MEDIA: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mpg", "mpeg", "ts", "mts", "wmv", "flv", "3gp", "ogv", "mp3",
    "m4a", "wav", "flac", "aiff", "aif", "ogg", "opus", "aac", "wma", "oga",
];

pub const VIDEO_FORMAT: Field =
    Field::choice("format", "Format", &[("mp4", "MP4"), ("mov", "MOV"), ("webm", "WebM"), ("m4v", "M4V")]);

pub fn is_video(path: &Path) -> bool {
    VIDEO.contains(&extension(path).as_str())
}

/// What FFprobe says about a file.
pub struct Media {
    pub json: Value,
    pub duration: f64,
}

impl Media {
    pub fn stream(&self, kind: &str) -> Option<&Value> {
        self.json["streams"].as_array()?.iter().find(|stream| stream["codec_type"] == kind)
    }

    pub fn codec(&self, kind: &str) -> &str {
        self.stream(kind).and_then(|stream| stream["codec_name"].as_str()).unwrap_or("")
    }

    /// Width and height as shown, after any rotation stored in the file.
    pub fn size(&self) -> Option<(u32, u32)> {
        let video = self.stream("video")?;
        let (width, height) = (video["width"].as_u64()? as u32, video["height"].as_u64()? as u32);
        let rotation = video["side_data_list"]
            .as_array()
            .and_then(|list| list.iter().find_map(|data| number(&data["rotation"])))
            .unwrap_or(0.0);
        Some(if rotation.abs() % 180.0 == 90.0 { (height, width) } else { (width, height) })
    }

    pub fn frame_rate(&self) -> f64 {
        let rate = self.stream("video").and_then(|video| video["avg_frame_rate"].as_str()).unwrap_or("");
        rate.split_once('/')
            .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .unwrap_or(30.0)
    }
}

/// FFprobe writes some numbers as strings.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

pub fn probe(path: &Path) -> Result<Media> {
    let output = FFPROBE
        .command()?
        .args(["-v", "error", "-of", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()?;
    let json: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let duration = number(&json["format"]["duration"]).unwrap_or(0.0);
    json["streams"]
        .as_array()
        .filter(|streams| !streams.is_empty())
        .context("This isn’t a video or audio file")?;
    Ok(Media { json, duration })
}

pub fn ffmpeg() -> Result<Command> {
    let mut command = FFMPEG.command()?;
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    Ok(command)
}

/// Runs FFmpeg to the end. `seconds` is how much it will write, for the progress bar.
pub fn run(job: &Job, file: &Path, seconds: f64, command: &mut Command) -> Result<()> {
    // Only here, because others read pictures or sound from the same output.
    command.args(["-progress", "pipe:1"]);
    let child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let result = job.monitor.wait(child, |line| {
        if let Some(done) = line.strip_prefix("out_time_us=").and_then(|time| time.parse::<f64>().ok())
            && seconds > 0.0
        {
            job.file_progress(file, (done / 1e6 / seconds) as f32);
        }
    });
    result.map(drop).map_err(|error| {
        let text = error.to_string();
        let is_damaged = ["Invalid data found", "received no packets", "Error opening input"]
            .iter()
            .any(|reason| text.contains(reason));
        if is_damaged {
            anyhow!("This file is damaged, or in a format that can’t be read here")
        } else {
            error
        }
    })
}

/// Converts `file` into `extension` with the arguments added by `args`.
pub fn convert(
    job: &Job,
    file: &Path,
    extension: &str,
    seconds: f64,
    args: impl FnOnce(&mut Command),
) -> Result<Output> {
    let out = job.out.named_after(file, extension)?;
    let mut command = ffmpeg()?;
    command.arg("-i").arg(file);
    args(&mut command);
    run(job, file, seconds, command.arg(&out))?;
    Ok(Output::files([out]))
}

/// The start and length in seconds of a time range setting.
pub fn time_range(range: &str, duration: f64) -> Result<(f64, f64)> {
    let (start, end) = range.split_once('-').unwrap_or((range, ""));
    let parse = |text: &str, default: f64| match text.trim() {
        "" => Some(default),
        text => text.split(':').try_fold(0.0, |total, part| Some(total * 60.0 + part.parse::<f64>().ok()?)),
    };
    let (start, end) = parse(start, 0.0)
        .zip(parse(end, duration))
        .context("Write the time range like 5-12.5 or 1:20-2:05")?;
    let end = if duration > 0.0 { end.min(duration) } else { end };
    anyhow::ensure!(start >= 0.0 && end > start, "The end has to come after the start");
    Ok((start, end - start))
}

/// `1:02:03` or `2:03`.
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    match total / 3600 {
        0 => format!("{}:{:02}", total / 60, total % 60),
        hours => format!("{hours}:{:02}:{:02}", total / 60 % 60, total % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_time_ranges() {
        assert_eq!(time_range("", 10.0).unwrap(), (0.0, 10.0));
        assert_eq!(time_range("2.5-", 10.0).unwrap(), (2.5, 7.5));
        assert_eq!(time_range("1:20-2:05", 600.0).unwrap(), (80.0, 45.0));
        assert_eq!(time_range("5-99", 10.0).unwrap(), (5.0, 5.0));
        assert!(time_range("5-2", 10.0).is_err() && time_range("x", 10.0).is_err());
    }

    #[test]
    fn progress_stays_out_of_the_sound() {
        if ffmpeg().is_err() {
            return;
        }
        let silence = |more: &[&str]| {
            let mut command = ffmpeg().unwrap();
            command.args(["-f", "lavfi", "-i", "anullsrc=r=8000:cl=mono", "-t", "1"]).args(more);
            command
        };
        let folder = tempfile::tempdir().unwrap();
        let job = Job::for_test("convert-audio", &[], folder.path());
        assert_eq!(job.monitor.exec(&mut silence(&["-f", "s16le", "-"])).unwrap(), [0; 16000]);
        let out = folder.path().join("a.wav");
        run(&job, Path::new("a"), 1.0, silence(&[]).arg(&out)).unwrap();
        assert!(job.monitor.status().fraction.is_some() && out.exists());
    }
}
