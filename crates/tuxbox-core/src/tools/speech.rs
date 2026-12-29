//! Speech to text with whisper.cpp, and text to speech with eSpeak NG.

use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::{
    audio,
    media::{self, ffmpeg},
};
use crate::{
    engine::{ESPEAK, FFPLAY, SPEECH_MODEL, WHISPER},
    job::{Job, Output},
    tool::Field,
};

pub const LANGUAGE: Field = Field::choice(
    "language",
    "Spoken language",
    &[
        ("auto", "Detect"),
        ("en", "English"),
        ("pt", "Portuguese"),
        ("es", "Spanish"),
        ("fr", "French"),
        ("de", "German"),
        ("it", "Italian"),
        ("nl", "Dutch"),
        ("pl", "Polish"),
        ("ru", "Russian"),
        ("tr", "Turkish"),
        ("ar", "Arabic"),
        ("hi", "Hindi"),
        ("zh", "Chinese"),
        ("ja", "Japanese"),
        ("ko", "Korean"),
    ],
);

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// In milliseconds.
    pub start: u64,
    pub end: u64,
    pub text: String,
}

/// Turns the speech in an audio or video file into timed segments.
pub fn transcribe(job: &Job, file: &Path, language: &str) -> Result<Vec<Segment>> {
    let mut whisper = WHISPER.command()?;
    let model = SPEECH_MODEL.path()?;
    let work = tempfile::tempdir()?;
    let (wav, result) = (work.path().join("speech.wav"), work.path().join("result"));
    job.monitor.message("Preparing the sound");
    let mut command = ffmpeg()?;
    command.arg("-i").arg(file).args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"]).arg(&wav);
    media::run(job, file, 0.0, &mut command)?;
    job.monitor.message("Transcribing");
    whisper.arg("-m").arg(model).args(["-l", language, "-oj", "-of"]).arg(&result).arg("-f").arg(&wav);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2));
    job.monitor.exec(whisper.args(["-t", &threads.to_string()]))?;
    // whisper.cpp can cut a character in half at the end of a segment.
    let json = fs::read(result.with_extension("json")).context("The sound of this file can’t be read")?;
    let json = String::from_utf8_lossy(&json);
    Ok(segments(&serde_json::from_str(&json)?))
}

fn segments(json: &Value) -> Vec<Segment> {
    let list = json["transcription"].as_array().into_iter().flatten();
    list.filter_map(|item| {
        let text = item["text"].as_str()?.trim();
        let (start, end) = (item["offsets"]["from"].as_u64()?, item["offsets"]["to"].as_u64()?);
        (!text.is_empty()).then(|| Segment { start, end, text: text.to_owned() })
    })
    .collect()
}

pub fn to_srt(segments: &[Segment]) -> String {
    let time = |ms: u64| {
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    segments
        .iter()
        .enumerate()
        .map(|(i, segment)| {
            format!("{}\n{} --> {}\n{}\n\n", i + 1, time(segment.start), time(segment.end), segment.text)
        })
        .collect()
}

pub fn run_transcribe(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let segments = transcribe(job, file, s.get("language"))?;
        ensure!(!segments.is_empty(), "No speech found");
        let (text, extension) = match s.get("format") {
            "srt" => (to_srt(&segments), "srt"),
            "times" => {
                let line = |segment: &Segment| {
                    format!("[{}] {}", media::clock(segment.start as f64 / 1000.0), segment.text)
                };
                (segments.iter().map(line).collect::<Vec<_>>().join("\n"), "txt")
            }
            _ => (segments.iter().map(|segment| segment.text.as_str()).collect::<Vec<_>>().join(" "), "txt"),
        };
        let out = job.out.named_after(file, extension)?;
        fs::write(&out, &text)?;
        Ok(Output { files: vec![out], ..Output::text(text) })
    })
}

/// Voices as `(id, name)`, one per language.
pub fn voices() -> Vec<(String, String)> {
    let list = ESPEAK.command().ok().and_then(|mut command| command.arg("--voices").output().ok());
    let list = list.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
    let mut voices: Vec<_> = list
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace().skip(1);
            let (id, _, name) = (columns.next()?, columns.next(), columns.next()?);
            Some((id.to_owned(), name.replace('_', " ")))
        })
        .collect();
    voices.sort_by(|a, b| a.1.cmp(&b.1));
    voices.insert(0, ("auto".into(), "Same as this computer".into()));
    voices
}

pub fn run_speak(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let text = match job.files.first() {
        Some(file) => super::office::read_text(job, file)?,
        None => job.text.clone(),
    };
    ensure!(!text.trim().is_empty(), "Type or paste some text first");
    let voice = match s.get("voice") {
        "" | "auto" => {
            std::env::var("LANG").ok().and_then(|lang| Some(lang.split(['_', '.']).next()?.to_owned()))
        }
        voice => Some(voice.to_owned()),
    };
    let voice = voice.filter(|voice| voice.len() > 1 && voice != "C").unwrap_or("en".into());
    let work = tempfile::tempdir()?;
    let (script, wav) = (work.path().join("text.txt"), work.path().join("speech.wav"));
    fs::write(&script, text)?;
    let words_per_minute = (175.0 * s.number("speed")).round().to_string();
    let mut espeak: Command = ESPEAK.command()?;
    espeak.args(["-b", "1", "-v", &voice, "-s", &words_per_minute, "-p", s.get("pitch"), "-w"]).arg(&wav);
    job.monitor.message("Reading");
    job.monitor.exec(espeak.arg("-f").arg(&script))?;
    if s.is("format", "play") {
        job.monitor.exec(FFPLAY.command()?.args(["-nodisp", "-autoexit", "-loglevel", "error"]).arg(&wav))?;
        return Ok(Output::default());
    }
    let source = job.files.first().cloned().unwrap_or("Speech.txt".into());
    let out = job.out.named_after(&source, s.get("format"))?;
    let mut command = ffmpeg()?;
    command.arg("-i").arg(&wav);
    audio::encode(&mut command, s.get("format"), "192", 16.0);
    media::run(job, &source, 0.0, command.arg(&out))?;
    Ok(Output::files([out]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_subtitles() {
        let json = serde_json::json!({"transcription": [
            {"offsets": {"from": 0, "to": 1500}, "text": " Hello."},
            {"offsets": {"from": 1500, "to": 1600}, "text": " "},
            {"offsets": {"from": 3_661_042, "to": 3_662_000}, "text": "Bye"},
        ]});
        assert_eq!(
            to_srt(&segments(&json)),
            "1\n00:00:00,000 --> 00:00:01,500\nHello.\n\n2\n01:01:01,042 --> 01:01:02,000\nBye\n\n"
        );
    }
}
