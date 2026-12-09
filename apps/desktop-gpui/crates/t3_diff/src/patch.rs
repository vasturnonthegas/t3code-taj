//! Unified-diff parser, modelled on `@pierre/diffs` `parsePatchFiles` (what the web client uses):
//! git and plain unified patches, several files, renames and copies, mode changes, binary
//! markers and `\ No newline at end of file`. Anything it cannot read becomes [`DiffDocument::Raw`]
//! with a reason, which the view shows instead of a file list (`W/lib/diffRendering.ts:236–269`).

use std::sync::Arc;

/// Server-side cut marker (`CHECKPOINT_DIFF_TRUNCATED_MARKER`, `checkpointDiff.ts`).
pub const TRUNCATED_MARKER: &str = "\n\n[truncated]";
pub const UNSUPPORTED_REASON: &str = "Unsupported diff format. Showing raw patch.";
pub const FAILED_REASON: &str = "Failed to parse patch. Showing raw patch.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    /// `pure` when the content did not change (`similarity index 100%`).
    Renamed {
        pure: bool,
    },
    Copied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Without the leading marker or the line ending.
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// Followed by `\ No newline at end of file`.
    pub no_newline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// Text after the closing `@@` (usually the enclosing function).
    pub context: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    /// Set for renames and copies.
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub hunks: Vec<Hunk>,
    pub additions: u32,
    pub deletions: u32,
}

impl FileDiff {
    fn new() -> Self {
        Self {
            path: String::new(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            old_mode: None,
            new_mode: None,
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
        }
    }

    /// Stable identity across reloads: old path, path and change kind (`buildFileDiffIdentityKey`).
    pub fn key(&self) -> String {
        let status = match self.status {
            FileStatus::Modified => "change",
            FileStatus::Added => "new",
            FileStatus::Deleted => "deleted",
            FileStatus::Renamed { pure: true } => "rename-pure",
            FileStatus::Renamed { pure: false } => "rename-changed",
            FileStatus::Copied => "copy",
        };
        let old = self.old_path.as_deref().unwrap_or(&self.path);
        format!("{old}\0{}\0{status}", self.path)
    }

    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|hunk| hunk.lines.len()).sum()
    }

    fn recount(&mut self) {
        let (mut additions, mut deletions) = (0, 0);
        for line in self.hunks.iter().flat_map(|hunk| &hunk.lines) {
            match line.kind {
                LineKind::Added => additions += 1,
                LineKind::Removed => deletions += 1,
                LineKind::Context => {}
            }
        }
        self.additions = additions;
        self.deletions = deletions;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffDocument {
    Files(Arc<Vec<FileDiff>>),
    Raw { text: String, reason: String },
}

impl DiffDocument {
    /// `None` for an empty or blank patch.
    pub fn parse(patch: &str) -> Option<Self> {
        if patch.trim().is_empty() {
            return None;
        }
        let files = parse_files(patch);
        Some(match files {
            Ok(files) if !files.is_empty() => Self::Files(Arc::new(files)),
            Ok(_) => Self::raw(patch, UNSUPPORTED_REASON),
            Err(()) => Self::raw(patch, FAILED_REASON),
        })
    }

    /// Several repositories' patches as one list, each file named from the folder they share
    /// (`getRenderablePatchSections`). One unreadable section makes the whole result raw.
    pub fn parse_sections<'a>(
        sections: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Option<Self> {
        let sections: Vec<_> = sections.into_iter().collect();
        let mut all = Vec::new();
        for (relative, diff) in &sections {
            match Self::parse(diff) {
                None => continue,
                Some(Self::Raw { reason, .. }) => {
                    let text = sections.iter().map(|(_, diff)| *diff).collect::<Vec<_>>();
                    return Some(Self::raw(&text.join("\n"), &reason));
                }
                Some(Self::Files(files)) => {
                    let prefix = if relative.is_empty() {
                        String::new()
                    } else {
                        format!("{relative}/")
                    };
                    all.extend(files.iter().cloned().map(|mut file| {
                        file.path = format!("{prefix}{}", file.path);
                        file.old_path = file.old_path.map(|old| format!("{prefix}{old}"));
                        file
                    }));
                }
            }
        }
        (!all.is_empty()).then(|| Self::Files(Arc::new(all)))
    }

    fn raw(text: &str, reason: &str) -> Self {
        Self::Raw {
            text: text.to_owned(),
            reason: reason.to_owned(),
        }
    }

    pub fn files(&self) -> &[FileDiff] {
        match self {
            Self::Files(files) => files,
            Self::Raw { .. } => &[],
        }
    }

    /// The same document with whitespace-only changes shown as context.
    pub fn without_whitespace_changes(&self) -> Self {
        match self {
            Self::Files(files) => Self::Files(Arc::new(
                files.iter().map(crate::whitespace::hide_in_file).collect(),
            )),
            Self::Raw { .. } => self.clone(),
        }
    }
}

/// Strips the server's truncation marker; `true` when it was there.
pub fn strip_truncation(patch: &str) -> (&str, bool) {
    match patch.strip_suffix(TRUNCATED_MARKER) {
        Some(head) => (head, true),
        None => (patch, false),
    }
}

pub(crate) fn recount(file: &mut FileDiff) {
    file.recount();
}

fn parse_files(patch: &str) -> Result<Vec<FileDiff>, ()> {
    let git = patch.starts_with("diff --git") || patch.contains("\ndiff --git");
    let chunks = if git {
        split_at_line_prefix(patch, "diff --git")
    } else {
        split_unified_files(patch)
    };
    let mut files = Vec::new();
    for chunk in chunks {
        let is_file = if git {
            chunk.starts_with("diff --git")
        } else {
            is_unified_header_at(chunk, 0)
        };
        if !is_file {
            continue;
        }
        let file = parse_file(chunk, git);
        if file.path.is_empty() {
            return Err(());
        }
        files.push(file);
    }
    Ok(files)
}

fn parse_file(chunk: &str, git: bool) -> FileDiff {
    let mut file = FileDiff::new();
    let mut lines = chunk.split_inclusive('\n').peekable();
    let mut old_header: Option<String> = None;
    let mut new_header: Option<String> = None;
    while let Some(raw) = lines.next_if(|line| !line.starts_with("@@ ")) {
        let line = trim_eol(raw);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some((old, new)) = git_header_names(rest) {
                if old != new {
                    file.old_path = Some(old);
                }
                file.path = new;
            }
        } else if line.starts_with("---") || line.starts_with("+++") {
            if let Some(name) = header_file_name(line) {
                let name = decode_name(name, git);
                if line.starts_with("---") {
                    old_header = Some(name);
                } else {
                    new_header = Some(name);
                }
            }
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            file.status = FileStatus::Added;
            file.new_mode = Some(mode.trim().into());
        } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
            file.status = FileStatus::Deleted;
            file.old_mode = Some(mode.trim().into());
        } else if let Some(mode) = line.strip_prefix("old mode ") {
            file.old_mode = Some(mode.trim().into());
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            file.new_mode = Some(mode.trim().into());
        } else if let Some(similarity) = line.strip_prefix("similarity index ") {
            file.status = FileStatus::Renamed {
                pure: similarity.trim() == "100%",
            };
        } else if let Some(name) = line.strip_prefix("rename from ") {
            file.old_path = Some(decode_name(name, false));
        } else if let Some(name) = line.strip_prefix("rename to ") {
            file.path = decode_name(name, false);
        } else if let Some(name) = line.strip_prefix("copy from ") {
            file.status = FileStatus::Copied;
            file.old_path = Some(decode_name(name, false));
        } else if let Some(name) = line.strip_prefix("copy to ") {
            file.path = decode_name(name, false);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
        }
    }
    let dev_null = |name: &Option<String>| name.as_deref() == Some("/dev/null");
    if dev_null(&old_header) && !dev_null(&new_header) {
        file.status = FileStatus::Added;
    } else if dev_null(&new_header) && !dev_null(&old_header) {
        file.status = FileStatus::Deleted;
    }
    match (old_header, new_header) {
        (Some(old), Some(new)) if old != "/dev/null" && new != "/dev/null" => {
            // `diff -u a/x b/x` names both sides with Git's prefixes but is not a rename.
            let (old, new) = match (old.strip_prefix("a/"), new.strip_prefix("b/")) {
                (Some(a), Some(b)) if !git && a == b => (a.to_owned(), b.to_owned()),
                _ => (old, new),
            };
            if !git && old != new {
                file.status = FileStatus::Renamed { pure: false };
                file.old_path = Some(old);
            }
            file.path = new;
        }
        (Some(old), _) if old != "/dev/null" && file.path.is_empty() => file.path = old,
        (_, Some(new)) if new != "/dev/null" && file.path.is_empty() => file.path = new,
        _ => {}
    }
    if !matches!(file.status, FileStatus::Renamed { .. } | FileStatus::Copied) {
        file.old_path = None;
    }

    let mut current: Option<Hunk> = None;
    let mut old_no = 0;
    let mut new_no = 0;
    let mut remaining = (0u32, 0u32);
    for raw in lines {
        let line = trim_eol(raw);
        if let Some(header) = parse_hunk_header(line) {
            file.hunks.extend(current.take());
            old_no = first_line_number(header.old_start, header.old_count);
            new_no = first_line_number(header.new_start, header.new_count);
            remaining = (header.old_count, header.new_count);
            current = Some(header);
            continue;
        }
        let done = remaining == (0, 0);
        if done
            && !line.starts_with('\\')
            && (!is_body_line(line) || is_format_patch_separator(line))
        {
            // Text after a complete hunk (a mail signature, a blank line) is not part of it.
            file.hunks.extend(current.take());
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            continue;
        };
        if line.starts_with('\\') {
            if let Some(last) = hunk.lines.last_mut() {
                last.no_newline = true;
            }
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            // Some tools strip the space from an empty context line.
            None => (LineKind::Context, ""),
            _ => continue,
        };
        let (old_line, new_line) = match kind {
            LineKind::Added => {
                remaining.1 = remaining.1.saturating_sub(1);
                new_no += 1;
                (None, Some(new_no - 1))
            }
            LineKind::Removed => {
                remaining.0 = remaining.0.saturating_sub(1);
                old_no += 1;
                (Some(old_no - 1), None)
            }
            LineKind::Context => {
                remaining.0 = remaining.0.saturating_sub(1);
                remaining.1 = remaining.1.saturating_sub(1);
                old_no += 1;
                new_no += 1;
                (Some(old_no - 1), Some(new_no - 1))
            }
        };
        hunk.lines.push(DiffLine {
            kind,
            text: text.to_owned(),
            old_line,
            new_line,
            no_newline: false,
        });
    }
    file.hunks.extend(current);
    file.hunks.retain(|hunk| !hunk.lines.is_empty());
    for hunk in &mut file.hunks {
        let count = |kind| hunk.lines.iter().filter(|l| l.kind != kind).count() as u32;
        // Repair a header whose counts disagree with its body, as Pierre does.
        hunk.old_count = count(LineKind::Added);
        hunk.new_count = count(LineKind::Removed);
    }
    file.recount();
    if !git && file.hunks.is_empty() && file.status == FileStatus::Modified {
        file.binary = file.binary || chunk.contains("\nBinary files ");
    }
    file
}

fn parse_hunk_header(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, rest) = rest.split_once(" @@")?;
    let range = |spec: &str| -> Option<(u32, u32)> {
        match spec.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((spec.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = range(old)?;
    let (new_start, new_count) = range(new)?;
    Some(Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        context: rest.strip_prefix(' ').unwrap_or("").to_owned(),
        lines: Vec::new(),
    })
}

/// A zero-length side names the line before the hunk; numbering starts after it.
fn first_line_number(start: u32, count: u32) -> u32 {
    if count == 0 { start + 1 } else { start }
}

fn is_body_line(line: &str) -> bool {
    matches!(line.as_bytes().first(), Some(b'+' | b'-' | b' '))
}

fn is_format_patch_separator(line: &str) -> bool {
    line.strip_prefix("--")
        .is_some_and(|rest| rest.chars().all(|c| c == ' ' || c == '\t'))
}

fn trim_eol(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// `---`/`+++` header name up to a tab (`FILENAME_HEADER_REGEX`).
fn header_file_name(line: &str) -> Option<&str> {
    let rest = &line[3..];
    let rest = rest.trim_start_matches([' ', '\t']);
    if rest.len() == line.len() - 3 {
        return None;
    }
    let name = rest.split('\t').next().unwrap_or("").trim_end_matches('\r');
    (!name.is_empty()).then_some(name)
}

/// `a/x b/y` after `diff --git `, decoded; the same path on both sides splits evenly.
fn git_header_names(rest: &str) -> Option<(String, String)> {
    if let Some(name) = rest
        .len()
        .checked_sub(5)
        .filter(|n| n % 2 == 0)
        .and_then(|n| rest.get(2..2 + n / 2))
        && rest == format!("a/{name} b/{name}")
    {
        return Some((name.to_owned(), name.to_owned()));
    }
    let (old, new) = split_git_header(rest)?;
    Some((decode_name(old, true), decode_name(new, true)))
}

/// The two raw (still quoted) names after `diff --git `, split as Pierre's header regex does:
/// a quoted `"a/…"` or the shortest `a/…` followed by ` b/…` or ` "b/…"`.
pub(crate) fn split_git_header(rest: &str) -> Option<(&str, &str)> {
    let old_len = if rest.starts_with("\"a/") {
        parse_quoted(rest)?.1
    } else if rest.starts_with("a/") {
        (3..rest.len()).find(|&i| {
            rest.as_bytes()[i] == b' '
                && (rest[i + 1..].starts_with("b/") || rest[i + 1..].starts_with("\"b/"))
        })?
    } else {
        return None;
    };
    let new = rest[old_len..].strip_prefix(' ')?;
    if !(new.starts_with("b/") || new.starts_with("\"b/")) {
        return None;
    }
    Some((&rest[..old_len], new))
}

fn decode_name(raw: &str, strip_git_prefix: bool) -> String {
    let raw = raw.trim_end_matches(['\t', '\r', '\n']);
    let name = if raw.starts_with('"') {
        parse_quoted(raw).map_or_else(|| raw.to_owned(), |(name, _)| name)
    } else {
        raw.to_owned()
    };
    if strip_git_prefix && (name.starts_with("a/") || name.starts_with("b/")) {
        name[2..].to_owned()
    } else {
        name
    }
}

/// A C-quoted name as Git (and JSON) writes it; returns the name and the quoted length.
fn parse_quoted(input: &str) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out: Vec<u8> = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((String::from_utf8_lossy(&out).into_owned(), i + 1)),
            b'\\' => {
                let next = *bytes.get(i + 1)?;
                let named = match next {
                    b'"' => Some(b'"'),
                    b'\\' => Some(b'\\'),
                    b'a' => Some(0x07),
                    b'b' => Some(0x08),
                    b't' => Some(b'\t'),
                    b'n' => Some(b'\n'),
                    b'v' => Some(0x0b),
                    b'f' => Some(0x0c),
                    b'r' => Some(b'\r'),
                    _ => None,
                };
                if let Some(byte) = named {
                    out.push(byte);
                    i += 2;
                } else if next == b'u' {
                    let code = u32::from_str_radix(input.get(i + 2..i + 6)?, 16).ok()?;
                    let mut buf = [0; 4];
                    out.extend(char::from_u32(code)?.encode_utf8(&mut buf).as_bytes());
                    i += 6;
                } else {
                    let octal = input.get(i + 1..i + 4)?;
                    out.push(u8::from_str_radix(octal, 8).ok()?);
                    i += 4;
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    None
}

fn split_at_line_prefix<'a>(contents: &'a str, prefix: &str) -> Vec<&'a str> {
    let mut starts: Vec<usize> = Vec::new();
    if contents.starts_with(prefix) {
        starts.push(0);
    }
    let needle = format!("\n{prefix}");
    let mut from = 0;
    while let Some(at) = contents[from..].find(&needle) {
        starts.push(from + at + 1);
        from += at + 1;
    }
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| &contents[start..starts.get(i + 1).copied().unwrap_or(contents.len())])
        .collect()
}

/// Splits a plain unified diff at each `---`/`+++` pair outside a hunk body.
fn split_unified_files(contents: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut part_start = 0;
    let mut at = 0;
    let mut remaining = (0u32, 0u32);
    let mut opened = false;
    while at < contents.len() {
        let next = next_line(contents, at);
        let line = trim_eol(&contents[at..next]);
        if remaining == (0, 0) {
            if is_unified_header_at(contents, at) {
                if at > part_start {
                    parts.push(&contents[part_start..at]);
                }
                part_start = at;
                opened = true;
                at = next_line(contents, next);
                continue;
            }
            if opened && let Some(header) = parse_hunk_header(line) {
                remaining = (header.old_count, header.new_count);
            }
        } else {
            match line.as_bytes().first() {
                Some(b' ') | None => {
                    remaining.0 = remaining.0.saturating_sub(1);
                    remaining.1 = remaining.1.saturating_sub(1);
                }
                Some(b'-') => remaining.0 = remaining.0.saturating_sub(1),
                Some(b'+') => remaining.1 = remaining.1.saturating_sub(1),
                _ => {}
            }
        }
        at = next;
    }
    parts.push(&contents[part_start..]);
    parts
}

fn next_line(contents: &str, at: usize) -> usize {
    contents[at..]
        .find('\n')
        .map_or(contents.len(), |i| at + i + 1)
}

fn is_unified_header_at(contents: &str, at: usize) -> bool {
    let next = next_line(contents, at);
    header_line_at(contents, at, "---") && header_line_at(contents, next, "+++")
}

fn header_line_at(contents: &str, at: usize, prefix: &str) -> bool {
    let Some(rest) = contents
        .get(at..)
        .and_then(|rest| rest.strip_prefix(prefix))
    else {
        return false;
    };
    let line = rest.split(['\n', '\r']).next().unwrap_or("");
    line.starts_with([' ', '\t']) && line.trim_matches([' ', '\t']).chars().next().is_some()
}
