//! `orchestration.subscribeThread` reducer: one thread's read-only detail view.
//!
//! Ports `packages/client-runtime/src/state/orchestrationV2Projection.ts` (events and text
//! deltas), the batch/catch-up handling in `state/threads.ts`, and the top-of-history merge in
//! `state/threadHistoryMerge.ts`. Unlike the TS reducer, state is mutated in place: a streamed
//! delta appends to one string and touches one row, never copying the thread.

use crate::turn_item::{TurnItemExt, decode_turn_item};
use crate::{HasId, Keyed, SyncStatus, TurnItem};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use t3_contracts::types::{
    OrchestrationV2Checkpoint, OrchestrationV2CheckpointScope, OrchestrationV2ContextHandoff,
    OrchestrationV2ContextTransfer, OrchestrationV2DomainEvent as Event,
    OrchestrationV2ExecutionNode, OrchestrationV2LatestVisibleMessageSummaryRole as Role,
    OrchestrationV2PlanArtifact, OrchestrationV2PlanArtifactProposedPlanStatus as PlanStatus,
    OrchestrationV2ProviderSession, OrchestrationV2ProviderThread,
    OrchestrationV2ProviderThreadStatus, OrchestrationV2ProviderTurn, OrchestrationV2Run,
    OrchestrationV2RunAttempt, OrchestrationV2RunAttemptStatus, OrchestrationV2RunStatus,
    OrchestrationV2RuntimeRequest, OrchestrationV2Subagent, OrchestrationV2SubscribeThreadInput,
    OrchestrationV2ThreadHistoryPage, OrchestrationV2ThreadProjection,
    OrchestrationV2ThreadProjectionMessagesItem, OrchestrationV2ThreadProjectionThread,
    OrchestrationV2ThreadStreamItemEvent, OrchestrationV2ThreadStreamItemSnapshot,
    OrchestrationV2ThreadTextDelta as TextDelta, OrchestrationV2TurnItemStatus,
    OrchestrationV2UnknownThreadStreamEvent,
};

pub type Message = OrchestrationV2ThreadProjectionMessagesItem;

/// TS `MAX_TEXT_DELTA_RESYNCS` (`threads.ts:84`).
pub(crate) const MAX_TEXT_DELTA_RESYNCS: u32 = 2;

impl HasId for TurnItem {
    fn id(&self) -> &str {
        TurnItemExt::id(self)
    }
}

impl HasId for OrchestrationV2PlanArtifact {
    fn id(&self) -> &str {
        match self {
            OrchestrationV2PlanArtifact::ProposedPlan { id, .. }
            | OrchestrationV2PlanArtifact::TodoList { id, .. } => id,
        }
    }
}

impl HasId for VisibleRow {
    fn id(&self) -> &str {
        &self.source_item_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Local,
    Inherited,
    Synthetic,
}

/// Where a timeline row's item lives.
#[derive(Debug, Clone)]
pub enum RowBody {
    /// The thread's own item, stored once in [`Projection::turn_items`] under the row's id.
    Local,
    /// An inherited or synthetic row's own copy.
    Owned(Box<TurnItem>),
    /// A turn-item type this client does not know; rendered as a placeholder or skipped.
    Unknown(String),
}

/// One `visibleTurnItems` entry. Its position is its index.
#[derive(Debug, Clone)]
pub struct VisibleRow {
    pub source_item_id: String,
    pub source_thread_id: String,
    pub visibility: Visibility,
    pub body: RowBody,
    /// The [`ThreadState::revision`] at which this row's content last changed.
    pub rev: u64,
}

/// The thread projection, held as indexed collections.
#[derive(Debug)]
pub struct Projection {
    pub thread: OrchestrationV2ThreadProjectionThread,
    pub updated_at: String,
    pub messages: Keyed<Message>,
    pub turn_items: Keyed<TurnItem>,
    pub rows: Keyed<VisibleRow>,
    pub runs: Keyed<OrchestrationV2Run>,
    pub attempts: Keyed<OrchestrationV2RunAttempt>,
    pub plans: Keyed<OrchestrationV2PlanArtifact>,
    pub subagents: Keyed<OrchestrationV2Subagent>,
    pub nodes: Keyed<OrchestrationV2ExecutionNode>,
    pub provider_sessions: Keyed<OrchestrationV2ProviderSession>,
    pub provider_threads: Keyed<OrchestrationV2ProviderThread>,
    pub provider_turns: Keyed<OrchestrationV2ProviderTurn>,
    pub runtime_requests: Keyed<OrchestrationV2RuntimeRequest>,
    pub checkpoint_scopes: Keyed<OrchestrationV2CheckpointScope>,
    pub checkpoints: Keyed<OrchestrationV2Checkpoint>,
    pub context_handoffs: Keyed<OrchestrationV2ContextHandoff>,
    pub context_transfers: Keyed<OrchestrationV2ContextTransfer>,
    /// UTF-16 lengths of streaming text, so a delta's offset check is O(chunk), not O(text).
    utf16: HashMap<(TextKind, String), usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TextKind {
    Message,
    Item,
    Plan,
}

impl Projection {
    /// The item a row shows; `None` for an unknown type.
    pub fn row_item<'a>(&'a self, row: &'a VisibleRow) -> Option<&'a TurnItem> {
        match &row.body {
            RowBody::Local => self.turn_items.get(&row.source_item_id),
            RowBody::Owned(item) => Some(item),
            RowBody::Unknown(_) => None,
        }
    }

    /// Back to the wire shape, e.g. to compare with a server snapshot.
    pub fn to_wire(&self) -> Value {
        let rows: Vec<Value> = self
            .rows
            .iter()
            .enumerate()
            .map(|(position, row)| {
                let item = match &row.body {
                    RowBody::Unknown(tag) => serde_json::json!({ "type": tag }),
                    _ => serde_json::to_value(self.row_item(row)).unwrap_or(Value::Null),
                };
                serde_json::json!({
                    "item": item,
                    "position": position,
                    "sourceItemId": row.source_item_id,
                    "sourceThreadId": row.source_thread_id,
                    "visibility": match row.visibility {
                        Visibility::Local => "local",
                        Visibility::Inherited => "inherited",
                        Visibility::Synthetic => "synthetic",
                    },
                })
            })
            .collect();
        serde_json::json!({
            "attempts": self.attempts.as_slice(),
            "checkpointScopes": self.checkpoint_scopes.as_slice(),
            "checkpoints": self.checkpoints.as_slice(),
            "contextHandoffs": self.context_handoffs.as_slice(),
            "contextTransfers": self.context_transfers.as_slice(),
            "messages": self.messages.as_slice(),
            "nodes": self.nodes.as_slice(),
            "plans": self.plans.as_slice(),
            "providerSessions": self.provider_sessions.as_slice(),
            "providerThreads": self.provider_threads.as_slice(),
            "providerTurns": self.provider_turns.as_slice(),
            "runs": self.runs.as_slice(),
            "runtimeRequests": self.runtime_requests.as_slice(),
            "subagents": self.subagents.as_slice(),
            "thread": self.thread,
            "turnItems": self.turn_items.as_slice(),
            "updatedAt": self.updated_at,
            "visibleTurnItems": rows,
        })
    }

    fn forget_text(&mut self, kind: TextKind, id: &str) {
        self.utf16.remove(&(kind, id.to_owned()));
    }
}

/// One decoded `orchestration.subscribeThread` item.
#[derive(Debug)]
pub enum ThreadItem {
    Synchronized,
    Snapshot(Box<Snapshot>),
    Event {
        sequence: i64,
        event: Box<Event>,
    },
    TextDelta(TextDelta),
    /// An event type this client does not know: only its sequence is applied.
    Unknown {
        sequence: i64,
    },
}

impl ThreadItem {
    fn sequence(&self) -> Option<i64> {
        match self {
            ThreadItem::Event { sequence, .. } | ThreadItem::Unknown { sequence } => {
                Some(*sequence)
            }
            ThreadItem::TextDelta(delta) => Some(text_delta_parts(delta).sequence),
            ThreadItem::Synchronized | ThreadItem::Snapshot(_) => None,
        }
    }

    fn is_deletion(&self) -> bool {
        matches!(self, ThreadItem::Event { event, .. } if event_type(event) == "thread.deleted")
    }
}

#[derive(Debug)]
pub struct Snapshot {
    pub snapshot_sequence: i64,
    pub has_more_history: Option<bool>,
    pub history_cursor: Option<Option<String>>,
    pub latest_local_turn_ordinal: Option<Option<i64>>,
    pub projection: Projection,
}

#[derive(Deserialize)]
struct WireRow {
    item: Value,
    #[serde(rename = "sourceItemId")]
    source_item_id: String,
    #[serde(rename = "sourceThreadId")]
    source_thread_id: String,
    visibility: Visibility,
}

/// A history page with its rows decoded the same way as snapshot rows.
#[derive(Debug)]
pub struct HistoryPage {
    pub items: Vec<PageRow>,
    pub messages: Vec<Message>,
    pub subagents: Vec<OrchestrationV2Subagent>,
    pub has_more_history: bool,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PageRow {
    pub source_item_id: String,
    pub source_thread_id: String,
    pub visibility: Visibility,
    /// `None` for a turn-item type this client does not know.
    pub item: Option<TurnItem>,
    unknown_type: String,
}

fn decode_rows(rows: Value) -> Result<Vec<PageRow>, String> {
    let rows: Vec<WireRow> = serde_json::from_value(rows).map_err(|e| format!("rows: {e}"))?;
    rows.into_iter()
        .map(|row| {
            let unknown_type = row
                .item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Ok(PageRow {
                item: decode_turn_item(row.item)?,
                source_item_id: row.source_item_id,
                source_thread_id: row.source_thread_id,
                visibility: row.visibility,
                unknown_type,
            })
        })
        .collect()
}

fn decode_turn_items(items: Value) -> Result<Vec<TurnItem>, String> {
    let items: Vec<Value> = serde_json::from_value(items).map_err(|e| format!("turnItems: {e}"))?;
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        if let Some(item) = decode_turn_item(item)? {
            decoded.push(item);
        }
    }
    Ok(decoded)
}

/// Turn items are decoded by their `type` tag, so an unknown type is skipped instead of failing
/// the whole snapshot. The rest of the body goes through the generated type unchanged.
fn take_array(object: &mut Value, key: &str) -> Value {
    object
        .get_mut(key)
        .map(|v| std::mem::replace(v, Value::Array(Vec::new())))
        .unwrap_or(Value::Array(Vec::new()))
}

/// Decodes `GET /api/orchestration/threads/:id/history` (expanded: no `compactIds`).
pub fn decode_history_page(mut value: Value) -> Result<HistoryPage, String> {
    let items = take_array(&mut value, "items");
    let page: OrchestrationV2ThreadHistoryPage =
        serde_json::from_value(value).map_err(|e| format!("history page: {e}"))?;
    if page.id_table == Some(true) {
        return Err("history page uses a compact id table".into());
    }
    Ok(HistoryPage {
        items: decode_rows(items)?,
        messages: page.messages.unwrap_or_default(),
        subagents: page.subagents.unwrap_or_default(),
        has_more_history: page.has_more_history,
        next_cursor: page.next_cursor,
    })
}

/// Decodes one stream item. A kind this client does not know with a sequence only advances the
/// cursor; without one it is ignored (`Ok(None)`). A known kind that does not decode is an error
/// the sync driver treats as a stream defect (`threads.ts:1446-1450`).
pub fn decode_item(mut value: Value) -> Result<Option<ThreadItem>, String> {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match kind.as_str() {
        "synchronized" => Ok(Some(ThreadItem::Synchronized)),
        "snapshot" => {
            let projection = value
                .get_mut("projection")
                .ok_or("snapshot without projection")?;
            let turn_items = take_array(projection, "turnItems");
            let rows = take_array(projection, "visibleTurnItems");
            let snapshot: OrchestrationV2ThreadStreamItemSnapshot =
                serde_json::from_value(value).map_err(|e| format!("thread snapshot: {e}"))?;
            if snapshot.id_table == Some(true) {
                return Err("thread snapshot uses a compact id table".into());
            }
            let mut turn_items = decode_turn_items(turn_items)?;
            let rows = decode_rows(rows)?;
            if snapshot.turn_items_omit_local_visible == Some(true) {
                // `restoreLocalVisibleTurnItems` (`orchestrationV2BoundedSnapshot.ts:30-38`).
                let thread_id = &snapshot.projection.thread.id;
                let local: Vec<TurnItem> = rows
                    .iter()
                    .filter(|row| {
                        row.visibility == Visibility::Local || &row.source_thread_id == thread_id
                    })
                    .filter_map(|row| row.item.clone())
                    .collect();
                turn_items.splice(0..0, local);
            }
            Ok(Some(ThreadItem::Snapshot(Box::new(Snapshot {
                snapshot_sequence: snapshot.snapshot_sequence,
                has_more_history: snapshot.has_more_history,
                history_cursor: snapshot.history_cursor,
                latest_local_turn_ordinal: snapshot.latest_local_turn_ordinal,
                projection: Projection::from_parts(snapshot.projection, turn_items, rows),
            }))))
        }
        "event" => {
            match serde_json::from_value::<OrchestrationV2ThreadStreamItemEvent>(value.clone()) {
                Ok(item) => Ok(Some(ThreadItem::Event {
                    sequence: item.sequence,
                    event: Box::new(item.event),
                })),
                // The generated unknown-event type rejects every known tag, so a known event that
                // fails to decode is never mistaken for an unknown one.
                Err(known) => {
                    serde_json::from_value::<OrchestrationV2UnknownThreadStreamEvent>(value)
                        .map(|item| {
                            Some(ThreadItem::Unknown {
                                sequence: item.sequence,
                            })
                        })
                        .map_err(|_| format!("undecodable thread event: {known}"))
                }
            }
        }
        "text-delta" => serde_json::from_value::<TextDelta>(value)
            .map(|delta| Some(ThreadItem::TextDelta(delta)))
            .map_err(|e| format!("undecodable text delta: {e}")),
        _ => Ok(value
            .get("sequence")
            .and_then(Value::as_i64)
            .map(|sequence| ThreadItem::Unknown { sequence })),
    }
}

impl Projection {
    fn from_parts(
        wire: OrchestrationV2ThreadProjection,
        turn_items: Vec<TurnItem>,
        rows: Vec<PageRow>,
    ) -> Projection {
        let turn_items = Keyed::from_vec(turn_items);
        let rows = rows
            .into_iter()
            .map(|row| row_from_page(&turn_items, row, 0))
            .collect();
        Projection {
            thread: wire.thread,
            updated_at: wire.updated_at,
            messages: Keyed::from_vec(wire.messages),
            turn_items,
            rows: Keyed::from_vec(rows),
            runs: Keyed::from_vec(wire.runs),
            attempts: Keyed::from_vec(wire.attempts),
            plans: Keyed::from_vec(wire.plans),
            subagents: Keyed::from_vec(wire.subagents),
            nodes: Keyed::from_vec(wire.nodes),
            provider_sessions: Keyed::from_vec(wire.provider_sessions),
            provider_threads: Keyed::from_vec(wire.provider_threads),
            provider_turns: Keyed::from_vec(wire.provider_turns),
            runtime_requests: Keyed::from_vec(wire.runtime_requests),
            checkpoint_scopes: Keyed::from_vec(wire.checkpoint_scopes),
            checkpoints: Keyed::from_vec(wire.checkpoints),
            context_handoffs: Keyed::from_vec(wire.context_handoffs),
            context_transfers: Keyed::from_vec(wire.context_transfers),
            utf16: HashMap::new(),
        }
    }
}

fn row_from_page(turn_items: &Keyed<TurnItem>, row: PageRow, rev: u64) -> VisibleRow {
    let body = match row.item {
        None => RowBody::Unknown(row.unknown_type),
        Some(_)
            if row.visibility == Visibility::Local
                && turn_items.get(&row.source_item_id).is_some() =>
        {
            RowBody::Local
        }
        Some(item) => RowBody::Owned(Box::new(item)),
    };
    VisibleRow {
        source_item_id: row.source_item_id,
        source_thread_id: row.source_thread_id,
        visibility: row.visibility,
        body,
        rev,
    }
}

/// History cursor state (`ThreadHistoryMeta`, `threadHistoryMerge.ts:25-35`); gaps and seams are
/// not tracked because this client only loads from the top.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryMeta {
    pub history_cursor: Option<String>,
    pub has_more_history: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub expanded: bool,
    pub latest_local_turn_ordinal: Option<i64>,
}

/// What the sync driver must do after a batch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ThreadOutcome {
    pub changed: bool,
    /// A text delta did not match local state: resubscribe for a fresh snapshot, after
    /// `delay_ms` if set (`threads.ts:788-820`).
    pub resync: Option<u64>,
}

#[derive(Debug)]
pub struct ThreadState {
    pub thread_id: String,
    /// `None` until the first snapshot, and after deletion.
    pub projection: Option<Projection>,
    pub status: SyncStatus,
    pub error: Option<String>,
    pub history: HistoryMeta,
    sequence: i64,
    revision: u64,
    structure_version: u64,
    awaiting_completion: bool,
    force_snapshot: bool,
    resuming: bool,
    delta_resyncs: u32,
    catch_up: Vec<ThreadItem>,
    snapshot_generation: u64,
}

impl ThreadState {
    pub fn new(thread_id: impl Into<String>) -> Self {
        ThreadState {
            thread_id: thread_id.into(),
            projection: None,
            status: SyncStatus::Empty,
            error: None,
            history: HistoryMeta::default(),
            sequence: 0,
            revision: 0,
            structure_version: 0,
            awaiting_completion: false,
            force_snapshot: false,
            resuming: false,
            delta_resyncs: 0,
            catch_up: Vec::new(),
            snapshot_generation: 0,
        }
    }

    /// The last applied event-store sequence (the resume cursor).
    pub fn sequence(&self) -> i64 {
        self.sequence
    }

    /// Increments with every applied change; rows record it in [`VisibleRow::rev`].
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Increments when timeline rows are inserted, removed or reordered (not when a row's
    /// content changes), so a list view knows when it must re-splice instead of re-measure.
    pub fn structure_version(&self) -> u64 {
        self.structure_version
    }

    pub fn text_deltas_enabled(&self) -> bool {
        self.delta_resyncs < MAX_TEXT_DELTA_RESYNCS
    }

    /// Starts a subscription attempt (`makeSubscribeInput`, `threads.ts:1483-1603`). Held data
    /// resumes from its cursor unless a defect or resync forced a snapshot. Expanded frames only
    /// (D14): `acceptCompactIds` is never sent, nor any other body compaction.
    pub fn begin_attempt(&mut self) -> (OrchestrationV2SubscribeThreadInput, bool) {
        self.catch_up.clear();
        self.awaiting_completion = true;
        let can_resume = self.projection.is_some() && !self.force_snapshot;
        self.resuming = can_resume;
        let mut changed = false;
        if self.status != SyncStatus::Deleted {
            changed = self.status != SyncStatus::Synchronizing || self.error.is_some();
            self.status = SyncStatus::Synchronizing;
            self.error = None;
        }
        let input = OrchestrationV2SubscribeThreadInput {
            accept_bounded_snapshot: Some(true),
            accept_compact_ids: None,
            accept_compact_item_bodies: None,
            accept_compact_turn_items: None,
            accept_deduped_bodies: None,
            accept_deferred_turns: None,
            accept_deferred_work: None,
            accept_pruned_off_window_messages: None,
            accept_text_deltas: self.text_deltas_enabled().then_some(true),
            after_sequence: can_resume.then_some(self.sequence),
            request_completion_marker: Some(true),
            thread_id: self.thread_id.clone(),
        };
        (input, changed)
    }

    /// An attempt is open and has not sent its completion marker yet.
    pub fn awaiting_completion(&self) -> bool {
        self.awaiting_completion
    }

    /// Whether the current attempt resumed from a cursor (a defect then retries at once).
    pub fn resuming(&self) -> bool {
        self.resuming
    }

    /// A defect or an undecodable item: the next attempt loads a snapshot.
    pub fn force_snapshot(&mut self) {
        self.force_snapshot = true;
        self.resuming = false;
    }

    /// The connection dropped (`setDisconnected`, `threads.ts:454-460`).
    pub fn disconnected(&mut self) -> bool {
        self.awaiting_completion = false;
        self.catch_up.clear();
        let status = self.status_without_live_data();
        std::mem::replace(&mut self.status, status) != status
    }

    /// `setStreamError` (`threads.ts:461-471`).
    pub fn stream_error(&mut self, message: String) -> bool {
        self.awaiting_completion = false;
        self.status = self.status_without_live_data();
        self.error = Some(message);
        true
    }

    fn status_without_live_data(&self) -> SyncStatus {
        match (self.status, &self.projection) {
            (SyncStatus::Deleted, _) => SyncStatus::Deleted,
            (_, Some(_)) => SyncStatus::Stale,
            (_, None) => SyncStatus::Empty,
        }
    }

    fn bump(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    /// Receives one batch from the stream (`receiveItems`, `threads.ts:888-944`). While an
    /// attempt catches up, items are held until its completion marker so a replay renders once.
    pub fn receive(&mut self, items: Vec<ThreadItem>) -> ThreadOutcome {
        let mut outcome = ThreadOutcome::default();
        let completes = items
            .iter()
            .any(|item| matches!(item, ThreadItem::Synchronized));
        self.catch_up.extend(items);
        if self.catch_up.is_empty() {
            return outcome;
        }
        if !completes && self.awaiting_completion {
            if self.status == SyncStatus::Live {
                self.status = SyncStatus::Synchronizing;
                outcome.changed = true;
            }
            return outcome;
        }
        let items = std::mem::take(&mut self.catch_up);
        let mut live = !self.awaiting_completion;
        let mut events: Vec<ThreadItem> = Vec::new();
        let mut resync = None;
        for item in items {
            let batched = matches!(item, ThreadItem::Unknown { .. } | ThreadItem::TextDelta(_))
                || (matches!(item, ThreadItem::Event { .. }) && !item.is_deletion());
            if batched {
                events.push(item);
                continue;
            }
            let synchronized = matches!(item, ThreadItem::Synchronized);
            let (changed, mismatch) =
                self.apply_events(std::mem::take(&mut events), live, synchronized);
            outcome.changed |= changed;
            if mismatch {
                resync = Some(());
                break;
            }
            outcome.changed |= self.apply_item(item);
            if synchronized {
                live = true;
            }
        }
        if resync.is_none() {
            let (changed, mismatch) = self.apply_events(events, live, false);
            outcome.changed |= changed;
            if mismatch {
                resync = Some(());
            }
        }
        if resync.is_some() {
            self.awaiting_completion = true;
            self.delta_resyncs += 1;
            self.force_snapshot = true;
            let delay = (self.delta_resyncs > MAX_TEXT_DELTA_RESYNCS)
                .then(|| retry_delay_ms(250, self.delta_resyncs - MAX_TEXT_DELTA_RESYNCS - 1));
            outcome.resync = Some(delay.unwrap_or(0));
        }
        outcome
    }

    /// Snapshot, completion marker, or deletion (`applyItemLocked`, `threads.ts:840-874`).
    fn apply_item(&mut self, item: ThreadItem) -> bool {
        match item {
            ThreadItem::Synchronized => {
                self.awaiting_completion = false;
                if self.projection.is_some()
                    && self.status != SyncStatus::Deleted
                    && self.status != SyncStatus::Live
                    && self.error.is_none()
                {
                    self.status = SyncStatus::Live;
                    return true;
                }
                false
            }
            ThreadItem::Snapshot(snapshot) => {
                self.install(*snapshot);
                true
            }
            other => {
                self.apply_events(vec![other], !self.awaiting_completion, false)
                    .0
            }
        }
    }

    fn install(&mut self, snapshot: Snapshot) {
        self.force_snapshot = false;
        self.sequence = snapshot.snapshot_sequence;
        let progressive = snapshot.history_cursor.is_some()
            || snapshot.has_more_history.is_some()
            || snapshot.latest_local_turn_ordinal.is_some();
        // `historyMetaFromSnapshot` (`threads.ts:124-138`) or a reset (`setThread`).
        self.history = if progressive {
            HistoryMeta {
                history_cursor: snapshot.history_cursor.flatten(),
                has_more_history: snapshot.has_more_history.unwrap_or(false),
                latest_local_turn_ordinal: snapshot.latest_local_turn_ordinal.flatten(),
                ..HistoryMeta::default()
            }
        } else {
            HistoryMeta::default()
        };
        let rev = self.bump();
        let mut projection = snapshot.projection;
        for i in 0..projection.rows.len() {
            projection.rows.at_mut(i).rev = rev;
        }
        self.projection = Some(projection);
        self.structure_version += 1;
        self.snapshot_generation += 1;
        self.status = if self.error.is_some() {
            SyncStatus::Stale
        } else if self.awaiting_completion {
            SyncStatus::Synchronizing
        } else {
            SyncStatus::Live
        };
    }

    fn set_deleted(&mut self) {
        self.awaiting_completion = false;
        self.projection = None;
        self.status = SyncStatus::Deleted;
        self.error = None;
        self.history = HistoryMeta::default();
        self.structure_version += 1;
        self.snapshot_generation += 1;
    }

    fn partial(&self) -> Option<Option<i64>> {
        (self.history.has_more_history || self.history.history_cursor.is_some())
            .then_some(self.history.latest_local_turn_ordinal)
    }

    /// Applies sequenced items (`applyEventsLocked`, `threads.ts:575-838`). Items at or below the
    /// cursor were already applied and are skipped. Returns (changed, text-delta mismatch).
    fn apply_events(
        &mut self,
        items: Vec<ThreadItem>,
        live: bool,
        complete_catch_up: bool,
    ) -> (bool, bool) {
        let mut seen = self.sequence;
        let fresh: Vec<ThreadItem> = items
            .into_iter()
            .filter(|item| match item.sequence() {
                Some(sequence) if sequence > seen => {
                    seen = sequence;
                    true
                }
                _ => false,
            })
            .collect();
        if fresh.is_empty() {
            return (false, false);
        }
        let live_after_batch = live || complete_catch_up;
        let initial_status = self.status;
        let mut committed = self.sequence;
        let mut applied = false;
        let mut mismatch = false;
        let mut deleted = false;
        for item in fresh {
            let sequence = item.sequence().unwrap_or(committed);
            match item {
                ThreadItem::Unknown { .. } => committed = sequence,
                ThreadItem::TextDelta(delta) => {
                    if self.status == SyncStatus::Deleted {
                        committed = sequence;
                        continue;
                    }
                    if !self.apply_text_delta(&delta) {
                        mismatch = true;
                        break;
                    }
                    committed = sequence;
                    applied = true;
                    self.error = None;
                }
                ThreadItem::Event { event, .. } => {
                    committed = sequence;
                    if self.status == SyncStatus::Deleted {
                        continue;
                    }
                    if event_type(&event) == "thread.deleted" {
                        deleted = true;
                        break;
                    }
                    if self.apply_event(*event) {
                        applied = true;
                        self.error = None;
                    }
                }
                ThreadItem::Synchronized | ThreadItem::Snapshot(_) => unreachable!("not sequenced"),
            }
        }
        let advanced = committed != self.sequence;
        self.sequence = committed;
        if mismatch {
            if initial_status == SyncStatus::Live || applied {
                self.status = SyncStatus::Synchronizing;
            }
            return (applied || advanced || self.status != initial_status, true);
        }
        if deleted {
            self.set_deleted();
            return (true, false);
        }
        if applied && self.projection.is_some() {
            self.status = if live_after_batch {
                SyncStatus::Live
            } else {
                SyncStatus::Synchronizing
            };
            return (true, false);
        }
        (advanced, false)
    }

    /// One domain event (`applyOrchestrationV2ProjectionEvent`,
    /// `orchestrationV2Projection.ts:318-525`). Returns whether anything changed.
    fn apply_event(&mut self, event: Event) -> bool {
        let partial = self.partial();
        let rev = self.revision + 1;
        let Some(p) = self.projection.as_mut() else {
            return false;
        };
        let event_thread = event_thread_id(&event);
        if event_thread != p.thread.id {
            return false;
        }
        let mut structure = false;
        let changed = match event {
            Event::Case0(e) => {
                p.thread = e.payload;
                p.updated_at = e.occurred_at;
                true
            }
            Event::Case1(e) => {
                let tag = serde_json::to_value(&e.type_).ok();
                let tag = tag.as_ref().and_then(Value::as_str).unwrap_or("");
                match tag {
                    "thread.active-reordered"
                    | "thread.pull-request-synced"
                    | "thread.issue-synced" => {
                        p.updated_at = e.payload.updated_at.clone();
                    }
                    "thread.visited"
                    | "thread.tags-updated"
                    | "thread.tool-overrides-updated"
                    | "thread.marked-unread" => {}
                    _ => p.updated_at = e.occurred_at,
                }
                p.thread = e.payload;
                true
            }
            // PR link chains are not rendered in Phase 1 (`applyThreadPullRequestLinkUpdate`).
            Event::Case2(_) => false,
            Event::Case3(e) => {
                p.thread.last_visited_at = e.payload.last_visited_at;
                if e.payload.opens.is_some() {
                    p.thread.opens = e.payload.opens;
                }
                true
            }
            Event::Case4(e) => {
                p.updated_at = e.occurred_at;
                structure = upsert_run(p, e.payload, rev);
                true
            }
            Event::Case5(e) => {
                p.updated_at = e.occurred_at;
                structure = upsert_run(p, e.payload, rev);
                true
            }
            Event::Case6(e) => {
                p.updated_at = e.occurred_at;
                if let Some(run) = p.runs.get_mut(&e.payload.run_id) {
                    run.restart_cancelled_background_work =
                        Some(Some(e.payload.restart_cancelled_background_work));
                }
                true
            }
            Event::Case7(e) => {
                p.updated_at = e.occurred_at;
                if let Some(run) = p.runs.get_mut(&e.payload.run_id) {
                    run.output = Some(Some(e.payload.output));
                }
                true
            }
            Event::Case8(e) => {
                p.updated_at = e.occurred_at;
                p.attempts.upsert(e.payload);
                structure = remove_hidden_rows(p);
                true
            }
            Event::Case9(e) => {
                p.updated_at = e.occurred_at;
                p.attempts.upsert(e.payload);
                structure = remove_hidden_rows(p);
                true
            }
            Event::Case10(e) => {
                p.updated_at = e.occurred_at;
                p.nodes.upsert(e.payload);
                true
            }
            Event::Case11(e) => {
                p.updated_at = e.occurred_at;
                p.subagents.upsert(e.payload);
                true
            }
            Event::Case12(e) => {
                p.updated_at = e.occurred_at;
                p.provider_sessions.upsert(e.payload);
                true
            }
            Event::Case13(e) => {
                p.updated_at = e.occurred_at;
                p.provider_sessions.remove(&e.payload.provider_session_id);
                true
            }
            Event::Case14(e) => {
                p.updated_at = e.occurred_at;
                if e.payload.app_thread_id.as_deref() == Some(p.thread.id.as_str())
                    && !is_queued_provider_thread_placeholder(&e.payload)
                {
                    p.thread.active_provider_thread_id = Some(e.payload.id.clone());
                }
                p.provider_threads.upsert(e.payload);
                true
            }
            Event::Case15(e) => {
                p.updated_at = e.occurred_at;
                let mut turn = e.payload;
                if !matches!(turn.token_usage, Some(Some(_)))
                    && let Some(known) = p
                        .provider_turns
                        .get(&turn.id)
                        .and_then(|t| t.token_usage.clone().flatten())
                {
                    turn.token_usage = Some(Some(known));
                }
                p.provider_turns.upsert(turn);
                true
            }
            Event::Case16(e) => {
                p.updated_at = e.occurred_at;
                p.runtime_requests.upsert(e.payload);
                true
            }
            Event::Case17(e) => {
                p.updated_at = e.occurred_at;
                p.forget_text(TextKind::Message, &e.payload.id);
                p.messages.upsert(e.payload);
                true
            }
            Event::Case18(e) => match apply_turn_item(p, e.payload, e.occurred_at, partial, rev) {
                TurnItemApplied::Dropped => false,
                TurnItemApplied::Applied {
                    structure: s,
                    ordinal,
                } => {
                    structure = s;
                    if let Some(watermark) = partial
                        && watermark.is_none_or(|w| ordinal > w)
                    {
                        self.history.latest_local_turn_ordinal = Some(ordinal);
                    }
                    true
                }
            },
            Event::Case19(e) => {
                p.updated_at = e.occurred_at;
                p.forget_text(TextKind::Plan, HasId::id(&e.payload));
                p.plans.upsert(e.payload);
                true
            }
            Event::Case20(e) => {
                p.updated_at = e.occurred_at;
                p.checkpoint_scopes.upsert(e.payload);
                true
            }
            Event::Case21(e) => {
                p.updated_at = e.occurred_at;
                p.checkpoints.upsert(e.payload);
                true
            }
            Event::Case22(e) => {
                p.updated_at = e.occurred_at;
                true
            }
            Event::Case23(e) => {
                p.updated_at = e.occurred_at;
                p.context_handoffs.upsert(e.payload);
                true
            }
            Event::Case24(e) => {
                p.updated_at = e.occurred_at;
                p.context_transfers.upsert(e.payload);
                true
            }
            Event::Case25(e) => {
                p.updated_at = e.occurred_at;
                p.context_transfers.upsert(e.payload);
                true
            }
        };
        if changed {
            self.revision = rev;
            if structure {
                self.structure_version += 1;
            }
        }
        changed
    }

    /// A streamed text chunk (`applyOrchestrationV2ThreadTextDelta`,
    /// `orchestrationV2Projection.ts:527-710`). Validates the whole delta before mutating, so a
    /// mismatch leaves state untouched; returns false to request a resync.
    fn apply_text_delta(&mut self, delta: &TextDelta) -> bool {
        let partial = self.partial();
        let rev = self.revision + 1;
        let Some(p) = self.projection.as_mut() else {
            return false;
        };
        let d = text_delta_parts(delta);
        let offset = d.offset as usize;
        let mirror = match delta {
            TextDelta::Message {
                id,
                mirror_item_id,
                done,
                updated_at,
                mirror_updated_at,
                occurred_at,
                ..
            } => {
                let Some(message) = p.messages.get(id) else {
                    return false;
                };
                if !message.streaming {
                    return false;
                }
                if cached_utf16(&mut p.utf16, TextKind::Message, id, &message.text) != offset {
                    return false;
                }
                let message_updated_at = updated_at.clone().unwrap_or_else(|| occurred_at.clone());
                let mirror = match mirror_item_id {
                    Some(item_id) => {
                        let ok = check_item_delta(p, item_id, Expected::Assistant(id), offset);
                        if !ok {
                            return false;
                        }
                        Some((
                            item_id.clone(),
                            mirror_updated_at
                                .clone()
                                .unwrap_or_else(|| message_updated_at.clone()),
                            *done == Some(true),
                        ))
                    }
                    None => None,
                };
                let message = p.messages.get_mut(id).expect("checked");
                message.text.push_str(&delta_chunk(delta));
                message.updated_at = message_updated_at;
                if *done == Some(true) {
                    message.streaming = false;
                }
                bump_utf16(p, TextKind::Message, id, &d.chunk_utf16);
                mirror
            }
            TextDelta::TurnItem {
                id,
                done,
                updated_at,
                occurred_at,
                ..
            } => {
                if !check_item_delta(p, id, Expected::Any, offset) {
                    return false;
                }
                Some((
                    id.clone(),
                    updated_at.clone().unwrap_or_else(|| occurred_at.clone()),
                    *done == Some(true),
                ))
            }
            TextDelta::Plan {
                id,
                mirror_item_id,
                mirror_updated_at,
                occurred_at,
                ..
            } => {
                let markdown = match p.plans.get(id) {
                    Some(OrchestrationV2PlanArtifact::ProposedPlan {
                        markdown,
                        status: PlanStatus::Draft | PlanStatus::Active,
                        ..
                    }) => markdown,
                    _ => return false,
                };
                if cached_utf16(&mut p.utf16, TextKind::Plan, id, markdown) != offset {
                    return false;
                }
                let mirror = match mirror_item_id {
                    Some(item_id) => {
                        if !check_item_delta(p, item_id, Expected::Plan(id), offset) {
                            return false;
                        }
                        Some((
                            item_id.clone(),
                            mirror_updated_at
                                .clone()
                                .unwrap_or_else(|| occurred_at.clone()),
                            false,
                        ))
                    }
                    None => None,
                };
                if let Some(OrchestrationV2PlanArtifact::ProposedPlan { markdown, .. }) =
                    p.plans.get_mut(id)
                {
                    markdown.push_str(&delta_chunk(delta));
                }
                bump_utf16(p, TextKind::Plan, id, &d.chunk_utf16);
                mirror
            }
        };
        p.updated_at = d.occurred_at.clone();
        let mut structure = false;
        if let Some((item_id, updated_at, done)) = mirror {
            structure = append_item_text(
                p,
                &item_id,
                &delta_chunk(delta),
                d.chunk_utf16,
                updated_at,
                done,
                partial,
                rev,
            );
        }
        self.revision = rev;
        if structure {
            self.structure_version += 1;
        }
        true
    }

    /// Starts a top-of-history load; returns the cursor to fetch, or `None` when there is
    /// nothing older or a load is running (`loadEarlier`, `threads.ts:1009-1034`).
    pub fn begin_history_load(&mut self) -> Option<(String, u64)> {
        if self.projection.is_none() || self.status == SyncStatus::Deleted || self.history.loading {
            return None;
        }
        let cursor = self.history.history_cursor.clone()?;
        if !self.history.has_more_history {
            return None;
        }
        self.history.loading = true;
        self.history.error = None;
        Some((cursor, self.snapshot_generation))
    }

    /// A cancelled fetch must not clear a newer snapshot's in-flight load.
    pub fn cancel_history_load(&mut self, cursor: &str, generation: u64) -> bool {
        generation == self.snapshot_generation
            && self.history.history_cursor.as_deref() == Some(cursor)
            && std::mem::take(&mut self.history.loading)
    }

    pub fn history_load_failed(&mut self, cursor: &str, generation: u64, message: String) -> bool {
        if generation != self.snapshot_generation
            || self.history.history_cursor.as_deref() != Some(cursor)
        {
            return false;
        }
        self.history.loading = false;
        self.history.error = Some(message);
        true
    }

    /// Merges a page of older turns in front (`threads.ts:1237-1307`; `applyThreadHistoryPage`,
    /// `threadStream.ts:97-105`). A snapshot since the request replaced the thread and its
    /// cursor, so a stale page is dropped.
    pub fn apply_history_page(&mut self, cursor: &str, generation: u64, page: HistoryPage) -> bool {
        if generation != self.snapshot_generation
            || self.history.history_cursor.as_deref() != Some(cursor)
        {
            return false;
        }
        let rev = self.bump();
        let Some(p) = self.projection.as_mut() else {
            return false;
        };
        merge_older_history(p, &page.items, rev);
        merge_older_subagents(p, page.subagents);
        merge_older_messages(p, page.messages);
        merge_restored_history_messages(p, &page.items);
        // `applyHistoryPageMeta` (`threadHistoryMerge.ts:589-609`).
        self.history = HistoryMeta {
            history_cursor: if page.has_more_history {
                page.next_cursor
            } else {
                None
            },
            has_more_history: page.has_more_history,
            loading: false,
            error: None,
            expanded: true,
            latest_local_turn_ordinal: self.history.latest_local_turn_ordinal,
        };
        if self.awaiting_completion && self.status == SyncStatus::Live {
            self.status = SyncStatus::Synchronizing;
        }
        self.structure_version += 1;
        true
    }
}

/// `subscriptionRetryDelay` (`rpc/client.ts:152-155`): base·2^n, capped at 30 s.
pub(crate) fn retry_delay_ms(base_ms: u64, retries: u32) -> u64 {
    base_ms.saturating_mul(1u64 << retries.min(20)).min(30_000)
}

fn event_thread_id(event: &Event) -> &str {
    macro_rules! thread_id {
        ($($case:ident),*) => {
            match event { $(Event::$case(e) => &e.thread_id,)* }
        };
    }
    thread_id!(
        Case0, Case1, Case2, Case3, Case4, Case5, Case6, Case7, Case8, Case9, Case10, Case11,
        Case12, Case13, Case14, Case15, Case16, Case17, Case18, Case19, Case20, Case21, Case22,
        Case23, Case24, Case25
    )
}

pub(crate) fn event_type(event: &Event) -> String {
    macro_rules! tag {
        ($($case:ident),*) => {
            match event { $(Event::$case(e) => serde_json::to_value(&e.type_),)* }
        };
    }
    tag!(
        Case0, Case1, Case2, Case3, Case4, Case5, Case6, Case7, Case8, Case9, Case10, Case11,
        Case12, Case13, Case14, Case15, Case16, Case17, Case18, Case19, Case20, Case21, Case22,
        Case23, Case24, Case25
    )
    .ok()
    .and_then(|v| v.as_str().map(str::to_owned))
    .unwrap_or_default()
}

struct DeltaParts {
    sequence: i64,
    offset: i64,
    occurred_at: String,
    chunk_utf16: usize,
}

fn delta_chunk(delta: &TextDelta) -> String {
    match delta {
        TextDelta::Message { chunk, .. }
        | TextDelta::TurnItem { chunk, .. }
        | TextDelta::Plan { chunk, .. } => chunk.clone(),
    }
}

fn text_delta_parts(delta: &TextDelta) -> DeltaParts {
    match delta {
        TextDelta::Message {
            sequence,
            offset,
            occurred_at,
            chunk,
            ..
        }
        | TextDelta::TurnItem {
            sequence,
            offset,
            occurred_at,
            chunk,
            ..
        }
        | TextDelta::Plan {
            sequence,
            offset,
            occurred_at,
            chunk,
            ..
        } => DeltaParts {
            sequence: *sequence,
            offset: *offset,
            occurred_at: occurred_at.clone(),
            chunk_utf16: chunk.encode_utf16().count(),
        },
    }
}

fn bump_utf16(p: &mut Projection, kind: TextKind, id: &str, added: &usize) {
    if let Some(len) = p.utf16.get_mut(&(kind, id.to_owned())) {
        *len += added;
    }
}

enum Expected<'a> {
    Any,
    Assistant(&'a str),
    Plan(&'a str),
}

/// The preconditions of `applyTurnItemTextDelta` (`orchestrationV2Projection.ts:541-574`).
fn check_item_delta(
    p: &mut Projection,
    item_id: &str,
    expected: Expected<'_>,
    offset: usize,
) -> bool {
    let Some(item) = p.turn_items.get(item_id) else {
        return false;
    };
    let (text, streaming, running) = match (item, &expected) {
        (
            TurnItem::AssistantMessage {
                text,
                streaming,
                status,
                message_id,
                ..
            },
            Expected::Any,
        )
        | (
            TurnItem::AssistantMessage {
                text,
                streaming,
                status,
                message_id,
                ..
            },
            Expected::Assistant(_),
        ) => {
            if let Expected::Assistant(record) = expected
                && message_id != record
            {
                return false;
            }
            (text, *streaming, is_running(status))
        }
        (
            TurnItem::Reasoning {
                text,
                streaming,
                status,
                ..
            },
            Expected::Any,
        ) => (text, *streaming, is_running(status)),
        (
            TurnItem::ProposedPlan {
                markdown,
                streaming,
                status,
                plan_id,
                ..
            },
            Expected::Any | Expected::Plan(_),
        ) => {
            if let Expected::Plan(record) = expected
                && plan_id != record
            {
                return false;
            }
            (markdown, *streaming, is_running(status))
        }
        _ => return false,
    };
    if !streaming || !running {
        return false;
    }
    cached_utf16(&mut p.utf16, TextKind::Item, item_id, text) == offset
}

/// JS string offsets count UTF-16 code units; the count is cached per streaming entity.
fn cached_utf16(
    cache: &mut HashMap<(TextKind, String), usize>,
    kind: TextKind,
    id: &str,
    text: &str,
) -> usize {
    if let Some(len) = cache.get(&(kind, id.to_owned())) {
        return *len;
    }
    let len = text.encode_utf16().count();
    cache.insert((kind, id.to_owned()), len);
    len
}

fn is_running(status: &OrchestrationV2TurnItemStatus) -> bool {
    matches!(status, OrchestrationV2TurnItemStatus::Running)
}

/// Appends to a checked item and refreshes its row. Returns whether the row structure changed.
#[allow(clippy::too_many_arguments)]
fn append_item_text(
    p: &mut Projection,
    item_id: &str,
    chunk: &str,
    chunk_utf16: usize,
    updated_at: String,
    done: bool,
    partial: Option<Option<i64>>,
    rev: u64,
) -> bool {
    let Some(item) = p.turn_items.get_mut(item_id) else {
        return false;
    };
    match item {
        TurnItem::AssistantMessage {
            text,
            status,
            streaming,
            completed_at,
            updated_at: at,
            ..
        }
        | TurnItem::Reasoning {
            text,
            status,
            streaming,
            completed_at,
            updated_at: at,
            ..
        } => {
            text.push_str(chunk);
            if done {
                *status = OrchestrationV2TurnItemStatus::Completed;
                *streaming = false;
                *completed_at = Some(updated_at.clone());
            }
            *at = updated_at;
        }
        TurnItem::ProposedPlan {
            markdown,
            status,
            streaming,
            completed_at,
            updated_at: at,
            ..
        } => {
            markdown.push_str(chunk);
            if done {
                *status = OrchestrationV2TurnItemStatus::Completed;
                *streaming = false;
                *completed_at = Some(updated_at.clone());
            }
            *at = updated_at;
        }
        _ => return false,
    }
    bump_utf16(p, TextKind::Item, item_id, &chunk_utf16);
    refresh_row(p, item_id, None, partial, rev)
}

/// After an item changed: show or hide its row (`orchestrationV2Projection.ts:506-511,603-608`).
fn refresh_row(
    p: &mut Projection,
    item_id: &str,
    previous_ordinal: Option<i64>,
    partial: Option<Option<i64>>,
    rev: u64,
) -> bool {
    let Some(item) = p.turn_items.get(item_id) else {
        return false;
    };
    if is_visible(p, item) {
        upsert_visible_row(p, item_id, previous_ordinal, partial, rev)
    } else {
        p.rows.remove(item_id).is_some()
    }
}

enum TurnItemApplied {
    Dropped,
    Applied { structure: bool, ordinal: i64 },
}

/// `turn-item.updated` (`orchestrationV2Projection.ts:467-512`).
fn apply_turn_item(
    p: &mut Projection,
    mut payload: TurnItem,
    occurred_at: String,
    partial: Option<Option<i64>>,
    rev: u64,
) -> TurnItemApplied {
    let id = TurnItemExt::id(&payload).to_owned();
    let previous = p.turn_items.get(&id);
    if let Some(deferred) = previous.and_then(|item| item.deferred_work().cloned()) {
        *payload.deferred_work_mut() = Some(deferred);
    }
    // Keep already-streamed reasoning on screen while `textOmitted` triggers the final fetch.
    if let (
        TurnItem::Reasoning {
            text_omitted: Some(true),
            text,
            ..
        },
        Some(TurnItem::Reasoning {
            text_omitted: prev_omitted,
            text: prev_text,
            ..
        }),
    ) = (&mut payload, previous)
        && *prev_omitted != Some(true)
        && prev_text.len() > text.len()
        && reasoning_preview_matches(text, prev_text)
    {
        *text = prev_text.clone();
    }
    if let Some(watermark) = partial
        && previous.is_none()
        && should_drop_missing_partial_item(p, &payload, watermark)
    {
        return TurnItemApplied::Dropped;
    }
    let interrupt_involved = matches!(payload, TurnItem::RunInterruptRequest { .. })
        || matches!(previous, Some(TurnItem::RunInterruptRequest { .. }));
    let previous_ordinal = previous.map(TurnItemExt::ordinal);
    let ordinal = payload.ordinal();
    p.forget_text(TextKind::Item, &id);
    p.turn_items.upsert(payload);
    p.updated_at = occurred_at;
    let mut structure = false;
    if interrupt_involved {
        structure |= remove_hidden_rows(p);
    }
    structure |= refresh_row(p, &id, previous_ordinal, partial, rev);
    if let Some(row) = p.rows.get_mut(&id) {
        row.rev = rev;
    }
    TurnItemApplied::Applied { structure, ordinal }
}

fn reasoning_preview_matches(preview: &str, text: &str) -> bool {
    let collapse = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = preview.strip_suffix('…').unwrap_or(preview);
    collapse(text).starts_with(&collapse(preview))
}

fn is_queued_provider_thread_placeholder(thread: &OrchestrationV2ProviderThread) -> bool {
    matches!(
        thread.status,
        OrchestrationV2ProviderThreadStatus::NotLoaded
    ) && thread.first_run_ordinal.is_none()
        && thread.native_thread_ref.is_none()
        && thread.provider_session_id.is_none()
}

fn is_held_run(run: &OrchestrationV2Run) -> bool {
    matches!(run.status, OrchestrationV2RunStatus::Queued)
        || (matches!(run.status, OrchestrationV2RunStatus::Cancelled) && run.started_at.is_none())
}

/// `isOrchestrationV2TurnItemVisible` (`orchestrationV2Timeline.ts:51-81`), with run lookups by id.
fn is_visible(p: &Projection, item: &TurnItem) -> bool {
    let run = item.run_id().and_then(|id| p.runs.get(id));
    if run.is_some_and(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack)) {
        return false;
    }
    if item.is_queued_user_input() && run.is_some_and(is_held_run) {
        return false;
    }
    !is_superseded_interrupt(p, item)
}

fn is_superseded_interrupt(p: &Projection, item: &TurnItem) -> bool {
    let (TurnItem::RunInterruptResult { .. }, Some(run_id), Some(node_id)) =
        (item, item.run_id(), item.node_id())
    else {
        return false;
    };
    let superseded = p.attempts.iter().any(|a| {
        a.run_id == run_id
            && a.root_node_id == node_id
            && matches!(a.status, OrchestrationV2RunAttemptStatus::Superseded)
    });
    if !superseded {
        return false;
    }
    !p.turn_items.iter().any(|candidate| {
        matches!(candidate, TurnItem::RunInterruptRequest { .. })
            && !matches!(candidate.status(), OrchestrationV2TurnItemStatus::Cancelled)
            && candidate.run_id() == Some(run_id)
    })
}

/// `activeVisibleTurnItems` (`orchestrationV2Projection.ts:119-139`). Skips the row pass when
/// no run is rolled back or held and no attempt is superseded, as the TS visibility factory does.
fn remove_hidden_rows(p: &mut Projection) -> bool {
    let any_hidden = p
        .runs
        .iter()
        .any(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack) || is_held_run(run))
        || p.attempts
            .iter()
            .any(|a| matches!(a.status, OrchestrationV2RunAttemptStatus::Superseded));
    if !any_hidden {
        return false;
    }
    let hidden: HashSet<String> = p
        .rows
        .iter()
        .filter(|row| row.visibility == Visibility::Local)
        .filter_map(|row| p.row_item(row))
        .filter(|item| !is_visible(p, item))
        .map(|item| TurnItemExt::id(item).to_owned())
        .collect();
    if hidden.is_empty() {
        return false;
    }
    p.rows.retain(|row| {
        !(row.visibility == Visibility::Local && hidden.contains(&row.source_item_id))
    })
}

/// `run.created` / `run.updated` (`orchestrationV2Projection.ts:369-384`).
fn upsert_run(p: &mut Projection, mut run: OrchestrationV2Run, rev: u64) -> bool {
    let known = p.runs.get(&run.id);
    let was_queued = known.is_some_and(|k| matches!(k.status, OrchestrationV2RunStatus::Queued));
    if run.output.is_none()
        && let Some(output) = known.and_then(|k| k.output.clone())
    {
        run.output = Some(output);
    }
    let leaves_queue = was_queued && !matches!(run.status, OrchestrationV2RunStatus::Queued);
    let run_id = run.id.clone();
    p.runs.upsert(run);
    let mut structure = remove_hidden_rows(p);
    if leaves_queue {
        structure |= restore_queued_user_items(p, &run_id, rev);
    }
    structure
}

/// `restoreQueuedUserItems` (`orchestrationV2Projection.ts:281-302`).
fn restore_queued_user_items(p: &mut Projection, run_id: &str, rev: u64) -> bool {
    let ids: Vec<String> = p
        .turn_items
        .iter()
        .filter(|item| {
            item.run_id() == Some(run_id) && item.is_queued_user_input() && is_visible(p, item)
        })
        .map(|item| TurnItemExt::id(item).to_owned())
        .collect();
    let mut structure = false;
    for id in ids {
        structure |= upsert_visible_row(p, &id, None, None, rev);
    }
    structure
}

fn local_ordinal(p: &Projection, row: &VisibleRow) -> Option<(i64, String)> {
    if row.visibility != Visibility::Local {
        return None;
    }
    p.row_item(row)
        .map(|item| (item.ordinal(), row.source_item_id.clone()))
}

/// `upsertVisibleTurnItem` (`orchestrationV2Projection.ts:211-275`). Local rows are kept in
/// (ordinal, id) order, so the insertion point is found scanning back from the newest row; a
/// streamed item lands at the end in O(1). Returns whether rows were inserted or moved.
/// `previous_ordinal` is the replaced item's ordinal: a local row's item is already the new one.
fn upsert_visible_row(
    p: &mut Projection,
    item_id: &str,
    previous_ordinal: Option<i64>,
    partial: Option<Option<i64>>,
    rev: u64,
) -> bool {
    let Some(item) = p.turn_items.get(item_id) else {
        return false;
    };
    let ordinal = item.ordinal();
    let thread_id = item.thread_id().to_owned();
    let index = p.rows.position(item_id);
    if let Some(i) = index {
        let row = p.rows.at(i);
        let same_slot = row.visibility == Visibility::Local
            && row.source_thread_id == thread_id
            && match row.body {
                RowBody::Local => previous_ordinal.unwrap_or(ordinal) == ordinal,
                _ => p
                    .row_item(row)
                    .is_some_and(|prev| prev.ordinal() == ordinal),
            };
        if same_slot {
            let row = p.rows.at_mut(i);
            row.body = RowBody::Local;
            row.rev = rev;
            return false;
        }
    } else if let Some(watermark) = partial
        && should_drop_missing_partial_item(p, item, watermark)
    {
        return false;
    }
    let key = (ordinal, item_id.to_owned());
    let mut insertion = p.rows.len();
    for candidate in (0..p.rows.len()).rev() {
        if Some(candidate) == index {
            continue;
        }
        match local_ordinal(p, p.rows.at(candidate)) {
            Some(other) if other > key => insertion = candidate,
            Some(_) => break,
            None => {}
        }
    }
    if let Some(i) = index {
        p.rows.remove(item_id);
        if i < insertion {
            insertion -= 1;
        }
    }
    p.rows.insert(
        insertion,
        VisibleRow {
            source_item_id: item_id.to_owned(),
            source_thread_id: thread_id,
            visibility: Visibility::Local,
            body: RowBody::Local,
            rev,
        },
    );
    true
}

const UNFINISHED_RUN: fn(&OrchestrationV2RunStatus) -> bool = |status| {
    matches!(
        status,
        OrchestrationV2RunStatus::Preparing
            | OrchestrationV2RunStatus::Queued
            | OrchestrationV2RunStatus::Starting
            | OrchestrationV2RunStatus::Running
            | OrchestrationV2RunStatus::Waiting
    )
};

/// `shouldDropMissingPartialTurnItem` (`orchestrationV2Projection.ts:162-209`): in a bounded
/// window, an unseen item at or below the window is unloaded history, not news.
fn should_drop_missing_partial_item(
    p: &Projection,
    item: &TurnItem,
    watermark: Option<i64>,
) -> bool {
    let id = TurnItemExt::id(item);
    if p.rows.get(id).is_some() {
        return false;
    }
    if let Some(run_id) = item.run_id() {
        if p.runs
            .get(run_id)
            .is_some_and(|run| UNFINISHED_RUN(&run.status))
        {
            return false;
        }
        let ordinal = item.ordinal();
        if p.rows.iter().any(|row| {
            row.visibility == Visibility::Local
                && p.row_item(row)
                    .is_some_and(|r| r.run_id() == Some(run_id) && r.ordinal() <= ordinal)
        }) {
            return false;
        }
    }
    if watermark.is_some_and(|w| item.ordinal() <= w) {
        return true;
    }
    let oldest = p
        .rows
        .iter()
        .filter_map(|row| local_ordinal(p, row))
        .map(|(o, _)| o)
        .next();
    oldest.is_some_and(|o| item.ordinal() < o)
}

fn row_key(source_thread_id: &str, source_item_id: &str) -> String {
    format!("{source_thread_id}:{source_item_id}")
}

/// `mergeOlderHistoryIntoProjection` without work anchors or gaps
/// (`threadHistoryMerge.ts:151-284`), then `interleavePage` (`:101-129`).
fn merge_older_history(p: &mut Projection, older: &[PageRow], rev: u64) {
    if older.is_empty() {
        return;
    }
    let current: HashSet<String> = p
        .rows
        .iter()
        .map(|r| row_key(&r.source_thread_id, &r.source_item_id))
        .collect();
    let rolled_back: HashSet<&str> = p
        .runs
        .iter()
        .filter(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack))
        .map(|run| run.id.as_str())
        .collect();
    let mut page_keys: HashSet<String> = HashSet::new();
    let mut page: Vec<(String, Option<PageRow>)> = Vec::new();
    let mut added_items: Vec<TurnItem> = Vec::new();
    let mut added_ids: HashSet<String> = HashSet::new();
    for page_row in older {
        let key = row_key(&page_row.source_thread_id, &page_row.source_item_id);
        if page_keys.contains(&key) {
            continue;
        }
        let held = current.contains(&key);
        let own =
            page_row.visibility == Visibility::Local || page_row.source_thread_id == p.thread.id;
        if !held && own {
            if let Some(current_item) = p.turn_items.get(&page_row.source_item_id) {
                let request = matches!(
                    current_item,
                    TurnItem::RunInterruptRequest { .. }
                        | TurnItem::ApprovalRequest { .. }
                        | TurnItem::UserInputRequest { .. }
                );
                if !request || !is_visible(p, current_item) {
                    continue;
                }
            }
            let run = page_row.item.as_ref().and_then(|i| i.run_id());
            if run.is_some_and(|r| rolled_back.contains(r)) {
                continue;
            }
        }
        page_keys.insert(key.clone());
        if held {
            page.push((key, None));
        } else {
            if own
                && let Some(item) = &page_row.item
                && p.turn_items.get(&page_row.source_item_id).is_none()
                && added_ids.insert(page_row.source_item_id.clone())
            {
                added_items.push(item.clone());
            }
            page.push((key, Some(page_row.clone())));
        }
    }
    if page.is_empty() {
        return;
    }
    for item in added_items {
        p.turn_items.upsert(item);
    }
    let mut old_rows: Vec<Option<VisibleRow>> = std::mem::take(&mut p.rows)
        .into_vec()
        .into_iter()
        .map(Some)
        .collect();
    let current_index: HashMap<String, usize> = old_rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let r = r.as_ref().expect("fresh");
            (row_key(&r.source_thread_id, &r.source_item_id), i)
        })
        .collect();
    let mut merged: Vec<VisibleRow> = Vec::with_capacity(old_rows.len() + page.len());
    let mut pending: Vec<VisibleRow> = Vec::new();
    let mut next = 0;
    let make_row = |row: PageRow, turn_items: &Keyed<TurnItem>| row_from_page(turn_items, row, rev);
    let mut emit_through =
        |end: usize, merged: &mut Vec<VisibleRow>, old_rows: &mut Vec<Option<VisibleRow>>| {
            while next < end {
                if let Some(row) = old_rows[next].take_if(|row| {
                    !page_keys.contains(&row_key(&row.source_thread_id, &row.source_item_id))
                }) {
                    merged.push(row);
                }
                next += 1;
            }
        };
    for (key, row) in page {
        match current_index.get(&key) {
            None => pending.push(make_row(row.expect("new row"), &p.turn_items)),
            Some(&index) => {
                // Rows the page repeats move to the page's place; emit everything before them.
                let held = old_rows[index].take();
                emit_through(index + 1, &mut merged, &mut old_rows);
                merged.append(&mut pending);
                if let Some(held) = held {
                    merged.push(held);
                }
            }
        }
    }
    merged.append(&mut pending);
    let len = old_rows.len();
    emit_through(len, &mut merged, &mut old_rows);
    p.rows.replace_all(merged);
}

/// `mergeOlderSubagentsIntoProjection` (`threadHistoryMerge.ts:287-295`).
fn merge_older_subagents(p: &mut Projection, older: Vec<OrchestrationV2Subagent>) {
    let added: Vec<_> = older
        .into_iter()
        .filter(|s| p.subagents.get(&s.id).is_none())
        .collect();
    if added.is_empty() {
        return;
    }
    let mut all = added;
    all.extend(std::mem::take(&mut p.subagents).into_vec());
    p.subagents = Keyed::from_vec(all);
}

struct MessageOrder {
    ordinal_by_message: HashMap<String, i64>,
    run_ordinal: HashMap<String, i64>,
    unstarted_runs: HashSet<String>,
    unstarted_user_messages: HashSet<String>,
}

impl MessageOrder {
    fn new(p: &Projection, extra: &[PageRow], include_rows: bool) -> Self {
        let rolled_back: HashSet<&str> = p
            .runs
            .iter()
            .filter(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack))
            .map(|run| run.id.as_str())
            .collect();
        let mut ordinal_by_message: HashMap<String, i64> = HashMap::new();
        let mut record = |item: &TurnItem, check_rollback: bool| {
            let Some(message_id) = item.message_id() else {
                return;
            };
            if check_rollback && item.run_id().is_some_and(|r| rolled_back.contains(r)) {
                return;
            }
            let entry = ordinal_by_message
                .entry(message_id.to_owned())
                .or_insert(item.ordinal());
            if item.ordinal() < *entry {
                *entry = item.ordinal();
            }
        };
        let own = |row: &VisibleRow| {
            row.visibility == Visibility::Local || row.source_thread_id == p.thread.id
        };
        for row in p.rows.iter() {
            if (include_rows || own(row))
                && let Some(item) = p.row_item(row)
            {
                record(item, !include_rows);
            }
        }
        for item in p.turn_items.iter() {
            record(item, true);
        }
        for row in extra {
            if (row.visibility == Visibility::Local || row.source_thread_id == p.thread.id)
                && let Some(item) = &row.item
            {
                record(item, true);
            }
        }
        let mut order = MessageOrder {
            ordinal_by_message,
            run_ordinal: HashMap::new(),
            unstarted_runs: HashSet::new(),
            unstarted_user_messages: HashSet::new(),
        };
        for run in p.runs.iter() {
            order.run_ordinal.insert(run.id.clone(), run.ordinal);
            if matches!(run.status, OrchestrationV2RunStatus::Queued)
                || (run.started_at.is_none()
                    && !matches!(run.status, OrchestrationV2RunStatus::RolledBack))
            {
                order.unstarted_runs.insert(run.id.clone());
                order
                    .unstarted_user_messages
                    .insert(run.user_message_id.clone());
            }
        }
        order
    }

    fn is_unstarted(&self, message: &Message) -> bool {
        self.unstarted_user_messages.contains(&message.id)
            || message
                .run_id
                .as_ref()
                .is_some_and(|r| self.unstarted_runs.contains(r))
    }

    fn run_ordinals(&self, candidate: &Message, existing: &Message) -> Option<(i64, i64)> {
        let c = candidate
            .run_id
            .as_ref()
            .and_then(|r| self.run_ordinal.get(r))?;
        let e = existing
            .run_id
            .as_ref()
            .and_then(|r| self.run_ordinal.get(r))?;
        (c != e).then_some((*c, *e))
    }
}

/// ISO-8601 instants from Effect's encoder share one fixed-width UTC format, so string order is
/// time order (`DateTime.toEpochMillis` comparisons in `threadHistoryMerge.ts`).
fn by_ordinal(left: &(Message, i64), right: &(Message, i64)) -> std::cmp::Ordering {
    left.1
        .cmp(&right.1)
        .then_with(|| left.0.created_at.cmp(&right.0.created_at))
        .then_with(|| left.0.id.cmp(&right.0.id))
}

fn flush_with_ordinal(
    candidate: &(Message, i64),
    existing: &Message,
    existing_ordinal: i64,
) -> bool {
    if candidate.1 != existing_ordinal {
        return candidate.1 < existing_ordinal;
    }
    match candidate.0.created_at.cmp(&existing.created_at) {
        std::cmp::Ordering::Equal => candidate.0.id < existing.id,
        other => other.is_lt(),
    }
}

fn interleave_messages(
    p: &mut Projection,
    mut merged: Vec<Message>,
    restored: Vec<(Message, i64)>,
    order: &MessageOrder,
    flush: impl Fn(&(Message, i64), &Message, &MessageOrder) -> bool,
) {
    let mut next = restored.into_iter().peekable();
    for existing in std::mem::take(&mut p.messages).into_vec() {
        let existing_ordinal = order.ordinal_by_message.get(&existing.id).copied();
        while let Some(candidate) = next.peek() {
            let before = match existing_ordinal {
                Some(o) => flush_with_ordinal(candidate, &existing, o),
                None => flush(candidate, &existing, order),
            };
            if !before {
                break;
            }
            merged.push(next.next().expect("peeked").0);
        }
        merged.push(existing);
    }
    merged.extend(next.map(|(m, _)| m));
    p.messages = Keyed::from_vec(merged);
    p.utf16.retain(|(kind, _), _| *kind != TextKind::Message);
}

/// `mergeOlderMessagesIntoProjection` (`threadHistoryMerge.ts:467-587`).
fn merge_older_messages(p: &mut Projection, older: Vec<Message>) {
    if older.is_empty() {
        return;
    }
    let rolled_back: HashSet<String> = p
        .runs
        .iter()
        .filter(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack))
        .map(|run| run.id.clone())
        .collect();
    let mut held: HashSet<String> = p.messages.iter().map(|m| m.id.clone()).collect();
    let added: Vec<Message> = older
        .into_iter()
        .filter(|m| {
            !m.run_id.as_ref().is_some_and(|r| rolled_back.contains(r)) && held.insert(m.id.clone())
        })
        .collect();
    if added.is_empty() {
        return;
    }
    let order = MessageOrder::new(p, &[], true);
    let (with, without): (Vec<_>, Vec<_>) = added
        .into_iter()
        .map(|m| {
            let ordinal = order.ordinal_by_message.get(&m.id).copied();
            (m, ordinal)
        })
        .partition(|(_, o)| o.is_some());
    let mut with: Vec<(Message, i64)> = with
        .into_iter()
        .map(|(m, o)| (m, o.expect("partitioned")))
        .collect();
    with.sort_by(by_ordinal);
    let without: Vec<Message> = without.into_iter().map(|(m, _)| m).collect();
    interleave_messages(p, without, with, &order, |candidate, existing, order| {
        let script = |m: &Message| matches!(m.workflow_script, Some(Some(true)));
        if script(existing) && !script(&candidate.0) {
            return false;
        }
        if script(&candidate.0) && !script(existing) {
            return true;
        }
        if order.is_unstarted(existing) {
            return true;
        }
        if let Some((c, e)) = order.run_ordinals(&candidate.0, existing) {
            return c < e;
        }
        candidate.0.created_at <= existing.created_at
    });
}

/// `messageFromHistoryTurnItem` (`threadHistoryMerge.ts:297-341`).
fn message_from_item(item: &TurnItem) -> Option<Message> {
    let mut value = match item {
        TurnItem::UserMessage {
            text_omitted: Some(true),
            ..
        }
        | TurnItem::AssistantMessage {
            text_omitted: Some(true),
            ..
        } => {
            return None;
        }
        TurnItem::UserMessage {
            message_id,
            thread_id,
            run_id,
            node_id,
            text,
            attachments,
            created_by,
            creation_source,
            started_at,
            updated_at,
            context,
            scheduled_task_id,
            sender_thread_id,
            linked_sender,
            idle_compaction,
            workflow_script,
            ..
        } => serde_json::json!({
            "id": message_id, "threadId": thread_id, "runId": run_id, "nodeId": node_id,
            "role": Role::User, "text": text, "attachments": attachments, "streaming": false,
            "createdBy": created_by, "creationSource": creation_source,
            "createdAt": started_at.clone().unwrap_or_else(|| updated_at.clone()), "updatedAt": updated_at,
            "context": context, "scheduledTaskId": scheduled_task_id, "senderThreadId": sender_thread_id,
            "linkedSender": linked_sender, "idleCompaction": idle_compaction, "workflowScript": workflow_script,
        }),
        TurnItem::AssistantMessage {
            message_id,
            thread_id,
            run_id,
            node_id,
            text,
            attachments,
            streaming,
            started_at,
            updated_at,
            ..
        } => serde_json::json!({
            "id": message_id, "threadId": thread_id, "runId": run_id, "nodeId": node_id,
            "role": Role::Assistant, "text": text,
            "attachments": attachments.clone().flatten().unwrap_or_default(), "streaming": streaming,
            "createdBy": "agent", "creationSource": "provider",
            "createdAt": started_at.clone().unwrap_or_else(|| updated_at.clone()), "updatedAt": updated_at,
        }),
        _ => return None,
    };
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, v| !v.is_null() || false);
        for key in ["runId", "nodeId"] {
            fields.entry(key).or_insert(Value::Null);
        }
    }
    serde_json::from_value(value).ok()
}

/// `mergeRestoredHistoryMessagesIntoProjection` (`threadHistoryMerge.ts:344-464`).
fn merge_restored_history_messages(p: &mut Projection, older: &[PageRow]) {
    if older.is_empty() {
        return;
    }
    let rolled_back: HashSet<String> = p
        .runs
        .iter()
        .filter(|run| matches!(run.status, OrchestrationV2RunStatus::RolledBack))
        .map(|run| run.id.clone())
        .collect();
    let mut existing: HashSet<String> = p.messages.iter().map(|m| m.id.clone()).collect();
    let mut restored: Vec<(Message, i64)> = Vec::new();
    for row in older {
        if row.visibility != Visibility::Local && row.source_thread_id != p.thread.id {
            continue;
        }
        let Some(item) = &row.item else { continue };
        if item.run_id().is_some_and(|r| rolled_back.contains(r)) {
            continue;
        }
        let Some(message) = message_from_item(item) else {
            continue;
        };
        if !existing.insert(message.id.clone()) {
            continue;
        }
        restored.push((message, item.ordinal()));
    }
    if restored.is_empty() {
        return;
    }
    restored.sort_by(by_ordinal);
    let order = MessageOrder::new(p, older, false);
    interleave_messages(
        p,
        Vec::new(),
        restored,
        &order,
        |candidate, existing, order| {
            if order.is_unstarted(existing) && !order.is_unstarted(&candidate.0) {
                return true;
            }
            if let Some((c, e)) = order.run_ordinals(&candidate.0, existing) {
                return c < e;
            }
            match candidate.0.created_at.cmp(&existing.created_at) {
                std::cmp::Ordering::Equal => {}
                other => return other.is_lt(),
            }
            if matches!(existing.workflow_script, Some(Some(true))) {
                return false;
            }
            if existing.run_id.is_some() && existing.run_id == candidate.0.run_id {
                match (&existing.role, &candidate.0.role) {
                    (Role::User, Role::Assistant) => return false,
                    (Role::Assistant, Role::User) => return true,
                    _ => {}
                }
            }
            true
        },
    );
}
