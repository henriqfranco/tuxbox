//! Draws arrows, boxes, text and steps on a screenshot.

use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

use gpui::{
    AppContext, Bounds, Context, CursorStyle, Entity, FocusHandle, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Pixels, Point, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, container_query, div, img, prelude::FluentBuilder, px, relative,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use image::DynamicImage;
use tuxbox_core::{
    Job, Settings, Tool,
    tool::parse_color,
    tools::{
        images,
        overlay::{self, Annotation, Shape},
    },
};

use crate::ui::{
    AppState, clipboard,
    fields::hsla,
    icons::lucide,
    jobs::{Work, blocking},
    picture::Picture,
    screen::{Screen, drop_zone},
    stage::{fit, follow_pointer, shade},
    theme,
    tool_page::{page, tray},
    widgets::{fail, icon_button, labelled, quiet_button, saved},
};

const SHAPES: [(Shape, &str, &str); 10] = [
    (Shape::Arrow, "move-up-right", "Arrow"),
    (Shape::Rectangle, "square", "Box"),
    (Shape::Ellipse, "circle", "Ellipse"),
    (Shape::Line, "slash", "Line"),
    (Shape::Pen, "pencil", "Pen"),
    (Shape::Highlight, "highlighter", "Highlight"),
    (Shape::Text, "type", "Text"),
    (Shape::Step, "list-ordered", "Numbered step"),
    (Shape::Blur, "droplets", "Blur"),
    (Shape::Crop, "crop", "Crop"),
];
const COLORS: [&str; 7] = ["#e5372a", "#f0a020", "#2f9e58", "#1f7ae0", "#8a4fd0", "#1b2733", "#ffffff"];
/// Enough to look sharp while drawing. Saving uses the original.
const SIDE: u32 = 1600;

pub struct AnnotatePage {
    tool: &'static Tool,
    file: Option<PathBuf>,
    original: Option<Arc<DynamicImage>>,
    /// What is drawn on, at most [`SIDE`] wide and high. Annotations use its pixels.
    small: Option<Arc<DynamicImage>>,
    picture: Option<Picture>,
    annotations: Vec<Annotation>,
    before: Vec<Vec<Annotation>>,
    after: Vec<Vec<Annotation>>,
    /// The shape to draw, or `None` to select and move.
    shape: Option<Shape>,
    color: &'static str,
    width: Entity<SliderState>,
    shadow: bool,
    text: Entity<TextareaState>,
    selected: Option<usize>,
    /// Where the pointer was last, while dragging.
    drag: Option<[f64; 2]>,
    place: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    /// Drawing happens in the background. `true` once something changed meanwhile.
    drawing: Option<bool>,
    work: Option<Work>,
    _subscriptions: Vec<Subscription>,
}

/// Roughly the space an annotation takes, for selecting it.
fn space(annotation: &Annotation) -> [f64; 4] {
    let [x, y, w, h] = annotation.bounds();
    match annotation.shape {
        Shape::Text => {
            let size = annotation.width * 6.0;
            let longest = annotation.text.lines().map(|line| line.chars().count()).max().unwrap_or(1);
            [x, y, longest as f64 * size * 0.55, annotation.text.lines().count().max(1) as f64 * size * 1.25]
        }
        Shape::Step => {
            let radius = annotation.width * 4.0;
            [x - radius, y - radius, radius * 2.0, radius * 2.0]
        }
        _ => {
            let edge = annotation.width.max(6.0);
            [x - edge, y - edge, w + edge * 2.0, h + edge * 2.0]
        }
    }
}

impl AnnotatePage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.picture.iter().for_each(|picture| picture.release(cx))).detach();
        let text = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).default_value("Text"));
        let width = cx.new(|_| SliderState::new().min(2.).max(16.).step(1.).default_value(6.));
        let subscriptions = vec![
            cx.subscribe(&text, |this, text, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = text.read(cx).value().to_string();
                    this.change_selected(|annotation| annotation.text = text, cx);
                }
            }),
            cx.subscribe(&width, |this, _, event: &SliderEvent, cx| {
                let SliderEvent::Change(value) = event else { return };
                let width = this.thickness(f64::from(value.start()));
                this.change_selected(|annotation| annotation.width = width, cx);
            }),
        ];
        Self {
            tool,
            file: None,
            original: None,
            small: None,
            picture: None,
            annotations: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            shape: Some(Shape::Arrow),
            color: COLORS[0],
            width,
            shadow: true,
            text,
            selected: None,
            drag: None,
            place: Rc::default(),
            focus: cx.focus_handle(),
            drawing: None,
            work: None,
            _subscriptions: subscriptions,
        }
    }

    /// Line widths grow with the picture, so they look the same on every screenshot.
    fn thickness(&self, step: f64) -> f64 {
        let side = self.small.as_ref().map_or(SIDE, |image| image.width().max(image.height()));
        step * f64::from(side) / 1600.0
    }

    fn change_selected(&mut self, change: impl FnOnce(&mut Annotation), cx: &mut Context<Self>) {
        if let Some(annotation) = self.selected.and_then(|index| self.annotations.get_mut(index)) {
            change(annotation);
            self.draw(cx);
        }
    }

    /// Draws the annotations, and again if they changed while that took place.
    fn draw(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.drawing.is_some() {
            self.drawing = Some(true);
            return;
        }
        let Some(small) = self.small.clone() else { return };
        self.drawing = Some(false);
        // The crop is shown as a shade, so it can still be changed.
        let annotations: Vec<_> =
            self.annotations.iter().filter(|annotation| annotation.shape != Shape::Crop).cloned().collect();
        cx.spawn(async move |this, cx| {
            let drawn = blocking(move || Ok(Picture::new(&overlay::annotate(&small, &annotations)?))).await;
            this.update(cx, |this, cx| {
                if let Ok(picture) = drawn
                    && let Some(old) = this.picture.replace(picture)
                {
                    old.release(cx);
                }
                cx.notify();
                if this.drawing.take() == Some(true) {
                    this.draw(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn remember(&mut self) {
        self.before.push(self.annotations.clone());
        self.after.clear();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.before.pop() {
            self.after.push(std::mem::replace(&mut self.annotations, before));
            self.selected = None;
            self.draw(cx);
        }
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(after) = self.after.pop() {
            self.before.push(std::mem::replace(&mut self.annotations, after));
            self.selected = None;
            self.draw(cx);
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected.take().filter(|index| *index < self.annotations.len()) {
            self.remember();
            self.annotations.remove(index);
            self.draw(cx);
        }
    }

    /// Where `at` is on the small picture.
    fn pixel(&self, at: Point<Pixels>) -> [f64; 2] {
        let (place, Some(small)) = (self.place.get(), &self.small) else { return [0.0; 2] };
        let along = |at: Pixels, start: Pixels, length: Pixels, size: u32| {
            f64::from((at - start).as_f32() / length.as_f32().max(1.0)).clamp(0.0, 1.0) * f64::from(size)
        };
        [
            along(at.x, place.origin.x, place.size.width, small.width()),
            along(at.y, place.origin.y, place.size.height, small.height()),
        ]
    }

    fn press(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = self.pixel(at);
        self.remember();
        self.drag = Some(at);
        let Some(shape) = self.shape else {
            self.selected = self.annotations.iter().rposition(|annotation| {
                let [x, y, w, h] = space(annotation);
                (x..=x + w).contains(&at[0]) && (y..=y + h).contains(&at[1])
            });
            return cx.notify();
        };
        if shape == Shape::Crop {
            self.annotations.retain(|annotation| annotation.shape != Shape::Crop);
        }
        let text = self.text.read(cx).value().to_string();
        self.annotations.push(Annotation {
            shape,
            points: vec![at],
            color: self.color.to_owned(),
            width: self.thickness(f64::from(self.width.read(cx).value().start())),
            text: if shape == Shape::Text { text } else { String::new() },
            shadow: self.shadow,
        });
        self.selected = Some(self.annotations.len() - 1);
        self.draw(cx);
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.pixel(at);
        let (Some(last), Some(index)) = (self.drag, self.selected) else { return };
        let Some(annotation) = self.annotations.get_mut(index) else { return };
        match self.shape {
            Some(Shape::Pen) => annotation.points.push(at),
            Some(Shape::Text | Shape::Step) => annotation.points = vec![at],
            Some(_) => {
                annotation.points.truncate(1);
                annotation.points.push(at);
            }
            None => annotation.points.iter_mut().for_each(|[x, y]| {
                *x += at[0] - last[0];
                *y += at[1] - last[1];
            }),
        }
        self.drag = Some(at);
        self.draw(cx);
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_none() {
            return;
        }
        // A click with a drawing tool doesn't draw anything.
        if let (Some(shape), Some(index)) = (self.shape, self.selected)
            && !matches!(shape, Shape::Text | Shape::Step | Shape::Pen)
        {
            let [_, _, w, h] = self.annotations[index].bounds();
            if w.max(h) < 4.0 {
                self.annotations.remove(index);
                self.selected = None;
            }
        }
        if self.before.last() == Some(&self.annotations) {
            self.before.pop();
        }
        self.draw(cx);
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        match (keys.key.as_str(), keys.modifiers.control, keys.modifiers.shift) {
            ("delete" | "backspace", false, _) => self.delete(cx),
            ("z", true, false) => self.undo(cx),
            ("z", true, true) | ("y", true, false) => self.redo(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Draws on the original and hands it to `use_it`.
    fn finish<R: Send + 'static>(
        &mut self,
        use_it: impl FnOnce(&Job, DynamicImage) -> anyhow::Result<R> + Send + 'static,
        done: impl FnOnce(anyhow::Result<R>, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(original), Some(small)) = (self.original.clone(), self.small.clone()) else { return };
        let mut annotations = self.annotations.clone();
        let out = AppState::global(cx).output_dir(self.tool);
        self.work = Some(Work::start(
            self.tool,
            true,
            window,
            cx,
            move |monitor| {
                let scale = f64::from(original.width()) / f64::from(small.width());
                for annotation in &mut annotations {
                    annotation.width *= scale;
                    annotation.points.iter_mut().flatten().for_each(|part| *part *= scale);
                }
                let job = Job { out, ..AppState::job(monitor, Settings::default()) };
                use_it(&job, overlay::annotate(&original, &annotations)?)
            },
            |this: &mut Self, result, window, cx| {
                this.work = None;
                done(result, window, cx);
                cx.notify();
            },
        ));
    }

    fn render_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picture = self.picture.clone();
        let (width, height) = self.small.as_ref().map_or((1, 1), |small| (small.width(), small.height()));
        let share = |[x, y, w, h]: [f64; 4]| {
            let (width, height) = (f64::from(width), f64::from(height));
            [x / width, y / height, w / width, h / height]
        };
        let selected = self.selected.and_then(|index| self.annotations.get(index));
        let outline = selected.filter(|_| self.shape.is_none()).map(|annotation| {
            let [x, y, w, h] = share(space(annotation)).map(|part| part as f32);
            div()
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .w(relative(w))
                .h(relative(h))
                .border_1()
                .border_dashed()
                .border_color(theme::amber(cx))
        });
        let crop = self.annotations.iter().find(|annotation| annotation.shape == Shape::Crop);
        let shade = crop.map(|crop| shade(share(crop.bounds()))).unwrap_or_default();
        let cursor = if self.shape.is_none() { CursorStyle::Arrow } else { CursorStyle::Crosshair };
        let track = follow_pointer(
            self.place.clone(),
            cx,
            |this, at, _, cx| this.drag_to(at, cx),
            |this, _, cx| this.release(cx),
        );
        let press = cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
            this.press(event.position, window, cx)
        });
        container_query(move |room, _, _| {
            let area = fit(width, height, room);
            div().size_full().flex().items_center().justify_center().child(
                div()
                    .relative()
                    .w(area.width)
                    .h(area.height)
                    .cursor(cursor)
                    .on_mouse_down(MouseButton::Left, press)
                    .children(picture.map(|picture| img(picture.image).size_full()))
                    .children(shade)
                    .children(outline)
                    .child(track),
            )
        })
    }

    fn render_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pick =
            |shape: Option<Shape>, id: usize, icon: &str, name: &'static str, cx: &mut Context<Self>| {
                let is_on = self.shape == shape;
                div().rounded(cx.theme().radius).when(is_on, |this| this.bg(cx.theme().list_active)).child(
                    icon_button(("shape", id), icon, name).aria_selected(is_on).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.shape = shape;
                            cx.notify();
                        },
                    )),
                )
            };
        let mut tools = vec![pick(None, 0, "mouse-pointer-2", "Select and move", cx)];
        for (index, (shape, icon, name)) in SHAPES.into_iter().enumerate() {
            tools.push(pick(Some(shape), index + 1, icon, name, cx));
        }
        h_flex().flex_wrap().gap(px(2.)).children(tools)
    }

    fn render_colors(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex().gap_2().children(COLORS.into_iter().map(|color| {
            let is_on = self.color == color;
            let fill = parse_color(color).map_or(Hsla::default(), hsla);
            div()
                .id(color)
                .size(px(26.))
                .rounded_full()
                .p(px(3.))
                .border_2()
                .border_color(if is_on { theme::ink(cx) } else { gpui::transparent_black() })
                .cursor_pointer()
                .role(gpui::Role::RadioButton)
                .aria_label(color)
                .aria_selected(is_on)
                .tab_index(0)
                .focus_visible(|this| this.border_color(theme::focus(cx)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.color = color;
                    this.change_selected(|annotation| annotation.color = color.to_owned(), cx);
                    cx.notify();
                }))
                .child(div().size_full().rounded_full().bg(fill).border_1().border_color(theme::seam(cx)))
        }))
    }
}

impl Screen for AnnotatePage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let file = files[0].clone();
        cx.spawn_in(window, async move |this, cx| {
            let path = file.clone();
            let opened = blocking(move || {
                let original = images::open(&path)?;
                let small = images::fit(original.clone(), SIDE);
                Ok((Arc::new(original), Arc::new(small)))
            })
            .await;
            this.update_in(cx, |this, window, cx| match opened {
                Ok((original, small)) => {
                    this.file = Some(file);
                    this.original = Some(original);
                    this.small = Some(small);
                    this.annotations.clear();
                    this.before.clear();
                    this.after.clear();
                    this.selected = None;
                    this.draw(cx);
                }
                Err(error) => fail(&error, window, cx),
            })
            .ok();
        })
        .detach();
    }
}

impl Render for AnnotatePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = &self.tool.input;
        let has_file = self.file.is_some();
        let name = self.file.as_deref().map(crate::ui::widgets::file_name).unwrap_or_default();
        let has_text = self.shape == Some(Shape::Text)
            || self
                .selected
                .and_then(|index| self.annotations.get(index))
                .is_some_and(|a| a.shape == Shape::Text);
        let work = if has_file {
            v_flex()
                .size_full()
                .gap_3()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::key))
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().min_w_0().truncate().font_medium().child(name))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    icon_button("undo", "undo-2", "Undo")
                                        .disabled(self.before.is_empty())
                                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                                )
                                .child(
                                    icon_button("redo", "redo-2", "Redo")
                                        .disabled(self.after.is_empty())
                                        .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
                                )
                                .child(
                                    icon_button("delete", "trash", "Delete")
                                        .disabled(self.selected.is_none())
                                        .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                                )
                                .child(quiet_button("close", "x", "Clear").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.file = None;
                                        cx.notify();
                                    },
                                ))),
                        ),
                )
                .child(div().flex_1().min_h_0().child(self.render_canvas(cx)))
                .into_any_element()
        } else {
            drop_zone(input, cx)
        };
        let settings = v_flex()
            .gap_5()
            .child(labelled("Draw", None, self.render_tools(cx), cx))
            .child(labelled("Color", None, self.render_colors(cx), cx))
            .child(labelled("Thickness", None, Slider::new(&self.width).accessibility_label("Thickness"), cx))
            .when(has_text, |this| this.child(labelled("Text", None, Textarea::new(&self.text), cx)))
            .child(h_flex().justify_between().child("Shadow").child(
                Switch::new("shadow").accessibility_label("Shadow").checked(self.shadow).on_change(
                    cx.listener(|this, on: &bool, _, cx| {
                        this.shadow = *on;
                        let on = *on;
                        this.change_selected(|annotation| annotation.shadow = on, cx);
                        cx.notify();
                    }),
                ),
            ));
        let buttons = v_flex()
            .gap_2()
            .child(
                Button::new("copy")
                    .outline()
                    .w_full()
                    .icon(lucide("copy"))
                    .label("Copy")
                    .disabled(!has_file || self.work.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finish(
                            |_, image| Ok(image.into_rgba8()),
                            |image, window, cx| {
                                clipboard::report(
                                    image.and_then(|image| clipboard::set_image(&image)),
                                    window,
                                    cx,
                                );
                            },
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                Button::new("save")
                    .primary()
                    .large()
                    .w_full()
                    .icon(lucide("download"))
                    .label("Save picture")
                    .disabled(!has_file || self.work.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let Some(file) = this.file.clone() else { return };
                        this.finish(
                            move |job, image| images::save_like(job, &image, &file),
                            saved,
                            window,
                            cx,
                        );
                    })),
            );
        let tray = tray(settings, Some(buttons), cx);
        page(self.tool, work, tray, cx)
    }
}
