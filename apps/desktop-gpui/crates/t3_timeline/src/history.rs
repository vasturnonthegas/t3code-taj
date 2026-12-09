//! Which rows of a thread the timeline shows: a bounded window at the end, older pages loaded on
//! scroll-up, and gap rows where a far jump skipped rows (R7 §2 "Older history").
//!
//! Rows the window hides are tracked by id, so streamed rows (new ids) are always shown and a
//! reconnect snapshot keeps the window.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::SharedString;
use t3_chat_rows::Row;

/// Rows shown on cold open (the server's bounded snapshot window is 75 items).
pub const INITIAL_ROWS: usize = 75;
/// Rows revealed per "load earlier" or gap fill.
pub const PAGE_ROWS: usize = 50;

/// One list item.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Row(Arc<Row>),
    /// `hidden` rows are skipped just above the row `seam`.
    Gap {
        seam: SharedString,
        hidden: usize,
    },
}

impl Entry {
    pub fn key(&self) -> SharedString {
        match self {
            Self::Row(row) => row.id.clone(),
            Self::Gap { seam, .. } => format!("gap:{seam}").into(),
        }
    }

    pub fn revision(&self) -> u64 {
        match self {
            Self::Row(row) => row.revision,
            Self::Gap { hidden, .. } => *hidden as u64,
        }
    }
}

#[derive(Default)]
pub struct HistoryWindow {
    hidden: HashSet<SharedString>,
    started: bool,
}

pub struct Windowed {
    pub entries: Vec<Entry>,
    /// Hidden rows before the first shown row.
    pub earlier: usize,
}

impl HistoryWindow {
    /// Applies the window to the thread's rows. The first call hides all but the last
    /// [`INITIAL_ROWS`].
    pub fn apply(&mut self, rows: &[Arc<Row>]) -> Windowed {
        if !self.started && !rows.is_empty() {
            self.started = true;
            let cut = rows.len().saturating_sub(INITIAL_ROWS);
            self.hidden = rows[..cut].iter().map(|row| row.id.clone()).collect();
        }
        let mut entries = Vec::with_capacity(rows.len());
        let mut earlier = 0;
        let mut run = 0;
        for row in rows {
            if self.hidden.contains(&row.id) {
                run += 1;
                continue;
            }
            if run > 0 {
                if entries.is_empty() {
                    earlier = run;
                } else {
                    entries.push(Entry::Gap {
                        seam: row.id.clone(),
                        hidden: run,
                    });
                }
                run = 0;
            }
            entries.push(Entry::Row(row.clone()));
        }
        if entries.is_empty() {
            earlier = run;
        }
        Windowed { entries, earlier }
    }

    /// Reveals the page right above the first shown row. Returns how many rows it revealed.
    pub fn load_earlier(&mut self, rows: &[Arc<Row>]) -> usize {
        let first_shown = rows
            .iter()
            .position(|row| !self.hidden.contains(&row.id))
            .unwrap_or(rows.len());
        self.reveal(rows, first_shown.saturating_sub(PAGE_ROWS)..first_shown)
    }

    /// Reveals the page of a gap that borders `seam`, so the rows the user reads stay in place.
    pub fn fill_gap(&mut self, rows: &[Arc<Row>], seam: &SharedString) -> usize {
        let Some(seam_ix) = rows.iter().position(|row| &row.id == seam) else {
            return 0;
        };
        self.reveal(rows, seam_ix.saturating_sub(PAGE_ROWS)..seam_ix)
    }

    /// Makes `id` shown. A far target gets a page around it, leaving a gap row between it and the
    /// rows already shown. Returns false for an unknown id.
    pub fn show(&mut self, rows: &[Arc<Row>], id: &SharedString) -> bool {
        let Some(target) = rows.iter().position(|row| &row.id == id) else {
            return false;
        };
        if self.hidden.contains(id) {
            let start = target.saturating_sub(PAGE_ROWS / 2);
            self.reveal(rows, start..(start + PAGE_ROWS).min(rows.len()));
        }
        true
    }

    fn reveal(&mut self, rows: &[Arc<Row>], range: Range<usize>) -> usize {
        rows[range]
            .iter()
            .filter(|row| self.hidden.remove(&row.id))
            .count()
    }
}

/// How to bring a `ListState` from the old entries to the new ones: one splice of the changed
/// middle plus a remeasure of rows whose revision moved in place.
#[derive(Debug, PartialEq, Eq)]
pub struct SplicePlan {
    pub old_range: Range<usize>,
    pub count: usize,
    pub remeasure: Vec<usize>,
}

pub fn splice_plan(old: &[(SharedString, u64)], new: &[(SharedString, u64)]) -> SplicePlan {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(old, new)| old.0 == new.0)
        .count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(old, new)| old.0 == new.0)
        .count();
    let changed = |ix: usize, new_ix: usize| old[ix].1 != new[new_ix].1;
    let shift = new.len() as isize - old.len() as isize;
    let remeasure = (0..prefix)
        .filter(|&ix| changed(ix, ix))
        .chain(
            (old.len() - suffix..old.len())
                .filter(|&ix| changed(ix, (ix as isize + shift) as usize))
                .map(|ix| (ix as isize + shift) as usize),
        )
        .collect();
    SplicePlan {
        old_range: prefix..old.len() - suffix,
        count: new.len() - prefix - suffix,
        remeasure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_chat_model::{Row as ModelRow, RowKind};

    fn rows(n: usize) -> Vec<Arc<Row>> {
        (0..n)
            .map(|i| {
                let model = ModelRow {
                    id: format!("r{i}"),
                    created_at: None,
                    continues_work_log: false,
                    history_end_ordinal: None,
                    kind: RowKind::SentMessage { text: "hi".into() },
                };
                Arc::new(Row::new(Arc::new(model), 0, None))
            })
            .collect()
    }

    fn ids(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.key().to_string())
            .collect()
    }

    #[test]
    fn cold_open_shows_a_bounded_tail_and_pages_backwards() {
        let all = rows(200);
        let mut window = HistoryWindow::default();
        let first = window.apply(&all);
        assert_eq!(first.entries.len(), INITIAL_ROWS);
        assert_eq!(first.earlier, 200 - INITIAL_ROWS);
        assert_eq!(window.load_earlier(&all), PAGE_ROWS);
        let second = window.apply(&all);
        assert_eq!(second.earlier, 200 - INITIAL_ROWS - PAGE_ROWS);
        assert_eq!(window.load_earlier(&all), PAGE_ROWS);
        assert_eq!(window.load_earlier(&all), 25);
        assert_eq!(window.load_earlier(&all), 0);
        assert_eq!(window.apply(&all).entries.len(), 200);
    }

    #[test]
    fn streamed_rows_are_shown_and_far_jumps_leave_a_fillable_gap() {
        let mut all = rows(300);
        let mut window = HistoryWindow::default();
        window.apply(&all);
        all.extend(rows(301).into_iter().skip(300));
        assert_eq!(window.apply(&all).entries.len(), INITIAL_ROWS + 1);

        assert!(window.show(&all, &"r10".into()));
        let jumped = window.apply(&all);
        assert_eq!(jumped.earlier, 0);
        assert_eq!(ids(&jumped.entries)[0], "r0");
        let gap = jumped
            .entries
            .iter()
            .find_map(|entry| match entry {
                Entry::Gap { seam, hidden } => Some((seam.clone(), *hidden)),
                Entry::Row(_) => None,
            })
            .expect("gap row");
        assert_eq!(gap, ("r225".into(), 175));
        assert_eq!(window.fill_gap(&all, &gap.0), PAGE_ROWS);
        let filled = window.apply(&all);
        let gap_ix = ids(&filled.entries)
            .iter()
            .position(|id| id.starts_with("gap:"))
            .unwrap();
        assert_eq!(ids(&filled.entries)[gap_ix + 1], "r175");
        assert!(!window.show(&all, &"missing".into()));
    }

    fn keyed(list: &[(&str, u64)]) -> Vec<(SharedString, u64)> {
        list.iter()
            .map(|(k, r)| (SharedString::from(*k), *r))
            .collect()
    }

    #[test]
    fn splice_plan_appends_prepends_and_remeasures_only_changed_rows() {
        let old = keyed(&[("a", 0), ("b", 0), ("c", 0)]);
        let append = keyed(&[("a", 0), ("b", 0), ("c", 1), ("d", 0)]);
        assert_eq!(
            splice_plan(&old, &append),
            SplicePlan {
                old_range: 3..3,
                count: 1,
                remeasure: vec![2]
            }
        );
        let prepend = keyed(&[("x", 0), ("y", 0), ("a", 0), ("b", 1), ("c", 0)]);
        assert_eq!(
            splice_plan(&old, &prepend),
            SplicePlan {
                old_range: 0..0,
                count: 2,
                remeasure: vec![3]
            }
        );
        let replace = keyed(&[("a", 0), ("z", 0), ("c", 0)]);
        assert_eq!(
            splice_plan(&old, &replace),
            SplicePlan {
                old_range: 1..2,
                count: 1,
                remeasure: vec![]
            }
        );
        assert_eq!(
            splice_plan(&old, &old),
            SplicePlan {
                old_range: 3..3,
                count: 0,
                remeasure: vec![]
            }
        );
    }
}
