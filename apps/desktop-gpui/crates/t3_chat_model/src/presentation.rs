//! Work entry checks rows depend on. Port of the parts of
//! `packages/client-runtime/src/work-log/presentation.ts` and `session-logic.ts` that decide row
//! structure; display copy is left to the row renderers.

use serde_json::{Map, Value};
use t3_protocol::OrchestrationV2TurnItem as TurnItem;

use crate::entries::{Tone, ToolStatus, WorkEntry};
use crate::item::ItemType;
use crate::text::js_trim;
use crate::tools::{
    ToolActivity, classify_tool_activity, format_search_tool_label, js_prefix, resolve_t3_mcp_tool,
    t3_tool_result_failed, tool_output_indicates_failure, viewed_image_preview_path,
};

/// Which tool calls the timeline shows (`ToolCallVisibility` setting).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolCallVisibility {
    #[default]
    ShowAll,
    HideSuccessful,
    HideAll,
    /// Only prompts and final answers.
    Zen,
}

impl ToolCallVisibility {
    pub fn parse(value: &str) -> Self {
        match value {
            "hideSuccessful" => Self::HideSuccessful,
            "hideAll" => Self::HideAll,
            "zen" => Self::Zen,
            _ => Self::ShowAll,
        }
    }
}

/// `workLogEntryIsToolLike` from `session-logic.ts`.
pub fn is_tool_like(entry: &WorkEntry) -> bool {
    matches!(entry.tone, Tone::Tool | Tone::Thinking | Tone::Error) || entry.command.is_some()
}

/// The stricter `workLogEntryIsToolLike` in `presentation.ts`.
fn is_tool_like_for_output(entry: &WorkEntry) -> bool {
    matches!(entry.tone, Tone::Tool | Tone::Thinking | Tone::Error)
        || entry
            .command
            .as_deref()
            .is_some_and(|c| !js_trim(c).is_empty())
        || matches!(
            entry.item_type,
            Some(ItemType::CommandExecution | ItemType::FileChange | ItemType::WebSearch)
        )
}

/// `toolData` as `projectedWorkEntry` sets it.
fn tool_data(entry: &WorkEntry) -> Option<Value> {
    let item = entry.item()?;
    match item {
        TurnItem::DynamicTool(d) => {
            let mut data = Map::new();
            data.insert("input".into(), d.input.clone());
            if let Some(output) = &d.output {
                data.insert("output".into(), output.clone());
            }
            Some(Value::Object(data))
        }
        TurnItem::ThreadCreated(_)
        | TurnItem::Compaction(_)
        | TurnItem::Reasoning(_)
        | TurnItem::SystemNotice(_)
        | TurnItem::Notification(_)
        | TurnItem::TodoList(_) => None,
        _ => serde_json::to_value(item).ok(),
    }
}

fn field<'a>(data: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let record = data?.as_object()?;
    keys.iter().find_map(|key| record.get(*key))
}

/// `workEntryToolName`.
fn tool_name(entry: &WorkEntry, data: Option<&Value>) -> Option<String> {
    if let Some(TurnItem::DynamicTool(d)) = entry.item()
        && let Some(name) = d.tool_name.as_deref().filter(|n| !n.is_empty())
    {
        return Some(name.to_owned());
    }
    let record = data.and_then(Value::as_object);
    if let Some((Some(server), Some(tool))) = record.map(|r| {
        (
            r.get("server").and_then(Value::as_str),
            r.get("tool").and_then(Value::as_str),
        )
    }) {
        return Some(format!("{server}.{tool}"));
    }
    if let Some(name) = record
        .and_then(|r| r.get("toolName"))
        .and_then(Value::as_str)
    {
        return Some(name.to_owned());
    }
    match &entry.tool_title {
        Some(title) if resolve_t3_mcp_tool(Some(title), None).is_some() => Some(title.clone()),
        _ => Some(entry.label.clone()),
    }
}

fn tool_input<'a>(entry: &'a WorkEntry, data: Option<&'a Value>) -> Option<&'a Value> {
    match entry.item() {
        Some(TurnItem::DynamicTool(d)) => Some(&d.input),
        _ => field(data, &["arguments", "input", "rawInput"]),
    }
}

fn tool_output<'a>(entry: &'a WorkEntry, data: Option<&'a Value>) -> Option<&'a Value> {
    match entry.item() {
        Some(TurnItem::DynamicTool(d)) => d.output.as_ref(),
        _ => field(data, &["output", "result", "rawOutput", "content"]),
    }
}

fn failure_from_output(entry: &WorkEntry, include_command: bool) -> bool {
    if entry.tone == Tone::Error
        || matches!(
            entry.tool_lifecycle_status,
            Some(ToolStatus::Failed | ToolStatus::Declined)
        )
    {
        return true;
    }
    if !is_tool_like_for_output(entry) || entry.item_type == Some(ItemType::Reasoning) {
        return false;
    }
    let data = tool_data(entry);
    let name = tool_name(entry, data.as_ref());
    if resolve_t3_mcp_tool(name.as_deref(), None).is_some()
        && t3_tool_result_failed(tool_output(entry, data.as_ref()))
    {
        return true;
    }
    if let Some(TurnItem::CommandExecution(c)) = entry.item() {
        if let Some(code) = c.exit_code {
            return code != 0;
        }
        if c.output_indicates_failure == Some(true) {
            return true;
        }
        if let Some(output) = c.output.as_deref().filter(|o| !o.is_empty())
            && tool_output_indicates_failure(js_prefix(output, 32_768))
        {
            return true;
        }
    }
    let detail = entry.detail.as_deref().filter(|d| !d.is_empty());
    let output = if include_command {
        let command = entry.command.as_deref().filter(|c| !c.is_empty());
        match (detail, command) {
            (Some(detail), Some(command)) => format!("{detail}\n{command}"),
            (Some(text), None) | (None, Some(text)) => text.to_owned(),
            (None, None) => String::new(),
        }
    } else {
        detail.unwrap_or_default().to_owned()
    };
    !output.is_empty() && tool_output_indicates_failure(&output)
}

/// `workEntryIndicatesToolFailure`.
pub fn indicates_failure(entry: &WorkEntry) -> bool {
    failure_from_output(entry, true)
}

/// `workEntryDisplayIndicatesToolFailure`: ignores failure words in the command itself.
pub fn display_indicates_failure(entry: &WorkEntry) -> bool {
    failure_from_output(entry, false)
}

/// `workEntryIndicatesToolSuccess`.
pub fn indicates_success(entry: &WorkEntry) -> bool {
    if !is_tool_like(entry)
        || indicates_failure(entry)
        || (entry.tone == Tone::Thinking && entry.item_type != Some(ItemType::Reasoning))
    {
        return false;
    }
    !matches!(
        entry.tool_lifecycle_status,
        Some(
            ToolStatus::Failed
                | ToolStatus::Declined
                | ToolStatus::InProgress
                | ToolStatus::Stopped
                | ToolStatus::Idle
        )
    )
}

/// `workEntryIndicatesToolNeutralStatus`.
pub fn indicates_neutral_status(entry: &WorkEntry) -> bool {
    is_tool_like(entry) && !indicates_failure(entry) && !indicates_success(entry)
}

/// `workEntryIsFoldableTrailingActivity`.
pub fn is_foldable_trailing_activity(entry: &WorkEntry) -> bool {
    entry.tool_lifecycle_status != Some(ToolStatus::InProgress) && !display_indicates_failure(entry)
}

/// `workEntryHiddenByToolCallVisibility`.
pub fn hidden_by_tool_call_visibility(entry: &WorkEntry, visibility: ToolCallVisibility) -> bool {
    let hideable = matches!(
        entry.item_type,
        Some(
            ItemType::CommandExecution
                | ItemType::FileChange
                | ItemType::FileSearch
                | ItemType::WebSearch
                | ItemType::DynamicTool
        )
    );
    if visibility == ToolCallVisibility::ShowAll || !hideable {
        return false;
    }
    if visibility != ToolCallVisibility::HideSuccessful {
        return true;
    }
    entry.tool_lifecycle_status == Some(ToolStatus::Completed) && !display_indicates_failure(entry)
}

/// `workEntryIsVisibleInGroup`.
pub fn is_visible_in_group(entry: &WorkEntry, expanded_tool_group_entry: bool) -> bool {
    if entry.item_type == Some(ItemType::Reasoning) {
        return entry
            .detail
            .as_deref()
            .is_some_and(|d| !js_trim(d).is_empty())
            || matches!(entry.item(), Some(TurnItem::Reasoning(r)) if r.text_omitted == Some(true));
    }
    (expanded_tool_group_entry
        && (entry.tool_lifecycle_status == Some(ToolStatus::InProgress)
            || entry.source_activity_kind == Some("task.progress")))
        || entry.tool_lifecycle_status == Some(ToolStatus::Stopped)
        || !indicates_neutral_status(entry)
}

/// `workEntryIsActiveTurnActivity`.
pub fn is_active_turn_activity(entry: &WorkEntry) -> bool {
    entry.tool_lifecycle_status == Some(ToolStatus::InProgress)
        || (entry.tool_lifecycle_status.is_none()
            && (entry.source_activity_kind == Some("task.progress") || is_tool_like(entry)))
}

const PR_ACTIONS: [&str; 5] = ["link-pr", "unlink-pr", "list-prs", "watch-pr", "unwatch-pr"];

/// `toolGroupAction(entry) === "read"`.
fn is_read_action(entry: &WorkEntry) -> bool {
    if entry.item_type == Some(ItemType::ThreadCreated) {
        return false;
    }
    let data = tool_data(entry);
    let name = tool_name(entry, data.as_ref());
    if let Some(tool) = resolve_t3_mcp_tool(name.as_deref(), tool_input(entry, data.as_ref())) {
        if PR_ACTIONS.contains(&tool.summary_action.as_str())
            || matches!(tool.icon.as_str(), "browser" | "device")
        {
            return false;
        }
    }
    if entry.viewed_image_path.is_some() {
        return true;
    }
    if matches!(
        entry.item_type,
        Some(ItemType::ApprovalRequest | ItemType::UserInputRequest)
    ) {
        return false;
    }
    if let Some(TurnItem::FileSearch(f)) = entry.item()
        && let (Some(title), Some(pattern)) = (f.title.as_deref(), f.pattern.as_deref())
        && !title.is_empty()
        && !pattern.is_empty()
    {
        let mut glob = Map::new();
        glob.insert("globPattern".into(), Value::String(pattern.to_owned()));
        if let Some(label) = format_search_tool_label(Some(&glob))
            && (title == label || title.starts_with(&format!("{label} in ")))
        {
            return false;
        }
    }
    let mut record = data
        .and_then(|d| d.as_object().cloned())
        .unwrap_or_default();
    let tool_name = match entry.item() {
        Some(TurnItem::DynamicTool(d)) => d.tool_name.clone(),
        _ => record
            .get("toolName")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| entry.tool_title.clone()),
    };
    if let Some(name) = tool_name.filter(|n| !n.is_empty()) {
        record.insert("toolName".into(), Value::String(name));
    }
    let item_type = match entry.item_type {
        Some(ItemType::CommandExecution) => Some("command_execution"),
        Some(ItemType::FileChange) => Some("file_change"),
        Some(ItemType::WebSearch) => Some("web_search"),
        Some(ItemType::DynamicTool) => Some("dynamic_tool_call"),
        _ => None,
    };
    classify_tool_activity(item_type, None, Some(&record)) == ToolActivity::Read
}

/// `viewedImagePathOf`.
fn viewed_image_path_of(entry: &WorkEntry) -> Option<String> {
    entry.viewed_image_path.clone().or_else(|| {
        if is_read_action(entry) {
            viewed_image_preview_path(entry.detail.as_deref())
        } else {
            None
        }
    })
}

/// An image the agent opened in a tool group (`ViewedImage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewedImage {
    pub path: String,
    /// Only running reads opened it, so the file may not exist yet.
    pub pending: bool,
}

/// `workEntriesViewedImages`.
pub fn viewed_images<'a>(entries: impl IntoIterator<Item = &'a WorkEntry>) -> Vec<ViewedImage> {
    let mut images: Vec<ViewedImage> = Vec::new();
    for entry in entries {
        if entry.tool_lifecycle_status == Some(ToolStatus::Failed) {
            continue;
        }
        let Some(path) = viewed_image_path_of(entry) else {
            continue;
        };
        let pending = entry.tool_lifecycle_status == Some(ToolStatus::InProgress);
        match images.iter_mut().find(|image| image.path == path) {
            Some(image) => image.pending &= pending,
            None => images.push(ViewedImage { path, pending }),
        }
    }
    images
}
