//! The session against an in-process fake server: Ack per chunk, Interrupt on drop, resume with
//! `afterSequence` after a dropped socket, replay of `message.dispatch` only, and one-shot streams
//! that end instead of rerunning.

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use t3_client::{Client, Credentials, Error, Resume};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Ws = WebSocketStream<TcpStream>;

/// Answers ticket requests over plain HTTP until a socket upgrade arrives.
async fn accept_socket(listener: &TcpListener) -> Ws {
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = [0u8; 4];
        stream.peek(&mut head).await.unwrap();
        if &head != b"POST" {
            return tokio_tungstenite::accept_async(stream).await.unwrap();
        }
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/auth/websocket-ticket"),
            "{text}"
        );
        assert!(
            text.to_lowercase()
                .contains("authorization: bearer bearer-1")
        );
        let body = r#"{"ticket":"ticket-1","expiresAt":"2099-01-01T00:00:00.000Z"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }
}

async fn recv(ws: &mut Ws) -> Value {
    loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            _ => continue,
        }
    }
}

async fn send(ws: &mut Ws, value: Value) {
    ws.send(Message::text(value.to_string())).await.unwrap();
}

/// Reads `n` requests and returns them sorted by RPC tag.
async fn requests(ws: &mut Ws, n: usize) -> Vec<Value> {
    let mut all = Vec::new();
    for _ in 0..n {
        let message = recv(ws).await;
        assert_eq!(message["_tag"], "Request", "{message}");
        all.push(message);
    }
    all.sort_by_key(|m| m["tag"].as_str().unwrap().to_owned());
    all
}

#[tokio::test]
async fn session_acks_interrupts_resumes_and_replays_only_dispatch() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::connect(Credentials::bearer(base.parse().unwrap(), "bearer-1"));
    let shell = client.subscribe_shell();
    let thread = client.subscribe_thread("t1");

    let mut ws = accept_socket(&listener).await;
    let [shell_req, thread_req] = <[Value; 2]>::try_from(requests(&mut ws, 2).await).unwrap();
    assert_eq!(shell_req["tag"], "orchestration.subscribeShell");
    assert_eq!(shell_req["payload"], json!({}));
    assert_eq!(thread_req["payload"], json!({"threadId": "t1"}));
    let (shell_id, thread_id) = (shell_req["id"].clone(), thread_req["id"].clone());

    let snapshot = json!({"kind": "snapshot", "snapshot": {"snapshotSequence": 5, "projects": [], "threads": []}});
    send(
        &mut ws,
        json!({"_tag": "Chunk", "requestId": shell_id, "values": [snapshot]}),
    )
    .await;
    assert_eq!(
        recv(&mut ws).await,
        json!({"_tag": "Ack", "requestId": shell_id})
    );
    assert_eq!(shell.next_item().await.unwrap().unwrap(), snapshot);

    let events = [
        json!({"kind": "snapshot", "snapshotSequence": 3, "projection": {}}),
        json!({"kind": "event", "sequence": 4, "event": {"type": "run.updated"}}),
        json!({"kind": "event", "sequence": 4, "event": {"type": "run.updated"}}),
    ];
    send(
        &mut ws,
        json!({"_tag": "Chunk", "requestId": thread_id, "values": events}),
    )
    .await;
    assert_eq!(
        recv(&mut ws).await,
        json!({"_tag": "Ack", "requestId": thread_id})
    );
    assert_eq!(thread.next_item().await.unwrap().unwrap(), events[0]);
    assert_eq!(thread.next_item().await.unwrap().unwrap(), events[1]);

    drop(thread);
    assert_eq!(
        recv(&mut ws).await,
        json!({"_tag": "Interrupt", "requestId": thread_id, "interruptors": []})
    );

    let probe = tokio::spawn({
        let client = client.clone();
        async move { client.call("server.probe", json!({})).await }
    });
    let dispatch = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .dispatch_command(
                    json!({"type": "message.dispatch", "commandId": "c1", "text": "hi"}),
                )
                .await
        }
    });
    let action = client.subscribe_with(
        "git.runStackedAction",
        json!({"actionId": "a1", "cwd": "/r", "action": "push"}),
        Resume::Once,
    );
    let sent = requests(&mut ws, 3).await;
    assert_eq!(sent[0]["tag"], "git.runStackedAction");
    let sent = &sent[1..];
    assert_eq!(sent[0]["tag"], "orchestration.dispatchCommand");
    assert_eq!(sent[1]["tag"], "server.probe");
    ws.close(None).await.unwrap();
    assert_eq!(probe.await.unwrap(), Err(Error::Disconnected));
    assert_eq!(action.next_item().await, Some(Err(Error::Disconnected)));
    assert!(action.next_item().await.is_none());

    let mut ws = accept_socket(&listener).await;
    let [replayed, resumed] = <[Value; 2]>::try_from(requests(&mut ws, 2).await).unwrap();
    assert_eq!(resumed["tag"], "orchestration.subscribeShell");
    assert_eq!(resumed["payload"], json!({"afterSequence": 5}));
    assert_eq!(replayed["payload"], sent[0]["payload"]);
    send(
        &mut ws,
        json!({"_tag": "Exit", "requestId": replayed["id"], "exit": {"_tag": "Success", "value": {"sequence": 9}}}),
    )
    .await;
    assert_eq!(dispatch.await.unwrap(), Ok(json!({"sequence": 9})));

    let update =
        json!({"kind": "thread.updated", "sequence": 6, "location": "active", "thread": {}});
    send(
        &mut ws,
        json!({"_tag": "Chunk", "requestId": resumed["id"], "values": [update]}),
    )
    .await;
    // A one-shot action is never resent: the next message is this chunk's Ack.
    assert_eq!(
        recv(&mut ws).await,
        json!({"_tag": "Ack", "requestId": resumed["id"]})
    );
    assert_eq!(shell.next_item().await.unwrap().unwrap(), update);

    send(
        &mut ws,
        json!({"_tag": "Exit", "requestId": resumed["id"], "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"_tag": "EnvironmentAuthorizationError", "message": "scope"}}]}}),
    )
    .await;
    let failed = shell.next_item().await.unwrap().unwrap_err();
    assert_eq!(failed.to_string(), "scope");
    assert!(shell.next_item().await.is_none());
    client.shutdown();
}
