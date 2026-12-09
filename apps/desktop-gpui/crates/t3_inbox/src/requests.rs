//! Pending approvals, questions and request cards of one thread, kept current from its
//! `orchestration.subscribeThread` items.
//!
//! [`pending_requests`] ports `derivePendingThreadRequests`
//! (`packages/client-runtime/src/state/threadRequests.ts:494-555`); request cards follow the web's
//! persistent cards (`apps/web/src/session-logic.ts:276-284`): a card is pending while its own
//! status says so, even after a steer superseded the attempt that asked.

use serde_json::Value;

/// Turn item types the inbox keeps; every other item is dropped on arrival.
const KEPT_ITEM_TYPES: [&str; 6] = [
    "approval_request",
    "user_input_request",
    "secret_request",
    "link_request",
    "feedback_request",
    "handoff_request",
];

#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalOption {
    pub decision: String,
    pub label: String,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Approval {
    pub request_id: String,
    /// `ProviderRequestKind`: command, file-read, file-change, mcp-elicitation, permission.
    pub kind: String,
    pub created_at: String,
    pub detail: Option<String>,
    pub reason: Option<String>,
    /// `ask_rule` or `provider_check`: why a full-access thread still asks.
    pub full_access_override: Option<String>,
    pub app_name: Option<String>,
    pub push_hooks: Option<Value>,
    /// The provider's own choices; `None` means the default four.
    pub options: Option<Vec<ApprovalOption>>,
    /// False when the provider process that asked is gone (`not_resumable`).
    pub live: bool,
    pub supports_feedback: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
    pub value: Option<String>,
}

impl QuestionOption {
    /// What selecting this option answers (`option.value ?? option.label`).
    pub fn answer(&self) -> &str {
        self.value.as_deref().unwrap_or(&self.label)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    pub min_selections: Option<usize>,
    pub allow_custom_answer: bool,
    pub initial_answer: Option<String>,
    pub required: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserInput {
    pub request_id: String,
    pub created_at: String,
    pub questions: Vec<Question>,
    /// False when the provider process that asked is gone; message-mode questions stay answerable.
    pub can_respond: bool,
    /// Message-mode questions can be dismissed (`thread.user-input.dismiss`).
    pub dismissible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    Secret,
    Link,
    Feedback,
    Handoff,
}

impl CardKind {
    fn from_type(kind: &str) -> Option<(Self, &'static str)> {
        Some(match kind {
            "secret_request" => (Self::Secret, "secretStatus"),
            "link_request" => (Self::Link, "linkStatus"),
            "feedback_request" => (Self::Feedback, "feedbackStatus"),
            "handoff_request" => (Self::Handoff, "handoffStatus"),
            _ => return None,
        })
    }
}

/// A secret, link, feedback or handoff card waiting on the owner.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestCard {
    pub item_id: String,
    pub kind: CardKind,
    pub created_at: String,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PendingRequests {
    pub approvals: Vec<Approval>,
    pub user_inputs: Vec<UserInput>,
    pub cards: Vec<RequestCard>,
}

impl PendingRequests {
    pub fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.user_inputs.is_empty() && self.cards.is_empty()
    }

    pub fn len(&self) -> usize {
        self.approvals.len() + self.user_inputs.len() + self.cards.len()
    }
}

/// The slice of a thread projection the inbox needs: runtime requests and request turn items.
#[derive(Clone, Debug, Default)]
pub struct ThreadRequests {
    thread_id: String,
    loaded: bool,
    runtime_requests: Vec<Value>,
    items: Vec<Value>,
}

impl ThreadRequests {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            ..Self::default()
        }
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// Applies one stream item (`snapshot` or `event`). Returns whether anything kept changed.
    pub fn apply(&mut self, item: &Value) -> bool {
        match item.get("kind").and_then(Value::as_str) {
            Some("snapshot") => {
                let projection = &item["projection"];
                self.loaded = true;
                self.runtime_requests = array(&projection["runtimeRequests"]).cloned().collect();
                self.items = array(&projection["turnItems"])
                    .filter(|item| kept(item))
                    .cloned()
                    .collect();
                true
            }
            Some("event") => self.apply_event(&item["event"]),
            _ => false,
        }
    }

    fn apply_event(&mut self, event: &Value) -> bool {
        if let Some(thread_id) = event.get("threadId").and_then(Value::as_str)
            && thread_id != self.thread_id
        {
            return false;
        }
        let payload = &event["payload"];
        match event.get("type").and_then(Value::as_str) {
            Some("runtime-request.updated") => upsert(&mut self.runtime_requests, payload),
            Some("turn-item.updated") if kept(payload) => {
                let own = payload.get("threadId").and_then(Value::as_str);
                own.is_none_or(|own| own == self.thread_id) && upsert(&mut self.items, payload)
            }
            _ => false,
        }
    }

    pub fn pending(&self) -> PendingRequests {
        pending_requests(&self.runtime_requests, &self.items)
    }
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn kept(item: &Value) -> bool {
    item.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| KEPT_ITEM_TYPES.contains(&kind))
}

/// Replaces the entry with the same `id`, or appends. Returns whether the list changed.
fn upsert(list: &mut Vec<Value>, entry: &Value) -> bool {
    let Some(id) = entry.get("id") else {
        return false;
    };
    match list.iter_mut().rev().find(|old| old.get("id") == Some(id)) {
        Some(old) if old == entry => false,
        Some(old) => {
            *old = entry.clone();
            true
        }
        None => {
            list.push(entry.clone());
            true
        }
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

/// Pending approvals, questions and cards from a thread's runtime requests and turn items.
pub fn pending_requests(runtime_requests: &[Value], items: &[Value]) -> PendingRequests {
    let mut pending = PendingRequests::default();
    let item_for = |kind: &str, request_id: &str| {
        items.iter().rev().find(|item| {
            item["type"] == kind
                && item.get("requestId").and_then(Value::as_str) == Some(request_id)
        })
    };
    for request in runtime_requests {
        if request["status"] != "pending" {
            continue;
        }
        let Some(id) = request.get("id").and_then(Value::as_str) else {
            continue;
        };
        let kind = request["kind"].as_str().unwrap_or_default();
        let capability = &request["responseCapability"];
        let capability_type = capability["type"].as_str().unwrap_or_default();
        let created_at = text(request, "createdAt").unwrap_or_default();
        if kind == "user_input" {
            let Some(item) = item_for("user_input_request", id) else {
                continue;
            };
            let message_mode = item["responseMode"] == "message" || capability_type == "message";
            pending.user_inputs.push(UserInput {
                request_id: id.to_owned(),
                created_at,
                questions: array(&item["questions"]).filter_map(question).collect(),
                can_respond: capability_type != "not_resumable",
                dismissible: message_mode,
            });
            continue;
        }
        if kind == "auth_refresh" || kind == "dynamic_tool_call" {
            continue;
        }
        let item = item_for("approval_request", id).unwrap_or(&Value::Null);
        pending.approvals.push(Approval {
            request_id: id.to_owned(),
            kind: kind.to_owned(),
            created_at,
            detail: text(item, "prompt"),
            reason: text(item, "reason"),
            full_access_override: text(item, "fullAccessOverride"),
            app_name: text(item, "appName"),
            push_hooks: item.get("pushHooks").filter(|v| !v.is_null()).cloned(),
            options: item
                .get("options")
                .and_then(Value::as_array)
                .map(|options| options.iter().filter_map(approval_option).collect()),
            live: capability_type == "live",
            supports_feedback: capability_type == "live"
                && flag(capability, "supportsFeedback") == Some(true),
        });
    }
    for item in items {
        let Some((kind, status_key)) = item["type"].as_str().and_then(CardKind::from_type) else {
            continue;
        };
        if item[status_key] != "pending" {
            continue;
        }
        let Some(item_id) = text(item, "id") else {
            continue;
        };
        let (title, detail) = card_text(kind, item);
        pending.cards.push(RequestCard {
            item_id,
            kind,
            created_at: text(item, "startedAt")
                .or_else(|| text(item, "updatedAt"))
                .unwrap_or_default(),
            title,
            detail,
        });
    }
    pending
}

fn approval_option(option: &Value) -> Option<ApprovalOption> {
    Some(ApprovalOption {
        decision: text(option, "decision")?,
        label: text(option, "label")?,
        warning: text(option, "warning"),
    })
}

fn question(value: &Value) -> Option<Question> {
    Some(Question {
        id: text(value, "id")?,
        header: text(value, "header").unwrap_or_default(),
        question: text(value, "question").unwrap_or_default(),
        options: array(&value["options"])
            .filter_map(|option| {
                Some(QuestionOption {
                    label: text(option, "label")?,
                    description: text(option, "description").unwrap_or_default(),
                    value: option
                        .get("value")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            })
            .collect(),
        multi_select: flag(value, "multiSelect").unwrap_or(false),
        min_selections: value
            .get("minSelections")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        allow_custom_answer: flag(value, "allowCustomAnswer") != Some(false),
        initial_answer: value
            .get("initialAnswer")
            .and_then(Value::as_str)
            .map(str::to_owned),
        required: flag(value, "required"),
    })
}

fn card_text(kind: CardKind, item: &Value) -> (String, Option<String>) {
    match kind {
        CardKind::Secret => (
            format!(
                "Asks for a secret: {}",
                text(item, "label").unwrap_or_default()
            ),
            text(item, "reason"),
        ),
        CardKind::Link => {
            let target = text(item, "label")
                .or_else(|| text(item, "url"))
                .or_else(|| text(item, "hint"))
                .unwrap_or_else(|| "another machine".into());
            (format!("Asks to link {target}"), text(item, "reason"))
        }
        CardKind::Feedback => (
            "Asks to send a feedback report".into(),
            text(&item["preview"], "subject"),
        ),
        CardKind::Handoff => {
            let target = text(item, "label").unwrap_or_else(|| "another machine".into());
            (
                format!("Asks to move this thread to {target}"),
                text(item, "continuationPrompt"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const T0: &str = "2026-12-09T10:00:00.000Z";

    fn request(id: &str, kind: &str, status: &str, capability: Value) -> Value {
        json!({"id": id, "nodeId": "n", "providerTurnId": null, "nativeRequestRef": null,
               "kind": kind, "status": status, "responseCapability": capability,
               "createdAt": T0, "resolvedAt": null})
    }

    fn live() -> Value {
        json!({"type": "live", "providerSessionId": "s"})
    }

    fn approval_item(request_id: &str, extra: Value) -> Value {
        let mut item = json!({"id": format!("item-{request_id}"), "threadId": "t",
            "type": "approval_request", "requestId": request_id, "requestKind": "command",
            "status": "waiting", "ordinal": 1});
        for (key, value) in extra.as_object().into_iter().flatten() {
            item[key] = value.clone();
        }
        item
    }

    fn question_item(request_id: &str, extra: Value) -> Value {
        let mut item = json!({"id": format!("item-{request_id}"), "threadId": "t",
            "type": "user_input_request", "requestId": request_id, "status": "waiting",
            "questions": [{"id": "q1", "header": "Pick", "question": "Which one?",
                "options": [{"label": "A", "description": "first"},
                            {"label": "B", "description": "second", "value": "b"}]}]});
        for (key, value) in extra.as_object().into_iter().flatten() {
            item[key] = value.clone();
        }
        item
    }

    /// Port of the cases `derivePendingThreadRequests` distinguishes (`threadRequests.ts:494`).
    #[test]
    fn derivation_table() {
        struct Case {
            name: &'static str,
            requests: Vec<Value>,
            items: Vec<Value>,
            approvals: Vec<(&'static str, bool)>,
            inputs: Vec<(&'static str, bool, bool)>,
            cards: Vec<CardKind>,
        }
        let cases = [
            Case {
                name: "pending command approval with its item",
                requests: vec![request("r1", "command", "pending", live())],
                items: vec![approval_item("r1", json!({"prompt": "rm -rf build"}))],
                approvals: vec![("r1", true)],
                inputs: vec![],
                cards: vec![],
            },
            Case {
                name: "approval without an item still shows",
                requests: vec![request("r1", "file-change", "pending", live())],
                items: vec![],
                approvals: vec![("r1", true)],
                inputs: vec![],
                cards: vec![],
            },
            Case {
                name: "resolved, expired and cancelled requests are gone",
                requests: vec![
                    request("r1", "command", "resolved", live()),
                    request("r2", "command", "expired", live()),
                    request("r3", "user_input", "cancelled", live()),
                ],
                items: vec![
                    approval_item("r1", json!({})),
                    question_item("r3", json!({})),
                ],
                approvals: vec![],
                inputs: vec![],
                cards: vec![],
            },
            Case {
                name: "auth refresh and dynamic tool calls are not approvals",
                requests: vec![
                    request("r1", "auth_refresh", "pending", live()),
                    request("r2", "dynamic_tool_call", "pending", live()),
                ],
                items: vec![],
                approvals: vec![],
                inputs: vec![],
                cards: vec![],
            },
            Case {
                name: "not resumable approval stays visible but not live",
                requests: vec![request(
                    "r1",
                    "command",
                    "pending",
                    json!({"type": "not_resumable", "reason": "gone"}),
                )],
                items: vec![],
                approvals: vec![("r1", false)],
                inputs: vec![],
                cards: vec![],
            },
            Case {
                name: "question needs its item",
                requests: vec![
                    request("r1", "user_input", "pending", live()),
                    request("r2", "user_input", "pending", live()),
                ],
                items: vec![question_item("r1", json!({}))],
                approvals: vec![],
                inputs: vec![("r1", true, false)],
                cards: vec![],
            },
            Case {
                name: "message-mode question is dismissible and answerable",
                requests: vec![request(
                    "r1",
                    "user_input",
                    "pending",
                    json!({"type": "message"}),
                )],
                items: vec![question_item("r1", json!({}))],
                approvals: vec![],
                inputs: vec![("r1", true, true)],
                cards: vec![],
            },
            Case {
                name: "item response mode alone makes it dismissible",
                requests: vec![request("r1", "user_input", "pending", live())],
                items: vec![question_item("r1", json!({"responseMode": "message"}))],
                approvals: vec![],
                inputs: vec![("r1", true, true)],
                cards: vec![],
            },
            Case {
                name: "not resumable question cannot be answered",
                requests: vec![request(
                    "r1",
                    "user_input",
                    "pending",
                    json!({"type": "not_resumable", "reason": "gone"}),
                )],
                items: vec![question_item("r1", json!({}))],
                approvals: vec![],
                inputs: vec![("r1", false, false)],
                cards: vec![],
            },
            Case {
                name: "cards pending by their own status, whatever their attempt",
                requests: vec![],
                items: vec![
                    json!({"id": "s1", "type": "secret_request", "label": "API key",
                           "reason": "deploy", "secretStatus": "pending", "status": "cancelled"}),
                    json!({"id": "s2", "type": "secret_request", "label": "x", "reason": "",
                           "secretStatus": "saved"}),
                    json!({"id": "l1", "type": "link_request", "reason": "r",
                           "linkStatus": "pending"}),
                    json!({"id": "f1", "type": "feedback_request", "preview": {"subject": "s"},
                           "feedbackStatus": "pending"}),
                    json!({"id": "h1", "type": "handoff_request", "handoffStatus": "declined"}),
                    json!({"id": "h2", "type": "handoff_request", "handoffStatus": "pending"}),
                ],
                approvals: vec![],
                inputs: vec![],
                cards: vec![
                    CardKind::Secret,
                    CardKind::Link,
                    CardKind::Feedback,
                    CardKind::Handoff,
                ],
            },
        ];
        for case in cases {
            let pending = pending_requests(&case.requests, &case.items);
            let approvals: Vec<_> = pending
                .approvals
                .iter()
                .map(|a| (a.request_id.as_str(), a.live))
                .collect();
            let inputs: Vec<_> = pending
                .user_inputs
                .iter()
                .map(|q| (q.request_id.as_str(), q.can_respond, q.dismissible))
                .collect();
            let cards: Vec<_> = pending.cards.iter().map(|c| c.kind).collect();
            assert_eq!(approvals, case.approvals, "{}", case.name);
            assert_eq!(inputs, case.inputs, "{}", case.name);
            assert_eq!(cards, case.cards, "{}", case.name);
        }
    }

    #[test]
    fn approval_fields_come_from_the_newest_item() {
        let requests = [request(
            "r1",
            "command",
            "pending",
            json!({"type": "live", "providerSessionId": "s", "supportsFeedback": true}),
        )];
        let items = [
            approval_item("r1", json!({"prompt": "old"})),
            approval_item(
                "r1",
                json!({"prompt": "npm publish", "reason": "release", "fullAccessOverride": "ask_rule",
                       "options": [{"decision": "accept", "label": "Yes"},
                                   {"decision": "decline", "label": "No", "warning": "stops"}]}),
            ),
        ];
        let approval = &pending_requests(&requests, &items).approvals[0];
        assert_eq!(approval.detail.as_deref(), Some("npm publish"));
        assert_eq!(approval.reason.as_deref(), Some("release"));
        assert_eq!(approval.full_access_override.as_deref(), Some("ask_rule"));
        assert!(approval.supports_feedback);
        let options = approval.options.as_ref().unwrap();
        assert_eq!(options.len(), 2);
        assert_eq!(options[1].warning.as_deref(), Some("stops"));
    }

    #[test]
    fn stream_items_keep_requests_current() {
        let mut thread = ThreadRequests::new("t");
        let snapshot = json!({"kind": "snapshot", "projection": {
            "runtimeRequests": [request("r1", "command", "pending", live())],
            "turnItems": [approval_item("r1", json!({"prompt": "ls"})),
                          {"id": "m", "type": "assistant_message", "text": "hi"}],
        }});
        assert!(thread.apply(&snapshot));
        assert_eq!(thread.items.len(), 1, "unrelated items are not kept");
        assert_eq!(thread.pending().approvals.len(), 1);

        let event = |kind: &str, payload: Value| json!({"kind": "event", "event": {"type": kind, "threadId": "t", "payload": payload}});
        let question = event(
            "runtime-request.updated",
            request("r2", "user_input", "pending", live()),
        );
        assert!(thread.apply(&question));
        assert!(
            thread.pending().user_inputs.is_empty(),
            "waits for its item"
        );
        assert!(thread.apply(&event("turn-item.updated", question_item("r2", json!({})))));
        assert_eq!(thread.pending().user_inputs.len(), 1);
        assert!(!thread.apply(&event("turn-item.updated", question_item("r2", json!({})))));

        // Answered elsewhere: the request resolves and the approval leaves.
        let resolved = event(
            "runtime-request.updated",
            request("r1", "command", "resolved", live()),
        );
        assert!(thread.apply(&resolved));
        assert!(thread.pending().approvals.is_empty());

        let other = json!({"kind": "event", "event": {"type": "runtime-request.updated",
            "threadId": "other", "payload": request("r9", "command", "pending", live())}});
        assert!(!thread.apply(&other));
    }
}
