//! Emits one marker type per registered RPC from the same method table that t3-contracts
//! generates its slot aliases from, so a marker can never name a slot that does not exist.

use heck::{ToSnakeCase, ToUpperCamelCase};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let table = manifest.join("../t3-contracts/schema/methods.json");
    println!("cargo:rerun-if-changed={}", table.display());
    let methods: BTreeMap<String, bool> =
        serde_json::from_str(&std::fs::read_to_string(&table).unwrap()).unwrap();
    let mut out = String::new();
    let mut names = BTreeSet::new();
    for (tag, stream) in &methods {
        let module = tag.to_snake_case();
        let name = tag.to_upper_camel_case();
        assert!(names.insert(name.clone()), "duplicate marker {name}");
        let kind = if *stream {
            "StreamMethod"
        } else {
            "UnaryMethod"
        };
        writeln!(
            out,
            "#[doc = \"`{tag}`\"] #[derive(Debug, Clone, Copy)] pub struct {name};\n\
             impl crate::RpcMethod for {name} {{ const TAG: &'static str = {tag:?}; \
             type Payload = t3_contracts::{module}::Payload; \
             type Success = t3_contracts::{module}::Success; \
             type Error = t3_contracts::{module}::Error; }}\n\
             impl crate::{kind} for {name} {{}}"
        )
        .unwrap();
    }
    writeln!(
        out,
        "#[cfg(test)] pub(crate) const MARKERS: &[(&str, bool)] = &[{}];",
        methods
            .iter()
            .map(|(t, s)| format!("({t:?}, {s})"))
            .collect::<Vec<_>>()
            .join(", ")
    )
    .unwrap();
    let dest = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("methods.rs");
    std::fs::write(dest, out).unwrap();
}
