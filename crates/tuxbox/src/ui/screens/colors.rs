//! Picks colors from the screen and from pictures, and compares them.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{color, images},
};

use crate::ui::{
    AppState, desktop,
    fields::hsla,
    icons::lucide,
    jobs::blocking,
    screen::{Screen, browse},
    theme,
    tool_page::{page, tray},
    widgets::{copy, fail, icon_button, labelled, pressable},
};

const HISTORY: usize = 20;
/// The colors to find in a picture.
const PALETTE: usize = 6;

type Color = [u8; 4];

pub struct ColorsPage {
    tool: &'static Tool,
    color: Color,
    /// What the color is compared with.
    other: Color,
    input: Entity<InputState>,
    other_input: Entity<InputState>,
    palette: Vec<Color>,
    is_waiting: bool,
    _subscriptions: Vec<Subscription>,
}

/// Black or white, whichever is easier to read on `color`.
fn readable([r, g, b, _]: Color) -> gpui::Hsla {
    let color = [r, g, b];
    if color::contrast(color, [255; 3]) >= color::contrast(color, [0; 3]) {
        gpui::white()
    } else {
        gpui::black()
    }
}

fn swatch(id: impl Into<gpui::ElementId>, color: Color, cx: &App) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(theme::ink(cx).opacity(0.15))
        .bg(hsla(color))
        .cursor_pointer()
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(color::hex(color)))
}

impl ColorsPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let history = &AppState::global(cx).config.colors;
        let color = history.first().and_then(|text| color::parse(text)).unwrap_or([0xf0, 0xa0, 0x20, 255]);
        let other = [0x1b, 0x27, 0x33, 255];
        let input = cx.new(|cx| InputState::new(window, cx).default_value(color::hex(color)));
        let other_input = cx.new(|cx| InputState::new(window, cx).default_value(color::hex(other)));
        let subscriptions = vec![
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    if let Some(color) = color::parse(&input.read(cx).value()) {
                        this.color = color;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.remember(cx),
                _ => {}
            }),
            cx.subscribe(&other_input, |this, input, event: &InputEvent, cx| {
                if let (InputEvent::Change, Some(color)) = (event, color::parse(&input.read(cx).value())) {
                    this.other = color;
                    cx.notify();
                }
            }),
        ];
        Self {
            tool,
            color,
            other,
            input,
            other_input,
            palette: Vec::new(),
            is_waiting: false,
            _subscriptions: subscriptions,
        }
    }

    fn set(&mut self, color: Color, window: &mut Window, cx: &mut Context<Self>) {
        self.color = color;
        self.input.update(cx, |input, cx| input.set_value(color::hex(color), window, cx));
        cx.notify();
    }

    /// Puts the color at the front of the history.
    fn remember(&mut self, cx: &mut Context<Self>) {
        let hex = color::hex(self.color);
        AppState::configure(cx, |config| {
            config.colors.retain(|old| *old != hex);
            config.colors.insert(0, hex);
            config.colors.truncate(HISTORY);
        });
        cx.notify();
    }

    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_waiting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let color = desktop::pick_color(cx).await;
            this.update_in(cx, |this, window, cx| {
                this.is_waiting = false;
                match color {
                    Ok(Some([r, g, b])) => {
                        this.set([r, g, b, 255], window, cx);
                        this.remember(cx);
                        copy(color::hex(this.color), window, cx);
                    }
                    Ok(None) => {}
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_formats(&self, cx: &App) -> impl IntoElement + use<> {
        let rows = color::formats(self.color).into_iter().enumerate().map(|(index, (name, value))| {
            let copied = value.clone();
            h_flex()
                .id(name)
                .group("format")
                .h(px(40.))
                .px_3()
                .gap_3()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .map(|this| pressable(this, format!("Copy {name} {value}"), cx))
                .hover(|this| this.bg(cx.theme().list_hover))
                .on_click(move |_, window, cx| copy(copied.clone(), window, cx))
                .child(div().w(px(84.)).flex_none().text_color(theme::quiet(cx)).child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(value),
                )
                .child(
                    div()
                        .invisible()
                        .group_hover("format", |this| this.visible())
                        .child(lucide("copy").small().text_color(theme::quiet(cx))),
                )
        });
        v_flex()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(theme::seam(cx))
            .bg(theme::surface(cx))
            .overflow_hidden()
            .children(rows)
    }

    /// The two colors on each other, and whether that is easy enough to read.
    fn render_contrast(&self, cx: &mut Context<Self>) -> AnyElement {
        let ([r, g, b, _], [x, y, z, _]) = (self.color, self.other);
        let ratio = color::contrast([r, g, b], [x, y, z]);
        let verdict = |name: &'static str, needed: f64| {
            let (icon, color) =
                if ratio >= needed { ("check", theme::good(cx)) } else { ("x", theme::bad(cx)) };
            h_flex().justify_between().child(name).child(
                h_flex().gap_1().text_color(color).child(lucide(icon).small()).child(format!("{needed}")),
            )
        };
        let verdicts = v_flex()
            .gap_1()
            .child(verdict("Large text, AA", 3.0))
            .child(verdict("Text, AA", 4.5))
            .child(verdict("Text, AAA", 7.0));
        v_flex()
            .gap_3()
            .child(h_flex().gap_2().child(Input::new(&self.other_input)).child(
                icon_button("swap", "arrow-left-right", "Swap the colors").on_click(cx.listener(
                    |this, _, window, cx| {
                        let (color, other) = (this.color, this.other);
                        this.other = color;
                        let hex = color::hex(color);
                        this.other_input.update(cx, |input, cx| input.set_value(hex, window, cx));
                        this.set(other, window, cx);
                    },
                )),
            ))
            .child(
                h_flex()
                    .justify_between()
                    .p_3()
                    .rounded(cx.theme().radius)
                    .bg(hsla(self.other))
                    .text_color(hsla(self.color))
                    .child(div().text_lg().child("Can you read this?"))
                    .child(div().text_lg().font_semibold().child(format!("{ratio:.2}"))),
            )
            .child(verdicts)
            .into_any_element()
    }

    fn render_swatches(
        &self,
        id: &'static str,
        colors: impl Iterator<Item = Color>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let swatches: Vec<_> = colors
            .enumerate()
            .map(|(index, color)| {
                swatch((id, index), color, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.set(color, window, cx)))
            })
            .collect();
        h_flex().flex_wrap().gap_2().children(swatches)
    }
}

impl Screen for ColorsPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let colors = blocking(move || Ok(color::palette(&images::open(&files[0])?, PALETTE))).await;
            this.update_in(cx, |this, window, cx| match colors {
                Ok(colors) => {
                    this.palette = colors.into_iter().map(|[r, g, b]| [r, g, b, 255]).collect();
                    if let Some(first) = this.palette.first() {
                        this.set(*first, window, cx);
                    }
                }
                Err(error) => fail(&error, window, cx),
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ColorsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let history: Vec<_> =
            AppState::global(cx).config.colors.iter().filter_map(|text| color::parse(text)).collect();
        let is_opaque = self.color[3] == 255;
        let work = v_flex().size_full().child(
            v_flex()
                .id("color")
                .size_full()
                .gap_5()
                .child(
                    h_flex()
                        .h(px(180.))
                        .flex_none()
                        .items_end()
                        .p_4()
                        .rounded(cx.theme().radius_lg)
                        .border_1()
                        .border_color(theme::ink(cx).opacity(0.15))
                        .bg(hsla(self.color))
                        .child(
                            div()
                                .text_2xl()
                                .font_semibold()
                                .text_color(if is_opaque { readable(self.color) } else { theme::ink(cx) })
                                .child(color::hex(self.color)),
                        ),
                )
                .child(self.render_formats(cx))
                .overflow_y_scrollbar(),
        );
        let settings = v_flex()
            .gap_6()
            .child(labelled("Color", None, Input::new(&self.input), cx))
            .child(labelled("Compare with", None, self.render_contrast(cx), cx))
            .child(labelled(
                "From a picture",
                None,
                v_flex()
                    .gap_2()
                    .when(!self.palette.is_empty(), |this| {
                        this.child(self.render_swatches("palette", self.palette.iter().copied(), cx))
                    })
                    .child(
                        Button::new("picture")
                            .outline()
                            .icon(lucide("image"))
                            .label("Open a picture")
                            .on_click(cx.listener(|this, _, window, cx| {
                                browse(&this.tool.input, false, window, cx);
                            })),
                    ),
                cx,
            ))
            .when(!history.is_empty(), |this| {
                this.child(labelled(
                    "Picked before",
                    None,
                    self.render_swatches("history", history.into_iter(), cx),
                    cx,
                ))
            });
        let button = Button::new("pick")
            .primary()
            .large()
            .w_full()
            .icon(lucide("pipette"))
            .label(if self.is_waiting { "Click any color" } else { "Pick from the screen" })
            .disabled(self.is_waiting)
            .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx)));
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
