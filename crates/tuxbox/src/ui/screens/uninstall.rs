//! Removes apps together with what they leave behind.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, div, img,
    prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{
        TRASH,
        apps::{self, App, Leftover},
        counted, size,
        storage::{self, CleanUp},
    },
};

use crate::ui::{
    icons::{self, lucide},
    jobs::{Work, blocking},
    screen::Screen,
    theme,
    tool_page::{page, tray},
    widgets::{empty, fail, icon_button, pressable, segmented, short_path},
};

/// What removing an app would take along.
struct Details {
    leftovers: Vec<Leftover>,
    /// Other packages, or why it can't be known.
    also: Result<Vec<String>, String>,
}

pub struct UninstallPage {
    tool: &'static Tool,
    search: Entity<InputState>,
    apps: Vec<App>,
    pictures: HashMap<String, PathBuf>,
    is_loading: bool,
    selected: Option<App>,
    details: Option<Details>,
    /// Shows what apps left behind that are already gone.
    orphans: Option<Vec<Leftover>>,
    chosen: HashSet<PathBuf>,
    scroll: UniformListScrollHandle,
    work: Option<Work>,
    _subscription: Subscription,
}

impl UninstallPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find an app"));
        let subscription = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = Self {
            tool,
            search,
            apps: Vec::new(),
            pictures: HashMap::new(),
            is_loading: true,
            selected: None,
            details: None,
            orphans: None,
            chosen: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            work: None,
            _subscription: subscription,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = blocking(|| {
                let mut apps = apps::list();
                apps.sort_by_key(|app| app.name.to_lowercase());
                let pictures: HashMap<_, _> =
                    apps.iter().filter_map(|app| Some((app.id.clone(), app.icon_file()?))).collect();
                Ok((apps, pictures))
            })
            .await;
            this.update(cx, |this, cx| {
                (this.apps, this.pictures) = found.unwrap_or_default();
                this.is_loading = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select(&mut self, app: App, cx: &mut Context<Self>) {
        self.details = None;
        self.chosen.clear();
        self.selected = Some(app.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id = app.id.clone();
            let details = blocking(move || {
                let also = apps::also_removed(&app).map_err(|error| format!("{error:#}"));
                Ok(Details { leftovers: apps::leftovers(&app), also })
            })
            .await;
            this.update(cx, |this, cx| {
                // Another app may have been selected meanwhile.
                if let Ok(details) = details
                    && this.selected.as_ref().is_some_and(|app| app.id == id)
                {
                    this.chosen = details.leftovers.iter().map(|item| item.path.clone()).collect();
                    this.details = Some(details);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_orphans(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.orphans = Some(Vec::new());
        self.selected = None;
        self.chosen.clear();
        self.work = Some(Work::start(
            self.tool,
            true,
            window,
            cx,
            |_| Ok(apps::orphans()),
            |this: &mut Self, orphans, window, cx| {
                this.work = None;
                match orphans {
                    Ok(orphans) => this.orphans = Some(orphans),
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.selected.clone() else { return };
        let leftovers: Vec<_> = self.chosen.iter().cloned().collect();
        let name = app.name.clone();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| apps::uninstall(&app, &leftovers, monitor),
            move |this: &mut Self, result, window, cx| {
                this.work = None;
                match result {
                    Ok(()) => {
                        this.selected = None;
                        this.chosen.clear();
                        window.push_notification(Notification::success(format!("{name} is gone")), cx);
                        this.load(cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = &self.selected else { return };
        let mut text = format!("{} will be removed from this computer.", app.name);
        if !self.chosen.is_empty() {
            text += &format!(" {} of its files go to the {TRASH}.", self.chosen.len());
        }
        if let Some(Ok(also)) = self.details.as_ref().map(|details| &details.also)
            && !also.is_empty()
        {
            text += &format!(" This also removes {}.", also.join(", "));
        }
        let (this, title) = (cx.entity().downgrade(), format!("Uninstall {}?", app.name));
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            dialog
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Uninstall")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.uninstall(window, cx)).ok();
                    true
                })
        });
    }

    fn trash_orphans(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<_> = self.chosen.iter().cloned().collect();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| storage::clean_up(&CleanUp::Trash(paths), monitor),
            |this: &mut Self, result, window, cx| {
                this.work = None;
                match result {
                    Ok(()) => {
                        let gone = std::mem::take(&mut this.chosen);
                        if let Some(orphans) = &mut this.orphans {
                            orphans.retain(|item| !gone.contains(&item.path));
                        }
                        let text = format!("{} moved to the {TRASH}", counted(gone.len(), "item"));
                        window.push_notification(Notification::success(text), cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// The apps that match the search, by index.
    fn found(&self, cx: &gpui::App) -> Vec<usize> {
        let words = self.search.read(cx).value().to_lowercase();
        let matches = |app: &App| {
            app.name.to_lowercase().contains(&words) || app.comment.to_lowercase().contains(&words)
        };
        self.apps.iter().enumerate().filter(|(_, app)| matches(app)).map(|(index, _)| index).collect()
    }

    fn render_app(&self, app: &App, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_selected = self.selected.as_ref().is_some_and(|selected| selected.id == app.id);
        let picked = app.clone();
        h_flex()
            .id(gpui::SharedString::from(app.id.clone()))
            .h(px(52.))
            .w_full()
            .px_3()
            .gap_3()
            .rounded(cx.theme().radius)
            .map(|this| pressable(this, app.name.clone(), cx))
            .when(is_selected, |this| this.bg(cx.theme().list_active))
            .when(!is_selected, |this| this.hover(|this| this.bg(cx.theme().list_hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.select(picked.clone(), cx)))
            .child(div().size(px(28.)).flex_none().child(match self.pictures.get(&app.id) {
                Some(picture) => img(picture.clone()).size_full().into_any_element(),
                None => lucide("app-window").size_full().text_color(theme::quiet(cx)).into_any_element(),
            }))
            .child(div().flex_none().max_w(px(280.)).truncate().child(app.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme::quiet(cx))
                    .child(app.comment.clone()),
            )
            .child(div().flex_none().text_sm().text_color(theme::quiet(cx)).child(app.source.label()))
    }

    fn render_leftovers(&self, items: &[Leftover], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex().gap_1().children(items.iter().enumerate().map(|(index, item)| {
            let (path, shown) = (item.path.clone(), item.path.clone());
            let name = short_path(&item.path);
            h_flex()
                .gap_2()
                .child(
                    Checkbox::new(("leftover", index))
                        .accessibility_label(name.clone())
                        .checked(self.chosen.contains(&path))
                        .on_change(cx.listener(move |this, on: &bool, _, cx| {
                            if *on {
                                this.chosen.insert(path.clone())
                            } else {
                                this.chosen.remove(&path)
                            };
                            cx.notify();
                        })),
                )
                .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
                .child(div().flex_none().text_sm().text_color(theme::quiet(cx)).child(size(item.size)))
                .child(
                    icon_button(("show", index), "folder-search", "Show in folder")
                        .xsmall()
                        .on_click(move |_, _, cx| cx.reveal_path(&shown)),
                )
        }))
    }

    fn render_apps(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = self.found(cx);
        let this = cx.entity();
        let count = found.len();
        let rows = uniform_list("apps", count, move |range, _, cx| {
            this.update(cx, |this, cx| {
                range
                    .filter_map(|row| this.apps.get(*found.get(row)?).cloned())
                    .map(|app| this.render_app(&app, cx))
                    .collect::<Vec<_>>()
            })
        });
        let body = match count {
            0 if self.is_loading => empty(lucide("loader"), "Looking for apps", "", cx).into_any_element(),
            0 => empty(lucide("search"), "No app has that name", "", cx).into_any_element(),
            _ => div()
                .size_full()
                .relative()
                .child(rows.size_full().track_scroll(&self.scroll))
                .vertical_scrollbar(&self.scroll)
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(Input::new(&self.search).prefix(lucide("search").text_color(theme::quiet(cx))))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn render_orphans(&self, orphans: &[Leftover], cx: &mut Context<Self>) -> AnyElement {
        if self.work.as_ref().is_some_and(|work| work.is_quiet) {
            return empty(lucide("loader"), "Looking for leftovers", "", cx).into_any_element();
        }
        if orphans.is_empty() {
            let text = "No folders of uninstalled apps were found in your home folder.";
            return empty(lucide("circle-check"), "Nothing left behind", text, cx).into_any_element();
        }
        v_flex()
            .size_full()
            .gap_3()
            .child(div().text_color(theme::quiet(cx)).child(
                "No installed app has these names, and they weren’t used for half a year. Check them before you remove them.",
            ))
            .child(
                div().flex_1().min_h_0().child(
                    v_flex().id("orphans").size_full().child(self.render_leftovers(orphans, cx)).overflow_y_scrollbar(),
                ),
            )
            .into_any_element()
    }

    fn render_details(&self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = theme::quiet(cx);
        let Some(app) = &self.selected else {
            let text = match self.orphans {
                Some(_) => "Select what should go.",
                None => "Select an app to see what belongs to it.",
            };
            return div().text_color(quiet).child(text).into_any_element();
        };
        let details = match &self.details {
            None => div().text_color(quiet).child("Looking for its files…").into_any_element(),
            Some(Details { leftovers, also }) => v_flex()
                .gap_4()
                .child(match leftovers.len() {
                    0 => div()
                        .text_color(quiet)
                        .child("It left no files in your home folder.")
                        .into_any_element(),
                    _ => v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(quiet)
                                .child(format!("Its files, which go to the {TRASH}")),
                        )
                        .child(self.render_leftovers(leftovers, cx))
                        .into_any_element(),
                })
                .children(match also {
                    Ok(also) if also.is_empty() => None,
                    Ok(also) => Some(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(quiet).child("Removed along with it"))
                            .child(div().text_sm().child(also.join(", "))),
                    ),
                    Err(error) => {
                        Some(v_flex().child(div().text_sm().text_color(theme::bad(cx)).child(error.clone())))
                    }
                })
                .into_any_element(),
        };
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_medium().child(app.name.clone()))
                    .child(div().text_sm().text_color(quiet).child(app.comment.clone())),
            )
            .child(details)
            .into_any_element()
    }
}

impl Screen for UninstallPage {}

impl Render for UninstallPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let modes =
            [("apps", "Apps"), ("orphans", "Leftovers")].map(|(value, label)| (value.into(), label.into()));
        let mode = if self.orphans.is_some() { "orphans" } else { "apps" };
        let modes = segmented("mode", modes, mode, cx, move |value, window, cx| {
            let wants_orphans = value == "orphans";
            this.update(cx, |this, cx| {
                if wants_orphans && this.orphans.is_none() {
                    this.show_orphans(window, cx);
                } else if !wants_orphans {
                    (this.orphans, this.work) = (None, None);
                    this.chosen.clear();
                    cx.notify();
                }
            })
            .ok();
        });
        let work = match &self.orphans {
            Some(orphans) => self.render_orphans(orphans, cx),
            None if self.apps.is_empty() && !self.is_loading => {
                empty(icons::tool(self.tool), "No apps were found", "", cx).into_any_element()
            }
            None => self.render_apps(cx),
        };
        let button = match (&self.work, &self.orphans) {
            (Some(work), _) if !work.is_quiet => work.render(),
            (_, Some(_)) => Button::new("trash")
                .primary()
                .large()
                .w_full()
                .icon(lucide("trash"))
                .label(format!("Move to {TRASH}"))
                .disabled(self.chosen.is_empty())
                .on_click(cx.listener(|this, _, window, cx| this.trash_orphans(window, cx)))
                .into_any_element(),
            (_, None) => Button::new("uninstall")
                .primary()
                .large()
                .w_full()
                .icon(icons::tool(self.tool))
                .label("Uninstall")
                .disabled(self.details.as_ref().is_none_or(|details| details.also.is_err()))
                .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)))
                .into_any_element(),
        };
        let settings = v_flex().gap_5().child(modes).child(self.render_details(cx));
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
