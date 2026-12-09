//! Flat display rows for the virtualized list, and per-file folds (`W/lib/diffCollapse.ts`).

use std::collections::HashSet;

use crate::patch::{FileDiff, LineKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Unified,
    Split,
}

impl Layout {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Split => "split",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// File header; also drawn as the sticky header while any of the file's rows is on top.
    File {
        file: usize,
    },
    Hunk {
        file: usize,
        hunk: usize,
    },
    /// Unified: one line of a hunk.
    Line {
        file: usize,
        hunk: usize,
        line: usize,
    },
    /// Split: a removed/context line on the left and an added/context line on the right.
    Pair {
        file: usize,
        hunk: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
    /// A file without text hunks (binary, mode or pure rename).
    Notice {
        file: usize,
    },
}

impl Row {
    pub fn file(self) -> usize {
        match self {
            Self::File { file }
            | Self::Hunk { file, .. }
            | Self::Line { file, .. }
            | Self::Pair { file, .. }
            | Self::Notice { file } => file,
        }
    }
}

pub struct Rows {
    pub rows: Vec<Row>,
    /// Index of each file's header row.
    pub file_starts: Vec<usize>,
    /// Row with the longest text, for sizing horizontal scroll.
    pub widest: usize,
}

pub fn build(
    files: &[FileDiff],
    keys: &[String],
    layout: Layout,
    collapsed: &HashSet<String>,
) -> Rows {
    let mut rows = Vec::with_capacity(files.iter().map(FileDiff::line_count).sum::<usize>() + 1);
    let mut file_starts = Vec::with_capacity(files.len());
    let (mut widest, mut widest_len) = (0, 0);
    for (file_ix, file) in files.iter().enumerate() {
        file_starts.push(rows.len());
        rows.push(Row::File { file: file_ix });
        if collapsed.contains(&keys[file_ix]) {
            continue;
        }
        if file.hunks.is_empty() {
            rows.push(Row::Notice { file: file_ix });
            continue;
        }
        for (hunk_ix, hunk) in file.hunks.iter().enumerate() {
            rows.push(Row::Hunk {
                file: file_ix,
                hunk: hunk_ix,
            });
            for (line_ix, line) in hunk.lines.iter().enumerate() {
                if line.text.len() > widest_len {
                    widest_len = line.text.len();
                    widest = rows.len();
                }
                if layout == Layout::Unified {
                    rows.push(Row::Line {
                        file: file_ix,
                        hunk: hunk_ix,
                        line: line_ix,
                    });
                }
            }
            if layout == Layout::Split {
                push_pairs(&mut rows, file_ix, hunk_ix, file);
            }
        }
    }
    Rows {
        rows,
        file_starts,
        widest,
    }
}

fn push_pairs(rows: &mut Vec<Row>, file: usize, hunk: usize, diff: &FileDiff) {
    let lines = &diff.hunks[hunk].lines;
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let flush = |rows: &mut Vec<Row>, removed: &mut Vec<usize>, added: &mut Vec<usize>| {
        for k in 0..removed.len().max(added.len()) {
            rows.push(Row::Pair {
                file,
                hunk,
                left: removed.get(k).copied(),
                right: added.get(k).copied(),
            });
        }
        removed.clear();
        added.clear();
    };
    for (ix, line) in lines.iter().enumerate() {
        match line.kind {
            LineKind::Removed => removed.push(ix),
            LineKind::Added => added.push(ix),
            LineKind::Context => {
                flush(rows, &mut removed, &mut added);
                rows.push(Row::Pair {
                    file,
                    hunk,
                    left: Some(ix),
                    right: Some(ix),
                });
            }
        }
    }
    flush(rows, &mut removed, &mut added);
}

/// Fold keys: each file's identity, with an occurrence suffix when a patch repeats a file.
pub fn file_keys(files: &[FileDiff]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    files
        .iter()
        .map(|file| {
            let key = file.key();
            let count = seen.entry(key.clone()).or_default();
            *count += 1;
            if *count == 1 {
                key
            } else {
                format!("{key}\0{}", *count - 1)
            }
        })
        .collect()
}

/// The folds shown once the user changed some: a file that was not there at the last change
/// starts as the default says (`withNewFilesFolded`).
pub fn with_new_files_folded(
    stored: Option<&HashSet<String>>,
    known: Option<&HashSet<String>>,
    defaults: &HashSet<String>,
) -> HashSet<String> {
    let Some(stored) = stored else {
        return defaults.clone();
    };
    let mut folded = stored.clone();
    folded.extend(
        defaults
            .iter()
            .filter(|key| known.is_none_or(|known| !known.contains(*key)))
            .cloned(),
    );
    folded
}

pub fn all_collapsed(keys: &[String], collapsed: &HashSet<String>) -> bool {
    !keys.is_empty() && keys.iter().all(|key| collapsed.contains(key))
}

/// Folds or unfolds all of `keys`; other files keep their fold.
pub fn toggle_all(keys: &[String], collapsed: &HashSet<String>) -> HashSet<String> {
    let collapse = !all_collapsed(keys, collapsed);
    let mut next = collapsed.clone();
    for key in keys {
        if collapse {
            next.insert(key.clone());
        } else {
            next.remove(key);
        }
    }
    next
}

/// One diff scope's folds (a turn, the thread, a tool call), kept for the session.
#[derive(Clone, Debug, Default)]
pub struct Folds {
    stored: Option<HashSet<String>>,
    known: Option<HashSet<String>>,
}

impl Folds {
    pub fn current(&self, defaults: &HashSet<String>) -> HashSet<String> {
        with_new_files_folded(self.stored.as_ref(), self.known.as_ref(), defaults)
    }

    pub fn update(
        &mut self,
        keys: &[String],
        defaults: &HashSet<String>,
        update: impl FnOnce(HashSet<String>) -> HashSet<String>,
    ) {
        self.stored = Some(update(self.current(defaults)));
        self.known = Some(keys.iter().cloned().collect());
    }
}
