//! Makes a signature and places it on a PDF.

use std::{cell::Cell, io::Cursor, path::PathBuf, rc::Rc};

use anyhow::{Context as _, Result, ensure};
use gpui::{
    AppContext, Bounds, Context, CursorStyle, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, PathBuilder, PathPromptOptions, Pixels, Render, Styled, StyledImage, Subscription, Window,
    canvas, div, img, point, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use image::{ImageFormat, RgbaImage, imageops};
use tuxbox_core::{
    Job, Settings, Tool,
    engine::{data_dir, write_private},
    tools::{
        images,
        overlay::{self, Annotation, Shape},
        pdf,
    },
};

use crate::ui::{
    AppState,
    icons::lucide,
    jobs::{Work, blocking},
    paper::{Paper, PaperChanged},
    picture::Picture,
    screen::{Screen, drop_zone},
    stage::{Mode, follow_pointer},
    theme,
    tool_page::{page, tray},
    widgets::{fail, labelled, quiet_button, saved, segmented},
};

const INKS: [(&str, &str); 3] = [("#14181d", "Black"), ("#1d3f94", "Blue"), ("#9c1f1f", "Red")];
/// How many pixels of the signature there are for each pixel of the pad.
const DETAIL: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Draw,
    Type,
}

pub struct SignPage {
    tool: &'static Tool,
    paper: Entity<Paper>,
    how: How,
    ink: &'static str,
    strokes: Vec<Vec<[f64; 2]>>,
    is_drawing: bool,
    pad: Rc<Cell<Bounds<Pixels>>>,
    name: Entity<InputState>,
    signature: Option<(RgbaImage, Picture)>,
    work: Option<Work>,
    _subscriptions: Vec<Subscription>,
}

fn signature_file() -> PathBuf {
    data_dir().join("signature.png")
}

/// Cuts off the empty edges.
fn trim(image: &RgbaImage) -> Option<RgbaImage> {
    let inked = image.enumerate_pixels().filter(|(_, _, pixel)| pixel[3] > 8);
    let edges = inked.fold(None, |edges: Option<[u32; 4]>, (x, y, _)| {
        let [left, top, right, bottom] = edges.unwrap_or([x, y, x, y]);
        Some([left.min(x), top.min(y), right.max(x), bottom.max(y)])
    });
    let [left, top, right, bottom] = edges?;
    Some(imageops::crop_imm(image, left, top, right - left + 1, bottom - top + 1).to_image())
}

/// Turns paper into nothing, and keeps the ink.
fn lift(image: &RgbaImage) -> RgbaImage {
    let mut image = image.clone();
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let light = u32::from(r.min(g).min(b));
        // Paper is rarely pure white, so everything lighter than this goes.
        let ink = 255 - (light.saturating_sub(60) * 255 / 130).min(255);
        pixel.0[3] = (ink * u32::from(a) / 255) as u8;
    }
    image
}

fn typed(name: &str, ink: &str) -> Result<RgbaImage> {
    let width = (name.chars().count() as u32 * 90 + 200).min(4000);
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="260"><text x="60" y="170" font-family="Z003, URW Chancery L, Dancing Script, Caveat, Great Vibes, Comic Neue, Segoe Script, serif" font-style="italic" font-size="130" fill="{ink}">{}</text></svg>"#,
        overlay::escape(name)
    );
    trim(&overlay::render(&svg, width, 260)?).context("Type your name first")
}

fn drawn(strokes: &[Vec<[f64; 2]>], ink: &str, width: u32, height: u32) -> Result<RgbaImage> {
    let strokes = strokes.iter().map(|points| Annotation {
        shape: Shape::Pen,
        points: points.clone(),
        color: ink.to_owned(),
        width: 2.4,
        text: String::new(),
        shadow: false,
    });
    let svg = overlay::annotations_svg(&strokes.collect::<Vec<_>>(), width, height);
    trim(&overlay::render(&svg, width * DETAIL, height * DETAIL)?).context("Draw your signature first")
}

/// The part of `area` that a picture fills without being stretched, all in fractions of a page.
fn inside([x, y, w, h]: [f64; 4], page: f64, picture: f64) -> [f64; 4] {
    // Both are width by height.
    let shape = w / h * page;
    let (width, height) = if shape > picture { (w * picture / shape, h) } else { (w, h * shape / picture) };
    [x + (w - width) / 2.0, y + (h - height) / 2.0, width, height]
}

impl SignPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.signature.iter().for_each(|(_, picture)| picture.release(cx))).detach();
        let paper = cx.new(|cx| Paper::new(Mode::Arrange, cx));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Your name"));
        let subscriptions = vec![
            cx.subscribe(&paper, |_, _, _: &PaperChanged, cx| cx.notify()),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.update_signature(cx);
                }
            }),
        ];
        let mut this = Self {
            tool,
            paper,
            how: How::Draw,
            ink: INKS[0].0,
            strokes: Vec::new(),
            is_drawing: false,
            pad: Rc::default(),
            name,
            signature: None,
            work: None,
            _subscriptions: subscriptions,
        };
        if let Ok(saved) = image::open(signature_file()) {
            this.show_signature(saved.into_rgba8(), cx);
        }
        this
    }

    fn show_signature(&mut self, image: RgbaImage, cx: &mut Context<Self>) {
        let picture = Picture::new(&image.clone().into());
        let shown = picture.image.clone();
        self.paper.read(cx).stage.clone().update(cx, |stage, cx| {
            stage.set_content(move |_, _, _| {
                img(shown.clone()).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element()
            });
            cx.notify();
        });
        if let Some((_, old)) = self.signature.replace((image, picture)) {
            old.release(cx);
        }
        cx.notify();
    }

    fn update_signature(&mut self, cx: &mut Context<Self>) {
        let size = self.pad.get().size;
        let image = match self.how {
            How::Draw => {
                drawn(&self.strokes, self.ink, size.width.as_f32() as u32, size.height.as_f32() as u32)
            }
            How::Type => typed(&self.name.read(cx).value(), self.ink),
        };
        if let Ok(image) = image {
            self.show_signature(image, cx);
        }
    }

    fn pick_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let image = blocking(move || {
                let image = images::fit(images::open(&paths[0])?, 1600).into_rgba8();
                let has_paper = image.pixels().all(|pixel| pixel[3] == 255);
                trim(&if has_paper { lift(&image) } else { image })
                    .context("There is no signature in this picture")
            })
            .await;
            this.update_in(cx, |this, window, cx| match image {
                Ok(image) => this.show_signature(image, cx),
                Err(error) => fail(&error, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Puts the signature on the page, at the usual place.
    fn place(&mut self, cx: &mut Context<Self>) {
        let (Some((image, _)), page) = (&self.signature, self.paper.read(cx).page) else { return };
        let height = 0.3 * f64::from(image.height()) / f64::from(image.width()) * 0.75;
        let area = [0.58, 0.82 - height.min(0.2) / 2.0, 0.3, height.clamp(0.03, 0.2)];
        self.paper.update(cx, |paper, cx| {
            paper.add(page, vec![area], cx);
            paper.stage.update(cx, |stage, _| stage.selected = Some(stage.areas.len() - 1));
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (paper, Some((signature, _))) = (self.paper.read(cx), &self.signature) else { return };
        let (Some(file), boxes, signature) = (paper.file.clone(), paper.boxes(cx), signature.clone()) else {
            return;
        };
        let out = AppState::global(cx).output_dir(self.tool);
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                // Only for next time, so failing to keep it doesn't matter.
                let mut png = Cursor::new(Vec::new());
                if signature.write_to(&mut png, ImageFormat::Png).is_ok() {
                    write_private(&signature_file(), png.get_ref()).ok();
                }
                let mut document = pdf::open(&file, "")?;
                let pages = document.get_pages();
                let shape = f64::from(signature.width()) / f64::from(signature.height());
                ensure!(!boxes.is_empty(), "Place your signature on a page first");
                for (number, areas) in &boxes {
                    let page = pages[number];
                    let (width, height) = pdf::shown_size(&document, page);
                    for area in areas {
                        let area = inside(*area, f64::from(width / height), shape);
                        pdf::stamp(&mut document, page, &signature, area)?;
                    }
                }
                let job = Job { out, ..AppState::job(monitor, Settings::default()) };
                pdf::save(&job, &mut document, &file)
            },
            |this: &mut Self, result, window, cx| {
                this.work = None;
                saved(result, window, cx);
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn render_pad(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let strokes = self.strokes.clone();
        let ink = gpui::rgb(u32::from_str_radix(self.ink.trim_start_matches('#'), 16).unwrap_or_default());
        let is_empty = strokes.is_empty();
        let track = follow_pointer(
            self.pad.clone(),
            cx,
            |this, at, _, cx| {
                let start = this.pad.get().origin;
                if this.is_drawing
                    && let Some(stroke) = this.strokes.last_mut()
                {
                    stroke.push([f64::from((at.x - start.x).as_f32()), f64::from((at.y - start.y).as_f32())]);
                    cx.notify();
                }
            },
            |this, _, cx| {
                if std::mem::take(&mut this.is_drawing) {
                    this.update_signature(cx);
                }
            },
        );
        div()
            .relative()
            .w_full()
            .h(px(130.))
            .overflow_hidden()
            .rounded(cx.theme().radius)
            // Signatures are ink on paper, also in the dark.
            .bg(gpui::white())
            .border_1()
            .border_color(theme::seam(cx))
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    let at = event.position - this.pad.get().origin;
                    this.strokes.push(vec![[f64::from(at.x.as_f32()), f64::from(at.y.as_f32())]]);
                    this.is_drawing = true;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(16.))
                    .right(px(16.))
                    .bottom(px(30.))
                    .h(px(1.))
                    .bg(gpui::rgb(0xd5dbe1)),
            )
            .when(is_empty, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(px(16.))
                        .bottom(px(8.))
                        .text_sm()
                        .text_color(gpui::rgb(0x5e6c7a))
                        .child("Sign here"),
                )
            })
            .child(track)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        for stroke in &strokes {
                            let mut path = PathBuilder::stroke(px(2.4));
                            let mut points = stroke
                                .iter()
                                .map(|[x, y]| bounds.origin + point(px(*x as f32), px(*y as f32)));
                            points.next().into_iter().for_each(|start| path.move_to(start));
                            points.for_each(|next| path.line_to(next));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, ink);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

impl Screen for SignPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.paper.update(cx, |paper, cx| paper.open(files[0].clone(), window, cx));
        cx.notify();
    }
}

impl Render for SignPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = &self.tool.input;
        let paper = self.paper.read(cx);
        let (has_file, has_boxes) = (paper.file.is_some(), !paper.boxes(cx).is_empty());
        let stage = paper.stage.clone();
        let has_selection = stage.read(cx).selected.is_some();
        let work = if has_file { self.paper.clone().into_any_element() } else { drop_zone(input, cx) };
        let this = cx.entity().downgrade();
        let how = segmented(
            "how",
            [("draw", "Draw"), ("type", "Type")].map(|(value, label)| (value.to_owned(), label.to_owned())),
            if self.how == How::Draw { "draw" } else { "type" },
            cx,
            move |value, _, cx| {
                let how = if value == "draw" { How::Draw } else { How::Type };
                this.update(cx, |this, cx| {
                    this.how = how;
                    this.update_signature(cx);
                    cx.notify();
                })
                .ok();
            },
        );
        let this = cx.entity().downgrade();
        let inks = segmented(
            "ink",
            INKS.map(|(color, name)| (color.to_owned(), name.to_owned())),
            self.ink,
            cx,
            move |value, _, cx| {
                let Some((color, _)) = INKS.iter().find(|(color, _)| *color == value) else { return };
                this.update(cx, |this, cx| {
                    this.ink = color;
                    this.update_signature(cx);
                    cx.notify();
                })
                .ok();
            },
        );
        let settings = v_flex()
            .gap_5()
            .child(how)
            .child(match self.how {
                How::Draw => self.render_pad(cx).into_any_element(),
                How::Type => Input::new(&self.name).into_any_element(),
            })
            .child(labelled("Ink", None, inks, cx))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        quiet_button("picture", "image", "Use a picture")
                            .on_click(cx.listener(|this, _, window, cx| this.pick_picture(window, cx))),
                    )
                    .child(
                        quiet_button("again", "eraser", "Start again")
                            .disabled(self.strokes.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.strokes.clear();
                                cx.notify();
                            })),
                    ),
            )
            .children(self.signature.as_ref().map(|(_, picture)| {
                let preview = div()
                    .h(px(84.))
                    .w_full()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .bg(gpui::white())
                    .child(img(picture.image.clone()).size_full().object_fit(gpui::ObjectFit::Contain));
                labelled("Your signature", None, preview, cx)
            }))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        Button::new("place")
                            .outline()
                            .icon(lucide("stamp"))
                            .label("Place on this page")
                            .disabled(!has_file || self.signature.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.place(cx))),
                    )
                    .when(has_selection, |this| {
                        this.child(quiet_button("remove", "trash", "Remove it").on_click(move |_, _, cx| {
                            stage.update(cx, |stage, cx| stage.remove_selected(cx));
                        }))
                    }),
            );
        let button = match &self.work {
            Some(work) => work.render(),
            None => Button::new("save")
                .primary()
                .large()
                .w_full()
                .icon(lucide("signature"))
                .label("Save signed PDF")
                .disabled(!has_boxes || self.signature.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
                .into_any_element(),
        };
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_not_stretched() {
        // A square box on a square page with a signature twice as wide as high.
        assert_eq!(inside([0.0, 0.0, 0.5, 0.5], 1.0, 2.0), [0.0, 0.125, 0.5, 0.25]);
        assert_eq!(inside([0.0, 0.0, 0.5, 0.5], 1.0, 0.5), [0.125, 0.0, 0.25, 0.5]);
    }

    #[test]
    fn trims_and_lifts_ink() {
        let mut image = RgbaImage::from_pixel(20, 10, image::Rgba([235, 235, 230, 255]));
        (5..9).for_each(|x| image.put_pixel(x, 4, image::Rgba([10, 10, 60, 255])));
        let ink = trim(&lift(&image)).unwrap();
        assert_eq!(ink.dimensions(), (4, 1));
        assert!(trim(&RgbaImage::new(5, 5)).is_none());
    }
}
