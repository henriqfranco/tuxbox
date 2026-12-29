//! Lets you choose a part of the screen or a pixel, on a still picture of every display.

use std::{mem, sync::Arc};

use anyhow::{Result, ensure};
use async_channel::Sender;
use gpui::{
    AppContext, AsyncWindowContext, Context, CursorStyle, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, Point, Render,
    RenderImage, Styled, StyledImage, Window, WindowBounds, WindowOptions, div, img, point, px, rgb,
};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use image::{RgbaImage, imageops::crop_imm};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, TRUE},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible,
            WS_EX_TRANSPARENT,
        },
    },
    core::BOOL,
};

use super::desktop::picture;
use crate::ui::{APP_ID, picture::to_render, theme};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// An area, a window or a whole display.
    Part,
    Pixel,
}

/// Left, top, right and bottom, in pixels.
type Area = [i32; 4];

/// What both have in common, or nothing if they don't touch.
fn overlap(a: Area, b: Area) -> Option<Area> {
    let area = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (area[0] < area[2] && area[1] < area[3]).then_some(area)
}

struct Overlay {
    kind: Kind,
    screen: RgbaImage,
    shown: Arc<RenderImage>,
    /// The windows on this display, from front to back.
    windows: Vec<Area>,
    /// Where the mouse button went down.
    from: Option<Point<Pixels>>,
    at: Point<Pixels>,
    focus: FocusHandle,
    answer: Sender<Option<RgbaImage>>,
}

impl Overlay {
    /// The part of the picture that a click or the end of the drag takes.
    fn chosen(&self, scale: f32) -> Area {
        let everything = [0, 0, self.screen.width() as i32, self.screen.height() as i32];
        let pixel = |at: Point<Pixels>| [at.x, at.y].map(|value| (value.as_f32() * scale) as i32);
        let [x, y] = pixel(self.at);
        let is_inside = |area: &&Area| (area[0]..area[2]).contains(&x) && (area[1]..area[3]).contains(&y);
        if self.kind == Kind::Pixel {
            let (x, y) = (x.clamp(0, everything[2] - 1), y.clamp(0, everything[3] - 1));
            return [x, y, x + 1, y + 1];
        }
        let dragged = self.from.map(pixel).filter(|from| from[0].abs_diff(x) > 4 && from[1].abs_diff(y) > 4);
        let area = match dragged {
            Some([left, top]) => Some([left.min(x), top.min(y), left.max(x), top.max(y)]),
            None => self.windows.iter().find(is_inside).copied(),
        };
        area.and_then(|area| overlap(area, everything)).unwrap_or(everything)
    }

    fn finish(&mut self, window: &Window) {
        let [left, top, right, bottom] = self.chosen(window.scale_factor()).map(|value| value as u32);
        let part = crop_imm(&self.screen, left, top, right - left, bottom - top).to_image();
        self.answer.try_send(Some(part)).ok();
    }

    /// The pixels around the pointer, enlarged.
    fn render_loupe(&self, [x, y, ..]: Area, window: &Window) -> impl IntoElement + use<> {
        const SIDE: i32 = 11;
        let color = |x: i32, y: i32| {
            let pixel = u32::try_from(x).ok().zip(u32::try_from(y).ok());
            let [r, g, b, _] =
                pixel.and_then(|(x, y)| self.screen.get_pixel_checked(x, y)).map_or([0; 4], |pixel| pixel.0);
            u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
        };
        let rows = (0..SIDE).map(|row| {
            h_flex().children((0..SIDE).map(|column| {
                let (dx, dy) = (column - SIDE / 2, row - SIDE / 2);
                let cell = div().size(px(12.)).bg(rgb(color(x + dx, y + dy)));
                if (dx, dy) == (0, 0) { cell.border_1().border_color(gpui::white()) } else { cell }
            }))
        });
        // Beside the pointer, on the side where there is room.
        let (room, size) = (window.viewport_size(), point(px(136.), px(170.)));
        let left = if self.at.x + size.x + px(24.) > room.width { -size.x - px(20.) } else { px(20.) };
        let top = if self.at.y + size.y + px(24.) > room.height { -size.y - px(20.) } else { px(20.) };
        v_flex()
            .absolute()
            .left(self.at.x + left)
            .top(self.at.y + top)
            .items_center()
            .border_2()
            .border_color(gpui::white())
            .bg(gpui::black())
            .text_color(gpui::white())
            .children(rows)
            .child(div().py_1().child(format!("#{:06x}", color(x, y))))
    }

    /// Darkens everything but the chosen part.
    fn render_choice(&self, area: Area, window: &Window) -> impl IntoElement + use<> {
        let [left, top, right, bottom] = area.map(|value| px(value as f32 / window.scale_factor()));
        let room = window.viewport_size();
        let shade = |x: Pixels, y: Pixels, right: Pixels, bottom: Pixels| {
            div().absolute().left(x).top(y).w(right - x).h(bottom - y).bg(gpui::black().opacity(0.45))
        };
        div()
            .absolute()
            .size_full()
            .child(shade(px(0.), px(0.), room.width, top))
            .child(shade(px(0.), bottom, room.width, room.height))
            .child(shade(px(0.), top, left, bottom))
            .child(shade(right, top, room.width, bottom))
            .child(
                div()
                    .absolute()
                    .left(left)
                    .top(top)
                    .w(right - left)
                    .h(bottom - top)
                    .border_2()
                    .border_color(rgb(0xf0a020)),
            )
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let area = self.chosen(window.scale_factor());
        let (choice, text) = match self.kind {
            Kind::Part => (
                self.render_choice(area, window).into_any_element(),
                "Drag over a part, or click a window. Esc cancels",
            ),
            Kind::Pixel => (self.render_loupe(area, window).into_any_element(), "Click a color. Esc cancels"),
        };
        div()
            .id("overlay")
            .size_full()
            .font_family(cx.theme().font_family.clone())
            .cursor(CursorStyle::Crosshair)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                if event.keystroke.key == "escape" {
                    this.answer.try_send(None).ok();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.from = Some(this.at)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.at = event.position;
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, _| {
                    this.at = event.position;
                    this.finish(window);
                }),
            )
            .child(img(self.shown.clone()).absolute().size_full().object_fit(ObjectFit::Fill))
            .child(choice)
            .child(
                h_flex().absolute().top(px(24.)).w_full().justify_center().child(
                    div()
                        .px_4()
                        .py_2()
                        .rounded_lg()
                        .bg(theme::surface(cx))
                        .text_color(theme::ink(cx))
                        .child(text),
                ),
            )
    }
}

/// Shows the overlays and waits. `None` means that you canceled.
pub async fn choose(kind: Kind, cx: &mut AsyncWindowContext) -> Result<Option<RgbaImage>> {
    let (answer, chosen) = async_channel::bounded(1);
    let windows = windows();
    // All pictures come first, so no overlay is on one of them.
    let screens = cx.update(|_, cx| {
        let displays = cx.displays().into_iter();
        displays
            .map(|display| {
                let area = display_area(HMONITOR(u64::from(display.id()) as _))?;
                let [left, top, right, bottom] = area;
                Ok((display, area, picture([left, top, right - left, bottom - top])?))
            })
            .collect::<Result<Vec<_>>>()
    })??;
    let mut overlays = Vec::new();
    for (display, area, screen) in screens {
        let here = windows.iter().filter_map(|window| overlap(*window, area));
        let here = here.map(|[a, b, c, d]| [a - area[0], b - area[1], c - area[0], d - area[1]]).collect();
        let answer = answer.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(display.bounds())),
            display_id: Some(display.id()),
            titlebar: None,
            app_id: Some(APP_ID.into()),
            ..Default::default()
        };
        let overlay = cx.update(|_, cx| {
            cx.open_window(options, move |window, cx| {
                window.activate_window();
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    let shown = to_render(screen.clone());
                    let at = window.mouse_position();
                    Overlay { kind, screen, shown, windows: here, from: None, at, focus, answer }
                })
            })
        })?;
        overlays.push(overlay.await?);
    }
    drop(answer);
    // Without an answer, the overlays were closed.
    let part = chosen.recv().await.ok().flatten();
    for overlay in overlays {
        let close = |this: &mut Overlay, window: &mut Window, cx: &mut Context<Overlay>| {
            cx.drop_image(this.shown.clone(), Some(window));
            window.remove_window();
        };
        overlay.update(cx, close).ok();
    }
    Ok(part)
}

fn to_area(rect: RECT) -> Area {
    [rect.left, rect.top, rect.right, rect.bottom]
}

fn display_area(display: HMONITOR) -> Result<Area> {
    let mut info = MONITORINFO { cbSize: mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` says how large it is.
    ensure!(unsafe { GetMonitorInfoW(display, &mut info) }.as_bool(), "A display is gone");
    Ok(to_area(info.rcMonitor))
}

/// The windows that you can see, from front to back.
fn windows() -> Vec<Area> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the one below, which nothing else uses during the call.
        let list = unsafe { &mut *(list.0 as *mut Vec<Area>) };
        list.extend(area(window));
        TRUE
    }
    let mut list = Vec::new();
    // SAFETY: `add` runs only during this call.
    unsafe { EnumWindows(Some(add), LPARAM(&raw mut list as isize)) }.ok();
    list
}

fn area(window: HWND) -> Option<Area> {
    let (mut hidden, mut rect) = (0u32, RECT::default());
    // SAFETY: the sizes belong to the values, and a window that is gone by now only leads to an error.
    unsafe {
        // Apps that are suspended or on another virtual desktop count as visible, but are cloaked.
        let size = mem::size_of::<u32>() as u32;
        DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut hidden).cast(), size).ok();
        let lets_clicks_through = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
        if hidden != 0
            || lets_clicks_through
            || !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
        {
            return None;
        }
        // Without the shadow, which the other function counts in.
        let size = mem::size_of::<RECT>() as u32;
        DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut rect).cast(), size)
            .or_else(|_| GetWindowRect(window, &mut rect))
            .ok()?;
    }
    Some(to_area(rect)).filter(|area| area[0] < area[2] && area[1] < area[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_what_is_on_the_display() {
        let display = [100, 0, 300, 200];
        assert_eq!(overlap([50, 50, 150, 250], display), Some([100, 50, 150, 200]));
        assert_eq!(overlap([0, 0, 100, 200], display), None);
    }
}
