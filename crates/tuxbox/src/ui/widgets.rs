//! Small building blocks shared by the screens.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::{
    AnyElement, App, ClipboardItem, Div, ElementId, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    notification::Notification,
    v_flex,
};
use tuxbox_core::{
    Missing,
    job::Cancelled,
    tools::{counted, media},
};

use super::{ShowSettings, icons::lucide, theme};

/// Two to four choices side by side.
pub fn segmented(
    id: &'static str,
    choices: impl IntoIterator<Item = (String, String)>,
    selected: &str,
    cx: &App,
    on_pick: impl Fn(&str, &mut Window, &mut App) + Clone + 'static,
) -> gpui::Div {
    let (radius, raised, seam) = (cx.theme().radius, theme::raised(cx), theme::seam(cx));
    h_flex().w_full().p(px(2.)).gap(px(2.)).rounded(radius).bg(theme::well(cx)).children(
        choices.into_iter().enumerate().map(|(index, (value, label))| {
            let (on_pick, is_selected) = (on_pick.clone(), value == selected);
            let button = Button::new((id, index)).label(label).ghost().small().w_full().px_1();
            let button =
                if is_selected { button.aria_selected(true) } else { button.text_color(theme::quiet(cx)) };
            div()
                .flex_1()
                .rounded(radius - px(2.))
                .border_1()
                .border_color(if is_selected { seam } else { gpui::transparent_black() })
                .when(is_selected, |this| this.bg(raised))
                .child(button.on_click(move |_, window, cx| on_pick(&value, window, cx)))
        }),
    )
}

/// A setting with its name above it, and its value on the right where there is one.
pub fn labelled(
    label: impl Into<SharedString>,
    value: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    v_flex()
        .gap_1p5()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .text_sm()
                .child(div().text_color(theme::quiet(cx)).child(label.into()))
                .children(value.map(|value| div().font_medium().child(value))),
        )
        .child(control)
        .into_any_element()
}

/// Makes `element` reachable with the keyboard and known to screen readers. Its click handler does the rest.
pub fn pressable(element: Stateful<Div>, name: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let (hover, focus) = (cx.theme().list_hover, theme::focus(cx));
    element
        .cursor_pointer()
        .tab_index(0)
        .role(Role::Button)
        .aria_label(name)
        .focus_visible(move |this| this.bg(hover).border_2().border_color(focus))
}

pub fn quiet_button(id: impl Into<ElementId>, icon: &str, label: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().small().icon(lucide(icon)).label(label)
}

pub fn icon_button(id: impl Into<ElementId>, icon: &str, tooltip: impl Into<SharedString>) -> Button {
    let tooltip = tooltip.into();
    Button::new(id).ghost().small().icon(lucide(icon)).accessibility_label(tooltip.clone()).tooltip(tooltip)
}

pub fn copy(text: impl Into<String>, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    window.push_notification(Notification::success("Copied"), cx);
}

pub fn fail(error: &anyhow::Error, window: &mut Window, cx: &mut App) {
    if error.is::<Cancelled>() {
        return;
    }
    let mut note = Notification::error(format!("{error:#}"));
    if error.is::<Missing>() {
        note = note.action(|_, _, _| {
            Button::new("programs")
                .small()
                .outline()
                .label("Install it in Settings")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowSettings), cx))
        });
    }
    window.push_notification(note, cx);
}

/// Tells where a file went, or what went wrong.
pub fn saved(result: anyhow::Result<PathBuf>, window: &mut Window, cx: &mut App) {
    match result {
        Ok(file) => {
            let note = Notification::success(short_path(&file)).title("Saved").action(move |_, _, _| {
                let file = file.clone();
                Button::new("show")
                    .small()
                    .outline()
                    .label("Show in folder")
                    .on_click(move |_, _, cx| cx.reveal_path(&file))
            });
            window.push_notification(note, cx);
        }
        Err(error) => fail(&error, window, cx),
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// `~/Downloads/a.txt` rather than `/home/someone/Downloads/a.txt`.
pub fn short_path(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(PathBuf::from)) {
        Some(rest) if rest.as_os_str().is_empty() => "Home".into(),
        // Windows doesn’t know the short form.
        Some(rest) if !cfg!(windows) => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// How long ago something was, such as “3 days ago”.
pub fn ago(time: SystemTime) -> String {
    let seconds = time.elapsed().unwrap_or_default().as_secs();
    let (count, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        86_400..2_592_000 => (seconds / 86_400, "day"),
        2_592_000..31_536_000 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    format!("{} ago", counted(count as usize, unit))
}

/// The icon for a file by its extension.
pub fn file_icon(path: &Path) -> &'static str {
    let extension = tuxbox_core::job::extension(path);
    let is = |list: &[&str]| list.contains(&extension.as_str());
    match () {
        () if path.is_dir() => "folder",
        () if is(media::VIDEO) => "film",
        () if is(media::AUDIO) => "music",
        () if is(tuxbox_core::tools::images::IMAGES) || is(&["svg"]) => "image",
        () if is(&["pdf", "doc", "docx", "odt", "rtf", "txt", "md"]) => "file-text",
        () if is(&["zip", "7z", "rar", "gz", "xz", "tar", "zst", "bz2"]) => "file-archive",
        () => "file",
    }
}

/// What to do on an empty screen, in one sentence and at most one button.
pub fn empty(
    icon: Icon,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> gpui::Div {
    let detail = detail.into();
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .text_center()
        .child(icon.size(px(32.)).text_color(theme::quiet(cx)))
        .child(div().text_lg().font_medium().child(title.into()))
        .when(!detail.is_empty(), |this| {
            this.child(div().max_w(px(420.)).text_color(theme::quiet(cx)).child(detail))
        })
}
