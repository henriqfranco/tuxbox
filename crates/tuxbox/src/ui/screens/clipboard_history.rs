//! What was copied, to find and use again.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::SystemTime};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, RenderImage, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, UniformListScrollHandle, Window, div, img, prelude::FluentBuilder, px,
    uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, WindowExt,
    button::{Button, ButtonVariant},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    scroll::ScrollableElement,
    switch::Switch,
    v_flex,
};
use tuxbox_core::{
    Tool,
    tools::{
        clipboard::{Clip, Kind},
        counted,
    },
};

use crate::ui::{
    AppState,
    clips::{self, Clips},
    fields::hsla,
    icons::{self, lucide},
    jobs::blocking,
    picture,
    screen::Screen,
    theme,
    tool_page::{page, tray},
    widgets::{ago, empty, fail, icon_button, labelled, segmented},
};

const ROW: f32 = 52.0;

pub struct ClipboardPage {
    tool: &'static Tool,
    search: Entity<InputState>,
    filter: &'static str,
    shown: Vec<Clip>,
    selected: usize,
    thumbnails: HashMap<String, Option<Arc<RenderImage>>>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

const FILTERS: [(&str, &str); 6] = [
    ("all", "All"),
    ("text", "Text"),
    ("links", "Links"),
    ("images", "Pictures"),
    ("files", "Files"),
    ("pinned", "Pinned"),
];

impl ClipboardPage {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find what you copied"));
        search.update(cx, |search, cx| search.focus(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.selected = 0;
                    this.refresh(cx);
                }
                InputEvent::PressEnter { .. } => this.copy(this.selected, window, cx),
                _ => {}
            }),
            cx.observe(&Clips::global(cx), |this, _, cx| this.refresh(cx)),
        ];
        cx.on_release(|this, cx| {
            this.thumbnails.values().flatten().for_each(|image| cx.drop_image(image.clone(), None));
        })
        .detach();
        let mut this = Self {
            tool,
            search,
            filter: "all",
            shown: Vec::new(),
            selected: 0,
            thumbnails: HashMap::new(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let kind = match self.filter {
            "text" => Some(Kind::Text),
            "links" => Some(Kind::Link),
            "images" => Some(Kind::Image),
            "files" => Some(Kind::Files),
            _ => None,
        };
        let words = self.search.read(cx).value().to_string();
        self.shown = Clips::global(cx).read(cx).history.search(&words, kind);
        if self.filter == "pinned" {
            self.shown.retain(|clip| clip.pinned);
        }
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
        cx.notify();
    }

    fn copy(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clip) = self.shown.get(index) else { return };
        match clips::copy(clip, cx) {
            Ok(()) => window.push_notification(Notification::success("Copied. Paste it anywhere"), cx),
            Err(error) => fail(&error, window, cx),
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Clips), cx: &mut Context<Self>) {
        Clips::global(cx).update(cx, |clips, cx| {
            change(clips);
            clips.save(cx);
        });
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.shown.len().saturating_sub(1);
        match event.keystroke.key.as_str() {
            "down" => self.selected = (self.selected + 1).min(last),
            "up" => self.selected = self.selected.saturating_sub(1),
            key if event.keystroke.modifiers.control => match key.parse::<usize>() {
                Ok(number @ 1..=9) => self.copy(number - 1, window, cx),
                _ => return,
            },
            _ => return,
        }
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The small picture of a clip, which is loaded when it is first shown.
    fn thumbnail(&mut self, file: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.thumbnails.get(file) {
            return image.clone();
        }
        self.thumbnails.insert(file.to_owned(), None);
        let (name, path) = (file.to_owned(), PathBuf::from(file));
        cx.spawn(async move |this, cx| {
            let picture = blocking(move || picture::load(&path, 160)).await?;
            this.update(cx, |this, cx| {
                this.thumbnails.insert(name, Some(picture.image));
                cx.notify();
            })
        })
        .detach();
        None
    }

    fn render_clip(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let clip = self.shown[index].clone();
        let is_selected = index == self.selected;
        let time = SystemTime::try_from(clip.time).unwrap_or(SystemTime::UNIX_EPOCH);
        let sign = match clip.kind {
            Kind::Image => match self.thumbnail(&clip.content, cx) {
                Some(image) => img(image).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                None => lucide("image").into_any_element(),
            },
            Kind::Color => {
                let color = tuxbox_core::tools::color::parse(&clip.content).unwrap_or_default();
                div().size(px(20.)).rounded(px(5.)).bg(hsla(color)).into_any_element()
            }
            Kind::Link => lucide("link").into_any_element(),
            Kind::Files => lucide("file").into_any_element(),
            Kind::Text => lucide("text-align-start").into_any_element(),
        };
        let text: SharedString = match clip.kind {
            Kind::Image => "Picture".into(),
            _ => clip
                .content
                .chars()
                .take(300)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
        };
        let (pin, remove) = (clip.content.clone(), clip.content.clone());
        h_flex()
            .id(index)
            .group("clip")
            .h(px(ROW))
            .w_full()
            .px_3()
            .gap_3()
            .rounded(cx.theme().radius)
            .cursor_pointer()
            .when(is_selected, |this| this.bg(cx.theme().list_active))
            .when(!is_selected, |this| this.hover(|this| this.bg(cx.theme().list_hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = index;
                this.copy(index, window, cx);
            }))
            .child(
                h_flex()
                    .w(px(48.))
                    .h(px(36.))
                    .flex_none()
                    .justify_center()
                    .text_color(theme::quiet(cx))
                    .child(sign),
            )
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(div().flex_none().text_sm().text_color(theme::quiet(cx)).child(ago(time)))
            .child(
                h_flex()
                    .flex_none()
                    .child(
                        icon_button(
                            "pin",
                            if clip.pinned { "pin-off" } else { "pin" },
                            if clip.pinned { "Unpin" } else { "Keep" },
                        )
                        .when(!clip.pinned, |this| {
                            this.invisible().group_hover("clip", |this| this.visible())
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.change(
                                |clips| {
                                    let clips = clips.history.clips.iter_mut();
                                    clips
                                        .filter(|clip| clip.content == pin)
                                        .for_each(|clip| clip.pinned = !clip.pinned);
                                },
                                cx,
                            );
                        })),
                    )
                    .child(
                        icon_button("remove", "x", "Remove")
                            .invisible()
                            .group_hover("clip", |this| this.visible())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.change(|clips| clips.history.remove(&remove), cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let config = &AppState::global(cx).config;
        let (is_on, clean) = (config.clipboard_history, config.clean_copied_links);
        let (days, most) = (config.clipboard_days.to_string(), config.clipboard_most.to_string());
        let days_choices = [("1", "1 day"), ("7", "1 week"), ("30", "1 month"), ("365", "1 year")];
        let most_choices = [("50", "50"), ("200", "200"), ("1000", "1000")];
        let owned = |choices: &[(&str, &str)]| -> Vec<(String, String)> {
            choices.iter().map(|(value, label)| (value.to_string(), label.to_string())).collect()
        };
        let limit = |change: fn(&mut crate::config::Config, i64)| {
            move |value: &str, _: &mut Window, cx: &mut App| {
                let value = value.parse().unwrap_or(30);
                AppState::configure(cx, |config| change(config, value));
                Clips::global(cx).update(cx, Clips::prune);
            }
        };
        v_flex()
            .gap_5()
            .child(
                h_flex().justify_between().child("Keep what I copy").child(
                    Switch::new("history").checked(is_on).on_change(cx.listener(|_, on: &bool, _, cx| {
                        let on = *on;
                        AppState::configure(cx, |config| config.clipboard_history = on);
                        Clips::global(cx).update(cx, Clips::start);
                        cx.notify();
                    })),
                ),
            )
            .child(
                h_flex().justify_between().child("Remove tracking from copied links").child(
                    Switch::new("clean").checked(clean).on_change(cx.listener(|_, on: &bool, _, cx| {
                        let on = *on;
                        AppState::configure(cx, |config| config.clean_copied_links = on);
                        Clips::global(cx).update(cx, Clips::start);
                        cx.notify();
                    })),
                ),
            )
            .child(labelled(
                "Forget after",
                None,
                segmented("days", owned(&days_choices), &days, cx, limit(|config, days| config.clipboard_days = days)),
                cx,
            ))
            .child(labelled(
                "Keep at most",
                None,
                segmented("most", owned(&most_choices), &most, cx, limit(|config, most| {
                    config.clipboard_most = most.max(1) as usize;
                })),
                cx,
            ))
            .child(
                div().text_sm().text_color(theme::quiet(cx)).child(
                    "Everything stays on this computer. What password managers copy is never kept. While this is on, TuxBox keeps working in the background when you close it.",
                ),
            )
    }
}

impl Screen for ClipboardPage {
    fn take_files(&mut self, _: Vec<PathBuf>, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for ClipboardPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_on = AppState::global(cx).config.clipboard_history;
        let total = Clips::global(cx).read(cx).history.clips.iter().filter(|clip| !clip.pinned).count();
        let this = cx.entity().downgrade();
        let filters = FILTERS.map(|(value, label)| (value.to_owned(), label.to_owned()));
        let filters = segmented("filter", filters, self.filter, cx, move |value, _, cx| {
            let filter = FILTERS.iter().find(|(id, _)| *id == value).map_or("all", |(id, _)| id);
            this.update(cx, |this, cx| {
                this.filter = filter;
                this.refresh(cx);
            })
            .ok();
        });
        let list = if self.shown.is_empty() {
            let (title, detail) = match (is_on, total) {
                (false, 0) => ("The history is off", "Turn it on to find what you copied before."),
                (_, 0) => ("Nothing copied yet", "Copy something in any app and it appears here."),
                _ => ("Nothing found", "Try another word or another kind."),
            };
            empty(icons::tool(self.tool), title, detail, cx).into_any_element()
        } else {
            div()
                .size_full()
                .child(
                    uniform_list(
                        "clips",
                        self.shown.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|index| this.render_clip(index, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        let work = v_flex()
            .id("history")
            .size_full()
            .gap_3()
            .capture_key_down(cx.listener(Self::key))
            .child(Input::new(&self.search).prefix(lucide("search").text_color(theme::quiet(cx))))
            .child(filters)
            .child(div().flex_1().min_h_0().child(list));
        let clear = Button::new("clear")
            .outline()
            .w_full()
            .icon(lucide("trash"))
            .label(if total == 0 { "Clear".to_owned() } else { format!("Clear {}", counted(total, "item")) })
            .disabled(total == 0)
            .on_click(cx.listener(|_, _, window, cx| {
                window.open_alert_dialog(cx, |dialog, _, _| {
                    dialog
                        .title("Clear the history?")
                        .description("Everything that isn’t pinned is removed for good.")
                        .confirm()
                        .ok_text("Clear")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Keep it")
                        .on_ok(|_, _, cx| {
                            Clips::global(cx).update(cx, |clips, cx| {
                                clips.history.clear();
                                clips.save(cx);
                            });
                            true
                        })
                });
            }));
        let tray = tray(self.render_settings(cx), Some(clear), cx);
        page(self.tool, work, tray, cx)
    }
}
