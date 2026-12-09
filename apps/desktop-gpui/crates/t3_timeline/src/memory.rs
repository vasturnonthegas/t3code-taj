//! Per-thread scroll position, remembered across thread switches (web: LRU of 100,
//! `timelineScrollAnchoring.ts`). A position is the row at the top of the viewport and how far
//! into it the viewport starts, so it survives rows added above or below.

use std::collections::VecDeque;

use gpui_kit::{Pixels, SharedString};

pub const CAPACITY: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct SavedPosition {
    pub row: SharedString,
    pub offset_in_row: Pixels,
}

#[derive(Default)]
pub struct PositionMemory {
    entries: VecDeque<(String, SavedPosition)>,
}

impl PositionMemory {
    /// Remembers a released position; `None` (following) forgets the thread, so it reopens at
    /// the end.
    pub fn save(&mut self, thread: &str, position: Option<SavedPosition>) {
        self.entries.retain(|(key, _)| key != thread);
        if let Some(position) = position {
            self.entries.push_back((thread.to_owned(), position));
            if self.entries.len() > CAPACITY {
                self.entries.pop_front();
            }
        }
    }

    pub fn get(&self, thread: &str) -> Option<&SavedPosition> {
        self.entries
            .iter()
            .find(|(key, _)| key == thread)
            .map(|(_, position)| position)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::px;

    fn at(row: &str) -> Option<SavedPosition> {
        Some(SavedPosition {
            row: row.to_owned().into(),
            offset_in_row: px(3.),
        })
    }

    #[test]
    fn keeps_the_most_recent_hundred_and_forgets_on_follow() {
        let mut memory = PositionMemory::default();
        for i in 0..=CAPACITY {
            memory.save(&format!("t{i}"), at("r"));
        }
        assert_eq!(memory.len(), CAPACITY);
        assert!(memory.get("t0").is_none());
        memory.save("t1", at("again"));
        memory.save("t200", at("r"));
        assert_eq!(memory.get("t1").unwrap().row.as_ref(), "again");
        assert!(memory.get("t2").is_none());
        memory.save("t1", None);
        assert!(memory.get("t1").is_none());
    }
}
