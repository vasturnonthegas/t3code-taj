use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::BTreeMap, fs};
use t3_contracts_spike as wire;

fn check<T: DeserializeOwned + Serialize>(rpc: &str, slot: &str, samples: &[Value]) {
    assert!(!samples.is_empty(), "{rpc}.{slot}: no samples");
    for json in samples {
        let typed: T = serde_json::from_value(json.clone())
            .unwrap_or_else(|e| panic!("{rpc}.{slot}: {e}\n{json}"));
        assert_eq!(serde_json::to_value(typed).unwrap(), *json, "{rpc}.{slot}");
    }
}

macro_rules! rpc {
    ($module:ident, $method:literal) => {
        #[test]
        fn $module() {
            use wire::$module::*;
            let mut examples: BTreeMap<String, Vec<Value>> = serde_json::from_str(include_str!(
                concat!(env!("CARGO_MANIFEST_DIR"), "/golden/", $method, ".json")
            ))
            .unwrap();
            check::<payload::Wire>($method, "payload", &examples.remove("payload").unwrap());
            check::<success::Wire>($method, "success", &examples.remove("success").unwrap());
            check::<error::Wire>($method, "error", &examples.remove("error").unwrap());
            assert!(examples.is_empty(), "unexpected fixture slots");
        }
    };
}

// Emit one invocation per schema directory, not a second hand-maintained list of methods.
include!(concat!(env!("OUT_DIR"), "/cases.rs"));

#[test]
fn corpus_covers_ten_methods() {
    let count = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/golden"))
        .unwrap()
        .count();
    assert_eq!(count, 10);
    assert_eq!(wire::METHOD_COUNT, count);
}

#[test]
fn rejects_unknown_result_tag() {
    let malformed = r#"{"_tag":"Deferred","latencyMs":7.25}"#;
    assert!(
        serde_json::from_str::<wire::server_check_otlp_endpoint::success::Wire>(malformed).is_err()
    );
}
