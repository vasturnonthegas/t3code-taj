//! Chat timeline: virtualized rows, follow/scroll rules, streaming, older history (lane
//! C-timeline). Rows are drawn through `t3_chat_rows`' registry.

pub mod follow;
pub mod history;
pub mod memory;
pub mod thread;
mod view;

pub use follow::{Follow, FollowEvent, Navigation};
pub use history::Entry;
pub use view::{PILL_DELAY, TimelineView};

use gpui_kit::App;

pub fn init(cx: &mut App) {
    t3_chat_rows::init(cx);
}
