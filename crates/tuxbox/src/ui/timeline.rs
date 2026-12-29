//! Picks a part of a recording by dragging its start and end.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
};

use anyhow::Result;
use gpui::{
    AppContext, Bounds, Context, CursorStyle, Entity, EventEmitter, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, Render, Styled, StyledImage, Subscription, Task, Window,
    canvas, div, fill, img, point, prelude::FluentBuilder, px, relative, size,
};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt, h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use tuxbox_core::{
    Monitor,
    engine::FFPLAY,
    tools::media::{self, clock},
};

use super::{
    jobs::blocking,
    picture::{self, Picture},
    stage::follow_pointer,
    theme,
    widgets::{fail, quiet_button},
};

const BARS: usize = 400;
/// Low quality is enough to see where there is sound.
const RATE: usize = 4000;

pub struct RangeChanged;

pub struct Timeline {
    file: PathBuf,
    duration: f64,
    /// The start and the end of the kept part in seconds.
    range: [f64; 2],
    /// Loudness from 0 to 1.
    bars: Rc<Vec<f32>>,
    /// The first and the last kept frame.
    frames: [Option<Picture>; 2],
    loading: [Option<Task<()>>; 2],
    inputs: [Entity<InputState>; 2],
    /// Which end is being dragged.
    drag: Option<usize>,
    place: Rc<Cell<Bounds<Pixels>>>,
    player: Option<Child>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RangeChanged> for Timeline {}

/// The loudest moment in each of [`BARS`] equal parts.
fn loudness(file: &Path) -> Result<Vec<f32>> {
    let mut command = media::ffmpeg()?;
    command.arg("-i").arg(file).args(["-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"]);
    let sound = Monitor::default().exec(&mut command)?;
    let samples: Vec<_> = sound.as_chunks().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
    let bars: Vec<f32> = samples
        .chunks(samples.len().div_ceil(BARS).max(1))
        .map(|part| f32::from(part.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0)))
        .collect();
    let loudest = bars.iter().copied().fold(1.0, f32::max);
    Ok(bars.into_iter().map(|bar| bar / loudest).collect())
}

/// Reads `90`, `1:30` or `1:30.5`.
pub fn parse_time(text: &str) -> Option<f64> {
    text.trim().split(':').try_fold(0.0, |total, part| {
        part.parse::<f64>()
            .ok()
            .filter(|part| part.is_finite() && *part >= 0.0)
            .map(|part| total * 60.0 + part)
    })
}

impl Timeline {
    pub fn new(file: PathBuf, duration: f64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.stop();
            this.frames.iter().flatten().for_each(|picture| picture.release(cx));
        })
        .detach();
        let range = [0.0, duration];
        let inputs = range.map(|time| cx.new(|cx| InputState::new(window, cx).default_value(clock(time))));
        let mut subscriptions = Vec::new();
        for (end, input) in inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(input, window, move |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    if let Some(time) = parse_time(&input.read(cx).value()) {
                        this.place_end(end, time);
                    }
                    this.settle(end, window, cx);
                }
            }));
        }
        let path = file.clone();
        cx.spawn(async move |this, cx| {
            // Videos may have no sound, which is fine.
            let bars = blocking(move || loudness(&path)).await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.bars = Rc::new(bars);
                cx.notify();
            })
            .ok();
        })
        .detach();
        let mut this = Self {
            file,
            duration,
            range,
            bars: Rc::default(),
            frames: [None, None],
            loading: [None, None],
            inputs,
            drag: None,
            place: Rc::default(),
            player: None,
            _subscriptions: subscriptions,
        };
        this.load_frame(0, cx);
        this.load_frame(1, cx);
        this
    }

    /// The value for [`tuxbox_core::Control::TimeRange`].
    pub fn value(&self) -> String {
        if self.range == [0.0, self.duration] {
            return String::new();
        }
        format!("{:.3}-{:.3}", self.range[0], self.range[1])
    }

    fn place_end(&mut self, end: usize, time: f64) {
        let gap = 0.1_f64.min(self.duration);
        self.range[end] = match end {
            0 => time.clamp(0.0, self.range[1] - gap),
            _ => time.clamp(self.range[0] + gap, self.duration),
        };
    }

    fn load_frame(&mut self, end: usize, cx: &mut Context<Self>) {
        if !media::is_video(&self.file) {
            return;
        }
        let (file, last) = (self.file.clone(), (self.duration - 0.1).max(0.0));
        let time = self.range[end].min(last);
        self.loading[end] = Some(cx.spawn(async move |this, cx| {
            let frame = blocking(move || picture::frame(&file, time, 640)).await;
            this.update(cx, |this, cx| {
                if let Ok(frame) = frame
                    && let Some(old) = this.frames[end].replace(Picture::new(&frame))
                {
                    old.release(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(end) = self.drag {
            self.place_end(end, self.time(at));
            cx.notify();
        }
    }

    fn time(&self, at: Point<Pixels>) -> f64 {
        let place = self.place.get();
        f64::from((at.x - place.origin.x).as_f32() / place.size.width.as_f32().max(1.0)) * self.duration
    }

    /// Shows and reports the range after a change.
    fn settle(&mut self, end: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.stop();
        self.inputs[end].update(cx, |input, cx| input.set_value(clock(self.range[end]), window, cx));
        self.load_frame(end, cx);
        cx.emit(RangeChanged);
        cx.notify();
    }

    fn stop(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.kill().ok();
            player.wait().ok();
        }
    }

    fn play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop();
        let [start, end] = self.range;
        let player = FFPLAY.command().map_err(anyhow::Error::from).and_then(|mut command: Command| {
            command.args(["-autoexit", "-loglevel", "quiet", "-window_title", "Preview", "-x", "960"]);
            command.args(["-ss", &start.to_string(), "-t", &(end - start).to_string()]);
            if !media::is_video(&self.file) {
                command.args(["-nodisp"]);
            }
            Ok(command.arg("-i").arg(&self.file).stdin(Stdio::null()).stdout(Stdio::null()).spawn()?)
        });
        match player {
            Ok(player) => self.player = Some(player),
            Err(error) => fail(&error, window, cx),
        }
        cx.notify();
    }

    fn render_frame(&self, end: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(cx.theme().radius)
                    .overflow_hidden()
                    .bg(theme::well(cx))
                    .children(self.frames[end].as_ref().map(|picture| {
                        img(picture.image.clone()).size_full().object_fit(gpui::ObjectFit::Contain)
                    })),
            )
            .child(self.render_time(end, cx))
    }

    fn render_time(&self, end: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .gap_2()
            .child(div().text_color(theme::quiet(cx)).child(["Starts at", "Ends at"][end]))
            .child(Input::new(&self.inputs[end]).small().w(px(110.)))
    }
}

impl Render for Timeline {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let [start, end] = self.range.map(|time| (time / self.duration.max(0.001)) as f32);
        let bars = self.bars.clone();
        let (kept, cut) = (theme::ink(cx), theme::quiet(cx).opacity(0.35));
        let handle = |at: f32| {
            div()
                .absolute()
                .left(relative(at))
                .top_0()
                .ml(px(-4.))
                .w(px(8.))
                .h_full()
                .rounded(px(4.))
                .bg(theme::amber(cx))
                .cursor(CursorStyle::ResizeLeftRight)
        };
        let is_playing =
            self.player.as_mut().is_some_and(|player| player.try_wait().is_ok_and(|end| end.is_none()));
        let is_video = media::is_video(&self.file);
        v_flex()
            .size_full()
            .justify_center()
            .gap_4()
            .when(is_video, |this| {
                this.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .items_stretch()
                        .gap_4()
                        .child(self.render_frame(0, cx))
                        .child(self.render_frame(1, cx)),
                )
            })
            .child(
                div()
                    .relative()
                    .h(px(if is_video { 64. } else { 140. }))
                    .w_full()
                    .rounded(cx.theme().radius)
                    .bg(theme::well(cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                            let time = this.time(event.position);
                            let nearer = (time - this.range[0]).abs() > (time - this.range[1]).abs();
                            this.drag = Some(usize::from(nearer));
                            this.drag_to(event.position, cx);
                        }),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                let step = bounds.size.width / bars.len().max(1) as f32;
                                for (index, bar) in bars.iter().enumerate() {
                                    let at = index as f32 / bars.len() as f32;
                                    let height = (bounds.size.height - px(16.)) * bar.max(0.02);
                                    let origin = point(
                                        bounds.origin.x + step * index as f32,
                                        bounds.origin.y + (bounds.size.height - height) / 2.0,
                                    );
                                    let color = if (start..=end).contains(&at) { kept } else { cut };
                                    window.paint_quad(fill(
                                        Bounds::new(origin, size(step * 0.6, height)),
                                        color,
                                    ));
                                }
                            },
                        )
                        .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .h_full()
                            .left(relative(start))
                            .w(relative(end - start))
                            .bg(cx.theme().primary.opacity(0.18)),
                    )
                    .child(handle(start))
                    .child(handle(end))
                    .child(follow_pointer(
                        self.place.clone(),
                        cx,
                        |this, at, _, cx| this.drag_to(at, cx),
                        |this, window, cx| {
                            if let Some(end) = this.drag.take() {
                                this.settle(end, window, cx);
                            }
                        },
                    )),
            )
            .child(
                h_flex()
                    .justify_between()
                    .when(!is_video, |this| this.child(self.render_time(0, cx)))
                    .child(if is_playing {
                        quiet_button("stop", "square", "Stop").on_click(cx.listener(|this, _, _, cx| {
                            this.stop();
                            cx.notify();
                        }))
                    } else {
                        quiet_button("play", "play", "Play this part")
                            .on_click(cx.listener(|this, _, window, cx| this.play(window, cx)))
                    })
                    .child(div().font_medium().child(format!(
                        "{} of {}",
                        clock(self.range[1] - self.range[0]),
                        clock(self.duration)
                    )))
                    .when(!is_video, |this| this.child(self.render_time(1, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_times() {
        assert_eq!(parse_time("90"), Some(90.0));
        assert_eq!(parse_time("1:30.5"), Some(90.5));
        assert_eq!(parse_time("1:00:01"), Some(3601.0));
        assert_eq!(parse_time("one"), None);
        assert_eq!(parse_time("-3"), None);
    }
}
