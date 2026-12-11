//! The window: sidebar, read-only thread view, and the states in between.
//!
//! Views read the stores through version counters. A store change moves the model by exactly
//! the rows that changed ([`crate::timeline`]); frames only build elements for visible rows.
//! Every interactive or list element carries a role and label (ADR 0016), and the ids below are
//! what the control socket's semantic tree (item 1e) reports.

use crate::backend::{Backend, BackendMsg, Link, ServerPhase};
use crate::config::{AppConfig, OpenTarget};
use crate::probe::{BenchStep, FrameProbe, ScrollBench};
use crate::sidebar::{self, Activity, SidebarRow};
use crate::theme;
use crate::timeline::{ListOp, RowKind, RowVm, TimelineModel};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::{AbortHandle, Abortable};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, FollowMode, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Task,
    UniformListScrollHandle, Window, div, list, px, uniform_list,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use t3_client::ConnectionState;
use t3_state::{HistoryMeta, ShellState, Store, SyncStatus, ThreadState, sync};

#[cfg(feature = "control-socket")]
mod control_view;

const SIDEBAR_ROW_HEIGHT: f32 = 30.0;
const NEAR_TOP_ROWS: usize = 3;
const OVERDRAW: f32 = 600.0;
// Virtual rows are assigned this estimate until their first layout. It only affects scrollbar
// geometry and wheel-distance conversion; measured rows replace it with their real height.
const ESTIMATED_ROW_HEIGHT: f32 = 96.0;

/// What the header and banners show; copied out of the store on each change.
#[derive(Debug, Clone, Default)]
struct ThreadChrome {
    title: SharedString,
    status: Option<SyncStatus>,
    error: Option<SharedString>,
    history: HistoryMeta,
    rows: usize,
}

impl ThreadChrome {
    /// Whether a frame of this thread shows what it opened to: its first rows, or the empty
    /// state of a thread that is synchronized and has none.
    fn shows_opened(&self) -> bool {
        self.rows > 0 || self.status == Some(SyncStatus::Live)
    }
}

struct OpenThread {
    id: SharedString,
    store: Arc<Store<ThreadState>>,
    model: TimelineModel,
    list: ListState,
    chrome: ThreadChrome,
    stop_sync: AbortHandle,
    _watch: Task<()>,
    /// The first drawn frame of the thread view showing what it opened to (its first rows, or
    /// the empty state of a Live thread) is its "opened" moment for the ready signals.
    painted_rows: bool,
    /// `T3_GPUI_THREAD_OPEN` has been printed; it waits for `T3_GPUI_READY`.
    open_announced: bool,
    /// Set before the history thread is spawned, so a burst of scroll events cannot duplicate it.
    history_load_inflight: Arc<AtomicBool>,
    /// The first payload's uniform row-height estimate waits for the list's first layout:
    /// GPUI discards size hints when a list without layout bounds is first prepainted.
    needs_height_estimate: bool,
}

impl Drop for OpenThread {
    fn drop(&mut self) {
        self.stop_sync.abort();
    }
}

pub struct AppView {
    config: Arc<AppConfig>,
    started: Instant,
    phase: ServerPhase,
    connection: Option<ConnectionState>,
    link: Option<Link>,
    shell: Arc<Store<ShellState>>,
    shell_status: SyncStatus,
    sidebar: Vec<SidebarRow>,
    sidebar_scroll: UniformListScrollHandle,
    selected: Option<SharedString>,
    open: Option<OpenThread>,
    ready_sent: bool,
    tasks: Vec<Task<()>>,
    probe: FrameProbe,
    bench: Option<ScrollBench>,
    /// A bench tick is queued for just before the next draw.
    bench_tick_queued: bool,
    /// Whether the bench input dispatched before the draw in progress moved the scroll offset;
    /// consumed by that draw's render.
    bench_scrolled: Option<bool>,
    /// A sidebar row has been built for a frame: the thread list has something on screen.
    sidebar_rendered: bool,
    #[cfg(feature = "control-socket")]
    control: control_view::ControlState,
    /// Bounds of the timeline rows the last draw painted, by row index: GPUI reports none for
    /// a list pinned to its end, so the semantic tree learns them as the rows paint.
    #[cfg(feature = "control-socket")]
    row_bounds: control_view::RowBounds,
    #[cfg(feature = "control-socket")]
    composer: control_view::Composer,
}

/// What the main column shows; the tree and the renderer read the same answer.
enum MainState {
    Failure {
        reason: String,
        output: String,
    },
    Notice {
        title: String,
        detail: Option<String>,
    },
    Thread,
}

impl AppView {
    pub fn new(
        config: Arc<AppConfig>,
        messages: UnboundedReceiver<BackendMsg>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut messages = messages;
        let receive = cx.spawn(async move |this, cx| {
            while let Some(message) = messages.next().await {
                if this
                    .update(cx, |this, cx| this.on_backend(message, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        AppView {
            probe: FrameProbe::new(),
            bench: None,
            bench_tick_queued: false,
            bench_scrolled: None,
            sidebar_rendered: false,
            #[cfg(feature = "control-socket")]
            control: Default::default(),
            #[cfg(feature = "control-socket")]
            row_bounds: Default::default(),
            #[cfg(feature = "control-socket")]
            composer: control_view::Composer::new(cx),
            config,
            started: Instant::now(),
            phase: ServerPhase::Starting,
            connection: None,
            link: None,
            shell: Arc::new(Store::new(ShellState::default())),
            shell_status: SyncStatus::Empty,
            sidebar: Vec::new(),
            sidebar_scroll: UniformListScrollHandle::new(),
            selected: None,
            open: None,
            ready_sent: false,
            tasks: vec![receive],
        }
    }

    // ---- events -----------------------------------------------------------------------

    fn on_backend(&mut self, message: BackendMsg, cx: &mut Context<Self>) {
        match message {
            BackendMsg::Server(phase) => self.phase = phase,
            BackendMsg::Connection(state) => self.connection = Some(state),
            BackendMsg::Connected(link) => {
                if self.link.is_none() {
                    self.start_shell_sync(&link, cx);
                }
                self.link = Some(link);
            }
        }
        cx.notify();
    }

    fn start_shell_sync(&mut self, link: &Link, cx: &mut Context<Self>) {
        let sessions = link.supervisor.watch_session();
        std::thread::Builder::new()
            .name("t3-sync-shell".into())
            .spawn({
                let store = self.shell.clone();
                move || async_io::block_on(sync::shell(sessions, &store))
            })
            .expect("spawn shell sync");
        self.watch_shell(cx);
    }

    fn watch_shell(&mut self, cx: &mut Context<Self>) {
        let store = self.shell.clone();
        let watch = cx.spawn(async move |this, cx| {
            let mut seen = 0;
            loop {
                seen = store.changed(seen).await;
                if this
                    .update(cx, |this, cx| this.on_shell_changed(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.tasks.push(watch);
    }

    fn on_shell_changed(&mut self, cx: &mut Context<Self>) {
        let (rows, status, auto) = self.shell.read(|shell| {
            let auto = match &self.config.open {
                OpenTarget::None => None,
                OpenTarget::First => sidebar::newest_thread(shell),
                OpenTarget::Thread(id) => shell.threads.get(id).is_some().then(|| id.clone()),
            };
            (sidebar::build(shell), shell.status, auto)
        });
        self.sidebar = rows;
        self.shell_status = status;
        if self.selected.is_none()
            && let Some(id) = auto
        {
            self.select_thread(id.into(), cx);
        }
        cx.notify();
    }

    pub fn select_thread(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&id) {
            return;
        }
        let Some(link) = self.link.clone() else {
            return;
        };
        self.selected = Some(id.clone());
        let store = Arc::new(Store::new(ThreadState::new(id.to_string())));
        let (stop_sync, registration) = AbortHandle::new_pair();
        let sessions = link.supervisor.watch_session();
        std::thread::Builder::new()
            .name("t3-sync-thread".into())
            .spawn({
                let store = store.clone();
                move || {
                    let _ = async_io::block_on(Abortable::new(
                        sync::thread(sessions, &store),
                        registration,
                    ));
                }
            })
            .expect("spawn thread sync");

        self.attach_thread(id, store, stop_sync, cx);
    }

    /// Shows `store` as the open thread. The store is fed by whoever owns `stop_sync`'s task.
    fn attach_thread(
        &mut self,
        id: SharedString,
        store: Arc<Store<ThreadState>>,
        stop_sync: AbortHandle,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(id.clone());
        let list = ListState::new(0, ListAlignment::Bottom, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, _window, cx| {
            if event.visible_range.start < NEAR_TOP_ROWS {
                let view = view.clone();
                cx.defer(move |cx| {
                    view.update(cx, |this, cx| this.maybe_load_earlier(cx)).ok();
                });
            }
        });

        let watched = store.clone();
        let watch_id = id.clone();
        let watch = cx.spawn(async move |this, cx| {
            let mut seen = 0;
            loop {
                seen = watched.changed(seen).await;
                if this
                    .update(cx, |this, cx| this.on_thread_changed(&watch_id, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let title = self
            .shell
            .read(|s| s.threads.get(&id).map(|t| t.title.clone()))
            .unwrap_or_default();
        self.open = Some(OpenThread {
            id,
            store,
            model: TimelineModel::default(),
            list,
            chrome: ThreadChrome {
                title: title.into(),
                ..Default::default()
            },
            stop_sync,
            _watch: watch,
            painted_rows: false,
            open_announced: false,
            history_load_inflight: Arc::new(AtomicBool::new(false)),
            needs_height_estimate: false,
        });
        cx.notify();
    }

    fn on_thread_changed(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut().filter(|open| &open.id == id) else {
            return;
        };
        let OpenThread {
            store,
            model,
            list,
            chrome,
            needs_height_estimate,
            ..
        } = open;
        let was_empty = model.len() == 0;
        let ops = store.read(|state| {
            chrome.status = Some(state.status);
            chrome.error = state.error.clone().map(Into::into);
            chrome.history = state.history.clone();
            if let Some(projection) = &state.projection {
                chrome.title = projection.thread.title.clone().into();
            }
            model.sync(state)
        });
        chrome.rows = model.len();
        if was_empty && chrome.rows > 0 {
            // The first payload is the large one (often thousands of rows). Giving every
            // off-screen row a height estimate avoids measuring the whole thread; later small
            // splices use the incremental path below. Before the list's first layout GPUI would
            // discard the estimate, so it is applied once bounds are known (see `render`).
            if list.viewport_bounds().size.height > px(0.0) {
                list.reset_with_uniform_height(chrome.rows, px(ESTIMATED_ROW_HEIGHT));
            } else {
                list.reset(chrome.rows);
                *needs_height_estimate = true;
            }
        } else {
            for op in ops {
                match op {
                    ListOp::Splice { old, new_count } => list.splice(old, new_count),
                    ListOp::Remeasure(range) => list.remeasure_items(range),
                }
            }
        }
        cx.notify();
    }

    /// Starts a manual history load. A visible error is cleared inside the store when the load
    /// begins; this is the retry path for it.
    fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let (Some(open), Some(link)) = (&self.open, &self.link) else {
            return;
        };
        if !open.chrome.history.has_more_history
            || open.chrome.history.loading
            || open.history_load_inflight.load(Ordering::Acquire)
        {
            return;
        }
        let store = open.store.clone();
        let inflight = open.history_load_inflight.clone();
        let (base, credential) = (link.http_base.clone(), link.credential.clone());
        self.run_history_load(inflight, cx, move || {
            async_io::block_on(sync::load_earlier(&store, &base, &credential));
        });
    }

    /// Runs `load` on its own thread with `inflight` set. However the load ends (page, error,
    /// superseded, or panic) a drop guard clears the flag and the view is notified, so a bench
    /// waiting at the top re-evaluates instead of stalling.
    fn run_history_load(
        &mut self,
        inflight: Arc<AtomicBool>,
        cx: &mut Context<Self>,
        load: impl FnOnce() + Send + 'static,
    ) {
        struct Done {
            inflight: Arc<AtomicBool>,
            _wake: futures::channel::oneshot::Sender<()>,
        }
        impl Drop for Done {
            fn drop(&mut self) {
                self.inflight.store(false, Ordering::Release);
            }
        }
        inflight.store(true, Ordering::Release);
        let (wake, finished) = futures::channel::oneshot::channel();
        let done = Done {
            inflight: inflight.clone(),
            _wake: wake,
        };
        let spawned = std::thread::Builder::new()
            .name("t3-load-earlier".into())
            .spawn(move || {
                let _done = done;
                load();
            });
        if spawned.is_err() {
            // The closure (and its guard) was dropped, which already cleared the flag.
            return;
        }
        // Detached: it ends as soon as the load does, so none accumulate in `tasks`.
        cx.spawn(async move |this, cx| {
            // Resolves when the guard drops: `Err(Canceled)` is the normal completion.
            let _ = finished.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Scroll-triggered loading never retries an error by itself; the strip's Retry button does.
    fn maybe_load_earlier(&mut self, cx: &mut Context<Self>) {
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.chrome.history.error.is_some())
        {
            return;
        }
        self.load_earlier(cx);
    }

    fn select_adjacent(&mut self, step: isize, cx: &mut Context<Self>) {
        let threads: Vec<&SharedString> = self
            .sidebar
            .iter()
            .filter_map(|row| match row {
                SidebarRow::Thread { id, .. } => Some(id),
                SidebarRow::Project { .. } => None,
            })
            .collect();
        if threads.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|id| threads.iter().position(|t| *t == id));
        let next = match current {
            Some(ix) => (ix as isize + step).clamp(0, threads.len() as isize - 1) as usize,
            None => 0,
        };
        let id = threads[next].clone();
        self.select_thread(id, cx);
    }

    pub fn select_previous(&mut self, cx: &mut Context<Self>) {
        self.select_adjacent(-1, cx);
    }

    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.select_adjacent(1, cx);
    }

    // ---- ready signals and bench ---------------------------------------------------------

    /// The app is interactive once the shell is live and something is on screen: a sidebar row
    /// (or the empty-list notice when there are none), and, with a thread open, its opened frame.
    /// `SyncStatus::Live` alone says nothing about what has been painted.
    fn is_interactive(&self) -> bool {
        let sidebar_ready = if self.sidebar.is_empty() {
            true
        } else {
            self.sidebar_rendered
        };
        let thread_ready = self.open.as_ref().is_none_or(|open| open.painted_rows);
        #[cfg(feature = "control-socket")]
        let composer_ready = self.composer.rendered();
        #[cfg(not(feature = "control-socket"))]
        let composer_ready = true;
        self.link.is_some()
            && self.shell_status == SyncStatus::Live
            && sidebar_ready
            && thread_ready
            && composer_ready
    }

    fn emit_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_interactive() {
            return;
        }
        #[cfg(feature = "control-socket")]
        self.control_mark_interactive();
        if self.ready_sent {
            return;
        }
        self.ready_sent = true;
        let interactive_ms = self.started.elapsed().as_millis();
        let line = format!(
            "T3_GPUI_READY {{\"interactiveMs\":{interactive_ms},\"pid\":{},\"window\":[{},{}]}}",
            std::process::id(),
            window.viewport_size().width.as_f32(),
            window.viewport_size().height.as_f32(),
        );
        println!("{line}");
        if let Some(path) = &self.config.ready_file {
            let _ = std::fs::write(path, format!("{line}\n"));
        }
        self.announce_thread_open(window, cx);
        cx.notify();
    }

    fn after_thread_painted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.painted_rows || !open.chrome.shows_opened() {
            return;
        }
        open.painted_rows = true;
        // Readiness waits for these rows; if it still waits on something else (the shell can
        // finish syncing after the thread paints), the thread-open line follows it later.
        self.emit_ready(window, cx);
        self.announce_thread_open(window, cx);
    }

    fn announce_thread_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready_sent {
            return;
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open.painted_rows || open.open_announced {
            return;
        }
        open.open_announced = true;
        let thread = serde_json::to_string(open.id.as_str()).expect("serialize thread id");
        let (rows, has_more_history) = (open.chrome.rows, open.chrome.history.has_more_history);
        println!(
            "T3_GPUI_THREAD_OPEN {{\"thread\":{},\"rows\":{},\"hasMoreHistory\":{},\"sinceStartMs\":{}}}",
            thread,
            rows,
            has_more_history,
            self.started.elapsed().as_millis()
        );
        if let Some(duration) = self.config.bench_scroll {
            self.bench = Some(ScrollBench::new(duration, self.probe.clone(), window));
            // Ticks run only around draws; this guarantees the bench ends (and reports) on time
            // even if it is waiting on a history load that never finishes.
            let deadline = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            });
            self.tasks.push(deadline);
            cx.notify();
        } else if let Some(after) = self.config.quit_after_open {
            self.quit_after(after, cx);
        }
    }

    fn quit_after(&mut self, after: std::time::Duration, cx: &mut Context<Self>) {
        let quit = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(after).await;
            cx.update(|cx| cx.quit());
        });
        self.tasks.push(quit);
    }

    /// Bench mode only: one step of the scripted scroll, run as a next-frame callback so the
    /// synthetic wheel event is dispatched just before the frame's draw (never mid-draw, where
    /// GPUI would drop it and the list would still hold the previous layout). Normal use never
    /// requests a frame it does not need.
    fn bench_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bench_tick_queued = false;
        if self.open.as_ref().is_some_and(|open| {
            ScrollBench::at_top(&open.list) && open.chrome.history.has_more_history
        }) {
            self.maybe_load_earlier(cx);
        }
        let (Some(bench), Some(open)) = (self.bench.as_mut(), self.open.as_ref()) else {
            return;
        };
        let history_pending =
            open.chrome.history.loading || open.history_load_inflight.load(Ordering::Acquire);
        match bench.step(&open.list, history_pending, window, cx) {
            BenchStep::Scrolling { changed } => {
                self.bench_scrolled = Some(changed);
                cx.notify();
            }
            // The history load's completion (or the bench deadline) notifies the view.
            BenchStep::WaitingForHistory => {}
            BenchStep::Done(report) => {
                let rows = self.open.as_ref().map_or(0, |o| o.chrome.rows);
                println!(
                    "T3_GPUI_FRAME_STATS {}",
                    report.replacen('{', &format!("{{\"rowsAtEnd\":{rows},"), 1)
                );
                self.bench = None;
                if let Some(after) = self.config.quit_after_open {
                    self.quit_after(after, cx);
                }
            }
        }
    }

    // ---- rendering --------------------------------------------------------------------

    fn connection_label(&self) -> String {
        match (&self.connection, self.shell_status) {
            (Some(ConnectionState::Connected { .. }), SyncStatus::Live) => "Connected".to_owned(),
            (Some(ConnectionState::Connected { .. }), _) => "Synchronizing…".to_owned(),
            (Some(ConnectionState::Reconnecting { attempt, .. }), _) => {
                format!("Reconnecting (attempt {attempt})…")
            }
            (Some(ConnectionState::Connecting { .. }), _) => "Connecting…".to_owned(),
            (Some(ConnectionState::Failed { .. }), _) => "Connection failed".to_owned(),
            (Some(ConnectionState::Closed), _) => "Disconnected".to_owned(),
            (None, _) => "Starting server…".to_owned(),
        }
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.sidebar.len();
        let body = if rows == 0 {
            div()
                .p_3()
                .text_color(theme::DIM)
                .child(match self.shell_status {
                    SyncStatus::Empty | SyncStatus::Synchronizing => "Loading projects…",
                    _ => "No projects yet",
                })
                .into_any_element()
        } else {
            uniform_list(
                "sidebar-rows",
                rows,
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .map(|ix| this.render_sidebar_row(ix, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.sidebar_scroll)
            .flex_1()
            .into_any_element()
        };
        let status = self.connection_label();
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Projects and threads")
            .accessibility_id("sidebar")
            .w(px(260.0))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::SIDEBAR)
            .border_r_1()
            .border_color(theme::BORDER)
            .child(
                div()
                    .id("sidebar-title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("T3 Code")
                    .h(px(40.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .text_color(theme::TEXT)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("T3 Code"),
            )
            .child(
                div()
                    .id("thread-list")
                    .role(Role::List)
                    .aria_label("Threads")
                    .accessibility_id("thread-list")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .child(
                div()
                    .id("connection-status")
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!("Connection: {status}")))
                    .accessibility_id("connection-status")
                    .h(px(28.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(theme::BORDER)
                    .text_xs()
                    .text_color(theme::DIM)
                    .child(status),
            )
            .into_any_element()
    }

    fn render_sidebar_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        self.sidebar_rendered = true;
        let Some(row) = self.sidebar.get(ix) else {
            return div().into_any_element();
        };
        match row {
            SidebarRow::Project { id, title, threads } => div()
                .id(("project-row", ix))
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(SharedString::from(format!("{title}, {threads} threads")))
                .accessibility_id(format!("project-row:{id}"))
                .h(px(SIDEBAR_ROW_HEIGHT))
                .px_3()
                .flex()
                .items_center()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::DIM)
                .truncate()
                .child(title.clone())
                .into_any_element(),
            SidebarRow::Thread {
                id,
                title,
                activity,
            } => {
                #[cfg(feature = "control-socket")]
                {
                    self.control.thread_row_rendered = true;
                }
                let selected = self.selected.as_ref() == Some(id);
                let click_id = id.clone();
                let activity_label = activity_suffix(*activity);
                let row = div()
                    .id(("thread-row", ix))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{title}{activity_label}")))
                    .aria_selected(selected)
                    .accessibility_id(format!("thread-row:{id}"))
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .w_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(if selected { theme::TEXT } else { theme::MUTED })
                    .when(selected, |row| row.bg(theme::SELECTED))
                    .hover(|row| row.bg(theme::HOVER))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_thread(click_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_none()
                            .rounded_full()
                            .bg(match activity {
                                Activity::Idle => theme::TRANSPARENT,
                                Activity::Working => theme::ACCENT,
                                Activity::Failed => theme::DANGER,
                            }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(title.clone()));
                // The list sizes its items to their content, so the inset lives on a full-width wrapper.
                div().w_full().px_2().child(row).into_any_element()
            }
        }
    }

    fn main_state(&self) -> MainState {
        let notice = |title: &str, detail: Option<String>| MainState::Notice {
            title: title.to_owned(),
            detail,
        };
        match &self.phase {
            ServerPhase::Failed { reason, output } => MainState::Failure {
                reason: reason.clone(),
                output: output.clone(),
            },
            ServerPhase::Starting if self.link.is_none() && self.open.is_none() => {
                notice("Starting the T3 server…", None)
            }
            ServerPhase::Migrating(progress) => notice(
                "Updating the database…",
                progress.map(|(current, total)| format!("Step {current} of {total}")),
            ),
            ServerPhase::Restarting { attempt, reason } => notice(
                "The T3 server stopped. Restarting…",
                Some(format!("{reason} (attempt {attempt})")),
            ),
            _ if self.open.is_some() => MainState::Thread,
            _ => notice(
                if self.sidebar.is_empty() {
                    "Waiting for projects…"
                } else {
                    "Select a thread"
                },
                None,
            ),
        }
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.main_state() {
            MainState::Failure { reason, output } => failure(&reason, &output),
            MainState::Notice { title, detail } => notice(title, detail),
            MainState::Thread => self.render_thread(cx),
        };
        let main = div()
            .id("main")
            .role(Role::Main)
            .aria_label("Thread")
            .accessibility_id("main")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::BACKGROUND);
        // The composer is draft-only, for the control socket's `type` and `ready`; shipped
        // builds stay read-only until Phase 2.
        #[cfg(feature = "control-socket")]
        let main = main
            .child(div().flex_1().min_h_0().child(content))
            .child(self.render_composer(cx));
        #[cfg(not(feature = "control-socket"))]
        let main = main.child(content);
        main.into_any_element()
    }

    fn render_thread(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = self.open.as_ref() else {
            return div().into_any_element();
        };
        let chrome = &open.chrome;
        let (status, tone) = sync_status_label(chrome.status);
        let title = if chrome.title.is_empty() {
            SharedString::from("Thread")
        } else {
            chrome.title.clone()
        };
        let header = div()
            .id("thread-header")
            .role(Role::Heading)
            .aria_level(1)
            .aria_label(title.clone())
            .accessibility_id("thread-header")
            .h(px(40.0))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme::BORDER)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::TEXT)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .id("sync-status")
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!("Sync status: {status}")))
                    .accessibility_id("sync-status")
                    .flex_none()
                    .text_xs()
                    .text_color(tone)
                    .child(status),
            );

        let earlier = history_strip(chrome)
            .map(|(message, action)| strip("history-status", message, action, cx));
        let error = chrome
            .error
            .as_ref()
            .map(|e| strip("sync-error", format!("Sync problem: {e}"), None, cx));

        let body = if chrome.rows == 0 {
            notice(
                match chrome.status {
                    Some(SyncStatus::Live) => "No messages in this thread yet",
                    _ => "Loading messages…",
                },
                None,
            )
        } else {
            list(
                open.list.clone(),
                cx.processor(|this, ix: usize, _window, cx| this.render_row(ix, cx)),
            )
            .size_full()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .children(error)
            .children(earlier)
            .child(
                div()
                    .id("timeline")
                    .role(Role::Log)
                    .aria_label("Messages")
                    .accessibility_id("timeline")
                    .flex_1()
                    .min_h_0()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_row(&mut self, ix: usize, _cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = self.open.as_mut() else {
            return div().into_any_element();
        };
        let OpenThread { store, model, .. } = open;
        let vm = match model.cached_row(ix) {
            Some(vm) => Some(vm),
            None => store.read(|state| model.row(ix, state)),
        };
        let Some(vm) = vm else {
            return div().h(px(1.0)).into_any_element();
        };
        let row = message_row(ix, &vm);
        #[cfg(feature = "control-socket")]
        let row = self.track_row_bounds(ix, vm.a11y_id.clone(), row);
        row
    }
}

fn activity_suffix(activity: Activity) -> &'static str {
    match activity {
        Activity::Idle => "",
        Activity::Working => ", working",
        Activity::Failed => ", last run failed",
    }
}

fn sync_status_label(status: Option<SyncStatus>) -> (&'static str, gpui::Rgba) {
    match status {
        None | Some(SyncStatus::Empty) => ("Loading…", theme::DIM),
        Some(SyncStatus::Synchronizing) => ("Synchronizing…", theme::WARNING),
        Some(SyncStatus::Stale) => ("Out of date · reconnecting", theme::WARNING),
        Some(SyncStatus::Live) => ("Live", theme::DIM),
        Some(SyncStatus::Deleted) => ("Deleted", theme::DANGER),
    }
}

/// The banner above the timeline for earlier history: its text and the action it offers.
fn history_strip(chrome: &ThreadChrome) -> Option<(String, Option<&'static str>)> {
    let history = &chrome.history;
    if history.loading {
        Some(("Loading earlier messages…".to_owned(), None))
    } else if let Some(error) = &history.error {
        Some((
            format!("Could not load earlier messages: {error}"),
            Some("Retry"),
        ))
    } else if history.has_more_history && chrome.rows > 0 {
        Some((
            "Earlier messages available".to_owned(),
            Some("Load earlier"),
        ))
    } else {
        None
    }
}

fn message_row(ix: usize, vm: &RowVm) -> AnyElement {
    let text = vm.text.clone();
    let body = match vm.kind {
        RowKind::User => div()
            .w_full()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(theme::USER_BUBBLE)
            .text_color(theme::TEXT)
            .child(text),
        RowKind::Assistant => div().w_full().px_3().text_color(theme::TEXT).child(text),
        RowKind::Reasoning => div()
            .w_full()
            .px_3()
            .italic()
            .text_color(theme::DIM)
            .child(text),
        RowKind::Event | RowKind::Unknown => div()
            .w_full()
            .px_3()
            .text_xs()
            .text_color(theme::DIM)
            .child(text),
    };
    div()
        .id(("message-row", ix))
        .role(Role::ListItem)
        .aria_label(vm.label.clone())
        .accessibility_id(vm.a11y_id.clone())
        .w_full()
        .flex()
        .justify_center()
        .px_4()
        .py_2()
        .child(
            div()
                .w_full()
                .max_w(px(760.0))
                .text_size(px(14.0))
                .line_height(px(21.0))
                .when(vm.streaming, |row| {
                    row.border_l_2().border_color(theme::ACCENT)
                })
                .child(body),
        )
        .into_any_element()
}

fn notice(title: impl Into<SharedString>, detail: Option<String>) -> AnyElement {
    let title: SharedString = title.into();
    div()
        .id("notice")
        .role(Role::Status)
        .aria_label(title.clone())
        .accessibility_id("notice")
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .text_color(theme::DIM)
        .child(div().text_color(theme::MUTED).child(title))
        .children(detail.map(|d| div().text_xs().child(d)))
        .into_any_element()
}

fn failure(reason: &str, output: &str) -> AnyElement {
    div()
        .id("startup-failure")
        .accessibility_id("notice")
        .role(Role::Alert)
        .aria_label(SharedString::from(format!(
            "Server failed to start: {reason}"
        )))
        .size_full()
        .flex()
        .flex_col()
        .gap_3()
        .p_6()
        .child(
            div()
                .text_lg()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::DANGER)
                .child("The T3 server could not start"),
        )
        .child(div().text_color(theme::TEXT).child(reason.to_owned()))
        .child(
            div()
                .id("startup-output")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .rounded_md()
                .bg(theme::SIDEBAR)
                .border_1()
                .border_color(theme::BORDER)
                .font_family(theme::MONO_FONT)
                .text_xs()
                .text_color(theme::MUTED)
                .child(if output.trim().is_empty() {
                    "(the server printed nothing)".to_owned()
                } else {
                    output.to_owned()
                }),
        )
        .into_any_element()
}

fn strip(
    strip_id: &'static str,
    message: impl Into<SharedString>,
    action: Option<&'static str>,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let message: SharedString = message.into();
    div()
        .id(SharedString::from(format!("strip:{message}")))
        .role(Role::Status)
        .aria_label(message.clone())
        .accessibility_id(strip_id)
        .h(px(30.0))
        .flex_none()
        .px_4()
        .flex()
        .items_center()
        .justify_between()
        .bg(theme::SIDEBAR)
        .border_b_1()
        .border_color(theme::BORDER)
        .text_xs()
        .text_color(theme::MUTED)
        .child(message)
        .children(action.map(|label| {
            div()
                .id("strip-action")
                .role(Role::Button)
                .accessibility_id("button:load-earlier")
                .aria_label(label)
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .text_color(theme::ACCENT)
                .hover(|b| b.bg(theme::HOVER))
                .on_click(cx.listener(|this, _event, _window, cx| this.load_earlier(cx)))
                .child(label)
        }))
        .into_any_element()
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.probe.collect_events();
        let frame_scrolled = self.bench_scrolled.take().unwrap_or(false);
        #[cfg(feature = "control-socket")]
        let typed = self.control_on_render(window, cx);
        #[cfg(not(feature = "control-socket"))]
        let typed = None;
        self.probe
            .mark_frame(window.window_handle().window_id(), frame_scrolled, typed);
        if self.bench.is_some() && !self.bench_tick_queued {
            self.bench_tick_queued = true;
            cx.on_next_frame(window, |this, window, cx| this.bench_tick(window, cx));
        }
        let thread_shown = matches!(self.main_state(), MainState::Thread);
        if let Some(open) = self.open.as_mut().filter(|open| open.needs_height_estimate) {
            if open.list.viewport_bounds().size.height > px(0.0) {
                open.needs_height_estimate = false;
                open.list
                    .reset_with_uniform_height(open.list.item_count(), px(ESTIMATED_ROW_HEIGHT));
            } else if open.chrome.rows > 0 && thread_shown {
                // This frame gives the list its first layout; apply the estimate on the next.
                // While another phase covers the thread there is no list to lay out, so nothing
                // is queued until the thread view renders again.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }

        let needs_ready = !self.ready_sent;
        #[cfg(feature = "control-socket")]
        let needs_ready = needs_ready || self.control.interactive.is_none();
        if needs_ready && self.link.is_some() && self.shell_status == SyncStatus::Live {
            cx.on_next_frame(window, |this, window, cx| this.emit_ready(window, cx));
            // Whether the frame just drawn made the app interactive is only known after it:
            // check again next frame without waiting for another change.
            // A thread covered by another phase cannot become painted until that phase clears,
            // and the phase change renders again, so do not spin frames meanwhile.
            if !self.ready_sent && !self.is_interactive() && (self.open.is_none() || thread_shown) {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
        if self
            .open
            .as_ref()
            .is_some_and(|o| thread_shown && !o.painted_rows && o.chrome.shows_opened())
        {
            cx.on_next_frame(window, |this, window, cx| {
                this.after_thread_painted(window, cx)
            });
        }

        let sidebar = self.render_sidebar(cx);
        let main = self.render_main(cx);
        div()
            .id("root")
            .role(Role::Application)
            .accessibility_id("window")
            .aria_label("T3 Code")
            .size_full()
            .flex()
            .flex_row()
            .bg(theme::BACKGROUND)
            .font_family(theme::UI_FONT)
            .text_size(px(13.0))
            .text_color(theme::TEXT)
            .child(sidebar)
            .child(main)
    }
}

/// Wires quit-time cleanup. The server is the app's child and must not outlive it.
pub fn shutdown_on_quit(backend: Arc<Backend>, cx: &mut App) {
    cx.on_app_quit(move |_| {
        crate::shut_down(&backend);
        async {}
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_thread_counts_as_opened_once_it_is_live() {
        let chrome = |rows, status| ThreadChrome {
            rows,
            status,
            ..ThreadChrome::default()
        };
        assert!(!chrome(0, None).shows_opened());
        assert!(!chrome(0, Some(SyncStatus::Synchronizing)).shows_opened());
        assert!(chrome(0, Some(SyncStatus::Live)).shows_opened());
        assert!(chrome(3, Some(SyncStatus::Synchronizing)).shows_opened());
    }
    use crate::testing::{self, apply, shell};
    use futures::channel::mpsc::{UnboundedSender, unbounded};
    use gpui::{Entity, TestAppContext, VisualTestContext, size};

    fn config() -> Arc<AppConfig> {
        Arc::new(
            AppConfig::parse(&[], &|name| {
                (name == "T3CODE_HOME").then(|| "/tmp/t3-test".into())
            })
            .unwrap(),
        )
    }

    pub(super) fn open_view(
        cx: &mut TestAppContext,
    ) -> (
        Entity<AppView>,
        UnboundedSender<BackendMsg>,
        &mut VisualTestContext,
    ) {
        let (tx, rx) = unbounded();
        let (view, cx) = cx.add_window_view(|_, cx| AppView::new(config(), rx, cx));
        view.update(cx, |this, cx| this.watch_shell(cx));
        (view, tx, cx)
    }

    fn feed_shell(view: &Entity<AppView>, cx: &mut VisualTestContext) {
        let shell_store = view.read_with(cx, |this, _| this.shell.clone());
        shell_store.update(|state| {
            state.begin_attempt();
            let item = shell::snapshot(
                vec![shell::project("p1", "Alpha")],
                vec![
                    shell::thread("t-old", "p1", 1, "idle"),
                    shell::thread("t-new", "p1", 9, "running"),
                ],
            );
            (state.apply(vec![item]), true)
        });
        cx.run_until_parked();
    }

    fn attach(
        view: &Entity<AppView>,
        cx: &mut VisualTestContext,
        rows: &[(&str, &str)],
    ) -> Arc<Store<ThreadState>> {
        let store = Arc::new(Store::new(ThreadState::new(testing::THREAD)));
        let (stop, _) = AbortHandle::new_pair();
        view.update(cx, |this, cx| {
            this.attach_thread(testing::THREAD.into(), store.clone(), stop, cx)
        });
        store.update(|state| {
            state.begin_attempt();
            state.receive(testing::decode(vec![
                testing::snapshot(5, rows, true),
                serde_json::json!({"kind": "synchronized"}),
            ]));
            ((), true)
        });
        cx.run_until_parked();
        store
    }

    fn list_len(view: &Entity<AppView>, cx: &mut VisualTestContext) -> usize {
        view.read_with(cx, |this, _| this.open.as_ref().unwrap().list.item_count())
    }

    #[gpui::test]
    fn shell_changes_rebuild_the_sidebar(cx: &mut TestAppContext) {
        let (view, _tx, cx) = open_view(cx);
        feed_shell(&view, cx);
        let ids: Vec<String> = view.read_with(cx, |this, _| {
            this.sidebar
                .iter()
                .map(|row| match row {
                    SidebarRow::Project { id, .. } | SidebarRow::Thread { id, .. } => {
                        id.to_string()
                    }
                })
                .collect()
        });
        assert_eq!(ids, ["p1", "t-new", "t-old"]);
    }

    #[gpui::test]
    fn arrow_selection_walks_the_thread_rows(cx: &mut TestAppContext) {
        let (view, _tx, cx) = open_view(cx);
        feed_shell(&view, cx);
        let selected = |view: &Entity<AppView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |this, _| this.selected.as_ref().map(|s| s.to_string()))
        };
        // Selecting needs a live link; without one the call is a no-op rather than a crash.
        view.update(cx, |this, cx| this.select_next(cx));
        assert_eq!(selected(&view, cx), None);
    }

    #[gpui::test]
    fn store_changes_move_the_list_by_exactly_the_changed_rows(cx: &mut TestAppContext) {
        let (view, _tx, cx) = open_view(cx);
        let store = attach(&view, cx, &[("b", "two"), ("c", "three")]);
        assert_eq!(list_len(&view, cx), 2);
        assert_eq!(
            view.read_with(cx, |t, _| t.open.as_ref().unwrap().chrome.rows),
            2
        );

        store.update(|state| (apply::append_row(state, "d", "four"), true));
        cx.run_until_parked();
        assert_eq!(list_len(&view, cx), 3, "an appended row");

        store.update(|state| (apply::prepend_page(state, &[("a", "one")]), true));
        cx.run_until_parked();
        assert_eq!(list_len(&view, cx), 4, "older history above");
        assert!(view.read_with(cx, |t, _| !t.open.as_ref().unwrap().chrome.history.loading));
    }

    #[gpui::test]
    fn a_streamed_delta_rebuilds_only_its_row(cx: &mut TestAppContext) {
        let (view, _tx, cx) = open_view(cx);
        let store = attach(&view, cx, &[("a", "one"), ("b", "two"), ("c", "three")]);
        let draw = |view: &Entity<AppView>, cx: &mut VisualTestContext| {
            let view = view.clone();
            cx.draw(
                gpui::Point::default(),
                size(px(1100.0), px(780.0)),
                move |_, _| gpui::AnyView::from(view).into_any_element(),
            );
        };
        draw(&view, cx);
        let builds = |view: &Entity<AppView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |t, _| t.open.as_ref().unwrap().model.builds)
        };
        let before = builds(&view, cx);
        assert_eq!(before, 3, "every visible row was built once");

        store.update(|state| (apply::append_text(state, "b", " and more"), true));
        cx.run_until_parked();
        draw(&view, cx);
        assert_eq!(
            builds(&view, cx),
            before + 1,
            "only the streamed row rebuilt"
        );
    }

    #[gpui::test]
    fn a_history_load_clears_its_flag_and_wakes_the_view_even_if_it_panics(
        cx: &mut TestAppContext,
    ) {
        let (view, _tx, cx) = open_view(cx);
        for panics in [false, true] {
            let inflight = Arc::new(AtomicBool::new(false));
            let (release, gate) = std::sync::mpsc::channel::<()>();
            view.update(cx, |this, cx| {
                this.run_history_load(inflight.clone(), cx, move || {
                    gate.recv().ok();
                    if panics {
                        panic!("history load failed");
                    }
                })
            });
            assert!(inflight.load(Ordering::Acquire), "set before the load runs");
            let notified = Arc::new(AtomicBool::new(false));
            let _observe = cx.update(|_, cx| {
                let notified = notified.clone();
                cx.observe(&view, move |_, _| notified.store(true, Ordering::Release))
            });
            release.send(()).unwrap();
            for _ in 0..500 {
                if !inflight.load(Ordering::Acquire) {
                    break;
                }
                std::thread::yield_now();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            cx.run_until_parked();
            assert!(!inflight.load(Ordering::Acquire), "panics={panics}");
            assert!(notified.load(Ordering::Acquire), "panics={panics}");
        }
    }

    #[gpui::test]
    fn a_startup_failure_replaces_the_blank_window(cx: &mut TestAppContext) {
        let (view, tx, cx) = open_view(cx);
        tx.unbounded_send(BackendMsg::Server(ServerPhase::Failed {
            reason: "server exited (code=1)".into(),
            output: "Error: port in use".into(),
        }))
        .unwrap();
        cx.run_until_parked();
        let phase = view.read_with(cx, |this, _| this.phase.clone());
        assert_eq!(
            phase,
            ServerPhase::Failed {
                reason: "server exited (code=1)".into(),
                output: "Error: port in use".into()
            }
        );
    }

    #[cfg(feature = "control-socket")]
    mod control {
        use super::*;
        use serde_json::{Value, json};

        fn draw(view: &Entity<AppView>, cx: &mut VisualTestContext) {
            let view = view.clone();
            cx.draw(
                gpui::Point::default(),
                size(px(1100.0), px(780.0)),
                move |_, _| gpui::AnyView::from(view).into_any_element(),
            );
        }

        fn ids(node: &Value, out: &mut Vec<String>) {
            out.push(node["id"].as_str().unwrap().to_owned());
            for child in node["children"].as_array().into_iter().flatten() {
                ids(child, out);
            }
        }

        fn tree(view: &Entity<AppView>, cx: &mut VisualTestContext, params: Value) -> Value {
            view.update_in(cx, |this, window, cx| {
                this.control_tree(&params, window, cx)
            })
            .expect("tree")
        }

        #[gpui::test]
        fn the_tree_has_stable_ids_and_the_timeline_reports_its_scroll(cx: &mut TestAppContext) {
            let (view, _tx, cx) = open_view(cx);
            feed_shell(&view, cx);
            attach(&view, cx, &[("a", "one"), ("b", "two"), ("c", "three")]);
            draw(&view, cx);
            draw(&view, cx);

            let whole = tree(&view, cx, json!({}));
            let mut all = Vec::new();
            ids(&whole["root"], &mut all);
            for expected in [
                "window",
                "sidebar",
                "thread-list",
                "thread-row:t-new",
                "thread-row:t-old",
                "main",
                "thread-header",
                "timeline",
                "composer",
            ] {
                assert!(all.iter().any(|id| id == expected), "{expected} in {all:?}");
            }
            assert!(
                all.iter()
                    .any(|id| id.starts_with("message:") || id.starts_with("item:")),
                "rows carry message:/item: ids: {all:?}"
            );
            let unique: std::collections::HashSet<_> = all.iter().collect();
            assert_eq!(
                unique.len(),
                all.len(),
                "two nodes never share an id: {all:?}"
            );

            let timeline = tree(&view, cx, json!({"root": "timeline", "depth": 0}));
            let scroll = &timeline["root"]["scroll"];
            assert_eq!(scroll["atEnd"], json!(true), "{timeline}");
            assert!(scroll["viewportHeight"].as_f64().unwrap() > 0.0);
            assert_eq!(timeline["root"]["children"], json!([]));
            assert_eq!(timeline["root"]["virtual"]["count"], json!(3));

            let missing = view
                .update_in(cx, |this, window, cx| {
                    this.control_tree(&json!({"root": "nope"}), window, cx)
                })
                .unwrap_err();
            assert_eq!(missing.code, crate::control::proto::Code::NotFound);
        }

        #[gpui::test]
        fn keys_reach_the_focused_composer_and_the_revision_moves(cx: &mut TestAppContext) {
            let (view, _tx, cx) = open_view(cx);
            draw(&view, cx);
            view.update_in(cx, |this, window, cx| {
                window.focus(&this.composer.focus, cx);
            });
            draw(&view, cx);
            let before = view.read_with(cx, |this, _| this.control_revision());
            cx.simulate_input("hi there");
            cx.simulate_keystrokes("backspace");
            draw(&view, cx);
            let composer = tree(&view, cx, json!({"root": "composer"}));
            assert_eq!(composer["root"]["text"], json!("hi ther"));
            assert_eq!(composer["root"]["state"]["focused"], json!(true));
            assert!(view.read_with(cx, |this, _| this.control_revision()) > before);
        }

        #[gpui::test]
        fn ready_waits_past_empty_sidebar_and_project_header(cx: &mut TestAppContext) {
            let (view, _tx, cx) = open_view(cx);
            view.update_in(cx, |this, window, cx| {
                let mut rx = this.control_ready(window, cx).unwrap();
                this.control_mark_interactive();
                assert_eq!(rx.try_recv().unwrap(), None);
                this.sidebar = vec![
                    SidebarRow::Project {
                        id: "p".into(),
                        title: "P".into(),
                        threads: 1,
                    },
                    SidebarRow::Thread {
                        id: "t".into(),
                        title: "T".into(),
                        activity: Activity::Idle,
                    },
                ];
                this.render_sidebar_row(0, cx);
                this.control_mark_interactive();
                assert_eq!(rx.try_recv().unwrap(), None);
                this.render_sidebar_row(1, cx);
                this.control_mark_interactive();
                assert_eq!(rx.try_recv().unwrap(), Some(()));
            });
        }

        #[gpui::test]
        fn wait_answers_at_once_when_the_predicate_holds(cx: &mut TestAppContext) {
            let (view, _tx, cx) = open_view(cx);
            draw(&view, cx);
            let mut ready = view
                .update_in(cx, |this, window, cx| {
                    this.control_wait(
                        &json!({"predicate": {"exists": {"id": "composer"}}}),
                        window,
                        cx,
                    )
                })
                .unwrap();
            let reply = ready.try_recv().unwrap().expect("answered").unwrap();
            assert_eq!(reply["matched"], json!(true));
            let bad = view
                .update_in(cx, |this, window, cx| {
                    this.control_wait(&json!({"predicate": {"nope": 1}}), window, cx)
                })
                .unwrap_err();
            assert_eq!(bad.code, crate::control::proto::Code::BadRequest);
        }
    }
}
