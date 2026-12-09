//! Pending requests across every loaded thread.
//!
//! The shell row's `pendingRuntimeRequest` says which threads wait on the owner (approvals,
//! questions, secret and link cards). Only those threads get a detail subscription, like the
//! web's child approvals (`threadRequests.ts:636`); it closes once the flag clears.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, Context, Entity, EntityId, Global, Task, WeakEntity};
use serde_json::Value;
use t3_state::{AppState, ConnectionStatus, Route, ThreadId};

use crate::commands::{self, Outgoing};
use crate::requests::{
    Approval, CardKind, PendingRequests, RequestCard, ThreadRequests, UserInput,
};

/// Wait before reopening a thread stream the server ended.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(2);

/// One thread's pending requests, as the inbox shows them.
#[derive(Clone, Debug)]
pub struct ThreadPending {
    pub thread_id: ThreadId,
    pub title: String,
    /// Set for subagent and side-chat threads: their approvals show in this parent.
    pub parent: Option<ThreadId>,
    pub requests: PendingRequests,
}

/// One row of the "Needs you" list.
#[derive(Clone, Debug, PartialEq)]
pub struct NeedsYouEntry {
    /// The thread that asked.
    pub thread_id: ThreadId,
    /// Where the owner answers it: the parent for a child's approval, else the thread itself.
    pub open: ThreadId,
    pub thread_title: String,
    pub parent_title: Option<String>,
    pub key: String,
    pub summary: String,
    pub kind: &'static str,
    pub created_at: String,
}

struct Watched {
    requests: ThreadRequests,
    _task: Task<()>,
}

pub struct InboxStore {
    state: Entity<AppState>,
    watched: HashMap<String, Watched>,
    /// Threads whose stream ended; they are reopened after [`RESUBSCRIBE_DELAY`].
    cooling: HashSet<String>,
    /// Request or card keys with an answer in flight.
    in_flight: HashSet<String>,
    errors: HashMap<String, String>,
    focused: Option<String>,
    capture: Option<Rc<RefCell<Vec<Outgoing>>>>,
}

#[derive(Default)]
struct Stores(HashMap<EntityId, WeakEntity<InboxStore>>);

impl Global for Stores {}

/// The inbox store for this app state, created on first use.
pub fn store(state: &Entity<AppState>, cx: &mut App) -> Entity<InboxStore> {
    let key = state.entity_id();
    if let Some(store) = cx
        .try_global::<Stores>()
        .and_then(|stores| stores.0.get(&key))
        .and_then(WeakEntity::upgrade)
    {
        return store;
    }
    let store = cx.new(|cx| InboxStore::new(state.clone(), cx));
    cx.default_global::<Stores>()
        .0
        .insert(key, store.downgrade());
    store
}

/// Request key for an approval or question (its runtime request id) or a card (its item id).
pub fn request_key(thread_id: &ThreadId, id: &str) -> String {
    format!("{}/{id}", thread_id.0)
}

impl InboxStore {
    fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, _, cx| this.sync(cx)).detach();
        let mut this = Self {
            state,
            watched: HashMap::new(),
            cooling: HashSet::new(),
            in_flight: HashSet::new(),
            errors: HashMap::new(),
            focused: None,
            capture: None,
        };
        this.sync(cx);
        this
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    /// Opens a stream for each thread that newly waits on the owner and closes the rest.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let wanted: HashSet<String> = app
            .threads
            .iter()
            .filter(|thread| waits_on_owner(&thread.row))
            .map(|thread| thread.id.0.clone())
            .collect();
        let before = self.watched.len();
        self.watched.retain(|id, _| wanted.contains(id));
        let mut changed = self.watched.len() != before;
        let opening: Vec<String> = wanted
            .into_iter()
            .filter(|id| !self.watched.contains_key(id) && !self.cooling.contains(id))
            .collect();
        for id in opening {
            let Some(subscription) = self.state.read(cx).open_thread(ThreadId(id.clone())) else {
                break;
            };
            let thread = id.clone();
            let task = cx.spawn(async move |this, cx| {
                while let Some(item) = subscription.next().await {
                    let Ok(item) = item else { break };
                    let applied = this.update(cx, |this, cx| {
                        if let Some(watched) = this.watched.get_mut(&thread)
                            && watched.requests.apply(&item)
                        {
                            this.settle(cx);
                        }
                    });
                    if applied.is_err() {
                        return;
                    }
                }
                this.update(cx, |this, cx| this.stream_ended(&thread, cx))
                    .ok();
            });
            self.watched.insert(
                id.clone(),
                Watched {
                    requests: ThreadRequests::new(id),
                    _task: task,
                },
            );
            changed = true;
        }
        if changed {
            self.settle(cx);
        }
    }

    fn stream_ended(&mut self, thread: &str, cx: &mut Context<Self>) {
        if self.watched.remove(thread).is_none() {
            return;
        }
        self.cooling.insert(thread.to_owned());
        let thread = thread.to_owned();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESUBSCRIBE_DELAY).await;
            this.update(cx, |this, cx| {
                this.cooling.remove(&thread);
                this.sync(cx);
            })
            .ok();
        })
        .detach();
        self.settle(cx);
    }

    /// Drops in-flight marks, errors and focus for requests that are no longer pending.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let live: HashSet<String> = self
            .threads(cx)
            .iter()
            .flat_map(|thread| {
                let requests = &thread.requests;
                requests
                    .approvals
                    .iter()
                    .map(|a| a.request_id.as_str())
                    .chain(requests.user_inputs.iter().map(|q| q.request_id.as_str()))
                    .chain(requests.cards.iter().map(|c| c.item_id.as_str()))
                    .map(|id| request_key(&thread.thread_id, id))
                    .collect::<Vec<_>>()
            })
            .collect();
        self.in_flight.retain(|key| live.contains(key));
        self.errors.retain(|key, _| live.contains(key));
        if self.focused.as_ref().is_some_and(|key| !live.contains(key)) {
            self.focused = None;
        }
        cx.notify();
    }

    /// Feeds a stream item for `thread_id` as if its subscription delivered it (tests and fixtures).
    pub fn apply_item(&mut self, thread_id: &ThreadId, item: &Value, cx: &mut Context<Self>) {
        let watched = self
            .watched
            .entry(thread_id.0.clone())
            .or_insert_with(|| Watched {
                requests: ThreadRequests::new(thread_id.0.clone()),
                _task: Task::ready(()),
            });
        if watched.requests.apply(item) {
            self.settle(cx);
        }
    }

    /// Every watched thread with something pending, oldest request first.
    pub fn threads(&self, cx: &App) -> Vec<ThreadPending> {
        let app = self.state.read(cx);
        let mut out: Vec<ThreadPending> = self
            .watched
            .iter()
            .filter_map(|(id, watched)| {
                let requests = watched.requests.pending();
                if requests.is_empty() {
                    return None;
                }
                let row = app.threads.iter().find(|thread| &thread.id.0 == id);
                Some(ThreadPending {
                    thread_id: ThreadId(id.clone()),
                    title: row.map(|row| row.title.clone()).unwrap_or_default(),
                    parent: row.and_then(|row| child_parent(&row.row)),
                    requests,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            (oldest(&a.requests), &a.thread_id.0).cmp(&(oldest(&b.requests), &b.thread_id.0))
        });
        out
    }

    /// The open thread's own requests, if it has any.
    pub fn for_thread(&self, thread_id: &ThreadId, cx: &App) -> Option<ThreadPending> {
        self.threads(cx)
            .into_iter()
            .find(|thread| &thread.thread_id == thread_id)
    }

    /// Pending approvals of `parent`'s subagents and side chats (`ChildThreadApprovals.tsx:60`).
    pub fn child_approvals(&self, parent: &ThreadId, cx: &App) -> Vec<(ThreadPending, Approval)> {
        self.threads(cx)
            .into_iter()
            .filter(|thread| thread.parent.as_ref() == Some(parent))
            .flat_map(|thread| {
                thread
                    .requests
                    .approvals
                    .clone()
                    .into_iter()
                    .map(move |approval| (thread.clone(), approval))
            })
            .collect()
    }

    /// Every pending request across threads, oldest first.
    pub fn needs_you(&self, cx: &App) -> Vec<NeedsYouEntry> {
        let threads = self.threads(cx);
        let title_of = |id: &ThreadId| {
            self.state
                .read(cx)
                .threads
                .iter()
                .find(|thread| &thread.id == id)
                .map(|thread| thread.title.clone())
        };
        let mut entries = Vec::new();
        for thread in &threads {
            let parent_title = thread.parent.as_ref().and_then(title_of);
            let entry =
                |id: &str, summary: String, kind: &'static str, created: &str, open: bool| {
                    NeedsYouEntry {
                        thread_id: thread.thread_id.clone(),
                        open: match (&thread.parent, open) {
                            (Some(parent), true) => parent.clone(),
                            _ => thread.thread_id.clone(),
                        },
                        thread_title: thread.title.clone(),
                        parent_title: parent_title.clone(),
                        key: request_key(&thread.thread_id, id),
                        summary,
                        kind,
                        created_at: created.to_owned(),
                    }
                };
            for approval in &thread.requests.approvals {
                entries.push(entry(
                    &approval.request_id,
                    approval_summary(approval),
                    "Approval",
                    &approval.created_at,
                    true,
                ));
            }
            for input in &thread.requests.user_inputs {
                entries.push(entry(
                    &input.request_id,
                    question_summary(input),
                    "Question",
                    &input.created_at,
                    false,
                ));
            }
            for card in &thread.requests.cards {
                entries.push(entry(
                    &card.item_id,
                    card.title.clone(),
                    "Request",
                    &card.created_at,
                    false,
                ));
            }
        }
        entries.sort_by(|a, b| (&a.created_at, &a.key).cmp(&(&b.created_at, &b.key)));
        entries
    }

    pub fn count(&self, cx: &App) -> usize {
        self.threads(cx)
            .iter()
            .map(|thread| thread.requests.len())
            .sum()
    }

    /// Why answers are disabled right now, if they are.
    pub fn blocked_reason(&self, cx: &App) -> Option<&'static str> {
        match self.state.read(cx).connection {
            ConnectionStatus::Connected => None,
            ConnectionStatus::Reconnecting { .. } => Some("Reconnecting to the server…"),
            _ => Some("Not connected to the server."),
        }
    }

    pub fn in_flight(&self, key: &str) -> bool {
        self.in_flight.contains(key)
    }

    pub fn error(&self, key: &str) -> Option<&str> {
        self.errors.get(key).map(String::as_str)
    }

    pub fn focused(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    /// Opens `entry`'s thread and marks its card to be shown first.
    pub fn jump(&mut self, entry: &NeedsYouEntry, cx: &mut Context<Self>) {
        self.focused = Some(entry.key.clone());
        let route = Route::Thread(entry.open.clone());
        self.state.update(cx, |state, cx| state.navigate(route, cx));
        cx.notify();
    }

    pub fn respond_approval(
        &mut self,
        thread_id: &ThreadId,
        approval: &Approval,
        decision: &str,
        cx: &mut Context<Self>,
    ) {
        let key = request_key(thread_id, &approval.request_id);
        let out = commands::approve(&thread_id.0, &approval.request_id, decision);
        self.send(key, out, cx);
    }

    /// Sends the answers when every required question has one; returns whether it sent.
    pub fn submit_answers(
        &mut self,
        thread_id: &ThreadId,
        input: &UserInput,
        drafts: &HashMap<String, crate::answers::Draft>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(answers) = crate::answers::build(&input.questions, drafts) else {
            return false;
        };
        let key = request_key(thread_id, &input.request_id);
        let out = commands::answer(&thread_id.0, &input.request_id, answers);
        self.send(key, out, cx)
    }

    pub fn dismiss(&mut self, thread_id: &ThreadId, input: &UserInput, cx: &mut Context<Self>) {
        if !input.dismissible {
            return;
        }
        let key = request_key(thread_id, &input.request_id);
        let out = commands::dismiss(&thread_id.0, &input.request_id);
        self.send(key, out, cx);
    }

    pub fn decline_card(
        &mut self,
        thread_id: &ThreadId,
        card: &RequestCard,
        cx: &mut Context<Self>,
    ) {
        let Some(out) = commands::decline_card(card.kind, &thread_id.0, &card.item_id) else {
            return;
        };
        let key = request_key(thread_id, &card.item_id);
        self.send(key, out, cx);
    }

    /// Sends once per request: a second click while one is in flight does nothing.
    fn send(&mut self, key: String, out: Outgoing, cx: &mut Context<Self>) -> bool {
        if self.in_flight.contains(&key)
            || self.blocked_reason(cx).is_some() && self.capture.is_none()
        {
            return false;
        }
        self.in_flight.insert(key.clone());
        self.errors.remove(&key);
        cx.notify();
        if let Some(capture) = &self.capture {
            capture.borrow_mut().push(out);
            return true;
        }
        let sent = match out {
            Outgoing::Dispatch(command) => self
                .state
                .update(cx, |state, cx| state.dispatch(command, cx)),
            Outgoing::Rpc { tag, payload } => match self.state.read(cx).client() {
                Some(client) => cx.background_spawn(client.call(tag, payload)),
                None => Task::ready(Err(t3_client::Error::Closed)),
            },
        };
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            this.update(cx, |this, cx| {
                // Success leaves the mark until the server's update removes the request.
                if let Err(error) = result {
                    this.in_flight.remove(&key);
                    this.errors
                        .insert(key, format!("Could not send the answer: {error}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }

    /// Records outgoing requests instead of sending them (tests).
    #[doc(hidden)]
    pub fn capture_outgoing(&mut self) -> Rc<RefCell<Vec<Outgoing>>> {
        self.capture.get_or_insert_with(Default::default).clone()
    }
}

/// Whether a shell row says the thread waits on its owner (`models.ts:399-405`).
pub fn waits_on_owner(row: &Value) -> bool {
    let Some(request) = row.get("pendingRuntimeRequest").filter(|r| !r.is_null()) else {
        return false;
    };
    !matches!(
        request.get("kind").and_then(Value::as_str),
        Some("auth_refresh" | "dynamic_tool_call")
    )
}

/// The parent of a subagent or side-chat thread (`threadShell.ts:684-690`).
fn child_parent(row: &Value) -> Option<ThreadId> {
    let lineage = row.get("lineage")?;
    let parent = lineage.get("parentThreadId")?.as_str()?;
    let child = lineage.get("relationshipToParent").and_then(Value::as_str) == Some("subagent")
        || lineage.get("sideChat").and_then(Value::as_bool) == Some(true);
    child.then(|| ThreadId(parent.to_owned()))
}

fn oldest(requests: &PendingRequests) -> &str {
    requests
        .approvals
        .iter()
        .map(|a| a.created_at.as_str())
        .chain(requests.user_inputs.iter().map(|q| q.created_at.as_str()))
        .chain(requests.cards.iter().map(|c| c.created_at.as_str()))
        .min()
        .unwrap_or("")
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "command" => "Command approval",
        "file-change" => "File change approval",
        "file-read" => "File read approval",
        "permission" => "App permission approval",
        "mcp-elicitation" => "App access approval",
        _ => "Approval",
    }
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(160).collect())
}

pub fn approval_summary(approval: &Approval) -> String {
    if approval.push_hooks.is_some() {
        return "Run this repository's push hooks?".into();
    }
    approval
        .detail
        .as_deref()
        .and_then(first_line)
        .unwrap_or_else(|| kind_label(&approval.kind).into())
}

fn question_summary(input: &UserInput) -> String {
    let first = input
        .questions
        .first()
        .and_then(|q| first_line(&q.question))
        .unwrap_or_else(|| "The agent has a question".into());
    match input.questions.len() {
        0 | 1 => first,
        n => format!("{first} (+{} more)", n - 1),
    }
}

/// Card kinds Tern can only show, not answer.
pub fn card_actionable(kind: CardKind) -> bool {
    kind != CardKind::Secret
}
