//! Pending approvals and questions for the open thread and across threads (lane U-approvals).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_chat_model as _;
use t3_ui as _;

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_state::AppState;

pub fn init(_cx: &mut App) {}

pub struct InboxView {
    state: Entity<AppState>,
}

impl InboxView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state }
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }
}

impl Render for InboxView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().id("inbox.root").size_full().p_4().child("InboxView")
    }
}
