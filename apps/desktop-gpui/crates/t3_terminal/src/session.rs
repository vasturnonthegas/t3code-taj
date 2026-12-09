//! One server PTY (`threadId` + `terminalId`) mirrored into a local [`Vt`].
//!
//! The `terminal.attach` stream opens the shell if needed and replays its history as a snapshot,
//! then streams output. It restarts with the same payload after a reconnect, so a fresh snapshot
//! resets the grid. Output is parsed in time-boxed batches so a flood never stalls a frame.
//! The transport acks on receipt, so a flood the engine cannot keep up with is cut off client side:
//! past [`MAX_BACKLOG`] the backlog is dropped and the stream re-attached for a fresh snapshot.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Task};
use serde_json::{Value, json};
use t3_client::{Client, Error};

use crate::vt::{Screen, Scrollbar, Theme, Vt};

/// Parse budget per batch; the rest waits for [`BATCH_GAP`] so frames keep drawing.
const BATCH_BUDGET: Duration = Duration::from_millis(8);
const BATCH_GAP: Duration = Duration::from_millis(4);
const BATCH_CHUNK: usize = 16 * 1024;
/// `TERMINAL_WRITE_MAX_LENGTH` in UTF-16 units; chars are at most two, so this always fits.
const WRITE_CHUNK_CHARS: usize = 32 * 1024;
/// Unparsed output past this is stale; the server's capped history replaces it.
const MAX_BACKLOG: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Running,
    Exited(Option<i64>),
    Closed,
    Error(String),
}

pub struct TerminalSession {
    pub thread_id: String,
    pub terminal_id: String,
    pub label: String,
    pub status: Status,
    client: Client,
    payload: Value,
    vt: Option<Vt>,
    screen: Rc<Screen>,
    screen_dirty: bool,
    pending: Vec<u8>,
    draining: Option<Task<()>>,
    grid: (u16, u16),
    cell: (u32, u32),
    stream: Task<()>,
    /// Bumped per attach; items from a replaced stream are ignored.
    generation: u64,
}

impl TerminalSession {
    pub fn attach(
        client: Client,
        thread_id: String,
        terminal_id: String,
        cwd: Option<(String, Option<String>)>,
        grid: (u16, u16),
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut payload = json!({
            "threadId": thread_id,
            "terminalId": terminal_id,
            "cols": grid.0,
            "rows": grid.1,
        });
        if let Some((cwd, worktree)) = cwd {
            payload["cwd"] = cwd.into();
            payload["worktreePath"] = worktree.map_or(Value::Null, Value::from);
        }
        let stream = Self::stream(&client, payload.clone(), 0, cx);
        let (vt, status) = match Vt::new(grid.0, grid.1, theme) {
            Ok(vt) => (Some(vt), Status::Starting),
            Err(error) => (None, Status::Error(format!("{error:#}"))),
        };
        Self {
            label: String::new(),
            thread_id,
            terminal_id,
            status,
            client,
            payload,
            vt,
            screen: Rc::default(),
            screen_dirty: true,
            pending: Vec::new(),
            draining: None,
            grid,
            cell: (8, 16),
            stream,
            generation: 0,
        }
    }

    fn stream(
        client: &Client,
        payload: Value,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let subscription = client.subscribe("terminal.attach", payload);
        cx.spawn(async move |this, cx| {
            while let Some(item) = subscription.next_item().await {
                let closed = matches!(item, Err(Error::Closed));
                if this
                    .update(cx, |session, cx| {
                        if session.generation == generation {
                            session.on_item(item, cx);
                        }
                    })
                    .is_err()
                    || closed
                {
                    break;
                }
            }
        })
    }

    fn on_item(&mut self, item: Result<Value, Error>, cx: &mut Context<Self>) {
        let event = match item {
            Ok(event) => event,
            Err(Error::Closed) => return,
            Err(error) => {
                self.status = Status::Error(error.to_string());
                cx.notify();
                return;
            }
        };
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or_default();
        match text("type") {
            "snapshot" | "restarted" => self.apply_snapshot(&event["snapshot"], cx),
            "output" => {
                self.pending.extend_from_slice(text("data").as_bytes());
                if self.pending.len() > MAX_BACKLOG {
                    self.resync(cx);
                } else {
                    self.drain(cx);
                }
            }
            "cleared" => {
                self.pending.clear();
                self.reset(text("pendingControlSequence").as_bytes());
            }
            "exited" => {
                self.status = Status::Exited(event.get("exitCode").and_then(Value::as_i64));
            }
            "closed" => self.status = Status::Closed,
            "error" => self.status = Status::Error(text("message").to_string()),
            "activity" => {
                // The server names the foreground process, or an idle default (web rule).
                let busy = event["hasRunningSubprocess"].as_bool() == Some(true);
                self.label = event
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|label| busy && !label.is_empty())
                    .unwrap_or_default()
                    .to_string();
                self.apply_server_grid(&event);
            }
            _ => return,
        }
        cx.notify();
    }

    fn apply_snapshot(&mut self, snapshot: &Value, cx: &mut Context<Self>) {
        let text = |key: &str| {
            snapshot
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        self.status = match text("status") {
            "running" => Status::Running,
            "exited" => Status::Exited(snapshot.get("exitCode").and_then(Value::as_i64)),
            "error" => Status::Error(snapshot["error"].as_str().unwrap_or("error").to_string()),
            _ => Status::Starting,
        };
        self.pending.clear();
        self.apply_server_grid(snapshot);
        self.reset(text("history").as_bytes());
        // The attach payload's size (or another viewer's) may differ from the view's by now.
        let size = |key: &str| snapshot.get(key).and_then(Value::as_u64);
        let (cols, rows) = (u64::from(self.grid.0), u64::from(self.grid.1));
        if size("cols") != Some(cols) || size("rows") != Some(rows) {
            self.send_resize(cx);
        }
    }

    fn resync(&mut self, cx: &mut Context<Self>) {
        self.pending.clear();
        self.draining = None;
        let mut payload = self.payload.clone();
        payload["cols"] = self.grid.0.into();
        payload["rows"] = self.grid.1.into();
        self.generation += 1;
        self.stream = Self::stream(&self.client, payload, self.generation, cx);
    }

    /// The server sizes a shared PTY to its smallest viewer; draw that grid.
    fn apply_server_grid(&mut self, value: &Value) {
        let size = |key: &str| value.get(key).and_then(Value::as_u64).map(|n| n as u16);
        if let (Some(cols), Some(rows)) = (size("cols"), size("rows"))
            && let Some(vt) = self.vt.as_mut()
            && vt.resize(cols, rows, self.cell.0, self.cell.1).is_ok()
        {
            self.screen_dirty = true;
        }
    }

    fn reset(&mut self, history: &[u8]) {
        if let Some(vt) = self.vt.as_mut()
            && let Err(error) = vt.reset_and_write(history)
        {
            tracing::warn!("terminal replay failed: {error:#}");
        }
        self.screen_dirty = true;
    }

    fn drain(&mut self, cx: &mut Context<Self>) {
        if self.draining.is_some() {
            return;
        }
        let started = Instant::now();
        while !self.pending.is_empty() && started.elapsed() < BATCH_BUDGET {
            let take = self.pending.len().min(BATCH_CHUNK);
            let chunk: Vec<u8> = self.pending.drain(..take).collect();
            if let Some(vt) = self.vt.as_mut()
                && let Err(error) = vt.write(&chunk)
            {
                self.status = Status::Error(format!("{error:#}"));
                self.pending.clear();
            }
        }
        self.screen_dirty = true;
        self.send_replies(cx);
        cx.notify();
        if !self.pending.is_empty() {
            self.draining = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BATCH_GAP).await;
                let _ = this.update(cx, |session, cx| {
                    session.draining = None;
                    session.drain(cx);
                });
            }));
        }
    }

    fn send_replies(&mut self, cx: &mut Context<Self>) {
        let Some(vt) = self.vt.as_mut() else {
            return;
        };
        let replies = vt.take_replies();
        if !replies.is_empty() {
            let data = String::from_utf8_lossy(&replies).into_owned();
            self.call("terminal.write", json!({"data": data, "reply": true}), cx);
        }
    }

    /// The visible grid, re-read from the engine only after it changed.
    pub fn screen(&mut self) -> Rc<Screen> {
        if self.screen_dirty
            && let Some(vt) = self.vt.as_mut()
        {
            match vt.screen() {
                Ok(screen) => self.screen = Rc::new(screen),
                Err(error) => tracing::warn!("terminal screen read failed: {error:#}"),
            }
            self.screen_dirty = false;
        }
        self.screen.clone()
    }

    pub fn set_theme(&mut self, theme: &Theme, cx: &mut Context<Self>) {
        if let Some(vt) = self.vt.as_mut()
            && vt.set_theme(theme).is_ok()
        {
            self.screen_dirty = true;
            cx.notify();
        }
    }

    pub fn scrollbar(&mut self) -> Option<Scrollbar> {
        self.vt.as_mut()?.scrollbar().ok()
    }

    pub fn is_alternate_screen(&mut self) -> bool {
        self.vt.as_mut().is_some_and(Vt::is_alternate_screen)
    }

    /// Sends typed input (already encoded) to the PTY, snapping the view back to the prompt.
    pub fn input(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if data.is_empty() {
            return;
        }
        if let Some(vt) = self.vt.as_mut()
            && vt.scrollbar().is_ok_and(|bar| !bar.at_bottom())
        {
            let _ = vt.scroll_to_bottom();
            self.screen_dirty = true;
            cx.notify();
        }
        let text = String::from_utf8_lossy(data).into_owned();
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(WRITE_CHUNK_CHARS) {
            let data: String = chunk.iter().collect();
            self.call("terminal.write", json!({ "data": data }), cx);
        }
    }

    pub fn key(&mut self, key: &crate::keys::KeyInput, cx: &mut Context<Self>) -> bool {
        let Some(vt) = self.vt.as_mut() else {
            return false;
        };
        match vt.encode_key(key) {
            Ok(bytes) if !bytes.is_empty() => {
                let _ = vt.clear_selection();
                self.input(&bytes, cx);
                true
            }
            _ => false,
        }
    }

    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(vt) = self.vt.as_mut() else {
            return;
        };
        if let Ok(bytes) = vt.encode_paste(text) {
            self.input(&bytes, cx);
        }
    }

    pub fn scroll(&mut self, rows: i32, cx: &mut Context<Self>) {
        if let Some(vt) = self.vt.as_mut()
            && vt.scroll(rows).is_ok()
        {
            self.screen_dirty = true;
            cx.notify();
        }
    }

    pub fn select(&mut self, anchor: (u16, u32), head: (u16, u32), cx: &mut Context<Self>) {
        let (start, end) = if (anchor.1, anchor.0) <= (head.1, head.0) {
            (anchor, head)
        } else {
            (head, anchor)
        };
        if let Some(vt) = self.vt.as_mut()
            && vt.set_selection(start, end).is_ok()
        {
            self.screen_dirty = true;
            cx.notify();
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(vt) = self.vt.as_mut()
            && vt.select_all().is_ok()
        {
            self.screen_dirty = true;
            cx.notify();
        }
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(vt) = self.vt.as_mut()
            && vt.clear_selection().is_ok()
        {
            self.screen_dirty = true;
            cx.notify();
        }
    }

    pub fn selection_text(&mut self) -> String {
        self.vt
            .as_mut()
            .and_then(|vt| vt.selection_text().ok())
            .unwrap_or_default()
    }

    pub fn grid(&self) -> (u16, u16) {
        self.grid
    }

    /// Fits the PTY to the view; the server answers with the shared grid it settled on.
    pub fn resize(&mut self, grid: (u16, u16), cell: (u32, u32), cx: &mut Context<Self>) {
        if grid == self.grid && cell == self.cell {
            return;
        }
        self.cell = cell;
        if let Some(vt) = self.vt.as_mut()
            && vt.resize(grid.0, grid.1, cell.0, cell.1).is_ok()
        {
            self.screen_dirty = true;
        }
        if grid != self.grid {
            self.grid = grid;
            self.send_resize(cx);
        }
        cx.notify();
    }

    fn send_resize(&mut self, cx: &mut Context<Self>) {
        let (cols, rows) = self.grid;
        self.call("terminal.resize", json!({"cols": cols, "rows": rows}), cx);
    }

    /// Ends the shell on the server and forgets its history.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.call("terminal.close", json!({"deleteHistory": true}), cx);
    }

    fn call(&self, tag: &'static str, mut payload: Value, cx: &mut Context<Self>) {
        payload["threadId"] = self.thread_id.clone().into();
        payload["terminalId"] = self.terminal_id.clone().into();
        let call = self.client.call(tag, payload);
        cx.spawn(async move |this, cx| {
            if let Err(error) = call.await {
                tracing::warn!("{tag} failed: {error}");
                let _ = this.update(cx, |session, cx| {
                    if tag != "terminal.write" {
                        session.status = Status::Error(error.to_string());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn to_json(&mut self) -> Value {
        let alternate = self.is_alternate_screen();
        let scrollbar = self.scrollbar();
        let screen = self.screen();
        json!({
            "terminalId": self.terminal_id,
            "label": self.label,
            "status": format!("{:?}", self.status),
            "cols": screen.cols,
            "rows": screen.rows,
            "alternateScreen": alternate,
            "atBottom": scrollbar.is_none_or(|bar| bar.at_bottom()),
            "lines": screen.lines.iter().map(|row| row.text()).collect::<Vec<_>>(),
        })
    }
}
