//! The view's side of the control socket: the draft-only composer, the semantic tree, input
//! injection, and the per-frame state machines behind `scroll`, `type` and `wait`.
//!
//! Input is injected with `Window::dispatch_event`/`dispatch_keystroke`, the window's own input
//! boundary, from next-frame callbacks (never during a draw), so the handlers, hit testing and
//! focus run exactly as they do for an OS event. Nothing here calls view methods to fake the
//! effect of an input.

use super::*;
use crate::control::proto::{Code, ControlError, Reply};
use crate::control::tree::{Node, Options, Predicate, Rect, Scroll, Virtual};
use crate::control::{self, MeasureLock};
use crate::probe::MeasureSession;
use futures::channel::oneshot;
use gpui::{
    FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource,
    TouchPhase, point,
};
use serde_json::{Value, json};
use std::time::Duration;

const SIDEBAR_WIDTH: f32 = 260.0;
const SIDEBAR_TITLE_HEIGHT: f32 = 40.0;
const SIDEBAR_STATUS_HEIGHT: f32 = 28.0;
const HEADER_HEIGHT: f32 = 40.0;
const STRIP_HEIGHT: f32 = 30.0;
const COMPOSER_HEIGHT: f32 = 44.0;
const COMPOSER_MARGIN_X: f32 = 16.0;
const COMPOSER_MARGIN_BOTTOM: f32 = 12.0;
/// Frames a scroll waits after its last wheel event so the profiler reports the final frame.
const DRAIN_FRAMES: u32 = 2;
/// Consecutive frames without movement that end a gesture at a boundary.
const STALL_FRAMES: u32 = 4;

// ---- composer ------------------------------------------------------------------------------

/// A draft-only text field: it takes key input and focus, and nothing sends it. It exists so
/// the benchmark's keystroke latency and `ready` have a text input to measure; the real
/// composer is Phase 2. Typed text arrives as `key_char` on key-down, the same event a real
/// keyboard produces; IME composition is not handled.
pub(super) struct Composer {
    pub(super) draft: String,
    pub(super) focus: FocusHandle,
    painted: bool,
}

impl Composer {
    pub(super) fn new(cx: &mut Context<AppView>) -> Self {
        Composer {
            draft: String::new(),
            focus: cx.focus_handle(),
            painted: false,
        }
    }

    pub(super) fn rendered(&self) -> bool {
        self.painted
    }
}

// ---- state ---------------------------------------------------------------------------------

/// Input a tick wants delivered once the view is released.
enum Injection {
    Input(PlatformInput),
    Key(Keystroke),
}

impl Injection {
    fn dispatch(self, view: &gpui::Entity<AppView>, window: &mut Window, cx: &mut App) {
        match self {
            Injection::Input(event) => {
                window.dispatch_event(event, cx);
            }
            Injection::Key(keystroke) => {
                view.update(cx, |this, _| this.begin_key_dispatch());
                window.dispatch_keystroke(keystroke.clone(), cx);
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            }
        }
    }
}

fn click_at(out: &mut Vec<Injection>, position: gpui::Point<gpui::Pixels>) {
    let modifiers = Modifiers::default();
    out.push(Injection::Input(PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers,
    })));
    out.push(Injection::Input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    })));
    out.push(Injection::Input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: 1,
    })));
}

pub(super) type RowBounds = std::rc::Rc<
    std::cell::RefCell<
        std::collections::BTreeMap<usize, (SharedString, gpui::Bounds<gpui::Pixels>)>,
    >,
>;

#[derive(Default)]
pub(super) struct ControlState {
    /// Draws so far: any two equal revisions have an equal tree.
    revision: u64,
    last_frame: Option<Instant>,
    pub(super) interactive: Option<Instant>,
    ready_waiters: Vec<oneshot::Sender<()>>,
    pub(super) thread_row_rendered: bool,
    tick_queued: bool,
    scroll: Option<ScrollRun>,
    typing: Option<TypeRun>,
    waiters: Vec<Waiter>,
}

impl ControlState {
    fn needs_tick(&self) -> bool {
        self.scroll.is_some()
            || self.typing.is_some()
            || self.waiters.iter().any(|w| w.predicate.uses_idle())
    }
}

struct ScrollRun {
    /// Signed: negative towards the start.
    remaining: f32,
    velocity: f32,
    trackpad: bool,
    began: bool,
    last: Instant,
    offset_before: f32,
    content_before: f32,
    scrolled: f32,
    stalled: u32,
    /// Set while a wheel event is in flight: the offset before it and whether it ends the run.
    in_flight: Option<(f32, bool)>,
    drain: Option<u32>,
    session: MeasureSession,
    _lock: MeasureLock,
    tx: oneshot::Sender<Reply>,
}

struct TypeRun {
    chars: Vec<char>,
    next: usize,
    gap: Duration,
    max_wait: Duration,
    phase: TypePhase,
    clicked_at: Option<Instant>,
    expected_draft_len: Option<usize>,
    latencies: Vec<f64>,
    timed_out: Vec<usize>,
    session: MeasureSession,
    _lock: MeasureLock,
    tx: oneshot::Sender<Reply>,
}

enum TypePhase {
    Start,
    Sent { key: Instant, deadline: Instant },
    Gap { until: Instant },
}

struct Waiter {
    predicate: Predicate,
    started: Instant,
    checked_revision: Option<u64>,
    tx: oneshot::Sender<Reply>,
}

fn round3(value: f32) -> f64 {
    (f64::from(value) * 1000.0).round() / 1000.0
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn rect_of(bounds: gpui::Bounds<gpui::Pixels>) -> Rect {
    rect(
        bounds.origin.x.as_f32(),
        bounds.origin.y.as_f32(),
        bounds.size.width.as_f32(),
        bounds.size.height.as_f32(),
    )
}

fn parse_chord(chord: &str) -> Result<Keystroke, ControlError> {
    let bad = || ControlError::bad(format!("cannot parse key chord `{chord}`"));
    let (key, held) = chord
        .rsplit_once('+')
        .map_or((chord, ""), |(held, key)| (key, held));
    // "+" on its own is the plus key.
    let (key, held) = if key.is_empty() && held.is_empty() {
        return Err(bad());
    } else if key.is_empty() {
        ("+", held.trim_end_matches('+'))
    } else {
        (key, held)
    };
    let mut modifiers = Modifiers::default();
    for name in held.split('+').filter(|name| !name.is_empty()) {
        match name.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "meta" | "platform" => modifiers.platform = true,
            "ctrl" | "control" => modifiers.control = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "fn" | "function" => modifiers.function = true,
            _ => return Err(bad()),
        }
    }
    let lowered = key.to_ascii_lowercase();
    let key = match lowered.as_str() {
        "return" | "enter" => "enter".to_owned(),
        "esc" | "escape" => "escape".to_owned(),
        " " | "space" => "space".to_owned(),
        "arrowup" => "up".to_owned(),
        "arrowdown" => "down".to_owned(),
        "arrowleft" => "left".to_owned(),
        "arrowright" => "right".to_owned(),
        _ if key.chars().count() == 1 => {
            let ch = key.chars().next().expect("one char");
            if ch.is_uppercase() {
                modifiers.shift = true;
            }
            ch.to_lowercase().collect()
        }
        other => other.to_owned(),
    };
    Ok(Keystroke {
        modifiers,
        key,
        key_char: None,
    }
    .with_simulated_ime())
}

fn char_keystroke(ch: char) -> Keystroke {
    let mut modifiers = Modifiers::default();
    let key = match ch {
        ' ' => "space".to_owned(),
        '\n' => "enter".to_owned(),
        '\t' => "tab".to_owned(),
        ch if ch.is_uppercase() => {
            modifiers.shift = true;
            ch.to_lowercase().collect()
        }
        ch => ch.to_string(),
    };
    Keystroke {
        modifiers,
        key,
        key_char: Some(ch.to_string()),
    }
}

fn modifiers_param(value: Option<&Value>) -> Result<Modifiers, ControlError> {
    let mut modifiers = Modifiers::default();
    let names: Vec<String> = match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) => text.split('+').map(str::to_owned).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Some(_) => return Err(ControlError::bad("`modifiers` must be an array or string")),
    };
    for name in names {
        match name.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "meta" | "platform" => modifiers.platform = true,
            "ctrl" | "control" => modifiers.control = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "fn" | "function" => modifiers.function = true,
            other => return Err(ControlError::bad(format!("unknown modifier `{other}`"))),
        }
    }
    Ok(modifiers)
}

fn hand_over(tx: oneshot::Sender<Reply>, reply: Reply) {
    let _ = tx.send(reply);
}

impl AppView {
    // ---- composer ----------------------------------------------------------------------

    pub(super) fn render_composer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.composer.painted = true;
        let empty = self.composer.draft.is_empty();
        div()
            .id("composer")
            .role(Role::TextInput)
            .aria_label("Message composer")
            .accessibility_id("composer")
            .key_context("Composer")
            .track_focus(&self.composer.focus)
            .flex_none()
            .h(px(COMPOSER_HEIGHT))
            .mx(px(COMPOSER_MARGIN_X))
            .mb(px(COMPOSER_MARGIN_BOTTOM))
            .px_3()
            .flex()
            .items_center()
            .rounded_lg()
            .border_1()
            .border_color(theme::BORDER)
            .focus(|style| style.border_color(theme::ACCENT))
            .bg(theme::SIDEBAR)
            .cursor_text()
            .text_color(if empty { theme::DIM } else { theme::TEXT })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, window, cx| {
                    window.focus(&this.composer.focus, cx);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.composer_key(event, cx);
            }))
            .child(div().min_w_0().truncate().child(if empty {
                SharedString::from("Message (draft only, not sent)")
            } else {
                SharedString::from(self.composer.draft.clone())
            }))
            .into_any_element()
    }

    fn composer_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.platform
            || keystroke.modifiers.control
            || keystroke.modifiers.function
        {
            return;
        }
        if keystroke.key == "backspace" {
            self.composer.draft.pop();
        } else if let Some(text) = keystroke
            .key_char
            .as_deref()
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
        {
            self.composer.draft.push_str(text);
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Wraps a timeline row so its painted bounds land in `row_bounds`.
    pub(super) fn track_row_bounds(
        &self,
        ix: usize,
        id: SharedString,
        row: AnyElement,
    ) -> AnyElement {
        let rows = self.row_bounds.clone();
        div()
            .w_full()
            .on_children_prepainted(move |bounds, _window, _cx| {
                if let Some(bounds) = bounds.first() {
                    rows.borrow_mut().insert(ix, (id.clone(), *bounds));
                }
            })
            .child(row)
            .into_any_element()
    }

    // ---- frame hooks ---------------------------------------------------------------------

    /// Called from `render`, inside the draw. Returns the typed-key mark for this frame.
    pub(super) fn control_on_render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Instant> {
        self.control.revision += 1;
        self.control.last_frame = Some(Instant::now());
        // This draw's rows re-register as the list paints them.
        self.row_bounds.borrow_mut().clear();
        // Evaluate the new revision after this render's layout and paint have finished.
        if (self.control.needs_tick() || !self.control.waiters.is_empty())
            && !self.control.tick_queued
        {
            self.queue_tick(window, cx);
        }
        let run = self.control.typing.as_mut()?;
        if let TypePhase::Sent { key, .. } = run.phase
            && run.expected_draft_len == Some(self.composer.draft.len())
            && self.composer.draft.ends_with(run.chars[run.next])
        {
            run.expected_draft_len = None;
            return Some(key);
        }
        None
    }

    fn queue_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.control.tick_queued = true;
        let view = cx.entity();
        // Input is dispatched with the view released: its handlers update the view.
        window.on_next_frame(move |window, cx| {
            let injections = view.update(cx, |this, cx| this.control_tick(window, cx));
            if injections.is_empty() {
                return;
            }
            for injection in injections {
                injection.dispatch(&view, window, cx);
            }
            view.update(cx, |this, cx| this.control_settle(window, cx));
        });
    }

    fn control_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Injection> {
        self.control.tick_queued = false;
        self.probe.collect_events();
        let mut out = Vec::new();
        self.tick_scroll(cx, &mut out);
        self.tick_typing(window, &mut out);
        self.tick_waiters(window, cx);
        if self.control.needs_tick() {
            self.queue_tick(window, cx);
        }
        out
    }

    /// Reads what the frame's injected input did.
    fn control_settle(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.open.as_ref().map(|open| open.list.clone()) else {
            return;
        };
        let Some(run) = self.control.scroll.as_mut() else {
            return;
        };
        let Some((before, finishing)) = run.in_flight.take() else {
            return;
        };
        let moved = (ScrollBench::scroll_offset(&list) - before).abs();
        run.scrolled += moved;
        run.stalled = if moved > 0.0 { 0 } else { run.stalled + 1 };
        self.bench_scrolled = Some(moved > 0.0);
        if finishing || run.stalled >= STALL_FRAMES {
            run.remaining = 0.0;
            run.drain = Some(DRAIN_FRAMES);
        }
        cx.notify();
    }

    pub(super) fn control_mark_interactive(&mut self) {
        if !self.control.thread_row_rendered || self.control.interactive.is_some() {
            return;
        }
        self.control.interactive = Some(Instant::now());
        for waiter in self.control.ready_waiters.drain(..) {
            let _ = waiter.send(());
        }
    }

    // ---- ready ---------------------------------------------------------------------------

    /// `None` when the app is already interactive; otherwise resolves when it becomes so.
    pub(crate) fn control_ready(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<()>> {
        if self.control.interactive.is_some() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.control
            .ready_waiters
            .retain(|waiter| !waiter.is_canceled());
        self.control.ready_waiters.push(tx);
        Some(rx)
    }

    pub(crate) fn control_ready_result(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Value {
        let at = self.control.interactive.unwrap_or_else(Instant::now);
        json!({
            "interactiveMs": control::ms_since_start(at),
            "viewport": Self::viewport_json(window),
            "displayHz": window
                .refresh_interval(cx)
                .filter(|interval| !interval.is_zero())
                .map(|interval| (10.0 / interval.as_secs_f64()).round() / 10.0),
            "versions": { "gpui": control::GPUI_REV, "server": self.server_version() },
        })
    }

    pub(crate) fn control_ready_state(&self) -> Value {
        json!({
            "link": self.link.is_some(),
            "shellStatus": format!("{:?}", self.shell_status),
            "sidebarRows": self.sidebar.len(),
            "sidebarRendered": self.sidebar_rendered,
            "threadRowRendered": self.control.thread_row_rendered,
            "composerRendered": self.composer.rendered(),
            "thread": self.open.as_ref().map(|open| json!({
                "id": open.id.as_str(),
                "rows": open.chrome.rows,
                "paintedRows": open.painted_rows,
            })),
        })
    }

    fn server_version(&self) -> String {
        std::fs::read_to_string(self.config.repo_root.join("apps/server/package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|package| package.get("version")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned())
    }

    fn viewport_json(window: &Window) -> Value {
        let size = window.viewport_size();
        json!({
            "width": size.width.as_f32(),
            "height": size.height.as_f32(),
            "scaleFactor": window.scale_factor(),
        })
    }

    pub(crate) fn control_revision(&self) -> u64 {
        self.control.revision
    }

    // ---- tree ----------------------------------------------------------------------------

    /// The semantic tree: what an accessibility client would see, built from the view's own
    /// state and the layout GPUI last reported. Lists are virtualized, so a list's children are
    /// the rows currently realized (inside the viewport).
    fn control_build_tree(&mut self, window: &Window) -> Node {
        let size = window.viewport_size();
        let (width, height) = (size.width.as_f32(), size.height.as_f32());
        let main_x = SIDEBAR_WIDTH;
        let main_width = (width - SIDEBAR_WIDTH).max(0.0);

        // Sidebar.
        let mut sidebar = Node::new("sidebar", "region", "Projects and threads");
        sidebar.bounds = Some(rect(0.0, 0.0, SIDEBAR_WIDTH, height));
        let mut title = Node::new("sidebar-title", "heading", "T3 Code");
        title.bounds = Some(rect(0.0, 0.0, SIDEBAR_WIDTH, SIDEBAR_TITLE_HEIGHT));
        let (list_bounds, list_offset) = {
            let state = self.sidebar_scroll.0.borrow();
            (state.base_handle.bounds(), state.base_handle.offset())
        };
        let mut list = Node::new("thread-list", "list", "Threads");
        list.bounds = Some(if list_bounds.size.height > px(0.0) {
            rect_of(list_bounds)
        } else {
            rect(
                0.0,
                SIDEBAR_TITLE_HEIGHT,
                SIDEBAR_WIDTH,
                (height - SIDEBAR_TITLE_HEIGHT - SIDEBAR_STATUS_HEIGHT).max(0.0),
            )
        });
        if list_bounds.size.height > px(0.0) {
            let viewport = rect_of(list_bounds);
            for (ix, row) in self.sidebar.iter().enumerate() {
                let top = viewport.y + list_offset.y.as_f32() + ix as f32 * SIDEBAR_ROW_HEIGHT;
                let bounds = rect(
                    viewport.x + 8.0,
                    top,
                    (viewport.width - 16.0).max(0.0),
                    SIDEBAR_ROW_HEIGHT,
                );
                if bounds.intersect(viewport).is_none() {
                    continue;
                }
                let mut node = match row {
                    SidebarRow::Project { id, title, threads } => Node::new(
                        format!("project-row:{id}"),
                        "heading",
                        format!("{title}, {threads} threads"),
                    ),
                    SidebarRow::Thread {
                        id,
                        title,
                        activity,
                    } => {
                        let mut node = Node::new(
                            format!("thread-row:{id}"),
                            "listitem",
                            format!("{title}{}", activity_suffix(*activity)),
                        );
                        node.state.selected = Some(self.selected.as_ref() == Some(id));
                        node
                    }
                };
                node.bounds = Some(bounds);
                list.children.push(node);
            }
        }
        list.virtual_list = Some(Virtual {
            count: self.sidebar.len(),
            first_index: list.children.first().map_or(0, |_| {
                (-list_offset.y.as_f32() / SIDEBAR_ROW_HEIGHT).max(0.0) as usize
            }),
            realized: list.children.len(),
        });
        let mut status = Node::new(
            "connection-status",
            "status",
            format!("Connection: {}", self.connection_label()),
        );
        status.bounds = Some(rect(
            0.0,
            (height - SIDEBAR_STATUS_HEIGHT).max(0.0),
            SIDEBAR_WIDTH,
            SIDEBAR_STATUS_HEIGHT,
        ));
        sidebar.children = vec![title, list, status];

        // Main column.
        let mut main = Node::new("main", "region", "Thread");
        main.bounds = Some(rect(main_x, 0.0, main_width, height));
        let content_height = (height - COMPOSER_HEIGHT - COMPOSER_MARGIN_BOTTOM).max(0.0);
        match self.main_state() {
            MainState::Failure { reason, .. } => {
                let mut node = Node::new(
                    "notice",
                    "status",
                    format!("Server failed to start: {reason}"),
                );
                node.bounds = Some(rect(main_x, 0.0, main_width, content_height));
                main.children.push(node);
            }
            MainState::Notice { title, .. } => {
                let mut node = Node::new("notice", "status", title);
                node.bounds = Some(rect(main_x, 0.0, main_width, content_height));
                main.children.push(node);
            }
            MainState::Thread => {
                self.build_thread_nodes(&mut main, main_x, main_width, content_height)
            }
        }
        let mut composer = Node::new("composer", "textbox", "Message composer");
        composer.text = Some(self.composer.draft.clone());
        composer.bounds = Some(rect(
            main_x + COMPOSER_MARGIN_X,
            (height - COMPOSER_MARGIN_BOTTOM - COMPOSER_HEIGHT).max(0.0),
            (main_width - 2.0 * COMPOSER_MARGIN_X).max(0.0),
            COMPOSER_HEIGHT,
        ));
        composer.state.focused = self.composer.focus.is_focused(window);
        main.children.push(composer);

        let mut root = Node::new("window", "window", "T3 Code");
        root.bounds = Some(rect(0.0, 0.0, width, height));
        root.children = vec![sidebar, main];
        root.resolve_visibility(None);
        let mouse = window.mouse_position();
        let (mouse_x, mouse_y) = (mouse.x.as_f32(), mouse.y.as_f32());
        root.walk_mut(&mut |node| {
            node.state.hovered = node
                .visible
                .is_some_and(|visible| visible.contains(mouse_x, mouse_y));
        });
        root
    }

    fn build_thread_nodes(&mut self, main: &mut Node, x: f32, width: f32, content_height: f32) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let chrome = open.chrome.clone();
        let title = if chrome.title.is_empty() {
            SharedString::from("Thread")
        } else {
            chrome.title.clone()
        };
        let mut header = Node::new("thread-header", "heading", title.to_string());
        header.bounds = Some(rect(x, 0.0, width, HEADER_HEIGHT));
        let (status, _) = sync_status_label(chrome.status);
        header.children.push(Node::new(
            "sync-status",
            "status",
            format!("Sync status: {status}"),
        ));
        main.children.push(header);

        let mut top = HEADER_HEIGHT;
        if let Some(error) = &chrome.error {
            let mut strip = Node::new("sync-error", "status", format!("Sync problem: {error}"));
            strip.bounds = Some(rect(x, top, width, STRIP_HEIGHT));
            top += STRIP_HEIGHT;
            main.children.push(strip);
        }
        if let Some((message, action)) = history_strip(&chrome) {
            let mut strip = Node::new("history-status", "status", message);
            strip.bounds = Some(rect(x, top, width, STRIP_HEIGHT));
            strip.state.busy = Some(chrome.history.loading);
            if let Some(action) = action {
                // The button hugs the strip's right edge (16 px padding); its width depends on
                // the label, so this is an estimate wide enough to hold the shortest label.
                let mut button = Node::new("button:load-earlier", "button", action);
                button.bounds = Some(rect(
                    x + width - 16.0 - 40.0,
                    top + 4.0,
                    40.0,
                    STRIP_HEIGHT - 8.0,
                ));
                strip.children.push(button);
            }
            top += STRIP_HEIGHT;
            main.children.push(strip);
        }

        let mut timeline = Node::new("timeline", "scrollarea", "Messages");
        let viewport = open.list.viewport_bounds();
        timeline.bounds = Some(if viewport.size.height > px(0.0) {
            rect_of(viewport)
        } else {
            rect(x, top, width, (content_height - top).max(0.0))
        });
        if chrome.rows > 0 && viewport.size.height > px(0.0) {
            let list = open.list.clone();
            let viewport_height = viewport.size.height.as_f32();
            let max_offset = list.max_offset_for_scrollbar().y.as_f32().max(0.0);
            timeline.scroll = Some(Scroll {
                offset_y: ScrollBench::scroll_offset(&list),
                content_height: max_offset + viewport_height,
                viewport_height,
            });
            let painted: Vec<(usize, SharedString, gpui::Bounds<gpui::Pixels>)> = self
                .row_bounds
                .borrow()
                .iter()
                .map(|(ix, (id, bounds))| (*ix, id.clone(), *bounds))
                .collect();
            let OpenThread { store, model, .. } = open;
            for (ix, _, bounds) in &painted {
                let Some(vm) = store.read(|state| model.row(*ix, state)) else {
                    continue;
                };
                let mut row = Node::new(vm.a11y_id.to_string(), "listitem", vm.label.to_string());
                row.text = Some(vm.text.to_string());
                row.state.busy = vm.streaming.then_some(true);
                row.bounds = Some(rect_of(*bounds));
                timeline.children.push(row);
            }
            timeline.virtual_list = Some(Virtual {
                count: list.item_count(),
                first_index: painted.first().map_or(0, |(ix, ..)| *ix),
                realized: timeline.children.len(),
            });
        }
        main.children.push(timeline);
    }

    pub(crate) fn control_tree(
        &mut self,
        params: &Value,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Reply {
        let (options, root_id, depth) = Options::parse(params)?;
        let tree = self.control_build_tree(window);
        let viewport = tree.bounds.unwrap_or_default();
        let root = match root_id {
            None => &tree,
            Some(id) => tree.find(&id).ok_or_else(|| ControlError::not_found(&id))?,
        };
        Ok(json!({
            "revision": self.control.revision,
            "viewport": Self::viewport_json(window),
            "root": root.to_json(&options, depth, viewport),
        }))
    }

    // ---- screenshot ----------------------------------------------------------------------

    pub(crate) fn control_screenshot(
        &mut self,
        params: &Value,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Reply {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ControlError::bad("`path` must be a string"))?;
        control::child_of_socket_dir(path)?;
        if let Some(region) = params.get("region").and_then(Value::as_str) {
            let tree = self.control_build_tree(window);
            tree.find(region)
                .ok_or_else(|| ControlError::not_found(region))?;
        }
        Err(ControlError::new(
            Code::Unsupported,
            "this build cannot capture the window: GPUI's frame capture is behind its \
             `test-support` feature, which would change the measured build",
        ))
    }

    // ---- act -----------------------------------------------------------------------------

    fn target_point(
        &mut self,
        window: &Window,
        id: &str,
        need_focusable: bool,
    ) -> Result<(f32, f32), ControlError> {
        let tree = self.control_build_tree(window);
        let node = tree.find(id).ok_or_else(|| ControlError::not_found(id))?;
        if node.state.disabled {
            return Err(ControlError::new(
                Code::NotActionable,
                format!("`{id}` is disabled"),
            ));
        }
        if need_focusable && node.role != "textbox" {
            return Err(ControlError::new(
                Code::NotActionable,
                format!("`{id}` cannot take focus"),
            ));
        }
        let visible = node.visible.ok_or_else(|| {
            ControlError::new(
                Code::NotActionable,
                format!("`{id}` is scrolled out of view"),
            )
        })?;
        Ok(visible.center())
    }

    pub(crate) fn control_act(
        &mut self,
        params: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Reply>, ControlError> {
        enum Plan {
            Click {
                at: (f32, f32),
                button: MouseButton,
                count: usize,
                modifiers: Modifiers,
            },
            Hover((f32, f32)),
            Keys {
                focus: Option<(f32, f32)>,
                chords: Vec<Keystroke>,
            },
            Text {
                focus: Option<(f32, f32)>,
                text: String,
            },
        }
        let text_param = |key: &str| params.get(key).and_then(Value::as_str);
        let target = text_param("target");
        let need_target = || target.ok_or_else(|| ControlError::bad("`target` is required"));
        let action =
            text_param("action").ok_or_else(|| ControlError::bad("`action` is required"))?;
        let plan = match action {
            "click" => {
                let button = match text_param("button").unwrap_or("left") {
                    "left" => MouseButton::Left,
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    other => return Err(ControlError::bad(format!("unknown button `{other}`"))),
                };
                let count = params.get("count").and_then(Value::as_u64).unwrap_or(1);
                if !(1..=3).contains(&count) {
                    return Err(ControlError::bad("`count` must be 1 to 3"));
                }
                Plan::Click {
                    at: self.target_point(window, need_target()?, false)?,
                    button,
                    count: count as usize,
                    modifiers: modifiers_param(params.get("modifiers"))?,
                }
            }
            "hover" => Plan::Hover(self.target_point(window, need_target()?, false)?),
            "focus" => Plan::Click {
                at: self.target_point(window, need_target()?, true)?,
                button: MouseButton::Left,
                count: 1,
                modifiers: Modifiers::default(),
            },
            "keys" => {
                let chords = params
                    .get("keys")
                    .and_then(Value::as_array)
                    .filter(|keys| !keys.is_empty())
                    .ok_or_else(|| ControlError::bad("`keys` must be a non-empty array"))?
                    .iter()
                    .map(|chord| {
                        chord
                            .as_str()
                            .ok_or_else(|| ControlError::bad("`keys` must be strings"))
                            .and_then(parse_chord)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let focus = target
                    .map(|id| self.target_point(window, id, true))
                    .transpose()?;
                Plan::Keys { focus, chords }
            }
            "text" => {
                let text = text_param("text")
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| ControlError::bad("`text` must be a non-empty string"))?
                    .to_owned();
                let focus = target
                    .map(|id| self.target_point(window, id, true))
                    .transpose()?;
                Plan::Text { focus, text }
            }
            other => return Err(ControlError::bad(format!("unknown action `{other}`"))),
        };

        let (tx, rx) = oneshot::channel();
        // Window-level: the handlers this input reaches update the view, which a view-level
        // callback would hold borrowed.
        window.on_next_frame(move |window, cx| {
            let click =
                |window: &mut Window, cx: &mut App, at: (f32, f32), button, count, modifiers| {
                    let position = point(px(at.0), px(at.1));
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers,
                        }),
                        cx,
                    );
                    for click_count in 1..=count {
                        window.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position,
                                modifiers,
                                click_count,
                                first_mouse: false,
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position,
                                modifiers,
                                click_count,
                            }),
                            cx,
                        );
                    }
                };
            match plan {
                Plan::Click {
                    at,
                    button,
                    count,
                    modifiers,
                } => click(window, cx, at, button, count, modifiers),
                Plan::Hover(at) => {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(at.0), px(at.1)),
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                }
                Plan::Keys { focus, chords } => {
                    if let Some(at) = focus {
                        click(window, cx, at, MouseButton::Left, 1, Modifiers::default());
                    }
                    for chord in chords {
                        window.dispatch_keystroke(chord.clone(), cx);
                        window.dispatch_event(
                            PlatformInput::KeyUp(KeyUpEvent { keystroke: chord }),
                            cx,
                        );
                    }
                }
                Plan::Text { focus, text } => {
                    if let Some(at) = focus {
                        click(window, cx, at, MouseButton::Left, 1, Modifiers::default());
                    }
                    // One key-down carrying the whole text commits it in one go, as an input
                    // method's insertText would.
                    window.dispatch_keystroke(
                        Keystroke {
                            modifiers: Modifiers::default(),
                            key: String::new(),
                            key_char: Some(text),
                        },
                        cx,
                    );
                }
            }
            window.refresh();
        });
        // The effect of the input is drawn by the next frame; answer after that one.
        cx.on_next_frame(window, move |_this, window, cx| {
            cx.on_next_frame(window, move |this, _window, _cx| {
                hand_over(tx, Ok(json!({ "treeRevision": this.control.revision })));
            });
        });
        Ok(rx)
    }

    // ---- scroll --------------------------------------------------------------------------

    fn acquire_measurement(&mut self) -> Result<MeasureLock, ControlError> {
        // A reconnect can submit the next command before the next display tick.
        self.control.scroll.take_if(|run| run.tx.is_canceled());
        self.control.typing.take_if(|run| run.tx.is_canceled());
        MeasureLock::acquire()
    }

    pub(crate) fn control_scroll(
        &mut self,
        params: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Reply>, ControlError> {
        let target = params
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("timeline");
        let distance = params
            .get("distancePx")
            .and_then(Value::as_f64)
            .filter(|distance| distance.is_finite())
            .ok_or_else(|| ControlError::bad("`distancePx` must be a number"))?
            as f32;
        let velocity = params
            .get("velocityPxPerSec")
            .and_then(Value::as_f64)
            .filter(|velocity| *velocity > 0.0 && velocity.is_finite())
            .ok_or_else(|| ControlError::bad("`velocityPxPerSec` must be a positive number"))?
            as f32;
        let trackpad = match params.get("source").and_then(Value::as_str) {
            None | Some("wheel") => false,
            Some("trackpad") => true,
            Some(other) => return Err(ControlError::bad(format!("unknown source `{other}`"))),
        };
        if target != "timeline" {
            let tree = self.control_build_tree(window);
            let node = tree
                .find(target)
                .ok_or_else(|| ControlError::not_found(target))?;
            if node.scroll.is_none() {
                return Err(ControlError::new(
                    Code::NotActionable,
                    format!("`{target}` is not scrollable"),
                ));
            }
            return Err(ControlError::new(
                Code::NotActionable,
                format!("`{target}` cannot be scrolled by the control socket"),
            ));
        }
        let Some(open) = self.open.as_ref().filter(|open| open.chrome.rows > 0) else {
            return Err(ControlError::new(
                Code::NotActionable,
                "`timeline` is not scrollable: no thread is open",
            ));
        };
        if open.list.viewport_bounds().size.height <= px(0.0) {
            return Err(ControlError::new(
                Code::NotActionable,
                "`timeline` has not been laid out yet",
            ));
        }
        let list = open.list.clone();
        let lock = self.acquire_measurement()?;
        let session = MeasureSession::begin(window, &self.probe);
        let (tx, rx) = oneshot::channel();
        let frame = window
            .refresh_interval(cx)
            .map_or(1.0 / 60.0, |interval| interval.as_secs_f32());
        self.control.scroll = Some(ScrollRun {
            remaining: distance,
            velocity,
            trackpad,
            began: false,
            last: Instant::now() - Duration::from_secs_f32(frame),
            offset_before: ScrollBench::scroll_offset(&list),
            content_before: Self::content_height_of(&list),
            scrolled: 0.0,
            stalled: 0,
            in_flight: None,
            drain: None,
            session,
            _lock: lock,
            tx,
        });
        if !self.control.tick_queued {
            self.queue_tick(window, cx);
        }
        cx.notify();
        Ok(rx)
    }

    fn content_height_of(list: &ListState) -> f32 {
        list.max_offset_for_scrollbar().y.as_f32().max(0.0)
            + list.viewport_bounds().size.height.as_f32()
    }

    fn tick_scroll(&mut self, cx: &mut Context<Self>, out: &mut Vec<Injection>) {
        let Some(mut run) = self.control.scroll.take() else {
            return;
        };
        let Some(list) = self.open.as_ref().map(|open| open.list.clone()) else {
            hand_over(
                run.tx,
                Err(ControlError::new(
                    Code::NotActionable,
                    "the thread was closed",
                )),
            );
            return;
        };
        if run.tx.is_canceled() {
            return;
        }
        if let Some(left) = run.drain {
            if left > 0 {
                run.drain = Some(left - 1);
                cx.notify();
                self.control.scroll = Some(run);
                return;
            }
            let samples = self.probe.take_samples();
            let work: Vec<f64> = samples.iter().map(|(work, _)| round3(*work)).collect();
            let interval: Vec<f64> = samples
                .iter()
                .map(|(_, interval)| round3(*interval))
                .collect();
            let reply = json!({
                "scrolledPx": round3(run.scrolled),
                "frames": samples.len(),
                "frameWorkMs": work,
                "frameIntervalMs": interval,
                "frameWorkMethod": run.session.method(),
                "offsetBeforePx": round3(run.offset_before),
                "offsetAfterPx": round3(ScrollBench::scroll_offset(&list)),
                "contentHeightBeforePx": round3(run.content_before),
                "contentHeightAfterPx": round3(Self::content_height_of(&list)),
            });
            hand_over(run.tx, Ok(reply));
            return;
        }

        // Reaching the top is what pages older history in, whether or not another wheel event
        // arrives there.
        if run.remaining < 0.0
            && ScrollBench::at_top(&list)
            && self
                .open
                .as_ref()
                .is_some_and(|open| open.chrome.history.has_more_history)
        {
            self.maybe_load_earlier(cx);
        }
        let now = Instant::now();
        let dt = (now - std::mem::replace(&mut run.last, now))
            .as_secs_f32()
            .min(0.05);
        let step = (run.velocity * dt).min(run.remaining.abs());
        let sign = run.remaining.signum();
        let finishing = run.remaining.abs() - step < 0.5;
        let bounds = list.viewport_bounds();
        let position = point(
            bounds.left() + bounds.size.width / 2.0,
            bounds.top() + bounds.size.height / 2.0,
        );
        let phase = match (run.trackpad, run.began, finishing) {
            (false, _, _) => TouchPhase::Moved,
            (true, false, _) => TouchPhase::Started,
            (true, true, true) => TouchPhase::Ended,
            (true, true, false) => TouchPhase::Moved,
        };
        if !run.began {
            self.probe.first_scroll_dispatch(now);
            run.began = true;
        }
        let before = ScrollBench::scroll_offset(&list);
        // GPUI wheel deltas have the opposite sign to the scroll direction: positive `y` moves
        // the content towards the start.
        out.push(Injection::Input(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-sign * step))),
            modifiers: Modifiers::default(),
            touch_phase: phase,
            source: ScrollSource::Pointer,
        })));
        run.in_flight = Some((before, finishing));
        run.remaining -= sign * step;
        cx.notify();
        self.control.scroll = Some(run);
    }

    // ---- type ----------------------------------------------------------------------------

    pub(crate) fn control_type(
        &mut self,
        params: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Reply>, ControlError> {
        let target = params
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("composer");
        let text: Vec<char> = params
            .get("text")
            .and_then(Value::as_str)
            .map(|text| text.chars().collect())
            .unwrap_or_default();
        if text.is_empty() || text.len() > 10_000 {
            return Err(ControlError::bad("`text` must be 1 to 10000 characters"));
        }
        let millis = |key: &str, default: u64| match params.get(key) {
            None | Some(Value::Null) => Ok(Duration::from_millis(default)),
            Some(value) => value.as_u64().map(Duration::from_millis).ok_or_else(|| {
                ControlError::bad(format!("`{key}` must be a non-negative integer"))
            }),
        };
        let (gap, max_wait) = (millis("gapMs", 30)?, millis("maxPaintWaitMs", 500)?);
        self.target_point(window, target, true)?;
        let lock = self.acquire_measurement()?;
        let session = MeasureSession::begin(window, &self.probe);
        let (tx, rx) = oneshot::channel();
        self.control.typing = Some(TypeRun {
            chars: text,
            next: 0,
            gap,
            max_wait,
            phase: TypePhase::Start,
            clicked_at: None,
            expected_draft_len: None,
            latencies: Vec::new(),
            timed_out: Vec::new(),
            session,
            _lock: lock,
            tx,
        });
        if !self.control.tick_queued {
            self.queue_tick(window, cx);
        }
        Ok(rx)
    }

    fn begin_key_dispatch(&mut self) {
        let run = self
            .control
            .typing
            .as_mut()
            .expect("key belongs to active type run");
        run.expected_draft_len = Some(self.composer.draft.len() + run.chars[run.next].len_utf8());
        let key = Instant::now();
        run.phase = TypePhase::Sent {
            key,
            deadline: key + run.max_wait,
        };
    }

    fn tick_typing(&mut self, window: &mut Window, out: &mut Vec<Injection>) {
        let Some(mut run) = self.control.typing.take() else {
            return;
        };
        if run.tx.is_canceled() {
            return;
        }
        let now = Instant::now();
        match run.phase {
            TypePhase::Start if run.next >= run.chars.len() => {
                let reply = json!({
                    "latenciesMs": run.latencies,
                    "timedOut": run.timed_out,
                    "frameWorkMethod": run.session.method(),
                    "treeRevision": self.control.revision,
                });
                hand_over(run.tx, Ok(reply));
                return;
            }
            TypePhase::Start => {
                if !self.composer.focus.is_focused(window) {
                    if let Some(at) = run.clicked_at {
                        if now.duration_since(at) >= run.max_wait {
                            hand_over(
                                run.tx,
                                Err(ControlError::new(
                                    Code::NotActionable,
                                    "composer did not receive focus",
                                )),
                            );
                            return;
                        }
                    } else {
                        run.clicked_at = Some(now);
                        match self.target_point(window, "composer", true) {
                            Ok((x, y)) => click_at(out, point(px(x), px(y))),
                            Err(error) => {
                                hand_over(run.tx, Err(error));
                                return;
                            }
                        }
                    }
                    // Focus lands with the click's frame; start typing on the next tick.
                    self.control.typing = Some(run);
                    return;
                }
                run.clicked_at = None;
                out.push(Injection::Key(char_keystroke(run.chars[run.next])));
            }
            TypePhase::Sent { key, deadline } => {
                let latency = if let Some(latency) = self
                    .probe
                    .take_typed(key)
                    .filter(|ms| f64::from(*ms) <= run.max_wait.as_secs_f64() * 1000.0)
                {
                    Some(round3(latency))
                } else if now >= deadline {
                    run.timed_out.push(run.next);
                    Some(run.max_wait.as_secs_f64() * 1000.0)
                } else {
                    None
                };
                if let Some(latency) = latency {
                    run.latencies.push(latency);
                    run.next += 1;
                    run.phase = TypePhase::Gap {
                        until: now + run.gap,
                    };
                }
            }
            TypePhase::Gap { until } => {
                if now >= until {
                    run.phase = TypePhase::Start;
                }
            }
        }
        self.control.typing = Some(run);
    }

    // ---- wait ----------------------------------------------------------------------------

    pub(crate) fn control_wait(
        &mut self,
        params: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Reply>, ControlError> {
        let predicate = Predicate::parse(
            params
                .get("predicate")
                .ok_or_else(|| ControlError::bad("`predicate` is required"))?,
        )?;
        let (tx, rx) = oneshot::channel();
        self.control.waiters.push(Waiter {
            predicate,
            started: Instant::now(),
            checked_revision: None,
            tx,
        });
        // Evaluate once now; later evaluations follow each new revision.
        self.tick_waiters(window, cx);
        if self.control.needs_tick() && !self.control.tick_queued {
            self.queue_tick(window, cx);
        }
        Ok(rx)
    }

    fn tick_waiters(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.control
            .waiters
            .retain(|waiter| !waiter.tx.is_canceled());
        let revision = self.control.revision;
        if self.control.waiters.iter().all(|waiter| {
            waiter.checked_revision == Some(revision) && !waiter.predicate.uses_idle()
        }) {
            return;
        }
        let tree = self.control_build_tree(window);
        let quiet_ms = self
            .control
            .last_frame
            .map_or(f64::MAX, |at| at.elapsed().as_secs_f64() * 1000.0);
        let mut still_waiting = Vec::new();
        for mut waiter in std::mem::take(&mut self.control.waiters) {
            waiter.checked_revision = Some(revision);
            if waiter.predicate.eval(&tree, quiet_ms) {
                hand_over(
                    waiter.tx,
                    Ok(json!({
                        "matched": true,
                        "elapsedMs": waiter.started.elapsed().as_secs_f64() * 1000.0,
                        "treeRevision": revision,
                    })),
                );
            } else {
                still_waiting.push(waiter);
            }
        }
        self.control.waiters = still_waiting;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn canceled_run_restores_guard_and_rejected_key_times_out(cx: &mut gpui::TestAppContext) {
        let (view, _tx, cx) = super::super::tests::open_view(cx);
        view.update_in(cx, |this, window, cx| {
            let params = json!({"text": "\n", "maxPaintWaitMs": 0, "gapMs": 0});
            let tracing = gpui::profiler::trace_enabled();
            let rx = this.control_type(&params, window, cx).unwrap();
            assert!(gpui::profiler::trace_enabled());
            assert!(MeasureLock::acquire().is_err());
            drop(rx);
            this.tick_typing(window, &mut Vec::new());
            assert!(this.control.typing.is_none());
            assert_eq!(gpui::profiler::trace_enabled(), tracing);

            let mut rx = this.control_type(&params, window, cx).unwrap();
            window.focus(&this.composer.focus, cx);
            let mut out = Vec::new();
            this.tick_typing(window, &mut out);
            let Injection::Key(keystroke) = out.pop().unwrap() else {
                panic!("expected a key")
            };
            this.begin_key_dispatch();
            this.composer_key(
                &KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                },
                cx,
            );
            assert!(this.composer.draft.is_empty());
            assert!(this.control_on_render(window, cx).is_none());
            for _ in 0..3 {
                this.tick_typing(window, &mut out);
            }
            let result = rx.try_recv().unwrap().unwrap().unwrap();
            assert_eq!(result["timedOut"], json!([0]));
        });
    }

    #[test]
    fn chords_parse_to_keystrokes() {
        let k = parse_chord("cmd+k").unwrap();
        assert_eq!(
            (k.key.as_str(), k.modifiers.platform, k.key_char.is_none()),
            ("k", true, true)
        );
        let k = parse_chord("shift+Enter").unwrap();
        assert_eq!((k.key.as_str(), k.modifiers.shift), ("enter", true));
        let k = parse_chord("a").unwrap();
        assert_eq!((k.key.as_str(), k.key_char.as_deref()), ("a", Some("a")));
        let k = parse_chord("A").unwrap();
        assert_eq!(
            (k.key.as_str(), k.modifiers.shift, k.key_char.as_deref()),
            ("a", true, Some("A"))
        );
        let k = parse_chord("ctrl++").unwrap();
        assert_eq!((k.key.as_str(), k.modifiers.control), ("+", true));
        assert!(parse_chord("hyper+k").is_err());
        assert!(parse_chord("").is_err());
    }

    #[test]
    fn typed_characters_become_keystrokes_with_their_text() {
        let space = char_keystroke(' ');
        assert_eq!(
            (space.key.as_str(), space.key_char.as_deref()),
            ("space", Some(" "))
        );
        let upper = char_keystroke('Q');
        assert_eq!(
            (
                upper.key.as_str(),
                upper.modifiers.shift,
                upper.key_char.as_deref()
            ),
            ("q", true, Some("Q"))
        );
    }
}
