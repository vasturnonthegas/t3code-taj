use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Escape, Input, InputEvent, InputState, MoveDown, MoveUp, Textarea, TextareaState,
};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, IntoElement, Render,
    SharedString, Task, Window, div, px,
};
use serde_json::Value;
use t3_state::{AppState, ProjectId, Route, ThreadId};

use crate::KEY_CONTEXT;
use crate::catalog::{
    Catalog, InteractionMode, ModelSelection, OptionKind, RuntimeMode, compatible_runtime_mode,
};
use crate::dispatch::{
    self, DispatchInput, DispatchMode, LaunchInput, OutgoingMessage, SendInput, SubmitIntent,
};
use crate::draft::{
    ClientCommand, Draft, DraftKey, DraftStore, Paste, PastedText, PromptHistory, classify_paste,
    client_command,
};
use crate::runs::ThreadRuns;

mod jump_action {
    use gpui_kit as gpui;

    /// `mod+1..9` while the model menu is open picks the n-th listed model (web `modelPicker.jump.*`).
    #[derive(Clone, Debug, PartialEq, gpui::Action)]
    #[action(namespace = composer, no_json)]
    pub struct JumpToModel {
        pub index: usize,
    }
}

pub use jump_action::JumpToModel;

pub(crate) const MODEL_MENU_KEY_CONTEXT: &str = "ComposerModelMenu";

/// The model last picked in any composer; new-thread drafts start on it when no default is set
/// (web's sticky model selection).
#[derive(Default)]
struct LastPickedModel(Option<ModelSelection>);

impl gpui_kit::Global for LastPickedModel {}

gpui_kit::actions!(
    composer,
    [
        OpenModelPicker,
        OpenOptionsPicker,
        OpenRuntimePicker,
        ToggleInteractionMode,
        CloseMenu
    ]
);

/// How long Stop shows "Stopping…" while the run has not ended.
const STOP_PENDING_MAX: Duration = Duration::from_secs(10);
/// After a stop lands, Send and Stop ignore clicks this long, so a double click on Stop can
/// neither send nor interrupt the queued run that starts next.
const STOP_LANDED_CLICK_GUARD: Duration = Duration::from_millis(500);
const QUEUE_VISIBLE_ROWS: f32 = 3.;
const QUEUE_ROW_HEIGHT: f32 = 32.;

/// What the composer writes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerTarget {
    /// A thread route continues that thread; any other route drafts a new thread.
    FollowRoute,
    Thread(ThreadId),
    /// A new thread; with no project the composer asks for one before sending.
    NewThread {
        project_id: Option<ProjectId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerEvent {
    /// A first message created this thread.
    Launched(ThreadId),
    /// A message was accepted for this thread.
    Sent(ThreadId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Model,
    Options,
    Runtime,
    Project,
}

struct StopRequest {
    run_id: String,
    at: Instant,
}

pub struct ComposerView {
    state: Entity<AppState>,
    target: ComposerTarget,
    input: Entity<TextareaState>,
    model_search: Entity<InputState>,
    /// The draft the editor holds: the target it was loaded for.
    loaded: Option<DraftKey>,
    thread_id: Option<ThreadId>,
    project_id: Option<ProjectId>,
    attachments: Vec<PastedText>,
    pastes: usize,
    drafts: DraftStore,
    history: PromptHistory,
    recalled: Option<String>,
    runs: ThreadRuns,
    thread_stream: Option<Task<()>>,
    config: Option<Value>,
    catalog: Catalog,
    selection: Option<ModelSelection>,
    runtime_mode: Option<RuntimeMode>,
    interaction_mode: Option<InteractionMode>,
    menu: Option<Menu>,
    stop: Option<StopRequest>,
    stop_landed_at: Option<Instant>,
    editing_queued: Option<(String, Draft)>,
    in_flight: bool,
    notice: Option<SharedString>,
    /// A new thread's checkout (`orchestration.launchThread`'s `workspaceStrategy`), set by the
    /// branch toolbar.
    workspace_strategy: Option<Value>,
    _timers: Vec<Task<()>>,
}

impl EventEmitter<ComposerEvent> for ComposerView {}

impl ComposerView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_target(state, ComposerTarget::FollowRoute, window, cx)
    }

    pub fn with_target(
        state: Entity<AppState>,
        target: ComposerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .submit_on_enter(true)
                .placeholder("Ask for follow-up changes")
        });
        cx.subscribe_in(&input, window, Self::on_input_event)
            .detach();
        let model_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
        cx.subscribe_in(
            &model_search,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.jump_to_model(0, window, cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_in(&state, window, |this, _, window, cx| this.sync(window, cx))
            .detach();
        let mut this = Self {
            state,
            target,
            input,
            model_search,
            loaded: None,
            thread_id: None,
            project_id: None,
            workspace_strategy: None,
            attachments: Vec::new(),
            pastes: 0,
            drafts: DraftStore::default(),
            history: PromptHistory::default(),
            recalled: None,
            runs: ThreadRuns::default(),
            thread_stream: None,
            config: None,
            catalog: Catalog::default(),
            selection: None,
            runtime_mode: None,
            interaction_mode: None,
            menu: None,
            stop: None,
            stop_landed_at: None,
            editing_queued: None,
            in_flight: false,
            notice: None,
            _timers: Vec::new(),
        };
        this.sync(window, cx);
        this
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    pub fn target(&self) -> &ComposerTarget {
        &self.target
    }

    pub fn set_target(
        &mut self,
        target: ComposerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.target != target {
            self.target = target;
            self.sync(window, cx);
        }
    }

    /// The thread this composer currently writes to, if any.
    /// The project a new thread starts in.
    pub fn project_id(&self) -> Option<&ProjectId> {
        self.project_id.as_ref()
    }

    pub fn set_workspace_strategy(&mut self, strategy: Option<Value>) {
        self.workspace_strategy = strategy;
    }

    pub fn thread_id(&self) -> Option<&ThreadId> {
        self.thread_id.as_ref()
    }

    /// The editor state, for hosts that need the text-input handler (tests drive IME through it).
    pub fn editor(&self) -> &Entity<TextareaState> {
        &self.input
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Whether a send or launch is waiting for the server; Enter is ignored until it lands.
    pub fn sending(&self) -> bool {
        self.in_flight
    }

    /// Whether the thread has a turn running (Stop shows, sends queue or steer).
    pub fn running(&self) -> bool {
        self.runs.running()
    }

    /// Queued runs as `(run id, text)`, in send order.
    pub fn queued(&self) -> Vec<(String, String)> {
        self.runs
            .queued()
            .into_iter()
            .map(|q| (q.run_id, q.text))
            .collect()
    }

    pub fn selection(&self) -> Option<ModelSelection> {
        self.selection
            .clone()
            .or_else(|| self.runs.model_selection.clone())
            .or_else(|| self.catalog.initial_selection())
    }

    fn runtime_mode(&self) -> RuntimeMode {
        let mode = self
            .runtime_mode
            .or(self.runs.runtime_mode)
            .or(self.catalog.default_runtime_mode)
            .unwrap_or(RuntimeMode::FullAccess);
        let supported = self
            .selection()
            .and_then(|s| self.catalog.provider(&s.instance_id).cloned())
            .map(|p| p.runtime_modes)
            .unwrap_or_default();
        compatible_runtime_mode(mode, &supported).1
    }

    fn interaction_mode(&self) -> InteractionMode {
        self.interaction_mode
            .or(self.runs.interaction_mode)
            .unwrap_or_default()
    }

    /// Re-reads the route, the server config and the thread stream after `AppState` changes.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if state.server_config != self.config {
            self.config = state.server_config.clone();
            self.catalog = self
                .config
                .as_ref()
                .map(Catalog::from_config)
                .unwrap_or_default();
        }
        let (thread_id, project_id) = match &self.target {
            ComposerTarget::FollowRoute => match &state.route {
                Route::Thread(id) => (Some(id.clone()), None),
                _ => (None, self.project_id.clone()),
            },
            ComposerTarget::Thread(id) => (Some(id.clone()), None),
            ComposerTarget::NewThread { project_id } => {
                (None, project_id.clone().or(self.project_id.clone()))
            }
        };
        let project_id = project_id.or_else(|| match state.projects.as_slice() {
            [only] => Some(only.id.clone()),
            _ => None,
        });
        self.project_id = project_id;
        if thread_id != self.thread_id {
            self.thread_id = thread_id;
            self.runs = ThreadRuns::default();
            self.thread_stream = None;
            self.stop = None;
            self.selection = None;
            self.runtime_mode = None;
            self.interaction_mode = None;
            self.menu = None;
            self.notice = None;
        }
        if self.thread_stream.is_none()
            && let Some(id) = self.thread_id.clone()
            && let Some(subscription) = self.state.read(cx).open_thread(id)
        {
            self.thread_stream = Some(subscription.forward(cx, |this, item, cx| match item {
                Ok(item) => {
                    if this.runs.apply(&item) {
                        this.on_runs_changed(cx);
                    }
                }
                Err(error) => {
                    this.notice = Some(format!("Thread stream ended: {error}").into());
                    this.thread_stream = None;
                    cx.notify();
                }
            }));
        }
        self.seed_new_thread_selection(cx);
        self.load_draft(window, cx);
        cx.notify();
    }

    fn seed_new_thread_selection(&mut self, cx: &App) {
        if self.thread_id.is_some() || self.selection.is_some() {
            return;
        }
        let offered = |selection: &ModelSelection| {
            self.catalog
                .provider(&selection.instance_id)
                .is_some_and(|p| p.model(&selection.model).is_some())
        };
        if self.catalog.default_selection.as_ref().is_some_and(offered) {
            return;
        }
        if let Some(LastPickedModel(Some(last))) = cx.try_global::<LastPickedModel>()
            && offered(last)
        {
            self.selection = Some(last.clone());
        }
    }

    fn draft_key(&self) -> DraftKey {
        match &self.thread_id {
            Some(id) => DraftKey::Thread(id.0.clone()),
            None => DraftKey::NewThread,
        }
    }

    /// Swaps the editor's draft when the target changed.
    fn load_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.draft_key();
        if self.loaded.as_ref() == Some(&key) {
            return;
        }
        if let Some(previous) = self.loaded.take() {
            let draft = Draft {
                text: self.text(cx),
                attachments: std::mem::take(&mut self.attachments),
            };
            self.drafts.put(previous, draft);
        }
        let draft = self.drafts.take(&key);
        self.attachments = draft.attachments;
        self.editing_queued = None;
        self.history.reset();
        let placeholder = if self.thread_id.is_some() {
            "Ask for follow-up changes"
        } else {
            "Describe a task to start a new thread"
        };
        self.input.update(cx, |input, cx| {
            input.set_value(draft.text, window, cx);
            input.set_placeholder(placeholder, window, cx);
        });
        self.loaded = Some(key);
    }

    fn on_runs_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = &self.stop
            && self
                .runs
                .active_run()
                .is_none_or(|run| run.id != stop.run_id)
        {
            self.stop = None;
            self.stop_landed_at = Some(Instant::now());
        }
        if let Some((run_id, _)) = &self.editing_queued
            && self.runs.run_status(run_id) != Some("queued")
        {
            self.notice = Some("The queued message started before your edit was saved.".into());
        }
        cx.notify();
    }

    fn on_input_event(
        &mut self,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { secondary, shift } => {
                let composing = input.read(cx).is_composing();
                if let Some(intent) =
                    dispatch::submit_intent_for_enter(composing, *shift, *secondary, self.running())
                {
                    self.submit(intent, window, cx);
                }
            }
            InputEvent::Change => {
                if self
                    .recalled
                    .as_deref()
                    .is_some_and(|recalled| recalled != input.read(cx).value().as_ref())
                {
                    self.recalled = None;
                    self.history.reset();
                }
                if self.notice.is_some() {
                    self.notice = None;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn on_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let Some(text) = item.text() else {
            return false;
        };
        match classify_paste(&text, self.pastes + 1) {
            Paste::Inline => false,
            Paste::Attachment(attachment) => {
                self.pastes += 1;
                self.attachments.push(attachment);
                cx.notify();
                true
            }
        }
    }

    fn dispatch_mode(&self, alternate: bool) -> DispatchMode {
        dispatch::resolve_dispatch_mode(DispatchInput {
            running: self.running(),
            alternate_modifier: alternate,
            active_turn_default: None,
            can_steer: None,
        })
    }

    fn submit(&mut self, intent: SubmitIntent, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if self.editing_queued.is_none() && client_command(&text) == Some(ClientCommand::Model) {
            self.set_text("", window, cx);
            self.menu = None;
            self.toggle_menu(Menu::Model, window, cx);
            return;
        }
        if self.in_flight {
            return;
        }
        if let Some((run_id, previous)) = self.editing_queued.take() {
            self.save_queued_edit(run_id, text, previous, window, cx);
            return;
        }
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        if !self.attachments.is_empty() {
            self.notice = Some(
                "Large pastes can't be uploaded from this app yet. Insert them as text or remove them."
                    .into(),
            );
            cx.notify();
            return;
        }
        let Some(selection) = self.selection() else {
            self.notice = Some("No model is available. Check your providers in Settings.".into());
            cx.notify();
            return;
        };
        let message = OutgoingMessage {
            message_id: uuid::Uuid::new_v4().to_string(),
            text: text.clone(),
            attachments: Vec::new(),
        };
        let command_id = uuid::Uuid::new_v4().to_string();
        let Some(client) = self.state.read(cx).client().cloned() else {
            self.notice = Some("Not connected to a server.".into());
            cx.notify();
            return;
        };

        let (request, launched) = match &self.thread_id {
            Some(thread_id) => {
                let command = dispatch::build_send(&SendInput {
                    command_id,
                    thread_id: thread_id.0.clone(),
                    mode: self.dispatch_mode(intent == SubmitIntent::Alternate),
                    model_selection: Some(selection),
                    message,
                });
                (cx.background_spawn(client.dispatch_command(command)), None)
            }
            None => {
                let Some(project_id) = self.project_id.clone() else {
                    self.menu = Some(Menu::Project);
                    self.notice = Some("Choose a project for the new thread.".into());
                    cx.notify();
                    return;
                };
                let thread_id = ThreadId(uuid::Uuid::new_v4().to_string());
                let command = dispatch::build_launch(&LaunchInput {
                    command_id,
                    thread_id: thread_id.0.clone(),
                    project_id: project_id.0,
                    model_selection: selection,
                    runtime_mode: self.runtime_mode(),
                    interaction_mode: self.interaction_mode(),
                    workspace_strategy: self.workspace_strategy.clone(),
                    message,
                });
                (
                    cx.background_spawn(client.call("orchestration.launchThread", command)),
                    Some(thread_id),
                )
            }
        };

        self.in_flight = true;
        self.menu = None;
        self.history.push(&text);
        self.recalled = None;
        self.set_text("", window, cx);
        let sent_to = self.thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.in_flight = false;
                match result {
                    Ok(_) => {
                        if let Some(thread_id) = launched {
                            this.after_launch(thread_id, window, cx);
                        } else if let Some(thread_id) = sent_to {
                            cx.emit(ComposerEvent::Sent(thread_id));
                        }
                    }
                    Err(error) => {
                        if this.text(cx).is_empty() {
                            this.set_text(&text, window, cx);
                        }
                        this.notice = Some(format!("Could not send: {error}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn after_launch(&mut self, thread_id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::Launched(thread_id.clone()));
        match &self.target {
            ComposerTarget::FollowRoute => {
                let route = Route::Thread(thread_id);
                self.state.update(cx, |state, cx| state.navigate(route, cx));
            }
            _ => self.set_target(ComposerTarget::Thread(thread_id), window, cx),
        }
    }

    fn dispatch_command(&mut self, command: Value, failure: &'static str, cx: &mut Context<Self>) {
        let request = self
            .state
            .update(cx, |state, cx| state.dispatch(command, cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = request.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("{failure}: {error}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some(thread_id), Some(run)) = (&self.thread_id, self.runs.active_run()) else {
            return;
        };
        if self.stop_pending() || self.within_stop_landed_guard() {
            return;
        }
        let command = dispatch::build_interrupt(&thread_id.0, &run.id);
        self.stop = Some(StopRequest {
            run_id: run.id.clone(),
            at: Instant::now(),
        });
        self.dispatch_command(command, "Could not stop the run", cx);
        let timer = cx.background_executor().timer(STOP_PENDING_MAX);
        self._timers.push(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        cx.notify();
    }

    fn stop_pending(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| {
            stop.at.elapsed() < STOP_PENDING_MAX
                && self
                    .runs
                    .active_run()
                    .is_some_and(|run| run.id == stop.run_id)
        })
    }

    fn within_stop_landed_guard(&self) -> bool {
        self.stop_landed_at
            .is_some_and(|at| at.elapsed() < STOP_LANDED_CLICK_GUARD)
    }

    fn send_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.within_stop_landed_guard() {
            return;
        }
        self.submit(SubmitIntent::Foreground, window, cx);
    }

    fn queue_send_now(&mut self, run_id: String, cx: &mut Context<Self>) {
        let Some(thread_id) = self.thread_id.clone() else {
            return;
        };
        let command = match self.runs.active_run() {
            Some(active) => dispatch::build_promote_to_steer(&thread_id.0, &run_id, &active.id),
            None => dispatch::build_queued_run_start(&thread_id.0, &run_id),
        };
        self.dispatch_command(command, "Could not send the queued message", cx);
    }

    fn queue_remove(&mut self, run_id: String, cx: &mut Context<Self>) {
        let Some(thread_id) = self.thread_id.clone() else {
            return;
        };
        if self
            .editing_queued
            .as_ref()
            .is_some_and(|(editing, _)| *editing == run_id)
        {
            self.editing_queued = None;
        }
        let command = dispatch::build_queued_run_cancel(&thread_id.0, &run_id);
        self.dispatch_command(command, "Could not remove the queued message", cx);
    }

    fn queue_edit(
        &mut self,
        run_id: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = match self.editing_queued.take() {
            Some((_, previous)) => previous,
            None => Draft {
                text: self.text(cx),
                attachments: std::mem::take(&mut self.attachments),
            },
        };
        self.editing_queued = Some((run_id, previous));
        self.set_text(&text, window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn save_queued_edit(
        &mut self,
        run_id: String,
        text: String,
        previous: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread_id) = self.thread_id.clone()
            && !text.trim().is_empty()
        {
            let command = dispatch::build_queued_run_edit(&thread_id.0, &run_id, &text);
            self.dispatch_command(command, "Could not save the queued message", cx);
        }
        self.restore_draft(previous, window, cx);
    }

    fn cancel_queued_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, previous)) = self.editing_queued.take() {
            self.restore_draft(previous, window, cx);
        }
    }

    fn restore_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.attachments = draft.attachments;
        self.set_text(&draft.text, window, cx);
        cx.notify();
    }

    fn pick_model(
        &mut self,
        instance_id: String,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = ModelSelection {
            instance_id,
            model,
            options: Vec::new(),
        };
        cx.set_global(LastPickedModel(Some(selection.clone())));
        self.selection = Some(selection);
        self.menu = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn set_option(&mut self, id: String, value: Value, cx: &mut Context<Self>) {
        if let Some(mut selection) = self.selection() {
            selection.set_option(&id, value);
            self.selection = Some(selection);
            cx.notify();
        }
    }

    fn pick_runtime_mode(
        &mut self,
        mode: RuntimeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.runtime_mode = Some(mode);
        self.menu = None;
        if let Some(thread_id) = self.thread_id.clone() {
            let command = dispatch::build_runtime_mode_set(&thread_id.0, mode);
            self.dispatch_command(command, "Could not change permissions", cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn toggle_interaction_mode(
        &mut self,
        _: &ToggleInteractionMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self.interaction_mode().toggled();
        self.interaction_mode = Some(mode);
        if let Some(thread_id) = self.thread_id.clone() {
            let command = dispatch::build_interaction_mode_set(&thread_id.0, mode);
            self.dispatch_command(command, "Could not change the mode", cx);
        }
        cx.notify();
    }

    pub fn pick_project(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_id = Some(project_id.clone());
        if let ComposerTarget::NewThread { .. } = self.target {
            self.target = ComposerTarget::NewThread {
                project_id: Some(project_id),
            };
        }
        self.menu = None;
        self.notice = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(menu) {
            None
        } else {
            Some(menu)
        };
        // Keyboard focus follows the menu so Escape reaches it even when opened by a click.
        if self.menu == Some(Menu::Model) {
            self.model_search.update(cx, |search, cx| {
                search.set_value("", window, cx);
                search.focus(window, cx);
            });
        } else {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn open_model_picker(
        &mut self,
        _: &OpenModelPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_menu(Menu::Model, window, cx);
    }

    /// The models the open menu lists for the current search, in display order.
    fn listed_models(&self, cx: &App) -> Vec<(String, String)> {
        let query = self.model_search.read(cx).value();
        self.catalog
            .search(&query)
            .into_iter()
            .flat_map(|(provider, models)| {
                models
                    .into_iter()
                    .map(|model| (provider.instance_id.clone(), model.slug.clone()))
            })
            .collect()
    }

    fn jump_to_model(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Model) {
            return;
        }
        if let Some((instance, slug)) = self.listed_models(cx).into_iter().nth(index) {
            self.pick_model(instance, slug, window, cx);
        }
    }

    fn on_jump_to_model(
        &mut self,
        action: &JumpToModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.jump_to_model(action.index, window, cx);
    }

    fn open_options_picker(
        &mut self,
        _: &OpenOptionsPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .selection()
            .is_some_and(|s| !self.catalog.options_for(&s).is_empty())
        {
            self.toggle_menu(Menu::Options, window, cx);
        }
    }

    fn open_runtime_picker(
        &mut self,
        _: &OpenRuntimePicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_menu(Menu::Runtime, window, cx);
    }

    fn close_menu(&mut self, _: &CloseMenu, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.focus(window, cx);
        }
        cx.notify();
    }

    /// Escape closes an open menu or cancels a queued-message edit before the editor sees it.
    fn capture_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.stop_propagation();
            self.focus(window, cx);
            cx.notify();
        } else if self.editing_queued.is_some() {
            cx.stop_propagation();
            self.cancel_queued_edit(window, cx);
        }
    }

    /// ArrowUp in an empty composer (or while browsing) recalls earlier prompts.
    fn capture_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if !(text.is_empty() || self.history.is_browsing()) {
            return;
        }
        if let Some(prompt) = self.history.older(&text) {
            cx.stop_propagation();
            self.recalled = Some(prompt.clone());
            self.set_text(&prompt, window, cx);
        }
    }

    fn capture_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.history.is_browsing() {
            return;
        }
        if let Some(prompt) = self.history.newer() {
            cx.stop_propagation();
            self.recalled = self.history.is_browsing().then(|| prompt.clone());
            self.set_text(&prompt, window, cx);
        }
    }
}

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    let id: SharedString = id.into();
    Button::new(id.clone())
        .accessibility_id(id)
        .label(label)
        .small()
}

/// Menu rows: `Button` centers its label, so the text goes in a filling child instead.
fn menu_row(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    let (id, label): (SharedString, SharedString) = (id.into(), label.into());
    Button::new(id.clone())
        .accessibility_id(id)
        .accessibility_label(label.clone())
        .small()
        .w_full()
        .child(div().flex_1().min_w_0().text_ellipsis().child(label))
}

impl ComposerView {
    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu?;
        let theme = cx.theme();
        let panel = div()
            .id("composer.menu")
            .accessibility_id("composer.menu")
            .role(gpui_kit::Role::Menu)
            .aria_label(match menu {
                Menu::Model => "Model",
                Menu::Options => "Model options",
                Menu::Runtime => "Permissions",
                Menu::Project => "Project",
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground);
        let muted = theme.muted_foreground;
        let selection = self.selection();
        let body: Vec<AnyElement> = match menu {
            Menu::Model => {
                let mut rows = Vec::new();
                let results = self.catalog.search(&self.model_search.read(cx).value());
                if results.is_empty() {
                    rows.push(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(if self.catalog.providers.is_empty() {
                                "No models available yet."
                            } else {
                                "No models match."
                            })
                            .into_any_element(),
                    );
                }
                let mut listed = 0;
                for (provider, models) in results {
                    let heading = match &provider.account {
                        Some(account) => format!("{} · {account}", provider.display_name),
                        None => provider.display_name.clone(),
                    };
                    let status = if provider.ready {
                        ""
                    } else {
                        " (needs attention)"
                    };
                    rows.push(
                        div()
                            .pt_1()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{heading}{status}"))
                            .into_any_element(),
                    );
                    for model in models {
                        listed += 1;
                        let selected = selection.as_ref().is_some_and(|s| {
                            s.instance_id == provider.instance_id && s.model == model.slug
                        });
                        let (instance, slug) = (provider.instance_id.clone(), model.slug.clone());
                        let jump = (listed <= 9).then(|| {
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("⌘{listed}"))
                        });
                        rows.push(
                            menu_row(
                                format!("composer.model.{}.{}", provider.instance_id, model.slug),
                                model.name.clone(),
                            )
                            .children(jump)
                            .ghost()
                            .selected(selected)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_model(instance.clone(), slug.clone(), window, cx)
                            }))
                            .into_any_element(),
                        );
                    }
                }
                rows
            }
            Menu::Options => {
                let selection = selection.clone()?;
                self.catalog
                    .options_for(&selection)
                    .iter()
                    .map(|descriptor| {
                        let current = selection
                            .option(&descriptor.id)
                            .cloned()
                            .unwrap_or_else(|| descriptor.default_value());
                        let row = div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(div().w(px(96.)).text_sm().child(descriptor.label.clone()));
                        let row = match &descriptor.kind {
                            OptionKind::Select(choices) => {
                                row.children(choices.iter().map(|choice| {
                                    let (id, value) =
                                        (descriptor.id.clone(), Value::String(choice.id.clone()));
                                    button(
                                        format!("composer.option.{}.{}", descriptor.id, choice.id),
                                        choice.label.clone(),
                                    )
                                    .ghost()
                                    .selected(current == value)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_option(id.clone(), value.clone(), cx)
                                        },
                                    ))
                                }))
                            }
                            OptionKind::Boolean => {
                                let on = current == Value::Bool(true);
                                let id = descriptor.id.clone();
                                row.child(
                                    button(
                                        format!("composer.option.{}", descriptor.id),
                                        if on { "On" } else { "Off" },
                                    )
                                    .ghost()
                                    .selected(on)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_option(id.clone(), Value::Bool(!on), cx)
                                        },
                                    )),
                                )
                            }
                        };
                        row.into_any_element()
                    })
                    .collect()
            }
            Menu::Runtime => {
                let supported = selection
                    .as_ref()
                    .and_then(|s| self.catalog.provider(&s.instance_id))
                    .map(|p| p.runtime_modes.clone())
                    .unwrap_or_default();
                let (modes, current) = compatible_runtime_mode(self.runtime_mode(), &supported);
                modes
                    .into_iter()
                    .map(|mode| {
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                menu_row(format!("composer.runtime.{}", mode.wire()), mode.label())
                                    .ghost()
                                    .selected(mode == current)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_runtime_mode(mode, window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .px_3()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(mode.description()),
                            )
                            .into_any_element()
                    })
                    .collect()
            }
            Menu::Project => {
                let projects = &self.state.read(cx).projects;
                if projects.is_empty() {
                    vec![
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("Add a project first.")
                            .into_any_element(),
                    ]
                } else {
                    projects
                        .iter()
                        .map(|project| {
                            let id = project.id.clone();
                            let title = if project.title.is_empty() {
                                project.id.0.clone()
                            } else {
                                project.title.clone()
                            };
                            menu_row(format!("composer.project.{}", project.id.0), title)
                                .ghost()
                                .selected(self.project_id.as_ref() == Some(&project.id))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_project(id.clone(), window, cx)
                                }))
                                .into_any_element()
                        })
                        .collect()
                }
            }
        };
        let search = (menu == Menu::Model).then(|| {
            Input::new(&self.model_search)
                .id("composer.model-search")
                .accessibility_id("composer.model-search")
                .aria_label("Search models")
                .small()
        });
        let list = div()
            .id("composer.menu.list")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(320.))
            .overflow_y_scroll()
            .children(body);
        Some(
            panel
                .when(menu == Menu::Model, |panel| {
                    panel.key_context(MODEL_MENU_KEY_CONTEXT)
                })
                .children(search)
                .child(list)
                .into_any_element(),
        )
    }

    fn render_queue(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let queued = self.runs.queued();
        if queued.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let editing = self.editing_queued.as_ref().map(|(id, _)| id.clone());
        let rows = queued.into_iter().enumerate().map(|(index, run)| {
            let row_id = format!("composer.queue.{index}");
            let label = run.text.lines().next().unwrap_or("").to_owned();
            let (send_id, edit_id, remove_id) =
                (run.run_id.clone(), run.run_id.clone(), run.run_id.clone());
            let text = run.text.clone();
            div()
                .id(SharedString::from(row_id.clone()))
                .accessibility_id(SharedString::from(row_id.clone()))
                .role(gpui_kit::Role::ListItem)
                .aria_label(SharedString::from(format!("Queued: {label}")))
                .h(px(QUEUE_ROW_HEIGHT))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_sm()
                        .when(editing.as_deref() == Some(run.run_id.as_str()), |el| {
                            el.text_color(muted)
                        })
                        .child(if run.held {
                            format!("{label} (held)")
                        } else {
                            label
                        }),
                )
                .child(
                    button(format!("{row_id}.send-now"), "Send now")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.queue_send_now(send_id.clone(), cx)
                        })),
                )
                .child(
                    button(format!("{row_id}.edit"), "Edit")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.queue_edit(edit_id.clone(), text.clone(), window, cx)
                        })),
                )
                .child(
                    button(format!("{row_id}.remove"), "Remove")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.queue_remove(remove_id.clone(), cx)
                        })),
                )
        });
        let count = self.runs.queued().len();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("Queued ({count})")),
                )
                .child(
                    div()
                        .id("composer.queue")
                        .accessibility_id("composer.queue")
                        .role(gpui_kit::Role::List)
                        .aria_label("Queued messages")
                        .max_h(px(QUEUE_ROW_HEIGHT * QUEUE_VISIBLE_ROWS))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.attachments.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .children(
                    self.attachments
                        .iter()
                        .enumerate()
                        .map(|(index, attachment)| {
                            let kb = attachment.text.len().div_ceil(1024);
                            let (inline_id, remove_id) =
                                (attachment.id.clone(), attachment.id.clone());
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .pl_2()
                                .rounded_md()
                                .border_1()
                                .border_color(border)
                                .child(div().text_xs().child(attachment.name.clone()))
                                .child(div().text_xs().text_color(muted).child(format!("{kb} KB")))
                                .child(
                                    button(
                                        format!("composer.attachment.{index}.inline"),
                                        "Insert as text",
                                    )
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            if let Some(at) = this
                                                .attachments
                                                .iter()
                                                .position(|a| a.id == inline_id)
                                            {
                                                let attachment = this.attachments.remove(at);
                                                let text =
                                                    format!("{}{}", this.text(cx), attachment.text);
                                                this.set_text(&text, window, cx);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    button(format!("composer.attachment.{index}.remove"), "Remove")
                                        .ghost()
                                        .xsmall()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.attachments.retain(|a| a.id != remove_id);
                                            cx.notify();
                                        })),
                                )
                        }),
                )
                .into_any_element(),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let selection = self.selection();
        let running = self.running();
        let mut left = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .flex_1()
            .min_w_0();

        if self.thread_id.is_none() {
            let projects = &self.state.read(cx).projects;
            let label = self
                .project_id
                .as_ref()
                .and_then(|id| projects.iter().find(|p| &p.id == id))
                .map_or_else(|| "Choose project".to_owned(), |p| p.title.clone());
            left = left.child(
                button("composer.project-picker", label)
                    .ghost()
                    .dropdown_caret(true)
                    .aria_expanded(self.menu == Some(Menu::Project))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_menu(Menu::Project, window, cx)
                    })),
            );
        }

        let model_label = match &selection {
            Some(selection) => {
                let provider = self
                    .catalog
                    .provider(&selection.instance_id)
                    .map_or(selection.instance_id.as_str(), |p| p.display_name.as_str());
                let model = self.catalog.model_label(selection);
                let short = model
                    .strip_prefix(provider)
                    .map(str::trim_start)
                    .filter(|rest| !rest.is_empty())
                    .unwrap_or(&model);
                format!("{provider} · {short}")
            }
            None => "No model".to_owned(),
        };
        left = left.child(
            button("composer.model-picker", model_label)
                .ghost()
                .dropdown_caret(true)
                .tooltip("Model (⌘⇧M)")
                .aria_expanded(self.menu == Some(Menu::Model))
                .on_click(
                    cx.listener(|this, _, window, cx| this.toggle_menu(Menu::Model, window, cx)),
                ),
        );

        if let Some(selection) = &selection {
            let options = self.catalog.options_for(selection);
            if let Some(first) = options.first() {
                let value = selection
                    .option(&first.id)
                    .cloned()
                    .unwrap_or_else(|| first.default_value());
                let mut label = format!("{}: {}", first.label, first.value_label(&value));
                if options.len() > 1 {
                    label.push_str(&format!(" +{}", options.len() - 1));
                }
                left = left.child(
                    button("composer.options-picker", label)
                        .ghost()
                        .dropdown_caret(true)
                        .tooltip("Model options (⌘⇧E)")
                        .aria_expanded(self.menu == Some(Menu::Options))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_menu(Menu::Options, window, cx)
                        })),
                );
            }
        }

        left = left.child(
            button("composer.runtime-picker", self.runtime_mode().label())
                .ghost()
                .dropdown_caret(true)
                .tooltip("Permissions (⌘⇧A)")
                .aria_expanded(self.menu == Some(Menu::Runtime))
                .on_click(
                    cx.listener(|this, _, window, cx| this.toggle_menu(Menu::Runtime, window, cx)),
                ),
        );

        let shows_interaction = selection
            .as_ref()
            .and_then(|s| self.catalog.provider(&s.instance_id))
            .is_none_or(|p| p.interaction_toggle);
        if shows_interaction {
            let plan = self.interaction_mode() == InteractionMode::Plan;
            left = left.child(
                button("composer.interaction-mode", "Plan")
                    .ghost()
                    .selected(plan)
                    .tooltip(if plan {
                        "Plan mode is on"
                    } else {
                        "Plan before building"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_interaction_mode(&ToggleInteractionMode, window, cx)
                    })),
            );
        }

        let mode = self.dispatch_mode(false);
        let send_label = match mode {
            DispatchMode::Auto if self.editing_queued.is_some() => "Save",
            DispatchMode::Auto => "Send",
            DispatchMode::Queue => "Queue",
            DispatchMode::Steer => "Steer",
            DispatchMode::Restart => "Restart",
        };
        let hint = if self.editing_queued.is_some() {
            "Enter to save · Esc to cancel".to_owned()
        } else if running {
            let alternate = match self.dispatch_mode(true) {
                DispatchMode::Queue => "queue",
                DispatchMode::Restart => "restart",
                _ => "steer",
            };
            format!(
                "Enter to {} · ⌘Enter to {alternate}",
                send_label.to_lowercase()
            )
        } else {
            String::new()
        };
        let stopping = self.stop_pending();
        let empty = self.text(cx).trim().is_empty() && self.attachments.is_empty();
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_none()
            .child(div().text_xs().text_color(muted).child(hint))
            .when(running, |el| {
                el.child(
                    button("composer.stop", if stopping { "Stopping…" } else { "Stop" })
                        .danger()
                        .disabled(stopping)
                        .accessibility_label(if stopping {
                            "Stopping"
                        } else {
                            "Stop generation"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .child(
                button(
                    if self.editing_queued.is_some() {
                        "composer.save-queued"
                    } else {
                        "composer.send"
                    },
                    if self.editing_queued.is_some() {
                        "Save"
                    } else {
                        send_label
                    },
                )
                .primary()
                .disabled(empty || self.in_flight)
                .loading(self.in_flight)
                .on_click(cx.listener(|this, _, window, cx| this.send_clicked(window, cx))),
            );

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(left)
            .child(right)
            .into_any_element()
    }
}

impl Render for ComposerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = self.render_menu(cx);
        let queue = self.render_queue(cx);
        let attachments = self.render_attachments(cx);
        let toolbar = self.render_toolbar(cx);
        let weak = cx.weak_entity();
        let theme = cx.theme();
        let notice = self.notice.clone().map(|notice| {
            div()
                .id("composer.notice")
                .accessibility_id("composer.notice")
                .role(gpui_kit::Role::Status)
                .aria_label(notice.clone())
                .text_xs()
                .text_color(theme.danger)
                .child(notice)
        });
        let editor = Textarea::new(&self.input)
            .accessibility_id("composer.input")
            .aria_label("Message")
            .appearance(false)
            .on_paste(move |item, _, cx| {
                weak.update(cx, |this, cx| this.on_paste(item, cx))
                    .unwrap_or(false)
            });

        div()
            .id("composer.root")
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::open_model_picker))
            .on_action(cx.listener(Self::on_jump_to_model))
            .on_action(cx.listener(Self::open_options_picker))
            .on_action(cx.listener(Self::open_runtime_picker))
            .on_action(cx.listener(Self::toggle_interaction_mode))
            .on_action(cx.listener(Self::close_menu))
            .capture_action(cx.listener(Self::capture_escape))
            .capture_action(cx.listener(Self::capture_move_up))
            .capture_action(cx.listener(Self::capture_move_down))
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .pt_2()
            .children(menu)
            .children(queue)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .children(attachments)
                    .child(editor)
                    .child(toolbar),
            )
            .children(notice)
    }
}
