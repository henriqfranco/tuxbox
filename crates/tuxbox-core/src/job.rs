//! Running a tool: its inputs, progress, cancellation and results.

use std::{
    ffi::OsStr,
    fs,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use rayon::prelude::*;

use crate::tool::{Settings, Tool};

/// Shared between a running job and whoever is watching it.
#[derive(Clone, Default)]
pub struct Monitor(Arc<Shared>);

#[derive(Default)]
struct Shared {
    cancelled: AtomicBool,
    status: Mutex<Status>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// From 0 to 1, or `None` while the amount of work is unknown.
    pub fraction: Option<f32>,
    pub message: String,
}

impl Monitor {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> Status {
        self.0.status.lock().unwrap().clone()
    }

    pub fn progress(&self, fraction: f32) {
        self.0.status.lock().unwrap().fraction = Some(fraction.clamp(0.0, 1.0));
    }

    pub fn message(&self, message: impl Into<String>) {
        self.0.status.lock().unwrap().message = message.into();
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Cancelled.into()) } else { Ok(()) }
    }

    /// Runs a program to the end and returns what it printed. Cancelling kills it.
    pub fn exec(&self, command: &mut Command) -> Result<Vec<u8>> {
        let child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let name = command.get_program().to_string_lossy().into_owned();
        self.wait(child.with_context(|| format!("Couldn’t start {name}"))?, |_| {})
    }

    /// Waits for `child`, passing on each line it prints to its standard output.
    pub fn wait(&self, mut child: Child, mut on_line: impl FnMut(&str) + Send) -> Result<Vec<u8>> {
        let mut stdout = child.stdout.take().context("stdout is not piped")?;
        let mut stderr = child.stderr.take().context("stderr is not piped")?;
        thread::scope(|scope| {
            let errors = scope.spawn(move || {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).ok();
                String::from_utf8_lossy(&bytes).into_owned()
            });
            let output = scope.spawn(move || {
                let (mut bytes, mut chunk, mut line_start) = (Vec::new(), [0; 8192], 0);
                while let Ok(n @ 1..) = stdout.read(&mut chunk) {
                    bytes.extend_from_slice(&chunk[..n]);
                    while let Some(end) = bytes[line_start..].iter().position(|b| matches!(b, b'\n' | b'\r'))
                    {
                        on_line(&String::from_utf8_lossy(&bytes[line_start..line_start + end]));
                        line_start += end + 1;
                    }
                }
                bytes
            });
            let status = loop {
                if self.is_cancelled() {
                    crate::tools::platform::end_helpers(&child);
                    child.kill().ok();
                    child.wait().ok();
                    return Err(Cancelled.into());
                }
                match child.try_wait()? {
                    Some(status) => break status,
                    None => thread::sleep(Duration::from_millis(20)),
                }
            };
            let (output, errors) = (output.join().unwrap(), errors.join().unwrap());
            if status.success() { Ok(output) } else { Err(anyhow!(explain(&errors, &output))) }
        })
    }

    /// Runs `work`, which can wait for the network, on a thread of its own and handles each part that it sends.
    /// Cancelling doesn't wait for it.
    pub fn receive<T: Send + 'static>(
        &self,
        work: impl FnOnce(SyncSender<T>) -> Result<()> + Send + 'static,
        mut on_part: impl FnMut(T) -> Result<()>,
    ) -> Result<()> {
        let (send, parts) = sync_channel(8);
        let worker = thread::spawn(move || work(send));
        loop {
            self.check()?;
            match parts.recv_timeout(Duration::from_millis(100)) {
                Ok(part) => on_part(part)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap_or_else(|_| Err(anyhow!("The tool stopped unexpectedly")))
    }
}

/// Does `work` for every number below `count`, a few at once. More would need too much memory for large pictures.
pub fn several<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Result<Vec<T>> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
    Ok(pool.install(|| (0..count).into_par_iter().with_max_len(1).map(&work).collect()))
}

/// The last few lines a failed program printed, which is where the reason usually is.
fn explain(errors: &str, output: &[u8]) -> String {
    let output = String::from_utf8_lossy(output);
    let source = if errors.trim().is_empty() { &output } else { errors };
    let lines: Vec<_> = source.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    match lines.as_slice() {
        [] => "The program stopped without saying why.".into(),
        lines => lines[lines.len().saturating_sub(3)..].join("\n"),
    }
}

#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Where a job writes. The folder is only created once something is written.
pub struct OutputDir {
    path: PathBuf,
    /// Set once the folder exists, to whether it is a new one.
    created: OnceLock<bool>,
    /// Paths that were given out and may hold unfinished work.
    unfinished: Mutex<Vec<PathBuf>>,
}

impl OutputDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), created: OnceLock::new(), unfinished: Mutex::default() }
    }

    /// A new dated folder for one run of `tool` inside `parent`.
    pub fn dated(parent: &Path, tool: &Tool) -> Self {
        let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H.%M.%S").to_string();
        Self::new(unused(&parent.join(format!("{} {now}", file_name(tool.name)))))
    }

    pub fn path(&self) -> Result<&Path> {
        if self.created.get().is_none() {
            let is_new = !self.path.exists();
            fs::create_dir_all(&self.path)
                .with_context(|| format!("Couldn’t create {}", self.path.display()))?;
            self.created.get_or_init(|| is_new);
        }
        Ok(&self.path)
    }

    /// A path in this folder that doesn't exist yet and that nobody else gets.
    pub fn file(&self, name: impl AsRef<Path>) -> Result<PathBuf> {
        let wanted = self.path()?.join(name);
        let mut unfinished = self.unfinished.lock().unwrap();
        let path = free(&wanted, |path| fs::symlink_metadata(path).is_err() && !unfinished.contains(path));
        unfinished.push(path.clone());
        Ok(path)
    }

    /// The original instead of `out`, a version of it that isn't any better.
    pub fn original(&self, file: &Path, out: PathBuf) -> Result<PathBuf> {
        let out = if extension(file) == extension(&out) {
            out
        } else {
            fs::remove_file(out)?;
            self.file(file.file_name().context("no file name")?)?
        };
        fs::copy(file, &out)?;
        Ok(out)
    }

    /// Marks results as finished, so that they stay when something else fails.
    pub fn keep(&self, results: &[PathBuf]) {
        let is_done = |path: &PathBuf| results.iter().any(|result| result.starts_with(path));
        self.unfinished.lock().unwrap().retain(|path| !is_done(path));
    }

    /// Removes what was started and never finished, and the folder if that leaves nothing in it.
    fn clean_up(&self) {
        for path in self.unfinished.lock().unwrap().drain(..) {
            if path.is_dir() {
                fs::remove_dir_all(path).ok()
            } else {
                fs::remove_file(path).ok()
            };
        }
        if self.created.get() == Some(&true) {
            // Only works for an empty folder.
            fs::remove_dir(&self.path).ok();
        }
    }

    /// Like [`Self::file`], named after `input` with another extension.
    pub fn named_after(&self, input: &Path, extension: &str) -> Result<PathBuf> {
        self.file(format!("{}.{extension}", stem(input)))
    }
}

/// `name` with a dash for everything that a file name can't have.
pub fn file_name(name: &str) -> String {
    let bad: &[char] = if cfg!(windows) { &['/', '\\', ':', '*', '?', '"', '<', '>', '|'] } else { &['/'] };
    name.replace(bad, "-")
}

/// The file name without its extension.
pub fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or(OsStr::new("file")).to_string_lossy().into_owned()
}

/// The extension in lowercase, or an empty string.
pub fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Adds a number to `path` if something is already there.
pub fn unused(path: &Path) -> PathBuf {
    free(path, |path| fs::symlink_metadata(path).is_err())
}

/// Adds a number to `path` unless it `is_free`.
fn free(path: &Path, is_free: impl Fn(&PathBuf) -> bool) -> PathBuf {
    if is_free(&path.to_owned()) {
        return path.to_owned();
    }
    let (stem, extension) = (stem(path), path.extension().map(|e| e.to_string_lossy()));
    (2..)
        .map(|n| match &extension {
            Some(extension) => path.with_file_name(format!("{stem} {n}.{extension}")),
            None => path.with_file_name(format!("{stem} {n}")),
        })
        .find(is_free)
        .expect("there is always another number")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Good,
    Bad,
}

/// A labelled value, copied with one click in the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

/// A highlighted part of [`Output::text`], in bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub tone: Tone,
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub files: Vec<PathBuf>,
    pub text: Option<String>,
    pub marks: Vec<Mark>,
    pub rows: Vec<Row>,
    /// One sentence about how it went.
    pub note: Option<String>,
    /// Files that were moved, from where to where, so it can be undone.
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// How many files didn't work, while others did. The rows say why.
    pub failed: usize,
}

impl Output {
    pub fn files(files: impl Into<Vec<PathBuf>>) -> Self {
        Self { files: files.into(), ..Self::default() }
    }

    /// Whether there is nothing to show.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.rows.is_empty()
            && self.note.is_none()
            && self.text.as_ref().is_none_or(String::is_empty)
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self { text: Some(text.into()), ..Self::default() }
    }

    pub fn row(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.rows.push(Row { label: label.into(), value: value.into(), tone: Tone::Plain });
        self
    }

    pub fn toned(mut self, label: impl Into<String>, value: impl Into<String>, tone: Tone) -> Self {
        self.rows.push(Row { label: label.into(), value: value.into(), tone });
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

pub struct Job {
    pub files: Vec<PathBuf>,
    pub text: String,
    pub settings: Settings,
    pub out: OutputDir,
    pub monitor: Monitor,
    /// Show what would happen, without changing anything outside of `out`.
    pub preview: bool,
}

impl Job {
    /// Checks the inputs and runs `tool`.
    pub fn run(mut self, tool: &Tool) -> Result<Output> {
        let run = tool.run.with_context(|| format!("{} only works in the app", tool.name))?;
        if let crate::Input::Files { min, .. } = tool.input
            && self.files.len() < min
        {
            bail!("{} needs at least {min} {}", tool.name, if min == 1 { "file" } else { "files" });
        }
        if let Some(missing) = self.files.iter().find(|file| !file.exists()) {
            bail!("{} doesn’t exist", missing.display());
        }
        // Programs would take a relative name that starts with a dash for an option.
        self.files = self.files.iter().map(std::path::absolute).collect::<Result<_, _>>()?;
        let result = run(&self);
        if let Ok(output) = &result {
            self.out.keep(&output.files);
        }
        self.out.clean_up();
        result
    }

    /// Handles files one by one. A file that fails doesn't stop the others.
    pub fn each(&self, mut handle: impl FnMut(&Path) -> Result<Output>) -> Result<Output> {
        self.merge((0..self.files.len()).map(|index| {
            self.announce(index, index)?;
            handle(&self.files[index])
        }))
    }

    /// Like [`Self::each`], but handles a few files at once.
    pub fn each_at_once(&self, handle: impl Fn(&Path) -> Result<Output> + Sync) -> Result<Output> {
        let done = AtomicUsize::new(0);
        let results = several(self.files.len(), |index| {
            self.announce(index, done.load(Ordering::Relaxed))?;
            let result = handle(&self.files[index]).inspect(|output| self.out.keep(&output.files));
            done.fetch_add(1, Ordering::Relaxed);
            result
        })?;
        self.merge(results)
    }

    /// Shows which file is next, unless the job was cancelled.
    fn announce(&self, index: usize, done: usize) -> Result<()> {
        self.monitor.check()?;
        let name = self.files[index].file_name().unwrap_or_default().to_string_lossy();
        self.monitor.message(match self.files.len() {
            1 => name.into_owned(),
            total => format!("{name} ({} of {total})", index + 1),
        });
        self.monitor.progress(done as f32 / self.files.len() as f32);
        Ok(())
    }

    /// Puts the results of all files together, in their order.
    fn merge(&self, results: impl IntoIterator<Item = Result<Output>>) -> Result<Output> {
        let mut result = Output::default();
        let mut failures = Vec::new();
        for (file, handled) in self.files.iter().zip(results) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match handled {
                Ok(output) => {
                    self.out.keep(&output.files);
                    result.files.extend(output.files);
                    result.rows.extend(output.rows);
                    if let Some(text) = output.text {
                        let all = result.text.get_or_insert_default();
                        if !all.is_empty() {
                            all.push_str("\n\n");
                        }
                        all.push_str(&text);
                    }
                    result.note = output.note.or(result.note);
                }
                // Nothing else can work either, so let the caller deal with it.
                Err(error) if error.is::<Cancelled>() || error.is::<crate::Missing>() => return Err(error),
                Err(error) => failures.push((name, error)),
            }
        }
        if failures.len() == self.files.len()
            && let Some((name, error)) = failures.pop()
        {
            return Err(if self.files.len() == 1 {
                error
            } else {
                error.context(format!("{name} and the other files failed"))
            });
        }
        result.failed = failures.len();
        for (name, error) in failures {
            result = result.toned(name, format!("{error:#}"), Tone::Bad);
        }
        Ok(result)
    }

    /// Reports progress within the file that [`Self::each`] is currently handling.
    pub fn file_progress(&self, file: &Path, fraction: f32) {
        let index = self.files.iter().position(|f| f == file).unwrap_or(0);
        self.monitor.progress((index as f32 + fraction.clamp(0.0, 1.0)) / self.files.len().max(1) as f32);
    }
}

#[cfg(test)]
impl Job {
    /// A job without files that saves into `folder`.
    pub fn for_test(tool: &str, settings: &[(&str, &str)], folder: &Path) -> Self {
        let tool = crate::catalog::find(tool).unwrap();
        let settings = settings.iter().map(|(key, value)| (*key, value.to_string()));
        Self {
            files: Vec::new(),
            text: String::new(),
            settings: tool.settings(settings).unwrap(),
            out: OutputDir::new(folder),
            monitor: Monitor::default(),
            preview: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(files: &[&str]) -> Job {
        Job {
            files: files.iter().map(PathBuf::from).collect(),
            text: String::new(),
            settings: Settings::default(),
            out: OutputDir::new("/nonexistent"),
            monitor: Monitor::default(),
            preview: false,
        }
    }

    #[test]
    fn one_bad_file_does_not_stop_the_batch() {
        let output = job(&["good", "bad"])
            .each(|file| {
                if file == Path::new("bad") { bail!("broken") } else { Ok(Output::files([file.to_owned()])) }
            })
            .unwrap();
        assert_eq!(output.files, [PathBuf::from("good")]);
        assert_eq!((output.rows[0].label.as_str(), output.rows[0].value.as_str()), ("bad", "broken"));
        assert_eq!(output.failed, 1);
        assert!(job(&["a", "b"]).each(|_| bail!("broken")).is_err());
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path().join("run"));
        assert!(!dir.path().join("run").exists());
        let first = out.file("a.txt").unwrap();
        fs::write(&first, "").unwrap();
        assert_eq!(out.file("a.txt").unwrap(), dir.path().join("run/a 2.txt"));
        assert_eq!(out.file("a.txt").unwrap(), dir.path().join("run/a 3.txt"), "given out twice");
    }

    #[test]
    fn only_finished_results_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut job = job(&["good", "bad", "good", "good"]);
        job.out = OutputDir::new(dir.path().join("run"));
        let output = job.each_at_once(|file| {
            let out = job.out.named_after(file, "txt")?;
            fs::write(&out, "")?;
            if file == Path::new("bad") { bail!("broken") } else { Ok(Output::files([out])) }
        });
        job.out.clean_up();
        let mut files = output.unwrap().files;
        assert!(files.iter().all(|file| file.exists()));
        files.sort();
        files.dedup();
        assert_eq!((files.len(), fs::read_dir(dir.path().join("run")).unwrap().count()), (3, 3));
        // A folder that was there before stays, also when it is empty.
        for (folder, stays) in [("new", false), ("run", true)] {
            fs::remove_dir_all(dir.path().join("run")).unwrap();
            fs::create_dir(dir.path().join("run")).unwrap();
            let out = OutputDir::new(dir.path().join(folder));
            fs::write(out.file("half").unwrap(), "").unwrap();
            out.clean_up();
            assert_eq!(dir.path().join(folder).exists(), stays);
        }
    }

    fn shell(script: &str) -> Command {
        let mut shell = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        // The shell of Windows joins commands with another sign.
        let script = if cfg!(windows) { script.replace(';', "&") } else { script.to_owned() };
        shell.args([if cfg!(windows) { "/c" } else { "-c" }, &script]);
        shell
    }

    #[test]
    fn cancelling_kills_the_program() {
        let monitor = Monitor::default();
        let watcher = monitor.clone();
        let start = std::time::Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            watcher.cancel();
        });
        // The program that takes long is one that the shell started.
        let mut slow = shell(if cfg!(windows) { "ping -n 6 127.0.0.1" } else { "sleep 5; true" });
        assert!(monitor.exec(&mut slow).unwrap_err().is::<Cancelled>());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_failure_shows_the_last_lines() {
        let error = Monitor::default().exec(&mut shell("(echo why)>&2; exit 1")).unwrap_err();
        assert_eq!(error.to_string(), "why");
    }
}
