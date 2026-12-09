//! A thread's visible turn items, kept current from `orchestration.subscribeThread` items.
//!
//! Interim model until `t3_chat_model` lands: it applies snapshots and `turn-item.updated`
//! events, orders items like the web client (`upsertVisibleTurnItem`), and maps each item to a
//! row with [`row_for_item`], the one function to swap for `t3_chat_model` rows.

use std::sync::Arc;

use gpui_kit::SharedString;
use serde_json::Value;
use t3_chat_rows::{Row, RowBody, WorkStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Unchanged,
    Changed,
}

struct Item {
    id: SharedString,
    ordinal: i64,
    local: bool,
    row: Option<Arc<Row>>,
}

#[derive(Default)]
pub struct ThreadDoc {
    thread_id: String,
    items: Vec<Item>,
    thread: Option<Value>,
    loaded: bool,
    next_revision: u64,
    rows: Vec<Arc<Row>>,
}

impl ThreadDoc {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            ..Self::default()
        }
    }

    /// True once the first snapshot arrived.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// The thread shell from the latest snapshot or `thread.*` event.
    pub fn thread(&self) -> Option<&Value> {
        self.thread.as_ref()
    }

    pub fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    pub fn apply(&mut self, item: &Value) -> Applied {
        let applied = match item.get("kind").and_then(Value::as_str) {
            Some("snapshot") => self.apply_snapshot(&item["projection"]),
            Some("event") => self.apply_event(&item["event"]),
            _ => Applied::Unchanged,
        };
        if applied == Applied::Changed {
            self.rows = self.items.iter().filter_map(|i| i.row.clone()).collect();
        }
        applied
    }

    fn apply_snapshot(&mut self, projection: &Value) -> Applied {
        self.loaded = true;
        self.thread = projection.get("thread").cloned();
        let previous = std::mem::take(&mut self.items);
        let visible = projection["visibleTurnItems"].as_array();
        for projected in visible.into_iter().flatten() {
            let item = &projected["item"];
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let kept = previous
                .iter()
                .find(|old| old.id.as_ref() == id)
                .and_then(|old| old.row.clone());
            let local = projected.get("visibility").and_then(Value::as_str) != Some("inherited");
            let mut next = self.item(item, local);
            if let (Some(old), Some(new)) = (&kept, &next.row)
                && old.body == new.body
            {
                next.row = kept;
            }
            self.items.push(next);
        }
        Applied::Changed
    }

    fn apply_event(&mut self, event: &Value) -> Applied {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        if let Some(thread_id) = event.get("threadId").and_then(Value::as_str)
            && thread_id != self.thread_id
        {
            return Applied::Unchanged;
        }
        let payload = &event["payload"];
        if kind.starts_with("thread.") && payload.get("title").is_some() {
            self.thread = Some(payload.clone());
            return Applied::Changed;
        }
        if kind != "turn-item.updated" || !self.loaded {
            return Applied::Unchanged;
        }
        if payload.get("threadId").and_then(Value::as_str) != Some(self.thread_id.as_str()) {
            return Applied::Unchanged;
        }
        let next = self.item(payload, true);
        let index = self.items.iter().rposition(|item| item.id == next.id);
        if let Some(index) = index {
            let old = &self.items[index];
            if old.ordinal == next.ordinal && old.local {
                if old.row.as_ref().map(|row| &row.body) == next.row.as_ref().map(|row| &row.body) {
                    return Applied::Unchanged;
                }
                self.items[index] = next;
                return Applied::Changed;
            }
            self.items.remove(index);
        }
        let at = self
            .items
            .iter()
            .position(|item| {
                item.local
                    && (item.ordinal > next.ordinal
                        || (item.ordinal == next.ordinal && item.id > next.id))
            })
            .unwrap_or(self.items.len());
        self.items.insert(at, next);
        Applied::Changed
    }

    fn item(&mut self, item: &Value, local: bool) -> Item {
        self.next_revision += 1;
        Item {
            id: item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
                .into(),
            ordinal: item.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
            local,
            row: row_for_item(item, self.next_revision).map(Arc::new),
        }
    }
}

fn text(item: &Value, key: &str) -> Option<SharedString> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(|text| SharedString::from(text.to_owned()))
}

fn first_line(item: &Value, key: &str) -> Option<SharedString> {
    let text = item.get(key).and_then(Value::as_str)?;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect::<String>().into())
}

/// Maps one turn item (`OrchestrationV2TurnItem`, `K:2091`) to a row. `None` for items the web
/// timeline does not draw (`session-logic.ts:630–637`).
pub fn row_for_item(item: &Value, revision: u64) -> Option<Row> {
    let id = SharedString::from(item.get("id")?.as_str()?.to_owned());
    let kind = item.get("type")?.as_str()?;
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    let body = match kind {
        "checkpoint" => return None,
        "user_message"
            if item.get("inputIntent").and_then(Value::as_str) == Some("queued_turn")
                && status == "pending" =>
        {
            return None;
        }
        "user_message" => RowBody::UserMessage {
            text: text(item, "text").unwrap_or_default(),
        },
        "assistant_message" => {
            let text = item.get("text").and_then(Value::as_str).unwrap_or_default();
            let streaming =
                item.get("streaming").and_then(Value::as_bool) == Some(true) || status == "running";
            if text.trim().is_empty() && !streaming {
                return None;
            }
            RowBody::AssistantMessage {
                text: text.trim_end().to_owned().into(),
                streaming,
            }
        }
        "notification" => {
            let source = &item["source"];
            RowBody::Notification {
                source: text(source, "kind").unwrap_or_else(|| "system".into()),
                summary: first_line(item, "summary").unwrap_or_else(|| "Notification".into()),
                subject: text(source, "threadId"),
                subject_status: text(source, "status"),
            }
        }
        _ => RowBody::Work {
            title: text(item, "title")
                .map(|title| short_paths(&title))
                .unwrap_or_else(|| work_title(kind).into()),
            status: WorkStatus::from_wire(status),
            detail: work_detail(kind, item).map(|detail| short_paths(&detail)),
        },
    };
    Some(Row { id, revision, body })
}

/// Absolute paths in one-line summaries keep their last three segments.
fn short_paths(text: &str) -> SharedString {
    text.split(' ')
        .map(|word| {
            let segments: Vec<_> = word.split('/').collect();
            if word.starts_with('/') && segments.len() > 4 {
                format!("…/{}", segments[segments.len() - 3..].join("/"))
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

fn work_title(kind: &str) -> &'static str {
    match kind {
        "reasoning" => "Thinking",
        "command_execution" => "Command",
        "file_change" => "Edited files",
        "file_search" => "Searched files",
        "web_search" => "Searched the web",
        "proposed_plan" => "Plan",
        "todo_list" => "To-dos",
        "user_input_request" => "Question",
        "approval_request" => "Approval",
        "notification" => "Notification",
        "system_notice" => "Notice",
        "error" => "Error",
        "compaction" => "Context compacted",
        "handoff" => "Handoff",
        "fork" => "Forked",
        "thread_created" => "Thread created",
        "subagent" => "Subagent",
        "dynamic_tool" => "Tool",
        "run_interrupt_request" => "Stop requested",
        "run_interrupt_result" => "Stopped",
        _ => "Activity",
    }
}

fn work_detail(kind: &str, item: &Value) -> Option<SharedString> {
    match kind {
        "reasoning" => first_line(item, "text"),
        "command_execution" => first_line(item, "input"),
        "file_change" => text(item, "fileName"),
        "file_search" => text(item, "pattern"),
        "proposed_plan" => first_line(item, "markdown"),
        "todo_list" => first_line(item, "explanation"),
        "approval_request" => first_line(item, "prompt"),
        "notification" => first_line(item, "summary"),
        "system_notice" | "run_interrupt_request" | "run_interrupt_result" => {
            first_line(item, "message")
        }
        "error" => item
            .get("failure")
            .and_then(|failure| first_line(failure, "message")),
        "subagent" => first_line(item, "prompt"),
        "dynamic_tool" => text(item, "toolName"),
        "web_search" => item.get("patterns").and_then(Value::as_array).map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
                .into()
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, ordinal: i64, kind: &str, extra: Value) -> Value {
        let mut item = json!({"id": id, "threadId": "t1", "ordinal": ordinal, "type": kind,
            "status": "completed"});
        for (key, value) in extra.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    fn event(payload: Value) -> Value {
        json!({"kind": "event", "sequence": 1,
            "event": {"type": "turn-item.updated", "threadId": "t1", "payload": payload}})
    }

    fn ids(doc: &ThreadDoc) -> Vec<&str> {
        doc.rows().iter().map(|row| row.id.as_ref()).collect()
    }

    #[test]
    fn snapshot_then_events_keep_rows_ordered_and_skip_hidden_items() {
        let mut doc = ThreadDoc::new("t1");
        assert_eq!(
            doc.apply(&event(item("a", 1, "user_message", json!({})))),
            Applied::Unchanged
        );
        doc.apply(&json!({"kind": "snapshot", "projection": {
            "thread": {"id": "t1", "title": "T"},
            "visibleTurnItems": [
                {"visibility": "local", "item": item("u1", 1, "user_message", json!({"text": "hi"}))},
                {"visibility": "local", "item": item("c1", 2, "checkpoint", json!({}))},
                {"visibility": "local", "item": item("m1", 3, "assistant_message", json!({"text": "yo"}))},
            ]}}));
        assert_eq!(ids(&doc), ["u1", "m1"]);
        assert_eq!(doc.thread().unwrap()["title"], "T");

        let streaming = json!({"text": "yo, more", "streaming": true});
        assert_eq!(
            doc.apply(&event(item(
                "m1",
                3,
                "assistant_message",
                streaming.clone()
            ))),
            Applied::Changed
        );
        assert_eq!(
            doc.apply(&event(item("m1", 3, "assistant_message", streaming))),
            Applied::Unchanged
        );
        doc.apply(&event(item(
            "w1",
            5,
            "command_execution",
            json!({"input": "ls -la\nmore"}),
        )));
        doc.apply(&event(item(
            "w0",
            4,
            "reasoning",
            json!({"text": "\nponder"}),
        )));
        doc.apply(&event(item(
            "q1",
            6,
            "user_message",
            json!({"inputIntent": "queued_turn", "status": "pending", "text": "later"}),
        )));
        assert_eq!(ids(&doc), ["u1", "m1", "w0", "w1"]);
        let RowBody::Work { detail, title, .. } = &doc.rows()[3].body else {
            panic!()
        };
        assert_eq!(
            (title.as_ref(), detail.as_deref()),
            ("Command", Some("ls -la"))
        );
        let RowBody::AssistantMessage { text, streaming } = &doc.rows()[1].body else {
            panic!()
        };
        assert_eq!((text.as_ref(), *streaming), ("yo, more", true));

        doc.apply(&event(item(
            "e1",
            7,
            "assistant_message",
            json!({"text": " \n"}),
        )));
        doc.apply(&event(item(
            "f1",
            8,
            "file_change",
            json!({"title": "Read /Users/me/code/app/src/main.rs"}),
        )));
        assert_eq!(ids(&doc), ["u1", "m1", "w0", "w1", "f1"]);
        let RowBody::Work { title, .. } = &doc.rows()[4].body else {
            panic!()
        };
        assert_eq!(title.as_ref(), "Read …/app/src/main.rs");
    }

    #[test]
    fn reconnect_snapshot_keeps_unchanged_rows_identical() {
        let mut doc = ThreadDoc::new("t1");
        let snapshot = json!({"kind": "snapshot", "projection": {"visibleTurnItems": [
            {"item": item("u1", 1, "user_message", json!({"text": "hi"}))},
        ]}});
        doc.apply(&snapshot);
        let first = doc.rows()[0].clone();
        doc.apply(&snapshot);
        assert!(Arc::ptr_eq(&first, &doc.rows()[0]));
    }
}
