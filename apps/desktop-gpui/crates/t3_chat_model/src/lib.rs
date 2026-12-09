//! Pure chat model: projection apply, text deltas, timeline entries and rows. No UI (lane C-model).
//! Gated by golden fixtures exported from the web row pipeline (R7 §6, C1).

mod item;
mod projection;
mod text;

pub use item::{ItemType, TurnItemExt};
pub use projection::{
    ApplyOutcome, HistoryMeta, Item, MAX_TEXT_DELTA_RESYNCS, Projection, ThreadProjection,
    VisibleItem, apply_stream_item,
};
pub use text::{Utf16Text, utf16_len};
