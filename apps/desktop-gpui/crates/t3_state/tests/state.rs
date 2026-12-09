use gpui_kit::TestAppContext;
use serde_json::json;
use t3_state::{ConnectionStatus, Route, ThreadId};

#[gpui_kit::test]
fn disconnected_state_reports_idle_and_refuses_commands(cx: &mut TestAppContext) {
    let state = cx.update(t3_state::new_app_state);
    let dispatched = state.update(cx, |state, cx| {
        state.navigate(Route::Thread(ThreadId("t1".into())), cx);
        assert!(state.open_thread(ThreadId("t1".into())).is_none());
        state.dispatch(json!({"type": "thread.pin"}), cx)
    });
    assert_eq!(
        cx.foreground_executor().block_test(dispatched),
        Err(t3_client::Error::Closed)
    );
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.connection, ConnectionStatus::Idle);
        assert_eq!(
            state.to_json(),
            json!({
                "connection": {"status": "idle"},
                "route": {"kind": "thread", "threadId": "t1"},
                "projectCount": 0,
                "threadCount": 0,
                "serverConfigLoaded": false,
            })
        );
    });
}

mod fake_server {
    use std::sync::mpsc;

    use futures::{SinkExt as _, StreamExt as _};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    pub enum Event {
        /// Both app-level streams got their first chunk acked.
        Synced,
        Request(Value),
    }

    /// A server on its own thread: answers one ticket request, then serves one socket whose
    /// config and shell streams send one snapshot each and whose unary calls succeed.
    pub fn start() -> (String, mpsc::Receiver<Event>) {
        let (events, received) = mpsc::channel();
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
                let mut acks = 0;
                while let Some(Ok(message)) = ws.next().await {
                    let Message::Text(text) = message else { continue };
                    let message: Value = serde_json::from_str(&text).unwrap();
                    let id = message["id"].clone();
                    let reply = match (message["_tag"].as_str(), message["tag"].as_str()) {
                        (Some("Ack"), _) => {
                            acks += 1;
                            if acks == 2 {
                                events.send(Event::Synced).unwrap();
                            }
                            continue;
                        }
                        (Some("Request"), Some("subscribeServerConfig")) => json!({
                            "_tag": "Chunk", "requestId": id,
                            "values": [{"version": 1, "type": "snapshot", "config": {"providers": []}}],
                        }),
                        (Some("Request"), Some("orchestration.subscribeShell")) => json!({
                            "_tag": "Chunk", "requestId": id,
                            "values": [{"kind": "snapshot", "snapshot": {
                                "snapshotSequence": 3,
                                "projects": [{"id": "p1", "title": "One", "workspaceRoot": "/one"}],
                                "threads": [{"id": "t1", "projectId": "p1", "title": "First"}],
                                "archivedThreads": [],
                            }}],
                        }),
                        (Some("Request"), _) => {
                            events.send(Event::Request(message.clone())).unwrap();
                            json!({"_tag": "Exit", "requestId": id,
                                "exit": {"_tag": "Success", "value": {"sequence": 4}}})
                        }
                        _ => continue,
                    };
                    ws.send(Message::text(reply.to_string())).await.unwrap();
                }
            });
        });
        (format!("http://{}", addr_rx.recv().unwrap()), received)
    }
}

#[gpui_kit::test]
fn connect_mirrors_connection_shell_and_config_and_dispatches(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (base, events) = fake_server::start();
    let state = cx.update(t3_state::new_app_state);
    state.update(cx, |state, cx| {
        state.connect(
            t3_client::Credentials::bearer(base.parse().unwrap(), "bearer"),
            cx,
        );
    });
    assert!(matches!(events.recv().unwrap(), fake_server::Event::Synced));
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.threads[0].title, "First");
        assert_eq!(
            state.to_json(),
            json!({
                "connection": {"status": "connected"},
                "route": {"kind": "empty"},
                "projectCount": 1,
                "threadCount": 1,
                "serverConfigLoaded": true,
            })
        );
    });

    let dispatched = state.update(cx, |state, cx| {
        state.dispatch(json!({"type": "thread.pin", "threadId": "t1"}), cx)
    });
    let fake_server::Event::Request(request) = events.recv().unwrap() else {
        panic!("expected the dispatch request");
    };
    assert_eq!(request["tag"], "orchestration.dispatchCommand");
    assert!(request["payload"]["commandId"].is_string());
    assert_eq!(
        cx.foreground_executor().block_test(dispatched),
        Ok(json!({"sequence": 4}))
    );

    state.update(cx, |state, cx| state.disconnect(cx));
    cx.update(|cx| assert_eq!(state.read(cx).to_json()["connection"]["status"], "idle"));
}
