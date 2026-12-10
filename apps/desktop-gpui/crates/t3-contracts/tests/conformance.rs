use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use t3_contracts::{METHODS, types};

fn check<T: DeserializeOwned + Serialize + 'static>(
    key: &str,
    bodies: &mut BTreeMap<String, Vec<Value>>,
    count: &mut usize,
) {
    assert_ne!(TypeId::of::<T>(), TypeId::of::<Value>(), "untyped {key}");
    let cases = bodies
        .remove(key)
        .unwrap_or_else(|| panic!("no goldens for {key}"));
    assert!(cases.len() >= 3, "{key} has only {} goldens", cases.len());
    for (i, body) in cases.into_iter().enumerate() {
        let typed: T = serde_json::from_value(body.clone())
            .unwrap_or_else(|e| panic!("{key}[{i}]: {e}\n{body}"));
        assert_eq!(serde_json::to_value(typed).unwrap(), body, "{key}[{i}]");
        *count += 1;
    }
}

#[test]
fn effect_encoded_bodies_round_trip() {
    let tags: BTreeSet<_> = METHODS.iter().map(|m| m.tag).collect();
    assert_eq!((tags.len(), METHODS.len()), (274, 274));
    assert_eq!(METHODS.iter().filter(|m| m.is_stream).count(), 34);
    let mut bodies: BTreeMap<String, Vec<Value>> =
        serde_json::from_str(include_str!("../golden/bodies.json")).unwrap();
    let patches = &bodies["server.updateSettings.payload"];
    assert!(
        patches
            .iter()
            .any(|p| p["patch"].get("defaultModelSelection").is_none())
    );
    assert!(
        patches
            .iter()
            .any(|p| p["patch"].get("defaultModelSelection") == Some(&Value::Null))
    );
    assert!(
        patches
            .iter()
            .any(|p| p["patch"]["defaultModelSelection"].is_object())
    );
    assert!(
        bodies["BigInt"]
            .iter()
            .all(|v| v.as_str().unwrap().len() >= 16)
    );
    assert!(
        bodies["Bytes"]
            .iter()
            .any(|v| !v.as_str().unwrap().is_empty())
    );
    assert!(
        bodies["KeybindingWhenNode"]
            .iter()
            .any(|v| v.get("node").is_some() || v.get("left").is_some())
    );
    for body in &bodies["OrchestrationV2UnknownThreadStreamEvent"] {
        let item: t3_contracts::orchestration_subscribe_thread::Success =
            serde_json::from_value(body.clone()).unwrap();
        assert_eq!(&serde_json::to_value(item).unwrap(), body);
    }
    for key in [
        "orchestration.subscribeThread.success",
        "peerLinks.subscribeThread.success",
    ] {
        for delta in bodies[key].iter().filter(|b| b["kind"] == "text-delta") {
            let mut malformed = delta.clone();
            malformed["target"] = json!("unknown-target");
            assert!(
                serde_json::from_value::<t3_contracts::orchestration_subscribe_thread::Success>(
                    malformed
                )
                .is_err()
            );
        }
    }
    let mut envelope = bodies["SparseServerSettingsEnvelope"][0].clone();
    envelope["_tag"] = json!("unknown-settings-format");
    assert!(
        serde_json::from_value::<t3_contracts::server_update_settings::Success>(envelope).is_err()
    );
    assert!(serde_json::from_value::<t3_contracts::server_probe::Payload>(Value::Null).is_err());
    let mut count = 0;
    include!(concat!(env!("OUT_DIR"), "/cases.rs"));
    assert!(bodies.is_empty(), "orphan goldens: {:?}", bodies.keys());
    println!(
        "274 methods (240 unary, 34 stream); 822 slots; {count} bodies including codec probes"
    );
}

fn family<T: DeserializeOwned>(name: &str, valid: &str, malformed: &str) {
    serde_json::from_str::<T>(valid).unwrap_or_else(|e| panic!("{name} control: {e}\n{valid}"));
    assert!(
        serde_json::from_str::<T>(malformed).is_err(),
        "{name} accepted {malformed}"
    );
}

#[test]
fn closed_tagged_families_reject_unknown_discriminants() {
    let count = include!(concat!(env!("OUT_DIR"), "/families.rs"));
    assert!(count > 0);
    for event in [
        json!({"type":"provider-session.detached", "payload":{}}),
        json!({"type":"turn-item.updated", "payload":{"type":"system_notice"}}),
    ] {
        let body = json!({"kind":"event", "sequence":2, "event":event});
        assert!(
            serde_json::from_value::<t3_contracts::orchestration_subscribe_thread::Success>(body)
                .is_err(),
            "malformed known event accepted as a future event"
        );
    }
    println!("{count} tagged union families: valid controls accepted, malformed fixtures rejected");
}

#[test]
fn terminal_env_values_are_strings() {
    let body = json!({"threadId":"t","terminalId":"term","env":{"KEY":"value"}});
    let typed: t3_contracts::terminal_attach::Payload =
        serde_json::from_value(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), body);
    let mut bad = body;
    bad["env"]["KEY"] = json!(1);
    assert!(serde_json::from_value::<t3_contracts::terminal_attach::Payload>(bad).is_err());
}
