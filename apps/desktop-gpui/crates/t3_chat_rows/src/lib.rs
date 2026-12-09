//! Row renderers for every timeline row kind the web client draws (`MessagesTimeline.tsx:2007`):
//! messages, assistant meta, work groups and their inspectors (commands, file changes, searches,
//! tools, todos, approvals, questions, notices, errors), live work, folds, compaction, lifecycle
//! events and request cards, subagents, proposed plans and sent messages.
//!
//! The timeline draws every row through [`registry::render`]; this crate registers a renderer
//! per kind and other crates may replace one (`t3_orchestrator` draws `thread_watch` wakes).
//! Per-thread interaction state lives in [`host::RowHost`].

mod common;
mod events;
#[doc(hidden)]
pub mod fixture;
pub mod host;
mod messages;
pub mod registry;
mod work;

pub use host::{CommandOutput, Detail, OutputFrames, RowBackend, RowHost, RowHostEvent};
pub use registry::{
    ASSISTANT_MESSAGE, NOTIFICATION, Notification, Row, SYSTEM_MESSAGE, USER_MESSAGE, WORK,
    register, render, render_as,
};

use std::rc::Rc;

use gpui_kit::{AnyElement, App, Global, Window};
use t3_chat_model::RowKind;

pub fn init(cx: &mut App) {
    registry::init(cx);
}

/// A file-change item whose diff the diff panel should show.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffTarget {
    pub thread_id: String,
    pub item_id: String,
    pub file_name: String,
}

type OpenDiff = Rc<dyn Fn(&DiffTarget, &mut Window, &mut App)>;

struct OpenDiffHandler(OpenDiff);

impl Global for OpenDiffHandler {}

/// Shows "Open diff" on file-change entries; the diff panel lane installs this.
pub fn set_open_diff_handler(
    handler: impl Fn(&DiffTarget, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    cx.set_global(OpenDiffHandler(Rc::new(handler)));
}

fn open_diff_handler(cx: &App) -> Option<OpenDiff> {
    cx.try_global::<OpenDiffHandler>().map(|h| h.0.clone())
}

const KINDS: &[&str] = &[
    USER_MESSAGE,
    ASSISTANT_MESSAGE,
    SYSTEM_MESSAGE,
    WORK,
    NOTIFICATION,
    "work-live",
    "working",
    "thinking",
    "work-toggle",
    "viewed-images",
    "turn-fold",
    "attempt-fold",
    "context-compaction",
    "assistant-meta",
    "event",
    "proposed-plan",
    "sent-message",
];

fn register_default_rows(cx: &mut App) {
    for kind in KINDS {
        registry::register(kind, render_default, cx);
    }
}

/// The built-in renderer for any row, by its model kind.
pub fn render_default(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    match &row.model.kind {
        RowKind::Message { .. } => messages::message(row, window, cx),
        RowKind::AssistantMeta { .. } => messages::assistant_meta(row, cx),
        RowKind::ProposedPlan { .. } => messages::proposed_plan(row, cx),
        RowKind::SentMessage { .. } => messages::sent_message(row, cx),
        RowKind::Work { .. } => work::work_group(row, cx),
        RowKind::WorkLive { .. } => work::work_live(row, cx),
        RowKind::Working { .. } => work::working(row, cx),
        RowKind::Thinking { .. } => work::thinking(row, cx),
        RowKind::WorkToggle { .. } => work::work_toggle(row, cx),
        RowKind::ViewedImages { .. } => work::viewed_images(row, cx),
        RowKind::TurnFold { .. } | RowKind::AttemptFold { .. } => work::fold(row, cx),
        RowKind::ContextCompaction { .. } => work::compaction(row, cx),
        RowKind::Event { .. } => events::event(row, cx),
    }
}
