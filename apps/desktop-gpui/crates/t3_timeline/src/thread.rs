//! A thread's timeline rows, kept current from `orchestration.subscribeThread` items through
//! `t3_chat_model`: the stream updates the projection, the web pipeline derives entries and
//! rows, and each model row is wrapped in a [`Row`] whose revision moves only when the model row
//! or its host-held state (open inspectors, live output) changes.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::Entity;
use serde_json::Value;
use t3_chat_model::{
    ApplyOutcome, Entry, EntryOpts, LatestRun, Projection, Row as ModelRow, RowContext, RowsCache,
    ThreadProjection, ToolCallVisibility, apply_stream_item, derive_entries, pending_requests,
};
use t3_chat_rows::{Row, RowHost};
use t3_protocol::{
    OrchestrationV2RunStatus as RunStatus, OrchestrationV2ThreadStreamItem as StreamItem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Unchanged,
    Changed,
    /// A text body went out of step: drop the stream and subscribe again.
    Resync,
}

struct Wrapped {
    model: Arc<ModelRow>,
    host_version: u64,
    row: Arc<Row>,
}

#[derive(Default)]
pub struct ThreadDoc {
    thread_id: String,
    projection: ThreadProjection,
    thread: Option<Value>,
    entries: Vec<Entry>,
    cache: RowsCache,
    wrapped: HashMap<String, Wrapped>,
    rows: Vec<Arc<Row>>,
    next_revision: u64,
    pub tool_call_visibility: ToolCallVisibility,
}

impl ThreadDoc {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            ..Self::default()
        }
    }

    /// True once the first snapshot arrived.
    pub fn loaded(&self) -> bool {
        self.projection.data.is_some()
    }

    /// The thread shell from the latest snapshot or `thread.*` event.
    pub fn thread(&self) -> Option<&Value> {
        self.thread.as_ref()
    }

    pub fn projection(&self) -> Option<&Projection> {
        self.projection.data.as_ref()
    }

    pub fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    /// Applies one stream item to the projection. Rows are derived by [`Self::derive`].
    pub fn apply(&mut self, item: &Value) -> Applied {
        self.track_shell(item);
        let Ok(item) = serde_json::from_value::<StreamItem>(item.clone()) else {
            return Applied::Unchanged;
        };
        if let StreamItem::Event(event) = &item {
            use t3_protocol::OrchestrationV2DomainEvent as Event;
            let thread = match &event.event {
                Event::TurnItemUpdated(e) => Some(e.thread_id.as_str()),
                _ => None,
            };
            if thread.is_some_and(|thread| thread != self.thread_id) {
                return Applied::Unchanged;
            }
        }
        match apply_stream_item(&mut self.projection, item) {
            ApplyOutcome::Applied => Applied::Changed,
            ApplyOutcome::NeedsResync => Applied::Resync,
            ApplyOutcome::Ignored => Applied::Unchanged,
        }
    }

    fn track_shell(&mut self, item: &Value) {
        match item.get("kind").and_then(Value::as_str) {
            Some("snapshot") => self.thread = item["projection"].get("thread").cloned(),
            Some("event") => {
                let event = &item["event"];
                let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                let payload = &event["payload"];
                if kind.starts_with("thread.")
                    && payload.get("title").is_some()
                    && event.get("threadId").and_then(Value::as_str) == Some(&self.thread_id)
                {
                    self.thread = Some(payload.clone());
                }
            }
            _ => {}
        }
    }

    /// Derives rows from the projection and wraps them; `host` supplies folds and row versions.
    pub fn derive(&mut self, host: Option<(&Entity<RowHost>, &RowHost)>) {
        let Some(projection) = self.projection.data.as_ref() else {
            return;
        };
        self.entries = derive_entries(projection, &EntryOpts::default());
        let ctx = row_context(
            projection,
            host.map(|(_, host)| host),
            self.tool_call_visibility,
        );
        self.cache.update(&self.entries, &ctx);
        self.rewrap(host);
    }

    /// Re-wraps the current model rows, bumping revisions only where something changed.
    pub fn rewrap(&mut self, host: Option<(&Entity<RowHost>, &RowHost)>) {
        let mut wrapped = HashMap::with_capacity(self.cache.rows().len());
        let mut rows = Vec::with_capacity(self.cache.rows().len());
        for model in self.cache.rows() {
            let host_version = host.map_or(0, |(_, host)| host.version(&model.id));
            let row = match self.wrapped.remove(&model.id) {
                Some(old) if Arc::ptr_eq(&old.model, model) && old.host_version == host_version => {
                    old.row
                }
                _ => {
                    self.next_revision += 1;
                    Arc::new(Row::new(
                        model.clone(),
                        self.next_revision,
                        host.map(|(entity, _)| entity.clone()),
                    ))
                }
            };
            rows.push(row.clone());
            wrapped.insert(
                model.id.clone(),
                Wrapped {
                    model: model.clone(),
                    host_version,
                    row,
                },
            );
        }
        self.wrapped = wrapped;
        self.rows = rows;
    }
}

fn is_active(status: &RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Preparing
            | RunStatus::Queued
            | RunStatus::Starting
            | RunStatus::Running
            | RunStatus::Waiting
    )
}

/// The row context the web chat view computes for a thread (latest run, working state, pending
/// approvals), as the golden exporter derives it. Revert targets are not drawn yet.
pub fn row_context(
    projection: &Projection,
    host: Option<&RowHost>,
    tool_call_visibility: ToolCallVisibility,
) -> RowContext {
    let latest = projection.runs.iter().max_by_key(|run| run.ordinal);
    let latest_run = latest.map(|run| LatestRun {
        run_id: run.id.clone(),
        status: run.status.clone(),
        started_at: run.started_at.as_ref().map(|t| t.0.clone()),
        completed_at: run.completed_at.as_ref().map(|t| t.0.clone()),
        turn_ended: false,
    });
    let is_working = latest_run
        .as_ref()
        .is_some_and(|run| is_active(&run.status));
    RowContext {
        pending_approval_request_ids: pending_requests(projection)
            .approvals
            .iter()
            .map(|a| a.request_id.as_str().to_owned())
            .collect(),
        active_turn_started_at: is_working
            .then(|| latest_run.as_ref().and_then(|run| run.started_at.clone()))
            .flatten(),
        latest_run,
        is_working,
        expanded_run_ids: host.map(|h| h.expanded_runs.clone()).unwrap_or_default(),
        expanded_attempt_ids: host
            .map(|h| h.expanded_attempts.clone())
            .unwrap_or_default(),
        expanded_work_group_ids: host.map(|h| h.expanded_groups.clone()).unwrap_or_default(),
        supports_conversation_rollback: true,
        thread_start_checkpoint_available: true,
        tool_call_visibility,
        ..RowContext::default()
    }
}
