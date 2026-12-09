//! Tool-call facts the row pipeline needs: failure detection, T3 MCP tool resolution, tool
//! classification, search/read labels, viewed images, and token/duration copy. Ports of
//! `packages/shared/src/{toolActivity,toolActivityCopy,toolOutput,t3McpToolPresentation,
//! mediaPreview,usageFormat,orchestrationTimingCopy}.ts` and `C/t3ToolSummary.ts` (failure only).

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::text::{js_trim, utf16_len};

fn trimmed_string(value: Option<&Value>) -> Option<&str> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty()).then_some(trimmed)
}

// ---- failure detection -------------------------------------------------------------------

/// `toolOutputIndicatesFailure`.
pub fn tool_output_indicates_failure(text: &str) -> bool {
    let hint = re!(
        r"(?i)enoent|no such|no files found|not found|commandnotfound|not recognized|cannot (?:find path|be found)|exit"
    );
    hint.is_match(text)
        && (re!(
            r"(?i)file not found|no files found|enoent|no such file|commandnotfoundexception|command not found|is not recognized as the name of a cmdlet|a parameter cannot be found that matches parameter name"
        )
        .is_match(text)
            || (re!(r"(?i)cannot find path").is_match(text)
                && re!(r"(?i)because it does not exist").is_match(text))
            || (re!(r"(?i)is not recognized").is_match(text) && re!(r"(?i)the term '").is_match(text))
            || re!(r"(?i)exit(?:ed)? with exit code\s+[1-9]\d*").is_match(text)
            || re!(r"(?i)exit code\s*[:\s]\s*[1-9]\d*\b").is_match(text))
}

/// Slice by UTF-16 units, as `String.prototype.slice(0, n)` does (a split surrogate is dropped).
pub fn js_prefix(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (index, c) in text.char_indices() {
        count += c.len_utf16();
        if count > units {
            return &text[..index];
        }
    }
    text
}

/// `readResult` of `C/t3ToolSummary.ts`: whether a T3 tool's result reports failure.
pub fn t3_tool_result_failed(output: Option<&Value>) -> bool {
    fn read(value: &Value, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        match value {
            Value::String(text) => serde_json::from_str::<Value>(text)
                .map(|parsed| read(&parsed, depth + 1))
                .unwrap_or(false),
            Value::Array(blocks) => blocks.iter().any(|block| {
                let record = block.as_object();
                let text = record.and_then(|r| {
                    r.get("text")
                        .filter(|t| !t.is_null())
                        .or_else(|| r.get("content")?.as_object()?.get("text"))
                });
                let text = text.map(|t| t.as_object().and_then(|o| o.get("text")).unwrap_or(t));
                text.is_some_and(|t| read(t, depth + 1))
            }),
            Value::Object(record) => {
                let failed = record.get("isError") == Some(&Value::Bool(true))
                    || record.get("is_error") == Some(&Value::Bool(true))
                    || record
                        .get("_tag")
                        .and_then(Value::as_str)
                        .is_some_and(|tag| tag.ends_with("Error") || tag.ends_with("Failure"))
                    || record.get("error").is_some_and(|e| !e.is_null());
                let content = record
                    .get("structuredContent")
                    .filter(|v| !v.is_null())
                    .or_else(|| record.get("content"));
                failed || content.is_some_and(|content| read(content, depth + 1))
            }
            _ => false,
        }
    }
    output.is_some_and(|output| read(output, 0))
}

/// The parts of `compactDynamicToolOutput` the rows read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactToolOutput {
    pub is_error: bool,
    pub task_id: Option<String>,
    pub sent_message: Option<String>,
}

const MAX_PARSED_BYTES: usize = 16_384;
const MAX_ENVELOPE_DEPTH: usize = 4;
const MAX_ENVELOPE_NODES: i64 = 128;
const MAX_CONTENT_BLOCKS: usize = 32;
const MAX_ID_LENGTH: usize = 256;
const SEND_TO_USER_MAX_LENGTH: usize = 4_000;
const TERMINAL_OUTPUT_MARKER: &str = "\nCommand output:\n";

struct Budget {
    remaining_bytes: usize,
    remaining_nodes: i64,
    exceeded: bool,
}

fn read_envelope(
    value: &Value,
    budget: &mut Budget,
    depth: usize,
) -> (Option<Map<String, Value>>, bool) {
    let nodes = budget.remaining_nodes;
    budget.remaining_nodes -= 1;
    if depth > MAX_ENVELOPE_DEPTH || nodes <= 0 {
        budget.exceeded = true;
        return (None, false);
    }
    match value {
        Value::String(text) => {
            if utf16_len(text) > budget.remaining_bytes || text.len() > budget.remaining_bytes {
                budget.exceeded = true;
                return (None, false);
            }
            budget.remaining_bytes -= text.len();
            match serde_json::from_str::<Value>(text) {
                Ok(parsed) => read_envelope(&parsed, budget, depth + 1),
                Err(_) => (None, false),
            }
        }
        Value::Array(blocks) => {
            if blocks.len() > MAX_CONTENT_BLOCKS {
                budget.exceeded = true;
                return (None, false);
            }
            let mut data = None;
            let mut failed = false;
            for block in blocks {
                let text = block.as_object().and_then(|b| b.get("text"));
                let next = match text {
                    Some(Value::Object(t)) => t
                        .get("text")
                        .filter(|v| !v.is_null())
                        .unwrap_or(text.unwrap_or(&Value::Null)),
                    Some(other) => other,
                    None => &Value::Null,
                };
                let (block_data, block_failed) = read_envelope(next, budget, depth + 1);
                if data.is_none() {
                    data = block_data;
                }
                failed |= block_failed;
                if budget.exceeded {
                    break;
                }
            }
            (data, failed)
        }
        Value::Object(record) => {
            let failed = record.get("isError") == Some(&Value::Bool(true))
                || record.get("is_error") == Some(&Value::Bool(true))
                || record.get("_tag").and_then(Value::as_str) == Some("OrchestratorMcpFailure")
                || record.get("error").is_some_and(|e| !e.is_null());
            let terminal = record.get("output").and_then(Value::as_str).unwrap_or("");
            let content = record
                .get("structuredContent")
                .filter(|v| !v.is_null())
                .or_else(|| record.get("content").filter(|v| !v.is_null()))
                .cloned()
                .or_else(|| {
                    terminal.find(TERMINAL_OUTPUT_MARKER).map(|marker| {
                        Value::String(terminal[marker + TERMINAL_OUTPUT_MARKER.len()..].to_owned())
                    })
                });
            if let Some(content) = content {
                let (data, nested_failed) = read_envelope(&content, budget, depth + 1);
                return (data, failed || nested_failed);
            }
            (Some(record.clone()), failed)
        }
        _ => (None, false),
    }
}

fn bounded_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (utf16_len(text) <= MAX_ID_LENGTH && !js_trim(text).is_empty()).then(|| text.to_owned())
}

/// `compactDynamicToolOutput`, reduced to the error flag, delegated task id and sent message.
pub fn compact_dynamic_tool_output(value: Option<&Value>) -> Option<CompactToolOutput> {
    let value = value?;
    let mut budget = Budget {
        remaining_bytes: MAX_PARSED_BYTES,
        remaining_nodes: MAX_ENVELOPE_NODES,
        exceeded: false,
    };
    let (data, failed) = read_envelope(value, &mut budget, 0);
    let mut output = CompactToolOutput {
        is_error: failed,
        ..Default::default()
    };
    if let Some(data) = data.filter(|_| !budget.exceeded) {
        output.task_id = bounded_id(data.get("taskId"));
        if let Some(message) = data.get("sentMessage").and_then(Value::as_str)
            && !js_trim(message).is_empty()
            && utf16_len(message) <= SEND_TO_USER_MAX_LENGTH
        {
            output.sent_message = Some(message.to_owned());
        }
    }
    (output != CompactToolOutput::default()).then_some(output)
}

// ---- T3 MCP tools ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct T3McpTool {
    pub summary_action: String,
    pub icon: String,
}

/// Written by `apps/web/scripts/export-chat-golden.ts` from `T3_MCP_TOOL_NAMES`.
const T3_MCP_TOOLS_JSON: &str = include_str!("t3_mcp_tools.json");

fn t3_mcp_tools() -> &'static HashMap<String, T3McpTool> {
    static TOOLS: OnceLock<HashMap<String, T3McpTool>> = OnceLock::new();
    TOOLS.get_or_init(|| serde_json::from_str(T3_MCP_TOOLS_JSON).unwrap_or_default())
}

const T3_MCP_SERVER_ALIASES: [&str; 5] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

fn normalize_t3_mcp_tool_label(value: &str) -> String {
    js_trim(&re!(r"(?i)\s+(?:complete|completed)\s*$").replace(value, "")).to_owned()
}

/// `parseT3McpToolName`.
fn resolve_t3_mcp_tool_name(value: &str) -> Option<String> {
    let label = normalize_t3_mcp_tool_label(value);
    if let Some(caps) = re!(r"(?i)^mcp__(?P<server>.+?)__(?P<tool>.+)$").captures(&label) {
        let server = caps["server"].to_lowercase();
        return T3_MCP_SERVER_ALIASES
            .contains(&server.as_str())
            .then(|| caps["tool"].to_owned());
    }
    if let Some(caps) = re!(
        r"(?i)^(?P<server>t3[-_]code[-_]direct|t3-code|t3_code|t3code)(?:[.:/]|\s*·\s*)(?P<tool>.+)$"
    )
    .captures(&label)
    {
        return Some(caps["tool"].to_owned());
    }
    let tools = t3_mcp_tools();
    let candidate = re!(r"(?i)^(?:mcp[-_]{1,2})?t3[-_ ]?code(?:__|[-_.:/ ])(?P<tool>.+)$")
        .captures(&label)
        .map_or_else(|| label.clone(), |caps| caps["tool"].to_owned());
    if tools.contains_key(&candidate) {
        return Some(candidate);
    }
    if !re!(r"(?i)^t3-code-").is_match(&label) {
        return None;
    }
    tools
        .keys()
        .filter(|tool| label.ends_with(&format!("_{tool}")))
        .max_by_key(|tool| tool.len())
        .cloned()
}

/// `resolveT3McpToolId`.
pub fn resolve_t3_mcp_tool_id(tool_name: Option<&str>) -> Option<String> {
    let name = resolve_t3_mcp_tool_name(tool_name?)?;
    t3_mcp_tools().contains_key(&name).then_some(name)
}

/// `resolveT3McpToolDefinition`, reduced to the summary action and icon.
pub fn resolve_t3_mcp_tool(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<&'static T3McpTool> {
    static SEARCH: OnceLock<T3McpTool> = OnceLock::new();
    static REMOVE: OnceLock<T3McpTool> = OnceLock::new();
    let name = resolve_t3_mcp_tool_id(tool_name)?;
    let tools = t3_mcp_tools();
    let fields = input.and_then(Value::as_object);
    if name == "pull_request_list" {
        let query = fields.and_then(|f| {
            f.get("query")
                .or_else(|| f.get("args")?.as_object()?.get("query"))
        });
        if query
            .and_then(Value::as_str)
            .is_some_and(|q| !js_trim(q).is_empty())
        {
            return Some(SEARCH.get_or_init(|| T3McpTool {
                summary_action: "search-repo-prs".into(),
                icon: "pull-request".into(),
            }));
        }
    }
    if name == "t3_mcp_server_update" && fields.and_then(|f| f.get("server")) == Some(&Value::Null)
    {
        return Some(REMOVE.get_or_init(|| T3McpTool {
            summary_action: "mcp-server-remove".into(),
            icon: "t3-code".into(),
        }));
    }
    let action = fields.and_then(|f| f.get("action")).and_then(Value::as_str);
    let action_tool = action.and_then(|action| match name.as_str() {
        "preview_act" => Some(format!("preview_{action}")),
        "t3_queue" => Some(format!("t3_queue_{action}")),
        "t3_pending_request" => Some(format!("t3_pending_request_{action}")),
        "t3_thread_transfer" => match action {
            "fork" => Some("t3_thread_fork".into()),
            "merge_back" => Some("t3_thread_merge_back".into()),
            "status" => Some("t3_thread_transfers".into()),
            _ => None,
        },
        _ => None,
    });
    action_tool
        .and_then(|tool| tools.get(&tool))
        .or_else(|| tools.get(&name))
}

// ---- tool activity -----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolActivity {
    Command,
    Read,
    FileChange,
    Search,
    Other,
}

fn tool_name_token(value: Option<&str>) -> Option<String> {
    let trimmed = js_trim(value?);
    if trimmed.is_empty() || trimmed.contains("__") || trimmed.contains(['.', '/']) {
        return None;
    }
    Some(
        trimmed
            .chars()
            .filter(|c| !(*c == '_' || *c == '-' || c.is_whitespace()))
            .collect::<String>()
            .to_lowercase(),
    )
}

/// `classifyToolActivity`.
pub fn classify_tool_activity(
    item_type: Option<&str>,
    request_kind: Option<&str>,
    data: Option<&Map<String, Value>>,
) -> ToolActivity {
    let request_kind = request_kind
        .map(js_trim)
        .filter(|k| !k.is_empty())
        .map(str::to_lowercase);
    let kind = trimmed_string(data.and_then(|d| d.get("kind"))).map(str::to_lowercase);
    let tool_name = tool_name_token(
        trimmed_string(data.and_then(|d| d.get("toolName")))
            .or_else(|| trimmed_string(data.and_then(|d| d.get("item")?.as_object()?.get("tool")))),
    );
    let request_kind = request_kind.as_deref();
    let kind = kind.as_deref();
    let tool_name = tool_name.as_deref();
    match item_type {
        Some("command_execution") => return ToolActivity::Command,
        Some("image_view") => return ToolActivity::Read,
        Some("file_change") => return ToolActivity::FileChange,
        Some("web_search") => return ToolActivity::Search,
        _ => {}
    }
    if request_kind == Some("command") || kind == Some("execute") {
        return ToolActivity::Command;
    }
    if request_kind == Some("file-change")
        || matches!(kind, Some("edit" | "move" | "delete" | "write"))
    {
        return ToolActivity::FileChange;
    }
    if kind == Some("search") || matches!(tool_name, Some("find" | "grep" | "glob" | "rg" | "ls")) {
        return ToolActivity::Search;
    }
    if request_kind == Some("file-read") || kind == Some("read") {
        return ToolActivity::Read;
    }
    if matches!(tool_name, Some("terminal" | "bash" | "shell")) {
        return ToolActivity::Command;
    }
    if matches!(tool_name, Some("read" | "readfile")) {
        return ToolActivity::Read;
    }
    ToolActivity::Other
}

const PATH_KEYS: [&str; 8] = [
    "path",
    "filePath",
    "file_path",
    "relativePath",
    "filename",
    "fileName",
    "newPath",
    "oldPath",
];

fn collect_paths(value: &Value, paths: &mut Vec<String>, depth: usize) {
    if depth > 4 || paths.len() >= 8 {
        return;
    }
    if let Value::Array(entries) = value {
        for entry in entries {
            collect_paths(entry, paths, depth + 1);
            if paths.len() >= 8 {
                return;
            }
        }
        return;
    }
    let Some(record) = value.as_object() else {
        return;
    };
    for key in PATH_KEYS {
        let Some(candidate) = record.get(key).and_then(Value::as_str) else {
            continue;
        };
        if js_trim(candidate).is_empty() || paths.iter().any(|seen| seen == candidate) {
            continue;
        }
        paths.push(candidate.to_owned());
        if paths.len() >= 8 {
            return;
        }
    }
    for nested in [
        "locations",
        "item",
        "input",
        "result",
        "rawInput",
        "data",
        "changes",
    ] {
        if let Some(value) = record.get(nested) {
            collect_paths(value, paths, depth + 1);
            if paths.len() >= 8 {
                return;
            }
        }
    }
}

/// `collectToolFilePaths`.
pub fn collect_tool_file_paths(data: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    collect_paths(data, &mut paths, 0);
    paths
}

const SEARCH_QUERY_KEYS: [&str; 6] = ["pattern", "query", "searchTerm", "regex", "grep", "needle"];
const SEARCH_GLOB_KEYS: [&str; 6] = [
    "glob",
    "globPattern",
    "glob_pattern",
    "include",
    "filePattern",
    "file_pattern",
];
const SEARCH_TARGET_KEYS: [&str; 6] = [
    "path",
    "target_directory",
    "targetDirectory",
    "directory",
    "cwd",
    "root",
];

fn first_input_string<'a>(
    record: Option<&'a Map<String, Value>>,
    keys: &[&str],
) -> Option<&'a str> {
    let record = record?;
    keys.iter().find_map(|key| trimmed_string(record.get(*key)))
}

/// `formatSearchToolLabel`.
pub fn format_search_tool_label(data: Option<&Map<String, Value>>) -> Option<String> {
    let input = [
        data.and_then(|d| d.get("rawInput")),
        data.and_then(|d| d.get("input")),
        data.and_then(|d| d.get("item")?.as_object()?.get("input")),
    ]
    .into_iter()
    .find_map(|value| value.and_then(Value::as_object).filter(|r| !r.is_empty()))
    .or(data);
    let query = first_input_string(input, &SEARCH_QUERY_KEYS);
    let glob = first_input_string(input, &SEARCH_GLOB_KEYS);
    let target = first_input_string(input, &SEARCH_TARGET_KEYS).and_then(|path| {
        path.split(['/', '\\'])
            .filter(|part| !part.is_empty() && *part != ".")
            .last()
    });
    match (query, glob, target) {
        (Some(query), _, Some(target)) => Some(format!("Searched {query} in {target}")),
        (None, Some(glob), Some(target)) => Some(format!("Searched files {glob} in {target}")),
        (None, Some(glob), None) => Some(format!("Searched files {glob}")),
        (Some(query), _, None) => Some(format!("Searched {query}")),
        (None, None, Some(target)) => Some(format!("Searched in {target}")),
        (None, None, None) => None,
    }
}

/// `formatReadToolLabel`.
pub fn format_read_tool_label(path: &str, extra_count: usize) -> String {
    let trimmed = js_trim(path);
    let suffix = if extra_count > 0 {
        format!(" +{extra_count} more")
    } else {
        String::new()
    };
    if trimmed.is_empty() {
        format!("Read file{suffix}")
    } else {
        format!("Read {trimmed}{suffix}")
    }
}

// ---- media, tokens, durations ------------------------------------------------------------

const IMAGE_EXTENSIONS: [&str; 13] = [
    ".avif", ".bmp", ".gif", ".ico", ".heic", ".heif", ".jpeg", ".jpg", ".png", ".svg", ".tif",
    ".tiff", ".webp",
];

/// `viewedImagePreviewPath`.
pub fn viewed_image_preview_path(path: Option<&str>) -> Option<String> {
    let trimmed = js_trim(path?);
    let lower = trimmed.to_lowercase();
    let remote_url =
        !lower.starts_with("file:") && re!(r"(?i)^[a-z][a-z\d+.-]+://").is_match(trimmed);
    (utf16_len(trimmed) <= 4096
        && !trimmed.contains(['\r', '\n'])
        && !remote_url
        && IMAGE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)))
    .then(|| trimmed.to_owned())
}

/// JavaScript `Number.prototype.toFixed` for the small magnitudes token counts use.
fn to_fixed(value: f64, digits: usize) -> String {
    format!("{value:.digits$}")
}

fn trim_scaled(value: f64) -> String {
    let abs = value.abs();
    let digits = if abs >= 100.0 {
        0
    } else if abs >= 10.0 {
        1
    } else {
        2
    };
    let fixed = to_fixed(value, digits);
    re!(r"\.0+$").replace(&fixed, "").into_owned()
}

/// `formatTokens` for the en-US locale.
pub fn format_tokens(value: i64) -> String {
    const SUFFIXES: [&str; 4] = ["K", "M", "B", "T"];
    if value.abs() < 1_000 {
        return group_thousands(value);
    }
    let mut scaled = value as f64 / 1e3;
    let mut unit = 0;
    while trim_scaled(scaled).parse::<f64>().unwrap_or(0.0).abs() >= 1e3
        && unit < SUFFIXES.len() - 1
    {
        scaled /= 1e3;
        unit += 1;
    }
    format!("{}{}", trim_scaled(scaled), SUFFIXES[unit])
}

fn group_thousands(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// JavaScript `Math.round` (halves round toward +∞).
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `formatDuration` for English.
pub fn format_duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return "0ms".into();
    }
    if ms < 1_000.0 {
        return format!("{}ms", js_round(ms).max(1.0));
    }
    if ms < 10_000.0 {
        let seconds = js_round(ms / 100.0) / 10.0;
        return format!("{seconds}s");
    }
    let total = js_round(ms / 1_000.0) as i64;
    if total < 60 {
        return format!("{total}s");
    }
    let hours = total / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    if hours == 0 {
        return format!("{minutes}m {seconds}s");
    }
    if minutes > 0 {
        return format!("{hours}h {minutes}m {seconds}s");
    }
    if seconds > 0 {
        format!("{hours}h {seconds}s")
    } else {
        format!("{hours}h")
    }
}

/// `Date.parse` for the wire's ISO-8601 UTC strings, in milliseconds since the epoch.
pub fn parse_iso_ms(text: &str) -> Option<f64> {
    let caps = re!(
        r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,9}))?)?(Z|[+-]\d{2}:\d{2})$"
    )
    .captures(text)?;
    let num = |i: usize| {
        caps.get(i)
            .map_or(Some(0), |m| m.as_str().parse::<i64>().ok())
    };
    let (year, month, day) = (num(1)?, num(2)?, num(3)?);
    let (hour, minute, second) = (num(4)?, num(5)?, num(6)?);
    let millis = caps.get(7).map_or(0, |m| {
        let digits = format!("{:0<3}", m.as_str());
        digits[..3].parse::<i64>().unwrap_or(0)
    });
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 24
        || minute > 59
        || second > 59
    {
        return None;
    }
    let offset = match &caps[8] {
        "Z" => 0,
        zone => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            sign * (zone[1..3].parse::<i64>().ok()? * 60 + zone[4..6].parse::<i64>().ok()?)
        }
    };
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset * 60;
    Some((seconds * 1_000 + millis) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_match_the_web_copy() {
        assert_eq!(format_duration(0.4), "1ms");
        assert_eq!(format_duration(1_250.0), "1.3s");
        assert_eq!(format_duration(59_500.0), "1m 0s");
        assert_eq!(format_duration(3_600_000.0), "1h");
        assert_eq!(format_duration(3_605_000.0), "1h 5s");
    }

    #[test]
    fn tokens_match_the_web_copy() {
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(12_345), "12.3K");
        assert_eq!(format_tokens(999_999), "1M");
        assert_eq!(format_tokens(150_000), "150K");
    }

    #[test]
    fn iso_parse_matches_date_parse() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.500Z"), Some(1_500.0));
        assert_eq!(
            parse_iso_ms("2026-12-09T00:00:00.000Z"),
            Some(1_796_774_400_000.0)
        );
    }
}
