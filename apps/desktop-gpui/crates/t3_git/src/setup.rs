//! Worktree setup progress for a thread started in a new worktree (`WorktreeSetupCard.tsx`).

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, Render, Role, Subscription, Task, Window, div,
    px,
};
use serde_json::{Value, json};
use t3_state::{AppState, ThreadId};
use t3_ui::metrics::TEXT_SM;
use t3_ui::{ActivePalette as _, Icon, IconName};

use crate::wire::SetupSnapshot;

pub struct WorktreeSetupView {
    state: Entity<AppState>,
    thread: Option<ThreadId>,
    /// The thread the open subscription is for.
    watching: Option<ThreadId>,
    snapshot: Option<SetupSnapshot>,
    dismissed: bool,
    cancel_error: Option<String>,
    stream: Option<Task<()>>,
    _observer: Subscription,
}

impl WorktreeSetupView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let observer = cx.observe(&state, |this, _, cx| this.sync(cx));
        Self {
            state,
            thread: None,
            watching: None,
            snapshot: None,
            dismissed: false,
            cancel_error: None,
            stream: None,
            _observer: observer,
        }
    }

    pub fn set_thread(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.thread != thread {
            self.thread = thread;
            self.sync(cx);
        }
    }

    pub fn snapshot(&self) -> Option<&SetupSnapshot> {
        self.snapshot.as_ref()
    }

    /// Watches only threads that have, or are preparing, a worktree.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let wanted = self.thread.clone().filter(|thread| {
            app.threads
                .iter()
                .find(|t| &t.id == thread)
                .is_some_and(|t| !t.row["worktreePath"].is_null() || t.row["status"] == "preparing")
        });
        let Some(client) = app.client().cloned() else {
            self.stop(cx);
            return;
        };
        if wanted == self.watching {
            return;
        }
        self.stop(cx);
        let Some(thread) = wanted else {
            return;
        };
        let subscription =
            client.subscribe("subscribeWorktreeSetup", json!({"threadId": thread.0}));
        self.watching = Some(thread);
        self.stream = Some(cx.spawn(async move |this, cx| {
            while let Some(Ok(item)) = subscription.next_item().await {
                if this.update(cx, |this, cx| this.apply(&item, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.watching = None;
        self.stream = None;
        self.snapshot = None;
        self.dismissed = false;
        self.cancel_error = None;
        cx.notify();
    }

    fn apply(&mut self, item: &Value, cx: &mut Context<Self>) {
        let next = SetupSnapshot::parse(item);
        if next.as_ref().map(|s| &s.phase) != self.snapshot.as_ref().map(|s| &s.phase) {
            self.dismissed = false;
        }
        self.snapshot = next;
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let (Some(thread), Some(client)) =
            (self.watching.clone(), self.state.read(cx).client().cloned())
        else {
            return;
        };
        let call = client.call("worktreeSetup.cancel", json!({"threadId": thread.0}));
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.cancel_error = result.err().map(|e| e.to_string());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn to_json(&self, _cx: &App) -> Value {
        json!({
            "watching": self.watching.as_ref().map(|t| t.0.clone()),
            "phase": self.snapshot.as_ref().map(|s| s.phase.clone()),
            "title": self.snapshot.as_ref().map(SetupSnapshot::title),
        })
    }
}

impl Render for WorktreeSetupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(snapshot) = self
            .snapshot
            .as_ref()
            .filter(|s| s.visible() && !self.dismissed)
        else {
            return div().id("git.setup-slot").into_any_element();
        };
        let root = div().id("git.setup");
        let p = *cx.palette();
        let theme = cx.theme();
        let (danger, success) = (theme.danger, theme.success);
        let running = snapshot.phase == "running";
        let stage_rows = snapshot.stages.iter().map(|stage| {
            let (icon, color) = match stage.status.as_str() {
                "done" => (IconName::Check, success),
                "failed" => (IconName::CircleX, danger),
                "warning" => (IconName::TriangleAlert, theme.warning),
                "running" => (IconName::LoaderCircle, p.text),
                "skipped" => (IconName::Minus, p.text_muted),
                _ => (IconName::Minus, p.text_muted),
            };
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(icon).size(px(12.)).text_color(color))
                        .child(
                            div()
                                .when(stage.status == "pending", |this| {
                                    this.text_color(p.text_muted)
                                })
                                .child(stage.label().to_owned()),
                        )
                        .when_some(stage.detail.clone(), |this, detail| {
                            this.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(p.text_muted)
                                    .child(detail),
                            )
                        }),
                )
                .when(
                    stage.id == "setup-script"
                        && (stage.status == "failed" || stage.status == "running")
                        && !stage.tail.is_empty(),
                    |this| {
                        this.child(
                            div()
                                .ml_5()
                                .p_1()
                                .rounded(px(4.))
                                .bg(p.muted)
                                .font_family("Menlo")
                                .text_xs()
                                .children(
                                    stage
                                        .tail
                                        .iter()
                                        .rev()
                                        .take(6)
                                        .rev()
                                        .map(|line| div().truncate().child(line.clone())),
                                ),
                        )
                    },
                )
        });
        let facts = [
            ("Branch", snapshot.branch.clone()),
            ("Base", snapshot.base_ref.clone()),
            ("Path", snapshot.worktree_path.clone()),
            ("Setup", snapshot.setup_script.clone()),
        ];
        root.mx_4()
            .mb_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(p.border)
            .bg(p.surface)
            .accessibility_id("git.setup")
            .role(Role::Status)
            .aria_label(snapshot.title())
            .flex()
            .flex_col()
            .gap_1()
            .text_size(TEXT_SM)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if snapshot.phase == "failed" {
                                danger
                            } else {
                                p.text
                            })
                            .child(snapshot.title()),
                    )
                    .when(running, |this| {
                        this.child(
                            Button::new("git.setup.cancel")
                                .accessibility_id("git.setup.cancel")
                                .label("Cancel")
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        )
                    })
                    .when(!running, |this| {
                        this.child(
                            Button::new("git.setup.dismiss")
                                .accessibility_id("git.setup.dismiss")
                                .accessibility_label("Dismiss")
                                .icon(IconName::Close)
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismissed = true;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(stage_rows)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x_3()
                    .text_color(p.text_muted)
                    .children(facts.into_iter().filter_map(|(label, value)| {
                        Some(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("{label}: {}", value?)),
                        )
                    })),
            )
            .when_some(snapshot.error.clone(), |this, error| {
                this.child(div().text_color(danger).child(error))
            })
            .when_some(self.cancel_error.clone(), |this, error| {
                this.child(div().text_color(danger).child(error))
            })
            .test_support()
            .into_any_element()
    }
}
