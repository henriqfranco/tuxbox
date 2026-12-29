//! TuxBox: the desktop app, the command line and the MCP server in one program.
// Otherwise, Windows opens a terminal next to the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod agents;
mod cli;
mod config;
mod drafts;
mod mcp;
mod ui;
#[cfg(windows)]
mod windows;

use std::process::ExitCode;

#[cfg(target_os = "linux")]
use tuxbox_core::tools::keyboard;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["mcp"] => mcp::serve(),
        [] | ["open", ..] => {
            ui::parse_open(args.get(1..).unwrap_or_default()).map(|open| ui::run(Some(open)))
        }
        ["background"] => {
            ui::run(None);
            Ok(())
        }
        #[cfg(target_os = "linux")]
        [keyboard::HELPER, seconds, touchpad] => {
            keyboard::hold(seconds.parse().unwrap_or(0), touchpad == "true")
        }
        // For the installer, which can't change a long PATH without cutting it off.
        #[cfg(windows)]
        ["add-to-path"] => windows::set_in_path(true),
        #[cfg(windows)]
        ["clean-up"] => windows::set_in_path(false).and(ui::forget_login()),
        _ => {
            #[cfg(windows)]
            windows::attach_console();
            cli::run(&args)
        }
    };
    if let Err(error) = result {
        #[cfg(windows)]
        windows::attach_console();
        eprintln!("{error:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
