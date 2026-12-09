//! GPUI-side app state: the bridge between `t3_client` (tokio, no UI) and the view crates.
//!
//! One `Entity<AppState>` per window. View crates read it and call its methods; only this crate
//! talks to `t3_client`. The client runs on its own tokio runtime thread; its streams are
//! `async_channel`s, so GPUI tasks (`cx.spawn`) await them without blocking the main thread.
//! Stream items stay `serde_json::Value` until `t3_protocol`'s generated types land.

mod shell;

use std::time::Duration;

use gpui_kit::{App, AppContext as _, Context, Entity, Task};
use serde_json::{Value, json};
use t3_client::{Client, ConnectionState, Credentials, Error, StreamItem, Subscription};

pub use shell::apply_shell_item;

/// Wait before reopening an app-level stream (shell, server config) the server ended.
const REOPEN_DELAY: Duration = Duration::from_secs(1);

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
    Reconnecting { attempt: u32, error: String },
    Failed(String),
}

impl ConnectionStatus {
    fn from_client(state: &ConnectionState) -> Self {
        match state {
            ConnectionState::Connecting => Self::Connecting,
            ConnectionState::Connected => Self::Connected,
            ConnectionState::Reconnecting { attempt, error } => Self::Reconnecting {
                attempt: *attempt,
                error: error.clone(),
            },
            ConnectionState::Failed(error) => Self::Failed(error.clone()),
            ConnectionState::Closed => Self::Idle,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Idle => json!({"status": "idle"}),
            Self::StartingServer => json!({"status": "startingServer"}),
            Self::Connecting => json!({"status": "connecting"}),
            Self::Connected => json!({"status": "connected"}),
            Self::Reconnecting { attempt, error } => {
                json!({"status": "reconnecting", "attempt": attempt, "error": error})
            }
            Self::Failed(error) => json!({"status": "failed", "error": error}),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub title: String,
    /// The full shell row as the server sent it.
    pub row: Value,
}

#[derive(Clone, Debug)]
pub struct ThreadSummary {
    pub id: ThreadId,
    pub project_id: Option<ProjectId>,
    pub title: String,
    /// The full shell row as the server sent it.
    pub row: Value,
}

pub struct AppState {
    pub connection: ConnectionStatus,
    pub route: Route,
    pub projects: Vec<ProjectSummary>,
    /// Active (not archived) threads, newest change first.
    pub threads: Vec<ThreadSummary>,
    /// The `subscribeServerConfig` snapshot's `config`, with later settings, provider and
    /// keybinding events applied.
    pub server_config: Option<Value>,
    backend: Option<Backend>,
}

/// The client, the runtime thread it runs on, and the GPUI tasks that mirror its streams.
struct Backend {
    client: Client,
    http_base: url::Url,
    runtime: Option<tokio::runtime::Runtime>,
    _tasks: Vec<Task<()>>,
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.client.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl AppState {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            connection: ConnectionStatus::Idle,
            route: Route::Empty,
            projects: Vec::new(),
            threads: Vec::new(),
            server_config: None,
            backend: None,
        }
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.route != route {
            self.route = route;
            cx.notify();
        }
    }

    pub fn set_connection(&mut self, connection: ConnectionStatus, cx: &mut Context<Self>) {
        if self.connection != connection {
            self.connection = connection;
            cx.notify();
        }
    }

    /// Connects to a server (replacing any current connection) and keeps `connection`,
    /// `projects`, `threads` and `server_config` current.
    pub fn connect(&mut self, credentials: Credentials, cx: &mut Context<Self>) {
        self.backend = None;
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("t3-client")
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                let status = ConnectionStatus::Failed(format!("client runtime: {error}"));
                self.set_connection(status, cx);
                return;
            }
        };
        let http_base = credentials.http_base.clone();
        let client = Client::connect_on(runtime.handle(), credentials);
        self.set_connection(ConnectionStatus::Connecting, cx);
        let tasks = vec![
            watch_connection(&client, cx),
            mirror_stream(&client, cx, Client::subscribe_shell, |state, item, cx| {
                if apply_shell_item(&mut state.projects, &mut state.threads, &item) {
                    cx.notify();
                }
            }),
            mirror_stream(
                &client,
                cx,
                Client::subscribe_server_config,
                |state, item, cx| {
                    if apply_server_config_item(&mut state.server_config, &item) {
                        cx.notify();
                    }
                },
            ),
        ];
        self.backend = Some(Backend {
            client,
            http_base,
            runtime: Some(runtime),
            _tasks: tasks,
        });
    }

    /// Closes the connection and clears server data.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.backend = None;
        self.projects.clear();
        self.threads.clear();
        self.server_config = None;
        self.connection = ConnectionStatus::Idle;
        cx.notify();
    }

    /// Drops the socket and reconnects now; streams resume from their cursors.
    pub fn reconnect(&self) {
        if let Some(client) = self.client() {
            client.reconnect();
        }
    }

    /// The connected server's HTTP origin (e.g. for attachment upload).
    pub fn http_base(&self) -> Option<&url::Url> {
        self.backend.as_ref().map(|backend| &backend.http_base)
    }

    /// The raw client, for RPCs without a helper here (`call`, `subscribe`).
    pub fn client(&self) -> Option<&Client> {
        self.backend.as_ref().map(|backend| &backend.client)
    }

    /// Sends one `orchestration.dispatchCommand`; resolves to the server's `{sequence}`.
    pub fn dispatch(&self, command: Value, cx: &mut Context<Self>) -> Task<Result<Value, Error>> {
        let Some(client) = self.client() else {
            return Task::ready(Err(Error::Closed));
        };
        cx.background_spawn(client.dispatch_command(command))
    }

    /// Opens a thread stream. Dropping the returned subscription closes it.
    pub fn open_thread(&self, thread_id: ThreadId) -> Option<ThreadSubscription> {
        let inner = self.client()?.subscribe_thread(&thread_id.0);
        Some(ThreadSubscription { thread_id, inner })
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
            "connection": self.connection.to_json(),
            "route": route,
            "projectCount": self.projects.len(),
            "threadCount": self.threads.len(),
            "serverConfigLoaded": self.server_config.is_some(),
        })
    }
}

/// One thread's raw `subscribeThread` items: a snapshot, then events (R2 §4). After a reconnect
/// it resumes from its cursor; it ends after an `Err` item.
pub struct ThreadSubscription {
    pub thread_id: ThreadId,
    inner: Subscription,
}

impl ThreadSubscription {
    pub async fn next(&self) -> Option<StreamItem> {
        self.inner.next_item().await
    }

    /// Delivers every item to `view` on the main thread. Dropping the task closes the stream.
    pub fn forward<V: 'static>(
        self,
        cx: &mut Context<V>,
        mut on_item: impl FnMut(&mut V, StreamItem, &mut Context<V>) + 'static,
    ) -> Task<()> {
        cx.spawn(async move |view, cx| {
            while let Some(item) = self.next().await {
                if view.update(cx, |view, cx| on_item(view, item, cx)).is_err() {
                    break;
                }
            }
        })
    }
}

fn watch_connection(client: &Client, cx: &mut Context<AppState>) -> Task<()> {
    let mut states = client.state();
    cx.spawn(async move |this, cx| {
        loop {
            let status = ConnectionStatus::from_client(&states.borrow_and_update());
            if this
                .update(cx, |state, cx| state.set_connection(status, cx))
                .is_err()
                || states.changed().await.is_err()
            {
                break;
            }
        }
    })
}

/// Keeps an app-level stream open for the client's lifetime, reopening it if the server ends it.
fn mirror_stream(
    client: &Client,
    cx: &mut Context<AppState>,
    open: fn(&Client) -> Subscription,
    mut apply: impl FnMut(&mut AppState, Value, &mut Context<AppState>) + 'static,
) -> Task<()> {
    let client = client.clone();
    let mut subscription = open(&client);
    cx.spawn(async move |this, cx| {
        loop {
            while let Some(item) = subscription.next_item().await {
                match item {
                    Ok(value) => {
                        if this
                            .update(cx, |state, cx| apply(state, value, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(Error::Closed) => return,
                    Err(error) => tracing::warn!("stream ended: {error}"),
                }
            }
            if *client.state().borrow() == ConnectionState::Closed {
                return;
            }
            cx.background_executor().timer(REOPEN_DELAY).await;
            subscription = open(&client);
        }
    })
}

/// Applies one `subscribeServerConfig` item. The client never opts into compact, sparse or
/// delta forms, so updates carry whole values. Returns whether the config changed.
fn apply_server_config_item(config: &mut Option<Value>, item: &Value) -> bool {
    let payload = item.get("payload");
    let field = |key: &str| payload.and_then(|payload| payload.get(key)).cloned();
    let updates: Vec<(&str, Option<Value>)> = match item.get("type").and_then(Value::as_str) {
        Some("snapshot") => {
            *config = item.get("config").cloned();
            return true;
        }
        Some("settingsUpdated") => vec![("settings", field("settings"))],
        Some("providerStatuses") => vec![("providers", field("providers"))],
        Some("keybindingsUpdated") => vec![
            ("keybindings", field("keybindings")),
            ("issues", field("issues")),
        ],
        _ => return false,
    };
    let Some(Value::Object(config)) = config.as_mut() else {
        return false;
    };
    let mut changed = false;
    for (key, value) in updates {
        if let Some(value) = value
            && config.get(key) != Some(&value)
        {
            config.insert(key.into(), value);
            changed = true;
        }
    }
    changed
}

pub fn new_app_state(cx: &mut App) -> Entity<AppState> {
    cx.new(AppState::new)
}

#[cfg(test)]
mod tests {
    use super::apply_server_config_item;
    use serde_json::json;

    #[test]
    fn server_config_updates_replace_whole_fields() {
        let mut config = None;
        let snapshot =
            json!({"type": "snapshot", "config": {"settings": {"a": 1}, "providers": []}});
        assert!(apply_server_config_item(&mut config, &snapshot));
        let settings = json!({"type": "settingsUpdated", "payload": {"settings": {"a": 2}}});
        assert!(apply_server_config_item(&mut config, &settings));
        assert!(!apply_server_config_item(&mut config, &settings));
        let providers =
            json!({"type": "providerStatuses", "payload": {"providers": [{"instanceId": "x"}]}});
        assert!(apply_server_config_item(&mut config, &providers));
        assert!(!apply_server_config_item(
            &mut config,
            &json!({"type": "hostPressureUpdated"})
        ));
        assert_eq!(
            config,
            Some(json!({"settings": {"a": 2}, "providers": [{"instanceId": "x"}]}))
        );
    }
}
