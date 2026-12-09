//! Pure sidebar model: thread status, sections, ordering and the flat row list the view draws.
//! Everything reads the server's shell rows (`OrchestrationV2ThreadShell` JSON) directly.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike as _, Duration, Local, NaiveTime, TimeZone as _, Utc};
use serde_json::Value;

/// Settled threads a project shows before "Show more" (client-runtime `threadList.ts`).
pub const SETTLED_INITIAL_COUNT: usize = 10;
pub const SETTLED_PAGE_COUNT: usize = 25;
/// Group key for threads whose project is unknown.
pub const NO_PROJECT: &str = "none";

pub fn parse_ms(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis())
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn time(row: &Value, key: &str) -> Option<i64> {
    text(row, key).and_then(parse_ms)
}

fn flag(row: &Value, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool) == Some(true)
}

/// Row status, ported from `packages/client-runtime/src/state/threadStatus.ts`
/// (`resolveThreadListRowStatus`, `hasUnseenCompletion`) and the plan-ready pill in
/// `apps/web/src/components/Sidebar.logic.ts` (`resolveThreadStatusPill`). Tern talks to one
/// local server, so the connection-phase states do not apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    Approval,
    Input,
    Request,
    Preparing,
    Working,
    Waiting,
    Failed,
    Limited,
    PlanReady,
    /// Finished since the user last opened it (unread).
    Completed,
    Ready,
}

impl ThreadStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => "Pending approval",
            Self::Input => "Awaiting input",
            Self::Request => "Guest request",
            Self::Preparing => "Connecting",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
            Self::Limited => "Usage limit",
            Self::PlanReady => "Plan ready",
            Self::Completed => "Completed",
            Self::Ready => "Idle",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Input => "input",
            Self::Request => "request",
            Self::Preparing => "preparing",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Limited => "limited",
            Self::PlanReady => "planReady",
            Self::Completed => "completed",
            Self::Ready => "ready",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Approval | Self::Input | Self::Request)
    }
}

fn background_tasks(row: &Value) -> impl Iterator<Item = &Value> {
    row.get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// `backgroundWorkHoldsCompletion` (`packages/shared/src/orchestrationV2PendingBackgroundWork.ts`).
fn background_work_holds_completion(row: &Value) -> bool {
    background_tasks(row).any(|task| {
        flag(task, "awaited") || matches!(text(task, "kind"), Some("subagent" | "background_task"))
    })
}

fn run_status(row: &Value) -> &str {
    text(row, "status").unwrap_or("idle")
}

fn has_latest_run(row: &Value) -> bool {
    row.get("latestRunId").is_some_and(|id| !id.is_null())
}

fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "interrupted" | "failed" | "cancelled" | "rolled_back"
    )
}

/// `shellRuntime(..).status` (`packages/client-runtime/src/state/models.ts`).
fn runtime_status(row: &Value) -> Option<&str> {
    let park_at_idle = background_work_holds_completion(row) && run_status(row) != "failed";
    if !has_latest_run(row) && !park_at_idle {
        return None;
    }
    if park_at_idle {
        return Some("idle");
    }
    Some(text(row, "activityRunStatus").unwrap_or_else(|| run_status(row)))
}

/// `latestRun.status` as `presentThreadShell` derives it.
fn latest_run_status(row: &Value) -> Option<&str> {
    has_latest_run(row).then(|| match run_status(row) {
        "idle" => "completed",
        status => status,
    })
}

fn latest_run_completed_ms(row: &Value) -> Option<i64> {
    match row.get("latestRunCompletedAt") {
        None if run_status(row) == "idle" || is_terminal(run_status(row)) => time(row, "updatedAt"),
        None => None,
        Some(value) => value.as_str().and_then(parse_ms),
    }
}

pub fn has_unseen_completion(row: &Value) -> bool {
    if !has_latest_run(row) {
        return false;
    }
    let Some(completed) = latest_run_completed_ms(row) else {
        return false;
    };
    if matches!(latest_run_status(row), Some("interrupted" | "cancelled")) {
        return false;
    }
    match text(row, "lastVisitedAt") {
        None => false,
        Some(visited) => parse_ms(visited).is_none_or(|visited| completed > visited),
    }
}

/// `hasUnseenRunFailure` (`packages/client-runtime/src/state/threadSettled.ts`).
pub fn has_unseen_run_failure(row: &Value) -> bool {
    if latest_run_status(row) != Some("failed") {
        return false;
    }
    let Some(visited) = text(row, "lastVisitedAt") else {
        return true;
    };
    let failed = latest_run_completed_ms(row)
        .or_else(|| time(row, "latestRunStartedAt"))
        .or_else(|| time(row, "latestRunRequestedAt"));
    match (failed, parse_ms(visited)) {
        (Some(failed), Some(visited)) => failed > visited,
        _ => true,
    }
}

pub fn thread_status(row: &Value) -> ThreadStatus {
    let request = row.get("pendingRuntimeRequest").filter(|r| !r.is_null());
    let request_kind = request.and_then(|r| text(r, "kind"));
    if request.is_some() && !matches!(request_kind, Some("user_input" | "auth_refresh")) {
        return ThreadStatus::Approval;
    }
    if request_kind == Some("user_input")
        || background_tasks(row).any(|task| flag(task, "needsUserAction"))
    {
        return ThreadStatus::Input;
    }
    if row
        .get("pendingGuestMessageCount")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 0)
    {
        return ThreadStatus::Request;
    }
    let status = match runtime_status(row) {
        Some("running") if flag(row, "blockedOnThreadWait") => ThreadStatus::Waiting,
        Some("preparing") => ThreadStatus::Preparing,
        Some("queued" | "starting" | "running" | "waiting") => ThreadStatus::Working,
        Some("idle") => ThreadStatus::Waiting,
        Some("failed") if text(row, "lastErrorClass") == Some("usage_limit") => {
            ThreadStatus::Limited
        }
        Some("failed") => ThreadStatus::Failed,
        _ => ThreadStatus::Ready,
    };
    if status == ThreadStatus::Failed
        && latest_run_status(row) == Some("failed")
        && !has_unseen_run_failure(row)
    {
        return ThreadStatus::Ready;
    }
    if status != ThreadStatus::Ready {
        return status;
    }
    let settled_run = latest_run_status(row).is_some_and(is_terminal);
    if text(row, "interactionMode") == Some("plan")
        && settled_run
        && flag(row, "hasActionableProposedPlan")
    {
        return ThreadStatus::PlanReady;
    }
    if has_unseen_completion(row) {
        return ThreadStatus::Completed;
    }
    ThreadStatus::Ready
}

/// `isListedThreadLineage` (`packages/contracts/src/orchestrationV2.ts`): subagents, side chats and
/// workflow steps live inside their parent, never in thread lists.
pub fn is_listed(row: &Value) -> bool {
    let lineage = row.get("lineage").unwrap_or(&Value::Null);
    text(lineage, "relationshipToParent") != Some("subagent")
        && !flag(lineage, "sideChat")
        && !flag(lineage, "workflowStep")
        && row.get("deletedAt").is_none_or(Value::is_null)
}

/// `resolveThreadActivityTimestamp` (`packages/client-runtime/src/state/threadSort.ts`).
pub fn activity_ms(row: &Value) -> i64 {
    [
        "latestUserMessageAt",
        "latestRunRequestedAt",
        "latestRunStartedAt",
        "latestRunCompletedAt",
    ]
    .iter()
    .filter_map(|key| time(row, key))
    .max()
    .or_else(|| time(row, "updatedAt"))
    .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Pinned,
    Active,
    Snoozed,
    Settled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadEntry {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub status: ThreadStatus,
    pub section: Section,
    pub pinned: bool,
    pub settled: bool,
    pub snoozed: bool,
    pub archived: bool,
    /// When the row was last active; shown as relative time.
    pub activity_ms: i64,
    pub settled_ms: Option<i64>,
    pub snoozed_until_ms: Option<i64>,
    pub pin_key: Option<String>,
}

impl ThreadEntry {
    /// `None` for rows thread lists never show (subagents, side chats, deleted).
    pub fn from_row(row: &Value, now_ms: i64) -> Option<Self> {
        if !is_listed(row) {
            return None;
        }
        let status = thread_status(row);
        let snoozed_until_ms = time(row, "snoozedUntil");
        // A thread that asks for the user wakes from its snooze (`effectiveSnoozed`).
        let snoozed =
            snoozed_until_ms.is_some_and(|until| until > now_ms) && !status.needs_attention();
        let settled = text(row, "settledOverride") == Some("settled");
        let pinned = row.get("pinnedAt").is_some_and(|at| !at.is_null());
        let section = if snoozed {
            Section::Snoozed
        } else if settled {
            Section::Settled
        } else if pinned {
            Section::Pinned
        } else {
            Section::Active
        };
        let activity = activity_ms(row);
        Some(Self {
            id: text(row, "id")?.to_owned(),
            project_id: text(row, "projectId").map(str::to_owned),
            title: text(row, "title").unwrap_or_default().to_owned(),
            status,
            section,
            pinned,
            settled,
            snoozed,
            archived: row.get("archivedAt").is_some_and(|at| !at.is_null()),
            activity_ms: activity,
            settled_ms: time(row, "settledAt").or(Some(activity).filter(|_| settled)),
            snoozed_until_ms,
            pin_key: text(row, "pinOrderKey").map(str::to_owned),
        })
    }
}

/// Order inside a project: pinned (by pin order key), active (newest activity), snoozed (next
/// wake first), settled (newest settle). Mirrors `partitionThreadList` in client-runtime
/// `threadList.ts`, with active threads by activity instead of drag order.
pub fn compare(a: &ThreadEntry, b: &ThreadEntry) -> Ordering {
    a.section.cmp(&b.section).then_with(|| match a.section {
        Section::Pinned => match (&a.pin_key, &b.pin_key) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then(b.activity_ms.cmp(&a.activity_ms))
        .then_with(|| b.id.cmp(&a.id)),
        Section::Active => b
            .activity_ms
            .cmp(&a.activity_ms)
            .then_with(|| b.id.cmp(&a.id)),
        Section::Snoozed => a
            .snoozed_until_ms
            .cmp(&b.snoozed_until_ms)
            .then_with(|| a.id.cmp(&b.id)),
        Section::Settled => b
            .settled_ms
            .cmp(&a.settled_ms)
            .then_with(|| a.id.cmp(&b.id)),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Project {
        key: String,
        title: String,
        collapsed: bool,
        count: usize,
    },
    Divider {
        key: String,
        label: &'static str,
    },
    Thread {
        entry: ThreadEntry,
        /// Replaces the relative time (project name or a search snippet).
        detail: Option<String>,
    },
    ShowMore {
        project: String,
        hidden: usize,
    },
    ShowOlder {
        project: String,
        count: usize,
        loading: bool,
    },
    Note {
        key: String,
        text: String,
    },
}

impl Item {
    pub fn thread_id(&self) -> Option<&str> {
        match self {
            Self::Thread { entry, .. } => Some(&entry.id),
            _ => None,
        }
    }
}

pub struct Project<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub created_ms: i64,
}

/// Older settled threads the server holds below a project's oldest listed one.
#[derive(Clone, Debug, Default)]
pub struct OlderShelf {
    /// The oldest listed settled thread the count was read below, as `settledAt|id`.
    pub checked_cursor: Option<String>,
    pub count: usize,
    pub loading: bool,
}

pub struct TreeInput<'a> {
    pub projects: Vec<Project<'a>>,
    pub threads: Vec<ThreadEntry>,
    pub collapsed: &'a HashSet<String>,
    pub settled_shown: &'a HashMap<String, usize>,
    pub older: &'a HashMap<String, OlderShelf>,
}

/// The project tree: projects with any thread first by newest activity, then the rest by
/// creation; threads without a known project under "No project" at the end.
pub fn build_tree(input: TreeInput<'_>) -> Vec<Item> {
    let known: HashSet<&str> = input.projects.iter().map(|p| p.id).collect();
    let mut groups: HashMap<&str, Vec<ThreadEntry>> = HashMap::new();
    for entry in input.threads {
        let key = entry
            .project_id
            .as_deref()
            .and_then(|id| known.get(id).copied())
            .unwrap_or(NO_PROJECT);
        groups.entry(key).or_default().push(entry);
    }
    for threads in groups.values_mut() {
        threads.sort_by(compare);
    }
    let mut projects: Vec<(&str, &str, i64)> = input
        .projects
        .iter()
        .map(|p| {
            let latest = groups
                .get(p.id)
                .and_then(|threads| threads.iter().map(|t| t.activity_ms).max());
            (p.id, p.title, latest.unwrap_or(p.created_ms))
        })
        .collect();
    projects.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    if groups.contains_key(NO_PROJECT) {
        projects.push((NO_PROJECT, "No project", i64::MIN));
    }

    let mut items = Vec::new();
    for (id, title, _) in projects {
        let threads = groups.remove(id).unwrap_or_default();
        let collapsed = input.collapsed.contains(id);
        items.push(Item::Project {
            key: id.to_owned(),
            title: title.to_owned(),
            collapsed,
            count: threads.len(),
        });
        if collapsed {
            continue;
        }
        if threads.is_empty() {
            items.push(Item::Note {
                key: format!("{id}.empty"),
                text: "No threads yet".into(),
            });
            continue;
        }
        let shown = input
            .settled_shown
            .get(id)
            .copied()
            .unwrap_or(SETTLED_INITIAL_COUNT);
        let settled_total = threads
            .iter()
            .filter(|t| t.section == Section::Settled)
            .count();
        let mut settled_seen = 0;
        let mut last_section = None;
        for entry in threads {
            if entry.section == Section::Settled {
                settled_seen += 1;
                if settled_seen > shown {
                    continue;
                }
            }
            if last_section != Some(entry.section)
                && matches!(entry.section, Section::Snoozed | Section::Settled)
            {
                items.push(Item::Divider {
                    key: format!("{id}.{:?}", entry.section).to_lowercase(),
                    label: if entry.section == Section::Snoozed {
                        "Snoozed"
                    } else {
                        "Settled"
                    },
                });
            }
            last_section = Some(entry.section);
            items.push(Item::Thread {
                entry,
                detail: None,
            });
        }
        if settled_total > shown {
            items.push(Item::ShowMore {
                project: id.to_owned(),
                hidden: settled_total - shown,
            });
        } else if let Some(shelf) = input.older.get(id).filter(|s| s.count > 0 || s.loading) {
            items.push(Item::ShowOlder {
                project: id.to_owned(),
                count: shelf.count,
                loading: shelf.loading,
            });
        }
    }
    items
}

/// The cursor below a project's oldest listed settled thread, when its whole settled shelf shows.
pub fn older_cursor(items: &[Item], project: &str) -> Option<(i64, String)> {
    items
        .iter()
        .filter_map(|item| match item {
            Item::Thread { entry, .. }
                if entry.section == Section::Settled
                    && entry.project_id.as_deref().unwrap_or(NO_PROJECT) == project =>
            {
                Some((entry.settled_ms?, entry.id.clone()))
            }
            _ => None,
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
}

pub fn title_matches(title: &str, query: &str) -> bool {
    title.to_lowercase().contains(&query.trim().to_lowercase())
}

/// Search results: title matches first (newest activity), then server message matches.
pub fn build_search(
    threads: Vec<ThreadEntry>,
    project_titles: &HashMap<String, String>,
    query: &str,
    message_matches: &[(String, String)],
) -> Vec<Item> {
    let project_title = |entry: &ThreadEntry| {
        entry
            .project_id
            .as_ref()
            .and_then(|id| project_titles.get(id))
            .cloned()
            .unwrap_or_else(|| "No project".into())
    };
    let mut by_id: HashMap<String, ThreadEntry> =
        threads.into_iter().map(|t| (t.id.clone(), t)).collect();
    let mut titles: Vec<ThreadEntry> = by_id
        .values()
        .filter(|t| title_matches(&t.title, query))
        .cloned()
        .collect();
    titles.sort_by(|a, b| {
        b.activity_ms
            .cmp(&a.activity_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut items = Vec::new();
    if !titles.is_empty() {
        items.push(Item::Divider {
            key: "search.titles".into(),
            label: "Threads",
        });
    }
    for entry in titles {
        by_id.remove(&entry.id);
        let detail = Some(project_title(&entry));
        items.push(Item::Thread { entry, detail });
    }
    let mut messages = Vec::new();
    for (thread_id, snippet) in message_matches {
        if let Some(entry) = by_id.remove(thread_id) {
            messages.push(Item::Thread {
                entry,
                detail: Some(snippet.clone()),
            });
        }
    }
    if !messages.is_empty() {
        items.push(Item::Divider {
            key: "search.messages".into(),
            label: "Messages",
        });
        items.extend(messages);
    }
    if items.is_empty() {
        items.push(Item::Note {
            key: "search.empty".into(),
            text: format!("No threads match \u{201c}{}\u{201d}", query.trim()),
        });
    }
    items
}

/// Archived threads, newest archive first, each with its project name.
pub fn build_archived(rows: &[Value], project_titles: &HashMap<String, String>) -> Vec<Item> {
    let mut entries: Vec<(i64, ThreadEntry)> = rows
        .iter()
        .filter_map(|row| {
            let entry = ThreadEntry::from_row(row, now_ms())?;
            Some((time(row, "archivedAt").unwrap_or(0), entry))
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    let mut items = vec![Item::Divider {
        key: "archived".into(),
        label: "Archived",
    }];
    if entries.is_empty() {
        items.push(Item::Note {
            key: "archived.empty".into(),
            text: "No archived threads".into(),
        });
    }
    items.extend(entries.into_iter().map(|(_, entry)| {
        let detail = entry
            .project_id
            .as_ref()
            .and_then(|id| project_titles.get(id).cloned());
        Item::Thread { entry, detail }
    }));
    items
}

/// Short relative time for a row: `now`, `5m`, `3h`, `2d`, `4w`, then a date.
pub fn relative_time(ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - ms).max(0) / 60_000;
    match minutes {
        0 => "now".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", minutes / 60),
        1440..=10079 => format!("{}d", minutes / 1440),
        10080..=50399 => format!("{}w", minutes / 10080),
        _ => DateTime::<Utc>::from_timestamp_millis(ms)
            .map(|time| time.with_timezone(&Local).format("%b %-d").to_string())
            .unwrap_or_default(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnoozePreset {
    Hour,
    Tomorrow,
    NextWeek,
}

impl SnoozePreset {
    pub const ALL: [Self; 3] = [Self::Hour, Self::Tomorrow, Self::NextWeek];

    pub fn key(self) -> &'static str {
        match self {
            Self::Hour => "snooze-hour",
            Self::Tomorrow => "snooze-tomorrow",
            Self::NextWeek => "snooze-next-week",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hour => "Snooze 1 hour",
            Self::Tomorrow => "Snooze until tomorrow",
            Self::NextWeek => "Snooze until next week",
        }
    }

    /// Wake time: an hour from now, tomorrow 9:00, or next Monday 9:00 (local time).
    pub fn wake_at(self, now: DateTime<Local>) -> DateTime<Local> {
        let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default();
        let at_nine = |days: i64| {
            let date = now.date_naive() + Duration::days(days);
            Local
                .from_local_datetime(&date.and_time(nine))
                .earliest()
                .unwrap_or(now + Duration::days(days))
        };
        match self {
            Self::Hour => now + Duration::hours(1),
            Self::Tomorrow => at_nine(1),
            Self::NextWeek => at_nine(7 - i64::from(now.weekday().num_days_from_monday())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const T0: &str = "2026-12-09T10:00:00.000Z";
    const T1: &str = "2026-12-09T11:00:00.000Z";
    const T2: &str = "2026-12-09T12:00:00.000Z";

    fn row(extra: Value) -> Value {
        let mut base = json!({
            "id": "t", "projectId": "p", "title": "T", "status": "idle", "latestRunId": null,
            "pendingRuntimeRequest": null, "hasActionableProposedPlan": false,
            "interactionMode": "default", "updatedAt": T0, "createdAt": T0,
            "lineage": {"rootThreadId": "t"}, "archivedAt": null, "settledOverride": null,
            "settledAt": null, "deletedAt": null,
        });
        for (key, value) in extra.as_object().unwrap() {
            base[key] = value.clone();
        }
        base
    }

    #[test]
    fn status_derivation_table() {
        use ThreadStatus::*;
        let run = |status: &str| json!({"latestRunId": "r", "status": status});
        let cases = [
            ("new thread", json!({}), Ready),
            (
                "approval",
                json!({"latestRunId": "r", "status": "waiting",
                    "pendingRuntimeRequest": {"id": "q", "kind": "command", "createdAt": T0}}),
                Approval,
            ),
            (
                "user input",
                json!({"latestRunId": "r", "status": "waiting",
                    "pendingRuntimeRequest": {"id": "q", "kind": "user_input", "createdAt": T0}}),
                Input,
            ),
            (
                "needs user action",
                json!({"pendingBackgroundTasks": [{"kind": "command", "needsUserAction": true}]}),
                Input,
            ),
            ("guest", json!({"pendingGuestMessageCount": 2}), Request),
            ("running", run("running"), Working),
            ("queued", run("queued"), Working),
            ("preparing", run("preparing"), Preparing),
            (
                "activity run wins",
                json!({"latestRunId": "r", "status": "completed", "activityRunStatus": "running"}),
                Working,
            ),
            (
                "blocked on wait",
                json!({"latestRunId": "r", "status": "running", "blockedOnThreadWait": true}),
                Waiting,
            ),
            (
                "background subagent parks idle",
                json!({"latestRunId": "r", "status": "completed",
                    "pendingBackgroundTasks": [{"kind": "subagent"}]}),
                Waiting,
            ),
            ("failed unseen", run("failed"), Failed),
            (
                "failed seen",
                json!({"latestRunId": "r", "status": "failed", "latestRunCompletedAt": T1,
                    "lastVisitedAt": T2}),
                Ready,
            ),
            (
                "usage limit",
                json!({"latestRunId": "r", "status": "failed", "lastErrorClass": "usage_limit"}),
                Limited,
            ),
            (
                "unread completion",
                json!({"latestRunId": "r", "status": "completed", "latestRunCompletedAt": T2,
                    "lastVisitedAt": T1}),
                Completed,
            ),
            (
                "read completion",
                json!({"latestRunId": "r", "status": "completed", "latestRunCompletedAt": T1,
                    "lastVisitedAt": T2}),
                Ready,
            ),
            (
                "never visited is not unread",
                json!({"latestRunId": "r", "status": "completed", "latestRunCompletedAt": T1}),
                Ready,
            ),
            (
                "interrupted is not unread",
                json!({"latestRunId": "r", "status": "interrupted", "latestRunCompletedAt": T2,
                    "lastVisitedAt": T1}),
                Ready,
            ),
            (
                "plan ready",
                json!({"latestRunId": "r", "status": "completed", "interactionMode": "plan",
                    "hasActionableProposedPlan": true}),
                PlanReady,
            ),
        ];
        for (name, extra, expected) in cases {
            assert_eq!(thread_status(&row(extra)), expected, "{name}");
        }
    }

    fn entry(id: &str, extra: Value) -> ThreadEntry {
        let mut extra = extra;
        extra["id"] = json!(id);
        ThreadEntry::from_row(&row(extra), parse_ms(T1).unwrap()).unwrap()
    }

    #[test]
    fn sort_pins_first_then_activity_then_snoozed_then_settled() {
        let mut threads = vec![
            entry("old", json!({"latestUserMessageAt": T0})),
            entry(
                "settled-new",
                json!({"settledOverride": "settled", "settledAt": T2}),
            ),
            entry("pin-b", json!({"pinnedAt": T0, "pinOrderKey": "b"})),
            entry("new", json!({"latestUserMessageAt": T2})),
            entry("snoozed", json!({"snoozedUntil": T2})),
            entry(
                "settled-old",
                json!({"settledOverride": "settled", "settledAt": T0}),
            ),
            entry("pin-a", json!({"pinnedAt": T2, "pinOrderKey": "a"})),
            entry(
                "woke",
                json!({"snoozedUntil": T0, "latestUserMessageAt": T1}),
            ),
        ];
        threads.sort_by(compare);
        let ids: Vec<&str> = threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "pin-a",
                "pin-b",
                "new",
                "woke",
                "old",
                "snoozed",
                "settled-new",
                "settled-old"
            ]
        );
    }

    #[test]
    fn hidden_rows_are_not_listed() {
        let now = parse_ms(T1).unwrap();
        let subagent = row(json!({"lineage": {"relationshipToParent": "subagent"}}));
        let side = row(json!({"lineage": {"sideChat": true}}));
        let deleted = row(json!({"deletedAt": T0}));
        for hidden in [subagent, side, deleted] {
            assert!(ThreadEntry::from_row(&hidden, now).is_none());
        }
    }

    #[test]
    fn tree_groups_collapses_and_pages_settled() {
        let projects = vec![
            Project {
                id: "p",
                title: "Alpha",
                created_ms: 0,
            },
            Project {
                id: "q",
                title: "Beta",
                created_ms: 1,
            },
        ];
        let mut threads: Vec<ThreadEntry> = (0..12)
            .map(|i| {
                entry(
                    &format!("s{i:02}"),
                    json!({"settledOverride": "settled", "settledAt": T0}),
                )
            })
            .collect();
        threads.push(entry("orphan", json!({"projectId": "gone"})));
        let collapsed = HashSet::new();
        let shown = HashMap::new();
        let older = HashMap::new();
        let items = build_tree(TreeInput {
            projects,
            threads,
            collapsed: &collapsed,
            settled_shown: &shown,
            older: &older,
        });
        let threads_in = |items: &[Item]| items.iter().filter_map(Item::thread_id).count();
        assert_eq!(threads_in(&items), 11);
        assert!(matches!(&items[0], Item::Project { key, count: 12, .. } if key == "p"));
        assert!(items.contains(&Item::ShowMore {
            project: "p".into(),
            hidden: 2
        }));
        assert!(matches!(
            items
                .iter()
                .find(|i| matches!(i, Item::Project { key, .. } if key == "q")),
            Some(Item::Project { count: 0, .. })
        ));
        assert!(matches!(items.last(), Some(Item::Thread { entry, .. }) if entry.id == "orphan"));
        assert_eq!(
            older_cursor(&items, "p"),
            Some((parse_ms(T0).unwrap(), "s09".into()))
        );
    }

    #[test]
    fn search_prefers_titles_then_messages_without_duplicates() {
        let threads = vec![
            entry("a", json!({"title": "Fix login bug"})),
            entry("b", json!({"title": "Refactor"})),
            entry("c", json!({"title": "Other"})),
        ];
        let titles = HashMap::from([("p".to_string(), "Alpha".to_string())]);
        let items = build_search(
            threads,
            &titles,
            "LOGIN",
            &[
                ("a".into(), "dup".into()),
                ("b".into(), "login flow".into()),
            ],
        );
        let ids: Vec<&str> = items.iter().filter_map(Item::thread_id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!(matches!(&items[1], Item::Thread { detail: Some(d), .. } if d == "Alpha"));
        assert!(matches!(&items[3], Item::Thread { detail: Some(d), .. } if d == "login flow"));
    }

    #[test]
    fn snooze_presets_land_in_the_future() {
        let now = Local.with_ymd_and_hms(2026, 12, 9, 22, 30, 0).unwrap();
        assert_eq!(SnoozePreset::Hour.wake_at(now), now + Duration::hours(1));
        let tomorrow = SnoozePreset::Tomorrow.wake_at(now);
        assert_eq!(
            (tomorrow.day(), tomorrow.format("%H:%M").to_string()),
            (10, "09:00".into())
        );
        let monday = SnoozePreset::NextWeek.wake_at(now);
        assert_eq!((monday.weekday(), monday.day()), (chrono::Weekday::Mon, 14));
    }
}
