//! Copies text that can't be selected, from the screen or a picture.

use std::path::PathBuf;

use anyhow::Result;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Textarea, TextareaState},
    notification::Notification,
    v_flex,
};
use tuxbox_core::{
    Job, Tool,
    tools::{counted, ocr, pdf},
};

use crate::ui::{
    AppState, desktop,
    fields::Fields,
    icons::{self, lucide},
    jobs::Work,
    screen::{Screen, browse},
    theme,
    tool_page::{page, tray},
    widgets::{copy, empty, fail, pressable, quiet_button},
};

const HISTORY: usize = 20;

pub struct CaptureTextPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    text: Entity<TextareaState>,
    /// What was read since the window opened, the newest first.
    history: Vec<SharedString>,
    is_waiting: bool,
    work: Option<Work>,
}

/// The text in a picture, line by line.
fn read(job: &Job, picture: &std::path::Path) -> Result<String> {
    let words = ocr::recognize(job, picture, job.settings.get("language"))?;
    Ok(pdf::lines(&words))
}

impl CaptureTextPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            text: cx.new(|cx| TextareaState::new(window, cx)),
            history: Vec::new(),
            is_waiting: false,
            work: None,
        }
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hide = self.fields.read(cx).get("hide") == "true";
        self.is_waiting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let shot = desktop::capture(true, hide, 0, cx).await;
            this.update_in(cx, |this, window, cx| {
                this.is_waiting = false;
                match shot {
                    Ok(Some(shot)) => this.recognize(
                        move |job| {
                            let file = tempfile::Builder::new().suffix(".png").tempfile()?;
                            shot.save(file.path())?;
                            read(job, file.path())
                        },
                        window,
                        cx,
                    ),
                    Ok(None) => {}
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn recognize(
        &mut self,
        work: impl FnOnce(&Job) -> Result<String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                monitor.message("Reading the text");
                work(&AppState::job(monitor, settings))
            },
            |this: &mut Self, text, window, cx| {
                this.work = None;
                match text {
                    Ok(text) if text.trim().is_empty() => {
                        window.push_notification(Notification::info("There is no text in this picture"), cx);
                    }
                    Ok(text) => this.show(text, window, cx),
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn show(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |area, cx| area.set_value(text.clone(), window, cx));
        if self.fields.read(cx).get("copy") == "true" {
            copy(text.clone(), window, cx);
        }
        self.history.retain(|old| **old != *text);
        self.history.insert(0, text.into());
        self.history.truncate(HISTORY);
    }

    fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = self.history.iter().enumerate().skip(1).map(|(index, text)| {
            let shown = text.clone();
            div()
                .id(("old", index))
                .px_2()
                .py_1p5()
                .rounded(cx.theme().radius)
                .map(|this| pressable(this, text.clone(), cx))
                .hover(|this| this.bg(cx.theme().list_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.text.update(cx, |area, cx| area.set_value(shown.clone(), window, cx));
                }))
                .child(div().truncate().child(SharedString::from(text.replace('\n', " "))))
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_1()
            .child(div().text_sm().text_color(theme::quiet(cx)).child("Captured before"))
            .children(rows)
    }
}

impl Screen for CaptureTextPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.recognize(
            move |job| {
                let texts = files.iter().map(|file| read(job, file)).collect::<Result<Vec<_>>>()?;
                Ok(texts.join("\n\n"))
            },
            window,
            cx,
        );
    }
}

impl Render for CaptureTextPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let words = self.text.read(cx).value().split_whitespace().count();
        let work = if self.history.is_empty() {
            empty(
                icons::tool(self.tool),
                "Read text from anywhere on the screen",
                "Videos, pictures, dialogs. Choose an area and its text is copied. Pictures can be dropped here too.",
                cx,
            )
            .into_any_element()
        } else {
            v_flex()
                .size_full()
                .gap_3()
                .child(div().flex_1().min_h_0().child(Textarea::new(&self.text).size_full()))
                .child(
                    h_flex()
                        .justify_between()
                        .text_color(theme::quiet(cx))
                        .child(counted(words, "word"))
                        .child(quiet_button("copy", "copy", "Copy all").on_click(cx.listener(
                            |this, _, window, cx| copy(this.text.read(cx).value().to_string(), window, cx),
                        ))),
                )
                .into_any_element()
        };
        let button =
            match &self.work {
                Some(work) => work.render(),
                None => v_flex()
                    .gap_2()
                    .child(Button::new("open").outline().w_full().label("Open a picture").on_click(
                        cx.listener(|this, _, window, cx| browse(&this.tool.input, false, window, cx)),
                    ))
                    .child(
                        Button::new("capture")
                            .primary()
                            .large()
                            .w_full()
                            .icon(lucide("scan-text"))
                            .label(if self.is_waiting { "Waiting for the area" } else { "Choose an area" })
                            .disabled(self.is_waiting)
                            .on_click(cx.listener(|this, _, window, cx| this.capture(window, cx))),
                    )
                    .into_any_element(),
            };
        let settings = v_flex()
            .gap_6()
            .child(self.fields.clone())
            .when(self.history.len() > 1, |this| this.child(self.render_history(cx)));
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
