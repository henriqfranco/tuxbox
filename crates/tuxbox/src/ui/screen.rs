//! What the shell expects from a page, and how pages take files.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{
    AnyElement, AnyView, App, Context, Div, Entity, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, Render, Stateful, Styled, Window, prelude::FluentBuilder,
};
use gpui_component::{ActiveTheme, WindowExt, button::Button, h_flex, notification::Notification};
use tuxbox_core::{Input, job::extension};

use super::{
    icons::lucide,
    theme,
    widgets::{empty, fail, file_name},
};

/// The page of a tool.
pub trait Screen: Render + Sized {
    /// Called with files that this tool can open.
    fn take_files(&mut self, _: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}

    /// Does what the main button does, if it can be pressed.
    fn start(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}

type TakeFiles = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
type Start = Rc<dyn Fn(&mut Window, &mut App)>;

/// Any [`Screen`].
#[derive(Clone)]
pub struct AnyScreen {
    pub view: AnyView,
    pub take_files: TakeFiles,
    pub start: Start,
}

impl<T: Screen> From<Entity<T>> for AnyScreen {
    fn from(screen: Entity<T>) -> Self {
        let view = screen.clone().into();
        let takes = screen.clone();
        let take_files = move |files: Vec<PathBuf>, window: &mut Window, cx: &mut App| {
            takes.update(cx, |screen, cx| screen.take_files(files, window, cx));
        };
        let start =
            move |window: &mut Window, cx: &mut App| screen.update(cx, |screen, cx| screen.start(window, cx));
        Self { view, take_files: Rc::new(take_files), start: Rc::new(start) }
    }
}

/// Whether a tool with this input can open `path`.
pub fn accepts(input: &Input, path: &Path) -> bool {
    input.extensions().is_some_and(|list| list.is_empty() || list.contains(&extension(path).as_str()))
}

/// The formats a tool takes, such as “JPG, PNG, HEIC and more”.
fn formats(input: &Input) -> String {
    // Other spellings of a format, and more than a few formats, help nobody.
    let spellings = ["jpeg", "heif", "tiff", "mpeg", "htm", "markdown", "oga", "aif"];
    let kinds = input.extensions().unwrap_or_default().iter().filter(|kind| !spellings.contains(kind));
    let kinds: Vec<_> = kinds.map(|kind| kind.to_uppercase()).collect();
    match kinds.get(..7) {
        Some(some) if kinds.len() > 7 => format!("{} and more", some.join(", ")),
        _ => kinds.join(", "),
    }
}

/// Returns the files that fit and names one that doesn't.
pub fn fitting(input: &Input, paths: Vec<PathBuf>, window: &mut Window, cx: &mut App) -> Vec<PathBuf> {
    let (good, bad): (Vec<_>, Vec<_>) =
        paths.into_iter().partition(|path| accepts(input, path) && path.exists());
    if let Some(bad) = bad.first() {
        let text = format!("{} can’t be used here. This tool takes {}", file_name(bad), formats(input));
        window.push_notification(Notification::warning(text), cx);
    }
    good
}

fn offer<T: Screen>(
    this: &mut T,
    input: &Input,
    paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let files = fitting(input, paths, window, cx);
    if !files.is_empty() {
        this.take_files(files, window, cx);
    }
}

pub fn browse<T: Screen>(input: &'static Input, folders: bool, window: &mut Window, cx: &mut Context<T>) {
    let options = PathPromptOptions {
        files: !folders,
        directories: folders,
        multiple: input.takes_many(),
        prompt: None,
    };
    let picked = cx.prompt_for_paths(options);
    cx.spawn_in(window, async move |this, cx| {
        let picked = picked.await;
        this.update_in(cx, |this, window, cx| match picked {
            Ok(Ok(Some(paths))) => offer(this, input, paths, window, cx),
            Ok(Err(error)) => fail(&error, window, cx),
            _ => {}
        })
        .ok();
    })
    .detach();
}

/// Lets files be dropped on `element`.
pub fn catch_files<T: Screen>(
    element: Stateful<Div>,
    input: &'static Input,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    if input.extensions().is_none() {
        return element;
    }
    element.drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target)).on_drop(
        cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            offer(this, input, paths.paths().to_vec(), window, cx);
        }),
    )
}

pub fn browse_buttons<T: Screen>(input: &'static Input, cx: &mut Context<T>) -> Div {
    let takes_folders = input.extensions().is_some_and(<[_]>::is_empty);
    let label = if input.takes_many() { "Choose files" } else { "Choose a file" };
    h_flex()
        .gap_2()
        .child(
            Button::new("browse")
                .outline()
                .label(label)
                .on_click(cx.listener(move |_, _, window, cx| browse(input, false, window, cx))),
        )
        .when(takes_folders, |this| {
            this.child(
                Button::new("browse-folder")
                    .outline()
                    .label("Choose a folder")
                    .on_click(cx.listener(move |_, _, window, cx| browse(input, true, window, cx))),
            )
        })
}

/// The empty work area of a tool that needs files.
pub fn drop_zone<T: Screen>(input: &'static Input, cx: &mut Context<T>) -> AnyElement {
    let extensions = input.extensions().unwrap_or_default();
    let title = match input {
        Input::Files { min: 2.., .. } => "Drop two or more files here",
        Input::Files { many: false, .. } => "Drop a file here",
        _ if extensions.is_empty() => "Drop files or folders here",
        _ => "Drop files here",
    };
    empty(lucide("file-plus"), title, formats(input), cx)
        .rounded(cx.theme().radius_lg)
        .border_2()
        .border_dashed()
        .border_color(theme::seam(cx))
        .child(browse_buttons(input, cx))
        .into_any_element()
}
