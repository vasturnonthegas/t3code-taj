//! T1: the composer against an in-process fake server (one socket, scripted streams). Each test
//! drives the real view with keys and clicks and checks the commands that reach the wire.

use std::sync::mpsc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, ClipboardItem, Entity, EntityInputHandler as _, SharedString,
    TestAppContext, base::Root, px, size,
};
use serde_json::{Value, json};
use t3_composer::ComposerView;
use t3_state::{AppState, Route, ThreadId};

gpui_kit::actions!(test_sidebar, [SidebarJump2]);

mod fake_server {
    use std::sync::mpsc;

    use futures::{SinkExt as _, StreamExt as _};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    pub struct Script {
        pub config: Value,
        pub projects: Value,
        pub thread_snapshot: Value,
    }

    /// Answers the ticket request, then serves one socket: config, shell and thread streams send
    /// the scripted snapshot; items sent on the returned sender go to the thread stream; every
    /// other request is reported and succeeds.
    pub fn start(
        script: Script,
    ) -> (
        String,
        mpsc::Receiver<Value>,
        tokio::sync::mpsc::UnboundedSender<Value>,
    ) {
        let (requests, received) = mpsc::channel();
        let (push, mut pushed) = tokio::sync::mpsc::unbounded_channel::<Value>();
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
                let mut thread_request = Value::Null;
                loop {
                    let message = tokio::select! {
                        message = ws.next() => match message {
                            Some(Ok(Message::Text(text))) => serde_json::from_str::<Value>(&text).unwrap(),
                            Some(Ok(_)) => continue,
                            _ => break,
                        },
                        Some(item) = pushed.recv() => {
                            let chunk = json!({"_tag": "Chunk", "requestId": thread_request, "values": [item]});
                            ws.send(Message::text(chunk.to_string())).await.unwrap();
                            continue;
                        }
                    };
                    let id = message["id"].clone();
                    let values = match (message["_tag"].as_str(), message["tag"].as_str()) {
                        (Some("Request"), Some("subscribeServerConfig")) => {
                            json!([{"version": 1, "type": "snapshot", "config": script.config}])
                        }
                        (Some("Request"), Some("orchestration.subscribeShell")) => json!([{
                            "kind": "snapshot",
                            "snapshot": {"snapshotSequence": 1, "projects": script.projects,
                                         "threads": [], "archivedThreads": []},
                        }]),
                        (Some("Request"), Some("orchestration.subscribeThread")) => {
                            thread_request = id.clone();
                            json!([{"kind": "snapshot", "snapshotSequence": 1,
                                    "projection": script.thread_snapshot}])
                        }
                        (Some("Request"), tag) => {
                            let value = if tag == Some("orchestration.launchThread") {
                                json!({"threadId": message["payload"]["threadId"], "projection": {}, "resumed": false})
                            } else {
                                json!({"sequence": 4})
                            };
                            requests.send(message.clone()).unwrap();
                            let exit = json!({"_tag": "Exit", "requestId": id,
                                "exit": {"_tag": "Success", "value": value}});
                            ws.send(Message::text(exit.to_string())).await.unwrap();
                            continue;
                        }
                        _ => continue,
                    };
                    let chunk = json!({"_tag": "Chunk", "requestId": id, "values": values});
                    ws.send(Message::text(chunk.to_string())).await.unwrap();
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
            {"instanceId": "claudeAgent", "displayName": "Claude", "enabled": true, "status": "ready",
             "auth": {"status": "authenticated", "email": "work@example.com"},
             "models": [{"slug": "haiku", "name": "Haiku", "isCustom": false, "capabilities": {
                 "optionDescriptors": [{"id": "effort", "label": "Effort", "type": "select", "options": [
                     {"id": "low", "label": "Low", "isDefault": true}, {"id": "high", "label": "High"}]}]}}]},
        ],
        "settings": {"defaultModelSelection": null, "defaultRuntimeMode": "full-access"},
    })
}

fn project(id: &str, title: &str) -> Value {
    json!({"id": id, "title": title, "workspaceRoot": format!("/{id}")})
}

fn thread_snapshot(runs: Value, messages: Value) -> Value {
    json!({
        "thread": {"id": "t1", "modelSelection": {"instanceId": "devReplay", "model": "showcase"},
                   "runtimeMode": "full-access", "interactionMode": "default"},
        "runs": runs,
        "messages": messages,
    })
}

fn running_run() -> Value {
    json!({"id": "r1", "ordinal": 1, "status": "running", "queuePosition": null, "userMessageId": "m1"})
}

struct Harness {
    state: Entity<AppState>,
    composer: Entity<ComposerView>,
    window: AnyWindowHandle,
    requests: mpsc::Receiver<Value>,
    push: tokio::sync::mpsc::UnboundedSender<Value>,
}

impl Harness {
    fn start(cx: &mut TestAppContext, route: Route, projects: Value, thread: Value) -> Self {
        cx.executor().allow_parking();
        let (base, requests, push) = fake_server::start(fake_server::Script {
            config: config(),
            projects,
            thread_snapshot: thread,
        });
        cx.update(|cx| {
            t3_ui::init(cx);
            // Like the sidebar's thread jumps: a context-free `cmd-2` with a global handler.
            cx.bind_keys([gpui_kit::KeyBinding::new("cmd-2", SidebarJump2, None)]);
            cx.on_action(|_: &SidebarJump2, _| {});
            t3_composer::init(cx);
        });
        let state = cx.update(t3_state::new_app_state);
        state.update(cx, |state, cx| {
            state.navigate(route, cx);
            state.connect(
                t3_client::Credentials::bearer(base.parse().unwrap(), "bearer"),
                cx,
            );
        });
        let mut composer = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ComposerView::new(state.clone(), window, cx));
            composer = Some(view.clone());
            Root::new(view, window, cx)
        });
        let harness = Self {
            state,
            composer: composer.unwrap(),
            window: handle.into(),
            requests,
            push,
        };
        harness.settle(cx, |cx, h| {
            h.state.read(cx).server_config.is_some() && !h.state.read(cx).projects.is_empty()
        });
        harness.with_window(cx, |h, window, cx| {
            h.composer.update(cx, |c, cx| c.focus(window, cx))
        });
        harness
    }

    /// Lets socket traffic land until `done` holds (the fake server runs on its own thread).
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
        f: impl FnOnce(&Self, &mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(self, window, cx)
        })
        .unwrap()
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.with_window(cx, |_, window, cx| window.input(text, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.with_window(cx, |_, window, cx| window.press(key, cx));
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = id.to_owned();
        self.with_window(cx, move |_, window, cx| {
            window.click(SharedString::from(id), cx)
        });
        cx.run_until_parked();
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        let id = id.to_owned();
        self.with_window(cx, move |_, window, _| {
            window
                .try_find(SharedString::from(id))
                .and_then(|el| el.label().map(str::to_owned))
        })
    }

    fn exists(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = id.to_owned();
        self.with_window(cx, move |_, window, _| {
            window.try_find(SharedString::from(id)).is_some()
        })
    }

    fn text(&self, cx: &mut TestAppContext) -> String {
        cx.update(|cx| self.composer.read(cx).text(cx))
    }

    /// The next request the composer sent, waiting for it to cross the socket.
    fn next_request(&self, cx: &mut TestAppContext) -> Value {
        for _ in 0..2500 {
            cx.run_until_parked();
            if let Ok(request) = self.requests.try_recv() {
                self.settle(cx, |cx, h| !h.composer.read(cx).sending());
                return request;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no request was sent");
    }

    fn no_request(&self, cx: &mut TestAppContext) {
        for _ in 0..25 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Ok(request) = self.requests.try_recv() {
            panic!("unexpected request {request}");
        }
    }

    fn wait_running(&self, cx: &mut TestAppContext, running: bool) {
        self.settle(cx, |cx, h| h.composer.read(cx).running() == running);
    }
}

#[gpui_kit::test]
fn enter_sends_shift_enter_breaks_and_composition_never_sends(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        Route::Thread(ThreadId("t1".into())),
        json!([project("p1", "One")]),
        thread_snapshot(json!([]), json!([])),
    );
    h.settle(cx, |cx, h| h.composer.read(cx).selection().is_some());

    h.with_window(cx, |h, window, cx| {
        h.composer
            .update(cx, |composer, cx| composer.set_text("", window, cx));
    });
    let input = h.with_window(cx, |h, window, cx| {
        let input = h.composer.read(cx).editor().clone();
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "にほ", None, window, cx)
        });
        input
    });
    h.press(cx, "enter");
    h.no_request(cx);
    assert!(cx.update(|cx| input.read(cx).is_composing()));

    h.with_window(cx, |_, window, cx| {
        input.update(cx, |input, cx| input.unmark_text(window, cx));
    });
    h.press(cx, "shift-enter");
    h.type_text(cx, "go");
    h.no_request(cx);
    assert_eq!(h.text(cx), "にほ\ngo");

    h.press(cx, "enter");
    let request = h.next_request(cx);
    assert_eq!(request["tag"], "orchestration.dispatchCommand");
    let command = &request["payload"];
    assert_eq!(command["type"], "message.dispatch");
    assert_eq!(command["text"], "にほ\ngo");
    assert_eq!(
        command["dispatchMode"],
        json!({"type": "start_immediately"})
    );
    assert_eq!(command["deliveryIntent"], "auto");
    assert_eq!(
        command["modelSelection"],
        json!({"instanceId": "devReplay", "model": "showcase"})
    );
    assert_eq!(h.text(cx), "", "a send clears the editor");

    // ArrowUp in the empty composer recalls the sent prompt.
    h.press(cx, "up");
    assert_eq!(h.text(cx), "にほ\ngo");
}

#[gpui_kit::test]
fn a_running_turn_steers_queues_stops_once_and_manages_the_queue(cx: &mut TestAppContext) {
    let queued = json!({"id": "r2", "ordinal": 2, "status": "queued", "queuePosition": 1, "userMessageId": "m2"});
    let h = Harness::start(
        cx,
        Route::Thread(ThreadId("t1".into())),
        json!([project("p1", "One")]),
        thread_snapshot(
            json!([running_run(), queued]),
            json!([{"id": "m2", "role": "user", "text": "then add tests"}]),
        ),
    );
    h.wait_running(cx, true);
    assert_eq!(
        cx.update(|cx| h.composer.read(cx).queued()),
        [("r2".to_owned(), "then add tests".to_owned())]
    );
    assert!(h.exists(cx, "composer.queue.0.send-now"));
    assert_eq!(h.label(cx, "composer.send").as_deref(), Some("Steer"));

    h.type_text(cx, "steer this");
    h.press(cx, "enter");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        command["dispatchMode"],
        json!({"type": "start_immediately"})
    );
    assert_eq!(command["deliveryIntent"], "steer");

    h.type_text(cx, "queue that");
    h.press(cx, "cmd-enter");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        command["dispatchMode"],
        json!({"type": "queue_after_active"})
    );
    assert!(command.get("deliveryIntent").is_none());

    h.click(cx, "composer.queue.0.send-now");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        (
            &command["type"],
            &command["queuedRunId"],
            &command["targetRunId"]
        ),
        (
            &json!("queued-message.promote-to-steer"),
            &json!("r2"),
            &json!("r1")
        )
    );
    h.click(cx, "composer.queue.0.remove");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        (&command["type"], &command["runId"]),
        (&json!("queued-run.cancel"), &json!("r2"))
    );

    h.click(cx, "composer.stop");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        (&command["type"], &command["runId"]),
        (&json!("run.interrupt"), &json!("r1"))
    );
    assert_eq!(h.label(cx, "composer.stop").as_deref(), Some("Stopping"));
    h.click(cx, "composer.stop");
    h.no_request(cx);

    h.push
        .send(
            json!({"kind": "event", "event": {"type": "run.updated", "payload":
            {"id": "r1", "ordinal": 1, "status": "interrupted", "userMessageId": "m1"}}}),
        )
        .unwrap();
    h.wait_running(cx, false);
    assert!(!h.exists(cx, "composer.stop"));
    h.type_text(cx, "after");
    h.click(cx, "composer.send");
    h.no_request(cx);

    // A queued run starting right after the stop lands must survive the double click's tail.
    h.push
        .send(
            json!({"kind": "event", "event": {"type": "run.updated", "payload":
            {"id": "r3", "ordinal": 2, "status": "running", "userMessageId": "m3"}}}),
        )
        .unwrap();
    h.wait_running(cx, true);
    h.click(cx, "composer.stop");
    h.no_request(cx);
}

#[gpui_kit::test]
fn pickers_choose_the_instance_model_options_and_permissions(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        Route::Thread(ThreadId("t1".into())),
        json!([project("p1", "One")]),
        thread_snapshot(json!([]), json!([])),
    );
    h.settle(cx, |cx, h| h.composer.read(cx).selection().is_some());
    assert_eq!(
        h.label(cx, "composer.model-picker").as_deref(),
        Some("Replay (dev) · Showcase")
    );
    assert!(
        !h.exists(cx, "composer.interaction-mode"),
        "Replay hides the plan toggle"
    );

    h.press(cx, "cmd-shift-a");
    assert!(h.exists(cx, "composer.runtime.approval-required"));
    assert!(
        !h.exists(cx, "composer.runtime.auto"),
        "narrowed to what Replay supports"
    );
    h.click(cx, "composer.runtime.approval-required");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(command["type"], "thread.runtime-mode.set");
    assert_eq!(command["runtimeMode"], "approval-required");

    h.press(cx, "cmd-shift-m");
    assert!(h.exists(cx, "composer.model.devReplay.showcase"));
    h.click(cx, "composer.model.claudeAgent.haiku");
    assert!(!h.exists(cx, "composer.model.devReplay.showcase"));
    assert_eq!(
        h.label(cx, "composer.options-picker").as_deref(),
        Some("Effort: Low")
    );
    assert!(h.exists(cx, "composer.interaction-mode"));

    h.press(cx, "cmd-shift-e");
    h.click(cx, "composer.option.effort.high");
    h.press(cx, "escape");
    assert!(!h.exists(cx, "composer.option.effort.high"));

    h.type_text(cx, "hi");
    h.press(cx, "enter");
    let command = h.next_request(cx)["payload"].clone();
    assert_eq!(
        command["modelSelection"],
        json!({"instanceId": "claudeAgent", "model": "haiku", "options": [{"id": "effort", "value": "high"}]})
    );

    // Right after a send: `/model` must open the menu even while that send is still in flight.
    h.type_text(cx, "/model");
    h.press(cx, "enter");
    assert!(h.exists(cx, "composer.model.claudeAgent.haiku"));
    assert_eq!(h.text(cx), "");

    h.type_text(cx, "replay show");
    assert!(!h.exists(cx, "composer.model.claudeAgent.haiku"));
    assert_eq!(h.text(cx), "", "the search field takes the typing");
    h.press(cx, "enter");
    assert!(!h.exists(cx, "composer.menu"));
    assert_eq!(
        h.label(cx, "composer.model-picker").as_deref(),
        Some("Replay (dev) · Showcase")
    );

    h.press(cx, "cmd-shift-m");
    h.press(cx, "cmd-2");
    assert_eq!(
        h.label(cx, "composer.model-picker").as_deref(),
        Some("Claude · Haiku")
    );
    h.press(cx, "cmd-shift-m");
    h.press(cx, "escape");
    assert!(!h.exists(cx, "composer.menu"));

    // A menu opened by a click takes keyboard focus so Escape reaches it from anywhere.
    h.with_window(cx, |_, window, cx| window.blur(cx));
    h.click(cx, "composer.runtime-picker");
    assert!(h.exists(cx, "composer.runtime.approval-required"));
    assert!(h.with_window(cx, |_, window, cx| window.focused(cx).is_some()));
    h.press(cx, "escape");
    assert!(!h.exists(cx, "composer.menu"));

    // With no default model configured, a new-thread draft starts on the last picked model.
    h.state
        .update(cx, |state, cx| state.navigate(Route::Empty, cx));
    h.settle(cx, |cx, h| h.composer.read(cx).thread_id().is_none());
    assert_eq!(
        h.label(cx, "composer.model-picker").as_deref(),
        Some("Claude · Haiku")
    );
}

#[gpui_kit::test]
fn a_new_thread_asks_for_a_project_launches_and_navigates(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        Route::Empty,
        json!([project("p1", "One"), project("p2", "Two")]),
        Value::Null,
    );
    h.settle(cx, |cx, h| h.composer.read(cx).selection().is_some());
    assert_eq!(
        h.label(cx, "composer.project-picker").as_deref(),
        Some("Choose project")
    );

    h.type_text(cx, "Build the login page");
    h.press(cx, "enter");
    h.no_request(cx);
    assert!(h.exists(cx, "composer.project.p1"));
    h.click(cx, "composer.project.p2");
    h.press(cx, "enter");

    let request = h.next_request(cx);
    assert_eq!(request["tag"], "orchestration.launchThread");
    let launch = &request["payload"];
    assert_eq!(launch["projectId"], "p2");
    assert_eq!(launch["title"], "Build the login page");
    assert_eq!(launch["runtimeMode"], "full-access");
    assert_eq!(launch["initialMessage"]["text"], "Build the login page");
    let thread_id = launch["threadId"].as_str().unwrap().to_owned();
    h.settle(cx, |cx, h| {
        h.state.read(cx).route == Route::Thread(ThreadId(thread_id.clone()))
    });
}

#[gpui_kit::test]
fn a_large_paste_becomes_an_attachment(cx: &mut TestAppContext) {
    let h = Harness::start(
        cx,
        Route::Thread(ThreadId("t1".into())),
        json!([project("p1", "One")]),
        thread_snapshot(json!([]), json!([])),
    );
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(40 * 1024))));
    h.press(cx, "cmd-v");
    assert_eq!(h.text(cx), "");
    assert!(h.exists(cx, "composer.attachment.0.remove"));

    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("small".into())));
    h.press(cx, "cmd-v");
    assert_eq!(h.text(cx), "small");

    h.click(cx, "composer.attachment.0.inline");
    assert!(!h.exists(cx, "composer.attachment.0.remove"));
    assert_eq!(h.text(cx).len(), 5 + 40 * 1024);
}
