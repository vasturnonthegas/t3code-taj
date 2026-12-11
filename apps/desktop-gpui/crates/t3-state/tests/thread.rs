mod support;

use serde_json::{Value, json};
use support::*;
use t3_state::thread::{ThreadItem, decode_history_page, decode_item};
use t3_state::{RowBody, SyncStatus, ThreadState, TurnItem, TurnItemExt};

fn thread_items(values: Vec<Value>) -> Vec<ThreadItem> {
    values
        .into_iter()
        .filter_map(|v| decode_item(v).expect("fixture decodes"))
        .collect()
}

fn receive(state: &mut ThreadState, values: Vec<Value>) -> t3_state::ThreadOutcome {
    state.receive(thread_items(values))
}

fn row_ids(state: &ThreadState) -> Vec<String> {
    let p = state.projection.as_ref().expect("projection");
    p.rows.iter().map(|r| r.source_item_id.clone()).collect()
}

fn item_text(state: &ThreadState, id: &str) -> String {
    match state.projection.as_ref().unwrap().turn_items.get(id) {
        Some(TurnItem::AssistantMessage { text, .. })
        | Some(TurnItem::UserMessage { text, .. }) => text.clone(),
        other => panic!("no text item {id}: {other:?}"),
    }
}

fn message_text(state: &ThreadState, id: &str) -> String {
    state
        .projection
        .as_ref()
        .unwrap()
        .messages
        .get(id)
        .expect("message")
        .text
        .clone()
}

/// A thread mid-turn: a user prompt and a streaming assistant reply, mirrored as a message.
fn streaming_snapshot(sequence: i64) -> Value {
    let mut snap = Snap::new(sequence);
    snap.runs.push(run("run-1", 1, "running"));
    snap.items.push(user_item("u1", 1, "run-1", "Hi"));
    snap.items
        .push(assistant_item("a1", 2, "run-1", "Hel", true));
    snap.messages
        .push(message("msg-u1", "user", "Hi", false, 1, Some("run-1")));
    snap.messages.push(message(
        "msg-a1",
        "assistant",
        "Hel",
        true,
        2,
        Some("run-1"),
    ));
    snap.build()
}

fn live_state() -> ThreadState {
    let mut state = ThreadState::new(THREAD);
    state.begin_attempt();
    receive(&mut state, vec![streaming_snapshot(10), synchronized()]);
    assert_eq!(state.status, SyncStatus::Live);
    state
}

#[test]
fn snapshot_then_deltas_build_the_timeline() {
    let mut state = ThreadState::new(THREAD);
    let (input, _) = state.begin_attempt();
    let input = serde_json::to_value(input).unwrap();
    assert_eq!(input["threadId"], THREAD);
    assert_eq!(input["requestCompletionMarker"], true);
    assert_eq!(input["acceptTextDeltas"], true);
    assert!(
        input.get("afterSequence").is_none(),
        "first open asks for a snapshot: {input}"
    );
    for compact in [
        "acceptCompactIds",
        "acceptCompactItemBodies",
        "acceptCompactTurnItems",
        "acceptDedupedBodies",
    ] {
        assert!(
            input.get(compact).is_none(),
            "D14: {compact} must not be sent"
        );
    }

    receive(&mut state, vec![streaming_snapshot(10)]);
    assert!(
        state.projection.is_none(),
        "held until the completion marker"
    );
    assert_eq!(state.status, SyncStatus::Synchronizing);
    receive(&mut state, vec![synchronized()]);
    assert_eq!(state.status, SyncStatus::Live);
    assert_eq!(state.sequence(), 10);
    assert_eq!(row_ids(&state), ["u1", "a1"]);
    let structure = state.structure_version();

    // A message delta mirrored onto its assistant item, then a plain item delta.
    let outcome = receive(
        &mut state,
        vec![
            message_delta(11, "msg-a1", 3, "lo", Some("a1")),
            item_delta(12, "a1", 5, " wörld 👋"),
        ],
    );
    assert!(outcome.changed && outcome.resync.is_none());
    assert_eq!(message_text(&state, "msg-a1"), "Hello");
    assert_eq!(item_text(&state, "a1"), "Hello wörld 👋");
    // Offsets count UTF-16 units: "Hello wörld 👋" is 14 of them.
    let outcome = receive(&mut state, vec![item_delta(13, "a1", 14, "!")]);
    assert!(outcome.resync.is_none());
    assert_eq!(item_text(&state, "a1"), "Hello wörld 👋!");
    assert_eq!(
        state.structure_version(),
        structure,
        "a streamed chunk does not restructure rows"
    );

    // The final item replaces the streamed one; a new item appends a row.
    let done = assistant_item("a1", 2, "run-1", "Hello wörld 👋!", false);
    receive(
        &mut state,
        vec![
            event(14, "turn-item.updated", done),
            event(15, "turn-item.updated", user_item("u2", 3, "run-1", "More")),
            event(16, "run.updated", run("run-1", 1, "completed")),
        ],
    );
    assert_eq!(row_ids(&state), ["u1", "a1", "u2"]);
    assert!(state.structure_version() > structure);
    let p = state.projection.as_ref().unwrap();
    assert!(matches!(
        p.turn_items.get("a1"),
        Some(TurnItem::AssistantMessage {
            streaming: false,
            ..
        })
    ));
    assert!(matches!(p.rows.get("u2").unwrap().body, RowBody::Local));
    assert_eq!(state.sequence(), 16);
    assert_eq!(state.status, SyncStatus::Live);

    // An item with an earlier ordinal lands in ordinal order, not at the end.
    receive(
        &mut state,
        vec![event(
            17,
            "turn-item.updated",
            user_item("u0", 0, "run-1", "First"),
        )],
    );
    assert_eq!(row_ids(&state), ["u0", "u1", "a1", "u2"]);
}

#[test]
fn reconnect_replay_is_applied_once() {
    let mut state = live_state();
    receive(
        &mut state,
        vec![message_delta(11, "msg-a1", 3, "lo", Some("a1"))],
    );
    assert_eq!(state.sequence(), 11);

    assert!(state.disconnected());
    assert_eq!(
        state.status,
        SyncStatus::Stale,
        "held data stays, marked stale"
    );
    let (input, _) = state.begin_attempt();
    assert_eq!(input.after_sequence, Some(11), "resume from the cursor");
    assert_eq!(state.status, SyncStatus::Synchronizing);

    // The server replays from its own cursor, overlapping what was applied. Reapplying the
    // delta at 11 would fail its offset check and force a resync.
    let replay = vec![
        message_delta(10, "msg-a1", 3, "lo", Some("a1")),
        message_delta(11, "msg-a1", 3, "lo", Some("a1")),
        message_delta(12, "msg-a1", 5, "!", Some("a1")),
    ];
    let outcome = receive(&mut state, replay);
    assert!(
        !outcome.changed,
        "catch-up items wait for the completion marker"
    );
    assert_eq!(message_text(&state, "msg-a1"), "Hello");
    let outcome = receive(&mut state, vec![synchronized()]);
    assert!(outcome.changed && outcome.resync.is_none());
    assert_eq!(message_text(&state, "msg-a1"), "Hello!");
    assert_eq!(item_text(&state, "a1"), "Hello!");
    assert_eq!(state.sequence(), 12);
    assert_eq!(state.status, SyncStatus::Live);

    // A snapshot on reconnect replaces state wholesale: no duplicated rows or messages.
    state.disconnected();
    state.begin_attempt();
    receive(&mut state, vec![streaming_snapshot(12), synchronized()]);
    assert_eq!(row_ids(&state), ["u1", "a1"]);
    assert_eq!(state.projection.as_ref().unwrap().messages.len(), 2);
    assert_eq!(message_text(&state, "msg-a1"), "Hel");
}

#[test]
fn unknown_variants_are_ignored() {
    // An unknown stream kind with no sequence is dropped at decode.
    assert!(
        decode_item(json!({"kind": "future-kind", "x": 1}))
            .unwrap()
            .is_none()
    );
    // An unknown event type only advances the cursor.
    let mut state = live_state();
    let unknown = json!({
        "kind": "event", "sequence": 11,
        "event": {"id": "e", "threadId": THREAD, "occurredAt": at(11), "type": "future.event", "payload": {"x": 1}}
    });
    assert!(matches!(
        decode_item(unknown.clone()).unwrap(),
        Some(ThreadItem::Unknown { sequence: 11 })
    ));
    let before = state.revision();
    receive(&mut state, vec![unknown]);
    assert_eq!(state.sequence(), 11);
    assert_eq!(state.revision(), before);
    // A known event that no longer matches its schema is a defect, never silently skipped.
    let drifted = event(12, "message.updated", json!({"id": "m"}));
    assert!(decode_item(drifted).is_err());

    // An unknown turn-item type in a snapshot keeps its row as a placeholder.
    let mut snap = Snap::new(5);
    snap.items.push(user_item("u1", 1, "run-1", "Hi"));
    let mut value = snap.build();
    let future = json!({"type": "hologram", "id": "h1", "ordinal": 2, "threadId": THREAD});
    value["projection"]["turnItems"]
        .as_array_mut()
        .unwrap()
        .push(future.clone());
    value["projection"]["visibleTurnItems"]
        .as_array_mut()
        .unwrap()
        .push(row(&future));
    let mut state = ThreadState::new(THREAD);
    state.begin_attempt();
    receive(&mut state, vec![value, synchronized()]);
    let p = state.projection.as_ref().unwrap();
    assert_eq!(p.turn_items.len(), 1);
    assert!(matches!(&p.rows.get("h1").unwrap().body, RowBody::Unknown(tag) if tag == "hologram"));
    assert!(p.row_item(p.rows.get("h1").unwrap()).is_none());
}

#[test]
fn text_delta_mismatch_resyncs_then_falls_back_to_events() {
    let mut state = live_state();
    let before = state.revision();
    let outcome = receive(
        &mut state,
        vec![
            message_delta(11, "msg-a1", 99, "x", None),
            item_delta(12, "a1", 3, "y"),
        ],
    );
    assert_eq!(outcome.resync, Some(0));
    assert_eq!(
        message_text(&state, "msg-a1"),
        "Hel",
        "a mismatch leaves state untouched"
    );
    assert_eq!(state.revision(), before);
    assert_eq!(
        state.sequence(),
        10,
        "the mismatched delta is not committed"
    );
    let (input, _) = state.begin_attempt();
    assert_eq!(
        input.after_sequence, None,
        "a resync asks for a fresh snapshot"
    );
    assert_eq!(input.accept_text_deltas, Some(true));

    receive(&mut state, vec![streaming_snapshot(10), synchronized()]);
    let outcome = receive(&mut state, vec![item_delta(11, "a1", 0, "x")]);
    assert_eq!(state.status, SyncStatus::Synchronizing);
    assert!(
        outcome.changed,
        "a lone bad delta must publish the loss of Live status"
    );
    assert_eq!(outcome.resync, Some(0));
    let (input, _) = state.begin_attempt();
    assert_eq!(
        input.accept_text_deltas, None,
        "after two resyncs the server sends full events"
    );

    receive(&mut state, vec![streaming_snapshot(10), synchronized()]);
    let outcome = receive(&mut state, vec![item_delta(11, "a1", 0, "x")]);
    assert_eq!(outcome.resync, Some(250), "later resyncs back off");
}

#[test]
fn deletion_clears_the_thread() {
    let mut state = live_state();
    let mut deleted = thread_row(THREAD);
    deleted["deletedAt"] = json!(at(11));
    receive(&mut state, vec![event(11, "thread.deleted", deleted)]);
    assert_eq!(state.status, SyncStatus::Deleted);
    assert!(state.projection.is_none());
    assert!(!state.disconnected(), "a deleted thread stays deleted");
}

fn history_state() -> ThreadState {
    let mut snap = Snap::new(20);
    snap.runs.push(run("run-3", 3, "completed"));
    snap.items.push(user_item("u5", 5, "run-3", "Third"));
    snap.items
        .push(assistant_item("a6", 6, "run-3", "Third reply", false));
    snap.messages
        .push(message("msg-u5", "user", "Third", false, 5, Some("run-3")));
    snap.messages.push(message(
        "msg-a6",
        "assistant",
        "Third reply",
        false,
        6,
        Some("run-3"),
    ));
    snap.history = Some((Some("cursor-1"), true, 6));
    let mut state = ThreadState::new(THREAD);
    state.begin_attempt();
    receive(&mut state, vec![snap.build(), synchronized()]);
    assert!(state.history.has_more_history);
    state
}

fn history_page(items: &[Value], next: Option<&str>) -> Value {
    json!({
        "items": items.iter().map(row).collect::<Vec<_>>(),
        "hasMoreHistory": next.is_some(), "nextCursor": next, "snapshotSequence": 20,
        "hasEarlierUserMessage": false
    })
}

#[test]
fn history_overlap_keeps_held_rows_at_their_page_positions() {
    let mut state = history_state();
    let (cursor, generation) = state.begin_history_load().unwrap();
    let older = [
        user_item("u1", 1, "run-1", "First"),
        assistant_item("a6", 6, "run-3", "old copy", false),
        user_item("u5", 5, "run-3", "old copy"),
    ];
    let page = decode_history_page(history_page(&older, None)).unwrap();
    assert!(state.apply_history_page(&cursor, generation, page));
    assert_eq!(row_ids(&state), ["u1", "a6", "u5"]);
    assert_eq!(item_text(&state, "u5"), "Third");
}

#[test]
fn history_page_prepends_older_turns() {
    let mut state = history_state();
    let (cursor, generation) = state.begin_history_load().expect("a cursor to load");
    assert_eq!(cursor, "cursor-1");
    assert!(state.history.loading);
    assert!(state.begin_history_load().is_none(), "one load at a time");

    let older = [
        user_item("u1", 1, "run-1", "First"),
        assistant_item("a2", 2, "run-1", "First reply", false),
        user_item("u3", 3, "run-2", "Second"),
        assistant_item("a4", 4, "run-2", "Second reply", false),
        // Overlaps the window: must not duplicate.
        user_item("u5", 5, "run-3", "Third"),
    ];
    let page = decode_history_page(history_page(&older, Some("cursor-2"))).expect("page decodes");
    assert!(state.apply_history_page(&cursor, generation, page));
    assert_eq!(row_ids(&state), ["u1", "a2", "u3", "a4", "u5", "a6"]);
    let p = state.projection.as_ref().unwrap();
    let messages: Vec<&str> = p.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        messages,
        ["msg-u1", "msg-a2", "msg-u3", "msg-a4", "msg-u5", "msg-a6"]
    );
    assert_eq!(state.history.history_cursor.as_deref(), Some("cursor-2"));
    assert!(state.history.expanded && !state.history.loading);

    // Live events keep working on merged history.
    receive(
        &mut state,
        vec![event(
            21,
            "turn-item.updated",
            user_item("u7", 7, "run-4", "Fourth"),
        )],
    );
    assert_eq!(row_ids(&state).last().unwrap(), "u7");

    // A snapshot after the request replaced the cursor: the late page is dropped.
    let (cursor, generation) = state.begin_history_load().unwrap();
    state.disconnected();
    state.begin_attempt();
    receive(&mut state, vec![streaming_snapshot(30), synchronized()]);
    let late = decode_history_page(history_page(&older[..1], None)).unwrap();
    assert!(!state.apply_history_page(&cursor, generation, late));
    assert_eq!(row_ids(&state), ["u1", "a1"]);
}

#[test]
fn bounded_window_drops_stale_items_below_the_watermark() {
    let mut state = history_state();
    // An update for an unloaded old item of a finished run is history, not news.
    receive(
        &mut state,
        vec![event(
            21,
            "turn-item.updated",
            user_item("u1", 1, "run-1", "Old"),
        )],
    );
    assert_eq!(row_ids(&state), ["u5", "a6"]);
    // A new item above the watermark appends and raises it.
    receive(
        &mut state,
        vec![event(
            22,
            "turn-item.updated",
            user_item("u9", 9, "run-5", "New"),
        )],
    );
    assert_eq!(row_ids(&state), ["u5", "a6", "u9"]);
    assert_eq!(state.history.latest_local_turn_ordinal, Some(9));
}

#[test]
fn rolled_back_runs_leave_the_timeline() {
    let mut state = live_state();
    receive(
        &mut state,
        vec![event(11, "run.updated", run("run-1", 1, "rolled_back"))],
    );
    assert!(row_ids(&state).is_empty());
    let p = state.projection.as_ref().unwrap();
    assert_eq!(p.turn_items.len(), 2, "items stay; only their rows hide");
}

#[test]
fn turn_item_ids_are_indexed() {
    let state = live_state();
    let p = state.projection.as_ref().unwrap();
    assert_eq!(TurnItemExt::ordinal(p.turn_items.get("a1").unwrap()), 2);
    assert_eq!(p.rows.position("a1"), Some(1));
}

/// Every subscribeThread golden (Arbitrary-generated by the TS schema) decodes and applies
/// without panicking; unknown events only advance the cursor.
#[test]
fn golden_stream_items_decode_and_apply() {
    let goldens: Value =
        serde_json::from_str(include_str!("../../t3-contracts/golden/bodies.json")).unwrap();
    let mut decoded = 0;
    for key in [
        "orchestration.subscribeThread.success",
        "peerLinks.subscribeThread.success",
    ] {
        let mut state = ThreadState::new(THREAD);
        state.begin_attempt();
        for value in goldens[key].as_array().unwrap() {
            let item = decode_item(value.clone()).unwrap_or_else(|e| panic!("{key}: {e}\n{value}"));
            if let Some(item) = item {
                decoded += 1;
                state.receive(vec![item]);
            }
        }
        state.receive(thread_items(vec![synchronized()]));
    }
    assert!(decoded >= 30);
    for value in goldens["OrchestrationV2UnknownThreadStreamEvent"]
        .as_array()
        .unwrap()
    {
        assert!(
            matches!(
                decode_item(value.clone()),
                Ok(Some(ThreadItem::Unknown { .. }))
            ),
            "{value}"
        );
    }
}

/// Streaming into a 5k-message thread costs the same per chunk as into a short one: a delta
/// touches one string and one row, never the whole projection.
#[test]
fn streaming_cost_does_not_grow_with_thread_length() {
    fn thread_with(pairs: i64) -> ThreadState {
        let mut snap = Snap::new(1);
        for n in 0..pairs {
            let run_id = format!("run-{n}");
            snap.runs.push(run(&run_id, n, "completed"));
            let (u, a) = (format!("u{n}"), format!("a{n}"));
            snap.items.push(user_item(&u, 2 * n, &run_id, "question"));
            snap.items
                .push(assistant_item(&a, 2 * n + 1, &run_id, "answer", false));
            snap.messages.push(message(
                &format!("msg-{u}"),
                "user",
                "question",
                false,
                2 * n,
                Some(&run_id),
            ));
            snap.messages.push(message(
                &format!("msg-{a}"),
                "assistant",
                "answer",
                false,
                2 * n + 1,
                Some(&run_id),
            ));
        }
        let last = pairs;
        snap.runs.push(run("run-live", last, "running"));
        snap.items
            .push(assistant_item("live", 2 * last, "run-live", "", true));
        snap.messages.push(message(
            "msg-live",
            "assistant",
            "",
            true,
            2 * last,
            Some("run-live"),
        ));
        let mut state = ThreadState::new(THREAD);
        state.begin_attempt();
        state.receive(thread_items(vec![snap.build(), synchronized()]));
        state
    }
    fn stream(state: &mut ThreadState, chunks: usize) -> std::time::Duration {
        let deltas: Vec<_> = (0..chunks)
            .map(|i| message_delta(2 + i as i64, "msg-live", i * 8, "token-x ", Some("live")))
            .collect();
        let items = thread_items(deltas);
        let started = std::time::Instant::now();
        for item in items {
            let outcome = state.receive(vec![item]);
            assert!(outcome.resync.is_none());
        }
        started.elapsed()
    }

    let mut small = thread_with(5);
    let mut large = thread_with(2_500);
    assert_eq!(large.projection.as_ref().unwrap().messages.len(), 5_001);
    let first_row_rev = large.projection.as_ref().unwrap().rows.at(0).rev;
    let structure = large.structure_version();

    let chunks = 2_000;
    let small_time = stream(&mut small, chunks);
    let large_time = stream(&mut large, chunks);

    let p = large.projection.as_ref().unwrap();
    assert_eq!(p.messages.get("msg-live").unwrap().text.len(), chunks * 8);
    assert_eq!(
        p.rows.at(0).rev,
        first_row_rev,
        "untouched rows keep their revision"
    );
    assert!(p.rows.get("live").unwrap().rev > first_row_rev);
    assert_eq!(large.structure_version(), structure);
    eprintln!(
        "{chunks} deltas: 5k-message thread {large_time:?}, 10-message thread {small_time:?}"
    );
    // O(n) per delta would make the large thread ~500x slower; allow wide timing noise.
    assert!(
        large_time < small_time * 10 + std::time::Duration::from_millis(50),
        "5k-message thread: {large_time:?} vs short thread: {small_time:?}"
    );
}
