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
        serde_json::from_value::<types::SparseServerSettingsEnvelope>(envelope.clone()).is_err()
    );
    // The Effect wrapper only unwraps its exact tag; otherwise ServerSettings
    // decodes the object normally. Neither _tag nor settings is a settings key.
    let settings: t3_contracts::server_update_settings::Success =
        serde_json::from_value(envelope).unwrap();
    assert_eq!(serde_json::to_value(settings).unwrap(), json!({}));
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

fn add_future_fields(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.values_mut().for_each(add_future_fields);
            assert!(fields.insert("__future_field".into(), json!(42)).is_none());
        }
        Value::Array(items) => items.iter_mut().for_each(add_future_fields),
        _ => {}
    }
}

fn ignores_future_fields<T: DeserializeOwned + Serialize>(golden: &Value) {
    let mut newer = golden.clone();
    add_future_fields(&mut newer);
    assert_ne!(&newer, golden);
    let typed: T = serde_json::from_value(newer)
        .unwrap_or_else(|e| panic!("{}: {e}", std::any::type_name::<T>()));
    assert_eq!(&serde_json::to_value(typed).unwrap(), golden);
}

#[test]
fn newer_server_fields_are_ignored_at_every_struct_level() {
    let bodies: BTreeMap<String, Vec<Value>> =
        serde_json::from_str(include_str!("../golden/bodies.json")).unwrap();
    for body in &bodies["server.probe.success"] {
        ignores_future_fields::<t3_contracts::server_probe::Success>(body);
    }
    for body in &bodies["assets.createUrl.success"] {
        ignores_future_fields::<t3_contracts::assets_create_url::Success>(body);
    }
    for kind in ["project.updated", "thread.patched"] {
        let mut samples = bodies["orchestration.subscribeShell.success"]
            .iter()
            .filter(|body| body["kind"] == kind)
            .peekable();
        assert!(samples.peek().is_some(), "missing {kind} stream goldens");
        for body in samples {
            ignores_future_fields::<t3_contracts::orchestration_subscribe_shell::Success>(body);
        }
    }
}

#[test]
fn forward_compatible_union_distinguishes_new_fields_from_new_tags() {
    let known = json!({"kind":"emoji", "emoji":"x"});
    ignores_future_fields::<types::ReceivedProjectIcon>(&known);
    let unknown: types::ReceivedProjectIcon =
        serde_json::from_value(json!({"kind":"future", "newField":42})).unwrap();
    assert_eq!(
        serde_json::to_value(unknown).unwrap(),
        json!({"kind":"future"})
    );
    assert!(
        serde_json::from_value::<types::ReceivedProjectIcon>(json!({"kind":"emoji", "emoji":42}))
            .is_err()
    );
}

fn decodes<T: DeserializeOwned + Serialize>(accepted: &[Value], rejected: &[Value]) {
    let name = std::any::type_name::<T>();
    for body in accepted {
        let typed: T =
            serde_json::from_value(body.clone()).unwrap_or_else(|e| panic!("{name}: {e}\n{body}"));
        assert_eq!(&serde_json::to_value(typed).unwrap(), body, "{name}");
    }
    for body in rejected {
        assert!(
            serde_json::from_value::<T>(body.clone()).is_err(),
            "{name} accepted {body}"
        );
    }
}

#[test]
fn malformed_known_notification_source_cannot_decode_as_unknown_kind() {
    decodes::<types::OrchestrationV2NotificationSource>(
        &[
            json!({"kind":"delegated_task", "taskIds":["n"], "childThreadId":"t"}),
            json!({"kind":"background_task", "work":"subagent"}),
            json!({"kind":"background_task"}),
            json!({"kind":"background_command"}),
            json!({"kind":"subagent", "childThreadId":"t"}),
            json!({"kind":"command"}),
            json!({"kind":"monitor"}),
            json!({"kind":"system"}),
            json!({"kind":"future_kind"}),
            json!({}),
        ],
        &[
            json!({"kind":"delegated_task", "taskIds":42}),
            json!({"kind":"delegated_task"}),
            json!({"kind":"subagent", "childThreadId":42}),
            json!({"kind":"monitor", "pullRequest":42}),
            json!({"kind":"monitor", "otherPullRequests":[42]}),
        ],
    );
}

#[test]
fn malformed_known_pending_task_cannot_decode_as_unknown_kind() {
    let mut rejected = vec![json!({"kind":"future_kind", "taskId":42})];
    for kind in ["subagent", "command", "monitor", "background_task"] {
        rejected.push(json!({"kind":kind}));
        rejected.push(json!({"kind":kind, "taskId":42}));
        rejected.push(json!({"kind":kind, "taskId":"t", "runId":42}));
    }
    rejected.push(json!({"kind":"subagent", "taskId":"t", "childThreadId":42}));
    decodes::<types::OrchestrationV2PendingBackgroundTask>(
        &[
            json!({"kind":"subagent", "taskId":"t", "childThreadId":"c"}),
            json!({"kind":"command", "taskId":"t", "command":"ls"}),
            json!({"kind":"monitor", "taskId":"t", "awaited":true}),
            json!({"kind":"background_task", "taskId":"t"}),
            json!({"kind":"future_kind", "taskId":"t", "runId":"r"}),
            json!({"taskId":"t"}),
        ],
        &rejected,
    );
}

#[test]
fn malformed_sparse_settings_cannot_decode_as_legacy_settings() {
    type Success = t3_contracts::server_update_settings::Success;
    // Effect unwraps only `_tag` plus an object `settings`; anything else is
    // legacy full settings whose unknown keys are ignored.
    let legacy = |body: Value| {
        let typed: Success = serde_json::from_value(body).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), json!({}));
    };
    legacy(json!({"_tag":"SparseServerSettings", "settings":42}));
    legacy(json!({"_tag":"SparseServerSettings", "settings":[]}));
    legacy(json!({"_tag":"SparseServerSettings"}));
    legacy(json!({"settings":{"favorites":123}}));
    decodes::<Success>(
        &[json!({"_tag":"SparseServerSettings", "settings":{}})],
        &[
            json!({"_tag":"SparseServerSettings", "settings":{"favorites":123}}),
            json!({"_tag":"SparseServerSettings", "settings":{"enablePreviewTunnel":"yes"}}),
        ],
    );
}

#[test]
fn malformed_known_attachment_cannot_decode_as_unknown() {
    type Body = t3_contracts::assets_persist_chat_attachments::Success;
    let mut body = json!({"attachments":[{
        "type":"file", "id":"id", "name":"file", "mimeType":"text/plain", "sizeBytes":1,
        "source":{"_tag":"pasted-text"}
    }]});
    ignores_future_fields::<Body>(&body);
    body["attachments"][0]["source"] = json!(42);
    assert!(serde_json::from_value::<Body>(body.clone()).is_err());
    body["attachments"][0]["type"] = json!("future");
    let decoded: Body = serde_json::from_value(body.clone()).unwrap();
    body["attachments"][0]
        .as_object_mut()
        .unwrap()
        .remove("source");
    assert_eq!(serde_json::to_value(decoded).unwrap(), body);
}

#[derive(PartialEq)]
enum Admits {
    No,
    Declared,
    Open,
}

struct UnionAudit<'a> {
    defs: &'a Value,
    unions: usize,
    claims: BTreeSet<String>,
}

impl<'a> UnionAudit<'a> {
    fn deref(&self, mut v: &'a Value) -> &'a Value {
        while let Some(r) = v["$ref"].as_str() {
            v = &self.defs[r.strip_prefix("#/definitions/").unwrap()];
        }
        v
    }

    fn members(&self, v: &'a Value, out: &mut Vec<&'a Value>) {
        let v = self.deref(v);
        match v["anyOf"].as_array() {
            Some(alternatives) => alternatives.iter().for_each(|a| self.members(a, out)),
            None => out.push(v),
        }
    }

    fn admits(&self, property: &'a Value, literal: &str) -> Admits {
        let mut alternatives = Vec::new();
        self.members(property, &mut alternatives);
        let mut result = Admits::No;
        for alt in alternatives {
            let excluded = std::iter::once(alt)
                .chain(alt["allOf"].as_array().into_iter().flatten())
                .filter_map(|s| s["not"]["enum"].as_array())
                .flatten()
                .any(|e| e == literal);
            if let Some(values) = alt["enum"].as_array() {
                if values.iter().any(|e| e == literal) {
                    return Admits::Declared;
                }
            } else if !excluded && matches!(alt["type"].as_str(), None | Some("string")) {
                result = Admits::Open;
            }
        }
        result
    }

    fn walk(&mut self, v: &'a Value, path: &str) {
        match v {
            Value::Object(fields) => {
                if v["anyOf"].is_array() {
                    self.check(v, path);
                }
                for (key, child) in fields {
                    self.walk(child, &format!("{path}/{key}"));
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    self.walk(child, &format!("{path}/{i}"));
                }
            }
            _ => {}
        }
    }

    // A later member claims an earlier one's payload when every required
    // string-literal key of the earlier member can keep one of its values and
    // at least one of those values reaches an open string in the later member.
    fn check(&mut self, union: &'a Value, path: &str) {
        self.unions += 1;
        let mut members = Vec::new();
        self.members(union, &mut members);
        for (i, earlier) in members.iter().enumerate() {
            let discriminants: Vec<_> = earlier["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|key| {
                    let key = key.as_str().unwrap();
                    let values = self.deref(&earlier["properties"][key])["enum"].as_array()?;
                    let values: Option<Vec<_>> = values.iter().map(Value::as_str).collect();
                    Some((key, values?))
                })
                .collect();
            for (j, later) in members.iter().enumerate().skip(i + 1) {
                let Some(properties) = later["properties"].as_object() else {
                    continue;
                };
                let mut open = Vec::new();
                let reachable = discriminants.iter().all(|(key, values)| {
                    let Some(property) = properties.get(*key) else {
                        return true;
                    };
                    let mut any = false;
                    for value in values {
                        match self.admits(property, value) {
                            Admits::No => {}
                            Admits::Declared => any = true,
                            Admits::Open => {
                                any = true;
                                open.push(format!("{key}={value}"));
                            }
                        }
                    }
                    any
                });
                if reachable {
                    for claim in open {
                        self.claims.insert(format!("{path} [{i}] {claim} -> [{j}]"));
                    }
                }
            }
        }
    }
}

#[test]
fn later_union_members_cannot_claim_earlier_discriminants() {
    let doc: Value = serde_json::from_str(include_str!("../schema/wire.json")).unwrap();
    let mut audit = UnionAudit {
        defs: &doc["definitions"],
        unions: 0,
        claims: BTreeSet::new(),
    };
    audit.walk(&doc, "#");
    // Reviewed: Effect's file mimeType is also an unchecked string, so it
    // accepts an image MIME type with `type: "file"` the same way.
    let reviewed: BTreeSet<_> = ["image/gif", "image/jpeg", "image/png", "image/webp"]
        .map(|mime| {
            format!("#/definitions/AttachmentCreateUploadUrlInput [0] mimeType={mime} -> [1]")
        })
        .into();
    assert_eq!(audit.claims, reviewed);
    println!(
        "{} unions: no later open discriminant claims an earlier member",
        audit.unions
    );
}
