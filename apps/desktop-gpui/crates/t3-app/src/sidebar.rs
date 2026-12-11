//! The sidebar's flat row model: each project followed by its threads, newest activity first.
//! Rebuilt only when the shell store's version moves; rendering reads the cached rows.

use gpui::SharedString;
use t3_contracts::types::{
    OrchestrationV2RunStatus as Run, OrchestrationV2ShellThreadStatus as Status,
};
use t3_state::ShellState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Working,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    Project {
        id: SharedString,
        title: SharedString,
        threads: usize,
    },
    Thread {
        id: SharedString,
        title: SharedString,
        activity: Activity,
    },
}

fn activity(status: &Status) -> Activity {
    match status {
        Status::Case0(_) => Activity::Idle,
        Status::Case1(run) => match run {
            Run::Preparing | Run::Queued | Run::Starting | Run::Running | Run::Waiting => {
                Activity::Working
            }
            Run::Failed => Activity::Failed,
            _ => Activity::Idle,
        },
    }
}

pub fn build(shell: &ShellState) -> Vec<SidebarRow> {
    let mut rows = Vec::with_capacity(shell.projects.len() + shell.threads.len());
    for project in shell.projects.iter() {
        let mut threads: Vec<_> = shell
            .threads_for_project(&project.id)
            .filter(|t| t.deleted_at.is_none())
            .collect();
        threads.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        rows.push(SidebarRow::Project {
            id: project.id.clone().into(),
            title: project.title.clone().into(),
            threads: threads.len(),
        });
        rows.extend(threads.into_iter().map(|t| SidebarRow::Thread {
            id: t.id.clone().into(),
            title: if t.title.trim().is_empty() {
                "Untitled thread".into()
            } else {
                t.title.clone().into()
            },
            activity: activity(&t.status),
        }));
    }
    rows
}

/// The thread with the most recent activity, for `--open-thread first`.
pub fn newest_thread(shell: &ShellState) -> Option<String> {
    shell
        .threads
        .iter()
        .filter(|t| t.deleted_at.is_none())
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|t| t.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::shell::{project, snapshot, thread};

    fn shell() -> ShellState {
        let mut shell = ShellState::default();
        shell.begin_attempt();
        let item = snapshot(
            vec![project("p1", "Alpha"), project("p2", "Beta")],
            vec![
                thread("t-old", "p1", 1, "idle"),
                thread("t-new", "p1", 9, "running"),
                thread("t-other", "p2", 5, "failed"),
            ],
        );
        shell.apply(vec![item]);
        shell
    }

    #[test]
    fn projects_group_their_threads_newest_first() {
        let rows = build(&shell());
        let shape: Vec<String> = rows
            .iter()
            .map(|r| match r {
                SidebarRow::Project { title, threads, .. } => format!("P {title} {threads}"),
                SidebarRow::Thread { id, activity, .. } => format!("T {id} {activity:?}"),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "P Alpha 2",
                "T t-new Working",
                "T t-old Idle",
                "P Beta 1",
                "T t-other Failed"
            ]
        );
    }

    #[test]
    fn newest_thread_is_the_most_recently_updated() {
        assert_eq!(newest_thread(&shell()).as_deref(), Some("t-new"));
    }
}
