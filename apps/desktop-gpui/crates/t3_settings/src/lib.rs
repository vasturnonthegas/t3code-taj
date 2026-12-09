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

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FocusHandle, Global, IntoElement, KeyBinding, Render, Subscription, Task,
    WeakEntity, Window, actions, div,
};
use serde_json::{Value, json};
use t3_client::Error;
use t3_protocol::Rpc as _;
use t3_protocol::methods::{ServerGetSettings, ServerUpdateSettings};
use t3_state::{AppState, ConnectionStatus, Route};

pub use fields::Page;
use fields::{Change, Field};

const ORCHESTRATOR_ENSURE: &str = "orchestrator.ensure";

actions!(settings, [OpenSettings, CloseSettings]);

const KEY_CONTEXT: &str = "Settings";
/// Web defaults: `mod+,` opens settings, Escape returns to where the user was.
pub const OPEN_KEYS: &str = "cmd-,";
pub const CLOSE_KEYS: &str = "escape";

#[derive(Default)]
struct Views(Vec<WeakEntity<SettingsView>>);

impl Global for Views {}

/// Registers the settings keys and applies the saved appearance at startup. A `--theme` flag on
/// the command line wins over the saved appearance.
pub fn init(cx: &mut App) {
    // `cmd-,` itself is bound app-wide by `t3_app`'s keymap (`tern::OpenSettings`).
    cx.bind_keys([KeyBinding::new(
        CLOSE_KEYS,
        CloseSettings,
        Some(KEY_CONTEXT),
    )]);
    cx.on_action(|_: &OpenSettings, cx| {
        let view = cx
            .try_global::<Views>()
            .and_then(|views| views.0.iter().rev().find_map(WeakEntity::upgrade));
        if let Some(view) = view {
            view.update(cx, |view, cx| view.open(cx));
        }
    });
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
    /// The settings last seen in `AppState::server_config`, to notice server pushes.
    seen_settings: Option<Value>,
    /// Provider `enabled` flags written but not yet reported back by the server.
    enabled_overlay: HashMap<String, bool>,
    /// Settings is on screen and connected; entering it re-reads the settings.
    visible: bool,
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
    /// The route Settings was opened from; closing returns there.
    return_to: Route,
    shown: bool,
    focus: FocusHandle,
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
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.follow_route(window, cx);
                this.sync(cx);
            }),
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
            seen_settings: None,
            enabled_overlay: HashMap::new(),
            visible: false,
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
            return_to: Route::Empty,
            shown: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        let weak = cx.entity().downgrade();
        cx.default_global::<Views>().0.push(weak);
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

    /// Opens Settings over the current route.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.navigate(Route::Settings, cx));
    }

    /// Closes the open worker picker, else leaves Settings for the route it was opened from.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.worker_picker_open {
            self.worker_picker_open = false;
            cx.notify();
            return;
        }
        let route = self.return_to.clone();
        self.state.update(cx, |state, cx| {
            if state.route == Route::Settings {
                state.navigate(route, cx);
            }
        });
    }

    /// Remembers where Settings was opened from, and takes focus on entry so its keys work.
    fn follow_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let route = self.state.read(cx).route.clone();
        let entering = route == Route::Settings && !self.shown;
        self.shown = route == Route::Settings;
        if !self.shown {
            self.return_to = route;
        } else if entering {
            window.focus(&self.focus, cx);
        }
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
        self.state.read(cx).server_config.clone()
    }

    fn providers(&self, cx: &App) -> Vec<providers::Provider> {
        let mut list = self
            .state
            .read(cx)
            .server_config
            .as_ref()
            .map(providers::parse)
            .unwrap_or_default();
        for provider in &mut list {
            if let Some(&enabled) = self.enabled_overlay.get(&provider.instance_id) {
                provider.enabled = enabled;
            }
        }
        list
    }

    /// Follows `AppState`: re-reads settings on entering the page and takes server pushes.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let visible = app.route == Route::Settings && app.connection == ConnectionStatus::Connected;
        let config = app.server_config.as_ref();
        let pushed = config
            .and_then(|c| c.get("settings"))
            .filter(|s| s.is_object())
            .cloned();
        let reported: HashMap<String, bool> = config
            .map(providers::parse)
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.instance_id, p.enabled))
            .collect();
        self.enabled_overlay
            .retain(|id, enabled| reported.get(id) != Some(enabled));
        if visible && !self.visible {
            self.fetch(cx);
        }
        self.visible = visible;
        if pushed != self.seen_settings {
            self.seen_settings = pushed.clone();
            if let Some(settings) = pushed.filter(|_| self.in_flight == 0) {
                self.apply_settings(settings, cx);
            }
        }
        if visible {
            cx.notify();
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
        self.enabled_overlay
            .insert(provider.instance_id.clone(), enabled);
        let failure = format!(
            "Could not {} {}",
            if enabled { "enable" } else { "disable" },
            provider.display_name
        );
        let instance_id = provider.instance_id.clone();
        let undo: RollBack = Box::new(move |this: &mut Self| {
            this.enabled_overlay.remove(&instance_id);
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

fn describe(error: &Error) -> String {
    match error {
        Error::Closed => "Not connected to a server.".into(),
        Error::Disconnected => "The connection dropped before the server answered.".into(),
        other => other.to_string(),
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CloseSettings, _, cx| this.close(cx)))
            // The search box takes Escape to clear itself; once it is empty, Escape leaves.
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.query.is_empty() {
                    this.close(cx);
                }
            }))
            .child(pages::render(self, window, cx))
    }
}
