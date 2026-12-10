use heck::{ToSnakeCase, ToUpperCamelCase};
use quote::ToTokens;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::{env, fmt::Write, fs, path::PathBuf};
use syn::{Attribute, Fields, Item, parse_quote};
use typify::{TypeSpace, TypeSpaceSettings};

fn object(value: &Value) -> &Map<String, Value> {
    value.as_object().expect("schema object")
}

fn reference(value: &Value) -> Option<&str> {
    value["$ref"]
        .as_str()
        .map(|r| r.strip_prefix("#/definitions/").unwrap())
}

// Normalize validation-only constraints away for the Rust representation, not
// for the checked-in JSON Schema. This lets identical nested types share code.
fn shape(mut s: Value) -> Value {
    let obj = s.as_object_mut().expect("schema");
    for key in [
        "description",
        "minimum",
        "maximum",
        "exclusiveMaximum",
        "exclusiveMinimum",
        "maxLength",
        "minLength",
        "pattern",
        "format",
        "contentEncoding",
        "maxProperties",
        "maxItems",
        "minItems",
        "propertyNames",
    ] {
        obj.remove(key);
    }
    if s.get("allOf").is_some() {
        let all = s.as_object_mut().unwrap().remove("allOf").unwrap();
        assert_eq!(all.as_array().unwrap().len(), 1);
        if s["type"] == "string" && all[0]["not"]["enum"].is_array() {
            s["not"] = all[0]["not"].clone();
        } else {
            assert!(
                all[0]["additionalProperties"].is_object()
                    || all[0]["additionalProperties"].is_boolean(),
                "unsupported intersection: {all}"
            );
            s["additionalProperties"] = all[0]["additionalProperties"].clone();
        }
    }
    if let Some(patterns) = s.as_object_mut().unwrap().remove("patternProperties") {
        let mut values = object(&patterns).values();
        let value = values.next().expect("non-empty patternProperties");
        assert!(
            values.all(|v| v == value) && s["additionalProperties"] == false,
            "heterogeneous pattern map: {patterns}"
        );
        s["additionalProperties"] = value.clone();
    }
    if let Some(props) = s.get_mut("properties").and_then(Value::as_object_mut) {
        for v in props.values_mut() {
            *v = shape(v.take());
        }
    }
    if s["items"].is_array() {
        let rest = s
            .as_object_mut()
            .unwrap()
            .remove("additionalItems")
            .unwrap();
        assert!(
            s["items"].as_array().unwrap().iter().all(|i| *i == rest),
            "heterogeneous tuple"
        );
        s["items"] = rest;
    }
    for key in ["items", "additionalProperties"] {
        if s[key].is_object() {
            s[key] = shape(s[key].take());
        }
    }
    for key in ["then", "else"] {
        if s.get(key).is_some() {
            s[key] = shape(s[key].take());
        }
    }
    if let Some(variants) = s.get_mut("anyOf").and_then(Value::as_array_mut) {
        let mut unique = Vec::new();
        for v in variants.drain(..).map(shape) {
            if !unique.contains(&v) {
                unique.push(v);
            }
        }
        if unique.len() == 1 {
            return unique.pop().unwrap();
        }
        *variants = unique;
    }
    assert!(
        object(&s).keys().all(|k| matches!(
            k.as_str(),
            "$ref"
                | "not"
                | "type"
                | "enum"
                | "properties"
                | "required"
                | "additionalProperties"
                | "anyOf"
                | "items"
                | "if"
                | "then"
                | "else"
        )),
        "unsupported schema keywords: {s}"
    );
    s
}

struct Generator {
    defs: BTreeMap<String, Value>,
    preferred: HashMap<Value, String>,
    types: HashMap<Value, String>,
    building: BTreeSet<String>,
    names: BTreeSet<String>,
    rust: String,
    negatives: String,
    families: usize,
}

// Compile each distinct named product/sum separately. Child references are
// already compiled; typed holes keep typify from re-emitting or merging them.
#[derive(Default)]
struct Local {
    fields: BTreeMap<String, (String, bool)>,
    settings: TypeSpaceSettings,
}

impl Local {
    fn field(&mut self, ty: String, optional: bool) -> Value {
        let id = format!("WireField{}", self.fields.len());
        let s = json!({"type":"string","format":id});
        self.settings.with_conversion(
            serde_json::from_value(s.clone()).unwrap(),
            &id,
            std::iter::empty(),
        );
        self.fields.insert(id, (ty, optional));
        s
    }

    fn finish(&self, name: &str, mut schema: Value, untagged: bool) -> String {
        let mut literals = BTreeMap::new();
        let mut used = BTreeSet::new();
        if let Some(values) = schema.get_mut("enum").and_then(Value::as_array_mut) {
            for (i, value) in values.iter_mut().enumerate() {
                let literal = value.as_str().unwrap().to_owned();
                let mut ident = literal.to_upper_camel_case();
                if !ident.starts_with(|c: char| c.is_ascii_alphabetic())
                    || ident == "Self"
                    || !used.insert(ident.clone())
                {
                    ident = format!("Literal{i}");
                }
                let marker = format!("WireLiteral{i}");
                literals.insert(marker.clone(), (ident, literal));
                *value = json!(marker);
            }
        }
        schema["title"] = json!(name);
        let mut space = TypeSpace::new(&self.settings);
        space
            .add_root_schema(
                serde_json::from_value(schema.clone())
                    .unwrap_or_else(|e| panic!("{name}: {e}: {schema}")),
            )
            .unwrap_or_else(|e| panic!("typify {name}: {e}"));
        let file: syn::File = syn::parse2(space.to_stream().unwrap()).unwrap();
        let attrs = |a: &mut Vec<Attribute>| {
            a.retain(|attr| attr.path().is_ident("serde"));
            a.insert(
                0,
                parse_quote!(#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]),
            );
        };
        for mut item in file.items {
            match &mut item {
                Item::Struct(s) if s.ident == name => {
                    attrs(&mut s.attrs);
                    self.resolve(&mut s.fields);
                }
                Item::Enum(e) if e.ident == name => {
                    attrs(&mut e.attrs);
                    if untagged {
                        e.attrs.push(parse_quote!(#[serde(untagged)]));
                    }
                    for v in &mut e.variants {
                        if !literals.is_empty() {
                            let (ident, literal) = &literals[&v.ident.to_string()];
                            v.ident = syn::parse_str(ident).unwrap();
                            v.attrs = vec![parse_quote!(#[serde(rename=#literal)])];
                        }
                        self.resolve(&mut v.fields);
                    }
                }
                _ => continue,
            }
            return item.into_token_stream().to_string();
        }
        panic!("typify did not emit {name}")
    }

    fn resolve(&self, fields: &mut Fields) {
        for field in fields {
            let key = field.ty.to_token_stream().to_string();
            if field
                .attrs
                .iter()
                .any(|a| a.to_token_stream().to_string().contains("flatten"))
            {
                let start = key.find("WireField").unwrap();
                let id = key[start..]
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .unwrap();
                let ty: syn::Type = syn::parse_str(&self.fields[id].0).unwrap();
                field.ty = parse_quote!(std::collections::BTreeMap<String, #ty>);
                continue;
            }
            let (ty, optional) = self
                .fields
                .get(&key)
                .unwrap_or_else(|| panic!("unknown field type {key}"));
            let ty: syn::Type = syn::parse_str(ty).unwrap();
            if *optional {
                field.ty = parse_quote!(Option<#ty>);
                field.attrs.push(parse_quote!(#[serde(default, deserialize_with="crate::present", skip_serializing_if="Option::is_none")]));
            } else {
                field.ty = ty;
                // Required nullable members must not deserialize missing as null.
                if field.ident.is_some() && key_requires_presence(&field.ty) {
                    field.attrs.push(
                        parse_quote!(#[serde(deserialize_with="serde::Deserialize::deserialize")]),
                    );
                }
            }
        }
    }
}

fn key_requires_presence(ty: &syn::Type) -> bool {
    matches!(ty, syn::Type::Path(t) if t.path.segments.first().is_some_and(|s| s.ident == "Option"))
}

impl Generator {
    fn deref<'a>(&'a self, mut v: &'a Value) -> &'a Value {
        while let Some(r) = reference(v) {
            v = &self.defs[r];
        }
        v
    }

    fn type_for(&mut self, s: &Value, hint: &str) -> String {
        if let Some(r) = reference(s) {
            return self.type_for(&self.defs[r].clone(), r);
        }
        if let Some(ty) = self.types.get(s) {
            return if self.building.contains(ty) {
                format!("Box<{ty}>")
            } else {
                ty.clone()
            };
        }
        if s == &json!({"not":{"type":"null"}}) {
            return self.type_for(&json!({"anyOf":[{"type":"object"},{"type":"array"},{"type":"boolean"},{"type":"number"},{"type":"string"}]}), "NonNullJson");
        }
        if s.is_object() && object(s).is_empty() {
            return "serde_json::Value".into();
        }
        if let Some(variants) = s["anyOf"].as_array() {
            // Effect can place a reference to another union in an alternative
            // (notably method-specific + shared error families).
            if variants.iter().any(|v| self.deref(v)["anyOf"].is_array())
                && self.group_key(variants).is_none()
            {
                let mut flat = Vec::new();
                for v in variants {
                    let alternatives = self.deref(v)["anyOf"].as_array();
                    for child in alternatives.map_or(std::slice::from_ref(v), Vec::as_slice) {
                        if !flat.contains(child) {
                            flat.push(child.clone());
                        }
                    }
                }
                return self.type_for(&json!({"anyOf":flat}), hint);
            }
            let others: Vec<_> = variants
                .iter()
                .filter(|v| v["type"] != "null")
                .cloned()
                .collect();
            if !others.is_empty() && others.len() < variants.len() {
                let inner = if others.len() == 1 {
                    others[0].clone()
                } else {
                    json!({"anyOf":others})
                };
                return format!("Option<{}>", self.type_for(&inner, hint));
            }
        }
        match s["type"].as_str() {
            Some("string") if s.get("enum").is_none() && s.get("not").is_none() => {
                return "String".into();
            }
            Some("integer") => return "i64".into(),
            Some("number") => return "serde_json::Number".into(),
            Some("boolean") => return "bool".into(),
            Some("null") => return "()".into(),
            Some("array") => {
                return format!(
                    "Vec<{}>",
                    self.type_for(s.get("items").unwrap_or(&json!({})), &format!("{hint}Item"))
                );
            }
            Some("object") if s.get("properties").is_none() => {
                let v = s
                    .get("additionalProperties")
                    .filter(|v| v.is_object())
                    .cloned()
                    .unwrap_or(json!({}));
                return format!(
                    "std::collections::BTreeMap<String, {}>",
                    self.type_for(&v, &format!("{hint}Value"))
                );
            }
            _ => {}
        }
        let base = self
            .preferred
            .get(s)
            .map_or(hint, String::as_str)
            .to_upper_camel_case();
        let mut name = base.clone();
        let mut index = 1;
        while !self.names.insert(name.clone()) {
            index += 1;
            name = format!("{base}{index}");
        }
        self.types.insert(s.clone(), name.clone());
        if let Some(excluded) = s["not"]["enum"].as_array() {
            let ident: syn::Ident = syn::parse_str(&name).unwrap();
            let tags = excluded
                .iter()
                .map(|v| v.as_str().expect("excluded string tag"));
            let item = quote::quote! {
                #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
                #[serde(try_from = "String")]
                pub struct #ident(String);
                impl TryFrom<String> for #ident {
                    type Error = &'static str;
                    fn try_from(tag: String) -> Result<Self, Self::Error> {
                        match tag.as_str() {
                            #(#tags)|* => Err("known tag does not match its wire schema"),
                            _ => Ok(Self(tag)),
                        }
                    }
                }
                impl AsRef<str> for #ident { fn as_ref(&self) -> &str { &self.0 } }
            };
            writeln!(self.rust, "{item}").unwrap();
            return name;
        }
        if let Some(condition) = s.get("if") {
            self.dispatch(&name, condition, &s["then"], &s["else"]);
            return name;
        }
        self.building.insert(name.clone());
        let mut local = Local::default();
        let mut untagged = false;
        let schema = if let Some(variants) = s["anyOf"].as_array() {
            let known: Vec<_> = variants
                .iter()
                .filter(|v| self.deref(v) != &json!({}))
                .cloned()
                .collect();
            let grouped;
            let variants = if known.len() < variants.len() && self.tag_key(&known).is_some() {
                grouped = vec![json!({"anyOf":known}), json!({})];
                &grouped
            } else {
                variants
            };
            let tag_key = self.tag_key(variants);
            let tag = tag_key.as_ref().filter(|key| {
                let mut seen = BTreeSet::new();
                variants.iter().all(|v| {
                    let v = self.deref(v);
                    let values = &self.deref(&v["properties"][key])["enum"];
                    v["required"]
                        .as_array()
                        .is_some_and(|a| a.contains(&json!(key)))
                        && values.as_array().unwrap().len() == 1
                        && seen.insert(values[0].as_str().unwrap().to_owned())
                })
            });
            let mut branches = Vec::new();
            let group_key = self.group_key(variants);
            let mut labels = BTreeSet::new();
            for (i, variant) in variants.iter().enumerate() {
                if let Some(key) = tag {
                    let branch = self.deref(variant).clone();
                    let label = self.deref(&branch["properties"][key])["enum"][0]
                        .as_str()
                        .unwrap();
                    branches.push(self.product(
                        &branch,
                        &format!("{name}{}", label.to_upper_camel_case()),
                        Some(key),
                        &mut local,
                    ));
                } else {
                    let label = if name == "NonNullJson" {
                        variant["type"].as_str().unwrap().to_upper_camel_case()
                    } else if object(variant).is_empty() {
                        "Unknown".to_owned()
                    } else if let Some(key) = &group_key {
                        let label = self.fixed_tag(variant, key).unwrap().to_upper_camel_case();
                        if labels.insert(label.clone()) {
                            label
                        } else {
                            reference(variant).map_or_else(|| format!("Case{i}"), str::to_owned)
                        }
                    } else {
                        format!("Case{i}")
                    };
                    let ty = self.type_for(variant, &format!("{name}{label}"));
                    let field = local.field(ty, false);
                    branches.push(json!({"type":"object","properties":{&label:field},"required":[label],"additionalProperties":false}));
                }
            }
            untagged = tag.is_none();
            if let Some(key) = tag_key.or(group_key) {
                let positive = self.example(&variants[0], 0);
                let mut negative = positive.clone();
                negative[key] = json!("__invalid_wire_tag__");
                writeln!(
                    self.negatives,
                    "family::<types::{name}>({name:?}, {:?}, {:?});",
                    positive.to_string(),
                    negative.to_string()
                )
                .unwrap();
                self.families += 1;
            }
            json!({"oneOf":branches})
        } else if s["type"] == "object" {
            self.product(s, &name, None, &mut local)
        } else {
            assert!(s["enum"].is_array(), "unsupported {name}: {s}");
            s.clone()
        };
        writeln!(self.rust, "{}", local.finish(&name, schema, untagged)).unwrap();
        self.building.remove(&name);
        name
    }

    // An untagged enum would retry `else` when `then` fails. Effect's decoder
    // commits on the condition, so a malformed `then` body must stay an error.
    fn dispatch(&mut self, name: &str, condition: &Value, then: &Value, otherwise: &Value) {
        let label = |s: &Value, fallback: &str| {
            reference(s).map_or(fallback.to_owned(), str::to_upper_camel_case)
        };
        let (then_label, else_label) = (label(then, "Then"), label(otherwise, "Else"));
        let then_ty = self.type_for(then, &format!("{name}{then_label}"));
        let else_ty = self.type_for(otherwise, &format!("{name}{else_label}"));
        let ident: syn::Ident = syn::parse_str(name).unwrap();
        let [then_label, else_label]: [syn::Ident; 2] =
            [then_label, else_label].map(|l| syn::parse_str(&l).unwrap());
        let [then_ty, else_ty]: [syn::Type; 2] =
            [then_ty, else_ty].map(|t| syn::parse_str(&t).unwrap());
        let matches: syn::Expr = syn::parse_str(&predicate(condition, "value")).unwrap();
        let item = quote::quote! {
            #[derive(Clone, Debug, serde::Serialize)]
            #[serde(untagged)]
            pub enum #ident { #then_label(#then_ty), #else_label(#else_ty) }
            impl<'de> serde::Deserialize<'de> for #ident {
                fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                    let value = serde_json::Value::deserialize(d)?;
                    let decoded = if #matches {
                        serde_json::from_value(value).map(Self::#then_label)
                    } else {
                        serde_json::from_value(value).map(Self::#else_label)
                    };
                    decoded.map_err(serde::de::Error::custom)
                }
            }
        };
        writeln!(self.rust, "{item}").unwrap();
    }

    fn product(&mut self, s: &Value, name: &str, tag: Option<&str>, local: &mut Local) -> Value {
        let mut props = Map::new();
        for (k, v) in object(&s["properties"]) {
            let optional = !s["required"]
                .as_array()
                .is_some_and(|r| r.contains(&json!(k)));
            let prop = if Some(k.as_str()) == tag {
                self.deref(v).clone()
            } else {
                local.field(
                    self.type_for(v, &format!("{name}{}", k.to_upper_camel_case())),
                    optional,
                )
            };
            props.insert(k.clone(), prop);
        }
        let required: Vec<_> = props.keys().cloned().collect();
        let mut product = json!({"type":"object","properties":props,"required":required});
        // Effect drops undeclared struct fields on decode. Only an index
        // signature turns those fields into data for a flattened record.
        if s["additionalProperties"].is_object() {
            product["additionalProperties"] = local.field(
                self.type_for(&s["additionalProperties"], &format!("{name}Extra")),
                false,
            );
        }
        product
    }

    fn tag_key(&self, variants: &[Value]) -> Option<String> {
        let props = self.deref(variants.first()?)["properties"].as_object()?;
        props
            .keys()
            .find(|key| {
                let mut sets = BTreeSet::new();
                variants.iter().all(|v| {
                    let tag = self.deref(&self.deref(v)["properties"][key]);
                    tag["enum"].as_array().is_some_and(|e| {
                        sets.insert(e.iter().filter_map(Value::as_str).collect::<Vec<_>>());
                        !e.is_empty() && e.iter().all(Value::is_string)
                    })
                }) && sets.len() > 1
            })
            .cloned()
    }

    // Keep a named subfamily (e.g. text deltas discriminated by `target`) as
    // one outer variant if every member has the same outer discriminant.
    fn fixed_tag<'a>(&'a self, s: &'a Value, key: &str) -> Option<&'a str> {
        let s = self.deref(s);
        if let Some(vs) = s["anyOf"].as_array() {
            let tag = self.fixed_tag(vs.first()?, key)?;
            return vs
                .iter()
                .all(|v| self.fixed_tag(v, key) == Some(tag))
                .then_some(tag);
        }
        if !s["required"].as_array()?.contains(&json!(key)) {
            return None;
        }
        let literals = self.deref(&s["properties"][key])["enum"].as_array()?;
        (literals.len() == 1)
            .then(|| literals[0].as_str())
            .flatten()
    }

    fn group_key(&self, variants: &[Value]) -> Option<String> {
        let nested = variants
            .iter()
            .find_map(|v| self.deref(v)["anyOf"].as_array())?;
        self.deref(nested.first()?)["properties"]
            .as_object()?
            .keys()
            .find(|key| variants.iter().all(|v| self.fixed_tag(v, key).is_some()))
            .cloned()
    }

    fn example(&self, s: &Value, depth: usize) -> Value {
        assert!(depth < 100, "cannot construct finite tagged witness");
        let s = self.deref(s);
        if let Some(e) = s["enum"].as_array() {
            return e[0].clone();
        }
        if let Some(v) = s["anyOf"].as_array() {
            return self.example(
                v.iter().find(|x| x["type"] == "null").unwrap_or(&v[0]),
                depth + 1,
            );
        }
        match s["type"].as_str() {
            Some("object") => Value::Object(
                s["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|k| {
                        let key = k.as_str().unwrap();
                        (
                            key.to_owned(),
                            self.example(&s["properties"][key], depth + 1),
                        )
                    })
                    .collect(),
            ),
            Some("string") => json!("x"),
            Some("array") => json!([]),
            Some("boolean") => json!(false),
            Some("integer" | "number") => json!(1),
            _ => Value::Null,
        }
    }
}

// Rust boolean expression for a JSON Schema condition over `value: &Value`.
fn predicate(s: &Value, value: &str) -> String {
    let mut checks = Vec::new();
    for (keyword, arg) in object(s) {
        match keyword.as_str() {
            "type" => checks.push(match arg.as_str().unwrap() {
                "object" => format!("{value}.is_object()"),
                "array" => format!("{value}.is_array()"),
                "string" => format!("{value}.is_string()"),
                "boolean" => format!("{value}.is_boolean()"),
                "null" => format!("{value}.is_null()"),
                other => panic!("unsupported condition type {other}"),
            }),
            "enum" => {
                let literals: Vec<_> = arg
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| format!("{:?}", v.as_str().expect("string condition literal")))
                    .collect();
                checks.push(format!(
                    "matches!({value}.as_str(), Some({}))",
                    literals.join("|")
                ));
            }
            "required" => {
                for key in arg.as_array().unwrap() {
                    checks.push(format!(
                        "({value}.get({key}).is_some() || !{value}.is_object())"
                    ));
                }
            }
            "properties" => {
                for (key, sub) in object(arg) {
                    let inner = predicate(sub, "v");
                    checks.push(format!("{value}.get({key:?}).is_none_or(|v| {inner})"));
                }
            }
            other => panic!("unsupported condition keyword {other}: {s}"),
        }
    }
    if checks.is_empty() {
        "true".to_owned()
    } else {
        checks.join(" && ")
    }
}

fn main() {
    println!("cargo:rerun-if-changed=schema");
    let doc: Value = serde_json::from_str(include_str!("schema/wire.json")).unwrap();
    let methods: BTreeMap<String, bool> =
        serde_json::from_str(include_str!("schema/methods.json")).unwrap();
    let defs: BTreeMap<_, _> = object(&doc["definitions"])
        .iter()
        .map(|(k, v)| (k.clone(), shape(v.clone())))
        .collect();
    let mut genr = Generator {
        preferred: defs.iter().map(|(k, v)| (v.clone(), k.clone())).collect(),
        defs,
        types: HashMap::new(),
        names: ["String", "Vec", "Box", "Option"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        building: BTreeSet::new(),
        rust: String::new(),
        negatives: String::new(),
        families: 0,
    };
    let mut modules = String::new();
    let mut table = String::from("pub const METHODS: &[Method] = &[\n");
    let mut cases = String::from("{ use t3_contracts::types::*;\n");
    for (method, stream) in methods {
        let module = method.to_snake_case();
        writeln!(
            modules,
            "pub mod {module} {{ #[allow(unused_imports)] use crate::types::*;"
        )
        .unwrap();
        for slot in ["payload", "success", "error"] {
            let key = format!("{method}.{slot}");
            let ty = genr.type_for(
                &shape(doc["properties"][&key].clone()),
                &key.to_upper_camel_case(),
            );
            let alias = slot.to_upper_camel_case();
            writeln!(modules, "pub type {alias} = {ty};").unwrap();
            writeln!(
                cases,
                "check::<t3_contracts::{module}::{alias}>({key:?}, &mut bodies, &mut count);"
            )
            .unwrap();
        }
        modules.push_str("}\n");
        writeln!(table, "Method {{ tag: {method:?}, payload: \"{module}::Payload\", success: \"{module}::Success\", error: \"{module}::Error\", is_stream: {stream} }},").unwrap();
    }
    for key in object(&doc["properties"])
        .keys()
        .filter(|k| !k.contains('.'))
    {
        let ty = genr.type_for(&shape(doc["properties"][key].clone()), key);
        if key == "KeybindingWhenNode" {
            writeln!(cases, "assert!(serde_json::from_value::<{ty}>(json!({{\"type\":\"not\",\"node\":{{\"type\":\"bad\"}}}})).is_err());").unwrap();
        }
        writeln!(cases, "check::<{ty}>({key:?}, &mut bodies, &mut count);").unwrap();
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("types.rs"), genr.rust).unwrap();
    fs::write(out.join("methods.rs"), format!("{modules}{table}];")).unwrap();
    fs::write(out.join("cases.rs"), format!("{cases}}}")).unwrap();
    fs::write(
        out.join("families.rs"),
        format!("{{ {} {} }}", genr.negatives, genr.families),
    )
    .unwrap();
}
