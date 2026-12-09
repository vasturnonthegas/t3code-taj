//! What each inbox action sends: the web's commands and RPCs, payload for payload.

use serde_json::{Map, Value, json};

use crate::requests::{ApprovalOption, CardKind};

/// One outgoing request. `Dispatch` goes through `orchestration.dispatchCommand` (the client
/// fills in `commandId`); `Rpc` is a unary call.
#[derive(Clone, Debug, PartialEq)]
pub enum Outgoing {
    Dispatch(Value),
    Rpc { tag: &'static str, payload: Value },
}

/// `respondToThreadApproval` (`packages/client-runtime/src/operations/commands.ts:1107`).
pub fn approve(thread_id: &str, request_id: &str, decision: &str) -> Outgoing {
    Outgoing::Dispatch(json!({
        "type": "runtime-request.respond",
        "threadId": thread_id,
        "requestId": request_id,
        "decision": decision,
    }))
}

/// `respondToThreadUserInput` (`commands.ts:1120`).
pub fn answer(thread_id: &str, request_id: &str, answers: Map<String, Value>) -> Outgoing {
    Outgoing::Dispatch(json!({
        "type": "runtime-request.respond",
        "threadId": thread_id,
        "requestId": request_id,
        "answers": answers,
    }))
}

/// `dismissThreadUserInput` (`commands.ts:1134`); only for message-mode questions.
pub fn dismiss(thread_id: &str, request_id: &str) -> Outgoing {
    Outgoing::Dispatch(json!({
        "type": "thread.user-input.dismiss",
        "threadId": thread_id,
        "requestId": request_id,
    }))
}

/// Declines a request card, as its web card does. `None` for secret cards: Tern does not answer
/// them yet (their answer schema is owned by the secrets flow).
pub fn decline_card(kind: CardKind, thread_id: &str, item_id: &str) -> Option<Outgoing> {
    let base = json!({"threadId": thread_id, "turnItemId": item_id});
    let with = |extra: Value| {
        let mut payload = base.clone();
        for (key, value) in extra.as_object().into_iter().flatten() {
            payload[key] = value.clone();
        }
        payload
    };
    Some(match kind {
        CardKind::Secret => return None,
        // `LinkRequestCard.tsx:109`, `linkRequestAnswerInput` decline.
        CardKind::Link => Outgoing::Rpc {
            tag: "peerLinks.answerRequest",
            payload: with(json!({"answer": {"type": "decline"}})),
        },
        // `FeedbackRequestCard.tsx:94`.
        CardKind::Feedback => Outgoing::Rpc {
            tag: "agentFeedback.answerRequest",
            payload: with(json!({"answer": "decline", "includeConversation": false})),
        },
        // `HandoffRequestCard.tsx:275` ("Not now").
        CardKind::Handoff => Outgoing::Rpc {
            tag: "threadHandoff.cancel",
            payload: base,
        },
    })
}

/// The web's built-in choices when the provider sends none
/// (`ComposerPendingApprovalActions.tsx:27-41`).
pub fn default_options() -> Vec<ApprovalOption> {
    [
        ("cancel", "Cancel"),
        ("decline", "Decline"),
        ("acceptForSession", "Always allow this session"),
        ("accept", "Approve"),
    ]
    .into_iter()
    .map(|(decision, label)| ApprovalOption {
        decision: decision.into(),
        label: label.into(),
        warning: None,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_match_the_web() {
        assert_eq!(
            approve("t", "r", "acceptForSession"),
            Outgoing::Dispatch(json!({"type": "runtime-request.respond", "threadId": "t",
                "requestId": "r", "decision": "acceptForSession"}))
        );
        let mut answers = Map::new();
        answers.insert("q".into(), json!(["a", "b"]));
        assert_eq!(
            answer("t", "r", answers),
            Outgoing::Dispatch(json!({"type": "runtime-request.respond", "threadId": "t",
                "requestId": "r", "answers": {"q": ["a", "b"]}}))
        );
        assert_eq!(
            dismiss("t", "r"),
            Outgoing::Dispatch(
                json!({"type": "thread.user-input.dismiss", "threadId": "t", "requestId": "r"})
            )
        );
        assert_eq!(decline_card(CardKind::Secret, "t", "i"), None);
        assert_eq!(
            decline_card(CardKind::Link, "t", "i"),
            Some(Outgoing::Rpc {
                tag: "peerLinks.answerRequest",
                payload: json!({"threadId": "t", "turnItemId": "i", "answer": {"type": "decline"}}),
            })
        );
        assert_eq!(
            decline_card(CardKind::Handoff, "t", "i"),
            Some(Outgoing::Rpc {
                tag: "threadHandoff.cancel",
                payload: json!({"threadId": "t", "turnItemId": "i"}),
            })
        );
    }
}
