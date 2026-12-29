//! The settings of a tool: one control for each of its fields.

use std::{collections::BTreeMap, path::PathBuf};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, Hsla, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, Styled, Subscription, Window, div, px, rgba,
};
use gpui_component::{
    IndexPath,
    button::Button,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use tuxbox_core::{Control, Field, Settings, Tool, tool::parse_color};

use super::{
    icons::lucide,
    jobs::blocking,
    widgets::{file_name, labelled, segmented},
};

/// Up to this many choices are shown side by side, if their names are short.
const SIDE_BY_SIDE: usize = 4;
/// Sliders with more steps than this would be impossible to set.
const SLIDER_STEPS: f64 = 200.0;

#[derive(Clone)]
pub struct Choice {
    value: SharedString,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.value
    }
}

pub type Choices = SelectState<SearchableVec<Choice>>;

/// A menu for more choices than fit side by side.
pub fn select<T: 'static>(
    choices: Vec<(String, String)>,
    selected: &str,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Entity<Choices> {
    let index = choices.iter().position(|(value, _)| value == selected).unwrap_or(0);
    let searchable = choices.len() > 12;
    let choices: Vec<_> = choices
        .into_iter()
        .map(|(value, label)| Choice { value: value.into(), label: label.into() })
        .collect();
    let index = (!choices.is_empty()).then(|| IndexPath::new(index));
    cx.new(|cx| SelectState::new(SearchableVec::new(choices), index, window, cx).searchable(searchable))
}

/// The part of a control that has to outlive a frame.
enum State {
    /// Everything there is to know is in the value.
    None,
    Select(Entity<Choices>),
    /// The choices are still being looked up.
    Loading,
    Slider(Entity<SliderState>),
    Input(Entity<InputState>),
    Textarea(Entity<TextareaState>),
    Color(Entity<ColorPickerState>),
}

pub struct Fields {
    tool: &'static Tool,
    values: BTreeMap<&'static str, String>,
    states: Vec<State>,
    /// Fields that a dedicated screen handles by itself.
    hidden: &'static [&'static str],
    in_a_row: bool,
    _subscriptions: Vec<Subscription>,
}

/// A value changed.
pub struct Changed;

impl EventEmitter<Changed> for Fields {}

pub fn hsla(color: [u8; 4]) -> Hsla {
    rgba(u32::from_be_bytes(color)).into()
}

impl Fields {
    pub fn new(tool: &'static Tool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            tool,
            values: tool.fields.iter().map(|field| (field.key, field.default())).collect(),
            states: Vec::new(),
            hidden: &[],
            in_a_row: false,
            _subscriptions: Vec::new(),
        };
        for (index, field) in tool.fields.iter().enumerate() {
            let state = this.state(index, field, window, cx);
            this.states.push(state);
        }
        this
    }

    pub fn hiding(mut self, fields: &'static [&'static str]) -> Self {
        self.hidden = fields;
        self
    }

    /// Side by side, for a toolbar.
    pub fn in_a_row(mut self) -> Self {
        self.in_a_row = true;
        self
    }

    /// The checked values, ready for a job.
    pub fn settings(&self) -> anyhow::Result<Settings> {
        self.tool.settings(self.values.iter().map(|(key, value)| (*key, value.clone())))
    }

    pub fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    /// Sets a value from outside, for fields that are edited in the work area.
    pub fn set(&mut self, key: &'static str, value: String, cx: &mut Context<Self>) {
        if self.get(key) != value {
            self.values.insert(key, value);
            cx.emit(Changed);
            cx.notify();
        }
    }

    pub fn is_visible(&self, field: &Field) -> bool {
        !self.hidden.contains(&field.key)
            && field.when.is_none_or(|(key, values)| values.contains(&self.get(key)))
    }

    fn state(
        &mut self,
        index: usize,
        field: &'static Field,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> State {
        let key = field.key;
        match field.control {
            Control::Choice(choices) if !fits(choices) => {
                let choices =
                    choices.iter().map(|(value, label)| (value.to_string(), label.to_string())).collect();
                State::Select(self.select(key, choices, window, cx))
            }
            Control::Dynamic(load) => {
                cx.spawn_in(window, async move |this, cx| {
                    let choices = blocking(move || Ok(load())).await.unwrap_or_default();
                    this.update_in(cx, |this, window, cx| {
                        let first = choices.first().map(|(value, _)| value.clone()).unwrap_or_default();
                        this.states[index] = State::Select(this.select(key, choices, window, cx));
                        this.set(key, first, cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                State::Loading
            }
            Control::Number { min, max, step, default, .. } if (max - min) / step <= SLIDER_STEPS => {
                let slider = cx.new(|_| {
                    let slider = SliderState::new().min(min as f32).max(max as f32).step(step as f32);
                    slider.default_value(default as f32)
                });
                self._subscriptions.push(cx.subscribe(&slider, move |this, _, event: &SliderEvent, cx| {
                    if let SliderEvent::Change(value) = event {
                        // Undo the rounding errors of adding up steps.
                        let value =
                            ((f64::from(value.start()) / step).round() * step * 1000.0).round() / 1000.0;
                        this.set(key, value.to_string(), cx);
                    }
                }));
                State::Slider(slider)
            }
            Control::Number { default, .. } => {
                State::Input(self.input(key, "", &default.to_string(), false, window, cx))
            }
            Control::Text { placeholder, default } => {
                State::Input(self.input(key, placeholder, default, false, window, cx))
            }
            Control::Secret => State::Input(self.input(key, "", "", true, window, cx)),
            Control::LongText { placeholder } => {
                let area = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder));
                self._subscriptions.push(cx.subscribe(&area, move |this, area, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.set(key, area.read(cx).value().into(), cx);
                    }
                }));
                State::Textarea(area)
            }
            Control::Color(default) => {
                let color = hsla(parse_color(default).unwrap_or_default());
                let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
                self._subscriptions.push(cx.subscribe(
                    &picker,
                    move |this, _, event: &ColorPickerEvent, cx| {
                        if let ColorPickerEvent::Change(Some(color)) = event {
                            let [r, g, b, a] = u32::from(gpui::Rgba::from(*color)).to_be_bytes();
                            let alpha = if a == 255 { String::new() } else { format!("{a:02x}") };
                            this.set(key, format!("#{r:02x}{g:02x}{b:02x}{alpha}"), cx);
                        }
                    },
                ));
                State::Color(picker)
            }
            _ => State::None,
        }
    }

    fn select(
        &mut self,
        key: &'static str,
        choices: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Choices> {
        let state = select(choices, self.get(key), window, cx);
        self._subscriptions.push(cx.subscribe(&state, move |this, _, event: &SelectEvent<_>, cx| {
            let SelectEvent::Confirm(value) = event;
            this.set(key, value.clone().unwrap_or_default().into(), cx);
        }));
        state
    }

    fn input(
        &mut self,
        key: &'static str,
        placeholder: &'static str,
        value: &str,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value.to_owned())
                .masked(masked)
        });
        self._subscriptions.push(cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.set(key, input.read(cx).unmask_value().into(), cx);
            }
        }));
        input
    }

    fn pick_path(&mut self, key: &'static str, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let options =
            PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.first()
            {
                this.update(cx, |this, cx| this.set(key, path.display().to_string(), cx)).ok();
            }
        })
        .detach();
    }

    fn render_field(
        &self,
        index: usize,
        field: &'static Field,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let key = field.key;
        let value = self.get(key);
        let below = |control: AnyElement, cx: &App| Some(labelled(field.label, None, control, cx));
        match (&field.control, &self.states[index]) {
            (Control::Toggle(_), _) => Some(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(field.label))
                    .child(
                        Switch::new(key).accessibility_label(field.label).checked(value == "true").on_change(
                            cx.listener(move |this, on: &bool, _, cx| this.set(key, on.to_string(), cx)),
                        ),
                    )
                    .into_any_element(),
            ),
            (Control::Choice(choices), State::None) => {
                let this = cx.entity().downgrade();
                let choices = choices.iter().map(|(value, label)| (value.to_string(), label.to_string()));
                let control = segmented(key, choices, value, cx, move |value, _, cx| {
                    let value = value.to_owned();
                    this.update(cx, |this, cx| this.set(key, value, cx)).ok();
                });
                below(control.into_any_element(), cx)
            }
            (_, State::Select(state)) => {
                below(Select::new(state).accessibility_label(field.label).into_any_element(), cx)
            }
            (_, State::Loading) => below(h_flex().h_8().child("Looking…").into_any_element(), cx),
            (Control::Number { unit, .. }, State::Slider(state)) => {
                let shown = format!("{value} {unit}").replace(" %", "%").replace(" ×", "×");
                let slider = Slider::new(state).accessibility_label(field.label);
                Some(labelled(field.label, Some(shown.trim_end().to_owned().into()), slider, cx))
            }
            (Control::Secret, State::Input(state)) => {
                below(Input::new(state).mask_toggle().into_any_element(), cx)
            }
            (Control::Number { unit, .. }, State::Input(state)) => {
                below(Input::new(state).suffix(*unit).into_any_element(), cx)
            }
            (_, State::Input(state)) => below(Input::new(state).into_any_element(), cx),
            (_, State::Textarea(state)) => below(Textarea::new(state).h(px(140.)).into_any_element(), cx),
            (_, State::Color(state)) => Some(
                h_flex()
                    .justify_between()
                    .child(field.label)
                    .child(ColorPicker::new(state).accessibility_label(field.label))
                    .into_any_element(),
            ),
            (Control::File(_) | Control::Folder, _) => {
                let is_folder = matches!(field.control, Control::Folder);
                let label = match (value.is_empty(), is_folder) {
                    (false, _) => file_name(&PathBuf::from(value)),
                    (true, true) => "Choose a folder".into(),
                    (true, false) => "Choose a file".into(),
                };
                let button = Button::new(key)
                    .outline()
                    .w_full()
                    .icon(lucide(if is_folder { "folder-open" } else { "file-plus" }))
                    .label(label)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.pick_path(key, is_folder, window, cx)),
                    );
                below(button.into_any_element(), cx)
            }
            // These are edited in the work area.
            _ => None,
        }
    }
}

/// Whether choices are few and short enough for a segmented control.
fn fits(choices: tuxbox_core::tool::Choices) -> bool {
    let letters: usize = choices.iter().map(|(_, label)| label.chars().count() + 3).sum();
    choices.len() <= SIDE_BY_SIDE && letters <= 40
}

impl Render for Fields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fields: Vec<_> = self
            .tool
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| self.is_visible(field))
            .filter_map(|(index, field)| self.render_field(index, field, cx))
            .collect();
        if self.in_a_row { h_flex().gap_5() } else { v_flex().gap_4() }.children(fields)
    }
}
