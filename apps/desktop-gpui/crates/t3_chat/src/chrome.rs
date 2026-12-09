//! What the thread chrome shows, derived from the thread shell row (`OrchestrationV2ThreadShell`)
//! and the server config. Pure, so it is tested without a window.

use gpui_kit::SharedString;
use serde_json::Value;
use t3_state::{ProjectSummary, ThreadId};
use t3_ui::{IconName, Tone};

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderNotice {
    /// Changes when the status or message changes, so a dismissed notice can come back.
    pub key: String,
    pub tone: Tone,
    pub title: SharedString,
    pub message: Option<SharedString>,
}

#[derive(Clone)]
pub struct NowLine {
    pub id: &'static str,
    pub icon: IconName,
    pub title: SharedString,
    pub detail: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadChrome {
    pub thread_id: ThreadId,
    pub title: SharedString,
    pub project: Option<SharedString>,
    /// Run status (`OrchestrationV2ShellThreadStatus`), `idle` when unknown.
    pub status: String,
    pub activity: Option<String>,
    pub last_error: Option<SharedString>,
    pub provider: Option<ProviderNotice>,
    goal: Option<Value>,
    background_tasks: usize,
    running_subagents: u64,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl ThreadChrome {
    pub fn new(
        thread_id: ThreadId,
        shell: &Value,
        projects: &[ProjectSummary],
        server_config: Option<&Value>,
    ) -> Self {
        let project = text(shell, "projectId").and_then(|id| {
            projects
                .iter()
                .find(|project| project.id.0 == id)
                .map(|project| SharedString::from(project.title.clone()))
        });
        let instance = text(shell, "providerInstanceId").or_else(|| {
            shell
                .get("modelSelection")
                .and_then(|selection| text(selection, "instanceId"))
        });
        Self {
            title: text(shell, "title")
                .unwrap_or_else(|| "Untitled thread".into())
                .into(),
            project,
            status: text(shell, "status").unwrap_or_else(|| "idle".into()),
            activity: text(shell, "activityRunStatus"),
            last_error: text(shell, "lastError").map(Into::into),
            provider: instance.and_then(|instance| provider_notice(server_config?, &instance)),
            goal: shell.get("goal").filter(|goal| goal.is_object()).cloned(),
            background_tasks: shell
                .get("pendingBackgroundTasks")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            running_subagents: shell
                .get("runningSubagentCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            thread_id,
        }
    }

    fn working(&self) -> bool {
        matches!(
            self.activity.as_deref().unwrap_or(self.status.as_str()),
            "preparing" | "queued" | "starting" | "running"
        )
    }

    /// Status dot tone and label.
    pub fn status(&self) -> (Tone, &'static str) {
        let status = self.activity.as_deref().unwrap_or(self.status.as_str());
        match status {
            "preparing" | "queued" | "starting" | "running" => (Tone::Info, "Working"),
            "waiting" => (Tone::Warning, "Needs input"),
            "failed" => (Tone::Error, "Failed"),
            "interrupted" | "cancelled" => (Tone::Neutral, "Stopped"),
            "completed" => (Tone::Success, "Done"),
            _ => (Tone::Neutral, "Idle"),
        }
    }

    /// Footer lines in the web's order: work, then the goal (`ThreadNow.tsx`).
    pub fn now_lines(&self) -> Vec<NowLine> {
        let mut lines = Vec::new();
        if self.running_subagents > 0 {
            let n = self.running_subagents;
            lines.push(NowLine {
                id: "chat.now.subagents",
                icon: IconName::Bot,
                title: format!("{n} subagent{} running", if n == 1 { "" } else { "s" }).into(),
                detail: None,
            });
        }
        if self.background_tasks > 0 {
            let n = self.background_tasks;
            lines.push(NowLine {
                id: "chat.now.work",
                icon: IconName::SquareTerminal,
                title: format!("{n} background task{}", if n == 1 { "" } else { "s" }).into(),
                detail: None,
            });
        }
        if let Some(goal) = &self.goal
            && let Some(objective) = text(goal, "objective")
        {
            let status = text(goal, "status").unwrap_or_default();
            let title = match status.as_str() {
                "active" if !self.working() => "Goal set",
                "active" => "Pursuing goal",
                "paused" => "Goal paused",
                "blocked" => "Goal blocked",
                "usage_limited" => "Goal hit a usage limit",
                "budget_limited" => "Goal reached its token budget",
                "complete" => "Goal complete",
                _ => "Goal",
            };
            let usage = goal_usage(goal);
            lines.push(NowLine {
                id: "chat.now.goal",
                icon: IconName::Star,
                title: match usage {
                    Some(usage) => format!("{title} · {usage}").into(),
                    None => title.into(),
                },
                detail: Some(objective.into()),
            });
        }
        lines
    }
}

fn goal_usage(goal: &Value) -> Option<String> {
    let number = |key| goal.get(key).and_then(Value::as_u64).filter(|n| *n > 0);
    let tokens = |n: u64| {
        if n >= 1_000_000 {
            format!("{:.1}M", n as f64 / 1e6)
        } else if n >= 1_000 {
            format!("{:.1}k", n as f64 / 1e3)
        } else {
            n.to_string()
        }
    };
    let mut parts = Vec::new();
    if let Some(used) = number("tokensUsed") {
        parts.push(match number("tokenBudget") {
            Some(budget) => format!("{} / {} tokens", tokens(used), tokens(budget)),
            None => format!("{} tokens", tokens(used)),
        });
    }
    if let Some(seconds) = number("timeUsedSeconds").filter(|s| *s >= 60) {
        parts.push(if seconds >= 3600 {
            format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
        } else {
            format!("{}m", seconds / 60)
        });
    }
    if let Some(checks) = number("checks") {
        parts.push(format!(
            "{checks} check{}",
            if checks == 1 { "" } else { "s" }
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A warning or error for the thread's provider instance (`ProviderStatusBanner.tsx`).
fn provider_notice(config: &Value, instance: &str) -> Option<ProviderNotice> {
    let provider = config
        .get("providers")?
        .as_array()?
        .iter()
        .find(|provider| provider.get("instanceId").and_then(Value::as_str) == Some(instance))?;
    let status = provider.get("status").and_then(Value::as_str)?;
    let tone = match status {
        "warning" => Tone::Warning,
        "error" => Tone::Error,
        _ => return None,
    };
    let name = text(provider, "displayName")
        .or_else(|| text(provider, "driver"))
        .unwrap_or_else(|| instance.to_owned());
    let message = text(provider, "message");
    Some(ProviderNotice {
        key: format!(
            "provider:{instance}:{status}:{}",
            message.as_deref().unwrap_or("")
        ),
        tone,
        title: if tone == Tone::Error {
            format!("{name} is unavailable").into()
        } else {
            format!("{name} needs attention").into()
        },
        message: message.map(Into::into),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use t3_state::ProjectId;

    fn chrome(shell: Value, config: Option<Value>) -> ThreadChrome {
        let projects = [ProjectSummary {
            id: ProjectId("p1".into()),
            title: "Tern".into(),
            row: json!({}),
        }];
        ThreadChrome::new(ThreadId("t1".into()), &shell, &projects, config.as_ref())
    }

    #[test]
    fn header_banner_and_goal_come_from_the_shell() {
        let shell = json!({"title": "Fix it", "projectId": "p1", "status": "running",
            "activityRunStatus": "running", "providerInstanceId": "codex",
            "lastError": "rate limited", "pendingBackgroundTasks": [{}, {}],
            "goal": {"objective": "Ship the timeline", "status": "active",
                "tokensUsed": 12_500, "timeUsedSeconds": 3_720, "checks": 1}});
        let config = json!({"providers": [
            {"instanceId": "claude", "status": "error"},
            {"instanceId": "codex", "status": "warning", "displayName": "Codex",
                "message": "Signed out"}]});
        let chrome = chrome(shell, Some(config));
        assert_eq!(chrome.title.as_ref(), "Fix it");
        assert_eq!(chrome.project.as_deref(), Some("Tern"));
        assert_eq!(chrome.status(), (Tone::Info, "Working"));
        assert_eq!(chrome.last_error.as_deref(), Some("rate limited"));
        let provider = chrome.provider.clone().unwrap();
        assert_eq!(provider.title.as_ref(), "Codex needs attention");
        assert_eq!(provider.tone, Tone::Warning);
        let lines = chrome.now_lines();
        let titles: Vec<_> = lines.iter().map(|line| line.title.as_ref()).collect();
        assert_eq!(
            titles,
            [
                "2 background tasks",
                "Pursuing goal · 12.5k tokens · 1h 2m · 1 check"
            ]
        );
        assert_eq!(lines[1].detail.as_deref(), Some("Ship the timeline"));
    }

    #[test]
    fn an_idle_thread_without_extras_shows_only_its_title() {
        let chrome = chrome(
            json!({"title": "  ", "status": "idle",
            "goal": {"objective": "Wait", "status": "active"}}),
            None,
        );
        assert_eq!(chrome.title.as_ref(), "Untitled thread");
        assert_eq!(chrome.status(), (Tone::Neutral, "Idle"));
        assert!(chrome.provider.is_none() && chrome.last_error.is_none());
        assert_eq!(chrome.now_lines()[0].title.as_ref(), "Goal set");
    }
}
