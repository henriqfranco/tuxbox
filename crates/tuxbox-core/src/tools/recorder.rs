//! Recording the screen and sound. Both go on until the job is cancelled, and then save what they have.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    thread,
    time::Duration,
};

use anyhow::{Result, bail};

pub use super::platform::recorder::{Source, screen, still};
use super::{audio, media, platform::recorder::Microphone};
use crate::job::{Job, Monitor};

/// `1:05` or `1:00:05`.
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}

pub fn even(value: f64) -> u32 {
    (value / 2.0).round().max(1.0) as u32 * 2
}

/// FFmpeg with everything about the picture. `area` is the part to keep, in fractions.
pub fn encoder(job: &Job, input: &[&str], area: Option<[f64; 4]>) -> Result<Command> {
    let mut filters = Vec::new();
    if let Some([x, y, w, h]) = area {
        filters.push(format!("crop=trunc(iw*{w}/2)*2:trunc(ih*{h}/2)*2:iw*{x}:ih*{y}"));
    }
    if let Ok(most) = job.settings.get("size").parse::<u32>() {
        filters.push(format!("scale=-2:'min({most},trunc(ih/2)*2)'"));
    }
    let mut encoder = media::ffmpeg()?;
    encoder.args(input).args(["-i", "pipe:0"]);
    if !filters.is_empty() {
        encoder.args(["-vf", &filters.join(",")]);
    }
    // 4:2:0 at a quality that keeps text sharp, and fast enough for a full screen.
    encoder.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p"]);
    Ok(encoder)
}

pub const SOUND: [&str; 6] = ["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"];

/// How the interface talks to a sound recording.
#[derive(Default)]
pub struct Controls {
    pub paused: AtomicBool,
    /// The loudest recent sample, from 0 to 32768.
    level: AtomicU32,
}

impl Controls {
    /// How loud it is, from 0 to 1 on a scale that suits the ear.
    pub fn loudness(&self) -> f32 {
        let decibels = 20.0 * (self.level.load(Relaxed).max(1) as f32 / 32768.0).log10();
        (1.0 + decibels / 60.0).clamp(0.0, 1.0)
    }
}

pub const RATE: u64 = 48_000;

/// The loudest sample in the last tenth of a second of `raw`.
fn peak(raw: &Path, channels: u64) -> Result<(u64, u32)> {
    let mut file = File::open(raw)?;
    let length = file.metadata()?.len();
    let part = (RATE / 10 * 2 * channels).min(length);
    // Samples are two bytes long.
    file.seek(SeekFrom::Start((length - part) & !1))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let samples = bytes.as_chunks().0.iter().map(|pair| i16::from_le_bytes(*pair));
    Ok((length, samples.map(|sample| u32::from(sample.unsigned_abs())).max().unwrap_or(0)))
}

/// Records the microphone. Pausing lets go of it, and going on adds to the same file.
pub fn sound(job: &Job, controls: &Controls) -> Result<PathBuf> {
    record(job, controls, Microphone::start)
}

/// `start` begins to add sound to a raw file with this many channels.
pub fn record(
    job: &Job,
    controls: &Controls,
    start: impl Fn(&Path, u64) -> Result<Microphone>,
) -> Result<PathBuf> {
    let s = &job.settings;
    let channels = if s.is("channels", "stereo") { 2 } else { 1 };
    let work = tempfile::tempdir()?;
    let raw = work.path().join("sound.raw");
    File::create(&raw)?;
    let mut microphone: Option<Microphone> = None;
    let mut problem = String::new();
    while !job.monitor.is_cancelled() {
        let paused = controls.paused.load(Relaxed);
        match &mut microphone {
            None if !paused => microphone = Some(start(&raw, channels)?),
            Some(_) if paused => microphone.take().map_or(Ok(()), Microphone::stop)?,
            Some(running) => {
                if let Some(reason) = running.problem()? {
                    problem = reason;
                    break;
                }
            }
            None => {}
        }
        let (length, level) = peak(&raw, channels)?;
        controls.level.store(if paused { 0 } else { level }, Relaxed);
        let time = Duration::from_millis(length * 1000 / (RATE * 2 * channels));
        job.monitor.message(clock(time));
        thread::sleep(Duration::from_millis(50));
    }
    microphone.map_or(Ok(()), Microphone::stop)?;
    if raw.metadata()?.len() == 0 {
        let problem = problem.lines().next().unwrap_or("It ended before it began.");
        bail!("Nothing was recorded. Check the microphone in your sound settings.\n{problem}");
    }
    let out = job.out.file(format!("Recording.{}", s.get("format")))?;
    let mut command = media::ffmpeg()?;
    command.args(["-f", "s16le", "-ar", &RATE.to_string(), "-ac", &channels.to_string(), "-i"]).arg(&raw);
    audio::encode(&mut command, s.get("format"), "192", 16.0);
    // The job is cancelled by now, but this part still has to run.
    Monitor::default().exec(command.arg(&out))?;
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Cancels the job after a moment, as the Stop button does.
    pub fn stop_after(job: &Job, seconds: f32) {
        let monitor = job.monitor.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs_f32(seconds));
            monitor.cancel();
        });
    }

    #[test]
    fn times_are_readable() {
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3605)), "1:00:05");
    }
}
