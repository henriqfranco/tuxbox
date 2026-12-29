//! Watches the clipboard and keeps the history, if you turned that on.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Cursor,
    path::{Path, PathBuf},
    thread,
};

use anyhow::Result;
use gpui::{App, AppContext, ClipboardItem, Context, Entity, Global};
use image::{ImageFormat, RgbaImage};
use jiff::Timestamp;
use tuxbox_core::{
    engine::write_private,
    tools::{
        clipboard::{Clip, History, Kind, kind_of},
        links,
    },
};

use super::{AppState, clipboard, jobs::blocking, platform::clips::watch};

/// Tools that make secrets, which don't belong in a history.
const SECRET: [&str; 2] = ["password-generator", "jwt-decoder"];

enum Copied {
    Text(String),
    Files(Vec<PathBuf>),
    Image(RgbaImage),
}

fn read() -> Option<Copied> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    if let Ok(files) = clipboard.get().file_list()
        && !files.is_empty()
    {
        return Some(Copied::Files(files));
    }
    if let Ok(text) = clipboard.get_text() {
        return Some(Copied::Text(text));
    }
    let image = clipboard.get_image().ok()?;
    let (width, height) = (image.width as u32, image.height as u32);
    RgbaImage::from_raw(width, height, image.bytes.into_owned()).map(Copied::Image)
}

/// Saves a copied picture where only this user can see it, but only once however often it is copied.
fn save_picture(folder: &Path, image: &RgbaImage) -> Result<String> {
    let mut hasher = DefaultHasher::new();
    image.hash(&mut hasher);
    let file = folder.join(format!("{:016x}.png", hasher.finish()));
    if !file.exists() {
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, ImageFormat::Png)?;
        write_private(&file, png.get_ref())?;
    }
    Ok(file.display().to_string())
}

pub struct Clips {
    pub history: History,
    is_watching: bool,
}

struct Shared(Entity<Clips>);

impl Global for Shared {}

impl Clips {
    pub fn init(cx: &mut App) {
        let clips = cx.new(|_| Self { history: History::open(), is_watching: false });
        cx.set_global(Shared(clips.clone()));
        clips.update(cx, Self::start);
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<Shared>().0.clone()
    }

    /// Starts to watch, if a setting needs it.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let config = &AppState::global(cx).config;
        if self.is_watching || !(config.clipboard_history || config.clean_copied_links) {
            return;
        }
        self.is_watching = true;
        let (send, copied) = async_channel::unbounded();
        thread::spawn(move || {
            let watched = watch(|| read().is_none_or(|content| send.send_blocking(content).is_ok()));
            if let Err(error) = watched {
                eprintln!("The clipboard can’t be watched: {error:#}");
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(content) = copied.recv().await {
                if this.update(cx, |this, cx| this.take(content, cx)).is_err() {
                    return;
                }
            }
            this.update(cx, |this, _| this.is_watching = false).ok();
        })
        .detach();
    }

    fn take(&mut self, copied: Copied, cx: &mut Context<Self>) {
        let state = AppState::global(cx);
        let config = &state.config;
        let (keep, clean) = (config.clipboard_history, config.clean_copied_links);
        if let Copied::Text(text) = &copied
            && clean
            && kind_of(text) == Kind::Link
        {
            let (cleaned, _) = links::clean_text(text, false);
            if cleaned != *text {
                // This arrives here again as the next copy.
                return cx.write_to_clipboard(ClipboardItem::new_string(cleaned));
            }
        }
        let is_ours = cx.active_window().is_some() && state.shown.is_some_and(|tool| SECRET.contains(&tool));
        if !keep || is_ours {
            return;
        }
        let (kind, content) = match copied {
            Copied::Text(text) => (kind_of(&text), text),
            Copied::Files(files) => {
                let files: Vec<_> = files.iter().map(|file| file.display().to_string()).collect();
                (Kind::Files, files.join("\n"))
            }
            Copied::Image(image) => {
                let folder = self.history.pictures();
                // Packing a large picture takes a moment.
                let saving = cx.spawn(async move |this, cx| {
                    if let Ok(file) = blocking(move || save_picture(&folder, &image)).await {
                        this.update(cx, |this, cx| this.add(Kind::Image, file, cx)).ok();
                    }
                });
                return saving.detach();
            }
        };
        self.add(kind, content, cx);
    }

    fn add(&mut self, kind: Kind, content: String, cx: &mut Context<Self>) {
        if self.history.add(kind, content, Timestamp::now()) {
            self.prune(cx);
        }
    }

    /// Applies the limits and saves.
    pub fn prune(&mut self, cx: &mut Context<Self>) {
        let config = &AppState::global(cx).config;
        self.history.prune(config.clipboard_most, config.clipboard_days, Timestamp::now());
        self.save(cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.history.save() {
            eprintln!("The clipboard history couldn’t be saved: {error:#}");
        }
        cx.notify();
    }
}

/// Puts a clip back on the clipboard.
pub fn copy(clip: &Clip, cx: &mut App) -> Result<()> {
    match clip.kind {
        Kind::Image => clipboard::set_image(&image::open(&clip.content)?.into_rgba8()),
        Kind::Files => {
            // Some apps copy addresses such as file:///home/ana/a.pdf as text.
            let path = |line: &str| match url::Url::parse(line).ok().and_then(|url| url.to_file_path().ok()) {
                Some(path) => path,
                None => PathBuf::from(line),
            };
            clipboard::set_files(&clip.content.lines().map(path).collect::<Vec<_>>())
        }
        Kind::Text | Kind::Link | Kind::Color => {
            cx.write_to_clipboard(ClipboardItem::new_string(clip.content.clone()));
            Ok(())
        }
    }
}
