//! Root view: picks the main-area view from `AppState::route`.

use gpui_kit::prelude::*;
use gpui_kit::{AnyView, Context, Entity, IntoElement, Render, Window, div};
use t3_chat::ChatView;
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

struct EmptyView;

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("main.empty")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child("Pick a thread or open the Orchestrator")
    }
}

impl RootView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|cx| ThreadSidebar::new(state.clone(), window, cx));
        let chat = cx.new(|cx| ChatView::new(state.clone(), window, cx));
        let orchestrator = cx.new(|cx| OrchestratorView::new(state.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(state.clone(), window, cx));
        let empty: AnyView = cx.new(|_| EmptyView).into();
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
