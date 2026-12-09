//! Settings: providers/accounts and general settings (lane U-settings).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_protocol as _;
use t3_ui as _;

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_state::AppState;

pub fn init(_cx: &mut App) {}

pub struct SettingsView {
    state: Entity<AppState>,
}

impl SettingsView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state }
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings.root")
            .size_full()
            .p_4()
            .child("SettingsView")
    }
}
