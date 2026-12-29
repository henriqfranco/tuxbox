//! Finding out why a downloaded app doesn't open.

use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use rustix::fs::{StatVfsMountFlags, statvfs};

use super::apps::{desktop_entry, program};
use crate::{
    engine::{command, which},
    job::{Job, Output, extension},
    tools::{report::Report, size},
};

#[derive(Debug, PartialEq)]
enum Kind {
    AppImage,
    Program,
    Script,
    Shortcut,
    Package(&'static str),
    Other,
}

fn kind(file: &Path, start: &[u8]) -> Kind {
    match (extension(file).as_str(), start) {
        (_, [0x7f, b'E', b'L', b'F', _, _, _, _, b'A', b'I', ..]) => Kind::AppImage,
        (_, [0x7f, b'E', b'L', b'F', ..]) => Kind::Program,
        (_, [b'#', b'!', ..]) => Kind::Script,
        ("desktop", _) => Kind::Shortcut,
        ("deb", _) => Kind::Package("a Debian package"),
        ("rpm", _) => Kind::Package("an RPM package"),
        ("flatpakref" | "flatpak", _) => Kind::Package("a Flatpak"),
        ("snap", _) => Kind::Package("a Snap"),
        ("exe" | "msi", _) => Kind::Package("a Windows program, which needs Wine"),
        ("dmg" | "pkg", _) => Kind::Package("a Mac app, which can’t run on Linux"),
        _ => Kind::Other,
    }
}

/// The processor a program was built for, from its header.
fn architecture(start: &[u8]) -> Option<&'static str> {
    match u16::from_le_bytes([*start.get(18)?, *start.get(19)?]) {
        0x03 => Some("x86"),
        0x3e => Some("x86_64"),
        0x28 => Some("arm"),
        0xb7 => Some("aarch64"),
        0xf3 => Some("riscv64"),
        _ => None,
    }
}

fn missing_libraries(file: &Path) -> Vec<String> {
    // `ldd` only asks the system loader and doesn't start the program.
    let result = command("ldd").arg(file).env("LC_ALL", "C").output();
    let text = String::from_utf8_lossy(&result.map(|output| output.stdout).unwrap_or_default()).into_owned();
    text.lines()
        .filter_map(|line| line.trim().strip_suffix("=> not found"))
        .map(|name| name.trim().to_owned())
        .collect()
}

fn check(file: &Path, repair: bool) -> Result<Output> {
    let meta = file.metadata()?;
    if meta.is_dir() {
        bail!("Choose the app’s program file, not its folder");
    }
    let mut start = Vec::new();
    File::open(file)?.take(4096).read_to_end(&mut start)?;
    let kind = kind(file, &start);
    let mut report = Report::new(repair);

    let [_, origin] = super::origin(file);
    report.output = std::mem::take(&mut report.output)
        .row(
            "Downloaded from",
            origin.unwrap_or_else(|| "Not recorded. Only open it if you trust where you got it".into()),
        )
        .row("Size", size(meta.len()));

    match &kind {
        Kind::Package(what) => {
            report.output = std::mem::take(&mut report.output).row("Kind", format!("This is {what}"));
            let help = if matches!(extension(file).as_str(), "exe" | "msi" | "dmg" | "pkg") {
                "Look for a Linux version on the maker’s website."
            } else {
                "Packages are installed, not started. Open it with your software center."
            };
            return Ok(report.output.note(help));
        }
        Kind::Other => bail!("This isn’t a program, script or package"),
        _ => {}
    }

    if statvfs(file)?.f_flag.contains(StatVfsMountFlags::NOEXEC) {
        report.bad("Drive", "This drive doesn’t allow programs to run. Copy the app to your home folder");
    }
    let mode = meta.permissions().mode();
    if mode & 0o100 == 0 {
        report.fix("Permission", "The file isn’t allowed to run as a program", "it may run now", || {
            Ok(fs::set_permissions(file, fs::Permissions::from_mode(mode | (mode & 0o444) >> 2 | 0o100))?)
        })?;
    } else {
        report.good("Permission", "It may run as a program");
    }

    if matches!(kind, Kind::Program | Kind::AppImage) {
        match architecture(&start) {
            Some(built) if built == std::env::consts::ARCH => {
                report.good("Processor", format!("Made for {built}, like this computer"))
            }
            Some("x86") if std::env::consts::ARCH == "x86_64" => {
                if ["/lib/ld-linux.so.2", "/lib32/ld-linux.so.2"].iter().any(|path| Path::new(path).exists())
                {
                    report.good("Processor", "A 32-bit program, which this computer can run");
                } else {
                    report
                        .bad("Processor", "A 32-bit program. Install 32-bit support (libc6:i386 on Ubuntu)");
                }
            }
            Some(built) => report.bad(
                "Processor",
                format!(
                    "Made for {built}, but this computer is {}. Download the other version",
                    std::env::consts::ARCH
                ),
            ),
            None => report.bad("Processor", "Made for a processor this computer doesn’t have"),
        }
    }
    match kind {
        Kind::AppImage => {
            // Older AppImages open themselves with FUSE 2, which new distributions leave out.
            let has_fuse =
                ["/usr/lib", "/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu"]
                    .iter()
                    .any(|folder| Path::new(folder).join("libfuse.so.2").exists());
            if has_fuse {
                report.good("FUSE", "Installed");
            } else {
                let package = if which("apt-get").is_some() {
                    "libfuse2t64 (libfuse2 before Ubuntu 24.04)"
                } else if which("dnf").is_some() {
                    "fuse-libs"
                } else {
                    "fuse2"
                };
                report.bad("FUSE", format!("Most AppImages need it. Install {package}"));
            }
        }
        Kind::Program => match missing_libraries(file) {
            missing if missing.is_empty() => report.good("Libraries", "All there"),
            missing => report.bad(
                "Libraries",
                format!("Missing: {}. Search for these names in your software center", missing.join(", ")),
            ),
        },
        Kind::Script => {
            let line = start.split(|byte| *byte == b'\n').next().unwrap_or_default();
            let line = String::from_utf8_lossy(line).into_owned();
            if line.ends_with('\r') {
                report.fix(
                    "Line endings",
                    "The script was saved on Windows",
                    "the line endings are right now",
                    || {
                        let text = fs::read_to_string(file).context("The script isn’t text")?;
                        Ok(fs::write(file, text.replace("\r\n", "\n"))?)
                    },
                )?;
            }
            let mut words = line.trim_start_matches("#!").split_whitespace();
            let first = words.next().unwrap_or_default();
            let runner = if first.ends_with("/env") {
                words.find(|word| !word.starts_with('-')).unwrap_or_default()
            } else {
                first
            };
            let exists =
                if runner.starts_with('/') { Path::new(runner).exists() } else { which(runner).is_some() };
            if exists {
                report.good("Runs with", runner)
            } else {
                report.bad("Runs with", format!("{runner}, which isn’t installed"))
            }
        }
        Kind::Shortcut => {
            let text = fs::read_to_string(file)?;
            let target = program(desktop_entry(&text).get("Exec").copied().unwrap_or_default());
            let exists =
                if target.starts_with('/') { Path::new(&target).exists() } else { which(&target).is_some() };
            if exists {
                report.good("Starts", target)
            } else {
                report.bad("Starts", format!("{target}, which doesn’t exist any more"))
            }
            if repair {
                // The file manager only opens shortcuts the user has allowed.
                command("gio").args(["set"]).arg(file).args(["metadata::trusted", "true"]).status().ok();
            }
        }
        _ => {}
    }
    Ok(report.finish())
}

pub fn run(job: &Job) -> Result<Output> {
    job.each(|file: &Path| check(&PathBuf::from(file), !job.preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Tone;

    #[test]
    fn repairs_a_script_from_windows() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\r\necho hi\r\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
        let bad = |output: &Output| {
            output
                .rows
                .iter()
                .filter(|row| row.tone == Tone::Bad)
                .map(|row| row.label.clone())
                .collect::<Vec<_>>()
        };
        let output = check(&script, false).unwrap();
        assert!(bad(&output).starts_with(&["Permission".into(), "Line endings".into()]));
        assert!(command(&script).output().is_err(), "checking changes nothing");
        check(&script, true).unwrap();
        assert_eq!(bad(&check(&script, false).unwrap()), Vec::<String>::new());
        assert_eq!(command(&script).output().unwrap().stdout, b"hi\n");
    }

    #[test]
    fn tells_programs_apart() {
        let mut appimage = b"\x7fELF\x02\x01\x01\0AI\x02".to_vec();
        appimage.resize(64, 0);
        appimage[18] = 0x3e;
        assert_eq!(
            (kind(Path::new("a"), &appimage), architecture(&appimage)),
            (Kind::AppImage, Some("x86_64"))
        );
        assert_eq!(kind(Path::new("a.txt"), b"hello"), Kind::Other);
    }
}
