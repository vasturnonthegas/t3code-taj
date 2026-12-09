//! GPUI-side app state: the bridge between `t3_client` (tokio, no UI) and the view crates.
//!
//! One `Entity<AppState>` per window. View crates read it and call its methods; only this crate
//! talks to `t3_client`. The placeholder types below are replaced by `t3_protocol` types in W1.

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_client as _;

use gpui_kit::{App, AppContext as _, Context, Entity};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Nothing selected: empty state in the main area.
    Empty,
    Thread(ThreadId),
    Orchestrator,
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Idle,
    StartingServer,
    Connecting,
    Connected,
    Reconnecting { attempt: u32 },
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct ThreadSummary {
    pub id: ThreadId,
    pub project_id: Option<ProjectId>,
    pub title: String,
}

pub struct AppState {
    pub connection: ConnectionStatus,
    pub route: Route,
    pub projects: Vec<ProjectSummary>,
    pub threads: Vec<ThreadSummary>,
}

impl AppState {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            connection: ConnectionStatus::Idle,
            route: Route::Empty,
            projects: Vec::new(),
            threads: Vec::new(),
        }
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.route != route {
            self.route = route;
            cx.notify();
        }
    }

    pub fn set_connection(&mut self, connection: ConnectionStatus, cx: &mut Context<Self>) {
        self.connection = connection;
        cx.notify();
    }

    /// Snapshot for `t3-drive state`. Keep keys stable; QA scripts wait on them.
    pub fn to_json(&self) -> Value {
        let route = match &self.route {
            Route::Empty => json!({"kind": "empty"}),
            Route::Thread(id) => json!({"kind": "thread", "threadId": id.0}),
            Route::Orchestrator => json!({"kind": "orchestrator"}),
            Route::Settings => json!({"kind": "settings"}),
        };
        json!({
            "connection": format!("{:?}", self.connection),
            "route": route,
            "projectCount": self.projects.len(),
            "threadCount": self.threads.len(),
        })
    }
}

pub fn new_app_state(cx: &mut App) -> Entity<AppState> {
    cx.new(AppState::new)
}
