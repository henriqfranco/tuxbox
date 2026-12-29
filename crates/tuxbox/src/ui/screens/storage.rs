//! Shows what fills a disk and clears out what isn't needed.

use std::{collections::HashSet, path::PathBuf};

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder, px, relative, uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    checkbox::Checkbox,
    h_flex,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{
        TRASH, counted, size,
        storage::{self, CleanUp, Hog, Node},
    },
};

use crate::ui::{
    AppState,
    fields::Fields,
    icons::{self, lucide},
    jobs::Work,
    screen::Screen,
    theme,
    tool_page::{page, tray},
    widgets::{empty, fail, file_icon, icon_button, pressable, segmented, short_path},
};

struct Scan {
    folder: PathBuf,
    node: Node,
    hogs: Vec<Hog>,
    /// The biggest files, as paths below `folder`.
    largest: Vec<(PathBuf, u64)>,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Folders,
    Files,
    Hogs,
}

/// A line in the list.
struct Row {
    path: PathBuf,
    name: String,
    detail: String,
    size: u64,
    opens: bool,
}

pub struct StoragePage {
    tool: &'static Tool,
    fields: Entity<Fields>,
    scan: Option<Scan>,
    view: View,
    /// The open folder, below the scanned one.
    place: Vec<String>,
    chosen: HashSet<PathBuf>,
    scroll: UniformListScrollHandle,
    work: Option<Work>,
}

impl StoragePage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            tool,
            fields: cx.new(|cx| Fields::new(tool, window, cx)),
            scan: None,
            view: View::Folders,
            place: Vec::new(),
            chosen: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            work: None,
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.fields.read(cx).settings() {
            Ok(settings) => settings,
            Err(error) => return fail(&error, window, cx),
        };
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| {
                let folder = storage::chosen_folder(&AppState::job(monitor, settings))?;
                let node = storage::scan(&folder, monitor)?;
                let hogs = storage::hogs(&folder, &node);
                let largest = storage::largest(&folder, &node, 500);
                Ok(Scan { folder, node, hogs, largest })
            },
            |this: &mut Self, scan, window, cx| {
                this.work = None;
                match scan {
                    Ok(scan) => {
                        this.scan = Some(scan);
                        this.place.clear();
                        this.chosen.clear();
                    }
                    Err(error) if error.is::<tuxbox_core::job::Cancelled>() => {}
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn go(&mut self, place: Vec<String>, cx: &mut Context<Self>) {
        self.place = place;
        self.chosen.clear();
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    fn chosen_size(&self) -> u64 {
        let rows = self.rows();
        rows.iter().filter(|row| self.chosen.contains(&row.path)).map(|row| row.size).sum()
    }

    /// Runs a clean-up and takes what is gone out of the scan.
    fn clean(&mut self, what: CleanUp, freed: u64, window: &mut Window, cx: &mut Context<Self>) {
        let gone = match &what {
            CleanUp::Trash(paths) => paths.clone(),
            _ => Vec::new(),
        };
        let undone = what.clone();
        self.work = Some(Work::start(
            self.tool,
            false,
            window,
            cx,
            move |monitor| storage::clean_up(&what, monitor),
            move |this: &mut Self, result, window, cx| {
                this.work = None;
                match result {
                    Ok(()) => {
                        this.forget(&gone, &undone);
                        let text = match undone {
                            CleanUp::Trash(_) => format!("{} moved to the {TRASH}", size(freed)),
                            _ => format!("{} freed", size(freed)),
                        };
                        window.push_notification(Notification::success(text), cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn forget(&mut self, gone: &[PathBuf], what: &CleanUp) {
        let Some(scan) = &mut self.scan else { return };
        for path in gone {
            if let Ok(rest) = path.strip_prefix(&scan.folder) {
                let names: Vec<_> = rest.iter().map(|part| part.to_string_lossy().into_owned()).collect();
                scan.node.remove(&names);
            }
            scan.largest.retain(|(file, _)| !file.starts_with(path));
        }
        scan.hogs.retain(|hog| hog.clean_up != *what);
        self.chosen.clear();
    }

    fn rows(&self) -> Vec<Row> {
        let Some(scan) = &self.scan else { return Vec::new() };
        match self.view {
            View::Folders => {
                let folder = self.place.iter().fold(scan.folder.clone(), |path, name| path.join(name));
                let children = scan.node.at(&self.place).map(|node| node.children.as_slice());
                let row = |node: &Node| Row {
                    path: folder.join(&node.name),
                    name: node.name.clone(),
                    detail: if node.is_dir { counted(node.files as usize, "file") } else { String::new() },
                    size: node.size,
                    opens: node.is_dir,
                };
                children.unwrap_or_default().iter().map(row).collect()
            }
            View::Files => {
                let row = |(path, size): &(PathBuf, u64)| Row {
                    name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    detail: path.parent().map(short_path).unwrap_or_default(),
                    path: path.clone(),
                    size: *size,
                    opens: false,
                };
                scan.largest.iter().map(row).collect()
            }
            View::Hogs => Vec::new(),
        }
    }

    fn render_row(
        &self,
        index: usize,
        row: Row,
        largest: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (path, shown) = (row.path.clone(), row.path.clone());
        let share = if largest == 0 { 0.0 } else { row.size as f32 / largest as f32 };
        let name = row.name.clone();
        h_flex()
            .id(("row", index))
            .h(px(46.))
            .w_full()
            .px_3()
            .gap_3()
            .rounded(cx.theme().radius)
            .hover(|this| this.bg(cx.theme().list_hover))
            .child(
                Checkbox::new(("choose", index))
                    .accessibility_label(format!("Select {name}"))
                    .checked(self.chosen.contains(&row.path))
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
                h_flex()
                    .id("open")
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(
                        lucide(if row.opens { "folder" } else { file_icon(&row.path) })
                            .small()
                            .text_color(theme::quiet(cx)),
                    )
                    .child(div().min_w_0().truncate().child(row.name))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(theme::quiet(cx))
                            .child(row.detail),
                    )
                    .when(row.opens, |this| {
                        pressable(this, format!("Open {name}"), cx).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let place = this.place.iter().cloned().chain([name.clone()]).collect();
                                this.go(place, cx);
                            },
                        ))
                    }),
            )
            .child(
                div()
                    .w(px(120.))
                    .h(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(theme::well(cx))
                    .child(div().h_full().w(relative(share.max(0.02))).rounded_full().bg(theme::quiet(cx))),
            )
            .child(div().w(px(76.)).flex_none().text_right().child(size(row.size)))
            .child(
                icon_button("show", "folder-search", "Show in folder")
                    .on_click(move |_, _, cx| cx.reveal_path(&shown)),
            )
    }

    fn render_crumbs(&self, scan: &Scan, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let names = [SharedString::from(short_path(&scan.folder))]
            .into_iter()
            .chain(self.place.iter().map(|name| name.clone().into()));
        let last = self.place.len();
        h_flex().flex_wrap().gap_1().children(names.enumerate().map(|(depth, name)| {
            h_flex()
                .gap_1()
                .when(depth > 0, |this| {
                    this.child(lucide("chevron-right").xsmall().text_color(theme::quiet(cx)))
                })
                .child(
                    Button::new(("crumb", depth))
                        .ghost()
                        .small()
                        .label(name)
                        .disabled(depth == last)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let place = this.place[..depth].to_vec();
                            this.go(place, cx);
                        })),
                )
        }))
    }

    fn render_hogs(&self, scan: &Scan, cx: &mut Context<Self>) -> AnyElement {
        if scan.hogs.is_empty() {
            let text = "Nothing here takes a lot of space without a reason.";
            return empty(lucide("circle-check"), "No space hogs", text, cx).into_any_element();
        }
        let rows = scan.hogs.iter().enumerate().map(|(index, hog)| {
            let (what, freed) = (hog.clean_up.clone(), hog.size);
            let place = match &hog.clean_up {
                CleanUp::Trash(paths) if paths.len() == 1 => Some(paths[0].clone()),
                CleanUp::Trash(paths) => paths.first().and_then(|path| path.parent()).map(PathBuf::from),
                _ => None,
            };
            h_flex()
                .px_4()
                .py_3()
                .gap_4()
                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(hog.name.clone()))
                        .child(div().text_sm().text_color(theme::quiet(cx)).child(hog.why)),
                )
                .child(div().flex_none().child(size(hog.size)))
                .children(place.map(|place| {
                    icon_button(("place", index), "folder-search", "Show in folder")
                        .on_click(move |_, _, cx| cx.reveal_path(&place))
                }))
                .child(
                    Button::new(("clean", index))
                        .outline()
                        .small()
                        .label(match hog.clean_up {
                            CleanUp::Trash(_) => format!("Move to {TRASH}"),
                            CleanUp::EmptyTrash => "Empty".into(),
                            CleanUp::Run(_) => "Clean".into(),
                        })
                        .disabled(self.work.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if what == CleanUp::EmptyTrash {
                                this.confirm_empty(freed, window, cx);
                            } else {
                                this.clean(what.clone(), freed, window, cx);
                            }
                        })),
                )
        });
        v_flex()
            .id("hogs")
            .size_full()
            .child(
                v_flex()
                    .rounded(cx.theme().radius_lg)
                    .bg(theme::surface(cx))
                    .border_1()
                    .border_color(theme::seam(cx))
                    .children(rows),
            )
            .overflow_y_scrollbar()
            .into_any_element()
    }

    /// Emptying the Trash is the one thing here that can't be undone.
    fn confirm_empty(&mut self, freed: u64, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            dialog
                .title(format!("Empty the {TRASH}?"))
                .description(format!("{} will be deleted for good.", size(freed)))
                .confirm()
                .ok_text(format!("Empty {TRASH}"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.clean(CleanUp::EmptyTrash, freed, window, cx)).ok();
                    true
                })
        });
    }

    fn render_scan(&self, scan: &Scan, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let views = [("folders", "Folders"), ("files", "Largest files"), ("hogs", "Space hogs")]
            .map(|(value, label)| (value.to_owned(), label.to_owned()));
        let view = match self.view {
            View::Folders => "folders",
            View::Files => "files",
            View::Hogs => "hogs",
        };
        let tabs = segmented("view", views, view, cx, move |value, _, cx| {
            let view = match value {
                "files" => View::Files,
                "hogs" => View::Hogs,
                _ => View::Folders,
            };
            this.update(cx, |this, cx| {
                this.view = view;
                this.chosen.clear();
                cx.notify();
            })
            .ok();
        });
        let body = if self.view == View::Hogs {
            self.render_hogs(scan, cx)
        } else {
            let this = cx.entity();
            let count = self.rows().len();
            let rows = uniform_list("rows", count, move |range, _, cx| {
                this.update(cx, |this, cx| {
                    let rows = this.rows();
                    let largest = rows.first().map_or(0, |row| row.size);
                    let shown = rows.into_iter().enumerate().skip(range.start).take(range.len());
                    shown.map(|(index, row)| this.render_row(index, row, largest, cx)).collect::<Vec<_>>()
                })
            });
            if count == 0 {
                empty(lucide("folder"), "No large files here", "Files under 1 MB aren’t listed.", cx)
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .relative()
                    .child(rows.size_full().track_scroll(&self.scroll))
                    .vertical_scrollbar(&self.scroll)
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(h_flex().justify_between().gap_4().child(div().w(px(360.)).child(tabs)).child(
                div().text_color(theme::quiet(cx)).child(format!(
                    "{} in {}",
                    size(scan.node.size),
                    counted(scan.node.files as usize, "file")
                )),
            ))
            .when(self.view == View::Folders, |this| this.child(self.render_crumbs(scan, cx)))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// How full the drive is.
    fn render_drive(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let folder = match self.fields.read(cx).get("folder") {
            "" => dirs::home_dir()?,
            folder => PathBuf::from(folder),
        };
        let (total, free) = storage::space(&folder).ok()?;
        let used = 1.0 - free as f32 / total.max(1) as f32;
        Some(
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().font_medium().child(format!("{} free", size(free))))
                        .child(div().text_color(theme::quiet(cx)).child(format!("of {}", size(total)))),
                )
                .child(div().h(px(10.)).w_full().rounded_full().overflow_hidden().bg(theme::well(cx)).child(
                    div().h_full().w(relative(used)).bg(if used > 0.9 {
                        theme::bad(cx)
                    } else {
                        theme::ink(cx)
                    }),
                )),
        )
    }
}

impl Screen for StoragePage {}

impl Render for StoragePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let work = match &self.scan {
            Some(scan) => self.render_scan(scan, cx),
            None => empty(
                icons::tool(self.tool),
                "Find out where the space went",
                "Scans your home folder, or another one you choose. Nothing is changed.",
                cx,
            )
            .into_any_element(),
        };
        let chosen = self.chosen.len();
        let button = match &self.work {
            Some(work) => work.render(),
            None => v_flex()
                .gap_2()
                .child({
                    let scan = Button::new("scan")
                        .w_full()
                        .icon(lucide("radar"))
                        .label(if self.scan.is_some() { "Scan again" } else { "Scan" });
                    let scan = if self.scan.is_some() { scan.outline() } else { scan.primary().large() };
                    scan.on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
                })
                .when(self.scan.is_some() && self.view != View::Hogs, |this| {
                    let freed = self.chosen_size();
                    let label = match chosen {
                        0 => format!("Move to {TRASH}"),
                        _ => format!("Move {} to {TRASH}", size(freed)),
                    };
                    this.child(
                        Button::new("trash")
                            .primary()
                            .large()
                            .w_full()
                            .icon(lucide("trash"))
                            .label(label)
                            .disabled(chosen == 0)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let paths = this.chosen.iter().cloned().collect();
                                this.clean(CleanUp::Trash(paths), freed, window, cx);
                            })),
                    )
                })
                .into_any_element(),
        };
        let settings = v_flex().gap_5().children(self.render_drive(cx)).child(self.fields.clone());
        let tray = tray(settings, Some(button), cx);
        page(self.tool, work, tray, cx)
    }
}
