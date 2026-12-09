//! The slice of one thread's projection the composer needs: runs (is a turn active, what is
//! queued) and user message texts (the queue shelf shows them), plus the thread's own model and
//! modes. Fed by `subscribeThread` items. Pure.

use std::collections::HashMap;

use serde_json::Value;

use crate::catalog::{InteractionMode, ModelSelection, RuntimeMode};

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: String,
    pub ordinal: u64,
    pub status: String,
    pub queue_position: Option<u64>,
    pub queue_held: bool,
    pub user_message_id: Option<String>,
}

impl Run {
    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            ordinal: value.get("ordinal").and_then(Value::as_u64).unwrap_or(0),
            status: value.get("status")?.as_str()?.to_owned(),
            queue_position: value.get("queuePosition").and_then(Value::as_u64),
            queue_held: value.get("queueHeld") == Some(&Value::Bool(true)),
            user_message_id: value
                .get("userMessageId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Statuses during which the run owns the thread's turn (Stop applies, sends queue or steer).
    pub fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "preparing" | "starting" | "running" | "waiting"
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueuedRun {
    pub run_id: String,
    pub text: String,
    pub held: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ThreadRuns {
    pub loaded: bool,
    runs: HashMap<String, Run>,
    user_texts: HashMap<String, String>,
    pub model_selection: Option<ModelSelection>,
    pub runtime_mode: Option<RuntimeMode>,
    pub interaction_mode: Option<InteractionMode>,
}

impl ThreadRuns {
    /// Applies one stream item; returns true when anything the composer shows changed.
    pub fn apply(&mut self, item: &Value) -> bool {
        match item.get("kind").and_then(Value::as_str) {
            Some("snapshot") => {
                let projection = &item["projection"];
                *self = Self {
                    loaded: true,
                    ..Self::default()
                };
                self.apply_thread(&projection["thread"]);
                for run in rows(&projection["runs"]) {
                    self.upsert_run(run);
                }
                for message in rows(&projection["messages"]) {
                    self.upsert_message(message);
                }
                true
            }
            Some("event") => {
                let event = &item["event"];
                let payload = &event["payload"];
                match event.get("type").and_then(Value::as_str) {
                    Some("run.created" | "run.updated") => self.upsert_run(payload),
                    Some("message.updated") => self.upsert_message(payload),
                    Some("thread.metadata-updated" | "thread.updated") => {
                        self.apply_thread(payload.get("thread").unwrap_or(payload))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn apply_thread(&mut self, thread: &Value) -> bool {
        let before = (
            self.model_selection.clone(),
            self.runtime_mode,
            self.interaction_mode,
        );
        if let Some(selection) = thread
            .get("modelSelection")
            .and_then(ModelSelection::from_json)
        {
            self.model_selection = Some(selection);
        }
        if let Some(mode) = thread
            .get("runtimeMode")
            .and_then(Value::as_str)
            .and_then(RuntimeMode::parse)
        {
            self.runtime_mode = Some(mode);
        }
        if let Some(mode) = thread
            .get("interactionMode")
            .and_then(Value::as_str)
            .and_then(InteractionMode::parse)
        {
            self.interaction_mode = Some(mode);
        }
        before
            != (
                self.model_selection.clone(),
                self.runtime_mode,
                self.interaction_mode,
            )
    }

    fn upsert_run(&mut self, value: &Value) -> bool {
        let Some(run) = Run::from_json(value) else {
            return false;
        };
        let changed = self.runs.get(&run.id) != Some(&run);
        self.runs.insert(run.id.clone(), run);
        changed
    }

    fn upsert_message(&mut self, value: &Value) -> bool {
        if value.get("role").and_then(Value::as_str) != Some("user") {
            return false;
        }
        let (Some(id), Some(text)) = (
            value.get("id").and_then(Value::as_str),
            value.get("text").and_then(Value::as_str),
        ) else {
            return false;
        };
        self.user_texts.insert(id.into(), text.into()) != Some(text.into())
    }

    /// The newest run that owns the turn.
    pub fn active_run(&self) -> Option<&Run> {
        self.runs
            .values()
            .filter(|run| run.is_active())
            .max_by_key(|run| run.ordinal)
    }

    pub fn running(&self) -> bool {
        self.active_run().is_some()
    }

    /// Queued runs in send order, each with its message text.
    pub fn queued(&self) -> Vec<QueuedRun> {
        let mut queued: Vec<_> = self
            .runs
            .values()
            .filter(|run| run.status == "queued")
            .collect();
        queued.sort_by_key(|run| (run.queue_position.unwrap_or(u64::MAX), run.ordinal));
        queued
            .into_iter()
            .map(|run| QueuedRun {
                run_id: run.id.clone(),
                text: run
                    .user_message_id
                    .as_ref()
                    .and_then(|id| self.user_texts.get(id))
                    .cloned()
                    .unwrap_or_default(),
                held: run.queue_held,
            })
            .collect()
    }

    pub fn run_status(&self, run_id: &str) -> Option<&str> {
        self.runs.get(run_id).map(|run| run.status.as_str())
    }
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(id: &str, ordinal: u64, status: &str, queue: Option<u64>, message: &str) -> Value {
        json!({"id": id, "ordinal": ordinal, "status": status, "queuePosition": queue,
               "userMessageId": message})
    }

    fn event(kind: &str, payload: Value) -> Value {
        json!({"kind": "event", "event": {"type": kind, "payload": payload}})
    }

    #[test]
    fn tracks_the_active_run_and_the_queue() {
        let mut runs = ThreadRuns::default();
        assert!(runs.apply(&json!({"kind": "snapshot", "projection": {
            "thread": {"modelSelection": {"instanceId": "devReplay", "model": "showcase"},
                       "runtimeMode": "full-access", "interactionMode": "plan"},
            "runs": [run("r1", 1, "running", None, "m1")],
            "messages": [{"id": "m1", "role": "user", "text": "first"}],
        }})));
        assert!(runs.loaded && runs.running());
        assert_eq!(runs.active_run().unwrap().id, "r1");
        assert_eq!(runs.interaction_mode, Some(InteractionMode::Plan));
        assert_eq!(runs.model_selection.as_ref().unwrap().model, "showcase");

        assert!(runs.apply(&event("run.created", run("r3", 3, "queued", Some(2), "m3"))));
        assert!(runs.apply(&event("run.created", run("r2", 2, "queued", Some(1), "m2"))));
        assert!(runs.apply(&event(
            "message.updated",
            json!({"id": "m2", "role": "user", "text": "second"})
        )));
        assert!(!runs.apply(&event(
            "message.updated",
            json!({"id": "a", "role": "assistant", "text": "hi"})
        )));
        let queued = runs.queued();
        assert_eq!(
            queued
                .iter()
                .map(|q| (q.run_id.as_str(), q.text.as_str()))
                .collect::<Vec<_>>(),
            [("r2", "second"), ("r3", "")]
        );

        assert!(runs.apply(&event(
            "run.updated",
            run("r1", 1, "interrupted", None, "m1")
        )));
        assert!(!runs.running());
        assert!(runs.apply(&event("run.updated", run("r2", 2, "starting", None, "m2"))));
        assert_eq!(runs.active_run().unwrap().id, "r2");
        assert_eq!(runs.queued().len(), 1);
        assert!(!runs.apply(&event("run.updated", run("r2", 2, "starting", None, "m2"))));
        assert!(!runs.apply(&json!({"kind": "synchronized"})));
    }
}
