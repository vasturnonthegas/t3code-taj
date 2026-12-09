//! Chat view for one thread: header, timeline, pending-request inbox and composer, stacked.
//! The container is owned by lane C-timeline; each part is owned by its own crate.

use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Window, div};
use t3_composer::ComposerView;
use t3_inbox::InboxView;
use t3_state::AppState;
use t3_timeline::TimelineView;

pub fn init(cx: &mut App) {
    t3_timeline::init(cx);
    t3_inbox::init(cx);
    t3_composer::init(cx);
}

pub struct ChatView {
    pub timeline: Entity<TimelineView>,
    pub inbox: Entity<InboxView>,
    pub composer: Entity<ComposerView>,
}

impl ChatView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            timeline: cx.new(|cx| TimelineView::new(state.clone(), window, cx)),
            inbox: cx.new(|cx| InboxView::new(state.clone(), window, cx)),
            composer: cx.new(|cx| ComposerView::new(state, window, cx)),
        }
    }
}

impl Render for ChatView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("chat.root")
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(self.timeline.clone()))
            .child(self.inbox.clone())
            .child(self.composer.clone())
    }
}
