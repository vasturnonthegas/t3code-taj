//! Settings (lane U-settings): a nav + search shell over General, Appearance, Chat, Providers,
//! Orchestrator and About.
//!
//! The server is the source of truth (R3 decision 10): settings are read with `server.getSettings`,
//! kept live from `subscribeServerConfig` while the page is open, and written with minimal
//! `server.updateSettings` patches, applied optimistically and rolled back with an error banner
//! when the server refuses. Appearance is client-side, as on the web ([`appearance`]).

pub mod appearance;
pub mod fields;
mod pages;
pub mod providers;

use std::path::PathBuf;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, IntoElement, Render, Subscription, Task, Window};
use serde_json::{Value, json};
use t3_client::Error;
use t3_protocol::Rpc as _;
use t3_protocol::methods::{ServerGetSettings, ServerUpdateSettings};
use t3_state::{AppState, ConnectionStatus, Route};

pub use fields::Page;
use fields::{Change, Field};

const ORCHESTRATOR_ENSURE: &str = "orchestrator.ensure";

/// Applies the saved appearance at startup. A `--theme` flag on the command line wins.
pub fn init(cx: &mut App) {
    if std::env::args().any(|arg| arg == "--theme") {
        return;
    }
    if let Some(mode) = appearance::path().and_then(|path| appearance::load(&path)) {
        t3_ui::set_theme_mode(mode, cx);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrchestratorPhase {
    /// No orchestrator thread is configured.
    None,
    Exists(String),
    Creating,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Load {
    Idle,
    Loading,
    Failed(String),
}

pub struct SettingsView {
    state: Entity<AppState>,
    page: Page,
    search: Entity<InputState>,
    query: String,
    /// Server settings, with optimistic edits applied.
    settings: Option<Value>,
    /// The settings as the server last confirmed them; failed writes roll back to these.
    confirmed: Option<Value>,
    /// This view's copy of the server config (providers), live while the page is open.
    config: Option<Value>,
    load: Load,
    error: Option<String>,
    in_flight: usize,
    selected_provider: Option<String>,
    host: Option<String>,
    runtime_mode: &'static str,
    creating: bool,
    create_error: Option<String>,
    worker_picker_open: bool,
    appearance_file: Option<PathBuf>,
    live: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search settings")
                .clean_on_escape()
        });
        let subscriptions = vec![
            cx.observe(&state, |this, _, cx| this.sync(cx)),
            cx.subscribe(&search, |this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = input.read(cx).value().trim().to_owned();
                    cx.notify();
                }
            }),
        ];
        let mut this = Self {
            state,
            page: Page::General,
            search,
            query: String::new(),
            settings: None,
            confirmed: None,
            config: None,
            load: Load::Idle,
            error: None,
            in_flight: 0,
            selected_provider: None,
            host: None,
            runtime_mode: "full-access",
            creating: false,
            create_error: None,
            worker_picker_open: false,
            appearance_file: appearance::path(),
            live: None,
            _subscriptions: subscriptions,
        };
        this.sync(cx);
        this
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn settings(&self) -> Option<&Value> {
        self.settings.as_ref()
    }

    /// The error banner's text, if one is showing.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Where the theme choice is saved; `None` keeps it in memory only.
    pub fn set_appearance_file(&mut self, path: Option<PathBuf>) {
        self.appearance_file = path;
    }

    pub fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.selected_provider = None;
        self.worker_picker_open = false;
        if !self.query.is_empty() {
            self.query.clear();
            self.search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Replaces the settings snapshot, as `server.getSettings` or a server push does.
    pub fn apply_settings(&mut self, settings: Value, cx: &mut Context<Self>) {
        if settings.is_object() {
            self.confirmed = Some(settings.clone());
            self.settings = Some(settings);
            self.load = Load::Idle;
            cx.notify();
        }
    }

    /// Replaces this view's server config (providers), as a `subscribeServerConfig` snapshot does.
    pub fn apply_config(&mut self, config: Value, cx: &mut Context<Self>) {
        if self.in_flight == 0
            && let Some(settings) = config.get("settings").filter(|s| s.is_object())
        {
            self.settings = Some(settings.clone());
            self.confirmed = Some(settings.clone());
        }
        self.config = Some(config);
        cx.notify();
    }

    pub fn orchestrator_phase(&self) -> OrchestratorPhase {
        if self.creating {
            return OrchestratorPhase::Creating;
        }
        if let Some(error) = &self.create_error {
            return OrchestratorPhase::Error(error.clone());
        }
        match self
            .settings
            .as_ref()
            .and_then(|s| fields::get_path(s, &["orchestrator", "threadId"]))
            .and_then(Value::as_str)
        {
            Some(id) => OrchestratorPhase::Exists(id.to_owned()),
            None => OrchestratorPhase::None,
        }
    }

    fn config(&self, cx: &App) -> Option<Value> {
        self.config
            .clone()
            .or_else(|| self.state.read(cx).server_config.clone())
    }

    fn providers(&self, cx: &App) -> Vec<providers::Provider> {
        self.config(cx)
            .map(|config| providers::parse(&config))
            .unwrap_or_default()
    }

    /// Keeps a live config stream open only while Settings is on screen and connected.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let wanted = app.route == Route::Settings && app.connection == ConnectionStatus::Connected;
        if !wanted {
            self.live = None;
            return;
        }
        if self.live.is_some() {
            return;
        }
        let Some(client) = app.client().cloned() else {
            return;
        };
        self.fetch(cx);
        let subscription = client.subscribe_server_config();
        self.live = Some(cx.spawn(async move |this, cx| {
            while let Some(item) = subscription.next_item().await {
                let Ok(item) = item else { continue };
                if this
                    .update(cx, |this, cx| this.on_config_item(item, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn on_config_item(&mut self, item: Value, cx: &mut Context<Self>) {
        match item.get("type").and_then(Value::as_str) {
            Some("snapshot") => {
                if let Some(config) = item.get("config") {
                    self.apply_config(config.clone(), cx);
                }
            }
            Some("providerStatuses") => {
                if let (Some(config), Some(list)) =
                    (self.config.as_mut(), item.pointer("/payload/providers"))
                {
                    config["providers"] = list.clone();
                    cx.notify();
                }
            }
            Some("settingsUpdated") if self.in_flight == 0 => {
                if let Some(settings) = item.pointer("/payload/settings") {
                    self.apply_settings(settings.clone(), cx);
                }
            }
            Some("settingsPatched") if self.in_flight == 0 => self.fetch(cx),
            _ => {}
        }
    }

    /// Reads the settings with `server.getSettings`.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.state.read(cx).client() else {
            self.load = Load::Failed("Not connected to a server.".into());
            cx.notify();
            return;
        };
        if self.settings.is_none() {
            self.load = Load::Loading;
        }
        let call = cx.background_spawn(client.call(ServerGetSettings::TAG, json!({})));
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| match result {
                Ok(settings) if this.in_flight == 0 => this.apply_settings(settings, cx),
                Ok(_) => {}
                Err(error) => {
                    this.load = Load::Failed(error.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Applies `changes` now and sends them as one minimal patch, with an optional provider
    /// instance mutation. On failure the changed values roll back and `failure` heads the banner.
    fn write(
        &mut self,
        changes: Vec<Change>,
        mutation: Option<Value>,
        failure: String,
        on_fail: Option<RollBack>,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.settings.as_mut() else {
            return;
        };
        let patch = fields::build_patch(settings, &changes);
        if patch.is_none() && mutation.is_none() {
            return;
        }
        let undo: Vec<Change> = changes
            .into_iter()
            .map(|(path, value)| {
                fields::set_path(settings, &path, value.clone());
                (path, value)
            })
            .collect();
        self.error = None;
        let mut payload = json!({"patch": patch.unwrap_or_else(|| json!({}))});
        if let Some(mutation) = mutation {
            payload["providerInstanceMutation"] = mutation;
        }
        let call = match self.state.read(cx).client() {
            Some(client) => cx.background_spawn(client.call(ServerUpdateSettings::TAG, payload)),
            None => Task::ready(Err(Error::Closed)),
        };
        self.in_flight += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.in_flight -= 1;
                match result {
                    Ok(settings) if settings.is_object() => {
                        this.confirmed = Some(settings.clone());
                        this.settings = Some(settings);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if let Some(settings) = this.settings.as_mut() {
                            for (path, sent) in undo {
                                if fields::get_path(settings, &path) == Some(&sent) {
                                    let confirmed = this
                                        .confirmed
                                        .as_ref()
                                        .and_then(|c| fields::get_path(c, &path))
                                        .cloned()
                                        .unwrap_or(Value::Null);
                                    fields::set_path(settings, &path, confirmed);
                                }
                            }
                        }
                        if let Some(on_fail) = on_fail {
                            on_fail(this);
                        }
                        this.error = Some(format!("{failure}: {}", describe(&error)));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_field(&mut self, field: &'static Field, value: Value, cx: &mut Context<Self>) {
        if field.key == fields::THEME_KEY {
            if let Some(mode) = value.as_str().and_then(appearance::parse_mode) {
                self.set_theme(mode, cx);
            }
            return;
        }
        let failure = format!("Could not save \u{201c}{}\u{201d}", field.label);
        self.write(vec![(vec![field.key], value)], None, failure, None, cx);
    }

    fn set_theme(&mut self, mode: t3_ui::ThemeMode, cx: &mut Context<Self>) {
        t3_ui::set_theme_mode(mode, cx);
        if let Some(path) = self.appearance_file.clone() {
            let save = cx.background_spawn(async move { appearance::save(&path, mode) });
            cx.spawn(async move |this, cx| {
                if let Err(error) = save.await {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Could not save the theme: {error}"));
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn set_provider_enabled(
        &mut self,
        provider: &providers::Provider,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        let mutation = providers::set_enabled_mutation(settings, provider, enabled);
        if self.config.is_none() {
            self.config = self.state.read(cx).server_config.clone();
        }
        set_provider_flag(self.config.as_mut(), &provider.instance_id, enabled);
        let failure = format!(
            "Could not {} {}",
            if enabled { "enable" } else { "disable" },
            provider.display_name
        );
        let instance_id = provider.instance_id.clone();
        let undo: RollBack = Box::new(move |this: &mut Self| {
            set_provider_flag(this.config.as_mut(), &instance_id, !enabled);
        });
        self.write(vec![], Some(mutation), failure, Some(undo), cx);
    }

    fn create_orchestrator(&mut self, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        let providers = self.providers(cx);
        let settings = self.settings.clone().unwrap_or(Value::Null);
        let selection = self
            .host
            .as_ref()
            .and_then(|id| providers.iter().find(|p| &p.instance_id == id))
            .and_then(|p| {
                let model = p.default_model(&settings)?;
                Some(json!({"instanceId": p.instance_id, "model": model.slug}))
            });
        let mut payload = json!({"runtimeMode": self.runtime_mode});
        if let Some(selection) = selection {
            payload["modelSelection"] = selection;
        }
        let call = match self.state.read(cx).client() {
            Some(client) => cx.background_spawn(client.call(ORCHESTRATOR_ENSURE, payload)),
            None => Task::ready(Err(Error::Closed)),
        };
        self.creating = true;
        self.create_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.creating = false;
                match result {
                    Ok(answer) => {
                        if let (Some(settings), Some(id)) =
                            (this.settings.as_mut(), answer.get("threadId").cloned())
                        {
                            fields::set_path(settings, &["orchestrator", "threadId"], id);
                        }
                    }
                    Err(error) => this.create_error = Some(describe(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove_orchestrator(&mut self, cx: &mut Context<Self>) {
        self.create_error = None;
        self.write(
            vec![(vec!["orchestrator", "threadId"], Value::Null)],
            None,
            "Could not remove the orchestrator".into(),
            None,
            cx,
        );
    }

    fn set_worker_model(&mut self, selection: Value, cx: &mut Context<Self>) {
        self.worker_picker_open = false;
        self.write(
            vec![(vec!["orchestrator", "workerModelSelection"], selection)],
            None,
            "Could not save the worker model".into(),
            None,
            cx,
        );
    }
}

type RollBack = Box<dyn FnOnce(&mut SettingsView)>;

fn set_provider_flag(config: Option<&mut Value>, instance_id: &str, enabled: bool) {
    let rows = config
        .and_then(|config| config.get_mut("providers"))
        .and_then(Value::as_array_mut);
    for row in rows.into_iter().flatten() {
        if row.get("instanceId").and_then(Value::as_str) == Some(instance_id) {
            row["enabled"] = Value::Bool(enabled);
        }
    }
}

fn describe(error: &Error) -> String {
    match error {
        Error::Closed => "Not connected to a server.".into(),
        Error::Disconnected => "The connection dropped before the server answered.".into(),
        other => other.to_string(),
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        pages::render(self, window, cx)
    }
}
