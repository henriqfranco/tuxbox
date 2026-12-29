//! Audio tools, built on FFmpeg.

use std::process::Command;

use anyhow::{Context, Result, bail};

use super::media::{self, AUDIO, MEDIA, VIDEO, convert, ffmpeg, is_video, number, probe, time_range};
use crate::{
    job::{Job, Output, extension},
    tool::{Category, Control, Field, Tool},
};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Audio, id, name, summary)
}

const BITRATE: Field = Field::choice(
    "bitrate",
    "Bitrate",
    &[("128", "128 kbps"), ("192", "192 kbps"), ("256", "256 kbps"), ("320", "320 kbps")],
)
.starting_with("192")
.when("format", &["mp3", "m4a"]);

pub const TOOLS: &[Tool] = &[
    tool("clean-up-audio", "Clean Up Audio", "Take hiss, hum and background noise out of speech.")
        .files(MEDIA)
        .fields(&[
            Field::choice(
                "strength",
                "Noise reduction",
                &[("light", "Light"), ("medium", "Medium"), ("strong", "Strong")],
            )
            .starting_with("medium"),
            Field::toggle("voice", "Filter out low and high noise", true),
            Field::toggle("loudness", "Even out loudness (−16 LUFS)", true),
            Field::toggle("silence", "Remove silences (audio files only)", false),
        ])
        .job("Clean Up", clean_up),
    tool("record-audio", "Record Audio", "Make a voice recording, and get it as text if you like.").fields(
        &[
            Field::choice("format", "Format", &[("m4a", "M4A"), ("wav", "WAV")]),
            Field::choice("channels", "Channels", &[("mono", "Mono"), ("stereo", "Stereo")]),
        ],
    ),
    tool("trim-audio", "Trim Audio", "Keep the piece you want and drop the rest.")
        .one_file(AUDIO)
        .fields(&[
            Field::new("range", "Keep", Control::TimeRange),
            Field::number("fade_in", "Fade in", (0.0, 10.0, 0.5), 0.0, "s"),
            Field::number("fade_out", "Fade out", (0.0, 10.0, 0.5), 0.0, "s"),
        ])
        .job("Trim", trim),
    tool("extract-audio", "Extract Audio", "Get the sound of a video as its own file.")
        .files(VIDEO)
        .fields(&[
            Field::choice(
                "format",
                "Format",
                &[("m4a", "M4A"), ("mp3", "MP3"), ("wav", "WAV"), ("flac", "FLAC")],
            ),
            BITRATE,
        ])
        .job("Extract", extract),
    tool("convert-audio", "Convert Audio", "Convert between MP3, M4A, WAV, FLAC and AIFF.")
        .files(MEDIA)
        .fields(&[
            Field::choice(
                "format",
                "Format",
                &[("mp3", "MP3"), ("m4a", "M4A"), ("wav", "WAV"), ("flac", "FLAC"), ("aiff", "AIFF")],
            ),
            BITRATE,
            Field::choice(
                "rate",
                "Sample rate",
                &[("original", "Original"), ("44100", "44.1 kHz"), ("48000", "48 kHz"), ("96000", "96 kHz")],
            ),
        ])
        .job("Convert", convert_audio),
];

/// Encodes to `format`. Uncompressed formats keep 24-bit sources at 24 bits.
pub fn encode(command: &mut Command, format: &str, bitrate: &str, bits: f64) {
    let codec = match format {
        "mp3" => "libmp3lame",
        "m4a" => "aac",
        "flac" => "flac",
        "wav" if bits > 16.0 => "pcm_s24le",
        "aiff" if bits > 16.0 => "pcm_s24be",
        "aiff" => "pcm_s16be",
        _ => "pcm_s16le",
    };
    command.args(["-vn", "-c:a", codec]);
    if matches!(format, "mp3" | "m4a") {
        command.args(["-b:a", &format!("{bitrate}k")]);
    }
}

fn clean_up(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let reduction = match s.get("strength") {
        "light" => 10,
        "strong" => 30,
        _ => 20,
    };
    job.each(|file| {
        let mut filters = vec![];
        if s.on("voice") {
            filters.push("highpass=f=80,lowpass=f=12000".to_owned());
        }
        filters.push(format!("afftdn=nr={reduction}:nf=-40:tn=1"));
        if s.on("silence") && !is_video(file) {
            filters.push("silenceremove=stop_periods=-1:stop_duration=0.8:stop_threshold=-45dB".into());
        }
        if s.on("loudness") {
            filters.push("loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000".into());
        }
        let info = probe(file)?;
        info.stream("audio").context("There is no sound in this file")?;
        convert(job, file, &extension(file), info.duration, |command| {
            command.args(["-af", &filters.join(",")]);
            if is_video(file) {
                command.args(["-c:v", "copy"]);
            }
        })
    })
}

fn trim(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let file = &job.files[0];
    let (start, length) = time_range(s.get("range"), probe(file)?.duration)?;
    let (fade_in, fade_out) = (s.number("fade_in"), s.number("fade_out"));
    let mut filters = vec![];
    if fade_in > 0.0 {
        filters.push(format!("afade=t=in:d={fade_in}"));
    }
    if fade_out > 0.0 {
        filters.push(format!("afade=t=out:st={}:d={fade_out}", (length - fade_out).max(0.0)));
    }
    let out = job.out.named_after(file, &extension(file))?;
    let mut command = ffmpeg()?;
    command.args(["-ss", &start.to_string()]).arg("-i").arg(file).args(["-t", &length.to_string()]);
    if !filters.is_empty() {
        command.args(["-af", &filters.join(",")]);
    }
    media::run(job, file, length, command.arg(&out))?;
    Ok(Output::files([out]))
}

fn extract(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let format = s.get("format");
    job.each(|file| {
        let info = probe(file)?;
        let codec = info.codec("audio");
        if codec.is_empty() {
            bail!("There is no sound in this video");
        }
        convert(job, file, format, info.duration, |command| {
            if matches!((format, codec), ("m4a", "aac") | ("mp3", "mp3")) {
                command.args(["-vn", "-c:a", "copy"]);
            } else {
                encode(command, format, s.get("bitrate"), 16.0);
            }
        })
    })
}

fn convert_audio(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let info = probe(file)?;
        let audio = info.stream("audio").context("There is no sound in this file")?;
        let bits =
            number(&audio["bits_per_raw_sample"]).or(number(&audio["bits_per_sample"])).unwrap_or(16.0);
        convert(job, file, s.get("format"), info.duration, |command| {
            encode(command, s.get("format"), s.get("bitrate"), bits);
            if !s.is("rate", "original") {
                command.args(["-ar", s.get("rate")]);
            }
        })
    })
}
