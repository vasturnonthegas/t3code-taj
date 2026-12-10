//! Protocol tests against an in-process fake server that speaks the Effect RPC envelopes.

use async_net::{TcpListener, TcpStream};
use async_tungstenite::WebSocketStream;
use async_tungstenite::tungstenite::Message;
use async_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use async_tungstenite::tungstenite::http::{HeaderMap, StatusCode};
use futures::channel::{mpsc, oneshot};
use futures::{FutureExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use t3_client::methods::{ServerProbe, SubscribeServerLifecycle};
use t3_client::*;

const WAIT: Duration = Duration::from_secs(5);

fn run<F: std::future::Future>(f: F) -> F::Output {
    async_io::block_on(f)
}

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    futures::select! {
        v = f.fuse() => v,
        _ = FutureExt::fuse(async_io::Timer::after(WAIT)) => panic!("timed out: {what}"),
    }
}

struct Fake {
    listener: TcpListener,
}

struct Conn {
    ws: WebSocketStream<TcpStream>,
    uri: String,
    headers: HeaderMap,
}

impl Fake {
    async fn bind() -> Self {
        Fake {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn base(&self) -> url::Url {
        format!("http://{}", self.listener.local_addr().unwrap())
            .parse()
            .unwrap()
    }

    async fn accept(&self) -> Conn {
        let (tcp, _) = within("accept", self.listener.accept()).await.unwrap();
        let seen = Arc::new(Mutex::new(None));
        let record = seen.clone();
        let ws = async_tungstenite::accept_hdr_async(tcp, move |req: &Request, res: Response| {
            *record.lock().unwrap() = Some((req.uri().to_string(), req.headers().clone()));
            Ok(res)
        })
        .await
        .unwrap();
        let (uri, headers) = seen.lock().unwrap().take().unwrap();
        Conn { ws, uri, headers }
    }

    async fn reject(&self, status: u16, body: &str) {
        let (tcp, _) = within("accept", self.listener.accept()).await.unwrap();
        let body = body.to_owned();
        let _ = async_tungstenite::accept_hdr_async(tcp, move |_: &Request, _: Response| {
            let mut res = ErrorResponse::new(Some(body));
            *res.status_mut() = StatusCode::from_u16(status).unwrap();
            Err(res)
        })
        .await;
    }

    /// Accepts a connection and answers the supervisor's readiness probe.
    async fn accept_ready(&self) -> Conn {
        let mut conn = self.accept().await;
        let probe = conn.recv_request().await;
        assert_eq!(probe["tag"], "server.probe");
        conn.exit_success(
            &probe["id"],
            json!({ "serverTime": "2026-12-10T00:00:00.000Z" }),
        )
        .await;
        conn
    }
}

impl Conn {
    /// Next text frame, skipping client heartbeat pings.
    async fn recv(&mut self) -> Value {
        loop {
            let frame = within("frame", self.ws.next()).await;
            match frame {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["_tag"] != "Ping" {
                        return v;
                    }
                }
                Some(Ok(Message::Close(_))) | None => return json!({ "_tag": "<closed>" }),
                Some(Ok(_)) => {}
                Some(Err(e)) => panic!("socket error: {e}"),
            }
        }
    }

    async fn recv_request(&mut self) -> Value {
        let v = self.recv().await;
        assert_eq!(v["_tag"], "Request", "{v}");
        assert_eq!(v["headers"], json!([]), "headers must always be sent");
        v
    }

    /// Asserts no frame other than Ping arrives for `d`.
    async fn silent_for(&mut self, d: Duration) {
        let deadline = async_io::Timer::after(d);
        futures::select! {
            v = self.recv().fuse() => panic!("expected silence, got {v}"),
            _ = FutureExt::fuse(deadline) => {}
        }
    }

    async fn send(&mut self, v: Value) {
        self.ws.send(Message::text(v.to_string())).await.unwrap();
    }

    async fn exit_success(&mut self, id: &Value, value: Value) {
        self.send(json!({ "_tag": "Exit", "requestId": id, "exit": { "_tag": "Success", "value": value } }))
            .await;
    }

    async fn exit_cause(&mut self, id: &Value, cause: Value) {
        self.send(json!({ "_tag": "Exit", "requestId": id, "exit": { "_tag": "Failure", "cause": cause } }))
            .await;
    }

    async fn chunk(&mut self, id: &Value, values: Value) {
        self.send(json!({ "_tag": "Chunk", "requestId": id, "values": values }))
            .await;
    }
}

/// Backoff sleeps handed to the test: it sees each delay and decides when it ends.
type Sleeps = mpsc::UnboundedReceiver<(Duration, oneshot::Sender<()>)>;

fn deps(randoms: Vec<f64>) -> (Deps, Sleeps) {
    let (tx, rx) = mpsc::unbounded();
    let mut randoms = randoms.into_iter();
    let deps = Deps {
        random: Box::new(move || randoms.next().expect("unexpected random draw")),
        sleep: Arc::new(move |d| {
            let (release, wait) = oneshot::channel();
            tx.unbounded_send((d, release)).unwrap();
            async move {
                let _ = wait.await;
            }
            .boxed()
        }),
    };
    (deps, rx)
}

fn config(fake: &Fake, tweak: impl FnOnce(&mut SessionConfig)) -> SupervisorConfig {
    let mut session = SessionConfig::new(fake.base(), Auth::Bearer("tok".into()));
    tweak(&mut session);
    let mut config = SupervisorConfig::new(session);
    config.discover = false;
    config
}

async fn connected(sup: &Supervisor) -> Session {
    within("connected", sup.connected()).await.unwrap()
}

#[test]
fn upgrade_carries_bearer_protocol_and_negotiation_params() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept().await;
        assert_eq!(conn.headers["authorization"], "Bearer tok");
        assert!(conn.headers.get("sec-websocket-protocol").is_none());
        for param in [
            "orchestrationProtocol=2",
            "frameParts=1",
            "ackWindow=4",
            "clientSurface=desktop",
        ] {
            assert!(conn.uri.contains(param), "{} lacks {param}", conn.uri);
        }
        let probe = conn.recv_request().await;
        assert_eq!(probe["id"], json!(0));
        assert_eq!(probe["payload"], json!({}));
        conn.exit_success(&probe["id"], json!({})).await;
        let session = connected(&sup).await;
        assert_eq!(session.generation(), 1);
    });
}

#[test]
fn ticket_auth_uses_the_query_and_no_authorization_header() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| c.auth = Auth::Ticket("t/1+".into())));
        let conn = fake.accept().await;
        assert!(conn.headers.get("authorization").is_none());
        assert!(conn.uri.contains("wsTicket=t%2F1%2B"), "{}", conn.uri);
        drop(sup);
    });
}

#[test]
fn replies_match_only_the_exact_request_id_type() {
    run(async {
        // String ids: a numeric reply with the same digits belongs to a different request.
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| c.id_kind = IdKind::String));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let call = session.call_raw("x.echo", &json!({ "n": 1 }));
        let (result, ()) = futures::join!(call, async {
            let req = conn.recv_request().await;
            assert_eq!(req["id"], json!("1"));
            conn.exit_success(&json!(1), json!("wrong")).await;
            conn.exit_success(&json!("1"), json!("right")).await;
        });
        assert_eq!(result.unwrap(), json!("right"));
        drop(sup);

        // Number ids: the string form is ignored the same way.
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept().await;
        let probe = conn.recv_request().await;
        conn.exit_success(&json!("0"), json!({})).await;
        conn.silent_for(Duration::from_millis(100)).await;
        assert!(
            sup.session().is_none(),
            "a string reply must not answer id 0"
        );
        conn.exit_success(&probe["id"], json!({})).await;
        connected(&sup).await;
    });
}

#[test]
fn exits_decode_success_failure_defect_and_interrupt() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let probe = || session.call::<ServerProbe>(&empty_payload());

        let (ok, ()) = futures::join!(probe(), async {
            let r = conn.recv_request().await;
            conn.exit_success(&r["id"], json!({ "serverTime": "now" }))
                .await;
        });
        assert_eq!(ok.unwrap().server_time.as_deref(), Some("now"));

        let (failed, ()) = futures::join!(probe(), async {
            let r = conn.recv_request().await;
            conn.exit_cause(
                &r["id"],
                json!([{ "_tag": "Fail", "error": {
                    "_tag": "EnvironmentAuthorizationError",
                    "message": "missing scope",
                    "requiredScope": "orchestration:read",
                }}]),
            )
            .await;
        });
        match failed {
            Err(RpcError::Failure(e)) => assert_eq!(e.message, "missing scope"),
            other => panic!("{other:?}"),
        }

        let (died, ()) = futures::join!(probe(), async {
            let r = conn.recv_request().await;
            conn.exit_cause(
                &r["id"],
                json!([{ "_tag": "Die", "defect": "Expected string" }]),
            )
            .await;
        });
        assert!(matches!(died, Err(RpcError::Defect(d)) if d == "Expected string"));

        let (interrupted, ()) = futures::join!(probe(), async {
            let r = conn.recv_request().await;
            conn.exit_cause(&r["id"], json!([{ "_tag": "Interrupt", "fiberId": null }]))
                .await;
        });
        assert!(matches!(interrupted, Err(RpcError::Interrupted)));

        let (bad, ()) = futures::join!(probe(), async {
            let r = conn.recv_request().await;
            conn.exit_success(&r["id"], json!({ "serverTime": 5 }))
                .await;
        });
        assert!(matches!(bad, Err(RpcError::Codec { .. })));
    });
}

#[test]
fn split_frames_are_reassembled() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let (result, ()) = futures::join!(session.call_raw("x.big", &json!({})), async {
            let r = conn.recv_request().await;
            let whole = json!({ "_tag": "Exit", "requestId": r["id"], "exit": { "_tag": "Success", "value": "joined" } })
                .to_string();
            let (a, b) = whole.split_at(10);
            conn.ws
                .send(Message::text(format!("\u{1e}{a}")))
                .await
                .unwrap();
            conn.ws.send(Message::text(b.to_owned())).await.unwrap();
        });
        assert_eq!(result.unwrap(), json!("joined"));
    });
}

#[test]
fn streams_ack_once_per_chunk_and_decode_typed_items() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let mut stream = session.stream_raw("subscribeX", &json!({}));
        assert!(futures::poll!(stream.next()).is_pending());
        let req = conn.recv_request().await;
        let id = req["id"].clone();
        conn.chunk(&id, json!([1, 2, 3])).await;
        conn.chunk(&id, json!([4])).await;
        let mut items = Vec::new();
        for _ in 0..4 {
            items.push(within("item", stream.next()).await.unwrap().unwrap());
        }
        assert_eq!(items, vec![json!(1), json!(2), json!(3), json!(4)]);
        // Four values in two chunks: exactly two acks, each with the request's id.
        assert_eq!(conn.recv().await, json!({ "_tag": "Ack", "requestId": id }));
        assert_eq!(conn.recv().await, json!({ "_tag": "Ack", "requestId": id }));
        conn.silent_for(Duration::from_millis(100)).await;
        conn.exit_success(&id, Value::Null).await;
        assert!(within("end", stream.next()).await.is_none());

        // Typed items come from the generated contract types.
        let mut lifecycle = session.stream::<SubscribeServerLifecycle>(&empty_payload());
        assert!(futures::poll!(lifecycle.next()).is_pending());
        let req = conn.recv_request().await;
        conn.chunk(
            &req["id"],
            json!([{ "version": 1, "sequence": 7, "type": "legacyThreadMigration",
            "payload": { "status": "complete", "totalThreadCount": 3 } }]),
        )
        .await;
        let item = within("typed item", lifecycle.next()).await.unwrap();
        match item {
            Ok(t3_contracts::types::ServerLifecycleStreamEvent::LegacyThreadMigration {
                sequence,
                ..
            }) => {
                assert_eq!(sequence, 7)
            }
            other => panic!("{other:?}"),
        }
    });
}

#[test]
fn negotiated_ack_window_batches_except_byte_windowed_streams() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| c.advertised_ack_window = Some(4)));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;

        let mut counted = session.stream_raw("subscribeServerConfig", &json!({}));
        let mut terminal = session.stream_raw("terminal.attach", &json!({}));
        assert!(futures::poll!(counted.next()).is_pending());
        let counted_id = conn.recv_request().await["id"].clone();
        assert!(futures::poll!(terminal.next()).is_pending());
        let terminal_id = conn.recv_request().await["id"].clone();

        for n in 0..4 {
            conn.chunk(&counted_id, json!([n])).await;
            within("counted", counted.next()).await.unwrap().unwrap();
        }
        assert_eq!(
            conn.recv().await,
            json!({ "_tag": "Ack", "requestId": counted_id })
        );
        conn.silent_for(Duration::from_millis(100)).await;

        for n in 0..2 {
            conn.chunk(&terminal_id, json!([n])).await;
            within("terminal", terminal.next()).await.unwrap().unwrap();
            assert_eq!(
                conn.recv().await,
                json!({ "_tag": "Ack", "requestId": terminal_id })
            );
        }
    });
}

#[test]
fn single_chunk_window_resets_partial_ack_batch() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| c.advertised_ack_window = Some(2)));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let mut stream = session.stream_raw("subscribeServerConfig", &Value::Null);
        assert!(futures::poll!(stream.next()).is_pending());
        let id = conn.recv_request().await["id"].clone();
        for window in [2, 1, 2] {
            session.set_advertised_ack_window(Some(window));
            conn.chunk(&id, json!([window])).await;
            assert_eq!(stream.next().await.unwrap().unwrap(), window);
            if window == 1 {
                assert_eq!(conn.recv().await["_tag"], "Ack");
            }
        }
        // FIFO barrier: if the old partial batch survived, a premature Ack precedes Interrupt.
        drop(stream);
        assert_eq!(conn.recv().await["_tag"], "Interrupt");
    });
}

#[test]
fn dropping_a_stream_or_call_interrupts_and_settles_locally() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;

        let mut stream = session.stream_raw("subscribeX", &json!({}));
        assert!(futures::poll!(stream.next()).is_pending());
        let id = conn.recv_request().await["id"].clone();
        drop(stream);
        assert_eq!(
            conn.recv().await,
            json!({ "_tag": "Interrupt", "requestId": id })
        );

        let mut call = session.call_raw("x.slow", &json!({}));
        assert!(futures::poll!(&mut call).is_pending());
        let id = conn.recv_request().await["id"].clone();
        drop(call);
        assert_eq!(
            conn.recv().await,
            json!({ "_tag": "Interrupt", "requestId": id })
        );

        // The server sends nothing back for an interrupted id; the session keeps working,
        // and a late Exit for it is ignored.
        conn.exit_success(&id, json!("late")).await;
        let (next, ()) = futures::join!(session.call_raw("x.next", &json!({})), async {
            let r = conn.recv_request().await;
            conn.exit_success(&r["id"], json!("ok")).await;
        });
        assert_eq!(next.unwrap(), json!("ok"));
    });
}

#[test]
fn defect_without_request_id_fails_every_in_flight_request() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let mut a = session.call_raw("x.a", &json!({}));
        let mut b = session.stream_raw("x.b", &json!({}));
        assert!(futures::poll!(&mut a).is_pending());
        assert!(futures::poll!(b.next()).is_pending());
        conn.recv_request().await;
        conn.recv_request().await;
        conn.send(json!({ "_tag": "Defect", "defect": "Unknown request tag: Bogus" }))
            .await;
        let defect = json!("Unknown request tag: Bogus");
        assert!(matches!(within("a", a).await,
            Err(RpcError::Transport(TransportError::ProtocolDefect(d))) if d == defect));
        assert!(matches!(
            within("b", b.next()).await,
            Some(Err(RpcError::Transport(TransportError::ProtocolDefect(_))))
        ));
        assert!(session.is_open());
    });
}

#[test]
fn idle_client_pings_and_any_frame_answers_them() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| {
            c.ping_interval = Duration::from_millis(100);
            c.ping_timeout = Duration::from_millis(400);
        }));
        let mut conn = fake.accept_ready().await;
        connected(&sup).await;
        for _ in 0..3 {
            let ping = within("ping", conn.ws.next()).await.unwrap().unwrap();
            assert_eq!(ping.to_text().unwrap(), r#"{"_tag":"Ping"}"#);
            conn.send(json!({ "_tag": "Pong" })).await;
        }
        assert!(matches!(
            sup.state(),
            ConnectionState::Connected { generation: 1 }
        ));
    });
}

#[test]
fn unanswered_pings_drop_the_socket_and_reconnect_quickly() {
    run(async {
        let fake = Fake::bind().await;
        let (deps, mut sleeps) = deps(vec![1.0]);
        let sup = Supervisor::start_with(
            config(&fake, |c| {
                c.ping_interval = Duration::from_millis(50);
                c.ping_timeout = Duration::from_millis(150);
            }),
            deps,
        );
        let _conn = fake.accept_ready().await;
        connected(&sup).await;
        let (delay, release) = within("backoff", sleeps.next()).await.unwrap();
        assert_eq!(delay, Duration::from_millis(250));
        match sup.state() {
            ConnectionState::Reconnecting {
                last_error: ConnectError::Disconnected(Disconnect::PingTimeout),
                attempt: 2,
                ..
            } => {}
            other => panic!("{other:?}"),
        }
        release.send(()).unwrap();
        let _conn = fake.accept_ready().await;
        assert_eq!(connected(&sup).await.generation(), 2);
    });
}

#[test]
fn reconnect_jitters_the_first_retry_and_never_resends_in_flight_mutations() {
    run(async {
        let fake = Fake::bind().await;
        let (deps, mut sleeps) = deps(vec![0.0, 1.0]);
        let sup = Supervisor::start_with(config(&fake, |_| {}), deps);
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;

        let mut mutation = session.call_raw(
            "orchestration.dispatchCommand",
            &json!({ "commandId": "c1" }),
        );
        assert!(futures::poll!(&mut mutation).is_pending());
        assert_eq!(
            conn.recv_request().await["tag"],
            "orchestration.dispatchCommand"
        );
        drop(conn);
        assert!(matches!(
            within("lost", mutation).await,
            Err(RpcError::Transport(TransportError::Lost))
        ));
        // The old session stays dead; a call on it is never sent anywhere.
        assert!(matches!(
            session.call_raw("x.after", &json!({})).await,
            Err(RpcError::Transport(TransportError::NotSent))
        ));

        // First loss of an established session: 250 * (0.5 + 0/2) = 125 ms.
        let (delay, release) = within("first backoff", sleeps.next()).await.unwrap();
        assert_eq!(delay, Duration::from_millis(125));
        release.send(()).unwrap();
        let mut conn = fake.accept().await;
        let probe = conn.recv_request().await;
        assert_eq!(probe["tag"], "server.probe");
        assert_eq!(probe["id"], json!(0), "a new session starts a new id space");
        conn.exit_success(&probe["id"], json!({})).await;
        assert_eq!(connected(&sup).await.generation(), 2);
        conn.silent_for(Duration::from_millis(300)).await;

        // A second quick loss climbs the ladder: retry_delay(1, 1.0) = 4 s.
        drop(conn);
        let (delay, _release) = within("second backoff", sleeps.next()).await.unwrap();
        assert_eq!(delay, Duration::from_millis(4_000));
    });
}

#[test]
fn unauthorized_upgrade_parks_until_retry() {
    run(async {
        let fake = Fake::bind().await;
        let (deps, _sleeps) = deps(vec![]);
        let sup = Supervisor::start_with(config(&fake, |_| {}), deps);
        fake.reject(401, r#"{"_tag":"EnvironmentAuthInvalidError","code":"auth_invalid","reason":"invalid_credential"}"#)
            .await;
        match within("failed", sup.connected()).await {
            Err(ConnectError::Unauthorized {
                status: 401,
                body: Some(body),
            }) => {
                assert_eq!(body["reason"], "invalid_credential")
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            sup.call::<ServerProbe>(&empty_payload()).await,
            Err(RpcError::Transport(TransportError::NotSent))
        ));
        sup.retry();
        let _conn = fake.accept_ready().await;
        connected(&sup).await;
    });
}

#[test]
fn protocol_mismatch_is_blocked_too() {
    run(async {
        let fake = Fake::bind().await;
        let (deps, _sleeps) = deps(vec![]);
        let sup = Supervisor::start_with(config(&fake, |_| {}), deps);
        fake.reject(
            426,
            r#"{"code":"orchestration_protocol_incompatible","orchestrationProtocolVersion":2}"#,
        )
        .await;
        assert!(matches!(
            within("failed", sup.connected()).await,
            Err(ConnectError::ProtocolIncompatible { .. })
        ));
    });
}

#[test]
fn shutdown_interrupts_streams_then_sends_eof() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let mut stream = session.stream_raw("subscribeX", &json!({}));
        assert!(futures::poll!(stream.next()).is_pending());
        let id = conn.recv_request().await["id"].clone();

        let mut states = sup.watch_state();
        sup.shutdown();
        assert_eq!(
            conn.recv().await,
            json!({ "_tag": "Interrupt", "requestId": id })
        );
        assert_eq!(conn.recv().await, json!({ "_tag": "Eof" }));
        assert_eq!(conn.recv().await["_tag"], "<closed>");
        assert!(matches!(
            within("stream end", stream.next()).await,
            Some(Err(RpcError::Transport(TransportError::Closed)))
        ));
        within(
            "closed",
            states.wait_for(|s| matches!(s, ConnectionState::Closed)),
        )
        .await;
        assert!(matches!(
            session.call_raw("x", &json!({})).await,
            Err(RpcError::Transport(TransportError::Closed))
        ));
    });
}

// Peek at the start of a frame larger than the TCP buffers, but never drain it.
// This synchronizes on an actual write, not on how fast the I/O thread starts.
async fn blocked_write(session: &Session, conn: &Conn) -> CallFuture<Value, Value> {
    let mut call = session.call_raw("large", &Value::String("x".repeat(16 * 1024 * 1024)));
    assert!(futures::poll!(&mut call).is_pending());
    assert_eq!(
        within("write started", conn.ws.get_ref().peek(&mut [0]))
            .await
            .unwrap(),
        1
    );
    call
}

#[test]
fn stalled_write_loses_the_session() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| {
            c.ping_interval = Duration::from_secs(60);
            c.ping_timeout = Duration::from_millis(200);
        }));
        let conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let call = blocked_write(&session, &conn).await;
        assert!(matches!(
            within("stalled write", call).await,
            Err(RpcError::Transport(TransportError::Lost))
        ));
        assert!(!session.is_open());
        sup.shutdown();
        assert!(matches!(
            within(
                "shutdown",
                sup.watch_state()
                    .wait_for(|s| matches!(s, ConnectionState::Closed))
            )
            .await,
            Some(ConnectionState::Closed)
        ));
    });
}

#[test]
fn shutdown_does_not_wait_for_a_stalled_write() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |c| {
            c.ping_interval = Duration::from_secs(60);
            c.ping_timeout = Duration::from_secs(60);
        }));
        let conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let _call = blocked_write(&session, &conn).await;
        sup.shutdown();
        assert!(matches!(
            within(
                "shutdown with a full socket",
                sup.watch_state()
                    .wait_for(|s| matches!(s, ConnectionState::Closed))
            )
            .await,
            Some(ConnectionState::Closed)
        ));
        assert!(matches!(
            session.call_raw("late", &Value::Null).await,
            Err(RpcError::Transport(TransportError::Closed))
        ));
    });
}

#[test]
fn local_close_after_peer_close_stays_closed() {
    run(async {
        let fake = Fake::bind().await;
        let sup = Supervisor::start(config(&fake, |_| {}));
        let mut conn = fake.accept_ready().await;
        let session = connected(&sup).await;
        let mut sessions = sup.watch_session();
        conn.ws.close(None).await.unwrap();
        within("loss", sessions.wait_for(Option::is_none))
            .await
            .unwrap();
        session.close();
        assert!(matches!(
            session.call_raw("late", &Value::Null).await,
            Err(RpcError::Transport(TransportError::Closed))
        ));
    });
}
