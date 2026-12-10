use heck::ToSnakeCase;
use serde_json::{Value, json};
use std::{env, fmt::Write, fs, path::PathBuf};
use typify::{TypeSpace, TypeSpaceSettings};

fn types_for(mut schema: Value) -> TypeSpace {
    // Typify cannot lower `not: {type: null}`, the schema Effect emits for Struct({}).
    if schema["not"] == json!({"type": "null"}) {
        schema.as_object_mut().unwrap().remove("not");
        schema["anyOf"] = json!([
            {"type":"object"}, {"type":"array"}, {"type":"boolean"}, {"type":"number"}, {"type":"string"}
        ]);
    }
    // A nullable anonymous root struct needs its own name, separate from the Option wrapper.
    if let Some(variants) = schema["anyOf"].as_array_mut()
        && variants
            .iter()
            .any(|variant| variant == &json!({"type": "null"}))
    {
        for variant in variants {
            if variant["type"] == "object" {
                variant["title"] = json!("Present");
            }
        }
    }
    let mut settings = TypeSpaceSettings::default();
    settings.with_conversion(
        serde_json::from_value(json!({"type":"number"})).unwrap(),
        "::serde_json::Number",
        std::iter::empty(),
    );
    let mut space = TypeSpace::new(&settings);
    space
        .add_root_schema(serde_json::from_value(schema).unwrap())
        .unwrap()
        .expect("root title");
    space
}

fn main() {
    println!("cargo:rerun-if-changed=schema");
    let mut methods: Vec<_> = fs::read_dir("schema")
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    methods.sort();
    let mut wire = format!("pub const METHOD_COUNT: usize = {};\n", methods.len());
    let mut cases = String::new();
    for dir in methods {
        let method = dir.file_name().unwrap().to_str().unwrap();
        let module = method.to_snake_case();
        writeln!(cases, "rpc!({module}, {method:?});").unwrap();
        writeln!(wire, "pub mod {module} {{").unwrap();
        for slot in ["payload", "success", "error"] {
            let path = dir.join(format!("{slot}.json"));
            eprintln!("Generating {}", path.display());
            let space = types_for(serde_json::from_slice(&fs::read(&path).unwrap()).unwrap());
            writeln!(wire, "pub mod {slot} {{ {} }}", space.to_stream().unwrap()).unwrap();
        }
        wire.push_str("}\n");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("wire.rs"), wire).unwrap();
    fs::write(out.join("cases.rs"), cases).unwrap();
}
