//! Chat view for one thread: header, banner lane, timeline, "now" lines, pending-request inbox
//! and composer, stacked. The container is owned by lane C-timeline; each part by its own crate.
//!
//! `ChatView` follows `AppState::route`: a thread route opens that thread's stream in the
//! timeline, any other route closes it. [`ChatView::pinned`] instead shows one thread while the
//! route is a given route (the orchestrator view embeds its thread this way), and
//! [`ChatView::fixed`] always shows one thread (thread pop-out windows).

mod chrome;

use std::collections::HashSet;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, Render, Role, SharedString, Subscription,
    Window, div, px,
};
use serde_json::{Value, json};
use t3_composer::{ComposerTarget, ComposerView};
use t3_git::{GitToolbar, ToolbarTarget, WorktreeSetupView};
use t3_inbox::InboxView;
use t3_state::{AppState, Route, ThreadId};
use t3_timeline::TimelineView;
use t3_ui::metrics::{TEXT_LG, TEXT_SM};
use t3_ui::{ActivePalette as _, Banner, StatusDot, Tone};

pub use chrome::{NowLine, ProviderNotice, ThreadChrome};

pub fn init(cx: &mut App) {
    t3_timeline::init(cx);
    t3_inbox::init(cx);
    t3_composer::init(cx);
}

pub struct ChatView {
    state: Entity<AppState>,
    pub timeline: Entity<TimelineView>,
    pub inbox: Entity<InboxView>,
    pub composer: Entity<ComposerView>,
    pub git: Entity<GitToolbar>,
    pub setup: Entity<WorktreeSetupView>,
    rename: Option<(Entity<InputState>, Subscription)>,
    rename_error: Option<SharedString>,
    /// Banner keys dismissed this session; a changed error or provider status shows again.
    dismissed: HashSet<String>,
    /// The thread to show, and the route it shows on (`None`: every route).
    pin: Option<(ThreadId, Option<Route>)>,
}

impl ChatView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(state, None, window, cx)
    }

    /// Shows `thread` while `AppState::route` is `route`, and nothing otherwise.
    pub fn pinned(
        state: Entity<AppState>,
        thread: ThreadId,
        route: Route,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(state, Some((thread, Some(route))), window, cx)
    }

    /// Always shows `thread`, whatever the route.
    pub fn fixed(
        state: Entity<AppState>,
        thread: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(state, Some((thread, None)), window, cx)
    }

    fn build(
        state: Entity<AppState>,
        pin: Option<(ThreadId, Option<Route>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let timeline = cx.new(|cx| TimelineView::new(state.clone(), window, cx));
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.sync_route(window, cx)
        })
        .detach();
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        let target = match &pin {
            Some((thread, _)) => ComposerTarget::Thread(thread.clone()),
            None => ComposerTarget::FollowRoute,
        };
        let mut this = Self {
            timeline,
            inbox: cx.new(|cx| {
                let inbox = InboxView::new(state.clone(), window, cx);
                match &pin {
                    Some((thread, _)) => inbox.pinned(thread.clone()),
                    None => inbox,
                }
            }),
            composer: cx.new(|cx| ComposerView::with_target(state.clone(), target, window, cx)),
            git: cx.new(|cx| GitToolbar::new(state.clone(), ToolbarTarget::Thread, window, cx)),
            setup: cx.new(|cx| WorktreeSetupView::new(state.clone(), cx)),
            state,
            rename: None,
            rename_error: None,
            dismissed: HashSet::new(),
            pin,
        };
        this.sync_route(window, cx);
        this
    }

    fn route_thread(&self, cx: &App) -> Option<ThreadId> {
        let route = &self.state.read(cx).route;
        match (&self.pin, route) {
            (Some((thread, Some(pinned))), route) => (route == pinned).then(|| thread.clone()),
            (Some((thread, None)), _) => Some(thread.clone()),
            (None, Route::Thread(id)) => Some(id.clone()),
            (None, _) => None,
        }
    }

    /// Follows the route; a newly opened thread gets the keyboard in its composer, as on the web.
    fn sync_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let thread = self.route_thread(cx);
        self.git
            .update(cx, |git, cx| git.set_thread(thread.clone(), cx));
        self.setup
            .update(cx, |setup, cx| setup.set_thread(thread.clone(), cx));
        let open = self.timeline.read(cx).thread().cloned();
        if open != thread {
            self.rename = None;
            self.rename_error = None;
            let opened = thread.is_some();
            self.timeline
                .update(cx, |timeline, cx| timeline.open(thread, cx));
            if opened {
                self.composer
                    .update(cx, |composer, cx| composer.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// Header, banner and footer facts for the open thread.
    pub fn chrome(&self, cx: &App) -> Option<ThreadChrome> {
        let id = self.route_thread(cx)?;
        let app = self.state.read(cx);
        let shell = app
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .map(|thread| &thread.row)
            .or_else(|| self.timeline.read(cx).thread_shell());
        Some(ThreadChrome::new(
            id,
            shell.unwrap_or(&Value::Null),
            &app.projects,
            app.server_config.as_ref(),
        ))
    }

    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chrome) = self.chrome(cx) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |input, cx| {
            input.set_value(chrome.title.to_string(), window, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(cx),
            _ => {}
        });
        self.rename = Some((input, subscription));
        self.rename_error = None;
        cx.notify();
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.rename = None;
        cx.notify();
    }

    /// Sends `thread.metadata.update` with the edited title, if it changed.
    pub fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some((input, _)) = self.rename.take() else {
            return;
        };
        cx.notify();
        let title = input.read(cx).value().trim().to_owned();
        let Some(chrome) = self.chrome(cx) else {
            return;
        };
        if title.is_empty() || title == chrome.title.as_ref() {
            return;
        }
        let command = json!({
            "type": "thread.metadata.update",
            "threadId": chrome.thread_id.0,
            "title": title,
        });
        let sent = self
            .state
            .update(cx, |state, cx| state.dispatch(command, cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = sent.await {
                this.update(cx, |this, cx| {
                    this.rename_error =
                        Some(format!("Could not rename the thread: {error}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn dismiss(&mut self, key: String, cx: &mut Context<Self>) {
        self.dismissed.insert(key);
        cx.notify();
    }

    fn render_header(&self, chrome: &ThreadChrome, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let (tone, status) = chrome.status();
        let title: gpui_kit::AnyElement = match &self.rename {
            Some((input, _)) => div()
                .flex_1()
                .min_w_0()
                .max_w(px(520.))
                .capture_action(cx.listener(|this, _: &Escape, _, cx| this.cancel_rename(cx)))
                .child(
                    Input::new(input)
                        .id("chat.rename-input")
                        .accessibility_id("chat.rename-input")
                        .aria_label("Thread title"),
                )
                .into_any_element(),
            None => div()
                .id("chat.title")
                .accessibility_id("chat.title")
                .role(Role::Button)
                .aria_label(format!("{}. Rename thread", chrome.title))
                .tooltip(t3_ui::tooltip("Rename thread"))
                .min_w_0()
                .px_1p5()
                .py_0p5()
                .rounded(px(6.))
                .truncate()
                .text_size(TEXT_LG)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .cursor_pointer()
                .hover(|style| style.bg(p.muted))
                .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)))
                .child(chrome.title.clone())
                .test_support()
                .into_any_element(),
        };
        div()
            .id("chat.header")
            .flex_shrink_0()
            .h(px(46.))
            .px_4()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(p.border)
            .child(StatusDot::new("chat.status", tone, status))
            .child(title)
            .when_some(chrome.project.clone(), |this, project| {
                this.child(
                    div()
                        .id("chat.project")
                        .flex_shrink_0()
                        .max_w(px(220.))
                        .truncate()
                        .text_size(TEXT_SM)
                        .text_color(p.text_muted)
                        .child(project),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child(status),
            )
    }

    fn render_banners(
        &self,
        chrome: &ThreadChrome,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let mut banners = Vec::new();
        if let Some(error) = &self.rename_error {
            banners.push(
                Banner::new("chat.banner.rename", Tone::Error, error.clone())
                    .on_dismiss(cx.listener(|this, _, _, cx| {
                        this.rename_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if let Some(notice) = &chrome.provider
            && !self.dismissed.contains(&notice.key)
        {
            let key = notice.key.clone();
            banners.push(
                Banner::new("chat.banner.provider", notice.tone, notice.title.clone())
                    .when_some(notice.message.clone(), Banner::description)
                    .on_dismiss(cx.listener(move |this, _, _, cx| this.dismiss(key.clone(), cx)))
                    .into_any_element(),
            );
        }
        if let Some(error) = &chrome.last_error {
            let key = format!("error:{}:{error}", chrome.thread_id.0);
            if !self.dismissed.contains(&key) {
                banners.push(
                    Banner::new("chat.banner.error", Tone::Error, "The last run failed")
                        .description(error.clone())
                        .on_dismiss(
                            cx.listener(move |this, _, _, cx| this.dismiss(key.clone(), cx)),
                        )
                        .into_any_element(),
                );
            }
        }
        banners
    }

    fn render_now(
        &self,
        chrome: &ThreadChrome,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let lines = chrome.now_lines();
        if lines.is_empty() {
            return None;
        }
        let p = *cx.palette();
        Some(
            div()
                .id("chat.now")
                .flex_shrink_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(780.))
                        .px_6()
                        .pb_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(lines.into_iter().map(|line| {
                            div()
                                .id(line.id)
                                .accessibility_id(line.id)
                                .role(Role::Status)
                                .aria_label(line.title.clone())
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .text_size(TEXT_SM)
                                .child(
                                    t3_ui::Icon::new(line.icon)
                                        .size(px(13.))
                                        .text_color(p.text_muted),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(line.title),
                                )
                                .when_some(line.detail, |this, detail| {
                                    this.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(p.text_muted)
                                            .child(detail),
                                    )
                                })
                                .test_support()
                        })),
                ),
        )
    }
}

impl Render for ChatView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = self.chrome(cx);
        let root = div()
            .id("chat.root")
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.palette().canvas);
        let Some(chrome) = chrome else {
            return root.child(div().flex_1().min_h_0().child(self.timeline.clone()));
        };
        let banners = self.render_banners(&chrome, cx);
        root.child(self.render_header(&chrome, cx))
            .when(!banners.is_empty(), |this| {
                this.child(
                    div()
                        .id("chat.banners")
                        .flex_shrink_0()
                        .px_4()
                        .pt_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(banners),
                )
            })
            .child(div().flex_1().min_h_0().child(self.timeline.clone()))
            .children(self.render_now(&chrome, cx))
            .child(div().flex_shrink_0().child(self.setup.clone()))
            .child(
                div()
                    .id("chat.inbox-slot")
                    .accessibility_id("chat.inbox-slot")
                    .flex_shrink_0()
                    .max_h(px(280.))
                    .overflow_hidden()
                    .child(self.inbox.clone())
                    .test_support(),
            )
            .child(div().flex_shrink_0().child(self.composer.clone()))
            .child(div().flex_shrink_0().child(self.git.clone()))
    }
}
