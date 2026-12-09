//! Root view: picks the main-area view from `AppState::route` and frames it in `AppLayout`.

use gpui_kit::prelude::*;
use gpui_kit::{AnyView, App, Context, Entity, IntoElement, Render, Window, div};
use serde_json::{Value, json};
use t3_chat::ChatView;
use t3_composer::{ComposerEvent, ComposerView};
use t3_diff::{DiffEvent, DiffPanel, DiffRequest, ToggleDiff};
use t3_git::{GitToolbar, ToolbarTarget};
use t3_orchestrator::{OrchestratorEvent, OrchestratorView};
use t3_settings::{Page, SettingsView};
use t3_shell::window_state::WindowTracker;
use t3_state::{AppState, ConnectionStatus, ProjectId, Route};
use t3_terminal::{DrawerEvent, TerminalDrawer};
use t3_threads::ThreadSidebar;
use t3_ui::layout::AppLayout;
use t3_ui::metrics::TEXT_SM;
use t3_ui::{ActivePalette as _, StatusDot, Tone};

pub struct RootView {
    state: Entity<AppState>,
    layout: Entity<AppLayout>,
    chat: Entity<ChatView>,
    orchestrator: Entity<OrchestratorView>,
    settings: Entity<SettingsView>,
    diff: Entity<DiffPanel>,
    terminal: Entity<TerminalDrawer>,
    empty: AnyView,
    new_composer: Entity<ComposerView>,
    new_git: Entity<GitToolbar>,
    _tracker: Option<Entity<WindowTracker>>,
}

/// No thread selected: a new-thread composer.
struct EmptyView {
    composer: Entity<ComposerView>,
    git: Entity<GitToolbar>,
}

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("main.empty")
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(gpui_kit::px(760.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().px_4().text_lg().child("Start a new thread"))
                    .child(self.composer.clone())
                    .child(self.git.clone()),
            )
    }
}

struct StatusLine {
    state: Entity<AppState>,
}

impl Render for StatusLine {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tone, label) = match &self.state.read(cx).connection {
            ConnectionStatus::Idle => (Tone::Neutral, "Not connected".to_string()),
            ConnectionStatus::StartingServer => (Tone::Info, "Starting server".to_string()),
            ConnectionStatus::Connecting => (Tone::Info, "Connecting".to_string()),
            ConnectionStatus::Connected => (Tone::Success, "Connected".to_string()),
            ConnectionStatus::Reconnecting { attempt, .. } => {
                (Tone::Warning, format!("Reconnecting (attempt {attempt})"))
            }
            ConnectionStatus::Failed(error) => (Tone::Error, format!("Connection failed: {error}")),
        };
        div()
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .text_size(TEXT_SM)
            .text_color(cx.palette().text_muted)
            .child(StatusDot::new("status.connection", tone, label.clone()))
            .child(div().truncate().child(label))
    }
}

impl RootView {
    pub fn new(
        state: Entity<AppState>,
        tracker: Option<Entity<WindowTracker>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(|cx| ThreadSidebar::new(state.clone(), window, cx));
        let chat = cx.new(|cx| ChatView::new(state.clone(), window, cx));
        let orchestrator = cx.new(|cx| OrchestratorView::new(state.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(state.clone(), window, cx));
        cx.subscribe_in(
            &orchestrator,
            window,
            |this, _, event, window, cx| match event {
                OrchestratorEvent::OpenSettings => this.settings.update(cx, |settings, cx| {
                    settings.show_page(Page::Orchestrator, window, cx)
                }),
            },
        )
        .detach();
        let composer = cx.new(|cx| ComposerView::new(state.clone(), window, cx));
        cx.subscribe_in(&composer, window, |this, _, event, window, cx| {
            if let ComposerEvent::Launched(_) = event {
                let composer = this.chat.read(cx).composer.clone();
                composer.update(cx, |composer, cx| composer.focus(window, cx));
            }
        })
        .detach();
        let new_git = cx.new(|cx| {
            GitToolbar::new(
                state.clone(),
                ToolbarTarget::Draft(composer.clone()),
                window,
                cx,
            )
        });
        let empty: AnyView = cx
            .new(|_| EmptyView {
                composer: composer.clone(),
                git: new_git.clone(),
            })
            .into();
        let diff = cx.new(|cx| DiffPanel::new(state.clone(), window, cx));
        let status: AnyView = cx
            .new(|cx: &mut Context<StatusLine>| {
                cx.observe(&state, |_, _, cx| cx.notify()).detach();
                StatusLine {
                    state: state.clone(),
                }
            })
            .into();
        let terminal = cx.new(|cx| TerminalDrawer::new(state.clone(), empty.clone(), cx));
        cx.subscribe_in(
            &terminal,
            window,
            |this, _, event, window, cx| match event {
                DrawerEvent::ReturnFocus => {
                    if matches!(this.state.read(cx).route, Route::Thread(_)) {
                        let composer = this.chat.read(cx).composer.clone();
                        composer.update(cx, |composer, cx| composer.focus(window, cx));
                    }
                }
            },
        )
        .detach();
        let layout = cx.new(|cx| {
            let mut layout = AppLayout::new(sidebar.into(), terminal.clone().into(), window, cx);
            layout.set_right_panel(Some(diff.clone().into()), cx);
            layout.set_status(Some(status), cx);
            layout
        });
        cx.observe(&state, |this, _, cx| this.sync_main(cx))
            .detach();
        cx.subscribe(&diff, |this, _, event, cx| {
            let open = matches!(event, DiffEvent::Reveal);
            this.layout
                .update(cx, |layout, cx| layout.set_right_panel_open(open, cx));
        })
        .detach();
        cx.observe(&layout, |this, layout, cx| {
            let open = layout.read(cx).right_panel_open();
            this.diff.update(cx, |diff, cx| diff.set_visible(open, cx));
        })
        .detach();
        let mut this = Self {
            state,
            layout,
            chat,
            orchestrator,
            settings,
            diff,
            terminal,
            empty,
            new_composer: composer,
            new_git,
            _tracker: tracker,
        };
        this.sync_main(cx);
        this
    }

    fn sync_main(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let (main, title): (AnyView, String) = match &app.route {
            Route::Empty => (self.empty.clone(), t3_ui::PRODUCT_NAME.into()),
            Route::Thread(id) => (
                self.chat.clone().into(),
                app.threads
                    .iter()
                    .find(|thread| &thread.id == id)
                    .map_or_else(|| "Thread".into(), |thread| thread.title.clone()),
            ),
            Route::Orchestrator => (self.orchestrator.clone().into(), "Orchestrator".into()),
            Route::Settings => (self.settings.clone().into(), "Settings".into()),
        };
        self.terminal
            .update(cx, |terminal, cx| terminal.set_main(main, cx));
        self.layout
            .update(cx, |layout, cx| layout.set_title(title, cx));
    }

    pub fn terminal(&self) -> &Entity<TerminalDrawer> {
        &self.terminal
    }

    pub fn show_settings(
        &mut self,
        page: Option<Page>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .update(cx, |state, cx| state.navigate(Route::Settings, cx));
        if let Some(page) = page {
            self.settings
                .update(cx, |settings, cx| settings.show_page(page, window, cx));
        }
    }

    /// Empty route with the new-thread composer focused.
    pub fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.navigate(Route::Empty, cx));
        self.new_composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// The new-thread composer with `project` chosen, if the app knows it.
    pub fn new_thread_in(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_thread(window, cx);
        if self.state.read(cx).projects.iter().any(|p| p.id == project) {
            self.new_composer.update(cx, |composer, cx| {
                composer.pick_project(project, window, cx)
            });
        }
    }

    #[cfg(test)]
    pub fn new_composer_text(&self, cx: &App) -> String {
        self.new_composer.read(cx).text(cx)
    }

    /// Layout and theme facts for `t3-drive state` (`/app/layout/...`).
    pub fn layout_json(&self, cx: &App) -> Value {
        let layout = self.layout.read(cx);
        json!({
            "sidebarOpen": layout.sidebar_open(),
            "sidebarWidth": f32::from(layout.sidebar_width()) as u32,
            "rightPanelOpen": layout.right_panel_open(),
            "rightPanelWidth": f32::from(layout.right_panel_width()) as u32,
            "themeMode": t3_ui::theme_mode(cx).label(),
            "dark": cx.palette().is_dark,
            "diff": self.diff.read(cx).to_json(),
            "git": self.chat.read(cx).git.read(cx).to_json(cx),
            "draftGit": self.new_git.read(cx).to_json(cx),
            "worktreeSetup": self.chat.read(cx).setup.read(cx).to_json(cx),
        })
    }

    /// `diff.toggle`: closes the side panel, or opens it on the open thread's diff.
    fn toggle_diff(&mut self, cx: &mut Context<Self>) {
        if self.layout.read(cx).right_panel_open() {
            self.layout
                .update(cx, |layout, cx| layout.set_right_panel_open(false, cx));
            return;
        }
        let thread = match &self.state.read(cx).route {
            Route::Thread(thread) => Some(thread.clone()),
            _ => None,
        };
        let keep = self
            .diff
            .read(cx)
            .request()
            .is_some_and(|request| Some(request.thread()) == thread.as_ref());
        match thread {
            Some(thread) if !keep => self
                .diff
                .update(cx, |diff, cx| diff.show(DiffRequest::Thread { thread }, cx)),
            _ => self
                .layout
                .update(cx, |layout, cx| layout.set_right_panel_open(true, cx)),
        }
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shell::window_actions(
            div()
                .id("root")
                .size_full()
                .on_action(cx.listener(|this, _: &ToggleDiff, _, cx| this.toggle_diff(cx)))
                .child(self.layout.clone()),
        )
    }
}
