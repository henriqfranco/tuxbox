//! A picture with boxes on it that can be drawn, moved and resized.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    Pixels, Point, Render, Size, Styled, Window, canvas, container_query, div, img, prelude::FluentBuilder,
    px, relative, size,
};

use super::{picture::Picture, theme};

/// Left, top, width and height, in fractions of the picture.
pub type Area = [f64; 4];

/// Smaller boxes are clicks, not drags.
const SMALLEST: f64 = 0.004;
const HANDLE: f32 = 11.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// One box that marks the part to keep.
    Crop,
    /// Any number of boxes, drawn by dragging.
    Draw,
    /// Boxes can only be moved and resized.
    Arrange,
    /// Boxes stay where they are and can be clicked.
    Pick,
}

enum Drag {
    /// The box is stretched from this corner.
    Stretch {
        index: usize,
        from: [f64; 2],
    },
    Move {
        index: usize,
        grip: [f64; 2],
    },
}

/// The boxes were changed by the person.
pub struct Edited;

type Content = Rc<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

pub struct Stage {
    mode: Mode,
    picture: Option<Picture>,
    pub areas: Vec<Area>,
    pub selected: Option<usize>,
    /// What to show inside each box.
    content: Option<Content>,
    drag: Option<Drag>,
    /// Where the picture is in the window.
    place: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl EventEmitter<Edited> for Stage {}

impl Focusable for Stage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The largest size with the shape of `width` × `height` that fits into `room`.
pub fn fit(width: u32, height: u32, room: Size<Pixels>) -> Size<Pixels> {
    let scale = (room.width.as_f32() / width.max(1) as f32).min(room.height.as_f32() / height.max(1) as f32);
    size(px(width as f32 * scale), px(height as f32 * scale))
}

/// The box between two corners, kept inside the picture.
fn between([x1, y1]: [f64; 2], [x2, y2]: [f64; 2]) -> Area {
    let [x1, y1, x2, y2] = [x1, y1, x2, y2].map(|value| value.clamp(0.0, 1.0));
    [x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs()]
}

fn corners([x, y, w, h]: Area) -> [[f64; 2]; 4] {
    [[x, y], [x + w, y], [x + w, y + h], [x, y + h]]
}

impl Stage {
    pub fn new(mode: Mode, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(picture) = &this.picture {
                picture.release(cx);
            }
        })
        .detach();
        Self {
            mode,
            picture: None,
            areas: Vec::new(),
            selected: None,
            content: None,
            drag: None,
            place: Rc::default(),
            focus: cx.focus_handle(),
        }
    }

    /// Shows something inside of the boxes, by their index.
    pub fn set_content(&mut self, content: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static) {
        self.content = Some(Rc::new(content));
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.mode = mode;
        cx.notify();
    }

    pub fn show(&mut self, picture: Picture, areas: Vec<Area>, cx: &mut Context<Self>) {
        if let Some(old) = self.picture.replace(picture) {
            old.release(cx);
        }
        self.areas = areas;
        self.selected = None;
        self.drag = None;
        cx.notify();
    }

    pub fn remove_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected.take().filter(|index| *index < self.areas.len()) {
            self.areas.remove(index);
            cx.emit(Edited);
            cx.notify();
        }
    }

    fn fraction(&self, at: Point<Pixels>) -> [f64; 2] {
        let place = self.place.get();
        let along = |at: Pixels, start: Pixels, length: Pixels| {
            f64::from((at - start).as_f32() / length.as_f32().max(1.0)).clamp(0.0, 1.0)
        };
        [along(at.x, place.origin.x, place.size.width), along(at.y, place.origin.y, place.size.height)]
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = self.fraction(event.position);
        let place = self.place.get().size;
        let near = |corner: &[f64; 2]| {
            let far =
                |axis: usize, length: Pixels| (corner[axis] - at[axis]).abs() * f64::from(length.as_f32());
            far(0, place.width).max(far(1, place.height)) <= f64::from(HANDLE)
        };
        if self.mode != Mode::Pick
            && let Some(index) = self.selected
            && let Some(corner) = self.areas.get(index).and_then(|area| corners(*area).iter().position(near))
        {
            let from = corners(self.areas[index])[(corner + 2) % 4];
            self.drag = Some(Drag::Stretch { index, from });
            return;
        }
        let inside = |[x, y, w, h]: &Area| (*x..=x + w).contains(&at[0]) && (*y..=y + h).contains(&at[1]);
        if let Some(index) = self.areas.iter().rposition(inside) {
            self.selected = Some(index);
            if self.mode == Mode::Pick {
                cx.emit(Edited);
                return cx.notify();
            }
            let [x, y, ..] = self.areas[index];
            self.drag = Some(Drag::Move { index, grip: [at[0] - x, at[1] - y] });
        } else if matches!(self.mode, Mode::Arrange | Mode::Pick) {
            self.selected = None;
        } else {
            if self.mode == Mode::Crop {
                self.areas.clear();
            }
            self.areas.push(between(at, at));
            self.selected = Some(self.areas.len() - 1);
            self.drag = Some(Drag::Stretch { index: self.areas.len() - 1, from: at });
        }
        cx.notify();
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.fraction(at);
        match self.drag {
            Some(Drag::Stretch { index, from }) => self.areas[index] = between(from, at),
            Some(Drag::Move { index, grip }) => {
                let [_, _, w, h] = self.areas[index];
                self.areas[index] =
                    [(at[0] - grip[0]).clamp(0.0, 1.0 - w), (at[1] - grip[1]).clamp(0.0, 1.0 - h), w, h];
            }
            None => return,
        }
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            if let Some([_, _, w, h]) = self.selected.and_then(|index| self.areas.get(index))
                && (*w < SMALLEST || *h < SMALLEST)
            {
                self.areas.remove(self.selected.take().unwrap_or_default());
            }
            cx.emit(Edited);
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected.filter(|index| *index < self.areas.len()) else { return };
        if self.mode == Mode::Pick {
            return;
        }
        let step = if event.keystroke.modifiers.shift { 0.05 } else { 0.005 };
        let (dx, dy) = match event.keystroke.key.as_str() {
            "delete" | "backspace" => return self.remove_selected(cx),
            "left" => (-step, 0.0),
            "right" => (step, 0.0),
            "up" => (0.0, -step),
            "down" => (0.0, step),
            _ => return,
        };
        let [x, y, w, h] = self.areas[index];
        self.areas[index] = [(x + dx).clamp(0.0, 1.0 - w), (y + dy).clamp(0.0, 1.0 - h), w, h];
        cx.stop_propagation();
        cx.emit(Edited);
        cx.notify();
    }

    fn render_area(&self, index: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        let [x, y, w, h] = self.areas[index].map(|value| value as f32);
        let is_selected = self.selected == Some(index);
        let amber = theme::amber(cx);
        let handle = |x: f32, y: f32| {
            div()
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .size(px(HANDLE))
                .m(px(-HANDLE / 2.0))
                .rounded_full()
                .bg(gpui::white())
                .border_2()
                .border_color(amber)
        };
        div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .w(relative(w))
            .h(relative(h))
            .cursor(CursorStyle::OpenHand)
            .when_some(self.content.clone(), |this, content| this.child(content(index, window, cx)))
            .child(div().absolute().inset_0().border_1().border_color(if is_selected {
                amber
            } else {
                gpui::black().opacity(0.55)
            }))
            .when(is_selected && self.mode != Mode::Pick, |this| {
                this.child(handle(0.0, 0.0))
                    .child(handle(1.0, 0.0))
                    .child(handle(1.0, 1.0))
                    .child(handle(0.0, 1.0))
            })
            .into_any_element()
    }
}

/// Darkens what a crop removes.
pub fn shade([x, y, w, h]: Area) -> Vec<gpui::Div> {
    let [x, y, w, h] = [x, y, w, h].map(|value| value as f32);
    let shade = |x: f32, y: f32, w: f32, h: f32| {
        div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .w(relative(w))
            .h(relative(h))
            .bg(gpui::black().opacity(0.55))
    };
    vec![
        shade(0.0, 0.0, 1.0, y),
        shade(0.0, y + h, 1.0, (1.0 - y - h).max(0.0)),
        shade(0.0, y, x, h),
        shade(x + w, y, (1.0 - x - w).max(0.0), h),
    ]
}

/// Calls `on_move` and `on_up` wherever the pointer is, so that drags can leave the element they started on.
pub fn follow_pointer<T: 'static>(
    place: Rc<Cell<Bounds<Pixels>>>,
    cx: &Context<T>,
    on_move: impl Fn(&mut T, Point<Pixels>, &mut Window, &mut Context<T>) + 'static,
    on_up: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> gpui::Canvas<()> {
    let (this, that) = (cx.entity().downgrade(), cx.entity().downgrade());
    canvas(
        move |bounds, _, _| place.set(bounds),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && event.pressed_button == Some(MouseButton::Left) {
                    this.update(cx, |this, cx| on_move(this, event.position, window, cx)).ok();
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                if phase.capture() {
                    that.update(cx, |that, cx| on_up(that, window, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let Some(picture) = self.picture.clone() else { return div().into_any_element() };
        let press = cx.listener(Self::press);
        let track = follow_pointer(
            self.place.clone(),
            cx,
            |this, at, _, cx| this.drag_to(at, cx),
            |this, _, cx| this.release(cx),
        );
        div()
            .id("stage")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(container_query(move |room, window, cx| {
                let area = fit(picture.width, picture.height, room);
                let cursor = if matches!(this.read(cx).mode, Mode::Arrange | Mode::Pick) {
                    CursorStyle::Arrow
                } else {
                    CursorStyle::Crosshair
                };
                let dimmed = this
                    .read(cx)
                    .areas
                    .first()
                    .filter(|_| this.read(cx).mode == Mode::Crop)
                    .copied()
                    .map(shade);
                let boxes: Vec<_> = this.update(cx, |this, cx| {
                    (0..this.areas.len()).map(|index| this.render_area(index, window, cx)).collect()
                });
                div().size_full().flex().items_center().justify_center().child(
                    div()
                        .relative()
                        .w(area.width)
                        .h(area.height)
                        .cursor(cursor)
                        .on_mouse_down(MouseButton::Left, press)
                        .child(img(picture.image.clone()).size_full())
                        .children(dimmed.into_iter().flatten())
                        .children(boxes)
                        .child(track),
                )
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_can_be_drawn_in_any_direction() {
        assert_eq!(between([0.75, 0.5], [0.25, 0.75]), [0.25, 0.5, 0.5, 0.25]);
        assert_eq!(between([0.5, 0.5], [2.0, -1.0]), [0.5, 0.0, 0.5, 0.5]);
    }

    #[test]
    fn pictures_keep_their_shape() {
        assert_eq!(fit(200, 100, size(px(100.), px(100.))), size(px(100.), px(50.)));
        assert_eq!(fit(10, 20, size(px(100.), px(100.))), size(px(50.), px(100.)));
    }
}
