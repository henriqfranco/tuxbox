//! Video tools, built on FFmpeg and yt-dlp.

use std::{
    env, fs, iter,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Error, Result, bail, ensure};
use jiff::{ToSpan, ZonedDateTime, civil::Date};

use super::{
    images,
    media::{self, MEDIA, VIDEO, VIDEO_FORMAT, clock, convert, ffmpeg, number, probe, time_range},
    speech, text,
};
use crate::{
    engine::{DENO, FFMPEG, Outdated, Requirement, YT_DLP},
    job::{Cancelled, Job, Output, extension},
    tool::{Category, Control, Field, Settings, Tool},
};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Video, id, name, summary)
}

const CODEC: Field = Field::choice("codec", "Codec", &[("h264", "H.264"), ("hevc", "HEVC")])
    .when("format", &["mp4", "mov", "m4v"]);
const QUALITY: Field =
    Field::choice("quality", "Quality", &[("small", "Small"), ("balanced", "Balanced"), ("high", "High")])
        .starting_with("balanced");

pub const TOOLS: &[Tool] = &[
    tool("download-video", "Download Video", "Download from YouTube, X, TikTok and many other sites.")
        .text("Paste one or more links, one per line")
        .fields(&[
            Field::choice(
                "quality",
                "Quality",
                &[
                    ("best", "Best"),
                    ("1080", "1080p"),
                    ("720", "720p"),
                    ("m4a", "Audio only (M4A)"),
                    ("mp3", "Audio only (MP3)"),
                ],
            ),
            Field::toggle("h264", "Prefer H.264, which plays everywhere", true)
                .when("quality", &["best", "1080", "720"]),
            Field::text("language", "Audio language", "Original, or a code like pt"),
        ])
        .job("Download", download),
    tool(
        "burn-in-subtitles",
        "Burn In Subtitles",
        "Write captions into the picture, from an SRT file or from speech.",
    )
    .one_file(VIDEO)
    .fields(&[
        Field::choice("source", "Captions", &[("file", "Subtitle file"), ("speech", "Transcribe")]),
        Field::new("subtitles", "Subtitle file", Control::File(&["srt", "vtt"])).when("source", &["file"]),
        speech::LANGUAGE.when("source", &["speech"]),
        Field::number("size", "Text size", (10.0, 40.0, 1.0), 18.0, ""),
        Field::choice("position", "Position", &[("bottom", "Bottom"), ("top", "Top")]),
        Field::choice("look", "Look", &[("shadow", "Shadow"), ("box", "Black box")]),
    ])
    .job("Burn In", burn_subtitles),
    tool(
        "change-video-speed",
        "Change Speed",
        "Play a video at another speed, with voices at their normal pitch.",
    )
    .files(VIDEO)
    .fields(&[
        Field::number("speed", "Speed", (0.25, 4.0, 0.05), 1.5, "×"),
        Field::choice(
            "audio",
            "Sound",
            &[("natural", "Natural pitch"), ("shift", "Shift pitch"), ("mute", "Mute")],
        ),
        VIDEO_FORMAT,
    ])
    .job("Change Speed", change_speed),
    tool("extract-frames", "Extract Frames", "Get single pictures out of a video.")
        .files(VIDEO)
        .fields(&[
            Field::choice(
                "mode",
                "Take",
                &[("every", "Every few seconds"), ("even", "Evenly spaced"), ("single", "One frame")],
            ),
            Field::number("seconds", "Seconds between frames", (0.1, 600.0, 0.1), 5.0, "s")
                .when("mode", &["every"]),
            Field::number("count", "Number of frames", (1.0, 1000.0, 1.0), 10.0, "").when("mode", &["even"]),
            Field::number("time", "Time of the frame", (0.0, 86400.0, 0.1), 0.0, "s")
                .when("mode", &["single"]),
            Field::choice("format", "Format", &[("png", "PNG"), ("jpg", "JPEG"), ("heic", "HEIC")]),
            Field::choice("size", "Size", &[("original", "Original"), ("1080", "1080p"), ("720", "720p")]),
        ])
        .job("Extract Frames", extract_frames),
    tool("record-screen", "Record Screen", "Film a display, a window or part of the screen, with sound.")
        .fields(&[
            Field::choice(
                "what",
                "Record",
                &[("display", "Display"), ("window", "Window"), ("area", "Area")],
            ),
            Field::toggle("system", "System sound", true),
            Field::toggle("microphone", "Microphone", false),
            Field::toggle("pointer", "Show the pointer", true),
            Field::choice(
                "size",
                "Resolution",
                &[("native", "Native"), ("1440", "1440p"), ("1080", "1080p"), ("720", "720p")],
            ),
            Field::choice("fps", "Frames per second", &[("30", "30"), ("60", "60")]),
            Field::choice("format", "Format", &[("mp4", "MP4"), ("mkv", "MKV"), ("mov", "MOV")]),
        ]),
    tool(
        "compress-video",
        "Compress Video",
        "Make videos take much less space with little visible difference.",
    )
    .files(VIDEO)
    .fields(&[
        QUALITY,
        Field::choice("codec", "Codec", &[("h264", "H.264"), ("hevc", "HEVC")]),
        Field::choice(
            "max",
            "Maximum size",
            &[("original", "Original"), ("1080", "1080p"), ("720", "720p"), ("480", "480p")],
        ),
        Field::toggle("mute", "Remove the sound", false),
        Field::toggle("hardware", "Use the graphics card", false),
    ])
    .job("Compress", compress),
    tool("convert-video", "Convert Video", "Convert between MP4, MOV, WebM and M4V.")
        .files(VIDEO)
        .fields(&[VIDEO_FORMAT, CODEC, QUALITY, Field::toggle("copy", "Only re-encode if it’s needed", true)])
        .job("Convert", convert_video),
    tool("resize-video", "Resize Video", "Give videos a new width and height.")
        .files(VIDEO)
        .fields(&[
            Field::choice(
                "size",
                "Size",
                &[
                    ("3840x2160", "4K"),
                    ("1920x1080", "1080p"),
                    ("1280x720", "720p"),
                    ("854x480", "480p"),
                    ("1080x1080", "Square"),
                    ("1080x1920", "Vertical"),
                    ("custom", "Custom"),
                ],
            )
            .starting_with("1920x1080"),
            Field::number("width", "Width", (16.0, 7680.0, 2.0), 1920.0, "px").when("size", &["custom"]),
            Field::number("height", "Height", (16.0, 7680.0, 2.0), 1080.0, "px").when("size", &["custom"]),
            Field::choice(
                "fit",
                "If the shape differs",
                &[
                    ("fit", "Fit within"),
                    ("pad", "Add black bars"),
                    ("crop", "Crop to fill"),
                    ("stretch", "Stretch"),
                ],
            ),
            VIDEO_FORMAT,
        ])
        .job("Resize", resize),
    tool("crop-video", "Crop & Rotate Video", "Cut off the edges of a video, turn it or mirror it.")
        .one_file(VIDEO)
        .fields(&[
            Field::new("region", "Crop", Control::Region),
            Field::choice(
                "rotate",
                "Rotate",
                &[("0", "None"), ("90", "Right"), ("270", "Left"), ("180", "180°")],
            ),
            Field::toggle("flip_h", "Flip horizontally", false),
            Field::toggle("flip_v", "Flip vertically", false),
            VIDEO_FORMAT,
        ])
        .job("Export", crop),
    tool("media-info", "Media Info", "Look inside a file: codec, resolution, bitrate, tags and more.")
        .files(MEDIA)
        .fields(&[Field::choice("format", "Report", &[("text", "Readable"), ("json", "JSON")])])
        .job("Inspect", media_info)
        .live(),
    tool("trim-video", "Trim Video", "Keep one part of a video, in its original quality.")
        .one_file(VIDEO)
        .fields(&[
            Field::new("range", "Keep", Control::TimeRange),
            Field::toggle("exact", "Cut at the exact frame (re-encodes)", false),
        ])
        .job("Trim", trim),
    tool("merge-videos", "Merge Videos", "Play clips one after another in a single file.")
        .several(VIDEO)
        .fields(&[Field::choice(
            "size",
            "Resolution",
            &[
                ("first", "Match first clip"),
                ("3840x2160", "4K"),
                ("1920x1080", "1080p"),
                ("1280x720", "720p"),
            ],
        )])
        .job("Merge", merge),
    tool("mute-video", "Mute Video", "Take the sound out and leave the picture untouched.")
        .files(VIDEO)
        .job("Mute", mute),
    tool("replace-audio", "Replace Audio", "Give a video other sound, or mix something in with its own.")
        .one_file(VIDEO)
        .fields(&[
            Field::new("track", "New sound", Control::File(MEDIA)),
            Field::choice("length", "If it’s shorter", &[("loop", "Loop it"), ("once", "Play once")]),
            Field::number("original", "Original sound", (0.0, 100.0, 5.0), 0.0, "%"),
        ])
        .job("Replace Audio", replace_audio),
    tool("video-to-gif", "Video to GIF", "Make smooth GIFs with good colors from a clip.")
        .files(VIDEO)
        .fields(&[
            Field::choice("fps", "Frames per second", &[("10", "10"), ("15", "15"), ("24", "24")])
                .starting_with("15"),
            Field::choice(
                "width",
                "Width",
                &[("320", "320"), ("480", "480"), ("640", "640"), ("0", "Original")],
            )
            .starting_with("480"),
            Field::toggle("loop", "Loop forever", true),
            Field::toggle("part", "Only a part", false),
            Field::number("start", "Start", (0.0, 86400.0, 0.1), 0.0, "s").when("part", &["true"]),
            Field::number("duration", "Duration", (0.1, 600.0, 0.1), 5.0, "s").when("part", &["true"]),
        ])
        .job("Convert", to_gif),
];

/// Picks the encoder for a container. `quality` is one of the values of [`QUALITY`].
fn encode(command: &mut Command, format: &str, codec: &str, quality: &str) {
    let level = |high, balanced, small| match quality {
        "high" => high,
        "small" => small,
        _ => balanced,
    };
    match (format, codec) {
        ("webm", _) => {
            command.args(["-c:v", "libvpx-vp9", "-b:v", "0", "-row-mt", "1", "-cpu-used", "4", "-crf"]);
            command.args([level("28", "33", "40"), "-c:a", "libopus"]);
        }
        (_, "hevc") => {
            command.args(["-c:v", "libx265", "-tag:v", "hvc1", "-x265-params", "log-level=error", "-crf"]);
            command.args([level("22", "26", "31"), "-c:a", "aac", "-b:a", "160k"]);
        }
        _ => {
            command.args(["-c:v", "libx264", "-crf", level("19", "23", "28"), "-c:a", "aac", "-b:a", "160k"]);
        }
    }
    command.args(["-pix_fmt", "yuv420p"]);
    if format != "webm" {
        command.args(["-movflags", "+faststart"]);
    }
}

/// Scales so that the shorter side is at most `limit`, which is what "1080p" means for any shape.
fn limit_filter(limit: &str) -> String {
    match limit {
        "original" => "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        _ => format!(
            "scale='if(gt(iw,ih),-2,trunc(min(iw,{limit})/2)*2)':'if(gt(iw,ih),trunc(min(ih,{limit})/2)*2,-2)'"
        ),
    }
}

fn download(job: &Job) -> Result<Output> {
    let links: Vec<_> = job.text.split_whitespace().collect();
    ensure!(!links.is_empty(), "Paste a link first");
    if let Some(link) =
        links.iter().find(|link| !link.starts_with("https://") && !link.starts_with("http://"))
    {
        bail!("{link} is not a web link");
    }
    let s = &job.settings;
    let language = match s.get("language").trim() {
        "" => String::new(),
        code => format!(
            "[language^={}]",
            code.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>()
        ),
    };
    let mut command = YT_DLP.command()?;
    command.args([
        "--newline",
        "--no-warnings",
        "--no-playlist",
        "--no-overwrites",
        "-o",
        "%(title).150B [%(id)s].%(ext)s",
        "-P",
    ]);
    // Unfinished parts stay apart from the videos, and all of it goes away at the end.
    let work = tempfile::Builder::new().prefix(".downloading-").tempdir_in(job.out.path()?)?;
    command.arg(work.path()).args(["-P", "temp:parts"]);
    // yt-dlp unpacks itself, and leaves that behind when it is cancelled.
    let unpacked = tempfile::tempdir()?;
    command.env(if cfg!(windows) { "TMP" } else { "TMPDIR" }, unpacked.path());
    // yt-dlp looks for Deno on the PATH, where the one from TuxBox isn't.
    if let Some(folder) = DENO.path().ok().as_deref().and_then(Path::parent) {
        let path = env::var_os("PATH").unwrap_or_default();
        command.env("PATH", env::join_paths(iter::once(folder.into()).chain(env::split_paths(&path)))?);
    }
    match s.get("quality") {
        format @ ("m4a" | "mp3") => {
            command.args(["-x", "--audio-format", format, "-f", &format!("ba{language}/ba/b")]);
        }
        quality => {
            let height = if quality == "best" { String::new() } else { format!("[height<={quality}]") };
            command.args(["-f", &format!("bv*{height}+ba{language}/bv*{height}+ba/b{height}/b")]);
            if s.on("h264") {
                command.args(["-S", "vcodec:h264,res,acodec:m4a", "--merge-output-format", "mp4"]);
            }
        }
    }
    let child = command
        .arg("--")
        .args(&links)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = job.monitor.wait(child, |line| {
        if let Some(name) = line.strip_prefix("[download] Destination: ") {
            job.monitor.message(Path::new(name).file_name().unwrap_or_default().to_string_lossy());
        } else if let Some(percent) =
            line.strip_prefix("[download]").and_then(|rest| rest.trim().split_once('%'))
        {
            job.monitor.progress(percent.0.parse().unwrap_or(0.0) / 100.0);
        }
    });
    let mut files = Vec::new();
    for entry in fs::read_dir(work.path())?.flatten().filter(|entry| entry.path().is_file()) {
        let file = job.out.file(entry.file_name())?;
        fs::rename(entry.path(), &file)?;
        files.push(file);
    }
    job.out.keep(&files);
    match result.map_err(|error| if error.is::<Cancelled>() { error } else { blame_yt_dlp(job, error) }) {
        Err(error) if files.is_empty() || error.is::<Cancelled>() => Err(error),
        Err(error) => Ok(Output::files(files).note(format!("Some links failed: {error:#}"))),
        Ok(_) => Ok(Output::files(files)),
    }
}

/// Adds to a problem that yt-dlp is old or lacks Deno, if so. Sites change often, and then only a newer one works.
fn blame_yt_dlp(job: &Job, error: Error) -> Error {
    let version = YT_DLP.command().map_err(Error::from).and_then(|mut yt_dlp| {
        let printed = job.monitor.exec(yt_dlp.arg("--version"))?;
        Ok(String::from_utf8_lossy(&printed).trim().to_owned())
    });
    let Ok(version) = version else { return error };
    let problem = if is_old(&version, ZonedDateTime::now().date()) {
        "is old"
    } else if DENO.path().is_err() {
        "lacks Deno, which YouTube often needs"
    } else {
        return error;
    };
    let state = format!("yt-dlp {version} {problem}");
    error.context(Outdated { requirement: Requirement::Engine(&YT_DLP), state })
}

/// yt-dlp names its versions after the day they came out.
// shortcut: goes by age alone, ask for the newest version when there is none for a month and this misleads
fn is_old(version: &str, today: Date) -> bool {
    let day = version.get(..10).and_then(|day| Date::strptime("%Y.%m.%d", day).ok());
    day.is_some_and(|day| day < today.saturating_sub(30.days()))
}

fn burn_subtitles(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let video = &job.files[0];
    // The filter syntax can't quote every path, so the captions get a safe name in a folder of their own.
    let work = tempfile::tempdir()?;
    let captions = if s.is("source", "speech") {
        let srt = speech::to_srt(&speech::transcribe(job, video, s.get("language"))?);
        fs::write(work.path().join("captions.srt"), srt)?;
        "captions.srt".to_owned()
    } else {
        let source = Path::new(s.get("subtitles"));
        ensure!(source.is_file(), "Choose a subtitle file first");
        let name = format!("captions.{}", if extension(source) == "vtt" { "vtt" } else { "srt" });
        fs::write(work.path().join(&name), text::read(source)?)?;
        name
    };
    let style = format!(
        "Fontsize={},Alignment={},MarginV=18,{}",
        s.get("size"),
        if s.is("position", "top") { 8 } else { 2 },
        if s.is("look", "box") {
            "BorderStyle=3,Outline=2,Shadow=0,OutlineColour=&H20000000"
        } else {
            "BorderStyle=1,Outline=0.6,Shadow=1"
        }
    );
    job.monitor.message("Burning in the captions");
    let source = std::path::absolute(video)?;
    let out = std::path::absolute(job.out.named_after(video, "mp4")?)?;
    let mut command = ffmpeg()?;
    command.current_dir(work.path()).arg("-i").arg(source);
    command
        .args(["-vf", &format!("subtitles={captions}:force_style='{style}',{}", limit_filter("original"))]);
    encode(&mut command, "mp4", "h264", "high");
    media::run(job, video, probe(video)?.duration, command.arg(&out))?;
    Ok(Output::files([out]))
}

fn change_speed(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let speed = s.number("speed");
    job.each(|file| {
        let info = probe(file)?;
        convert(job, file, s.get("format"), info.duration / speed, |command| {
            let video = format!("setpts=PTS/{speed},fps={},{}", info.frame_rate(), limit_filter("original"));
            command.args(["-vf", &video]);
            match s.get("audio") {
                "mute" => {
                    command.arg("-an");
                }
                "shift" => {
                    let rate =
                        info.stream("audio").and_then(|a| number(&a["sample_rate"])).unwrap_or(48000.0);
                    command.args(["-af", &format!("asetrate={},aresample={rate}", rate * speed)]);
                }
                _ => {
                    command.args(["-af", &tempo_filter(speed)]);
                }
            }
            encode(command, s.get("format"), "h264", "high");
        })
    })
}

/// A single `atempo` can't go below half speed.
fn tempo_filter(speed: f64) -> String {
    if speed < 0.5 { format!("atempo=0.5,atempo={}", speed / 0.5) } else { format!("atempo={speed}") }
}

fn extract_frames(job: &Job) -> Result<Output> {
    let s = &job.settings;
    job.each(|file| {
        let duration = probe(file)?.duration;
        // JPEG and HEIC are made from lossless frames.
        let extension = if s.is("format", "jpg") { "jpg" } else { "png" };
        let single = s.is("mode", "single") || (s.is("mode", "even") && s.number("count") < 2.0);
        let mut command = ffmpeg()?;
        if single {
            command.args(["-ss", s.get("time")]);
        }
        command.arg("-i").arg(file);
        let mut filters = vec![];
        let count = s.number("count");
        match s.get("mode") {
            "every" => filters.push(format!("fps=1/{}:round=up", s.number("seconds"))),
            "even" if !single => {
                filters.push(format!("fps={count}/{duration}:round=up"));
                command.args(["-frames:v", s.get("count")]);
            }
            _ => {
                command.args(["-frames:v", "1"]);
            }
        }
        filters.push(limit_filter(s.get("size")));
        command.args(["-vf", &filters.join(","), "-q:v", "2"]);
        let folder = job.out.file(crate::job::stem(file))?;
        fs::create_dir(&folder)?;
        // Inside the folder, because FFmpeg would also read a “%” in its name as a pattern.
        command.current_dir(&folder).arg(format!("Frame %04d.{extension}"));
        media::run(job, file, duration, &mut command)?;
        let mut frames: Vec<_> = fs::read_dir(&folder)?.flatten().map(|entry| entry.path()).collect();
        ensure!(!frames.is_empty(), "There is no frame at that time");
        frames.sort();
        if s.is("format", "heic") {
            for frame in &mut frames {
                let heic = frame.with_extension("heic");
                images::magick(job, |command| {
                    command.arg(&*frame).args(["-quality", "85"]).arg(&heic);
                })?;
                fs::remove_file(&*frame)?;
                *frame = heic;
            }
        }
        Ok(Output::files(frames))
    })
}

/// The first hardware encoder that works on this machine.
fn hardware_encoder(codec: &str) -> Option<&'static str> {
    let kinds: &[&str] = if cfg!(windows) { &["nvenc", "qsv", "amf"] } else { &["nvenc", "vaapi"] };
    kinds.iter().copied().find(|kind| {
        let Ok(mut command) = FFMPEG.command() else { return false };
        command.args(["-loglevel", "quiet"]);
        if *kind == "vaapi" {
            command.args(["-vaapi_device", "/dev/dri/renderD128"]);
        }
        command.args(["-f", "lavfi", "-i", "color=size=256x256:rate=1", "-frames:v", "1"]);
        if *kind == "vaapi" {
            command.args(["-vf", "format=nv12,hwupload"]);
        }
        command.args(["-c:v", &format!("{codec}_{kind}"), "-f", "null", "-"]);
        command.stdin(Stdio::null()).status().is_ok_and(|status| status.success())
    })
}

fn compress(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let hardware = if s.on("hardware") {
        Some(
            hardware_encoder(s.get("codec"))
                .context("No supported video encoder was found on this graphics card")?,
        )
    } else {
        None
    };
    let mut saved = 0;
    let output = job.each(|file| {
        let out = job.out.named_after(file, "mp4")?;
        let mut command = ffmpeg()?;
        if hardware == Some("vaapi") {
            command.args(["-vaapi_device", "/dev/dri/renderD128"]);
        }
        command.arg("-i").arg(file);
        let scale = limit_filter(s.get("max"));
        match hardware {
            None => {
                command.args(["-vf", &scale]);
                let quality = match s.get("quality") {
                    "balanced" => "small",
                    "high" => "balanced",
                    _ => "smallest",
                };
                encode(&mut command, "mp4", s.get("codec"), quality);
                if quality == "smallest" {
                    // The last value given wins.
                    command.args(["-crf", if s.is("codec", "hevc") { "35" } else { "32" }]);
                }
            }
            Some(kind) => {
                let level = match s.get("quality") {
                    "high" => "24",
                    "small" => "34",
                    _ => "29",
                };
                command.args(["-c:v", &format!("{}_{kind}", s.get("codec")), "-c:a", "aac"]);
                if kind == "vaapi" {
                    command.args(["-vf", &format!("{scale},format=nv12,hwupload"), "-qp", level]);
                } else {
                    command.args(["-vf", &scale, "-pix_fmt", "nv12"]);
                    match kind {
                        "qsv" => command.args(["-global_quality", level]),
                        "amf" => command.args(["-rc", "cqp", "-qp_i", level, "-qp_p", level]),
                        _ => command.args(["-cq", level, "-b:v", "0"]),
                    };
                }
            }
        }
        if s.on("mute") {
            command.arg("-an");
        }
        media::run(job, file, probe(file)?.duration, command.arg(&out))?;
        let (before, after) = (fs::metadata(file)?.len(), fs::metadata(&out)?.len());
        if after >= before && !s.on("mute") {
            return Ok(Output::files([job.out.original(file, out)?]));
        }
        saved += before.saturating_sub(after);
        Ok(Output::files([out]))
    })?;
    Ok(output.note(saved_note(saved)))
}

/// How much smaller the results are, for the compression tools.
pub fn saved_note(bytes: u64) -> String {
    match bytes {
        0 => "Already as small as it gets, so the original was kept".into(),
        bytes => format!("{} smaller", super::size(bytes)),
    }
}

fn convert_video(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let format = s.get("format");
    job.each(|file| {
        let info = probe(file)?;
        let fits = match format {
            "webm" => {
                ["vp8", "vp9", "av1"].contains(&info.codec("video"))
                    && ["", "opus", "vorbis"].contains(&info.codec("audio"))
            }
            _ => info.codec("video") == s.get("codec") && ["", "aac", "mp3"].contains(&info.codec("audio")),
        };
        convert(job, file, format, info.duration, |command| {
            if s.on("copy") && fits {
                command.args(["-map", "0:v:0", "-map", "0:a?", "-c", "copy"]);
            } else {
                command.args(["-vf", &limit_filter("original")]);
                encode(command, format, s.get("codec"), s.get("quality"));
            }
        })
    })
}

/// The chosen width and height, rounded to the even numbers encoders need.
fn chosen_size(s: &Settings) -> (u32, u32) {
    let (width, height) = s
        .get("size")
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .unwrap_or((s.number("width") as u32, s.number("height") as u32));
    (width / 2 * 2, height / 2 * 2)
}

fn fit_filter(fit: &str, (w, h): (u32, u32)) -> String {
    match fit {
        "pad" => format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
        ),
        "crop" => format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1"),
        "stretch" => format!("scale={w}:{h},setsar=1"),
        _ => format!("scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2"),
    }
}

fn resize(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let filter = fit_filter(s.get("fit"), chosen_size(s));
    job.each(|file| {
        convert(job, file, s.get("format"), probe(file)?.duration, |command| {
            command.args(["-vf", &filter]);
            encode(command, s.get("format"), "h264", "high");
        })
    })
}

/// A region setting as fractions of the picture: x, y, width, height.
pub fn region(value: &str) -> Result<Option<[f64; 4]>> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let parts: Vec<f64> = value.split(',').map_while(|part| part.trim().parse().ok()).collect();
    match parts[..] {
        [x, y, w, h] if x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0 && x + w <= 1.001 && y + h <= 1.001 => {
            Ok(Some([x, y, w, h]))
        }
        _ => bail!("Write the area as x,y,width,height with numbers from 0 to 1"),
    }
}

fn crop(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let mut filters = vec![];
    if let Some([x, y, w, h]) = region(s.get("region"))? {
        filters.push(format!("crop=trunc(iw*{w}/2)*2:trunc(ih*{h}/2)*2:iw*{x}:ih*{y}"));
    }
    filters.extend(match s.get("rotate") {
        "90" => Some("transpose=1".into()),
        "270" => Some("transpose=2".into()),
        "180" => Some("hflip,vflip".into()),
        _ => None,
    });
    filters.extend(s.on("flip_h").then(|| "hflip".into()));
    filters.extend(s.on("flip_v").then(|| "vflip".into()));
    filters.push(limit_filter("original"));
    job.each(|file| {
        convert(job, file, s.get("format"), probe(file)?.duration, |command| {
            command.args(["-vf", &filters.join(",")]);
            encode(command, s.get("format"), "h264", "high");
        })
    })
}

fn media_info(job: &Job) -> Result<Output> {
    job.each(|file| {
        let info = probe(file)?;
        if job.settings.is("format", "json") {
            return Ok(Output::text(serde_json::to_string_pretty(&info.json)?));
        }
        let format = &info.json["format"];
        let mut lines = vec![
            file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            format!("Duration    {}", clock(info.duration)),
            format!("Size        {}", super::size(fs::metadata(file)?.len())),
            format!("Container   {}", format["format_long_name"].as_str().unwrap_or("Unknown")),
        ];
        let rate = |value| number(value).map(|bits: f64| format!("{:.0} kbps", bits / 1000.0));
        lines.extend(rate(&format["bit_rate"]).map(|rate| format!("Bitrate     {rate}")));
        for stream in info.json["streams"].as_array().into_iter().flatten() {
            let kind = stream["codec_type"].as_str().unwrap_or("data");
            let mut details = vec![
                stream["codec_long_name"]
                    .as_str()
                    .or(stream["codec_name"].as_str())
                    .unwrap_or("Unknown")
                    .to_owned(),
            ];
            if kind == "video" {
                details.push(format!("{} × {}", stream["width"], stream["height"]));
                details.push(format!("{:.2} fps", info.frame_rate()));
                if ["smpte2084", "arib-std-b67"].iter().any(|hdr| stream["color_transfer"] == *hdr) {
                    details.push("HDR".into());
                }
            } else if kind == "audio" {
                details.extend(number(&stream["sample_rate"]).map(|hz| format!("{} kHz", hz / 1000.0)));
                details.extend(stream["channel_layout"].as_str().map(str::to_owned));
            }
            details.extend(rate(&stream["bit_rate"]));
            details.extend(stream["tags"]["language"].as_str().filter(|l| *l != "und").map(str::to_owned));
            lines.push(format!("{:<11} {}", capitalize(kind), details.join(", ")));
        }
        for (key, value) in format["tags"].as_object().into_iter().flatten() {
            lines.push(format!("{key:<11} {}", value.as_str().unwrap_or_default()));
        }
        Ok(Output::text(lines.join("\n")))
    })
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn trim(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let file = &job.files[0];
    let (start, length) = time_range(s.get("range"), probe(file)?.duration)?;
    let extension = if s.on("exact") { "mp4".into() } else { extension(file) };
    let out = job.out.named_after(file, &extension)?;
    let mut command = ffmpeg()?;
    command.args(["-ss", &start.to_string()]).arg("-i").arg(file).args(["-t", &length.to_string()]);
    if s.on("exact") {
        encode(&mut command, "mp4", "h264", "high");
        command.args(["-vf", &limit_filter("original")]);
    } else {
        command.args(["-map", "0:v?", "-map", "0:a?", "-c", "copy", "-avoid_negative_ts", "make_zero"]);
    }
    media::run(job, file, length, command.arg(&out))?;
    Ok(Output::files([out]))
}

fn merge(job: &Job) -> Result<Output> {
    let clips = job.files.iter().map(|file| probe(file)).collect::<Result<Vec<_>>>()?;
    let size = match job.settings.get("size") {
        "first" => clips[0].size().context("The first file has no picture")?,
        _ => chosen_size(&job.settings),
    };
    let fit = fit_filter("pad", (size.0 / 2 * 2, size.1 / 2 * 2));
    let rate = clips[0].frame_rate().min(60.0);
    let mut command = ffmpeg()?;
    for file in &job.files {
        command.arg("-i").arg(file);
    }
    let (mut graph, mut pads) = (String::new(), String::new());
    for (i, clip) in clips.iter().enumerate() {
        ensure!(clip.size().is_some(), "{} has no picture", job.files[i].display());
        graph += &format!("[{i}:v:0]{fit},fps={rate},format=yuv420p[v{i}];");
        // Silent clips still need a sound track, or the ones after them would play too early.
        let source = if clip.stream("audio").is_some() { format!("[{i}:a:0]") } else { "anullsrc,".into() };
        graph += &format!(
            "{source}aresample=48000,aformat=channel_layouts=stereo,apad,atrim=duration={}[a{i}];",
            clip.duration
        );
        pads += &format!("[v{i}][a{i}]");
    }
    graph += &format!("{pads}concat=n={}:v=1:a=1[v][a]", clips.len());
    let out = job.out.named_after(&job.files[0], "mp4")?;
    command.args(["-filter_complex", &graph, "-map", "[v]", "-map", "[a]"]);
    encode(&mut command, "mp4", "h264", "high");
    media::run(
        job,
        Path::new(""),
        clips.iter().map(|clip| clip.duration).sum::<f64>() / job.files.len() as f64,
        command.arg(&out),
    )?;
    Ok(Output::files([out]))
}

fn mute(job: &Job) -> Result<Output> {
    job.each(|file| {
        convert(job, file, &extension(file), probe(file)?.duration, |command| {
            command.args(["-map", "0:v", "-c", "copy", "-an"]);
        })
    })
}

fn replace_audio(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let (video, track) = (&job.files[0], Path::new(s.get("track")));
    ensure!(track.is_file(), "Choose the new sound first");
    let info = probe(video)?;
    let mut command = ffmpeg()?;
    command.arg("-i").arg(video);
    if s.is("length", "loop") {
        command.args(["-stream_loop", "-1"]);
    }
    command.arg("-i").arg(track);
    let volume = s.number("original") / 100.0;
    let graph = if volume > 0.0 && info.stream("audio").is_some() {
        format!(
            "[0:a:0]volume={volume}[old];[1:a:0]apad[new];[old][new]amix=inputs=2:duration=longest:normalize=0[a]"
        )
    } else {
        "[1:a:0]apad[a]".into()
    };
    let out = job.out.named_after(video, &extension(video))?;
    command.args(["-filter_complex", &graph, "-map", "0:v:0", "-map", "[a]", "-c:v", "copy"]);
    media::run(job, video, info.duration, command.args(["-t", &info.duration.to_string()]).arg(&out))?;
    Ok(Output::files([out]))
}

fn to_gif(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let scale = match s.get("width") {
        "0" => String::new(),
        width => format!(",scale='min({width},iw)':-1:flags=lanczos"),
    };
    let filter = format!(
        "fps={}{scale},split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle",
        s.get("fps")
    );
    job.each(|file| {
        let mut duration = probe(file)?.duration;
        convert(job, file, "gif", duration, |command| {
            if s.on("part") {
                duration = s.number("duration");
                command.args(["-ss", s.get("start"), "-t", s.get("duration")]);
            }
            command.args(["-vf", &filter, "-an", "-loop", if s.on("loop") { "0" } else { "-1" }]);
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slows_down_in_two_steps() {
        assert_eq!(tempo_filter(0.25), "atempo=0.5,atempo=0.5");
        assert_eq!(tempo_filter(2.0), "atempo=2");
    }

    #[test]
    fn knows_when_yt_dlp_is_old() {
        let today = jiff::civil::date(2026, 12, 30);
        assert!(is_old("2026.03.17", today) && is_old("2026.08.19.233000", today));
        assert!(!is_old("2026.12.12", today) && !is_old("", today) && !is_old("a custom build", today));
    }

    #[test]
    fn reads_regions() {
        assert_eq!(region("").unwrap(), None);
        assert_eq!(region("0.1, 0.2,0.5,0.5").unwrap(), Some([0.1, 0.2, 0.5, 0.5]));
        assert!(region("0.6,0,0.5,1").is_err() && region("1,2,3").is_err() && region("0,0,NaN,1").is_err());
    }

    #[test]
    fn extracts_frames_of_a_file_with_a_percent_sign() {
        let Ok(mut command) = FFMPEG.command() else { return };
        let folder = tempfile::tempdir().unwrap();
        let clip = folder.path().join("50% off.mkv");
        command.args(["-v", "error", "-f", "lavfi", "-i", "testsrc=duration=1:size=64x48:rate=5"]).arg(&clip);
        assert!(command.status().unwrap().success());
        let mut job =
            Job::for_test("extract-frames", &[("mode", "even"), ("count", "2")], &folder.path().join("out"));
        job.files = vec![clip];
        assert_eq!(extract_frames(&job).unwrap().files.len(), 2);
    }
}
