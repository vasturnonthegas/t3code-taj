//! Frames recorded from a scratch server running the `Replay (dev)` provider (port 14105), with
//! machine and user identity scrubbed. Each must decode into its generated type and re-encode to
//! the same JSON, so a field the generator drops or reshapes fails here.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use t3_protocol::methods::{
    EnvironmentDescriptor, OrchestrationDispatchCommand, OrchestrationSubscribeCommandOutput,
    OrchestrationSubscribeShell, OrchestrationSubscribeThread, SubscribeServerConfig,
    WebSocketTicket,
};
use t3_protocol::{HttpRoute, OrchestrationV2Command, Rpc};

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn round_trip<T: DeserializeOwned + Serialize>(label: &str, value: &Value) -> T {
    let decoded: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("{label}: decode failed: {error}"));
    let encoded = normalize(serde_json::to_value(&decoded).expect("encode"));
    let value = &normalize(value.clone());
    if &encoded != value {
        panic!(
            "{label}: re-encoded JSON differs\n{}",
            first_difference(value, &encoded, "$")
        );
    }
    decoded
}

/// JS writes `67.0` as `67`; compare numbers by value.
fn normalize(value: Value) -> Value {
    match value {
        Value::Number(number) => number
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Number(number), Value::Number),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, normalize(v))).collect())
        }
        other => other,
    }
}

fn first_difference(expected: &Value, actual: &Value, path: &str) -> String {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys()) {
                let (x, y) = (a.get(key), b.get(key));
                if x != y {
                    return match (x, y) {
                        (Some(x), Some(y)) => first_difference(x, y, &format!("{path}.{key}")),
                        _ => format!("{path}.{key}: expected {x:?}, got {y:?}"),
                    };
                }
            }
            String::new()
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find(|(_, (x, y))| x != y)
            .map(|(index, (x, y))| first_difference(x, y, &format!("{path}[{index}]")))
            .unwrap_or_default(),
        _ => format!("{path}: expected {expected}, got {actual}"),
    }
}

fn stream<M: Rpc>(name: &str) -> Vec<M::Success>
where
    M::Success: DeserializeOwned + Serialize,
{
    let Value::Array(items) = fixture(name) else {
        panic!("{name}: not an array")
    };
    assert!(!items.is_empty(), "{name}: empty stream");
    items
        .iter()
        .enumerate()
        .map(|(index, item)| round_trip::<M::Success>(&format!("{name}[{index}]"), item))
        .collect()
}

fn unary_success<M: Rpc>(name: &str) -> M::Success
where
    M::Success: DeserializeOwned + Serialize,
{
    let exit = fixture(name);
    assert_eq!(exit["_tag"], "Success", "{name}: {exit}");
    round_trip::<M::Success>(name, &exit["value"])
}

#[test]
fn server_config_stream_round_trips() {
    use t3_protocol::ServerConfigStreamEvent;
    let items = stream::<SubscribeServerConfig>("stream_server_config");
    assert!(matches!(items[0], ServerConfigStreamEvent::Snapshot(_)));
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, ServerConfigStreamEvent::Unrecognized(_)))
    );
}

#[test]
fn shell_stream_round_trips() {
    use t3_protocol::OrchestrationV2ShellStreamItemBase as Item;
    let items = stream::<OrchestrationSubscribeShell>("stream_shell");
    assert!(items.iter().any(|item| matches!(item, Item::Snapshot(_))));
    assert!(
        items
            .iter()
            .any(|item| matches!(item, Item::ThreadUpdated(_)))
    );
    assert!(
        items
            .iter()
            .any(|item| matches!(item, Item::Synchronized(_)))
    );
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Item::Unrecognized(_)))
    );
}

#[test]
fn thread_streams_round_trip() {
    use t3_protocol::{OrchestrationV2DomainEvent, OrchestrationV2ThreadStreamItem as Item};
    for name in [
        "stream_thread_showcase",
        "stream_thread_approval",
        "stream_thread_interrupt",
        "stream_thread_command_output",
    ] {
        let items = stream::<OrchestrationSubscribeThread>(name);
        assert!(matches!(items[0], Item::Snapshot(_)), "{name}");
        for item in &items {
            match item {
                Item::Unrecognized(value) => panic!("{name}: unrecognized item {value}"),
                Item::Event(event) => assert!(
                    !matches!(event.event, OrchestrationV2DomainEvent::Unrecognized(_)),
                    "{name}: unrecognized event"
                ),
                _ => {}
            }
        }
    }
}

#[test]
fn command_output_stream_round_trips() {
    let frames = stream::<OrchestrationSubscribeCommandOutput>("stream_command_output");
    assert!(frames.last().is_some_and(|frame| !frame.running));
}

#[test]
fn commands_round_trip_and_dispatch() {
    for (command, exit, variant) in [
        (
            "command_thread_create_showcase",
            "exit_dispatch_thread_create_showcase",
            "thread.create",
        ),
        (
            "command_message_dispatch_showcase",
            "exit_dispatch_message_showcase",
            "message.dispatch",
        ),
        (
            "command_runtime_request_respond",
            "exit_dispatch_runtime_request_respond",
            "runtime-request.respond",
        ),
        (
            "command_run_interrupt",
            "exit_dispatch_run_interrupt",
            "run.interrupt",
        ),
    ] {
        let decoded: <OrchestrationDispatchCommand as Rpc>::Payload =
            round_trip(command, &fixture(command));
        assert!(
            !matches!(decoded, OrchestrationV2Command::Unrecognized(_)),
            "{variant}"
        );
        assert_eq!(
            serde_json::to_value(&decoded).expect("encode")["type"],
            variant
        );
        unary_success::<OrchestrationDispatchCommand>(exit);
    }
}

#[test]
fn http_routes_round_trip() {
    round_trip::<<EnvironmentDescriptor as HttpRoute>::Success>(
        "http_environment_descriptor",
        &fixture("http_environment_descriptor"),
    );
    round_trip::<<WebSocketTicket as HttpRoute>::Success>(
        "http_websocket_ticket",
        &fixture("http_websocket_ticket"),
    );
}
