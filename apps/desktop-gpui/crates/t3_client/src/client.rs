//! One supervised `/ws` RPC session per server. A single tokio task owns the socket, every
//! in-flight call and every subscription; handles talk to it over a channel, so callers on any
//! executor (GPUI included) can await results without touching tokio I/O.

use std::collections::HashMap;
use std::mem;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::{SinkExt as _, Stream, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::auth::{self, Credentials, Secret};
use crate::backoff::Backoff;
use crate::cursor::{Cursor, Resume};
use crate::envelope::{Cause, Exit, FromClient, FromServer, RequestId};
use crate::{ConnectionState, Error};

const IDLE_BEFORE_PING: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(15);
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Reply = oneshot::Sender<Result<Value, Error>>;
pub type StreamItem = Result<Value, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SubscriptionId(u64);

enum Op {
    Call(Call),
    Subscribe(SubscriptionId, Sub),
    Unsubscribe(SubscriptionId),
    Reconnect,
    Shutdown,
}

struct Call {
    tag: String,
    payload: Value,
    /// Resent on the next session if the socket drops before the answer. Only safe for
    /// commands the server dedupes, i.e. `message.dispatch` with its `commandId`.
    replay: bool,
    reply: Reply,
}

struct Sub {
    tag: String,
    payload: Value,
    cursor: Cursor,
    sink: async_channel::Sender<StreamItem>,
    request: Option<RequestId>,
}

/// Cheap, cloneable handle to a client. The background task stops after [`Client::shutdown`] or
/// once every handle and subscription is dropped.
#[derive(Clone)]
pub struct Client {
    ops: mpsc::UnboundedSender<Op>,
    state: watch::Receiver<ConnectionState>,
    ids: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Client {
    /// Starts the client on the current tokio runtime. Panics outside one.
    pub fn connect(credentials: Credentials) -> Self {
        Self::connect_on(&tokio::runtime::Handle::current(), credentials)
    }

    pub fn connect_on(runtime: &tokio::runtime::Handle, credentials: Credentials) -> Self {
        let (ops_tx, ops_rx) = mpsc::unbounded_channel();
        let (state_tx, state_rx) = watch::channel(ConnectionState::Connecting);
        let supervisor = Supervisor {
            credentials,
            http: reqwest::Client::new(),
            bearer: None,
            ops: ops_rx,
            state: state_tx,
            subs: HashMap::new(),
            queued: Vec::new(),
            inflight: HashMap::new(),
            streams: HashMap::new(),
            next_request: 0,
            backoff: Backoff::default(),
        };
        runtime.spawn(supervisor.run());
        Self {
            ops: ops_tx,
            state: state_rx,
            ids: Default::default(),
        }
    }

    /// Connection state; `changed().await` works on any executor.
    pub fn state(&self) -> watch::Receiver<ConnectionState> {
        self.state.clone()
    }

    /// One unary RPC, queued as soon as this is called (polling only waits for the answer).
    /// Calls made while disconnected wait for the next session; a call that was sent when the
    /// socket dropped fails with [`Error::Disconnected`].
    pub fn call(
        &self,
        tag: &str,
        payload: Value,
    ) -> impl Future<Output = Result<Value, Error>> + Send + 'static {
        self.call_inner(tag, payload, false)
    }

    fn call_inner(
        &self,
        tag: &str,
        payload: Value,
        replay: bool,
    ) -> impl Future<Output = Result<Value, Error>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let sent = self.ops.send(Op::Call(Call {
            tag: tag.into(),
            payload,
            replay,
            reply,
        }));
        async move {
            sent.map_err(|_| Error::Closed)?;
            answer.await.unwrap_or(Err(Error::Closed))
        }
    }

    /// A stream RPC that restarts with the same payload after a reconnect.
    pub fn subscribe(&self, tag: &str, payload: Value) -> Subscription {
        self.subscribe_with(tag, payload, Resume::Restart)
    }

    pub fn subscribe_with(&self, tag: &str, payload: Value, resume: Resume) -> Subscription {
        let id = SubscriptionId(self.ids.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let (sink, items) = async_channel::unbounded();
        let sub = Sub {
            tag: tag.into(),
            payload,
            cursor: Cursor::new(resume),
            sink,
            request: None,
        };
        if self.ops.send(Op::Subscribe(id, sub)).is_err() {
            items.close();
        }
        Subscription {
            id,
            items: Box::pin(items),
            ops: self.ops.clone(),
        }
    }

    /// `subscribeServerConfig`: a `{type: "snapshot", config}` item, then deltas.
    pub fn subscribe_server_config(&self) -> Subscription {
        self.subscribe("subscribeServerConfig", json!({}))
    }

    /// `orchestration.subscribeShell`: project and thread list; resumes from its cursor.
    pub fn subscribe_shell(&self) -> Subscription {
        self.subscribe_with(
            "orchestration.subscribeShell",
            json!({}),
            Resume::AfterSequence,
        )
    }

    /// `orchestration.subscribeThread`: one thread's snapshot then events; resumes from its cursor.
    pub fn subscribe_thread(&self, thread_id: &str) -> Subscription {
        self.subscribe_with(
            "orchestration.subscribeThread",
            json!({ "threadId": thread_id }),
            Resume::AfterSequence,
        )
    }

    /// `orchestration.subscribeCommandOutput`: live output frames of one command turn item.
    pub fn subscribe_command_output(&self, thread_id: &str, item_id: &str) -> Subscription {
        self.subscribe(
            "orchestration.subscribeCommandOutput",
            json!({ "threadId": thread_id, "itemId": item_id }),
        )
    }

    /// `orchestration.dispatchCommand`, queued immediately. Fills in a `commandId` when missing. Only
    /// `message.dispatch` is resent after a dropped socket (same `commandId`, server dedupes).
    pub fn dispatch_command(
        &self,
        mut command: Value,
    ) -> impl Future<Output = Result<Value, Error>> + Send + 'static {
        if let Some(fields) = command.as_object_mut() {
            fields
                .entry("commandId")
                .or_insert_with(|| uuid::Uuid::new_v4().to_string().into());
        }
        let replay = command.get("type").and_then(Value::as_str) == Some("message.dispatch");
        self.call_inner("orchestration.dispatchCommand", command, replay)
    }

    /// Drops the current socket and reconnects now (subscriptions resume from their cursors).
    pub fn reconnect(&self) {
        let _ = self.ops.send(Op::Reconnect);
    }

    pub fn shutdown(&self) {
        let _ = self.ops.send(Op::Shutdown);
    }
}

/// Items of one stream RPC. Ends after an `Err` item, on success exit, or at shutdown.
/// Dropping it interrupts the stream on the server.
pub struct Subscription {
    id: SubscriptionId,
    items: Pin<Box<async_channel::Receiver<StreamItem>>>,
    ops: mpsc::UnboundedSender<Op>,
}

impl Subscription {
    pub async fn next_item(&self) -> Option<StreamItem> {
        self.items.recv().await.ok()
    }
}

impl Stream for Subscription {
    type Item = StreamItem;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.items.as_mut().poll_next(cx)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.ops.send(Op::Unsubscribe(self.id));
    }
}

enum SessionEnd {
    Shutdown,
    Lost(String),
}

struct Supervisor {
    credentials: Credentials,
    http: reqwest::Client,
    bearer: Option<String>,
    ops: mpsc::UnboundedReceiver<Op>,
    state: watch::Sender<ConnectionState>,
    subs: HashMap<SubscriptionId, Sub>,
    /// Calls not yet sent on any socket.
    queued: Vec<Call>,
    inflight: HashMap<RequestId, Call>,
    streams: HashMap<RequestId, SubscriptionId>,
    next_request: u64,
    backoff: Backoff,
}

impl Supervisor {
    async fn run(mut self) {
        loop {
            let error = match self.open().await {
                Ok(socket) => {
                    self.state.send_replace(ConnectionState::Connected);
                    let started = Instant::now();
                    let end = self.session(socket).await;
                    self.backoff.session_ended(started.elapsed());
                    self.end_session();
                    match end {
                        SessionEnd::Shutdown => break,
                        SessionEnd::Lost(reason) => reason,
                    }
                }
                Err(Error::Unauthorized(message)) => {
                    self.fail_all(&Error::Unauthorized(message.clone()));
                    self.state.send_replace(ConnectionState::Failed(message));
                    if self.wait_for_reconnect().await {
                        continue;
                    }
                    break;
                }
                Err(error) => error.to_string(),
            };
            tracing::warn!("t3 connection lost: {error}");
            let delay = self.backoff.next_delay(rand::random::<f64>());
            self.state.send_replace(ConnectionState::Reconnecting {
                attempt: self.backoff.attempt(),
                error,
            });
            if !self.idle_for(delay).await {
                break;
            }
        }
        self.fail_all(&Error::Closed);
        self.state.send_replace(ConnectionState::Closed);
    }

    async fn open(&mut self) -> Result<Socket, Error> {
        let base = self.credentials.http_base.clone();
        let ticket = match self.ticket(&base).await {
            Err(Error::Unauthorized(_))
                if matches!(self.credentials.secret, Secret::BootstrapToken(_)) =>
            {
                // The server restarted or revoked the session: sign in again once.
                self.bearer = None;
                self.ticket(&base).await?
            }
            other => other?,
        };
        let url = auth::socket_url(&base, &ticket)?;
        let (socket, _) =
            tokio::time::timeout(OPEN_TIMEOUT, tokio_tungstenite::connect_async(url.as_str()))
                .await
                .map_err(|_| Error::Socket("socket open timed out".into()))?
                .map_err(|e| Error::Socket(e.to_string()))?;
        Ok(socket)
    }

    async fn ticket(&mut self, base: &url::Url) -> Result<String, Error> {
        let bearer = match (&self.bearer, &self.credentials.secret) {
            (Some(bearer), _) => bearer.clone(),
            (None, Secret::Bearer(bearer)) => bearer.clone(),
            (None, Secret::BootstrapToken(token)) => {
                let bearer = auth::exchange_bootstrap_token(&self.http, base, token).await?;
                self.bearer = Some(bearer.clone());
                bearer
            }
        };
        auth::websocket_ticket(&self.http, base, &bearer).await
    }

    /// Handles ops while disconnected. False on shutdown.
    async fn idle_for(&mut self, delay: Duration) -> bool {
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return true,
                op = self.ops.recv() => match op {
                    None | Some(Op::Shutdown) => return false,
                    Some(Op::Reconnect) => return true,
                    Some(op) => self.apply_offline(op),
                },
            }
        }
    }

    /// After a fatal error: keep accepting ops until asked to reconnect. False on shutdown.
    async fn wait_for_reconnect(&mut self) -> bool {
        loop {
            match self.ops.recv().await {
                None | Some(Op::Shutdown) => return false,
                Some(Op::Reconnect) => {
                    self.state.send_replace(ConnectionState::Connecting);
                    return true;
                }
                Some(op) => self.apply_offline(op),
            }
        }
    }

    fn apply_offline(&mut self, op: Op) {
        match op {
            Op::Call(call) => self.queued.push(call),
            Op::Subscribe(id, sub) => {
                self.subs.insert(id, sub);
            }
            Op::Unsubscribe(id) => {
                self.subs.remove(&id);
            }
            Op::Reconnect | Op::Shutdown => {}
        }
    }

    fn fail_all(&mut self, error: &Error) {
        for call in self.queued.drain(..) {
            let _ = call.reply.send(Err(error.clone()));
        }
        for (_, sub) in self.subs.drain() {
            let _ = sub.sink.try_send(Err(error.clone()));
        }
    }

    fn next_id(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    async fn session(&mut self, socket: Socket) -> SessionEnd {
        let (mut sink, mut frames) = socket.split();
        let mut outbox: Vec<FromClient> = Vec::new();
        let ids: Vec<SubscriptionId> = self.subs.keys().copied().collect();
        for id in ids {
            outbox.push(self.start_stream(id));
        }
        for call in mem::take(&mut self.queued) {
            outbox.push(self.start_call(call));
        }
        let mut last_frame = Instant::now();
        let mut ping_sent: Option<Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            for message in outbox.drain(..) {
                if let Err(error) = sink.send(Message::text(message.to_text())).await {
                    return SessionEnd::Lost(error.to_string());
                }
            }
            tokio::select! {
                op = self.ops.recv() => match op {
                    None | Some(Op::Shutdown) => {
                        let _ = sink.send(Message::text(FromClient::Eof.to_text())).await;
                        let _ = sink.close().await;
                        return SessionEnd::Shutdown;
                    }
                    Some(Op::Reconnect) => return SessionEnd::Lost("reconnect requested".into()),
                    Some(Op::Call(call)) => outbox.push(self.start_call(call)),
                    Some(Op::Subscribe(id, sub)) => {
                        self.subs.insert(id, sub);
                        outbox.push(self.start_stream(id));
                    }
                    Some(Op::Unsubscribe(id)) => {
                        if let Some(request) = self.subs.remove(&id).and_then(|sub| sub.request) {
                            self.streams.remove(&request);
                            outbox.push(FromClient::interrupt(request));
                        }
                    }
                },
                frame = frames.next() => {
                    last_frame = Instant::now();
                    ping_sent = None;
                    match frame {
                        Some(Ok(Message::Text(text))) => match FromServer::decode_frame(&text) {
                            Ok(messages) => {
                                for message in messages {
                                    if let Err(reason) = self.handle(message, &mut outbox) {
                                        return SessionEnd::Lost(reason);
                                    }
                                }
                            }
                            Err(error) => tracing::warn!("undecodable frame: {error}"),
                        },
                        Some(Ok(Message::Close(close))) => {
                            return SessionEnd::Lost(format!("server closed the socket: {close:?}"));
                        }
                        Some(Ok(_)) => {}
                        Some(Err(error)) => return SessionEnd::Lost(error.to_string()),
                        None => return SessionEnd::Lost("socket ended".into()),
                    }
                }
                _ = tick.tick() => match ping_sent {
                    Some(sent) if sent.elapsed() >= PING_TIMEOUT => {
                        return SessionEnd::Lost("ping timed out".into());
                    }
                    None if last_frame.elapsed() >= IDLE_BEFORE_PING => {
                        ping_sent = Some(Instant::now());
                        outbox.push(FromClient::Ping);
                    }
                    _ => {}
                },
            }
        }
    }

    fn start_call(&mut self, call: Call) -> FromClient {
        let id = self.next_id();
        let message = FromClient::request(id, call.tag.clone(), call.payload.clone());
        self.inflight.insert(id, call);
        message
    }

    fn start_stream(&mut self, sub_id: SubscriptionId) -> FromClient {
        let id = self.next_id();
        let sub = self.subs.get_mut(&sub_id).expect("started streams exist");
        sub.request = Some(id);
        self.streams.insert(id, sub_id);
        FromClient::request(id, sub.tag.clone(), sub.cursor.payload(&sub.payload))
    }

    fn handle(&mut self, message: FromServer, outbox: &mut Vec<FromClient>) -> Result<(), String> {
        match message {
            FromServer::Chunk { request_id, values } => {
                let Some(sub) = self
                    .streams
                    .get(&request_id)
                    .and_then(|id| self.subs.get_mut(id))
                else {
                    return Ok(());
                };
                for value in values {
                    if sub.cursor.accept(&value) {
                        let _ = sub.sink.try_send(Ok(value));
                    }
                }
                outbox.push(FromClient::Ack { request_id });
            }
            FromServer::Exit { request_id, exit } => {
                let result = match exit {
                    Exit::Success { value } => Ok(value),
                    Exit::Failure { cause } => Err(Error::from_cause(cause)),
                };
                if let Some(call) = self.inflight.remove(&request_id) {
                    let _ = call.reply.send(result);
                } else if let Some(sub) = self
                    .streams
                    .remove(&request_id)
                    .and_then(|id| self.subs.remove(&id))
                    && let Err(error) = result
                {
                    let _ = sub.sink.try_send(Err(error));
                }
            }
            FromServer::Defect { defect } => return Err(format!("server defect: {defect}")),
            FromServer::Pong => {}
        }
        Ok(())
    }

    fn end_session(&mut self) {
        self.streams.clear();
        self.subs.retain(|_, sub| {
            if sub.cursor.resume() == Resume::Once && sub.request.is_some() {
                let _ = sub.sink.try_send(Err(Error::Disconnected));
                sub.sink.close();
                return false;
            }
            sub.request = None;
            true
        });
        let mut replays = Vec::new();
        for (_, call) in self.inflight.drain() {
            if call.replay {
                replays.push(call);
            } else {
                let _ = call.reply.send(Err(Error::Disconnected));
            }
        }
        replays.append(&mut self.queued);
        self.queued = replays;
    }
}

impl Error {
    fn from_cause(cause: Vec<Cause>) -> Self {
        let message = cause
            .iter()
            .map(|cause| match cause {
                Cause::Fail { error } => error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| error.get("_tag").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| error.to_string()),
                Cause::Die { defect } => format!("defect: {defect}"),
                Cause::Interrupt { .. } => "interrupted".into(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        Self::Rpc { message, cause }
    }
}
