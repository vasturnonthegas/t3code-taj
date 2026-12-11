//! `orchestration.subscribeShell` reducer: projects and their threads.
//!
//! Ports `packages/client-runtime/src/state/shellReducer.ts` (row rules) and the batch handling
//! of `applyLocked` in `packages/client-runtime/src/state/shell.ts`. Rows are mutated in place;
//! a delta touches only its own row.

use crate::{Keyed, SyncStatus};
use serde_json::Value;
use std::collections::HashSet;
use t3_contracts::types::{
    OrchestrationProjectShell, OrchestrationV2OlderSettledThreads,
    OrchestrationV2ShellStreamItem as Item,
    OrchestrationV2ShellStreamItemThreadUpdatedLocation as Location,
    OrchestrationV2SubscribeShellInput, OrchestrationV2ThreadShell,
    OrchestrationV2ThreadShellPatch,
};

const KNOWN_KINDS: &[&str] = &[
    "synchronized",
    "snapshot-required",
    "cursor",
    "snapshot",
    "project.updated",
    "project.removed",
    "thread.updated",
    "thread.patched",
    "thread.removed",
];

/// Decodes one shell stream item. `Ok(None)` is a kind this client does not know; it is skipped
/// like `applyShellStreamEvent`'s `default` branch (`shellReducer.ts:221-222,324-325`). A known
/// kind that does not decode is an error: the caller treats it as a stream defect.
pub fn decode_item(value: Value) -> Result<Option<Item>, String> {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match kind.as_str() {
        "snapshot" if value.get("idTable") == Some(&Value::Bool(true)) => {
            Err("shell snapshot uses a compact id table".into())
        }
        kind if KNOWN_KINDS.contains(&kind) => serde_json::from_value(value)
            .map(Some)
            .map_err(|e| format!("undecodable shell item `{kind}`: {e}")),
        _ => Ok(None),
    }
}

/// Index full snapshots before taking the reader's lock. Only identity reconciliation needs
/// the previous snapshot.
pub(crate) enum PreparedItem {
    Snapshot {
        projects: Keyed<OrchestrationProjectShell>,
        threads: Keyed<OrchestrationV2ThreadShell>,
        archived_threads: Keyed<OrchestrationV2ThreadShell>,
        older_settled: Option<OrchestrationV2OlderSettledThreads>,
        schema_version: i64,
        sequence: i64,
        roots: Option<Vec<String>>,
    },
    Other(Item),
}

impl From<Item> for PreparedItem {
    fn from(item: Item) -> Self {
        match item {
            Item::Snapshot {
                snapshot,
                resolved_repository_identity_roots,
                ..
            } => Self::Snapshot {
                projects: Keyed::from_vec(snapshot.projects),
                threads: Keyed::from_vec(snapshot.threads),
                archived_threads: Keyed::from_vec(snapshot.archived_threads),
                older_settled: snapshot.older_settled,
                schema_version: snapshot.schema_version,
                sequence: snapshot.snapshot_sequence,
                roots: resolved_repository_identity_roots,
            },
            item => Self::Other(item),
        }
    }
}

/// What the sync driver must do after a batch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShellOutcome {
    pub changed: bool,
    /// Drop the cursor and resubscribe for an authoritative snapshot.
    pub reload: bool,
}

#[derive(Debug)]
pub struct ShellState {
    pub projects: Keyed<OrchestrationProjectShell>,
    /// Active threads, in server order.
    pub threads: Keyed<OrchestrationV2ThreadShell>,
    pub archived_threads: Keyed<OrchestrationV2ThreadShell>,
    pub older_settled: Option<OrchestrationV2OlderSettledThreads>,
    pub schema_version: i64,
    pub status: SyncStatus,
    pub error: Option<String>,
    sequence: Option<i64>,
    awaiting_completion: bool,
    allow_through_sequence: bool,
    received_authoritative: bool,
    origin_valid: bool,
}

impl Default for ShellState {
    fn default() -> Self {
        ShellState {
            projects: Keyed::default(),
            threads: Keyed::default(),
            archived_threads: Keyed::default(),
            older_settled: None,
            schema_version: 0,
            status: SyncStatus::Empty,
            error: None,
            sequence: None,
            awaiting_completion: false,
            allow_through_sequence: false,
            received_authoritative: false,
            origin_valid: false,
        }
    }
}

impl ShellState {
    /// An attempt is open and has not sent its completion marker yet.
    pub fn awaiting_completion(&self) -> bool {
        self.awaiting_completion
    }

    pub fn has_snapshot(&self) -> bool {
        self.sequence.is_some()
    }

    /// The shell cursor (`snapshotSequence`); `None` before the first snapshot.
    pub fn snapshot_sequence(&self) -> Option<i64> {
        self.sequence
    }

    pub fn threads_for_project<'a>(
        &'a self,
        project_id: &'a str,
    ) -> impl Iterator<Item = &'a OrchestrationV2ThreadShell> + 'a {
        self.threads
            .iter()
            .filter(move |t| t.project_id == project_id)
    }

    /// Starts a subscription attempt and returns its input. Rows held from an earlier snapshot
    /// resume from their cursor (`shell.ts:1180-1195`); a reload or a first open asks for a
    /// snapshot. Expanded frames only (D14): `compactShell`/`compactIds` are never sent.
    pub fn begin_attempt(&mut self) -> (OrchestrationV2SubscribeShellInput, bool) {
        let resume = self.origin_valid.then_some(self.sequence).flatten();
        self.awaiting_completion = true;
        self.received_authoritative = false;
        self.allow_through_sequence = resume.is_some();
        let mut changed = self.set_status(self.synchronizing_status());
        changed |= self.error.take().is_some();
        let input = OrchestrationV2SubscribeShellInput {
            accept_shell_deltas: Some(true),
            after_sequence: resume,
            compact_ids: None,
            compact_shell: None,
            http_snapshot_fallback: None,
            known_project_identities: None,
            omit_idle_subagents: None,
            omit_older_settled: None,
            request_completion_marker: Some(true),
        };
        (input, changed)
    }

    /// The connection dropped: rows stay, marked stale (`shell.ts` `setDisconnected`).
    pub fn disconnected(&mut self) -> bool {
        self.awaiting_completion = false;
        let status = if self.has_snapshot() {
            SyncStatus::Stale
        } else {
            SyncStatus::Empty
        };
        self.set_status(status)
    }

    pub fn stream_error(&mut self, message: String) -> bool {
        self.awaiting_completion = false;
        let status = if self.has_snapshot() {
            SyncStatus::Stale
        } else {
            SyncStatus::Empty
        };
        let changed = self.error.as_deref() != Some(&message) || self.status != status;
        self.error = Some(message);
        self.status = status;
        changed
    }

    /// The next attempt must not resume from the held cursor (`shell.ts:676-682`).
    pub fn invalidate_cursor(&mut self) {
        self.origin_valid = false;
    }

    /// Applies one batch of items in order (`shell.ts:509-706`).
    pub fn apply(&mut self, items: Vec<Item>) -> ShellOutcome {
        self.apply_prepared(items.into_iter().map(PreparedItem::from))
    }

    pub(crate) fn apply_prepared(
        &mut self,
        items: impl IntoIterator<Item = PreparedItem>,
    ) -> ShellOutcome {
        let mut outcome = ShellOutcome::default();
        let mut deltas: Vec<Item> = Vec::new();
        let mut snapshot_required = false;
        for item in items {
            match item {
                PreparedItem::Other(Item::SnapshotRequired) => {
                    snapshot_required = true;
                    deltas.clear();
                    break;
                }
                PreparedItem::Other(Item::Synchronized { through_sequence }) => {
                    outcome.changed |= self.flush(&mut deltas, &mut snapshot_required);
                    if snapshot_required {
                        break;
                    }
                    let Some(sequence) = self.sequence else {
                        // A completion marker with no snapshot would leave status stuck.
                        snapshot_required = true;
                        continue;
                    };
                    let was_waiting = std::mem::replace(&mut self.awaiting_completion, false);
                    if let Some(through) = through_sequence
                        && was_waiting
                        && self.allow_through_sequence
                        && !self.received_authoritative
                        && through > sequence
                    {
                        self.sequence = Some(through);
                        outcome.changed = true;
                    }
                    outcome.changed |= self.set_status(SyncStatus::Live);
                    outcome.changed |= self.error.take().is_some();
                }
                PreparedItem::Snapshot {
                    mut projects,
                    threads,
                    archived_threads,
                    older_settled,
                    schema_version,
                    sequence,
                    roots,
                } => {
                    outcome.changed |= self.flush(&mut deltas, &mut snapshot_required);
                    if snapshot_required {
                        break;
                    }
                    if let Some(roots) = &roots
                        && self.has_snapshot()
                    {
                        self.enrich(projects, roots);
                    } else {
                        for i in 0..projects.len() {
                            let project = projects.at_mut(i);
                            retain_repository_identity(self.projects.get(&project.id), project);
                        }
                        self.projects = projects;
                        self.threads = threads;
                        self.archived_threads = archived_threads;
                        self.older_settled = older_settled;
                        self.schema_version = schema_version;
                        self.sequence = Some(sequence);
                        // With no previous rows, TS displays even an enrichment snapshot,
                        // but only an authoritative snapshot establishes a resume cursor.
                        if roots.is_none() {
                            self.received_authoritative = true;
                            self.origin_valid = true;
                        }
                    }
                    self.status = self.synchronizing_status();
                    self.error = None;
                    outcome.changed = true;
                }
                PreparedItem::Other(delta) => deltas.push(delta),
            }
        }
        outcome.changed |= self.flush(&mut deltas, &mut snapshot_required);
        if snapshot_required {
            self.origin_valid = false;
            outcome.reload = true;
        }
        outcome
    }

    fn synchronizing_status(&self) -> SyncStatus {
        if self.awaiting_completion {
            SyncStatus::Synchronizing
        } else {
            SyncStatus::Live
        }
    }

    fn set_status(&mut self, status: SyncStatus) -> bool {
        std::mem::replace(&mut self.status, status) != status
    }

    /// Metadata-only refresh: identities only, structure and cursor untouched
    /// (`shellReducer.ts:86-109`; wire-protocol.md §4.2).
    fn enrich(&mut self, projects: Keyed<OrchestrationProjectShell>, roots: &[String]) {
        let resolved: HashSet<&str> = roots.iter().map(String::as_str).collect();
        for candidate in projects.into_vec() {
            let Some(project) = self.projects.get_mut(&candidate.id) else {
                continue;
            };
            if project.workspace_root != candidate.workspace_root {
                continue;
            }
            if resolved.contains(project.workspace_root.as_str())
                || (is_null(&project.repository_identity)
                    && !is_null(&candidate.repository_identity))
            {
                project.repository_identity = candidate.repository_identity;
            }
        }
    }

    /// Applies buffered deltas as one batch (`applyShellStreamEventsWithStatus`,
    /// `shellReducer.ts:256-343`). A patch for a thread the snapshot lacks discards the whole
    /// batch and requests a snapshot (`shell.ts:530-535`).
    fn flush(&mut self, deltas: &mut Vec<Item>, snapshot_required: &mut bool) -> bool {
        if deltas.is_empty() {
            return false;
        }
        let batch = std::mem::take(deltas);
        let Some(start) = self.sequence else {
            return false;
        };
        if self.missing_patch_target(&batch, start) {
            *snapshot_required = true;
            return false;
        }
        let mut sequence = start;
        for delta in batch {
            let Some(at) = delta_sequence(&delta) else {
                continue;
            };
            if at <= sequence {
                continue;
            }
            match delta {
                Item::Cursor { .. } => {}
                Item::ProjectUpdated { mut project, .. } => {
                    retain_repository_identity(self.projects.get(&project.id), &mut project);
                    self.projects.upsert(project);
                }
                Item::ProjectRemoved { project_id, .. } => {
                    self.projects.remove(&project_id);
                }
                Item::ThreadUpdated {
                    location, thread, ..
                } => {
                    self.archived_threads.remove(&thread.id);
                    match location {
                        Location::Active => {
                            self.threads.upsert(thread);
                        }
                        Location::Archive => {
                            self.threads.remove(&thread.id);
                        }
                    }
                }
                Item::ThreadPatched {
                    location,
                    patch,
                    thread_id,
                    ..
                } => {
                    self.archived_threads.remove(&thread_id);
                    match location {
                        Location::Active => {
                            if let Some(row) = self.threads.get_mut(&thread_id) {
                                apply_thread_patch(row, &patch);
                            }
                        }
                        Location::Archive => {
                            self.threads.remove(&thread_id);
                        }
                    }
                }
                Item::ThreadRemoved { thread_id, .. } => {
                    self.threads.remove(&thread_id);
                    self.archived_threads.remove(&thread_id);
                }
                Item::Synchronized { .. } | Item::SnapshotRequired | Item::Snapshot { .. } => {
                    unreachable!("not a delta")
                }
            }
            sequence = at;
        }
        if sequence == start {
            return false;
        }
        self.sequence = Some(sequence);
        self.status = self.synchronizing_status();
        self.error = None;
        true
    }

    fn missing_patch_target(&self, batch: &[Item], start: i64) -> bool {
        let mut added: HashSet<&str> = HashSet::new();
        let mut removed: HashSet<&str> = HashSet::new();
        let mut sequence = start;
        for delta in batch {
            let Some(at) = delta_sequence(delta) else {
                continue;
            };
            if at <= sequence {
                continue;
            }
            match delta {
                Item::ThreadUpdated {
                    location: Location::Active,
                    thread,
                    ..
                } => {
                    added.insert(&thread.id);
                    removed.remove(thread.id.as_str());
                }
                Item::ThreadUpdated { thread, .. } => {
                    removed.insert(&thread.id);
                    added.remove(thread.id.as_str());
                }
                Item::ThreadPatched {
                    location: Location::Active,
                    thread_id,
                    ..
                } => {
                    let held = added.contains(thread_id.as_str())
                        || (self.threads.get(thread_id).is_some()
                            && !removed.contains(thread_id.as_str()));
                    if !held {
                        return true;
                    }
                }
                Item::ThreadPatched { thread_id, .. } | Item::ThreadRemoved { thread_id, .. } => {
                    removed.insert(thread_id);
                    added.remove(thread_id.as_str());
                }
                _ => {}
            }
            sequence = at;
        }
        false
    }
}

fn delta_sequence(item: &Item) -> Option<i64> {
    match item {
        Item::Cursor { sequence }
        | Item::ProjectUpdated { sequence, .. }
        | Item::ProjectRemoved { sequence, .. }
        | Item::ThreadUpdated { sequence, .. }
        | Item::ThreadPatched { sequence, .. }
        | Item::ThreadRemoved { sequence, .. } => Some(*sequence),
        Item::Synchronized { .. } | Item::SnapshotRequired | Item::Snapshot { .. } => None,
    }
}

fn is_null<T>(value: &Option<Option<T>>) -> bool {
    !matches!(value, Some(Some(_)))
}

/// Enrichment is async, so a project mutation can arrive with a null identity the client
/// already resolved for the same root (`retainRepositoryIdentity`, `shellReducer.ts:51-63`).
fn retain_repository_identity(
    previous: Option<&OrchestrationProjectShell>,
    next: &mut OrchestrationProjectShell,
) {
    if let Some(previous) = previous
        && is_null(&next.repository_identity)
        && !is_null(&previous.repository_identity)
        && previous.workspace_root == next.workspace_root
    {
        next.repository_identity = previous.repository_identity.clone();
    }
}

/// Present patch keys replace the row's fields (`applyShellStreamThreadPatch`,
/// `shellReducer.ts:124-137`). Goes through JSON so every patchable field is covered without a
/// hand-kept list; the cost is one row, not the shell.
fn apply_thread_patch(
    row: &mut OrchestrationV2ThreadShell,
    patch: &OrchestrationV2ThreadShellPatch,
) {
    let Ok(Value::Object(fields)) = serde_json::to_value(patch) else {
        return;
    };
    if fields.is_empty() {
        return;
    }
    let Ok(Value::Object(mut merged)) = serde_json::to_value(&*row) else {
        return;
    };
    merged.extend(fields);
    if let Ok(patched) = serde_json::from_value(Value::Object(merged)) {
        *row = patched;
    }
}
