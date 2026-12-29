//! Recording with Windows Graphics Capture for the picture and WASAPI for the sound.

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use image::{DynamicImage, RgbaImage};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{PostQuitMessage, PostThreadMessageW, WM_QUIT},
};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    graphics_capture_picker::{Error as PickerError, GraphicsCapturePicker},
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

use crate::{
    job::{Job, Monitor},
    tools::{
        media,
        recorder::{RATE, SOUND, clock, encoder},
    },
};

/// The latest picture, as blue, green, red and an unused byte for each pixel.
#[derive(Default)]
struct Picture {
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

impl Picture {
    /// Exactly `width` by `height` pixels. Windows can change their size, but a video can't, so what is new is cut
    /// off and what is gone turns black.
    fn copy_to(&self, target: &mut [u8], width: usize) {
        target.fill(0);
        let row = self.width.min(width) * 4;
        for (from, to) in self.pixels.chunks(self.width.max(1) * 4).zip(target.chunks_mut(width * 4)) {
            to[..row].copy_from_slice(&from[..row]);
        }
    }
}

#[derive(Default)]
struct Shared {
    picture: Mutex<Picture>,
    ended: AtomicBool,
}

struct Screen(Arc<Shared>);

type Failure = Box<dyn std::error::Error + Send + Sync>;

impl GraphicsCaptureApiHandler for Screen {
    type Flags = Arc<Shared>;
    type Error = Failure;

    fn new(context: Context<Self::Flags>) -> Result<Self, Failure> {
        Ok(Self(context.flags))
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<(), Failure> {
        let mut buffer = frame.buffer()?;
        let (width, height, stride) =
            (buffer.width() as usize, buffer.height() as usize, buffer.row_pitch() as usize);
        let mut picture = self.0.picture.lock().unwrap();
        picture.pixels.clear();
        for row in buffer.as_raw_buffer().chunks(stride).take(height) {
            picture.pixels.extend_from_slice(&row[..width * 4]);
        }
        (picture.width, picture.height) = (width, height);
        Ok(())
    }

    /// The window was closed.
    fn on_closed(&mut self) -> Result<(), Failure> {
        // SAFETY: ends the message loop of this thread.
        unsafe { PostQuitMessage(0) };
        Ok(())
    }
}

/// A display or window that you agreed to share. Ends when the last copy is dropped.
#[derive(Clone)]
pub struct Source(Arc<Capture>);

struct Capture {
    shared: Arc<Shared>,
    thread: u32,
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: only posts a message. If the thread is gone already, this just fails.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) }.ok();
    }
}

impl Source {
    /// Lets you choose a display or window. `None` means that you canceled.
    pub fn choose(pointer: bool) -> Result<Option<Self>> {
        let shared = Arc::new(Shared::default());
        let (send, chosen) = mpsc::channel();
        let flags = shared.clone();
        thread::spawn(move || {
            let item = match GraphicsCapturePicker::pick_item() {
                Ok(Some(item)) => item,
                Ok(None) | Err(PickerError::Canceled) => return drop(send.send(Ok(None))),
                Err(error) => return drop(send.send(Err(anyhow!("Windows didn’t allow this: {error}")))),
            };
            // SAFETY: only reads the number of this thread.
            send.send(Ok(Some(unsafe { GetCurrentThreadId() }))).ok();
            let pointer = if pointer {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            };
            let settings = Settings::new(
                item,
                pointer,
                DrawBorderSettings::Default,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                flags.clone(),
            );
            Screen::start(settings).ok();
            flags.ended.store(true, Relaxed);
        });
        Ok(chosen.recv()??.map(|thread| Self(Arc::new(Capture { shared, thread }))))
    }
}

/// One picture of the source, to choose an area on and to learn the size.
pub fn still(source: Source) -> Result<DynamicImage> {
    let shared = &source.0.shared;
    let started = Instant::now();
    loop {
        let picture = shared.picture.lock().unwrap();
        if picture.width > 0 {
            let mut pixels = picture.pixels.clone();
            for pixel in pixels.chunks_mut(4) {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            let image = RgbaImage::from_raw(picture.width as u32, picture.height as u32, pixels);
            return Ok(image.context("the size is right")?.into());
        }
        drop(picture);
        if shared.ended.load(Relaxed) || started.elapsed() > Duration::from_secs(10) {
            bail!("Windows sent no picture");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Sound on its way into a file, until stopped.
pub struct Microphone {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Microphone {
    /// Adds what the microphone hears to a file.
    pub fn start(raw: &Path, channels: u64) -> Result<Self> {
        Self::from(Direction::Capture, raw, channels)
    }

    /// `Render` stands for everything that the computer plays.
    fn from(source: Direction, raw: &Path, channels: u64) -> Result<Self> {
        let file = OpenOptions::new().append(true).create(true).open(raw)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            listen(source, file, channels as usize, &stopped).map_err(|error| anyhow!("{error}"))
        });
        Ok(Self { stop, thread: Some(thread) })
    }

    /// Why it ended by itself, if it did.
    pub fn problem(&mut self) -> Result<Option<String>> {
        if !self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return Ok(None);
        }
        Ok(Some(match self.thread.take().map(JoinHandle::join) {
            Some(Ok(Err(error))) => format!("{error:#}"),
            _ => String::new(),
        }))
    }

    pub fn stop(mut self) -> Result<()> {
        self.stop.store(true, Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            _ => Ok(()),
        }
    }
}

fn listen(source: Direction, mut file: File, channels: usize, stop: &AtomicBool) -> Result<(), Failure> {
    initialize_mta().ok()?;
    let format = WaveFormat::new(16, 16, SampleType::Int, RATE as usize, channels, None);
    let mut client = DeviceEnumerator::new()?.get_default_device(source)?.get_iaudioclient()?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    let started = Instant::now();
    let (mut sound, mut written) = (VecDeque::new(), 0);
    while !stop.load(Relaxed) {
        // Nothing comes while nothing plays.
        event.wait_for_event(100).ok();
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            capture.read_from_device_to_deque(&mut sound)?;
        }
        let due = started.elapsed().as_millis() as usize * RATE as usize / 1000 * 2 * channels;
        // Silence keeps the sound in step with the picture. A little is always on its way.
        let on_the_way = RATE as usize / 5 * 2 * channels;
        if source == Direction::Render && written + sound.len() + on_the_way < due {
            sound.resize(due - written - on_the_way / 2 / (2 * channels) * (2 * channels), 0);
        }
        written += sound.len();
        file.write_all(sound.make_contiguous())?;
        sound.clear();
    }
    client.stop_stream()?;
    Ok(())
}

/// Records `source`, which is `size` pixels large. `area` is the part to keep, in fractions.
pub fn screen(job: &Job, source: Source, size: (u32, u32), area: Option<[f64; 4]>) -> Result<PathBuf> {
    let shared = &source.0.shared;
    let next = |frame: &mut [u8]| {
        shared.picture.lock().unwrap().copy_to(frame, size.0 as usize);
        !shared.ended.load(Relaxed)
    };
    record(job, next, size, area)
}

/// `next` puts the latest picture in the buffer, and tells whether more will come.
fn record(
    job: &Job,
    mut next: impl FnMut(&mut [u8]) -> bool,
    (width, height): (u32, u32),
    area: Option<[f64; 4]>,
) -> Result<PathBuf> {
    let s = &job.settings;
    let work = tempfile::tempdir()?;
    let video = work.path().join(format!("video.{}", s.get("format")));
    let (rate, size) = (s.get("fps"), format!("{width}x{height}"));
    // A video needs even sizes, and pictures get their time when they arrive.
    let input = ["-f", "rawvideo", "-pix_fmt", "bgr0", "-video_size", &size, "-framerate", rate];
    let input = [&["-use_wallclock_as_timestamps", "1"][..], &input].concat();
    let area = area.or((width % 2 + height % 2 > 0).then_some([0.0, 0.0, 1.0, 1.0]));
    let mut encoder = encoder(job, &input, area)?;
    encoder.args(["-fps_mode", "cfr", "-r", rate]).arg(&video);

    let mut child = encoder.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().context("stdin is piped")?;
    let mut errors = child.stderr.take().context("stderr is piped")?;
    let errors = thread::spawn(move || {
        let mut text = Vec::new();
        errors.read_to_end(&mut text).ok();
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut sounds = Vec::new();
    for (key, source) in [("microphone", Direction::Capture), ("system", Direction::Render)] {
        if s.on(key) {
            let file = work.path().join(key);
            sounds.push((Microphone::from(source, &file, 2)?, file));
        }
    }
    let started = Instant::now();
    let pause = Duration::from_secs_f64(1.0 / rate.parse::<f64>().context("fps is a number")?);
    let mut frame = vec![0; width as usize * height as usize * 4];
    let mut due = Instant::now();
    let mut problem = String::new();
    // It also ends when the shared window is closed, or when the encoder gives up.
    while !job.monitor.is_cancelled() && next(&mut frame) && input.write_all(&frame).is_ok() {
        job.monitor.message(format!("Recording {}", clock(started.elapsed())));
        for (sound, file) in &mut sounds {
            // A microphone that is unplugged later must not end the recording.
            if let Some(reason) = sound.problem()?
                && file.metadata()?.len() == 0
            {
                problem = reason;
                job.monitor.cancel();
            }
        }
        due = (due + pause).max(Instant::now());
        thread::sleep(due.saturating_duration_since(Instant::now()));
    }
    drop(input);
    let encoded = child.wait()?;
    let mut files = Vec::new();
    for (sound, file) in sounds {
        sound.stop().ok();
        files.push(file);
    }
    let errors = errors.join().unwrap_or_default();
    if !encoded.success() || video.metadata().map_or(0, |meta| meta.len()) < 1000 {
        bail!("The recording failed. {}", if problem.is_empty() { errors.trim() } else { &problem });
    }
    if !problem.is_empty() {
        bail!("The sound can’t be recorded. Check the sound settings of Windows. {problem}");
    }
    let out = job.out.file(format!("Recording.{}", s.get("format")))?;
    if files.is_empty() {
        fs::copy(&video, &out)?;
        return Ok(out);
    }
    let mut mux = media::ffmpeg()?;
    mux.arg("-i").arg(&video);
    for file in &files {
        mux.args(["-f", "s16le", "-ar", &RATE.to_string(), "-ac", "2", "-i"]).arg(file);
    }
    if files.len() == 2 {
        mux.args(["-filter_complex", "[1:a][2:a]amix=inputs=2:normalize=0[a]", "-map", "0:v", "-map", "[a]"]);
    }
    mux.args(["-c:v", "copy"]).args(SOUND);
    // The job is cancelled by now, but this part still has to run.
    Monitor::default().exec(mux.arg(&out))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::recorder::tests::stop_after;

    #[test]
    fn keeps_the_size_when_a_window_changes() {
        let picture = Picture { pixels: (0..24).collect(), width: 3, height: 2 };
        let mut frame = [9; 2 * 3 * 4];
        picture.copy_to(&mut frame, 2);
        assert_eq!(frame[..8], [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(frame[8..16], [12, 13, 14, 15, 16, 17, 18, 19]);
        assert_eq!(frame[16..], [0; 8]);
    }

    #[test]
    fn makes_a_video_of_pictures() {
        if media::ffmpeg().is_err() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let job =
            Job::for_test("record-screen", &[("microphone", "false"), ("system", "false")], folder.path());
        stop_after(&job, 1.5);
        let gray = |frame: &mut [u8]| {
            frame.fill(128);
            true
        };
        let file = record(&job, gray, (161, 121), Some([0.5, 0.0, 0.5, 1.0])).unwrap();
        let info = media::probe(&file).unwrap();
        assert!((1.0..2.5).contains(&info.duration), "{}", info.duration);
    }
}
