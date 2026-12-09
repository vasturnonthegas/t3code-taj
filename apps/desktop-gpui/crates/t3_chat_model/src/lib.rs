//! Pure chat model: projection apply, text deltas, timeline entries and rows. No UI (lane C-model).
//!
//! Rows match the web client's row pipeline exactly; `tests/golden.rs` replays the fixtures in
//! `tests/fixtures/` and compares against snapshots the web pipeline wrote. Regenerate them (and
//! `src/t3_mcp_tools.json`) from the repo root with:
//!
//! ```text
//! node apps/web/scripts/export-chat-golden.ts
//! ```
//!
//! Not derived here: `html-render`, `mcp-app` and worktree-setup rows, usage-limit notice hiding,
//! and display copy a row component computes (tool group summaries, icons, live labels).

/// A lazily compiled static regex. Patterns are literals checked by the unit tests.
macro_rules! re {
    ($pattern:literal) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| regex::Regex::new($pattern).expect("static regex"))
    }};
}

mod entries;
mod folds;
mod item;
mod presentation;
mod projection;
mod requests;
mod rows;
mod text;
mod tools;

pub use entries::{
    ChatMessage, EntryKind, EntryOpts, Projected, ProposedPlan, Role, TimelineAttempt,
    TimelineEntry, Tone, ToolStatus, WorkEntry, derive_entries, derive_entries_from,
};
pub use item::{ItemType, TurnItemExt};
pub use presentation::{ToolCallVisibility, ViewedImage};
pub use projection::{
    ApplyOutcome, HistoryMeta, Item, MAX_TEXT_DELTA_RESYNCS, Projection, ThreadProjection,
    VisibleItem, apply_stream_item,
};
pub use requests::{PendingApproval, PendingRequests, PendingUserInput, pending_requests};
pub use rows::{
    CheckpointSummary, Entry, LatestRun, Row, RowContext, RowKind, RowsCache, derive_rows,
};
pub use text::{Utf16Text, utf16_len};
