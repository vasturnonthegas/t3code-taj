//! The right-panel diff view. Loads a turn, thread or tool-call diff over RPC, parses it off the
//! main thread, and draws it as one virtualized `list` of flat rows ([`crate::rows`]) with a
//! sticky file header on top. Long lines are cut for display; nothing is syntax-highlighted
//! (R7 decision 7: line-level only).

use std::collections::{HashMap, HashSet};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, EventEmitter, FontWeight, Hsla, IntoElement, ListOffset, ListState,
    Pixels, Render, Role, SharedString, Subscription, Task, UniformListScrollHandle, Window, div,
    list, px, uniform_list,
};
use serde_json::{Value, json};
use t3_client::Client;
use t3_state::{AppState, Route};
use t3_ui::metrics::{TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{
    ActivePalette as _, Banner, EmptyState, IconButton, IconName, Palette, Spinner, Tone,
    ToolbarButton,
};

use crate::patch::{self, DiffDocument, FileDiff, FileStatus, LineKind};
use crate::rows::{self, Folds, Layout, Row, Rows};
use crate::tool_call::{FileChangeItem, RecordedContent, tool_call_diff};
use crate::{DiffRequest, register};

const CODE_FONT: &str = "Menlo";
const CODE_SIZE: Pixels = px(12.);
const CODE_LINE: Pixels = px(18.);
/// Menlo's advance is 0.602 em; a little over keeps the last column visible.
const CHAR_WIDTH: f32 = 12. * 0.61;
const GUTTER: Pixels = px(42.);
const SIGN: Pixels = px(16.);
/// Longer lines are cut for display (the web stops tokenizing at 1,000).
const MAX_SHOWN_CHARS: usize = 4_000;
const FILE_LIST_ROW: Pixels = px(24.);
const FILE_LIST_MAX_ROWS: usize = 7;

#[derive(Clone, Debug)]
pub enum DiffEvent {
    /// A diff was requested; the host should open the right panel.
    Reveal,
    /// The user closed the panel.
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Turn {
    pub run: String,
    pub count: i64,
    pub files: usize,
}

enum Load {
    Idle,
    Loading,
    Ready,
    Failed(SharedString),
}

enum Body {
    None,
    Files {
        source: DiffDocument,
        shown: DiffDocument,
        keys: Vec<String>,
        rows: Rows,
    },
    Raw {
        reason: SharedString,
        lines: Vec<SharedString>,
    },
    Recorded(Vec<RecordedContent>),
}

struct Loaded {
    turns: Option<Vec<Turn>>,
    doc: Option<DiffDocument>,
    truncated: bool,
    recorded: Vec<RecordedContent>,
}

pub struct DiffPanel {
    state: gpui_kit::Entity<AppState>,
    request: Option<DiffRequest>,
    visible: bool,
    stale: bool,
    load: Load,
    generation: u64,
    turns: Option<(t3_state::ThreadId, Vec<Turn>)>,
    shell_stamp: Option<String>,
    body: Body,
    truncated: bool,
    layout: Layout,
    wrap: bool,
    hide_whitespace: bool,
    files_open: bool,
    collapse_by_default: bool,
    folds: HashMap<String, Folds>,
    list: ListState,
    raw_scroll: UniformListScrollHandle,
    file_scroll: UniformListScrollHandle,
    _task: Option<Task<()>>,
    _state: Subscription,
}

impl EventEmitter<DiffEvent> for DiffPanel {}

impl DiffPanel {
    pub fn new(
        state: gpui_kit::Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        register(window, &cx.entity(), cx);
        let observe = cx.observe(&state, |this, _, cx| this.sync_state(cx));
        let mut this = Self {
            state,
            request: None,
            visible: false,
            stale: false,
            load: Load::Idle,
            generation: 0,
            turns: None,
            shell_stamp: None,
            body: Body::None,
            truncated: false,
            layout: Layout::Unified,
            wrap: false,
            hide_whitespace: true,
            files_open: true,
            collapse_by_default: false,
            folds: HashMap::new(),
            list: ListState::new(0, gpui_kit::ListAlignment::Top, px(600.)),
            raw_scroll: UniformListScrollHandle::new(),
            file_scroll: UniformListScrollHandle::new(),
            _task: None,
            _state: observe,
        };
        this.sync_state(cx);
        this
    }

    pub fn request(&self) -> Option<&DiffRequest> {
        self.request.as_ref()
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Shows `request` and asks the host to open the panel.
    pub fn show(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        if self.request.as_ref() != Some(&request) {
            self.request = Some(request);
            self.stale = true;
        }
        cx.emit(DiffEvent::Reveal);
        if self.visible && self.stale {
            self.reload(cx);
        }
        cx.notify();
    }

    /// The host reports whether the panel is on screen; nothing loads while it is hidden.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible && (self.stale || matches!(self.load, Load::Idle)) {
            self.reload(cx);
        }
    }

    /// Folds every file of a newly seen diff (the web's `diffFilesCollapsed` setting).
    pub fn set_collapse_by_default(&mut self, collapse: bool, cx: &mut Context<Self>) {
        self.collapse_by_default = collapse;
        self.rebuild_rows(cx);
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if self.layout != layout {
            self.layout = layout;
            self.rebuild_rows(cx);
        }
    }

    pub fn set_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        if self.wrap != wrap {
            self.wrap = wrap;
            self.rebuild_rows(cx);
        }
    }

    pub fn set_hide_whitespace(&mut self, hide: bool, cx: &mut Context<Self>) {
        if self.hide_whitespace == hide {
            return;
        }
        self.hide_whitespace = hide;
        if let Body::Files { source, shown, .. } = &mut self.body {
            *shown = if hide {
                source.without_whitespace_changes()
            } else {
                source.clone()
            };
        }
        self.rebuild_rows(cx);
        // Checkpoint diffs come from Git, which hides whitespace better than a re-diff can.
        if matches!(
            self.request,
            Some(DiffRequest::Turn { .. } | DiffRequest::Thread { .. })
        ) {
            self.reload(cx);
        }
    }

    /// Shows a parsed document directly (tests, callers that already hold a patch).
    pub fn set_document(&mut self, doc: Option<DiffDocument>, cx: &mut Context<Self>) {
        self.load = Load::Ready;
        self.stale = false;
        self.truncated = false;
        self.set_body(doc, Vec::new(), cx);
    }

    /// Snapshot for `t3-drive state` (`/app/layout/diff/...`).
    pub fn to_json(&self) -> Value {
        let request = match &self.request {
            None => Value::Null,
            Some(DiffRequest::Turn { thread, run }) => {
                json!({"kind": "turn", "threadId": thread.0, "runId": run})
            }
            Some(DiffRequest::Thread { thread }) => json!({"kind": "thread", "threadId": thread.0}),
            Some(DiffRequest::ToolCall { thread, item }) => {
                json!({"kind": "toolCall", "threadId": thread.0, "itemId": item})
            }
        };
        let load = match &self.load {
            Load::Idle => json!("idle"),
            Load::Loading => json!("loading"),
            Load::Ready => json!("ready"),
            Load::Failed(error) => json!({"error": error.to_string()}),
        };
        let mut out = json!({
            "request": request,
            "visible": self.visible,
            "load": load,
            "layout": self.layout.label(),
            "wrap": self.wrap,
            "hideWhitespace": self.hide_whitespace,
            "truncated": self.truncated,
            "turnCount": self.turns.as_ref().map_or(0, |(_, turns)| turns.len()),
        });
        match &self.body {
            Body::Files { shown, rows, .. } => {
                let files = shown.files();
                let collapsed = self.collapsed();
                out["fileCount"] = json!(files.len());
                out["rowCount"] = json!(rows.rows.len());
                out["collapsedCount"] = json!(collapsed.len());
                out["additions"] = json!(files.iter().map(|f| f.additions).sum::<u32>());
                out["deletions"] = json!(files.iter().map(|f| f.deletions).sum::<u32>());
                out["files"] = files.iter().map(|f| json!(f.path)).collect();
            }
            Body::Raw { reason, .. } => out["raw"] = json!(reason.to_string()),
            Body::Recorded(content) => out["recorded"] = json!(content.len()),
            Body::None => {}
        }
        out
    }

    fn sync_state(&mut self, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let route_thread = match &app.route {
            Route::Thread(id) => Some(id.clone()),
            _ => None,
        };
        let stamp = self.request.as_ref().and_then(|request| {
            let row = &app.threads.iter().find(|t| &t.id == request.thread())?.row;
            Some(format!(
                "{}|{}",
                row["latestRunId"], row["latestRunCompletedAt"]
            ))
        });
        let mut changed = false;
        if let Some(thread) = route_thread
            && self.request.as_ref().map(DiffRequest::thread) != Some(&thread)
        {
            self.request = Some(DiffRequest::Thread { thread });
            self.body = Body::None;
            self.list.reset(0);
            self.shell_stamp = None;
            changed = true;
        } else if stamp != self.shell_stamp && self.shell_stamp.is_some() {
            changed = !matches!(self.request, Some(DiffRequest::ToolCall { .. }));
            self.turns = None;
        }
        if self.shell_stamp != stamp {
            self.shell_stamp = stamp;
        }
        if changed {
            self.stale = true;
            if self.visible {
                self.reload(cx);
            }
            cx.notify();
        }
    }

    fn workspace_root(&self, cx: &App) -> Option<String> {
        let request = self.request.as_ref()?;
        let app = self.state.read(cx);
        let thread = app.threads.iter().find(|t| &t.id == request.thread())?;
        if let Some(path) = thread.row["worktreePath"].as_str() {
            return Some(path.to_owned());
        }
        let project = thread.project_id.as_ref()?;
        let project = app.projects.iter().find(|p| &p.id == project)?;
        project.row["workspaceRoot"].as_str().map(str::to_owned)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.stale = false;
        self.generation += 1;
        let generation = self.generation;
        let Some(request) = self.request.clone() else {
            self.load = Load::Idle;
            cx.notify();
            return;
        };
        let Some(client) = self.state.read(cx).client().cloned() else {
            self.load = Load::Failed("Not connected to a server.".into());
            cx.notify();
            return;
        };
        let cached = self
            .turns
            .as_ref()
            .filter(|(thread, _)| thread == request.thread())
            .map(|(_, turns)| turns.clone());
        let root = self.workspace_root(cx);
        let ignore_whitespace = self.hide_whitespace;
        self.load = Load::Loading;
        cx.notify();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = fetch(&client, &request, cached, root, ignore_whitespace, cx).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        if let Some(turns) = loaded.turns {
                            this.turns = Some((request.thread().clone(), turns));
                        }
                        this.truncated = loaded.truncated;
                        this.load = Load::Ready;
                        this.set_body(loaded.doc, loaded.recorded, cx);
                    }
                    Err(error) => {
                        this.load = Load::Failed(error.into());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    fn set_body(
        &mut self,
        doc: Option<DiffDocument>,
        recorded: Vec<RecordedContent>,
        cx: &mut Context<Self>,
    ) {
        self.body = match doc {
            Some(DiffDocument::Raw { text, reason }) => Body::Raw {
                reason: reason.into(),
                lines: text.lines().map(|line| display(line).into()).collect(),
            },
            Some(source @ DiffDocument::Files(_)) => {
                let shown = if self.hide_whitespace {
                    source.without_whitespace_changes()
                } else {
                    source.clone()
                };
                let keys = rows::file_keys(shown.files());
                Body::Files {
                    source,
                    shown,
                    keys,
                    rows: Rows {
                        rows: Vec::new(),
                        file_starts: Vec::new(),
                        widest: 0,
                    },
                }
            }
            None if !recorded.is_empty() => Body::Recorded(recorded),
            None => Body::None,
        };
        self.list.reset(0);
        self.rebuild_rows(cx);
    }

    fn defaults(&self, keys: &[String]) -> HashSet<String> {
        let tool = matches!(self.request, Some(DiffRequest::ToolCall { .. }));
        if self.collapse_by_default && !tool {
            keys.iter().cloned().collect()
        } else {
            HashSet::new()
        }
    }

    fn scope(&self) -> String {
        self.request
            .as_ref()
            .map_or_else(|| "document".to_owned(), DiffRequest::scope)
    }

    fn collapsed(&self) -> HashSet<String> {
        let Body::Files { keys, .. } = &self.body else {
            return HashSet::new();
        };
        let defaults = self.defaults(keys);
        self.folds
            .get(&self.scope())
            .map_or_else(|| defaults.clone(), |folds| folds.current(&defaults))
    }

    /// Rebuilds rows, keeping the file at the top of the viewport in place.
    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let collapsed = self.collapsed();
        let layout = self.layout;
        let top = self.list.logical_scroll_top();
        if let Body::Files {
            shown, keys, rows, ..
        } = &mut self.body
        {
            let top_file = rows.rows.get(top.item_ix).map(|row| row.file());
            *rows = rows::build(shown.files(), keys, layout, &collapsed);
            self.list.reset(rows.rows.len());
            if let Some(start) = top_file.and_then(|file| rows.file_starts.get(file)) {
                self.list.scroll_to(ListOffset {
                    item_ix: *start,
                    offset_in_item: px(0.),
                });
            }
        }
        cx.notify();
    }

    fn update_folds(&mut self, update: impl FnOnce(&[String], HashSet<String>) -> HashSet<String>) {
        let Body::Files { keys, .. } = &self.body else {
            return;
        };
        let keys = keys.clone();
        let defaults = self.defaults(&keys);
        self.folds
            .entry(self.scope())
            .or_default()
            .update(&keys, &defaults, |current| update(&keys, current));
    }

    pub fn toggle_file(&mut self, file: usize, cx: &mut Context<Self>) {
        self.update_folds(|keys, mut current| {
            if let Some(key) = keys.get(file)
                && !current.remove(key)
            {
                current.insert(key.clone());
            }
            current
        });
        let collapsed = self.collapsed();
        let layout = self.layout;
        if let Body::Files {
            shown, keys, rows, ..
        } = &mut self.body
        {
            let old_start = rows.file_starts.get(file).copied().unwrap_or(0);
            let old_end = rows
                .file_starts
                .get(file + 1)
                .copied()
                .unwrap_or(rows.rows.len());
            *rows = rows::build(shown.files(), keys, layout, &collapsed);
            let new_end = rows
                .file_starts
                .get(file + 1)
                .copied()
                .unwrap_or(rows.rows.len());
            self.list.splice(old_start..old_end, new_end - old_start);
            // Folding a file whose body was on screen keeps its header in view.
            if self.list.logical_scroll_top().item_ix > old_start {
                self.list.scroll_to(ListOffset {
                    item_ix: old_start,
                    offset_in_item: px(0.),
                });
            }
        }
        cx.notify();
    }

    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.update_folds(|keys, current| rows::toggle_all(keys, &current));
        self.rebuild_rows(cx);
    }

    /// Scrolls to a file, unfolding it first.
    pub fn reveal_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let folded = match &self.body {
            Body::Files { keys, .. } => keys
                .get(file)
                .is_some_and(|key| self.collapsed().contains(key)),
            _ => false,
        };
        if folded {
            self.toggle_file(file, cx);
        }
        if let Body::Files { rows, .. } = &self.body
            && let Some(start) = rows.file_starts.get(file)
        {
            self.list.scroll_to(ListOffset {
                item_ix: *start,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn select(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        if self.request.as_ref() != Some(&request) {
            self.request = Some(request);
            self.reload(cx);
        }
    }
}

async fn fetch(
    client: &Client,
    request: &DiffRequest,
    cached: Option<Vec<Turn>>,
    root: Option<String>,
    ignore_whitespace: bool,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<Loaded, String> {
    let thread = request.thread().0.clone();
    if let DiffRequest::ToolCall { item, .. } = request {
        let value = client
            .call(
                "orchestration.getTurnItem",
                json!({"threadId": thread, "itemId": item}),
            )
            .await
            .map_err(|error| error.to_string())?;
        let item: FileChangeItem = serde_json::from_value(value["item"].clone())
            .map_err(|_| "This tool call has no file changes.".to_owned())?;
        let tool = cx
            .background_spawn(async move {
                let tool = tool_call_diff(&item, root.as_deref());
                let doc = tool.patch.as_deref().and_then(DiffDocument::parse);
                (tool, doc)
            })
            .await;
        let (tool, doc) = tool;
        return Ok(Loaded {
            turns: None,
            doc,
            truncated: tool.truncated,
            recorded: tool.content,
        });
    }
    let fresh = cached.is_none();
    let turns = match cached {
        Some(turns) => turns,
        None => {
            let value = client
                .call(
                    "orchestration.getThreadProjection",
                    json!({"threadId": thread, "fields": ["checkpoints"], "omitCheckpointFiles": false}),
                )
                .await
                .map_err(|error| error.to_string())?;
            turns_from_checkpoints(&value["checkpoints"])
        }
    };
    let (tag, payload) = match request {
        DiffRequest::Turn { run, .. } => {
            let Some(turn) = turns.iter().find(|turn| &turn.run == run) else {
                return Err("This turn has no checkpoint to compare.".into());
            };
            (
                "orchestration.getTurnDiff",
                json!({"threadId": thread, "fromTurnCount": (turn.count - 1).max(0), "toTurnCount": turn.count, "ignoreWhitespace": ignore_whitespace}),
            )
        }
        _ => {
            let Some(last) = turns.last() else {
                return Ok(Loaded {
                    turns: fresh.then_some(turns),
                    doc: None,
                    truncated: false,
                    recorded: Vec::new(),
                });
            };
            (
                "orchestration.getFullThreadDiff",
                json!({"threadId": thread, "toTurnCount": last.count, "ignoreWhitespace": ignore_whitespace}),
            )
        }
    };
    let value = client
        .call(tag, payload)
        .await
        .map_err(|error| error.to_string())?;
    let (doc, truncated) = cx
        .background_spawn(async move { document_from_answer(&value) })
        .await;
    Ok(Loaded {
        turns: fresh.then_some(turns),
        doc,
        truncated,
        recorded: Vec::new(),
    })
}

/// `ThreadTurnDiff` → one document; tracked repositories become path-prefixed sections.
pub(crate) fn document_from_answer(value: &Value) -> (Option<DiffDocument>, bool) {
    let mut truncated = false;
    let mut cut = |diff: &str| {
        let (diff, cut) = patch::strip_truncation(diff);
        truncated |= cut;
        diff.to_owned()
    };
    let own = cut(value["diff"].as_str().unwrap_or_default());
    let repositories: Vec<(String, String)> = value["repositories"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|repo| {
            (
                repo["relativePath"].as_str().unwrap_or_default().to_owned(),
                cut(repo["diff"].as_str().unwrap_or_default()),
            )
        })
        .collect();
    let doc = if repositories.is_empty() {
        DiffDocument::parse(&own)
    } else {
        let sections = std::iter::once(("", own.as_str()))
            .chain(repositories.iter().map(|(p, d)| (p.as_str(), d.as_str())));
        DiffDocument::parse_sections(sections)
    };
    (doc, truncated)
}

/// Turns with a checkpoint, oldest first (`deriveThreadCheckpointSummaries`).
pub(crate) fn turns_from_checkpoints(checkpoints: &Value) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    for checkpoint in checkpoints.as_array().into_iter().flatten() {
        let (Some(run), Some(count)) = (
            checkpoint["runId"].as_str(),
            checkpoint["appRunOrdinal"].as_i64(),
        ) else {
            continue;
        };
        if checkpoint["status"] == "stale" || turns.iter().any(|turn| turn.run == run) {
            continue;
        }
        turns.push(Turn {
            run: run.to_owned(),
            count,
            files: checkpoint["files"].as_array().map_or(0, Vec::len),
        });
    }
    turns.sort_by_key(|turn| turn.count);
    turns
}

/// Tabs as four spaces; very long lines cut with a note.
fn display(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_SHOWN_CHARS + 32));
    for (count, ch) in text.chars().enumerate() {
        if count == MAX_SHOWN_CHARS {
            let rest = text.chars().count() - count;
            out.push_str(&format!(" \u{2026} ({rest} more characters)"));
            break;
        }
        if ch == '\t' {
            out.push_str("    ");
        } else {
            out.push(ch);
        }
    }
    out
}

fn status_letter(status: FileStatus) -> (&'static str, &'static str) {
    match status {
        FileStatus::Added => ("A", "Added"),
        FileStatus::Deleted => ("D", "Deleted"),
        FileStatus::Renamed { .. } => ("R", "Renamed"),
        FileStatus::Copied => ("C", "Copied"),
        FileStatus::Modified => ("M", "Modified"),
    }
}

fn status_color(status: FileStatus, p: &Palette) -> Hsla {
    match status {
        FileStatus::Added => p.success_foreground,
        FileStatus::Deleted => p.error_foreground,
        FileStatus::Renamed { .. } | FileStatus::Copied => p.info_foreground,
        FileStatus::Modified => p.text_muted,
    }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(at) => (&path[..=at], &path[at + 1..]),
        None => ("", path),
    }
}

fn notice_text(file: &FileDiff) -> String {
    if file.binary {
        return "Binary file not shown.".into();
    }
    if let (Some(old), Some(new)) = (&file.old_mode, &file.new_mode)
        && old != new
    {
        return format!("File mode changed from {old} to {new}.");
    }
    match file.status {
        FileStatus::Renamed { .. } => "Renamed without content changes.".into(),
        FileStatus::Copied => "Copied without content changes.".into(),
        FileStatus::Added => "Empty file added.".into(),
        FileStatus::Deleted => "Empty file deleted.".into(),
        FileStatus::Modified => "No content changes.".into(),
    }
}

fn counts(additions: u32, deletions: u32, p: &Palette) -> gpui_kit::Div {
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap_1p5()
        .text_size(TEXT_XS)
        .child(
            div()
                .text_color(p.success_foreground)
                .child(format!("+{additions}")),
        )
        .child(
            div()
                .text_color(p.error_foreground)
                .child(format!("\u{2212}{deletions}")),
        )
}

impl DiffPanel {
    fn file_header(
        &self,
        id: SharedString,
        file_ix: usize,
        file: &FileDiff,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *cx.palette();
        let (letter, kind) = status_letter(file.status);
        let (dir, name) = split_path(&file.path);
        let label = format!(
            "{kind} {}. {} additions, {} deletions. {}",
            file.path,
            file.additions,
            file.deletions,
            if collapsed { "Expand" } else { "Collapse" }
        );
        div()
            .id(id.clone())
            .accessibility_id(id)
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(!collapsed)
            .h(px(32.))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .font_family(".SystemUIFont")
            .text_size(TEXT_SM)
            .cursor_pointer()
            .hover(|style| style.bg(p.muted))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(file_ix, cx)))
            .child(
                t3_ui::Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(px(14.))
                .text_color(p.text_muted),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .text_size(TEXT_XS)
                    .text_color(status_color(file.status, &p))
                    .child(letter),
            )
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when_some(file.old_path.as_ref(), |this, old| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.text_muted)
                                .child(format!("{old} \u{2192} ")),
                        )
                    })
                    .child(
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .text_color(p.text_muted)
                            .child(dir.to_owned()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(name.to_owned()),
                    ),
            )
            .child(counts(file.additions, file.deletions, &p).ml_1())
            .test_support()
            .into_any_element()
    }

    fn gutter(number: Option<u32>, tint: Option<Hsla>, p: &Palette) -> gpui_kit::Div {
        div()
            .flex_shrink_0()
            .w(GUTTER)
            .pr_1p5()
            .flex()
            .justify_end()
            .text_color(p.text_muted.opacity(0.75))
            .when_some(tint, |this, tint| this.bg(tint))
            .child(number.map(|n| n.to_string()).unwrap_or_default())
    }

    fn tints(kind: LineKind, p: &Palette) -> (Option<Hsla>, Option<Hsla>, &'static str, Hsla) {
        let strength = if p.is_dark { 0.16 } else { 0.11 };
        match kind {
            LineKind::Added => (
                Some(p.success.opacity(strength)),
                Some(p.success.opacity(strength + 0.08)),
                "+",
                p.success_foreground,
            ),
            LineKind::Removed => (
                Some(p.error.opacity(strength)),
                Some(p.error.opacity(strength + 0.08)),
                "\u{2212}",
                p.error_foreground,
            ),
            LineKind::Context => (None, None, "", p.text_muted),
        }
    }

    fn code_text(&self, text: &str, p: &Palette) -> gpui_kit::Div {
        let text = display(text);
        div()
            .text_color(p.text)
            .map(|this| {
                if self.wrap {
                    this.flex_1().min_w_0()
                } else {
                    this.flex_shrink_0().whitespace_nowrap()
                }
            })
            .child(text)
    }

    fn render_row(
        &mut self,
        ix: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *cx.palette();
        let Body::Files {
            shown, rows, keys, ..
        } = &self.body
        else {
            return div().into_any_element();
        };
        let Some(row) = rows.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        let files = shown.files();
        match row {
            Row::File { file } => {
                let collapsed = self.collapsed().contains(&keys[file]);
                let id = SharedString::from(format!("diff.file.{file}"));
                let diff = files[file].clone();
                self.file_header(id, file, &diff, collapsed, cx)
            }
            Row::Hunk { file, hunk } => {
                let h = &files[file].hunks[hunk];
                let old = if h.old_count == 1 {
                    h.old_start.to_string()
                } else {
                    format!("{},{}", h.old_start, h.old_count)
                };
                let new = if h.new_count == 1 {
                    h.new_start.to_string()
                } else {
                    format!("{},{}", h.new_start, h.new_count)
                };
                div()
                    .w_full()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .px_2()
                    .bg(p.info.opacity(if p.is_dark { 0.10 } else { 0.06 }))
                    .text_color(p.info_foreground.opacity(0.85))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(format!("@@ -{old} +{new} @@ {}", h.context))
                    .into_any_element()
            }
            Row::Line { file, hunk, line } => {
                let line = &files[file].hunks[hunk].lines[line];
                let (bg, gutter_bg, sign, sign_color) = Self::tints(line.kind, &p);
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .min_h(CODE_LINE)
                    .when_some(bg, |this, bg| this.bg(bg))
                    .child(Self::gutter(line.old_line, gutter_bg, &p))
                    .child(Self::gutter(line.new_line, gutter_bg, &p))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(SIGN)
                            .flex()
                            .justify_center()
                            .text_color(sign_color)
                            .child(sign),
                    )
                    .child(self.code_text(&line.text, &p).pr_3())
                    .into_any_element()
            }
            Row::Pair {
                file,
                hunk,
                left,
                right,
            } => {
                let lines = &files[file].hunks[hunk].lines;
                let side = |ix: Option<usize>, old: bool| -> AnyElement {
                    let Some(line) = ix.map(|ix| &lines[ix]) else {
                        return div()
                            .w_1_2()
                            .min_w_0()
                            .bg(p.muted.opacity(0.5))
                            .into_any_element();
                    };
                    let (bg, gutter_bg, sign, sign_color) = Self::tints(line.kind, &p);
                    let number = if old { line.old_line } else { line.new_line };
                    div()
                        .w_1_2()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .overflow_hidden()
                        .when_some(bg, |this, bg| this.bg(bg))
                        .child(Self::gutter(number, gutter_bg, &p))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(SIGN)
                                .flex()
                                .justify_center()
                                .text_color(sign_color)
                                .child(sign),
                        )
                        .child(self.code_text(&line.text, &p).pr_2())
                        .into_any_element()
                };
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .min_h(CODE_LINE)
                    .child(side(left, true))
                    .child(div().w(px(1.)).flex_shrink_0().bg(p.border))
                    .child(side(right, false))
                    .into_any_element()
            }
            Row::Notice { file } => div()
                .w_full()
                .px_3()
                .py_2()
                .font_family(".SystemUIFont")
                .text_size(TEXT_SM)
                .text_color(p.text_muted)
                .child(notice_text(&files[file]))
                .into_any_element(),
        }
    }

    fn render_sources(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let request = self.request.clone()?;
        let thread = request.thread().clone();
        let turns = self
            .turns
            .as_ref()
            .filter(|(t, _)| *t == thread)
            .map(|(_, turns)| turns.clone())
            .unwrap_or_default();
        let mut chips: Vec<AnyElement> = Vec::new();
        let all = DiffRequest::Thread {
            thread: thread.clone(),
        };
        chips.push(
            ToolbarButton::new("diff.source.thread", "All turns")
                .selected(request == all)
                .on_click(cx.listener(move |this, _, _, cx| this.select(all.clone(), cx)))
                .into_any_element(),
        );
        for turn in turns.iter().rev() {
            let target = DiffRequest::Turn {
                thread: thread.clone(),
                run: turn.run.clone(),
            };
            let label = if turn.files > 0 {
                format!("Turn {} \u{00b7} {}", turn.count, turn.files)
            } else {
                format!("Turn {}", turn.count)
            };
            chips.push(
                ToolbarButton::new(format!("diff.source.turn-{}", turn.count), label)
                    .selected(request == target)
                    .on_click(cx.listener(move |this, _, _, cx| this.select(target.clone(), cx)))
                    .into_any_element(),
            );
        }
        if let DiffRequest::ToolCall { .. } = request {
            chips.push(
                ToolbarButton::new("diff.source.tool", "Tool call")
                    .selected(true)
                    .into_any_element(),
            );
        }
        Some(
            div()
                .id("diff.sources")
                .flex_shrink_0()
                .flex()
                .flex_row()
                .gap_1()
                .px_2()
                .py_1p5()
                .overflow_x_scroll()
                .border_b_1()
                .border_color(cx.palette().border)
                .children(chips)
                .into_any_element(),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let (files, additions, deletions) = match &self.body {
            Body::Files { shown, .. } => {
                let files = shown.files();
                (
                    files.len(),
                    files.iter().map(|f| f.additions).sum::<u32>(),
                    files.iter().map(|f| f.deletions).sum::<u32>(),
                )
            }
            _ => (0, 0, 0),
        };
        let layout = self.layout;
        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(p.border)
            .child(
                ToolbarButton::new("diff.layout.unified", "Unified")
                    .selected(layout == Layout::Unified)
                    .on_click(cx.listener(|this, _, _, cx| this.set_layout(Layout::Unified, cx))),
            )
            .child(
                ToolbarButton::new("diff.layout.split", "Split")
                    .selected(layout == Layout::Split)
                    .on_click(cx.listener(|this, _, _, cx| this.set_layout(Layout::Split, cx))),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_0p5().bg(p.border))
            .child(
                ToolbarButton::new("diff.wrap", "Wrap")
                    .selected(self.wrap)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let wrap = !this.wrap;
                        this.set_wrap(wrap, cx);
                    })),
            )
            .child(
                ToolbarButton::new("diff.whitespace", "Hide whitespace")
                    .selected(self.hide_whitespace)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let hide = !this.hide_whitespace;
                        this.set_hide_whitespace(hide, cx);
                    })),
            )
            .child(div().flex_1())
            .when(files > 0, |this| {
                this.child(
                    div()
                        .id("diff.summary")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .text_size(TEXT_XS)
                        .text_color(p.text_muted)
                        .child(format!("{files} file{}", if files == 1 { "" } else { "s" }))
                        .child(counts(additions, deletions, &p)),
                )
            })
            .into_any_element()
    }

    fn render_file_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Body::Files { shown, .. } = &self.body else {
            return None;
        };
        let count = shown.files().len();
        if !self.files_open || count < 2 {
            return None;
        }
        let height = FILE_LIST_ROW * count.min(FILE_LIST_MAX_ROWS) as f32 + px(8.);
        Some(
            div()
                .id("diff.files")
                .accessibility_id("diff.files")
                .role(Role::List)
                .aria_label("Changed files")
                .flex_shrink_0()
                .h(height)
                .py_1()
                .border_b_1()
                .border_color(cx.palette().border)
                .child(
                    uniform_list(
                        "diff.files.list",
                        count,
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|ix| this.file_list_row(ix, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.file_scroll)
                    .size_full(),
                )
                .test_support()
                .into_any_element(),
        )
    }

    fn file_list_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let Body::Files { shown, .. } = &self.body else {
            return div().into_any_element();
        };
        let file = &shown.files()[ix];
        let (letter, kind) = status_letter(file.status);
        let (dir, name) = split_path(&file.path);
        let id = SharedString::from(format!("diff.files.{ix}"));
        div()
            .id(id.clone())
            .accessibility_id(id)
            .role(Role::ListItem)
            .aria_label(format!("{kind} {}", file.path))
            .h(FILE_LIST_ROW)
            .mx_1()
            .px_2()
            .rounded(px(5.))
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .text_size(TEXT_SM)
            .cursor_pointer()
            .hover(|style| style.bg(p.muted))
            .on_click(cx.listener(move |this, _, _, cx| this.reveal_file(ix, cx)))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_size(TEXT_XS)
                    .text_color(status_color(file.status, &p))
                    .child(letter),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(p.text)
                    .child(name.to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p.text_muted)
                    .child(dir.trim_end_matches('/').to_owned()),
            )
            .child(counts(file.additions, file.deletions, &p))
            .test_support()
            .into_any_element()
    }

    fn render_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.palette();
        let loading = matches!(self.load, Load::Loading);
        if let Load::Failed(error) = &self.load {
            return div()
                .p_3()
                .child(
                    Banner::new("diff.error", Tone::Error, "Could not load the diff")
                        .description(error.clone())
                        .action(
                            ToolbarButton::new("diff.retry", "Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                        ),
                )
                .into_any_element();
        }
        match &self.body {
            Body::None if loading || self.stale => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new("diff.loading").label("Loading diff\u{2026}"))
                .into_any_element(),
            Body::None => {
                let (title, description) = match &self.request {
                    None => (
                        "No thread selected",
                        "Open a thread to review the changes its turns made.",
                    ),
                    Some(DiffRequest::ToolCall { .. }) => (
                        "No diff recorded",
                        "This tool call recorded no file changes.",
                    ),
                    Some(_) => (
                        "No changes yet",
                        "File changes appear here once a turn edits the project.",
                    ),
                };
                EmptyState::new("diff.empty", IconName::File, title)
                    .description(description)
                    .into_any_element()
            }
            Body::Recorded(content) => div()
                .id("diff.recorded")
                .size_full()
                .overflow_y_scroll()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .children(content.iter().map(|entry| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(TEXT_SM)
                                .text_color(p.text_muted)
                                .child(entry.label),
                        )
                        .child(
                            div()
                                .p_2()
                                .rounded(px(6.))
                                .bg(p.code_background)
                                .font_family(CODE_FONT)
                                .text_size(CODE_SIZE)
                                .child(display(&entry.text)),
                        )
                }))
                .into_any_element(),
            Body::Raw { reason, lines } => {
                let count = lines.len();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().p_2().child(Banner::new(
                        "diff.raw",
                        Tone::Warning,
                        reason.clone(),
                    )))
                    .child(
                        uniform_list(
                            "diff.raw.lines",
                            count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                                let Body::Raw { lines, .. } = &this.body else {
                                    return Vec::new();
                                };
                                range
                                    .map(|ix| {
                                        div()
                                            .px_3()
                                            .whitespace_nowrap()
                                            .child(lines[ix].clone())
                                            .into_any_element()
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.raw_scroll)
                        .flex_1()
                        .min_h_0()
                        .font_family(CODE_FONT)
                        .text_size(CODE_SIZE)
                        .line_height(CODE_LINE),
                    )
                    .into_any_element()
            }
            Body::Files { shown, rows, .. } => {
                let width = (!self.wrap && self.layout == Layout::Unified).then(|| {
                    let widest = match rows.rows.get(rows.widest) {
                        Some(Row::Line { file, hunk, line }) => shown.files()[*file].hunks[*hunk]
                            .lines[*line]
                            .text
                            .chars()
                            .count()
                            .min(MAX_SHOWN_CHARS + 24),
                        _ => 0,
                    };
                    GUTTER * 2. + SIGN + px(widest as f32 * CHAR_WIDTH + 24.)
                });
                // `list` lays out its items without its own text style, so each row carries it.
                let list = list(
                    self.list.clone(),
                    cx.processor(|this, ix, window, cx| {
                        div()
                            .w_full()
                            .font_family(CODE_FONT)
                            .text_size(CODE_SIZE)
                            .line_height(CODE_LINE)
                            .child(this.render_row(ix, window, cx))
                            .into_any_element()
                    }),
                )
                .h_full();
                let scroller = match width {
                    Some(width) => div()
                        .id("diff.hscroll")
                        .size_full()
                        .overflow_x_scroll()
                        // GPUI otherwise turns vertical wheel deltas into horizontal scroll here.
                        .restrict_scroll_to_axis()
                        .child(div().h_full().min_w_full().w(width).child(list.w_full())),
                    None => div().id("diff.hscroll").size_full().child(list.w_full()),
                };
                let sticky = self.sticky_header(shown, rows, window, cx);
                div()
                    .id("diff.body")
                    .accessibility_id("diff.body")
                    .role(Role::Region)
                    .aria_label("Diff")
                    .relative()
                    .size_full()
                    .when(self.truncated, |this| {
                        this.child(div().p_2().child(Banner::new(
                            "diff.truncated",
                            Tone::Warning,
                            "This diff was cut at the server's size limit.",
                        )))
                    })
                    .child(scroller)
                    .children(sticky)
                    .test_support()
                    .into_any_element()
            }
        }
    }

    fn sticky_header(
        &self,
        shown: &DiffDocument,
        rows: &Rows,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let top = self.list.logical_scroll_top();
        let row = rows.rows.get(top.item_ix)?;
        if matches!(row, Row::File { .. }) && top.offset_in_item == px(0.) {
            return None;
        }
        let file = row.file();
        let diff = shown.files().get(file)?.clone();
        let collapsed = match &self.body {
            Body::Files { keys, .. } => self.collapsed().contains(&keys[file]),
            _ => false,
        };
        let header = self.file_header("diff.sticky".into(), file, &diff, collapsed, cx);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .shadow_sm()
                .child(header)
                .into_any_element(),
        )
    }
}

impl Render for DiffPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let loading = matches!(self.load, Load::Loading);
        let title = match &self.request {
            Some(DiffRequest::ToolCall { .. }) => "Tool call diff",
            Some(DiffRequest::Turn { .. }) => "Turn diff",
            Some(DiffRequest::Thread { .. }) => "Thread diff",
            None => "Diff",
        };
        let has_files = matches!(self.body, Body::Files { .. });
        div()
            .id("diff.root")
            .accessibility_id("diff.root")
            .role(Role::Region)
            .aria_label(title)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .child(
                div()
                    .h(px(40.))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl_3()
                    .pr_1p5()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .id("diff.title")
                            .accessibility_id("diff.title")
                            .role(Role::Heading)
                            .aria_label(title)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(TEXT_MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(loading && has_files, |this| {
                        this.child(Spinner::new("diff.refreshing").size(px(14.)))
                    })
                    .when(has_files, |this| {
                        let all_folded = match &self.body {
                            Body::Files { keys, .. } => {
                                rows::all_collapsed(keys, &self.collapsed())
                            }
                            _ => false,
                        };
                        this.child(
                            IconButton::new(
                                "diff.collapse-all",
                                IconName::ChevronsUpDown,
                                if all_folded {
                                    "Expand all files"
                                } else {
                                    "Collapse all files"
                                },
                            )
                            .selected(all_folded)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx))),
                        )
                        .child(
                            IconButton::new(
                                "diff.files-toggle",
                                IconName::File,
                                "Show changed files",
                            )
                            .selected(self.files_open)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.files_open = !this.files_open;
                                cx.notify();
                            })),
                        )
                    })
                    .when(self.request.is_some(), |this| {
                        this.child(
                            IconButton::new("diff.refresh", IconName::RefreshCw, "Reload diff")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.turns = None;
                                    this.reload(cx);
                                })),
                        )
                    })
                    .child(
                        IconButton::new("diff.close", IconName::Close, "Close diff")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DiffEvent::Close))),
                    ),
            )
            .children(self.render_sources(cx))
            .when(has_files, |this| this.child(self.render_toolbar(cx)))
            .children(self.render_file_list(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(window, cx)))
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_skip_stale_and_conversation_only_checkpoints() {
        let checkpoints = json!([
            {"runId": "r2", "appRunOrdinal": 2, "status": "ready", "files": [{}, {}]},
            {"runId": "r1", "appRunOrdinal": 1, "status": "ready", "files": []},
            {"runId": "r2", "appRunOrdinal": 2, "status": "ready", "files": []},
            {"runId": "r3", "appRunOrdinal": 3, "status": "stale", "files": []},
            {"runId": null, "appRunOrdinal": 0, "status": "ready", "files": []},
        ]);
        let turns = turns_from_checkpoints(&checkpoints);
        let runs: Vec<_> = turns
            .iter()
            .map(|t| (t.run.as_str(), t.count, t.files))
            .collect();
        assert_eq!(runs, [("r1", 1, 0), ("r2", 2, 2)]);
    }

    #[test]
    fn answers_merge_repositories_and_note_truncation() {
        let patch = |path: &str| {
            format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+b\n"
            )
        };
        let answer = json!({
            "diff": patch("README.md"),
            "repositories": [{"relativePath": "api", "diff": format!("{}\n\n[truncated]", patch("README.md"))}],
        });
        let (doc, truncated) = document_from_answer(&answer);
        let paths: Vec<_> = doc
            .unwrap()
            .files()
            .iter()
            .map(|f| f.path.clone())
            .collect();
        assert_eq!(paths, ["README.md", "api/README.md"]);
        assert!(truncated);
        let (doc, truncated) = document_from_answer(&json!({"diff": ""}));
        assert!(doc.is_none() && !truncated);
    }
}
