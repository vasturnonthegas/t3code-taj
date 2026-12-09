//! Base fields shared by every turn item kind, read without matching 27 variants at each call.

use t3_protocol::{
    IsoDateTime, NodeId, OrchestrationV2TurnItem as TurnItem,
    OrchestrationV2TurnItemNotificationDeferredWork, OrchestrationV2TurnItemStatus as ItemStatus,
    ProviderTurnId, RunId, ThreadId, TurnItemId,
};

macro_rules! each_known {
    ($item:expr, $bind:ident => $body:expr, $unknown:expr) => {
        match $item {
            TurnItem::Notification($bind) => $body,
            TurnItem::UserMessage($bind) => $body,
            TurnItem::AssistantMessage($bind) => $body,
            TurnItem::Reasoning($bind) => $body,
            TurnItem::ProposedPlan($bind) => $body,
            TurnItem::TodoList($bind) => $body,
            TurnItem::UserInputRequest($bind) => $body,
            TurnItem::FileChange($bind) => $body,
            TurnItem::CommandExecution($bind) => $body,
            TurnItem::FileSearch($bind) => $body,
            TurnItem::WebSearch($bind) => $body,
            TurnItem::ApprovalRequest($bind) => $body,
            TurnItem::Checkpoint($bind) => $body,
            TurnItem::RunInterruptRequest($bind) => $body,
            TurnItem::RunInterruptResult($bind) => $body,
            TurnItem::SystemNotice($bind) => $body,
            TurnItem::Error($bind) => $body,
            TurnItem::Compaction($bind) => $body,
            TurnItem::Handoff($bind) => $body,
            TurnItem::Fork($bind) => $body,
            TurnItem::ThreadCreated($bind) => $body,
            TurnItem::SecretRequest($bind) => $body,
            TurnItem::LinkRequest($bind) => $body,
            TurnItem::FeedbackRequest($bind) => $body,
            TurnItem::HandoffRequest($bind) => $body,
            TurnItem::Subagent($bind) => $body,
            TurnItem::DynamicTool($bind) => $body,
            TurnItem::Unrecognized(_) => $unknown,
        }
    };
}

/// The wire `type` of a turn item kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemType {
    Notification,
    UserMessage,
    AssistantMessage,
    Reasoning,
    ProposedPlan,
    TodoList,
    UserInputRequest,
    FileChange,
    CommandExecution,
    FileSearch,
    WebSearch,
    ApprovalRequest,
    Checkpoint,
    RunInterruptRequest,
    RunInterruptResult,
    SystemNotice,
    Error,
    Compaction,
    Handoff,
    Fork,
    ThreadCreated,
    SecretRequest,
    LinkRequest,
    FeedbackRequest,
    HandoffRequest,
    Subagent,
    DynamicTool,
}

impl ItemType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notification => "notification",
            Self::UserMessage => "user_message",
            Self::AssistantMessage => "assistant_message",
            Self::Reasoning => "reasoning",
            Self::ProposedPlan => "proposed_plan",
            Self::TodoList => "todo_list",
            Self::UserInputRequest => "user_input_request",
            Self::FileChange => "file_change",
            Self::CommandExecution => "command_execution",
            Self::FileSearch => "file_search",
            Self::WebSearch => "web_search",
            Self::ApprovalRequest => "approval_request",
            Self::Checkpoint => "checkpoint",
            Self::RunInterruptRequest => "run_interrupt_request",
            Self::RunInterruptResult => "run_interrupt_result",
            Self::SystemNotice => "system_notice",
            Self::Error => "error",
            Self::Compaction => "compaction",
            Self::Handoff => "handoff",
            Self::Fork => "fork",
            Self::ThreadCreated => "thread_created",
            Self::SecretRequest => "secret_request",
            Self::LinkRequest => "link_request",
            Self::FeedbackRequest => "feedback_request",
            Self::HandoffRequest => "handoff_request",
            Self::Subagent => "subagent",
            Self::DynamicTool => "dynamic_tool",
        }
    }
}

/// Base fields of a known turn item. Unknown kinds never reach the model: the projection drops
/// them on the way in, as the web client's forward-compatible decoder does.
pub trait TurnItemExt {
    fn item_type(&self) -> Option<ItemType>;
    fn id(&self) -> &TurnItemId;
    fn thread_id(&self) -> &ThreadId;
    fn run_id(&self) -> Option<&RunId>;
    fn node_id(&self) -> Option<&NodeId>;
    fn parent_item_id(&self) -> Option<&TurnItemId>;
    fn provider_turn_id(&self) -> Option<&ProviderTurnId>;
    fn ordinal(&self) -> i64;
    fn status(&self) -> &ItemStatus;
    fn title(&self) -> Option<&str>;
    fn started_at(&self) -> Option<&IsoDateTime>;
    fn completed_at(&self) -> Option<&IsoDateTime>;
    fn updated_at(&self) -> &IsoDateTime;
    fn tool_non_execution_kind(&self) -> Option<&str>;
    fn deferred_work(&self) -> Option<&OrchestrationV2TurnItemNotificationDeferredWork>;
    fn set_deferred_work(&mut self, value: Option<OrchestrationV2TurnItemNotificationDeferredWork>);
}

const UNKNOWN: &str = "Unrecognized turn items are dropped before they reach the model";

impl TurnItemExt for TurnItem {
    fn item_type(&self) -> Option<ItemType> {
        Some(match self {
            TurnItem::Notification(_) => ItemType::Notification,
            TurnItem::UserMessage(_) => ItemType::UserMessage,
            TurnItem::AssistantMessage(_) => ItemType::AssistantMessage,
            TurnItem::Reasoning(_) => ItemType::Reasoning,
            TurnItem::ProposedPlan(_) => ItemType::ProposedPlan,
            TurnItem::TodoList(_) => ItemType::TodoList,
            TurnItem::UserInputRequest(_) => ItemType::UserInputRequest,
            TurnItem::FileChange(_) => ItemType::FileChange,
            TurnItem::CommandExecution(_) => ItemType::CommandExecution,
            TurnItem::FileSearch(_) => ItemType::FileSearch,
            TurnItem::WebSearch(_) => ItemType::WebSearch,
            TurnItem::ApprovalRequest(_) => ItemType::ApprovalRequest,
            TurnItem::Checkpoint(_) => ItemType::Checkpoint,
            TurnItem::RunInterruptRequest(_) => ItemType::RunInterruptRequest,
            TurnItem::RunInterruptResult(_) => ItemType::RunInterruptResult,
            TurnItem::SystemNotice(_) => ItemType::SystemNotice,
            TurnItem::Error(_) => ItemType::Error,
            TurnItem::Compaction(_) => ItemType::Compaction,
            TurnItem::Handoff(_) => ItemType::Handoff,
            TurnItem::Fork(_) => ItemType::Fork,
            TurnItem::ThreadCreated(_) => ItemType::ThreadCreated,
            TurnItem::SecretRequest(_) => ItemType::SecretRequest,
            TurnItem::LinkRequest(_) => ItemType::LinkRequest,
            TurnItem::FeedbackRequest(_) => ItemType::FeedbackRequest,
            TurnItem::HandoffRequest(_) => ItemType::HandoffRequest,
            TurnItem::Subagent(_) => ItemType::Subagent,
            TurnItem::DynamicTool(_) => ItemType::DynamicTool,
            TurnItem::Unrecognized(_) => return None,
        })
    }

    fn id(&self) -> &TurnItemId {
        each_known!(self, it => &it.id, panic!("{UNKNOWN}"))
    }

    fn thread_id(&self) -> &ThreadId {
        each_known!(self, it => &it.thread_id, panic!("{UNKNOWN}"))
    }

    fn run_id(&self) -> Option<&RunId> {
        each_known!(self, it => it.run_id.as_ref(), None)
    }

    fn node_id(&self) -> Option<&NodeId> {
        each_known!(self, it => it.node_id.as_ref(), None)
    }

    fn parent_item_id(&self) -> Option<&TurnItemId> {
        each_known!(self, it => it.parent_item_id.as_ref(), None)
    }

    fn provider_turn_id(&self) -> Option<&ProviderTurnId> {
        each_known!(self, it => it.provider_turn_id.as_ref(), None)
    }

    fn ordinal(&self) -> i64 {
        each_known!(self, it => it.ordinal, 0)
    }

    fn status(&self) -> &ItemStatus {
        each_known!(self, it => &it.status, &ItemStatus::Idle)
    }

    fn title(&self) -> Option<&str> {
        each_known!(self, it => it.title.as_deref(), None)
    }

    fn started_at(&self) -> Option<&IsoDateTime> {
        each_known!(self, it => it.started_at.as_ref(), None)
    }

    fn completed_at(&self) -> Option<&IsoDateTime> {
        each_known!(self, it => it.completed_at.as_ref(), None)
    }

    fn updated_at(&self) -> &IsoDateTime {
        each_known!(self, it => &it.updated_at, panic!("{UNKNOWN}"))
    }

    fn tool_non_execution_kind(&self) -> Option<&str> {
        each_known!(self, it => it.tool_non_execution_kind.as_deref(), None)
    }

    fn deferred_work(&self) -> Option<&OrchestrationV2TurnItemNotificationDeferredWork> {
        each_known!(self, it => it.deferred_work.as_ref(), None)
    }

    fn set_deferred_work(
        &mut self,
        value: Option<OrchestrationV2TurnItemNotificationDeferredWork>,
    ) {
        each_known!(self, it => it.deferred_work = value, ())
    }
}

/// `isOrchestrationV2WorkActive`: the item or run has not settled.
pub fn status_is_active(status: &ItemStatus) -> bool {
    matches!(
        status,
        ItemStatus::Pending | ItemStatus::Running | ItemStatus::Waiting
    )
}

/// `DateTime.formatIso(item.startedAt ?? item.updatedAt)`.
pub fn item_created_at(item: &TurnItem) -> &str {
    item.started_at()
        .unwrap_or_else(|| item.updated_at())
        .as_str()
}
