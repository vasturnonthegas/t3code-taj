//! Composer: editor, send/queue/steer/interrupt, model picker (lane C-composer).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_ui as _;

pub mod catalog;
pub mod dispatch;
pub mod draft;
pub mod runs;

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_state::AppState;

pub fn init(_cx: &mut App) {}

pub struct ComposerView {
    state: Entity<AppState>,
}

impl ComposerView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state }
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }
}

impl Render for ComposerView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("composer.root")
            .size_full()
            .p_4()
            .child("ComposerView")
    }
}
