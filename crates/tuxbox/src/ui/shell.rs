//! The main window: the title bar, the page below it, and the search on top.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use gpui::{
    AnyView, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div, img,
    prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt, TitleBar, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    popover::Popover,
    progress::Progress,
    scroll::ScrollableElement,
    v_flex,
};
use tuxbox_core::{Tool, catalog};

use super::{
    AppState, GoHome, Next, Open, OpenTool, Previous, Quit, Search, ShowSettings, Start,
    home::Home,
    icons::{self, lucide},
    jobs::Jobs,
    screen::{AnyScreen, fitting},
    screens,
    search::search,
    settings::SettingsPage,
    theme,
    widgets::icon_button,
};

#[derive(Clone, Copy)]
enum Page {
    Home,
    Tool(&'static Tool),
    Settings,
}

struct Finder {
    input: Entity<InputState>,
    found: Vec<&'static Tool>,
    selected: usize,
    _subscription: Subscription,
}

pub struct Shell {
    page: Page,
    home: Entity<Home>,
    /// Opened tools keep their state until the window closes.
    tools: HashMap<&'static str, AnyScreen>,
    settings: Option<Entity<SettingsPage>>,
    finder: Option<Finder>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shell {
    pub fn new(open: Open, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|_| Home::new());
        let subscriptions = vec![
            cx.observe(&Jobs::global(cx), |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply(AppState::global(cx).config.appearance, window, cx);
            }),
            // Without this, the shortcuts end with whatever had the focus last.
            cx.on_focus_lost(window, |this, window, cx| this.focus.focus(window, cx)),
        ];
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true)
        });
        let this = Self {
            page: Page::Home,
            home,
            tools: HashMap::new(),
            settings: None,
            finder: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.focus.focus(window, cx);
        // Messages about these files need the finished window.
        cx.defer_in(window, |this, window, cx| {
            this.open(open, window, cx);
            if AppState::global(cx).config.check_for_updates {
                this.settings(window, cx).update(cx, |settings, cx| settings.check(true, window, cx));
            }
        });
        this
    }

    pub fn open(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        if open.search {
            return self.open_finder(window, cx);
        }
        match open.tool.as_deref().and_then(catalog::find) {
            Some(tool) => self.open_tool(tool, open.files, window, cx),
            None if !open.files.is_empty() => {
                self.home.update(cx, |home, cx| {
                    home.in_hand = open.files;
                    cx.notify();
                });
                self.go_home(cx);
            }
            None => {}
        }
    }

    fn open_tool(
        &mut self,
        tool: &'static Tool,
        files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let screen = match self.tools.get(tool.id) {
            Some(screen) => screen.clone(),
            None => {
                let screen = screens::open(tool, window, cx);
                self.tools.insert(tool.id, screen.clone());
                screen
            }
        };
        let files = fitting(&tool.input, files, window, cx);
        if !files.is_empty() {
            (screen.take_files)(files, window, cx);
        }
        AppState::configure(cx, |config| {
            config.recent.retain(|id| id != tool.id);
            config.recent.insert(0, tool.id.to_owned());
            config.recent.truncate(8);
        });
        self.show(Page::Tool(tool), cx);
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.finder = None;
        AppState::global_mut(cx).shown = match page {
            Page::Tool(tool) => Some(tool.id),
            _ => None,
        };
        cx.notify();
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        self.show(Page::Home, cx);
    }

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<SettingsPage> {
        self.settings.get_or_insert_with(|| cx.new(|cx| SettingsPage::new(window, cx))).clone()
    }

    fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings(window, cx);
        self.show(Page::Settings, cx);
    }

    /// Asks first if closing would stop something.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = Jobs::global(cx).read(cx).running.clone();
        let Some(job) = running.first() else {
            let config = &AppState::global(cx).config;
            if !(config.keep_running || config.needs_background()) {
                cx.quit();
            }
            return true;
        };
        let text = match running.len() {
            1 => format!("{} is still working. Closing TuxBox stops it.", job.tool.name),
            count => format!("{count} tools are still working. Closing TuxBox stops them."),
        };
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let running = running.clone();
            dialog
                .title("Stop and close?")
                .description(text.clone())
                .confirm()
                .ok_text("Stop and close")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep working")
                .on_ok(move |_, _, cx| {
                    running.iter().for_each(|job| job.monitor.cancel());
                    // Jobs may have to save a recording or put a setting back.
                    cx.spawn(async move |cx| {
                        for _ in 0..100 {
                            cx.background_executor().timer(Duration::from_millis(100)).await;
                            if cx.update(|cx| Jobs::global(cx).read(cx).running.is_empty()) {
                                break;
                            }
                        }
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                    true
                })
        });
        false
    }

    fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("What do you want to do?"));
        input.update(cx, |input, cx| input.focus(window, cx));
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let found = search(&input.read(cx).value());
                    if let Some(finder) = &mut this.finder {
                        finder.found = found;
                        finder.selected = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.pick_found(window, cx),
                _ => {}
            });
        self.finder = Some(Finder { input, found: search(""), selected: 0, _subscription: subscription });
        cx.notify();
    }

    fn pick_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tool) = self.finder.as_ref().and_then(|finder| finder.found.get(finder.selected).copied())
        {
            self.open_tool(tool, Vec::new(), window, cx);
        }
    }

    fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finder = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = match self.page {
            Page::Home => None,
            Page::Tool(tool) => Some((tool.name, tool.summary)),
            Page::Settings => Some(("Settings", concat!("TuxBox ", env!("CARGO_PKG_VERSION")))),
        };
        let still = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| cx.stop_propagation();
        TitleBar::new()
            .h(px(48.))
            .bg(theme::background_of_open_drawer(cx))
            .border_color(theme::seam(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_2()
                    .pl_2()
                    .when(title.is_none(), |this| {
                        this.child(img("logo.png").size(px(32.)))
                            .child(div().text_lg().font_semibold().child("TuxBox"))
                    })
                    .when_some(title, |this, (name, summary)| {
                        this.child(
                            div().on_mouse_down(MouseButton::Left, still).child(
                                icon_button("home", "chevron-left", "All tools")
                                    .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                            ),
                        )
                        .child(div().flex_none().font_semibold().child(name))
                        .child(
                            div().min_w_0().truncate().text_sm().text_color(theme::quiet(cx)).child(summary),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .px_2()
                    .on_mouse_down(MouseButton::Left, still)
                    .children(self.render_jobs(cx))
                    .child(
                        h_flex()
                            .id("search")
                            .h(px(32.))
                            .w(px(230.))
                            .px_3()
                            .gap_2()
                            .rounded(cx.theme().radius)
                            .bg(theme::surface(cx))
                            .border_1()
                            .border_color(theme::seam(cx))
                            .text_sm()
                            .text_color(theme::quiet(cx))
                            .cursor_pointer()
                            .tab_index(0)
                            .role(gpui::Role::Button)
                            .aria_label("Search tools")
                            .hover(|this| this.border_color(theme::quiet(cx)))
                            .focus_visible(|this| this.border_color(theme::focus(cx)))
                            .on_click(cx.listener(|this, _, window, cx| this.open_finder(window, cx)))
                            .child(lucide("search").small())
                            .child(div().flex_1().child(format!("Search {} tools", catalog::all().count())))
                            .child(Kbd::label("Ctrl K")),
                    )
                    .child(
                        icon_button("settings", "settings", "Settings")
                            .on_click(cx.listener(|this, _, window, cx| this.show_settings(window, cx))),
                    ),
            )
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let count = Jobs::global(cx).read(cx).running.len();
        (count > 0).then(|| {
            let label = if count == 1 { "1 job".to_owned() } else { format!("{count} jobs") };
            let trigger = Button::new("jobs").ghost().small().loading(true).label(label);
            Popover::new("jobs").trigger(trigger).content(|_, _, cx| {
                let running = Jobs::global(cx).read(cx).running.clone();
                v_flex().w(px(300.)).gap_4().children(running.into_iter().map(|job| {
                    let status = job.monitor.status();
                    let progress = match status.fraction {
                        Some(fraction) => Progress::new(job.tool.id).value(fraction * 100.0),
                        None => Progress::new(job.tool.id).loading(true),
                    };
                    v_flex()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(icons::tool(job.tool).small())
                                        .child(job.tool.name),
                                )
                                .child(
                                    icon_button(("cancel", job.tool.id.as_ptr() as usize), "x", "Stop")
                                        .on_click(move |_, _, _| job.monitor.cancel()),
                                ),
                        )
                        .child(progress)
                        .child(div().text_sm().truncate().text_color(theme::quiet(cx)).child(status.message))
                }))
            })
        })
    }

    fn render_finder(&self, finder: &Finder, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = finder.found.iter().take(60).enumerate().map(|(index, tool)| {
            let (tool, is_selected) = (*tool, index == finder.selected);
            h_flex()
                .id(tool.id)
                .h(px(48.))
                .flex_none()
                .px_3()
                .gap_3()
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .when(is_selected, |this| this.bg(cx.theme().list_active))
                .when(!is_selected, |this| this.hover(|this| this.bg(cx.theme().list_hover)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open_tool(tool, Vec::new(), window, cx)),
                )
                .child(icons::tool(tool).size(px(18.)))
                .child(div().flex_none().font_medium().child(tool.name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme::quiet(cx))
                        .child(tool.summary),
                )
        });
        let is_empty = finder.found.is_empty();
        div()
            .id("finder")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::black().opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_finder(window, cx)),
            )
            .child(
                v_flex()
                    .mt(px(90.))
                    .mx_auto()
                    .w(px(640.))
                    .max_h(px(480.))
                    .rounded(px(14.))
                    .overflow_hidden()
                    .bg(theme::surface(cx))
                    .border_1()
                    .border_color(theme::seam(cx))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        let Some(finder) = &mut this.finder else { return };
                        let last = finder.found.len().min(60).saturating_sub(1);
                        match event.keystroke.key.as_str() {
                            "down" => {
                                finder.selected =
                                    if finder.selected >= last { 0 } else { finder.selected + 1 }
                            }
                            "up" => finder.selected = finder.selected.checked_sub(1).unwrap_or(last),
                            "escape" => this.close_finder(window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        div().p_2().border_b_1().border_color(theme::seam(cx)).child(
                            Input::new(&finder.input)
                                .appearance(false)
                                .large()
                                .prefix(lucide("search").text_color(theme::quiet(cx))),
                        ),
                    )
                    .when(is_empty, |this| {
                        this.child(
                            div()
                                .p_6()
                                .text_color(theme::quiet(cx))
                                .child("No tool does that yet. Try another word."),
                        )
                    })
                    .child(
                        v_flex().id("found").flex_1().min_h_0().p_2().children(rows).overflow_y_scrollbar(),
                    ),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page: AnyView = match self.page {
            Page::Tool(tool) => self.tools[tool.id].view.clone(),
            Page::Settings => self.settings.clone().map_or_else(|| self.home.clone().into(), Into::into),
            Page::Home => self.home.clone().into(),
        };
        let finder = self.finder.as_ref().map(|finder| self.render_finder(finder, cx));
        v_flex()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, open: &OpenTool, window, cx| {
                if let Some(tool) = catalog::find(open.tool) {
                    this.open_tool(tool, open.files.clone(), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoHome, _, cx| this.go_home(cx)))
            .on_action(|_: &Next, window, cx| window.focus_next(cx))
            .on_action(|_: &Previous, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|this, _: &Start, window, cx| match this.page {
                _ if this.finder.is_some() => this.pick_found(window, cx),
                Page::Tool(tool) => {
                    let start = this.tools[tool.id].start.clone();
                    start(window, cx);
                }
                _ => {}
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.open_finder(window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.show_settings(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                if this.may_close(window, cx) {
                    cx.quit();
                }
            }))
            .child(self.render_title_bar(cx))
            .child(div().flex_1().min_h_0().child(page))
            .children(finder)
    }
}
