//! Takes pictures of the screen and of web pages.

use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, Styled,
    StyledImage, Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use image::DynamicImage;
use tempfile::TempDir;
use tuxbox_core::{OutputDir, Tool, tools::web};

use crate::ui::{
    AppState, OpenTool, clipboard, desktop,
    fields::Fields,
    icons::{self, lucide},
    jobs::{Work, blocking},
    picture::Picture,
    screen::Screen,
    theme,
    tool_page::{page, tray},
    widgets::{empty, fail, saved},
};

/// Graphics cards can't draw pictures much taller than this in one piece.
const SLICE: u32 = 4096;

pub struct ScreenshotPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    shot: Option<Arc<DynamicImage>>,
    slices: Vec<Picture>,
    /// The desktop is busy with the picture.
    is_waiting: bool,
    work: Option<Work>,
    /// Keeps pictures for other tools to open.
    folder: Option<TempDir>,
}

/// Saves as `name.png` or `name.jpg`, depending on the settings.
fn save(shot: &DynamicImage, format: &str, out: &OutputDir) -> Result<PathBuf> {
    let file = out.file(format!("Screenshot.{format}"))?;
    match format {
        "jpg" => shot.to_rgb8().save(&file)?,
        _ => shot.save(&file)?,
    }
    Ok(file)
}

impl ScreenshotPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.slices.iter().for_each(|slice| slice.release(cx))).detach();
        let fields = cx.new(|cx| Fields::new(tool, window, cx));
        cx.observe(&fields, |_, _, cx| cx.notify()).detach();
        Self { tool, fields, shot: None, slices: Vec::new(), is_waiting: false, work: None, folder: None }
    }

    fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        if settings.is("what", "page") {
            let address = match web::address(settings.get("address")) {
                Ok(address) => address,
                Err(error) => return fail(&error, window, cx),
            };
            let (width, scale) = (settings.number("width") as u32, f64::from(window.scale_factor()));
            let scale = if width < 500 { 2.0 } else { scale };
            self.work = Some(Work::start(
                self.tool,
                false,
                window,
                cx,
                move |monitor| web::picture(&address, width, scale, monitor),
                |this: &mut Self, shot, window, cx| {
                    this.work = None;
                    match shot {
                        Ok(shot) => this.show(shot, cx),
                        Err(error) => fail(&error, window, cx),
                    }
                    cx.notify();
                },
            ));
            return cx.notify();
        }
        let (choose, hide) = (settings.is("what", "choose"), settings.on("hide"));
        let delay = settings.number("delay") as u64;
        self.is_waiting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let shot = desktop::capture(choose, hide, delay, cx).await;
            this.update_in(cx, |this, window, cx| {
                this.is_waiting = false;
                match shot {
                    Ok(Some(shot)) => {
                        this.show(shot.into(), cx);
                        let note = Notification::success("The screenshot is ready");
                        window.push_notification(note.in_app_and_system(), cx);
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

    fn show(&mut self, shot: DynamicImage, cx: &mut Context<Self>) {
        self.slices.iter().for_each(|slice| slice.release(cx));
        let tops = (0..shot.height()).step_by(SLICE as usize);
        self.slices = tops
            .map(|top| Picture::new(&shot.crop_imm(0, top, shot.width(), SLICE.min(shot.height() - top))))
            .collect();
        self.shot = Some(Arc::new(shot));
        cx.notify();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shot) = &self.shot else { return };
        clipboard::report(clipboard::set_image(&shot.to_rgba8()), window, cx);
    }

    /// Saves into the output folder, or hands a copy to the tool called `next`.
    fn save(&mut self, next: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shot) = self.shot.clone() else { return };
        let out = match next {
            None => OutputDir::new(AppState::global(cx).config.output_folder()),
            Some(_) => {
                if self.folder.is_none() {
                    self.folder = tempfile::tempdir().ok();
                }
                let Some(folder) = &self.folder else { return };
                OutputDir::new(folder.path())
            }
        };
        let format =
            if next.is_some() { "png".into() } else { self.fields.read(cx).get("format").to_owned() };
        cx.spawn_in(window, async move |_, cx| {
            let file = blocking(move || save(&shot, &format, &out)).await;
            cx.update(|window, cx| match (next, file) {
                (Some(tool), Ok(file)) => {
                    window.dispatch_action(Box::new(OpenTool { tool, files: vec![file] }), cx);
                }
                (_, file) => saved(file, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn render_shot(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_tall = self.shot.as_ref().is_some_and(|shot| shot.height() > shot.width() * 3 / 2);
        let slices = self.slices.iter().map(|slice| {
            let ratio = slice.width as f32 / slice.height as f32;
            let picture = img(slice.image.clone()).object_fit(ObjectFit::Contain);
            if is_tall { picture.w_full().aspect_ratio(ratio) } else { picture.size_full() }
        });
        let slices: Vec<_> = slices.collect();
        let action = |id: &'static str, icon: &str, label: &'static str| {
            Button::new(id).outline().icon(lucide(icon)).label(label)
        };
        v_flex()
            .size_full()
            .gap_4()
            .child(
                v_flex()
                    .id("shot")
                    .flex_1()
                    .min_h_0()
                    .rounded(px(10.))
                    .bg(theme::well(cx))
                    .p_4()
                    .children(slices)
                    .map(|this| match is_tall {
                        true => this.overflow_y_scrollbar().into_any_element(),
                        false => this.into_any_element(),
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        action("copy", "copy", "Copy")
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    )
                    .child(
                        action("save", "download", "Save")
                            .on_click(cx.listener(|this, _, window, cx| this.save(None, window, cx))),
                    )
                    .child(div().flex_1())
                    .child(action("annotate", "pencil", "Annotate").on_click(
                        cx.listener(|this, _, window, cx| this.save(Some("annotate-screenshot"), window, cx)),
                    ))
                    .child(action("beautify", "sparkles", "Beautify").on_click(
                        cx.listener(|this, _, window, cx| this.save(Some("beautify-screenshot"), window, cx)),
                    )),
            )
    }
}

impl Screen for ScreenshotPage {
    fn take_files(&mut self, _: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for ScreenshotPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let what = self.fields.read(cx).get("what").to_owned();
        let work = match &self.shot {
            Some(_) => self.render_shot(cx).into_any_element(),
            None => {
                let detail = match what.as_str() {
                    "page" => {
                        "The page is opened in a browser on this computer and captured from top to bottom."
                    }
                    "screen" => "Everything on your displays, as it is.",
                    _ => "You choose the area, window or display next.",
                };
                empty(icons::tool(self.tool), "Nothing captured yet", detail, cx).into_any_element()
            }
        };
        let label = match what.as_str() {
            _ if self.is_waiting => "Waiting for the picture",
            "page" => "Capture the page",
            "screen" => "Capture the screen",
            _ => "Choose and capture",
        };
        let button = match &self.work {
            Some(work) => work.render(),
            None => Button::new("take")
                .primary()
                .large()
                .w_full()
                .icon(icons::tool(self.tool))
                .label(label)
                .disabled(self.is_waiting)
                .on_click(cx.listener(|this, _, window, cx| this.take(window, cx)))
                .into_any_element(),
        };
        let tray = tray(self.fields.clone(), Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
