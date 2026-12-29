//! A document or a picture with boxes on its pages, for the screens that edit one.

use std::path::{Path, PathBuf};

use gpui::{
    AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, Styled, Subscription,
    Task, Window, div, prelude::FluentBuilder,
};
use gpui_component::{Disableable, StyledExt, h_flex, v_flex};
use tuxbox_core::{
    job::extension,
    tools::{pdf, redact::Boxes},
};

use super::{
    icons::lucide,
    jobs::blocking,
    picture::{self, Picture},
    stage::{Area, Edited, Mode, Stage},
    widgets::{empty, icon_button, quiet_button},
};

/// Emitted when boxes change and when another page is shown.
pub struct PaperChanged;

pub struct Paper {
    pub file: Option<PathBuf>,
    pub count: u32,
    /// The page on screen, starting from 1.
    pub page: u32,
    /// The boxes of all pages except for the one on screen, which has them on the stage.
    boxes: Boxes,
    /// How large pages are drawn.
    side: u32,
    pub stage: Entity<Stage>,
    error: Option<String>,
    _loading: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<PaperChanged> for Paper {}

fn load(file: &Path, page: u32, side: u32) -> anyhow::Result<Picture> {
    match extension(file).as_str() {
        "pdf" => Ok(Picture::new(&pdf::render_page(file, page, side)?)),
        _ => picture::load(file, side),
    }
}

impl Paper {
    pub fn new(mode: Mode, cx: &mut Context<Self>) -> Self {
        let stage = cx.new(|cx| Stage::new(mode, cx));
        let subscription = cx.subscribe(&stage, |_, _, _: &Edited, cx| cx.emit(PaperChanged));
        Self {
            file: None,
            count: 0,
            page: 1,
            boxes: Boxes::new(),
            side: 1600,
            stage,
            error: None,
            _loading: Task::ready(()),
            _subscription: subscription,
        }
    }

    pub fn open(&mut self, file: PathBuf, window: &Window, cx: &mut Context<Self>) {
        self.side = picture::sharp(window);
        self.file = Some(file.clone());
        self.boxes.clear();
        self.count = 1;
        self.error = None;
        self.stage.update(cx, |stage, _| stage.areas.clear());
        self._loading = cx.spawn(async move |this, cx| {
            let count = blocking(move || {
                Ok(if extension(&file) == "pdf" { pdf::open(&file, "")?.get_pages().len() } else { 1 })
            })
            .await;
            this.update(cx, |this, cx| {
                match count {
                    Ok(count) => {
                        this.count = count as u32;
                        this.page = 1;
                        this.show(cx);
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.emit(PaperChanged);
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.file = None;
        cx.emit(PaperChanged);
        cx.notify();
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        let (Some(file), page, side) = (self.file.clone(), self.page, self.side) else { return };
        let areas = self.boxes.remove(&page).unwrap_or_default();
        self._loading = cx.spawn(async move |this, cx| {
            let picture = blocking(move || load(&file, page, side)).await;
            this.update(cx, |this, cx| {
                match picture {
                    Ok(picture) => this.stage.update(cx, |stage, cx| stage.show(picture, areas, cx)),
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub fn go(&mut self, page: u32, cx: &mut Context<Self>) {
        if page == self.page || !(1..=self.count).contains(&page) {
            return;
        }
        let areas = self.stage.update(cx, |stage, _| std::mem::take(&mut stage.areas));
        self.boxes.insert(self.page, areas);
        self.page = page;
        self.show(cx);
        cx.emit(PaperChanged);
        cx.notify();
    }

    /// The boxes of every page.
    pub fn boxes(&self, cx: &gpui::App) -> Boxes {
        let mut boxes = self.boxes.clone();
        boxes.insert(self.page, self.stage.read(cx).areas.clone());
        boxes.retain(|_, areas| !areas.is_empty());
        boxes
    }

    /// Adds boxes, leaving out those that are there already.
    pub fn add(&mut self, page: u32, areas: Vec<Area>, cx: &mut Context<Self>) {
        let add = |all: &mut Vec<Area>| {
            for area in areas {
                if !all.contains(&area) {
                    all.push(area);
                }
            }
        };
        if page == self.page {
            self.stage.update(cx, |stage, cx| {
                add(&mut stage.areas);
                cx.notify();
            });
        } else {
            add(self.boxes.entry(page).or_default());
        }
        cx.emit(PaperChanged);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.boxes.clear();
        self.stage.update(cx, |stage, cx| {
            stage.areas.clear();
            stage.selected = None;
            cx.notify();
        });
        cx.emit(PaperChanged);
        cx.notify();
    }
}

impl Render for Paper {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = &self.error {
            return empty(lucide("circle-alert"), "Couldn’t open this file", error.clone(), cx)
                .into_any_element();
        }
        let name = self.file.as_deref().map(super::widgets::file_name).unwrap_or_default();
        v_flex()
            .size_full()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(div().min_w_0().truncate().font_medium().child(name))
                    .child(
                        h_flex()
                            .gap_1()
                            .when(self.count > 1, |this| {
                                this.child(
                                    icon_button("previous", "chevron-left", "Previous page")
                                        .disabled(self.page == 1)
                                        .on_click(cx.listener(|this, _, _, cx| this.go(this.page - 1, cx))),
                                )
                                .child(format!("Page {} of {}", self.page, self.count))
                                .child(
                                    icon_button("next", "chevron-right", "Next page")
                                        .disabled(self.page == self.count)
                                        .on_click(cx.listener(|this, _, _, cx| this.go(this.page + 1, cx))),
                                )
                            })
                            .child(
                                quiet_button("close", "x", "Clear")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.stage.clone()))
            .into_any_element()
    }
}
