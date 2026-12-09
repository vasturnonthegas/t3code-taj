//! Per-thread row state that lives outside the rows, so it survives re-derivation and list
//! recycling (web: `TimelineWorkEntryRow.tsx:422–432`): which entries, turn folds, attempts and
//! tool groups are open, live command output, bodies fetched on demand, and request answers.
//!
//! Command output is subscribed only while its entry is open (R7 trap 4); omitted bodies
//! (`outputOmitted`, `textOmitted`, ...) are fetched once with `orchestration.getTurnItem` when
//! their entry opens (R7 trap 3).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, Entity, EventEmitter, Task};
use serde_json::{Value, json};
use t3_protocol::OrchestrationV2TurnItem as TurnItem;
use t3_state::{AppState, Route, ThreadId};

/// Output kept per command: the tail the server streams is bounded already; this caps memory.
const OUTPUT_CAP_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum RowHostEvent {
    /// Fold or tool-group state changed: derive rows again.
    Refold,
    /// Only these rows draw differently: bump their revisions.
    Rows(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommandOutput {
    pub text: String,
    pub truncated: bool,
    pub running: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Detail {
    Loading,
    Loaded(Arc<TurnItem>),
    Failed(String),
}

pub struct RowHost {
    state: Option<Entity<AppState>>,
    thread_id: String,
    pub expanded_entries: HashSet<String>,
    pub expanded_runs: HashSet<String>,
    pub expanded_attempts: HashSet<String>,
    pub expanded_groups: HashSet<String>,
    outputs: HashMap<String, CommandOutput>,
    output_tasks: HashMap<String, Task<()>>,
    details: HashMap<String, Detail>,
    responding: HashSet<String>,
    request_errors: HashMap<String, String>,
    versions: HashMap<String, u64>,
}

impl EventEmitter<RowHostEvent> for RowHost {}

impl RowHost {
    pub fn new(state: Option<Entity<AppState>>, thread_id: impl Into<String>) -> Self {
        Self {
            state,
            thread_id: thread_id.into(),
            expanded_entries: HashSet::new(),
            expanded_runs: HashSet::new(),
            expanded_attempts: HashSet::new(),
            expanded_groups: HashSet::new(),
            outputs: HashMap::new(),
            output_tasks: HashMap::new(),
            details: HashMap::new(),
            responding: HashSet::new(),
            request_errors: HashMap::new(),
            versions: HashMap::new(),
        }
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// Bumped whenever a row's host-held state changes; part of the row's revision.
    pub fn version(&self, row_id: &str) -> u64 {
        self.versions.get(row_id).copied().unwrap_or(0)
    }

    fn touch(&mut self, row_id: &str, cx: &mut Context<Self>) {
        *self.versions.entry(row_id.to_owned()).or_default() += 1;
        cx.emit(RowHostEvent::Rows(vec![row_id.to_owned()]));
        cx.notify();
    }

    pub fn is_open(&self, entry_id: &str) -> bool {
        self.expanded_entries.contains(entry_id)
    }

    pub fn output(&self, item_id: &str) -> Option<&CommandOutput> {
        self.outputs.get(item_id)
    }

    /// Holds an output subscription for `item_id`; tests check that only open rows do.
    pub fn is_streaming_output(&self, item_id: &str) -> bool {
        self.output_tasks.contains_key(item_id)
    }

    pub fn output_subscriptions(&self) -> usize {
        self.output_tasks.len()
    }

    pub fn detail(&self, item_id: &str) -> Option<&Detail> {
        self.details.get(item_id)
    }

    /// The fetched item when one replaced an omitted body, else `item`.
    pub fn resolved<'a>(&'a self, item: &'a TurnItem) -> &'a TurnItem {
        use t3_chat_model::TurnItemExt as _;
        match self.details.get(item.id().as_str()) {
            Some(Detail::Loaded(full)) => full,
            _ => item,
        }
    }

    pub fn is_responding(&self, request_id: &str) -> bool {
        self.responding.contains(request_id)
    }

    pub fn request_error(&self, request_id: &str) -> Option<&str> {
        self.request_errors.get(request_id).map(String::as_str)
    }

    /// Opens or closes one entry's inspector inside row `row_id`. Opening a command starts its
    /// output stream; opening an item with an omitted body fetches it.
    pub fn toggle_entry(
        &mut self,
        row_id: &str,
        entry_id: &str,
        item: Option<&TurnItem>,
        cx: &mut Context<Self>,
    ) {
        let open = !self.expanded_entries.remove(entry_id);
        if open {
            self.expanded_entries.insert(entry_id.to_owned());
        }
        if let Some(item) = item {
            self.sync_item(row_id, item, open, cx);
        }
        self.touch(row_id, cx);
    }

    fn sync_item(&mut self, row_id: &str, item: &TurnItem, open: bool, cx: &mut Context<Self>) {
        use t3_chat_model::TurnItemExt as _;
        let item_id = item.id().as_str().to_owned();
        if !open {
            self.output_tasks.remove(&item_id);
            return;
        }
        if body_omitted(item) && !self.details.contains_key(&item_id) {
            self.fetch_detail(row_id, &item_id, cx);
        }
        if let TurnItem::CommandExecution(command) = item {
            let live = matches!(
                command.status,
                t3_protocol::OrchestrationV2TurnItemStatus::Running
                    | t3_protocol::OrchestrationV2TurnItemStatus::Pending
                    | t3_protocol::OrchestrationV2TurnItemStatus::Waiting
            );
            if live {
                self.stream_output(row_id, &item_id, cx);
            }
        }
    }

    fn stream_output(&mut self, row_id: &str, item_id: &str, cx: &mut Context<Self>) {
        if self.output_tasks.contains_key(item_id) {
            return;
        }
        let Some(state) = self.state.clone() else {
            return;
        };
        let Some(subscription) = state
            .read(cx)
            .client()
            .map(|client| client.subscribe_command_output(&self.thread_id, item_id))
        else {
            return;
        };
        let (row_id, item_key) = (row_id.to_owned(), item_id.to_owned());
        let task = cx.spawn(async move |this, cx| {
            while let Some(frame) = subscription.next_item().await {
                let done = this
                    .update(cx, |this, cx| {
                        this.apply_output(&row_id, &item_key, frame, cx)
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
            this.update(cx, |this, _| this.output_tasks.remove(&item_key))
                .ok();
        });
        self.output_tasks.insert(item_id.to_owned(), task);
    }

    /// Applies one `subscribeCommandOutput` frame; returns true once the stream is finished.
    pub fn apply_output(
        &mut self,
        row_id: &str,
        item_id: &str,
        frame: Result<Value, impl std::fmt::Display>,
        cx: &mut Context<Self>,
    ) -> bool {
        let output = self.outputs.entry(item_id.to_owned()).or_default();
        let done = match frame {
            Ok(frame) => {
                let text = frame["text"].as_str().unwrap_or_default();
                if frame["kind"] == "replace" {
                    output.text.clear();
                }
                output.text.push_str(text);
                if output.text.len() > OUTPUT_CAP_BYTES {
                    let mut cut = output.text.len() - OUTPUT_CAP_BYTES;
                    while !output.text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    output.text.drain(..cut);
                    output.truncated = true;
                }
                output.truncated |= frame["truncated"].as_bool().unwrap_or(false);
                output.running = frame["running"].as_bool().unwrap_or(false);
                output.error = None;
                !output.running
            }
            Err(error) => {
                output.error = Some(error.to_string());
                output.running = false;
                true
            }
        };
        self.touch(row_id, cx);
        done
    }

    fn fetch_detail(&mut self, row_id: &str, item_id: &str, cx: &mut Context<Self>) {
        let Some(call) = self.state.as_ref().and_then(|state| {
            state.read(cx).client().map(|client| {
                client.call(
                    "orchestration.getTurnItem",
                    json!({"threadId": self.thread_id, "itemId": item_id}),
                )
            })
        }) else {
            return;
        };
        self.details.insert(item_id.to_owned(), Detail::Loading);
        let (row_id, item_id) = (row_id.to_owned(), item_id.to_owned());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(call).await;
            this.update(cx, |this, cx| {
                let detail = match result {
                    Ok(value) => match serde_json::from_value::<TurnItem>(value["item"].clone()) {
                        Ok(item) => Detail::Loaded(Arc::new(item)),
                        Err(_) => Detail::Failed("Details are no longer available".into()),
                    },
                    Err(error) => Detail::Failed(error.to_string()),
                };
                this.details.insert(item_id, detail);
                this.touch(&row_id, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_turn_fold(&mut self, run_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.expanded_runs, run_id);
        cx.emit(RowHostEvent::Refold);
        cx.notify();
    }

    pub fn toggle_attempt_fold(&mut self, attempt_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.expanded_attempts, attempt_id);
        cx.emit(RowHostEvent::Refold);
        cx.notify();
    }

    pub fn toggle_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.expanded_groups, group_id);
        cx.emit(RowHostEvent::Refold);
        cx.notify();
    }

    pub fn can_act(&self) -> bool {
        self.state.is_some()
    }

    pub fn open_thread(&self, thread_id: &str, cx: &mut Context<Self>) {
        if let Some(state) = &self.state {
            let route = Route::Thread(ThreadId(thread_id.to_owned()));
            state.update(cx, |state, cx| state.navigate(route, cx));
        }
    }

    /// Answers an approval with `decision` (`accept`, `acceptForSession`, `decline`, `cancel`).
    pub fn respond_approval(
        &mut self,
        row_id: &str,
        request_id: &str,
        decision: &str,
        cx: &mut Context<Self>,
    ) {
        self.respond(
            row_id,
            request_id,
            json!({"type": "runtime-request.respond", "threadId": self.thread_id,
                "requestId": request_id, "decision": decision}),
            cx,
        );
    }

    /// Dismisses a pending question so the user can answer in a message instead.
    pub fn dismiss_question(&mut self, row_id: &str, request_id: &str, cx: &mut Context<Self>) {
        self.respond(
            row_id,
            request_id,
            json!({"type": "thread.user-input.dismiss", "threadId": self.thread_id,
                "requestId": request_id}),
            cx,
        );
    }

    fn respond(&mut self, row_id: &str, request_id: &str, command: Value, cx: &mut Context<Self>) {
        let Some(state) = self.state.clone() else {
            return;
        };
        if !self.responding.insert(request_id.to_owned()) {
            return;
        }
        self.request_errors.remove(request_id);
        let task = state.update(cx, |state, cx| state.dispatch(command, cx));
        let (row_key, request_id) = (row_id.to_owned(), request_id.to_owned());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.responding.remove(&request_id);
                if let Err(error) = result {
                    this.request_errors.insert(request_id, error.to_string());
                }
                this.touch(&row_key, cx);
            })
            .ok();
        })
        .detach();
        self.touch(row_id, cx);
    }
}

fn toggle(set: &mut HashSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

/// Whether the wire withheld a body this item draws when open.
pub fn body_omitted(item: &TurnItem) -> bool {
    match item {
        TurnItem::CommandExecution(c) => c.output_omitted == Some(true),
        TurnItem::DynamicTool(t) => t.output_omitted == Some(true),
        TurnItem::Reasoning(r) => r.text_omitted == Some(true),
        TurnItem::Subagent(s) => s.prompt_omitted == Some(true) || s.result_omitted == Some(true),
        TurnItem::Notification(n) => n.detail_truncated == Some(true),
        _ => false,
    }
}
