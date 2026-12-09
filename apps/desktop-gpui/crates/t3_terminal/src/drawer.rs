//! Bottom terminal drawer under the main area, one tab set per thread (as on the web).
//!
//! Sessions of every thread stay attached while another thread is shown, so a running shell
//! survives thread switches. Running terminals the server already has for a thread (after a
//! restart of Tern) join that thread's tabs when its drawer opens.

use std::collections::HashMap;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Context, DragMoveEvent, Entity, EventEmitter, Focusable as _, FontWeight, Global,
    IntoElement, MouseButton, Pixels, Render, Role, SharedString, Task, WeakEntity, Window,
    actions, div, px,
};
use serde_json::{Value, json};
use t3_client::Client;
use t3_state::{AppState, Route};
use t3_ui::metrics::{TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, IconButton, IconName};

use crate::session::{Status, TerminalSession};
use crate::view::TerminalView;
use crate::vt::{Rgb, Theme};

actions!(
    terminal,
    [
        Toggle,
        NewTerminal,
        CloseTerminal,
        PreviousTerminal,
        NextTerminal
    ]
);

/// Web defaults (`packages/shared/src/keybindings.ts`).
pub const TOGGLE_KEYS: &str = "cmd-j";
pub const NEW_KEYS: &str = "cmd-n";
pub const CLOSE_KEYS: &str = "cmd-w";
pub const PREVIOUS_KEYS: &str = "cmd-shift-[";
pub const NEXT_KEYS: &str = "cmd-shift-]";

const DEFAULT_HEIGHT: Pixels = px(280.);
const MIN_HEIGHT: Pixels = px(120.);
/// The chat above the drawer keeps room for its header and composer; a shorter window shrinks
/// the drawer first.
const MAIN_MIN_HEIGHT: Pixels = px(220.);
const HEADER_HEIGHT: Pixels = px(32.);
const INITIAL_GRID: (u16, u16) = (80, 24);

fn rgb_of(color: gpui_kit::Hsla) -> Rgb {
    let rgba = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    Rgb::new(byte(rgba.r), byte(rgba.g), byte(rgba.b))
}

#[derive(Default)]
struct Drawers(Vec<WeakEntity<TerminalDrawer>>);

impl Global for Drawers {}

pub(crate) fn init_actions(cx: &mut App) {
    cx.on_action(|_: &Toggle, cx| {
        let drawers = cx
            .try_global::<Drawers>()
            .map(|d| d.0.clone())
            .unwrap_or_default();
        for drawer in drawers.iter().filter_map(WeakEntity::upgrade) {
            drawer.update(cx, |drawer, cx| drawer.toggle(cx));
        }
    });
}

struct ThreadTerminals {
    open: bool,
    tabs: Vec<Entity<TerminalView>>,
    active: usize,
    height: Pixels,
    /// The terminal had the keyboard when this thread was left.
    focused: bool,
}

impl Default for ThreadTerminals {
    fn default() -> Self {
        Self {
            open: false,
            tabs: Vec::new(),
            active: 0,
            height: DEFAULT_HEIGHT,
            focused: false,
        }
    }
}

struct DrawerResize;
struct ResizeGhost;

impl Render for ResizeGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub enum DrawerEvent {
    /// The drawer hid while its terminal had the keyboard; the host should focus the chat.
    ReturnFocus,
}

impl EventEmitter<DrawerEvent> for TerminalDrawer {}

/// Hosts the main view with the current thread's terminal drawer below it.
pub struct TerminalDrawer {
    state: Entity<AppState>,
    main: AnyView,
    threads: HashMap<String, ThreadTerminals>,
    /// The thread the drawer last showed.
    shown: Option<String>,
    focus_pending: bool,
    /// Running terminal ids per thread, from `subscribeTerminalMetadata`.
    server_terminals: HashMap<String, Vec<String>>,
    metadata: Option<(Client, Task<()>)>,
    dark: bool,
}

impl TerminalDrawer {
    pub fn new(state: Entity<AppState>, main: AnyView, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, _, cx| {
            this.watch_metadata(cx);
            this.follow_route(cx);
            cx.notify();
        })
        .detach();
        let weak = cx.entity().downgrade();
        cx.default_global::<Drawers>().0.push(weak);
        let mut this = Self {
            state,
            main,
            threads: HashMap::new(),
            shown: None,
            focus_pending: false,
            server_terminals: HashMap::new(),
            metadata: None,
            dark: cx.palette().is_dark,
        };
        this.watch_metadata(cx);
        this
    }

    pub fn set_main(&mut self, main: AnyView, cx: &mut Context<Self>) {
        self.main = main;
        cx.notify();
    }

    fn current_thread(&self, cx: &App) -> Option<String> {
        match &self.state.read(cx).route {
            Route::Thread(id) => Some(id.0.clone()),
            _ => None,
        }
    }

    /// Coming back to a thread whose terminal had the keyboard gives it back (the chat focuses
    /// its composer on open; the drawer focuses after that, at render).
    fn follow_route(&mut self, cx: &App) {
        let thread = self.current_thread(cx);
        if thread == self.shown {
            return;
        }
        self.shown = thread.clone();
        if thread
            .and_then(|thread| self.threads.get(&thread))
            .is_some_and(|t| t.open && t.focused && !t.tabs.is_empty())
        {
            self.focus_pending = true;
        }
    }

    fn client(&self, cx: &App) -> Option<Client> {
        self.state.read(cx).client().cloned()
    }

    /// Keeps one metadata stream on the current client (a new connection gets a new one).
    fn watch_metadata(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client(cx) else {
            self.metadata = None;
            return;
        };
        if self
            .metadata
            .as_ref()
            .is_some_and(|(current, _)| current.state().same_channel(&client.state()))
        {
            return;
        }
        let subscription = client.subscribe("subscribeTerminalMetadata", json!({}));
        let task = cx.spawn(async move |this, cx| {
            while let Some(Ok(item)) = subscription.next_item().await {
                if this
                    .update(cx, |this, cx| this.apply_metadata(&item, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.metadata = Some((client, task));
    }

    fn apply_metadata(&mut self, item: &Value, cx: &mut Context<Self>) {
        let running = |summary: &Value| {
            matches!(
                summary["status"].as_str(),
                Some("running") | Some("starting")
            )
        };
        let key = |summary: &Value| {
            (
                summary["threadId"].as_str().unwrap_or_default().to_string(),
                summary["terminalId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        };
        let upsert = |terminals: &mut HashMap<String, Vec<String>>, summary: &Value| {
            let (thread, terminal) = key(summary);
            let ids = terminals.entry(thread).or_default();
            ids.retain(|id| *id != terminal);
            if running(summary) {
                ids.push(terminal);
            }
        };
        match item["type"].as_str() {
            Some("snapshot") => {
                self.server_terminals.clear();
                for summary in item["terminals"].as_array().into_iter().flatten() {
                    upsert(&mut self.server_terminals, summary);
                }
            }
            Some("upsert") => upsert(&mut self.server_terminals, &item["terminal"]),
            Some("remove") => {
                let (thread, terminal) = key(item);
                if let Some(ids) = self.server_terminals.get_mut(&thread) {
                    ids.retain(|id| *id != terminal);
                }
            }
            _ => return,
        }
        let open_threads: Vec<String> = self
            .threads
            .iter()
            .filter(|(_, terminals)| !terminals.tabs.is_empty())
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread in open_threads {
            self.adopt_server_terminals(&thread, cx);
        }
    }

    /// Adds tabs for running server terminals of `thread` that no tab shows yet.
    fn adopt_server_terminals(&mut self, thread: &str, cx: &mut Context<Self>) {
        let ids = self
            .server_terminals
            .get(thread)
            .cloned()
            .unwrap_or_default();
        for id in ids {
            let known = self.threads.get(thread).is_some_and(|terminals| {
                terminals
                    .tabs
                    .iter()
                    .any(|tab| tab.read(cx).session().read(cx).terminal_id == id)
            });
            if !known {
                self.add_tab(thread, id, false, cx);
            }
        }
    }

    /// `worktreePath` when the thread has one, else its project's `workspaceRoot` (web rule).
    fn launch_location(&self, thread: &str, cx: &App) -> Option<(String, Option<String>)> {
        let app = self.state.read(cx);
        let summary = app.threads.iter().find(|t| t.id.0 == thread)?;
        let worktree = summary.row["worktreePath"].as_str().map(str::to_string);
        let project_root = summary.project_id.as_ref().and_then(|project| {
            app.projects
                .iter()
                .find(|p| &p.id == project)
                .and_then(|p| p.row["workspaceRoot"].as_str().map(str::to_string))
        });
        let cwd = worktree.clone().or(project_root)?;
        Some((cwd, worktree))
    }

    /// The web's ANSI colors on the app's terminal surface colors.
    fn theme(cx: &App) -> Theme {
        let palette = cx.palette();
        let base = if palette.is_dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        Theme {
            fg: rgb_of(palette.terminal_foreground),
            bg: rgb_of(palette.terminal_background),
            ..base
        }
    }

    fn sync_theme(&mut self, cx: &mut Context<Self>) {
        let dark = cx.palette().is_dark;
        if self.dark == dark {
            return;
        }
        self.dark = dark;
        let sessions: Vec<_> = self
            .threads
            .values()
            .flat_map(|terminals| &terminals.tabs)
            .map(|tab| tab.read(cx).session().clone())
            .collect();
        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                let theme = Self::theme(cx);
                for session in sessions {
                    session.update(cx, |session, cx| session.set_theme(&theme, cx));
                }
            });
        })
        .detach();
    }

    fn add_tab(&mut self, thread: &str, terminal_id: String, focus: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client(cx) else {
            return;
        };
        let location = self.launch_location(thread, cx);
        let theme = Self::theme(cx);
        let thread_id = thread.to_string();
        let session = cx.new(|cx| {
            TerminalSession::attach(
                client,
                thread_id,
                terminal_id,
                location,
                INITIAL_GRID,
                &theme,
                cx,
            )
        });
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let view = cx.new(|cx| TerminalView::new(session, cx));
        let terminals = self.threads.entry(thread.to_string()).or_default();
        terminals.tabs.push(view);
        if focus || terminals.tabs.len() == 1 {
            terminals.active = terminals.tabs.len() - 1;
        }
        self.focus_pending |= focus;
        cx.notify();
    }

    fn next_terminal_id(&self, thread: &str, cx: &App) -> String {
        let taken: Vec<String> = self
            .threads
            .get(thread)
            .into_iter()
            .flat_map(|t| &t.tabs)
            .map(|tab| tab.read(cx).session().read(cx).terminal_id.clone())
            .chain(
                self.server_terminals
                    .get(thread)
                    .cloned()
                    .unwrap_or_default(),
            )
            .collect();
        (1..)
            .map(|n| format!("term-{n}"))
            .find(|id| !taken.contains(id))
            .unwrap_or_else(|| "term-1".into())
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else {
            return;
        };
        let open = !self.threads.get(&thread).is_some_and(|t| t.open);
        self.set_open(&thread, open, cx);
    }

    fn set_open(&mut self, thread: &str, open: bool, cx: &mut Context<Self>) {
        if !open {
            self.hide(thread, cx);
            return;
        }
        self.threads.entry(thread.to_string()).or_default().open = true;
        if self.threads[thread].tabs.is_empty() {
            let id = self.next_terminal_id(thread, cx);
            let first = self
                .server_terminals
                .get(thread)
                .and_then(|ids| ids.first().cloned())
                .unwrap_or(id);
            self.add_tab(thread, first, true, cx);
            self.adopt_server_terminals(thread, cx);
        }
        self.focus_pending = true;
        cx.notify();
    }

    /// Hiding the drawer that has the keyboard hands it back to the host
    /// ([`DrawerEvent::ReturnFocus`]); otherwise keystrokes would go nowhere.
    fn hide(&mut self, thread: &str, cx: &mut Context<Self>) {
        let terminals = self.threads.entry(thread.to_string()).or_default();
        terminals.open = false;
        if std::mem::take(&mut terminals.focused) {
            cx.emit(DrawerEvent::ReturnFocus);
        }
        cx.notify();
    }

    fn new_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.current_thread(cx) {
            let id = self.next_terminal_id(&thread, cx);
            self.add_tab(&thread, id, true, cx);
            self.threads.entry(thread).or_default().open = true;
        }
    }

    fn close_terminal(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else {
            return;
        };
        let Some(terminals) = self.threads.get_mut(&thread) else {
            return;
        };
        let index = index.unwrap_or(terminals.active);
        if index >= terminals.tabs.len() {
            return;
        }
        let view = terminals.tabs.remove(index);
        let session = view.read(cx).session().clone();
        let closed_id = session.read(cx).terminal_id.clone();
        session.update(cx, |session, cx| session.close(cx));
        if let Some(ids) = self.server_terminals.get_mut(&thread) {
            ids.retain(|id| *id != closed_id);
        }
        let terminals = self.threads.entry(thread.clone()).or_default();
        if terminals.tabs.is_empty() {
            terminals.active = 0;
            self.hide(&thread, cx);
        } else {
            if terminals.active > index || terminals.active >= terminals.tabs.len() {
                terminals.active = terminals.active.saturating_sub(1);
            }
            self.focus_pending = true;
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else {
            return;
        };
        if let Some(terminals) = self.threads.get_mut(&thread)
            && !terminals.tabs.is_empty()
        {
            let count = terminals.tabs.len() as isize;
            terminals.active = (terminals.active as isize + delta).rem_euclid(count) as usize;
            self.focus_pending = true;
            cx.notify();
        }
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.current_thread(cx)
            && let Some(terminals) = self.threads.get_mut(&thread)
            && index < terminals.tabs.len()
        {
            terminals.active = index;
            self.focus_pending = true;
            cx.notify();
        }
    }

    /// Drawer facts for `t3-drive state` (`/app/terminal/...`).
    pub fn to_json(&mut self, cx: &mut Context<Self>) -> Value {
        let thread = self.current_thread(cx);
        let Some(terminals) = thread.as_ref().and_then(|t| self.threads.get(t)) else {
            return json!({"open": false, "tabs": [], "height": f32::from(DEFAULT_HEIGHT)});
        };
        let active = terminals.active;
        let open = terminals.open;
        let tabs: Vec<Value> = terminals
            .tabs
            .clone()
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let session = tab.read(cx).session().clone();
                session.update(cx, |session, _| {
                    let mut json = session.to_json();
                    if index != active {
                        json["lines"] = Value::Null;
                    }
                    json
                })
            })
            .collect();
        let sessions = self.threads.values().map(|t| t.tabs.len()).sum::<usize>();
        json!({
            "open": open,
            "active": active,
            "tabs": tabs,
            "height": f32::from(terminals.height),
            "focused": terminals.focused,
            "sessions": sessions,
        })
    }

    fn render_tab(
        &self,
        index: usize,
        view: &Entity<TerminalView>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = *cx.palette();
        let session = view.read(cx).session().read(cx);
        let id = session.terminal_id.clone();
        let number = id.strip_prefix("term-").unwrap_or(&id).to_string();
        let title = if session.label.is_empty() {
            format!("Terminal {number}")
        } else {
            session.label.clone()
        };
        let exited = matches!(session.status, Status::Exited(_) | Status::Closed);
        let tab_id = SharedString::from(format!("terminal.tab.{id}"));
        let close_id = SharedString::from(format!("terminal.tab.{id}.close"));
        div()
            .id(tab_id.clone())
            .accessibility_id(tab_id)
            .role(Role::Tab)
            .aria_label(SharedString::from(title.clone()))
            .aria_selected(active)
            .h(px(24.))
            .max_w(px(200.))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl_2()
            .pr_1()
            .rounded(px(6.))
            .text_size(TEXT_SM)
            .cursor_pointer()
            .when(active, |tab| {
                tab.bg(palette.accent_surface)
                    .text_color(palette.text)
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!active, |tab| {
                tab.text_color(palette.text_muted)
                    .hover(|tab| tab.bg(palette.accent_surface.opacity(0.5)))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.activate(index, cx)))
            .child(
                div()
                    .truncate()
                    .when(exited, |d| d.line_through())
                    .child(title),
            )
            .child(
                IconButton::new(close_id, IconName::Close, "Close terminal").on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_terminal(Some(index), cx)
                    },
                )),
            )
    }

    fn render_drawer(
        &mut self,
        thread: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = *cx.palette();
        let terminals = &self.threads[thread];
        let height = terminals.height;
        let active = terminals.active.min(terminals.tabs.len().saturating_sub(1));
        let view = terminals.tabs.get(active).cloned();
        if self.focus_pending
            && let Some(view) = &view
        {
            self.focus_pending = false;
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        // Recorded every frame: focus events only reach active windows.
        if let Some(view) = &view {
            let focused = view.read(cx).focus_handle(cx).is_focused(window);
            if let Some(terminals) = self.threads.get_mut(thread) {
                terminals.focused = focused;
            }
        }
        let terminals = &self.threads[thread];
        let tabs: Vec<_> = terminals
            .tabs
            .clone()
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                self.render_tab(index, tab, index == active, cx)
                    .into_any_element()
            })
            .collect();
        let status = view
            .as_ref()
            .map(|view| view.read(cx).session().read(cx).status.clone());
        let banner = match status {
            Some(Status::Exited(code)) => Some(match code {
                Some(code) => format!("Process exited with code {code}"),
                None => "Process exited".to_string(),
            }),
            Some(Status::Error(message)) => Some(message),
            _ => None,
        };
        div()
            .id("terminal.drawer")
            .accessibility_id("terminal.drawer")
            .role(Role::Group)
            .aria_label("Terminal")
            .key_context("TerminalDrawer")
            .on_action(cx.listener(|this, _: &NewTerminal, _, cx| this.new_terminal(cx)))
            .on_action(cx.listener(|this, _: &CloseTerminal, _, cx| this.close_terminal(None, cx)))
            .on_action(cx.listener(|this, _: &PreviousTerminal, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &NextTerminal, _, cx| this.step(1, cx)))
            .relative()
            .flex_shrink(1.)
            .min_h(MIN_HEIGHT)
            .h(height)
            .w_full()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(palette.border)
            .bg(palette.terminal_background)
            .child(
                div()
                    .id("terminal.resize")
                    .accessibility_id("terminal.resize")
                    .role(Role::Splitter)
                    .aria_label("Resize terminal")
                    .absolute()
                    .top(px(-3.))
                    .left_0()
                    .right_0()
                    .h(px(6.))
                    .cursor_row_resize()
                    // Keep focus in the terminal; a focusable ancestor would take it otherwise.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_drag(DrawerResize, |_, _, _, cx| cx.new(|_| ResizeGhost)),
            )
            .child(
                div()
                    .id("terminal.tabs")
                    .accessibility_id("terminal.tabs")
                    .role(Role::TabList)
                    .aria_label("Terminals")
                    .h(HEADER_HEIGHT)
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .overflow_hidden()
                            .children(tabs),
                    )
                    .child(
                        IconButton::new("terminal.new", IconName::Plus, "New terminal")
                            .keys(NEW_KEYS)
                            .on_click(cx.listener(|this, _, _, cx| this.new_terminal(cx))),
                    )
                    .child(
                        IconButton::new("terminal.hide", IconName::ChevronDown, "Hide terminal")
                            .keys(TOGGLE_KEYS)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    ),
            )
            .when_some(banner, |drawer, banner| {
                drawer.child(
                    div()
                        .id("terminal.status")
                        .accessibility_id("terminal.status")
                        .role(Role::Status)
                        .aria_label(SharedString::from(banner.clone()))
                        .flex_none()
                        .px_3()
                        .py_1()
                        .text_size(TEXT_XS)
                        .text_color(palette.text_muted)
                        .bg(palette.muted)
                        .child(banner),
                )
            })
            .child(div().flex_1().min_h_0().children(view))
    }
}

impl Render for TerminalDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_theme(cx);
        let thread = self.current_thread(cx).filter(|thread| {
            self.threads
                .get(thread)
                .is_some_and(|t| t.open && !t.tabs.is_empty())
        });
        let drawer = thread.map(|thread| self.render_drawer(&thread, window, cx));
        div()
            .id("terminal.host")
            .size_full()
            .flex()
            .flex_col()
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DrawerResize>, _, cx| {
                    let height = event.bounds.bottom() - event.event.position.y;
                    let max = (event.bounds.size.height - MAIN_MIN_HEIGHT).max(MIN_HEIGHT);
                    if let Some(thread) = this.current_thread(cx)
                        && let Some(terminals) = this.threads.get_mut(&thread)
                    {
                        terminals.height = height.clamp(MIN_HEIGHT, max).round();
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(MAIN_MIN_HEIGHT)
                    .child(self.main.clone()),
            )
            .children(drawer)
    }
}
