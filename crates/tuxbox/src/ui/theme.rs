//! Colors and type. The palette is the logo: a violet toolbox, a dark purple penguin, and its amber beak.

use std::{collections::HashSet, sync::OnceLock};

use gpui::{
    Anchor, App, Background, Hsla, SharedString, Window, WindowAppearance, linear_color_stop,
    linear_gradient, px, rgb, rgba,
};
use gpui_component::{Theme, ThemeMode};

use crate::config::Appearance;

struct Palette {
    background: u32,
    surface: u32,
    /// Recessed places, and pulls of closed drawers.
    well: u32,
    /// The selected one of several choices side by side.
    raised: u32,
    seam: u32,
    ink: u32,
    quiet: u32,
    /// The box itself, for everything that can be pressed or is chosen. White is readable on it.
    violet: u32,
    /// Violet that shows clearly on every surface, for links and the place of the keyboard.
    focus: u32,
    /// The penguin's beak, for the one thing that is open, held or running.
    amber: u32,
    /// Amber that is dark or light enough to read as text.
    amber_ink: u32,
    good: u32,
    bad: u32,
}

const LIGHT: Palette = Palette {
    background: 0xf8f5fd,
    surface: 0xffffff,
    well: 0xefe9f9,
    raised: 0xffffff,
    seam: 0xe0d6f0,
    ink: 0x2a1159,
    quiet: 0x6a5a87,
    violet: 0x660de3,
    focus: 0x660de3,
    amber: 0xfcae07,
    amber_ink: 0x8a5600,
    good: 0x1c7a4c,
    bad: 0xc0302c,
};

const DARK: Palette = Palette {
    background: 0x180f2c,
    surface: 0x211638,
    well: 0x110921,
    raised: 0x453369,
    seam: 0x3a2b5c,
    ink: 0xf1ecfb,
    quiet: 0xa898c8,
    violet: 0x8440f2,
    focus: 0xc383f0,
    amber: 0xfcae07,
    amber_ink: 0xfcae07,
    good: 0x5cc790,
    bad: 0xf5776d,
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

pub fn raised(cx: &App) -> Hsla {
    rgb(palette(cx).raised).into()
}

/// The front of the box in the logo, for the open drawer. White is readable on all of it.
pub fn front() -> Background {
    linear_gradient(90., linear_color_stop(rgb(0x660de3), 0.), linear_color_stop(rgb(0xa224ae), 1.))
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
        theme.list_active = faint(palette.violet, 0x2a);
        theme.list_active_border = color(palette.violet);
        theme.primary = color(palette.violet);
        theme.primary_hover = faint(palette.violet, 0xe6);
        theme.primary_active = faint(palette.violet, 0xd0);
        theme.primary_foreground = gpui::white();
        theme.button_primary = theme.primary;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.secondary = faint(palette.ink, 0x0f);
        theme.secondary_hover = faint(palette.ink, 0x1a);
        theme.secondary_active = faint(palette.ink, 0x26);
        theme.secondary_foreground = color(palette.ink);
        theme.selection = faint(palette.violet, 0x55);
        theme.caret = color(palette.ink);
        theme.ring = color(palette.focus);
        theme.slider_bar = color(palette.violet);
        theme.slider_thumb = gpui::white();
        theme.switch = faint(palette.quiet, 0x80);
        theme.switch_thumb = gpui::white();
        theme.scrollbar_thumb = faint(palette.quiet, 0x80);
        theme.scrollbar_thumb_hover = color(palette.quiet);
        theme.progress_bar = color(palette.amber);
        theme.link = color(palette.focus);
        theme.danger = color(palette.bad);
        theme.success = color(palette.good);
        theme.warning = color(palette.amber);
        theme.warning_foreground = color(LIGHT.ink);
        theme.drop_target = faint(palette.violet, 0x26);
        theme.drag_border = color(palette.amber);
    });
    cx.refresh_windows();
}

/// Between the surface of the chest and the well, so the content of a drawer sits a little deeper.
pub fn background_of_open_drawer(cx: &App) -> Hsla {
    rgb(palette(cx).background).into()
}
