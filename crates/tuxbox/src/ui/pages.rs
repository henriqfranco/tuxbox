//! The pages of a PDF as a grid, to select, reorder, turn or remove them.

use std::path::PathBuf;

use gpui::{
    AppContext, Context, CursorStyle, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, StyledImage, Task, Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::{ActiveTheme, Sizable, StyledExt, h_flex, scroll::ScrollableElement, v_flex};
use tuxbox_core::tools::pdf;

use super::{
    icons::lucide,
    jobs::blocking,
    picture::Picture,
    theme,
    widgets::{icon_button, quiet_button},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Select,
    Arrange,
}

pub struct PagesChanged;

pub struct Pages {
    purpose: Purpose,
    /// Page number and clockwise turn, in the order shown.
    order: Vec<(u32, i64)>,
    selected: Vec<bool>,
    /// By page number, starting from 0.
    pictures: Vec<Option<Picture>>,
    /// The page a shift-click extends from.
    anchor: usize,
    _loading: Task<()>,
}

impl EventEmitter<PagesChanged> for Pages {}

/// A page on its way to another place.
#[derive(Clone)]
struct Dragged {
    index: usize,
    picture: Option<Picture>,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(90.))
            .h(px(116.))
            .opacity(0.85)
            .bg(gpui::white())
            .border_2()
            .border_color(theme::amber(cx))
            .children(
                self.picture.as_ref().map(|picture| {
                    img(picture.image.clone()).size_full().object_fit(gpui::ObjectFit::Contain)
                }),
            )
    }
}

/// `1-3,8` for the pages that are on.
fn ranges(selected: &[bool]) -> String {
    let mut parts = Vec::new();
    let mut index = 0;
    while index < selected.len() {
        let end = index + selected[index..].iter().take_while(|on| **on).count();
        match end - index {
            0 => index += 1,
            1 => parts.push(format!("{end}")),
            _ => parts.push(format!("{}-{end}", index + 1)),
        }
        index = index.max(end);
    }
    parts.join(",")
}

fn order_text(order: &[(u32, i64)]) -> String {
    let part =
        |(page, turn): &(u32, i64)| if *turn == 0 { page.to_string() } else { format!("{page}r{turn}") };
    order.iter().map(part).collect::<Vec<_>>().join(",")
}

impl Pages {
    pub fn new(file: PathBuf, count: usize, purpose: Purpose, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.pictures.iter().flatten().for_each(|picture| picture.release(cx)))
            .detach();
        let loading = cx.spawn(async move |this, cx| {
            for index in 0..count {
                let file = file.clone();
                let page =
                    blocking(move || Ok(Picture::new(&pdf::render_page(&file, index as u32 + 1, 300)?)))
                        .await;
                let shown = this.update(cx, |this, cx| {
                    this.pictures[index] = page.ok();
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        });
        Self {
            purpose,
            order: (1..=count as u32).map(|page| (page, 0)).collect(),
            selected: vec![false; count],
            pictures: vec![None; count],
            anchor: 0,
            _loading: loading,
        }
    }

    /// The value for [`tuxbox_core::Control::Pages`] or [`tuxbox_core::Control::PageOrder`].
    pub fn value(&self) -> String {
        match self.purpose {
            Purpose::Select => ranges(&self.selected),
            Purpose::Arrange => order_text(&self.order),
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(PagesChanged);
        cx.notify();
    }

    fn click(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        let on = !self.selected[index];
        let first = if extend { self.anchor } else { index };
        self.selected[first.min(index)..=first.max(index)].fill(on);
        self.anchor = index;
        self.changed(cx);
    }

    fn select_all(&mut self, on: impl Fn(bool) -> bool, cx: &mut Context<Self>) {
        self.selected.iter_mut().for_each(|selected| *selected = on(*selected));
        self.changed(cx);
    }

    fn move_page(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let page = self.order.remove(from);
        self.order.insert(to.min(self.order.len()), page);
        self.changed(cx);
    }

    fn render_page(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (page, turn) = self.order[index];
        let picture = self.pictures[page as usize - 1].clone();
        let is_selected = self.purpose == Purpose::Select && self.selected[index];
        let arranging = self.purpose == Purpose::Arrange;
        // A page on its side is as wide as the frame is high.
        let is_sideways = turn % 180 != 0;
        let sheet = div()
            .id(("sheet", index))
            .relative()
            .w(px(132.))
            .h(px(170.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(cx.theme().radius)
            .bg(theme::well(cx))
            .border_2()
            .border_color(if is_selected { cx.theme().primary } else { gpui::transparent_black() })
            .children(picture.clone().map(|picture| {
                let (width, height) = if is_sideways { (162., 124.) } else { (124., 162.) };
                let turned = rotated(&picture, turn);
                img(turned)
                    .max_w(px(if is_sideways { height } else { width }))
                    .max_h(px(162.))
                    .object_fit(gpui::ObjectFit::Contain)
            }))
            .when(is_selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .right(px(6.))
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(cx.theme().primary)
                        .text_color(cx.theme().primary_foreground)
                        .child(lucide("check").small()),
                )
            });
        let sheet =
            if arranging {
                let dragged = Dragged { index, picture };
                sheet
                    .cursor(CursorStyle::OpenHand)
                    .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                    .drag_over::<Dragged>(|style, _, _, cx| style.border_color(theme::amber(cx)))
                    .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                        this.move_page(dragged.index, index, cx)
                    }))
            } else {
                sheet.cursor_pointer().on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.click(index, event.modifiers().shift, cx);
                }))
            };
        v_flex().items_center().gap_1().child(sheet).child(
            h_flex().h(px(28.)).gap_1().text_sm().text_color(theme::quiet(cx)).child(page.to_string()).when(
                arranging,
                |this| {
                    this.child(icon_button(("turn", index), "rotate-cw", "Turn right").xsmall().on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.order[index].1 = (this.order[index].1 + 90) % 360;
                            this.changed(cx);
                        }),
                    ))
                    .child(
                        icon_button(("remove", index), "x", "Remove page").xsmall().on_click(cx.listener(
                            move |this, _, _, cx| {
                                // A PDF needs at least one page.
                                if this.order.len() > 1 {
                                    this.order.remove(index);
                                    this.changed(cx);
                                }
                            },
                        )),
                    )
                },
            ),
        )
    }
}

/// `picture` turned clockwise, as GPUI can't turn images itself.
fn rotated(picture: &Picture, turn: i64) -> std::sync::Arc<gpui::RenderImage> {
    use std::{cell::RefCell, collections::HashMap};
    thread_local! {
        // shortcut: turned pages stay in memory until the app closes, evict them if people turn thousands.
        static TURNED: RefCell<HashMap<(gpui::ImageId, i64), std::sync::Arc<gpui::RenderImage>>> = RefCell::default();
    }
    if turn == 0 {
        return picture.image.clone();
    }
    TURNED.with_borrow_mut(|turned| {
        turned
            .entry((picture.image.id, turn))
            .or_insert_with(|| {
                let size = picture.image.size(0);
                let bytes = picture.image.as_bytes(0).unwrap_or_default().to_vec();
                let image = image::RgbaImage::from_raw(size.width.into(), size.height.into(), bytes)
                    .unwrap_or_default();
                let image = match turn {
                    90 => image::imageops::rotate90(&image),
                    180 => image::imageops::rotate180(&image),
                    _ => image::imageops::rotate270(&image),
                };
                // The bytes are in GPUI's order already.
                std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![image::Frame::new(image)]))
            })
            .clone()
    })
}

impl Render for Pages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected.iter().filter(|on| **on).count();
        let note = match self.purpose {
            Purpose::Arrange => "Drag a page to move it".to_owned(),
            Purpose::Select if selected == 0 => {
                "Click pages to select them, or shift-click for several".to_owned()
            }
            Purpose::Select => format!("{selected} of {} pages selected", self.selected.len()),
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(h_flex().justify_between().child(div().font_medium().child(note)).when(
                self.purpose == Purpose::Select,
                |this| {
                    this.child(
                        h_flex()
                            .gap_1()
                            .child(
                                quiet_button("all", "check-check", "All")
                                    .on_click(cx.listener(|this, _, _, cx| this.select_all(|_| true, cx))),
                            )
                            .child(
                                quiet_button("invert", "contrast", "Invert")
                                    .on_click(cx.listener(|this, _, _, cx| this.select_all(|on| !on, cx))),
                            ),
                    )
                },
            ))
            .child(
                div().flex_1().min_h_0().child(
                    h_flex()
                        .id("pages")
                        .size_full()
                        .flex_wrap()
                        .items_start()
                        .content_start()
                        .gap_3()
                        .children((0..self.order.len()).map(|index| self.render_page(index, cx)))
                        .overflow_y_scrollbar(),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_page_ranges() {
        let on = |pages: &[usize]| ranges(&(1..=10).map(|page| pages.contains(&page)).collect::<Vec<_>>());
        assert_eq!(on(&[]), "");
        assert_eq!(on(&[1, 2, 3, 8, 10]), "1-3,8,10");
        assert_eq!(on(&(1..=10).collect::<Vec<_>>()), "1-10");
        assert_eq!(order_text(&[(3, 0), (1, 90)]), "3,1r90");
    }
}
