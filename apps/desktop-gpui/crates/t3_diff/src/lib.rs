//! Diff view: patch parsing, unified/split views (lane U-diff).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_ui as _;

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, IntoElement, Render, Window, div};

pub fn init(_cx: &mut App) {}

#[derive(Default)]
pub struct DiffView;

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().id("diff.root").size_full().p_4().child("DiffView")
    }
}
