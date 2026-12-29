//! The tool chest: one drawer for each kind of tool.

use std::{path::PathBuf, time::Duration};

use gpui::{
    Animation, AnimationExt, Context, ExternalPaths, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, ease_out_quint, prelude::FluentBuilder, px,
};
use gpui_component::{ActiveTheme, StyledExt, h_flex, scroll::ScrollableElement, v_flex};
use tuxbox_core::{Category, Tool, catalog};

use super::{
    AppState, OpenTool,
    icons::{self, lucide},
    screen::accepts,
    theme,
    widgets::{empty, file_name, pressable, quiet_button},
};

const TOOL_HEIGHT: f32 = 54.0;
const COLUMNS: usize = 2;

pub struct Home {
    open: Option<Category>,
    /// Files that were dropped here, waiting for a tool.
    pub in_hand: Vec<PathBuf>,
}

impl Home {
    pub fn new() -> Self {
        Self { open: Some(Category::Video), in_hand: Vec::new() }
    }

    fn render_tool(&self, tool: &'static Tool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .id(tool.id)
            .h(px(TOOL_HEIGHT))
            .px_3()
            .gap_3()
            .rounded(cx.theme().radius)
            .map(|this| pressable(this, tool.name, cx))
            .hover(|this| this.bg(cx.theme().list_hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                let files = std::mem::take(&mut this.in_hand);
                window.dispatch_action(Box::new(OpenTool { tool: tool.id, files }), cx);
            }))
            .child(icons::tool(tool).size(px(20.)).text_color(theme::ink(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_medium().truncate().child(tool.name))
                    .child(div().text_sm().truncate().text_color(theme::quiet(cx)).child(tool.summary)),
            )
    }

    /// Reads down the first column, then the next.
    fn render_columns(&self, tools: &[&'static Tool], cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let mut columns = Vec::new();
        for column in tools.chunks(tools.len().div_ceil(COLUMNS).max(1)) {
            let tools = column.iter().map(|tool| self.render_tool(tool, cx));
            columns.push(v_flex().flex_1().min_w_0().children(tools));
        }
        columns
    }

    fn render_drawer(&self, category: Category, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_open = self.open == Some(category);
        let tools: Vec<_> = catalog::all().filter(|tool| tool.category == category).collect();
        let height = tools.len().div_ceil(COLUMNS) as f32 * TOOL_HEIGHT + 24.0;
        let quiet = if is_open { gpui::white().opacity(0.86) } else { theme::quiet(cx) };
        let front = h_flex()
            .id(category.name())
            .group("drawer")
            .h(px(64.))
            .px_5()
            .gap_4()
            .map(|this| pressable(this, category.name(), cx))
            .aria_expanded(is_open)
            .when(category == Category::ALL[0], |this| this.rounded_t(px(13.)))
            .when(!is_open, |this| this.hover(|this| this.bg(cx.theme().list_hover)))
            .when(is_open, |this| {
                this.bg(theme::front())
                    .text_color(gpui::white())
                    .focus_visible(|this| this.border_2().border_color(theme::amber(cx)))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open = (this.open != Some(category)).then_some(category);
                cx.notify();
            }))
            .child(icons::category(category).size(px(20.)).text_color(quiet))
            .child(div().w(px(130.)).flex_none().text_lg().font_semibold().child(category.name()))
            .child(div().flex_1().min_w_0().truncate().text_color(quiet).child(category.summary()))
            .child(div().text_color(quiet).child(tools.len().to_string()))
            // The pull: a slot that lights up while the drawer is open.
            .child(
                div()
                    .w(px(72.))
                    .h(px(10.))
                    .flex_none()
                    .rounded_full()
                    .bg(if is_open { theme::amber(cx) } else { theme::well(cx) })
                    .border_1()
                    .border_color(if is_open { theme::amber(cx) } else { theme::seam(cx) })
                    .when(!is_open, |this| {
                        this.group_hover("drawer", |this| this.border_color(theme::amber(cx)))
                    }),
            );
        let inside = is_open.then(|| {
            let columns = self.render_columns(&tools, cx);
            let inside = div()
                .overflow_hidden()
                .bg(theme::background_of_open_drawer(cx))
                .border_t_1()
                .border_color(theme::seam(cx))
                .child(h_flex().items_start().gap_2().px_3().py(px(12.)).children(columns));
            if cx.reduce_motion() {
                return inside.into_any_element();
            }
            let slide = Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint());
            inside
                .with_animation(category.name(), slide, move |this, progress| this.h(px(height * progress)))
                .into_any_element()
        });
        v_flex().child(front).children(inside)
    }

    fn render_recent(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let recent: Vec<_> =
            AppState::global(cx).config.recent.iter().filter_map(|id| catalog::find(id)).take(4).collect();
        h_flex()
            .gap_2()
            .flex_wrap()
            .children(recent.into_iter().map(|tool| {
                h_flex()
                    .id(("recent", tool.id.as_ptr() as usize))
                    .h(px(36.))
                    .px_3()
                    .gap_2()
                    .rounded_full()
                    .bg(theme::surface(cx))
                    .border_1()
                    .border_color(theme::seam(cx))
                    .cursor_pointer()
                    .tab_index(0)
                    .role(gpui::Role::Button)
                    .aria_label(tool.name)
                    .hover(|this| this.border_color(theme::quiet(cx)))
                    .focus_visible(|this| this.border_color(theme::focus(cx)))
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(OpenTool { tool: tool.id, files: Vec::new() }), cx)
                    })
                    .child(icons::tool(tool).size(px(16.)).text_color(theme::quiet(cx)))
                    .child(tool.name)
            }))
            .child(
                div()
                    .flex_1()
                    .h(px(36.))
                    .line_height(px(36.))
                    .whitespace_nowrap()
                    .text_right()
                    .text_sm()
                    .text_color(theme::quiet(cx))
                    .child("Drop files here to see what fits them"),
            )
    }

    /// The tools for the files that were dropped here.
    fn render_in_hand(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = match self.in_hand.as_slice() {
            [file] => file_name(file),
            files => format!("{} files", files.len()),
        };
        // Tools for every kind of file say little about this one, so they come last.
        let mut tools: Vec<_> = catalog::all()
            .filter(|tool| self.in_hand.iter().all(|file| accepts(&tool.input, file)))
            .collect();
        tools.sort_by_key(|tool| tool.input.extensions().is_some_and(<[_]>::is_empty));
        let is_empty = tools.is_empty();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_3()
                            .text_lg()
                            .font_semibold()
                            .child(lucide("hand").text_color(theme::amber_ink(cx)))
                            .child(format!("What should happen to {title}?")),
                    )
                    .child(quiet_button("put-down", "x", "Never mind").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.in_hand.clear();
                            cx.notify();
                        },
                    ))),
            )
            .when(is_empty, |this| {
                this.child(empty(lucide("file"), "No tool opens this kind of file", "", cx).h(px(200.)))
            })
            .when(!is_empty, |this| {
                this.child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .p_3()
                        .rounded(cx.theme().radius_lg)
                        .bg(theme::surface(cx))
                        .border_1()
                        .border_color(theme::seam(cx))
                        .children(self.render_columns(&tools, cx)),
                )
            })
    }
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chest = v_flex()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(theme::surface(cx))
            .border_1()
            .border_color(theme::seam(cx))
            .children(Category::ALL.into_iter().enumerate().map(|(index, category)| {
                div()
                    .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                    .child(self.render_drawer(category, cx))
            }));
        let holding = !self.in_hand.is_empty();
        div()
            .id("home")
            .size_full()
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.in_hand = paths.paths().to_vec();
                cx.notify();
            }))
            .child(
                v_flex()
                    .id("drawers")
                    .size_full()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(1060.))
                            .mx_auto()
                            .px_6()
                            .py_7()
                            .gap_5()
                            .when(holding, |this| this.child(self.render_in_hand(cx)))
                            .when(!holding, |this| this.child(self.render_recent(cx)).child(chest)),
                    )
                    .overflow_y_scrollbar(),
            )
    }
}
