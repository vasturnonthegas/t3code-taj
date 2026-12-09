//! Pending runtime requests and the answered-question overlay. Port of
//! `derivePendingThreadRequests` and `createQuestionHistoryProjector` in
//! `packages/client-runtime/src/state/threadRequests.ts`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use t3_protocol::{
    OrchestrationV2PendingRuntimeRequestSummaryKind as RequestKind,
    OrchestrationV2RuntimeRequestResponseCapability as Capability,
    OrchestrationV2RuntimeRequestStatus as RequestStatus, OrchestrationV2TurnItem as TurnItem,
    OrchestrationV2TurnItemApprovalRequest, OrchestrationV2UserInputQuestion, RuntimeRequestId,
    UserInputAttachmentAnswerPayload,
};

use crate::projection::{Projection, VisibleItem};

/// An approval the thread waits on (`ThreadPendingApproval`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    pub request_id: RuntimeRequestId,
    pub request_kind: RequestKind,
    pub created_at: String,
    /// The approval item, when the timeline has one: prompt, reason, options, push hooks.
    pub item: Option<OrchestrationV2TurnItemApprovalRequest>,
    /// `false` when the provider can no longer take the answer (`not_resumable`).
    pub live: bool,
    pub supports_feedback: bool,
}

impl PendingApproval {
    pub fn detail(&self) -> Option<&str> {
        self.item
            .as_ref()
            .and_then(|item| item.prompt.as_deref())
            .filter(|prompt| !prompt.is_empty())
    }
}

/// Questions the thread waits on (`ThreadPendingUserInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingUserInput {
    pub request_id: RuntimeRequestId,
    pub created_at: String,
    pub questions: Vec<OrchestrationV2UserInputQuestion>,
    /// Answered by sending a message instead of the question form.
    pub dismissible: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PendingRequests {
    pub approvals: Vec<PendingApproval>,
    pub user_inputs: Vec<PendingUserInput>,
}

/// `derivePendingThreadRequests`.
pub fn pending_requests(projection: &Projection) -> PendingRequests {
    let mut pending = PendingRequests::default();
    for request in &projection.runtime_requests {
        if request.status != RequestStatus::Pending {
            continue;
        }
        let capability = match &request.response_capability {
            Capability::Live(_) => "live",
            Capability::Message(_) => "message",
            _ => "not_resumable",
        };
        if request.kind == RequestKind::UserInput {
            let Some(item) = projection
                .turn_items
                .iter()
                .rev()
                .find_map(|item| match &**item {
                    TurnItem::UserInputRequest(u) if u.request_id == request.id => Some(u),
                    _ => None,
                })
            else {
                continue;
            };
            pending.user_inputs.push(PendingUserInput {
                request_id: request.id.clone(),
                created_at: request.created_at.as_str().to_owned(),
                questions: item.questions.clone(),
                dismissible: item.response_mode.as_deref() == Some("message")
                    || capability == "message",
            });
            continue;
        }
        if matches!(
            request.kind,
            RequestKind::AuthRefresh | RequestKind::DynamicToolCall
        ) {
            continue;
        }
        let item = projection
            .turn_items
            .iter()
            .rev()
            .find_map(|item| match &**item {
                TurnItem::ApprovalRequest(a) if a.request_id == request.id => Some(a.clone()),
                _ => None,
            });
        pending.approvals.push(PendingApproval {
            request_id: request.id.clone(),
            request_kind: request.kind.clone(),
            created_at: request.created_at.as_str().to_owned(),
            item,
            live: capability == "live",
            supports_feedback: matches!(
                &request.response_capability,
                Capability::Live(live) if live.supports_feedback == Some(true)
            ),
        });
    }
    pending
}

/// `createQuestionHistoryProjector`: a resolved question shows its answers even before the
/// item itself records them.
pub fn with_answered_questions(projection: &Projection) -> Vec<VisibleItem> {
    let resolved: HashMap<&str, &BTreeMap<String, serde_json::Value>> = projection
        .runtime_requests
        .iter()
        .filter(|r| r.status == RequestStatus::Resolved)
        .filter_map(|r| r.answers.as_ref().map(|answers| (r.id.as_str(), answers)))
        .collect();
    projection
        .visible_turn_items
        .iter()
        .map(|row| {
            let TurnItem::UserInputRequest(item) = &*row.item else {
                return row.clone();
            };
            let Some(answers) = item
                .question_answer
                .is_none()
                .then(|| resolved.get(item.request_id.as_str()))
                .flatten()
            else {
                return row.clone();
            };
            let mut answered = item.clone();
            answered.question_answer = Some(UserInputAttachmentAnswerPayload {
                request_id: item.request_id.to_string(),
                question_text_by_id: Some(
                    item.questions
                        .iter()
                        .map(|q| (q.id.clone(), q.question.clone()))
                        .collect(),
                ),
                answers: (*answers).clone(),
                attachments_by_question_id: BTreeMap::new(),
            });
            VisibleItem {
                item: Arc::new(TurnItem::UserInputRequest(answered)),
                ..row.clone()
            }
        })
        .collect()
}
