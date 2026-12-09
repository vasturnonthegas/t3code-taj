//! Timeline rows: what the chat view draws, one row per message, tool group, fold or indicator.
//! Port of `deriveMessagesTimelineRows` in `apps/web/src/components/chat/MessagesTimeline.logic.ts`.
//! Worktree-setup rows, `html-render` and `mcp-app` rows are not derived here.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use t3_protocol::{
    OrchestrationV2IdleCompaction as IdleCompaction,
    OrchestrationV2ProjectedTurnItemVisibility as Visibility,
    OrchestrationV2RunAttemptStatus as AttemptStatus, OrchestrationV2RunStatus as RunStatus,
    OrchestrationV2TurnItem as TurnItem, OrchestrationV2TurnItemAssistantMessagePhase as Phase,
    OrchestrationV2TurnItemStatus as ItemStatus, OrchestrationV2TurnItemSubagentOrigin as Origin,
    OrchestrationV2UserMessageInputIntent as Intent, RunId, UserInputAttachmentAnswerPayload,
};

use crate::entries::{
    ChatMessage, EntryKind, Projected, ProposedPlan, Role, TimelineEntry, Tone, ToolStatus,
    WorkEntry, compaction_token_counts, entry_is_persistent_resource_card,
};
use crate::folds::{FoldReply, item_fold_reply, retained_reply_ids};
use crate::item::{ItemType, TurnItemExt, status_is_active};
use crate::presentation::{
    ToolCallVisibility, ViewedImage, display_indicates_failure, hidden_by_tool_call_visibility,
    indicates_success, is_active_turn_activity, is_foldable_trailing_activity, is_tool_like,
    is_visible_in_group, viewed_images,
};
use crate::text::js_trim;
use crate::tools::{
    compact_dynamic_tool_output, format_duration, parse_iso_ms, resolve_t3_mcp_tool,
};

pub type Entry = Arc<TimelineEntry>;

/// `TimelineLatestRun`.
#[derive(Debug, Clone, PartialEq)]
pub struct LatestRun {
    pub run_id: RunId,
    pub status: RunStatus,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub turn_ended: bool,
}

/// A rewind target (`ThreadCheckpointSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointSummary {
    pub run_id: RunId,
    pub checkpoint_turn_count: i64,
    pub stale: bool,
}

/// Everything besides the entries that `deriveMessagesTimelineRows` reads.
#[derive(Debug, Clone, Default)]
pub struct RowContext {
    pub pending_approval_request_ids: HashSet<String>,
    pub latest_run: Option<LatestRun>,
    pub running_run_id: Option<RunId>,
    pub expanded_run_ids: HashSet<String>,
    pub expanded_attempt_ids: HashSet<String>,
    pub expanded_work_group_ids: HashSet<String>,
    pub is_working: bool,
    /// Native subagent work has no app run; runless entries form the live response.
    pub runless_work_active: bool,
    pub active_turn_started_at: Option<String>,
    pub checkpoints: Vec<CheckpointSummary>,
    pub supports_conversation_rollback: bool,
    pub thread_start_checkpoint_available: bool,
    /// Ordinals where a loaded history window resumes after a gap.
    pub history_gap_ordinals: Vec<i64>,
    pub available_revert_turn_counts: Option<HashMap<Option<String>, i64>>,
    pub tool_call_visibility: ToolCallVisibility,
    pub revealed_message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowKind {
    Work {
        entries: Vec<WorkEntry>,
        expanded_tool_group: bool,
    },
    WorkLive {
        entry: Box<WorkEntry>,
        entries: Vec<WorkEntry>,
        group_id: String,
        expanded: bool,
        active: bool,
        thought: Option<Box<WorkEntry>>,
    },
    Working {
        /// A running compaction owns the working row.
        compacting: bool,
    },
    Thinking {
        /// Replaces "Thinking" while the run only waits on children it launched.
        label: Option<String>,
        group_id: Option<String>,
        expanded: Option<bool>,
    },
    WorkToggle {
        run_id: Option<RunId>,
        group_id: String,
        hidden_count: usize,
        expanded: bool,
        has_failure: bool,
    },
    ViewedImages {
        images: Vec<ViewedImage>,
    },
    TurnFold {
        deferred_work_item_ids: Vec<String>,
        run_id: String,
        label: String,
        expanded: bool,
    },
    AttemptFold {
        deferred_work_item_ids: Vec<String>,
        run_id: RunId,
        attempt_id: String,
        label: String,
        expanded: bool,
    },
    ContextCompaction {
        label: String,
        token_counts: Option<(String, String)>,
        active: bool,
        title: Option<String>,
        compacted: bool,
        failed: bool,
        failure: Option<String>,
    },
    Message {
        message: ChatMessage,
        projected: Option<Projected>,
        show_assistant_meta: bool,
        suppress_empty_response: bool,
        show_assistant_copy_button: bool,
        assistant_copy_streaming: bool,
        revert_turn_count: Option<i64>,
        grouped_with_next: Option<bool>,
        grouped_with_previous: Option<bool>,
        continues_steer: Option<bool>,
    },
    AssistantMeta {
        message: ChatMessage,
        projected: Option<Projected>,
        show_assistant_copy_button: bool,
        assistant_copy_streaming: bool,
    },
    Event {
        projected: Projected,
        subagents: Vec<Projected>,
        resource_summary: bool,
    },
    ProposedPlan {
        plan: ProposedPlan,
    },
    SentMessage {
        text: String,
    },
}

/// `MessagesTimelineRow`.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub created_at: Option<String>,
    pub continues_work_log: bool,
    /// Only set by rows whose end ordinal is not their own item's; see [`Row::history_end_ordinal`].
    pub history_end_ordinal: Option<i64>,
    pub kind: RowKind,
}

impl Row {
    fn new(id: impl Into<String>, created_at: impl Into<Option<String>>, kind: RowKind) -> Self {
        Self {
            id: id.into(),
            created_at: created_at.into(),
            continues_work_log: false,
            history_end_ordinal: None,
            kind,
        }
    }

    fn with_ordinal(mut self, ordinal: Option<i64>) -> Self {
        self.history_end_ordinal = ordinal;
        self
    }

    pub fn kind_str(&self) -> &'static str {
        match &self.kind {
            RowKind::Work { .. } => "work",
            RowKind::WorkLive { .. } => "work-live",
            RowKind::Working { .. } => "working",
            RowKind::Thinking { .. } => "thinking",
            RowKind::WorkToggle { .. } => "work-toggle",
            RowKind::ViewedImages { .. } => "viewed-images",
            RowKind::TurnFold { .. } => "turn-fold",
            RowKind::AttemptFold { .. } => "attempt-fold",
            RowKind::ContextCompaction { .. } => "context-compaction",
            RowKind::Message { .. } => "message",
            RowKind::AssistantMeta { .. } => "assistant-meta",
            RowKind::Event { .. } => "event",
            RowKind::ProposedPlan { .. } => "proposed-plan",
            RowKind::SentMessage { .. } => "sent-message",
        }
    }

    /// `timelineRowHistoryEndOrdinal`: the last history ordinal the row covers.
    pub fn history_end_ordinal(&self) -> Option<i64> {
        match &self.kind {
            RowKind::Message { projected, .. } => projected.as_ref().map(|p| p.item.ordinal()),
            RowKind::Event {
                projected,
                subagents,
                ..
            } => Some(subagents.last().unwrap_or(projected).item.ordinal()),
            RowKind::Work { entries, .. } | RowKind::WorkLive { entries, .. } => entries
                .iter()
                .rev()
                .find_map(|e| e.projected.as_ref())
                .map(|p| p.item.ordinal()),
            _ => self.history_end_ordinal,
        }
    }
}

// ---- entry predicates ----------------------------------------------------------------------

fn work(entry: &TimelineEntry) -> Option<&WorkEntry> {
    entry.work()
}

fn message(entry: &TimelineEntry) -> Option<&ChatMessage> {
    entry.message()
}

fn is_user(entry: &TimelineEntry) -> bool {
    message(entry).is_some_and(|m| m.role == Role::User)
}

fn assistant(entry: &TimelineEntry) -> Option<&ChatMessage> {
    message(entry).filter(|m| m.role == Role::Assistant)
}

fn work_type(entry: &TimelineEntry) -> Option<ItemType> {
    work(entry).and_then(|w| w.item_type)
}

fn event_type(entry: &TimelineEntry) -> Option<ItemType> {
    entry.event_item().and_then(TurnItemExt::item_type)
}

fn run_str(run: Option<&RunId>) -> Option<&str> {
    run.map(RunId::as_str)
}

/// `timelineEntryRunId`.
pub fn entry_run_id(entry: &TimelineEntry) -> Option<&str> {
    match &entry.kind {
        EntryKind::Message { message, .. } if message.role == Role::Assistant => {
            run_str(message.run_id.as_ref())
        }
        EntryKind::ProposedPlan { plan } => run_str(plan.run_id.as_ref()),
        EntryKind::SentMessage { run_id, .. } => run_str(run_id.as_ref()),
        EntryKind::Work { entry } => run_str(entry.run_id.as_ref()),
        _ => None,
    }
}

fn is_steer(entry: &TimelineEntry) -> bool {
    message(entry).is_some_and(|m| m.role == Role::User && message_is_steer(m))
}

fn message_is_steer(message: &ChatMessage) -> bool {
    matches!(
        message.input_intent,
        Some(Intent::Steer | Intent::PromotedQueuedToSteer)
    )
}

/// `timelineEntryStartsResponse`.
pub fn starts_response(entry: &TimelineEntry) -> bool {
    (is_user(entry) && !is_steer(entry)) || work_type(entry) == Some(ItemType::Notification)
}

fn entry_end(entry: &TimelineEntry) -> &str {
    message(entry).map_or(&entry.created_at, |m| &m.updated_at)
}

fn is_compaction(entry: &TimelineEntry) -> bool {
    work(entry).is_some_and(|w| w.source_activity_kind == Some("context-compaction"))
}

fn response_boundary_run_id(entry: &TimelineEntry) -> Option<&str> {
    match &entry.kind {
        EntryKind::Message { message, .. } => run_str(message.run_id.as_ref()),
        EntryKind::Work { entry } => run_str(entry.run_id.as_ref()),
        _ => None,
    }
}

/// One past `lastResponseBoundaryIndex`: where the latest response's entries start.
fn response_start(entries: &[Entry]) -> usize {
    entries
        .iter()
        .rposition(|e| starts_response(e))
        .map_or(0, |index| index + 1)
}

fn entry_item(entry: &TimelineEntry) -> Option<&TurnItem> {
    match &entry.kind {
        EntryKind::Event { projected } => Some(&projected.item),
        EntryKind::Work { entry } => entry.item(),
        _ => None,
    }
}

fn failed_item(entry: &TimelineEntry) -> Option<&TurnItem> {
    entry_item(entry).filter(|item| {
        matches!(item, TurnItem::Error(e) if e.status == ItemStatus::Failed && e.parent_item_id.is_none())
    })
}

fn entry_history_ordinal(entry: Option<&TimelineEntry>) -> Option<i64> {
    let entry = entry?;
    match &entry.kind {
        EntryKind::Work { entry } => entry.projected.as_ref().map(|p| p.item.ordinal()),
        EntryKind::Message { projected, .. } => projected.as_ref().map(|p| p.item.ordinal()),
        EntryKind::Event { projected } => Some(projected.item.ordinal()),
        _ => entry.history_ordinal,
    }
}

fn source_item_id(work: &WorkEntry) -> Option<String> {
    let projected = work.projected.as_ref()?;
    projected
        .item
        .deferred_work()
        .map(|_| projected.source_item_id.to_string())
}

fn iso_ms(text: &str) -> Option<f64> {
    parse_iso_ms(text)
}

fn elapsed_ms(start: &str, end: &str) -> Option<f64> {
    Some((iso_ms(end)? - iso_ms(start)?).max(0.0))
}

fn max_iso<'a>(a: Option<&'a str>, b: Option<&'a str>) -> Option<&'a str> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => match (iso_ms(a), iso_ms(b)) {
            (None, _) => Some(b),
            (_, None) => Some(a),
            (Some(a_ms), Some(b_ms)) => Some(if b_ms > a_ms { b } else { a }),
        },
    }
}

fn is_live_subagent(item: &TurnItem) -> bool {
    matches!(item, TurnItem::Subagent(s) if status_is_active(&s.status))
}

fn same_subagent_batch(a: &TurnItem, b: &TurnItem) -> bool {
    a.run_id() == b.run_id() && a.provider_turn_id() == b.provider_turn_id()
}

fn is_compaction_command(message: &ChatMessage) -> bool {
    message.role == Role::User
        && js_trim(&message.text).to_lowercase() == "/compact"
        && message.attachments.is_empty()
}

fn idle_compaction_of(message: &ChatMessage) -> Option<IdleCompaction> {
    if !is_compaction_command(message) {
        return None;
    }
    if let Some(reason) = &message.idle_compaction {
        return Some(reason.clone());
    }
    (message.created_by == Some(t3_protocol::OrchestrationV2Actor::Agent)
        && message.creation_source == Some(t3_protocol::OrchestrationV2CreationSource::Server))
    .then_some(IdleCompaction::BeforeCacheExpires)
}

fn idle_compacting_label(reason: &IdleCompaction) -> &'static str {
    match reason {
        IdleCompaction::OnReturn => "Compacting…",
        _ => "Compacting before the cache expires…",
    }
}

fn idle_compaction_title(reason: &IdleCompaction) -> &'static str {
    match reason {
        IdleCompaction::OnReturn => "Context compacted before sending",
        _ => "Auto-compacted before cache expiry",
    }
}

/// `claudeResumeCompactionAge`.
fn resume_compaction_age(answer: &UserInputAttachmentAnswerPayload) -> Option<String> {
    let pattern = re!(
        r"^This session is ([0-9]+h [0-9]+m|[0-9]+m) old and uses [0-9]{1,3}(?:,[0-9]{3})* tokens\. Compact it before continuing\?$"
    );
    answer.answers.iter().find_map(|(id, chosen)| {
        let question = answer
            .question_text_by_id
            .as_ref()
            .and_then(|texts| texts.get(id))
            .unwrap_or(id);
        let age = pattern.captures(question)?.get(1)?.as_str().to_owned();
        let compact = "Compact and continue";
        let picked = match chosen {
            serde_json::Value::Array(values) => values.iter().any(|v| v.as_str() == Some(compact)),
            value => value.as_str() == Some(compact),
        };
        picked.then_some(age)
    })
}

/// `resolveUserMessagePresentation(message).attribution === null` for a user message.
fn is_own_user_message(message: &ChatMessage) -> bool {
    if message.role != Role::User
        || message.context.as_ref().is_some_and(|c| c.guest.is_some())
        || message.scheduled_task_id.is_some()
    {
        return false;
    }
    let agent = message.created_by == Some(t3_protocol::OrchestrationV2Actor::Agent);
    let legacy_prefix =
        re!(r"^\[Triggered by schedule task: [^\r\n]+\]\r?\n\r?\n").is_match(&message.text);
    let legacy_id = re!(r"^scheduled-task-message:(.+):[0-9]+:(?:scheduled|manual)$")
        .is_match(message.id.as_str());
    !(legacy_prefix && (legacy_id || agent)) && !agent
}

// ---- turn structure ------------------------------------------------------------------------

fn terminal_assistant_ids(entries: &[Entry]) -> HashSet<String> {
    let mut last_by_key: HashMap<String, String> = HashMap::new();
    let mut null_turn = 0;
    for entry in entries {
        let Some(message) = message(entry) else {
            continue;
        };
        if message.role == Role::User {
            null_turn += 1;
            continue;
        }
        let is_async = matches!(entry.projected().map(|p| &*p.item),
            Some(TurnItem::AssistantMessage(m)) if m.delivery.as_deref() == Some("async"));
        if message.role != Role::Assistant || is_async {
            continue;
        }
        let key = match &message.run_id {
            Some(run) => format!("turn:{run}"),
            None => format!("unkeyed:{null_turn}"),
        };
        last_by_key.insert(key, message.id.to_string());
    }
    last_by_key.into_values().collect()
}

fn assistant_item(
    entry: &TimelineEntry,
) -> Option<&t3_protocol::OrchestrationV2TurnItemAssistantMessage> {
    match entry.projected().map(|p| &*p.item) {
        Some(TurnItem::AssistantMessage(m)) if message(entry).is_some() => Some(m),
        _ => None,
    }
}

/// `retainedAssistantReplyEntryIds`: only an explicit final phase proves a reply cut short by
/// steering was an answer.
fn retained_assistant_reply_ids(entries: &[Entry]) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut last_by_attempt: Vec<(String, Entry)> = Vec::new();
    for entry in entries {
        if assistant_item(entry).is_some_and(|m| m.phase == Some(Phase::FinalAnswer)) {
            ids.insert(entry.id.clone());
        }
        let Some(attempt) = entry
            .attempt
            .as_ref()
            .filter(|a| a.status == AttemptStatus::Superseded)
        else {
            continue;
        };
        let notice = matches!(
            work_type(entry),
            Some(ItemType::SystemNotice | ItemType::Notification)
        );
        let output = matches!(
            entry.kind,
            EntryKind::Message { .. } | EntryKind::Work { .. }
        );
        if is_user(entry) || notice || !output {
            continue;
        }
        let slot = last_by_attempt
            .iter()
            .position(|(id, _)| id == attempt.id.as_str());
        let deferred_end = slot
            .and_then(|i| work(&last_by_attempt[i].1))
            .and_then(|w| w.item())
            .and_then(|item| item.deferred_work())
            .map(|d| d.last_ordinal);
        let ordinal = entry.projected().map(|p| p.item.ordinal());
        if let (Some(end), Some(ordinal)) = (deferred_end, ordinal)
            && end > ordinal
        {
            continue;
        }
        match slot {
            Some(i) => last_by_attempt[i].1 = entry.clone(),
            None => last_by_attempt.push((attempt.id.to_string(), entry.clone())),
        }
    }
    for (_, entry) in last_by_attempt {
        let Some(message) = message(&entry) else {
            continue;
        };
        let Some(item) = assistant_item(&entry) else {
            continue;
        };
        let superseded_at = entry
            .attempt
            .as_ref()
            .and_then(|a| a.completed_at.as_deref());
        let earlier = match (item.completed_at.as_ref(), superseded_at) {
            (Some(done), Some(at)) => matches!(
                (iso_ms(done.as_str()), iso_ms(at)),
                (Some(done), Some(at)) if done < at
            ),
            _ => false,
        };
        if !message.streaming
            && item.phase.is_none()
            && item.status == ItemStatus::Completed
            && earlier
        {
            ids.insert(entry.id.clone());
        }
    }
    ids
}

struct AttemptFold {
    deferred_work_item_ids: Vec<String>,
    run_id: RunId,
    attempt_id: String,
    created_at: String,
    hidden: Vec<String>,
}

fn superseded_attempt_folds(
    entries: &[Entry],
    unfolded_run_ids: &HashSet<String>,
    live_subagents: &HashSet<String>,
    retained_replies: &HashSet<String>,
) -> HashMap<String, AttemptFold> {
    let retained_attempts: HashSet<&str> = entries
        .iter()
        .filter(|e| retained_replies.contains(&e.id))
        .filter_map(|e| e.attempt.as_ref().map(|a| a.id.as_str()))
        .collect();
    let mut by_attempt: Vec<(String, Vec<&Entry>)> = Vec::new();
    for entry in entries {
        let Some(attempt) = entry
            .attempt
            .as_ref()
            .filter(|a| a.status == AttemptStatus::Superseded)
        else {
            continue;
        };
        if retained_attempts.contains(attempt.id.as_str())
            || unfolded_run_ids.contains(attempt.run_id.as_str())
            || is_user(entry)
            || event_type(entry) == Some(ItemType::Handoff)
            || matches!(entry.kind, EntryKind::SentMessage { .. })
            || entry_is_persistent_resource_card(entry)
            || live_subagents.contains(&entry.id)
            || work_type(entry) == Some(ItemType::SystemNotice)
        {
            continue;
        }
        match by_attempt
            .iter_mut()
            .find(|(id, _)| id == attempt.id.as_str())
        {
            Some((_, list)) => list.push(entry),
            None => by_attempt.push((attempt.id.to_string(), vec![entry])),
        }
    }
    by_attempt
        .into_iter()
        .filter_map(|(_, list)| {
            let first = list.first()?;
            let attempt = first.attempt.as_ref()?;
            Some((
                first.id.clone(),
                AttemptFold {
                    deferred_work_item_ids: list
                        .iter()
                        .filter_map(|e| work(e).and_then(source_item_id))
                        .collect(),
                    run_id: attempt.run_id.clone(),
                    attempt_id: attempt.id.to_string(),
                    created_at: first.created_at.clone(),
                    hidden: list.iter().map(|e| e.id.clone()).collect(),
                },
            ))
        })
        .collect()
}

/// `deriveUnsettledRunId`: after send, the previous turn stays active until its replacement.
fn unsettled_run_id(ctx: &RowContext) -> Option<String> {
    if let Some(run) = &ctx.running_run_id {
        return Some(run.to_string());
    }
    let run = ctx.latest_run.as_ref()?;
    let settled = run.completed_at.is_some()
        && !matches!(
            run.status,
            RunStatus::Running | RunStatus::Starting | RunStatus::Waiting
        );
    (!settled).then(|| run.run_id.to_string())
}

/// `liveSubagentCardEntryIds`: children can outlive their turn; keep their cards visible.
fn live_subagent_card_ids(entries: &[Entry]) -> HashSet<String> {
    let mut visible = HashSet::new();
    let mut batch: Vec<&Entry> = Vec::new();
    let flush = |batch: &mut Vec<&Entry>, visible: &mut HashSet<String>| {
        if batch
            .iter()
            .any(|e| e.event_item().is_some_and(is_live_subagent))
        {
            visible.extend(batch.iter().map(|e| e.id.clone()));
        }
        batch.clear();
    };
    for entry in entries {
        let Some(item) = entry
            .event_item()
            .filter(|_| event_type(entry) == Some(ItemType::Subagent))
        else {
            flush(&mut batch, &mut visible);
            continue;
        };
        if let Some(previous) = batch.last().and_then(|e| e.event_item())
            && !same_subagent_batch(previous, item)
        {
            flush(&mut batch, &mut visible);
        }
        batch.push(entry);
    }
    flush(&mut batch, &mut visible);
    visible
}

fn fold_run_id(entry: &TimelineEntry, runless_key: Option<&str>) -> Option<String> {
    if work_type(entry) == Some(ItemType::SystemNotice) {
        return None;
    }
    let own = |run: Option<&RunId>| run_str(run).or(runless_key).map(str::to_owned);
    if let Some(message) = assistant(entry) {
        return own(message.run_id.as_ref());
    }
    if let Some(work) = work(entry) {
        return own(work.run_id.as_ref());
    }
    let item = entry.event_item()?;
    if entry_is_persistent_resource_card(entry) || event_type(entry) == Some(ItemType::Subagent) {
        return own(item.run_id());
    }
    None
}

struct TurnGroup {
    entries: Vec<usize>,
    start_boundary: Option<String>,
    anchor_entry_id: String,
    /// `(index into entries, steer entry index)`: each steer after output starts a segment.
    steer_segments: Vec<(usize, usize)>,
}

struct TurnGroups {
    groups: Vec<(String, TurnGroup)>,
    runless_key: Option<String>,
}

fn group_by_turn(
    entries: &[Entry],
    fold_run: impl Fn(&TimelineEntry, Option<&str>, Option<&str>) -> Option<String>,
) -> TurnGroups {
    let mut prompt_index: HashMap<&str, usize> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if starts_response(entry)
            && let Some(run) = response_boundary_run_id(entry)
        {
            prompt_index.entry(run).or_insert(index);
        }
    }
    let mut groups: Vec<(String, TurnGroup)> = Vec::new();
    let mut runless_key: Option<String> = None;
    let mut response_key: Option<String> = None;
    let mut pending_boundary: Option<(String, String)> = None;
    for (index, entry) in entries.iter().enumerate() {
        if starts_response(entry) {
            pending_boundary = entries
                .get(index + 1)
                .map(|next| (entry.created_at.clone(), next.id.clone()));
            let boundary = response_boundary_run_id(entry);
            runless_key = boundary.is_none().then(|| format!("runless:{}", entry.id));
            response_key = boundary.map(str::to_owned).or_else(|| runless_key.clone());
            continue;
        }
        if is_steer(entry) {
            let steer_run = message(entry)
                .and_then(|m| m.run_id.as_ref())
                .map(|r| r.to_string())
                .or_else(|| response_key.clone());
            if let Some((_, group)) = steer_run
                .and_then(|run| groups.iter_mut().find(|(key, _)| *key == run))
                .filter(|(_, g)| !g.entries.is_empty())
            {
                if group.steer_segments.last().map(|s| s.0) == Some(group.entries.len()) {
                    group.steer_segments.pop();
                }
                group.steer_segments.push((group.entries.len(), index));
            }
            continue;
        }
        let Some(own) = fold_run(entry, runless_key.as_deref(), response_key.as_deref()) else {
            continue;
        };
        let run = match &response_key {
            Some(key) if prompt_index.get(own.as_str()).is_some_and(|&p| p > index) => key.clone(),
            _ => own,
        };
        let slot = match groups.iter().position(|(key, _)| *key == run) {
            Some(slot) => slot,
            None => {
                let (start_boundary, anchor) = match pending_boundary.take() {
                    Some((created, anchor)) => (Some(created), anchor),
                    None => (None, entry.id.clone()),
                };
                groups.push((
                    run,
                    TurnGroup {
                        entries: Vec::new(),
                        start_boundary,
                        anchor_entry_id: anchor,
                        steer_segments: Vec::new(),
                    },
                ));
                groups.len() - 1
            }
        };
        groups[slot].1.entries.push(index);
    }
    TurnGroups {
        groups,
        runless_key,
    }
}

fn group_is_streaming(entries: &[Entry], group: &TurnGroup) -> bool {
    group
        .entries
        .iter()
        .any(|&i| message(&entries[i]).is_some_and(|m| m.streaming))
}

fn blank_settled_reply(message: &ChatMessage) -> bool {
    message.role == Role::Assistant
        && !message.streaming
        && message.attachments.is_empty()
        && js_trim(&message.text).is_empty()
}

/// `timelineEntryToTurnFoldReplyEntry`.
fn fold_reply(entry: &TimelineEntry) -> Option<FoldReply<'_>> {
    if let Some(message) = assistant(entry) {
        if blank_settled_reply(message) {
            return None;
        }
        let item = assistant_item(entry);
        return Some(FoldReply::Assistant {
            id: &entry.id,
            text: &message.text,
            phase: item.and_then(|m| m.phase.as_ref()),
            is_async: item.is_some_and(|m| m.delivery.as_deref() == Some("async")),
        });
    }
    if let Some(work) = work(entry) {
        if work.question_answer.is_some() {
            return Some(FoldReply::QuestionAnswer);
        }
        if work.item_type == Some(ItemType::Reasoning) {
            return Some(FoldReply::Reasoning);
        }
        return Some(item_fold_reply(work.item()));
    }
    Some(item_fold_reply(entry.event_item()))
}

/// `deriveFoldRetainedAssistantEntryIds`. Reads entries before tool visibility filtering.
fn fold_retained_assistant_ids(entries: &[Entry]) -> HashSet<String> {
    let groups = group_by_turn(entries, |entry, runless, response| {
        fold_run_id(entry, runless).or_else(|| {
            if matches!(
                entry.kind,
                EntryKind::Work { .. } | EntryKind::Message { .. }
            ) {
                None
            } else {
                response.map(str::to_owned)
            }
        })
    });
    let mut retained = HashSet::new();
    for (_, group) in &groups.groups {
        if group_is_streaming(entries, group) {
            continue;
        }
        let steers: HashSet<usize> = group.steer_segments.iter().map(|s| s.0).collect();
        let mut replies = Vec::new();
        for index in 0..=group.entries.len() {
            if steers.contains(&index) {
                replies.push(FoldReply::Steer);
            }
            if let Some(reply) = group
                .entries
                .get(index)
                .and_then(|&i| fold_reply(&entries[i]))
            {
                replies.push(reply);
            }
        }
        retained.extend(retained_reply_ids(&replies));
    }
    retained
}

fn standalone_trailing_work_ids(
    entries: &[Entry],
    groups: &TurnGroups,
    terminal_ids: &HashSet<String>,
    unfolded: &HashSet<String>,
    runless_active: bool,
) -> HashSet<String> {
    let mut ids = HashSet::new();
    for (run, group) in &groups.groups {
        if unfolded.contains(run)
            || (runless_active && Some(run) == groups.runless_key.as_ref())
            || group_is_streaming(entries, group)
        {
            continue;
        }
        let Some(terminal) = group.entries.iter().rposition(|&i| {
            message(&entries[i]).is_some_and(|m| terminal_ids.contains(m.id.as_str()))
        }) else {
            continue;
        };
        for &i in &group.entries[terminal + 1..] {
            let entry = &entries[i];
            if let Some(work) = work(entry)
                && !is_compaction(entry)
                && !is_foldable_trailing_activity(work)
            {
                ids.insert(entry.id.clone());
            }
        }
    }
    ids
}

struct TurnFold {
    run_id: String,
    created_at: String,
    hidden: Vec<String>,
    /// Every entry in the segment, including the cards a fold never hides.
    members: Vec<String>,
    label: String,
}

struct FoldInput<'a> {
    entries: &'a [Entry],
    groups: &'a TurnGroups,
    terminal_ids: &'a HashSet<String>,
    latest_run: Option<&'a LatestRun>,
    unfolded: &'a HashSet<String>,
    runless_active: bool,
    live_subagents: &'a HashSet<String>,
    retained_replies: &'a HashSet<String>,
}

fn turn_folds(input: &FoldInput<'_>) -> HashMap<String, TurnFold> {
    let entries = input.entries;
    let interrupted: HashSet<&str> = entries
        .iter()
        .filter(|e| {
            matches!(
                event_type(e),
                Some(ItemType::RunInterruptRequest | ItemType::RunInterruptResult)
            )
        })
        .filter_map(|e| e.event_item().and_then(|i| run_str(i.run_id())))
        .collect();
    let latest_run_id = input.latest_run.map(|r| r.run_id.as_str());
    let mut folds = HashMap::new();
    for (run, group) in &input.groups.groups {
        if input.unfolded.contains(run)
            || (interrupted.contains(run.as_str())
                && (latest_run_id.is_none() || latest_run_id == Some(run.as_str())))
            || (input.runless_active && Some(run) == input.groups.runless_key.as_ref())
            || group_is_streaming(entries, group)
        {
            continue;
        }
        let members: Vec<&Entry> = group.entries.iter().map(|&i| &entries[i]).collect();
        let terminal_index = members
            .iter()
            .rposition(|e| message(e).is_some_and(|m| input.terminal_ids.contains(m.id.as_str())));
        let terminal_pos = terminal_index.unwrap_or(members.len());
        let visible_compaction = members
            .iter()
            .rev()
            .find(|e| is_compaction(e))
            .map(|e| &e.id);
        let mut hidden: Vec<String> = Vec::new();
        for (index, entry) in members.iter().enumerate() {
            if Some(index) == terminal_index {
                continue;
            }
            let foldable_trailing = work(entry).is_some_and(is_foldable_trailing_activity);
            if !is_compaction(entry) && index > terminal_pos && !foldable_trailing {
                continue;
            }
            if Some(&entry.id) == visible_compaction
                || entry_is_persistent_resource_card(entry)
                || input.live_subagents.contains(&entry.id)
                || input.retained_replies.contains(&entry.id)
                || failed_item(entry).is_some()
                || work_type(entry) == Some(ItemType::Notification)
                || work(entry).is_some_and(|w| w.question_answer.is_some())
            {
                continue;
            }
            hidden.push(entry.id.clone());
        }
        let hidden_set: HashSet<&str> = hidden.iter().map(String::as_str).collect();
        let hides_work = |segment: &[&Entry]| {
            segment
                .iter()
                .any(|e| hidden_set.contains(e.id.as_str()) && !is_compaction(e))
        };
        if hidden.is_empty() || !hides_work(&members) {
            continue;
        }
        let (Some(first), Some(last)) = (members.first(), members.last()) else {
            continue;
        };
        let stopped = interrupted.contains(run.as_str())
            || input
                .latest_run
                .is_some_and(|r| r.run_id.as_str() == run && r.status == RunStatus::Interrupted);
        let late_subagents: HashSet<&str> = members
            .iter()
            .enumerate()
            .filter(|(i, e)| *i > terminal_pos && event_type(e) == Some(ItemType::Subagent))
            .map(|(_, e)| e.id.as_str())
            .collect();
        let last_turn_entry = members
            .iter()
            .rev()
            .find(|e| !late_subagents.contains(e.id.as_str()))
            .unwrap_or(last);
        let last_end = entry_end(last_turn_entry);
        let start = group.start_boundary.as_deref().unwrap_or(&first.created_at);
        let elapsed = match input.latest_run {
            Some(LatestRun {
                run_id,
                started_at: Some(started),
                completed_at: Some(completed),
                ..
            }) if run_id.as_str() == run && !started.is_empty() && !completed.is_empty() => {
                elapsed_ms(started, completed)
            }
            _ => {
                let terminal_end = terminal_index
                    .and_then(|i| message(members[i]))
                    .map(|m| m.updated_at.as_str());
                elapsed_ms(
                    start,
                    max_iso(terminal_end, Some(last_end)).unwrap_or(last_end),
                )
            }
        };
        let duration = elapsed.map(format_duration);
        let label = match (stopped, duration) {
            (true, Some(d)) => format!("You stopped after {d}"),
            (true, None) => "You stopped this response".to_owned(),
            (false, Some(d)) => format!("Worked for {d}"),
            (false, None) => "Worked".to_owned(),
        };
        let segment_hidden = |segment: &[&Entry]| -> Vec<String> {
            segment
                .iter()
                .filter(|e| hidden_set.contains(e.id.as_str()))
                .map(|e| e.id.clone())
                .collect()
        };
        let first_end = group.steer_segments.first().map_or(members.len(), |s| s.0);
        let first_segment = &members[..first_end];
        folds.insert(
            group.anchor_entry_id.clone(),
            TurnFold {
                run_id: run.clone(),
                created_at: start.to_owned(),
                hidden: segment_hidden(first_segment),
                members: first_segment.iter().map(|e| e.id.clone()).collect(),
                label,
            },
        );
        for (index, &(start_index, steer_index)) in group.steer_segments.iter().enumerate() {
            let end = group
                .steer_segments
                .get(index + 1)
                .map_or(members.len(), |s| s.0);
            let segment = &members[start_index..end];
            let Some(anchor) = segment.first() else {
                continue;
            };
            if !hides_work(segment) {
                continue;
            }
            let steer = &entries[steer_index];
            let segment_end = segment
                .iter()
                .filter(|e| !late_subagents.contains(e.id.as_str()))
                .map(|e| entry_end(e))
                .fold(None, |acc, end| max_iso(acc, Some(end)))
                .unwrap_or(&steer.created_at);
            let label = match elapsed_ms(&steer.created_at, segment_end) {
                Some(ms) => format!("Continued for {}", format_duration(ms)),
                None => "Continued".to_owned(),
            };
            folds.insert(
                anchor.id.clone(),
                TurnFold {
                    run_id: format!("{run}:steer:{}", steer.id),
                    created_at: steer.created_at.clone(),
                    hidden: segment_hidden(segment),
                    members: segment.iter().map(|e| e.id.clone()).collect(),
                    label,
                },
            );
        }
    }
    folds
}

fn active_visual_response_run_ids(
    entries: &[Entry],
    unsettled: Option<&str>,
    is_working: bool,
) -> HashSet<String> {
    let mut runs = HashSet::new();
    let Some(unsettled) = unsettled else {
        return runs;
    };
    runs.insert(unsettled.to_owned());
    if !is_working {
        return runs;
    }
    for entry in &entries[response_start(entries)..] {
        if let Some(run) = entry_run_id(entry) {
            runs.insert(run.to_owned());
        }
    }
    runs
}

fn failed_run_ids(entries: &[Entry], latest_run: Option<&LatestRun>) -> HashSet<String> {
    let mut failed = HashSet::new();
    if let Some(run) = latest_run.filter(|r| r.status == RunStatus::Failed) {
        failed.insert(run.run_id.to_string());
    }
    for entry in entries {
        if let Some(run) = failed_item(entry).and_then(|i| run_str(i.run_id())) {
            failed.insert(run.to_owned());
        }
    }
    failed
}

// ---- entry filtering -------------------------------------------------------------------------

fn without_superseded_blank_replies(entries: &[Entry]) -> Vec<Entry> {
    let blank = |e: &TimelineEntry| message(e).is_some_and(blank_settled_reply);
    if !entries.iter().any(|e| blank(e)) {
        return entries.to_vec();
    }
    let answered: HashSet<&str> = entries
        .iter()
        .filter(|e| !blank(e))
        .filter_map(|e| assistant(e).and_then(|m| run_str(m.run_id.as_ref())))
        .collect();
    entries
        .iter()
        .filter(|e| {
            let run = message(e).and_then(|m| run_str(m.run_id.as_ref()));
            !matches!(e.kind, EntryKind::Message { .. })
                || run.is_none_or(|run| !answered.contains(run))
                || !blank(e)
        })
        .cloned()
        .collect()
}

/// `withoutSubagentDelegationRows`: hide delegation calls whose child card is on the timeline.
fn without_subagent_delegation_rows(entries: Vec<Entry>) -> Vec<Entry> {
    let mut children: HashMap<&str, HashSet<&str>> = HashMap::new();
    for entry in &entries {
        if let Some(TurnItem::Subagent(s)) = entry.event_item()
            && s.origin == Origin::AppOwned
            && let Some(run) = &s.run_id
        {
            children
                .entry(run.as_str())
                .or_default()
                .insert(s.subagent_id.as_str());
        }
    }
    let keep: Vec<bool> = entries
        .iter()
        .map(|entry| {
            let Some(work) = work(entry) else {
                return true;
            };
            if display_indicates_failure(work) {
                return true;
            }
            let Some(TurnItem::DynamicTool(d)) = work.item() else {
                return true;
            };
            let Some(run) = &d.run_id else {
                return true;
            };
            if !matches!(d.status, ItemStatus::Running | ItemStatus::Completed)
                || resolve_t3_mcp_tool(d.tool_name.as_deref(), None)
                    .is_none_or(|t| t.summary_action != "delegate")
            {
                return true;
            }
            let output = compact_dynamic_tool_output(d.output.as_ref());
            if output.as_ref().is_some_and(|o| o.is_error) {
                return true;
            }
            match output.and_then(|o| o.task_id) {
                Some(task) => !children
                    .get(run.as_str())
                    .is_some_and(|set| set.contains(task.as_str())),
                None => true,
            }
        })
        .collect();
    entries
        .into_iter()
        .zip(keep)
        .filter_map(|(entry, keep)| keep.then_some(entry))
        .collect()
}

/// `settleSupersededReasoning`: reasoning followed by anything else has finished.
fn settle_superseded_reasoning(entries: Vec<Entry>) -> Vec<Entry> {
    let last = entries.len().saturating_sub(1);
    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let settle = index != last
                && work(&entry).is_some_and(|w| {
                    w.item_type == Some(ItemType::Reasoning)
                        && w.tool_lifecycle_status == Some(ToolStatus::InProgress)
                });
            if !settle {
                return entry;
            }
            let mut settled = (*entry).clone();
            if let EntryKind::Work { entry: work } = &mut settled.kind {
                work.tool_lifecycle_status = Some(ToolStatus::Completed);
            }
            Arc::new(settled)
        })
        .collect()
}

fn is_pending_approval(work: &WorkEntry, pending: &HashSet<String>) -> bool {
    matches!(work.item(), Some(TurnItem::ApprovalRequest(a)) if pending.contains(a.request_id.as_str()))
}

fn shown_as_final_answer_only(entry: &TimelineEntry, pending: &HashSet<String>) -> bool {
    if let EntryKind::Event { .. } = entry.kind {
        return event_type(entry) != Some(ItemType::Subagent);
    }
    let Some(work) = work(entry) else {
        return true;
    };
    is_pending_approval(work, pending)
        || work.question_answer.is_some()
        || is_compaction(entry)
        || starts_response(entry)
        || work.tone == Tone::Error
        || work.source_activity_kind == Some("runtime.error")
        || (work.item_type == Some(ItemType::Error)
            && work.tool_lifecycle_status != Some(ToolStatus::Completed))
}

fn in_flight_steer_answer_ids(entries: &[Entry]) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut awaiting = false;
    let mut candidate: Option<String> = None;
    for entry in entries {
        if work_type(entry) == Some(ItemType::Reasoning) {
            continue;
        }
        let reply = assistant(entry);
        if let (Some(id), Some(_)) = (candidate.take(), reply) {
            ids.insert(id);
        }
        if is_steer(entry) {
            awaiting = true;
        } else if is_user(entry) {
            awaiting = false;
        } else if let Some(reply) = reply.filter(|_| awaiting) {
            candidate = Some(reply.id.to_string());
            awaiting = false;
        }
    }
    ids
}

/// Reads entries before tool visibility filters them, so hidden newer parent work still counts.
fn running_subagents_at_run_tail(entries: &[Entry], run: &str) -> usize {
    let mut running = 0;
    for entry in entries.iter().rev() {
        if let Some(m) = assistant(entry)
            && !m.streaming
            && run_str(m.run_id.as_ref()) == Some(run)
        {
            continue;
        }
        let Some(item) = entry.event_item() else {
            break;
        };
        if event_type(entry) != Some(ItemType::Subagent) || run_str(item.run_id()) != Some(run) {
            break;
        }
        if is_live_subagent(item) {
            running += 1;
        }
    }
    running
}

/// `timelineRowEntries`: the entries rows are built from, after visibility filters.
fn row_entries(entries: &[Entry], ctx: &RowContext) -> Vec<Entry> {
    let entries = without_superseded_blank_replies(entries);
    let shown = match ctx.tool_call_visibility {
        ToolCallVisibility::Zen => {
            let answering =
                ctx.is_working && !ctx.latest_run.as_ref().is_some_and(|r| r.turn_ended);
            let answering_run = if answering {
                unsettled_run_id(ctx)
            } else {
                None
            };
            let answering_from = if answering {
                response_start(&entries)
            } else {
                entries.len()
            };
            let terminal = terminal_assistant_ids(&entries);
            let steer_answers = in_flight_steer_answer_ids(&entries);
            let retained = retained_assistant_reply_ids(&entries);
            let fold_retained = fold_retained_assistant_ids(&entries);
            entries
                .iter()
                .enumerate()
                .filter(|(index, entry)| {
                    let Some(message) = message(entry) else {
                        return shown_as_final_answer_only(
                            entry,
                            &ctx.pending_approval_request_ids,
                        );
                    };
                    let id = message.id.as_str();
                    message.role != Role::Assistant
                        || ctx.revealed_message_id.as_deref() == Some(id)
                        || steer_answers.contains(id)
                        || retained.contains(&entry.id)
                        || ((terminal.contains(id) || fold_retained.contains(&entry.id))
                            && *index < answering_from
                            && answering_run
                                .as_deref()
                                .is_none_or(|run| run_str(message.run_id.as_ref()) != Some(run)))
                })
                .map(|(_, entry)| entry.clone())
                .collect()
        }
        ToolCallVisibility::ShowAll => entries,
        visibility => entries
            .into_iter()
            .filter(|entry| {
                work(entry).is_none_or(|w| {
                    !hidden_by_tool_call_visibility(w, visibility)
                        || w.item()
                            .and_then(|i| i.deferred_work())
                            .is_some_and(|d| d.deferred_turn == Some(true))
                })
            })
            .collect(),
    };
    without_subagent_delegation_rows(settle_superseded_reasoning(shown))
}

/// `deriveRevertTurnCountByUserMessageId`. Run ordinals keep increasing after a rewind; only
/// visible local runs define predecessors.
fn revert_turn_counts(
    entries: &[Entry],
    ctx: &RowContext,
    unsettled: Option<&str>,
) -> HashMap<String, i64> {
    let from_checkpoints: HashMap<Option<String>, i64>;
    let turn_count_by_run = match &ctx.available_revert_turn_counts {
        Some(counts) => counts,
        None => {
            from_checkpoints = ctx
                .checkpoints
                .iter()
                .filter(|c| !c.stale)
                .map(|c| (Some(c.run_id.to_string()), c.checkpoint_turn_count))
                .collect();
            &from_checkpoints
        }
    };
    let mut target_by_run: HashMap<String, Option<i64>> = HashMap::new();
    let mut by_message = HashMap::new();
    let gaps = &ctx.history_gap_ordinals;
    let mut next_gap = 0;
    let mut previous_run: Option<String> = None;
    for entry in entries {
        let projected = match &entry.kind {
            EntryKind::Message { projected, .. } => projected.as_ref(),
            EntryKind::Work { entry } => entry.projected.as_ref(),
            _ => continue,
        };
        if projected.is_some_and(|p| p.visibility == Visibility::Inherited) {
            continue;
        }
        if let Some(ordinal) = projected.map(|p| p.item.ordinal())
            && next_gap < gaps.len()
            && ordinal >= gaps[next_gap]
        {
            while next_gap < gaps.len() && ordinal >= gaps[next_gap] {
                next_gap += 1;
            }
            previous_run = None;
            target_by_run.clear();
        }
        let run = match &entry.kind {
            EntryKind::Message { message, .. } => run_str(message.run_id.as_ref()),
            EntryKind::Work { entry } if entry.item_type == Some(ItemType::Notification) => {
                run_str(entry.run_id.as_ref())
            }
            _ => None,
        };
        let Some(run) = run else {
            continue;
        };
        if !target_by_run.contains_key(run) {
            let target = match &previous_run {
                None => (next_gap == 0
                    && ctx.thread_start_checkpoint_available
                    && ctx
                        .available_revert_turn_counts
                        .as_ref()
                        .is_none_or(|counts| counts.contains_key(&None)))
                .then_some(0),
                Some(previous) => turn_count_by_run.get(&Some(previous.clone())).copied(),
            };
            target_by_run.insert(run.to_owned(), target);
            previous_run = Some(run.to_owned());
        }
        let Some(message) = message(entry) else {
            continue;
        };
        if message.role != Role::User || run_str(message.run_id.as_ref()) == unsettled {
            continue;
        }
        if !matches!(
            message.input_intent,
            Some(Intent::TurnStart | Intent::QueuedTurn)
        ) {
            continue;
        }
        if let Some(Some(target)) = target_by_run.get(run) {
            by_message.insert(message.id.to_string(), *target);
        }
    }
    by_message
}

// ---- rows --------------------------------------------------------------------------------

const LIVE_ACTIVITY_ROW_ID: &str = "live-activity-row";

fn work_group_id(entry_id: &str) -> String {
    format!("work-group:{entry_id}")
}

fn expanded_group_row(group_id: &str, created_at: &str, entries: Vec<WorkEntry>) -> Row {
    Row::new(
        format!("{group_id}:details"),
        created_at.to_owned(),
        RowKind::Work {
            entries,
            expanded_tool_group: true,
        },
    )
}

fn viewed_images_rows<'a>(
    group_id: &str,
    created_at: &str,
    entries: impl IntoIterator<Item = &'a WorkEntry>,
) -> Option<Row> {
    let images = viewed_images(entries);
    (!images.is_empty()).then(|| {
        Row::new(
            format!("{group_id}:viewed-images"),
            created_at.to_owned(),
            RowKind::ViewedImages { images },
        )
    })
}

/// A work entry that always stands alone instead of joining a tool group.
fn standalone_work(work: &WorkEntry, pending: &HashSet<String>) -> bool {
    is_pending_approval(work, pending)
        || (work.item_type == Some(ItemType::Error)
            && work.tool_lifecycle_status == Some(ToolStatus::Failed))
        || work.tone == Tone::Error
        || work.source_activity_kind == Some("runtime.error")
        || matches!(
            work.item_type,
            Some(ItemType::SystemNotice | ItemType::Notification | ItemType::TodoList)
        )
        || work.question_answer.is_some()
}

/// `deriveMessagesTimelineRows`.
pub fn derive_rows(all_entries: &[Entry], ctx: &RowContext) -> Vec<Row> {
    let entries = row_entries(all_entries, ctx);
    let pending = &ctx.pending_approval_request_ids;
    let latest_run = ctx.latest_run.as_ref();
    let unsettled = unsettled_run_id(ctx);
    let unsettled = unsettled.as_deref();
    let revert_counts = if ctx.supports_conversation_rollback {
        revert_turn_counts(all_entries, ctx, unsettled)
    } else {
        HashMap::new()
    };
    let terminal_ids = terminal_assistant_ids(&entries);
    let failed_runs = failed_run_ids(&entries, latest_run);
    let live_subagents = live_subagent_card_ids(&entries);
    let retained_replies = retained_assistant_reply_ids(&entries);
    let attempt_folds =
        superseded_attempt_folds(&entries, &failed_runs, &live_subagents, &retained_replies);
    let superseded_work_items: HashSet<&str> = attempt_folds
        .values()
        .flat_map(|f| f.deferred_work_item_ids.iter().map(String::as_str))
        .collect();
    let active_runs = active_visual_response_run_ids(&entries, unsettled, ctx.is_working);
    let runless_active = ctx.is_working && ctx.runless_work_active;
    let zen = ctx.tool_call_visibility == ToolCallVisibility::Zen;
    let groups = (!zen).then(|| group_by_turn(&entries, |e, runless, _| fold_run_id(e, runless)));
    let (folds, standalone_trailing) = match &groups {
        None => (HashMap::new(), HashSet::new()),
        Some(groups) => {
            let mut retained = retained_replies.clone();
            retained.extend(fold_retained_assistant_ids(all_entries));
            let folds = turn_folds(&FoldInput {
                entries: &entries,
                groups,
                terminal_ids: &terminal_ids,
                latest_run,
                unfolded: &active_runs,
                runless_active,
                live_subagents: &live_subagents,
                retained_replies: &retained,
            });
            let standalone = standalone_trailing_work_ids(
                &entries,
                groups,
                &terminal_ids,
                &active_runs,
                runless_active,
            );
            (folds, standalone)
        }
    };
    let entry_by_id: HashMap<&str, &Entry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut collapsed: HashSet<String> = HashSet::new();
    let mut collapsed_members: HashSet<String> = HashSet::new();
    for fold in folds.values() {
        if !ctx.expanded_run_ids.contains(&fold.run_id) {
            collapsed.extend(fold.hidden.iter().cloned());
            collapsed_members.extend(fold.members.iter().cloned());
        }
    }
    let mut collapsed_superseded: HashSet<String> = HashSet::new();
    for fold in attempt_folds.values() {
        if !ctx.expanded_attempt_ids.contains(&fold.attempt_id) {
            collapsed_superseded.extend(fold.hidden.iter().cloned());
        }
    }
    if !pending.is_empty() {
        for entry in &entries {
            if work(entry).is_some_and(|w| is_pending_approval(w, pending)) {
                collapsed.remove(&entry.id);
                collapsed_superseded.remove(&entry.id);
            }
        }
    }
    let run_is_active = |run: Option<&RunId>| match run {
        None => runless_active,
        Some(run) => active_runs.contains(run.as_str()),
    };
    let in_active_run = |w: &WorkEntry| {
        ctx.is_working
            && w.tool_lifecycle_status == Some(ToolStatus::InProgress)
            && match &w.run_id {
                None => runless_active,
                Some(run) => Some(run.as_str()) == unsettled,
            }
    };
    let active_header = if ctx.is_working {
        response_start(&entries)
    } else {
        entries.len()
    };
    let hidden_deferred_anchor = |w: &WorkEntry| {
        !matches!(
            ctx.tool_call_visibility,
            ToolCallVisibility::ShowAll | ToolCallVisibility::Zen
        ) && hidden_by_tool_call_visibility(w, ctx.tool_call_visibility)
    };

    // The live tail of the active response, newest last.
    let mut active_tool: Vec<&Entry> = Vec::new();
    if ctx.is_working && (unsettled.is_some() || runless_active) {
        let mut tail_attempt: Option<Option<&str>> = None;
        for entry in entries[active_header..].iter().rev() {
            let Some(w) = work(entry) else {
                break;
            };
            if hidden_deferred_anchor(w)
                || standalone_work(w, pending)
                || !run_is_active(w.run_id.as_ref())
                || w.source_activity_kind == Some("context-compaction")
                || collapsed.contains(&entry.id)
                || collapsed_superseded.contains(&entry.id)
                || folds.contains_key(&entry.id)
                || attempt_folds.contains_key(&entry.id)
            {
                break;
            }
            let attempt = entry.attempt.as_ref().map(|a| a.id.as_str());
            match tail_attempt {
                None => tail_attempt = Some(attempt),
                Some(tail) if tail != attempt => break,
                Some(_) => {}
            }
            active_tool.push(entry);
        }
    }
    active_tool.reverse();
    let visible_active: Vec<&Entry> = active_tool
        .iter()
        .copied()
        .filter(|e| work(e).is_some_and(|w| is_visible_in_group(w, true)))
        .collect();
    let active_anchor = active_tool.first().copied();
    let latest_visible = visible_active.last().copied();
    let latest_running = visible_active
        .iter()
        .rev()
        .copied()
        .find(|e| work(e).is_some_and(is_active_turn_activity));
    let keeps_live = latest_running.is_some()
        || (latest_visible
            .and_then(|e| work(e))
            .is_some_and(indicates_success)
            && pending.is_empty());
    let latest_failed = latest_running.is_none()
        && latest_visible.and_then(|e| work(e)).is_some_and(|w| {
            w.tool_lifecycle_status != Some(ToolStatus::Declined) && display_indicates_failure(w)
        });
    let latest_thought = visible_active.iter().rev().copied().find(|e| {
        work(e).is_some_and(|w| {
            w.item_type == Some(ItemType::Reasoning)
                && w.detail.as_deref().is_some_and(|d| !js_trim(d).is_empty())
        })
    });
    let active_placement = latest_visible.map(|e| e.id.clone());
    let active_work_row = match (active_anchor, latest_visible) {
        (Some(anchor), Some(latest)) if !latest_failed => work(latest_running.unwrap_or(latest))
            .map(|shown| {
                let group_id = work_group_id(&anchor.id);
                Row::new(
                    if keeps_live {
                        LIVE_ACTIVITY_ROW_ID.to_owned()
                    } else {
                        format!("work-live:{}", anchor.id)
                    },
                    anchor.created_at.clone(),
                    RowKind::WorkLive {
                        entry: Box::new(shown.clone()),
                        entries: visible_active
                            .iter()
                            .filter_map(|e| work(e).cloned())
                            .collect(),
                        expanded: ctx.expanded_work_group_ids.contains(&group_id),
                        group_id,
                        active: keeps_live,
                        thought: latest_thought.and_then(|e| work(e).cloned()).map(Box::new),
                    },
                )
            }),
        _ => None,
    };
    let active_work_ids: HashSet<&str> = if active_work_row.is_some() || latest_failed {
        active_tool.iter().map(|e| e.id.as_str()).collect()
    } else {
        HashSet::new()
    };

    // A bare `/compact` turn is the compaction itself; so is an answered "compact first?".
    let mut compaction_runs: HashMap<String, Option<IdleCompaction>> = HashMap::new();
    let mut compacted_runs: HashSet<String> = HashSet::new();
    let mut pending_resume_age: HashMap<String, String> = HashMap::new();
    let mut resume_age_by_entry: HashMap<String, String> = HashMap::new();
    for entry in &entries {
        if let Some(m) = message(entry)
            && let Some(run) = &m.run_id
            && is_compaction_command(m)
        {
            compaction_runs.insert(run.to_string(), idle_compaction_of(m));
        } else if let Some(w) = work(entry)
            && let Some(run) = &w.run_id
        {
            if is_compaction(entry) {
                compacted_runs.insert(run.to_string());
                if let Some(age) = pending_resume_age.remove(run.as_str()) {
                    resume_age_by_entry.insert(entry.id.clone(), age);
                }
            }
            if let Some(age) = w.question_answer.as_ref().and_then(resume_compaction_age) {
                pending_resume_age.insert(run.to_string(), age);
            }
        }
    }
    let compaction_title = |run: Option<&RunId>, entry_id: &str| -> Option<String> {
        let run = run?;
        if let Some(reason) = compaction_runs.get(run.as_str()) {
            return reason.as_ref().map(|r| idle_compaction_title(r).to_owned());
        }
        resume_age_by_entry
            .get(entry_id)
            .filter(|age| !age.is_empty())
            .map(|age| format!("Context compacted after {age} idle"))
    };
    let active_compaction = entries
        .iter()
        .find(|e| is_compaction(e) && work(e).is_some_and(in_active_run));
    let active_run_is_compaction =
        ctx.is_working && unsettled.is_some_and(|run| compaction_runs.contains_key(run));
    let compaction_run_finished = active_run_is_compaction
        && unsettled.is_some_and(|run| compacted_runs.contains(run))
        && active_compaction.is_none();
    let compaction_only_finished = compaction_run_finished
        && !entries.iter().any(|e| {
            entry_run_id(e) == unsettled
                && !is_compaction(e)
                && !message(e).is_some_and(is_compaction_command)
        });
    let running_compaction_run = (active_run_is_compaction && !compaction_run_finished)
        .then_some(unsettled)
        .flatten();
    let compacts_on_return = running_compaction_run.is_some_and(|run| {
        matches!(
            compaction_runs.get(run),
            Some(Some(IdleCompaction::OnReturn))
        )
    });
    let resume_compaction = active_compaction.filter(|e| {
        work(e).is_some_and(|w| w.run_id.is_some()) && resume_age_by_entry.contains_key(&e.id)
    });
    let active_compaction_run: Option<String> = if compacts_on_return {
        running_compaction_run.map(str::to_owned)
    } else {
        resume_compaction
            .and_then(|e| work(e))
            .and_then(|w| w.run_id.as_ref())
            .map(|r| r.to_string())
    };
    let ended_run = latest_run
        .filter(|r| r.turn_ended)
        .map(|r| r.run_id.as_str());
    let zen_answer_landed = zen
        && ended_run.is_some()
        && entries
            .iter()
            .rposition(|e| entry_run_id(e) == ended_run)
            .is_some_and(|i| i >= active_header);
    let working_suppressed = compaction_only_finished
        || zen_answer_landed
        || (running_compaction_run.is_some() && active_compaction_run.is_none());
    let working_row = || {
        let created_at = (if compacts_on_return {
            None
        } else {
            resume_compaction.map(|e| e.created_at.clone())
        })
        .or_else(|| ctx.active_turn_started_at.clone());
        Row::new(
            "working-indicator-row",
            created_at,
            RowKind::Working {
                compacting: active_compaction_run.is_some(),
            },
        )
    };
    let has_active_compaction =
        active_compaction.is_some() || (active_run_is_compaction && !compaction_run_finished);

    let mut rows: Vec<Row> = Vec::new();
    let mut has_activity_row = false;
    let mut index = 0;
    while index < entries.len() {
        let entry = &entries[index];
        index += 1;
        if ctx.is_working && index - 1 == active_header && !working_suppressed {
            rows.push(working_row());
        }
        if Some(&entry.id) == active_placement.as_ref()
            && let Some(row) = &active_work_row
        {
            rows.push(row.clone());
            if let RowKind::WorkLive {
                entries: grouped,
                group_id,
                expanded,
                active,
                ..
            } = &row.kind
            {
                has_activity_row |= *active;
                let created = row.created_at.as_deref().unwrap_or_default();
                if *expanded {
                    rows.push(expanded_group_row(group_id, created, grouped.clone()));
                }
                rows.extend(viewed_images_rows(group_id, created, grouped));
            }
        }
        if let Some(fold) = folds.get(&entry.id) {
            let expanded = ctx.expanded_run_ids.contains(&fold.run_id);
            let deferred = fold
                .members
                .iter()
                .filter_map(|id| entry_by_id.get(id.as_str()))
                .filter_map(|e| work(e).and_then(source_item_id))
                .filter(|id| !superseded_work_items.contains(id.as_str()))
                .collect();
            let ordinal = if expanded {
                entry_history_ordinal(Some(entry))
            } else {
                entry_history_ordinal(
                    fold.hidden
                        .last()
                        .and_then(|id| entry_by_id.get(id.as_str()))
                        .map(|e| &***e),
                )
            };
            rows.push(
                Row::new(
                    format!("turn-fold:{}", fold.run_id),
                    fold.created_at.clone(),
                    RowKind::TurnFold {
                        deferred_work_item_ids: deferred,
                        run_id: fold.run_id.clone(),
                        label: fold.label.clone(),
                        expanded,
                    },
                )
                .with_ordinal(ordinal),
            );
        }
        // A stopped compaction's own divider already says it stopped.
        if let Some(item) = entry.event_item() {
            let kind = event_type(entry);
            let run = run_str(item.run_id());
            if kind == Some(ItemType::RunInterruptRequest)
                || (kind == Some(ItemType::RunInterruptResult)
                    && run.is_some_and(|r| {
                        compaction_runs.contains_key(r) && compacted_runs.contains(r)
                    }))
            {
                continue;
            }
        }
        if collapsed.contains(&entry.id) || work(entry).is_some_and(hidden_deferred_anchor) {
            continue;
        }
        if let Some(fold) = attempt_folds.get(&entry.id) {
            let expanded = ctx.expanded_attempt_ids.contains(&fold.attempt_id);
            let ordinal = if expanded {
                entry_history_ordinal(Some(entry))
            } else {
                entry_history_ordinal(
                    fold.hidden
                        .last()
                        .and_then(|id| entry_by_id.get(id.as_str()))
                        .map(|e| &***e),
                )
            };
            rows.push(
                Row::new(
                    format!("attempt-fold:{}", fold.attempt_id),
                    fold.created_at.clone(),
                    RowKind::AttemptFold {
                        deferred_work_item_ids: fold.deferred_work_item_ids.clone(),
                        run_id: fold.run_id.clone(),
                        attempt_id: fold.attempt_id.clone(),
                        label: "Superseded attempt".to_owned(),
                        expanded,
                    },
                )
                .with_ordinal(ordinal),
            );
        }
        if collapsed_superseded.contains(&entry.id) || active_work_ids.contains(entry.id.as_str()) {
            continue;
        }
        match &entry.kind {
            EntryKind::Work { entry: w } if is_compaction(entry) => {
                let active = in_active_run(w);
                let run = w.run_id.as_ref();
                if active
                    && active_compaction_run.is_some()
                    && run_str(run) == active_compaction_run.as_deref()
                {
                    continue;
                }
                let reason = run
                    .and_then(|r| compaction_runs.get(r.as_str()))
                    .cloned()
                    .flatten();
                let item = w.item().filter(|i| matches!(i, TurnItem::Compaction(_)));
                let status = item.map(TurnItemExt::status);
                let failed = status == Some(&ItemStatus::Failed);
                let failure = match item {
                    Some(TurnItem::Compaction(c)) if failed => c
                        .summary
                        .as_deref()
                        .map(js_trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    _ => None,
                };
                let compacted = !(active && reason.is_some())
                    && status.is_some_and(|s| {
                        !matches!(
                            s,
                            ItemStatus::Failed | ItemStatus::Cancelled | ItemStatus::Interrupted
                        ) && !status_is_active(s)
                    });
                let label = match (&reason, active) {
                    (Some(reason), true) => idle_compacting_label(reason).to_owned(),
                    _ => w.label.clone(),
                };
                rows.push(
                    Row::new(
                        entry.id.clone(),
                        entry.created_at.clone(),
                        RowKind::ContextCompaction {
                            label,
                            token_counts: item.and_then(compaction_token_counts),
                            active,
                            title: compaction_title(run, &entry.id),
                            compacted,
                            failed,
                            failure,
                        },
                    )
                    .with_ordinal(entry_history_ordinal(Some(entry))),
                );
            }
            EntryKind::Work { entry: w } => {
                if w.run_id
                    .as_ref()
                    .is_some_and(|r| compacted_runs.contains(r.as_str()))
                    && w.question_answer
                        .as_ref()
                        .and_then(resume_compaction_age)
                        .is_some()
                {
                    continue;
                }
                if standalone_work(w, pending) {
                    rows.push(Row::new(
                        entry.id.clone(),
                        entry.created_at.clone(),
                        RowKind::Work {
                            entries: vec![w.clone()],
                            expanded_tool_group: false,
                        },
                    ));
                    continue;
                }
                let mut grouped = vec![w];
                if !standalone_trailing.contains(&entry.id) {
                    while let Some(next) = entries.get(index) {
                        let Some(nw) = work(next) else {
                            break;
                        };
                        if standalone_trailing.contains(&next.id)
                            || hidden_deferred_anchor(nw)
                            || nw.source_activity_kind == Some("context-compaction")
                            || standalone_work(nw, pending)
                            || active_work_ids.contains(next.id.as_str())
                            || collapsed.contains(&next.id)
                            || collapsed_superseded.contains(&next.id)
                            || folds.contains_key(&next.id)
                            || attempt_folds.contains_key(&next.id)
                            || nw.run_id != w.run_id
                            || next.attempt.as_ref().map(|a| &a.id)
                                != entry.attempt.as_ref().map(|a| &a.id)
                        {
                            break;
                        }
                        grouped.push(nw);
                        index += 1;
                    }
                }
                let visible: Vec<WorkEntry> = grouped
                    .into_iter()
                    .filter(|e| {
                        is_visible_in_group(
                            e,
                            in_active_run(e)
                                || (e.tool_lifecycle_status == Some(ToolStatus::InProgress)
                                    && e.run_id.as_ref().is_some_and(|r| {
                                        Some(r.as_str()) != unsettled
                                            && failed_runs.contains(r.as_str())
                                    })),
                        )
                    })
                    .cloned()
                    .collect();
                if visible.is_empty() {
                    continue;
                }
                let group_id = work_group_id(&entry.id);
                let expanded = ctx.expanded_work_group_ids.contains(&group_id);
                let created = entry.created_at.clone();
                let images = viewed_images_rows(&group_id, &created, &visible);
                if let Some(latest_active) = visible.iter().rev().find(|e| in_active_run(e)) {
                    rows.push(Row::new(
                        format!("work-live:{}", entry.id),
                        created.clone(),
                        RowKind::WorkLive {
                            entry: Box::new(latest_active.clone()),
                            entries: visible.clone(),
                            group_id: group_id.clone(),
                            expanded,
                            active: true,
                            thought: None,
                        },
                    ));
                    has_activity_row = true;
                    if expanded {
                        rows.push(expanded_group_row(&group_id, &created, visible));
                    }
                } else if visible.len() == 1 && is_tool_like(&visible[0]) {
                    rows.push(Row::new(
                        entry.id.clone(),
                        created,
                        RowKind::Work {
                            entries: visible,
                            expanded_tool_group: false,
                        },
                    ));
                } else {
                    let has_failure = visible
                        .iter()
                        .rev()
                        .find(|e| is_tool_like(e))
                        .is_some_and(display_indicates_failure);
                    let ordinal = visible
                        .last()
                        .and_then(|e| e.projected.as_ref())
                        .map(|p| p.item.ordinal());
                    rows.push(
                        Row::new(
                            format!("work-toggle:{}", entry.id),
                            created.clone(),
                            RowKind::WorkToggle {
                                run_id: w.run_id.clone(),
                                group_id: group_id.clone(),
                                hidden_count: visible.len(),
                                expanded,
                                has_failure,
                            },
                        )
                        .with_ordinal(ordinal),
                    );
                    if expanded {
                        rows.push(expanded_group_row(&group_id, &created, visible));
                    }
                }
                rows.extend(images);
            }
            EntryKind::ProposedPlan { plan } => rows.push(
                Row::new(
                    entry.id.clone(),
                    entry.created_at.clone(),
                    RowKind::ProposedPlan { plan: plan.clone() },
                )
                .with_ordinal(entry.history_ordinal),
            ),
            EntryKind::SentMessage { text, .. } => rows.push(
                Row::new(
                    entry.id.clone(),
                    entry.created_at.clone(),
                    RowKind::SentMessage { text: text.clone() },
                )
                .with_ordinal(entry.history_ordinal),
            ),
            EntryKind::Event { projected } => {
                if let Some(Row {
                    kind:
                        RowKind::Event {
                            projected: previous,
                            subagents,
                            ..
                        },
                    ..
                }) = rows.last_mut()
                    && matches!(&*previous.item, TurnItem::Subagent(_))
                    && matches!(&*projected.item, TurnItem::Subagent(_))
                    && same_subagent_batch(&previous.item, &projected.item)
                {
                    if subagents.is_empty() {
                        subagents.push(previous.clone());
                    }
                    subagents.push(projected.clone());
                    continue;
                }
                rows.push(Row::new(
                    entry.id.clone(),
                    entry.created_at.clone(),
                    RowKind::Event {
                        projected: projected.clone(),
                        subagents: Vec::new(),
                        resource_summary: false,
                    },
                ));
            }
            EntryKind::Message { message, projected } => {
                if let Some(run) = message
                    .run_id
                    .as_ref()
                    .filter(|_| is_compaction_command(message))
                {
                    let run = run.as_str();
                    if !compacted_runs.contains(run)
                        && Some(run) != active_compaction_run.as_deref()
                    {
                        let pending_compaction = Some(run) == running_compaction_run;
                        let label = match (pending_compaction, compaction_runs.get(run)) {
                            (true, Some(Some(reason))) => idle_compacting_label(reason),
                            (true, _) => "Compacting context",
                            (false, _) => "Context compaction",
                        };
                        rows.push(
                            Row::new(
                                format!("compaction:{run}"),
                                entry.created_at.clone(),
                                RowKind::ContextCompaction {
                                    label: label.to_owned(),
                                    token_counts: None,
                                    active: pending_compaction,
                                    title: None,
                                    compacted: false,
                                    failed: false,
                                    failure: None,
                                },
                            )
                            .with_ordinal(entry_history_ordinal(Some(entry))),
                        );
                    }
                    continue;
                }
                let is_assistant = message.role == Role::Assistant;
                let still_in_progress = is_assistant && run_is_active(message.run_id.as_ref());
                let show_meta = is_assistant
                    && terminal_ids.contains(message.id.as_str())
                    && !still_in_progress;
                rows.push(Row::new(
                    entry.id.clone(),
                    entry.created_at.clone(),
                    RowKind::Message {
                        message: message.clone(),
                        projected: projected.clone(),
                        show_assistant_meta: show_meta,
                        suppress_empty_response: false,
                        show_assistant_copy_button: show_meta,
                        assistant_copy_streaming: message.streaming || still_in_progress,
                        revert_turn_count: if message.role == Role::User {
                            revert_counts.get(message.id.as_str()).copied()
                        } else {
                            None
                        },
                        grouped_with_next: None,
                        grouped_with_previous: None,
                        continues_steer: None,
                    },
                ));
            }
        }
    }

    let reply_streaming = entries
        .last()
        .and_then(|e| assistant(e))
        .is_some_and(|m| m.streaming);
    let has_working_row = rows
        .iter()
        .any(|r| matches!(r.kind, RowKind::Working { .. }));
    if ctx.is_working && !has_working_row && active_header == entries.len() && !working_suppressed {
        rows.push(working_row());
    }
    if ctx.is_working
        && !latest_run.is_some_and(|r| r.turn_ended)
        && !reply_streaming
        && !has_active_compaction
        && !compaction_only_finished
        && (latest_failed || (!has_activity_row && pending.is_empty()))
    {
        match active_anchor.filter(|_| latest_failed) {
            Some(anchor) => {
                let group_id = work_group_id(&anchor.id);
                let expanded = ctx.expanded_work_group_ids.contains(&group_id);
                let grouped: Vec<WorkEntry> = visible_active
                    .iter()
                    .filter_map(|e| work(e).cloned())
                    .collect();
                rows.push(Row::new(
                    LIVE_ACTIVITY_ROW_ID,
                    ctx.active_turn_started_at.clone(),
                    RowKind::Thinking {
                        label: None,
                        group_id: Some(group_id.clone()),
                        expanded: Some(expanded),
                    },
                ));
                if expanded {
                    rows.push(expanded_group_row(
                        &group_id,
                        &anchor.created_at,
                        grouped.clone(),
                    ));
                }
                rows.extend(viewed_images_rows(&group_id, &anchor.created_at, &grouped));
            }
            None => {
                let waiting =
                    unsettled.map_or(0, |run| running_subagents_at_run_tail(all_entries, run));
                rows.push(Row::new(
                    LIVE_ACTIVITY_ROW_ID,
                    ctx.active_turn_started_at.clone(),
                    RowKind::Thinking {
                        label: match waiting {
                            0 => None,
                            1 => Some("Waiting on a subagent".to_owned()),
                            n => Some(format!("Waiting on {n} subagents")),
                        },
                        group_id: None,
                        expanded: None,
                    },
                ));
            }
        }
    }

    let rows = attach_trailing_tool_groups(attach_created_thread_summaries(
        rows,
        &entries,
        &collapsed_members,
    ));
    finish_grouping(rows)
}

fn attach_created_thread_summaries(
    rows: Vec<Row>,
    entries: &[Entry],
    collapsed_members: &HashSet<String>,
) -> Vec<Row> {
    let mut terminal_index: HashMap<String, usize> = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        if let RowKind::Message {
            message,
            show_assistant_meta: true,
            ..
        } = &row.kind
            && let Some(run) = &message.run_id
        {
            terminal_index.insert(run.to_string(), index);
        }
    }
    let mut created_by_run: HashMap<String, Vec<Row>> = HashMap::new();
    for entry in entries {
        let projected = match &entry.kind {
            EntryKind::Work { entry } => entry.projected.as_ref(),
            EntryKind::Event { projected } => Some(projected),
            _ => None,
        };
        if let Some(projected) = projected
            && matches!(&*projected.item, TurnItem::ThreadCreated(_))
            && let Some(run) = projected.item.run_id()
        {
            created_by_run
                .entry(run.to_string())
                .or_default()
                .push(Row::new(
                    format!("summary:{}", entry.id),
                    entry.created_at.clone(),
                    RowKind::Event {
                        projected: projected.clone(),
                        subagents: Vec::new(),
                        resource_summary: true,
                    },
                ));
        }
    }
    let mut result = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        if let RowKind::Event { projected, .. } = &row.kind
            && matches!(&*projected.item, TurnItem::ThreadCreated(_))
            && let Some(terminal) = projected
                .item
                .run_id()
                .and_then(|run| terminal_index.get(run.as_str()))
            && (collapsed_members.contains(&row.id) || index > *terminal)
        {
            continue;
        }
        let summaries = match &row.kind {
            RowKind::Message {
                message,
                show_assistant_meta: true,
                ..
            } => message
                .run_id
                .as_ref()
                .and_then(|run| created_by_run.get(run.as_str()))
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        result.push(row);
        result.extend(summaries);
    }
    result
}

fn attach_trailing_tool_groups(rows: Vec<Row>) -> Vec<Row> {
    let mut without_meta: HashSet<usize> = HashSet::new();
    let mut meta_after: HashMap<usize, Row> = HashMap::new();
    for (message_index, row) in rows.iter().enumerate() {
        let RowKind::Message {
            message,
            projected,
            show_assistant_meta: true,
            show_assistant_copy_button,
            assistant_copy_streaming,
            ..
        } = &row.kind
        else {
            continue;
        };
        let Some(run) = message
            .run_id
            .as_ref()
            .filter(|_| message.role == Role::Assistant)
        else {
            continue;
        };
        let mut last_trailing: Option<usize> = None;
        let mut has_tool_group = false;
        for (index, candidate) in rows.iter().enumerate().skip(message_index + 1) {
            match &candidate.kind {
                RowKind::Message { .. } => break,
                RowKind::WorkToggle {
                    run_id: Some(r), ..
                } if r == run => {
                    has_tool_group = true;
                    last_trailing = Some(index);
                }
                RowKind::Event {
                    projected,
                    resource_summary: true,
                    ..
                } if projected.item.run_id() == Some(run) => {
                    has_tool_group = true;
                    last_trailing = Some(index);
                }
                RowKind::Work {
                    entries,
                    expanded_tool_group,
                } if entries.iter().any(|e| e.run_id.as_ref() == Some(run)) => {
                    if !expanded_tool_group
                        && entries.iter().any(|e| {
                            is_tool_like(e)
                                || matches!(e.item(), Some(TurnItem::Error(err)) if err.status == ItemStatus::Failed)
                        })
                    {
                        has_tool_group = true;
                    }
                    if has_tool_group {
                        last_trailing = Some(index);
                    }
                }
                _ => {}
            }
        }
        let Some(last) = last_trailing else {
            continue;
        };
        without_meta.insert(message_index);
        meta_after.insert(
            last,
            Row::new(
                format!("assistant-meta:{}", message.id),
                rows[last]
                    .created_at
                    .clone()
                    .or_else(|| Some(message.updated_at.clone())),
                RowKind::AssistantMeta {
                    message: message.clone(),
                    projected: projected.clone(),
                    show_assistant_copy_button: *show_assistant_copy_button,
                    assistant_copy_streaming: *assistant_copy_streaming,
                },
            ),
        );
    }
    let mut result = Vec::with_capacity(rows.len() + meta_after.len());
    for (index, mut row) in rows.into_iter().enumerate() {
        if without_meta.contains(&index)
            && let RowKind::Message {
                show_assistant_meta,
                show_assistant_copy_button,
                ..
            } = &mut row.kind
        {
            *show_assistant_meta = false;
            *show_assistant_copy_button = false;
        }
        result.push(row);
        if let Some(meta) = meta_after.remove(&index) {
            result.push(meta);
        }
    }
    result
}

fn is_work_log(row: Option<&Row>) -> bool {
    matches!(
        row.map(|r| &r.kind),
        Some(
            RowKind::Work { .. }
                | RowKind::WorkToggle { .. }
                | RowKind::WorkLive { .. }
                | RowKind::Thinking { .. }
        )
    )
}

fn own_user_message(row: Option<&Row>) -> Option<&ChatMessage> {
    match row.map(|r| &r.kind) {
        Some(RowKind::Message { message, .. }) if is_own_user_message(message) => Some(message),
        _ => None,
    }
}

/// Per row: continues the work log, and for own messages (grouped next, grouped previous, continues steer).
type GroupFlags = (bool, Option<(bool, bool, bool)>);

/// Marks consecutive work rows and adjacent own messages so they draw as one block.
fn finish_grouping(rows: Vec<Row>) -> Vec<Row> {
    let flags: Vec<GroupFlags> = (0..rows.len())
        .map(|index| {
            let row = Some(&rows[index]);
            let next = rows.get(index + 1);
            if is_work_log(row) && is_work_log(next) {
                return (true, None);
            }
            let Some(message) = own_user_message(row) else {
                return (false, None);
            };
            let previous = index
                .checked_sub(1)
                .and_then(|i| own_user_message(rows.get(i)));
            let with_next = own_user_message(next).is_some();
            let with_previous = previous.is_some();
            if !with_next && !with_previous {
                return (false, None);
            }
            let continues_steer =
                previous.is_some_and(|p| message_is_steer(message) && message_is_steer(p));
            (false, Some((with_next, with_previous, continues_steer)))
        })
        .collect();
    rows.into_iter()
        .zip(flags)
        .map(|(mut row, (continues, grouping))| {
            row.continues_work_log = continues;
            if let (
                Some((next, previous, steer)),
                RowKind::Message {
                    grouped_with_next,
                    grouped_with_previous,
                    continues_steer,
                    ..
                },
            ) = (grouping, &mut row.kind)
            {
                *grouped_with_next = Some(next);
                *grouped_with_previous = Some(previous);
                *continues_steer = Some(steer);
            }
            row
        })
        .collect()
}

/// Reuses rows across derivations so a renderer can compare by pointer, and reports how many
/// leading rows are unchanged (`computeStableMessagesTimelineRows`).
#[derive(Debug, Default)]
pub struct RowsCache {
    rows: Vec<Arc<Row>>,
}

impl RowsCache {
    pub fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    /// Derives rows and returns the length of the unchanged prefix.
    pub fn update(&mut self, entries: &[Entry], ctx: &RowContext) -> usize {
        let next = derive_rows(entries, ctx);
        let previous: HashMap<&str, &Arc<Row>> =
            self.rows.iter().map(|row| (row.id.as_str(), row)).collect();
        let rows: Vec<Arc<Row>> = next
            .into_iter()
            .map(|row| match previous.get(row.id.as_str()) {
                Some(old) if ***old == row => Arc::clone(old),
                _ => Arc::new(row),
            })
            .collect();
        let prefix = rows
            .iter()
            .zip(&self.rows)
            .take_while(|(a, b)| Arc::ptr_eq(a, b))
            .count();
        self.rows = rows;
        prefix
    }
}
