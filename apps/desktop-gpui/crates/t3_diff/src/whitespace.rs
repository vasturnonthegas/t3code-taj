//! Hide-whitespace: inside each block of removed-then-added lines, lines equal once whitespace is
//! dropped become context (`hideWhitespaceChanges`, `W/lib/diffRendering.ts:150`). One-sided
//! blocks stay as they are, so a pure insertion keeps the place Git gave it.

use crate::myers::{self, Op};
use crate::patch::{self, DiffLine, FileDiff, LineKind};

/// Larger blocks are left alone rather than re-diffed.
const MAX_EDITS: usize = 400;

pub(crate) fn hide_in_file(file: &FileDiff) -> FileDiff {
    let mut file = file.clone();
    for hunk in &mut file.hunks {
        let lines = std::mem::take(&mut hunk.lines);
        let mut out = Vec::with_capacity(lines.len());
        let mut block: Vec<DiffLine> = Vec::new();
        for line in lines {
            if line.kind == LineKind::Context {
                flush(&mut block, &mut out);
                out.push(line);
            } else {
                block.push(line);
            }
        }
        flush(&mut block, &mut out);
        hunk.lines = out;
    }
    patch::recount(&mut file);
    file
}

fn flush(block: &mut Vec<DiffLine>, out: &mut Vec<DiffLine>) {
    let lines = std::mem::take(block);
    let (removed, added): (Vec<_>, Vec<_>) = lines
        .iter()
        .partition(|line| line.kind == LineKind::Removed);
    if removed.is_empty() || added.is_empty() {
        out.extend(lines);
        return;
    }
    let squash =
        |line: &&DiffLine| -> String { line.text.chars().filter(|c| !c.is_whitespace()).collect() };
    let old: Vec<String> = removed.iter().map(squash).collect();
    let new: Vec<String> = added.iter().map(squash).collect();
    let Some(ops) = myers::diff(&old, &new, MAX_EDITS) else {
        out.extend(lines);
        return;
    };
    let mut pending_removed = Vec::new();
    let mut pending_added = Vec::new();
    for op in ops {
        match op {
            Op::Delete { old } => pending_removed.push(removed[old].clone()),
            Op::Insert { new } => pending_added.push(added[new].clone()),
            Op::Equal { old, new } => {
                out.append(&mut pending_removed);
                out.append(&mut pending_added);
                out.push(DiffLine {
                    kind: LineKind::Context,
                    text: added[new].text.clone(),
                    old_line: removed[old].old_line,
                    new_line: added[new].new_line,
                    no_newline: added[new].no_newline,
                });
            }
        }
    }
    out.append(&mut pending_removed);
    out.append(&mut pending_added);
}
