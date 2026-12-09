//! Row registry: the timeline asks it to draw each row by kind; row crates register renderers.
//!
//! A [`Row`] wraps one `t3_chat_model` row (the exact rows the web client draws) with the
//! timeline's identity: `id` is stable across updates and `revision` changes whenever the row
//! would draw differently, so the list remeasures only rows whose revision moved.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{AnyElement, App, Entity, Global, IntoElement, SharedString, Window};
use t3_chat_model::{ItemType, Role, Row as ModelRow, RowKind, WorkEntry};
use t3_protocol::OrchestrationV2TurnItem as TurnItem;

use crate::host::RowHost;

/// One drawable timeline row.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: SharedString,
    pub revision: u64,
    pub model: Arc<ModelRow>,
    /// Interaction state and actions for the row's thread; `None` draws the row display-only.
    pub host: Option<Entity<RowHost>>,
}

impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.revision == other.revision
            && (Arc::ptr_eq(&self.model, &other.model) || self.model == other.model)
    }
}

pub const USER_MESSAGE: &str = "user-message";
pub const ASSISTANT_MESSAGE: &str = "assistant-message";
pub const SYSTEM_MESSAGE: &str = "system-message";
pub const WORK: &str = "work";
/// A work row made only of notifications (wakes). `t3_orchestrator` draws `thread_watch` wakes.
pub const NOTIFICATION: &str = "notification";

/// A notification's fields as a wake renderer reads them.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub item_id: SharedString,
    /// `notification.source.kind`.
    pub source: SharedString,
    pub summary: SharedString,
    /// The `thread_watch` source's `threadId` and `status`.
    pub subject: Option<SharedString>,
    pub subject_status: Option<SharedString>,
}

impl Notification {
    pub fn from_item(item: &TurnItem) -> Option<Self> {
        let TurnItem::Notification(n) = item else {
            return None;
        };
        let source = serde_json::to_value(&n.source).unwrap_or_default();
        let field = |key: &str| {
            source
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| SharedString::from(s.to_owned()))
        };
        let summary = n
            .summary
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("Notification");
        Some(Self {
            item_id: n.id.as_str().to_owned().into(),
            source: field("kind").unwrap_or_else(|| "system".into()),
            summary: summary.to_owned().into(),
            subject: field("threadId"),
            subject_status: field("status"),
        })
    }
}

impl Row {
    pub fn new(model: Arc<ModelRow>, revision: u64, host: Option<Entity<RowHost>>) -> Self {
        Self {
            id: model.id.clone().into(),
            revision,
            model,
            host,
        }
    }

    pub fn kind(&self) -> &'static str {
        match &self.model.kind {
            RowKind::Message { message, .. } => match message.role {
                Role::User => USER_MESSAGE,
                Role::Assistant => ASSISTANT_MESSAGE,
                Role::System => SYSTEM_MESSAGE,
            },
            RowKind::Work { entries, .. }
                if !entries.is_empty()
                    && entries
                        .iter()
                        .all(|e| e.item_type == Some(ItemType::Notification)) =>
            {
                NOTIFICATION
            }
            _ => self.model.kind_str(),
        }
    }

    /// Element id of the row's frame: `timeline.row-<id>`.
    pub fn element_id(&self) -> SharedString {
        format!("timeline.row-{}", self.id).into()
    }

    /// The work entries a work or live-work row draws.
    pub fn work_entries(&self) -> &[WorkEntry] {
        match &self.model.kind {
            RowKind::Work { entries, .. } | RowKind::WorkLive { entries, .. } => entries,
            _ => &[],
        }
    }

    /// The row's first notification, for wake renderers.
    pub fn notification(&self) -> Option<Notification> {
        self.work_entries()
            .iter()
            .find_map(|entry| entry.item().and_then(Notification::from_item))
    }
}

pub type Renderer = Rc<dyn Fn(&Row, &mut Window, &mut App) -> AnyElement>;

#[derive(Default)]
pub struct RowRegistry {
    renderers: HashMap<&'static str, Renderer>,
}

impl Global for RowRegistry {}

/// Installs the registry with the default renderers. Idempotent per app.
pub fn init(cx: &mut App) {
    if cx.has_global::<RowRegistry>() {
        return;
    }
    cx.set_global(RowRegistry::default());
    crate::register_default_rows(cx);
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

/// Draws `row` with its kind's renderer.
pub fn render(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    render_as(row.kind(), row, window, cx)
}

/// Draws `row` with the renderer registered for `kind`, falling back to the default renderer.
pub fn render_as(kind: &str, row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let renderer = cx
        .try_global::<RowRegistry>()
        .and_then(|registry| registry.renderers.get(kind).cloned());
    match renderer {
        Some(renderer) => renderer(row, window, cx),
        None => crate::render_default(row, window, cx),
    }
}
