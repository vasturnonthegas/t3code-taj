//! Row registry: the timeline asks it to draw each row by kind; row crates register renderers.
//!
//! `Row` is the minimal row shape the timeline needs until `t3_chat_model` rows land. Lane
//! C-items replaces the basic renderers by calling [`register`] with the same kinds.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{AnyElement, App, Global, IntoElement, SharedString, Window};

/// One drawable timeline row. `id` is stable across updates; `revision` changes whenever the row
/// would draw differently, so the list remeasures only rows whose revision moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: SharedString,
    pub revision: u64,
    pub body: RowBody,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowBody {
    UserMessage {
        text: SharedString,
    },
    AssistantMessage {
        text: SharedString,
        streaming: bool,
    },
    /// A server notification delivered into the thread (a wake). `source` is its
    /// `notification.source.kind`; `subject` and `subject_status` are the `thread_watch` source's
    /// `threadId` and `status`.
    Notification {
        source: SharedString,
        summary: SharedString,
        subject: Option<SharedString>,
        subject_status: Option<SharedString>,
    },
    /// Any turn item without a dedicated renderer yet: tool calls, commands, edits, notices.
    Work {
        title: SharedString,
        status: WorkStatus,
        detail: Option<SharedString>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStatus {
    Pending,
    Running,
    Waiting,
    Completed,
    Failed,
    Stopped,
}

impl WorkStatus {
    /// Maps a turn item `status` (`K:1845`); unknown values read as completed.
    pub fn from_wire(status: &str) -> Self {
        match status {
            "idle" | "pending" => Self::Pending,
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "failed" => Self::Failed,
            "cancelled" | "interrupted" => Self::Stopped,
            _ => Self::Completed,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Completed => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }
}

pub const USER_MESSAGE: &str = "user-message";
pub const ASSISTANT_MESSAGE: &str = "assistant-message";
pub const WORK: &str = "work";
pub const NOTIFICATION: &str = "notification";

impl Row {
    pub fn kind(&self) -> &'static str {
        match self.body {
            RowBody::UserMessage { .. } => USER_MESSAGE,
            RowBody::AssistantMessage { .. } => ASSISTANT_MESSAGE,
            RowBody::Work { .. } => WORK,
            RowBody::Notification { .. } => NOTIFICATION,
        }
    }

    /// Element id of the row's frame: `timeline.row-<id>`.
    pub fn element_id(&self) -> SharedString {
        format!("timeline.row-{}", self.id).into()
    }
}

pub type Renderer = Rc<dyn Fn(&Row, &mut Window, &mut App) -> AnyElement>;

#[derive(Default)]
pub struct RowRegistry {
    renderers: HashMap<&'static str, Renderer>,
}

impl Global for RowRegistry {}

/// Installs the registry with the basic renderers. Idempotent per app.
pub fn init(cx: &mut App) {
    if cx.has_global::<RowRegistry>() {
        return;
    }
    cx.set_global(RowRegistry::default());
    crate::basic::register_basic_rows(cx);
}

/// Sets the renderer for `kind`, replacing any earlier one.
pub fn register<E: IntoElement>(
    kind: &'static str,
    renderer: impl Fn(&Row, &mut Window, &mut App) -> E + 'static,
    cx: &mut App,
) {
    let renderer: Renderer =
        Rc::new(move |row, window, cx| renderer(row, window, cx).into_any_element());
    cx.default_global::<RowRegistry>()
        .renderers
        .insert(kind, renderer);
}

/// Draws `row` with its kind's renderer, or a plain work-row fallback for unknown kinds.
pub fn render(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let renderer = cx
        .try_global::<RowRegistry>()
        .and_then(|registry| registry.renderers.get(row.kind()).cloned());
    match renderer {
        Some(renderer) => renderer(row, window, cx),
        None => crate::basic::fallback(row, cx),
    }
}
