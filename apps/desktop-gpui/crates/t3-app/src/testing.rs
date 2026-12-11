//! Wire fixtures for unit tests. They go through t3-state's own decoders, so a fixture that
//! drifts from the schema fails loudly instead of testing a fiction.

use serde_json::{Value, json};
use t3_state::ThreadState;
use t3_state::thread::{ThreadItem, decode_history_page, decode_item};

pub const THREAD: &str = "thread-1";
pub const PROJECT: &str = "project-1";

pub fn at(n: i64) -> String {
    format!("2026-01-01T00:{:02}:{:02}.000Z", (n / 60) % 60, n % 60)
}

fn thread_row() -> Value {
    json!({
        "createdBy": "user", "creationSource": "web", "id": THREAD, "projectId": PROJECT,
        "title": "Fixture", "providerInstanceId": "replay",
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "runtimeMode": "approval-required", "interactionMode": "default",
        "branch": null, "worktreePath": null, "activeProviderThreadId": null,
        "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": THREAD},
        "forkedFrom": null, "createdAt": at(0), "updatedAt": at(0), "archivedAt": null,
        "settledOverride": null, "settledAt": null, "lastVisitedAt": null, "deletedAt": null
    })
}

pub fn assistant_item(id: &str, ordinal: i64, text: &str) -> Value {
    json!({
        "type": "assistant_message", "id": id, "threadId": THREAD, "runId": "run-1",
        "nodeId": null, "ordinal": ordinal, "status": "running", "parentItemId": null,
        "providerThreadId": null, "providerTurnId": null, "nativeItemRef": null,
        "startedAt": at(ordinal), "completedAt": null, "updatedAt": at(ordinal),
        "messageId": format!("msg-{id}"), "text": text, "streaming": true, "title": null
    })
}

fn row(item: &Value) -> Value {
    json!({
        "item": item, "position": 0, "sourceItemId": item["id"], "sourceThreadId": THREAD,
        "visibility": "local"
    })
}

pub fn items(pairs: &[(&str, &str)], first_ordinal: i64) -> Vec<Value> {
    pairs
        .iter()
        .enumerate()
        .map(|(i, (id, text))| assistant_item(id, first_ordinal + i as i64, text))
        .collect()
}

pub fn snapshot(sequence: i64, pairs: &[(&str, &str)], more_history: bool) -> Value {
    let turn_items = items(pairs, 10);
    let rows: Vec<Value> = turn_items.iter().map(row).collect();
    json!({
        "kind": "snapshot", "snapshotSequence": sequence,
        "historyCursor": more_history.then_some("cursor-1"), "hasMoreHistory": more_history,
        "latestLocalTurnOrdinal": 10,
        "projection": {
            "thread": thread_row(),
            "runs": [{
                "id": "run-1", "threadId": THREAD, "ordinal": 1, "status": "completed",
                "userMessageId": "msg-user", "providerInstanceId": "replay",
                "modelSelection": {"instanceId": "replay", "model": "replay"},
                "requestedAt": at(1), "startedAt": at(1), "completedAt": null,
                "activeAttemptId": null, "checkpointId": null, "contextHandoffId": null,
                "providerThreadId": null, "rootNodeId": null
            }],
            "attempts": [], "nodes": [], "subagents": [], "providerSessions": [],
            "providerThreads": [], "providerTurns": [], "runtimeRequests": [], "messages": [],
            "plans": [], "turnItems": turn_items, "checkpointScopes": [], "checkpoints": [],
            "contextHandoffs": [], "contextTransfers": [], "visibleTurnItems": rows,
            "updatedAt": at(0)
        }
    })
}

pub fn decode(values: Vec<Value>) -> Vec<ThreadItem> {
    values
        .into_iter()
        .map(|v| decode_item(v).expect("decodes").expect("known kind"))
        .collect()
}

/// A live thread holding `pairs` as assistant rows, with older history available.
pub fn snapshot_state(pairs: &[(&str, &str)]) -> ThreadState {
    let mut state = ThreadState::new(THREAD);
    state.begin_attempt();
    state.receive(decode(vec![
        snapshot(5, pairs, true),
        json!({"kind": "synchronized"}),
    ]));
    state
}

pub mod apply {
    use super::*;

    fn text_of(state: &ThreadState, id: &str) -> String {
        match state.projection.as_ref().unwrap().turn_items.get(id) {
            Some(t3_state::TurnItem::AssistantMessage { text, .. }) => text.clone(),
            other => panic!("no assistant item {id}: {other:?}"),
        }
    }

    pub fn append_text(state: &mut ThreadState, id: &str, chunk: &str) {
        let offset = text_of(state, id).encode_utf16().count();
        let sequence = state.sequence() + 1;
        state.receive(decode(vec![json!({
            "kind": "text-delta", "sequence": sequence, "target": "turn-item", "id": id,
            "offset": offset, "chunk": chunk, "occurredAt": at(sequence)
        })]));
    }

    pub fn append_row(state: &mut ThreadState, id: &str, text: &str) {
        let sequence = state.sequence() + 1;
        let ordinal = 100 + sequence;
        state.receive(decode(vec![json!({
            "kind": "event", "sequence": sequence,
            "event": {
                "id": format!("evt-{sequence}"), "threadId": THREAD, "occurredAt": at(sequence),
                "type": "turn-item.updated", "payload": assistant_item(id, ordinal, text)
            }
        })]));
    }

    pub fn prepend_page(state: &mut ThreadState, pairs: &[(&str, &str)]) {
        let (cursor, generation) = state.begin_history_load().expect("a cursor to load");
        let rows: Vec<Value> = items(pairs, 1).iter().map(row).collect();
        let page = decode_history_page(json!({
            "items": rows, "hasMoreHistory": false, "nextCursor": null,
            "snapshotSequence": 20, "hasEarlierUserMessage": false
        }))
        .expect("page decodes");
        assert!(state.apply_history_page(&cursor, generation, page));
    }
}

pub mod shell {
    use super::*;
    use t3_contracts::types::OrchestrationV2ShellStreamItem as ShellStreamItem;
    use t3_state::shell::decode_item;

    pub fn thread(id: &str, project: &str, updated: i64, status: &str) -> Value {
        json!({
            "createdBy": "user", "creationSource": "web", "id": id, "projectId": project,
            "title": format!("Thread {id}"), "providerInstanceId": "replay",
            "modelSelection": {"instanceId": "replay", "model": "replay"},
            "runtimeMode": "auto", "interactionMode": "default", "branch": null,
            "worktreePath": null,
            "lineage": {"parentThreadId": null, "relationshipToParent": null, "rootThreadId": id},
            "forkedFrom": null, "activeProviderThreadId": null, "latestRunId": null,
            "activeRunId": null, "status": status, "pendingRuntimeRequest": null,
            "latestVisibleMessage": null, "latestUserMessageAt": null,
            "hasActionableProposedPlan": false, "pendingBackgroundTasks": [],
            "providerInstanceHistory": [], "itemCount": 0, "visibleItemCount": 0,
            "createdAt": at(0), "updatedAt": at(updated), "archivedAt": null,
            "settledOverride": null, "settledAt": null, "deletedAt": null
        })
    }

    pub fn project(id: &str, title: &str) -> Value {
        json!({
            "id": id, "title": title, "workspaceRoot": "/work", "defaultModelSelection": null,
            "scripts": [], "createdAt": at(0), "updatedAt": at(0)
        })
    }

    pub fn snapshot(projects: Vec<Value>, threads: Vec<Value>) -> ShellStreamItem {
        decode_item(json!({
            "kind": "snapshot",
            "snapshot": {
                "schemaVersion": 1, "snapshotSequence": 3, "archivedThreads": [],
                "projects": projects, "threads": threads
            }
        }))
        .expect("decodes")
        .expect("known kind")
    }
}
