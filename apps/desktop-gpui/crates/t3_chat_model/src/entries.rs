//! Timeline entries: one per visible turn item, plus client-side messages. Port of
//! `deriveTimelineEntriesFromVisibleTurnItems` and `projectedWorkEntry` in
//! `apps/web/src/session-logic.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use t3_protocol::{
    ChatAttachment, MessageId, OrchestrationMessageContext, OrchestrationV2Actor,
    OrchestrationV2CreationSource, OrchestrationV2ExecutionNode, OrchestrationV2IdleCompaction,
    OrchestrationV2LinkedSender, OrchestrationV2PlanArtifact,
    OrchestrationV2PlanArtifactProposedPlanStatus as PlanStatus,
    OrchestrationV2PlanStepStatus as StepStatus, OrchestrationV2ProjectedTurnItemVisibility,
    OrchestrationV2ProviderFailureClass as FailureClass, OrchestrationV2RunAttempt,
    OrchestrationV2RunAttemptStatus as AttemptStatus, OrchestrationV2TurnItem as TurnItem,
    OrchestrationV2TurnItemStatus as ItemStatus, OrchestrationV2UserMessageInputIntent as Intent,
    PlanId, RunAttemptId, RunId, ScheduledTaskId, ThreadId, TurnItemId,
    UserInputAttachmentAnswerPayload,
};

use crate::item::{ItemType, TurnItemExt, item_created_at, status_is_active};
use crate::projection::{Item, Projection, VisibleItem};
use crate::requests::with_answered_questions;
use crate::text::js_trim;
use crate::tools::{
    ToolActivity, classify_tool_activity, collect_tool_file_paths, compact_dynamic_tool_output,
    format_read_tool_label, format_search_tool_label, format_tokens, resolve_t3_mcp_tool_id,
    viewed_image_preview_path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
        }
    }
}

/// `ChatMessage` (`apps/web/src/types.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub id: MessageId,
    pub role: Role,
    pub text: String,
    pub attachments: Vec<ChatAttachment>,
    pub run_id: Option<RunId>,
    pub streaming: bool,
    pub context: Option<OrchestrationMessageContext>,
    pub created_by: Option<OrchestrationV2Actor>,
    pub creation_source: Option<OrchestrationV2CreationSource>,
    pub scheduled_task_id: Option<ScheduledTaskId>,
    pub sender_thread_id: Option<ThreadId>,
    pub linked_sender: Option<OrchestrationV2LinkedSender>,
    pub idle_compaction: Option<OrchestrationV2IdleCompaction>,
    pub created_at: String,
    pub updated_at: String,
    pub input_intent: Option<Intent>,
}

/// `ProposedPlan` (`apps/web/src/types.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProposedPlan {
    pub id: PlanId,
    pub run_id: Option<RunId>,
    pub plan_markdown: String,
    pub status: PlanStatus,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Thinking,
    Tool,
    Info,
    Error,
}

impl Tone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Tool => "tool",
            Self::Info => "info",
            Self::Error => "error",
        }
    }
}

/// `WorkLogToolLifecycleStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Idle,
    InProgress,
    Completed,
    Failed,
    Declined,
    Stopped,
}

impl ToolStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::InProgress => "inProgress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Declined => "declined",
            Self::Stopped => "stopped",
        }
    }
}

/// Where a projected row came from (`OrchestrationV2ProjectedTurnItem` minus the item).
#[derive(Debug, Clone, PartialEq)]
pub struct Projected {
    pub visibility: OrchestrationV2ProjectedTurnItemVisibility,
    pub source_thread_id: ThreadId,
    pub source_item_id: TurnItemId,
    pub item: Item,
}

impl Projected {
    fn from_visible(row: &VisibleItem) -> Self {
        Self {
            visibility: row.visibility.clone(),
            source_thread_id: row.source_thread_id.clone(),
            source_item_id: row.source_item_id.clone(),
            item: row.item.clone(),
        }
    }
}

/// `WorkLogEntry`. Display strings a row component derives (group summaries, live labels, tool
/// icons and surfaces) are not stored; renderers read them from `item`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkEntry {
    pub id: String,
    pub created_at: String,
    pub run_id: Option<RunId>,
    pub label: String,
    pub detail: Option<String>,
    pub command: Option<String>,
    pub changed_files: Option<Vec<String>>,
    pub tone: Tone,
    pub tool_title: Option<String>,
    pub viewed_image_path: Option<String>,
    pub source_activity_kind: Option<&'static str>,
    pub item_type: Option<ItemType>,
    pub tool_lifecycle_status: Option<ToolStatus>,
    pub question_answer: Option<UserInputAttachmentAnswerPayload>,
    /// `structuredPayload` and `projectedItem.item`: always the same item here.
    pub projected: Option<Projected>,
}

impl WorkEntry {
    pub fn item(&self) -> Option<&TurnItem> {
        self.projected.as_ref().map(|p| &*p.item)
    }
}

/// `TimelineAttempt`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineAttempt {
    pub id: RunAttemptId,
    pub run_id: RunId,
    pub status: AttemptStatus,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EntryKind {
    Message {
        message: ChatMessage,
        projected: Option<Projected>,
    },
    ProposedPlan {
        plan: ProposedPlan,
    },
    SentMessage {
        run_id: Option<RunId>,
        text: String,
    },
    Work {
        entry: WorkEntry,
    },
    Event {
        projected: Projected,
    },
}

/// `TimelineEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEntry {
    pub id: String,
    pub created_at: String,
    pub attempt: Option<TimelineAttempt>,
    pub history_ordinal: Option<i64>,
    pub kind: EntryKind,
}

impl TimelineEntry {
    pub fn kind_str(&self) -> &'static str {
        match &self.kind {
            EntryKind::Message { .. } => "message",
            EntryKind::ProposedPlan { .. } => "proposed-plan",
            EntryKind::SentMessage { .. } => "sent-message",
            EntryKind::Work { .. } => "work",
            EntryKind::Event { .. } => "event",
        }
    }

    pub fn message(&self) -> Option<&ChatMessage> {
        match &self.kind {
            EntryKind::Message { message, .. } => Some(message),
            _ => None,
        }
    }

    pub fn work(&self) -> Option<&WorkEntry> {
        match &self.kind {
            EntryKind::Work { entry } => Some(entry),
            _ => None,
        }
    }

    pub fn event_item(&self) -> Option<&TurnItem> {
        match &self.kind {
            EntryKind::Event { projected } => Some(&projected.item),
            _ => None,
        }
    }

    /// The projected item of a message, work or event entry.
    pub fn projected(&self) -> Option<&Projected> {
        match &self.kind {
            EntryKind::Message { projected, .. } => projected.as_ref(),
            EntryKind::Work { entry } => entry.projected.as_ref(),
            EntryKind::Event { projected } => Some(projected),
            _ => None,
        }
    }
}

/// Inputs of `deriveTimelineEntriesFromVisibleTurnItems` beyond the visible rows.
#[derive(Debug, Clone, Default)]
pub struct EntryOpts {
    /// Sent but not yet echoed by the server.
    pub optimistic_messages: Vec<ChatMessage>,
    /// Client-held messages placed by `createdAt`.
    pub anchored_messages: Vec<ChatMessage>,
    pub attachment_url_by_id: HashMap<String, String>,
}

const WORKSPACE_PREPARATION_INPUT: &str = "Preparing workspace";
const WORKSPACE_PREPARATION_FAILURE_CODE: &str = "workspace_preparation_failed";

/// `turnItemIsWorkspacePreparation`.
pub fn is_workspace_preparation(item: &TurnItem) -> bool {
    match item {
        TurnItem::CommandExecution(c) => c.input == WORKSPACE_PREPARATION_INPUT,
        TurnItem::RunInterruptRequest(_) | TurnItem::RunInterruptResult(_) => {
            *item.status() == ItemStatus::Cancelled
        }
        TurnItem::Error(e) => {
            e.status == ItemStatus::Cancelled
                && e.failure.code.as_deref() == Some(WORKSPACE_PREPARATION_FAILURE_CODE)
        }
        _ => false,
    }
}

/// `turnItemIsWithdrawnReply`.
fn is_withdrawn_reply(item: &TurnItem) -> bool {
    matches!(item, TurnItem::AssistantMessage(m)
        if m.status == ItemStatus::Cancelled
            && m.text.is_empty()
            && m.attachments.as_ref().is_none_or(Vec::is_empty))
}

fn is_standalone(kind: ItemType) -> bool {
    matches!(
        kind,
        ItemType::Fork
            | ItemType::Handoff
            | ItemType::RunInterruptRequest
            | ItemType::RunInterruptResult
            | ItemType::SecretRequest
            | ItemType::FeedbackRequest
            | ItemType::HandoffRequest
            | ItemType::LinkRequest
            | ItemType::Subagent
    )
}

/// `PERSISTENT_RESOURCE_V2_ITEM_TYPES`.
pub fn is_persistent_resource(kind: ItemType) -> bool {
    matches!(
        kind,
        ItemType::Fork
            | ItemType::ThreadCreated
            | ItemType::SecretRequest
            | ItemType::FeedbackRequest
            | ItemType::HandoffRequest
            | ItemType::LinkRequest
    )
}

/// `timelineEntryIsPersistentResourceCard`.
pub fn entry_is_persistent_resource_card(entry: &TimelineEntry) -> bool {
    entry
        .event_item()
        .and_then(TurnItemExt::item_type)
        .is_some_and(is_persistent_resource)
}

fn work_status(item: &TurnItem) -> ToolStatus {
    match item.status() {
        ItemStatus::Pending | ItemStatus::Running | ItemStatus::Waiting => ToolStatus::InProgress,
        ItemStatus::Completed => ToolStatus::Completed,
        ItemStatus::Idle => ToolStatus::Idle,
        ItemStatus::Failed => ToolStatus::Failed,
        ItemStatus::Cancelled | ItemStatus::Interrupted => {
            if item.tool_non_execution_kind() == Some("declined") {
                ToolStatus::Declined
            } else {
                ToolStatus::Stopped
            }
        }
        ItemStatus::Unrecognized(_) => ToolStatus::Idle,
    }
}

fn work_tone(kind: ItemType) -> Tone {
    match kind {
        ItemType::Error => Tone::Info,
        ItemType::Reasoning => Tone::Thinking,
        ItemType::CommandExecution
        | ItemType::FileChange
        | ItemType::FileSearch
        | ItemType::WebSearch
        | ItemType::DynamicTool
        | ItemType::Subagent
        | ItemType::ThreadCreated
        | ItemType::UserInputRequest
        | ItemType::ApprovalRequest => Tone::Tool,
        _ => Tone::Info,
    }
}

/// `contextCompactionTokenCounts`.
pub fn compaction_token_counts(item: &TurnItem) -> Option<(String, String)> {
    let TurnItem::Compaction(c) = item else {
        return None;
    };
    if c.status == ItemStatus::Running {
        return None;
    }
    Some((
        format_tokens(c.before_token_count?),
        format_tokens(c.after_token_count?),
    ))
}

/// `contextCompactionLabel`.
fn compaction_label(item: &TurnItem) -> String {
    match item.status() {
        ItemStatus::Failed => "Context compaction failed".into(),
        ItemStatus::Cancelled | ItemStatus::Interrupted => "Context compaction stopped".into(),
        status if status_is_active(status) => "Compacting context".into(),
        _ => match compaction_token_counts(item) {
            Some((before, after)) => format!("Context compacted {before} → {after} tokens"),
            None => "Context compacted".into(),
        },
    }
}

fn provider_error_presentation(
    item: &t3_protocol::OrchestrationV2TurnItemError,
) -> (String, String) {
    let usage_limit = item.failure.class == FailureClass::UsageLimit;
    let Some(retry) = &item.retry else {
        let title = item.title.as_deref().map(js_trim).filter(|t| !t.is_empty());
        let label = if usage_limit {
            "Usage limit reached".to_owned()
        } else {
            title.unwrap_or("Provider error").to_owned()
        };
        return (label, item.failure.message.clone());
    };
    let progress = match retry.max_attempts {
        None => retry.attempt.to_string(),
        Some(max) => format!("{}/{max}", retry.attempt),
    };
    let label = match item.status {
        ItemStatus::Running => format!("Retrying provider ({progress})"),
        ItemStatus::Completed => format!("Provider recovered ({progress} retries)"),
        ItemStatus::Failed if usage_limit => {
            format!("Usage limit reached after {progress} retries")
        }
        ItemStatus::Failed => format!("Provider error after {progress} retries"),
        _ => format!("Provider retry stopped ({progress})"),
    };
    let delay = match retry.retry_delay_ms {
        Some(delay) if item.status == ItemStatus::Running && delay > 0 => {
            if delay < 1_000 {
                format!(" Retrying in {delay}ms.")
            } else {
                let tenths = (delay + 50) / 100;
                let text = format!("{}.{}", tenths / 10, tenths % 10);
                format!(
                    " Retrying in {}s.",
                    text.strip_suffix(".0").unwrap_or(&text)
                )
            }
        }
        _ => String::new(),
    };
    (label, format!("{}{delay}", item.failure.message))
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|t| !t.is_empty()).map(str::to_owned)
}

fn projected_work_entry(row: &VisibleItem) -> WorkEntry {
    let item = &*row.item;
    let kind = item.item_type().unwrap_or(ItemType::Notification);
    let title = item.title().map(js_trim).filter(|t| !t.is_empty());
    let viewed_image_path = match item {
        TurnItem::DynamicTool(d) => viewed_image_preview_path(d.viewed_image_path.as_deref()),
        _ => None,
    };
    let mut entry = WorkEntry {
        id: item.id().to_string(),
        created_at: item_created_at(item).to_owned(),
        run_id: item.run_id().cloned(),
        label: String::new(),
        detail: None,
        command: None,
        changed_files: None,
        tone: work_tone(kind),
        tool_title: None,
        viewed_image_path,
        source_activity_kind: None,
        item_type: Some(kind),
        tool_lifecycle_status: Some(work_status(item)),
        question_answer: None,
        projected: Some(Projected::from_visible(row)),
    };
    let or_title = |fallback: &str| title.unwrap_or(fallback).to_owned();
    match item {
        TurnItem::ThreadCreated(_) => entry.label = "Created thread".into(),
        TurnItem::Compaction(c) => {
            entry.label = compaction_label(item);
            entry.source_activity_kind = Some("context-compaction");
            entry.detail = non_empty(c.summary.as_deref());
        }
        TurnItem::Reasoning(r) => {
            entry.label = or_title("Thinking");
            entry.detail = non_empty(Some(&r.text));
        }
        TurnItem::CommandExecution(c) => {
            entry.label = or_title("Ran command");
            entry.command = Some(c.input.clone());
            entry.tool_title = Some(or_title("Command"));
        }
        TurnItem::FileChange(f) => {
            let changes = f.changes.as_ref().filter(|c| !c.is_empty());
            entry.label = match (title, changes) {
                (Some(title), _) => title.to_owned(),
                (None, Some(changes)) if changes.len() > 1 => {
                    format!("Changed {} files", changes.len())
                }
                (None, _) => format!("Changed {}", f.file_name),
            };
            entry.changed_files = Some(match changes {
                Some(changes) => changes.iter().map(|c| c.path.clone()).collect(),
                None => vec![f.file_name.clone()],
            });
            entry.tool_title = Some(or_title("File change"));
        }
        TurnItem::FileSearch(f) => {
            let record = serde_json::to_value(item).ok();
            entry.label = title
                .map(str::to_owned)
                .or_else(|| format_search_tool_label(record.as_ref().and_then(Value::as_object)))
                .unwrap_or_else(|| "Searched files".into());
            entry.detail = non_empty(f.pattern.as_deref());
            entry.tool_title = Some(or_title("File search"));
        }
        TurnItem::WebSearch(w) => {
            entry.label = or_title("Searched the web");
            entry.detail = w
                .patterns
                .as_ref()
                .filter(|p| !p.is_empty())
                .map(|p| p.join(", "));
            entry.tool_title = Some(or_title("Web search"));
        }
        TurnItem::Checkpoint(c) => {
            entry.label = or_title("Checkpoint captured");
            entry.changed_files = Some(c.files.iter().map(|f| f.path.clone()).collect());
        }
        TurnItem::SystemNotice(n) => {
            entry.label = n.message.clone();
            let info = n
                .level
                .as_ref()
                .is_none_or(|level| level.as_str() == "info");
            if !info {
                entry.source_activity_kind = Some("runtime.warning");
            }
        }
        TurnItem::Error(e) => {
            let (label, detail) = provider_error_presentation(e);
            entry.label = label;
            entry.detail = Some(detail);
            if e.failure.class == FailureClass::UsageLimit && e.status != ItemStatus::Completed {
                entry.source_activity_kind = Some("runtime.warning");
            } else if e.retry.is_none() {
                entry.source_activity_kind = Some("runtime.error");
            }
        }
        TurnItem::DynamicTool(d) => {
            let mut data = serde_json::Map::new();
            if let Some(name) = &d.tool_name {
                data.insert("toolName".into(), Value::String(name.clone()));
            }
            data.insert("input".into(), d.input.clone());
            let classified = classify_tool_activity(Some("dynamic_tool_call"), None, Some(&data));
            let read_path = collect_tool_file_paths(&serde_json::json!({ "input": d.input }))
                .into_iter()
                .next();
            let tool_call = || d.tool_name.clone().unwrap_or_else(|| "Tool call".into());
            entry.label = match title {
                Some(title) => title.to_owned(),
                None => match classified {
                    ToolActivity::Read => {
                        format_read_tool_label(read_path.as_deref().unwrap_or(""), 0)
                    }
                    ToolActivity::Search => {
                        let mut input = serde_json::Map::new();
                        input.insert("input".into(), d.input.clone());
                        format_search_tool_label(Some(&input)).unwrap_or_else(tool_call)
                    }
                    _ => tool_call(),
                },
            };
            entry.tool_title = Some(
                title
                    .map(str::to_owned)
                    .or_else(|| d.tool_name.clone())
                    .unwrap_or_else(|| "Tool".into()),
            );
        }
        TurnItem::TodoList(t) => {
            let done = t
                .steps
                .iter()
                .filter(|s| s.status == StepStatus::Completed)
                .count();
            let total = t.steps.len();
            let current = t
                .steps
                .iter()
                .find(|s| s.status == StepStatus::Running)
                .or_else(|| t.steps.iter().find(|s| s.status == StepStatus::Pending));
            entry.label = match current {
                Some(step) => format!("Tasks {done}/{total} · {}", step.text),
                None => format!("Tasks {done}/{total}"),
            };
        }
        TurnItem::ApprovalRequest(a) => {
            entry.label = or_title("Approval requested");
            entry.detail = Some(
                a.prompt
                    .clone()
                    .unwrap_or_else(|| a.request_kind.as_str().to_owned()),
            );
        }
        TurnItem::UserInputRequest(u) => {
            entry.label = title.map_or_else(
                || {
                    if u.question_answer.is_some() {
                        "Answered questions".into()
                    } else {
                        "Input requested".into()
                    }
                },
                str::to_owned,
            );
            entry.question_answer = u.question_answer.clone();
        }
        _ => entry.label = title.map_or_else(|| kind.as_str().replace('_', " "), str::to_owned),
    }
    entry
}

/// `sentMessageFromToolItem`. `html-render` and `mcp-app` entries are not derived yet; those
/// tool calls stay work rows.
fn sent_message(item: &TurnItem) -> Option<String> {
    let TurnItem::DynamicTool(d) = item else {
        return None;
    };
    if d.status != ItemStatus::Completed {
        return None;
    }
    let name = d.tool_name.as_deref();
    if name != Some("execute") && resolve_t3_mcp_tool_id(name).as_deref() != Some("send_to_user") {
        return None;
    }
    let output = compact_dynamic_tool_output(d.output.as_ref())?;
    if output.is_error {
        None
    } else {
        output.sent_message
    }
}

struct AttemptResolver<'a> {
    by_root: HashMap<&'a str, &'a OrchestrationV2RunAttempt>,
    nodes: HashMap<&'a str, &'a OrchestrationV2ExecutionNode>,
}

impl<'a> AttemptResolver<'a> {
    fn new(
        attempts: &'a [OrchestrationV2RunAttempt],
        nodes: &'a [OrchestrationV2ExecutionNode],
    ) -> Self {
        Self {
            by_root: attempts
                .iter()
                .map(|a| (a.root_node_id.as_str(), a))
                .collect(),
            nodes: nodes.iter().map(|n| (n.id.as_str(), n)).collect(),
        }
    }

    fn resolve(&self, item: &TurnItem) -> Option<TimelineAttempt> {
        let run_id = item.run_id()?;
        let mut node_id = Some(item.node_id()?.as_str());
        let mut visited = HashSet::new();
        while let Some(id) = node_id {
            if !visited.insert(id) {
                return None;
            }
            if let Some(attempt) = self.by_root.get(id).filter(|a| &a.run_id == run_id) {
                return Some(timeline_attempt(attempt));
            }
            let node = self.nodes.get(id)?;
            if let Some(attempt) = self
                .by_root
                .get(node.root_node_id.as_str())
                .filter(|a| &a.run_id == run_id)
            {
                return Some(timeline_attempt(attempt));
            }
            node_id = node.parent_node_id.as_ref().map(|id| id.as_str());
        }
        None
    }
}

fn timeline_attempt(attempt: &OrchestrationV2RunAttempt) -> TimelineAttempt {
    TimelineAttempt {
        id: attempt.id.clone(),
        run_id: attempt.run_id.clone(),
        status: attempt.status.clone(),
        completed_at: attempt.completed_at.as_ref().map(|t| t.as_str().to_owned()),
    }
}

fn message_from_item(row: &VisibleItem, opts: &EntryOpts) -> ChatMessage {
    let item = &*row.item;
    let preview = |attachments: &[ChatAttachment]| -> Vec<ChatAttachment> {
        attachments
            .iter()
            .map(|attachment| with_preview_url(attachment, &opts.attachment_url_by_id))
            .collect()
    };
    let mut message = ChatMessage {
        id: MessageId::new(""),
        role: Role::Assistant,
        text: String::new(),
        attachments: Vec::new(),
        run_id: item.run_id().cloned(),
        streaming: false,
        context: None,
        created_by: None,
        creation_source: None,
        scheduled_task_id: None,
        sender_thread_id: None,
        linked_sender: None,
        idle_compaction: None,
        created_at: item_created_at(item).to_owned(),
        updated_at: item.updated_at().as_str().to_owned(),
        input_intent: None,
    };
    match item {
        TurnItem::UserMessage(m) => {
            message.id = m.message_id.clone();
            message.role = Role::User;
            message.text = m.text.clone();
            message.attachments = preview(&m.attachments);
            message.context = m.context.clone();
            message.created_by = Some(m.created_by.clone());
            message.creation_source = Some(m.creation_source.clone());
            message.scheduled_task_id = m.scheduled_task_id.clone();
            message.sender_thread_id = m.sender_thread_id.clone();
            message.linked_sender = m.linked_sender.clone();
            message.idle_compaction = m.idle_compaction.clone();
            message.input_intent = Some(m.input_intent.clone());
        }
        TurnItem::AssistantMessage(m) => {
            message.id = m.message_id.clone();
            message.text = m.text.clone();
            message.attachments = preview(m.attachments.as_deref().unwrap_or_default());
            message.streaming = m.streaming;
        }
        _ => {}
    }
    message
}

fn with_preview_url(attachment: &ChatAttachment, urls: &HashMap<String, String>) -> ChatAttachment {
    if urls.is_empty() {
        return attachment.clone();
    }
    let mut value = serde_json::to_value(attachment).unwrap_or(Value::Null);
    let url = value
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| urls.get(id))
        .filter(|url| !url.is_empty());
    match (url, value.as_object_mut()) {
        (Some(url), Some(map)) => {
            map.insert("previewUrl".into(), Value::String(url.clone()));
            serde_json::from_value(value).unwrap_or_else(|_| attachment.clone())
        }
        _ => attachment.clone(),
    }
}

/// `deriveTimelineEntriesFromVisibleTurnItems`.
pub fn derive_entries_from(
    visible: &[VisibleItem],
    attempts: &[OrchestrationV2RunAttempt],
    nodes: &[OrchestrationV2ExecutionNode],
    plans: &[OrchestrationV2PlanArtifact],
    opts: &EntryOpts,
) -> Vec<Arc<TimelineEntry>> {
    let attempts = AttemptResolver::new(attempts, nodes);
    let plan_status: HashMap<&str, &PlanStatus> = plans
        .iter()
        .filter_map(|plan| match plan {
            OrchestrationV2PlanArtifact::ProposedPlan(p) => Some((p.id.as_str(), &p.status)),
            _ => None,
        })
        .collect();
    let folded_answer_run: HashMap<String, Option<RunId>> = visible
        .iter()
        .filter_map(|row| match &*row.item {
            TurnItem::UserInputRequest(u) => u.question_answer.as_ref().map(|answer| {
                (
                    format!("async-answer:{}", answer.request_id),
                    u.run_id.clone(),
                )
            }),
            _ => None,
        })
        .collect();
    let mut committed: HashSet<String> = HashSet::new();
    let mut entries: Vec<TimelineEntry> = Vec::with_capacity(visible.len());
    for row in visible {
        let item = &*row.item;
        let Some(kind) = item.item_type() else {
            continue;
        };
        if is_workspace_preparation(item) && item.deferred_work().is_none() {
            continue;
        }
        if kind == ItemType::Checkpoint || is_withdrawn_reply(item) {
            continue;
        }
        if let TurnItem::UserMessage(m) = item {
            if m.input_intent == Intent::QueuedTurn && m.status == ItemStatus::Pending {
                continue;
            }
            if folded_answer_run
                .get(m.message_id.as_str())
                .is_some_and(|run| run.as_ref() == m.run_id.as_ref())
            {
                continue;
            }
        }
        let created_at = item_created_at(item).to_owned();
        let attempt = attempts.resolve(item);
        let id = item.id().to_string();
        let entry = |kind: EntryKind, history_ordinal: Option<i64>| TimelineEntry {
            id: id.clone(),
            created_at: created_at.clone(),
            attempt: attempt.clone(),
            history_ordinal,
            kind,
        };
        match item {
            TurnItem::Notification(n) => {
                entries.push(entry(
                    EntryKind::Work {
                        entry: WorkEntry {
                            id: id.clone(),
                            created_at: created_at.clone(),
                            run_id: n.run_id.clone(),
                            label: n.summary.clone(),
                            detail: None,
                            command: None,
                            changed_files: None,
                            tone: Tone::Info,
                            tool_title: None,
                            viewed_image_path: None,
                            source_activity_kind: None,
                            item_type: Some(kind),
                            tool_lifecycle_status: None,
                            question_answer: None,
                            projected: Some(Projected::from_visible(row)),
                        },
                    },
                    None,
                ));
            }
            TurnItem::UserMessage(_) | TurnItem::AssistantMessage(_) => {
                let message = message_from_item(row, opts);
                committed.insert(message.id.to_string());
                entries.push(TimelineEntry {
                    id: message.id.to_string(),
                    created_at: created_at.clone(),
                    attempt: attempt.clone(),
                    history_ordinal: None,
                    kind: EntryKind::Message {
                        message,
                        projected: Some(Projected::from_visible(row)),
                    },
                });
            }
            TurnItem::ProposedPlan(p) => {
                let status = plan_status
                    .get(p.plan_id.as_str())
                    .map_or(PlanStatus::Active, |s| (*s).clone());
                entries.push(entry(
                    EntryKind::ProposedPlan {
                        plan: ProposedPlan {
                            id: p.plan_id.clone(),
                            run_id: p.run_id.clone(),
                            plan_markdown: p.markdown.clone(),
                            status,
                            created_at: created_at.clone(),
                            updated_at: p.updated_at.as_str().to_owned(),
                        },
                    },
                    Some(p.ordinal),
                ));
            }
            _ => {
                if let Some(text) = sent_message(item) {
                    entries.push(entry(
                        EntryKind::SentMessage {
                            run_id: item.run_id().cloned(),
                            text,
                        },
                        Some(item.ordinal()),
                    ));
                } else if is_standalone(kind) {
                    entries.push(entry(
                        EntryKind::Event {
                            projected: Projected::from_visible(row),
                        },
                        None,
                    ));
                } else {
                    entries.push(entry(
                        EntryKind::Work {
                            entry: projected_work_entry(row),
                        },
                        None,
                    ));
                }
            }
        }
    }

    let mut retained: HashSet<String> = committed;
    retained.extend(folded_answer_run.into_keys());
    for message in &opts.anchored_messages {
        if !retained.insert(message.id.to_string()) {
            continue;
        }
        let entry = TimelineEntry {
            id: message.id.to_string(),
            created_at: message.created_at.clone(),
            attempt: None,
            history_ordinal: None,
            kind: EntryKind::Message {
                message: message.clone(),
                projected: None,
            },
        };
        match entries
            .iter()
            .position(|candidate| candidate.created_at > message.created_at)
        {
            Some(index) => entries.insert(index, entry),
            None => entries.push(entry),
        }
    }
    for message in &opts.optimistic_messages {
        if message.input_intent != Some(Intent::QueuedTurn)
            && retained.insert(message.id.to_string())
        {
            entries.push(TimelineEntry {
                id: message.id.to_string(),
                created_at: message.created_at.clone(),
                attempt: None,
                history_ordinal: None,
                kind: EntryKind::Message {
                    message: message.clone(),
                    projected: None,
                },
            });
        }
    }
    entries.into_iter().map(Arc::new).collect()
}

/// Timeline entries for a thread, as the web client derives them from its projection.
pub fn derive_entries(projection: &Projection, opts: &EntryOpts) -> Vec<Arc<TimelineEntry>> {
    derive_entries_from(
        &with_answered_questions(projection),
        &projection.attempts,
        &projection.nodes,
        &projection.plans,
        opts,
    )
}
