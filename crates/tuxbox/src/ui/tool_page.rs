//! The screen most tools share: what goes in, how it's done, and what comes out.

use std::{collections::HashSet, path::PathBuf, time::Duration};

use anyhow::Result;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Subscription, Task, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use tempfile::TempDir;
use tuxbox_core::{
    Control, Input, Job, Missing, Output, OutputDir, Requirement, Tool,
    job::Cancelled,
    tools::{counted, media, pdf},
};

use super::{
    AppState,
    fields::{Changed, Fields},
    icons::{self, lucide},
    jobs::{Work, blocking},
    pages::{Pages, PagesChanged, Purpose},
    picture,
    results::Results,
    screen::{Screen, browse, browse_buttons, catch_files, drop_zone},
    stage::{Edited, Mode, Stage},
    theme,
    timeline::{RangeChanged, Timeline},
    widgets::{empty, fail, file_icon, file_name, icon_button, quiet_button, short_path},
};

/// More files than this would take long to draw.
const MOST: usize = 500;

/// A setting that is edited on the file itself.
enum Visual {
    Crop(Entity<Stage>),
    Range(Entity<Timeline>),
    Pages(Entity<Pages>),
}

enum Outcome {
    Done(Entity<Results>),
    Failed(String),
    Missing(Requirement),
}

pub struct ToolPage {
    tool: &'static Tool,
    files: Vec<PathBuf>,
    text: Option<Entity<TextareaState>>,
    fields: Entity<Fields>,
    visual: Option<Visual>,
    /// The file and the field that `visual` is for.
    visual_of: Option<(PathBuf, &'static str)>,
    /// Show the input again although there is a result.
    editing: bool,
    work: Option<Work>,
    outcome: Option<Outcome>,
    /// Where previews go. Deleted together with this page.
    scratch: Option<TempDir>,
    pause: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Screen for ToolPage {
    fn take_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tool.input.takes_many() {
            let mut known: HashSet<_> = self.files.iter().cloned().collect();
            self.files.extend(files.into_iter().filter(|path| known.insert(path.clone())));
        } else {
            self.files = files.into_iter().take(1).collect();
        }
        self.files_changed(window, cx);
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_busy = self.work.as_ref().is_some_and(|work| !work.is_quiet);
        if self.has_button() && self.is_ready(cx) && !is_busy {
            self.run(false, false, window, cx);
        }
    }
}

impl ToolPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = cx.new(|cx| Fields::new(tool, window, cx));
        let mut subscriptions = vec![cx.subscribe_in(&fields, window, |this, _, _: &Changed, window, cx| {
            this.update_visual(window, cx);
            this.changed(window, cx);
        })];
        let text = tool.input.placeholder().map(|placeholder| {
            let draft = AppState::global(cx).drafts.get(tool.id).unwrap_or_default().to_owned();
            cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).default_value(draft))
        });
        if let Some(text) = &text {
            subscriptions.push(cx.subscribe_in(
                text,
                window,
                |this, text, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = text.read(cx).value();
                        AppState::global_mut(cx).drafts.set(this.tool.id, &text);
                        this.changed(window, cx);
                    }
                },
            ));
            text.update(cx, |text, cx| text.focus(window, cx));
        }
        let mut this = Self {
            tool,
            files: Vec::new(),
            text,
            fields,
            visual: None,
            visual_of: None,
            editing: false,
            work: None,
            outcome: None,
            scratch: None,
            pause: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.changed(window, cx);
        this
    }

    fn files_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.outcome = None;
        self.editing = true;
        self.update_visual(window, cx);
        self.changed(window, cx);
        cx.notify();
    }

    /// Shows the editor for the first field that needs the file, if there is one.
    fn update_visual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.tool.fields.iter().find(|field| {
            matches!(
                field.control,
                Control::Region | Control::TimeRange | Control::Pages | Control::PageOrder
            ) && self.fields.read(cx).is_visible(field)
        });
        let wanted = self.files.first().cloned().zip(field.map(|field| field.key));
        if self.visual_of == wanted {
            return;
        }
        self.visual = None;
        self.visual_of.clone_from(&wanted);
        let (Some((file, key)), Some(field)) = (wanted, field) else { return };
        self.fields.update(cx, |fields, cx| fields.set(key, String::new(), cx));
        match field.control {
            Control::Region => {
                let stage = cx.new(|cx| Stage::new(Mode::Crop, cx));
                self._subscriptions.push(cx.subscribe(&stage, move |this, stage, _: &Edited, cx| {
                    let area = stage
                        .read(cx)
                        .areas
                        .first()
                        .map(|area| area.map(|part| format!("{part:.4}")).join(","));
                    this.fields.update(cx, |fields, cx| fields.set(key, area.unwrap_or_default(), cx));
                }));
                self.visual = Some(Visual::Crop(stage.clone()));
                let side = picture::sharp(window);
                cx.spawn_in(window, async move |this, cx| {
                    let picture = blocking(move || picture::load(&file, side)).await;
                    this.update_in(cx, |_, window, cx| match picture {
                        Ok(picture) => stage.update(cx, |stage, cx| stage.show(picture, Vec::new(), cx)),
                        Err(error) => fail(&error, window, cx),
                    })
                    .ok();
                })
                .detach();
            }
            Control::TimeRange => {
                cx.spawn_in(window, async move |this, cx| {
                    let path = file.clone();
                    let duration = blocking(move || Ok(media::probe(&path)?.duration)).await;
                    this.update_in(cx, |this, window, cx| match duration {
                        Ok(duration) => {
                            let timeline = cx.new(|cx| Timeline::new(file, duration, window, cx));
                            this._subscriptions.push(cx.subscribe(
                                &timeline,
                                move |this, line, _: &RangeChanged, cx| {
                                    let range = line.read(cx).value();
                                    this.fields.update(cx, |fields, cx| fields.set(key, range, cx));
                                },
                            ));
                            this.visual = Some(Visual::Range(timeline));
                            cx.notify();
                        }
                        Err(error) => fail(&error, window, cx),
                    })
                    .ok();
                })
                .detach();
            }
            control => {
                let purpose =
                    if matches!(control, Control::PageOrder) { Purpose::Arrange } else { Purpose::Select };
                cx.spawn_in(window, async move |this, cx| {
                    let path = file.clone();
                    let count = blocking(move || Ok(pdf::open(&path, "")?.get_pages().len())).await;
                    this.update_in(cx, |this, window, cx| match count {
                        Ok(count) => {
                            let pages = cx.new(|cx| Pages::new(file, count, purpose, cx));
                            this._subscriptions.push(cx.subscribe(
                                &pages,
                                move |this, pages, _: &PagesChanged, cx| {
                                    let value = pages.read(cx).value();
                                    this.fields.update(cx, |fields, cx| fields.set(key, value, cx));
                                },
                            ));
                            this.visual = Some(Visual::Pages(pages));
                            cx.notify();
                        }
                        Err(error) => fail(&error, window, cx),
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.text.as_ref().map(|text| text.read(cx).value().to_string()).unwrap_or_default()
    }

    /// Live tools have nothing left to do, unless pressing again gives something new.
    fn has_button(&self) -> bool {
        !self.tool.live || self.tool.preview || matches!(self.tool.input, Input::None)
    }

    /// Whether there is enough input to run.
    fn is_ready(&self, cx: &App) -> bool {
        match self.tool.input {
            Input::None => true,
            Input::Files { min, .. } => self.files.len() >= min,
            // Some tools have a use for no text, such as making new UUIDs.
            Input::Text { .. } => self.tool.live || !self.typed(cx).trim().is_empty(),
            Input::TextOrFiles { .. } => {
                self.tool.live || !self.files.is_empty() || !self.typed(cx).trim().is_empty()
            }
        }
    }

    /// Runs live tools again, once nothing has changed for a moment.
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tool.live || !self.is_ready(cx) {
            return;
        }
        self.pause = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update_in(cx, |this, window, cx| this.run(this.tool.preview, true, window, cx)).ok();
        });
    }

    fn output_dir(&mut self, preview: bool, cx: &App) -> Result<OutputDir> {
        if !preview {
            return Ok(AppState::global(cx).output_dir(self.tool));
        }
        // The previous preview is not shown any more.
        let scratch = self.scratch.insert(tempfile::Builder::new().prefix("tuxbox-").tempdir()?);
        Ok(OutputDir::new(scratch.path()))
    }

    /// A `quiet` run answers to typing, so it neither shows progress nor complains.
    fn run(&mut self, preview: bool, quiet: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prepared = self
            .fields
            .read(cx)
            .settings()
            .and_then(|settings| Ok((settings, self.output_dir(preview, cx)?)));
        let (settings, out) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.outcome = Some(Outcome::Failed(format!("{error:#}")));
                return cx.notify();
            }
        };
        let mut files = self.files.clone();
        if preview && !self.tool.live {
            files.truncate(1);
        }
        let (tool, text) = (self.tool, self.typed(cx));
        self.work = Some(Work::start(
            tool,
            quiet,
            window,
            cx,
            move |monitor| Job { files, text, settings, out, monitor: monitor.clone(), preview }.run(tool),
            move |this: &mut Self, result, window, cx| this.finish(result, preview, quiet, window, cx),
        ));
        cx.notify();
    }

    fn finish(
        &mut self,
        result: Result<Output>,
        preview: bool,
        quiet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.work = None;
        let notification = match result {
            // Live tools have nothing to say about nothing.
            Ok(output) if quiet && output.is_empty() => {
                self.outcome = None;
                return cx.notify();
            }
            Ok(output) => {
                let notification = match output.failed {
                    0 => Notification::success(output.note.clone().unwrap_or_else(|| "Done".into())),
                    failed => Notification::warning(format!("{} didn’t work", counted(failed, "file"))),
                };
                self.outcome = Some(Outcome::Done(cx.new(|cx| Results::new(output, preview, window, cx))));
                self.editing = false;
                notification
            }
            Err(error) if error.is::<Cancelled>() => return cx.notify(),
            Err(error) => {
                let text = format!("{error:#}");
                self.outcome = Some(match error.downcast_ref::<Missing>() {
                    Some(Missing(requirement)) => Outcome::Missing(*requirement),
                    None => Outcome::Failed(text.clone()),
                });
                Notification::error(text)
            }
        };
        // Whoever is looking at the page sees the result there.
        let is_shown = window.is_window_active() && AppState::global(cx).shown == Some(self.tool.id);
        if !quiet && !is_shown {
            let notification = notification.title(self.tool.name);
            let notification =
                if window.is_window_active() { notification } else { notification.in_app_and_system() };
            window.push_notification(notification, cx);
        }
        cx.notify();
    }

    fn install(&mut self, requirement: Requirement, window: &mut Window, cx: &mut Context<Self>) {
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| requirement.install(monitor),
            move |this: &mut Self, result, window, cx| {
                this.work = None;
                match result {
                    Ok(()) => {
                        this.outcome = None;
                        let text = format!("{} is ready", requirement.name());
                        window.push_notification(Notification::success(text), cx);
                        this.changed(window, cx);
                    }
                    Err(error) if error.is::<Cancelled>() => {}
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ordered = matches!(self.tool.input, Input::Files { min: 2.., .. });
        let last = self.files.len().saturating_sub(1);
        let hidden = self.files.len().saturating_sub(MOST);
        let add =
            if self.tool.input.takes_many() { ("plus", "Add files") } else { ("file-plus", "Other file") };
        let rows = self.files.iter().take(MOST).enumerate().map(|(index, file)| {
            h_flex()
                .h(px(44.))
                .px_3()
                .gap_3()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .child(lucide(file_icon(file)).text_color(theme::quiet(cx)))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().font_medium().truncate().child(file_name(file)))
                        .child(
                            div()
                                .text_sm()
                                .truncate()
                                .text_color(theme::quiet(cx))
                                .children(file.parent().map(short_path)),
                        ),
                )
                .when(ordered, |this| {
                    this.child(
                        icon_button(("up", index), "arrow-up", "Move up").disabled(index == 0).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.files.swap(index, index - 1);
                                this.files_changed(window, cx);
                            }),
                        ),
                    )
                    .child(
                        icon_button(("down", index), "arrow-down", "Move down")
                            .disabled(index == last)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.files.swap(index, index + 1);
                                this.files_changed(window, cx);
                            })),
                    )
                })
                .child(icon_button(("drop", index), "x", "Take off the list").on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.files.remove(index);
                        this.files_changed(window, cx);
                    },
                )))
        });
        v_flex()
            .size_full()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_medium().child(match self.files.len() {
                        1 => "1 item".to_owned(),
                        count => format!("{count} items"),
                    }))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(quiet_button("add", add.0, add.1).on_click(
                                cx.listener(|this, _, window, cx| {
                                    browse(&this.tool.input, false, window, cx)
                                }),
                            ))
                            .child(quiet_button("clear", "x", "Clear").on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.files.clear();
                                    this.files_changed(window, cx);
                                },
                            ))),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    v_flex()
                        .id("files")
                        .size_full()
                        .child(
                            v_flex()
                                .rounded(cx.theme().radius_lg)
                                .bg(theme::surface(cx))
                                .border_1()
                                .border_color(theme::seam(cx))
                                .children(rows),
                        )
                        .when(hidden > 0, |this| this.child(div().py_3().child(format!("And {hidden} more"))))
                        .overflow_y_scrollbar(),
                ),
            )
    }

    fn render_one_file(&self, visual: AnyElement, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = self.files.first().map(|file| file_name(file)).unwrap_or_default();
        let others = self.files.len().saturating_sub(1);
        v_flex()
            .size_full()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(div().min_w_0().truncate().font_medium().child(match others {
                        0 => name,
                        1 => format!("{name} and 1 other file"),
                        _ => format!("{name} and {others} other files"),
                    }))
                    .child(quiet_button("other", "x", "Clear").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.files.clear();
                            this.files_changed(window, cx);
                        },
                    ))),
            )
            .child(div().flex_1().min_h_0().child(visual))
    }

    fn render_input(&self, cx: &mut Context<Self>) -> AnyElement {
        let visual = match &self.visual {
            Some(Visual::Crop(stage)) => Some(stage.clone().into_any_element()),
            Some(Visual::Range(timeline)) => Some(timeline.clone().into_any_element()),
            Some(Visual::Pages(pages)) => Some(pages.clone().into_any_element()),
            None => None,
        };
        match self.tool.input {
            Input::None => {
                let hint = format!("Choose “{}”, or press Ctrl+Enter.", self.tool.action);
                empty(icons::tool(self.tool), self.tool.name, hint, cx).into_any_element()
            }
            _ if !self.files.is_empty() => match visual {
                Some(visual) => self.render_one_file(visual, cx).into_any_element(),
                None => self.render_files(cx).into_any_element(),
            },
            Input::Files { .. } => drop_zone(&self.tool.input, cx),
            Input::Text { .. } | Input::TextOrFiles { .. } => {
                let mono = matches!(self.tool.category, tuxbox_core::Category::Developer);
                let area = self.text.as_ref().map(|text| {
                    Textarea::new(text)
                        .size_full()
                        .when(mono, |this| this.font_family(cx.theme().mono_font_family.clone()))
                });
                let takes_files = matches!(self.tool.input, Input::TextOrFiles { .. });
                v_flex()
                    .size_full()
                    .gap_2()
                    .child(div().flex_1().min_h_0().children(area))
                    .when(takes_files, |this| {
                        this.child(h_flex().child(browse_buttons(&self.tool.input, cx)))
                    })
                    .into_any_element()
            }
        }
    }

    fn render_problem(&self, title: &str, text: &str, cx: &App) -> gpui::Div {
        v_flex()
            .p_4()
            .gap_1()
            .rounded(cx.theme().radius_lg)
            .bg(theme::surface(cx))
            .border_1()
            .border_color(theme::seam(cx))
            .child(
                h_flex()
                    .gap_2()
                    .font_medium()
                    .child(lucide("circle-alert").text_color(theme::bad(cx)))
                    .child(title.to_owned()),
            )
            .child(div().text_color(theme::quiet(cx)).child(text.to_owned()))
    }

    fn render_outcome(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match self.outcome.as_ref()? {
            Outcome::Done(results) => results.clone().into_any_element(),
            Outcome::Failed(text) => self.render_problem("That didn’t work", text, cx).into_any_element(),
            Outcome::Missing(requirement) => {
                let requirement = *requirement;
                let (title, text, verb) = match requirement {
                    Requirement::Engine(engine) => (
                        format!("This tool needs {}", engine.name),
                        "It’s free, and your system will ask for your password to install it.".to_owned(),
                        "Install",
                    ),
                    Requirement::Model(model) => (
                        format!("This tool needs the {}", model.name),
                        format!(
                            "That’s a one-time download of {} MB. After that it works offline.",
                            model.megabytes
                        ),
                        "Download",
                    ),
                };
                self.render_problem(&title, &text, cx)
                    .child(
                        h_flex().pt_2().child(
                            Button::new("install")
                                .primary()
                                .icon(lucide("download"))
                                .label(verb)
                                .disabled(self.work.is_some())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.install(requirement, window, cx)
                                })),
                        ),
                    )
                    .into_any_element()
            }
        })
    }

    fn render_work(&self, cx: &mut Context<Self>) -> AnyElement {
        let outcome = self.render_outcome(cx);
        let has_text = self.text.is_some() && self.files.is_empty();
        let is_done = matches!(self.outcome, Some(Outcome::Done(_)));
        match outcome {
            // Text and its result fit side by side, one above the other.
            Some(outcome) if has_text => v_flex()
                .size_full()
                .gap_4()
                .child(div().h(gpui::relative(0.4)).flex_none().child(self.render_input(cx)))
                .child(div().flex_1().min_h_0().child(outcome))
                .into_any_element(),
            Some(outcome) if is_done && !self.editing => v_flex()
                .size_full()
                .gap_3()
                .when(!self.files.is_empty(), |this| {
                    this.child(h_flex().child(
                        quiet_button("back", "arrow-left", "Back to the files").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.editing = true;
                                cx.notify();
                            },
                        )),
                    ))
                })
                .child(div().flex_1().min_h_0().child(outcome))
                .into_any_element(),
            Some(outcome) if !is_done => v_flex()
                .size_full()
                .gap_4()
                .child(div().flex_none().child(outcome))
                .child(div().flex_1().min_h_0().child(self.render_input(cx)))
                .into_any_element(),
            _ => self.render_input(cx),
        }
    }

    fn render_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_button() {
            return None;
        }
        if let Some(work) = self.work.as_ref().filter(|work| !work.is_quiet) {
            return Some(work.render());
        }
        let ready = self.is_ready(cx);
        let icon = icons::tool(self.tool);
        Some(
            v_flex()
                .gap_2()
                .when(self.tool.preview && !self.tool.live, |this| {
                    this.child(
                        Button::new("preview")
                            .outline()
                            .w_full()
                            .label("Preview")
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, window, cx| this.run(true, false, window, cx))),
                    )
                })
                .child(
                    Button::new("run")
                        .primary()
                        .large()
                        .w_full()
                        .icon(icon)
                        .label(self.tool.action)
                        .tooltip("Ctrl+Enter")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, window, cx| this.run(false, false, window, cx))),
                )
                .into_any_element(),
        )
    }
}

impl Render for ToolPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = self.render_button(cx);
        let has_tray = button.is_some() || !self.tool.fields.is_empty();
        let work = self.render_work(cx);
        h_flex()
            .size_full()
            .items_stretch()
            .child(
                catch_files(div().id("work"), &self.tool.input, cx)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .p_5()
                    .child(work),
            )
            .when(has_tray, |this| this.child(tray(self.fields.clone(), button, cx)))
    }
}

/// The work area, which takes files, next to the tray.
pub fn page<T: Screen>(
    tool: &'static Tool,
    work: impl IntoElement,
    tray: gpui::Div,
    cx: &mut Context<T>,
) -> gpui::Div {
    let work = catch_files(div().id("work"), &tool.input, cx).flex_1().min_w_0().h_full().p_5().child(work);
    h_flex().size_full().items_stretch().child(work).child(tray)
}

/// The settings next to the work area, with the button at the bottom.
pub fn tray(settings: impl IntoElement, button: Option<impl IntoElement>, cx: &App) -> gpui::Div {
    v_flex()
        .w(px(316.))
        .flex_none()
        .h_full()
        .bg(theme::surface(cx))
        .border_l_1()
        .border_color(theme::seam(cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(v_flex().id("settings").size_full().p_5().child(settings).overflow_y_scrollbar()),
        )
        .children(button.map(|button| div().p_5().pt_3().child(button)))
}
