//! Sidebar: projects, threads, the Orchestrator entry and Settings (lane U-threads).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_protocol as _;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_state::{AppState, Route};
use t3_ui::ids;

pub fn init(_cx: &mut App) {}

pub struct ThreadSidebar {
    state: Entity<AppState>,
}

impl ThreadSidebar {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state }
    }

    fn nav_button(&self, thing: &str, label: &'static str, route: Route) -> Button {
        let state = self.state.clone();
        let id = ids::id("sidebar", thing);
        Button::new(id.clone())
            .accessibility_id(id)
            .ghost()
            .label(label)
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| state.navigate(route.clone(), cx))
            })
    }
}

impl Render for ThreadSidebar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sidebar.root")
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .child(self.nav_button("orchestrator", "Orchestrator", Route::Orchestrator))
            .child(self.nav_button("settings", "Settings", Route::Settings))
    }
}
