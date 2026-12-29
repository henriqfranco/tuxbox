//! Preferences of the app itself.

use std::{collections::HashMap, path::Path};

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt, WindowExt, button::Button, h_flex,
    notification::Notification, scroll::ScrollableElement, switch::Switch, v_flex,
};
use tuxbox_core::{
    Category, Requirement, catalog,
    engine::{self, CUTOUT_MODEL, SPEECH_MODEL},
};

use crate::{
    agents::{self, Client},
    config::Appearance,
};

use super::{
    AppState, background,
    icons::lucide,
    jobs::{Work, blocking},
    theme,
    widgets::{copy, fail, segmented, short_path},
};

pub struct SettingsPage {
    /// Programs and models that are being installed.
    installing: HashMap<&'static str, Work>,
    is_choosing_tools: bool,
}

/// Everything that tools may need, and whether it is there.
fn requirements() -> impl Iterator<Item = (Requirement, bool)> {
    let engines = engine::ALL.iter().map(|engine| (Requirement::Engine(engine), engine.path().is_ok()));
    let models =
        [&SPEECH_MODEL, &CUTOUT_MODEL].map(|model| (Requirement::Model(model), model.path().is_ok()));
    engines.chain(models)
}

impl SettingsPage {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self { installing: HashMap::new(), is_choosing_tools: false }
    }

    fn pick_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                this.update(cx, |_, cx| {
                    AppState::configure(cx, |config| config.output = paths.into_iter().next());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn install(&mut self, requirement: Requirement, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tool) = catalog::all().next() else { return };
        let work = Work::start(
            tool,
            true,
            window,
            cx,
            move |monitor| requirement.install(monitor),
            move |this: &mut Self, result, window, cx| {
                this.installing.remove(requirement.name());
                match result {
                    Ok(()) => {
                        let text = format!("{} is ready", requirement.name());
                        window.push_notification(Notification::success(text), cx);
                    }
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            },
        );
        self.installing.insert(requirement.name(), work);
        cx.notify();
    }

    fn connect(&mut self, client: &'static Client, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let done = blocking(move || {
                let home = dirs::home_dir().unwrap_or_default();
                client.set_connected(&home, &std::env::current_exe()?, on)
            });
            let done = done.await;
            this.update_in(cx, |_, window, cx| {
                match done {
                    Ok(()) if on => {
                        let text = format!("Restart {} to use the tools there", client.name);
                        window.push_notification(Notification::success(text).title("Connected"), cx);
                    }
                    Ok(()) => window.push_notification(Notification::success("Disconnected"), cx),
                    Err(error) => fail(&error, window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_general(&self, cx: &mut Context<Self>) -> gpui::Div {
        let config = &AppState::global(cx).config;
        let folder = short_path(&config.output_folder());
        let appearance = match config.appearance {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        };
        let choices = [("system", "System"), ("light", "Light"), ("dark", "Dark")]
            .map(|(value, label)| (value.to_owned(), label.to_owned()));
        let pick = segmented("appearance", choices, appearance, cx, |value, window, cx| {
            let appearance = match value {
                "light" => Appearance::Light,
                "dark" => Appearance::Dark,
                _ => Appearance::System,
            };
            AppState::configure(cx, |config| config.appearance = appearance);
            theme::apply(appearance, window, cx);
        });
        let (stays, must_stay) = (config.keep_running, config.needs_background());
        let shortcuts = config.shortcuts;
        let rows = vec![
            row(
                "Save results in",
                "",
                Button::new("output")
                    .outline()
                    .icon(lucide("folder-open"))
                    .label(folder)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_output(window, cx))),
                cx,
            ),
            row("Appearance", "", div().w(px(240.)).child(pick), cx),
            row(
                "Shortcuts in every app",
                "Ctrl Alt Space searches the tools, Ctrl Alt V shows the clipboard history",
                Switch::new("shortcuts").checked(shortcuts).on_change(cx.listener(|_, on: &bool, _, cx| {
                    let on = *on;
                    AppState::configure(cx, |config| config.shortcuts = on);
                    background::update_shortcuts(cx);
                    cx.notify();
                })),
                cx,
            ),
            row(
                "Keep running when the window is closed",
                if must_stay { "The shortcuts and the clipboard need this" } else { "" },
                Switch::new("stay").checked(stays || must_stay).disabled(must_stay).on_change(cx.listener(
                    |_, on: &bool, _, cx| {
                        let on = *on;
                        AppState::configure(cx, |config| config.keep_running = on);
                        cx.notify();
                    },
                )),
                cx,
            ),
            row(
                "Start in the background when I log in",
                "",
                Switch::new("login").checked(background::starts_at_login()).on_change(cx.listener(
                    |_, on: &bool, window, cx| {
                        if let Err(error) = background::set_starts_at_login(*on) {
                            fail(&error, window, cx);
                        }
                        cx.notify();
                    },
                )),
                cx,
            ),
        ];
        group("General", "", rows, cx)
    }

    fn render_agents(&self, cx: &mut Context<Self>) -> gpui::Div {
        let home = dirs::home_dir().unwrap_or_default();
        let clients = agents::ALL.iter().filter(|client| client.is_installed(&home));
        let mut rows: Vec<_> = clients.map(|client| Self::render_client(client, &home, cx)).collect();
        rows.push(row(
            "Another app",
            "Paste these settings where it lists its MCP servers",
            Button::new("snippet").outline().icon(lucide("copy")).label("Copy settings").on_click(
                |_, window, cx| match agents::snippet() {
                    Ok(text) => copy(text, window, cx),
                    Err(error) => fail(&error, window, cx),
                },
            ),
            cx,
        ));
        let (used, all) = (
            AppState::global(cx).config.agent_tools().count(),
            catalog::all().filter(|tool| tool.scriptable).count(),
        );
        rows.push(row(
            "Tools they can use",
            format!("{used} of {all}"),
            Button::new("choose-tools")
                .outline()
                .label(if self.is_choosing_tools { "Done" } else { "Choose" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.is_choosing_tools = !this.is_choosing_tools;
                    cx.notify();
                })),
            cx,
        ));
        if self.is_choosing_tools {
            rows.extend(Category::ALL.into_iter().map(|category| Self::render_tools(category, cx)));
        }
        let note = "Lets AI apps on this computer run the tools for you, on files you tell them about.";
        group("AI apps", note, rows, cx)
    }

    fn render_client(client: &'static Client, home: &Path, cx: &mut Context<Self>) -> AnyElement {
        let is_connected = client.is_connected(home);
        row(
            client.name,
            "",
            Switch::new(client.name).checked(is_connected).on_change(
                cx.listener(move |this, on: &bool, window, cx| this.connect(client, *on, window, cx)),
            ),
            cx,
        )
    }

    fn render_tools(category: Category, cx: &mut Context<Self>) -> AnyElement {
        let tools = catalog::all().filter(|tool| tool.category == category && tool.scriptable).map(|tool| {
            let is_on = !AppState::global(cx).config.agents_off.contains(tool.id);
            h_flex().w(px(330.)).justify_between().child(tool.name).child(
                Switch::new(tool.id).small().checked(is_on).on_change(cx.listener(
                    move |_, on: &bool, _, cx| {
                        let on = *on;
                        AppState::configure(cx, |config| {
                            if on {
                                config.agents_off.remove(tool.id);
                            } else {
                                config.agents_off.insert(tool.id.to_owned());
                            }
                        });
                        cx.notify();
                    },
                )),
            )
        });
        let tools: Vec<_> = tools.collect();
        v_flex()
            .gap_2()
            .child(div().text_color(theme::quiet(cx)).child(category.name()))
            .child(h_flex().flex_wrap().justify_between().gap_y_2().children(tools))
            .into_any_element()
    }

    fn render_programs(&self, cx: &mut Context<Self>) -> gpui::Div {
        let rows = requirements().map(|(requirement, is_there)| {
            let name = requirement.name();
            let control = match self.installing.get(name) {
                Some(work) => {
                    let status = work.monitor.status();
                    let percent = status.fraction.map(|fraction| format!(" {:.0}%", fraction * 100.0));
                    Button::new(name)
                        .outline()
                        .loading(true)
                        .label(format!("{}{}", status.message, percent.unwrap_or_default()))
                        .into_any_element()
                }
                None if is_there => h_flex()
                    .gap_1p5()
                    .text_color(theme::good(cx))
                    .child(lucide("check").small())
                    .child("Ready")
                    .into_any_element(),
                None => Button::new(name)
                    .outline()
                    .label(match requirement {
                        Requirement::Engine(_) => "Install".to_owned(),
                        Requirement::Model(model) => format!("Download, {} MB", model.megabytes),
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.install(requirement, window, cx)))
                    .into_any_element(),
            };
            row(name, "", control, cx)
        });
        let rows: Vec<_> = rows.collect();
        let note = "Some tools build on other free programs. TuxBox works without them until you need one.";
        group("Programs", note, rows, cx)
    }
}

/// A titled group of settings with a line between them.
fn group(title: &'static str, note: &'static str, rows: Vec<AnyElement>, cx: &App) -> gpui::Div {
    v_flex()
        .gap_2()
        .child(div().text_lg().font_semibold().child(title))
        .when(!note.is_empty(), |this| this.child(div().text_color(theme::quiet(cx)).child(note)))
        .child(
            v_flex()
                .rounded(cx.theme().radius_lg)
                .bg(theme::surface(cx))
                .border_1()
                .border_color(theme::seam(cx))
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    div()
                        .px_4()
                        .py_3()
                        .when(index > 0, |this| this.border_t_1().border_color(theme::seam(cx)))
                        .child(row)
                })),
        )
}

fn row(
    name: impl Into<SharedString>,
    note: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let note = note.into();
    h_flex()
        .justify_between()
        .gap_6()
        .child(v_flex().min_w_0().child(name.into()).when(!note.is_empty(), |this| {
            this.child(div().text_sm().text_color(theme::quiet(cx)).child(note))
        }))
        .child(div().flex_none().child(control))
        .into_any_element()
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("settings")
            .size_full()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.))
                    .mx_auto()
                    .p_6()
                    .gap_7()
                    .child(self.render_general(cx))
                    .child(self.render_agents(cx))
                    .child(self.render_programs(cx)),
            )
            .overflow_y_scrollbar()
    }
}
