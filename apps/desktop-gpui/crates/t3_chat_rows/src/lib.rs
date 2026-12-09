//! Row renderers for timeline rows (messages, tool calls, commands, file edits, approvals, plans,
//! subagents) and Markdown rendering (lane C-items).
//!
//! The timeline draws every row through [`registry::render`]; this crate registers renderers by
//! row kind. The basic renderers in `basic` are placeholders until lane C-items lands.

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_chat_model as _;

mod basic;
pub mod registry;

pub use registry::{NOTIFICATION, Row, RowBody, WorkStatus, register, render};

use gpui_kit::App;

pub fn init(cx: &mut App) {
    registry::init(cx);
}
