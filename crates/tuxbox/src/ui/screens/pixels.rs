//! Fills every screen with solid colors to find broken pixels.

use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, FocusHandle, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Render, Styled, Subscription, Window, WindowBounds,
    WindowOptions, div, prelude::FluentBuilder, px, rgb,
};
use gpui_component::{
    Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex, v_flex,
};
use tuxbox_core::Tool;

use crate::ui::{APP_ID, icons, screen::Screen, theme, widgets::empty};

/// What to look for on each color.
const COLORS: [(u32, &str, &str); 7] = [
    (0xffffff, "White", "A dead pixel is a dark dot"),
    (0x000000, "Black", "A stuck pixel is a bright or colored dot"),
    (0xff0000, "Red", "Look for dots of another color"),
    (0x00ff00, "Green", "Look for dots of another color"),
    (0x0000ff, "Blue", "Look for dots of another color"),
    (0x808080, "Grey", "Look for stains and uneven light"),
    (0xffff00, "Yellow", "Look for dots of another color"),
];

pub struct PixelsPage {
    tool: &'static Tool,
}

impl PixelsPage {
    pub fn new(tool: &'static Tool) -> Self {
        Self { tool }
    }
}

/// What all the test windows show.
struct Test {
    index: usize,
    has_tip: bool,
    windows: Vec<AnyWindowHandle>,
}

struct Filler {
    test: Entity<Test>,
    focus: FocusHandle,
    _subscription: Subscription,
}

fn start(cx: &mut App) {
    let test = cx.new(|_| Test { index: 0, has_tip: true, windows: Vec::new() });
    // Under Wayland the desktop decides where windows go, so a second window would land on the same screen.
    let displays =
        if cx.compositor_name() == "Wayland" { cx.displays()[..1].to_vec() } else { cx.displays() };
    for display in displays {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(display.bounds())),
            display_id: Some(display.id()),
            titlebar: None,
            app_id: Some(APP_ID.into()),
            ..Default::default()
        };
        let state = test.clone();
        let window = cx.open_window(options, |window, cx| {
            window.activate_window();
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                let subscription = cx.observe(&state, |_, _, cx| cx.notify());
                Filler { test: state, focus, _subscription: subscription }
            })
        });
        let test = test.clone();
        cx.spawn(async move |cx| match window.await {
            Ok(window) => {
                test.update(cx, |test, _| test.windows.push(window.into()));
            }
            Err(error) => eprintln!("Couldn’t open the test window: {error:#}"),
        })
        .detach();
    }
}

impl Filler {
    fn step(&mut self, by: usize, cx: &mut Context<Self>) {
        self.test.update(cx, |test, cx| {
            test.index = (test.index + by) % COLORS.len();
            cx.notify();
        });
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "right" | "space" | "enter" | "down" => self.step(1, cx),
            "left" | "up" => self.step(COLORS.len() - 1, cx),
            "h" => self.test.update(cx, |test, cx| {
                test.has_tip = !test.has_tip;
                cx.notify();
            }),
            "escape" => {
                let others = self.test.read(cx).windows.clone();
                let this = window.window_handle();
                for other in others.into_iter().filter(|other| *other != this) {
                    other.update(cx, |_, window, _| window.remove_window()).ok();
                }
                window.remove_window();
            }
            _ => {}
        }
    }
}

impl Render for Filler {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let test = self.test.read(cx);
        let (color, name, hint) = COLORS[test.index];
        // Light text on dark colors, and the other way round.
        let is_light = Hsla::from(rgb(color)).l > 0.6 || color == 0x00ff00;
        let ink = if is_light { gpui::black() } else { gpui::white() };
        div()
            .id("color")
            .size_full()
            .bg(rgb(color))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.step(1, cx)))
            .when(test.has_tip, |this| {
                this.child(
                    v_flex()
                        .absolute()
                        .bottom(px(48.))
                        .w_full()
                        .items_center()
                        .gap_1()
                        .text_color(ink.opacity(0.75))
                        .child(div().text_lg().font_medium().child(format!("{name}. {hint}.")))
                        .child("Click for the next color, H hides this text, Esc ends the test"),
                )
            })
    }
}

impl Screen for PixelsPage {}

impl Render for PixelsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let swatches = COLORS.map(|(color, ..)| {
            div().size(px(18.)).rounded_full().bg(rgb(color)).border_1().border_color(theme::seam(cx))
        });
        let many = cx.displays().len() > 1 && cx.compositor_name() == "Wayland";
        let text = if many {
            "Wipe the screen first, since dust looks a lot like a dead pixel. The test opens on this screen. \
             Super+Shift+Arrow moves it to another one."
        } else {
            "Wipe the screen first, since dust looks a lot like a dead pixel. Then look closely at each color."
        };
        empty(icons::tool(self.tool), "Find broken pixels", text, cx)
            .child(h_flex().gap_2().py_2().children(swatches))
            .child(Button::new("start").primary().large().label("Start Test").on_click(|_, _, cx| start(cx)))
    }
}
