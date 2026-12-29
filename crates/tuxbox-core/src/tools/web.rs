//! Web pages as pictures and PDFs, made with the browser that is already installed.

use std::{
    io::{BufRead, BufReader, Write},
    process::Child,
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use image::DynamicImage;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

use super::platform::start_browser;
use crate::{engine::CHROMIUM, job::Monitor};

/// Pages can go on without end.
const TALLEST: f64 = 20_000.0;
const PATIENCE: Duration = Duration::from_secs(30);

/// Scrolls to the end so that pictures load, goes back up and returns the height.
const UNROLL: &str = "(async () => {
    const wait = time => new Promise(done => setTimeout(done, time));
    for (let y = 0; y < Math.min(document.documentElement.scrollHeight, 20000); y += innerHeight) {
        scrollTo(0, y); await wait(80);
    }
    scrollTo(0, 0); await wait(400);
    return document.documentElement.scrollHeight;
})()";

/// Reads a web address as people type it.
pub fn address(text: &str) -> Result<Url> {
    let text = text.trim();
    let full = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = Url::parse(&full).with_context(|| format!("{text} is not a web address"))?;
    ensure!(matches!(url.scheme(), "http" | "https"), "{text} is not a web address");
    Ok(url)
}

/// A browser that takes commands as JSON, each ended by a zero byte.
struct Browser<'a> {
    child: Child,
    /// Closing this ends the browser.
    input: Option<Box<dyn Write + Send>>,
    answers: Receiver<Value>,
    session: Option<String>,
    count: u64,
    monitor: &'a Monitor,
    /// Goes away after the browser.
    _profile: TempDir,
}

impl Drop for Browser<'_> {
    fn drop(&mut self) {
        // A browser in a snap can refuse to be killed, but it leaves when nobody is listening.
        self.input = None;
        let started = Instant::now();
        // On Windows, only a browser that leaves by itself takes its helpers with it and lets go of its files.
        while cfg!(windows)
            && started.elapsed() < Duration::from_secs(3)
            && matches!(self.child.try_wait(), Ok(None))
        {
            thread::sleep(Duration::from_millis(50));
        }
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

impl<'a> Browser<'a> {
    fn start(monitor: &'a Monitor) -> Result<Self> {
        let profile = tempfile::tempdir()?;
        let args =
            ["--headless", "--disable-gpu", "--no-first-run", "--hide-scrollbars", "--remote-debugging-pipe"];
        let (child, input, output) = start_browser(&CHROMIUM.path()?, &args, profile.path())?;
        let input: Option<Box<dyn Write + Send>> = Some(Box::new(input));
        let (send, answers) = channel();
        thread::spawn(move || {
            for message in BufReader::new(output).split(0).map_while(Result::ok) {
                let Ok(message) = serde_json::from_slice(&message) else { continue };
                if send.send(message).is_err() {
                    break;
                }
            }
        });
        let mut this = Self { child, input, answers, session: None, count: 0, monitor, _profile: profile };
        let page = this.call("Target.createTarget", json!({ "url": "about:blank" }))?;
        let params = json!({ "targetId": page["targetId"], "flatten": true });
        this.session = this.call("Target.attachToTarget", params)?["sessionId"].as_str().map(str::to_owned);
        Ok(this)
    }

    /// Opens a page, waits until everything is there and returns its height.
    fn open(&mut self, address: &Url) -> Result<f64> {
        self.monitor.message("Opening the page");
        let opened = self.call("Page.navigate", json!({ "url": address.as_str() }))?;
        if let Some(error) = opened["errorText"].as_str() {
            let is_snap = CHROMIUM.path().is_ok_and(|path| path.starts_with("/snap"));
            let hint = match address.scheme() {
                "file" if is_snap => {
                    ". Your browser is a snap, which only reads files in your home folder that aren’t hidden"
                }
                _ => "",
            };
            bail!("The browser couldn’t open this page: {error}{hint}");
        }
        let started = Instant::now();
        // Some pages never finish loading, but show everything long before.
        while self.evaluate("document.readyState")? != "complete" && started.elapsed() < PATIENCE / 2 {
            thread::sleep(Duration::from_millis(100));
        }
        Ok(self.evaluate(UNROLL)?.as_f64().unwrap_or(800.0).clamp(1.0, TALLEST))
    }

    /// Calls a method that answers with a file.
    fn data(&mut self, method: &str, params: Value) -> Result<Vec<u8>> {
        let answer = self.call(method, params)?;
        Ok(BASE64_STANDARD.decode(answer["data"].as_str().context("The browser gave no result")?)?)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.count += 1;
        let mut message = json!({ "id": self.count, "method": method, "params": params });
        if let Some(session) = &self.session {
            message["sessionId"] = session.as_str().into();
        }
        let input = self.input.as_mut().context("stdin is piped")?;
        input.write_all(format!("{message}\0").as_bytes())?;
        let started = Instant::now();
        loop {
            self.monitor.check()?;
            match self.answers.recv_timeout(Duration::from_millis(100)) {
                Ok(mut answer) if answer["id"] == self.count => {
                    if let Some(error) = answer["error"]["message"].as_str() {
                        bail!("The browser said: {error}");
                    }
                    return Ok(answer["result"].take());
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    ensure!(started.elapsed() < PATIENCE, "The browser took too long to answer");
                }
                Err(RecvTimeoutError::Disconnected) => bail!("The browser closed too early"),
            }
        }
    }

    fn evaluate(&mut self, script: &str) -> Result<Value> {
        let params = json!({ "expression": script, "awaitPromise": true, "returnByValue": true });
        Ok(self.call("Runtime.evaluate", params)?["result"]["value"].take())
    }
}

/// The page from top to bottom in a window of `width` pixels, with `scale` pixels for each.
pub fn picture(address: &Url, width: u32, scale: f64, monitor: &Monitor) -> Result<DynamicImage> {
    let mut browser = Browser::start(monitor)?;
    let window = json!({ "width": width, "height": 800, "deviceScaleFactor": scale, "mobile": false });
    browser.call("Emulation.setDeviceMetricsOverride", window)?;
    let height = browser.open(address)?;
    monitor.message("Taking the picture");
    let clip = json!({ "x": 0, "y": 0, "width": width, "height": height, "scale": 1 });
    let params = json!({ "format": "png", "captureBeyondViewport": true, "clip": clip });
    Ok(image::load_from_memory(&browser.data("Page.captureScreenshot", params)?)?)
}

/// The page as a PDF, on the paper that it asks for.
pub fn pdf(address: &Url, monitor: &Monitor) -> Result<Vec<u8>> {
    let mut browser = Browser::start(monitor)?;
    browser.open(address)?;
    browser.data("Page.printToPDF", json!({ "printBackground": true, "preferCSSPageSize": true }))
}

#[cfg(test)]
mod tests {
    use std::{io::Read, net::TcpListener};

    use super::*;

    #[test]
    fn reads_typed_addresses() {
        assert_eq!(address(" example.com/a ").unwrap().as_str(), "https://example.com/a");
        assert!(address("file:///etc/passwd").is_err());
        assert!(address("a b").is_err());
    }

    #[test]
    fn takes_in_the_whole_page() {
        if CHROMIUM.command().is_err() {
            return;
        }
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        thread::spawn(move || {
            let page = "<body style='margin:0'><div style='height:100vh;background:#f00'></div>\
                        <div style='height:3000px;background:#00f'></div>";
            for mut stream in server.incoming().flatten() {
                let _ = stream.read(&mut [0; 4096]);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/html\r\n",
                    page.len()
                );
                stream.write_all(format!("{head}Connection: close\r\n\r\n{page}").as_bytes()).ok();
            }
        });
        let url = address(&url).unwrap();
        assert!(pdf(&url, &Monitor::default()).unwrap().starts_with(b"%PDF"));
        let shot = picture(&url, 600, 1.0, &Monitor::default()).unwrap().into_rgb8();
        assert_eq!(shot.dimensions(), (600, 3800));
        assert_eq!((shot.get_pixel(5, 795).0, shot.get_pixel(5, 805).0), ([255, 0, 0], [0, 0, 255]));
    }
}
