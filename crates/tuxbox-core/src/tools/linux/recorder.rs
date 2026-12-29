//! Recording with GStreamer, which speaks PipeWire and PulseAudio.

use std::{
    fs,
    io::Read,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use image::DynamicImage;
use rustix::process::{Pid, Signal, kill_process};

use crate::{
    engine::GSTREAMER,
    job::Job,
    tools::recorder::{RATE, SOUND, clock, encoder, even},
};

/// Asks a pipeline to end, which lets it finish what it is writing.
fn finish(child: &mut Child) -> Result<()> {
    if let Some(id) = Pid::from_raw(child.id() as i32) {
        kill_process(id, Signal::INT).ok();
    }
    // A pipeline without any input can hang on to the end.
    for _ in 0..100 {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    child.kill()?;
    child.wait()?;
    Ok(())
}

/// Where a pipeline gets its picture from.
pub enum Source {
    /// A stream that the desktop shares.
    Cast { connection: OwnedFd, node: u32 },
    #[cfg(test)]
    Test,
}

impl Source {
    /// Starts a pipeline description with this source. The connection takes the place of the standard input.
    fn attach(self, command: &mut Command) {
        match self {
            Self::Cast { connection, node } => {
                command.stdin(Stdio::from(connection));
                command.args(["pipewiresrc", "fd=0", "do-timestamp=true", "always-copy=true"]);
                // Screens that don't change send nothing, so repeat the last picture.
                command.args(["keepalive-time=33", &format!("path={node}")]);
            }
            #[cfg(test)]
            Self::Test => {
                command.stdin(Stdio::null());
                command.args(["videotestsrc", "is-live=true"]);
            }
        }
    }
}

/// One picture of the source, to choose an area on and to learn the size.
pub fn still(source: Source) -> Result<DynamicImage> {
    let file = tempfile::Builder::new().suffix(".png").tempfile()?;
    let mut command = GSTREAMER.command()?;
    command.args(["-q", "-e"]);
    source.attach(&mut command);
    command.args(["!", "videoconvert", "!", "pngenc", "snapshot=true", "!", "filesink"]);
    command.arg(format!("location={}", file.path().display()));
    let mut child = command.stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(10) {
            child.kill()?;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let mut errors = String::new();
    child.stderr.take().context("stderr is piped")?.read_to_string(&mut errors)?;
    image::open(file.path()).with_context(|| format!("The desktop sent no picture. {}", errors.trim()))
}

/// Records `source`, which is `size` pixels large. `area` is the part to keep, in fractions.
pub fn screen(job: &Job, source: Source, size: (u32, u32), area: Option<[f64; 4]>) -> Result<PathBuf> {
    let s = &job.settings;
    let fps = s.get("fps");
    let (width, height) = (even(f64::from(size.0)), even(f64::from(size.1)));
    let mut pipeline = GSTREAMER.command()?;
    pipeline.args(["-q", "-e", "matroskamux", "name=mux", "streamable=true", "!", "fdsink"]);
    source.attach(&mut pipeline);
    // A window can change its size while it is recorded, but a video can't.
    let caps = format!("video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1");
    pipeline.args(["!", "videoconvert", "!", "videoscale", "add-borders=true", "!", "videorate", "!"]);
    pipeline.args([&format!("{caps},framerate={fps}/1"), "!", "queue", "max-size-time=0", "!", "mux."]);
    let sounds = [("microphone", "@DEFAULT_SOURCE@"), ("system", "@DEFAULT_MONITOR@")];
    let sounds: Vec<_> = sounds.into_iter().filter(|(key, _)| s.on(key)).map(|(_, device)| device).collect();
    if !sounds.is_empty() {
        pipeline.args(["audiomixer", "name=mix", "!", "audioconvert", "!"]);
        pipeline.args(["audio/x-raw,format=S16LE,rate=48000,channels=2", "!", "queue", "!", "mux."]);
    }
    for device in sounds {
        pipeline.args(["pulsesrc", &format!("device={device}"), "do-timestamp=true", "!", "queue", "!"]);
        pipeline.args(["audioconvert", "!", "audioresample", "!", "mix."]);
    }
    let out = job.out.file(format!("Recording.{}", s.get("format")))?;
    let mut pipeline = pipeline.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut encoder = encoder(job, &["-f", "matroska"], area)?;
    encoder.args(SOUND).arg(&out);
    let picture = pipeline.stdout.take().context("stdout is piped")?;
    let encoder = encoder.stdin(picture).stdout(Stdio::null()).stderr(Stdio::piped()).spawn();
    let encoder = match encoder {
        Ok(encoder) => encoder,
        Err(error) => {
            pipeline.kill().ok();
            pipeline.wait().ok();
            return Err(error.into());
        }
    };
    let started = Instant::now();
    // It also ends when the shared window is closed.
    while !job.monitor.is_cancelled() && pipeline.try_wait()?.is_none() {
        job.monitor.message(format!("Recording {}", clock(started.elapsed())));
        thread::sleep(Duration::from_millis(100));
    }
    finish(&mut pipeline)?;
    let mut errors = String::new();
    pipeline.stderr.take().context("stderr is piped")?.read_to_string(&mut errors)?;
    let encoded = encoder.wait_with_output()?;
    if !encoded.status.success() || out.metadata().map_or(0, |meta| meta.len()) < 1000 {
        fs::remove_file(&out).ok();
        let reason =
            if errors.trim().is_empty() { String::from_utf8_lossy(&encoded.stderr) } else { errors.into() };
        bail!("The recording failed. {}", reason.trim());
    }
    Ok(out)
}

/// Adds what the microphone hears to a file, until stopped.
pub struct Microphone(Child);

impl Microphone {
    pub fn start(raw: &Path, channels: u64) -> Result<Self> {
        Self::from(&["pulsesrc", "do-timestamp=true"], raw, channels)
    }

    fn from(source: &[&str], raw: &Path, channels: u64) -> Result<Self> {
        let mut pipeline = GSTREAMER.command()?;
        pipeline.args(["-q", "-e"]).args(source);
        pipeline.args(["!", "audioconvert", "!", "audioresample", "!"]);
        pipeline.arg(format!("audio/x-raw,format=S16LE,rate={RATE},channels={channels}"));
        pipeline.args(["!", "filesink", "append=true", "buffer-mode=unbuffered"]);
        pipeline.arg(format!("location={}", raw.display()));
        Ok(Self(pipeline.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?))
    }

    /// Why it ended by itself, if it did.
    pub fn problem(&mut self) -> Result<Option<String>> {
        if self.0.try_wait()?.is_none() {
            return Ok(None);
        }
        let mut problem = String::new();
        self.0.stderr.take().context("stderr is piped")?.read_to_string(&mut problem)?;
        Ok(Some(problem))
    }

    pub fn stop(mut self) -> Result<()> {
        finish(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    use crate::tools::{
        media,
        recorder::{Controls, record, tests::stop_after},
    };

    #[test]
    fn saves_the_recording_when_stopped() {
        if GSTREAMER.command().is_err() || media::ffmpeg().is_err() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(still(Source::Test).unwrap().width(), 320);
        let job = Job::for_test("record-screen", &[("system", "false"), ("fps", "30")], folder.path());
        stop_after(&job, 3.0);
        let file = screen(&job, Source::Test, (320, 240), Some([0.25, 0.0, 0.5, 1.0])).unwrap();
        let info = media::probe(&file).unwrap();
        assert_eq!(info.size(), Some((160, 240)));
        assert!((0.5..3.5).contains(&info.duration), "{}", info.duration);
    }

    #[test]
    fn pausing_leaves_a_part_out() {
        if GSTREAMER.command().is_err() || media::ffmpeg().is_err() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let job = Job::for_test("record-audio", &[("format", "wav")], folder.path());
        let controls = Controls::default();
        let file = thread::scope(|scope| {
            scope.spawn(|| {
                // The first time on a computer, GStreamer needs a while to look at all its plugins.
                let started = Instant::now();
                while controls.loudness() <= 0.5 && started.elapsed() < Duration::from_secs(20) {
                    thread::sleep(Duration::from_millis(20));
                }
                for paused in [false, true, false] {
                    controls.paused.store(paused, Relaxed);
                    thread::sleep(Duration::from_secs(1));
                }
                job.monitor.cancel();
            });
            let start =
                |raw: &Path, channels| Microphone::from(&["audiotestsrc", "is-live=true"], raw, channels);
            record(&job, &controls, start).unwrap()
        });
        let duration = media::probe(&file).unwrap().duration;
        assert!((1.0..2.6).contains(&duration), "{duration}");
    }
}
