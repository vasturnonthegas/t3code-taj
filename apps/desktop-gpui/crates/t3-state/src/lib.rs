//! Headless shell and thread-detail state for the native desktop client.
//!
//! Reducers (`shell`, `thread`) are plain synchronous state machines over the typed
//! t3-contracts stream items. Sync drivers (`sync`) keep them fed across reconnects through
//! `t3_client::Supervisor::watch_session`. Readers borrow state under a short lock and wait on a
//! version counter; nothing is copied out per change. See `README.md` for the TS rules ported.

mod history;
mod keyed;
pub mod shell;
mod store;
pub mod sync;
pub mod thread;
mod turn_item;

pub use history::fetch_history_page;
pub use keyed::{HasId, Keyed};
pub use shell::{ShellOutcome, ShellState};
pub use store::Store;
pub use thread::{
    HistoryMeta, HistoryPage, Projection, RowBody, ThreadOutcome, ThreadState, Visibility,
    VisibleRow,
};
pub use turn_item::{TurnItem, TurnItemExt};

/// How far a view trusts what it shows. Mirrors `EnvironmentThreadStatus`
/// (`packages/client-runtime/src/state/threadState.ts`) and the shell's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    /// Nothing received yet.
    Empty,
    /// Data from an earlier session; no live subscription confirms it (TS `"cached"`).
    Stale,
    /// A subscription is catching up and has not sent its completion marker yet.
    Synchronizing,
    /// Caught up and following live events.
    Live,
    /// The thread was deleted on the server.
    Deleted,
}
