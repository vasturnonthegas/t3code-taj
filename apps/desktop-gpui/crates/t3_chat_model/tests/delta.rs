//! Stream bookkeeping and text deltas. Ports the `applyOrchestrationV2ThreadTextDelta` cases of
//! `orchestrationV2Projection.test.ts` and the sequence rules of `threadStream.ts`.

use serde_json::{Value, json};
use t3_chat_model::{
    ApplyOutcome, MAX_TEXT_DELTA_RESYNCS, Projection, ThreadProjection, TurnItemExt,
    apply_stream_item,
};
use t3_protocol::{
    OrchestrationV2PlanArtifact, OrchestrationV2ThreadStreamItem as StreamItem,
    OrchestrationV2TurnItem as TurnItem,
};

const THREAD: &str = "thread-delta";
const RUN: &str = "run-delta";
const NOW: &str = "2026-06-20T00:00:00.000Z";
const LATER: &str = "2026-06-20T00:00:01.000Z";
const LATER_STILL: &str = "2026-06-20T00:00:02.000Z";

fn item_base(id: &str, kind: &str, ordinal: i64) -> Value {
    json!({
        "id": id, "type": kind, "threadId": THREAD, "runId": RUN, "nodeId": null,
        "providerThreadId": null, "providerTurnId": null, "nativeItemRef": null,
        "parentItemId": null, "ordinal": ordinal, "status": "running", "title": null,
        "startedAt": NOW, "completedAt": null, "updatedAt": NOW,
    })
}

fn with(mut base: Value, extra: Value) -> Value {
    if let (Some(base), Value::Object(extra)) = (base.as_object_mut(), extra) {
        base.extend(extra);
    }
    base
}

fn thread() -> Value {
    json!({
        "activeProviderThreadId": null, "archivedAt": null, "branch": null,
        "createdAt": NOW, "createdBy": "user", "creationSource": "web",
        "deletedAt": null, "forkedFrom": null, "id": THREAD,
        "interactionMode": "default", "lastVisitedAt": null,
        "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": THREAD },
        "modelSelection": { "instanceId": "devReplay", "model": "delta" },
        "projectId": "project-delta", "providerInstanceId": "devReplay",
        "pullRequests": [], "runtimeMode": "approval-required", "settledAt": null,
        "settledOverride": null, "snoozedAt": null, "snoozedUntil": null,
        "title": "Delta", "updatedAt": NOW, "worktreePath": null,
    })
}

fn snapshot(message_text: &str, reply_text: &str, message_streaming: bool) -> Value {
    let items = [
        with(
            item_base("item-reply", "assistant_message", 1),
            json!({ "messageId": "msg-delta", "text": reply_text, "streaming": true }),
        ),
        with(
            item_base("item-reasoning", "reasoning", 2),
            json!({
                "text": "Think", "streaming": true,
                "deferredWork": { "cursor": "work-1", "itemCount": 5, "lastOrdinal": 2 },
            }),
        ),
        with(
            item_base("item-plan", "proposed_plan", 3),
            json!({ "planId": "plan-delta", "markdown": "# Plan", "streaming": true }),
        ),
    ];
    let visible: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(position, item)| {
            json!({
                "position": position, "visibility": "local", "sourceThreadId": THREAD,
                "sourceItemId": item["id"], "item": item,
            })
        })
        .collect();
    json!({
        "kind": "snapshot",
        "snapshotSequence": 2,
        "projection": {
            "attempts": [], "checkpointScopes": [], "checkpoints": [], "contextHandoffs": [],
            "contextTransfers": [], "nodes": [], "providerSessions": [], "providerThreads": [],
            "providerTurns": [], "runtimeRequests": [], "subagents": [],
            "messages": [{
                "id": "msg-delta", "threadId": THREAD, "runId": RUN, "nodeId": null,
                "role": "assistant", "text": message_text, "attachments": [],
                "streaming": message_streaming, "createdBy": "agent",
                "creationSource": "provider", "createdAt": NOW, "updatedAt": NOW,
            }],
            "plans": [{
                "id": "plan-delta", "threadId": THREAD, "runId": RUN, "nodeId": "node-plan",
                "status": "draft", "kind": "proposed_plan", "markdown": "# Plan",
            }],
            "runs": [],
            "thread": thread(),
            "turnItems": items,
            "updatedAt": NOW,
            "visibleTurnItems": visible,
        },
    })
}

fn decode(value: Value) -> StreamItem {
    serde_json::from_value(value).expect("stream item decodes")
}

fn loaded(message_text: &str, reply_text: &str, message_streaming: bool) -> ThreadProjection {
    let mut state = ThreadProjection::default();
    let outcome = apply_stream_item(
        &mut state,
        decode(snapshot(message_text, reply_text, message_streaming)),
    );
    assert_eq!(outcome, ApplyOutcome::Applied);
    state
}

fn delta(
    sequence: i64,
    target: &str,
    id: &str,
    offset: i64,
    chunk: &str,
    extra: Value,
) -> StreamItem {
    decode(with(
        json!({
            "kind": "text-delta", "sequence": sequence, "target": target, "id": id,
            "offset": offset, "chunk": chunk, "occurredAt": LATER,
        }),
        extra,
    ))
}

fn data(state: &ThreadProjection) -> &Projection {
    state.data.as_ref().expect("snapshot loaded")
}

fn item<'a>(state: &'a ThreadProjection, id: &str) -> &'a TurnItem {
    data(state)
        .turn_items
        .iter()
        .find(|item| item.id().as_str() == id)
        .expect("turn item")
}

/// `(text, streaming, status, completedAt, updatedAt)` of a text-bearing item.
fn body(item: &TurnItem) -> (String, bool, String, Option<String>, String) {
    let value = serde_json::to_value(item).expect("item encodes");
    let text = value["text"]
        .as_str()
        .or(value["markdown"].as_str())
        .unwrap_or_default();
    (
        text.to_owned(),
        value["streaming"].as_bool().unwrap_or_default(),
        value["status"].as_str().unwrap_or_default().to_owned(),
        value["completedAt"].as_str().map(str::to_owned),
        value["updatedAt"].as_str().unwrap_or_default().to_owned(),
    )
}

#[test]
fn fused_message_and_reply_deltas_apply_and_complete_on_done() {
    let mut state = loaded("Hel", "Hel", true);
    let outcome = apply_stream_item(
        &mut state,
        delta(
            10,
            "message",
            "msg-delta",
            3,
            "lo",
            json!({
                "mirrorItemId": "item-reply", "updatedAt": NOW, "mirrorUpdatedAt": LATER,
            }),
        ),
    );
    assert_eq!(outcome, ApplyOutcome::Applied);
    assert_eq!(state.last_sequence, 10);
    assert_eq!(data(&state).updated_at.0, LATER);
    let message = &data(&state).messages[0];
    assert_eq!(
        (
            message.text.as_str(),
            message.streaming,
            message.updated_at.0.as_str()
        ),
        ("Hello", true, NOW)
    );
    assert_eq!(
        body(item(&state, "item-reply")),
        ("Hello".into(), true, "running".into(), None, LATER.into())
    );
    assert!(std::sync::Arc::ptr_eq(
        &data(&state).visible_turn_items[0].item,
        &data(&state).turn_items[0]
    ));

    let finished = decode(json!({
        "kind": "text-delta", "sequence": 11, "target": "message", "id": "msg-delta",
        "mirrorItemId": "item-reply", "offset": 5, "chunk": "!", "occurredAt": LATER_STILL,
        "done": true,
    }));
    assert_eq!(
        apply_stream_item(&mut state, finished),
        ApplyOutcome::Applied
    );
    let message = &data(&state).messages[0];
    assert_eq!(
        (
            message.text.as_str(),
            message.streaming,
            message.updated_at.0.as_str()
        ),
        ("Hello!", false, LATER_STILL)
    );
    assert_eq!(
        body(item(&state, "item-reply")),
        (
            "Hello!".into(),
            false,
            "completed".into(),
            Some(LATER_STILL.into()),
            LATER_STILL.into()
        )
    );
}

#[test]
fn reasoning_delta_keeps_deferred_work_and_plan_delta_mirrors_its_item() {
    let mut state = loaded("Hel", "Hel", true);
    let reasoning = delta(
        12,
        "turn-item",
        "item-reasoning",
        5,
        "ing...",
        json!({ "done": true }),
    );
    assert_eq!(
        apply_stream_item(&mut state, reasoning),
        ApplyOutcome::Applied
    );
    let reasoning = item(&state, "item-reasoning");
    assert_eq!(
        body(reasoning),
        (
            "Thinking...".into(),
            false,
            "completed".into(),
            Some(LATER.into()),
            LATER.into()
        )
    );
    assert_eq!(
        serde_json::to_value(reasoning).expect("encodes")["deferredWork"],
        json!({ "cursor": "work-1", "itemCount": 5, "lastOrdinal": 2 })
    );

    let plan = decode(json!({
        "kind": "text-delta", "sequence": 13, "target": "plan", "id": "plan-delta",
        "mirrorItemId": "item-plan", "offset": 6, "chunk": "\n1. Ship", "occurredAt": LATER_STILL,
    }));
    assert_eq!(apply_stream_item(&mut state, plan), ApplyOutcome::Applied);
    let OrchestrationV2PlanArtifact::ProposedPlan(artifact) = &data(&state).plans[0] else {
        panic!("proposed plan artifact");
    };
    assert_eq!(artifact.markdown, "# Plan\n1. Ship");
    let (markdown, _, _, _, updated_at) = body(item(&state, "item-plan"));
    assert_eq!(
        (markdown.as_str(), updated_at.as_str()),
        ("# Plan\n1. Ship", LATER_STILL)
    );
}

#[test]
fn mismatched_deltas_need_a_resync_and_leave_the_projection_unchanged() {
    let cases = [
        (
            "wrong offset",
            loaded("Hel", "Hel", true),
            delta(3, "message", "msg-delta", 99, "!", json!({})),
        ),
        (
            "unknown id",
            loaded("Hel", "Hel", true),
            delta(3, "turn-item", "missing", 0, "!", json!({})),
        ),
        (
            "mirror of the wrong type",
            loaded("Hel", "Hel", true),
            delta(
                3,
                "message",
                "msg-delta",
                3,
                "!",
                json!({ "mirrorItemId": "item-reasoning" }),
            ),
        ),
        (
            "mirror at another offset",
            loaded("Hel", "He", true),
            delta(
                3,
                "message",
                "msg-delta",
                3,
                "!",
                json!({ "mirrorItemId": "item-reply" }),
            ),
        ),
        (
            "finished message",
            loaded("Hel", "Hel", false),
            delta(3, "message", "msg-delta", 3, "!", json!({})),
        ),
    ];
    for (name, mut state, item) in cases {
        let before = format!("{:?}", state.data);
        assert_eq!(
            apply_stream_item(&mut state, item),
            ApplyOutcome::NeedsResync,
            "{name}"
        );
        assert_eq!(
            format!("{:?}", state.data),
            before,
            "{name} mutated the projection"
        );
        assert_eq!(state.last_sequence, 2, "{name} advanced the sequence");
        assert_eq!(state.text_delta_resyncs, 1, "{name}");
    }
}

#[test]
fn offsets_count_utf16_units_across_emoji_chunks() {
    let mut state = loaded("Hel", "Hel", true);
    let chunks = [("lo 🚀", 3), (" 👩‍💻", 8), ("🇯🇵.", 14)];
    for (sequence, (chunk, offset)) in (10..).zip(chunks) {
        let item = delta(
            sequence,
            "turn-item",
            "item-reply",
            offset,
            chunk,
            json!({}),
        );
        assert_eq!(
            apply_stream_item(&mut state, item),
            ApplyOutcome::Applied,
            "{chunk}"
        );
    }
    assert_eq!(body(item(&state, "item-reply")).0, "Hello 🚀 👩‍💻🇯🇵.");
    let char_count = "Hello 🚀 👩‍💻🇯🇵.".chars().count() as i64;
    let stale = delta(20, "turn-item", "item-reply", char_count, "x", json!({}));
    assert_eq!(
        apply_stream_item(&mut state, stale),
        ApplyOutcome::NeedsResync
    );
    let next = delta(21, "turn-item", "item-reply", 19, "!", json!({}));
    assert_eq!(apply_stream_item(&mut state, next), ApplyOutcome::Applied);
}

#[test]
fn unknown_items_are_skipped_not_errors() {
    let mut state = loaded("Hel", "Hel", true);
    let before = format!("{:?}", state.data);
    let event = |sequence: i64, kind: &str, payload: Value| {
        decode(json!({
            "kind": "event", "sequence": sequence,
            "event": {
                "id": format!("event-{sequence}"), "nodeId": null, "occurredAt": LATER,
                "payload": payload, "providerInstanceId": "devReplay", "runId": RUN,
                "threadId": THREAD, "type": kind,
            },
        }))
    };
    let hologram = with(
        item_base("item-hologram", "hologram", 9),
        json!({ "text": "?" }),
    );
    let items = [
        event(3, "thread.teleported", json!({ "threadId": THREAD })),
        event(4, "turn-item.updated", hologram),
        decode(json!({ "kind": "time-travel", "sequence": 5 })),
        delta(6, "hologram", "item-reply", 3, "x", json!({})),
    ];
    for item in items {
        assert_eq!(apply_stream_item(&mut state, item), ApplyOutcome::Ignored);
    }
    assert_eq!(format!("{:?}", state.data), before);
    assert_eq!(
        state.last_sequence, 4,
        "unknown events still advance the sequence"
    );
}

#[test]
fn stale_items_are_ignored_and_repeated_resyncs_stop_requesting_deltas() {
    let mut state = loaded("Hel", "Hel", true);
    assert_eq!(
        apply_stream_item(
            &mut state,
            delta(2, "message", "msg-delta", 3, "lo", json!({}))
        ),
        ApplyOutcome::Ignored
    );
    assert_eq!(data(&state).messages[0].text, "Hel");
    assert!(state.accepts_text_deltas());
    for sequence in 0..i64::from(MAX_TEXT_DELTA_RESYNCS) {
        let item = delta(10 + sequence, "message", "msg-delta", 0, "x", json!({}));
        assert_eq!(
            apply_stream_item(&mut state, item),
            ApplyOutcome::NeedsResync
        );
    }
    assert!(!state.accepts_text_deltas());
}

#[test]
fn deltas_before_a_snapshot_are_ignored() {
    let mut state = ThreadProjection::default();
    let item = delta(1, "message", "msg-delta", 0, "x", json!({}));
    assert_eq!(apply_stream_item(&mut state, item), ApplyOutcome::Ignored);
    assert!(state.data.is_none());
}
