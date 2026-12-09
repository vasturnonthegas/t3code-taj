//! T1: the request panel and "Needs you" list on a simulated window. Stream items are fed to the
//! store directly; outgoing commands are captured instead of sent.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, SharedString, TestAppContext, base::Root, div,
    prelude::*, px, size,
};
use serde_json::{Value, json};
use t3_inbox::commands::Outgoing;
use t3_inbox::{InboxStore, InboxView, NeedsYouView};
use t3_state::{AppState, ConnectionStatus, Route, ThreadId, apply_shell_item};

const T0: &str = "2026-12-09T10:00:00.000Z";
const T1: &str = "2026-12-09T10:01:00.000Z";
const T2: &str = "2026-12-09T10:02:00.000Z";

struct Both {
    inbox: Entity<InboxView>,
    list: Entity<NeedsYouView>,
}

impl gpui_kit::Render for Both {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(div().w(px(280.)).h_full().child(self.list.clone()))
            .child(div().flex_1().child(self.inbox.clone()))
    }
}

struct Harness {
    state: Entity<AppState>,
    store: Entity<InboxStore>,
    window: AnyWindowHandle,
    sent: Rc<RefCell<Vec<Outgoing>>>,
}

fn shell_row(id: &str, title: &str, pending: Option<&str>, parent: Option<&str>) -> Value {
    let lineage = match parent {
        Some(parent) => json!({"rootThreadId": parent, "parentThreadId": parent,
                               "relationshipToParent": "subagent"}),
        None => json!({"rootThreadId": id}),
    };
    json!({"id": id, "projectId": "p", "title": title, "status": "running",
           "pendingRuntimeRequest": pending.map(|kind| json!({"id": "x", "kind": kind, "createdAt": T0})),
           "lineage": lineage, "createdAt": T0, "updatedAt": T0})
}

fn request(id: &str, kind: &str, status: &str, at: &str) -> Value {
    json!({"id": id, "nodeId": "n", "providerTurnId": null, "nativeRequestRef": null,
           "kind": kind, "status": status,
           "responseCapability": {"type": "live", "providerSessionId": "s"},
           "createdAt": at, "resolvedAt": null})
}

fn snapshot(requests: Vec<Value>, items: Vec<Value>) -> Value {
    json!({"kind": "snapshot", "projection": {"runtimeRequests": requests, "turnItems": items}})
}

fn approval_item(thread: &str, request_id: &str, prompt: &str) -> Value {
    json!({"id": format!("i-{request_id}"), "threadId": thread, "type": "approval_request",
           "requestId": request_id, "requestKind": "command", "prompt": prompt, "status": "waiting"})
}

fn questions_item(thread: &str, request_id: &str) -> Value {
    json!({"id": format!("i-{request_id}"), "threadId": thread, "type": "user_input_request",
    "requestId": request_id, "status": "waiting", "questions": [
        {"id": "color", "header": "Color", "question": "Which color?",
         "options": [{"label": "Red", "description": "warm"},
                     {"label": "Blue", "description": "cool", "value": "blue"}]},
        {"id": "name", "header": "Name", "question": "What name?", "options": []},
    ]})
}

impl Harness {
    fn start(cx: &mut TestAppContext, rows: Vec<Value>) -> Self {
        cx.update(|cx| {
            t3_ui::init(cx);
            t3_inbox::init(cx);
        });
        let state = cx.update(t3_state::new_app_state);
        state.update(cx, |state, cx| {
            let shell = json!({"kind": "snapshot", "snapshot": {
                "snapshotSequence": 1, "projects": [{"id": "p", "title": "Proj"}],
                "threads": rows, "archivedThreads": []}});
            apply_shell_item(&mut state.projects, &mut state.threads, &shell);
            state.set_connection(ConnectionStatus::Connected, cx);
            cx.notify();
        });
        let store = cx.update(|cx| t3_inbox::store(&state, cx));
        let sent = store.update(cx, |store, _| store.capture_outgoing());
        let handle = cx.open_window(size(px(1100.), px(700.)), {
            let state = state.clone();
            move |window, cx| {
                let inbox = cx.new(|cx| InboxView::new(state.clone(), window, cx));
                let list = cx.new(|cx| NeedsYouView::new(state, window, cx));
                let view = cx.new(|_| Both { inbox, list });
                Root::new(view, window, cx)
            }
        });
        Self {
            state,
            store,
            window: handle.into(),
            sent,
        }
    }

    fn feed(&self, cx: &mut TestAppContext, thread: &str, item: Value) {
        let id = ThreadId(thread.into());
        self.store
            .update(cx, |store, cx| store.apply_item(&id, &item, cx));
        cx.run_until_parked();
    }

    fn open(&self, cx: &mut TestAppContext, thread: &str) {
        let route = Route::Thread(ThreadId(thread.into()));
        self.state.update(cx, |state, cx| state.navigate(route, cx));
        cx.run_until_parked();
    }

    fn with_window<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = SharedString::from(id.to_owned());
        self.with_window(cx, move |window, cx| window.click(id, cx));
        cx.run_until_parked();
    }

    fn exists(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = SharedString::from(id.to_owned());
        self.with_window(cx, move |window, _| window.try_find(id).is_some())
    }

    fn disabled(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = SharedString::from(id.to_owned());
        self.with_window(cx, move |window, _| {
            window.find(id).disabled().unwrap_or(false)
        })
    }

    fn take_sent(&self) -> Vec<Outgoing> {
        std::mem::take(&mut *self.sent.borrow_mut())
    }
}

fn dispatched(out: &[Outgoing]) -> Vec<Value> {
    out.iter()
        .map(|out| match out {
            Outgoing::Dispatch(command) => command.clone(),
            Outgoing::Rpc { tag, payload } => json!({"rpc": tag, "payload": payload}),
        })
        .collect()
}

#[gpui_kit::test]
fn approval_buttons_send_the_web_command_once_and_leave_when_answered(cx: &mut TestAppContext) {
    let h = Harness::start(cx, vec![shell_row("t1", "Build", Some("command"), None)]);
    h.feed(
        cx,
        "t1",
        snapshot(
            vec![request("r1", "command", "pending", T0)],
            vec![approval_item("t1", "r1", "cargo publish")],
        ),
    );
    h.open(cx, "t1");
    for decision in ["accept", "acceptForSession", "decline", "cancel"] {
        assert!(
            h.exists(cx, &format!("inbox.thread.approval.0.{decision}")),
            "{decision}"
        );
    }
    h.click(cx, "inbox.thread.approval.0.decline");
    h.click(cx, "inbox.thread.approval.0.accept");
    assert_eq!(
        dispatched(&h.take_sent()),
        vec![json!({"type": "runtime-request.respond", "threadId": "t1",
                    "requestId": "r1", "decision": "decline"})],
        "a second click while the first is in flight sends nothing"
    );
    assert!(h.disabled(cx, "inbox.thread.approval.0.accept"));

    assert!(h.exists(cx, "inbox.thread.approval.0"));
    // Answered (here or elsewhere): the server resolves it and the card leaves.
    h.feed(
        cx,
        "t1",
        json!({"kind": "event", "event": {"type": "runtime-request.updated", "threadId": "t1",
               "payload": request("r1", "command", "resolved", T0)}}),
    );
    assert!(!h.exists(cx, "inbox.thread.approval.0"));
}

#[gpui_kit::test]
fn disconnected_disables_answers(cx: &mut TestAppContext) {
    let h = Harness::start(cx, vec![shell_row("t1", "Build", Some("command"), None)]);
    h.feed(
        cx,
        "t1",
        snapshot(
            vec![request("r1", "command", "pending", T0)],
            vec![approval_item("t1", "r1", "ls")],
        ),
    );
    h.open(cx, "t1");
    assert!(!h.disabled(cx, "inbox.thread.approval.0.accept"));
    h.state.update(cx, |state, cx| {
        state.set_connection(
            ConnectionStatus::Reconnecting {
                attempt: 1,
                error: "closed".into(),
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(h.disabled(cx, "inbox.thread.approval.0.accept"));
}

#[gpui_kit::test]
fn question_panel_validates_each_question_before_submitting(cx: &mut TestAppContext) {
    let h = Harness::start(cx, vec![shell_row("t1", "Ask", Some("user_input"), None)]);
    h.feed(
        cx,
        "t1",
        snapshot(
            vec![request("q1", "user_input", "pending", T0)],
            vec![questions_item("t1", "q1")],
        ),
    );
    h.open(cx, "t1");
    let id = "inbox.thread.question.0";
    assert!(
        h.disabled(cx, &format!("{id}.next")),
        "unanswered question cannot advance"
    );
    h.click(cx, &format!("{id}.option.1"));
    assert!(!h.disabled(cx, &format!("{id}.next")));
    h.click(cx, &format!("{id}.next"));
    assert!(h.exists(cx, &format!("{id}.submit")));
    assert!(h.disabled(cx, &format!("{id}.submit")), "name still empty");
    h.click(cx, &format!("{id}.custom"));
    h.with_window(cx, |window, cx| window.input("Ada", cx));
    cx.run_until_parked();
    assert!(!h.disabled(cx, &format!("{id}.submit")));
    h.click(cx, &format!("{id}.submit"));
    assert_eq!(
        dispatched(&h.take_sent()),
        vec![
            json!({"type": "runtime-request.respond", "threadId": "t1", "requestId": "q1",
                    "answers": {"color": "blue", "name": "Ada"}})
        ]
    );
}

#[gpui_kit::test]
fn needs_you_lists_every_thread_and_jumps_to_the_card(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        vec![
            shell_row("t1", "Build", Some("command"), None),
            shell_row("t2", "Ask", Some("user_input"), None),
            shell_row("c1", "Worker", Some("file-change"), Some("t1")),
            shell_row("t3", "Quiet", None, None),
        ],
    );
    h.feed(
        cx,
        "t1",
        snapshot(
            vec![request("r1", "command", "pending", T0)],
            vec![approval_item("t1", "r1", "make")],
        ),
    );
    h.feed(
        cx,
        "t2",
        snapshot(
            vec![request("q1", "user_input", "pending", T2)],
            vec![questions_item("t2", "q1")],
        ),
    );
    h.feed(
        cx,
        "c1",
        snapshot(
            vec![request("rc", "file-change", "pending", T1)],
            vec![approval_item("c1", "rc", "edit src/main.rs")],
        ),
    );
    assert_eq!(cx.update(|cx| h.store.read(cx).count(cx)), 3);
    for index in 0..3 {
        assert!(h.exists(cx, &format!("inbox.all.item.{index}")));
    }
    assert!(!h.exists(cx, "inbox.all.item.3"));

    // The child's approval opens its parent, where it shows beside the parent's own.
    h.click(cx, "inbox.all.item.1");
    let route = cx.update(|cx| h.state.read(cx).route.clone());
    assert_eq!(route, Route::Thread(ThreadId("t1".into())));
    assert!(h.exists(cx, "inbox.thread.child.0"));
    h.click(cx, "inbox.thread.child.0.accept");
    assert_eq!(
        dispatched(&h.take_sent()),
        vec![json!({"type": "runtime-request.respond", "threadId": "c1",
                    "requestId": "rc", "decision": "accept"})],
        "a child's approval is answered on the child thread"
    );

    h.click(cx, "inbox.all.item.2");
    let route = cx.update(|cx| h.state.read(cx).route.clone());
    assert_eq!(route, Route::Thread(ThreadId("t2".into())));
    assert!(h.exists(cx, "inbox.thread.question.0"));
}
