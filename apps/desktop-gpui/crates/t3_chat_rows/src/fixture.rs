//! Valid `subscribeThread` items for tests in this and dependent crates: a snapshot of turn
//! items and `turn-item.updated` events, with only the fields the wire requires.

use serde_json::{Value, json};

const AT: &str = "2026-12-09T10:00:00.000Z";

pub fn thread(id: &str, title: &str) -> Value {
    json!({"id": id, "projectId": "p1", "title": title, "createdAt": AT, "updatedAt": AT,
        "createdBy": "user", "creationSource": "web", "interactionMode": "default",
        "runtimeMode": "full-access", "providerInstanceId": "devReplay",
        "modelSelection": {"instanceId": "devReplay", "model": "showcase"},
        "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": id},
        "pullRequests": [], "activeProviderThreadId": null, "archivedAt": null, "branch": null,
        "deletedAt": null, "forkedFrom": null, "lastVisitedAt": null, "settledAt": null,
        "settledOverride": null, "snoozedAt": null, "snoozedUntil": null, "worktreePath": null})
}

/// A turn item of `kind` with the base fields set; `extra` adds or overrides fields.
pub fn item(thread: &str, id: &str, ordinal: i64, kind: &str, extra: Value) -> Value {
    let mut item = json!({"id": id, "threadId": thread, "type": kind, "ordinal": ordinal,
        "status": "completed", "runId": null, "nodeId": null, "providerThreadId": null,
        "providerTurnId": null, "nativeItemRef": null, "parentItemId": null, "title": null,
        "startedAt": AT, "completedAt": AT, "updatedAt": AT});
    if let (Some(item), Value::Object(extra)) = (item.as_object_mut(), extra) {
        item.extend(extra);
    }
    item
}

/// A user message whose row id is `id`.
pub fn user_message(thread: &str, id: &str, ordinal: i64, text: &str) -> Value {
    item(
        thread,
        &format!("turn-item:{id}"),
        ordinal,
        "user_message",
        json!({"messageId": id, "text": text, "attachments": [], "createdBy": "user",
            "creationSource": "web", "inputIntent": "turn_start"}),
    )
}

/// An assistant message whose row id is `id`.
pub fn assistant_message(
    thread: &str,
    id: &str,
    ordinal: i64,
    text: &str,
    streaming: bool,
) -> Value {
    item(
        thread,
        &format!("turn-item:{id}"),
        ordinal,
        "assistant_message",
        json!({"messageId": id, "text": text, "streaming": streaming,
            "status": if streaming { "running" } else { "completed" }}),
    )
}

pub fn notification(thread: &str, id: &str, ordinal: i64, source: Value, summary: &str) -> Value {
    item(
        thread,
        id,
        ordinal,
        "notification",
        json!({"source": source, "outcome": "completed", "summary": summary}),
    )
}

pub fn snapshot(thread_id: &str, title: &str, items: Vec<Value>) -> Value {
    let visible: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(position, item)| {
            json!({"position": position, "visibility": "local", "sourceThreadId": thread_id,
                "sourceItemId": item["id"], "item": item})
        })
        .collect();
    json!({"kind": "snapshot", "snapshotSequence": 1, "projection": {
        "thread": thread(thread_id, title), "runs": [], "attempts": [], "nodes": [],
        "subagents": [], "runtimeRequests": [], "messages": [], "plans": [], "checkpoints": [],
        "checkpointScopes": [], "contextHandoffs": [], "contextTransfers": [],
        "providerSessions": [], "providerThreads": [], "providerTurns": [],
        "turnItems": items, "visibleTurnItems": visible, "updatedAt": AT}})
}

pub fn upsert(sequence: i64, item: Value) -> Value {
    let thread = item["threadId"].clone();
    json!({"kind": "event", "sequence": sequence, "event": {"type": "turn-item.updated",
        "id": format!("event:{sequence}"), "threadId": thread, "occurredAt": AT,
        "payload": item}})
}
