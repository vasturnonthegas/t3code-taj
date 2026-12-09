//! Applies `orchestration.subscribeShell` items to the project and active-thread lists.

use serde_json::Value;

use crate::{ProjectId, ProjectSummary, ThreadId, ThreadSummary};

/// Returns true when the lists changed.
pub fn apply_shell_item(
    projects: &mut Vec<ProjectSummary>,
    threads: &mut Vec<ThreadSummary>,
    item: &Value,
) -> bool {
    let active = item.get("location").and_then(Value::as_str) != Some("archive");
    match item.get("kind").and_then(Value::as_str) {
        // A metadata-only refresh: it carries repository identities for projects already held.
        Some("snapshot") if item.get("resolvedRepositoryIdentityRoots").is_some() => {
            let mut changed = false;
            for fresh in rows(&item["snapshot"]["projects"]) {
                let held = projects.iter_mut().find(|p| {
                    fresh["id"] == p.id.0.as_str()
                        && fresh["workspaceRoot"] == p.row["workspaceRoot"]
                });
                if let Some(held) = held
                    && held.row.get("repositoryIdentity") != fresh.get("repositoryIdentity")
                    && let Some(row) = held.row.as_object_mut()
                {
                    let identity = fresh
                        .get("repositoryIdentity")
                        .cloned()
                        .unwrap_or(Value::Null);
                    row.insert("repositoryIdentity".into(), identity);
                    changed = true;
                }
            }
            changed
        }
        Some("snapshot") => {
            let snapshot = &item["snapshot"];
            *projects = rows(&snapshot["projects"]).filter_map(project).collect();
            *threads = rows(&snapshot["threads"]).filter_map(thread).collect();
            true
        }
        Some("project.updated") => project(&item["project"]).is_some_and(|row| {
            upsert(projects, row, |p| &p.id);
            true
        }),
        Some("project.removed") => remove(projects, &item["projectId"], |p| &p.id.0),
        Some("thread.updated") => match thread(&item["thread"]) {
            Some(row) if active => {
                upsert(threads, row, |t| &t.id);
                true
            }
            Some(row) => remove(threads, &Value::String(row.id.0), |t| &t.id.0),
            None => false,
        },
        Some("thread.removed") if active => remove(threads, &item["threadId"], |t| &t.id.0),
        _ => false,
    }
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn project(row: &Value) -> Option<ProjectSummary> {
    Some(ProjectSummary {
        id: ProjectId(text(row, "id")?),
        title: text(row, "title").unwrap_or_default(),
        row: row.clone(),
    })
}

fn thread(row: &Value) -> Option<ThreadSummary> {
    Some(ThreadSummary {
        id: ThreadId(text(row, "id")?),
        project_id: text(row, "projectId").map(ProjectId),
        title: text(row, "title").unwrap_or_default(),
        row: row.clone(),
    })
}

fn upsert<T, K: PartialEq>(list: &mut Vec<T>, row: T, key: impl Fn(&T) -> &K) {
    match list.iter().position(|existing| key(existing) == key(&row)) {
        Some(index) => list[index] = row,
        None => list.insert(0, row),
    }
}

fn remove<T>(list: &mut Vec<T>, id: &Value, key: impl Fn(&T) -> &String) -> bool {
    let Some(id) = id.as_str() else { return false };
    let before = list.len();
    list.retain(|row| key(row).as_str() != id);
    list.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids<T>(list: &[T], key: impl Fn(&T) -> &str) -> Vec<&str> {
        list.iter().map(key).collect()
    }

    #[test]
    fn snapshot_then_deltas_keep_lists_current() {
        let (mut projects, mut threads) = (Vec::new(), Vec::new());
        let mut apply = |item: Value| apply_shell_item(&mut projects, &mut threads, &item);
        assert!(apply(json!({"kind": "snapshot", "snapshot": {
            "snapshotSequence": 1,
            "projects": [{"id": "p1", "title": "One", "workspaceRoot": "/one"}],
            "threads": [{"id": "t1", "projectId": "p1", "title": "First"}],
            "archivedThreads": [{"id": "t0", "projectId": "p1", "title": "Old"}],
        }})));
        assert!(apply(
            json!({"kind": "project.updated", "sequence": 2, "project": {"id": "p2", "title": "Two"}})
        ));
        assert!(apply(
            json!({"kind": "thread.updated", "sequence": 3, "location": "active",
            "thread": {"id": "t2", "projectId": "p2", "title": "Second"}})
        ));
        assert!(apply(
            json!({"kind": "thread.updated", "sequence": 4, "location": "active",
            "thread": {"id": "t1", "projectId": "p1", "title": "Renamed"}})
        ));
        assert!(!apply(json!({"kind": "synchronized"})));
        assert!(!apply(json!({"kind": "cursor", "sequence": 5})));
        assert!(apply(
            json!({"kind": "snapshot", "resolvedRepositoryIdentityRoots": ["/one"],
            "snapshot": {"snapshotSequence": 1, "threads": [], "projects": [
                {"id": "p1", "title": "One", "workspaceRoot": "/one", "repositoryIdentity": {"name": "one"}},
                {"id": "p9", "title": "Unknown", "workspaceRoot": "/nine"},
            ]}})
        ));
        drop(apply);
        assert_eq!(
            projects[1].row["repositoryIdentity"],
            json!({"name": "one"})
        );
        assert_eq!(ids(&projects, |p| &p.id.0), ["p2", "p1"]);
        assert_eq!(ids(&threads, |t| &t.id.0), ["t2", "t1"]);
        assert_eq!(threads[1].title, "Renamed");
        assert_eq!(threads[0].project_id, Some(ProjectId("p2".into())));

        let mut apply = |item: Value| apply_shell_item(&mut projects, &mut threads, &item);
        assert!(apply(
            json!({"kind": "thread.updated", "sequence": 6, "location": "archive",
            "thread": {"id": "t2", "projectId": "p2", "title": "Second"}})
        ));
        assert!(!apply(
            json!({"kind": "thread.removed", "sequence": 7, "location": "archive", "threadId": "t1"})
        ));
        assert!(apply(
            json!({"kind": "thread.removed", "sequence": 8, "location": "active", "threadId": "t1"})
        ));
        assert!(apply(
            json!({"kind": "project.removed", "sequence": 9, "projectId": "p1"})
        ));
        drop(apply);
        assert!(threads.is_empty());
        assert_eq!(ids(&projects, |p| &p.id.0), ["p2"]);
    }
}
