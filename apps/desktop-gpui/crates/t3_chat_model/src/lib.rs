//! Pure chat model: projection apply, text deltas, timeline entries and rows. No UI (lane C-model).
//! Gated by golden fixtures exported from the web row pipeline (R7 §6, C1).

/// A lazily compiled static regex. Patterns are literals checked by the unit tests.
macro_rules! re {
    ($pattern:literal) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| regex::Regex::new($pattern).expect("static regex"))
    }};
}

mod item;
mod projection;
mod text;
mod tools;
mod entries;
mod folds;
mod presentation;
mod rows;

pub use item::{ItemType, TurnItemExt};
pub use projection::{
    ApplyOutcome, HistoryMeta, Item, MAX_TEXT_DELTA_RESYNCS, Projection, ThreadProjection,
    VisibleItem, apply_stream_item,
};
pub use text::{Utf16Text, utf16_len};
