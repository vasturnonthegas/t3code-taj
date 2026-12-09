//! Wire rules the generated types must keep (R2 §5): forward-compatible fallbacks, optional vs
//! null, trimmed ids and decoding defaults.

use serde_json::{Value, json};
use t3_protocol::{
    OrchestrationV2CommandThreadMetadataUpdate, OrchestrationV2DomainEvent,
    OrchestrationV2ShellThreadStatus, OrchestrationV2ThreadStreamItem, OrchestrationV2TurnItem,
    ServerSettings, ThreadId,
};

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("decode")
}

#[test]
fn unknown_turn_item_type_keeps_raw_value() {
    let raw = json!({ "type": "hologram", "id": "item-1", "beam": [1, 2] });
    let item: OrchestrationV2TurnItem = decode(raw.clone());
    assert_eq!(item, OrchestrationV2TurnItem::Unrecognized(raw.clone()));
    assert_eq!(serde_json::to_value(&item).expect("encode"), raw);
}

#[test]
fn unknown_thread_stream_item_and_event_decode_to_fallbacks() {
    let item: OrchestrationV2ThreadStreamItem = decode(json!({ "kind": "future-kind", "x": 1 }));
    assert!(matches!(
        item,
        OrchestrationV2ThreadStreamItem::Unrecognized(_)
    ));

    let item: OrchestrationV2ThreadStreamItem = decode(json!({
        "kind": "event",
        "sequence": 7,
        "event": { "type": "future.thing", "payload": { "x": 1 } },
    }));
    let OrchestrationV2ThreadStreamItem::Event(event) = item else {
        panic!("expected an event item")
    };
    assert_eq!(event.sequence, 7);
    assert!(matches!(
        event.event,
        OrchestrationV2DomainEvent::Unrecognized(_)
    ));
}

#[test]
fn malformed_known_member_still_fails() {
    let result =
        serde_json::from_value::<OrchestrationV2TurnItem>(json!({ "type": "user_message" }));
    assert!(result.is_err());
}

#[test]
fn unknown_string_literal_round_trips() {
    let status: OrchestrationV2ShellThreadStatus = decode(json!("hibernating"));
    assert_eq!(status.as_str(), "hibernating");
    assert_eq!(
        serde_json::to_value(&status).expect("encode"),
        json!("hibernating")
    );
    assert_eq!(
        decode::<OrchestrationV2ShellThreadStatus>(json!("running")),
        OrchestrationV2ShellThreadStatus::Running
    );
}

#[test]
fn optional_nullable_fields_keep_absent_null_and_value_apart() {
    let base = json!({ "type": "thread.metadata.update", "commandId": "c1", "threadId": "t1" });
    let with = |key: &str, value: Value| {
        let mut object = base.clone();
        object[key] = value;
        object
    };

    let absent: OrchestrationV2CommandThreadMetadataUpdate = decode(base.clone());
    let cleared: OrchestrationV2CommandThreadMetadataUpdate = decode(with("branch", Value::Null));
    let set: OrchestrationV2CommandThreadMetadataUpdate = decode(with("branch", json!("main")));
    assert_eq!(absent.branch, None);
    assert_eq!(cleared.branch, Some(None));
    assert_eq!(set.branch, Some(Some("main".to_owned())));

    let encoded = serde_json::to_value(&absent).expect("encode");
    assert!(encoded.get("branch").is_none());
    assert!(
        encoded.get("title").is_none(),
        "optional keys are omitted, never null"
    );
    assert_eq!(
        serde_json::to_value(&cleared).expect("encode")["branch"],
        Value::Null
    );
}

#[test]
fn ids_trim_edge_whitespace() {
    assert_eq!(
        decode::<ThreadId>(json!("  thread-1  ")),
        ThreadId::new("thread-1")
    );
}

#[test]
fn settings_decoding_defaults_fill_an_empty_object() {
    let settings: ServerSettings = decode(json!({}));
    let encoded = serde_json::to_value(&settings).expect("encode");
    let again: ServerSettings = decode(encoded);
    assert_eq!(again, settings);
}
