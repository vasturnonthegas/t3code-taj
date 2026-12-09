//! The branch toolbar under the composer (`BranchToolbar` + `GitActionsControl` on the web).

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, IntoElement, Render, Role, SharedString, Subscription, Task,
    Window, div, px,
};
use serde_json::{Value, json};
use t3_client::{Client, Resume};
use t3_composer::ComposerView;
use t3_state::{AppState, ProjectId, Route, ThreadId};
use t3_ui::metrics::TEXT_SM;
use t3_ui::{ActivePalette as _, Icon, IconName, Tone};

use crate::status::{
    self, MenuId, QuickKind, StackedAction, VcsStatus, default_branch_copy,
    feature_branch_unavailable, format_count, menu_items, menu_notes, quick_action,
};
use crate::wire::{self, Outcome, Progress, Ref, StackedInput};

/// How long a success line stays (`GIT_ACTION_SUCCESS_VISIBLE_MS`).
const SUCCESS_VISIBLE: Duration = Duration::from_secs(10);
const REF_LIMIT: u64 = 200;

/// What the toolbar is for.
pub enum ToolbarTarget {
    /// The thread [`GitToolbar::set_thread`] names (the chat view follows the route).
    Thread,
    /// A new thread drafted in this composer: picks its checkout mode and branch.
    Draft(Entity<ComposerView>),
}

#[derive(Clone, Debug)]
struct Notice {
    tone: Tone,
    title: String,
    description: Option<String>,
    pr_url: Option<String>,
}

struct Picker {
    search: Entity<InputState>,
    refs: Vec<Ref>,
    loading: bool,
    error: Option<String>,
    _subscription: Subscription,
}

struct CommitForm {
    message: Entity<TextareaState>,
    files: Option<VcsStatus>,
    excluded: HashSet<String>,
    editing: bool,
    error: Option<String>,
}

struct Pending {
    action: StackedAction,
    branch: String,
    includes_commit: bool,
    input: StackedInput,
}

pub struct GitToolbar {
    state: Entity<AppState>,
    target: ToolbarTarget,
    thread: Option<ThreadId>,
    cwd: Option<String>,
    project: Option<ProjectId>,
    status: Option<VcsStatus>,
    status_error: Option<String>,
    status_sub: Option<Task<()>>,
    new_worktree: bool,
    draft_branch: Option<String>,
    picker: Option<Picker>,
    menu_open: bool,
    running: Option<Progress>,
    action: Option<Task<()>>,
    busy: bool,
    notice: Option<Notice>,
    notice_timer: Option<Task<()>>,
    commit: Option<CommitForm>,
    last_message: String,
    confirm: Option<Pending>,
    _observers: Vec<Subscription>,
}

impl GitToolbar {
    pub fn new(
        state: Entity<AppState>,
        target: ToolbarTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut observers = vec![cx.observe_in(&state, window, |this, _, _, cx| this.sync(cx))];
        if let ToolbarTarget::Draft(composer) = &target {
            observers.push(cx.observe_in(composer, window, |this, _, _, cx| this.sync(cx)));
        }
        let mut this = Self {
            state,
            target,
            thread: None,
            cwd: None,
            project: None,
            status: None,
            status_error: None,
            status_sub: None,
            new_worktree: false,
            draft_branch: None,
            picker: None,
            menu_open: false,
            running: None,
            action: None,
            busy: false,
            notice: None,
            notice_timer: None,
            commit: None,
            last_message: String::new(),
            confirm: None,
            _observers: observers,
        };
        this.sync(cx);
        this
    }

    /// The thread whose checkout this toolbar shows (`None` closes its subscriptions).
    pub fn set_thread(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.thread != thread {
            self.thread = thread;
            self.close_panels();
            self.notice = None;
            self.sync(cx);
        }
    }

    pub fn status(&self) -> Option<&VcsStatus> {
        self.status.as_ref()
    }

    pub fn new_worktree(&self) -> bool {
        self.new_worktree
    }

    pub fn draft_branch(&self) -> Option<&str> {
        self.draft_branch.as_deref()
    }

    fn client(&self, cx: &App) -> Option<Client> {
        self.state.read(cx).client().cloned()
    }

    fn thread_row<'a>(&self, app: &'a AppState) -> Option<&'a Value> {
        let thread = self.thread.as_ref()?;
        app.threads.iter().find(|t| &t.id == thread).map(|t| &t.row)
    }

    fn thread_running(&self, cx: &App) -> bool {
        self.thread_row(self.state.read(cx)).is_some_and(|row| {
            matches!(
                row["status"].as_str(),
                Some("preparing" | "queued" | "starting" | "running")
            )
        })
    }

    fn worktree_path(&self, cx: &App) -> Option<String> {
        self.thread_row(self.state.read(cx))?["worktreePath"]
            .as_str()
            .map(str::to_owned)
    }

    fn project_root(&self, project: &ProjectId, cx: &App) -> Option<String> {
        self.state
            .read(cx)
            .projects
            .iter()
            .find(|p| &p.id == project)?
            .row["workspaceRoot"]
            .as_str()
            .map(str::to_owned)
    }

    /// Follows the target: the folder to watch, and whether anything is on screen to watch it.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let (project, cwd) = match &self.target {
            ToolbarTarget::Thread => {
                let row = self.thread_row(app);
                let project = row
                    .and_then(|row| row["projectId"].as_str())
                    .map(|id| ProjectId(id.to_owned()));
                let worktree = row.and_then(|row| row["worktreePath"].as_str());
                let cwd = worktree.map(str::to_owned).or_else(|| {
                    project
                        .as_ref()
                        .and_then(|project| self.project_root(project, cx))
                });
                (project, cwd)
            }
            ToolbarTarget::Draft(composer) => {
                let visible = app.route == Route::Empty;
                let project = composer.read(cx).project_id().cloned();
                let cwd = project
                    .as_ref()
                    .filter(|_| visible)
                    .and_then(|project| self.project_root(project, cx));
                (project, cwd)
            }
        };
        let connected = self.client(cx).is_some();
        if project != self.project {
            self.project = project;
            self.new_worktree = false;
            self.draft_branch = None;
            self.push_strategy(cx);
        }
        let cwd = cwd.filter(|_| connected);
        if cwd != self.cwd {
            self.cwd = cwd;
            self.status = None;
            self.status_error = None;
            self.close_panels();
            self.subscribe_status(cx);
        }
        cx.notify();
    }

    fn subscribe_status(&mut self, cx: &mut Context<Self>) {
        self.status_sub = None;
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let subscription = client.subscribe(
            "subscribeVcsStatus",
            json!({"cwd": cwd, "omitWorkingTreeFiles": true}),
        );
        self.status_sub = Some(cx.spawn(async move |this, cx| {
            while let Some(item) = subscription.next_item().await {
                let keep = this.update(cx, |this, cx| {
                    match item {
                        Ok(event) => {
                            this.status = VcsStatus::apply(this.status.take(), &event);
                            this.status_error = None;
                        }
                        Err(error) => this.status_error = Some(error.to_string()),
                    }
                    cx.notify();
                });
                if keep.is_err() {
                    break;
                }
            }
        }));
    }

    fn close_panels(&mut self) {
        self.picker = None;
        self.menu_open = false;
        self.commit = None;
        self.confirm = None;
    }

    /// Escape closes the open panel.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.picker.is_some()
            || self.menu_open
            || self.commit.is_some()
            || self.confirm.is_some();
        self.close_panels();
        cx.notify();
        open
    }

    fn show_notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        let success = notice.tone == Tone::Success;
        self.notice = Some(notice);
        self.notice_timer = success.then(|| {
            let timer = cx.background_executor().timer(SUCCESS_VISIBLE);
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    this.notice = None;
                    cx.notify();
                })
                .ok();
            })
        });
        cx.notify();
    }

    fn error(&mut self, title: &str, detail: impl ToString, cx: &mut Context<Self>) {
        self.show_notice(
            Notice {
                tone: Tone::Error,
                title: title.into(),
                description: Some(detail.to_string()),
                pr_url: None,
            },
            cx,
        );
    }

    // Draft: checkout mode and branch.

    fn push_strategy(&self, cx: &mut Context<Self>) {
        if let ToolbarTarget::Draft(composer) = &self.target {
            let strategy =
                wire::workspace_strategy(self.new_worktree, self.draft_branch.as_deref());
            composer.update(cx, |composer, _| {
                composer.set_workspace_strategy(Some(strategy))
            });
        }
    }

    fn set_new_worktree(&mut self, on: bool, cx: &mut Context<Self>) {
        self.new_worktree = on;
        if on && self.draft_branch.is_none() {
            self.draft_branch = self.status.as_ref().and_then(|s| s.ref_name.clone());
            self.load_default_base(cx);
        }
        self.push_strategy(cx);
        cx.notify();
    }

    /// `resolveDefaultWorktreeBaseBranch`: the default ref, else the current one.
    fn load_default_base(&mut self, cx: &mut Context<Self>) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call(
            "vcs.listRefs",
            json!({"cwd": cwd, "refKind": "local", "limit": REF_LIMIT}),
        );
        cx.spawn(async move |this, cx| {
            let Ok(result) = call.await else { return };
            let refs = wire::parse_refs(&result);
            let base = refs
                .iter()
                .find(|r| r.is_default)
                .or_else(|| refs.iter().find(|r| r.current))
                .map(|r| r.name.clone());
            this.update(cx, |this, cx| {
                if this.new_worktree && base.is_some() {
                    this.draft_branch = base;
                    this.push_strategy(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // Branch picker.

    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            cx.notify();
            return;
        }
        self.close_panels();
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or create a branch"));
        let subscription = cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.picker_enter(window, cx),
                _ => {}
            },
        );
        search.update(cx, |search, cx| search.focus(window, cx));
        self.picker = Some(Picker {
            search,
            refs: Vec::new(),
            loading: true,
            error: None,
            _subscription: subscription,
        });
        self.load_refs(cx);
        cx.notify();
    }

    fn load_refs(&mut self, cx: &mut Context<Self>) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call(
            "vcs.listRefs",
            json!({"cwd": cwd, "limit": REF_LIMIT, "includeMatchingRemoteRefs": true}),
        );
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(picker) = &mut this.picker {
                    picker.loading = false;
                    match result {
                        Ok(value) => picker.refs = wire::parse_refs(&value),
                        Err(error) => picker.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn query(&self, cx: &App) -> String {
        self.picker
            .as_ref()
            .map(|p| p.search.read(cx).value().trim().to_owned())
            .unwrap_or_default()
    }

    fn visible_refs(&self, cx: &App) -> Vec<Ref> {
        let Some(picker) = &self.picker else {
            return Vec::new();
        };
        let query = self.query(cx).to_lowercase();
        let sanitized = status::sanitize_ref_name(&query);
        picker
            .refs
            .iter()
            .filter(|r| {
                let name = r.name.to_lowercase();
                query.is_empty() || name.contains(&query) || name.contains(&sanitized)
            })
            .cloned()
            .collect()
    }

    /// The branch a create row would make, when the query names none that exists.
    fn create_name(&self, cx: &App) -> Option<String> {
        let name = status::sanitize_ref_name(&self.query(cx));
        let picker = self.picker.as_ref()?;
        (!name.is_empty() && !picker.refs.iter().any(|r| !r.is_remote && r.name == name))
            .then_some(name)
    }

    /// `#123` or a change request URL typed in the search.
    fn pr_reference(&self, cx: &App) -> Option<String> {
        let query = self.query(cx);
        let number = query.strip_prefix('#').unwrap_or(&query);
        let is_number = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit());
        let is_url = query.starts_with("https://")
            && (query.contains("/pull/") || query.contains("/merge_requests/"));
        (is_number && query.starts_with('#') || is_url).then_some(query)
    }

    fn picker_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(first) = self.visible_refs(cx).into_iter().next() {
            self.pick_ref(first, window, cx);
        } else if let Some(name) = self.create_name(cx) {
            self.create_ref(name, cx);
        }
    }

    fn pick_ref(&mut self, picked: Ref, _window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        cx.notify();
        if matches!(self.target, ToolbarTarget::Draft(_)) && self.new_worktree {
            self.draft_branch = Some(picked.name);
            self.push_strategy(cx);
            return;
        }
        let Some(cwd) = self.cwd.clone() else { return };
        let project_root = self
            .project
            .clone()
            .and_then(|project| self.project_root(&project, cx));
        let current_worktree = self.worktree_path(cx);
        if let Some(path) = picked.worktree_path.clone() {
            // Checked out in another folder: move the thread there, as the web does.
            let next = (Some(&path) != project_root.as_ref()).then_some(path);
            if next == current_worktree {
                self.switch_ref(cwd, picked, cx);
                return;
            }
            if self.thread_running(cx) {
                self.error(
                    "Can't switch worktrees",
                    "Stop the current turn to switch worktrees.",
                    cx,
                );
                return;
            }
            self.follow_branch(&picked.name, next.as_deref(), cx);
            return;
        }
        // A thread in a worktree that picks the default branch goes back to the project root.
        if current_worktree.is_some() && picked.is_default && !picked.is_remote {
            if let Some(root) = project_root {
                if self.thread_running(cx) {
                    self.error(
                        "Can't switch worktrees",
                        "Stop the current turn to switch worktrees.",
                        cx,
                    );
                    return;
                }
                self.switch_ref_then_follow(root, picked, None, cx);
                return;
            }
        }
        self.switch_ref(cwd, picked, cx);
    }

    fn switch_ref(&mut self, cwd: String, picked: Ref, cx: &mut Context<Self>) {
        let worktree = self.worktree_path(cx);
        self.switch_ref_then_follow(cwd, picked, worktree, cx);
    }

    fn switch_ref_then_follow(
        &mut self,
        cwd: String,
        picked: Ref,
        worktree: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client(cx) else {
            return;
        };
        let fallback = if picked.is_remote {
            status::local_name_for_remote(&picked.name, picked.remote_name.as_deref())
        } else {
            picked.name.clone()
        };
        let call = client.call("vcs.switchRef", json!({"cwd": cwd, "refName": picked.name}));
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => {
                        let branch = value["refName"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or(fallback);
                        this.after_checkout(&branch, worktree.as_deref(), cx);
                    }
                    Err(error) => this.error("Failed to switch ref.", error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create_ref(&mut self, name: String, cx: &mut Context<Self>) {
        self.picker = None;
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let worktree = self.worktree_path(cx);
        let call = client.call(
            "vcs.createRef",
            json!({"cwd": cwd, "refName": name, "switchRef": true}),
        );
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => {
                        let branch = value["refName"].as_str().unwrap_or(&name).to_owned();
                        this.after_checkout(&branch, worktree.as_deref(), cx);
                    }
                    Err(error) => this.error("Failed to create and switch ref.", error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn after_checkout(&mut self, branch: &str, worktree: Option<&str>, cx: &mut Context<Self>) {
        match &self.target {
            ToolbarTarget::Draft(_) => {
                self.draft_branch = Some(branch.to_owned());
                self.push_strategy(cx);
            }
            ToolbarTarget::Thread => self.follow_branch(branch, worktree, cx),
        }
    }

    /// Records the thread's branch (and checkout) on the server (`thread.metadata.update`).
    fn follow_branch(&mut self, branch: &str, worktree: Option<&str>, cx: &mut Context<Self>) {
        let Some(thread) = self.thread.clone() else {
            return;
        };
        let command = wire::thread_branch_update(&thread.0, branch, worktree);
        let sent = self
            .state
            .update(cx, |state, cx| state.dispatch(command, cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = sent.await {
                this.update(cx, |this, cx| {
                    this.error("Could not update the thread's branch", error, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    fn open_pr_reference(&mut self, reference: String, cx: &mut Context<Self>) {
        self.picker = None;
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call(
            "git.resolvePullRequest",
            json!({"cwd": cwd, "reference": reference}),
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| match result {
                Ok(value) => match value["pullRequest"]["url"].as_str() {
                    Some(url) => t3_shell::open_url(url, cx),
                    None => this.error("Couldn't open the pull request", "No link", cx),
                },
                Err(error) => this.error("Couldn't find the pull request", error, cx),
            })
            .ok();
        })
        .detach();
    }

    // Git actions.

    fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        let open = !self.menu_open;
        self.close_panels();
        self.menu_open = open;
        if open {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    /// Terminal edits and commits made elsewhere publish no status; the web refreshes on open.
    fn refresh_status(&self, cx: &mut Context<Self>) {
        if let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) {
            let call = client.call("vcs.refreshStatus", json!({"cwd": cwd, "omitResult": true}));
            cx.background_spawn(call).detach();
        }
    }

    fn run_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let quick = quick_action(self.status.as_ref(), self.running.is_some());
        match quick.kind {
            QuickKind::Run(action) => self.run_action(action, StackedInput::default(), false, cx),
            QuickKind::Pull => self.pull(cx),
            QuickKind::Publish => self.error(
                "Publish repository",
                "Add an \"origin\" remote to this repository first; publishing a new repository isn't available in this app yet.",
                cx,
            ),
            QuickKind::Hint(hint) => self.show_notice(
                Notice {
                    tone: Tone::Info,
                    title: quick.label,
                    description: Some(hint),
                    pr_url: None,
                },
                cx,
            ),
        }
        let _ = window;
    }

    fn pick_menu(&mut self, id: MenuId, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_open = false;
        match id {
            MenuId::Push => {
                self.run_action(StackedAction::Push, StackedInput::default(), false, cx)
            }
            MenuId::Pr => {
                self.run_action(StackedAction::CreatePr, StackedInput::default(), false, cx)
            }
            MenuId::Commit => self.open_commit(window, cx),
        }
        cx.notify();
    }

    fn open_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_panels();
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("Leave empty to auto-generate")
        });
        let last = std::mem::take(&mut self.last_message);
        message.update(cx, |input, cx| {
            input.set_value(last, window, cx);
            input.focus(window, cx);
        });
        self.commit = Some(CommitForm {
            message,
            files: None,
            excluded: HashSet::new(),
            editing: false,
            error: None,
        });
        self.load_commit_files(cx);
        cx.notify();
    }

    /// The full file list, which the status stream omits.
    fn load_commit_files(&mut self, cx: &mut Context<Self>) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call("vcs.refreshStatus", json!({"cwd": cwd}));
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(form) = &mut this.commit {
                    match result {
                        Ok(value) => {
                            form.files = Some(VcsStatus::from_result(&value));
                            form.error = None;
                        }
                        Err(error) => form.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn submit_commit(&mut self, feature_branch: bool, cx: &mut Context<Self>) {
        let Some(form) = self.commit.take() else {
            return;
        };
        let Some(files) = form.files.clone() else {
            self.commit = Some(form);
            return;
        };
        let selected: Vec<String> = files
            .files
            .iter()
            .filter(|f| !form.excluded.contains(&f.path))
            .map(|f| f.path.clone())
            .collect();
        if selected.is_empty() {
            self.commit = Some(form);
            return;
        }
        let message = form.message.read(cx).value().trim().to_owned();
        self.last_message.clone_from(&message);
        let input = StackedInput {
            commit_message: Some(message),
            feature_branch,
            expected_branch: files.ref_name.clone(),
            file_paths: (selected.len() != files.files.len()).then_some(selected),
            ..StackedInput::default()
        };
        self.run_action(StackedAction::Commit, input, feature_branch, cx);
    }

    fn run_action(
        &mut self,
        action: StackedAction,
        mut input: StackedInput,
        skip_confirmation: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let status = self.status.clone().unwrap_or_default();
        let is_default = !input.feature_branch && status.is_default_ref;
        if !skip_confirmation
            && action.needs_default_branch_confirmation(is_default)
            && let Some(branch) = status.ref_name.clone()
        {
            let includes_commit = action.commits()
                && (action == StackedAction::Commit
                    || status.has_working_tree_changes
                    || input.feature_branch);
            self.close_panels();
            self.confirm = Some(Pending {
                action,
                branch,
                includes_commit,
                input,
            });
            cx.notify();
            return;
        }
        input.cwd = cwd;
        input.thread_id = self.thread.as_ref().map(|t| t.0.clone());
        let action_id = uuid::Uuid::new_v4().to_string();
        let payload = wire::run_stacked_action(&action_id, action, &input);
        let stream = client.subscribe_with("git.runStackedAction", payload, Resume::Once);
        self.close_panels();
        self.notice = None;
        self.running = Some(Progress::default());
        let term = status.term();
        self.action = Some(cx.spawn(async move |this, cx| {
            let mut outcome = None;
            while let Some(item) = stream.next_item().await {
                let done = this
                    .update(cx, |this, cx| {
                        let progress = this.running.get_or_insert_default();
                        let step = match &item {
                            Ok(event) => progress.apply(event),
                            Err(error) => Some(Outcome::Failed(error.to_string())),
                        };
                        cx.notify();
                        step
                    })
                    .ok()
                    .flatten();
                if done.is_some() {
                    outcome = done;
                    break;
                }
            }
            this.update(cx, |this, cx| this.finish(outcome, term, cx))
                .ok();
        }));
        cx.notify();
    }

    fn finish(&mut self, outcome: Option<Outcome>, term: status::Term, cx: &mut Context<Self>) {
        self.running = None;
        self.action = None;
        match outcome {
            Some(Outcome::Finished {
                title,
                description,
                pr_url,
                created_pr,
                created_branch,
            }) => {
                self.last_message.clear();
                if let Some(branch) = created_branch {
                    let worktree = self.worktree_path(cx);
                    self.after_checkout(&branch, worktree.as_deref(), cx);
                }
                self.show_notice(
                    Notice {
                        tone: Tone::Success,
                        title: if created_pr {
                            format!("Created {}", term.short())
                        } else {
                            title
                        },
                        description: if created_pr { None } else { description },
                        pr_url,
                    },
                    cx,
                );
            }
            Some(Outcome::Failed(message)) => self.error("Action failed", message, cx),
            None => {}
        }
        cx.notify();
    }

    fn continue_pending(&mut self, feature_branch: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.confirm.take() else {
            return;
        };
        let mut input = pending.input;
        input.feature_branch = feature_branch;
        input.expected_branch = Some(pending.branch);
        self.run_action(pending.action, input, true, cx);
    }

    fn pull(&mut self, cx: &mut Context<Self>) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call("vcs.pull", json!({"cwd": cwd}));
        self.running = Some(Progress::labelled("Pulling latest changes..."));
        self.notice = None;
        self.action = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.running = None;
                this.action = None;
                match result {
                    Ok(value) => {
                        let branch = value["refName"].as_str().unwrap_or("branch");
                        let pulled = value["status"] == "pulled";
                        let description = match (pulled, value["upstreamRef"].as_str()) {
                            (true, Some(upstream)) => format!("Updated {branch} from {upstream}"),
                            (true, None) => format!("Updated {branch} from upstream"),
                            (false, _) => format!("{branch} is already synchronized."),
                        };
                        this.show_notice(
                            Notice {
                                tone: Tone::Success,
                                title: if pulled {
                                    "Pulled"
                                } else {
                                    "Already up to date"
                                }
                                .into(),
                                description: Some(description),
                                pr_url: None,
                            },
                            cx,
                        );
                    }
                    Err(error) => this.error("Pull failed", error, cx),
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn init_repo(&mut self, cx: &mut Context<Self>) {
        let (Some(cwd), Some(client)) = (self.cwd.clone(), self.client(cx)) else {
            return;
        };
        let call = client.call("vcs.init", json!({"cwd": cwd}));
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(error) = result {
                    this.error("Git initialization failed", error, cx);
                }
                this.refresh_status(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread.clone() {
            t3_diff::open(t3_diff::DiffRequest::Thread { thread }, window, cx);
        }
    }

    /// Facts for `t3-drive state` and tests.
    pub fn to_json(&self, cx: &App) -> Value {
        let status = self.status.as_ref();
        json!({
            "cwd": self.cwd,
            "branch": status.and_then(|s| s.ref_name.clone()),
            "dirty": status.map(|s| s.has_working_tree_changes),
            "ahead": status.map(|s| s.ahead),
            "behind": status.map(|s| s.behind),
            "newWorktree": self.new_worktree,
            "draftBranch": self.draft_branch,
            "quickAction": quick_action(status, self.running.is_some()).label,
            "running": self.running.as_ref().map(Progress::status),
            "notice": self.notice.as_ref().map(|n| n.title.clone()),
            "pickerOpen": self.picker.is_some(),
            "query": self.query(cx),
        })
    }
}

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    let id: SharedString = id.into();
    Button::new(id.clone())
        .accessibility_id(id)
        .label(label)
        .small()
}

fn row(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    let (id, label): (SharedString, SharedString) = (id.into(), label.into());
    Button::new(id.clone())
        .accessibility_id(id)
        .accessibility_label(label.clone())
        .small()
        .ghost()
        .w_full()
        .child(div().flex_1().min_w_0().text_ellipsis().child(label))
}

impl GitToolbar {
    fn panel(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &App,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = cx.theme();
        div()
            .id(id)
            .accessibility_id(id)
            .role(Role::Dialog)
            .aria_label(label)
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(TEXT_SM)
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(reference) = self.pr_reference(cx) {
            let label = format!("Open pull request {reference}");
            rows.push(
                row("git.branch-picker.open-pr", label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_pr_reference(reference.clone(), cx)
                    }))
                    .into_any_element(),
            );
        }
        if let Some(name) = self.create_name(cx) {
            rows.push(
                row(
                    "git.branch-picker.create",
                    format!("Create and check out \"{name}\""),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.create_ref(name.clone(), cx)))
                .into_any_element(),
            );
        }
        let current = self.branch_value();
        for (index, r) in self.visible_refs(cx).into_iter().enumerate() {
            let mut label = r.name.clone();
            if r.is_default {
                label.push_str("  · default");
            }
            if let Some(path) = &r.worktree_path {
                let folder = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path);
                label.push_str(&format!("  · worktree {folder}"));
            }
            let selected = current.as_deref() == Some(r.name.as_str());
            rows.push(
                row(format!("git.branch-picker.ref.{index}"), label)
                    .selected(selected)
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.pick_ref(r.clone(), window, cx)
                        }),
                    )
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            let text = if picker.loading {
                "Loading refs...".to_owned()
            } else if let Some(error) = &picker.error {
                error.clone()
            } else {
                "No refs match.".to_owned()
            };
            rows.push(
                div()
                    .px_2()
                    .text_color(muted)
                    .child(text)
                    .into_any_element(),
            );
        }
        Some(
            self.panel("git.branch-picker", "Branches", cx)
                .child(
                    Input::new(&picker.search)
                        .id("git.branch-picker.search")
                        .accessibility_id("git.branch-picker.search")
                        .aria_label("Search branches")
                        .small(),
                )
                .child(
                    div()
                        .id("git.branch-picker.list")
                        .flex()
                        .flex_col()
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.menu_open {
            return None;
        }
        let status = self.status.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        let items = menu_items(Some(status), self.running.is_some());
        let rows = items.into_iter().map(|item| {
            let id = item.id;
            div()
                .flex()
                .flex_col()
                .child(
                    row(format!("git.action.{}", id.key()), item.label.clone())
                        .disabled(item.disabled_reason.is_some())
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.pick_menu(id, window, cx)),
                        ),
                )
                .when_some(item.disabled_reason, |this, reason| {
                    this.child(div().px_3().text_xs().text_color(muted).child(reason))
                })
        });
        Some(
            self.panel("git.action.menu-panel", "Git actions", cx)
                .children(rows)
                .children(
                    menu_notes(status)
                        .into_iter()
                        .map(|note| div().px_2().text_xs().text_color(warning).child(note)),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn render_commit(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.commit.as_ref()?;
        let theme = cx.theme();
        let (muted, warning, add, del) = (
            theme.muted_foreground,
            theme.warning,
            theme.success,
            theme.danger,
        );
        let files = form.files.as_ref();
        let branch = files
            .and_then(|f| f.ref_name.clone())
            .unwrap_or_else(|| "(detached HEAD)".into());
        let is_default = files.is_some_and(|f| f.is_default_ref);
        let all: Vec<status::ChangedFile> = files.map(|f| f.files.clone()).unwrap_or_default();
        let selected: Vec<&status::ChangedFile> = all
            .iter()
            .filter(|f| !form.excluded.contains(&f.path))
            .collect();
        let (ins, del_count) = selected
            .iter()
            .fold((0, 0), |(i, d), f| (i + f.insertions, d + f.deletions));
        let none_selected = selected.is_empty();
        let all_selected = selected.len() == all.len();
        let editing = form.editing;
        let file_rows = all.iter().enumerate().map(|(index, file)| {
            let excluded = form.excluded.contains(&file.path);
            let path = file.path.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_1()
                .font_family("Menlo")
                .when(editing, |this| {
                    this.child(
                        Checkbox::new(SharedString::from(format!("git.commit.file.{index}")))
                            .accessibility_label(format!("Include {}", file.path))
                            .checked(!excluded)
                            .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                if let Some(form) = &mut this.commit
                                    && !form.excluded.remove(&path)
                                {
                                    form.excluded.insert(path.clone());
                                }
                                cx.notify();
                            })),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(excluded, |this| this.text_color(muted))
                        .child(file.path.clone()),
                )
                .child(if excluded {
                    div().text_color(muted).child("Excluded")
                } else {
                    div()
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .text_color(add)
                                .child(format!("+{}", format_count(file.insertions))),
                        )
                        .child(div().text_color(muted).child(" / "))
                        .child(
                            div()
                                .text_color(del)
                                .child(format!("-{}", format_count(file.deletions))),
                        )
                })
        });
        let file_list: AnyElement = if let Some(error) = &form.error {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_color(del)
                .child(div().flex_1().child(error.clone()))
                .child(
                    button("git.commit.retry", "Retry")
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| this.load_commit_files(cx))),
                )
                .into_any_element()
        } else if files.is_none() {
            div()
                .text_color(muted)
                .child("Loading files...")
                .into_any_element()
        } else if all.is_empty() {
            div().child("none").into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("git.commit.files")
                        .flex()
                        .flex_col()
                        .max_h(px(176.))
                        .overflow_y_scroll()
                        .children(file_rows),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .font_family("Menlo")
                        .child(
                            div()
                                .text_color(add)
                                .child(format!("+{}", format_count(ins))),
                        )
                        .child(div().text_color(muted).child(" / "))
                        .child(
                            div()
                                .text_color(del)
                                .child(format!("-{}", format_count(del_count))),
                        ),
                )
                .into_any_element()
        };
        let can_feature = self.thread_can_follow();
        Some(
            self.panel("git.commit", "Commit changes", cx)
                .gap_2()
                .p_3()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Commit changes"),
                )
                .child(div().text_color(muted).child(
                    "Review and confirm your commit. Leave the message blank to auto-generate one.",
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().text_color(muted).child("Branch"))
                        .child(
                            div()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(branch),
                        )
                        .when(is_default, |this| {
                            this.child(div().text_color(warning).child("Default branch"))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .when(editing && !all.is_empty(), |this| {
                            this.child(
                                Checkbox::new("git.commit.all")
                                    .accessibility_label("Include all files")
                                    .checked(all_selected)
                                    .indeterminate(!all_selected && !none_selected)
                                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                        if let Some(form) = &mut this.commit {
                                            form.excluded = if all_selected {
                                                form.files
                                                    .iter()
                                                    .flat_map(|f| f.files.iter())
                                                    .map(|f| f.path.clone())
                                                    .collect()
                                            } else {
                                                HashSet::new()
                                            };
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(div().text_color(muted).child("Files"))
                        .when(!all_selected && !editing, |this| {
                            this.child(div().text_color(muted).child(format!(
                                "({} of {})",
                                selected.len(),
                                all.len()
                            )))
                        })
                        .child(div().flex_1())
                        .when(!all.is_empty(), |this| {
                            this.child(
                                button(
                                    "git.commit.edit-files",
                                    if editing { "Done" } else { "Edit" },
                                )
                                .ghost()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(form) = &mut this.commit {
                                            form.editing = !form.editing;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
                .child(file_list)
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child("Commit message (optional)"),
                )
                .child(
                    div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(
                            Textarea::new(&form.message)
                                .accessibility_id("git.commit.message")
                                .aria_label("Commit message")
                                .appearance(false),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(button("git.commit.cancel", "Cancel").outline().on_click(
                            cx.listener(|this, _, _, cx| {
                                this.commit = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            button("git.commit.new-branch", "Commit on new branch")
                                .outline()
                                .disabled(!can_feature || none_selected || files.is_none())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.submit_commit(true, cx)),
                                ),
                        )
                        .child(
                            button("git.commit.submit", "Commit")
                                .primary()
                                .disabled(none_selected || files.is_none())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.submit_commit(false, cx)),
                                ),
                        ),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn thread_can_follow(&self) -> bool {
        match self.target {
            ToolbarTarget::Thread => self.thread.is_some(),
            ToolbarTarget::Draft(_) => true,
        }
    }

    fn render_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.confirm.as_ref()?;
        let term = self
            .status
            .as_ref()
            .map(VcsStatus::term)
            .unwrap_or(status::Term::Pr);
        let (title, description, continue_label) = default_branch_copy(
            pending.action,
            &pending.branch,
            pending.includes_commit,
            term,
        );
        let has_changes = self
            .status
            .as_ref()
            .is_none_or(|s| s.has_working_tree_changes);
        let unavailable = feature_branch_unavailable(pending.action, &pending.branch, has_changes);
        let muted = cx.theme().muted_foreground;
        let can_feature = self.thread_can_follow() && unavailable.is_none();
        Some(
            self.panel("git.confirm", "Confirm action on default branch", cx)
                .gap_2()
                .p_3()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(div().text_color(muted).child(description))
                .when_some(unavailable, |this, reason| {
                    this.child(div().text_xs().text_color(muted).child(reason))
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(button("git.confirm.abort", "Abort").outline().on_click(
                            cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            }),
                        ))
                        .child(div().flex_1())
                        .child(
                            button("git.confirm.continue", continue_label)
                                .outline()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.continue_pending(false, cx)),
                                ),
                        )
                        .child(
                            button(
                                "git.confirm.feature-branch",
                                "Check out feature branch & continue",
                            )
                            .primary()
                            .disabled(!can_feature)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.continue_pending(true, cx)),
                            ),
                        ),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *cx.palette();
        if let Some(progress) = &self.running {
            return Some(
                div()
                    .id("git.progress")
                    .accessibility_id("git.progress")
                    .role(Role::Status)
                    .aria_label(progress.status())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .text_size(TEXT_SM)
                    .child(t3_ui::Spinner::new("git.progress.spinner").size(px(12.)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(p.text)
                            .child(progress.status()),
                    )
                    .when_some(progress.output.clone(), |this, output| {
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p.text_muted)
                                .child(output),
                        )
                    })
                    .test_support()
                    .into_any_element(),
            );
        }
        let notice = self.notice.as_ref()?;
        let color = match notice.tone {
            Tone::Error => cx.theme().danger,
            Tone::Success => cx.theme().success,
            _ => p.text,
        };
        Some(
            div()
                .id("git.notice")
                .accessibility_id("git.notice")
                .role(Role::Status)
                .aria_label(match &notice.description {
                    Some(d) => format!("{}. {d}", notice.title),
                    None => notice.title.clone(),
                })
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .text_size(TEXT_SM)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(color)
                        .child(notice.title.clone()),
                )
                .when_some(notice.description.clone(), |this, d| {
                    this.child(div().min_w_0().truncate().text_color(p.text_muted).child(d))
                })
                .child(div().flex_1())
                .when_some(notice.pr_url.clone(), |this, url| {
                    this.child(
                        button("git.notice.open-pr", "Open")
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .on_click(move |_, _, cx| t3_shell::open_url(&url, cx)),
                    )
                })
                .child(
                    Button::new("git.notice.dismiss")
                        .accessibility_id("git.notice.dismiss")
                        .accessibility_label("Dismiss")
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
                .test_support()
                .into_any_element(),
        )
    }

    /// The ref the branch button names (`resolveBranchToolbarValue`).
    fn branch_value(&self) -> Option<String> {
        if matches!(self.target, ToolbarTarget::Draft(_)) && self.new_worktree {
            return self
                .draft_branch
                .clone()
                .or_else(|| self.status.as_ref()?.ref_name.clone());
        }
        self.status.as_ref().and_then(|s| s.ref_name.clone())
    }

    fn render_strip(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let status = self.status.as_ref();
        let draft = matches!(self.target, ToolbarTarget::Draft(_));
        let mut strip = div()
            .id("git.toolbar")
            .accessibility_id("git.toolbar")
            .role(Role::Toolbar)
            .aria_label("Branch and git actions")
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .min_w_0()
            .text_size(TEXT_SM)
            .text_color(p.text_muted);
        if status.is_some_and(|s| !s.is_repo) {
            return strip
                .child(div().child("Not a Git repository"))
                .child(
                    button(
                        "git.init",
                        if self.busy {
                            "Initializing..."
                        } else {
                            "Initialize Git"
                        },
                    )
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.init_repo(cx))),
                )
                .into_any_element();
        }
        if draft {
            strip = strip
                .child(
                    button("git.env.local", "Current checkout")
                        .ghost()
                        .selected(!self.new_worktree)
                        .on_click(cx.listener(|this, _, _, cx| this.set_new_worktree(false, cx))),
                )
                .child(
                    button("git.env.worktree", "New worktree")
                        .ghost()
                        .selected(self.new_worktree)
                        .on_click(cx.listener(|this, _, _, cx| this.set_new_worktree(true, cx))),
                );
        } else if let Some(path) = self.worktree_path(cx) {
            let folder = path
                .rsplit('/')
                .find(|s| !s.is_empty())
                .unwrap_or(&path)
                .to_owned();
            strip = strip.child(
                div()
                    .id("git.worktree")
                    .accessibility_id("git.worktree")
                    .aria_label(format!("Worktree {path}"))
                    .tooltip(t3_ui::tooltip(path))
                    .px_1()
                    .child(format!("Worktree · {folder}"))
                    .test_support(),
            );
        }
        let value = self.branch_value();
        let label = match (&value, draft && self.new_worktree) {
            (Some(branch), true) => format!("From {branch}"),
            (Some(branch), false) => branch.clone(),
            (None, _) if status.is_some() => "Detached HEAD".into(),
            (None, _) => "Select ref".into(),
        };
        strip = strip.child(
            button("git.branch", label.clone())
                .ghost()
                .icon(IconName::ChevronsUpDown)
                .tooltip(format!("Branch: {label}"))
                .selected(self.picker.is_some())
                .disabled(self.busy || self.running.is_some() || self.cwd.is_none())
                .loading(self.busy)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_picker(window, cx))),
        );
        if let Some(s) = status {
            let mut parts = Vec::new();
            if s.has_working_tree_changes {
                parts.push("Uncommitted changes".to_owned());
            }
            if s.ahead > 0 {
                parts.push(format!("{} ahead", s.ahead));
            }
            if s.behind > 0 {
                parts.push(format!("{} behind", s.behind));
            }
            let aria = if parts.is_empty() {
                "Clean, in sync".to_owned()
            } else {
                parts.join(", ")
            };
            strip = strip.child(
                div()
                    .id("git.status")
                    .accessibility_id("git.status")
                    .role(Role::Status)
                    .aria_label(aria.clone())
                    .tooltip(t3_ui::tooltip(aria))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .when(s.has_working_tree_changes, |this| {
                        this.child(div().size(px(6.)).rounded_full().bg(cx.theme().warning))
                    })
                    .when(s.ahead > 0, |this| {
                        this.child(Icon::new(IconName::ArrowUp).size(px(11.)))
                            .child(s.ahead.to_string())
                    })
                    .when(s.behind > 0, |this| {
                        this.child(Icon::new(IconName::ArrowDown).size(px(11.)))
                            .child(s.behind.to_string())
                    })
                    .test_support(),
            );
            if let Some(pr) = &s.pr {
                let url = pr.url.clone();
                strip = strip.child(
                    button("git.pr", format!("{} #{}", s.term().short(), pr.number))
                        .ghost()
                        .tooltip(format!("{} ({})", pr.title, pr.state))
                        .on_click(move |_, _, cx| t3_shell::open_url(&url, cx)),
                );
            }
        } else if let Some(error) = &self.status_error {
            strip = strip.child(
                div()
                    .id("git.status")
                    .accessibility_id("git.status")
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .text_color(cx.theme().danger)
                    .truncate()
                    .child(error.clone())
                    .test_support(),
            );
        }
        strip = strip.child(div().flex_1());
        if !draft && let Some(s) = status {
            let (ins, del, base) = s.changes_totals();
            let base_label = match base {
                Some(base) => format!("vs {base}"),
                None => "Uncommitted".into(),
            };
            strip = strip.child(
                Button::new("git.changes")
                    .accessibility_id("git.changes")
                    .accessibility_label(format!(
                        "Changes {base_label}: {ins} additions, {del} deletions"
                    ))
                    .tooltip(format!("View changes ({base_label})"))
                    .small()
                    .ghost()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .font_family("Menlo")
                            .child("Changes")
                            .child(
                                div()
                                    .when(ins > 0, |this| this.text_color(cx.theme().success))
                                    .child(format!("+{}", format_count(ins))),
                            )
                            .child(
                                div()
                                    .when(del > 0, |this| this.text_color(cx.theme().danger))
                                    .child(format!("-{}", format_count(del))),
                            ),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_changes(window, cx))),
            );
            let quick = quick_action(Some(s), self.running.is_some());
            let tooltip = match &quick.kind {
                QuickKind::Hint(hint) => hint.clone(),
                _ => quick.label.clone(),
            };
            strip = strip
                .child(
                    button("git.action.quick", quick.label.clone())
                        .outline()
                        .tooltip(tooltip)
                        .disabled(self.running.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.run_quick(window, cx))),
                )
                .child(
                    Button::new("git.action.menu")
                        .accessibility_id("git.action.menu")
                        .accessibility_label("Git action options")
                        .tooltip("Git action options")
                        .icon(IconName::ChevronDown)
                        .small()
                        .outline()
                        .selected(self.menu_open)
                        .disabled(self.running.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(cx))),
                );
        }
        let _ = window;
        strip.into_any_element()
    }
}

impl Render for GitToolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.cwd.is_none() {
            return div().id("git.root");
        }
        let panels: Vec<AnyElement> = [
            self.render_picker(cx),
            self.render_menu(cx),
            self.render_commit(cx),
            self.render_confirm(cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        let notice = self.render_notice(cx);
        let strip = self.render_strip(window, cx);
        div()
            .id("git.root")
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.dismiss(cx) {
                    cx.stop_propagation();
                }
            }))
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .pb_2()
            .children(panels)
            .children(notice)
            .child(strip)
    }
}
