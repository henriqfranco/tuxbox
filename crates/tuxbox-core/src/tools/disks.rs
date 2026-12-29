//! Drive speed and removable drives.

use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::PathBuf,
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use rand::Rng;

use super::{platform::disks as platform, size, storage::space};
use crate::job::{Job, Output, Tone};

const BLOCK: usize = 4 << 20;

fn suits(write: f64) -> &'static str {
    match write {
        2000.0.. => "8K video editing, and anything else",
        600.0.. => "4K video editing with several layers, virtual machines and games",
        200.0.. => "4K video, large photo libraries and games",
        80.0.. => "HD video, backups and photos",
        _ => "Documents and backups that can take their time",
    }
}

pub fn speed_test(job: &Job) -> Result<Output> {
    let folder = match job.settings.get("folder") {
        "" => dirs::home_dir().context("You have no home folder")?,
        folder => PathBuf::from(folder),
    };
    let total = job.settings.number("size") as usize * 1_000_000_000 / BLOCK * BLOCK;
    let (_, free) = space(&folder)?;
    ensure!(free > total as u64 + 500_000_000, "There isn’t enough free space on this drive");
    let test = tempfile::Builder::new()
        .prefix(".tuxbox-speed-")
        .tempfile_in(&folder)
        .context("This folder can’t be written to")?;
    // Reading and writing past the memory cache needs aligned buffers. Some file systems can't do it at all.
    let direct = platform::open(test.path(), true).is_ok();
    let mut file = platform::open(test.path(), direct)?;
    let mut memory = vec![0; BLOCK + 4096];
    let start = memory.as_ptr().align_offset(4096);
    let block = &mut memory[start..start + BLOCK];
    // Random data, because some drives compress what they store.
    rand::rng().fill_bytes(block);

    let blocks = total / BLOCK;
    let megabytes = total as f64 / 1e6;
    let mut pass =
        |label: &str, offset: f32, step: &mut dyn FnMut(&mut File) -> std::io::Result<()>| -> Result<f64> {
            let begin = Instant::now();
            for index in 0..blocks {
                job.monitor.check()?;
                step(&mut file)?;
                if index % 8 == 7 {
                    let done = (index + 1) as f64 * BLOCK as f64 / 1e6;
                    job.monitor.message(format!("{label} {:.0} MB/s", done / begin.elapsed().as_secs_f64()));
                    job.monitor.progress(offset + index as f32 / blocks as f32 / 2.0);
                }
            }
            file.sync_data()?;
            let speed = megabytes / begin.elapsed().as_secs_f64();
            file.rewind()?;
            platform::forget(&file)?;
            Ok(speed)
        };
    let write = pass("Writing", 0.0, &mut |file| file.write_all(block))?;
    let read = pass("Reading", 0.5, &mut |file| file.read_exact(block))?;
    let output = Output::default()
        .row("Write", format!("{write:.0} MB/s"))
        .row("Read", format!("{read:.0} MB/s"))
        .row("Good for", suits(write.min(read)))
        .row("Free space", size(free));
    Ok(if direct {
        output
    } else {
        output.note("This file system always uses the memory cache, so the real speed may be lower.")
    })
}

/// The choices for the eject tool.
pub fn removable() -> Vec<(String, String)> {
    let drives = platform::drives();
    let all = match drives.len() {
        0 => "No drives connected".into(),
        count => format!("All drives ({count})"),
    };
    std::iter::once((String::new(), all))
        .chain(drives.into_iter().map(|drive| (drive.path, drive.name)))
        .collect()
}

pub fn eject(job: &Job) -> Result<Output> {
    let wanted = job.settings.get("disk");
    let drives: Vec<_> =
        platform::drives().into_iter().filter(|drive| wanted.is_empty() || drive.path == wanted).collect();
    if drives.is_empty() {
        return Ok(Output::default().note("There are no drives to eject."));
    }
    let mut result = Output::default();
    for drive in drives {
        job.monitor.check()?;
        job.monitor.message(format!("Ejecting {}", drive.name));
        result = match platform::eject(&drive) {
            Ok(()) => result.toned(drive.name, "Safe to unplug", Tone::Good),
            Err(error) => result.toned(drive.name, format!("{error:#}"), Tone::Bad),
        };
    }
    Ok(result)
}
