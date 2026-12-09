//! Pending approvals and questions for the open thread and across threads (lane U-approvals).
//!
//! [`store()`] keeps every thread that waits on its owner subscribed and derives its pending
//! requests; [`InboxView`] answers them above the composer; [`NeedsYouView`] lists them all.

pub mod answers;
pub mod commands;
pub mod requests;
pub mod store;
mod view;

use gpui_kit::App;

pub use requests::{PendingRequests, pending_requests};
pub use store::{InboxStore, NeedsYouEntry, ThreadPending, store};
pub use view::{InboxView, NeedsYouView};

pub fn init(_cx: &mut App) {}
