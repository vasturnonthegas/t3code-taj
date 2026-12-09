//! Root view: picks the main-area view from `AppState::route`.

use gpui_kit::prelude::*;
use gpui_kit::{AnyView, Context, Entity, IntoElement, Render, Window, div};
use t3_chat::ChatView;
use t3_composer::{ComposerEvent, ComposerView};
use t3_orchestrator::OrchestratorView;
use t3_settings::SettingsView;
use t3_state::{AppState, Route};
use t3_threads::ThreadSidebar;
use t3_ui::layout::AppLayout;

pub struct RootView {
    state: Entity<AppState>,
    layout: Entity<AppLayout>,
    chat: Entity<ChatView>,
    orchestrator: Entity<OrchestratorView>,
    settings: Entity<SettingsView>,
    empty: AnyView,
}

/// No thread selected: a new-thread composer.
struct EmptyView {
    composer: Entity<ComposerView>,
}

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("main.empty")
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(gpui_kit::px(760.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().px_4().text_lg().child("Start a new thread"))
                    .child(self.composer.clone()),
            )
    }
}

impl RootView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|cx| ThreadSidebar::new(state.clone(), window, cx));
        let chat = cx.new(|cx| ChatView::new(state.clone(), window, cx));
        let orchestrator = cx.new(|cx| OrchestratorView::new(state.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(state.clone(), window, cx));
        let composer = cx.new(|cx| ComposerView::new(state.clone(), window, cx));
        cx.subscribe_in(&composer, window, |this, _, event, window, cx| {
            if let ComposerEvent::Launched(_) = event {
                let composer = this.chat.read(cx).composer.clone();
                composer.update(cx, |composer, cx| composer.focus(window, cx));
            }
        })
        .detach();
        let empty: AnyView = cx.new(|_| EmptyView { composer }).into();
        let layout = cx.new(|_| AppLayout::new(sidebar.into(), empty.clone()));
        cx.observe(&state, |this, _, cx| this.sync_main(cx))
            .detach();
        let mut this = Self {
            state,
            layout,
            chat,
            orchestrator,
            settings,
            empty,
        };
        this.sync_main(cx);
        this
    }

    fn sync_main(&mut self, cx: &mut Context<Self>) {
        let main: AnyView = match &self.state.read(cx).route {
            Route::Empty => self.empty.clone(),
            Route::Thread(_) => self.chat.clone().into(),
            Route::Orchestrator => self.orchestrator.clone().into(),
            Route::Settings => self.settings.clone().into(),
        };
        self.layout.update(cx, |layout, cx| {
            layout.main = main;
            cx.notify();
        });
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.layout.clone())
    }
}
