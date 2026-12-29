//! A map to read coordinates from.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyElement, AppContext, Bounds, Context, CursorStyle, Entity, InteractiveElement, IntoElement,
    MouseButton, ParentElement, PathBuilder, Pixels, Point, Render, RenderImage, ScrollEvent, Size,
    StatefulInteractiveElement, Styled, Subscription, Window, canvas, container_query, div, img, point,
    prelude::FluentBuilder, px, size,
};
use gpui_component::{
    ActiveTheme, Selectable, Sizable, StyledExt,
    button::Button,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::geo::{self, Place},
};

use crate::ui::{
    desktop,
    icons::lucide,
    jobs::blocking,
    picture::to_render,
    screen::Screen,
    stage::follow_pointer,
    theme,
    tool_page::{ToolPage, tray},
    widgets::{copy, fail, icon_button, pressable, segmented},
};

const TILE: f64 = 256.0;
const DEEPEST: u32 = 19;
/// Tiles to load at the same time.
const AT_ONCE: usize = 4;
/// Tiles to keep in memory.
const KEEP: usize = 400;

type TileId = (u32, u32, u32);

enum Tile {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

struct Drag {
    from: Point<Pixels>,
    center: (f64, f64),
    has_moved: bool,
}

pub struct MapPage {
    /// The other half of the tool, which converts whole lists.
    batch: Entity<ToolPage>,
    is_batch: bool,
    search: Entity<InputState>,
    found: Vec<(String, Place)>,
    /// The middle of the view, from 0 to 1 across the world.
    center: (f64, f64),
    zoom: u32,
    /// Scrolling that wasn't enough for a step yet.
    scrolled: f32,
    place: Option<Place>,
    address: String,
    /// The start of a measurement, while measuring.
    ruler: Option<Vec<Place>>,
    tiles: HashMap<TileId, Tile>,
    /// What the last frame wanted to show and hasn't got.
    wanted: Vec<TileId>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    _subscription: Subscription,
}

/// The tiles that cover `room` pixels around `center`, with the position of each in the view.
fn visible(center: (f64, f64), zoom: u32, room: Size<Pixels>) -> Vec<(TileId, Point<Pixels>)> {
    let count = 1i64 << zoom;
    let world = TILE * count as f64;
    let (width, height) = (f64::from(room.width.as_f32()), f64::from(room.height.as_f32()));
    let (left, top) = (center.0 * world - width / 2.0, center.1 * world - height / 2.0);
    let columns = (left / TILE).floor() as i64..=((left + width) / TILE).floor() as i64;
    let rows = ((top / TILE).floor() as i64).max(0)..=(((top + height) / TILE).floor() as i64).min(count - 1);
    rows.flat_map(|y| {
        columns.clone().map(move |x| {
            let at = point(px((x as f64 * TILE - left) as f32), px((y as f64 * TILE - top) as f32));
            // The map goes on to the left and right around the world.
            ((zoom, x.rem_euclid(count) as u32, y as u32), at)
        })
    })
    .collect()
}

fn distance(meters: f64) -> String {
    let miles = meters / 1609.344;
    if meters < 1000.0 {
        format!("{meters:.0} m ({:.0} ft)", meters / 0.3048)
    } else if meters < 100_000.0 {
        format!("{:.2} km ({miles:.2} mi)", meters / 1000.0)
    } else {
        format!("{:.0} km ({miles:.0} mi)", meters / 1000.0)
    }
}

impl MapPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Address, coordinates or map link"));
        let subscription = cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.search(window, cx);
            }
        });
        cx.on_release(|this, cx| {
            for tile in this.tiles.values() {
                if let Tile::Ready(image) = tile {
                    cx.drop_image(image.clone(), None);
                }
            }
        })
        .detach();
        Self {
            batch: cx.new(|cx| ToolPage::new(tool, window, cx)),
            is_batch: false,
            search,
            found: Vec::new(),
            center: Place { latitude: 30.0, longitude: 5.0 }.project(),
            zoom: 2,
            scrolled: 0.0,
            place: None,
            address: String::new(),
            ruler: None,
            tiles: HashMap::new(),
            wanted: Vec::new(),
            bounds: Rc::default(),
            drag: None,
            _subscription: subscription,
        }
    }

    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = self.search.read(cx).value().to_string();
        if words.trim().is_empty() {
            return;
        }
        if let Ok(place) = Place::parse(&words) {
            self.found.clear();
            return self.show(place, window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let found = blocking(move || geo::search(&words)).await;
            this.update_in(cx, |this, window, cx| {
                match found {
                    Ok(found) if found.is_empty() => {
                        fail(&anyhow::anyhow!("No place has this name"), window, cx);
                    }
                    Ok(found) => {
                        this.show(found[0].1, window, cx);
                        this.found = found;
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Goes to a place and marks it.
    fn show(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.center = place.project();
        self.zoom = self.zoom.max(13);
        self.mark(place, window, cx);
    }

    fn mark(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.place = Some(place);
        self.address.clear();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            // Without a connection the coordinates are still right, so this may fail quietly.
            let address = blocking(move || geo::address(place)).await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.place == Some(place) {
                    this.address = address;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn locate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let place = desktop::location().await;
            this.update_in(cx, |this, window, cx| match place {
                Ok(Some(place)) => this.show(place, window, cx),
                Ok(None) => {}
                Err(error) => fail(&error, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// World pixels per unit at the current zoom.
    fn world(&self) -> f64 {
        TILE * f64::from(1u32 << self.zoom)
    }

    /// The world position under a point of the window.
    fn under(&self, at: Point<Pixels>) -> (f64, f64) {
        let offset = at - self.bounds.get().center();
        let x = self.center.0 + f64::from(offset.x.as_f32()) / self.world();
        let y = self.center.1 + f64::from(offset.y.as_f32()) / self.world();
        (x, y.clamp(0.0, 1.0))
    }

    /// Where a place is in the view.
    fn position(&self, place: Place, room: Size<Pixels>) -> Point<Pixels> {
        let (x, y) = place.project();
        // The nearest copy of the world.
        let across = (x - self.center.0 + 0.5).rem_euclid(1.0) - 0.5;
        point(
            room.width / 2.0 + px((across * self.world()) as f32),
            room.height / 2.0 + px(((y - self.center.1) * self.world()) as f32),
        )
    }

    /// Zooms by whole steps and keeps what is under `at` in place.
    fn zoom_by(&mut self, steps: i32, at: Point<Pixels>, cx: &mut Context<Self>) {
        let fixed = self.under(at);
        self.zoom = self.zoom.saturating_add_signed(steps).clamp(2, DEEPEST);
        let now = self.under(at);
        self.center = (
            (self.center.0 + fixed.0 - now.0).rem_euclid(1.0),
            (self.center.1 + fixed.1 - now.1).clamp(0.0, 1.0),
        );
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        const STEP: f32 = 40.0;
        self.scrolled += event.delta.pixel_delta(px(STEP)).y.as_f32();
        let steps = (self.scrolled / STEP).trunc();
        if steps != 0.0 {
            self.scrolled = 0.0;
            self.zoom_by(steps.signum() as i32, event.position, cx);
        }
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let world = self.world();
        let Some(drag) = &mut self.drag else { return };
        let moved = at - drag.from;
        drag.has_moved |= moved.x.abs() + moved.y.abs() > px(4.);
        if drag.has_moved {
            let x = drag.center.0 - f64::from(moved.x.as_f32()) / world;
            let y = drag.center.1 - f64::from(moved.y.as_f32()) / world;
            self.center = (x.rem_euclid(1.0), y.clamp(0.0, 1.0));
            cx.notify();
        }
    }

    fn release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take().filter(|drag| !drag.has_moved) else { return };
        let (x, y) = self.under(drag.from);
        let place = Place::unproject(x, y);
        match &mut self.ruler {
            Some(points) => {
                if points.len() == 2 {
                    points.clear();
                }
                points.push(place);
                cx.notify();
            }
            None => self.mark(place, window, cx),
        }
    }

    /// Starts loading the tiles that the last frame missed.
    fn load(&mut self, cx: &mut Context<Self>) {
        let loading = self.tiles.values().filter(|tile| matches!(tile, Tile::Loading)).count();
        let wanted: Vec<_> = self.wanted.iter().filter(|id| !self.tiles.contains_key(id)).copied().collect();
        for id @ (zoom, x, y) in wanted.into_iter().take(AT_ONCE.saturating_sub(loading)) {
            self.tiles.insert(id, Tile::Loading);
            cx.spawn(async move |this, cx| {
                let tile = blocking(move || {
                    Ok(to_render(image::load_from_memory(&geo::tile(zoom, x, y)?)?.into_rgba8()))
                })
                .await;
                let failed = tile.is_err();
                this.update(cx, |this, cx| {
                    this.tiles.insert(id, tile.map_or(Tile::Failed, Tile::Ready));
                    this.forget(cx);
                    cx.notify();
                })
                .ok();
                if failed {
                    // Try again later, when the connection may be back.
                    cx.background_executor().timer(Duration::from_secs(5)).await;
                    this.update(cx, |this, cx| {
                        this.tiles.remove(&id);
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
    }

    /// Frees tiles that are out of view once there are many.
    fn forget(&mut self, cx: &mut Context<Self>) {
        if self.tiles.len() <= KEEP {
            return;
        }
        let shown: HashSet<_> = self.wanted.iter().copied().collect();
        self.tiles.retain(|id, tile| {
            let keep = shown.contains(id) || !matches!(tile, Tile::Ready(_));
            if let (false, Tile::Ready(image)) = (keep, &*tile) {
                cx.drop_image(image.clone(), None);
            }
            keep
        });
    }

    fn render_view(&mut self, room: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let visible = visible(self.center, self.zoom, room);
        self.wanted = visible.iter().map(|(id, _)| *id).collect();
        self.load(cx);
        let tiles = visible.iter().filter_map(|(id, at)| match self.tiles.get(id) {
            Some(Tile::Ready(image)) => {
                Some(img(image.clone()).absolute().left(at.x).top(at.y).size(px(TILE as f32)))
            }
            _ => None,
        });
        let tiles: Vec<_> = tiles.collect();
        let is_offline = visible.iter().any(|(id, _)| matches!(self.tiles.get(id), Some(Tile::Failed)));
        let dot = |at: Point<Pixels>| {
            div()
                .absolute()
                .left(at.x - px(9.))
                .top(at.y - px(9.))
                .size(px(18.))
                .rounded_full()
                .bg(gpui::rgb(0xf0a020))
                .border_3()
                .border_color(gpui::rgb(0x1b2733))
        };
        let ends: Vec<_> = self.ruler.iter().flatten().map(|place| self.position(*place, room)).collect();
        let place = self.place.filter(|_| self.ruler.is_none()).map(|place| dot(self.position(place, room)));
        let line = match ends[..] {
            [from, to] => Some(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        let mut path = PathBuilder::stroke(px(3.));
                        path.move_to(bounds.origin + from);
                        path.line_to(bounds.origin + to);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, gpui::rgb(0x1b2733));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            ),
            _ => None,
        };
        let track = follow_pointer(
            self.bounds.clone(),
            cx,
            |this, at, _, cx| this.drag_to(at, cx),
            |this, window, cx| this.release(window, cx),
        );
        div()
            .id("map")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme::well(cx))
            .cursor(if self.ruler.is_some() { CursorStyle::Crosshair } else { CursorStyle::OpenHand })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                    this.drag = Some(Drag { from: event.position, center: this.center, has_moved: false });
                }),
            )
            .on_scroll(cx.listener(Self::scroll))
            .children(tiles)
            .children(line)
            .children(place)
            .children(ends.iter().map(|end| dot(*end)))
            .child(track)
            .when(is_offline, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_3()
                        .left_3()
                        .px_3()
                        .py_1()
                        .rounded(cx.theme().radius)
                        .bg(theme::surface(cx))
                        .child("Parts of the map couldn’t be loaded"),
                )
            })
            .child(
                v_flex()
                    .absolute()
                    .top_3()
                    .right_3()
                    .rounded(cx.theme().radius)
                    .bg(theme::surface(cx))
                    .border_1()
                    .border_color(theme::seam(cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon_button("in", "plus", "Zoom in").on_click(cx.listener(|this, _, _, cx| {
                        this.zoom_by(1, this.bounds.get().center(), cx);
                    })))
                    .child(icon_button("out", "minus", "Zoom out").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.zoom_by(-1, this.bounds.get().center(), cx);
                        },
                    ))),
            )
            .child(
                div()
                    .id("credit")
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .px_2()
                    .text_xs()
                    .bg(gpui::white().opacity(0.8))
                    .text_color(gpui::rgb(0x1b2733))
                    .map(|this| pressable(this, "© OpenStreetMap contributors", cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.open_url("https://www.openstreetmap.org/copyright"))
                    .child("© OpenStreetMap contributors"),
            )
            .into_any_element()
    }

    fn render_formats(&self, place: Place, cx: &Context<Self>) -> impl IntoElement + use<> {
        let address = (!self.address.is_empty()).then(|| ("Address", self.address.clone()));
        let rows = address.into_iter().chain(place.formats());
        v_flex().children(rows.enumerate().map(|(index, (name, value))| {
            let copied = value.clone();
            h_flex()
                .id(("format", index))
                .group("format")
                .gap_2()
                .py_1p5()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .map(|this| pressable(this, format!("Copy {name} {value}"), cx))
                .on_click(move |_, window, cx| copy(copied.clone(), window, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_xs().text_color(theme::quiet(cx)).child(name))
                        .child(value),
                )
                .child(
                    div()
                        .invisible()
                        .group_hover("format", |this| this.visible())
                        .child(lucide("copy").small().text_color(theme::quiet(cx))),
                )
        }))
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let others = self.found.iter().skip(1).take(4).enumerate().map(|(index, (name, place))| {
            let place = *place;
            div()
                .id(("found", index))
                .text_sm()
                .truncate()
                .map(|this| pressable(this, name.clone(), cx))
                .text_color(theme::quiet(cx))
                .hover(|this| this.text_color(theme::ink(cx)))
                .on_click(cx.listener(move |this, _, window, cx| this.show(place, window, cx)))
                .child(name.clone())
        });
        let others: Vec<_> = others.collect();
        let measured = match self.ruler.as_deref() {
            Some([from, to]) => Some(distance(from.distance(*to))),
            Some([_]) => Some("Now click the end".to_owned()),
            Some(_) => Some("Click the start".to_owned()),
            None => None,
        };
        v_flex()
            .gap_4()
            .child(Input::new(&self.search).prefix(lucide("search").text_color(theme::quiet(cx))))
            .when(!others.is_empty(), |this| {
                this.child(v_flex().gap_1().child(div().text_sm().child("Or did you mean")).children(others))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("ruler")
                            .outline()
                            .flex_1()
                            .icon(lucide("ruler"))
                            .label("Measure")
                            .selected(self.ruler.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ruler = if this.ruler.is_some() { None } else { Some(Vec::new()) };
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("locate")
                            .outline()
                            .flex_1()
                            .icon(lucide("locate-fixed"))
                            .label("My location")
                            .on_click(cx.listener(|this, _, window, cx| this.locate(window, cx))),
                    ),
            )
            .children(measured.map(|text| div().text_lg().font_medium().child(text)))
            .when(self.ruler.is_none(), |this| {
                this.child(match self.place {
                    Some(place) => self.render_formats(place, cx).into_any_element(),
                    None => div()
                        .text_color(theme::quiet(cx))
                        .child("Click the map to read coordinates. The map and searches come from OpenStreetMap.")
                        .into_any_element(),
                })
            })
    }
}

impl Screen for MapPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.is_batch = true;
        self.batch.update(cx, |batch, cx| batch.take_files(files, window, cx));
        cx.notify();
    }
}

impl Render for MapPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let modes = [("map", "Map"), ("batch", "List")].map(|(value, label)| (value.into(), label.into()));
        let mode = if self.is_batch { "batch" } else { "map" };
        let modes = segmented("mode", modes, mode, cx, move |value, _, cx| {
            let is_batch = value == "batch";
            this.update(cx, |this, cx| {
                this.is_batch = is_batch;
                cx.notify();
            })
            .ok();
        });
        if self.is_batch {
            return v_flex()
                .size_full()
                .child(h_flex().px_5().pt_4().child(div().w(px(240.)).child(modes)))
                .child(div().flex_1().min_h_0().child(self.batch.clone()))
                .into_any_element();
        }
        let this = cx.entity();
        let map = container_query(move |room, _, cx| {
            this.update(cx, |this, cx| this.render_view(size(room.width, room.height), cx))
        });
        let settings = v_flex().gap_4().child(modes).child(self.render_settings(cx));
        h_flex()
            .size_full()
            .items_stretch()
            .child(div().flex_1().min_w_0().h_full().child(map))
            .child(tray(settings, None::<Button>, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_the_view_with_tiles() {
        let room = size(px(500.), px(300.));
        let tiles = visible((0.5, 0.5), 3, room);
        // The middle of the world is the corner between four tiles.
        assert!(tiles.contains(&((3, 4, 4), point(px(250.), px(150.)))));
        assert_eq!(tiles.len(), 4);
        // West of the date line comes the east of the map.
        assert!(visible((0.0, 0.5), 3, room).iter().any(|((_, x, _), _)| *x == 7));
    }

    #[test]
    fn distances_are_readable() {
        assert_eq!(distance(350.0), "350 m (1148 ft)");
        assert_eq!(distance(343_500.0), "344 km (213 mi)");
    }
}
