//! The tools, grouped the way the app shows them.

use anyhow::Result;

use crate::{engine::command, job::Monitor};

pub mod apps;
pub mod archive;
pub mod audio;
pub mod clipboard;
pub mod color;
pub mod data;
pub mod developer;
pub mod diff;
pub mod disks;
pub mod docs;
pub mod duplicates;
pub mod files;
pub mod forms;
pub mod generate;
pub mod geo;
pub mod images;
pub mod inspect;
pub mod links;
pub mod llm;
pub mod media;
pub mod network;
pub mod ocr;
pub mod office;
pub mod organize;
pub mod overlay;
pub mod pdf;
pub mod power;
pub mod qr;
pub mod recorder;
pub mod redact;
pub mod rename;
mod report;
pub mod scan;
pub mod secrets;
pub mod speech;
pub mod storage;
pub mod system;
pub mod text;
pub mod translate;
pub mod video;
pub mod vision;
pub mod web;
pub mod word;

#[cfg_attr(target_os = "linux", path = "linux/mod.rs")]
#[cfg_attr(windows, path = "windows/mod.rs")]
pub(crate) mod platform;

pub use platform::{desktop, display, fix, keyboard, permissions, startup};

/// What the desktop calls the place for deleted files.
pub const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// `1 file` or `3,200 files`.
pub fn counted(count: usize, thing: &str) -> String {
    let digits = count.to_string();
    let mut number = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            number.push(',');
        }
        number.push(digit);
    }
    format!("{number} {thing}{}", if count == 1 { "" } else { "s" })
}

/// `1.4 MB`, in the decimal units file managers use.
pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["bytes", "kB", "MB", "GB"] {
        if value < 1000.0 {
            return if unit == "bytes" { format!("{bytes} bytes") } else { format!("{value:.1} {unit}") };
        }
        value /= 1000.0;
    }
    format!("{value:.1} TB")
}

/// Runs a quick program and returns what it printed.
pub fn output(program: &str, args: &[&str]) -> Result<String> {
    let bytes = Monitor::default().exec(command(program).args(args).env("LC_ALL", "C"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
