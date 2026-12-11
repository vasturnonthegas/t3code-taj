//! The semantic view tree as plain data, its JSON form, and the `wait` predicate language.
//! No GPUI here: `crate::view` builds [`Node`]s, this file serializes and queries them.

use super::proto::ControlError;
use regex::Regex;
use serde_json::{Map, Value, json};

const MAX_TEXT_CHARS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (right > left && bottom > top).then_some(Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    pub fn center(self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub focused: bool,
    pub hovered: bool,
    pub disabled: bool,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub checked: Option<bool>,
    pub busy: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub struct Scroll {
    pub offset_y: f32,
    /// An estimate while the list is virtualized: unmeasured rows count at their estimated
    /// height, so it moves as rows are measured.
    pub content_height: f32,
    pub viewport_height: f32,
}

impl Scroll {
    pub fn at_start(self) -> bool {
        self.offset_y <= 2.0
    }

    pub fn at_end(self) -> bool {
        self.content_height - self.viewport_height - self.offset_y <= 2.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Virtual {
    pub count: usize,
    pub first_index: usize,
    pub realized: usize,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub role: &'static str,
    pub label: String,
    pub text: Option<String>,
    pub bounds: Option<Rect>,
    /// `bounds` clipped by every scroll area above: where a click can land.
    pub visible: Option<Rect>,
    pub state: State,
    pub scroll: Option<Scroll>,
    pub virtual_list: Option<Virtual>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(id: impl Into<String>, role: &'static str, label: impl Into<String>) -> Self {
        Node {
            id: id.into(),
            role,
            label: label.into(),
            text: None,
            bounds: None,
            visible: None,
            state: State::default(),
            scroll: None,
            virtual_list: None,
            children: Vec::new(),
        }
    }

    pub fn find(&self, id: &str) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }

    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a Node)) {
        visit(self);
        for child in &self.children {
            child.walk(visit);
        }
    }

    pub fn walk_mut(&mut self, visit: &mut impl FnMut(&mut Node)) {
        visit(self);
        for child in &mut self.children {
            child.walk_mut(visit);
        }
    }

    /// Fills `visible` for the whole subtree: each node's bounds clipped by `clip`, and
    /// scroll areas clip their children to their own bounds.
    pub fn resolve_visibility(&mut self, clip: Option<Rect>) {
        self.visible = match (self.bounds, clip) {
            (Some(bounds), Some(clip)) => bounds.intersect(clip),
            (Some(bounds), None) => Some(bounds),
            (None, _) => None,
        };
        let child_clip = if self.scroll.is_some() {
            self.visible
        } else {
            clip
        };
        for child in &mut self.children {
            child.resolve_visibility(child_clip);
        }
    }

    /// JSON for this node; `depth` is how many levels of children remain (`None`: unlimited).
    pub fn to_json(
        &self,
        options: &Options,
        depth: Option<usize>,
        viewport: Rect,
    ) -> Option<Value> {
        if options.visible_only
            && let Some(bounds) = self.bounds
            && bounds.intersect(viewport).is_none()
        {
            return None;
        }
        let mut object = Map::new();
        object.insert("id".into(), json!(self.id));
        object.insert("role".into(), json!(self.role));
        object.insert("label".into(), json!(self.label));
        if options.wants("bounds")
            && let Some(bounds) = self.bounds
        {
            object.insert("bounds".into(), bounds.json());
        }
        if options.wants("state") {
            let state = &self.state;
            let mut flags = Map::new();
            flags.insert("focused".into(), json!(state.focused));
            flags.insert("hovered".into(), json!(state.hovered));
            flags.insert("disabled".into(), json!(state.disabled));
            for (key, value) in [
                ("selected", state.selected),
                ("expanded", state.expanded),
                ("checked", state.checked),
                ("busy", state.busy),
            ] {
                if let Some(value) = value {
                    flags.insert(key.into(), json!(value));
                }
            }
            object.insert("state".into(), Value::Object(flags));
        }
        if options.wants("text")
            && let Some(text) = &self.text
        {
            match text.char_indices().nth(MAX_TEXT_CHARS) {
                None => object.insert("text".into(), json!(text)),
                Some((cut, _)) => {
                    object.insert("textTruncated".into(), json!(true));
                    object.insert("text".into(), json!(&text[..cut]))
                }
            };
        }
        if options.wants("scroll")
            && let Some(scroll) = self.scroll
        {
            object.insert(
                "scroll".into(),
                json!({
                    "offsetY": scroll.offset_y,
                    "contentHeight": scroll.content_height,
                    "viewportHeight": scroll.viewport_height,
                    "atStart": scroll.at_start(),
                    "atEnd": scroll.at_end(),
                }),
            );
        }
        if options.wants("virtual")
            && let Some(list) = self.virtual_list
        {
            object.insert(
                "virtual".into(),
                json!({
                    "count": list.count,
                    "firstIndex": list.first_index,
                    "realized": list.realized,
                }),
            );
        }
        let children: Vec<Value> = match depth {
            Some(0) => Vec::new(),
            _ => self
                .children
                .iter()
                .filter_map(|child| {
                    child.to_json(options, depth.map(|remaining| remaining - 1), viewport)
                })
                .collect(),
        };
        object.insert("children".into(), Value::Array(children));
        Some(Value::Object(object))
    }
}

pub struct Options {
    pub visible_only: bool,
    include: Option<Vec<String>>,
}

impl Options {
    pub fn parse(params: &Value) -> Result<(Self, Option<String>, Option<usize>), ControlError> {
        let visible_only = match params.get("visibleOnly") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(ControlError::bad("`visibleOnly` must be a boolean")),
        };
        let include = match params.get("include") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| ControlError::bad("`include` must be strings"))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => return Err(ControlError::bad("`include` must be an array")),
        };
        let root = match params.get("root") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => return Err(ControlError::bad("`root` must be a string")),
        };
        let depth = match params.get("depth") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .ok_or_else(|| ControlError::bad("`depth` must be a non-negative integer"))?
                    as usize,
            ),
        };
        Ok((
            Options {
                visible_only,
                include,
            },
            root,
            depth,
        ))
    }

    fn wants(&self, field: &str) -> bool {
        self.include
            .as_ref()
            .is_none_or(|fields| fields.iter().any(|f| f == field))
    }
}

// ---- wait predicates -------------------------------------------------------------------

pub enum Selector {
    Id(String),
    Role {
        role: String,
        label: Option<String>,
        label_matches: Option<Regex>,
    },
}

impl Selector {
    fn parse(value: &Value) -> Result<Self, ControlError> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        if let Some(id) = text("id") {
            return Ok(Selector::Id(id));
        }
        let Some(role) = text("role") else {
            return Err(ControlError::bad("a selector needs `id` or `role`"));
        };
        let label_matches = text("labelMatches")
            .map(|pattern| Regex::new(&pattern))
            .transpose()
            .map_err(|e| ControlError::bad(format!("invalid `labelMatches`: {e}")))?;
        Ok(Selector::Role {
            role,
            label: text("label"),
            label_matches,
        })
    }

    fn matches(&self, node: &Node) -> bool {
        match self {
            Selector::Id(id) => node.id == *id,
            Selector::Role {
                role,
                label,
                label_matches,
            } => {
                node.role == role
                    && label.as_ref().is_none_or(|label| node.label == *label)
                    && label_matches
                        .as_ref()
                        .is_none_or(|pattern| pattern.is_match(&node.label))
            }
        }
    }
}

pub enum Predicate {
    Exists(Selector),
    Count {
        selector: Selector,
        gte: Option<usize>,
        lte: Option<usize>,
        eq: Option<usize>,
    },
    State {
        target: String,
        expect: Vec<(String, Value)>,
    },
    Text {
        target: String,
        contains: Option<String>,
        equals: Option<String>,
    },
    Idle {
        quiet_ms: f64,
    },
    All(Vec<Predicate>),
    Any(Vec<Predicate>),
    Not(Box<Predicate>),
}

impl Predicate {
    pub fn parse(value: &Value) -> Result<Self, ControlError> {
        let object = value
            .as_object()
            .filter(|object| object.len() == 1)
            .ok_or_else(|| ControlError::bad("a predicate is an object with exactly one form"))?;
        let (form, body) = object.iter().next().expect("one entry");
        let target = |body: &Value| {
            body.get("target")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| ControlError::bad(format!("`{form}` needs a string `target`")))
        };
        let list = |body: &Value| -> Result<Vec<Predicate>, ControlError> {
            body.as_array()
                .ok_or_else(|| ControlError::bad(format!("`{form}` takes an array")))?
                .iter()
                .map(Predicate::parse)
                .collect()
        };
        let count =
            |key: &str, body: &Value| body.get(key).and_then(Value::as_u64).map(|n| n as usize);
        Ok(match form.as_str() {
            "exists" => Predicate::Exists(Selector::parse(body)?),
            "count" => Predicate::Count {
                selector: Selector::parse(
                    body.get("selector")
                        .ok_or_else(|| ControlError::bad("`count` needs a `selector`"))?,
                )?,
                gte: count("gte", body),
                lte: count("lte", body),
                eq: count("eq", body),
            },
            "state" => Predicate::State {
                target: target(body)?,
                expect: body
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(key, _)| key.as_str() != "target")
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            },
            "text" => Predicate::Text {
                target: target(body)?,
                contains: body
                    .get("contains")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                equals: body
                    .get("equals")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            "idle" => Predicate::Idle {
                quiet_ms: body
                    .get("quietMs")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| ControlError::bad("`idle` needs a numeric `quietMs`"))?,
            },
            "all" => Predicate::All(list(body)?),
            "any" => Predicate::Any(list(body)?),
            "not" => Predicate::Not(Box::new(Predicate::parse(body)?)),
            other => return Err(ControlError::bad(format!("unknown predicate `{other}`"))),
        })
    }

    pub fn uses_idle(&self) -> bool {
        match self {
            Predicate::Idle { .. } => true,
            Predicate::All(items) | Predicate::Any(items) => items.iter().any(Predicate::uses_idle),
            Predicate::Not(inner) => inner.uses_idle(),
            _ => false,
        }
    }

    /// `quiet_ms`: how long ago the last frame was drawn.
    pub fn eval(&self, root: &Node, quiet_ms: f64) -> bool {
        match self {
            Predicate::Exists(selector) => {
                let mut found = false;
                root.walk(&mut |node| found |= selector.matches(node));
                found
            }
            Predicate::Count {
                selector,
                gte,
                lte,
                eq,
            } => {
                let mut matches = 0;
                root.walk(&mut |node| matches += usize::from(selector.matches(node)));
                gte.is_none_or(|n| matches >= n)
                    && lte.is_none_or(|n| matches <= n)
                    && eq.is_none_or(|n| matches == n)
            }
            Predicate::State { target, expect } => root.find(target).is_some_and(|node| {
                expect
                    .iter()
                    .all(|(key, want)| state_value(node, key).is_some_and(|have| same(&have, want)))
            }),
            Predicate::Text {
                target,
                contains,
                equals,
            } => root.find(target).is_some_and(|node| {
                let text = node.text.as_deref().unwrap_or("");
                contains
                    .as_ref()
                    .is_none_or(|needle| text.contains(needle.as_str()))
                    && equals.as_ref().is_none_or(|exact| text == exact)
            }),
            Predicate::Idle { quiet_ms: needed } => quiet_ms >= *needed,
            Predicate::All(items) => items.iter().all(|item| item.eval(root, quiet_ms)),
            Predicate::Any(items) => items.iter().any(|item| item.eval(root, quiet_ms)),
            Predicate::Not(inner) => !inner.eval(root, quiet_ms),
        }
    }
}

fn same(have: &Value, want: &Value) -> bool {
    match (have.as_f64(), want.as_f64()) {
        (Some(a), Some(b)) => (a - b).abs() < 0.5,
        _ => have == want,
    }
}

fn state_value(node: &Node, key: &str) -> Option<Value> {
    let state = &node.state;
    if let Some(field) = key.strip_prefix("scroll.") {
        let scroll = node.scroll?;
        return match field {
            "offsetY" => Some(json!(scroll.offset_y)),
            "contentHeight" => Some(json!(scroll.content_height)),
            "viewportHeight" => Some(json!(scroll.viewport_height)),
            "atStart" => Some(json!(scroll.at_start())),
            "atEnd" => Some(json!(scroll.at_end())),
            _ => None,
        };
    }
    match key {
        "focused" => Some(json!(state.focused)),
        "hovered" => Some(json!(state.hovered)),
        "disabled" => Some(json!(state.disabled)),
        "selected" => state.selected.map(|v| json!(v)),
        "expanded" => state.expanded.map(|v| json!(v)),
        "checked" => state.checked.map(|v| json!(v)),
        "busy" => state.busy.map(|v| json!(v)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Node {
        let mut window = Node::new("window", "window", "T3 Code");
        window.bounds = Some(Rect {
            x: 0.0,
            y: 0.0,
            width: 1100.0,
            height: 780.0,
        });
        let mut timeline = Node::new("timeline", "scrollarea", "Messages");
        timeline.bounds = Some(Rect {
            x: 260.0,
            y: 40.0,
            width: 840.0,
            height: 700.0,
        });
        timeline.scroll = Some(Scroll {
            offset_y: 1000.0,
            content_height: 1700.0,
            viewport_height: 700.0,
        });
        let mut inside = Node::new("message:a", "listitem", "Assistant: hi");
        inside.bounds = Some(Rect {
            x: 260.0,
            y: 600.0,
            width: 840.0,
            height: 300.0,
        });
        inside.text = Some("hi".into());
        let mut below = Node::new("message:b", "listitem", "Assistant: later");
        below.bounds = Some(Rect {
            x: 260.0,
            y: 900.0,
            width: 840.0,
            height: 100.0,
        });
        timeline.children = vec![inside, below];
        window.children = vec![timeline];
        window.resolve_visibility(None);
        window
    }

    #[test]
    fn clicks_land_on_the_part_of_a_node_a_scroll_area_shows() {
        let tree = sample();
        let visible = tree.find("message:a").unwrap().visible.unwrap();
        assert_eq!((visible.y, visible.height), (600.0, 140.0));
        assert!(tree.find("message:b").unwrap().visible.is_none());
    }

    #[test]
    fn json_honours_depth_visibility_and_include() {
        let tree = sample();
        let (options, _, _) = Options::parse(&json!({"visibleOnly": true})).unwrap();
        let viewport = tree.bounds.unwrap();
        let full = tree.to_json(&options, None, viewport).unwrap();
        let rows = &full["children"][0]["children"];
        assert_eq!(
            rows.as_array().unwrap().len(),
            1,
            "the row below the window is skipped"
        );
        let (everything, _, _) = Options::parse(&json!({})).unwrap();
        let all = tree.to_json(&everything, None, viewport).unwrap();
        assert_eq!(all["children"][0]["children"].as_array().unwrap().len(), 2);
        let root_only = tree.to_json(&options, Some(0), viewport).unwrap();
        assert_eq!(root_only["children"], json!([]));
        let (options, _, _) = Options::parse(&json!({"include": ["scroll"]})).unwrap();
        let timeline = tree
            .find("timeline")
            .unwrap()
            .to_json(&options, Some(0), viewport)
            .unwrap();
        assert_eq!(timeline["scroll"]["atEnd"], json!(true));
        assert!(timeline.get("bounds").is_none() && timeline.get("state").is_none());
    }

    #[test]
    fn long_text_is_truncated_and_flagged() {
        let mut node = Node::new("x", "text", "x");
        node.text = Some("é".repeat(5000));
        let (options, _, _) = Options::parse(&json!({})).unwrap();
        let value = node.to_json(&options, None, Rect::default()).unwrap();
        assert_eq!(value["text"].as_str().unwrap().chars().count(), 4096);
        assert_eq!(value["textTruncated"], json!(true));
    }

    #[test]
    fn predicates_cover_the_grammar() {
        let tree = sample();
        let check =
            |predicate: Value, quiet: f64| Predicate::parse(&predicate).unwrap().eval(&tree, quiet);
        assert!(check(json!({"exists": {"id": "timeline"}}), 0.0));
        assert!(check(
            json!({"exists": {"role": "listitem", "labelMatches": "^Assistant: l"}}),
            0.0
        ));
        assert!(!check(
            json!({"exists": {"role": "listitem", "label": "nope"}}),
            0.0
        ));
        assert!(check(
            json!({"count": {"selector": {"role": "listitem"}, "eq": 2}}),
            0.0
        ));
        assert!(check(
            json!({"state": {"target": "timeline", "scroll.atEnd": true, "scroll.offsetY": 1000}}),
            0.0
        ));
        assert!(check(
            json!({"text": {"target": "message:a", "equals": "hi"}}),
            0.0
        ));
        assert!(check(json!({"idle": {"quietMs": 50}}), 60.0));
        assert!(!check(json!({"idle": {"quietMs": 50}}), 10.0));
        assert!(check(
            json!({"all": [{"not": {"exists": {"role": "progress"}}}, {"any": [{"exists": {"id": "x"}}, {"exists": {"id": "window"}}]}]}),
            0.0
        ));
        assert!(Predicate::parse(&json!({"exists": {}})).is_err());
        assert!(Predicate::parse(&json!({"bogus": 1})).is_err());
    }
}
