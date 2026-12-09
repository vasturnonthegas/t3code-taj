//! Diff of one `file_change` turn item, rebuilt from `diffStr` or `oldStr`/`newStr`
//! (port of `W/lib/toolCallDiff.ts`). Providers record very different shapes: full Git patches,
//! bare hunks, whole added/deleted file contents, OpenCode `Index:` patches, absolute paths.

use serde::Deserialize;

use crate::myers::{self, Op};
use crate::patch::{DiffDocument, LineKind, split_git_header};

const TRANSPORT_SUFFIX: &str = "\n\u{2026} output truncated for transport";
const MAX_EDITS: usize = 1_000;
const CONTEXT: usize = 3;

/// The `file_change` fields this module reads (`orchestrationV2.ts`, `type: "file_change"`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeItem {
    #[serde(default)]
    pub file_name: String,
    pub diff_str: Option<String>,
    pub old_str: Option<String>,
    pub new_str: Option<String>,
    pub changes: Option<Vec<FileChangeDetail>>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeDetail {
    pub operation: String,
    pub path: String,
    pub old_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedContent {
    pub label: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolDiff {
    pub patch: Option<String>,
    /// Shown instead of a diff when no patch could be built.
    pub content: Vec<RecordedContent>,
    /// The provider's record was cut for transport.
    pub truncated: bool,
}

struct Recorded {
    text: Option<String>,
    truncated: bool,
}

fn recorded(value: Option<&str>) -> Recorded {
    match value {
        Some(value) => match value.strip_suffix(TRANSPORT_SUFFIX) {
            Some(text) => Recorded {
                text: Some(text.to_owned()),
                truncated: true,
            },
            None => Recorded {
                text: Some(value.to_owned()),
                truncated: false,
            },
        },
        None => Recorded {
            text: None,
            truncated: false,
        },
    }
}

pub fn tool_call_diff(item: &FileChangeItem, workspace_root: Option<&str>) -> ToolDiff {
    let changes = item.changes.as_deref().unwrap_or_default();
    let change = changes.first();
    let operation = change.map(|change| change.operation.as_str());
    let diff = recorded(item.diff_str.as_deref());
    let empty_content = (diff.text.as_deref() == Some("")).then_some("");
    let before = recorded(
        item.old_str
            .as_deref()
            .or(empty_content.filter(|_| operation == Some("delete"))),
    );
    let after = recorded(
        item.new_str
            .as_deref()
            .or(empty_content.filter(|_| operation == Some("add"))),
    );
    let truncated = diff.truncated || before.truncated || after.truncated;
    let old_name = change
        .and_then(|change| change.old_path.as_deref())
        .unwrap_or(&item.file_name);
    let new_name = change.map_or(item.file_name.as_str(), |change| change.path.as_str());
    let recorded_patch = match (&before.text, &after.text) {
        (Some(old), Some(new))
            if diff
                .text
                .as_deref()
                .is_none_or(|text| text.trim().is_empty())
                && !truncated
                && item.status.as_deref() == Some("completed")
                && changes.len() <= 1
                && old != new =>
        {
            structured_patch(old_name, new_name, old, new)
        }
        _ => None,
    };
    let patch = match recorded_patch {
        Some(patch) => Some(patch),
        None => {
            let mut text = diff.text.clone();
            if let Some(full) = &diff.text
                && diff.truncated
                && changes.len() > 1
            {
                let last_header = full
                    .rfind("\ndiff --git ")
                    .into_iter()
                    .chain(full.rfind("\nIndex: "))
                    .max();
                // A cut inside a later file's header leaves a nameless section; drop it.
                if let Some(at) = last_header
                    && !full[at..].contains("\n@@")
                {
                    text = Some(full[..=at].to_owned());
                }
            }
            tool_call_patch(text, &item.file_name, changes)
        }
    };
    let patch = patch.map(|patch| relative_header_paths(&patch, workspace_root));
    let content = if patch
        .as_deref()
        .is_some_and(|patch| !patch.trim().is_empty())
    {
        Vec::new()
    } else {
        [
            ("Recorded content before", before.text),
            ("Recorded content after", after.text),
        ]
        .into_iter()
        .filter_map(|(label, text)| text.map(|text| RecordedContent { label, text }))
        .collect()
    };
    ToolDiff {
        patch,
        content,
        truncated,
    }
}

fn normalize(path: &str) -> String {
    path.replace('\\', "/")
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

fn tool_call_patch(
    patch: Option<String>,
    file_name: &str,
    changes: &[FileChangeDetail],
) -> Option<String> {
    let mut patch = patch?;
    if patch.is_empty() {
        return Some(patch);
    }
    let change = changes.first();
    let multi_file =
        changes.len() > 1 && (patch.starts_with("Index: ") || patch.starts_with("diff --git "));
    let operation = change.map(|change| change.operation.as_str());
    let raw_file_operation = !multi_file && matches!(operation, Some("add" | "delete"));
    if patch.starts_with("diff --git ") || patch.starts_with("--- ") {
        if !raw_file_operation {
            return Some(patch);
        }
        let whole = DiffDocument::parse(&patch).is_some_and(|doc| match &doc {
            DiffDocument::Files(files) => files.iter().all(|file| {
                let path = normalize(&file.path);
                let lines = || file.hunks.iter().flat_map(|hunk| &hunk.lines);
                (!file.hunks.is_empty() || changes.len() > 1)
                    && changes.iter().any(|recorded| {
                        let recorded_path = normalize(&recorded.path);
                        let side_ok = match recorded.operation.as_str() {
                            "add" => lines().all(|line| line.kind == LineKind::Added),
                            "delete" => lines().all(|line| line.kind == LineKind::Removed),
                            _ => true,
                        };
                        side_ok
                            && (recorded_path == path
                                || recorded_path.ends_with(&format!("/{path}")))
                    })
            }),
            DiffDocument::Raw { .. } => false,
        });
        if whole {
            return Some(patch);
        }
    }
    if raw_file_operation || !patch.trim_start().starts_with("@@ ") {
        if !raw_file_operation {
            return Some(patch);
        }
        let has_final_newline = patch.ends_with('\n');
        let mut lines: Vec<&str> = patch.split('\n').collect();
        if has_final_newline {
            lines.pop();
        }
        let added = operation == Some("add");
        let range = format!("1,{}", lines.len());
        let (old_range, new_range, sign) = if added {
            ("0,0", range.as_str(), '+')
        } else {
            (range.as_str(), "0,0", '-')
        };
        let body: Vec<String> = lines.iter().map(|line| format!("{sign}{line}")).collect();
        let tail = if has_final_newline {
            ""
        } else {
            "\\ No newline at end of file\n"
        };
        patch = format!(
            "@@ -{old_range} +{new_range} @@\n{}\n{tail}",
            body.join("\n")
        );
    }
    let old_path = change
        .and_then(|change| change.old_path.as_deref())
        .unwrap_or(file_name);
    let new_path = change.map_or(file_name, |change| change.path.as_str());
    let a = quote(&format!("a/{old_path}"));
    let b = quote(&format!("b/{new_path}"));
    let before = if operation == Some("add") {
        "/dev/null".to_owned()
    } else {
        a.clone()
    };
    let after = if operation == Some("delete") {
        "/dev/null".to_owned()
    } else {
        b.clone()
    };
    Some(format!(
        "diff --git {a} {b}\n--- {before}\n+++ {after}\n{}",
        patch.trim_start()
    ))
}

/// `jsdiff`'s `structuredPatch` + `formatPatch(FILE_HEADERS_ONLY)` with three lines of context.
fn structured_patch(old_name: &str, new_name: &str, old: &str, new: &str) -> Option<String> {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let ops = myers::diff(&a, &b, MAX_EDITS)?;
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal { .. }))
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return None;
    }
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &i in &changed {
        match groups.last_mut() {
            Some((_, end)) if i - *end <= 2 * CONTEXT + 1 => *end = i,
            _ => groups.push((i, i)),
        }
    }
    let mut out = format!("--- {old_name}\n+++ {new_name}\n");
    for (first, last) in groups {
        let start = first.saturating_sub(CONTEXT);
        let end = (last + CONTEXT + 1).min(ops.len());
        let old_before = ops[..start]
            .iter()
            .filter(|op| !matches!(op, Op::Insert { .. }))
            .count();
        let new_before = ops[..start]
            .iter()
            .filter(|op| !matches!(op, Op::Delete { .. }))
            .count();
        let mut body = String::new();
        let (mut old_count, mut new_count) = (0, 0);
        for op in &ops[start..end] {
            let (sign, line) = match *op {
                Op::Equal { old, .. } => {
                    old_count += 1;
                    new_count += 1;
                    (' ', a[old])
                }
                Op::Delete { old } => {
                    old_count += 1;
                    ('-', a[old])
                }
                Op::Insert { new } => {
                    new_count += 1;
                    ('+', b[new])
                }
            };
            body.push(sign);
            match line.strip_suffix('\n') {
                Some(text) => {
                    body.push_str(text);
                    body.push('\n');
                }
                None => {
                    body.push_str(line);
                    body.push_str("\n\\ No newline at end of file\n");
                }
            }
        }
        let start_of = |before: usize, count: usize| if count == 0 { before } else { before + 1 };
        out.push_str(&format!(
            "@@ -{},{old_count} +{},{new_count} @@\n{body}",
            start_of(old_before, old_count),
            start_of(new_before, new_count),
        ));
    }
    Some(out)
}

/// Claude records absolute paths; names under the workspace become relative to it, in header
/// lines only (`diff --git`, `Index:`, and `---`/`+++` before the first hunk).
fn relative_header_paths(patch: &str, workspace_root: Option<&str>) -> String {
    let Some(root) = workspace_root else {
        return patch.to_owned();
    };
    let windows = is_windows_root(root);
    let is_sep = |c: char| c == '/' || (windows && c == '\\');
    // Like the web's `split(/\/+/)`: a leading separator leaves one empty first segment.
    let segments: Vec<&str> = root
        .split(is_sep)
        .enumerate()
        .filter(|(i, segment)| *i == 0 || !segment.is_empty())
        .map(|(_, segment)| segment)
        .collect();
    if segments.iter().all(|segment| segment.is_empty()) {
        return patch.to_owned();
    }
    let relative = |name: &str| strip_root(name, &segments, windows);
    let mut in_header = true;
    patch
        .split('\n')
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                in_header = true;
                return match split_git_header(rest) {
                    Some((old, new)) => format!("diff --git {} {}", relative(old), relative(new)),
                    None => line.to_owned(),
                };
            }
            if let Some(rest) = line.strip_prefix("Index: ") {
                in_header = true;
                return format!("Index: {}", relative(rest));
            }
            if line.starts_with("@@") {
                in_header = false;
            }
            if in_header && (line.starts_with("---") || line.starts_with("+++")) {
                let rest = &line[3..];
                let name = rest.trim_start_matches(char::is_whitespace);
                let gap = &rest[..rest.len() - name.len()];
                if !gap.is_empty() {
                    return format!("{}{gap}{}", &line[..3], relative(name));
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_windows_root(root: &str) -> bool {
    let bytes = root.as_bytes();
    root.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// Drops `root` (and the separator after it) from the start of a header name, keeping any
/// opening quote and `a/`/`b/` prefix.
fn strip_root(name: &str, segments: &[&str], windows: bool) -> String {
    let quoted = name.starts_with('"');
    let mut at = usize::from(quoted);
    if name[at..].starts_with("a/") || name[at..].starts_with("b/") {
        at += 2;
    }
    let kept = &name[..at];
    let mut rest = &name[at..];
    let is_sep = |c: char| c == '/' || (windows && c == '\\');
    for segment in segments {
        let target = if quoted {
            let json = quote(segment);
            json[1..json.len() - 1].to_owned()
        } else {
            (*segment).to_owned()
        };
        let matches = rest.get(..target.len()).is_some_and(|head| {
            if windows {
                head.eq_ignore_ascii_case(&target)
            } else {
                head == target
            }
        });
        if !matches {
            return name.to_owned();
        }
        rest = &rest[target.len()..];
        let after = rest.trim_start_matches(is_sep);
        if after.len() == rest.len() {
            return name.to_owned();
        }
        rest = after;
    }
    format!("{kept}{rest}")
}
