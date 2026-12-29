//! `tuxbox.com`, which terminals find before `tuxbox.exe`. They don't wait for programs with windows, so this one does.

use std::{
    env,
    process::{Command, exit},
};

fn main() {
    let program = env::current_exe().expect("Windows knows where this program is").with_extension("exe");
    match Command::new(&program).args(env::args_os().skip(1)).status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("{} didn’t start: {error}", program.display());
            exit(1);
        }
    }
}
