//! Finds duplicate files and lets you choose which copies go.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ListAlignment, ListState, ParentElement, Render,
    Styled, Subscription, Window, div, list, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    h_flex,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{
        TRASH, counted,
        duplicates::{self, Group},
        size,
    },
};

use crate::ui::{
    fields::{Changed, Fields},
    icons::lucide,
    jobs::Work,
    screen::{Screen, browse, drop_zone},
    theme,
    tool_page::{page, tray},
    widgets::{ago, empty, fail, file_icon, file_name, icon_button, quiet_button, short_path},
};

pub struct DuplicatesPage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    places: Vec<PathBuf>,
    groups: Option<Vec<Group>>,
    /// The copies that will go to the Trash.
    chosen: HashSet<PathBuf>,
    rows: ListState,
    work: Option<Work>,
    _subscription: Subscription,
}

impl DuplicatesPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = cx.new(|cx| Fields::new(tool, window, cx).hiding(&["trash"]));
        let subscription = cx.subscribe(&fields, |this, _, _: &Changed, cx| this.choose(cx));
        Self {
            tool,
            fields,
            places: Vec::new(),
            groups: None,
            chosen: HashSet::new(),
            rows: ListState::new(0, ListAlignment::Top, px(400.)),
            work: None,
            _subscription: subscription,
        }
    }

    fn add(&mut self, places: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for place in places {
            if !self.places.contains(&place) {
                self.places.push(place);
            }
        }
        self.groups = None;
        cx.notify();
    }

    /// Selects every copy except the one that the settings say to keep.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let fields = self.fields.read(cx);
        let (rule, folder) = (fields.get("keep"), Path::new(fields.get("folder")));
        self.chosen = self
            .groups
            .iter()
            .flatten()
            .flat_map(|group| {
                let keep = group.keeper(rule, folder);
                group.copies.iter().enumerate().filter(move |(index, _)| *index != keep)
            })
            .map(|(_, copy)| copy.path.clone())
            .collect();
        cx.notify();
    }

    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        let places = self.places.clone();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                let smallest = (settings.number("smallest") * 1e6) as u64;
                duplicates::find(&places, smallest, settings.on("hidden"), monitor)
            },
            |this: &mut Self, groups, window, cx| {
                this.work = None;
                match groups {
                    Ok(groups) => {
                        this.rows.reset(groups.len());
                        this.groups = Some(groups);
                        this.choose(cx);
                    }
                    Err(error) if error.is::<tuxbox_core::job::Cancelled>() => {}
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn freed(&self) -> u64 {
        let groups = self.groups.iter().flatten();
        groups
            .map(|group| {
                let chosen = group.copies.iter().filter(|copy| self.chosen.contains(&copy.path)).count();
                group.size * chosen as u64
            })
            .sum()
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(groups), chosen) = (self.groups.clone(), self.chosen.clone()) else { return };
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |_| duplicates::remove(&groups, &chosen),
            |this: &mut Self, gone, window, cx| {
                this.work = None;
                match gone {
                    Ok(gone) => this.removed(&gone.into_iter().collect(), window, cx),
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn removed(&mut self, gone: &HashSet<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let mut freed = 0;
        let groups = self.groups.get_or_insert_default();
        for group in groups.iter_mut() {
            let before = group.copies.len();
            group.copies.retain(|copy| !gone.contains(&copy.path));
            freed += group.size * (before - group.copies.len()) as u64;
        }
        groups.retain(|group| group.copies.len() > 1);
        self.rows.reset(groups.len());
        let skipped = self.chosen.len() - gone.len();
        self.chosen.retain(|path| !gone.contains(path));
        let mut text = format!("{} moved to the {TRASH}, {}", counted(gone.len(), "file"), size(freed));
        if skipped > 0 {
            text += &format!(". {} changed since the search and stayed", counted(skipped, "file"));
        }
        window.push_notification(Notification::success(text), cx);
    }

    fn render_group(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(group) = self.groups.as_ref().and_then(|groups| groups.get(index)) else {
            return div().into_any_element();
        };
        let kept = group.copies.iter().filter(|copy| !self.chosen.contains(&copy.path)).count();
        let copies = group.copies.iter().enumerate().map(|(number, copy)| {
            let (path, shown) = (copy.path.clone(), copy.path.clone());
            let goes = self.chosen.contains(&copy.path);
            h_flex()
                .gap_3()
                .py_1()
                .child(
                    Checkbox::new(("copy", index * 10_000 + number))
                        .accessibility_label(format!("Move {} to the {TRASH}", path.display()))
                        .checked(goes)
                        // One copy always stays.
                        .disabled(!goes && kept <= 1)
                        .on_change(cx.listener(move |this, on: &bool, _, cx| {
                            if *on {
                                this.chosen.insert(path.clone())
                            } else {
                                this.chosen.remove(&path)
                            };
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(goes, |this| this.text_color(theme::quiet(cx)).line_through())
                        .child(short_path(&copy.path)),
                )
                .child(div().flex_none().text_sm().text_color(theme::quiet(cx)).child(ago(copy.modified)))
                .child(
                    icon_button(("show", number), "folder-search", "Show in folder")
                        .on_click(move |_, _, cx| cx.reveal_path(&shown)),
                )
        });
        let name = &group.copies[0].path;
        v_flex()
            .pb_3()
            .child(
                v_flex()
                    .px_4()
                    .py_2()
                    .rounded(cx.theme().radius_lg)
                    .bg(theme::surface(cx))
                    .border_1()
                    .border_color(theme::seam(cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .py_1()
                            .child(lucide(file_icon(name)).small().text_color(theme::quiet(cx)))
                            .child(div().flex_1().min_w_0().truncate().font_medium().child(file_name(name)))
                            .child(div().flex_none().text_sm().text_color(theme::quiet(cx)).child(format!(
                                "{} copies, {} each",
                                group.copies.len(),
                                size(group.size)
                            ))),
                    )
                    .children(copies),
            )
            .into_any_element()
    }

    fn render_places(&self, cx: &mut Context<Self>) -> AnyElement {
        let common = [
            ("Downloads", dirs::download_dir()),
            ("Desktop", dirs::desktop_dir()),
            ("Documents", dirs::document_dir()),
            ("Pictures", dirs::picture_dir()),
            ("Music", dirs::audio_dir()),
            ("Videos", dirs::video_dir()),
        ];
        let quick = common.into_iter().filter_map(|(name, path)| {
            let path = path.filter(|path| path.is_dir() && !self.places.contains(path))?;
            let button = Button::new(name).outline().small().icon(lucide("plus")).label(name);
            Some(button.on_click(cx.listener(move |this, _, _, cx| this.add([path.clone()], cx))))
        });
        let rows = self.places.iter().enumerate().map(|(index, place)| {
            h_flex()
                .px_4()
                .py_2()
                .gap_3()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .child(lucide(file_icon(place)).text_color(theme::quiet(cx)))
                .child(div().flex_1().min_w_0().truncate().child(short_path(place)))
                .child(icon_button(("drop", index), "x", "Take off the list").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.places.remove(index);
                        cx.notify();
                    },
                )))
        });
        v_flex()
            .size_full()
            .gap_4()
            .when(self.places.is_empty(), |this| this.child(h_flex().flex_wrap().gap_2().children(quick)))
            .child(div().flex_1().min_h_0().child(if self.places.is_empty() {
                drop_zone(&self.tool.input, cx)
            } else {
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .rounded(cx.theme().radius_lg)
                            .bg(theme::surface(cx))
                            .border_1()
                            .border_color(theme::seam(cx))
                            .children(rows),
                    )
                    .child(h_flex().child(quiet_button("folder", "folder-plus", "Add a folder").on_click(
                        cx.listener(|this, _, window, cx| browse(&this.tool.input, true, window, cx)),
                    )))
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn render_groups(&self, groups: usize, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let title = if groups == 0 { "No duplicates".into() } else { counted(groups, "duplicated file") };
        v_flex()
            .size_full()
            .gap_3()
            .child(h_flex().justify_between().child(div().font_medium().child(title)).child(
                quiet_button("back", "arrow-left", "Other folders").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.groups = None;
                        cx.notify();
                    },
                )),
            ))
            .child(div().flex_1().min_h_0().relative().child(if groups == 0 {
                empty(lucide("circle-check"), "Every file here is one of a kind", "", cx).into_any_element()
            } else {
                let rows = list(self.rows.clone(), move |index, _, cx| {
                    this.update(cx, |this, cx| this.render_group(index, cx))
                });
                div().size_full().child(rows.size_full()).vertical_scrollbar(&self.rows).into_any_element()
            }))
            .into_any_element()
    }
}

impl Screen for DuplicatesPage {
    fn take_files(&mut self, files: Vec<PathBuf>, _: &mut Window, cx: &mut Context<Self>) {
        self.add(files, cx);
    }
}

impl Render for DuplicatesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let work = match &self.groups {
            Some(groups) => self.render_groups(groups.len(), cx),
            None => self.render_places(cx),
        };
        let button = match (&self.work, &self.groups) {
            (Some(work), _) => work.render(),
            (None, None) => Button::new("find")
                .primary()
                .large()
                .w_full()
                .icon(lucide("search"))
                .label("Find Duplicates")
                .disabled(self.places.is_empty())
                .on_click(cx.listener(|this, _, window, cx| this.find(window, cx)))
                .into_any_element(),
            (None, Some(_)) => v_flex()
                .gap_2()
                .child(div().text_sm().text_color(theme::quiet(cx)).child(match self.chosen.len() {
                    0 => "Nothing selected".to_owned(),
                    count => format!("{count} selected, {}", size(self.freed())),
                }))
                .child(
                    Button::new("trash")
                        .primary()
                        .large()
                        .w_full()
                        .icon(lucide("trash"))
                        .label(format!("Move to {TRASH}"))
                        .disabled(self.chosen.is_empty())
                        .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                )
                .into_any_element(),
        };
        let tray = tray(self.fields.clone(), Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
