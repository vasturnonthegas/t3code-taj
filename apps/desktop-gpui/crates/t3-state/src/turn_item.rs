//! Common accessors over the generated turn-item union.

use t3_contracts::types::{
    OrchestrationGetTurnItemSuccessItem,
    OrchestrationV2ThreadProjectionTurnItemsItemCase0DeferredWork as DeferredWork,
    OrchestrationV2TurnItemStatus, OrchestrationV2UserMessageInputIntent,
};

/// One timeline entry (`OrchestrationV2TurnItem`), as `turn-item.updated` carries it.
pub type TurnItem = OrchestrationGetTurnItemSuccessItem;

macro_rules! turn_item_variants {
    ($mac:ident) => {
        $mac! {
            Notification => "notification",
            UserMessage => "user_message",
            AssistantMessage => "assistant_message",
            Reasoning => "reasoning",
            ProposedPlan => "proposed_plan",
            TodoList => "todo_list",
            UserInputRequest => "user_input_request",
            FileChange => "file_change",
            CommandExecution => "command_execution",
            FileSearch => "file_search",
            WebSearch => "web_search",
            ApprovalRequest => "approval_request",
            Checkpoint => "checkpoint",
            RunInterruptRequest => "run_interrupt_request",
            RunInterruptResult => "run_interrupt_result",
            SystemNotice => "system_notice",
            Error => "error",
            Compaction => "compaction",
            Handoff => "handoff",
            Fork => "fork",
            ThreadCreated => "thread_created",
            SecretRequest => "secret_request",
            LinkRequest => "link_request",
            FeedbackRequest => "feedback_request",
            HandoffRequest => "handoff_request",
            Subagent => "subagent",
            DynamicTool => "dynamic_tool",
        }
    };
}

macro_rules! accessors {
    ($($variant:ident => $tag:literal,)*) => {
        impl TurnItemExt for TurnItem {
            fn id(&self) -> &str {
                match self { $(TurnItem::$variant { id, .. } => id,)* }
            }
            fn ordinal(&self) -> i64 {
                match self { $(TurnItem::$variant { ordinal, .. } => *ordinal,)* }
            }
            fn run_id(&self) -> Option<&str> {
                match self { $(TurnItem::$variant { run_id, .. } => run_id.as_deref(),)* }
            }
            fn node_id(&self) -> Option<&str> {
                match self { $(TurnItem::$variant { node_id, .. } => node_id.as_deref(),)* }
            }
            fn thread_id(&self) -> &str {
                match self { $(TurnItem::$variant { thread_id, .. } => thread_id,)* }
            }
            fn status(&self) -> &OrchestrationV2TurnItemStatus {
                match self { $(TurnItem::$variant { status, .. } => status,)* }
            }
            fn deferred_work(&self) -> Option<&DeferredWork> {
                match self { $(TurnItem::$variant { deferred_work, .. } => deferred_work.as_ref(),)* }
            }
            fn deferred_work_mut(&mut self) -> &mut Option<DeferredWork> {
                match self { $(TurnItem::$variant { deferred_work, .. } => deferred_work,)* }
            }
            fn updated_at(&self) -> &str {
                match self { $(TurnItem::$variant { updated_at, .. } => updated_at,)* }
            }
            fn started_at(&self) -> Option<&str> {
                match self { $(TurnItem::$variant { started_at, .. } => started_at.as_deref(),)* }
            }
            fn type_name(&self) -> &'static str {
                match self { $(TurnItem::$variant { .. } => $tag,)* }
            }
        }
    };
}

pub trait TurnItemExt {
    fn id(&self) -> &str;
    fn ordinal(&self) -> i64;
    fn run_id(&self) -> Option<&str>;
    fn node_id(&self) -> Option<&str>;
    fn thread_id(&self) -> &str;
    fn status(&self) -> &OrchestrationV2TurnItemStatus;
    fn deferred_work(&self) -> Option<&DeferredWork>;
    fn deferred_work_mut(&mut self) -> &mut Option<DeferredWork>;
    fn updated_at(&self) -> &str;
    fn started_at(&self) -> Option<&str>;
    fn type_name(&self) -> &'static str;

    fn message_id(&self) -> Option<&str>
    where
        Self: AsTurnItem,
    {
        match self.as_turn_item() {
            TurnItem::UserMessage { message_id, .. }
            | TurnItem::AssistantMessage { message_id, .. } => Some(message_id),
            _ => None,
        }
    }

    fn is_queued_user_input(&self) -> bool
    where
        Self: AsTurnItem,
    {
        matches!(
            self.as_turn_item(),
            TurnItem::UserMessage {
                input_intent: OrchestrationV2UserMessageInputIntent::QueuedTurn,
                ..
            }
        )
    }
}

pub trait AsTurnItem {
    fn as_turn_item(&self) -> &TurnItem;
}

impl AsTurnItem for TurnItem {
    fn as_turn_item(&self) -> &TurnItem {
        self
    }
}

turn_item_variants!(accessors);

macro_rules! known_tags {
    ($($variant:ident => $tag:literal,)*) => {
        const KNOWN_TYPES: &[&str] = &[$($tag,)*];
    };
}

turn_item_variants!(known_tags);

/// Decodes one turn item from JSON. `Ok(None)` is a type this client does not know; the
/// timeline skips it rather than failing (the projection union's open last case). A known type
/// that does not decode is an error.
pub(crate) fn decode_turn_item(value: serde_json::Value) -> Result<Option<TurnItem>, String> {
    match value.get("type").and_then(serde_json::Value::as_str) {
        Some(tag) if KNOWN_TYPES.contains(&tag) => {
            let tag = tag.to_owned();
            serde_json::from_value(value)
                .map(Some)
                .map_err(|e| format!("undecodable turn item `{tag}`: {e}"))
        }
        _ => Ok(None),
    }
}
