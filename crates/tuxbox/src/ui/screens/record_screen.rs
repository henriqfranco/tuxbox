//! Records a display, a window or an area.

use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    notification::Notification,
    v_flex,
};
use tuxbox_core::{
    Job, Output, OutputDir, Tool,
    tools::recorder::{self, Source},
};

use crate::ui::{
    AppState,
    desktop::Cast,
    fields::Fields,
    icons::{self, lucide},
    jobs::{Work, blocking},
    picture::Picture,
    results::Results,
    screen::Screen,
    stage::{Mode, Stage},
    theme,
    tool_page::{page, tray},
    widgets::{empty, fail},
};

pub struct RecordScreenPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    stage: Entity<Stage>,
    /// What the desktop shares with us, while recording or choosing an area.
    cast: Option<Cast>,
    source: Option<Source>,
    size: (u32, u32),
    is_waiting: bool,
    work: Option<Work>,
    results: Option<Entity<Results>>,
}

impl RecordScreenPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            stage: cx.new(|cx| Stage::new(Mode::Crop, cx)),
            cast: None,
            source: None,
            size: (0, 0),
            is_waiting: false,
            work: None,
            results: None,
        }
    }

    /// Asks what to record. An area is chosen on a picture of the display.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.fields.read(cx);
        let (what, pointer) = (fields.get("what").to_owned(), fields.get("pointer") == "true");
        self.is_waiting = true;
        self.results = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let chosen = async {
                let Some(cast) = Cast::choose(what == "window", pointer).await? else { return Ok(None) };
                let source = cast.source().await?;
                let still = blocking(move || recorder::still(source)).await?;
                let source = cast.source().await?;
                anyhow::Ok(Some((cast, still, source)))
            };
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| {
                this.is_waiting = false;
                match chosen {
                    Ok(Some((cast, still, source))) => {
                        this.size = (still.width(), still.height());
                        this.cast = Some(cast);
                        this.source = Some(source);
                        if what == "area" {
                            let picture = Picture::new(&still);
                            this.stage.update(cx, |stage, cx| {
                                stage.show(picture, vec![[0.25, 0.25, 0.5, 0.5]], cx);
                            });
                        } else {
                            this.record(None, window, cx);
                        }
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

    fn record(&mut self, area: Option<[f64; 4]>, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        // Each source is good for one recording.
        let (Some(source), size) = (self.source.take(), self.size) else { return };
        let out = OutputDir::new(AppState::global(cx).config.output_folder());
        let work = Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                let job = Job { out, ..AppState::job(monitor, settings) };
                recorder::screen(&job, source, size, area)
            },
            |this: &mut Self, file, window, cx| {
                this.finish(cx);
                match file {
                    Ok(file) => {
                        let note = Notification::success("The recording is saved").in_app_and_system();
                        window.push_notification(note, cx);
                        let output = Output::files(vec![file]);
                        this.results = Some(cx.new(|cx| Results::new(output, false, window, cx)));
                    }
                    Err(error) => fail(&error, window, cx),
                }
            },
        );
        self.work = Some(work);
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.work = None;
        self.source = None;
        if let Some(cast) = self.cast.take() {
            cx.background_spawn(cast.close()).detach();
        }
        cx.notify();
    }
}

impl Screen for RecordScreenPage {
    fn take_files(&mut self, _: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for RecordScreenPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_choosing = self.cast.is_some() && self.work.is_none();
        let work = if is_choosing {
            v_flex()
                .size_full()
                .gap_3()
                .child(div().text_color(theme::quiet(cx)).child("Drag over the part to record"))
                .child(div().flex_1().min_h_0().child(self.stage.clone()))
                .into_any_element()
        } else if let Some(results) = &self.results {
            results.clone().into_any_element()
        } else if self.work.is_some() {
            let detail = if cfg!(windows) {
                "Minimize this window if it is in the way. Stop here when you are done."
            } else {
                "Minimize this window if it is in the way. Stop here, or with the recording sign in your top bar."
            };
            empty(lucide("disc").text_color(theme::bad(cx)), "Recording", detail, cx).into_any_element()
        } else {
            let detail = "You choose the display or window next. The recording stays on this computer.";
            empty(icons::tool(self.tool), "Nothing recorded yet", detail, cx).into_any_element()
        };
        let button = Button::new("record").primary().large().w_full();
        let button = match &self.work {
            Some(work) => work.render(),
            None if is_choosing => v_flex()
                .gap_2()
                .child(
                    Button::new("cancel")
                        .outline()
                        .w_full()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                )
                .child(button.icon(lucide("disc")).label("Record this part").on_click(cx.listener(
                    |this, _, window, cx| {
                        let area = this.stage.read(cx).areas.first().copied();
                        this.record(area, window, cx);
                    },
                )))
                .into_any_element(),
            None => button
                .icon(lucide("disc"))
                .label(if self.is_waiting { "Waiting for your choice" } else { "Choose and record" })
                .disabled(self.is_waiting)
                .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)))
                .into_any_element(),
        };
        // Changing the settings has no effect any more once it runs.
        let settings = div().when(self.work.is_some(), |this| this.opacity(0.5)).child(self.fields.clone());
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
