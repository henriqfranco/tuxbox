//! Records the microphone.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px, relative,
};
use gpui_component::{
    Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex, v_flex,
};
use tuxbox_core::{
    Job, Output, OutputDir, Tool,
    tools::recorder::{self, Controls},
};

use crate::ui::{
    AppState, OpenTool,
    fields::Fields,
    icons::{self, lucide},
    jobs::{Jobs, Work},
    results::Results,
    screen::Screen,
    theme,
    tool_page::{page, tray},
    widgets::{empty, fail},
};

/// How many bars the level meter has.
const BARS: usize = 72;

pub struct RecordAudioPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    controls: Arc<Controls>,
    /// How loud it was, up to now.
    levels: VecDeque<f32>,
    work: Option<Work>,
    file: Option<PathBuf>,
    results: Option<Entity<Results>>,
    _ticks: Subscription,
}

impl RecordAudioPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Running jobs tell everyone ten times a second.
        let ticks = cx.observe(&Jobs::global(cx), |this, _, cx| {
            if this.work.is_some() && !this.controls.paused.load(Relaxed) {
                this.levels.pop_front();
                this.levels.push_back(this.controls.loudness());
                cx.notify();
            }
        });
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            controls: Arc::default(),
            levels: VecDeque::new(),
            work: None,
            file: None,
            results: None,
            _ticks: ticks,
        }
    }

    fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        self.controls = Arc::default();
        self.levels = VecDeque::from(vec![0.0; BARS]);
        self.results = None;
        let out = OutputDir::new(AppState::global(cx).config.output_folder());
        let controls = self.controls.clone();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| recorder::sound(&Job { out, ..AppState::job(monitor, settings) }, &controls),
            |this: &mut Self, file, window, cx| {
                this.work = None;
                match file {
                    Ok(file) => {
                        this.file = Some(file.clone());
                        let output = Output::files(vec![file]);
                        this.results = Some(cx.new(|cx| Results::new(output, false, window, cx)));
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn render_meter(&self, work: &Work, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let paused = self.controls.paused.load(Relaxed);
        let color = if paused { theme::quiet(cx) } else { theme::amber(cx) };
        let bars = self
            .levels
            .iter()
            .map(|level| div().w(px(4.)).h(relative(level.max(0.02))).rounded_full().bg(color));
        let bars: Vec<_> = bars.collect();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_6()
            .child(div().text_3xl().font_semibold().child(work.monitor.status().message))
            .child(h_flex().h(px(120.)).items_center().gap(px(3.)).children(bars))
            .child(div().text_color(theme::quiet(cx)).child(if paused { "Paused" } else { "Recording" }))
    }
}

impl Screen for RecordAudioPage {
    fn take_files(&mut self, _: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for RecordAudioPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let work = match (&self.work, &self.results) {
            (Some(work), _) => self.render_meter(work, cx).into_any_element(),
            (None, Some(results)) => results.clone().into_any_element(),
            _ => {
                let detail =
                    "Uses the microphone chosen in your sound settings. Nothing leaves this computer.";
                empty(icons::tool(self.tool), "Nothing recorded yet", detail, cx).into_any_element()
            }
        };
        let paused = self.controls.paused.load(Relaxed);
        let button = match &self.work {
            Some(work) => v_flex()
                .gap_2()
                .child(
                    Button::new("pause")
                        .outline()
                        .w_full()
                        .icon(lucide(if paused { "play" } else { "pause" }))
                        .label(if paused { "Go on" } else { "Pause" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controls.paused.fetch_xor(true, Relaxed);
                            cx.notify();
                        })),
                )
                .child({
                    let monitor = work.monitor.clone();
                    Button::new("stop")
                        .primary()
                        .large()
                        .w_full()
                        .icon(lucide("square"))
                        .label("Stop and save")
                        .on_click(move |_, _, _| monitor.cancel())
                })
                .into_any_element(),
            None => Button::new("record")
                .primary()
                .large()
                .w_full()
                .icon(icons::tool(self.tool))
                .label("Record")
                .on_click(cx.listener(|this, _, window, cx| this.record(window, cx)))
                .into_any_element(),
        };
        let file = self.file.clone().filter(|_| self.results.is_some());
        let settings = v_flex().gap_5().child(self.fields.clone()).when_some(file, |this, file| {
            this.child(
                Button::new("transcribe")
                    .outline()
                    .icon(lucide("text-align-start"))
                    .label("Transcribe")
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(
                            Box::new(OpenTool { tool: "transcribe", files: vec![file.clone()] }),
                            cx,
                        );
                    }),
            )
        });
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
