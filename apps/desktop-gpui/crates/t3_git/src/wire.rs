//! Wire payloads (`packages/contracts/src/git.ts`, `worktreeSetup.ts`) and the stream reducers.

use serde_json::{Map, Value, json};

use crate::status::StackedAction;

/// `git.runStackedAction` input.
#[derive(Clone, Debug, Default)]
pub struct StackedInput {
    pub cwd: String,
    pub commit_message: Option<String>,
    pub feature_branch: bool,
    pub expected_branch: Option<String>,
    pub file_paths: Option<Vec<String>>,
    pub thread_id: Option<String>,
}

pub fn run_stacked_action(action_id: &str, action: StackedAction, input: &StackedInput) -> Value {
    let mut payload = Map::new();
    payload.insert("actionId".into(), action_id.into());
    payload.insert("cwd".into(), input.cwd.clone().into());
    payload.insert("action".into(), action.wire().into());
    if let Some(message) = input
        .commit_message
        .as_ref()
        .filter(|m| !m.trim().is_empty())
    {
        payload.insert("commitMessage".into(), message.trim().into());
    }
    if input.feature_branch {
        payload.insert("featureBranch".into(), true.into());
    }
    if let Some(branch) = &input.expected_branch {
        payload.insert("expectedBranch".into(), branch.clone().into());
    }
    if let Some(paths) = input.file_paths.as_ref().filter(|p| !p.is_empty()) {
        payload.insert("filePaths".into(), json!(paths));
    }
    if let Some(thread) = &input.thread_id {
        payload.insert("threadId".into(), thread.clone().into());
    }
    Value::Object(payload)
}

/// The `workspaceStrategy` of `orchestration.launchThread` for a new thread.
pub fn workspace_strategy(new_worktree: bool, branch: Option<&str>) -> Value {
    match (new_worktree, branch) {
        (true, Some(base)) => json!({"type": "worktree", "baseRef": base}),
        (_, Some(branch)) => json!({"type": "root", "branch": branch}),
        (_, None) => json!({"type": "root"}),
    }
}

/// `thread.metadata.update` moving a thread to `branch` (and keeping or changing its worktree).
pub fn thread_branch_update(thread_id: &str, branch: &str, worktree_path: Option<&str>) -> Value {
    json!({
        "type": "thread.metadata.update",
        "threadId": thread_id,
        "branch": branch,
        "worktreePath": worktree_path,
    })
}

/// One entry of `vcs.listRefs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref {
    pub name: String,
    pub is_remote: bool,
    pub remote_name: Option<String>,
    pub current: bool,
    pub is_default: bool,
    pub worktree_path: Option<String>,
}

impl Ref {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            name: value["name"].as_str()?.to_owned(),
            is_remote: value["isRemote"].as_bool().unwrap_or(false),
            remote_name: value["remoteName"].as_str().map(str::to_owned),
            current: value["current"].as_bool().unwrap_or(false),
            is_default: value["isDefault"].as_bool().unwrap_or(false),
            worktree_path: value["worktreePath"].as_str().map(str::to_owned),
        })
    }
}

/// Refs from a `vcs.listRefs` answer; remote `origin/x` refs with a local `x` are dropped
/// (`dedupeRemoteBranchesWithLocalMatches`).
pub fn parse_refs(result: &Value) -> Vec<Ref> {
    let refs: Vec<Ref> = result["refs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Ref::parse)
        .collect();
    let locals: std::collections::HashSet<&str> = refs
        .iter()
        .filter(|r| !r.is_remote)
        .map(|r| r.name.as_str())
        .collect();
    refs.iter()
        .filter(|r| {
            !(r.is_remote
                && r.remote_name.as_deref() == Some("origin")
                && locals.contains(crate::status::local_name_for_remote(&r.name, None).as_str()))
        })
        .cloned()
        .collect()
}

/// Live state of one `git.runStackedAction` stream (`vcsAction.ts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub label: Option<String>,
    phase_label: Option<String>,
    pub hook: Option<String>,
    pub output: Option<String>,
}

/// What a finished stream ended with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished {
        title: String,
        description: Option<String>,
        /// The change request the action created or found.
        pr_url: Option<String>,
        created_pr: bool,
        created_branch: Option<String>,
    },
    Failed(String),
}

impl Progress {
    pub fn labelled(label: impl Into<String>) -> Self {
        Self {
            label: Some(label.into()),
            ..Self::default()
        }
    }

    /// Applies one `GitActionProgressEvent`; returns the outcome on the last event.
    pub fn apply(&mut self, event: &Value) -> Option<Outcome> {
        match event["kind"].as_str()? {
            "phase_started" => {
                let label = event["label"].as_str().map(str::to_owned);
                self.label.clone_from(&label);
                self.phase_label = label;
                self.hook = None;
                self.output = None;
            }
            "hook_started" => {
                let hook = event["hookName"].as_str().unwrap_or("hook").to_owned();
                self.label = Some(format!("Running {hook}..."));
                self.hook = Some(hook);
                self.output = None;
            }
            "hook_output" => self.output = event["text"].as_str().map(str::to_owned),
            "hook_finished" => {
                self.label.clone_from(&self.phase_label);
                self.hook = None;
                self.output = None;
            }
            "action_finished" => {
                let result = &event["result"];
                let pr = &result["pr"];
                let created_pr = pr["status"] == "created";
                let found_pr = created_pr || pr["status"] == "opened_existing";
                let branch = &result["branch"];
                return Some(Outcome::Finished {
                    title: result["toast"]["title"]
                        .as_str()
                        .unwrap_or("Done")
                        .to_owned(),
                    description: result["toast"]["description"].as_str().map(str::to_owned),
                    pr_url: pr["url"]
                        .as_str()
                        .filter(|_| found_pr)
                        .map(str::to_owned)
                        .or_else(|| match &result["toast"]["cta"] {
                            cta if cta["kind"] == "open_pr" => {
                                cta["url"].as_str().map(str::to_owned)
                            }
                            _ => None,
                        }),
                    created_pr,
                    created_branch: (branch["status"] == "created")
                        .then(|| branch["name"].as_str().map(str::to_owned))
                        .flatten(),
                });
            }
            "action_failed" => {
                return Some(Outcome::Failed(
                    event["message"]
                        .as_str()
                        .unwrap_or("Source control action failed.")
                        .to_owned(),
                ));
            }
            _ => {}
        }
        None
    }

    /// The status line: the server's phase label, or a starting line before the first phase.
    pub fn status(&self) -> String {
        self.label
            .clone()
            .filter(|label| label != "Running source control action")
            .unwrap_or_else(|| "Starting source control action...".into())
    }
}

/// One stage of a `WorktreeSetupSnapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupStage {
    pub id: String,
    pub status: String,
    pub detail: Option<String>,
    pub tail: Vec<String>,
}

impl SetupStage {
    /// `worktreeSetupStageLabel`.
    pub fn label(&self) -> &str {
        match self.id.as_str() {
            "fetch" => "Fetch base branch",
            "checkout" => "Check out files",
            "submodules" => "Init submodules",
            "setup-script" => "Run setup script",
            "agent" => "Start agent",
            other => other,
        }
    }
}

/// `WorktreeSetupSnapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupSnapshot {
    pub thread_id: String,
    pub phase: String,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
    pub worktree_path: Option<String>,
    pub setup_script: Option<String>,
    pub stages: Vec<SetupStage>,
    pub error: Option<String>,
}

impl SetupSnapshot {
    /// One `subscribeWorktreeSetup` item; `null` (no setup for the thread) gives `None`.
    pub fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        Some(Self {
            thread_id: text("threadId")?,
            phase: text("phase")?,
            branch: text("branch"),
            base_ref: text("baseRef"),
            worktree_path: text("worktreePath"),
            setup_script: value["setupScript"]["name"].as_str().map(str::to_owned),
            stages: value["stages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|stage| {
                    Some(SetupStage {
                        id: stage["id"].as_str()?.to_owned(),
                        status: stage["status"].as_str().unwrap_or("pending").to_owned(),
                        detail: stage["detail"].as_str().map(str::to_owned),
                        tail: stage["tail"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect(),
                    })
                })
                .collect(),
            error: text("error"),
        })
    }

    fn script_failed(&self) -> bool {
        self.stages.iter().any(|stage| stage.status == "failed")
    }

    /// The card's header (`headerLabel` in `WorktreeSetupCard.tsx`).
    pub fn title(&self) -> &'static str {
        match self.phase.as_str() {
            "running" => "Setting up worktree…",
            "done" if self.script_failed() => "Worktree ready, setup script failed",
            "done" => "Worktree ready",
            "failed" => "Worktree setup failed",
            _ => "Worktree setup cancelled",
        }
    }

    /// Whether the card shows: while it runs, and when it ended badly.
    pub fn visible(&self) -> bool {
        self.phase != "done" || self.script_failed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacked_action_payload_matches_the_contract() {
        let payload = run_stacked_action(
            "a1",
            StackedAction::Commit,
            &StackedInput {
                cwd: "/repo".into(),
                commit_message: Some("  fix it ".into()),
                feature_branch: true,
                expected_branch: Some("main".into()),
                file_paths: Some(vec!["a.rs".into()]),
                thread_id: Some("t1".into()),
            },
        );
        assert_eq!(
            payload,
            json!({"actionId": "a1", "cwd": "/repo", "action": "commit", "commitMessage": "fix it",
                   "featureBranch": true, "expectedBranch": "main", "filePaths": ["a.rs"],
                   "threadId": "t1"})
        );
        let bare = run_stacked_action(
            "a2",
            StackedAction::Push,
            &StackedInput {
                cwd: "/repo".into(),
                commit_message: Some("   ".into()),
                file_paths: Some(vec![]),
                ..Default::default()
            },
        );
        assert_eq!(
            bare,
            json!({"actionId": "a2", "cwd": "/repo", "action": "push"})
        );
    }

    #[test]
    fn launch_strategy_follows_the_mode() {
        assert_eq!(
            workspace_strategy(true, Some("main")),
            json!({"type": "worktree", "baseRef": "main"})
        );
        assert_eq!(
            workspace_strategy(false, Some("feat")),
            json!({"type": "root", "branch": "feat"})
        );
        assert_eq!(workspace_strategy(true, None), json!({"type": "root"}));
    }

    #[test]
    fn progress_reduces_events_to_a_label_and_an_outcome() {
        let mut progress = Progress::default();
        assert_eq!(progress.status(), "Starting source control action...");
        progress
            .apply(&json!({"kind": "phase_started", "phase": "commit", "label": "Committing..."}));
        progress.apply(&json!({"kind": "hook_started", "hookName": "pre-commit"}));
        progress.apply(&json!({"kind": "hook_output", "hookName": "pre-commit", "stream": "stdout", "text": "lint ok"}));
        assert_eq!(progress.status(), "Running pre-commit...");
        assert_eq!(progress.output.as_deref(), Some("lint ok"));
        progress.apply(&json!({"kind": "hook_finished", "hookName": "pre-commit"}));
        assert_eq!(progress.status(), "Committing...");
        let outcome = progress.apply(&json!({"kind": "action_finished", "result": {
            "branch": {"status": "created", "name": "feat/x"},
            "pr": {"status": "created", "url": "https://example.com/pr/1"},
            "toast": {"title": "Created PR", "cta": {"kind": "none"}}}}));
        assert_eq!(
            outcome,
            Some(Outcome::Finished {
                title: "Created PR".into(),
                description: None,
                pr_url: Some("https://example.com/pr/1".into()),
                created_pr: true,
                created_branch: Some("feat/x".into()),
            })
        );
        assert_eq!(
            Progress::default().apply(&json!({"kind": "action_failed", "message": "hook failed"})),
            Some(Outcome::Failed("hook failed".into()))
        );
    }

    #[test]
    fn refs_drop_remote_duplicates_of_local_branches() {
        let refs = parse_refs(&json!({"refs": [
            {"name": "main", "current": true, "isDefault": true, "worktreePath": null},
            {"name": "origin/main", "isRemote": true, "remoteName": "origin", "current": false, "isDefault": false, "worktreePath": null},
            {"name": "origin/other", "isRemote": true, "remoteName": "origin", "current": false, "isDefault": false, "worktreePath": null},
        ]}));
        assert_eq!(
            refs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["main", "origin/other"]
        );
    }

    #[test]
    fn setup_snapshot_titles() {
        let snapshot = SetupSnapshot::parse(&json!({
            "threadId": "t1", "phase": "done", "branch": "t3/1", "baseRef": "main",
            "worktreePath": "/w", "setupScript": null, "error": null,
            "stages": [{"id": "setup-script", "status": "failed", "tail": ["boom"]}],
        }))
        .unwrap();
        assert_eq!(snapshot.title(), "Worktree ready, setup script failed");
        assert!(snapshot.visible());
        assert!(SetupSnapshot::parse(&Value::Null).is_none());
    }
}
