//! Two texts side by side, with what changed.

use std::{path::PathBuf, time::Duration};

use gpui::{
    AnyElement, AppContext, Context, Entity, HighlightStyle, Hsla, IntoElement, ListAlignment, ListState,
    ParentElement, Render, Styled, StyledText, Subscription, Task, Window, div, list, prelude::FluentBuilder,
    px,
};
use gpui_component::{
    ActiveTheme, StyledExt, h_flex,
    input::{InputEvent, Textarea, TextareaState},
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{
        counted,
        diff::{self, DiffRow, Ignore, Side},
    },
};

use crate::ui::{
    fields::{Changed, Fields},
    icons::lucide,
    jobs::blocking,
    screen::{Screen, browse, catch_files},
    theme,
    widgets::{copy, empty, fail, file_name, quiet_button},
};

/// Unchanged lines to keep around a change.
const CONTEXT: usize = 3;

/// A line on screen.
#[derive(Debug, PartialEq)]
enum Shown {
    /// A row of the comparison, by index.
    Row(usize),
    /// This many unchanged lines are left out.
    Gap(usize),
}

pub struct DiffPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    texts: [Entity<TextareaState>; 2],
    names: [String; 2],
    rows: Vec<DiffRow>,
    shown: Vec<Shown>,
    list: ListState,
    added: usize,
    removed: usize,
    comparing: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Leaves out long stretches without changes.
fn fold(rows: &[DiffRow]) -> Vec<Shown> {
    let mut shown = Vec::new();
    let mut next = 0;
    for hunk in diff::hunks(rows, CONTEXT) {
        shown.extend((hunk.start > next).then_some(Shown::Gap(hunk.start - next)));
        next = hunk.end;
        shown.extend(hunk.map(Shown::Row));
    }
    shown.extend((rows.len() > next).then_some(Shown::Gap(rows.len() - next)));
    shown
}

impl DiffPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = cx.new(|cx| Fields::new(tool, window, cx).hiding(&["other"]));
        let texts = ["Paste the original", "Paste the changed version"]
            .map(|hint| cx.new(|cx| TextareaState::new(window, cx).placeholder(hint)));
        let mut subscriptions = vec![cx.subscribe(&fields, |this, _, _: &Changed, cx| this.compare(cx))];
        for text in &texts {
            subscriptions.push(cx.subscribe(text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.compare(cx);
                }
            }));
        }
        Self {
            tool,
            fields,
            texts,
            names: ["Original".into(), "Changed".into()],
            rows: Vec::new(),
            shown: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(300.)),
            added: 0,
            removed: 0,
            comparing: None,
            _subscriptions: subscriptions,
        }
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let [old, new] = self.texts.each_ref().map(|text| text.read(cx).value().to_string());
        let fields = self.fields.read(cx);
        let ignore =
            Ignore { space: fields.get("ignore_space") == "true", case: fields.get("ignore_case") == "true" };
        self.comparing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let rows = blocking(move || Ok(diff::compare(&old, &new, ignore))).await.unwrap_or_default();
            this.update(cx, |this, cx| {
                let changed = rows.iter().filter(|row| !row.equal);
                this.added = changed.clone().filter(|row| row.new.is_some()).count();
                this.removed = changed.filter(|row| row.old.is_some()).count();
                this.shown = fold(&rows);
                this.rows = rows;
                this.list.reset(this.shown.len());
                cx.notify();
            })
            .ok();
        }));
    }

    fn render_side(&self, side: Option<&Side>, equal: bool, color: Hsla, cx: &Context<Self>) -> AnyElement {
        let strong = HighlightStyle { background_color: Some(color.opacity(0.34)), ..Default::default() };
        let is_changed = !equal && side.is_some();
        h_flex()
            .flex_1()
            .min_w_0()
            .items_start()
            .when(is_changed, |this| this.bg(color.opacity(0.12)))
            .when(side.is_none(), |this| this.bg(theme::well(cx)))
            .children(side.map(|side| {
                div()
                    .w(px(52.))
                    .flex_none()
                    .pr_3()
                    .text_right()
                    .text_color(theme::quiet(cx))
                    .child(side.line.to_string())
            }))
            .children(side.map(|side| {
                let marks = side.changed.iter().map(|range| (range.clone(), strong));
                let text = StyledText::new(side.text.clone()).with_highlights(marks);
                div().flex_1().min_w_0().pr_2().child(text)
            }))
            .into_any_element()
    }

    fn render_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        match self.shown.get(index) {
            Some(Shown::Row(row)) => h_flex()
                .w_full()
                .items_stretch()
                .gap(px(1.))
                .min_h(px(22.))
                .child(self.render_side(
                    self.rows[*row].old.as_ref(),
                    self.rows[*row].equal,
                    theme::bad(cx),
                    cx,
                ))
                .child(self.render_side(
                    self.rows[*row].new.as_ref(),
                    self.rows[*row].equal,
                    theme::good(cx),
                    cx,
                ))
                .into_any_element(),
            Some(Shown::Gap(count)) => h_flex()
                .w_full()
                .h(px(26.))
                .justify_center()
                .bg(theme::well(cx))
                .text_color(theme::quiet(cx))
                .font_family(cx.theme().font_family.clone())
                .child(match count {
                    1 => "1 line is the same".to_owned(),
                    count => format!("{count} lines are the same"),
                })
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn render_result(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_empty = self.texts.iter().all(|text| text.read(cx).value().is_empty());
        if is_empty {
            let text = "Paste both versions above, or drop two files.";
            return empty(lucide("file-diff"), "Nothing to compare yet", text, cx).into_any_element();
        }
        if self.added == 0 && self.removed == 0 {
            return empty(lucide("equal"), "Both texts are the same", "", cx).into_any_element();
        }
        let this = cx.entity();
        let rows = list(self.list.clone(), move |index, _, cx| {
            this.update(cx, |this, cx| this.render_row(index, cx))
        });
        div()
            .size_full()
            .relative()
            .rounded(cx.theme().radius_lg)
            .overflow_hidden()
            .border_1()
            .border_color(theme::seam(cx))
            .bg(theme::surface(cx))
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(cx.theme().mono_font_size)
            .child(rows.size_full())
            .vertical_scrollbar(&self.list)
            .into_any_element()
    }
}

impl Screen for DiffPage {
    /// One file goes where there is room, two fill both sides.
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let first = usize::from(files.len() == 1 && !self.texts[0].read(cx).value().is_empty());
        for (side, file) in (first..2).zip(files) {
            match std::fs::read(&file) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    self.names[side] = file_name(&file);
                    self.texts[side].update(cx, |area, cx| area.set_value(text, window, cx));
                }
                Err(error) => fail(&error.into(), window, cx),
            }
        }
        self.compare(cx);
    }
}

impl Render for DiffPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let sides = [0, 1].map(|side| {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_1p5()
                .child(
                    div().text_sm().text_color(theme::quiet(cx)).truncate().child(self.names[side].clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(Textarea::new(&self.texts[side]).size_full().font_family(mono.clone())),
                )
        });
        let changes = self.added + self.removed > 0;
        let result = self.render_result(cx);
        catch_files(gpui::InteractiveElement::id(v_flex(), "work"), &self.tool.input, cx)
            .size_full()
            .p_5()
            .gap_4()
            .child(h_flex().h(gpui::relative(0.36)).flex_none().gap_4().items_stretch().children(sides))
            .child(
                h_flex()
                    .flex_none()
                    .gap_5()
                    .child(h_flex().flex_1().gap_4().font_medium().when(changes, |this| {
                        this.child(
                            div()
                                .text_color(theme::bad(cx))
                                .child(format!("{} removed", counted(self.removed, "line"))),
                        )
                        .child(
                            div()
                                .text_color(theme::good(cx))
                                .child(format!("{} added", counted(self.added, "line"))),
                        )
                    }))
                    .child(self.fields.clone())
                    .child(quiet_button("files", "file-plus", "Choose files").on_click(cx.listener(
                        |this, _, window, cx| {
                            browse(&this.tool.input, false, window, cx);
                        },
                    )))
                    .when(changes, |this| {
                        this.child(quiet_button("patch", "copy", "Copy as patch").on_click(
                            cx.listener(|this, _, window, cx| copy(diff::unified(&this.rows), window, cx)),
                        ))
                    }),
            )
            .child(div().flex_1().min_h_0().child(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_what_did_not_change() {
        let old: String = (0..30).map(|line| format!("line {line}\n")).collect();
        let new = old.replace("line 15\n", "line fifteen\n");
        let shown = fold(&diff::compare(&old, &new, Ignore::default()));
        let gaps: Vec<_> = shown.iter().filter(|row| matches!(row, Shown::Gap(_))).collect();
        assert_eq!((shown.len(), gaps), (9, vec![&Shown::Gap(12), &Shown::Gap(11)]));
    }
}
