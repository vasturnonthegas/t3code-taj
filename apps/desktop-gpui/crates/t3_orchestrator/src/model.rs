//! Pure reads of server config and shell rows for the orchestrator view.

use serde_json::{Value, json};
use t3_state::{ProjectSummary, ThreadSummary};
use t3_ui::Tone;

/// Provider drivers that may host the orchestrator (`GlobalOrchestratorService` `HOST_DRIVERS`).
const HOST_DRIVERS: [&str; 2] = ["claudeAgent", "codex"];

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn settings(config: &Value) -> &Value {
    config.get("settings").unwrap_or(&Value::Null)
}

/// `settings.orchestrator.threadId`.
pub fn pointer(config: &Value) -> Option<String> {
    text(&settings(config)["orchestrator"], "threadId").map(str::to_owned)
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostModel {
    pub slug: String,
    pub name: String,
}

/// A Claude or Codex instance that can host the orchestrator.
#[derive(Clone, Debug, PartialEq)]
pub struct HostChoice {
    pub instance_id: String,
    pub display_name: String,
    pub account: Option<String>,
    pub ready: bool,
    pub models: Vec<HostModel>,
    pub default_model: Option<String>,
}

pub fn host_choices(config: &Value) -> Vec<HostChoice> {
    config
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("enabled") == Some(&Value::Bool(true)))
        .filter(|p| text(p, "driver").is_some_and(|d| HOST_DRIVERS.contains(&d)))
        .filter_map(|p| {
            let instance_id = text(p, "instanceId")?.to_owned();
            let list = p.get("models").and_then(Value::as_array)?;
            let models: Vec<_> = list
                .iter()
                .filter_map(|m| {
                    Some(HostModel {
                        slug: text(m, "slug")?.to_owned(),
                        name: text(m, "name").or(text(m, "slug"))?.to_owned(),
                    })
                })
                .collect();
            if models.is_empty() {
                return None;
            }
            let default_model = list
                .iter()
                .find(|m| m.get("isDefault") == Some(&Value::Bool(true)))
                .and_then(|m| text(m, "slug"))
                .or(models.first().map(|m| m.slug.as_str()))
                .map(str::to_owned);
            let auth = p.get("auth").unwrap_or(&Value::Null);
            Some(HostChoice {
                display_name: text(p, "displayName").unwrap_or(&instance_id).to_owned(),
                account: text(auth, "email")
                    .or(text(auth, "label"))
                    .map(str::to_owned),
                ready: text(p, "status") == Some("ready"),
                models,
                default_model,
                instance_id,
            })
        })
        .collect()
}

/// The first ready host (else the first host) and its default model.
pub fn initial_host(hosts: &[HostChoice]) -> Option<(String, String)> {
    let host = hosts.iter().find(|h| h.ready).or(hosts.first())?;
    Some((host.instance_id.clone(), host.default_model.clone()?))
}

pub fn ensure_payload(instance_id: &str, model: &str, runtime_mode: &str) -> Value {
    json!({
        "runtimeMode": runtime_mode,
        "modelSelection": {"instanceId": instance_id, "model": model},
    })
}

/// The `server.updateSettings` payload that forgets the orchestrator; its thread stays.
pub fn remove_payload() -> Value {
    json!({"patch": {"orchestrator": {"threadId": null}}})
}

fn model_label(config: &Value, selection: &Value) -> Option<String> {
    let instance = text(selection, "instanceId")?;
    let model = text(selection, "model")?;
    let provider = config
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|p| text(p, "instanceId") == Some(instance));
    let display = provider
        .and_then(|p| text(p, "displayName"))
        .unwrap_or(instance);
    let name = provider
        .and_then(|p| p.get("models")?.as_array())
        .into_iter()
        .flatten()
        .find(|m| text(m, "slug") == Some(model))
        .and_then(|m| text(m, "name"))
        .unwrap_or(model);
    Some(format!("{display} · {name}"))
}

/// The hint under the composer (design decision 4: worker setting, else the target project's
/// default, else the server default).
pub fn worker_hint(config: &Value) -> String {
    let worker = &settings(config)["orchestrator"]["workerModelSelection"];
    match model_label(config, worker) {
        Some(label) => format!("Workers default to {label}"),
        None => match model_label(config, &settings(config)["defaultModelSelection"]) {
            Some(label) => format!("Workers default to each project's model, else {label}"),
            None => "Workers default to each project's model".into(),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    NeedsInput,
    Running,
    Failed,
    Stopped,
    Done,
    NotStarted,
}

impl SessionStatus {
    pub fn from_row(row: &Value) -> Self {
        if row
            .get("pendingRuntimeRequest")
            .is_some_and(|r| !r.is_null())
        {
            return Self::NeedsInput;
        }
        if row.get("activeRunId").is_some_and(|r| !r.is_null()) {
            return Self::Running;
        }
        match text(row, "status").unwrap_or("idle") {
            "queued" | "preparing" | "starting" | "running" | "waiting" => Self::Running,
            "failed" => Self::Failed,
            "interrupted" | "cancelled" => Self::Stopped,
            _ if row.get("latestRunId").is_some_and(|r| !r.is_null()) => Self::Done,
            _ => Self::NotStarted,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs you",
            Self::Running => "Running",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Done => "Done",
            Self::NotStarted => "Not started",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::NeedsInput => "needsInput",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Done => "done",
            Self::NotStarted => "notStarted",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::NeedsInput => Tone::Warning,
            Self::Running => Tone::Info,
            Self::Failed => Tone::Error,
            Self::Done => Tone::Success,
            Self::Stopped | Self::NotStarted => Tone::Neutral,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::NeedsInput => 0,
            Self::Running => 1,
            Self::Failed => 2,
            _ => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub project: String,
    pub provider: String,
    pub status: SessionStatus,
    updated_at: String,
}

/// Active threads `orchestrator` watches, those needing the owner first, then running, then
/// the rest; newest change first within each.
pub fn sessions(
    orchestrator: &str,
    threads: &[ThreadSummary],
    projects: &[ProjectSummary],
    config: Option<&Value>,
) -> Vec<Session> {
    let providers = config
        .and_then(|c| c.get("providers"))
        .and_then(Value::as_array);
    let mut list: Vec<_> = threads
        .iter()
        .filter(|t| {
            t.row
                .get("watchers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|w| text(w, "threadId") == Some(orchestrator))
        })
        .map(|t| {
            let instance = text(&t.row, "providerInstanceId").unwrap_or_default();
            let provider = providers
                .into_iter()
                .flatten()
                .find(|p| text(p, "instanceId") == Some(instance))
                .and_then(|p| text(p, "displayName"))
                .unwrap_or(instance);
            Session {
                id: t.id.0.clone(),
                title: t.title.clone(),
                project: t
                    .project_id
                    .as_ref()
                    .and_then(|id| projects.iter().find(|p| &p.id == id))
                    .map(|p| p.title.clone())
                    .unwrap_or_default(),
                provider: provider.to_owned(),
                status: SessionStatus::from_row(&t.row),
                updated_at: text(&t.row, "updatedAt").unwrap_or_default().to_owned(),
            }
        })
        .collect();
    list.sort_by(|a, b| {
        a.status
            .rank()
            .cmp(&b.status.rank())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    list
}

/// A `thread_watch` wake as one line: what happened to which session, and its tone.
pub fn wake_line(title: &str, status: &str) -> (String, &'static str, Tone) {
    let (verb, label, tone) = match status {
        "completed" => ("finished", "Completed", Tone::Success),
        "failed" => ("failed", "Failed", Tone::Error),
        "interrupted" => ("was stopped", "Stopped", Tone::Neutral),
        "question" => ("has a question", "Needs you", Tone::Warning),
        "approval" => ("needs an approval", "Needs you", Tone::Warning),
        _ => ("changed", "Updated", Tone::Neutral),
    };
    (format!("Session “{title}” {verb}"), label, tone)
}

/// The quoted title in a wake summary (`"Title" finished its turn`), for sessions no longer listed.
pub fn summary_title(summary: &str) -> Option<&str> {
    let rest = summary.strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_state::{ProjectId, ThreadId};

    fn thread(id: &str, extra: Value) -> ThreadSummary {
        let mut row = json!({"id": id, "title": id, "projectId": "p1", "status": "idle",
            "latestRunId": null, "activeRunId": null, "pendingRuntimeRequest": null,
            "providerInstanceId": "replay", "updatedAt": "2026-12-09T10:00:00.000Z"});
        for (key, value) in extra.as_object().into_iter().flatten() {
            row[key] = value.clone();
        }
        ThreadSummary {
            id: ThreadId(id.into()),
            project_id: Some(ProjectId("p1".into())),
            title: id.into(),
            row,
        }
    }

    #[test]
    fn sessions_are_watched_threads_ordered_by_attention() {
        let watched = json!([{"threadId": "orc", "since": "2026-12-09T09:00:00.000Z"}]);
        let threads = [
            thread(
                "done",
                json!({"watchers": watched, "status": "completed", "latestRunId": "r1"}),
            ),
            thread("other", json!({"status": "running", "activeRunId": "r2"})),
            thread(
                "busy",
                json!({"watchers": watched, "status": "running", "activeRunId": "r3"}),
            ),
            thread(
                "asks",
                json!({"watchers": watched, "status": "running", "activeRunId": "r4",
                    "pendingRuntimeRequest": {"id": "q", "kind": "user_input"}}),
            ),
        ];
        let projects = [ProjectSummary {
            id: ProjectId("p1".into()),
            title: "Scratch app".into(),
            row: json!({}),
        }];
        let config =
            json!({"providers": [{"instanceId": "replay", "displayName": "Replay (dev)"}]});
        let list = sessions("orc", &threads, &projects, Some(&config));
        let order: Vec<_> = list.iter().map(|s| (s.id.as_str(), s.status)).collect();
        assert_eq!(
            order,
            [
                ("asks", SessionStatus::NeedsInput),
                ("busy", SessionStatus::Running),
                ("done", SessionStatus::Done),
            ]
        );
        assert_eq!(list[0].project, "Scratch app");
        assert_eq!(list[0].provider, "Replay (dev)");
    }

    #[test]
    fn hosts_are_enabled_claude_and_codex_instances() {
        let config = json!({"providers": [
            {"instanceId": "codex", "driver": "codex", "enabled": true, "status": "error",
                "displayName": "Codex", "models": [{"slug": "gpt", "name": "GPT"}]},
            {"instanceId": "claude", "driver": "claudeAgent", "enabled": true, "status": "ready",
                "displayName": "Claude", "auth": {"status": "authenticated", "email": "me@x.dev"},
                "models": [{"slug": "opus", "name": "Opus"},
                    {"slug": "haiku", "name": "Haiku", "isDefault": true}]},
            {"instanceId": "cursor", "driver": "cursor", "enabled": true, "status": "ready",
                "models": [{"slug": "c", "name": "C"}]},
            {"instanceId": "off", "driver": "codex", "enabled": false,
                "models": [{"slug": "gpt", "name": "GPT"}]},
        ]});
        let hosts = host_choices(&config);
        let ids: Vec<_> = hosts.iter().map(|h| h.instance_id.as_str()).collect();
        assert_eq!(ids, ["codex", "claude"]);
        assert_eq!(hosts[1].account.as_deref(), Some("me@x.dev"));
        assert_eq!(
            initial_host(&hosts),
            Some(("claude".into(), "haiku".into()))
        );
    }

    #[test]
    fn worker_hint_prefers_the_worker_setting() {
        let providers = json!([{"instanceId": "claude", "displayName": "Claude",
            "models": [{"slug": "haiku", "name": "Haiku"}]}]);
        let config = json!({"providers": providers, "settings": {"orchestrator":
            {"threadId": "orc", "workerModelSelection": {"instanceId": "claude", "model": "haiku"}}}});
        assert_eq!(worker_hint(&config), "Workers default to Claude · Haiku");
        assert_eq!(pointer(&config).as_deref(), Some("orc"));
        let config = json!({"providers": providers, "settings": {"orchestrator":
            {"threadId": null, "workerModelSelection": null}}});
        assert_eq!(
            worker_hint(&config),
            "Workers default to each project's model"
        );
        assert_eq!(pointer(&config), None);
    }

    #[test]
    fn wake_summaries_read_as_one_line() {
        assert_eq!(
            summary_title("\"Say hello\" finished its turn"),
            Some("Say hello")
        );
        assert_eq!(
            wake_line("Say hello", "completed").0,
            "Session “Say hello” finished"
        );
        assert_eq!(wake_line("X", "approval").1, "Needs you");
    }
}
