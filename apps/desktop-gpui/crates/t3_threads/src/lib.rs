//! Sidebar: the Orchestrator and New thread entries, project folders with their threads and live
//! status, search (titles locally, messages on the server), per-thread actions, archived threads
//! and thread keyboard navigation (lane U-threads).

pub mod model;

mod window_action {
    use gpui_kit as gpui;

    /// Asks the app to show a thread in its own window; `t3_app` handles it.
    #[derive(Clone, Debug, PartialEq, gpui::Action)]
    #[action(namespace = thread, no_json)]
    pub struct OpenInNewWindow {
        pub thread_id: String,
    }
}

pub use window_action::OpenInNewWindow;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, Global, IntoElement, KeyBinding,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Render, Role, ScrollStrategy,
    SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, actions,
    anchored, deferred, div, px, uniform_list,
};
use serde_json::{Value, json};
use t3_state::{AppState, ConnectionStatus, Route, ThreadId};
use t3_ui::metrics::{CONTROL_RADIUS, ROW_HEIGHT, TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, EmptyState, ListRow, StatusDot, Tone, ids, tooltip};

use model::{
    Item, NO_PROJECT, OlderShelf, Project, SETTLED_PAGE_COUNT, Section, SnoozePreset, ThreadEntry,
    ThreadStatus, TreeInput,
};

actions!(
    thread,
    [
        Previous, Next, Jump1, Jump2, Jump3, Jump4, Jump5, Jump6, Jump7, Jump8, Jump9
    ]
);

/// Web defaults (`packages/shared/src/keybindings.ts`): `mod+shift+[` / `mod+shift+]`, `mod+1..9`.
pub const PREVIOUS_KEYS: &str = "cmd-shift-[";
pub const NEXT_KEYS: &str = "cmd-shift-]";

/// One unary RPC in flight; errors are already user-facing text.
type RpcCall = Pin<Box<dyn Future<Output = Result<Value, String>>>>;

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);
const SEARCH_LIMIT: u32 = 20;
/// Relative times and snooze wakes move on this clock; nothing animates between ticks.
const CLOCK_TICK: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Sidebars(Vec<WeakEntity<ThreadSidebar>>);

impl Global for Sidebars {}

/// Registers the thread actions and their default key bindings (global, no key context).
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(PREVIOUS_KEYS, Previous, None),
        KeyBinding::new("cmd-{", Previous, None),
        KeyBinding::new(NEXT_KEYS, Next, None),
        KeyBinding::new("cmd-}", Next, None),
        KeyBinding::new("cmd-1", Jump1, None),
        KeyBinding::new("cmd-2", Jump2, None),
        KeyBinding::new("cmd-3", Jump3, None),
        KeyBinding::new("cmd-4", Jump4, None),
        KeyBinding::new("cmd-5", Jump5, None),
        KeyBinding::new("cmd-6", Jump6, None),
        KeyBinding::new("cmd-7", Jump7, None),
        KeyBinding::new("cmd-8", Jump8, None),
        KeyBinding::new("cmd-9", Jump9, None),
    ]);
    cx.on_action(|_: &Previous, cx| with_sidebar(cx, |s, cx| s.step(-1, cx)));
    cx.on_action(|_: &Next, cx| with_sidebar(cx, |s, cx| s.step(1, cx)));
    cx.on_action(|_: &Jump1, cx| with_sidebar(cx, |s, cx| s.jump(1, cx)));
    cx.on_action(|_: &Jump2, cx| with_sidebar(cx, |s, cx| s.jump(2, cx)));
    cx.on_action(|_: &Jump3, cx| with_sidebar(cx, |s, cx| s.jump(3, cx)));
    cx.on_action(|_: &Jump4, cx| with_sidebar(cx, |s, cx| s.jump(4, cx)));
    cx.on_action(|_: &Jump5, cx| with_sidebar(cx, |s, cx| s.jump(5, cx)));
    cx.on_action(|_: &Jump6, cx| with_sidebar(cx, |s, cx| s.jump(6, cx)));
    cx.on_action(|_: &Jump7, cx| with_sidebar(cx, |s, cx| s.jump(7, cx)));
    cx.on_action(|_: &Jump8, cx| with_sidebar(cx, |s, cx| s.jump(8, cx)));
    cx.on_action(|_: &Jump9, cx| with_sidebar(cx, |s, cx| s.jump(9, cx)));
}

fn with_sidebar(cx: &mut App, f: impl FnOnce(&mut ThreadSidebar, &mut Context<ThreadSidebar>)) {
    let sidebar = cx
        .try_global::<Sidebars>()
        .and_then(|sidebars| sidebars.0.iter().rev().find_map(WeakEntity::upgrade));
    if let Some(sidebar) = sidebar {
        sidebar.update(cx, f);
    }
}

fn status_tone(status: ThreadStatus) -> Option<Tone> {
    match status {
        ThreadStatus::Approval | ThreadStatus::Input | ThreadStatus::Request => Some(Tone::Warning),
        ThreadStatus::Preparing | ThreadStatus::Working => Some(Tone::Info),
        ThreadStatus::Waiting => Some(Tone::Neutral),
        ThreadStatus::Failed | ThreadStatus::Limited => Some(Tone::Error),
        ThreadStatus::PlanReady | ThreadStatus::Completed => Some(Tone::Success),
        ThreadStatus::Ready => None,
    }
}

fn thread_id(id: &str) -> SharedString {
    ids::id("sidebar", &format!("thread.{id}"))
}

fn menu_id(thread: &str, item: &str) -> SharedString {
    ids::id("sidebar", &format!("thread.{thread}.menu.{item}"))
}

struct Menu {
    entry: ThreadEntry,
    position: Point<Pixels>,
    focus: FocusHandle,
}

enum Panel {
    Rename {
        thread_id: String,
        input: Entity<InputState>,
        _subscription: Subscription,
    },
    Delete {
        thread_id: String,
        title: String,
    },
}

pub struct ThreadSidebar {
    state: Entity<AppState>,
    search: Entity<InputState>,
    query: String,
    /// Server message matches for `query`: `(threadId, snippet)`.
    message_matches: Vec<(String, String)>,
    collapsed: HashSet<String>,
    settled_shown: HashMap<String, usize>,
    older: HashMap<String, OlderShelf>,
    /// Older settled rows read with `getOlderSettledThreads`, by project.
    older_rows: HashMap<String, Vec<Value>>,
    show_archived: bool,
    archived: Option<Vec<Value>>,
    needs_you: Entity<t3_inbox::NeedsYouView>,
    show_needs_you: bool,
    menu: Option<Menu>,
    panel: Option<Panel>,
    error: Option<String>,
    items: Rc<Vec<Item>>,
    scroll: UniformListScrollHandle,
    active_count: usize,
    search_task: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ThreadSidebar {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search threads")
                .clean_on_escape()
        });
        let needs_you = cx.new(|cx| t3_inbox::NeedsYouView::new(state.clone(), window, cx));
        let subscriptions = vec![
            cx.observe(&state, |this, _, cx| this.on_state_changed(cx)),
            cx.observe(&needs_you, |_, _, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    this.set_query(query, cx);
                }
            }),
        ];
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK_TICK).await;
                if this.update(cx, |this, cx| this.rebuild(cx)).is_err() {
                    break;
                }
            }
        });
        let this_sidebar = cx.entity().downgrade();
        let sidebars = &mut cx.default_global::<Sidebars>().0;
        sidebars.retain(|sidebar| sidebar.upgrade().is_some());
        sidebars.push(this_sidebar);
        let mut this = Self {
            state,
            search,
            query: String::new(),
            message_matches: Vec::new(),
            collapsed: HashSet::new(),
            settled_shown: HashMap::new(),
            older: HashMap::new(),
            older_rows: HashMap::new(),
            show_archived: false,
            archived: None,
            needs_you,
            show_needs_you: false,
            menu: None,
            panel: None,
            error: None,
            items: Rc::default(),
            scroll: UniformListScrollHandle::new(),
            active_count: 0,
            search_task: None,
            _tasks: vec![clock],
            _subscriptions: subscriptions,
        };
        this.rebuild(cx);
        this
    }

    /// The rows the list shows, in order (for tests and the driver).
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    fn on_state_changed(&mut self, cx: &mut Context<Self>) {
        let count = self.state.read(cx).threads.len();
        // A thread left or joined the active list: archived, unarchived or deleted elsewhere.
        if self.show_archived && count != self.active_count {
            self.load_archived(cx);
        }
        self.active_count = count;
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let now = model::now_ms();
        let app = self.state.read(cx);
        let project_titles: HashMap<String, String> = app
            .projects
            .iter()
            .map(|p| (p.id.0.clone(), p.title.clone()))
            .collect();
        let items = if self.show_archived {
            match &self.archived {
                Some(rows) => model::build_archived(rows, &project_titles),
                None => vec![Item::Note {
                    key: "archived.loading".into(),
                    text: "Loading archived threads\u{2026}".into(),
                }],
            }
        } else {
            let mut seen = HashSet::new();
            let threads: Vec<ThreadEntry> = app
                .threads
                .iter()
                .map(|t| &t.row)
                .chain(self.older_rows.values().flatten())
                .filter_map(|row| ThreadEntry::from_row(row, now))
                .filter(|entry| seen.insert(entry.id.clone()))
                .collect();
            if self.query.trim().is_empty() {
                let projects = app
                    .projects
                    .iter()
                    .map(|p| Project {
                        id: &p.id.0,
                        title: &p.title,
                        created_ms: p
                            .row
                            .get("createdAt")
                            .and_then(Value::as_str)
                            .and_then(model::parse_ms)
                            .unwrap_or(0),
                    })
                    .collect();
                model::build_tree(TreeInput {
                    projects,
                    threads,
                    collapsed: &self.collapsed,
                    settled_shown: &self.settled_shown,
                    older: &self.older,
                })
            } else {
                model::build_search(threads, &project_titles, &self.query, &self.message_matches)
            }
        };
        self.items = Rc::new(items);
        self.check_older(cx);
        cx.notify();
    }

    fn server_flag(&self, flag: &str, cx: &App) -> bool {
        self.state
            .read(cx)
            .server_config
            .as_ref()
            .and_then(|config| config.get(flag))
            .and_then(Value::as_bool)
            == Some(true)
    }

    fn call(&self, method: &'static str, payload: Value, cx: &App) -> Option<RpcCall> {
        let call = self.state.read(cx).client()?.call(method, payload);
        Some(Box::pin(async move {
            call.await.map_err(|error| error.to_string())
        }))
    }

    // Older settled threads ---------------------------------------------------------------------

    /// Reads how many settled threads the server holds below each fully shown settled shelf.
    fn check_older(&mut self, cx: &mut Context<Self>) {
        if self.show_archived
            || !self.query.trim().is_empty()
            || !self.server_flag("shellOlderSettled", cx)
        {
            return;
        }
        let shelves: Vec<(String, (i64, String))> = self
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Project {
                    key,
                    collapsed: false,
                    ..
                } if key != NO_PROJECT => Some(key.clone()),
                _ => None,
            })
            .filter(|project| {
                !self
                    .items
                    .iter()
                    .any(|i| matches!(i, Item::ShowMore { project: p, .. } if p == project))
            })
            .filter_map(|project| {
                let cursor = model::older_cursor(&self.items, &project)?;
                Some((project, cursor))
            })
            .collect();
        for (project, (settled_ms, thread_id)) in shelves {
            let key = format!("{settled_ms}|{thread_id}");
            let shelf = self.older.entry(project.clone()).or_default();
            if shelf.checked_cursor.as_deref() == Some(&key) {
                continue;
            }
            shelf.checked_cursor = Some(key);
            let payload = json!({
                "before": {"settledAt": model::iso(settled_ms), "threadId": thread_id},
                "projectIds": [project],
                "limit": 0,
            });
            let Some(call) = self.call("orchestration.getOlderSettledThreads", payload, cx) else {
                continue;
            };
            cx.spawn(async move |this, cx| {
                let count = call.await.ok().and_then(|page| {
                    page.get("counts")?.as_array()?.iter().find_map(|c| {
                        (c.get("projectId")?.as_str()? == project)
                            .then(|| c.get("count")?.as_u64())
                            .flatten()
                    })
                });
                this.update(cx, |this, cx| {
                    let shelf = this.older.entry(project).or_default();
                    let changed = shelf.count != count.unwrap_or(0) as usize;
                    shelf.count = count.unwrap_or(0) as usize;
                    if changed {
                        this.rebuild(cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn show_older(&mut self, project: String, cx: &mut Context<Self>) {
        let Some((settled_ms, thread_id)) = model::older_cursor(&self.items, &project) else {
            return;
        };
        let payload = json!({
            "before": {"settledAt": model::iso(settled_ms), "threadId": thread_id},
            "projectIds": [project],
            "limit": SETTLED_PAGE_COUNT,
        });
        let Some(call) = self.call("orchestration.getOlderSettledThreads", payload, cx) else {
            return;
        };
        self.older.entry(project.clone()).or_default().loading = true;
        self.rebuild(cx);
        cx.spawn(async move |this, cx| {
            let page = call.await;
            this.update(cx, |this, cx| {
                this.older.entry(project.clone()).or_default().loading = false;
                match page {
                    Ok(page) => {
                        let rows = page
                            .get("threads")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let shown = this.settled_shown_for(&project);
                        this.settled_shown
                            .insert(project.clone(), shown + rows.len());
                        this.older_rows.entry(project).or_default().extend(rows);
                    }
                    Err(error) => {
                        this.error = Some(format!("Could not load older threads: {error}"))
                    }
                }
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
    }

    fn settled_shown_for(&self, project: &str) -> usize {
        let shown = self
            .settled_shown
            .get(project)
            .copied()
            .unwrap_or(model::SETTLED_INITIAL_COUNT);
        let listed = self
            .items
            .iter()
            .filter(|item| {
                matches!(item, Item::Thread { entry, .. } if entry.section == Section::Settled
                    && entry.project_id.as_deref().unwrap_or(NO_PROJECT) == project)
            })
            .count();
        shown.min(listed.max(shown))
    }

    // Search ------------------------------------------------------------------------------------

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.query = query;
        self.message_matches.clear();
        self.search_task = None;
        let trimmed = self.query.trim().to_owned();
        if trimmed.chars().count() >= 2 {
            let payload = json!({"query": trimmed.chars().take(200).collect::<String>(),
                "limit": SEARCH_LIMIT});
            if let Some(call) = self.call("orchestration.searchThreads", payload, cx) {
                self.search_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                    let Ok(result) = call.await else { return };
                    let matches: Vec<(String, String)> = result
                        .get("matches")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|m| {
                            Some((
                                m.get("threadId")?.as_str()?.to_owned(),
                                m.get("snippet")?.as_str()?.to_owned(),
                            ))
                        })
                        .collect();
                    this.update(cx, |this, cx| {
                        if this.query.trim() == trimmed {
                            this.message_matches = matches;
                            this.rebuild(cx);
                        }
                    })
                    .ok();
                }));
            }
        }
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.rebuild(cx);
    }

    // Navigation --------------------------------------------------------------------------------

    fn thread_order(&self) -> Vec<(usize, &str)> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(ix, item)| Some((ix, item.thread_id()?)))
            .collect()
    }

    fn open_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let route = Route::Thread(ThreadId(id.to_owned()));
        self.state.update(cx, |state, cx| {
            state.navigate(route, cx);
            let visit = json!({"type": "thread.visit", "threadId": id,
                "visitedAt": model::iso(model::now_ms()), "opened": true});
            state.dispatch(visit, cx).detach();
        });
        if let Some((ix, _)) = self.thread_order().into_iter().find(|(_, t)| *t == id) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn current_thread(&self, cx: &App) -> Option<String> {
        match &self.state.read(cx).route {
            Route::Thread(id) => Some(id.0.clone()),
            _ => None,
        }
    }

    /// `thread.previous` / `thread.next`: the neighbour of the open thread in list order.
    pub fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let current = self.current_thread(cx);
        let order = self.thread_order();
        if order.is_empty() {
            return;
        }
        let position = current.and_then(|id| order.iter().position(|(_, t)| *t == id));
        let target = match position {
            Some(position) => position
                .checked_add_signed(delta)
                .filter(|p| *p < order.len()),
            None if delta < 0 => Some(order.len() - 1),
            None => Some(0),
        };
        if let Some(target) = target {
            let id = order[target].1.to_owned();
            self.open_thread(&id, cx);
        }
    }

    /// `thread.jump.N`: the Nth thread in list order (1-based).
    pub fn jump(&mut self, n: usize, cx: &mut Context<Self>) {
        let id = self
            .thread_order()
            .get(n.saturating_sub(1))
            .map(|(_, id)| id.to_string());
        if let Some(id) = id {
            self.open_thread(&id, cx);
        }
    }

    // Actions -----------------------------------------------------------------------------------

    fn command(
        &mut self,
        kind: &'static str,
        thread_id: &str,
        extra: Value,
        cx: &mut Context<Self>,
    ) {
        let mut command = json!({"type": kind, "threadId": thread_id});
        if let (Some(fields), Some(extra)) = (command.as_object_mut(), extra.as_object()) {
            fields.extend(extra.clone());
        }
        self.error = None;
        self.menu = None;
        for rows in self.older_rows.values_mut() {
            rows.retain(|row| row.get("id").and_then(Value::as_str) != Some(thread_id));
        }
        let task = self
            .state
            .update(cx, |state, cx| state.dispatch(command, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    let action = kind.trim_start_matches("thread.").replace('.', " ");
                    this.error = Some(format!("Could not {action}: {error}"));
                }
                if this.show_archived {
                    this.load_archived(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_menu(
        &mut self,
        entry: ThreadEntry,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.menu = Some(Menu {
            entry,
            position,
            focus,
        });
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn start_rename(&mut self, entry: &ThreadEntry, window: &mut Window, cx: &mut Context<Self>) {
        let title = entry.title.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        input.update(cx, |input, cx| input.focus(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_rename(cx);
            }
        });
        self.menu = None;
        self.panel = Some(Panel::Rename {
            thread_id: entry.id.clone(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn save_rename(&mut self, cx: &mut Context<Self>) {
        let Some(Panel::Rename {
            thread_id, input, ..
        }) = &self.panel
        else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        let thread_id = thread_id.clone();
        self.panel = None;
        if !title.is_empty() {
            self.command(
                "thread.metadata.update",
                &thread_id,
                json!({"title": title}),
                cx,
            );
        }
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(Panel::Delete { thread_id, .. }) = self.panel.take() else {
            return;
        };
        if self.current_thread(cx).as_deref() == Some(thread_id.as_str()) {
            self.state
                .update(cx, |state, cx| state.navigate(Route::Empty, cx));
        }
        self.command("thread.delete", &thread_id, json!({}), cx);
    }

    fn toggle_needs_you(&mut self, cx: &mut Context<Self>) {
        self.show_needs_you = !self.show_needs_you;
        self.show_archived = false;
        self.menu = None;
        self.rebuild(cx);
    }

    fn toggle_archived(&mut self, cx: &mut Context<Self>) {
        self.show_needs_you = false;
        self.show_archived = !self.show_archived;
        self.menu = None;
        if self.show_archived {
            self.load_archived(cx);
        }
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.rebuild(cx);
    }

    fn load_archived(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.call("orchestration.getArchivedShellSnapshot", json!({}), cx) else {
            self.archived = Some(Vec::new());
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(snapshot) => {
                        let rows = snapshot
                            .get("threads")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        this.archived = Some(rows);
                    }
                    Err(error) => {
                        this.archived = Some(Vec::new());
                        this.error = Some(format!("Could not load archived threads: {error}"));
                    }
                }
                this.rebuild(cx);
            })
            .ok();
        })
        .detach();
    }

    fn toggle_project(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_owned());
        }
        self.rebuild(cx);
    }

    // Rendering ---------------------------------------------------------------------------------

    fn render_items(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let selected = self.current_thread(cx);
        let now = model::now_ms();
        let items = self.items.clone();
        items[range]
            .iter()
            .map(|item| match item {
                Item::Project {
                    key,
                    title,
                    collapsed,
                    count,
                } => self.project_row(key, title, *collapsed, *count, cx),
                Item::Divider { key, label } => divider(key, label, cx),
                Item::Thread { entry, detail } => {
                    let is_selected = selected.as_deref() == Some(entry.id.as_str());
                    self.thread_row(entry, detail.as_deref(), is_selected, now, cx)
                }
                Item::ShowMore { project, hidden } => {
                    let project = project.clone();
                    let label = format!("Show more ({hidden})");
                    ListRow::new(
                        ids::id("sidebar", &format!("project.{project}.show-more")),
                        label,
                    )
                    .icon(IconName::ChevronDown)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let shown = this.settled_shown_for(&project);
                        this.settled_shown
                            .insert(project.clone(), shown + SETTLED_PAGE_COUNT);
                        this.rebuild(cx);
                    }))
                    .into_any_element()
                }
                Item::ShowOlder {
                    project,
                    count,
                    loading,
                } => {
                    let label = if *loading {
                        "Loading older threads\u{2026}".to_string()
                    } else {
                        format!("Show older ({count})")
                    };
                    let project = project.clone();
                    ListRow::new(
                        ids::id("sidebar", &format!("project.{project}.show-older")),
                        label,
                    )
                    .icon(IconName::ChevronDown)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.show_older(project.clone(), cx);
                    }))
                    .into_any_element()
                }
                Item::Note { key, text } => note(key, text, cx),
            })
            .collect()
    }

    fn project_row(
        &self,
        key: &str,
        title: &str,
        collapsed: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *cx.palette();
        let id = ids::id("sidebar", &format!("project.{key}"));
        let key = key.to_owned();
        div()
            .id(id.clone())
            .accessibility_id(id)
            .role(Role::Button)
            .aria_label(SharedString::from(title.to_owned()))
            .aria_expanded(!collapsed)
            .h(ROW_HEIGHT)
            .w_full()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .rounded(CONTROL_RADIUS)
            .text_size(TEXT_SM)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.sidebar_foreground)
            .cursor_pointer()
            .hover(|style| style.bg(p.sidebar_row_hover))
            .child(
                gpui_kit::component::Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(px(13.))
                .text_color(p.sidebar_muted_foreground),
            )
            .child(
                gpui_kit::component::Icon::new(if collapsed {
                    IconName::FolderClosed
                } else {
                    IconName::FolderOpen
                })
                .size(px(14.))
                .text_color(p.sidebar_muted_foreground),
            )
            .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
            .when(collapsed && count > 0, |row| {
                row.child(
                    div()
                        .text_size(TEXT_XS)
                        .text_color(p.sidebar_muted_foreground)
                        .child(count.to_string()),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&key, cx)))
            .test_support()
            .into_any_element()
    }

    fn thread_row(
        &self,
        entry: &ThreadEntry,
        detail: Option<&str>,
        selected: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *cx.palette();
        let id = thread_id(&entry.id);
        let title: SharedString = if entry.title.trim().is_empty() {
            "Untitled thread".into()
        } else {
            entry.title.clone().into()
        };
        let detail = detail.map_or_else(
            || {
                if entry.snoozed {
                    entry
                        .snoozed_until_ms
                        .map(|until| format!("wakes {}", wake_label(until, now)))
                        .unwrap_or_default()
                } else {
                    model::relative_time(entry.activity_ms, now)
                }
            },
            str::to_owned,
        );
        let muted = entry.settled || entry.snoozed || entry.archived;
        let tone = status_tone(entry.status);
        let status = format!("{id}.status");
        let open = entry.id.clone();
        let menu_entry = entry.clone();
        div()
            .id(id.clone())
            .accessibility_id(id)
            .role(Role::ListItem)
            .aria_label(title.clone())
            .aria_selected(selected)
            .aria_description(SharedString::from(entry.status.label()))
            .h(ROW_HEIGHT)
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .pl(px(12.))
            .pr_2()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .text_size(TEXT_MD)
            .text_color(if muted {
                p.sidebar_muted_foreground
            } else {
                p.sidebar_foreground
            })
            .cursor_pointer()
            .map(|row| {
                if selected {
                    row.bg(p.sidebar_row_active)
                        .border_color(p.border)
                        .font_weight(FontWeight::MEDIUM)
                } else {
                    row.hover(|style| style.bg(p.sidebar_row_hover))
                }
            })
            // A title tooltip would cover the open menu.
            .when(self.menu.is_none(), |row| {
                row.tooltip(tooltip(title.clone()))
            })
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .when_some(tone, |slot, tone| {
                        slot.child(StatusDot::new(status, tone, entry.status.label()))
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(entry.pinned && !entry.archived, |row| {
                row.child(
                    gpui_kit::component::Icon::new(IconName::Star)
                        .size(px(11.))
                        .text_color(p.sidebar_muted_foreground),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(140.))
                    .truncate()
                    .text_size(TEXT_XS)
                    .text_color(p.sidebar_muted_foreground)
                    .child(detail),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_thread(&open, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(menu_entry.clone(), event.position, window, cx);
                }),
            )
            .test_support()
            .into_any_element()
    }

    fn render_menu(&self, menu: &Menu, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let entry = &menu.entry;
        let mut items: Vec<(&'static str, &'static str, MenuAction)> = Vec::new();
        if entry.archived {
            items.push((
                "unarchive",
                "Unarchive",
                MenuAction::Command("thread.unarchive", json!({})),
            ));
        } else {
            items.push(if entry.pinned {
                (
                    "unpin",
                    "Unpin",
                    MenuAction::Command("thread.unpin", json!({})),
                )
            } else {
                ("pin", "Pin", MenuAction::Command("thread.pin", json!({})))
            });
            if entry.snoozed {
                items.push((
                    "unsnooze",
                    "Unsnooze",
                    MenuAction::Command("thread.unsnooze", json!({"reason": "user"})),
                ));
            } else {
                for preset in SnoozePreset::ALL {
                    items.push((preset.key(), preset.label(), MenuAction::Snooze(preset)));
                }
            }
            items.push(if entry.settled {
                (
                    "unsettle",
                    "Unsettle",
                    MenuAction::Command("thread.unsettle", json!({"reason": "user"})),
                )
            } else {
                (
                    "settle",
                    "Settle",
                    MenuAction::Command("thread.settle", json!({})),
                )
            });
            items.push(("rename", "Rename\u{2026}", MenuAction::Rename));
            items.push(("open-window", "Open in New Window", MenuAction::OpenWindow));
            items.push((
                "archive",
                "Archive",
                MenuAction::Command("thread.archive", json!({})),
            ));
        }
        items.push(("delete", "Delete\u{2026}", MenuAction::Delete));

        let container = ids::id("sidebar", &format!("thread.{}.menu", entry.id));
        let owner = entry.id.clone();
        let rows = items.into_iter().map(|(key, label, action)| {
            let id = menu_id(&entry.id, key);
            let entry = entry.clone();
            let danger = key == "delete";
            div()
                .id(id.clone())
                .accessibility_id(id)
                .role(Role::MenuItem)
                .aria_label(label)
                .h(px(26.))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(5.))
                .when(danger, |row| {
                    row.mt_1()
                        .border_t_1()
                        .border_color(p.border)
                        .rounded_t_none()
                })
                .text_size(TEXT_MD)
                .text_color(if danger { p.error } else { p.text })
                .cursor_pointer()
                .hover(|style| style.bg(p.sidebar_row_hover))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_menu_action(&entry, action.clone(), window, cx);
                }))
                .test_support()
        });
        deferred(
            anchored().position(menu.position).snap_to_window().child(
                div()
                    .id(container.clone())
                    .accessibility_id(container)
                    .role(Role::Menu)
                    .aria_label("Thread actions")
                    .track_focus(&menu.focus)
                    .occlude()
                    .min_w(px(200.))
                    .p_1()
                    .flex()
                    .flex_col()
                    .rounded(CONTROL_RADIUS)
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface_raised)
                    .shadow_lg()
                    .children(rows)
                    .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                        // A right-click on another row opens its menu in the same event.
                        if this
                            .menu
                            .as_ref()
                            .is_some_and(|menu| menu.entry.id == owner)
                        {
                            this.close_menu(cx);
                        }
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            this.close_menu(cx);
                        }
                    })),
            ),
        )
        .with_priority(1)
        .into_any_element()
    }

    fn run_menu_action(
        &mut self,
        entry: &ThreadEntry,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::Command(kind, extra) => self.command(kind, &entry.id, extra, cx),
            MenuAction::Snooze(preset) => {
                let wake = preset.wake_at(chrono::Local::now()).timestamp_millis();
                let extra = json!({"snoozedUntil": model::iso(wake)});
                self.command("thread.snooze", &entry.id, extra, cx);
            }
            MenuAction::Rename => self.start_rename(entry, window, cx),
            MenuAction::OpenWindow => {
                self.close_menu(cx);
                window.dispatch_action(
                    Box::new(OpenInNewWindow {
                        thread_id: entry.id.clone(),
                    }),
                    cx,
                );
            }
            MenuAction::Delete => {
                self.menu = None;
                self.panel = Some(Panel::Delete {
                    thread_id: entry.id.clone(),
                    title: entry.title.clone(),
                });
                cx.notify();
            }
        }
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *cx.palette();
        let panel = self.panel.as_ref()?;
        let frame = |id: &'static str, title: &'static str| {
            div()
                .id(id)
                .accessibility_id(id)
                .role(Role::Dialog)
                .aria_label(title)
                .mx_2()
                .mb_2()
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(CONTROL_RADIUS)
                .border_1()
                .border_color(p.border)
                .bg(p.surface_raised)
                .text_size(TEXT_SM)
                .text_color(p.text)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        };
        let cancel = Button::new("sidebar.panel.cancel")
            .accessibility_id("sidebar.panel.cancel")
            .ghost()
            .small()
            .label("Cancel")
            .on_click(cx.listener(|this, _, _, cx| {
                this.panel = None;
                cx.notify();
            }));
        let element = match panel {
            Panel::Rename { input, .. } => frame("sidebar.rename", "Rename thread")
                .on_action(cx.listener(|this, _: &Escape, _, cx| {
                    this.panel = None;
                    cx.notify();
                }))
                .child(
                    Input::new(input)
                        .id("sidebar.rename.input")
                        .accessibility_id("sidebar.rename.input")
                        .aria_label("Thread title")
                        .small(),
                )
                .child(
                    div().flex().justify_end().gap_1().child(cancel).child(
                        Button::new("sidebar.rename.save")
                            .accessibility_id("sidebar.rename.save")
                            .primary()
                            .small()
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save_rename(cx))),
                    ),
                )
                .into_any_element(),
            Panel::Delete { title, .. } => frame("sidebar.delete", "Delete thread?")
                .child(
                    div()
                        .text_color(p.text_muted)
                        .child(format!("\u{201c}{title}\u{201d} and its history will be deleted. This cannot be undone.")),
                )
                .child(
                    div().flex().justify_end().gap_1().child(cancel).child(
                        Button::new("sidebar.delete.confirm")
                            .accessibility_id("sidebar.delete.confirm")
                            .danger()
                            .small()
                            .label("Delete")
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx))),
                    ),
                )
                .into_any_element(),
        };
        Some(element)
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.show_needs_you {
            return div()
                .flex_1()
                .min_h_0()
                .child(self.needs_you.clone())
                .into_any_element();
        }
        let app = self.state.read(cx);
        let tree_mode = !self.show_archived && self.query.trim().is_empty();
        if tree_mode && app.projects.is_empty() && app.threads.is_empty() {
            let state = self.state.clone();
            let empty = match &app.connection {
                ConnectionStatus::Connected => {
                    EmptyState::new("sidebar.empty", IconName::FolderOpen, "No projects yet")
                        .description("Projects and their threads appear here.")
                }
                ConnectionStatus::Failed(error) => EmptyState::new(
                    "sidebar.empty",
                    IconName::TriangleAlert,
                    "Can't connect to the server",
                )
                .description(error.clone())
                .action(
                    Button::new("sidebar.retry")
                        .accessibility_id("sidebar.retry")
                        .small()
                        .label("Retry")
                        .on_click(move |_, _, cx| state.read(cx).reconnect()),
                ),
                ConnectionStatus::Reconnecting { error, .. } => EmptyState::new(
                    "sidebar.empty",
                    IconName::LoaderCircle,
                    "Reconnecting\u{2026}",
                )
                .description(error.clone())
                .action(
                    Button::new("sidebar.retry")
                        .accessibility_id("sidebar.retry")
                        .small()
                        .label("Retry now")
                        .on_click(move |_, _, cx| state.read(cx).reconnect()),
                ),
                ConnectionStatus::Idle => {
                    EmptyState::new("sidebar.empty", IconName::Inbox, "Not connected")
                        .description("Threads appear once a server is connected.")
                }
                ConnectionStatus::StartingServer | ConnectionStatus::Connecting => EmptyState::new(
                    "sidebar.empty",
                    IconName::LoaderCircle,
                    "Connecting\u{2026}",
                )
                .description("Loading projects and threads."),
            };
            return div().flex_1().min_h_0().child(empty).into_any_element();
        }
        let count = self.items.len();
        uniform_list(
            "sidebar.list",
            count,
            cx.processor(|this, range, window, cx| this.render_items(range, window, cx)),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .px_2()
        .into_any_element()
    }
}

#[derive(Clone)]
enum MenuAction {
    Command(&'static str, Value),
    Snooze(SnoozePreset),
    Rename,
    OpenWindow,
    Delete,
}

fn wake_label(until: i64, now: i64) -> String {
    let minutes = (until - now).max(0) / 60_000;
    match minutes {
        0..=59 => format!("in {}m", minutes.max(1)),
        60..=1439 => format!("in {}h", minutes / 60),
        _ => format!("in {}d", minutes / 1440),
    }
}

fn divider(key: &str, label: &'static str, cx: &App) -> AnyElement {
    let id = ids::id("sidebar", &format!("divider.{key}"));
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Heading)
        .aria_label(label)
        .h(ROW_HEIGHT)
        .flex()
        .items_end()
        .pb_1()
        .pl(px(34.))
        .text_size(TEXT_XS)
        .font_weight(FontWeight::MEDIUM)
        .text_color(cx.palette().sidebar_muted_foreground)
        .child(label)
        .test_support()
        .into_any_element()
}

fn note(key: &str, text: &str, cx: &App) -> AnyElement {
    let id = ids::id("sidebar", &format!("note.{key}"));
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(SharedString::from(text.to_owned()))
        .h(ROW_HEIGHT)
        .flex()
        .items_center()
        .pl(px(34.))
        .text_size(TEXT_SM)
        .text_color(cx.palette().sidebar_muted_foreground)
        .child(text.to_owned())
        .test_support()
        .into_any_element()
}

impl Render for ThreadSidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let route = self.state.read(cx).route.clone();
        let body = self.render_body(cx);
        let panel = self.render_panel(cx);
        let menu = self.menu.as_ref().map(|menu| self.render_menu(menu, cx));
        let nav =
            |thing: &str, label: &'static str, icon: IconName, target: Route, active: bool| {
                let state = self.state.clone();
                ListRow::new(ids::id("sidebar", thing), label)
                    .icon(icon)
                    .active(active)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| state.navigate(target.clone(), cx))
                    })
            };
        div()
            .id("sidebar.root")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.sidebar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_2()
                    .child(nav(
                        "orchestrator",
                        "Orchestrator",
                        IconName::Bot,
                        Route::Orchestrator,
                        route == Route::Orchestrator,
                    ))
                    .child(nav(
                        "new-thread",
                        "New thread",
                        IconName::Plus,
                        Route::Empty,
                        false,
                    ))
                    .child({
                        let count = self.needs_you.read(cx).count(cx);
                        ListRow::new("sidebar.needs-you", "Needs you")
                            .icon(IconName::Bell)
                            .active(self.show_needs_you)
                            .when(count > 0, |row| {
                                row.trailing(
                                    t3_ui::Badge::new("sidebar.needs-you.count", count.to_string())
                                        .tone(Tone::Warning),
                                )
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_needs_you(cx)))
                    })
                    .child(
                        div().pt_1().child(
                            Input::new(&self.search)
                                .id("sidebar.search")
                                .accessibility_id("sidebar.search")
                                .aria_label("Search threads")
                                .prefix(
                                    gpui_kit::component::Icon::new(IconName::Search)
                                        .size(px(14.))
                                        .text_color(p.sidebar_muted_foreground),
                                )
                                .cleanable(true)
                                .small(),
                        ),
                    ),
            )
            .children(panel)
            .child(body)
            .when_some(self.error.clone(), |root, error| {
                root.child(
                    div()
                        .id("sidebar.error")
                        .accessibility_id("sidebar.error")
                        .role(Role::Alert)
                        .aria_label(SharedString::from(error.clone()))
                        .mx_2()
                        .mt_1()
                        .px_2()
                        .py_1()
                        .rounded(CONTROL_RADIUS)
                        .bg(p.error_surface)
                        .text_size(TEXT_SM)
                        .text_color(p.error_foreground)
                        .cursor_pointer()
                        .child(error)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        }))
                        .test_support(),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_2()
                    .border_t_1()
                    .border_color(p.sidebar_border)
                    .child(
                        ListRow::new("sidebar.archived", "Archived threads")
                            .icon(IconName::Inbox)
                            .active(self.show_archived)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_archived(cx))),
                    )
                    .child(nav(
                        "settings",
                        "Settings",
                        IconName::Settings,
                        Route::Settings,
                        route == Route::Settings,
                    )),
            )
            .children(menu)
            .test_support()
    }
}
