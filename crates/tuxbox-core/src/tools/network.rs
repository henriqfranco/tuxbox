//! Connection speed and saved Wi-Fi networks.

use std::{
    fs,
    io::{Read, Write},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

pub use super::platform::network::saved;
use super::{overlay, platform::network::wifi, qr};
use crate::{
    engine::data_dir,
    job::{Job, Monitor, Output, Tone, file_name},
};

const SERVER: &str = "https://speed.cloudflare.com";
const STREAMS: usize = 6;
const TEST: Duration = Duration::from_secs(8);
/// Connections speed up at first, which would make the result too low.
const WARM_UP: Duration = Duration::from_millis(1500);

/// Zeros that end when the test does.
struct Upload<'a> {
    left: u64,
    sent: &'a AtomicU64,
    stop: &'a AtomicBool,
}

impl Read for Upload<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("the test is over"));
        }
        let length = buffer.len().min(self.left as usize);
        buffer[..length].fill(0);
        self.left -= length as u64;
        self.sent.fetch_add(length as u64, Ordering::Relaxed);
        Ok(length)
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// The middle of several round trips, in milliseconds.
fn latency(agent: &ureq::Agent, tries: usize) -> Result<f64> {
    let mut times = Vec::new();
    // The first request also sets up the connection.
    for attempt in 0..=tries {
        let start = Instant::now();
        agent.get(format!("{SERVER}/__down?bytes=0")).call()?.body_mut().read_to_vec()?;
        if attempt > 0 {
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    times.sort_by(f64::total_cmp);
    Ok(times[times.len() / 2])
}

/// Megabits per second, and the round trip while the connection is busy.
fn measure(monitor: &Monitor, up: bool, start_at: f32) -> Result<(f64, f64)> {
    let (moved, stop) = (AtomicU64::new(0), AtomicBool::new(false));
    let (moved, stop) = (&moved, &stop);
    thread::scope(|scope| {
        for _ in 0..STREAMS {
            scope.spawn(move || {
                let agent = agent();
                let mut chunk = vec![0; 1 << 16];
                while !stop.load(Ordering::Relaxed) {
                    if up {
                        let mut body = Upload { left: 25_000_000, sent: moved, stop };
                        let sent =
                            agent.post(format!("{SERVER}/__up")).send(ureq::SendBody::from_reader(&mut body));
                        if sent.is_err() {
                            thread::sleep(Duration::from_millis(200));
                        }
                    } else if let Ok(response) = agent.get(format!("{SERVER}/__down?bytes=25000000")).call() {
                        let mut body = response.into_body().into_reader();
                        while let Ok(n @ 1..) = body.read(&mut chunk) {
                            moved.fetch_add(n as u64, Ordering::Relaxed);
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                        }
                    } else {
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            });
        }
        let busy = scope.spawn(|| {
            thread::sleep(WARM_UP);
            latency(&agent(), 5)
        });
        let start = Instant::now();
        let mut first = None;
        let mut speed = 0.0;
        while start.elapsed() < TEST && !monitor.is_cancelled() {
            thread::sleep(Duration::from_millis(100));
            let bytes = moved.load(Ordering::Relaxed);
            if start.elapsed() > WARM_UP {
                let (begin, already) = *first.get_or_insert((Instant::now(), bytes));
                let seconds: f64 = begin.elapsed().as_secs_f64();
                speed = if seconds > 0.1 { (bytes - already) as f64 * 8.0 / seconds / 1e6 } else { speed };
                monitor.message(format!("{} {speed:.0} Mbps", if up { "Upload" } else { "Download" }));
            }
            monitor.progress(start_at + start.elapsed().as_secs_f32() / TEST.as_secs_f32() * 0.45);
        }
        stop.store(true, Ordering::Relaxed);
        monitor.check()?;
        ensure!(speed > 0.0, "The test server didn’t answer. Check your connection and try again");
        Ok((speed, busy.join().expect("no panic").unwrap_or(0.0)))
    })
}

#[derive(Serialize, Deserialize)]
struct Past {
    time: jiff::Timestamp,
    down: f64,
    up: f64,
    latency: f64,
}

fn good_for(down: f64, up: f64, busy: f64) -> &'static str {
    match (down, up) {
        _ if busy > 400.0 => "Browsing. Calls and games may stutter while something else downloads",
        (100.0.., 20.0..) => "Several 4K streams, large uploads and calls at the same time",
        (25.0.., 5.0..) => "4K streaming and video calls",
        (8.0.., 2.0..) => "HD streaming and video calls",
        _ => "Browsing, email and music",
    }
}

pub fn speed_test(job: &Job) -> Result<Output> {
    let monitor = &job.monitor;
    monitor.message("Checking the connection");
    let idle = latency(&agent(), 7).context("Couldn’t reach the test server. Check your connection")?;
    monitor.progress(0.1);
    let (down, busy_down) = measure(monitor, false, 0.1)?;
    let (up, busy_up) = measure(monitor, true, 0.55)?;
    let busy = busy_down.max(busy_up).max(idle);

    let history = data_dir().join("speed-tests.jsonl");
    let past = fs::read_to_string(&history).unwrap_or_default();
    let result = Past { time: jiff::Timestamp::now(), down, up, latency: idle };
    fs::create_dir_all(data_dir())?;
    let mut file = fs::OpenOptions::new().create(true).append(true).open(history)?;
    writeln!(file, "{}", serde_json::to_string(&result)?)?;

    let mut output = Output::default()
        .row("Download", format!("{down:.1} Mbps"))
        .row("Upload", format!("{up:.1} Mbps"))
        .row("Latency", format!("{idle:.0} ms"))
        .toned(
            "Latency when busy",
            format!("{busy:.0} ms"),
            if busy > 400.0 { Tone::Bad } else { Tone::Plain },
        )
        .row("Good for", good_for(down, up, busy));
    for past in past.lines().rev().take(5).filter_map(|line| serde_json::from_str::<Past>(line).ok()) {
        let time = past.time.to_zoned_datetime(TimeZone::system()).strftime("%-d %b %Y, %H:%M").to_string();
        output =
            output.row(time, format!("{:.0} down, {:.0} up, {:.0} ms", past.down, past.up, past.latency));
    }
    Ok(output)
}

pub enum Password {
    None,
    /// The kind of security and the password that everyone uses.
    Shared(&'static str, String),
    /// Everyone signs in with an account.
    Personal,
}

pub struct Wifi {
    pub name: String,
    pub is_hidden: bool,
    pub password: Password,
}

pub fn wifi_password(job: &Job) -> Result<Output> {
    let id = match job.settings.get("network") {
        "" => saved().into_iter().next().context("There are no saved Wi-Fi networks on this computer")?.0,
        id => id.to_owned(),
    };
    let Wifi { name, is_hidden, password } = wifi(&id, &job.monitor)?;
    let (security, password) = match password {
        Password::None => ("nopass", String::new()),
        Password::Shared(security, password) => (security, password),
        Password::Personal => {
            return Ok(Output::default()
                .row("Network", name)
                .note("This network signs you in with an account, so there is no shared password."));
        }
    };
    ensure!(
        security == "nopass" || !password.is_empty(),
        "The password is only stored for another user, or was never saved"
    );
    let out = job.out.file(format!("{}.png", file_name(&name)))?;
    let code = qr::svg(&qr::wifi(&name, &password, security, is_hidden), "M", 1024, "#000000", "#ffffff")?;
    overlay::render(&code, 1024, 1024)?.save(&out)?;
    let output = Output::files([out]).row("Network", name);
    Ok(if password.is_empty() { output.row("Password", "None") } else { output.row("Password", password) }
        .note("Point a phone’s camera at the code to join."))
}
