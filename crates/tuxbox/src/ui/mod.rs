//! The desktop app.

mod background;
mod board;
mod clipboard;
mod clips;
mod desktop;
mod fields;
mod home;
mod icons;
mod jobs;
mod pages;
mod paper;
mod picture;
#[cfg_attr(target_os = "linux", path = "linux/mod.rs")]
#[cfg_attr(windows, path = "windows/mod.rs")]
mod platform;
mod results;
mod screen;
mod screens;
mod search;
mod settings;
mod shell;
mod stage;
mod theme;
mod timeline;
mod tool_page;
mod widgets;

use std::{borrow::Cow, path::PathBuf};

use gpui::{
    AnyWindowHandle, App, AppContext, AssetSource, Bounds, Global, KeyBinding, QuitMode, SharedString, Task,
    WeakEntity, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::{Root, TitleBar};
use serde::{Deserialize, Serialize};
use tuxbox_core::{Job, Monitor, OutputDir, Settings, Tool, catalog, tools, update};

use crate::{config::Config, drafts::Drafts};

pub const APP_ID: &str = "io.github.henriqfranco.TuxBox";

/// What the app should show when it opens.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// Start with the search.
    pub search: bool,
    pub tool: Option<String>,
    pub files: Vec<PathBuf>,
}

impl Open {
    fn search() -> Self {
        Self { search: true, ..Self::default() }
    }

    fn clipboard() -> Self {
        Self { tool: Some("clipboard-history".into()), ..Self::default() }
    }
}

/// State that every screen can reach.
pub struct AppState {
    pub config: Config,
    pub drafts: Drafts,
    /// The tool on screen.
    pub shown: Option<&'static str>,
    window: Option<(AnyWindowHandle, WeakEntity<shell::Shell>)>,
    /// Listens to the shortcuts that work in every app.
    shortcuts: Option<Task<()>>,
}

impl Global for AppState {}

impl AppState {
    pub fn global(cx: &App) -> &Self {
        cx.global()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        cx.global_mut()
    }

    /// Where a tool puts what it makes.
    pub fn output_dir(&self, tool: &Tool) -> OutputDir {
        OutputDir::dated(&self.config.output_folder(), tool)
    }

    /// A job without files, for screens that call the tools' functions directly.
    pub fn job(monitor: &Monitor, settings: Settings) -> Job {
        Job {
            files: Vec::new(),
            text: String::new(),
            settings,
            out: OutputDir::new(std::env::temp_dir()),
            monitor: monitor.clone(),
            preview: false,
        }
    }

    /// Changes the preferences and saves them.
    pub fn configure(cx: &mut App, change: impl FnOnce(&mut Config)) {
        let config = &mut cx.global_mut::<Self>().config;
        change(config);
        // Not being able to save only means that the change is gone next time.
        if let Err(error) = config.save() {
            eprintln!("Couldn’t save the settings: {error:#}");
        }
    }
}

/// Shows a tool and hands it files.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = tuxbox, no_json)]
pub struct OpenTool {
    pub tool: &'static str,
    pub files: Vec<PathBuf>,
}

gpui::actions!(tuxbox, [GoHome, Next, Previous, Search, ShowSettings, Start, Quit]);

/// The icon set, and the logo.
struct Assets;

const LOGO: &[u8] = include_bytes!("../../../../assets/logo.png");

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == "logo.png" { Ok(Some(LOGO.into())) } else { gpui_kit_assets::AllAssets.load(path) }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}

/// Runs the app, or shows `open` in the copy that is running already. `None` starts without a window.
pub fn run(open: Option<Open>) {
    if background::hand_over(open.as_ref().unwrap_or(&Open::default())).is_ok() {
        return;
    }
    gpui_platform::application().with_assets(Assets).run(move |cx| {
        gpui_component::init(cx);
        cx.set_app_identity(APP_ID, "TuxBox");
        cx.set_global(AppState {
            config: Config::load(),
            drafts: Drafts::load(),
            shown: None,
            window: None,
            shortcuts: None,
        });
        // The window decides by itself whether closing it ends the app.
        cx.set_quit_mode(QuitMode::Explicit);
        jobs::Jobs::init(cx);
        clips::Clips::init(cx);
        background::listen(cx);
        background::update_shortcuts(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-k", Search, None),
            KeyBinding::new("ctrl-,", ShowSettings, None),
            KeyBinding::new("alt-left", GoHome, None),
            KeyBinding::new("ctrl-enter", Start, None),
            // Text fields have a use of their own for it.
            KeyBinding::new("ctrl-enter", Start, Some("Input")),
            // Otherwise they indent in a text area, and the keyboard can't leave it.
            KeyBinding::new("tab", Next, Some("Input")),
            KeyBinding::new("shift-tab", Previous, Some("Input")),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        // Presentation mode may have been left on by a crash.
        cx.background_spawn(async { tools::desktop::restore().ok() }).detach();
        cx.background_spawn(async { update::clean_up() }).detach();
        if let Some(open) = open {
            open_window(open, cx);
            cx.activate(true);
        }
    });
}

pub fn open_window(open: Open, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1120.), px(780.)), cx))),
        window_min_size: Some(size(px(820.), px(560.))),
        app_id: Some(APP_ID.into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let window = cx.open_window(options, |window, cx| {
        window.set_window_title("TuxBox");
        theme::apply(AppState::global(cx).config.appearance, window, cx);
        let shell = cx.new(|cx| shell::Shell::new(open, window, cx));
        AppState::global_mut(cx).window = Some((window.window_handle(), shell.downgrade()));
        cx.new(|cx| Root::new(shell, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = window.await {
            eprintln!("Couldn’t open the window: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Takes the app out of what starts with Windows, before it is uninstalled.
#[cfg(windows)]
pub fn forget_login() -> anyhow::Result<()> {
    if background::starts_at_login() { background::set_starts_at_login(false) } else { Ok(()) }
}

/// Reads the arguments of `tuxbox open`: a tool, files, or both.
pub fn parse_open(args: &[String]) -> anyhow::Result<Open> {
    if args == ["--search"] {
        return Ok(Open::search());
    }
    let (tool, files) = match args.split_first() {
        Some((first, rest)) if catalog::find(first).is_some() => (Some(first.clone()), rest),
        _ => (None, args),
    };
    // “Open with” may give addresses such as file:///home/ana/a.pdf.
    let path = |arg: &String| {
        let address = url::Url::parse(arg).ok().filter(|url| url.scheme() == "file");
        address.and_then(|url| url.to_file_path().ok()).unwrap_or_else(|| arg.into())
    };
    let files = files.iter().map(path).map(std::path::absolute).collect::<Result<Vec<_>, _>>()?;
    if let Some(missing) = files.iter().find(|file| !file.exists()) {
        anyhow::bail!("{} is neither a tool nor a file", missing.display());
    }
    Ok(Open { tool, files, search: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_tools_and_files() {
        let open = |args: &[&str]| parse_open(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
        assert_eq!(open(&["qr-code"]).unwrap().tool.as_deref(), Some("qr-code"));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b.pdf");
        std::fs::write(&file, "").unwrap();
        let address = url::Url::from_file_path(&file).unwrap().to_string();
        assert!(address.ends_with("/a%20b.pdf"));
        assert_eq!(open(&["compress-pdf", &address]).unwrap().files, [file]);
        assert!(open(&["/nonexistent/file"]).is_err());
    }
}
