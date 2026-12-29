//! Covers parts of a picture or a PDF.

use std::path::PathBuf;

use anyhow::Result;
use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    v_flex,
};
use tuxbox_core::{
    Job, Monitor, Settings, Tool,
    job::extension,
    tools::{images, ocr, pdf::Word, redact},
};

use crate::ui::{
    AppState,
    fields::Fields,
    icons::lucide,
    jobs::Work,
    paper::{Paper, PaperChanged},
    screen::{Screen, drop_zone},
    stage::Mode,
    theme,
    tool_page::{page, tray},
    widgets::{fail, labelled, quiet_button, saved},
};

pub struct RedactPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    paper: Entity<Paper>,
    phrase: Entity<InputState>,
    /// The words of every page, once something was searched.
    words: Option<Vec<Vec<Word>>>,
    work: Option<Work>,
    _subscriptions: Vec<Subscription>,
}

/// The words of every page of a PDF, or of a picture.
fn read(job: &Job, file: &std::path::Path) -> Result<Vec<Vec<Word>>> {
    if extension(file) == "pdf" {
        let pages = ocr::read_pdf(job, file, "auto", false)?.into_iter();
        return Ok(pages
            .map(|(words, is_scan)| if is_scan { redact::with_room(words) } else { words })
            .collect());
    }
    Ok(vec![redact::with_room(ocr::recognize(job, file, "auto")?)])
}

impl RedactPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let phrase = cx.new(|cx| InputState::new(window, cx).placeholder("A name, number or phrase"));
        let paper = cx.new(|cx| Paper::new(Mode::Draw, cx));
        paper.read(cx).stage.clone().update(cx, |stage, _| {
            stage.set_content(|_, _, _| div().size_full().bg(gpui::black().opacity(0.72)).into_any_element());
        });
        let subscriptions = vec![
            cx.subscribe_in(&phrase, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.find_phrase(window, cx);
                }
            }),
            cx.subscribe(&paper, |_, _, _: &PaperChanged, cx| cx.notify()),
        ];
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            paper,
            phrase,
            words: None,
            work: None,
            _subscriptions: subscriptions,
        }
    }

    /// Marks what `pick` chooses from the words of each page.
    fn mark(
        &mut self,
        pick: impl Fn(&[Word]) -> Vec<[f64; 4]> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(words) = &self.words else {
            let Some(file) = self.paper.read(cx).file.clone() else { return };
            self.work = Some(Work::start(
                self.tool,
                false,
                window,
                cx,
                move |monitor| read(&AppState::job(monitor, Settings::default()), &file),
                move |this: &mut Self, words, window, cx| {
                    this.work = None;
                    match words {
                        Ok(words) => {
                            this.words = Some(words);
                            this.mark(pick, window, cx);
                        }
                        Err(error) => fail(&error, window, cx),
                    }
                    cx.notify();
                },
            ));
            return cx.notify();
        };
        let found: Vec<_> = words.iter().map(|words| pick(words)).collect();
        let count: usize = found.iter().map(Vec::len).sum();
        self.paper.update(cx, |paper, cx| {
            for (index, areas) in found.into_iter().enumerate().filter(|(_, areas)| !areas.is_empty()) {
                paper.add(index as u32 + 1, areas, cx);
            }
        });
        let note = match count {
            0 => Notification::info("Nothing found"),
            1 => Notification::success("Marked 1 place"),
            _ => Notification::success(format!("Marked {count} places")),
        };
        window.push_notification(note, cx);
    }

    fn find_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let phrase = self.phrase.read(cx).value().to_string();
        if !phrase.trim().is_empty() {
            self.mark(move |words| redact::find(words, &phrase), window, cx);
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(file), boxes) = (self.paper.read(cx).file.clone(), self.paper.read(cx).boxes(cx)) else {
            return;
        };
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        let out = AppState::global(cx).output_dir(self.tool);
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor: &Monitor| {
                let job = Job { out, ..AppState::job(monitor, settings) };
                if extension(&file) == "pdf" {
                    return redact::redact(&job, &file, &boxes, job.settings.on("keep_text"));
                }
                let mut picture = images::open(&file)?.into_rgba8();
                let strength = job.settings.number("strength");
                for area in boxes.values().flatten() {
                    images::cover(&mut picture, *area, job.settings.get("style"), strength);
                }
                images::save_like(&job, &picture.into(), &file)
            },
            |this: &mut Self, result, window, cx| {
                this.work = None;
                saved(result, window, cx);
                cx.notify();
            },
        ));
        cx.notify();
    }
}

impl Screen for RedactPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.words = None;
        self.paper.update(cx, |paper, cx| paper.open(files[0].clone(), window, cx));
        cx.notify();
    }
}

impl Render for RedactPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = &self.tool.input;
        let paper = self.paper.read(cx);
        let has_file = paper.file.is_some();
        let boxes: usize = paper.boxes(cx).values().map(Vec::len).sum();
        let has_selection = paper.stage.read(cx).selected.is_some();
        let work = if has_file { self.paper.clone().into_any_element() } else { drop_zone(input, cx) };
        let settings = v_flex()
            .gap_5()
            .child(self.fields.clone())
            .child(labelled(
                "Find and mark",
                None,
                h_flex().gap_2().child(Input::new(&self.phrase)).child(
                    Button::new("find")
                        .outline()
                        .icon(lucide("search"))
                        .tooltip("Mark every match")
                        .on_click(cx.listener(|this, _, window, cx| this.find_phrase(window, cx))),
                ),
                cx,
            ))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        Button::new("private")
                            .outline()
                            .icon(lucide("fingerprint-pattern"))
                            .label("Mark private details")
                            .tooltip("Emails, phone, card and account numbers")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.mark(redact::private_details, window, cx);
                            })),
                    )
                    .child(
                        Button::new("lines")
                            .outline()
                            .icon(lucide("text-align-start"))
                            .label("Mark all text")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.mark(redact::text_lines, window, cx)),
                            ),
                    ),
            )
            .when(boxes > 0, |this| {
                this.child(
                    h_flex()
                        .justify_between()
                        .child(match boxes {
                            1 => "1 box".to_owned(),
                            count => format!("{count} boxes"),
                        })
                        .child(
                            h_flex()
                                .child(
                                    quiet_button("remove", "trash", "Remove")
                                        .disabled(!has_selection)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let stage = this.paper.read(cx).stage.clone();
                                            stage.update(cx, |stage, cx| stage.remove_selected(cx));
                                        })),
                                )
                                .child(quiet_button("clear-boxes", "x", "Clear").on_click(cx.listener(
                                    |this, _, _, cx| this.paper.update(cx, |paper, cx| paper.clear(cx)),
                                ))),
                        ),
                )
            })
            .when(boxes == 0 && has_file, |this| {
                this.child(
                    div()
                        .text_color(theme::quiet(cx))
                        .child("Drag over what should disappear, or let TuxBox find it."),
                )
            });
        let button = match &self.work {
            Some(work) => work.render(),
            None => Button::new("save")
                .primary()
                .large()
                .w_full()
                .icon(lucide("shield-check"))
                .label("Redact and save")
                .disabled(boxes == 0 || !has_file)
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
                .into_any_element(),
        };
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
