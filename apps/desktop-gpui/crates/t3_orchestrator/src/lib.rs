//! Global orchestrator entry: its pinned thread, subscription picker, notifications (lane U-orchestrator).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_chat as _;

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_state::AppState;

pub fn init(_cx: &mut App) {}

pub struct OrchestratorView {
    state: Entity<AppState>,
}

impl OrchestratorView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state }
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }
}

impl Render for OrchestratorView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("orchestrator.root")
            .size_full()
            .p_4()
            .child("OrchestratorView")
    }
}
