//! A conversation about a document.

use std::{
    ops::Range,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, Subscription, Task, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    text::TextView,
    v_flex,
};
use serde_json::{Value, json};
use tuxbox_core::{
    Settings, Tool,
    job::Cancelled,
    tools::{
        counted,
        llm::{self, Passage},
        office,
    },
};

use crate::ui::{
    AppState,
    fields::Fields,
    icons::lucide,
    jobs::Work,
    screen::{Screen, drop_zone},
    theme,
    tool_page::{page, tray},
    widgets::{fail, file_name, labelled, quiet_button},
};

const SUGGESTIONS: [&str; 3] = [
    "Summarize the key points",
    "What are the dates and deadlines?",
    "Which names and amounts does it mention?",
];

struct Turn {
    question: String,
    answer: String,
    passages: Vec<Passage>,
}

pub struct AskPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    file: Option<PathBuf>,
    pages: Vec<String>,
    turns: Vec<Turn>,
    question: Entity<InputState>,
    find: Entity<InputState>,
    /// The text of an answer while it is written.
    partial: Arc<Mutex<String>>,
    /// The page whose passages are shown.
    shown: Option<(usize, usize)>,
    scroll: ScrollHandle,
    work: Option<Work>,
    _ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// The pages an answer cites as `[p. 3]` or `[p. 3, 5]`, in order.
fn cited(answer: &str) -> Vec<usize> {
    let mut pages = Vec::new();
    for part in answer.split("[p.").skip(1) {
        let inside = part.split(']').next().unwrap_or_default();
        let numbers =
            inside.split(|c: char| !c.is_ascii_digit()).filter_map(|number| number.parse::<usize>().ok());
        pages.extend(numbers);
    }
    pages.sort_unstable();
    pages.dedup();
    pages
}

/// Lines that contain `words`, with their page and where the match is.
fn matches(pages: &[String], words: &str) -> Vec<(usize, String, Range<usize>)> {
    let words = words.trim().to_lowercase();
    if words.is_empty() {
        return Vec::new();
    }
    let lines =
        pages.iter().enumerate().flat_map(|(index, page)| page.lines().map(move |line| (index + 1, line)));
    lines
        .filter_map(|(page, line)| {
            // Lowercase text can have another length. A match that doesn't fit then isn't highlighted.
            let start = line.to_lowercase().find(&words)?;
            let range = start..start + words.len();
            let range = if line.get(range.clone()).is_some() { range } else { 0..0 };
            Some((page, line.to_owned(), range))
        })
        .take(100)
        .collect()
}

impl AskPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let question = cx.new(|cx| InputState::new(window, cx).placeholder("Ask about this document"));
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find in document"));
        let subscriptions = vec![
            cx.subscribe_in(&question, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let question = this.question.read(cx).value().to_string();
                    this.ask(question, window, cx);
                }
            }),
            cx.subscribe(&find, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            file: None,
            pages: Vec::new(),
            turns: Vec::new(),
            question,
            find,
            partial: Arc::default(),
            shown: None,
            scroll: ScrollHandle::new(),
            work: None,
            _ticker: None,
            _subscriptions: subscriptions,
        }
    }

    fn ask(&mut self, question: String, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        if question.trim().is_empty() || self.pages.is_empty() || self.work.is_some() {
            return;
        }
        // The last few questions are enough to understand “and when does it end?”.
        let recent = self.turns.len().saturating_sub(4);
        let history: Vec<Value> = self.turns[recent..]
            .iter()
            .flat_map(|turn| {
                [llm::user(&turn.question), json!({ "role": "assistant", "content": turn.answer })]
            })
            .collect();
        let pages = self.pages.clone();
        let partial: Arc<Mutex<String>> = Arc::default();
        self.partial = partial.clone();
        self.turns.push(Turn { question: question.clone(), answer: String::new(), passages: Vec::new() });
        self.question.update(cx, |input, cx| input.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                llm::ask(monitor, settings.get("model"), &pages, &history, &question, |text| {
                    partial.lock().unwrap().push_str(text);
                })
            },
            |this: &mut Self, result, window, cx| {
                this.work = None;
                this._ticker = None;
                let Some(turn) = this.turns.last_mut() else { return };
                match result {
                    Ok((answer, passages)) => (turn.answer, turn.passages) = (answer, passages),
                    Err(error) if error.is::<Cancelled>() => {
                        turn.answer = this.partial.lock().unwrap().clone();
                    }
                    Err(error) => {
                        let turn = this.turns.pop();
                        fail(&error, window, cx);
                        let question = turn.map(|turn| turn.question).unwrap_or_default();
                        this.question.update(cx, |input, cx| input.set_value(question, window, cx));
                    }
                }
                this.scroll.scroll_to_bottom();
                cx.notify();
            },
        ));
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let shown = this.update(cx, |this, cx| {
                    this.scroll.scroll_to_bottom();
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn render_turn(&self, index: usize, turn: &Turn, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_open = self.work.is_some() && index + 1 == self.turns.len();
        let answer = if is_open { self.partial.lock().unwrap().clone() } else { turn.answer.clone() };
        let is_waiting = answer.is_empty();
        let has_pages = self.pages.len() > 1;
        let references = cited(&turn.answer).into_iter().filter(|_| has_pages).map(|page| {
            let is_shown = self.shown == Some((index, page));
            Button::new(("page", index * 10_000 + page))
                .xsmall()
                .outline()
                .label(format!("Page {page}"))
                .aria_selected(is_shown)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown = (!is_shown).then_some((index, page));
                    cx.notify();
                }))
        });
        let references: Vec<_> = references.collect();
        v_flex()
            .gap_3()
            .child(
                h_flex().justify_end().child(
                    div()
                        .max_w(px(520.))
                        .px_3p5()
                        .py_2()
                        .rounded(cx.theme().radius_lg)
                        .bg(cx.theme().secondary)
                        .child(turn.question.clone()),
                ),
            )
            .child(if is_waiting {
                div().text_color(theme::quiet(cx)).child("Reading…").into_any_element()
            } else {
                TextView::markdown(("answer", index), answer).selectable(true).into_any_element()
            })
            .when(!references.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_1p5().children(references))
            })
    }

    fn render_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.file.as_deref().map(file_name).unwrap_or_default();
        let turns: Vec<_> =
            self.turns.iter().enumerate().map(|(index, turn)| self.render_turn(index, turn, cx)).collect();
        let is_busy = self.work.is_some();
        let body = if self.pages.is_empty() {
            div().text_color(theme::quiet(cx)).child("Reading the document…").into_any_element()
        } else if turns.is_empty() {
            let suggestions = SUGGESTIONS.map(|text| {
                Button::new(text)
                    .outline()
                    .label(text)
                    .on_click(cx.listener(move |this, _, window, cx| this.ask(text.into(), window, cx)))
            });
            v_flex()
                .size_full()
                .justify_end()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .text_color(theme::quiet(cx))
                        .child("Start with one of these, or ask your own question."),
                )
                .children(suggestions)
                .into_any_element()
        } else {
            div()
                .size_full()
                .relative()
                .child(
                    v_flex()
                        .id("turns")
                        .size_full()
                        .gap_6()
                        .pr_3()
                        .track_scroll(&self.scroll)
                        .overflow_y_scroll()
                        .children(turns),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        v_flex()
            .size_full()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .child(div().min_w_0().truncate().font_medium().child(name))
                            .when(self.pages.len() > 1, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .text_color(theme::quiet(cx))
                                        .child(counted(self.pages.len(), "page")),
                                )
                            }),
                    )
                    .child(quiet_button("other", "x", "Clear").on_click(cx.listener(|this, _, _, cx| {
                        (this.file, this.work, this._ticker, this.shown) = (None, None, None, None);
                        (this.pages, this.turns) = (Vec::new(), Vec::new());
                        cx.notify();
                    }))),
            )
            .child(div().flex_1().min_h_0().child(body))
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.question).large().disabled(self.pages.is_empty()))
                    .child(if is_busy && !self.turns.is_empty() {
                        Button::new("stop").large().outline().label("Stop").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.work.iter().for_each(|work| work.monitor.cancel());
                                cx.notify();
                            },
                        ))
                    } else {
                        Button::new("ask")
                            .large()
                            .primary()
                            .icon(lucide("arrow-up"))
                            .accessibility_label("Ask")
                            .disabled(is_busy || self.pages.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| {
                                let question = this.question.read(cx).value().to_string();
                                this.ask(question, window, cx);
                            }))
                    }),
            )
            .into_any_element()
    }

    /// What the tray shows below the model: matches of the search, or the source of an answer.
    fn render_sources(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let words = self.find.read(cx).value();
        let quote = |title: String, text: gpui::StyledText| {
            v_flex()
                .gap_1()
                .child(div().text_sm().text_color(theme::quiet(cx)).child(title))
                .child(div().text_sm().child(text))
        };
        if !words.trim().is_empty() {
            let found = matches(&self.pages, &words);
            if found.is_empty() {
                let text = "These words aren’t in the document.";
                return Some(div().text_color(theme::quiet(cx)).child(text).into_any_element());
            }
            let mark = gpui::HighlightStyle {
                background_color: Some(theme::amber(cx).opacity(0.35)),
                ..Default::default()
            };
            let rows = found.into_iter().map(|(page, line, range)| {
                quote(format!("Page {page}"), gpui::StyledText::new(line).with_highlights([(range, mark)]))
            });
            return Some(v_flex().gap_3().children(rows).into_any_element());
        }
        let (turn, page) = self.shown?;
        let passages = self.turns.get(turn)?.passages.iter().filter(|passage| passage.page == page);
        let quotes = passages.map(|passage| {
            quote(format!("Page {page}"), gpui::StyledText::new(passage.text.trim().to_owned()))
        });
        Some(v_flex().gap_3().children(quotes).into_any_element())
    }
}

impl Screen for AskPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let file = files[0].clone();
        (self.pages, self.turns, self.shown) = (Vec::new(), Vec::new(), None);
        self.file = Some(file.clone());
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                let pages = office::read_pages(&AppState::job(monitor, Settings::default()), &file)?;
                let has_text = pages.iter().any(|page| !page.trim().is_empty());
                anyhow::ensure!(has_text, "There is no text in this document");
                Ok(pages)
            },
            |this: &mut Self, pages, window, cx| {
                this.work = None;
                match pages {
                    Ok(pages) => {
                        this.pages = pages;
                        this.question.update(cx, |input, cx| input.focus(window, cx));
                    }
                    Err(error) => {
                        this.file = None;
                        fail(&error, window, cx);
                    }
                }
                cx.notify();
            },
        ));
        cx.notify();
    }
}

impl Render for AskPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let work = match self.file {
            Some(_) => self.render_chat(cx),
            None => drop_zone(&self.tool.input, cx),
        };
        let progress = self.work.as_ref().filter(|_| self.turns.is_empty() && self.file.is_some());
        let settings = v_flex()
            .gap_5()
            .child(self.fields.clone())
            .when(!self.pages.is_empty(), |this| {
                this.child(labelled(
                    "Search the text yourself",
                    None,
                    Input::new(&self.find).cleanable(true),
                    cx,
                ))
            })
            .children(self.render_sources(cx));
        let tray = tray(settings, progress.map(Work::render), cx);
        page(self.tool, work, tray, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_page_references() {
        assert_eq!(cited("Rent is due on the 1st [p. 3]. Dogs are fine [p. 1, 3] [p. 12]."), [1, 3, 12]);
        assert!(cited("No sources").is_empty());
    }

    #[test]
    fn finds_words_on_their_page() {
        let pages = ["One\nTwo".to_owned(), "the İ two".to_owned()];
        let found = matches(&pages, "two");
        assert_eq!(found.iter().map(|(page, ..)| *page).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(found[0].2, 0..3);
        assert!(matches(&pages, " ").is_empty());
    }
}
