//! Fills in PDF forms, and finds the blanks of forms that were only meant for paper.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::{Context as _, Result};
use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    Disableable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    select::{Select, SelectEvent},
    switch::Switch,
    v_flex,
};
use tuxbox_core::{
    Job, Settings, Tool,
    tools::{
        counted,
        forms::{self, FormField, Kind},
        pdf,
    },
};

use crate::ui::{
    AppState,
    fields::{Choices, select},
    icons::lucide,
    jobs::{Work, blocking},
    paper::{Paper, PaperChanged},
    screen::{Screen, drop_zone},
    stage::Mode,
    theme,
    tool_page::{self, tray},
    widgets::{fail, labelled, quiet_button, saved},
};

enum State {
    Text(Entity<InputState>),
    Check,
    Choice(Entity<Choices>),
}

struct Row {
    field: FormField,
    /// Not in the document yet.
    is_new: bool,
    state: State,
}

pub struct FormsPage {
    tool: &'static Tool,
    paper: Entity<Paper>,
    rows: Vec<Row>,
    /// What is shown in the boxes of the page on screen.
    shown: Rc<RefCell<Vec<SharedString>>>,
    is_adding: bool,
    work: Option<Work>,
    _subscriptions: Vec<Subscription>,
    _inputs: Vec<Subscription>,
}

fn same_place(a: &FormField, b: &FormField) -> bool {
    a.page == b.page && a.area.iter().zip(b.area).all(|(a, b)| (a - b).abs() < 0.004)
}

/// Writes the answers into the document, adding the new fields first.
fn save(job: &Job, file: &Path, rows: &[(FormField, bool)], flat: bool) -> Result<PathBuf> {
    let mut document = pdf::open(file, "")?;
    let new: Vec<_> = rows.iter().filter(|(_, is_new)| *is_new).map(|(field, _)| field.clone()).collect();
    if !new.is_empty() {
        forms::add_fields(&mut document, &new)?;
    }
    let values: Result<Vec<_>> = forms::fields(&document)
        .iter()
        .map(|field| {
            let row = rows.iter().find(|(row, _)| row.name == field.name && same_place(row, field));
            let row = row.or_else(|| rows.iter().find(|(row, _)| same_place(row, field)));
            Ok(row.context("The form changed while it was being filled in")?.0.value.clone())
        })
        .collect();
    forms::fill(&mut document, &values?)?;
    if flat { forms::flatten(job, &mut document, file) } else { pdf::save(job, &mut document, file) }
}

impl FormsPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paper = cx.new(|cx| Paper::new(Mode::Pick, cx));
        let shown: Rc<RefCell<Vec<SharedString>>> = Rc::default();
        let texts = shown.clone();
        paper.read(cx).stage.clone().update(cx, |stage, _| {
            stage.set_content(move |index, _, cx| {
                let text = texts.borrow().get(index).cloned().unwrap_or_default();
                div()
                    .size_full()
                    .overflow_hidden()
                    .px_0p5()
                    .bg(theme::amber(cx).opacity(0.16))
                    .text_color(gpui::rgb(0x14181d))
                    .text_size(px(11.))
                    .line_height(px(13.))
                    .child(text)
                    .into_any_element()
            });
        });
        let subscription = cx.subscribe_in(&paper, window, |this, _, _: &PaperChanged, window, cx| {
            this.paper_changed(window, cx)
        });
        Self {
            tool,
            paper,
            rows: Vec::new(),
            shown,
            is_adding: false,
            work: None,
            _subscriptions: vec![subscription],
            _inputs: Vec::new(),
        }
    }

    fn on_page(&self, page: u32) -> impl Iterator<Item = usize> {
        self.rows.iter().enumerate().filter(move |(_, row)| row.field.page == page).map(|(index, _)| index)
    }

    fn add_row(&mut self, field: FormField, is_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.rows.len();
        let state = match &field.kind {
            Kind::Text => {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(field.value.clone()));
                self._inputs.push(cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.rows[index].field.value = input.read(cx).value().to_string();
                        cx.notify();
                    }
                }));
                State::Text(input)
            }
            Kind::Check => State::Check,
            Kind::Choice(choices) => {
                let choices = choices.iter().map(|choice| (choice.clone(), choice.clone())).collect();
                let menu = select(choices, &field.value, window, cx);
                self._inputs.push(cx.subscribe(&menu, move |this, _, event: &SelectEvent<_>, cx| {
                    let SelectEvent::Confirm(value) = event;
                    this.rows[index].field.value =
                        value.as_ref().map(ToString::to_string).unwrap_or_default();
                    cx.notify();
                }));
                State::Choice(menu)
            }
        };
        self.rows.push(Row { field, is_new, state });
    }

    fn show_fields(
        &mut self,
        fields: Vec<FormField>,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for field in fields {
            let (page, area) = (field.page, field.area);
            self.add_row(field, is_new, window, cx);
            self.paper.update(cx, |paper, cx| paper.add(page, vec![area], cx));
        }
        cx.notify();
    }

    /// Follows what happened on the page: a click on a field, or a new one.
    fn paper_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paper = self.paper.read(cx);
        let (page, stage) = (paper.page, paper.stage.clone());
        let (areas, selected) = (stage.read(cx).areas.clone(), stage.read(cx).selected);
        let rows: Vec<_> = self.on_page(page).collect();
        if self.is_adding && areas.len() > rows.len() {
            let name = format!("Field {}", self.rows.len() + 1);
            let area = areas[areas.len() - 1];
            // Small and square means a box to tick.
            let is_check = area[2] < 0.035 && area[3] < 0.035;
            let kind = if is_check { Kind::Check } else { Kind::Text };
            self.add_row(FormField { name, kind, value: String::new(), page, area }, true, window, cx);
        } else if let Some(row) =
            selected.and_then(|index| rows.get(index)).and_then(|row| self.rows.get_mut(*row))
        {
            match &row.state {
                State::Text(input) => input.update(cx, |input, cx| input.focus(window, cx)),
                State::Check if !self.is_adding => {
                    row.field.value = (row.field.value != "true").to_string();
                }
                _ => {}
            }
        }
        cx.notify();
    }

    fn find_blanks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.paper.read(cx).file.clone() else { return };
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| forms::detect(&AppState::job(monitor, Settings::default()), &file),
            |this: &mut Self, found, window, cx| {
                this.work = None;
                match found {
                    Ok(found) => {
                        let note = match found.len() {
                            0 => Notification::info("No blanks found. You can draw fields yourself."),
                            count => Notification::success(format!("Found {}", counted(count, "field"))),
                        };
                        window.push_notification(note, cx);
                        this.show_fields(found, true, window, cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn save(&mut self, flat: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.paper.read(cx).file.clone() else { return };
        let rows: Vec<_> = self.rows.iter().map(|row| (row.field.clone(), row.is_new)).collect();
        let out = AppState::global(cx).output_dir(self.tool);
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                save(&Job { out, ..AppState::job(monitor, Settings::default()) }, &file, &rows, flat)
            },
            |this: &mut Self, result, window, cx| {
                this.work = None;
                saved(result, window, cx);
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = &self.rows[index];
        let name: SharedString = row.field.name.clone().into();
        match &row.state {
            State::Text(input) => labelled(name, None, Input::new(input), cx),
            State::Choice(menu) => {
                labelled(name.clone(), None, Select::new(menu).accessibility_label(name), cx)
            }
            State::Check => h_flex()
                .justify_between()
                .gap_3()
                .child(div().min_w_0().truncate().child(name.clone()))
                .child(
                    Switch::new(("check", index))
                        .accessibility_label(name)
                        .checked(row.field.value == "true")
                        .on_change(cx.listener(move |this, on: &bool, _, cx| {
                            this.rows[index].field.value = on.to_string();
                            cx.notify();
                        })),
                )
                .into_any_element(),
        }
    }
}

impl Screen for FormsPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let file = files[0].clone();
        self.rows.clear();
        self._inputs.clear();
        self.paper.update(cx, |paper, cx| paper.open(file.clone(), window, cx));
        cx.spawn_in(window, async move |this, cx| {
            let found = blocking(move || Ok(forms::fields(&pdf::open(&file, "")?))).await;
            // The page view reports files that can't be opened.
            this.update_in(cx, |this, window, cx| {
                this.show_fields(found.unwrap_or_default(), false, window, cx);
            })
            .ok();
        })
        .detach();
    }
}

impl Render for FormsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = &self.tool.input;
        let paper = self.paper.read(cx);
        let (has_file, page, count) = (paper.file.is_some(), paper.page, paper.count);
        let rows: Vec<_> = self.on_page(page).collect();
        *self.shown.borrow_mut() = rows
            .iter()
            .map(|index| match (&self.rows[*index].field.kind, self.rows[*index].field.value.as_str()) {
                (Kind::Check, "true") => "✓".into(),
                (Kind::Check, _) => "".into(),
                (_, value) => value.to_owned().into(),
            })
            .collect();
        let work = if has_file { self.paper.clone().into_any_element() } else { drop_zone(input, cx) };
        let is_busy = self.work.is_some();
        let settings = v_flex()
            .gap_4()
            .when(has_file, |this| {
                let title = match (rows.len(), count) {
                    (0, _) if self.rows.is_empty() => "This PDF has no fields yet".to_owned(),
                    (0, _) => "No fields on this page".to_owned(),
                    (rows, 1) => counted(rows, "field"),
                    (rows, _) => format!("{} on this page", counted(rows, "field")),
                };
                this.child(div().font_medium().child(title))
            })
            .children(rows.iter().map(|index| self.render_row(*index, cx)))
            .when(has_file && self.rows.is_empty(), |this| {
                this.child(
                    div()
                        .text_color(theme::quiet(cx))
                        .child("It was made for paper. TuxBox can find the blanks for you."),
                )
                .child(
                    Button::new("find")
                        .outline()
                        .icon(lucide("scan-text"))
                        .label("Find the blanks")
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, window, cx| this.find_blanks(window, cx))),
                )
            })
            .when(has_file, |this| {
                let label = if self.is_adding { "Done drawing" } else { "Draw a field" };
                this.child(quiet_button("add", "square-dashed-mouse-pointer", label).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.is_adding = !this.is_adding;
                        let mode = if this.is_adding { Mode::Draw } else { Mode::Pick };
                        this.paper.read(cx).stage.clone().update(cx, |stage, cx| stage.set_mode(mode, cx));
                        cx.notify();
                    },
                )))
            });
        let ready = has_file && !self.rows.is_empty();
        let buttons = match &self.work {
            Some(work) => work.render(),
            None => v_flex()
                .gap_2()
                .child(
                    Button::new("flatten")
                        .outline()
                        .w_full()
                        .icon(lucide("lock"))
                        .label("Save flattened")
                        .tooltip("The answers become part of the page and can’t be changed")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))),
                )
                .child(
                    Button::new("save")
                        .primary()
                        .large()
                        .w_full()
                        .icon(lucide("download"))
                        .label("Save form")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx))),
                )
                .into_any_element(),
        };
        let tray = tray(settings, Some(buttons), cx);
        tool_page::page(self.tool, work, tray, cx)
    }
}
