//! What came out of a job.

use std::{fs, path::PathBuf};

use gpui::{
    AppContext, Context, Entity, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, StyledText, Task, Window, div, img,
    prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt, WindowExt,
    button::Button,
    h_flex,
    input::{Textarea, TextareaState},
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Output, Tone,
    job::extension,
    tools::{images, media, rename, size},
};

use super::{
    icons::lucide,
    jobs::blocking,
    picture::{self, Picture},
    theme,
    widgets::{copy, fail, file_icon, file_name, icon_button, pressable, quiet_button, short_path},
};

/// More rows than this would take long to draw.
const ROWS: usize = 500;
/// More thumbnails than this would take long to make and scroll through.
const THUMBNAILS: usize = 48;

pub struct Results {
    /// Without its text, which is in `plain`.
    output: Output,
    /// Cheap to copy, unlike the text of an output.
    plain: Option<SharedString>,
    text: Option<Entity<TextareaState>>,
    pictures: Vec<Option<Picture>>,
    /// Of every file, or `None` for folders.
    sizes: Vec<Option<u64>>,
    /// Set for a preview, whose files are only temporary.
    is_preview: bool,
    _loading: Task<()>,
}

fn has_picture(path: &std::path::Path) -> bool {
    let extension = extension(path);
    extension == "pdf"
        || images::IMAGES.contains(&extension.as_str())
        || extension == "svg"
        || media::is_video(path)
}

impl Results {
    pub fn new(mut output: Output, is_preview: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.pictures.iter().flatten().for_each(|picture| picture.release(cx)))
            .detach();
        if output.rows.len() > ROWS {
            // The problems are what matters in a list this long.
            output.rows.sort_by_key(|row| row.tone != Tone::Bad);
        }
        let plain: Option<SharedString> = output.text.take().map(Into::into);
        // Marked text is drawn by itself, because a text area has no colors.
        let text = plain.clone().filter(|_| output.marks.is_empty());
        let text = text.map(|text| cx.new(|cx| TextareaState::new(window, cx).default_value(text)));
        // A single result deserves a proper look.
        let side = if output.files.len() == 1 { 1600 } else { 320 };
        let files: Vec<_> = output.files.iter().take(THUMBNAILS).cloned().enumerate().collect();
        let loading = cx.spawn(async move |this, cx| {
            for (index, file) in files.into_iter().filter(|(_, file)| has_picture(file)) {
                let Ok(picture) = blocking(move || picture::load(&file, side)).await else { continue };
                let shown = this.update(cx, |this, cx| {
                    this.pictures[index] = Some(picture);
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        });
        let sizes = output
            .files
            .iter()
            .map(|file| fs::metadata(file).ok().filter(|meta| meta.is_file()).map(|meta| meta.len()));
        Self {
            pictures: vec![None; output.files.len()],
            sizes: sizes.collect(),
            output,
            plain,
            text,
            is_preview,
            _loading: loading,
        }
    }

    fn folder(&self) -> Option<PathBuf> {
        self.output.files.first()?.parent().map(PathBuf::from)
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back: Vec<_> = self.output.moved.iter().map(|(from, to)| (to.clone(), from.clone())).collect();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking(move || rename::move_all(&back)).await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => {
                        this.output = Output::default().note("Everything is back where it was");
                        this.plain = None;
                        this.text = None;
                        window.push_notification(Notification::success("Undone"), cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = self.output.rows.iter().take(ROWS).enumerate().map(|(index, row)| {
            let color = match row.tone {
                Tone::Plain => theme::ink(cx),
                Tone::Good => theme::good(cx),
                Tone::Bad => theme::bad(cx),
            };
            let value = row.value.clone();
            h_flex()
                .id(("row", index))
                .group("row")
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .hover(|this| this.bg(cx.theme().list_hover))
                .map(|this| pressable(this, format!("Copy {} {}", row.label, row.value), cx))
                .on_click(move |_, window, cx| copy(value.clone(), window, cx))
                .when(!row.label.is_empty(), |this| {
                    this.child(
                        div().w(px(180.)).flex_none().text_color(theme::quiet(cx)).child(row.label.clone()),
                    )
                })
                .child(div().flex_1().min_w_0().text_color(color).child(row.value.clone()))
                .child(
                    div()
                        .invisible()
                        .group_hover("row", |this| this.visible())
                        .child(lucide("copy").small().text_color(theme::quiet(cx))),
                )
        });
        v_flex()
            .rounded(cx.theme().radius_lg)
            .bg(theme::surface(cx))
            .border_1()
            .border_color(theme::seam(cx))
            .children(rows)
    }

    fn render_marked(&self, text: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let marks = self.output.marks.iter().map(|mark| {
            let color = match mark.tone {
                Tone::Plain => theme::amber(cx),
                Tone::Good => theme::good(cx),
                Tone::Bad => theme::bad(cx),
            };
            let style = HighlightStyle { background_color: Some(color.opacity(0.3)), ..Default::default() };
            (mark.range.clone(), style)
        });
        div()
            .p_3()
            .rounded(cx.theme().radius_lg)
            .bg(theme::surface(cx))
            .border_1()
            .border_color(theme::seam(cx))
            .font_family(cx.theme().mono_font_family.clone())
            .child(StyledText::new(text.to_owned()).with_highlights(marks))
    }

    fn render_file(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let file = self.output.files[index].clone();
        let is_single = self.output.files.len() == 1;
        let (opened, shown) = (file.clone(), file.clone());
        let picture = div()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when_else(is_single, |this| this.w_full().h(px(380.)), |this| this.w_full().h(px(120.)))
            .rounded(cx.theme().radius)
            .bg(theme::well(cx))
            .child(match &self.pictures[index] {
                Some(picture) => img(picture.image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element(),
                None => {
                    lucide(file_icon(&file)).size(px(28.)).text_color(theme::quiet(cx)).into_any_element()
                }
            });
        v_flex()
            .id(("file", index))
            .group("file")
            .when_else(is_single, |this| this.w_full(), |this| this.w(px(170.)))
            .gap_1p5()
            .child(picture)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .id("open")
                            .flex_1()
                            .min_w_0()
                            .map(|this| pressable(this, format!("Open {}", file_name(&file)), cx))
                            .on_click(move |_, _, cx| cx.open_with_system(&opened))
                            .child(div().text_sm().font_medium().truncate().child(file_name(&file)))
                            .children(self.sizes[index].map(|bytes| {
                                div().text_xs().text_color(theme::quiet(cx)).child(size(bytes))
                            })),
                    )
                    .child(
                        icon_button("reveal", "folder-search", "Show in folder")
                            .xsmall()
                            .on_click(move |_, _, cx| cx.reveal_path(&shown)),
                    ),
            )
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let folder = self.folder().filter(|_| !self.is_preview);
        let text = self.plain.clone();
        let can_undo = !self.output.moved.is_empty();
        (folder.is_some() || text.is_some() || can_undo).then(|| {
            h_flex()
                .gap_2()
                .children(folder.map(|folder| {
                    let place = short_path(&folder);
                    quiet_button("folder", "folder-open", "Open folder")
                        .tooltip(place)
                        .on_click(move |_, _, cx| cx.open_with_system(&folder))
                }))
                .children(text.map(|text| {
                    quiet_button("copy", "copy", "Copy")
                        .on_click(move |_, window, cx| copy(text.clone(), window, cx))
                }))
                .when(can_undo, |this| {
                    this.child(
                        Button::new("undo")
                            .small()
                            .outline()
                            .icon(lucide("undo-2"))
                            .label("Undo")
                            .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                    )
                })
        })
    }
}

impl Render for Results {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note: Option<SharedString> = self.output.note.clone().map(Into::into);
        let hidden = self.output.files.len().saturating_sub(200);
        let actions = self.render_actions(cx);
        let has_header = note.is_some() || actions.is_some();
        // One line, such as a password, is all there is to look at.
        let is_line = self.plain.as_ref().is_some_and(|text| text.len() <= 40 && !text.contains('\n'));
        let has_text = self.text.is_some();
        let only_text = has_text && self.output.files.is_empty() && self.output.rows.is_empty();
        let body =
            v_flex()
                .id("results")
                .size_full()
                .gap_4()
                .when(!self.output.files.is_empty(), |this| {
                    this.child(h_flex().flex_wrap().items_start().gap_4().children(
                        (0..self.output.files.len().min(200)).map(|index| self.render_file(index, cx)),
                    ))
                })
                .when(hidden > 0, |this| this.child(format!("And {hidden} more in the folder")))
                .when(!self.output.rows.is_empty(), |this| this.child(self.render_rows(cx)))
                .when(self.output.rows.len() > ROWS, |this| {
                    this.child(format!("And {} more", self.output.rows.len() - ROWS))
                })
                .when_some(self.plain.clone().filter(|_| !has_text), |this, text| {
                    this.child(self.render_marked(&text, cx))
                })
                .when_some(self.text.clone(), |this, text| {
                    let area =
                        Textarea::new(&text).readonly(true).font_family(cx.theme().mono_font_family.clone());
                    this.child(match only_text {
                        true if is_line => area.h(px(60.)).text_size(px(22.)),
                        true => area.flex_1().h_full(),
                        false => area.h(px(320.)),
                    })
                });
        v_flex()
            .size_full()
            .gap_3()
            .when(has_header, |this| {
                this.child(
                    h_flex()
                        .min_h(px(28.))
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().font_medium().children(note))
                        .children(actions),
                )
            })
            .child(div().flex_1().min_h_0().child(if only_text {
                body.into_any_element()
            } else {
                body.overflow_y_scrollbar().into_any_element()
            }))
    }
}
