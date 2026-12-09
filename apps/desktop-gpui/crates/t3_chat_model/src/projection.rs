//! The thread projection the timeline reads, kept current from the thread stream. Port of
//! `packages/client-runtime/src/state/orchestrationV2Projection.ts` plus the sequence and history
//! bookkeeping of `threads.ts`. Turn items are shared (`Arc`) between `turn_items`, the visible
//! rows and derived entries, so an update copies only the item it changes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use t3_protocol::{
    IsoDateTime, NodeId, OrchestrationV2AppThread, OrchestrationV2Checkpoint,
    OrchestrationV2ConversationMessage, OrchestrationV2DomainEvent as Event,
    OrchestrationV2ExecutionNode, OrchestrationV2PlanArtifact,
    OrchestrationV2PlanArtifactProposedPlanStatus as PlanStatus,
    OrchestrationV2ProjectedTurnItemVisibility as Visibility, OrchestrationV2Run,
    OrchestrationV2RunAttempt, OrchestrationV2RunAttemptStatus as AttemptStatus,
    OrchestrationV2RunStatus as RunStatus, OrchestrationV2RuntimeRequest, OrchestrationV2Subagent,
    OrchestrationV2ThreadProjection, OrchestrationV2ThreadStreamItem as StreamItem,
    OrchestrationV2ThreadStreamItemTextDelta as TextDelta, OrchestrationV2TurnItem as TurnItem,
    OrchestrationV2TurnItemStatus as ItemStatus, OrchestrationV2UserMessageInputIntent as Intent,
    RunId, ThreadId, TurnItemId,
};

use crate::item::{ItemType, TurnItemExt};
use crate::text::utf16_len;

pub type Item = Arc<TurnItem>;

/// One row of `visibleTurnItems`.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleItem {
    pub position: i64,
    pub visibility: Visibility,
    pub source_thread_id: ThreadId,
    pub source_item_id: TurnItemId,
    pub item: Item,
}

/// The loaded projection. Tables the timeline never reads (provider sessions, threads and
/// turns, checkpoint scopes, context handoffs and transfers) are not kept.
#[derive(Debug, Clone)]
pub struct Projection {
    pub thread: OrchestrationV2AppThread,
    pub runs: Vec<OrchestrationV2Run>,
    pub attempts: Vec<OrchestrationV2RunAttempt>,
    pub nodes: Vec<OrchestrationV2ExecutionNode>,
    pub subagents: Vec<OrchestrationV2Subagent>,
    pub runtime_requests: Vec<OrchestrationV2RuntimeRequest>,
    pub messages: Vec<OrchestrationV2ConversationMessage>,
    pub plans: Vec<OrchestrationV2PlanArtifact>,
    pub checkpoints: Vec<OrchestrationV2Checkpoint>,
    pub turn_items: Vec<Item>,
    pub visible_turn_items: Vec<VisibleItem>,
    pub updated_at: IsoDateTime,
}

impl Projection {
    pub fn from_wire(wire: OrchestrationV2ThreadProjection) -> Self {
        let mut shared: HashMap<TurnItemId, Item> = HashMap::new();
        let turn_items: Vec<Item> = wire
            .turn_items
            .into_iter()
            .filter(|item| item.item_type().is_some())
            .map(|item| {
                let item = Arc::new(item);
                shared.insert(item.id().clone(), item.clone());
                item
            })
            .collect();
        let visible_turn_items = renumber(
            wire.visible_turn_items
                .into_iter()
                .filter(|row| row.item.item_type().is_some())
                .map(|row| {
                    let item = match shared.get(row.item.id()) {
                        Some(known) if **known == row.item => known.clone(),
                        _ => Arc::new(row.item),
                    };
                    VisibleItem {
                        position: row.position,
                        visibility: row.visibility,
                        source_thread_id: row.source_thread_id,
                        source_item_id: row.source_item_id,
                        item,
                    }
                })
                .collect(),
        );
        Self {
            thread: wire.thread,
            runs: wire.runs,
            attempts: wire.attempts,
            nodes: wire.nodes,
            subagents: wire.subagents,
            runtime_requests: wire.runtime_requests,
            messages: wire.messages,
            plans: wire.plans,
            checkpoints: wire.checkpoints,
            turn_items,
            visible_turn_items,
            updated_at: wire.updated_at,
        }
    }
}

/// Paging state from the snapshot; a bounded window applies updates as a partial timeline.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryMeta {
    pub history_cursor: Option<String>,
    pub has_more_history: bool,
    pub latest_local_turn_ordinal: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The projection may have changed; re-derive rows.
    Applied,
    /// The item's base text or record did not match. Drop it and resubscribe.
    NeedsResync,
    /// Nothing to do: a stale sequence, an unknown event or item kind, or no snapshot yet.
    Ignored,
}

/// A thread's projection plus the stream bookkeeping needed to apply items in order.
#[derive(Debug, Clone, Default)]
pub struct ThreadProjection {
    pub data: Option<Projection>,
    pub last_sequence: i64,
    pub history: HistoryMeta,
    /// Text-delta mismatches so far; after [`MAX_TEXT_DELTA_RESYNCS`] stop requesting deltas.
    pub text_delta_resyncs: u32,
    text_lengths: HashMap<(char, String), (usize, usize)>,
}

/// `C/state/threads.ts` `MAX_TEXT_DELTA_RESYNCS`.
pub const MAX_TEXT_DELTA_RESYNCS: u32 = 2;

impl ThreadProjection {
    /// Whether the next subscription should send `acceptTextDeltas`.
    pub fn accepts_text_deltas(&self) -> bool {
        self.text_delta_resyncs < MAX_TEXT_DELTA_RESYNCS
    }

    fn partial(&self) -> Option<Option<i64>> {
        (self.history.has_more_history || self.history.history_cursor.is_some())
            .then_some(self.history.latest_local_turn_ordinal)
    }
}

/// Applies one item of `orchestration.subscribeThread` to the projection.
pub fn apply_stream_item(state: &mut ThreadProjection, item: StreamItem) -> ApplyOutcome {
    match item {
        StreamItem::Snapshot(snapshot) => {
            state.data = Some(Projection::from_wire(snapshot.projection));
            state.last_sequence = snapshot.snapshot_sequence;
            state.history = HistoryMeta {
                history_cursor: snapshot.history_cursor.flatten(),
                has_more_history: snapshot.has_more_history.unwrap_or(false),
                latest_local_turn_ordinal: snapshot.latest_local_turn_ordinal.flatten(),
            };
            state.text_lengths.clear();
            ApplyOutcome::Applied
        }
        StreamItem::Event(event) => {
            if event.sequence <= state.last_sequence || state.data.is_none() {
                return ApplyOutcome::Ignored;
            }
            state.last_sequence = event.sequence;
            let partial = state.partial();
            let Some(data) = state.data.as_mut() else {
                return ApplyOutcome::Ignored;
            };
            let ordinal = match &event.event {
                Event::TurnItemUpdated(update) => Some(update.payload.ordinal()),
                _ => None,
            };
            if !apply_event(data, event.event, partial) {
                return ApplyOutcome::Ignored;
            }
            if let (Some(_), Some(ordinal)) = (partial, ordinal)
                && state
                    .history
                    .latest_local_turn_ordinal
                    .is_none_or(|watermark| ordinal > watermark)
            {
                state.history.latest_local_turn_ordinal = Some(ordinal);
            }
            ApplyOutcome::Applied
        }
        StreamItem::TextDelta(delta) => {
            let sequence = match &delta {
                TextDelta::Message(d) => d.sequence,
                TextDelta::TurnItem(d) => d.sequence,
                TextDelta::Plan(d) => d.sequence,
                TextDelta::Unrecognized(_) => return ApplyOutcome::Ignored,
            };
            if sequence <= state.last_sequence {
                return ApplyOutcome::Ignored;
            }
            if state.data.is_none() {
                return ApplyOutcome::Ignored;
            }
            let partial = state.partial();
            if apply_text_delta(state, &delta, partial) {
                state.last_sequence = sequence;
                ApplyOutcome::Applied
            } else {
                state.text_delta_resyncs += 1;
                ApplyOutcome::NeedsResync
            }
        }
        StreamItem::Synchronized(_) | StreamItem::Unrecognized(_) => ApplyOutcome::Ignored,
    }
}

fn upsert<T: Clone, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &K) {
    match items
        .iter()
        .position(|candidate| key(candidate) == key(&item))
    {
        Some(index) => items[index] = item,
        None => items.push(item),
    }
}

fn plan_id(plan: &OrchestrationV2PlanArtifact) -> Option<&str> {
    match plan {
        OrchestrationV2PlanArtifact::ProposedPlan(plan) => Some(plan.id.as_str()),
        OrchestrationV2PlanArtifact::TodoList(plan) => Some(plan.id.as_str()),
        OrchestrationV2PlanArtifact::Unrecognized(_) => None,
    }
}

/// Returns false when the event changes nothing the model keeps.
fn apply_event(data: &mut Projection, event: Event, partial: Option<Option<i64>>) -> bool {
    macro_rules! base {
        ($e:expr) => {{
            if $e.thread_id != data.thread.id {
                return false;
            }
            data.updated_at = $e.occurred_at.clone();
        }};
    }
    match event {
        Event::ThreadCreated(e) => {
            base!(e);
            data.thread = e.payload;
        }
        Event::ThreadArchived(e) => {
            if e.thread_id != data.thread.id {
                return false;
            }
            data.thread = e.payload;
        }
        Event::RunCreated(e) | Event::RunUpdated(e) => {
            base!(e);
            let known = data.runs.iter().find(|run| run.id == e.payload.id).cloned();
            let mut run = e.payload;
            if run.output.is_none()
                && let Some(output) = known.as_ref().and_then(|known| known.output.clone())
            {
                run.output = Some(output);
            }
            let was_queued = known.is_some_and(|known| known.status == RunStatus::Queued);
            let run_id = run.id.clone();
            let still_queued = run.status == RunStatus::Queued;
            upsert(&mut data.runs, run, |run| &run.id);
            data.visible_turn_items = active_visible_turn_items(data);
            if was_queued && !still_queued {
                restore_queued_user_items(data, Some(&run_id));
            }
        }
        Event::RunBackgroundWorkCancelled(e) => {
            base!(e);
            if let Some(run) = data.runs.iter_mut().find(|run| run.id == e.payload.run_id) {
                run.restart_cancelled_background_work =
                    Some(e.payload.restart_cancelled_background_work);
            }
        }
        Event::RunOutputSubmitted(e) => {
            base!(e);
            if let Some(run) = data.runs.iter_mut().find(|run| run.id == e.payload.run_id) {
                run.output = Some(e.payload.output);
            }
        }
        Event::RunAttemptCreated(e) | Event::RunAttemptUpdated(e) => {
            base!(e);
            upsert(&mut data.attempts, e.payload, |attempt| &attempt.id);
            data.visible_turn_items = active_visible_turn_items(data);
        }
        Event::NodeUpdated(e) => {
            base!(e);
            upsert(&mut data.nodes, e.payload, |node| &node.id);
        }
        Event::SubagentUpdated(e) => {
            base!(e);
            upsert(&mut data.subagents, e.payload, |subagent| &subagent.id);
        }
        Event::RuntimeRequestUpdated(e) => {
            base!(e);
            upsert(&mut data.runtime_requests, e.payload, |request| &request.id);
        }
        Event::MessageUpdated(e) => {
            base!(e);
            upsert(&mut data.messages, e.payload, |message| &message.id);
        }
        Event::PlanUpdated(e) => {
            base!(e);
            let id = plan_id(&e.payload).map(str::to_owned);
            match data
                .plans
                .iter()
                .position(|plan| plan_id(plan) == id.as_deref())
            {
                Some(index) if id.is_some() => data.plans[index] = e.payload,
                _ => data.plans.push(e.payload),
            }
        }
        Event::CheckpointCaptured(e) => {
            base!(e);
            upsert(&mut data.checkpoints, e.payload, |checkpoint| {
                &checkpoint.id
            });
        }
        Event::TurnItemUpdated(e) => {
            if e.thread_id != data.thread.id || e.payload.item_type().is_none() {
                return false;
            }
            data.updated_at = e.occurred_at.clone();
            apply_turn_item(data, e.payload, partial);
        }
        Event::ThreadPullRequestLinkUpdated(e) => base!(e),
        Event::ThreadVisitRecorded(e) => {
            if e.thread_id != data.thread.id {
                return false;
            }
        }
        Event::ProviderSessionDetached(e) => base!(e),
        Event::ProviderThreadUpdated(e) => base!(e),
        Event::ProviderTurnUpdated(e) => base!(e),
        Event::ProviderSessionAttached(e) => base!(e),
        Event::CheckpointScopeCreated(e) => base!(e),
        Event::CheckpointRollbackRequested(e) => base!(e),
        Event::ContextHandoffUpdated(e) => base!(e),
        Event::ContextTransferCreated(e) | Event::ContextTransferUpdated(e) => base!(e),
        Event::Unrecognized(_) => return false,
    }
    true
}

/// `reasoningPreviewMatches`: the server's preview is the settled text, collapsed and cut with `…`.
fn reasoning_preview_matches(preview: &str, text: &str) -> bool {
    let preview = preview.strip_suffix('…').unwrap_or(preview);
    crate::text::collapse_whitespace(text).starts_with(&crate::text::collapse_whitespace(preview))
}

fn apply_turn_item(data: &mut Projection, mut payload: TurnItem, partial: Option<Option<i64>>) {
    let item_index = data
        .turn_items
        .iter()
        .rposition(|item| item.id() == payload.id());
    let previous = item_index.map(|index| data.turn_items[index].clone());
    if let Some(deferred) = previous.as_ref().and_then(|item| item.deferred_work()) {
        payload.set_deferred_work(Some(deferred.clone()));
    }
    if let (TurnItem::Reasoning(next), Some(TurnItem::Reasoning(before))) =
        (&mut payload, previous.as_deref())
        && next.text_omitted == Some(true)
        && before.text_omitted != Some(true)
        && utf16_len(&before.text) > utf16_len(&next.text)
        && reasoning_preview_matches(&next.text, &before.text)
    {
        next.text = before.text.clone();
    }
    if let Some(latest_local) = partial
        && item_index.is_none()
        && should_drop_missing_partial_turn_item(data, &payload, latest_local)
    {
        return;
    }
    let payload = Arc::new(payload);
    match item_index {
        Some(index) => data.turn_items[index] = payload.clone(),
        None => data.turn_items.push(payload.clone()),
    }
    let interrupt = |item: &TurnItem| item.item_type() == Some(ItemType::RunInterruptRequest);
    if interrupt(&payload) || previous.as_deref().is_some_and(interrupt) {
        data.visible_turn_items = active_visible_turn_items(data);
    }
    place_visible(data, payload, partial);
}

fn place_visible(data: &mut Projection, item: Item, partial: Option<Option<i64>>) {
    if is_visible(data, &item) {
        upsert_visible_turn_item(data, item, partial);
    } else {
        remove_visible_item(data, item.id());
    }
}

fn renumber(mut rows: Vec<VisibleItem>) -> Vec<VisibleItem> {
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position as i64;
    }
    rows
}

fn remove_visible_item(data: &mut Projection, id: &TurnItemId) {
    if let Some(index) = data
        .visible_turn_items
        .iter()
        .position(|row| &row.source_item_id == id)
    {
        data.visible_turn_items.remove(index);
        let rows = std::mem::take(&mut data.visible_turn_items);
        data.visible_turn_items = renumber(rows);
    }
}

const UNFINISHED_RUN_STATUSES: [RunStatus; 5] = [
    RunStatus::Preparing,
    RunStatus::Queued,
    RunStatus::Starting,
    RunStatus::Running,
    RunStatus::Waiting,
];

fn oldest_local_turn_ordinal(rows: &[VisibleItem]) -> Option<i64> {
    rows.iter()
        .filter(|row| row.visibility == Visibility::Local)
        .map(|row| row.item.ordinal())
        .min()
}

fn is_below_partial_window(data: &Projection, item: &TurnItem, latest_local: Option<i64>) -> bool {
    if latest_local.is_some_and(|latest| item.ordinal() <= latest) {
        return true;
    }
    oldest_local_turn_ordinal(&data.visible_turn_items)
        .is_some_and(|oldest| item.ordinal() < oldest)
}

fn should_drop_missing_partial_turn_item(
    data: &Projection,
    item: &TurnItem,
    latest_local: Option<i64>,
) -> bool {
    if data
        .visible_turn_items
        .iter()
        .any(|row| &row.source_item_id == item.id())
    {
        return false;
    }
    let Some(run_id) = item.run_id() else {
        return is_below_partial_window(data, item, latest_local);
    };
    if data
        .runs
        .iter()
        .any(|run| &run.id == run_id && UNFINISHED_RUN_STATUSES.contains(&run.status))
    {
        return false;
    }
    if data.visible_turn_items.iter().any(|row| {
        row.visibility == Visibility::Local
            && row.item.run_id() == Some(run_id)
            && row.item.ordinal() <= item.ordinal()
    }) {
        return false;
    }
    is_below_partial_window(data, item, latest_local)
}

fn upsert_visible_turn_item(data: &mut Projection, item: Item, partial: Option<Option<i64>>) {
    let rows = &data.visible_turn_items;
    let index = rows
        .iter()
        .rposition(|row| &row.source_item_id == item.id());
    let next = VisibleItem {
        position: 0,
        visibility: Visibility::Local,
        source_thread_id: item.thread_id().clone(),
        source_item_id: item.id().clone(),
        item: item.clone(),
    };
    if let Some(index) = index {
        let previous = &rows[index];
        if previous.visibility == next.visibility
            && previous.source_thread_id == next.source_thread_id
        {
            if Arc::ptr_eq(&previous.item, &item) {
                return;
            }
            if previous.item.ordinal() == item.ordinal() {
                let position = previous.position;
                data.visible_turn_items[index] = VisibleItem { position, ..next };
                return;
            }
        }
    }
    if index.is_none()
        && let Some(latest_local) = partial
        && should_drop_missing_partial_turn_item(data, &item, latest_local)
    {
        return;
    }
    let rows = &data.visible_turn_items;
    let insertion = rows
        .iter()
        .enumerate()
        .find(|(candidate, row)| {
            Some(*candidate) != index
                && row.visibility == Visibility::Local
                && (row.item.ordinal() > item.ordinal()
                    || (row.item.ordinal() == item.ordinal()
                        && row.item.id().as_str() > item.id().as_str()))
        })
        .map_or(rows.len(), |(candidate, _)| candidate);
    let mut updated = Vec::with_capacity(rows.len() + 1);
    for (source, row) in rows.iter().enumerate() {
        if source == insertion {
            updated.push(next.clone());
        }
        if Some(source) != index {
            updated.push(row.clone());
        }
    }
    if insertion == rows.len() {
        updated.push(next);
    }
    data.visible_turn_items = renumber(updated);
}

fn is_held_run(run: &OrchestrationV2Run) -> bool {
    run.status == RunStatus::Queued
        || (run.status == RunStatus::Cancelled && run.started_at.is_none())
}

/// `createOrchestrationV2TurnItemVisibility` over the projection's runs, attempts and items.
struct VisibilityRules {
    statuses: HashMap<RunId, RunStatus>,
    superseded_roots: HashMap<RunId, HashSet<NodeId>>,
    interrupt_runs: HashSet<Option<RunId>>,
}

impl VisibilityRules {
    fn new(data: &Projection) -> Self {
        let mut statuses = HashMap::new();
        for run in &data.runs {
            if run.status == RunStatus::RolledBack || is_held_run(run) {
                statuses.insert(run.id.clone(), run.status.clone());
            } else {
                statuses.remove(&run.id);
            }
        }
        let mut superseded_roots: HashMap<RunId, HashSet<NodeId>> = HashMap::new();
        for attempt in &data.attempts {
            if attempt.status == AttemptStatus::Superseded {
                superseded_roots
                    .entry(attempt.run_id.clone())
                    .or_default()
                    .insert(attempt.root_node_id.clone());
            }
        }
        let mut interrupt_runs = HashSet::new();
        if !superseded_roots.is_empty() {
            for item in &data.turn_items {
                if item.item_type() == Some(ItemType::RunInterruptRequest)
                    && *item.status() != ItemStatus::Cancelled
                {
                    interrupt_runs.insert(item.run_id().cloned());
                }
            }
        }
        Self {
            statuses,
            superseded_roots,
            interrupt_runs,
        }
    }

    fn is_visible(&self, item: &TurnItem) -> bool {
        let status = item.run_id().and_then(|run_id| self.statuses.get(run_id));
        if status == Some(&RunStatus::RolledBack) {
            return false;
        }
        if matches!(status, Some(RunStatus::Queued | RunStatus::Cancelled))
            && matches!(item, TurnItem::UserMessage(m) if m.input_intent == Intent::QueuedTurn)
        {
            return false;
        }
        !(item.item_type() == Some(ItemType::RunInterruptResult)
            && item.run_id().is_some_and(|run_id| {
                item.node_id().is_some_and(|node_id| {
                    self.superseded_roots
                        .get(run_id)
                        .is_some_and(|roots| roots.contains(node_id))
                })
            })
            && !self.interrupt_runs.contains(&item.run_id().cloned()))
    }
}

/// `isOrchestrationV2TurnItemVisible` for one item.
fn is_visible(data: &Projection, item: &TurnItem) -> bool {
    VisibilityRules::new(data).is_visible(item)
}

fn active_visible_turn_items(data: &Projection) -> Vec<VisibleItem> {
    let rules = VisibilityRules::new(data);
    let rows = &data.visible_turn_items;
    if rows
        .iter()
        .all(|row| row.visibility != Visibility::Local || rules.is_visible(&row.item))
    {
        return rows.clone();
    }
    renumber(
        rows.iter()
            .filter(|row| row.visibility != Visibility::Local || rules.is_visible(&row.item))
            .cloned()
            .collect(),
    )
}

fn restore_queued_user_items(data: &mut Projection, run_id: Option<&RunId>) {
    let candidates: Vec<Item> = data
        .turn_items
        .iter()
        .filter(|item| {
            (run_id.is_none() || item.run_id() == run_id)
                && matches!(&***item, TurnItem::UserMessage(m) if m.input_intent == Intent::QueuedTurn)
        })
        .cloned()
        .collect();
    for item in candidates {
        if is_visible(data, &item) {
            upsert_visible_turn_item(data, item, None);
        }
    }
}

fn text_of(item: &TurnItem) -> Option<(&str, bool, &ItemStatus)> {
    match item {
        TurnItem::AssistantMessage(m) => Some((&m.text, m.streaming, &m.status)),
        TurnItem::Reasoning(r) => Some((&r.text, r.streaming, &r.status)),
        TurnItem::ProposedPlan(p) => Some((&p.markdown, p.streaming, &p.status)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Expected<'a> {
    Any,
    Assistant(&'a str),
    Plan(&'a str),
}

struct ItemDelta<'a> {
    id: &'a TurnItemId,
    expected: Expected<'a>,
    offset: i64,
    chunk: &'a str,
    occurred_at: &'a IsoDateTime,
    updated_at: &'a IsoDateTime,
    done: bool,
}

impl ThreadProjection {
    /// UTF-16 length of a body, cached per record and validated against its byte length.
    fn body_len(&mut self, kind: char, id: &str, text: &str) -> usize {
        let key = (kind, id.to_owned());
        match self.text_lengths.get(&key) {
            Some(&(bytes, units)) if bytes == text.len() => units,
            _ => {
                let units = utf16_len(text);
                self.text_lengths.insert(key, (text.len(), units));
                units
            }
        }
    }

    fn grow_body(&mut self, kind: char, id: &str, before: usize, text: &str, chunk: &str) {
        let units = before + utf16_len(chunk);
        self.text_lengths
            .insert((kind, id.to_owned()), (text.len(), units));
    }
}

/// Where an item delta lands and the body's UTF-16 length, or None when it does not match.
fn check_turn_item_delta(
    state: &mut ThreadProjection,
    id: &TurnItemId,
    expected: Expected<'_>,
    offset: i64,
) -> Option<(usize, usize)> {
    let data = state.data.as_ref()?;
    let index = data.turn_items.iter().rposition(|item| item.id() == id)?;
    let existing = data.turn_items[index].clone();
    let (text, streaming, status) = text_of(&existing)?;
    match (expected, &*existing) {
        (Expected::Any, _) => {}
        (Expected::Assistant(id), TurnItem::AssistantMessage(m)) if m.message_id.as_str() == id => {
        }
        (Expected::Plan(id), TurnItem::ProposedPlan(p)) if p.plan_id.as_str() == id => {}
        _ => return None,
    }
    if !streaming || *status != ItemStatus::Running {
        return None;
    }
    let length = state.body_len('t', id.as_str(), text);
    (length as i64 == offset).then_some((index, length))
}

fn apply_turn_item_delta(
    state: &mut ThreadProjection,
    delta: ItemDelta<'_>,
    partial: Option<Option<i64>>,
) -> bool {
    let Some((index, length)) =
        check_turn_item_delta(state, delta.id, delta.expected, delta.offset)
    else {
        return false;
    };
    let Some(data) = state.data.as_ref() else {
        return false;
    };
    let mut next = (*data.turn_items[index]).clone();
    let next_text = {
        let (body, streaming, status, completed_at, updated_at) = match &mut next {
            TurnItem::AssistantMessage(m) => (
                &mut m.text,
                &mut m.streaming,
                &mut m.status,
                &mut m.completed_at,
                &mut m.updated_at,
            ),
            TurnItem::Reasoning(r) => (
                &mut r.text,
                &mut r.streaming,
                &mut r.status,
                &mut r.completed_at,
                &mut r.updated_at,
            ),
            TurnItem::ProposedPlan(p) => (
                &mut p.markdown,
                &mut p.streaming,
                &mut p.status,
                &mut p.completed_at,
                &mut p.updated_at,
            ),
            _ => return false,
        };
        body.push_str(delta.chunk);
        if delta.done {
            *status = ItemStatus::Completed;
            *streaming = false;
            *completed_at = Some(delta.updated_at.clone());
        }
        *updated_at = delta.updated_at.clone();
        body.clone()
    };
    state.grow_body('t', delta.id.as_str(), length, &next_text, delta.chunk);
    let Some(data) = state.data.as_mut() else {
        return false;
    };
    let next = Arc::new(next);
    data.turn_items[index] = next.clone();
    data.updated_at = delta.occurred_at.clone();
    place_visible(data, next, partial);
    true
}

fn apply_text_delta(
    state: &mut ThreadProjection,
    delta: &TextDelta,
    partial: Option<Option<i64>>,
) -> bool {
    match delta {
        TextDelta::Message(d) => {
            let Some(data) = state.data.as_ref() else {
                return false;
            };
            let Some(index) = data.messages.iter().rposition(|m| m.id == d.id) else {
                return false;
            };
            let existing = &data.messages[index];
            if !existing.streaming {
                return false;
            }
            let text = existing.text.clone();
            let length = state.body_len('m', d.id.as_str(), &text);
            if length as i64 != d.offset {
                return false;
            }
            if let Some(mirror) = &d.mirror_item_id
                && check_turn_item_delta(
                    state,
                    mirror,
                    Expected::Assistant(d.id.as_str()),
                    d.offset,
                )
                .is_none()
            {
                return false;
            }
            let updated_at = d.updated_at.as_ref().unwrap_or(&d.occurred_at);
            let next_text = format!("{text}{}", d.chunk);
            state.grow_body('m', d.id.as_str(), length, &next_text, &d.chunk);
            let Some(data) = state.data.as_mut() else {
                return false;
            };
            let message = &mut data.messages[index];
            message.text = next_text;
            message.updated_at = updated_at.clone();
            if d.done == Some(true) {
                message.streaming = false;
            }
            data.updated_at = d.occurred_at.clone();
            let Some(mirror) = &d.mirror_item_id else {
                return true;
            };
            apply_turn_item_delta(
                state,
                ItemDelta {
                    id: mirror,
                    expected: Expected::Assistant(d.id.as_str()),
                    offset: d.offset,
                    chunk: &d.chunk,
                    occurred_at: &d.occurred_at,
                    updated_at: d.mirror_updated_at.as_ref().unwrap_or(updated_at),
                    done: d.done == Some(true),
                },
                partial,
            )
        }
        TextDelta::TurnItem(d) => apply_turn_item_delta(
            state,
            ItemDelta {
                id: &d.id,
                expected: Expected::Any,
                offset: d.offset,
                chunk: &d.chunk,
                occurred_at: &d.occurred_at,
                updated_at: d.updated_at.as_ref().unwrap_or(&d.occurred_at),
                done: d.done == Some(true),
            },
            partial,
        ),
        TextDelta::Plan(d) => {
            let Some(data) = state.data.as_ref() else {
                return false;
            };
            let Some(index) = data
                .plans
                .iter()
                .rposition(|plan| plan_id(plan) == Some(d.id.as_str()))
            else {
                return false;
            };
            let OrchestrationV2PlanArtifact::ProposedPlan(existing) = &data.plans[index] else {
                return false;
            };
            if !matches!(existing.status, PlanStatus::Draft | PlanStatus::Active) {
                return false;
            }
            let markdown = existing.markdown.clone();
            let length = state.body_len('p', d.id.as_str(), &markdown);
            if length as i64 != d.offset {
                return false;
            }
            if let Some(mirror) = &d.mirror_item_id
                && check_turn_item_delta(state, mirror, Expected::Plan(d.id.as_str()), d.offset)
                    .is_none()
            {
                return false;
            }
            let next = format!("{markdown}{}", d.chunk);
            state.grow_body('p', d.id.as_str(), length, &next, &d.chunk);
            let Some(data) = state.data.as_mut() else {
                return false;
            };
            if let OrchestrationV2PlanArtifact::ProposedPlan(plan) = &mut data.plans[index] {
                plan.markdown = next;
            }
            data.updated_at = d.occurred_at.clone();
            let Some(mirror) = &d.mirror_item_id else {
                return true;
            };
            apply_turn_item_delta(
                state,
                ItemDelta {
                    id: mirror,
                    expected: Expected::Plan(d.id.as_str()),
                    offset: d.offset,
                    chunk: &d.chunk,
                    occurred_at: &d.occurred_at,
                    updated_at: d.mirror_updated_at.as_ref().unwrap_or(&d.occurred_at),
                    done: false,
                },
                partial,
            )
        }
        TextDelta::Unrecognized(_) => false,
    }
}
