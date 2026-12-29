//! The well-known programs and models that do the heavy lifting, and how to get them.

use std::{
    env,
    ffi::OsStr,
    fmt, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::SyncSender,
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::job::Monitor;
#[cfg(windows)]
use crate::tools::platform;

/// An installed program, found by name.
#[derive(Debug, PartialEq, Eq)]
pub struct Engine {
    pub name: &'static str,
    /// Names the program goes by. The first one found wins.
    programs: &'static [&'static str],
    apt: &'static [&'static str],
    dnf: &'static [&'static str],
    pacman: &'static [&'static str],
    windows: OnWindows,
}

/// How Windows gets a program, and where to find it then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnWindows {
    source: Source,
    /// Folders inside the places for programs, for those that don't add themselves to the `PATH`.
    /// `*` stands for any folder.
    folders: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Winget(&'static str),
    /// Files from the makers, for programs that winget doesn't have.
    Zip(Model),
    Setup(Model),
    /// Only Linux needs it.
    None,
}

const fn winget(id: &'static str, folders: &'static [&'static str]) -> OnWindows {
    OnWindows { source: Source::Winget(id), folders }
}

const NOT_ON_WINDOWS: OnWindows = OnWindows { source: Source::None, folders: &[] };

pub static FFMPEG: Engine = Engine {
    name: "FFmpeg",
    programs: &["ffmpeg"],
    apt: &["ffmpeg"],
    dnf: &["ffmpeg-free"],
    pacman: &["ffmpeg"],
    windows: winget("Gyan.FFmpeg", &[]),
};
pub static FFPROBE: Engine = Engine { programs: &["ffprobe"], ..FFMPEG };
pub static FFPLAY: Engine = Engine { programs: &["ffplay"], ..FFMPEG };
pub static MAGICK: Engine = Engine {
    name: "ImageMagick",
    programs: &["magick"],
    apt: &["imagemagick"],
    dnf: &["ImageMagick"],
    pacman: &["imagemagick"],
    windows: winget("ImageMagick.ImageMagick", &[]),
};
pub static PDFTOPPM: Engine = Engine {
    name: "Poppler",
    programs: &["pdftoppm"],
    apt: &["poppler-utils"],
    dnf: &["poppler-utils"],
    pacman: &["poppler"],
    windows: winget("oschwartz10612.Poppler", &[]),
};
pub static PDFTOTEXT: Engine = Engine { programs: &["pdftotext"], ..PDFTOPPM };
pub static PDFTOHTML: Engine = Engine { programs: &["pdftohtml"], ..PDFTOPPM };
pub static PDFTOCAIRO: Engine = Engine { programs: &["pdftocairo"], ..PDFTOPPM };
pub static GHOSTSCRIPT: Engine = Engine {
    name: "Ghostscript",
    programs: &["gs", "gswin64c"],
    apt: &["ghostscript"],
    dnf: &["ghostscript"],
    pacman: &["ghostscript"],
    windows: OnWindows {
        source: Source::Setup(Model {
            name: "Ghostscript installer",
            file: "gs10081w64.exe",
            url: "https://github.com/ArtifexSoftware/ghostpdl-downloads/releases/download/gs10081/gs10081w64.exe",
            megabytes: 65,
            sha256: "e661bfbbbbbd3935a5b6f26dd5e5856e3b1434288178a1132be1cdd5fc28adb8",
        }),
        folders: &["gs/*/bin"],
    },
};
pub static TESSERACT: Engine = Engine {
    name: "Tesseract",
    programs: &["tesseract"],
    apt: &["tesseract-ocr"],
    dnf: &["tesseract"],
    pacman: &["tesseract", "tesseract-data-eng"],
    windows: winget("tesseract-ocr.tesseract", &["Tesseract-OCR"]),
};
pub static LIBREOFFICE: Engine = Engine {
    name: "LibreOffice",
    programs: &["soffice", "libreoffice"],
    apt: &["libreoffice-writer", "libreoffice-calc", "libreoffice-impress"],
    dnf: &["libreoffice-writer", "libreoffice-calc", "libreoffice-impress"],
    pacman: &["libreoffice-fresh"],
    windows: winget("TheDocumentFoundation.LibreOffice", &["LibreOffice/program"]),
};
pub static CHROMIUM: Engine = Engine {
    name: "Chromium",
    programs: &[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "chrome",
        "msedge",
        "brave",
    ],
    apt: &["chromium"],
    dnf: &["chromium"],
    pacman: &["chromium"],
    windows: winget(
        "Google.Chrome",
        &[
            "Google/Chrome/Application",
            "Microsoft/Edge/Application",
            "BraveSoftware/Brave-Browser/Application",
        ],
    ),
};
pub static YT_DLP: Engine = Engine {
    name: "yt-dlp",
    programs: &["yt-dlp"],
    apt: &["yt-dlp"],
    dnf: &["yt-dlp"],
    pacman: &["yt-dlp"],
    windows: winget("yt-dlp.yt-dlp", &[]),
};
pub static WHISPER: Engine = Engine {
    name: "whisper.cpp",
    programs: &["whisper-cli", "whisper-cpp"],
    apt: &["whisper.cpp"],
    dnf: &["whisper-cpp"],
    pacman: &["whisper.cpp"],
    windows: OnWindows {
        source: Source::Zip(Model {
            name: "whisper.cpp",
            file: "whisper-bin-x64.zip",
            url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip",
            megabytes: 9,
            sha256: "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b",
        }),
        folders: &["whisper.cpp/Release", "whisper.cpp"],
    },
};
pub static ESPEAK: Engine = Engine {
    name: "eSpeak NG",
    programs: &["espeak-ng"],
    apt: &["espeak-ng"],
    dnf: &["espeak-ng"],
    pacman: &["espeak-ng"],
    windows: winget("eSpeak-NG.eSpeak-NG", &["eSpeak NG"]),
};
pub static DDCUTIL: Engine = Engine {
    name: "ddcutil",
    programs: &["ddcutil"],
    apt: &["ddcutil"],
    dnf: &["ddcutil"],
    pacman: &["ddcutil"],
    windows: NOT_ON_WINDOWS,
};
pub static SEVENZIP: Engine = Engine {
    name: "7-Zip",
    programs: &["7z", "7zz"],
    apt: &["7zip"],
    dnf: &["7zip"],
    pacman: &["7zip"],
    windows: winget("7zip.7zip", &["7-Zip"]),
};
pub static GSTREAMER: Engine = Engine {
    name: "GStreamer",
    programs: &["gst-launch-1.0"],
    apt: &[
        "gstreamer1.0-tools",
        "gstreamer1.0-pipewire",
        "gstreamer1.0-pulseaudio",
        "gstreamer1.0-plugins-base",
        "gstreamer1.0-plugins-good",
    ],
    dnf: &["gstreamer1", "pipewire-gstreamer", "gstreamer1-plugins-base", "gstreamer1-plugins-good"],
    pacman: &["gstreamer", "gst-plugin-pipewire", "gst-plugins-base", "gst-plugins-good"],
    windows: NOT_ON_WINDOWS,
};

/// One entry per package, for the settings screen.
pub static ALL: &[&Engine] = &[
    &FFMPEG,
    &MAGICK,
    &PDFTOPPM,
    &GHOSTSCRIPT,
    &TESSERACT,
    &LIBREOFFICE,
    &CHROMIUM,
    &YT_DLP,
    &WHISPER,
    &ESPEAK,
    &SEVENZIP,
    #[cfg(target_os = "linux")]
    &DDCUTIL,
    #[cfg(target_os = "linux")]
    &GSTREAMER,
];

/// Finds an executable on the `PATH`.
#[cfg(target_os = "linux")]
pub fn which(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    env::split_paths(&env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| {
        path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

/// Finds a program on the `PATH`, also when it was installed after this one started.
#[cfg(windows)]
pub fn which(program: &str) -> Option<PathBuf> {
    let own = env::var_os("PATH").unwrap_or_default();
    let now = platform::saved_path();
    env::split_paths(&own).chain(env::split_paths(&now)).find_map(|dir| in_folder(&dir, program))
}

#[cfg(windows)]
fn in_folder(folder: &Path, program: &str) -> Option<PathBuf> {
    let files = ["exe", "cmd"].map(|extension| folder.join(format!("{program}.{extension}")));
    // Programs from the Store are links that can be started, but not followed.
    files.into_iter().find(|file| fs::symlink_metadata(file).is_ok_and(|meta| !meta.is_dir()))
}

/// Starts a program without a console window of its own.
#[cfg_attr(not(windows), expect(unused_mut))]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    }
    command
}

impl Engine {
    pub fn path(&'static self) -> Result<PathBuf, Missing> {
        let found = self.programs.iter().find_map(|name| which(name));
        #[cfg(windows)]
        let found = found.or_else(|| self.in_its_folders());
        found.ok_or(Missing(Requirement::Engine(self)))
    }

    pub fn command(&'static self) -> Result<Command, Missing> {
        self.path().map(command)
    }

    #[cfg(target_os = "linux")]
    fn install(&self, monitor: &Monitor) -> Result<()> {
        let (manager, packages): (&[&str], _) = if which("apt-get").is_some() {
            (&["apt-get", "install", "-y"], self.apt)
        } else if which("dnf").is_some() {
            (&["dnf", "install", "-y"], self.dnf)
        } else if which("pacman").is_some() {
            (&["pacman", "-S", "--noconfirm"], self.pacman)
        } else {
            bail!("Install {} with your package manager, then try again", self.name)
        };
        monitor.message(format!("Installing {}", self.name));
        let install = || monitor.exec(command("pkexec").args(manager).args(packages)).map(drop);
        install().or_else(|error| {
            let text = error.to_string();
            let is_outdated = ["apt-get update", "404", "Unable to locate package"];
            if manager[0] != "apt-get" || !is_outdated.iter().any(|reason| text.contains(reason)) {
                return Err(error);
            }
            // The list of packages is too old, which happens on computers that are rarely updated.
            monitor.exec(command("pkexec").args(["apt-get", "update"]))?;
            install()
        })
    }

    #[cfg(windows)]
    fn in_its_folders(&self) -> Option<PathBuf> {
        let system = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].map(env::var_os);
        let places = system.into_iter().flatten().map(PathBuf::from).chain([data_dir().join("programs")]);
        let folders =
            places.flat_map(|place| self.windows.folders.iter().flat_map(move |f| expand(&place, f)));
        folders.into_iter().find_map(|dir| self.programs.iter().find_map(|name| in_folder(&dir, name)))
    }

    #[cfg(windows)]
    fn install(&self, monitor: &Monitor) -> Result<()> {
        match &self.windows.source {
            Source::Winget(id) => {
                monitor.message(format!("Installing {}", self.name));
                install_with_winget(id, monitor)
            }
            Source::Zip(model) => {
                let work = tempfile::tempdir()?;
                let file = fs::File::open(model.download(work.path(), monitor)?)?;
                zip::ZipArchive::new(file)?.extract(data_dir().join("programs").join(self.name))?;
                // Programs made with Microsoft's tools need these, and most computers have them.
                let system = PathBuf::from(env::var_os("SystemRoot").unwrap_or_default()).join("System32");
                if !system.join("msvcp140.dll").exists() {
                    install_with_winget("Microsoft.VCRedist.2015+.x64", monitor)?;
                }
                Ok(())
            }
            Source::Setup(model) => {
                let work = tempfile::tempdir()?;
                let file = model.download(work.path(), monitor)?;
                monitor.message(format!("Installing {}", self.name));
                platform::run_as_admin(&file, "/S")
            }
            Source::None => bail!("{} isn’t made for Windows", self.name),
        }
    }
}

/// The folders that `pattern` stands for. A `*` is any folder.
#[cfg(any(windows, test))]
fn expand(place: &Path, pattern: &str) -> Vec<PathBuf> {
    pattern.split('/').fold(vec![place.to_owned()], |found, part| match part {
        "*" => {
            let inside = found.iter().flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten());
            inside.map(|entry| entry.path()).collect()
        }
        part => found.into_iter().map(|dir| dir.join(part)).collect(),
    })
}

#[cfg(windows)]
pub(crate) fn install_with_winget(id: &str, monitor: &Monitor) -> Result<()> {
    let winget = which("winget").context("Get “App Installer” from the Microsoft Store, then try again")?;
    let mut install = command(winget);
    install.args(["install", "--id", id, "--exact", "--source", "winget", "--silent"]);
    install.args(["--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"]);
    monitor.exec(&mut install).map(drop)
}

/// A file that has to be downloaded once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub name: &'static str,
    file: &'static str,
    url: &'static str,
    pub megabytes: u64,
    sha256: &'static str,
}

pub static SPEECH_MODEL: Model = Model {
    name: "speech recognition model",
    file: "ggml-base.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin",
    megabytes: 148,
    sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
};
pub static CUTOUT_MODEL: Model = Model {
    name: "background removal model",
    file: "silueta.onnx",
    url: "https://github.com/danielgatis/rembg/releases/download/v0.0.0/silueta.onnx",
    megabytes: 44,
    sha256: "75da6c8d2f8096ec743d071951be73b4a8bc7b3e51d9a6625d63644f90ffeedb",
};

/// Where TuxBox keeps its own data, such as models and saved signatures.
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(env::temp_dir).join("tuxbox")
}

/// Replaces `file` in one step with one that only this user can read.
pub fn write_private(file: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let partial = file.with_extension("part");
    fs::remove_file(&partial).ok();
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    // On Windows, only you can read the folder.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&partial)?.write_all(bytes)?;
    Ok(fs::rename(partial, file)?)
}

impl Model {
    pub fn path(&'static self) -> Result<PathBuf, Missing> {
        let path = data_dir().join("models").join(self.file);
        if path.is_file() { Ok(path) } else { Err(Missing(Requirement::Model(self))) }
    }

    fn install(&self, monitor: &Monitor) -> Result<()> {
        let dir = data_dir().join("models");
        fs::create_dir_all(&dir)?;
        self.download(&dir, monitor).map(drop)
    }

    /// Saves the file in `folder`, once it is known to be the right one.
    fn download(&self, folder: &Path, monitor: &Monitor) -> Result<PathBuf> {
        // Goes away by itself unless it is kept.
        let mut partial = tempfile::NamedTempFile::new_in(folder)?;
        monitor.message(format!("Downloading the {}", self.name));
        let (url, mut hash, mut received) = (self.url, Sha256::new(), 0);
        let download = move |chunks: SyncSender<Vec<u8>>| {
            let mut body = ureq::get(url).call()?.into_body().into_reader();
            loop {
                let mut chunk = vec![0; 1 << 16];
                let n = body.read(&mut chunk)?;
                chunk.truncate(n);
                if n == 0 || chunks.send(chunk).is_err() {
                    return Ok(());
                }
            }
        };
        let result = monitor.receive(download, |chunk| {
            partial.write_all(&chunk)?;
            hash.update(&chunk);
            received += chunk.len() as u64;
            monitor.progress(received as f32 / (self.megabytes * 1_000_000) as f32);
            Ok(())
        });
        result.with_context(|| format!("Couldn’t download the {}", self.name))?;
        ensure!(
            hex(&hash.finalize()) == self.sha256,
            "The downloaded file is not the expected one. Try again"
        );
        let target = folder.join(self.file);
        partial.persist(&target)?;
        Ok(target)
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Engine(&'static Engine),
    Model(&'static Model),
}

impl Requirement {
    pub fn name(self) -> &'static str {
        match self {
            Self::Engine(engine) => engine.name,
            Self::Model(model) => model.name,
        }
    }

    /// Installs the package, after the system asks for permission, or downloads the model.
    pub fn install(self, monitor: &Monitor) -> Result<()> {
        match self {
            Self::Engine(engine) => engine.install(monitor),
            Self::Model(model) => model.install(monitor),
        }
    }
}

/// A tool can't run until this is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Missing(pub Requirement);

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            Requirement::Engine(engine) => {
                write!(f, "This tool needs {}, which isn’t installed", engine.name)
            }
            Requirement::Model(model) => {
                write!(f, "This tool needs the {}, a one-time {} MB download", model.name, model.megabytes)
            }
        }
    }
}

impl std::error::Error for Missing {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_folders_with_a_version_in_their_name() {
        let place = tempfile::tempdir().unwrap();
        let bin = place.path().join("gs").join("gs10.08.1").join("bin");
        fs::create_dir_all(&bin).unwrap();
        assert_eq!(expand(place.path(), "gs/*/bin"), [bin]);
        assert!(expand(place.path(), "none/*/bin").is_empty());
    }
}
