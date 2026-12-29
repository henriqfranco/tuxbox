//! Everything that works in a way of its own on Linux.

use std::{
    fs,
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use anyhow::{Context, Result};
use rustix::{
    fs::getxattr,
    process::{Pid, Signal, kill_process},
};

use crate::engine::command;

pub mod apps;
pub mod desktop;
pub mod disks;
pub mod display;
pub mod fix;
pub mod keyboard;
pub mod network;
pub mod permissions;
pub mod power;
pub mod recorder;
pub mod startup;
pub mod storage;

/// The page that a file was downloaded from, and the address of the file, as recorded by the browser.
pub fn origin(file: &Path) -> [Option<String>; 2] {
    ["user.xdg.referrer.url", "user.xdg.origin.url"].map(|name| {
        let mut bytes = vec![0; 4096];
        let length = getxattr(file, name, &mut bytes[..]).ok()?;
        String::from_utf8(bytes[..length].to_vec()).ok()
    })
}

/// Ends what a program started, and what that started, which would go on without it here.
pub fn end_helpers(child: &Child) {
    fn end(id: u32) {
        // Each thread has a list of its own.
        let threads = fs::read_dir(format!("/proc/{id}/task")).into_iter().flatten().flatten();
        let lists = threads.filter_map(|thread| fs::read_to_string(thread.path().join("children")).ok());
        let children = lists.collect::<String>();
        for child in children.split_whitespace().filter_map(|id| id.parse().ok()) {
            end(child);
            if let Some(child) = Pid::from_raw(child as i32) {
                kill_process(child, Signal::KILL).ok();
            }
        }
    }
    end(child.id());
}

pub fn tar() -> Command {
    command("tar")
}

/// Starts a browser and returns the ends of the pipes for talking to it. Here it brings a profile of its own.
pub fn start_browser(browser: &Path, args: &[&str], _: &Path) -> Result<(Child, ChildStdin, ChildStdout)> {
    // The browser talks through the files 3 and 4, so a shell connects them to our pipes.
    let mut shell = command("sh");
    shell.args(["-c", "exec \"$0\" \"$@\" 3<&0 4>&1 </dev/null >/dev/null"]).arg(browser).args(args);
    shell.arg("about:blank").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = shell.spawn()?;
    let input = child.stdin.take().context("stdin is piped")?;
    let output = child.stdout.take().context("stdout is piped")?;
    Ok((child, input, output))
}
