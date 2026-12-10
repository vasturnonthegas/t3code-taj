//! Wire fixtures. Each builder emits the JSON the server sends; the reducers' decoders run the
//! generated t3-contracts types over it, so a fixture that drifts from the schema fails loudly.
#![allow(dead_code)]

use serde_json::{Value, json};

pub const THREAD: &str = "thread-1";
pub const PROJECT: &str = "project-1";

pub fn at(n: i64) -> String {
    format!("2026-01-01T00:{:02}:{:02}.000Z", (n / 60) % 60, n % 60)
}

pub fn thread_row(id: &str) -> Value {
    json!({
        "createdBy": "user", "creationSource": "web", "id": id, "projectId": PROJECT,
        "title": "Fixture", "providerInstanceId": "replay",
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "runtimeMode": "approval-required", "interactionMode": "default",
        "branch": null, "worktreePath": null, "activeProviderThreadId": null,
        "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": id},
        "forkedFrom": null, "createdAt": at(0), "updatedAt": at(0), "archivedAt": null,
        "settledOverride": null, "settledAt": null, "lastVisitedAt": null, "deletedAt": null
    })
}

pub fn run(id: &str, ordinal: i64, status: &str) -> Value {
    json!({
        "id": id, "threadId": THREAD, "ordinal": ordinal, "status": status,
        "userMessageId": format!("msg-user-{id}"), "providerInstanceId": "replay",
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "requestedAt": at(ordinal), "startedAt": at(ordinal), "completedAt": null,
        "activeAttemptId": null, "checkpointId": null, "contextHandoffId": null,
        "providerThreadId": null, "rootNodeId": null
    })
}

fn item_base(kind: &str, id: &str, ordinal: i64, run: &str, status: &str) -> Value {
    json!({
        "type": kind, "id": id, "threadId": THREAD, "runId": run, "nodeId": null,
        "ordinal": ordinal, "status": status, "parentItemId": null, "providerThreadId": null,
        "providerTurnId": null, "nativeItemRef": null, "startedAt": at(ordinal),
        "completedAt": null, "updatedAt": at(ordinal)
    })
}

fn merge(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

pub fn user_item(id: &str, ordinal: i64, run: &str, text: &str) -> Value {
    merge(
        item_base("user_message", id, ordinal, run, "completed"),
        json!({
            "messageId": format!("msg-{id}"), "text": text, "attachments": [],
            "createdBy": "user", "creationSource": "web", "inputIntent": "turn_start",
            "title": null
        }),
    )
}

pub fn assistant_item(id: &str, ordinal: i64, run: &str, text: &str, streaming: bool) -> Value {
    merge(
        item_base(
            "assistant_message",
            id,
            ordinal,
            run,
            if streaming { "running" } else { "completed" },
        ),
        json!({ "messageId": format!("msg-{id}"), "text": text, "streaming": streaming, "title": null }),
    )
}

pub fn message(
    id: &str,
    role: &str,
    text: &str,
    streaming: bool,
    created: i64,
    run: Option<&str>,
) -> Value {
    json!({
        "id": id, "threadId": THREAD, "runId": run, "nodeId": null, "role": role, "text": text,
        "attachments": [], "streaming": streaming,
        "createdBy": if role == "user" { "user" } else { "agent" },
        "creationSource": if role == "user" { "web" } else { "provider" },
        "createdAt": at(created), "updatedAt": at(created)
    })
}

pub fn row(item: &Value) -> Value {
    json!({
        "item": item, "position": 0, "sourceItemId": item["id"], "sourceThreadId": THREAD,
        "visibility": "local"
    })
}

pub struct Snap {
    pub sequence: i64,
    pub runs: Vec<Value>,
    pub messages: Vec<Value>,
    pub items: Vec<Value>,
    pub history: Option<(Option<&'static str>, bool, i64)>,
}

impl Snap {
    pub fn new(sequence: i64) -> Self {
        Snap {
            sequence,
            runs: vec![],
            messages: vec![],
            items: vec![],
            history: None,
        }
    }

    pub fn build(self) -> Value {
        let rows: Vec<Value> = self.items.iter().map(row).collect();
        let mut snapshot = json!({
            "kind": "snapshot",
            "snapshotSequence": self.sequence,
            "projection": {
                "thread": thread_row(THREAD), "runs": self.runs, "attempts": [], "nodes": [],
                "subagents": [], "providerSessions": [], "providerThreads": [],
                "providerTurns": [], "runtimeRequests": [], "messages": self.messages,
                "plans": [], "turnItems": self.items, "checkpointScopes": [], "checkpoints": [],
                "contextHandoffs": [], "contextTransfers": [], "visibleTurnItems": rows,
                "updatedAt": at(0)
            }
        });
        if let Some((cursor, more, ordinal)) = self.history {
            snapshot["historyCursor"] = json!(cursor);
            snapshot["hasMoreHistory"] = json!(more);
            snapshot["latestLocalTurnOrdinal"] = json!(ordinal);
        }
        snapshot
    }
}

pub fn synchronized() -> Value {
    json!({"kind": "synchronized"})
}

pub fn event(sequence: i64, kind: &str, payload: Value) -> Value {
    json!({
        "kind": "event", "sequence": sequence,
        "event": {
            "id": format!("evt-{sequence}"), "threadId": THREAD, "occurredAt": at(sequence),
            "type": kind, "payload": payload
        }
    })
}

pub fn message_delta(
    sequence: i64,
    id: &str,
    offset: usize,
    chunk: &str,
    mirror: Option<&str>,
) -> Value {
    let mut delta = json!({
        "kind": "text-delta", "sequence": sequence, "target": "message", "id": id,
        "offset": offset, "chunk": chunk, "occurredAt": at(sequence)
    });
    if let Some(item) = mirror {
        delta["mirrorItemId"] = json!(item);
    }
    delta
}

pub fn item_delta(sequence: i64, id: &str, offset: usize, chunk: &str) -> Value {
    json!({
        "kind": "text-delta", "sequence": sequence, "target": "turn-item", "id": id,
        "offset": offset, "chunk": chunk, "occurredAt": at(sequence)
    })
}

pub fn thread_items(values: Vec<Value>) -> Vec<t3_state::thread::ThreadItem> {
    values
        .into_iter()
        .filter_map(|v| t3_state::thread::decode_item(v).expect("fixture decodes"))
        .collect()
}

pub fn shell_items(values: Vec<Value>) -> Vec<t3_contracts::types::OrchestrationV2ShellStreamItem> {
    values
        .into_iter()
        .filter_map(|v| t3_state::shell::decode_item(v).expect("fixture decodes"))
        .collect()
}

pub fn shell_thread(id: &str) -> Value {
    json!({
        "createdBy": "user", "creationSource": "web", "id": id, "projectId": PROJECT,
        "title": format!("Thread {id}"), "providerInstanceId": "replay",
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "runtimeMode": "auto", "interactionMode": "default", "branch": null,
        "worktreePath": null,
        "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": id},
        "forkedFrom": null, "activeProviderThreadId": null, "latestRunId": null,
        "activeRunId": null, "status": "idle", "pendingRuntimeRequest": null,
        "latestVisibleMessage": null, "latestUserMessageAt": null,
        "hasActionableProposedPlan": false, "pendingBackgroundTasks": [],
        "providerInstanceHistory": [], "itemCount": 0, "visibleItemCount": 0,
        "createdAt": at(0), "updatedAt": at(0), "archivedAt": null, "settledOverride": null,
        "settledAt": null, "deletedAt": null
    })
}

pub fn shell_project(id: &str) -> Value {
    json!({
        "id": id, "title": "Project", "workspaceRoot": "/work/project",
        "defaultModelSelection": null, "scripts": [], "createdAt": at(0), "updatedAt": at(0)
    })
}

pub fn shell_snapshot(sequence: i64, threads: Vec<Value>) -> Value {
    json!({
        "kind": "snapshot",
        "snapshot": {
            "schemaVersion": 1, "snapshotSequence": sequence, "threads": threads,
            "archivedThreads": [], "projects": [shell_project(PROJECT)]
        }
    })
}
