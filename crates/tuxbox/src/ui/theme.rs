//! Colors and type. The palette is a steel tool chest: cold greys, dark slate, and one amber light.

use std::{collections::HashSet, sync::OnceLock};

use gpui::{Anchor, App, Hsla, SharedString, Window, WindowAppearance, px, rgb, rgba};
use gpui_component::{Theme, ThemeMode};

use crate::config::Appearance;

struct Palette {
    background: u32,
    surface: u32,
    /// The inside of an open drawer, and other recessed places.
    well: u32,
    seam: u32,
    ink: u32,
    quiet: u32,
    amber: u32,
    /// Amber that is dark or light enough to read as text.
    amber_ink: u32,
    /// Amber that shows clearly which element has the keyboard.
    focus: u32,
    good: u32,
    bad: u32,
}

const LIGHT: Palette = Palette {
    background: 0xf5f7f9,
    surface: 0xffffff,
    well: 0xecf0f3,
    seam: 0xdde3e9,
    ink: 0x1b2733,
    quiet: 0x5e6c7a,
    amber: 0xf0a020,
    amber_ink: 0x8a5600,
    focus: 0xb87400,
    good: 0x1c7a4c,
    bad: 0xc0362c,
};

const DARK: Palette = Palette {
    background: 0x151d26,
    surface: 0x1d2732,
    well: 0x10171f,
    seam: 0x2c3844,
    ink: 0xe8edf2,
    quiet: 0x93a1af,
    amber: 0xf5ae3d,
    amber_ink: 0xf5ae3d,
    focus: 0xf5ae3d,
    good: 0x5cc790,
    bad: 0xf0796d,
};

fn palette(cx: &App) -> &'static Palette {
    if Theme::global(cx).is_dark() { &DARK } else { &LIGHT }
}

pub fn surface(cx: &App) -> Hsla {
    rgb(palette(cx).surface).into()
}

pub fn well(cx: &App) -> Hsla {
    rgb(palette(cx).well).into()
}

/// The selected one of several choices side by side.
pub fn raised(cx: &App) -> Hsla {
    if Theme::global(cx).is_dark() { rgb(0x36434f).into() } else { surface(cx) }
}

pub fn seam(cx: &App) -> Hsla {
    rgb(palette(cx).seam).into()
}

pub fn ink(cx: &App) -> Hsla {
    rgb(palette(cx).ink).into()
}

pub fn quiet(cx: &App) -> Hsla {
    rgb(palette(cx).quiet).into()
}

pub fn amber(cx: &App) -> Hsla {
    rgb(palette(cx).amber).into()
}

pub fn amber_ink(cx: &App) -> Hsla {
    rgb(palette(cx).amber_ink).into()
}

pub fn focus(cx: &App) -> Hsla {
    rgb(palette(cx).focus).into()
}

pub fn good(cx: &App) -> Hsla {
    rgb(palette(cx).good).into()
}

pub fn bad(cx: &App) -> Hsla {
    rgb(palette(cx).bad).into()
}

/// The best family for the interface that is installed. GPUI needs a name, and distributions differ.
#[cfg(windows)]
const SANS: [&str; 1] = ["Segoe UI"];
#[cfg(windows)]
const MONO: [&str; 2] = ["Cascadia Mono", "Consolas"];
#[cfg(not(windows))]
const SANS: [&str; 7] =
    ["Ubuntu Sans", "Ubuntu", "Adwaita Sans", "Cantarell", "Inter", "Noto Sans", "DejaVu Sans"];
#[cfg(not(windows))]
const MONO: [&str; 6] = [
    "Ubuntu Sans Mono",
    "Ubuntu Mono",
    "Adwaita Mono",
    "Source Code Pro",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
];

fn installed(families: &[&'static str], cx: &App) -> SharedString {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| cx.text_system().all_font_names().into_iter().collect());
    let found = families.iter().find(|name| names.contains(**name));
    found.copied().unwrap_or(families[families.len() - 1]).into()
}

pub fn apply(appearance: Appearance, window: &mut Window, cx: &mut App) {
    let dark = match appearance {
        Appearance::Light => false,
        Appearance::Dark => true,
        Appearance::System => {
            matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
        }
    };
    let palette = if dark { &DARK } else { &LIGHT };
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, Some(window), cx);
    let color = |hex: u32| Hsla::from(rgb(hex));
    let faint = |hex: u32, alpha: u32| Hsla::from(rgba(hex << 8 | alpha));
    let (sans, mono) = (installed(&SANS, cx), installed(&MONO, cx));
    Theme::update(cx, |theme| {
        theme.font_family = sans;
        theme.mono_font_family = mono;
        theme.font_size = px(15.);
        theme.mono_font_size = px(14.);
        theme.radius = px(7.);
        theme.radius_lg = px(10.);
        theme.shadow = false;
        // The settings and the button are on the right.
        theme.notification.placement = Anchor::BottomLeft;
        theme.background = color(palette.background);
        theme.foreground = color(palette.ink);
        theme.muted = color(palette.well);
        theme.muted_foreground = color(palette.quiet);
        theme.border = color(palette.seam);
        theme.input = color(palette.seam);
        theme.popover = color(palette.surface);
        theme.popover_foreground = color(palette.ink);
        theme.title_bar = color(palette.background);
        theme.title_bar_border = color(palette.seam);
        theme.accent = faint(palette.ink, 0x12);
        theme.accent_foreground = color(palette.ink);
        theme.list_hover = faint(palette.ink, 0x0c);
        theme.list_active = faint(palette.amber, 0x30);
        theme.list_active_border = color(palette.amber);
        theme.primary = color(palette.ink);
        theme.primary_hover = faint(palette.ink, 0xe6);
        theme.primary_active = faint(palette.ink, 0xd0);
        theme.primary_foreground = color(palette.background);
        theme.button_primary = theme.primary;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.secondary = faint(palette.ink, 0x0f);
        theme.secondary_hover = faint(palette.ink, 0x1a);
        theme.secondary_active = faint(palette.ink, 0x26);
        theme.secondary_foreground = color(palette.ink);
        theme.selection = faint(palette.amber, 0x55);
        theme.caret = color(palette.ink);
        theme.ring = color(palette.focus);
        theme.slider_bar = color(palette.ink);
        theme.progress_bar = color(palette.amber);
        theme.link = color(palette.ink);
        theme.danger = color(palette.bad);
        theme.success = color(palette.good);
        theme.warning = color(palette.amber);
        theme.warning_foreground = color(LIGHT.ink);
        theme.drop_target = faint(palette.amber, 0x26);
        theme.drag_border = color(palette.amber);
    });
    cx.refresh_windows();
}

/// Between the surface of the chest and the well, so the content of a drawer sits a little deeper.
pub fn background_of_open_drawer(cx: &App) -> Hsla {
    rgb(palette(cx).background).into()
}
