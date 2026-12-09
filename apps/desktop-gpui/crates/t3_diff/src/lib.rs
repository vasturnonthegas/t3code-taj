//! Diff review in the right panel: a unified-diff parser with a raw fallback ([`patch`]),
//! tool-call diffs rebuilt from `file_change` items ([`tool_call`]), and [`DiffPanel`], a
//! virtualized unified/split view of a turn, the whole thread, or one tool call.
//!
//! Other crates open a diff with [`open`]; the app binds [`ToggleDiff`] (`cmd-d`, the web's
//! `diff.toggle`) and hosts the panel.

mod myers;
pub mod patch;
pub mod rows;
pub mod tool_call;
mod view;
mod whitespace;

use std::collections::HashMap;

use gpui_kit::{App, Entity, Global, KeyBinding, WeakEntity, Window, WindowId, actions};
use t3_state::ThreadId;

pub use patch::{DiffDocument, DiffLine, FileDiff, FileStatus, Hunk, LineKind};
pub use rows::Layout;
pub use tool_call::{FileChangeItem, ToolDiff, tool_call_diff};
pub use view::{DiffEvent, DiffPanel};

actions!(tern_diff, [ToggleDiff]);

/// The web's `diff.toggle` default (`mod+d`, `packages/shared/src/keybindings.ts`).
pub const TOGGLE_KEYS: &str = "cmd-d";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(TOGGLE_KEYS, ToggleDiff, None)]);
}

/// What a diff panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRequest {
    /// One turn's changes, by its run id (the checkpoint's `runId`).
    Turn { thread: ThreadId, run: String },
    /// Every change the thread made so far.
    Thread { thread: ThreadId },
    /// One `file_change` turn item.
    ToolCall { thread: ThreadId, item: String },
}

impl DiffRequest {
    pub fn thread(&self) -> &ThreadId {
        match self {
            Self::Turn { thread, .. } | Self::Thread { thread } | Self::ToolCall { thread, .. } => {
                thread
            }
        }
    }

    /// Fold state is kept per scope for the session.
    fn scope(&self) -> String {
        match self {
            Self::Turn { thread, run } => format!("{}:turn:{run}", thread.0),
            Self::Thread { thread } => format!("{}:thread", thread.0),
            Self::ToolCall { thread, item } => format!("{}:tool:{item}", thread.0),
        }
    }
}

/// The diff panel of each window, so any view can open a diff without holding the entity.
#[derive(Default)]
struct Panels(HashMap<WindowId, WeakEntity<DiffPanel>>);

impl Global for Panels {}

pub(crate) fn register(window: &Window, panel: &Entity<DiffPanel>, cx: &mut App) {
    cx.default_global::<Panels>()
        .0
        .insert(window.window_handle().window_id(), panel.downgrade());
}

/// This window's diff panel, if the app hosts one.
pub fn panel(window: &Window, cx: &App) -> Option<Entity<DiffPanel>> {
    cx.try_global::<Panels>()?
        .0
        .get(&window.window_handle().window_id())?
        .upgrade()
}

/// Shows `request` in this window's diff panel and asks the host to reveal it
/// ([`DiffEvent::Reveal`]). Returns `false` when the window has no diff panel.
pub fn open(request: DiffRequest, window: &mut Window, cx: &mut App) -> bool {
    let Some(panel) = panel(window, cx) else {
        return false;
    };
    panel.update(cx, |panel, cx| panel.show(request, cx));
    true
}
