//! T1: the branch toolbar and worktree setup card against an in-process fake server. Each test
//! drives the real views with clicks and keys and checks what reaches the wire.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, TestAppContext, Window, base::Root, div, px, size,
};
use serde_json::{Value, json};
use t3_composer::ComposerView;
use t3_git::{GitToolbar, ToolbarTarget, WorktreeSetupView};
use t3_state::{AppState, Route, ThreadId};

mod fake_server {
    use std::collections::HashMap;
    use std::sync::mpsc;

    use futures::{SinkExt as _, StreamExt as _};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    /// Streams that stay open; items pushed for a tag go to its latest request.
    const OPEN_STREAMS: [&str; 5] = [
        "subscribeServerConfig",
        "orchestration.subscribeShell",
        "orchestration.subscribeThread",
        "subscribeVcsStatus",
        "subscribeWorktreeSetup",
    ];

    pub struct Script {
        pub config: Value,
        pub shell: Value,
        /// First items of open streams, by tag.
        pub initial: HashMap<&'static str, Vec<Value>>,
        /// Unary answers by tag (default `{}`); `git.runStackedAction` streams its array then exits.
        pub answers: HashMap<&'static str, Value>,
    }

    pub type Push = tokio::sync::mpsc::UnboundedSender<(&'static str, Value)>;

    pub fn start(script: Script) -> (String, mpsc::Receiver<(String, Value)>, Push) {
        let (requests, received) = mpsc::channel();
        let (push, mut pushed) = tokio::sync::mpsc::unbounded_channel::<(&'static str, Value)>();
        let (addr_tx, addr_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                let (mut http, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(http.read_u8().await.unwrap());
                }
                let body = r#"{"ticket":"t","expiresAt":"2099-01-01T00:00:00.000Z"}"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                http.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let mut open: HashMap<String, Value> = HashMap::new();
                loop {
                    let message = tokio::select! {
                        message = ws.next() => match message {
                            Some(Ok(Message::Text(text))) => serde_json::from_str::<Value>(&text).unwrap(),
                            Some(Ok(_)) => continue,
                            _ => break,
                        },
                        Some((tag, item)) = pushed.recv() => {
                            let Some(id) = open.get(tag) else { continue };
                            let chunk = json!({"_tag": "Chunk", "requestId": id, "values": [item]});
                            ws.send(Message::text(chunk.to_string())).await.unwrap();
                            continue;
                        }
                    };
                    if message["_tag"] != "Request" {
                        continue;
                    }
                    let id = message["id"].clone();
                    let tag = message["tag"].as_str().unwrap_or_default().to_owned();
                    let send = |value: Value| Message::text(value.to_string());
                    if tag == "subscribeServerConfig" {
                        let values = json!([{"version": 1, "type": "snapshot", "config": script.config}]);
                        ws.send(send(json!({"_tag": "Chunk", "requestId": id, "values": values}))).await.unwrap();
                        continue;
                    }
                    if tag == "orchestration.subscribeShell" {
                        let values = json!([{"kind": "snapshot", "snapshot": script.shell}]);
                        ws.send(send(json!({"_tag": "Chunk", "requestId": id, "values": values}))).await.unwrap();
                        continue;
                    }
                    requests.send((tag.clone(), message["payload"].clone())).unwrap();
                    if OPEN_STREAMS.contains(&tag.as_str()) {
                        open.insert(tag.clone(), id.clone());
                        if let Some(values) = script.initial.get(tag.as_str()) {
                            let chunk = json!({"_tag": "Chunk", "requestId": id, "values": values});
                            ws.send(send(chunk)).await.unwrap();
                        }
                        continue;
                    }
                    let answer = script.answers.get(tag.as_str()).cloned().unwrap_or(json!({}));
                    if tag == "git.runStackedAction" {
                        let chunk = json!({"_tag": "Chunk", "requestId": id, "values": answer});
                        ws.send(send(chunk)).await.unwrap();
                        let exit = json!({"_tag": "Exit", "requestId": id, "exit": {"_tag": "Success", "value": null}});
                        ws.send(send(exit)).await.unwrap();
                        continue;
                    }
                    let exit = if answer.get("_failure").is_some() {
                        json!({"_tag": "Exit", "requestId": id, "exit": {"_tag": "Failure",
                               "cause": [{"_tag": "Fail", "error": {"message": answer["_failure"]}}]}})
                    } else {
                        json!({"_tag": "Exit", "requestId": id, "exit": {"_tag": "Success", "value": answer}})
                    };
                    ws.send(send(exit)).await.unwrap();
                }
            });
        });
        (
            format!("http://{}", addr_rx.recv().unwrap()),
            received,
            push,
        )
    }
}

fn config() -> Value {
    json!({
        "providers": [
            {"instanceId": "devReplay", "displayName": "Replay (dev)", "enabled": true, "status": "ready",
             "auth": {"status": "unknown"}, "showInteractionModeToggle": false,
             "supportedRuntimeModes": ["approval-required", "full-access"],
             "models": [{"slug": "showcase", "name": "Showcase", "isDefault": true, "isCustom": false,
                         "capabilities": {"optionDescriptors": []}}]},
        ],
        "settings": {"defaultModelSelection": null, "defaultRuntimeMode": "full-access"},
    })
}

fn shell(worktree: Option<&str>) -> Value {
    json!({
        "snapshotSequence": 1,
        "projects": [{"id": "p1", "title": "Repo", "workspaceRoot": "/repo"}],
        "threads": [{"id": "t1", "projectId": "p1", "title": "Thread", "status": "idle",
                     "branch": "feat", "worktreePath": worktree}],
        "archivedThreads": [],
    })
}

fn local(branch: &str, dirty: bool, default: bool) -> Value {
    json!({"isRepo": true, "hasPrimaryRemote": true, "isDefaultRef": default, "refName": branch,
           "hasWorkingTreeChanges": dirty,
           "workingTree": {"files": [], "insertions": if dirty { 7 } else { 0 }, "deletions": 2}})
}

fn remote(upstream: bool, ahead: u64, behind: u64) -> Value {
    json!({"hasUpstream": upstream, "aheadCount": ahead, "behindCount": behind, "pr": null})
}

fn snapshot(local: Value, remote: Value) -> Value {
    json!({"_tag": "snapshot", "local": local, "remote": remote})
}

fn finished(result: Value) -> Value {
    json!({"kind": "action_finished", "actionId": "x", "cwd": "/repo", "action": "commit", "result": result})
}

struct Host {
    git: Entity<GitToolbar>,
    setup: Entity<WorktreeSetupView>,
    composer: Option<Entity<ComposerView>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.composer.clone())
            .child(self.setup.clone())
            .child(self.git.clone())
    }
}

struct Harness {
    state: Entity<AppState>,
    host: Entity<Host>,
    window: AnyWindowHandle,
    requests: mpsc::Receiver<(String, Value)>,
    push: fake_server::Push,
}

impl Harness {
    fn start(
        cx: &mut TestAppContext,
        draft: bool,
        worktree: Option<&str>,
        initial: HashMap<&'static str, Vec<Value>>,
        answers: HashMap<&'static str, Value>,
    ) -> Self {
        cx.executor().allow_parking();
        let (base, requests, push) = fake_server::start(fake_server::Script {
            config: config(),
            shell: shell(worktree),
            initial,
            answers,
        });
        cx.update(|cx| {
            t3_ui::init(cx);
            t3_composer::init(cx);
        });
        let state = cx.update(t3_state::new_app_state);
        let route = if draft {
            Route::Empty
        } else {
            Route::Thread(ThreadId("t1".into()))
        };
        state.update(cx, |state, cx| {
            state.navigate(route, cx);
            state.connect(
                t3_client::Credentials::bearer(base.parse().unwrap(), "bearer"),
                cx,
            );
        });
        let mut host = None;
        let handle = cx.open_window(size(px(900.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let composer =
                    draft.then(|| cx.new(|cx| ComposerView::new(state.clone(), window, cx)));
                let target = match &composer {
                    Some(composer) => ToolbarTarget::Draft(composer.clone()),
                    None => ToolbarTarget::Thread,
                };
                let git = cx.new(|cx| GitToolbar::new(state.clone(), target, window, cx));
                let setup = cx.new(|cx| WorktreeSetupView::new(state.clone(), cx));
                Host {
                    git,
                    setup,
                    composer,
                }
            });
            host = Some(view.clone());
            Root::new(view, window, cx)
        });
        let harness = Self {
            state,
            host: host.unwrap(),
            window: handle.into(),
            requests,
            push,
        };
        harness.settle(cx, |cx, h| {
            h.state.read(cx).server_config.is_some() && !h.state.read(cx).projects.is_empty()
        });
        if !draft {
            let thread = Some(ThreadId("t1".into()));
            cx.update(|cx| {
                let host = harness.host.read(cx);
                let (git, setup) = (host.git.clone(), host.setup.clone());
                git.update(cx, |git, cx| git.set_thread(thread.clone(), cx));
                setup.update(cx, |setup, cx| setup.set_thread(thread, cx));
            });
        }
        harness
    }

    fn git(&self, cx: &mut TestAppContext) -> Entity<GitToolbar> {
        cx.update(|cx| self.host.read(cx).git.clone())
    }

    fn settle(&self, cx: &mut TestAppContext, done: impl Fn(&mut gpui_kit::App, &Self) -> bool) {
        for _ in 0..2500 {
            cx.run_until_parked();
            if cx.update(|cx| done(cx, self)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("condition never held");
    }

    fn with_window<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = id.to_owned();
        self.with_window(cx, move |window, cx| {
            window.click(SharedString::from(id), cx)
        });
        cx.run_until_parked();
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.with_window(cx, |window, cx| window.input(text, cx));
        cx.run_until_parked();
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        let id = id.to_owned();
        self.with_window(cx, move |window, _| {
            window
                .try_find(SharedString::from(id))
                .and_then(|el| el.label().map(str::to_owned))
        })
    }

    fn wait_label(&self, cx: &mut TestAppContext, id: &str, label: &str) {
        for _ in 0..2500 {
            cx.run_until_parked();
            if self.label(cx, id).as_deref() == Some(label) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{id} never read {label:?}, last {:?}", self.label(cx, id));
    }

    fn exists(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = id.to_owned();
        self.with_window(cx, move |window, _| {
            window.try_find(SharedString::from(id)).is_some()
        })
    }

    /// The next request with `tag`, skipping others.
    fn request(&self, cx: &mut TestAppContext, tag: &str) -> Value {
        for _ in 0..2500 {
            cx.run_until_parked();
            while let Ok((seen, payload)) = self.requests.try_recv() {
                if seen == tag {
                    return payload;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no {tag} request");
    }

    fn push(&self, tag: &'static str, item: Value) {
        self.push.send((tag, item)).unwrap();
    }
}

fn status_stream(item: Value) -> HashMap<&'static str, Vec<Value>> {
    HashMap::from([("subscribeVcsStatus", vec![item])])
}

#[gpui_kit::test]
fn status_branch_and_quick_action_follow_the_stream(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        false,
        Some("/repo/.worktrees/feat"),
        status_stream(snapshot(local("feat", true, false), remote(true, 0, 0))),
        HashMap::new(),
    );
    let subscribed = h.request(cx, "subscribeVcsStatus");
    assert_eq!(
        subscribed,
        json!({"cwd": "/repo/.worktrees/feat", "omitWorkingTreeFiles": true})
    );
    h.wait_label(cx, "git.branch", "feat");
    assert_eq!(
        h.label(cx, "git.status").as_deref(),
        Some("Uncommitted changes")
    );
    assert_eq!(
        h.label(cx, "git.action.quick").as_deref(),
        Some("Commit, push & PR")
    );
    assert!(h.exists(cx, "git.worktree"));

    h.push(
        "subscribeVcsStatus",
        json!({"_tag": "localUpdated", "local": local("feat", false, false)}),
    );
    h.push(
        "subscribeVcsStatus",
        json!({"_tag": "remoteUpdated", "remote": remote(true, 2, 0)}),
    );
    h.wait_label(cx, "git.action.quick", "Push & create PR");
    assert_eq!(h.label(cx, "git.status").as_deref(), Some("2 ahead"));

    // Closing the thread drops the stream.
    let git = h.git(cx);
    git.update(cx, |git, cx| git.set_thread(None, cx));
    cx.run_until_parked();
    assert!(!h.exists(cx, "git.toolbar"));
}

#[gpui_kit::test]
fn commit_sends_the_selected_files_and_message(cx: &mut TestAppContext) {
    let files = json!({"isRepo": true, "hasPrimaryRemote": true, "isDefaultRef": false, "refName": "feat",
        "hasWorkingTreeChanges": true, "hasUpstream": true, "aheadCount": 0, "behindCount": 0, "pr": null,
        "workingTree": {"rootPath": "/repo", "insertions": 5, "deletions": 1, "files": [
            {"path": "src/a.rs", "insertions": 3, "deletions": 1},
            {"path": "src/b.rs", "insertions": 2, "deletions": 0}]}});
    let events = json!([
        {"kind": "action_started", "phases": ["commit"]},
        {"kind": "phase_started", "phase": "commit", "label": "Committing..."},
        finished(json!({"action": "commit", "branch": {"status": "skipped_not_requested"},
            "commit": {"status": "created", "commitSha": "abc", "subject": "Fix a"},
            "push": {"status": "skipped_not_requested"}, "pr": {"status": "skipped_not_requested"},
            "toast": {"title": "Committed abc", "description": "Fix a", "cta": {"kind": "none"}}})),
    ]);
    let h = Harness::start(
        cx,
        false,
        None,
        status_stream(snapshot(local("feat", true, false), remote(true, 0, 0))),
        HashMap::from([
            ("vcs.refreshStatus", files),
            ("git.runStackedAction", events),
        ]),
    );
    h.wait_label(cx, "git.branch", "feat");
    h.click(cx, "git.action.menu");
    assert_eq!(h.request(cx, "vcs.refreshStatus")["omitResult"], true);
    h.click(cx, "git.action.commit");
    assert_eq!(h.request(cx, "vcs.refreshStatus"), json!({"cwd": "/repo"}));
    for _ in 0..2500 {
        cx.run_until_parked();
        if h.exists(cx, "git.commit.edit-files") {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    h.click(cx, "git.commit.edit-files");
    h.click(cx, "git.commit.file.1");
    h.type_text(cx, "Fix a");
    h.click(cx, "git.commit.submit");
    let payload = h.request(cx, "git.runStackedAction");
    assert!(payload["actionId"].as_str().is_some());
    assert_eq!(payload["action"], "commit");
    assert_eq!(payload["commitMessage"], "Fix a");
    assert_eq!(payload["filePaths"], json!(["src/a.rs"]));
    assert_eq!(payload["expectedBranch"], "feat");
    assert_eq!(payload["threadId"], "t1");
    assert!(payload.get("featureBranch").is_none());
    h.wait_label(cx, "git.notice", "Committed abc. Fix a");
    assert!(!h.exists(cx, "git.commit"));
}

#[gpui_kit::test]
fn pushing_the_default_branch_asks_first(cx: &mut TestAppContext) {
    let events = json!([finished(
        json!({"action": "push", "branch": {"status": "skipped_not_requested"},
        "commit": {"status": "skipped_not_requested"}, "push": {"status": "pushed", "branch": "main"},
        "pr": {"status": "skipped_not_requested"},
        "toast": {"title": "Pushed main", "cta": {"kind": "none"}}})
    )]);
    let h = Harness::start(
        cx,
        false,
        None,
        status_stream(snapshot(local("main", false, true), remote(true, 1, 0))),
        HashMap::from([("git.runStackedAction", events)]),
    );
    h.wait_label(cx, "git.action.quick", "Push");
    h.click(cx, "git.action.quick");
    assert!(h.exists(cx, "git.confirm"));
    assert_eq!(
        h.label(cx, "git.confirm.continue").as_deref(),
        Some("Push to main")
    );
    h.click(cx, "git.confirm.abort");
    assert!(!h.exists(cx, "git.confirm"));

    h.click(cx, "git.action.quick");
    h.click(cx, "git.confirm.continue");
    let payload = h.request(cx, "git.runStackedAction");
    assert_eq!(payload["action"], "push");
    assert_eq!(payload["expectedBranch"], "main");
    assert!(payload.get("featureBranch").is_none());
    h.wait_label(cx, "git.notice", "Pushed main");
}

#[gpui_kit::test]
fn create_pr_links_the_result_and_follows_a_created_branch(cx: &mut TestAppContext) {
    let events = json!([finished(json!({"action": "commit_push_pr",
        "branch": {"status": "created", "name": "feature/fix-a"},
        "commit": {"status": "created"}, "push": {"status": "pushed"},
        "pr": {"status": "created", "url": "https://example.invalid/pr/7", "number": 7},
        "toast": {"title": "Created PR #7", "cta": {"kind": "none"}}}))]);
    let h = Harness::start(
        cx,
        false,
        None,
        status_stream(snapshot(local("main", true, true), remote(true, 0, 0))),
        HashMap::from([("git.runStackedAction", events)]),
    );
    h.wait_label(cx, "git.action.quick", "Commit & push");
    h.click(cx, "git.action.quick");
    h.click(cx, "git.confirm.feature-branch");
    let payload = h.request(cx, "git.runStackedAction");
    assert_eq!(payload["action"], "commit_push");
    assert_eq!(payload["featureBranch"], true);
    let command = h.request(cx, "orchestration.dispatchCommand");
    assert_eq!(command["type"], "thread.metadata.update");
    assert_eq!(command["branch"], "feature/fix-a");
    assert_eq!(command["threadId"], "t1");
    h.wait_label(cx, "git.notice", "Created PR");
    assert!(h.exists(cx, "git.notice.open-pr"));
}

#[gpui_kit::test]
fn a_failed_action_shows_the_error_inline(cx: &mut TestAppContext) {
    let events = json!([{"kind": "action_failed", "phase": "push", "message": "remote rejected"}]);
    let h = Harness::start(
        cx,
        false,
        None,
        status_stream(snapshot(local("feat", false, false), remote(true, 1, 0))),
        HashMap::from([("git.runStackedAction", events)]),
    );
    h.wait_label(cx, "git.action.quick", "Push & create PR");
    h.click(cx, "git.action.menu");
    h.click(cx, "git.action.push");
    assert_eq!(h.request(cx, "git.runStackedAction")["action"], "push");
    h.wait_label(cx, "git.notice", "Action failed. remote rejected");
}

#[gpui_kit::test]
fn the_branch_picker_switches_creates_and_resolves_pull_requests(cx: &mut TestAppContext) {
    let refs = json!({"isRepo": true, "hasPrimaryRemote": true, "nextCursor": null, "totalCount": 2, "refs": [
        {"name": "main", "current": false, "isDefault": true, "worktreePath": null},
        {"name": "feat", "current": true, "isDefault": false, "worktreePath": null}]});
    let h = Harness::start(
        cx,
        false,
        None,
        status_stream(snapshot(local("feat", false, false), remote(true, 0, 0))),
        HashMap::from([
            ("vcs.listRefs", refs),
            ("vcs.switchRef", json!({"refName": "main"})),
            ("vcs.createRef", json!({"refName": "my-fix"})),
            (
                "git.resolvePullRequest",
                json!({"_failure": "Pull request not found"}),
            ),
        ]),
    );
    h.wait_label(cx, "git.branch", "feat");
    h.click(cx, "git.branch");
    assert_eq!(h.request(cx, "vcs.listRefs")["cwd"], "/repo");
    h.wait_label(cx, "git.branch-picker.ref.0", "main  · default");
    h.click(cx, "git.branch-picker.ref.0");
    assert_eq!(
        h.request(cx, "vcs.switchRef"),
        json!({"cwd": "/repo", "refName": "main"})
    );
    let command = h.request(cx, "orchestration.dispatchCommand");
    assert_eq!(
        (&command["branch"], &command["worktreePath"]),
        (&json!("main"), &Value::Null)
    );

    h.click(cx, "git.branch");
    h.type_text(cx, "my fix");
    h.wait_label(
        cx,
        "git.branch-picker.create",
        "Create and check out \"my-fix\"",
    );
    h.click(cx, "git.branch-picker.create");
    assert_eq!(
        h.request(cx, "vcs.createRef"),
        json!({"cwd": "/repo", "refName": "my-fix", "switchRef": true})
    );
    assert_eq!(
        h.request(cx, "orchestration.dispatchCommand")["branch"],
        "my-fix"
    );

    h.click(cx, "git.branch");
    h.type_text(cx, "#12");
    h.click(cx, "git.branch-picker.open-pr");
    assert_eq!(
        h.request(cx, "git.resolvePullRequest"),
        json!({"cwd": "/repo", "reference": "#12"})
    );
    h.wait_label(
        cx,
        "git.notice",
        "Couldn't find the pull request. Pull request not found",
    );
}

#[gpui_kit::test]
fn a_new_worktree_draft_launches_with_a_worktree_strategy(cx: &mut TestAppContext) {
    let refs = json!({"isRepo": true, "hasPrimaryRemote": true, "nextCursor": null, "totalCount": 2, "refs": [
        {"name": "main", "current": false, "isDefault": true, "worktreePath": null},
        {"name": "feat", "current": true, "isDefault": false, "worktreePath": null}]});
    let h = Harness::start(
        cx,
        true,
        None,
        status_stream(snapshot(local("feat", false, false), remote(true, 0, 0))),
        HashMap::from([("vcs.listRefs", refs)]),
    );
    assert_eq!(h.request(cx, "subscribeVcsStatus")["cwd"], "/repo");
    h.wait_label(cx, "git.branch", "feat");
    assert!(!h.exists(cx, "git.action.quick"));
    h.click(cx, "git.env.worktree");
    h.request(cx, "vcs.listRefs");
    h.wait_label(cx, "git.branch", "From main");

    let composer = cx.update(|cx| h.host.read(cx).composer.clone().unwrap());
    h.with_window(cx, |window, cx| {
        composer.update(cx, |composer, cx| composer.focus(window, cx))
    });
    h.type_text(cx, "Build it");
    h.with_window(cx, |window, cx| window.press("enter", cx));
    let launch = h.request(cx, "orchestration.launchThread");
    assert_eq!(
        launch["workspaceStrategy"],
        json!({"type": "worktree", "baseRef": "main"})
    );
}

#[gpui_kit::test]
fn worktree_setup_progress_shows_until_it_is_ready(cx: &mut TestAppContext) {
    let running = json!({"threadId": "t1", "phase": "running", "startedAt": "2026-12-09T00:00:00Z",
        "endedAt": null, "branch": "t3/abc", "baseRef": "main", "worktreePath": "/w/abc",
        "setupScript": null, "error": null, "sequence": 1, "stages": [
            {"id": "fetch", "status": "done", "startedAt": null, "endedAt": null, "percent": null, "detail": null, "tail": []},
            {"id": "checkout", "status": "running", "startedAt": null, "endedAt": null, "percent": 40, "detail": "40%", "tail": []}]});
    let h = Harness::start(
        cx,
        false,
        Some("/w/abc"),
        HashMap::from([("subscribeWorktreeSetup", vec![running.clone()])]),
        HashMap::new(),
    );
    assert_eq!(
        h.request(cx, "subscribeWorktreeSetup"),
        json!({"threadId": "t1"})
    );
    h.wait_label(cx, "git.setup", "Setting up worktree…");
    h.click(cx, "git.setup.cancel");
    assert_eq!(
        h.request(cx, "worktreeSetup.cancel"),
        json!({"threadId": "t1"})
    );

    let mut done = running;
    done["phase"] = json!("done");
    h.push("subscribeWorktreeSetup", done);
    for _ in 0..2500 {
        cx.run_until_parked();
        if !h.exists(cx, "git.setup") {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the card stayed after setup finished");
}
