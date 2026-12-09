//! VCS status from `subscribeVcsStatus` and the git action rules ported from the web
//! (`apps/web/src/components/GitActionsControl.logic.ts`, `packages/shared/src/git.ts`).

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
}

/// `VcsStatusResult`: the local part merged with the remote part (zeros until it arrives).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VcsStatus {
    pub is_repo: bool,
    pub provider_kind: Option<String>,
    pub has_primary_remote: bool,
    pub is_default_ref: bool,
    pub ref_name: Option<String>,
    pub has_working_tree_changes: bool,
    pub root_path: Option<String>,
    pub files: Vec<ChangedFile>,
    pub files_omitted: bool,
    pub insertions: u64,
    pub deletions: u64,
    pub branch_changes: Option<(Option<String>, u64, u64)>,
    pub has_upstream: bool,
    pub ahead: u64,
    pub behind: u64,
    pub ahead_of_default: Option<u64>,
    pub pr: Option<ChangeRequest>,
}

fn count(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap_or(0)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

impl VcsStatus {
    /// A full `VcsStatusResult` (e.g. the `vcs.refreshStatus` answer).
    pub fn from_result(value: &Value) -> Self {
        let mut status = Self::default();
        status.set_local(value);
        status.set_remote(value);
        status
    }

    fn set_local(&mut self, local: &Value) {
        let tree = &local["workingTree"];
        self.is_repo = local["isRepo"].as_bool().unwrap_or(true);
        self.provider_kind = local["sourceControlProvider"]["kind"]
            .as_str()
            .map(str::to_owned);
        self.has_primary_remote = local["hasPrimaryRemote"].as_bool().unwrap_or(false);
        self.is_default_ref = local["isDefaultRef"].as_bool().unwrap_or(false);
        self.ref_name = text(local, "refName");
        self.has_working_tree_changes = local["hasWorkingTreeChanges"].as_bool().unwrap_or(false);
        self.root_path = text(tree, "rootPath");
        self.files = tree["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| {
                Some(ChangedFile {
                    path: file["path"].as_str()?.to_owned(),
                    insertions: count(file, "insertions"),
                    deletions: count(file, "deletions"),
                })
            })
            .collect();
        self.files_omitted = tree["filesOmitted"].as_bool().unwrap_or(false);
        self.insertions = count(tree, "insertions");
        self.deletions = count(tree, "deletions");
        let branch = &local["branchChanges"];
        self.branch_changes = branch.is_object().then(|| {
            (
                text(branch, "baseRef"),
                count(branch, "insertions"),
                count(branch, "deletions"),
            )
        });
    }

    fn set_remote(&mut self, remote: &Value) {
        self.has_upstream = remote["hasUpstream"].as_bool().unwrap_or(false);
        self.ahead = count(remote, "aheadCount");
        self.behind = count(remote, "behindCount");
        self.ahead_of_default = remote["aheadOfDefaultCount"].as_u64();
        let pr = &remote["pr"];
        self.pr = pr.is_object().then(|| ChangeRequest {
            number: count(pr, "number"),
            title: text(pr, "title").unwrap_or_default(),
            url: text(pr, "url").unwrap_or_default(),
            state: text(pr, "state").unwrap_or_default(),
        });
    }

    /// Applies one `VcsStatusStreamEvent` (`applyGitStatusStreamEvent`).
    pub fn apply(current: Option<Self>, event: &Value) -> Option<Self> {
        let mut status = current.unwrap_or_else(|| Self {
            is_repo: true,
            ..Self::default()
        });
        match event["_tag"].as_str()? {
            "snapshot" => {
                status = Self::default();
                status.set_local(&event["local"]);
                status.set_remote(&event["remote"]);
            }
            "localUpdated" => status.set_local(&event["local"]),
            "remoteUpdated" => status.set_remote(&event["remote"]),
            _ => return None,
        }
        Some(status)
    }

    fn has_open_pr(&self) -> bool {
        self.pr.as_ref().is_some_and(|pr| pr.state == "open")
    }

    fn default_branch_delta(&self) -> bool {
        self.ahead_of_default.unwrap_or(self.ahead) > 0
    }

    pub fn term(&self) -> Term {
        Term::for_provider(self.provider_kind.as_deref())
    }

    /// Insertions and deletions the Changes row shows, and their base (`None`: uncommitted).
    pub fn changes_totals(&self) -> (u64, u64, Option<String>) {
        match &self.branch_changes {
            Some((base, ins, del)) if *ins > 0 || *del > 0 => (*ins, *del, base.clone()),
            _ if self.insertions > 0 || self.deletions > 0 => {
                (self.insertions, self.deletions, None)
            }
            Some((base, ins, del)) => (*ins, *del, base.clone()),
            None => (self.insertions, self.deletions, None),
        }
    }
}

/// What a provider calls a change request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Term {
    Pr,
    Mr,
}

impl Term {
    pub fn for_provider(kind: Option<&str>) -> Self {
        match kind {
            Some("gitlab") => Self::Mr,
            _ => Self::Pr,
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Pr => "PR",
            Self::Mr => "MR",
        }
    }

    pub fn long(self) -> &'static str {
        match self {
            Self::Pr => "pull request",
            Self::Mr => "merge request",
        }
    }
}

/// `GitStackedAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackedAction {
    Commit,
    Push,
    CreatePr,
    CommitPush,
    CommitPushPr,
}

impl StackedAction {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Push => "push",
            Self::CreatePr => "create_pr",
            Self::CommitPush => "commit_push",
            Self::CommitPushPr => "commit_push_pr",
        }
    }

    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitPush | Self::CommitPushPr)
    }

    /// `requiresDefaultBranchConfirmation`.
    pub fn needs_default_branch_confirmation(self, is_default_ref: bool) -> bool {
        is_default_ref && self != Self::Commit
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickKind {
    Run(StackedAction),
    Pull,
    /// No primary remote: the web opens its publish dialog. Not offered here (see the crate doc).
    Publish,
    Hint(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickAction {
    pub label: String,
    pub kind: QuickKind,
}

impl QuickAction {
    pub fn disabled(&self) -> bool {
        matches!(self.kind, QuickKind::Hint(_))
    }

    fn hint(label: &str, hint: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            kind: QuickKind::Hint(hint.into()),
        }
    }

    fn run(label: impl Into<String>, action: StackedAction) -> Self {
        Self {
            label: label.into(),
            kind: QuickKind::Run(action),
        }
    }
}

/// `resolveQuickAction`.
pub fn quick_action(status: Option<&VcsStatus>, busy: bool) -> QuickAction {
    if busy {
        return QuickAction::hint("Commit", "Git action in progress.");
    }
    let Some(s) = status else {
        return QuickAction::hint("Commit", "Git status is unavailable.");
    };
    let term = s.term();
    let open_pr = s.has_open_pr();
    let ahead = s.ahead > 0;
    let behind = s.behind > 0;
    if s.ref_name.is_none() {
        return QuickAction::hint(
            "Commit",
            format!(
                "Create and checkout a ref before pushing or opening a {}.",
                term.long()
            ),
        );
    }
    if s.has_working_tree_changes {
        if behind || (!s.has_upstream && !s.has_primary_remote) {
            return QuickAction::run("Commit", StackedAction::Commit);
        }
        if open_pr || s.is_default_ref {
            return QuickAction::run("Commit & push", StackedAction::CommitPush);
        }
        return QuickAction::run(
            format!("Commit, push & {}", term.short()),
            StackedAction::CommitPushPr,
        );
    }
    if !s.has_upstream {
        if !s.has_primary_remote {
            return QuickAction {
                label: "Publish repository".into(),
                kind: QuickKind::Publish,
            };
        }
        if !ahead {
            return if open_pr {
                QuickAction::hint("Commit", "Branch is up to date. No action needed.")
            } else {
                QuickAction::hint("Push", "No local commits to push.")
            };
        }
        if open_pr || s.is_default_ref {
            return QuickAction::run("Push", StackedAction::Push);
        }
        return QuickAction::run(
            format!("Push & create {}", term.short()),
            StackedAction::CreatePr,
        );
    }
    if ahead && behind {
        return QuickAction::hint(
            "Sync ref",
            "Branch has diverged from upstream. Rebase/merge first.",
        );
    }
    if behind {
        return QuickAction {
            label: "Pull".into(),
            kind: QuickKind::Pull,
        };
    }
    if ahead {
        if open_pr || s.is_default_ref {
            return QuickAction::run("Push", StackedAction::Push);
        }
        return QuickAction::run(
            format!("Push & create {}", term.short()),
            StackedAction::CreatePr,
        );
    }
    if open_pr {
        return QuickAction::hint("Commit", "Branch is up to date. No action needed.");
    }
    if s.default_branch_delta() && !s.is_default_ref {
        return QuickAction::run(format!("Create {}", term.short()), StackedAction::CreatePr);
    }
    QuickAction::hint("Commit", "Branch is up to date. No action needed.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuId {
    Commit,
    Push,
    Pr,
}

impl MenuId {
    pub fn key(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Push => "push",
            Self::Pr => "pr",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub id: MenuId,
    pub label: String,
    /// Why the item is disabled (`getMenuActionDisabledReason`); `None` when enabled.
    pub disabled_reason: Option<String>,
}

/// `buildMenuItems` with `getMenuActionDisabledReason` folded in.
pub fn menu_items(status: Option<&VcsStatus>, busy: bool) -> Vec<MenuItem> {
    let Some(s) = status else {
        return Vec::new();
    };
    let term = s.term();
    let has_branch = s.ref_name.is_some();
    let behind = s.behind > 0;
    let can_push_without_upstream = s.has_primary_remote && !s.has_upstream;
    let reachable = s.has_upstream || can_push_without_upstream;
    let busy_reason = || busy.then(|| "Git action in progress.".to_owned());

    let commit = MenuItem {
        id: MenuId::Commit,
        label: "Commit".into(),
        disabled_reason: busy_reason().or_else(|| {
            (!s.has_working_tree_changes)
                .then(|| "Worktree is clean. Make changes before committing.".to_owned())
        }),
    };
    if !s.has_primary_remote {
        return vec![commit];
    }
    let push = MenuItem {
        id: MenuId::Push,
        label: "Push".into(),
        disabled_reason: busy_reason().or_else(|| {
            if !has_branch {
                Some("Detached HEAD: check out a branch before pushing.".into())
            } else if behind {
                Some("Branch is behind upstream. Pull/rebase before pushing.".into())
            } else if !reachable {
                Some("Add an \"origin\" remote before pushing.".into())
            } else if s.ahead == 0 {
                Some("No local commits to push.".into())
            } else {
                None
            }
        }),
    };
    if s.has_open_pr() {
        return vec![commit, push];
    }
    let long = term.long();
    let pr = MenuItem {
        id: MenuId::Pr,
        label: format!("Create {}", term.short()),
        disabled_reason: busy_reason().or_else(|| {
            if !has_branch {
                Some(format!(
                    "Detached HEAD: check out a branch before creating a {long}."
                ))
            } else if !reachable {
                Some(format!(
                    "Add an \"origin\" remote before creating a {long}."
                ))
            } else if !s.default_branch_delta() {
                Some(format!("No local commits to include in a {long}."))
            } else if behind {
                Some(format!(
                    "Branch is behind upstream. Pull/rebase before creating a {long}."
                ))
            } else {
                None
            }
        }),
    };
    vec![commit, push, pr]
}

/// Notes under the menu items (detached HEAD, clean and behind).
pub fn menu_notes(status: &VcsStatus) -> Vec<String> {
    let mut notes = Vec::new();
    if status.ref_name.is_none() {
        notes.push(format!(
            "Detached HEAD: create and check out a branch to enable push and {} actions.",
            status.term().long()
        ));
    } else if !status.has_working_tree_changes && status.behind > 0 && status.ahead == 0 {
        notes.push("Behind upstream. Pull/rebase first.".into());
    }
    notes
}

/// `resolveDefaultBranchActionDialogCopy`: title, description, continue label.
pub fn default_branch_copy(
    action: StackedAction,
    branch: &str,
    includes_commit: bool,
    term: Term,
) -> (String, String, String) {
    let (short, long) = (term.short(), term.long());
    let tail =
        "You can continue on this ref or create a feature ref and run the same action there.";
    match (action, includes_commit) {
        (StackedAction::Push | StackedAction::CommitPush, true) => (
            "Commit & push to default ref?".into(),
            format!("This action will commit and push changes on \"{branch}\". {tail}"),
            format!("Commit & push to {branch}"),
        ),
        (StackedAction::Push | StackedAction::CommitPush, false) => (
            "Push to default ref?".into(),
            format!("This action will push local commits on \"{branch}\". {tail}"),
            format!("Push to {branch}"),
        ),
        (_, true) => (
            format!("Commit, push & create {short} from default ref?"),
            format!("This action will commit, push, and create a {long} on \"{branch}\". {tail}"),
            format!("Commit, push & create {short}"),
        ),
        (_, false) => (
            format!("Push & create {short} from default ref?"),
            format!(
                "This action will push local commits and create a {long} on \"{branch}\". {tail}"
            ),
            format!("Push & create {short}"),
        ),
    }
}

/// `resolveFeatureBranchUnavailableReason`: the server names a feature branch from its commit.
pub fn feature_branch_unavailable(
    action: StackedAction,
    branch: &str,
    has_changes: bool,
) -> Option<String> {
    if !has_changes {
        return Some(format!(
            "There are no changes to commit, so a feature branch can't be named. Create a branch yourself or continue on {branch}."
        ));
    }
    matches!(action, StackedAction::Push | StackedAction::CreatePr).then(|| {
        format!(
            "This action doesn't commit your changes, so a feature branch can't be named. Create a branch yourself or continue on {branch}."
        )
    })
}

/// `sanitizeNewRefName`: trims and turns whitespace runs into dashes.
pub fn sanitize_ref_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join("-")
}

/// `deriveLocalBranchNameFromRemoteRef`.
pub fn local_name_for_remote(name: &str, remote: Option<&str>) -> String {
    if let Some(rest) = remote.and_then(|remote| name.strip_prefix(&format!("{remote}/"))) {
        return rest.to_owned();
    }
    match name.find('/') {
        Some(at) if at > 0 && at < name.len() - 1 => name[at + 1..].to_owned(),
        _ => name.to_owned(),
    }
}

/// Counts grouped by thousands, as the web's `formatDiffCount` (`Intl.NumberFormat`, en).
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status(local: Value, remote: Value) -> VcsStatus {
        VcsStatus::apply(
            None,
            &json!({"_tag": "snapshot", "local": local, "remote": remote}),
        )
        .unwrap()
    }

    fn local(branch: Option<&str>, dirty: bool, default: bool) -> Value {
        json!({"isRepo": true, "hasPrimaryRemote": true, "isDefaultRef": default, "refName": branch,
               "hasWorkingTreeChanges": dirty,
               "workingTree": {"files": [], "insertions": 3, "deletions": 1}})
    }

    fn remote(upstream: bool, ahead: u64, behind: u64) -> Value {
        json!({"hasUpstream": upstream, "aheadCount": ahead, "behindCount": behind, "pr": null})
    }

    #[test]
    fn stream_events_merge_local_and_remote_parts() {
        let first = status(local(Some("main"), false, true), Value::Null);
        assert_eq!(first.ahead, 0);
        let remote = VcsStatus::apply(
            Some(first),
            &json!({"_tag": "remoteUpdated", "remote": remote(true, 2, 0)}),
        )
        .unwrap();
        assert_eq!(
            (remote.ahead, remote.ref_name.as_deref()),
            (2, Some("main"))
        );
        let local = VcsStatus::apply(
            Some(remote),
            &json!({"_tag": "localUpdated", "local": local(Some("feat"), true, false)}),
        )
        .unwrap();
        assert_eq!((local.ahead, local.ref_name.as_deref()), (2, Some("feat")));
        assert!(local.has_working_tree_changes);
    }

    #[test]
    fn quick_action_follows_the_web_rules() {
        let label = |s: VcsStatus| quick_action(Some(&s), false).label;
        assert_eq!(
            label(status(local(Some("feat"), true, false), remote(true, 0, 0))),
            "Commit, push & PR"
        );
        assert_eq!(
            label(status(local(Some("main"), true, true), remote(true, 0, 0))),
            "Commit & push"
        );
        assert_eq!(
            label(status(
                local(Some("feat"), false, false),
                remote(false, 1, 0)
            )),
            "Push & create PR"
        );
        assert_eq!(
            label(status(
                local(Some("feat"), false, false),
                remote(true, 0, 2)
            )),
            "Pull"
        );
        assert_eq!(
            label(status(
                local(Some("feat"), false, false),
                remote(true, 1, 1)
            )),
            "Sync ref"
        );
        let mut no_remote = status(local(Some("main"), true, true), Value::Null);
        no_remote.has_primary_remote = false;
        assert_eq!(
            quick_action(Some(&no_remote), false).kind,
            QuickKind::Run(StackedAction::Commit)
        );
        assert!(quick_action(None, false).disabled());
        assert!(quick_action(Some(&no_remote), true).disabled());
        let mut gitlab = status(local(Some("feat"), true, false), remote(true, 0, 0));
        gitlab.provider_kind = Some("gitlab".into());
        assert_eq!(label(gitlab), "Commit, push & MR");
    }

    #[test]
    fn menu_items_explain_why_they_are_disabled() {
        let clean = status(local(Some("feat"), false, false), remote(true, 0, 0));
        let items = menu_items(Some(&clean), false);
        assert_eq!(
            items.iter().map(|i| i.id).collect::<Vec<_>>(),
            [MenuId::Commit, MenuId::Push, MenuId::Pr]
        );
        assert_eq!(
            items[0].disabled_reason.as_deref(),
            Some("Worktree is clean. Make changes before committing.")
        );
        assert_eq!(
            items[1].disabled_reason.as_deref(),
            Some("No local commits to push.")
        );
        let ahead = status(local(Some("feat"), true, false), remote(true, 1, 0));
        assert!(
            menu_items(Some(&ahead), false)
                .iter()
                .all(|i| i.disabled_reason.is_none())
        );
        let mut open_pr = ahead.clone();
        open_pr.pr = Some(ChangeRequest {
            number: 1,
            title: "t".into(),
            url: "u".into(),
            state: "open".into(),
        });
        assert_eq!(menu_items(Some(&open_pr), false).len(), 2);
    }

    #[test]
    fn default_branch_confirmation_and_feature_branch_rules() {
        assert!(StackedAction::CommitPush.needs_default_branch_confirmation(true));
        assert!(!StackedAction::Commit.needs_default_branch_confirmation(true));
        assert!(!StackedAction::Push.needs_default_branch_confirmation(false));
        let (title, _, cont) = default_branch_copy(StackedAction::Push, "main", false, Term::Pr);
        assert_eq!(
            (title.as_str(), cont.as_str()),
            ("Push to default ref?", "Push to main")
        );
        assert!(feature_branch_unavailable(StackedAction::CommitPush, "main", true).is_none());
        assert!(feature_branch_unavailable(StackedAction::Push, "main", true).is_some());
        assert!(feature_branch_unavailable(StackedAction::CommitPush, "main", false).is_some());
    }

    #[test]
    fn ref_names() {
        assert_eq!(sanitize_ref_name("  my new  branch "), "my-new-branch");
        assert_eq!(
            local_name_for_remote("origin/feat/x", Some("origin")),
            "feat/x"
        );
        assert_eq!(local_name_for_remote("upstream/x", None), "x");
        assert_eq!(format_count(1234567), "1,234,567");
        assert_eq!(format_count(999), "999");
    }
}
