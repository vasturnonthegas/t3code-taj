//! `TimelineView`: one thread's rows in a bottom-aligned GPUI `list`, wrapped in the follow
//! machine, with the scroll-to-bottom pill, per-thread position memory and older history.
//!
//! GPUI keeps a bottom-aligned list pinned to its end while its scroll anchor is unset, and keeps
//! a set anchor on the same row and offset when rows are spliced in above it. So following is
//! "anchor at the end", a released list holds its row, and prepending history is a plain
//! `splice(0..0, n)`. The history control is an overlay, never row 0, for the same reason.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, IntoElement, ListAlignment, ListOffset,
    ListState, Pixels, Render, Role, ScrollEvent, SharedString, Subscription, Task, Window, div,
    list, px,
};
use serde_json::{Value, json};
use t3_chat_model::ToolCallVisibility;
use t3_chat_rows::{RowHost, RowHostEvent};
use t3_state::{AppState, ThreadId};
use t3_ui::metrics::{TEXT_MD, TEXT_SM};
use t3_ui::{ActivePalette as _, EmptyState, Icon, IconName, Spinner};

use crate::follow::{self, END_BAND, Follow, FollowEvent, Navigation};
use crate::history::{Entry, HistoryWindow, splice_plan};
use crate::memory::{PositionMemory, SavedPosition};
use crate::thread::{Applied, ThreadDoc};

/// Showing the pill waits this long so it does not flash while a list settles (web: 150 ms).
pub const PILL_DELAY: Duration = Duration::from_millis(150);
/// Auto-load older rows once the viewport's top row is within this many rows of the first.
const LOAD_EARLIER_ROWS: usize = 3;
const CONTENT_WIDTH: Pixels = px(780.);

pub struct TimelineView {
    state: Entity<AppState>,
    thread: Option<ThreadId>,
    doc: ThreadDoc,
    history: HistoryWindow,
    entries: Vec<Entry>,
    keys: Vec<(SharedString, u64)>,
    earlier: usize,
    list: ListState,
    follow: Follow,
    pill: bool,
    pill_task: Option<Task<()>>,
    memory: PositionMemory,
    restore: Option<SavedPosition>,
    stream: Option<Task<()>>,
    stream_open: bool,
    error: Option<SharedString>,
    host: Option<Entity<RowHost>>,
    _host_events: Option<Subscription>,
}

impl TimelineView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, _, cx| this.ensure_stream(cx))
            .detach();
        Self {
            state,
            thread: None,
            doc: ThreadDoc::default(),
            history: HistoryWindow::default(),
            entries: Vec::new(),
            keys: Vec::new(),
            earlier: 0,
            list: ListState::new(0, ListAlignment::Bottom, px(800.)),
            follow: Follow::Following,
            pill: false,
            pill_task: None,
            memory: PositionMemory::default(),
            restore: None,
            stream: None,
            stream_open: false,
            error: None,
            host: None,
            _host_events: None,
        }
    }

    /// The open thread's row host (open inspectors, folds, live output, request answers).
    pub fn host(&self) -> Option<&Entity<RowHost>> {
        self.host.as_ref()
    }

    /// The thread's projection, for chrome that reads runs or pending requests.
    pub fn doc(&self) -> &ThreadDoc {
        &self.doc
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    pub fn thread(&self) -> Option<&ThreadId> {
        self.thread.as_ref()
    }

    /// The thread's shell from its own stream (title etc.), for threads missing from the shell.
    pub fn thread_shell(&self) -> Option<&Value> {
        self.doc.thread()
    }

    pub fn list_state(&self) -> &ListState {
        &self.list
    }

    pub fn follow(&self) -> Follow {
        self.follow
    }

    pub fn pill_visible(&self) -> bool {
        self.pill
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Hidden rows above the first shown row.
    pub fn earlier(&self) -> usize {
        self.earlier
    }

    /// Shows `thread` (or nothing), remembering the old thread's position. Opening the thread
    /// already shown does nothing; the stream subscription follows the open thread.
    pub fn open(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.thread == thread {
            return;
        }
        if let Some(old) = self.thread.take() {
            let position = self.position();
            self.memory.save(&old.0, position);
        }
        self.stream = None;
        self.stream_open = false;
        self.error = None;
        self.doc = ThreadDoc::new(thread.as_ref().map_or("", |id| id.0.as_str()));
        self.host = thread.as_ref().map(|id| {
            let state = self.state.clone();
            let id = id.0.clone();
            cx.new(|_| RowHost::new(Some(Rc::new(state)), id))
        });
        self._host_events = self.host.as_ref().map(|host| {
            cx.subscribe(host, |this, _, event, cx| match event {
                RowHostEvent::Refold => this.derive(cx),
                RowHostEvent::Rows(_) => this.rewrap(cx),
            })
        });
        self.history = HistoryWindow::default();
        self.entries.clear();
        self.keys.clear();
        self.earlier = 0;
        self.list.reset(0);
        self.follow = Follow::Following;
        self.set_pill(false, cx);
        self.restore = thread
            .as_ref()
            .and_then(|id| self.memory.get(&id.0).cloned());
        self.thread = thread;
        self.ensure_stream(cx);
        cx.notify();
    }

    /// Subscribes to the open thread when connected and not subscribed yet. The client resumes a
    /// live subscription after reconnects by itself; this only reopens one the server ended.
    fn ensure_stream(&mut self, cx: &mut Context<Self>) {
        if self.stream_open {
            return;
        }
        let Some(id) = self.thread.clone() else {
            return;
        };
        let Some(subscription) = self.state.read(cx).open_thread(id) else {
            return;
        };
        self.stream_open = true;
        self.stream = Some(cx.spawn(async move |this, cx| {
            while let Some(item) = subscription.next().await {
                let applied = this.update(cx, |this, cx| match item {
                    Ok(item) => this.apply_stream_item(&item, cx),
                    Err(error) => {
                        this.error = Some(error.to_string().into());
                        cx.notify();
                    }
                });
                if applied.is_err() {
                    return;
                }
            }
            this.update(cx, |this, _| this.stream_open = false).ok();
        }));
    }

    /// Applies one `subscribeThread` item. Public so tests can feed a recorded stream.
    pub fn apply_stream_item(&mut self, item: &Value, cx: &mut Context<Self>) {
        match self.doc.apply(item) {
            Applied::Changed => {
                self.error = None;
                self.derive(cx);
            }
            Applied::Resync => {
                self.stream = None;
                self.stream_open = false;
                self.ensure_stream(cx);
            }
            Applied::Unchanged => {}
        }
    }

    fn derive(&mut self, cx: &mut Context<Self>) {
        self.doc.tool_call_visibility = tool_call_visibility(&self.state, cx);
        match self.host.clone() {
            Some(host) => self.doc.derive(Some((&host, host.read(cx)))),
            None => self.doc.derive(None),
        }
        self.sync_entries(cx);
    }

    fn rewrap(&mut self, cx: &mut Context<Self>) {
        match self.host.clone() {
            Some(host) => self.doc.rewrap(Some((&host, host.read(cx)))),
            None => self.doc.rewrap(None),
        }
        self.sync_entries(cx);
    }

    fn sync_entries(&mut self, cx: &mut Context<Self>) {
        let windowed = self.history.apply(self.doc.rows());
        let keys: Vec<_> = windowed
            .entries
            .iter()
            .map(|entry| (entry.key(), entry.revision()))
            .collect();
        let plan = splice_plan(&self.keys, &keys);
        if plan.count > 0 || !plan.old_range.is_empty() {
            self.list.splice(plan.old_range, plan.count);
        }
        for ix in plan.remeasure {
            self.list.remeasure_items(ix..ix + 1);
        }
        self.entries = windowed.entries;
        self.keys = keys;
        self.earlier = windowed.earlier;
        if let Some(saved) = self.restore.take() {
            match self.index_of(&saved.row) {
                Some(item_ix) => {
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: saved.offset_in_row,
                    });
                    self.follow = Follow::Released { at_end: false };
                    self.sync_pill(cx);
                }
                None => self.follow = Follow::Following,
            }
        }
        if self.follow.is_following() {
            self.list.scroll_to_end();
        }
        cx.notify();
    }

    fn index_of(&self, row: &SharedString) -> Option<usize> {
        self.keys.iter().position(|(key, _)| key == row)
    }

    /// The row at the top of the viewport while released; `None` while following.
    pub fn position(&self) -> Option<SavedPosition> {
        if self.follow.is_following() {
            return None;
        }
        let top = self.list.logical_scroll_top();
        match self.entries.get(top.item_ix)? {
            Entry::Row(row) => Some(SavedPosition {
                row: row.id.clone(),
                offset_in_row: top.offset_in_item,
            }),
            Entry::Gap { .. } => None,
        }
    }

    fn distance_from_end(&self) -> f32 {
        let max = self.list.max_offset_for_scrollbar().y;
        let top = -self.list.scroll_px_offset_for_scrollbar().y;
        f32::from(max - top).max(0.)
    }

    fn pinned_to_end(&self) -> bool {
        self.list.logical_scroll_top().item_ix >= self.list.item_count()
    }

    /// Handles a navigation after the list has moved: release, then re-evaluate the end band.
    pub fn navigate(&mut self, navigation: Navigation, cx: &mut Context<Self>) {
        let scrollable = self.list.max_offset_for_scrollbar().y > px(0.);
        let distance = self.distance_from_end();
        let up = matches!(
            navigation,
            Navigation::Wheel { up: true } | Navigation::Key { up: true }
        );
        if follow::navigation_releases_follow(navigation, up && scrollable, distance > END_BAND) {
            self.follow = self.follow.transition(FollowEvent::Navigated);
        }
        // GPUI pins a bottom list once input lands exactly on the end, so treat that as a return.
        if !up && self.pinned_to_end() {
            self.follow = self.follow.transition(FollowEvent::FollowEnd);
        }
        let event = if follow::at_end(distance) {
            FollowEvent::ReachedEnd
        } else {
            FollowEvent::LeftEnd
        };
        self.follow = self.follow.transition(event);
        if up && self.earlier > 0 && self.list.logical_scroll_top().item_ix < LOAD_EARLIER_ROWS {
            self.load_earlier(cx);
        }
        self.sync_pill(cx);
        cx.notify();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let dy = event.delta.pixel_delta(px(20.)).y;
        if dy != px(0.) {
            self.navigate(Navigation::Wheel { up: dy > px(0.) }, cx);
        }
    }

    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.follow = self.follow.transition(FollowEvent::FollowEnd);
        self.list.scroll_to_end();
        self.set_pill(false, cx);
        cx.notify();
    }

    /// Reveals older rows above the window; the rows on screen stay put.
    pub fn load_earlier(&mut self, cx: &mut Context<Self>) {
        if self.history.load_earlier(self.doc.rows()) > 0 {
            self.sync_entries(cx);
        }
    }

    pub fn fill_gap(&mut self, seam: &SharedString, cx: &mut Context<Self>) {
        if self.history.fill_gap(self.doc.rows(), seam) > 0 {
            self.sync_entries(cx);
        }
    }

    /// Scrolls `row` into view, loading the page around it (behind a gap) when it is far back.
    pub fn reveal(&mut self, row: &SharedString, cx: &mut Context<Self>) -> bool {
        if !self.history.show(self.doc.rows(), row) {
            return false;
        }
        self.sync_entries(cx);
        let Some(ix) = self.index_of(row) else {
            return false;
        };
        self.follow = self.follow.transition(FollowEvent::Navigated);
        self.follow = self.follow.transition(FollowEvent::LeftEnd);
        self.list.scroll_to_reveal_item(ix);
        cx.notify();
        true
    }

    fn sync_pill(&mut self, cx: &mut Context<Self>) {
        let wanted = self.follow.wants_pill();
        self.set_pill(wanted, cx);
    }

    fn set_pill(&mut self, wanted: bool, cx: &mut Context<Self>) {
        if !wanted {
            self.pill_task = None;
            self.pill = false;
            return;
        }
        if self.pill || self.pill_task.is_some() {
            return;
        }
        self.pill_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PILL_DELAY).await;
            this.update(cx, |this, cx| {
                this.pill_task = None;
                if !this.follow.wants_pill() {
                    return;
                }
                // A restored position whose rows now fit (folds reset on reopen) holds nothing.
                if this.list.max_offset_for_scrollbar().y == px(0.) {
                    this.scroll_to_end(cx);
                } else {
                    this.pill = true;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Facts for `t3-drive state` and tests.
    pub fn to_json(&self) -> Value {
        json!({
            "threadId": self.thread.as_ref().map(|id| id.0.clone()),
            "loaded": self.doc.loaded(),
            "rows": self.doc.rows().len(),
            "kinds": self.doc.rows().iter().map(|row| row.kind()).collect::<Vec<_>>(),
            "shown": self.entries.len(),
            "earlier": self.earlier,
            "following": self.follow.is_following(),
            "pill": self.pill,
            "error": self.error.as_ref().map(ToString::to_string),
        })
    }

    fn render_entry(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match self.entries.get(ix) {
            Some(Entry::Row(row)) => t3_chat_rows::render(row, window, cx),
            Some(Entry::Gap { seam, hidden }) => self.render_gap(seam.clone(), *hidden, cx),
            None => div().into_any_element(),
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(div().w_full().max_w(CONTENT_WIDTH).px_6().child(content))
            .into_any_element()
    }

    fn render_gap(&self, seam: SharedString, hidden: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let id = SharedString::from(format!("timeline.gap-{seam}"));
        let label = format!("{hidden} earlier messages not loaded. Load more");
        div()
            .py_2()
            .child(
                div()
                    .id(id.clone())
                    .accessibility_id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_1p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_dashed()
                    .border_color(p.border)
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .cursor_pointer()
                    .hover(|style| style.bg(p.muted))
                    .on_click(cx.listener(move |this, _, _, cx| this.fill_gap(&seam, cx)))
                    .child(format!("{hidden} earlier messages"))
                    .child(div().text_color(p.text).child("Load more"))
                    .test_support(),
            )
            .into_any_element()
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.thread.is_none() {
            return Some(div().into_any_element());
        }
        if !self.doc.loaded() {
            let p = *cx.palette();
            return Some(
                div()
                    .id("timeline.loading")
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .map(|this| match &self.error {
                        Some(error) => this.child(format!("Could not load this thread: {error}")),
                        None => this
                            .child(Spinner::new("timeline.loading-spinner").label("Loading thread"))
                            .child("Loading thread"),
                    })
                    .into_any_element(),
            );
        }
        if self.entries.is_empty() && self.earlier == 0 {
            return Some(
                EmptyState::new("timeline.empty", IconName::Inbox, "No messages yet")
                    .description("Send a message to start this thread.")
                    .into_any_element(),
            );
        }
        None
    }
}

fn tool_call_visibility(state: &Entity<AppState>, cx: &App) -> ToolCallVisibility {
    let setting = state
        .read(cx)
        .server_config
        .as_ref()
        .and_then(|config| config.get("settings")?.get("toolCallVisibility")?.as_str());
    setting.map_or_else(ToolCallVisibility::default, ToolCallVisibility::parse)
}

impl Render for TimelineView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("timeline.root")
            .accessibility_id("timeline.root")
            .role(Role::Log)
            .aria_label(match self.earlier {
                0 => "Conversation".to_string(),
                n => format!("Conversation, {n} earlier messages not loaded"),
            })
            .relative()
            .size_full()
            .min_h_0();
        if let Some(body) = self.render_body(cx) {
            return root.child(body).test_support();
        }
        // Content growth while released can carry the end away without any input.
        if !self.follow.is_following() && !follow::at_end(self.distance_from_end()) {
            self.follow = self.follow.transition(FollowEvent::LeftEnd);
            self.sync_pill(cx);
        }
        let p = *cx.palette();
        let near_top = self.list.logical_scroll_top().item_ix == 0;
        let laid_out = self.list.viewport_bounds().size.height > px(0.);
        if self.earlier > 0 && laid_out && self.list.max_offset_for_scrollbar().y == px(0.) {
            self.load_earlier(cx);
        }
        root.on_scroll(cx.listener(Self::on_scroll))
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, ix, window, cx| this.render_entry(ix, window, cx)),
                )
                .size_full()
                .pt_4()
                .pb_6(),
            )
            .when(self.earlier > 0 && near_top, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_2()
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("timeline.load-earlier")
                                .accessibility_id("timeline.load-earlier")
                                .role(Role::Button)
                                .aria_label("Load earlier messages")
                                .px_3()
                                .py_1()
                                .rounded_full()
                                .border_1()
                                .border_color(p.border)
                                .bg(p.surface_raised)
                                .shadow_sm()
                                .text_size(TEXT_SM)
                                .text_color(p.text)
                                .cursor_pointer()
                                .hover(|style| style.bg(p.muted))
                                .on_click(cx.listener(|this, _, _, cx| this.load_earlier(cx)))
                                .child(format!("Load {} earlier messages", self.earlier))
                                .test_support(),
                        ),
                )
            })
            .when(self.pill, |this| {
                this.child(
                    div()
                        .absolute()
                        .bottom_3()
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("timeline.scroll-to-end")
                                .accessibility_id("timeline.scroll-to-end")
                                .role(Role::Button)
                                .aria_label("Scroll to bottom")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .pl_2p5()
                                .pr_3()
                                .py_1()
                                .rounded_full()
                                .border_1()
                                .border_color(p.border)
                                .bg(p.surface_raised)
                                .shadow_md()
                                .text_size(TEXT_MD)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .cursor_pointer()
                                .hover(|style| style.bg(p.muted))
                                .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(cx)))
                                .child(Icon::new(IconName::ArrowDown).size(px(14.)))
                                .child("Scroll to bottom")
                                .test_support(),
                        ),
                )
            })
            .test_support()
    }
}
