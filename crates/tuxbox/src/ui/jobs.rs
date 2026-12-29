//! Work that goes on in the background while the window shows something else.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    time::Duration,
};

use anyhow::{Result, anyhow};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, Global, IntoElement, ParentElement, Styled, Task, Window,
    div,
};
use gpui_component::{Disableable, button::Button, h_flex, progress::Progress, v_flex};
use tuxbox_core::{Monitor, Tool};

/// Runs slow or blocking work on a thread of its own and waits for the result.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    blocking::unblock(|| {
        catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(anyhow!("The tool ran into a problem with this input and stopped")))
    })
    .await
}

#[derive(Clone)]
pub struct Running {
    id: usize,
    pub tool: &'static Tool,
    pub monitor: Monitor,
}

/// Every running job, for the title bar and for closing the window.
#[derive(Default)]
pub struct Jobs {
    next: usize,
    pub running: Vec<Running>,
    _ticker: Option<Task<()>>,
}

struct Shared(Entity<Jobs>);

impl Global for Shared {}

impl Jobs {
    pub fn init(cx: &mut App) {
        let jobs = cx.new(|_| Self::default());
        cx.set_global(Shared(jobs));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<Shared>().0.clone()
    }

    /// Keeps track of a job. Give the ID to [`Self::finish`].
    fn start(&mut self, tool: &'static Tool, monitor: Monitor, cx: &mut Context<Self>) -> usize {
        self.next += 1;
        self.running.push(Running { id: self.next, tool, monitor });
        // Progress is polled, so that jobs don't need to know about the interface.
        self._ticker.get_or_insert_with(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
        self.next
    }

    fn finish(&mut self, id: usize, cx: &mut Context<Self>) {
        self.running.retain(|job| job.id != id);
        if self.running.is_empty() {
            self._ticker = None;
        }
        cx.notify();
    }
}

/// A job that belongs to a screen. Dropping it stops the job.
pub struct Work {
    pub monitor: Monitor,
    /// Lets the task see whether this still exists.
    _alive: Rc<()>,
    /// Quiet work is too small to mention.
    pub is_quiet: bool,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.monitor.cancel();
    }
}

impl Work {
    /// Runs `work` and gives the result to `done`, unless this is dropped before that.
    pub fn start<T: 'static, R: Send + 'static>(
        tool: &'static Tool,
        is_quiet: bool,
        window: &Window,
        cx: &mut Context<T>,
        work: impl FnOnce(&Monitor) -> Result<R> + Send + 'static,
        done: impl FnOnce(&mut T, Result<R>, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let monitor = Monitor::default();
        let id = (!is_quiet)
            .then(|| Jobs::global(cx).update(cx, |jobs, cx| jobs.start(tool, monitor.clone(), cx)));
        let alive = Rc::new(());
        let (observer, watched) = (Rc::downgrade(&alive), monitor.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking(move || work(&watched)).await;
            cx.update(|window, cx| {
                if let Some(id) = id {
                    Jobs::global(cx).update(cx, |jobs, cx| jobs.finish(id, cx));
                }
                if observer.upgrade().is_some() {
                    this.update(cx, |this, cx| done(this, result, window, cx)).ok();
                }
            })
            .ok();
        })
        .detach();
        Self { monitor, _alive: alive, is_quiet }
    }

    /// How far it is, and a button to stop it.
    pub fn render(&self) -> AnyElement {
        let (status, stopping) = (self.monitor.status(), self.monitor.is_cancelled());
        let monitor = self.monitor.clone();
        let percent = status.fraction.map(|fraction| fraction * 100.0);
        let message = if status.message.is_empty() { "Working".to_owned() } else { status.message };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .text_sm()
                    .child(div().min_w_0().truncate().child(message))
                    .children(percent.map(|percent| format!("{percent:.0}%"))),
            )
            .child(match percent {
                Some(percent) => Progress::new("progress").value(percent),
                None => Progress::new("progress").loading(true),
            })
            .child(
                Button::new("stop")
                    .outline()
                    .w_full()
                    .label(if stopping { "Stopping" } else { "Stop" })
                    .disabled(stopping)
                    .on_click(move |_, _, _| monitor.cancel()),
            )
            .into_any_element()
    }
}
