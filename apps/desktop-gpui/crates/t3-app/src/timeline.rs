//! The read-only timeline's view model: a mirror of the thread's rows that tells the list
//! exactly what changed.
//!
//! The store hands the view cheap change signals (`ThreadState::structure_version` and each
//! row's `rev`). [`TimelineModel::sync`] turns them into list operations: a structural change
//! becomes one splice, found by comparing row ids from both ends, and a content change
//! (a streamed delta) re-measures only the rows whose `rev` moved. Nothing is rebuilt per frame;
//! rendering reads one cached [`RowVm`] per visible row.

use gpui::SharedString;
use std::ops::Range;
use t3_state::{Projection, RowBody, ThreadState, TurnItem, TurnItemExt, VisibleRow};

/// Longest message body laid out in full. Longer ones end with a note, so a pathological
/// message cannot stall layout; the full text stays in the store.
const MAX_TEXT_CHARS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    User,
    Assistant,
    Reasoning,
    /// Tool calls, notices, approvals and other turn items Phase 1 shows as one line.
    Event,
    /// A turn-item type this client does not know.
    Unknown,
}

/// What one visible row needs to paint and to describe itself to accessibility clients.
#[derive(Debug, Clone)]
pub struct RowVm {
    pub kind: RowKind,
    pub text: SharedString,
    pub streaming: bool,
    pub label: SharedString,
    /// Stable semantic-tree id (`message:<messageId>` or `item:<turnItemId>`).
    pub a11y_id: SharedString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListOp {
    /// `old` rows were replaced by `new_count` unmeasured rows.
    Splice { old: Range<usize>, new_count: usize },
    /// These rows changed content in place.
    Remeasure(Range<usize>),
}

#[derive(Default)]
pub struct TimelineModel {
    ids: Vec<Box<str>>,
    revs: Vec<u64>,
    cache: Vec<Option<RowVm>>,
    structure: u64,
    revision: u64,
    /// How many row view models were built; a change should cost one per affected row.
    pub builds: u64,
}

impl TimelineModel {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[cfg(test)]
    pub fn row_id(&self, ix: usize) -> Option<&str> {
        self.ids.get(ix).map(|id| &**id)
    }

    /// Brings the mirror in line with `state` and reports what the list must do.
    pub fn sync(&mut self, state: &ThreadState) -> Vec<ListOp> {
        let rows: &[VisibleRow] = state
            .projection
            .as_ref()
            .map_or(&[], |projection| projection.rows.as_slice());
        let mut ops = Vec::new();
        let structure_changed =
            state.structure_version() != self.structure || rows.len() != self.ids.len();
        if structure_changed {
            let old_len = self.ids.len();
            let new_len = rows.len();
            let limit = old_len.min(new_len);
            let prefix = (0..limit)
                .take_while(|&i| *self.ids[i] == *rows[i].source_item_id)
                .count();
            let suffix = (0..limit - prefix)
                .take_while(|&i| {
                    *self.ids[old_len - 1 - i] == *rows[new_len - 1 - i].source_item_id
                })
                .count();
            let old = prefix..old_len - suffix;
            let new = prefix..new_len - suffix;
            if !old.is_empty() || !new.is_empty() {
                self.ids.splice(
                    old.clone(),
                    rows[new.clone()]
                        .iter()
                        .map(|row| row.source_item_id.as_str().into()),
                );
                self.revs
                    .splice(old.clone(), rows[new.clone()].iter().map(|row| row.rev));
                self.cache.splice(old.clone(), new.clone().map(|_| None));
                ops.push(ListOp::Splice {
                    old,
                    new_count: new.len(),
                });
            }
            self.structure = state.structure_version();
        }
        if structure_changed || state.revision() != self.revision {
            let mut run: Option<Range<usize>> = None;
            for (ix, row) in rows.iter().enumerate() {
                if row.rev != self.revs[ix] {
                    self.revs[ix] = row.rev;
                    self.cache[ix] = None;
                    match &mut run {
                        Some(run) if run.end == ix => run.end += 1,
                        _ => {
                            ops.extend(run.take().map(ListOp::Remeasure));
                            run = Some(ix..ix + 1);
                        }
                    }
                }
            }
            ops.extend(run.map(ListOp::Remeasure));
            self.revision = state.revision();
        }
        ops
    }

    /// A cached row, if the visible range already built it. Checking this must not require
    /// the thread-store lock: unchanged rows are free to paint during sync.
    pub fn cached_row(&self, ix: usize) -> Option<RowVm> {
        self.cache.get(ix)?.clone()
    }

    /// The row's view model, built on first use after it changes.
    pub fn row(&mut self, ix: usize, state: &ThreadState) -> Option<RowVm> {
        if let Some(vm) = self.cached_row(ix) {
            return Some(vm);
        }
        let projection = state.projection.as_ref()?;
        let vm = build(projection, projection.rows.as_slice().get(ix)?);
        self.builds += 1;
        *self.cache.get_mut(ix)? = Some(vm.clone());
        Some(vm)
    }
}

fn build(projection: &Projection, row: &VisibleRow) -> RowVm {
    let item = projection.row_item(row);
    let (kind, text, streaming) = match item {
        Some(TurnItem::UserMessage {
            text, text_omitted, ..
        }) => (RowKind::User, body(text, *text_omitted), false),
        Some(TurnItem::AssistantMessage {
            text,
            text_omitted,
            streaming,
            ..
        }) => (RowKind::Assistant, body(text, *text_omitted), *streaming),
        Some(TurnItem::Reasoning {
            text,
            text_omitted,
            streaming,
            ..
        }) => (RowKind::Reasoning, body(text, *text_omitted), *streaming),
        Some(item) => (
            RowKind::Event,
            format!(
                "{} · {:?}",
                item.type_name().replace('_', " "),
                item.status()
            )
            .to_lowercase(),
            false,
        ),
        None => (
            RowKind::Unknown,
            match &row.body {
                RowBody::Unknown(tag) => format!("unsupported item ({tag})"),
                _ => "item not loaded".to_owned(),
            },
            false,
        ),
    };
    let speaker = match kind {
        RowKind::User => "You",
        RowKind::Assistant => "Assistant",
        RowKind::Reasoning => "Reasoning",
        RowKind::Event | RowKind::Unknown => "Activity",
    };
    let label = format!("{speaker}: {}", preview(&text, 120)).into();
    let (prefix, target) = item
        .and_then(TurnItemExt::message_id)
        .map_or(("item", row.source_item_id.as_str()), |message_id| {
            ("message", message_id)
        });
    RowVm {
        kind,
        text: text.into(),
        streaming,
        label,
        a11y_id: format!("{prefix}:{target}").into(),
    }
}

fn body(text: &str, omitted: Option<bool>) -> String {
    if text.is_empty() && omitted == Some(true) {
        return "(text not loaded)".to_owned();
    }
    match text.char_indices().nth(MAX_TEXT_CHARS) {
        None => text.to_owned(),
        Some((cut, _)) => format!(
            "{}\n… {} more characters not shown",
            &text[..cut],
            text[cut..].chars().count()
        ),
    }
}

fn preview(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{apply, snapshot_state};

    fn ids(model: &TimelineModel) -> Vec<String> {
        (0..model.len())
            .map(|i| model.row_id(i).unwrap().to_owned())
            .collect()
    }

    #[test]
    fn first_sync_is_one_splice() {
        let state = snapshot_state(&[("a", "one"), ("b", "two"), ("c", "three")]);
        let mut model = TimelineModel::default();
        let ops = model.sync(&state);
        assert_eq!(
            ops,
            [ListOp::Splice {
                old: 0..0,
                new_count: 3
            }]
        );
        assert_eq!(ids(&model), ["a", "b", "c"]);
        assert!(model.sync(&state).is_empty(), "nothing changed");
    }

    #[test]
    fn a_streamed_delta_touches_only_its_row() {
        let mut state = snapshot_state(&[("a", "one"), ("b", "two"), ("c", "three")]);
        let mut model = TimelineModel::default();
        model.sync(&state);
        let before = model.row(1, &state).unwrap();
        assert_eq!(&*before.text, "two");
        apply::append_text(&mut state, "b", " and more");
        let ops = model.sync(&state);
        assert_eq!(ops, [ListOp::Remeasure(1..2)]);
        assert_eq!(&*model.row(1, &state).unwrap().text, "two and more");
        assert_eq!(&*model.row(0, &state).unwrap().text, "one");
    }

    #[test]
    fn older_history_splices_in_above_without_disturbing_rows() {
        let mut state = snapshot_state(&[("c", "three"), ("d", "four")]);
        let mut model = TimelineModel::default();
        model.sync(&state);
        apply::prepend_page(&mut state, &[("a", "one"), ("b", "two")]);
        let ops = model.sync(&state);
        assert_eq!(
            ops,
            [ListOp::Splice {
                old: 0..0,
                new_count: 2
            }]
        );
        assert_eq!(ids(&model), ["a", "b", "c", "d"]);
        assert_eq!(&*model.row(2, &state).unwrap().text, "three");
    }

    #[test]
    fn appended_rows_splice_at_the_end() {
        let mut state = snapshot_state(&[("a", "one")]);
        let mut model = TimelineModel::default();
        model.sync(&state);
        apply::append_row(&mut state, "b", "two");
        let ops = model.sync(&state);
        assert_eq!(
            ops,
            [ListOp::Splice {
                old: 1..1,
                new_count: 1
            }]
        );
    }

    #[test]
    fn long_text_is_clipped_and_labelled() {
        let long = "x".repeat(MAX_TEXT_CHARS + 50);
        let state = snapshot_state(&[("a", long.as_str())]);
        let mut model = TimelineModel::default();
        model.sync(&state);
        let vm = model.row(0, &state).unwrap();
        assert!(
            vm.text.ends_with("50 more characters not shown"),
            "{}",
            vm.text
        );
        assert!(vm.label.starts_with("Assistant: xxx"));
        assert!(vm.label.chars().count() < 140);
    }
}
