//! OS notifications for threads that finish or start waiting on the owner, and the dock badge
//! (the "Needs you" count). Ported from the web's `ThreadNotificationCoordinator`: a thread is
//! announced only on a change seen live (never for what the first snapshot already shows), and
//! only while no Tern window has focus.

use std::collections::HashMap;

use gpui_kit::{App, Context, Entity, SharedString, SystemNotification};
use serde_json::{Value, json};
use t3_inbox::InboxStore;
use t3_state::AppState;
use t3_threads::model::{ThreadStatus, is_listed, thread_status};

use crate::prefs;

/// Most recent alerts kept for `t3-drive state`.
const HISTORY: usize = 20;
pub const THREAD_TAG_PREFIX: &str = "thread:";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    /// Set while the thread waits on its owner or has failed; changes per request or run.
    pub attention: Option<String>,
    /// The latest run id once it completed (not stopped by the user).
    pub completion: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Completed,
    Approval,
    Input,
    Request,
    Failed,
    Limited,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Completed => "Thread completed",
            Kind::Approval => "Approval needed",
            Kind::Input => "Input needed",
            Kind::Request => "Guest request",
            Kind::Failed => "Thread failed",
            Kind::Limited => "Usage limit reached",
        }
    }
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

pub fn signals(row: &Value) -> (Signals, Option<Kind>) {
    let status = thread_status(row);
    let kind = match status {
        ThreadStatus::Approval => Some(Kind::Approval),
        ThreadStatus::Input => Some(Kind::Input),
        ThreadStatus::Request => Some(Kind::Request),
        ThreadStatus::Failed => Some(Kind::Failed),
        ThreadStatus::Limited => Some(Kind::Limited),
        _ => None,
    };
    let run = text(row, "latestRunId").unwrap_or_default();
    let attention = kind.map(|_| {
        let request = row
            .get("pendingRuntimeRequest")
            .and_then(|request| text(request, "id"));
        match request {
            Some(request) => format!("{}:{request}", status.key()),
            None => format!("{run}:{}", status.key()),
        }
    });
    let finished = matches!(text(row, "status"), Some("idle" | "completed"));
    let stopped = row
        .get("latestRunStopRequested")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let completion = (finished && !run.is_empty() && !stopped).then(|| run.to_owned());
    let kind = kind.or(completion.as_ref().map(|_| Kind::Completed));
    (
        Signals {
            attention,
            completion,
        },
        kind,
    )
}

/// What changed between two observations of one thread that is worth announcing.
pub fn announce(prior: &Signals, next: &Signals, kind: Option<Kind>) -> Option<Kind> {
    if next.attention.is_some() && next.attention != prior.attention {
        return kind;
    }
    if next.completion.is_some() && next.completion != prior.completion {
        return Some(Kind::Completed);
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub thread_id: String,
    pub kind: Kind,
    pub title: String,
    pub body: String,
    /// Posted to the OS; otherwise why not.
    pub outcome: &'static str,
}

pub struct Alerts {
    state: Entity<AppState>,
    store: Entity<InboxStore>,
    seen: HashMap<String, Signals>,
    enabled: bool,
    badge: usize,
    history: Vec<Alert>,
    /// False in tests: no OS calls.
    platform: bool,
}

impl Alerts {
    pub fn new(state: Entity<AppState>, platform: bool, cx: &mut Context<Self>) -> Self {
        let store = t3_inbox::store(&state, cx);
        cx.observe(&state, |this, _, cx| this.observe_threads(cx))
            .detach();
        cx.observe(&store, |this, _, cx| this.sync_badge(cx))
            .detach();
        let enabled = prefs::path().is_none_or(|path| prefs::load(&path).notifications);
        let mut this = Self {
            state,
            store,
            seen: HashMap::new(),
            enabled,
            badge: 0,
            history: Vec::new(),
            platform,
        };
        this.observe_threads(cx);
        this.sync_badge(cx);
        this
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.enabled = enabled;
        if let Some(path) = prefs::path() {
            let mut saved = prefs::load(&path);
            saved.notifications = enabled;
            if let Err(error) = prefs::save(&path, &saved) {
                tracing::warn!("saving {}: {error}", path.display());
            }
        }
        cx.notify();
    }

    pub fn badge(&self) -> usize {
        self.badge
    }

    pub fn history(&self) -> &[Alert] {
        &self.history
    }

    fn sync_badge(&mut self, cx: &mut Context<Self>) {
        let count = self.store.read(cx).count(cx);
        if count != self.badge {
            self.badge = count;
            if self.platform {
                crate::dock::set_badge(count);
            }
            cx.notify();
        }
    }

    fn observe_threads(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let mut next = HashMap::with_capacity(app.threads.len());
        let mut fresh = Vec::new();
        for thread in &app.threads {
            if !is_listed(&thread.row) {
                continue;
            }
            let (signals, kind) = signals(&thread.row);
            if let Some(prior) = self.seen.get(&thread.id.0)
                && let Some(kind) = announce(prior, &signals, kind)
            {
                fresh.push((thread.id.0.clone(), thread.title.clone(), kind));
            }
            next.insert(thread.id.0.clone(), signals);
        }
        self.seen = next;
        for (thread_id, title, kind) in fresh {
            self.post(thread_id, title, kind, cx);
        }
    }

    fn post(&mut self, thread_id: String, title: String, kind: Kind, cx: &mut Context<Self>) {
        let outcome = if !self.enabled {
            "disabled"
        } else if cx.active_window().is_some() {
            "focused"
        } else {
            if self.platform {
                cx.show_system_notification(SystemNotification {
                    tag: SharedString::from(format!("{THREAD_TAG_PREFIX}{thread_id}")),
                    title: kind.title().into(),
                    body: title.clone().into(),
                    actions: Vec::new(),
                });
            }
            "posted"
        };
        tracing::info!(
            thread_id,
            kind = kind.title(),
            outcome,
            "thread notification"
        );
        if self.history.len() == HISTORY {
            self.history.remove(0);
        }
        self.history.push(Alert {
            thread_id,
            kind,
            title: kind.title().into(),
            body: title,
            outcome,
        });
        cx.notify();
    }

    pub fn to_json(&self, cx: &App) -> Value {
        json!({
            "badge": self.badge,
            "dockLabel": self.platform.then(crate::dock::badge_label).flatten(),
            "needsYou": self.store.read(cx).count(cx),
            "notifications": self.enabled,
            "alerts": self.history.iter().map(|alert| json!({
                "threadId": alert.thread_id,
                "title": alert.title,
                "body": alert.body,
                "outcome": alert.outcome,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(extra: Value) -> Value {
        let mut row = json!({
            "id": "t1", "title": "Fix it", "status": "idle", "latestRunId": null,
            "pendingRuntimeRequest": null, "lineage": {"rootThreadId": "t1"},
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            row[key] = value.clone();
        }
        row
    }

    #[test]
    fn completion_announces_once_per_run() {
        let running = signals(&row(json!({"latestRunId": "r1", "status": "running"}))).0;
        let (done, kind) = signals(&row(json!({"latestRunId": "r1", "status": "completed"})));
        assert_eq!(announce(&running, &done, kind), Some(Kind::Completed));
        assert_eq!(announce(&done, &done, kind), None);
        let (next, kind) = signals(&row(json!({"latestRunId": "r2", "status": "idle"})));
        assert_eq!(announce(&done, &next, kind), Some(Kind::Completed));
    }

    #[test]
    fn a_stopped_run_is_quiet() {
        let running = signals(&row(json!({"latestRunId": "r1", "status": "running"}))).0;
        let (stopped, kind) = signals(&row(json!({
            "latestRunId": "r1", "status": "completed", "latestRunStopRequested": true,
        })));
        assert_eq!(announce(&running, &stopped, kind), None);
    }

    #[test]
    fn each_request_announces() {
        let running = signals(&row(json!({"latestRunId": "r1", "status": "running"}))).0;
        let request = |id: &str| {
            signals(&row(json!({
                "latestRunId": "r1", "status": "running",
                "pendingRuntimeRequest": {"id": id, "kind": "command_approval"},
            })))
        };
        let (first, kind) = request("q1");
        assert_eq!(announce(&running, &first, kind), Some(Kind::Approval));
        assert_eq!(announce(&first, &first, kind), None);
        let (second, kind) = request("q2");
        assert_eq!(announce(&first, &second, kind), Some(Kind::Approval));
        let (input, kind) = signals(&row(json!({
            "latestRunId": "r1", "status": "running",
            "pendingRuntimeRequest": {"id": "q3", "kind": "user_input"},
        })));
        assert_eq!(announce(&second, &input, kind), Some(Kind::Input));
    }

    #[test]
    fn idle_without_a_run_is_silent() {
        let (idle, kind) = signals(&row(json!({})));
        assert_eq!(idle, Signals::default());
        assert_eq!(announce(&Signals::default(), &idle, kind), None);
    }
}
