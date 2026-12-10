use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use t3_contracts::{METHODS, types};

fn check<T: DeserializeOwned + Serialize>(
    key: &str,
    bodies: &mut BTreeMap<String, Vec<Value>>,
    count: &mut usize,
) {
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
