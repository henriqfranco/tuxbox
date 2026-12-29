//! System settings that change as soon as they are touched.

use std::collections::HashMap;

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled,
    Subscription, Task, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, StyledExt, h_flex,
    scroll::ScrollableElement,
    select::{Select, SelectEvent},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use tuxbox_core::{Board, Item, ItemControl, Tool};

use super::{
    fields::{Choices, select},
    icons::lucide,
    jobs::blocking,
    screen::Screen,
    theme,
    widgets::{empty, fail, quiet_button},
};

enum State {
    Switch,
    Slider(Entity<SliderState>),
    Choice(Entity<Choices>),
}

pub struct BoardPage {
    tool: &'static Tool,
    board: &'static Board,
    items: Option<Vec<(Item, State)>>,
    /// The values from when the page was opened, for undoing.
    before: HashMap<String, String>,
    error: Option<String>,
    _load: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl BoardPage {
    pub fn new(
        tool: &'static Tool,
        board: &'static Board,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            tool,
            board,
            items: None,
            before: HashMap::new(),
            error: None,
            _load: Task::ready(()),
            _subscriptions: Vec::new(),
        };
        this.load(window, cx);
        this
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let load = self.board.load;
        self._load = cx.spawn_in(window, async move |this, cx| {
            let items = blocking(load).await;
            this.update_in(cx, |this, window, cx| {
                match items {
                    Ok(items) => this.show(items, window, cx),
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn show(&mut self, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self._subscriptions.clear();
        for item in &items {
            // Only what was there first counts as “before”.
            self.before.entry(item.id.clone()).or_insert_with(|| item.control.value());
        }
        let items = items.into_iter().map(|item| {
            let id = item.id.clone();
            let state = match &item.control {
                ItemControl::Switch(_) => State::Switch,
                ItemControl::Slider { min, max, step, value, .. } => {
                    let (min, max, step, value) = (*min as f32, *max as f32, *step as f32, *value as f32);
                    let slider =
                        cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
                    self._subscriptions.push(cx.subscribe_in(
                        &slider,
                        window,
                        move |this, _, event, window, cx| {
                            match event {
                                SliderEvent::Change(value) => {
                                    this.show_slider(&id, f64::from(value.start()), cx)
                                }
                                // Monitors take a moment for each change, so they only get the last one.
                                SliderEvent::Release(value) => {
                                    this.set(&id, value.start().to_string(), window, cx);
                                }
                            }
                        },
                    ));
                    State::Slider(slider)
                }
                ItemControl::Choice { choices, value } => {
                    let choices =
                        choices.iter().map(|(value, label)| (value.to_string(), label.to_string())).collect();
                    let menu = select(choices, value, window, cx);
                    self._subscriptions.push(cx.subscribe_in(
                        &menu,
                        window,
                        move |this, _, event: &SelectEvent<_>, window, cx| {
                            let SelectEvent::Confirm(value) = event;
                            if let Some(value) = value {
                                this.set(&id, value.to_string(), window, cx);
                            }
                        },
                    ));
                    State::Choice(menu)
                }
            };
            (item, state)
        });
        let items = items.collect();
        self.items = Some(items);
    }

    fn show_slider(&mut self, id: &str, new: f64, cx: &mut Context<Self>) {
        let items = self.items.iter_mut().flatten();
        if let Some((Item { control: ItemControl::Slider { value, .. }, .. }, _)) =
            items.into_iter().find(|(item, _)| item.id == id)
        {
            *value = new;
            cx.notify();
        }
    }

    fn set(&mut self, id: &str, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(vec![(id.to_owned(), value)], window, cx);
    }

    /// Changes settings and shows what the system made of it.
    fn apply(&mut self, changes: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        let (set, load) = (self.board.set, self.board.load);
        self._load = cx.spawn_in(window, async move |this, cx| {
            let result = blocking(move || changes.iter().try_for_each(|(id, value)| set(id, value))).await;
            let items = blocking(load).await;
            this.update_in(cx, |this, window, cx| {
                if let Err(error) = result {
                    fail(&error, window, cx);
                }
                if let Ok(items) = items {
                    this.show(items, window, cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn changes(&self) -> Vec<(String, String)> {
        let changed = self.items.iter().flatten().filter_map(|(item, _)| {
            let before = self.before.get(&item.id)?;
            (*before != item.control.value()).then(|| (item.id.clone(), before.clone()))
        });
        changed.collect()
    }

    fn render_item(&self, item: &Item, state: &State, cx: &mut Context<Self>) -> AnyElement {
        let id = item.id.clone();
        let control = match (&item.control, state) {
            (ItemControl::Switch(on), _) => Switch::new(gpui::SharedString::from(id.clone()))
                .accessibility_label(item.name.clone())
                .checked(*on)
                .on_change(cx.listener(move |this, on: &bool, window, cx| {
                    this.set(&id, on.to_string(), window, cx);
                }))
                .into_any_element(),
            (ItemControl::Slider { unit, value, .. }, State::Slider(slider)) => h_flex()
                .w(px(260.))
                .gap_3()
                .child(div().flex_1().child(Slider::new(slider).accessibility_label(item.name.clone())))
                .child(
                    div()
                        .w(px(56.))
                        .text_right()
                        .text_color(theme::quiet(cx))
                        .child(format!("{}{unit}", (value * 100.0).round() / 100.0)),
                )
                .into_any_element(),
            (_, State::Choice(menu)) => div()
                .w(px(220.))
                .child(Select::new(menu).accessibility_label(item.name.clone()))
                .into_any_element(),
            _ => div().into_any_element(),
        };
        h_flex()
            .justify_between()
            .gap_6()
            .px_4()
            .py_3()
            .child(
                v_flex().flex_1().min_w_0().child(div().font_medium().child(item.name.clone())).when(
                    !item.detail.is_empty(),
                    |this| {
                        this.child(div().text_sm().text_color(theme::quiet(cx)).child(item.detail.clone()))
                    },
                ),
            )
            .child(div().flex_none().child(control))
            .into_any_element()
    }
}

impl Screen for BoardPage {}

impl Render for BoardPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = &self.error {
            let retry = quiet_button("retry", "refresh-cw", "Try again")
                .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
            return empty(lucide("circle-alert"), "Couldn’t read these settings", error.clone(), cx)
                .child(retry)
                .into_any_element();
        }
        let Some(items) = &self.items else {
            return empty(lucide("loader"), "Looking…", "", cx).into_any_element();
        };
        if items.is_empty() {
            return empty(lucide("circle-check"), "Nothing to show here", self.tool.summary, cx)
                .into_any_element();
        }
        let mut groups: Vec<(String, Vec<AnyElement>)> = Vec::new();
        for (item, state) in items {
            let element = self.render_item(item, state, cx);
            match groups.iter_mut().find(|(group, _)| *group == item.group) {
                Some((_, elements)) => elements.push(element),
                None => groups.push((item.group.clone(), vec![element])),
            }
        }
        let groups = groups.into_iter().map(|(name, elements)| {
            v_flex()
                .gap_2()
                .when(!name.is_empty(), |this| this.child(div().font_semibold().child(name)))
                .child(
                    v_flex()
                        .rounded(cx.theme().radius_lg)
                        .bg(theme::surface(cx))
                        .border_1()
                        .border_color(theme::seam(cx))
                        .children(elements.into_iter().enumerate().map(|(index, element)| {
                            div()
                                .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                                .child(element)
                        })),
                )
        });
        let changes = self.changes();
        div()
            .size_full()
            .child(
                v_flex()
                    .id("board")
                    .size_full()
                    .p_5()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(760.))
                            .mx_auto()
                            .gap_6()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .gap_4()
                                    .child(div().flex_1().text_color(theme::quiet(cx)).child(self.board.note))
                                    .child(
                                        quiet_button("undo", "undo-2", "Undo changes")
                                            .disabled(changes.is_empty())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply(this.changes(), window, cx);
                                            })),
                                    ),
                            )
                            .children(groups),
                    )
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }
}
