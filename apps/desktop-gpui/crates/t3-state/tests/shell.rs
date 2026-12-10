mod support;

use serde_json::json;
use support::*;
use t3_state::shell::decode_item;
use t3_state::{ShellState, SyncStatus};

fn ids(state: &ShellState) -> Vec<String> {
    state.threads.iter().map(|t| t.id.clone()).collect()
}

fn live_shell() -> ShellState {
    let mut state = ShellState::default();
    state.begin_attempt();
    state.apply(shell_items(vec![
        shell_snapshot(5, vec![shell_thread("t1"), shell_thread("t2")]),
        synchronized(),
    ]));
    assert_eq!(state.status, SyncStatus::Live);
    state
}

#[test]
fn snapshot_then_deltas() {
    let mut state = ShellState::default();
    let (input, _) = state.begin_attempt();
    let input = serde_json::to_value(input).unwrap();
    assert_eq!(input["acceptShellDeltas"], true);
    assert_eq!(input["requestCompletionMarker"], true);
    for compact in ["compactShell", "compactIds", "afterSequence"] {
        assert!(
            input.get(compact).is_none(),
            "{compact} must not be sent: {input}"
        );
    }

    let outcome = state.apply(shell_items(vec![shell_snapshot(
        5,
        vec![shell_thread("t1"), shell_thread("t2")],
    )]));
    assert!(outcome.changed && !outcome.reload);
    assert_eq!(state.status, SyncStatus::Synchronizing);
    state.apply(shell_items(vec![synchronized()]));
    assert_eq!(state.status, SyncStatus::Live);
    assert_eq!(state.projects.len(), 1);
    assert_eq!(state.threads_for_project(PROJECT).count(), 2);

    let mut renamed = shell_thread("t2");
    renamed["title"] = json!("Renamed");
    state.apply(shell_items(vec![
        json!({"kind": "thread.updated", "sequence": 6, "location": "active", "thread": shell_thread("t3")}),
        json!({"kind": "thread.updated", "sequence": 7, "location": "active", "thread": renamed}),
        json!({"kind": "thread.patched", "sequence": 8, "location": "active", "threadId": "t1", "patch": {"title": "Patched"}}),
        json!({"kind": "thread.removed", "sequence": 9, "location": "active", "threadId": "t3"}),
    ]));
    assert_eq!(ids(&state), ["t1", "t2"]);
    assert_eq!(state.threads.get("t1").unwrap().title, "Patched");
    assert_eq!(state.threads.get("t2").unwrap().title, "Renamed");
    assert_eq!(state.snapshot_sequence(), Some(9));

    // Replayed deltas at or below the cursor are skipped.
    let mut stale = shell_thread("t1");
    stale["title"] = json!("Stale");
    state.apply(shell_items(vec![
        json!({"kind": "thread.updated", "sequence": 8, "location": "active", "thread": stale}),
    ]));
    assert_eq!(state.threads.get("t1").unwrap().title, "Patched");
}

#[test]
fn reconnect_resumes_from_the_cursor() {
    let mut state = live_shell();
    assert!(state.disconnected());
    assert_eq!(state.status, SyncStatus::Stale);
    let (input, _) = state.begin_attempt();
    assert_eq!(input.after_sequence, Some(5));
    // A replay-only resume advances to the server's cursor on `synchronized`.
    state.apply(shell_items(vec![
        json!({"kind": "synchronized", "throughSequence": 12}),
    ]));
    assert_eq!(state.snapshot_sequence(), Some(12));
    assert_eq!(state.status, SyncStatus::Live);
}

#[test]
fn patch_for_a_missing_thread_reloads() {
    let mut state = live_shell();
    let outcome = state.apply(shell_items(vec![
        json!({"kind": "thread.removed", "sequence": 6, "location": "active", "threadId": "t2"}),
        json!({"kind": "thread.patched", "sequence": 7, "location": "active", "threadId": "gone", "patch": {"title": "x"}}),
    ]));
    assert!(outcome.reload);
    assert_eq!(ids(&state), ["t1", "t2"], "the whole flush is discarded");
    let (input, _) = state.begin_attempt();
    assert_eq!(input.after_sequence, None, "a reload asks for a snapshot");
}

#[test]
fn snapshot_required_and_bare_synchronized_reload() {
    let mut state = live_shell();
    assert!(
        state
            .apply(shell_items(vec![json!({"kind": "snapshot-required"})]))
            .reload
    );
    let mut empty = ShellState::default();
    empty.begin_attempt();
    assert!(empty.apply(shell_items(vec![synchronized()])).reload);
}

#[test]
fn unknown_kinds_are_ignored() {
    assert!(
        decode_item(json!({"kind": "future.kind", "sequence": 3}))
            .unwrap()
            .is_none()
    );
    assert!(decode_item(json!({"kind": "thread.updated", "sequence": 3})).is_err());
}

#[test]
fn golden_stream_items_decode_and_apply() {
    let goldens: serde_json::Value =
        serde_json::from_str(include_str!("../../t3-contracts/golden/bodies.json")).unwrap();
    let items = goldens["orchestration.subscribeShell.success"]
        .as_array()
        .unwrap();
    let mut state = ShellState::default();
    state.begin_attempt();
    for value in items {
        let item = decode_item(value.clone()).unwrap_or_else(|e| panic!("{e}\n{value}"));
        state.apply(item.into_iter().collect());
    }
    assert_eq!(items.len(), 27);
}
