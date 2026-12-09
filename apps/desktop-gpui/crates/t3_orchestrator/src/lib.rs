//! The global orchestrator surface (lane U-orchestrator): create it via `orchestrator.ensure`,
//! then its pinned thread in the normal chat view beside a strip of the sessions it watches.
//!
//! The pointer is `settings.orchestrator.threadId`; a missing, archived or deleted thread reads
//! as none (R5 §5.9). Watched sessions are shell rows whose `watchers` name the orchestrator.

pub mod model;
mod wake;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, Global, IntoElement, KeyBinding,
    Render, Role, SharedString, WeakEntity, Window, actions, div, px,
};
use serde_json::Value;
use t3_chat::ChatView;
use t3_composer::catalog::RuntimeMode;
use t3_state::{AppState, Route, ThreadId};
use t3_ui::metrics::{CONTROL_RADIUS, TEXT_LG, TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{
    ActivePalette as _, Badge, Banner, Card, EmptyState, Icon, IconButton, IconName, Spinner,
    StatusDot, Tone, ToolbarButton, ToolbarButtonStyle,
};

use model::{HostChoice, Session};

actions!(orchestrator, [Open]);

/// Default key for [`Open`] (`mod+shift+o`).
pub const OPEN_KEYS: &str = "cmd-shift-o";
const SESSIONS_WIDTH: f32 = 300.;
const FULL_ACCESS_REASON: &str =
    "Full access lets it steer full-access sessions and run worktree setup scripts.";

/// The app state the newest orchestrator view serves; the wake rows and [`Open`] use it.
struct Current(WeakEntity<AppState>);

impl Global for Current {}

pub(crate) fn current_state(cx: &App) -> Option<Entity<AppState>> {
    cx.try_global::<Current>()?.0.upgrade()
}

/// Registers [`Open`] with its key and the wake row renderer. Call after `t3_chat::init`.
pub fn init(cx: &mut App) {
    t3_chat_rows::init(cx);
    t3_chat_rows::register(t3_chat_rows::NOTIFICATION, wake::render, cx);
    cx.bind_keys([KeyBinding::new(OPEN_KEYS, Open, None)]);
    cx.on_action(|_: &Open, cx| {
        if let Some(state) = current_state(cx) {
            state.update(cx, |state, cx| state.navigate(Route::Orchestrator, cx));
        }
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No server config yet, or the shell has not arrived to tell whether the thread exists.
    Loading,
    /// No orchestrator; `replaced` when the pointer names an archived or deleted thread.
    Create {
        replaced: bool,
    },
    /// `orchestrator.ensure` answered; waiting for the thread to reach the shell.
    Starting,
    Ready(ThreadId),
}

/// Asks the app to show Settings on its Orchestrator page; the view has already routed to
/// Settings, so ignoring the event leaves Settings on its current page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrchestratorEvent {
    OpenSettings,
}

pub struct OrchestratorView {
    state: Entity<AppState>,
    chat: Option<(ThreadId, Entity<ChatView>)>,
    host: Option<(String, String)>,
    runtime_mode: RuntimeMode,
    creating: bool,
    pending: Option<String>,
    error: Option<SharedString>,
    menu_open: bool,
    confirm_remove: bool,
    removing: bool,
}

impl OrchestratorView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(Current(state.downgrade()));
        cx.observe_in(&state, window, |this, _, window, cx| this.sync(window, cx))
            .detach();
        let mut this = Self {
            state,
            chat: None,
            host: None,
            runtime_mode: RuntimeMode::FullAccess,
            creating: false,
            pending: None,
            error: None,
            menu_open: false,
            confirm_remove: false,
            removing: false,
        };
        this.sync(window, cx);
        this
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    /// The embedded chat, once the orchestrator thread exists.
    pub fn chat(&self) -> Option<&Entity<ChatView>> {
        self.chat.as_ref().map(|(_, chat)| chat)
    }

    pub fn phase(&self, cx: &App) -> Phase {
        let app = self.state.read(cx);
        let Some(config) = &app.server_config else {
            return Phase::Loading;
        };
        let pointer = model::pointer(config);
        if let Some(id) = &pointer
            && app.threads.iter().any(|thread| &thread.id.0 == id)
        {
            return Phase::Ready(ThreadId(id.clone()));
        }
        if self.pending.is_some() {
            return Phase::Starting;
        }
        match pointer {
            Some(_) if app.projects.is_empty() => Phase::Loading,
            pointer => Phase::Create {
                replaced: pointer.is_some(),
            },
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.phase(cx) {
            Phase::Ready(id) => {
                self.pending = None;
                if self.chat.as_ref().is_none_or(|(open, _)| open != &id) {
                    let state = self.state.clone();
                    let chat = cx.new(|cx| {
                        ChatView::pinned(state, id.clone(), Route::Orchestrator, window, cx)
                    });
                    self.chat = Some((id, chat));
                }
            }
            Phase::Create { .. } => {
                self.chat = None;
                self.menu_open = false;
                self.confirm_remove = false;
            }
            Phase::Loading | Phase::Starting => {}
        }
        cx.notify();
    }

    pub fn sessions(&self, cx: &App) -> Vec<Session> {
        let Some((id, _)) = &self.chat else {
            return Vec::new();
        };
        let app = self.state.read(cx);
        model::sessions(
            &id.0,
            &app.threads,
            &app.projects,
            app.server_config.as_ref(),
        )
    }

    fn hosts(&self, cx: &App) -> Vec<HostChoice> {
        self.state
            .read(cx)
            .server_config
            .as_ref()
            .map(model::host_choices)
            .unwrap_or_default()
    }

    fn selected_host(&self, hosts: &[HostChoice]) -> Option<(String, String)> {
        self.host
            .clone()
            .filter(|(instance, _)| hosts.iter().any(|h| &h.instance_id == instance))
            .or_else(|| model::initial_host(hosts))
    }

    fn select_host(&mut self, host: &HostChoice, cx: &mut Context<Self>) {
        if let Some(model) = host.default_model.clone() {
            self.host = Some((host.instance_id.clone(), model));
            cx.notify();
        }
    }

    fn call(&self, method: &str, payload: Value, cx: &mut Context<Self>) -> Option<CallTask> {
        let call = self.state.read(cx).client()?.call(method, payload);
        Some(cx.background_spawn(call))
    }

    /// Calls `orchestrator.ensure` with the chosen host and runtime mode.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let hosts = self.hosts(cx);
        let Some((instance, model)) = self.selected_host(&hosts) else {
            return;
        };
        let payload = model::ensure_payload(&instance, &model, self.runtime_mode.wire());
        let Some(task) = self.call("orchestrator.ensure", payload, cx) else {
            self.error = Some("Not connected to a server.".into());
            cx.notify();
            return;
        };
        self.creating = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.creating = false;
                match result {
                    Ok(answer) => {
                        this.pending = answer["threadId"].as_str().map(str::to_owned);
                    }
                    Err(error) => {
                        this.error =
                            Some(format!("Could not create the orchestrator: {error}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Clears the pointer; the thread stays an ordinary thread.
    pub fn remove(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.call("server.updateSettings", model::remove_payload(), cx) else {
            self.error = Some("Not connected to a server.".into());
            cx.notify();
            return;
        };
        self.removing = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.removing = false;
                this.confirm_remove = false;
                if let Err(error) = result {
                    this.error = Some(format!("Could not remove the orchestrator: {error}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_settings(&self, cx: &mut Context<Self>) {
        self.navigate(Route::Settings, cx);
        cx.emit(OrchestratorEvent::OpenSettings);
    }

    fn navigate(&self, route: Route, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.navigate(route, cx));
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let error = self.error.clone()?;
        Some(
            Banner::new("orchestrator.error", Tone::Error, error)
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.error = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn render_create(&self, replaced: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let hosts = self.hosts(cx);
        let selected = self.selected_host(&hosts);
        let heading = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::Bot)
                    .size(px(28.))
                    .text_color(p.text_muted),
            )
            .child(
                div()
                    .text_size(TEXT_LG)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child("Create your orchestrator"),
            )
            .child(
                div()
                    .text_size(TEXT_MD)
                    .text_color(p.text_muted)
                    .text_center()
                    .child(
                        "One conversation that rolls over by itself and keeps its memory. \
                         Ask it to start, watch and report on sessions in any project.",
                    ),
            );
        let body: AnyElement = if hosts.is_empty() {
            EmptyState::new(
                "orchestrator.no-hosts",
                IconName::TriangleAlert,
                "No Claude or Codex provider is enabled",
            )
            .description(
                "The orchestrator runs on a Claude or Codex subscription. Enable one in Settings.",
            )
            .action(
                ToolbarButton::new("orchestrator.open-settings", "Open Settings")
                    .style(ToolbarButtonStyle::Outline)
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .into_any_element()
        } else {
            self.render_create_form(&hosts, selected, cx)
                .into_any_element()
        };
        div()
            .id("orchestrator.create-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .id("orchestrator.create-state")
                    .accessibility_id("orchestrator.create-state")
                    .role(Role::Region)
                    .aria_label("Create your orchestrator")
                    .w_full()
                    .max_w(px(560.))
                    .mx_auto()
                    .px_6()
                    .py_10()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(heading)
                    .when(replaced, |this| {
                        this.child(
                            Banner::new(
                                "orchestrator.replaced",
                                Tone::Info,
                                "Your previous orchestrator thread was archived or deleted",
                            )
                            .description("Create a new one. The old thread is left as it is."),
                        )
                    })
                    .child(body)
                    .test_support(),
            )
            .into_any_element()
    }

    fn render_create_form(
        &self,
        hosts: &[HostChoice],
        selected: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = *cx.palette();
        let (instance, model) = selected.clone().unzip();
        let host_rows = hosts.iter().map(|host| {
            let active = instance.as_deref() == Some(host.instance_id.as_str());
            let id = format!("orchestrator.host-{}", host.instance_id);
            let label = match &host.account {
                Some(account) => format!("{}, {account}", host.display_name),
                None => host.display_name.clone(),
            };
            let choice = host.clone();
            div()
                .id(SharedString::from(id.clone()))
                .accessibility_id(SharedString::from(id))
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(active)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(CONTROL_RADIUS)
                .border_1()
                .border_color(if active { p.accent } else { p.border })
                .when(active, |this| this.bg(p.accent_surface))
                .cursor_pointer()
                .hover(|style| style.bg(p.muted))
                .on_click(cx.listener(move |this, _, _, cx| this.select_host(&choice, cx)))
                .child(
                    Icon::new(if active {
                        IconName::CircleCheck
                    } else {
                        IconName::Bot
                    })
                    .size(px(15.))
                    .text_color(if active { p.accent } else { p.text_muted }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(TEXT_MD)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(host.display_name.clone()),
                        )
                        .when_some(host.account.clone(), |this, account| {
                            this.child(
                                div()
                                    .truncate()
                                    .text_size(TEXT_SM)
                                    .text_color(p.text_muted)
                                    .child(account),
                            )
                        }),
                )
                .when(!host.ready, |this| {
                    this.child(
                        Badge::new(
                            format!("orchestrator.host-status-{}", host.instance_id),
                            "Not ready",
                        )
                        .tone(Tone::Warning),
                    )
                })
                .test_support()
        });
        let models = hosts
            .iter()
            .find(|host| instance.as_deref() == Some(host.instance_id.as_str()))
            .map(|host| host.models.clone())
            .unwrap_or_default();
        let model_chips = models.into_iter().map(|entry| {
            let active = model.as_deref() == Some(entry.slug.as_str());
            let instance = instance.clone().unwrap_or_default();
            let slug = entry.slug.clone();
            chip(
                format!("orchestrator.model-{}", entry.slug),
                entry.name,
                active,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.host = Some((instance.clone(), slug.clone()));
                cx.notify();
            }))
            .test_support()
        });
        let mode_chips = RuntimeMode::ALL.into_iter().map(|mode| {
            chip(
                format!("orchestrator.mode-{}", mode.wire()),
                mode.label().into(),
                self.runtime_mode == mode,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.runtime_mode = mode;
                cx.notify();
            }))
            .test_support()
        });
        let mode_note = if self.runtime_mode == RuntimeMode::FullAccess {
            FULL_ACCESS_REASON
        } else {
            self.runtime_mode.description()
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Card::new("orchestrator.host-card")
                    .title("Subscription")
                    .description(
                        "Claude or Codex hosts the orchestrator. Workers can use any provider.",
                    )
                    .child(div().flex().flex_col().gap_1p5().children(host_rows))
                    .child(field_label("Model", cx))
                    .child(div().flex().flex_wrap().gap_1p5().children(model_chips)),
            )
            .child(
                Card::new("orchestrator.access-card")
                    .title("Access")
                    .child(div().flex().flex_wrap().gap_1p5().children(mode_chips))
                    .child(
                        div()
                            .id("orchestrator.mode-note")
                            .text_size(TEXT_SM)
                            .text_color(p.text_muted)
                            .child(mode_note),
                    ),
            )
            .children(self.render_error(cx))
            .child(
                div().flex().justify_end().child(
                    ToolbarButton::new("orchestrator.create", "Create orchestrator")
                        .icon(IconName::Plus)
                        .style(ToolbarButtonStyle::Primary)
                        .loading(self.creating)
                        .disabled(self.creating || selected.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                ),
            )
    }

    fn render_ready(&self, chat: Entity<ChatView>, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let hint = self
            .state
            .read(cx)
            .server_config
            .as_ref()
            .map(model::worker_hint)
            .unwrap_or_default();
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(chat))
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("orchestrator.worker-hint")
                            .accessibility_id("orchestrator.worker-hint")
                            .role(Role::Note)
                            .aria_label(hint.clone())
                            .w_full()
                            .max_w(px(780.))
                            .px_6()
                            .pb_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .text_size(TEXT_XS)
                            .text_color(p.text_muted)
                            .child(div().min_w_0().truncate().child(hint))
                            .child(link(
                                "orchestrator.worker-settings",
                                "Change",
                                cx.listener(|this, _, _, cx| this.open_settings(cx)),
                                cx,
                            ))
                            .test_support(),
                    ),
            );
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(main)
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(SESSIONS_WIDTH))
                    .h_full()
                    .border_l_1()
                    .border_color(p.border)
                    .child(self.render_sessions(cx)),
            )
            .into_any_element()
    }

    fn render_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let sessions = self.sessions(cx);
        let needs_you = sessions
            .iter()
            .filter(|s| s.status == model::SessionStatus::NeedsInput)
            .count();
        let rows: Vec<AnyElement> = sessions
            .into_iter()
            .map(|session| self.render_session(session, cx).into_any_element())
            .collect();
        let body = if rows.is_empty() {
            EmptyState::new(
                "orchestrator.sessions-empty",
                IconName::Bot,
                "No sessions yet",
            )
            .description("Ask the orchestrator to start one. Sessions it watches show up here.")
            .into_any_element()
        } else {
            div()
                .id("orchestrator.sessions-list")
                .accessibility_id("orchestrator.sessions-list")
                .role(Role::List)
                .aria_label("Watched sessions")
                .size_full()
                .overflow_y_scroll()
                .p_1p5()
                .flex()
                .flex_col()
                .gap_0p5()
                .children(rows)
                .test_support()
                .into_any_element()
        };
        let header = div()
            .flex_shrink_0()
            .h(px(46.))
            .pl_4()
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(TEXT_MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child("Sessions"),
            )
            .when(needs_you > 0, |this| {
                this.child(
                    Badge::new(
                        "orchestrator.needs-you",
                        format!(
                            "{needs_you} need{} you",
                            if needs_you == 1 { "s" } else { "" }
                        ),
                    )
                    .tone(Tone::Warning),
                )
            })
            .child(
                IconButton::new(
                    "orchestrator.menu",
                    IconName::Ellipsis,
                    "Orchestrator actions",
                )
                .selected(self.menu_open)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu_open = !this.menu_open;
                    cx.notify();
                })),
            );
        div()
            .id("orchestrator.sessions")
            .accessibility_id("orchestrator.sessions")
            .role(Role::Region)
            .aria_label("Sessions")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .children(
                        self.render_error(cx)
                            .map(|banner| div().p_2().child(banner)),
                    )
                    .when(self.confirm_remove, |this| {
                        this.child(div().p_2().child(self.render_confirm(cx)))
                    })
                    .child(div().flex_1().min_h_0().child(body))
                    .when(self.menu_open, |this| this.child(self.render_menu(cx))),
            )
            .test_support()
    }

    fn render_session(&self, session: Session, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let id = format!("orchestrator.session-{}", session.id);
        let detail = [session.project.as_str(), session.provider.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let route = Route::Thread(ThreadId(session.id.clone()));
        let status = session.status;
        div()
            .id(SharedString::from(id.clone()))
            .accessibility_id(SharedString::from(id.clone()))
            .role(Role::ListItem)
            .aria_label(format!("{}, {}", session.title, status.label()))
            .w_full()
            .px_2()
            .py_1p5()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .rounded(CONTROL_RADIUS)
            .cursor_pointer()
            .hover(|style| style.bg(p.muted))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(route.clone(), cx)))
            .child(StatusDot::new(
                format!("{id}.dot"),
                status.tone(),
                status.label(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(TEXT_MD)
                            .text_color(p.text)
                            .child(session.title),
                    )
                    .when(!detail.is_empty(), |this| {
                        this.child(
                            div()
                                .truncate()
                                .text_size(TEXT_XS)
                                .text_color(p.text_muted)
                                .child(detail),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}.status")))
                    .flex_shrink_0()
                    .text_size(TEXT_XS)
                    .text_color(match status.tone() {
                        Tone::Warning => p.warning,
                        Tone::Error => p.error,
                        Tone::Info => p.info,
                        Tone::Success => p.success,
                        Tone::Neutral => p.text_muted,
                    })
                    .child(status.label()),
            )
            .test_support()
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let item = |id: &'static str, label: &'static str, icon: IconName| {
            div()
                .id(id)
                .accessibility_id(id)
                .role(Role::MenuItem)
                .aria_label(label)
                .px_2()
                .py_1p5()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(CONTROL_RADIUS)
                .text_size(TEXT_MD)
                .text_color(p.text)
                .cursor_pointer()
                .hover(|style| style.bg(p.muted))
                .child(Icon::new(icon).size(px(14.)).text_color(p.text_muted))
                .child(label)
        };
        div()
            .id("orchestrator.menu-list")
            .accessibility_id("orchestrator.menu-list")
            .role(Role::Menu)
            .aria_label("Orchestrator actions")
            .absolute()
            .top_1()
            .right_2()
            .min_w(px(210.))
            .p_1()
            .flex()
            .flex_col()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(p.border)
            .bg(p.surface_raised)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu_open = false;
                cx.notify();
            }))
            .child(
                item(
                    "orchestrator.menu.settings",
                    "Orchestrator settings",
                    IconName::Settings,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu_open = false;
                    this.open_settings(cx);
                }))
                .test_support(),
            )
            .child(
                item(
                    "orchestrator.menu.remove",
                    "Remove orchestrator…",
                    IconName::Close,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu_open = false;
                    this.confirm_remove = true;
                    cx.notify();
                }))
                .test_support(),
            )
            .test_support()
    }

    fn render_confirm(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Card::new("orchestrator.remove-card")
            .title("Remove the orchestrator?")
            .description(
                "Its conversation stays as an ordinary thread under No project. You can create a new \
                 orchestrator at any time.",
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        ToolbarButton::new("orchestrator.remove-cancel", "Cancel")
                            .style(ToolbarButtonStyle::Outline)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_remove = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        ToolbarButton::new("orchestrator.remove-confirm", "Remove")
                            .style(ToolbarButtonStyle::Danger)
                            .loading(self.removing)
                            .disabled(self.removing)
                            .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                    ),
            )
    }
}

type CallTask = gpui_kit::Task<Result<Value, t3_client::Error>>;

fn field_label(label: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(TEXT_SM)
        .font_weight(FontWeight::MEDIUM)
        .text_color(cx.palette().text_muted)
        .child(label)
}

fn chip(id: String, label: String, active: bool, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let p = *cx.palette();
    div()
        .id(SharedString::from(id.clone()))
        .accessibility_id(SharedString::from(id))
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(active)
        .px_2p5()
        .py_1()
        .rounded(px(999.))
        .border_1()
        .border_color(if active { p.accent } else { p.border })
        .when(active, |this| this.bg(p.accent_surface))
        .text_size(TEXT_SM)
        .text_color(if active {
            p.accent_surface_foreground
        } else {
            p.text
        })
        .cursor_pointer()
        .hover(|style| style.bg(p.muted))
        .child(label)
}

fn link(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .accessibility_id(id)
        .role(Role::Link)
        .aria_label(label)
        .flex_shrink_0()
        .text_color(cx.palette().accent)
        .cursor_pointer()
        .hover(|style| style.underline())
        .on_click(on_click)
        .child(label)
        .test_support()
}

impl EventEmitter<OrchestratorEvent> for OrchestratorView {}

impl Render for OrchestratorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("orchestrator.root")
            .size_full()
            .bg(cx.palette().canvas);
        match self.phase(cx) {
            Phase::Ready(_) => match self.chat.as_ref().map(|(_, chat)| chat.clone()) {
                Some(chat) => root.child(self.render_ready(chat, cx)),
                None => root,
            },
            Phase::Create { replaced } => root.child(self.render_create(replaced, cx)),
            Phase::Loading | Phase::Starting => {
                let label = if self.pending.is_some() {
                    "Starting your orchestrator…"
                } else {
                    "Loading…"
                };
                root.flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new("orchestrator.loading").label(label))
            }
        }
    }
}
