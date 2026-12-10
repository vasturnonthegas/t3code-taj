//! One WebSocket RPC session: a cloneable [`Session`] handle plus the I/O driver that owns
//! the socket. A session never outlives its socket; reconnecting creates a new one.

use crate::error::{ConnectError, Disconnect, RpcError, TransportError};
use crate::wire::{FrameJoiner, Inbound, Outbound, RequestId, WireExit};
use crate::{Credential, StreamMethod, UnaryMethod};
use async_tungstenite::tungstenite::{self, Message, client::IntoClientRequest, http};
use futures::channel::{mpsc, oneshot};
use futures::{FutureExt, Stream, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use url::Url;

/// packages/shared/src/socketFrameParts.ts:9 — the most chunks one Ack may cover.
pub(crate) const MAX_ACK_WINDOW: u32 = 4;
/// packages/shared/src/socketFrameParts.ts:12-15 — always acked 1-for-1.
const BYTE_WINDOWED_STREAMS: [&str; 2] = ["terminal.attach", "terminal.observe"];

#[derive(Debug, Clone)]
pub enum Auth {
    /// `Authorization: Bearer` on the upgrade itself (no ticket round trip).
    Bearer(Credential),
    /// Mint a fresh `rpc` wsTicket with this bearer token before every connect attempt.
    TicketFromBearer(Credential),
    /// A ticket the caller minted. Tickets are short-lived, so reconnects will need a new one.
    Ticket(Credential),
}

/// Which JSON type new request ids use. Integers match Effect's own client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IdKind {
    #[default]
    Number,
    String,
}

/// Analytics query parameters (`packages/contracts/src/baseSchemas.ts:346-368`).
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub surface: &'static str,
    pub device_type: &'static str,
    pub os: &'static str,
    pub app_version: Option<String>,
}

impl Default for ClientInfo {
    fn default() -> Self {
        ClientInfo {
            surface: "desktop",
            device_type: "desktop",
            os: match std::env::consts::OS {
                "macos" => "macOS",
                "windows" => "Windows",
                "linux" => "Linux",
                _ => "other",
            },
            app_version: None,
        }
    }
}

#[derive(Clone)]
pub struct SessionConfig {
    /// e.g. `http://127.0.0.1:3773`. Used for discovery, tickets and token exchange.
    pub http_base: Url,
    /// Defaults to `http_base` with a ws(s) scheme and path `/ws`.
    pub ws_url: Option<Url>,
    pub auth: Auth,
    pub id_kind: IdKind,
    pub client: ClientInfo,
    /// Last `capabilities.wsAckWindow` the server advertised. `None` acks every chunk.
    pub advertised_ack_window: Option<u32>,
    pub ping_interval: Duration,
    pub ping_timeout: Duration,
    pub open_timeout: Duration,
}

impl fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Full URLs can contain userinfo, pairing codes or ticket query parameters.
        f.debug_struct("SessionConfig")
            .field(
                "http_origin",
                &self.http_base.origin().ascii_serialization(),
            )
            .field(
                "ws_origin",
                &self
                    .ws_url
                    .as_ref()
                    .map(|u| u.origin().ascii_serialization()),
            )
            .field("auth", &self.auth)
            .field("id_kind", &self.id_kind)
            .field("advertised_ack_window", &self.advertised_ack_window)
            .field("ping_interval", &self.ping_interval)
            .field("ping_timeout", &self.ping_timeout)
            .field("open_timeout", &self.open_timeout)
            .finish_non_exhaustive()
    }
}

impl SessionConfig {
    pub fn new(http_base: Url, auth: Auth) -> Self {
        SessionConfig {
            http_base,
            ws_url: None,
            auth,
            id_kind: IdKind::Number,
            client: ClientInfo::default(),
            advertised_ack_window: None,
            // packages/client-runtime/src/rpc/session.ts:66-67, rpc/protocol.ts:13
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(15),
            open_timeout: Duration::from_secs(15),
        }
    }

    pub(crate) fn socket_url(&self, ticket: Option<&str>) -> Result<Url, ConnectError> {
        let mut url = match &self.ws_url {
            Some(url) => url.clone(),
            None => {
                let mut url = self.http_base.join("/ws").map_err(bad_url)?;
                let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
                url.set_scheme(scheme)
                    .map_err(|()| ConnectError::Transport("bad ws scheme".into()))?;
                url
            }
        };
        let existing: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| {
                !matches!(
                    k.as_ref(),
                    "orchestrationProtocol" | "frameParts" | "ackWindow" | "wsTicket"
                )
            })
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let mut query = url.query_pairs_mut();
        query.clear().extend_pairs(&existing);
        query.append_pair("orchestrationProtocol", "2");
        // packages/client-runtime/src/rpc/session.ts:422-424
        query.append_pair("frameParts", "1");
        query.append_pair("ackWindow", &MAX_ACK_WINDOW.to_string());
        let mut set = |key: &str, value: &str| {
            if !existing.iter().any(|(k, _)| k == key) {
                query.append_pair(key, value);
            }
        };
        set("clientSurface", self.client.surface);
        set("clientDeviceType", self.client.device_type);
        set("clientOs", self.client.os);
        if let Some(version) = &self.client.app_version {
            set("clientAppVersion", version);
        }
        if let Some(ticket) = ticket {
            query.append_pair("wsTicket", ticket);
        }
        drop(query);
        Ok(url)
    }
}

fn bad_url(e: url::ParseError) -> ConnectError {
    ConnectError::Transport(format!("bad url: {e}"))
}

/// packages/client-runtime/src/rpc/session.ts:73-76
pub(crate) fn resolve_ack_window(advertised: Option<u32>) -> u32 {
    advertised.unwrap_or(1).clamp(1, MAX_ACK_WINDOW)
}

pub(crate) enum Settled {
    Success(Option<Box<RawValue>>),
    Failure(WireExit),
    Transport(TransportError),
}

enum StreamEvent {
    Chunk(Vec<Box<RawValue>>),
    End(Settled),
}

enum Sink {
    Unary(oneshot::Sender<Settled>),
    Stream(mpsc::UnboundedSender<StreamEvent>),
}

enum Command {
    Request {
        id: RequestId,
        tag: Arc<str>,
        payload: Box<RawValue>,
        sink: Sink,
    },
    Ack(RequestId),
    Interrupt(RequestId),
    SetAckWindow(Option<u32>),
    Close,
}

const OPEN: u8 = 0;
const LOST: u8 = 1;
const CLOSED: u8 = 2;

// Captured when the driver future is constructed, even if it is never polled.
struct DriverStatus(Arc<AtomicU8>);

impl DriverStatus {
    fn mark_lost(&self) -> bool {
        self.0
            .compare_exchange(OPEN, LOST, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

impl Drop for DriverStatus {
    fn drop(&mut self) {
        self.mark_lost();
    }
}

struct Shared {
    commands: mpsc::UnboundedSender<Command>,
    next_id: AtomicU64,
    id_kind: IdKind,
    status: Arc<AtomicU8>,
    generation: u64,
}

impl Shared {
    fn next_id(&self) -> RequestId {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self.id_kind {
            IdKind::Number => RequestId::Number(n),
            IdKind::String => RequestId::String(n.to_string()),
        }
    }

    fn unavailable(&self) -> TransportError {
        match self.status.load(Ordering::Acquire) {
            CLOSED => TransportError::Closed,
            _ => TransportError::NotSent,
        }
    }

    fn interrupted(&self) -> TransportError {
        if self.status.load(Ordering::Acquire) == CLOSED {
            TransportError::Closed
        } else {
            TransportError::Lost
        }
    }

    fn send(&self, command: Command) -> Result<(), TransportError> {
        if self.status.load(Ordering::Acquire) != OPEN {
            return Err(self.unavailable());
        }
        self.commands
            .unbounded_send(command)
            .map_err(|_| self.unavailable())
    }
}

/// A handle to one live RPC session. Cheap to clone; all clones share the socket.
#[derive(Clone)]
pub struct Session {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("generation", &self.shared.generation)
            .finish()
    }
}

impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

impl Session {
    /// Increases by one for every session a supervisor establishes.
    pub fn generation(&self) -> u64 {
        self.shared.generation
    }

    pub fn is_open(&self) -> bool {
        self.shared.status.load(Ordering::Acquire) == OPEN
    }

    /// A typed unary call. The request is sent on first poll; dropping the future before
    /// it resolves sends `Interrupt` and settles locally.
    pub fn call<M: UnaryMethod>(&self, payload: &M::Payload) -> CallFuture<M::Success, M::Error> {
        CallFuture::new(self.shared.clone(), M::TAG.into(), encode(payload))
    }

    /// Untyped unary call for any tag.
    pub fn call_raw(&self, tag: &str, payload: &Value) -> CallFuture<Value, Value> {
        CallFuture::new(self.shared.clone(), tag.into(), encode(payload))
    }

    /// A typed stream. Each `Chunk` is acked once it reaches this stream's buffer; dropping
    /// the stream before its `Exit` sends `Interrupt` and settles locally.
    pub fn stream<M: StreamMethod>(&self, payload: &M::Payload) -> RpcStream<M::Success, M::Error> {
        RpcStream::new(self.shared.clone(), M::TAG.into(), encode(payload))
    }

    /// Untyped stream for any tag.
    pub fn stream_raw(&self, tag: &str, payload: &Value) -> RpcStream<Value, Value> {
        RpcStream::new(self.shared.clone(), tag.into(), encode(payload))
    }

    /// Updates the advertised `wsAckWindow`, e.g. from a server config snapshot.
    pub fn set_advertised_ack_window(&self, advertised: Option<u32>) {
        let _ = self.shared.send(Command::SetAckWindow(advertised));
    }

    /// Graceful close: interrupt and settle everything in flight, send `Eof`, close the
    /// socket. Does not wait for the server to close its side.
    pub fn close(&self) {
        if self.shared.status.swap(CLOSED, Ordering::AcqRel) == OPEN {
            let _ = self.shared.commands.unbounded_send(Command::Close);
        }
    }
}

fn encode<T: serde::Serialize + ?Sized>(payload: &T) -> Result<Box<RawValue>, String> {
    serde_json::value::to_raw_value(payload).map_err(|e| e.to_string())
}

fn decode<T: DeserializeOwned, E>(raw: Option<&RawValue>) -> Result<T, RpcError<E>> {
    let text = raw.map_or("null", RawValue::get);
    serde_json::from_str(text).map_err(|e| RpcError::codec(e, text))
}

/// Fail reasons win over Die, which wins over Interrupt (Effect's `Cause.squash` order).
fn failure<E: DeserializeOwned>(exit: WireExit) -> RpcError<E> {
    let reason = |tag: &str| exit.cause.iter().find(|c| c.tag == tag);
    if let Some(fail) = reason("Fail") {
        return match decode::<E, E>(fail.error.as_deref()) {
            Ok(e) => RpcError::Failure(e),
            Err(e) => e,
        };
    }
    if let Some(die) = reason("Die") {
        return RpcError::Defect(die.defect.clone().unwrap_or(Value::Null));
    }
    if reason("Interrupt").is_some() {
        return RpcError::Interrupted;
    }
    RpcError::Defect(Value::Null)
}

enum CallState {
    Unsent(Result<Box<RawValue>, String>),
    Waiting(RequestId, oneshot::Receiver<Settled>),
    Done,
}

/// Future returned by [`Session::call`].
#[must_use = "a call is only sent when polled"]
pub struct CallFuture<S, E> {
    shared: Arc<Shared>,
    tag: Arc<str>,
    state: CallState,
    _types: PhantomData<fn() -> (S, E)>,
}

impl<S, E> CallFuture<S, E> {
    fn new(shared: Arc<Shared>, tag: Arc<str>, payload: Result<Box<RawValue>, String>) -> Self {
        CallFuture {
            shared,
            tag,
            state: CallState::Unsent(payload),
            _types: PhantomData,
        }
    }
}

impl<S, E> Unpin for CallFuture<S, E> {}

impl<S: DeserializeOwned, E: DeserializeOwned> Future for CallFuture<S, E> {
    type Output = Result<S, RpcError<E>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        if let CallState::Unsent(_) = this.state {
            let CallState::Unsent(payload) = std::mem::replace(&mut this.state, CallState::Done)
            else {
                unreachable!()
            };
            let payload = match payload {
                Ok(payload) => payload,
                Err(message) => {
                    return Poll::Ready(Err(RpcError::Codec {
                        message,
                        raw: String::new(),
                    }));
                }
            };
            let (tx, rx) = oneshot::channel();
            let id = this.shared.next_id();
            let command = Command::Request {
                id: id.clone(),
                tag: this.tag.clone(),
                payload,
                sink: Sink::Unary(tx),
            };
            if let Err(e) = this.shared.send(command) {
                return Poll::Ready(Err(RpcError::Transport(e)));
            }
            this.state = CallState::Waiting(id, rx);
        }
        let CallState::Waiting(_, rx) = &mut this.state else {
            panic!("CallFuture polled after completion");
        };
        let settled = match rx.poll_unpin(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(settled)) => settled,
            Poll::Ready(Err(_)) => Settled::Transport(this.shared.interrupted()),
        };
        this.state = CallState::Done;
        Poll::Ready(match settled {
            Settled::Success(value) => decode(value.as_deref()),
            Settled::Failure(exit) => Err(failure(exit)),
            Settled::Transport(e) => Err(RpcError::Transport(e)),
        })
    }
}

impl<S, E> Drop for CallFuture<S, E> {
    fn drop(&mut self) {
        if let CallState::Waiting(id, _) = &self.state {
            let _ = self.shared.send(Command::Interrupt(id.clone()));
        }
    }
}

enum StreamState {
    Unsent(Result<Box<RawValue>, String>),
    Open {
        id: RequestId,
        events: mpsc::UnboundedReceiver<StreamEvent>,
        buffered: VecDeque<Box<RawValue>>,
    },
    /// Reported its terminal outcome; the next poll yields `None`.
    Ended,
}

/// Stream returned by [`Session::stream`]. Yields items until the server's `Exit`; a failed
/// `Exit` (or a lost socket) is yielded as one final `Err`.
#[must_use = "a stream is only opened when polled"]
pub struct RpcStream<T, E> {
    shared: Arc<Shared>,
    tag: Arc<str>,
    state: StreamState,
    _types: PhantomData<fn() -> (T, E)>,
}

impl<T, E> RpcStream<T, E> {
    fn new(shared: Arc<Shared>, tag: Arc<str>, payload: Result<Box<RawValue>, String>) -> Self {
        RpcStream {
            shared,
            tag,
            state: StreamState::Unsent(payload),
            _types: PhantomData,
        }
    }

    /// The wire id once the stream has been opened (first poll).
    pub fn request_id(&self) -> Option<&RequestId> {
        match &self.state {
            StreamState::Open { id, .. } => Some(id),
            _ => None,
        }
    }

    fn interrupt(&mut self) {
        if let StreamState::Open { id, .. } = std::mem::replace(&mut self.state, StreamState::Ended)
        {
            let _ = self.shared.send(Command::Interrupt(id));
        }
    }
}

impl<T, E> Unpin for RpcStream<T, E> {}

impl<T: DeserializeOwned, E: DeserializeOwned> Stream for RpcStream<T, E> {
    type Item = Result<T, RpcError<E>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if let StreamState::Unsent(_) = this.state {
            let StreamState::Unsent(payload) =
                std::mem::replace(&mut this.state, StreamState::Ended)
            else {
                unreachable!()
            };
            let payload = match payload {
                Ok(payload) => payload,
                Err(message) => {
                    return Poll::Ready(Some(Err(RpcError::Codec {
                        message,
                        raw: String::new(),
                    })));
                }
            };
            let (tx, rx) = mpsc::unbounded();
            let id = this.shared.next_id();
            let command = Command::Request {
                id: id.clone(),
                tag: this.tag.clone(),
                payload,
                sink: Sink::Stream(tx),
            };
            if let Err(e) = this.shared.send(command) {
                return Poll::Ready(Some(Err(RpcError::Transport(e))));
            }
            this.state = StreamState::Open {
                id,
                events: rx,
                buffered: VecDeque::new(),
            };
        }
        loop {
            let StreamState::Open {
                id,
                events,
                buffered,
            } = &mut this.state
            else {
                return Poll::Ready(None);
            };
            if let Some(raw) = buffered.pop_front() {
                return match serde_json::from_str(raw.get()) {
                    Ok(item) => Poll::Ready(Some(Ok(item))),
                    // An undecodable item ends this request only (session.ts / RpcClient orDie).
                    Err(e) => {
                        this.interrupt();
                        Poll::Ready(Some(Err(RpcError::codec(e, raw.get()))))
                    }
                };
            }
            match events.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(StreamEvent::Chunk(values))) => {
                    // Once per Chunk, after it reached our buffer (Effect RpcClient.ts:565-578).
                    let _ = this.shared.send(Command::Ack(id.clone()));
                    buffered.extend(values);
                }
                Poll::Ready(Some(StreamEvent::End(settled))) => {
                    this.state = StreamState::Ended;
                    return Poll::Ready(match settled {
                        Settled::Success(_) => None,
                        Settled::Failure(exit) => Some(Err(failure(exit))),
                        Settled::Transport(e) => Some(Err(RpcError::Transport(e))),
                    });
                }
                Poll::Ready(None) => {
                    this.state = StreamState::Ended;
                    return Poll::Ready(Some(Err(RpcError::Transport(this.shared.interrupted()))));
                }
            }
        }
    }
}

impl<T, E> Drop for RpcStream<T, E> {
    fn drop(&mut self) {
        self.interrupt();
    }
}

// ---------------------------------------------------------------------------------------------
// Opening a socket
// ---------------------------------------------------------------------------------------------

pub(crate) type Driver = Pin<Box<dyn Future<Output = SessionEnd> + Send>>;

#[derive(Debug)]
pub(crate) enum SessionEnd {
    ClosedByClient,
    Lost(Disconnect),
}

/// Opens the socket. The returned driver must be polled for the session to make progress.
pub(crate) async fn open(
    config: &SessionConfig,
    ticket: Option<&str>,
    advertised_ack_window: Option<u32>,
    generation: u64,
) -> Result<(Session, Driver), ConnectError> {
    let url = config.socket_url(ticket)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| ConnectError::Transport(e.to_string()))?;
    if let Auth::Bearer(token) = &config.auth {
        let mut value = http::HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|e| ConnectError::Transport(e.to_string()))?;
        value.set_sensitive(true);
        request
            .headers_mut()
            .insert(http::header::AUTHORIZATION, value);
    }
    let connect = async {
        let stream = transport::connect(&url).await?;
        async_tungstenite::client_async(request, stream)
            .await
            .map_err(upgrade_error)
    };
    let timeout = async {
        async_io::Timer::after(config.open_timeout).await;
        Err(ConnectError::Timeout("socket open"))
    };
    let (socket, _) = futures::future::select(Box::pin(connect), Box::pin(timeout))
        .await
        .factor_first()
        .0?;

    let (tx, rx) = mpsc::unbounded();
    let status = Arc::new(AtomicU8::new(OPEN));
    let shared = Arc::new(Shared {
        commands: tx,
        next_id: AtomicU64::new(0),
        id_kind: config.id_kind,
        status: status.clone(),
        generation,
    });
    // The driver holds only the status, so dropping every handle closes the command channel.
    let driver = drive(
        socket,
        rx,
        DriverStatus(status),
        Heartbeat::new(config.ping_interval, config.ping_timeout, Instant::now()),
        resolve_ack_window(advertised_ack_window),
    );
    Ok((Session { shared }, Box::pin(driver)))
}

fn upgrade_error(error: tungstenite::Error) -> ConnectError {
    match error {
        tungstenite::Error::Http(response) => {
            let status = response.status().as_u16();
            let body = response
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned());
            match status {
                401 | 403 => ConnectError::Unauthorized {
                    status,
                    body: body.and_then(|b| serde_json::from_str(&b).ok()),
                },
                426 => ConnectError::ProtocolIncompatible {
                    detail: body.unwrap_or_default(),
                },
                _ => ConnectError::Http { status, body },
            }
        }
        other => ConnectError::Transport(other.to_string()),
    }
}

mod transport {
    use crate::error::ConnectError;
    use async_net::TcpStream;
    use futures::io::{AsyncRead, AsyncWrite};
    use futures_rustls::TlsConnector;
    use futures_rustls::rustls::{self, pki_types::ServerName};
    use std::io;
    use std::pin::Pin;
    use std::sync::{Arc, OnceLock};
    use std::task::{Context, Poll};
    use url::Url;

    pub(crate) enum Stream {
        Plain(TcpStream),
        Tls(Box<futures_rustls::client::TlsStream<TcpStream>>),
    }

    fn tls_config() -> Arc<rustls::ClientConfig> {
        static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
        CONFIG
            .get_or_init(|| {
                let roots = rustls::RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                };
                // ring, like ureq: aws-lc-rs would add a C/CMake toolchain to the build.
                #[allow(deprecated)]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let config = rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .expect("ring supports the default protocol versions")
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                Arc::new(config)
            })
            .clone()
    }

    pub(crate) async fn connect(url: &Url) -> Result<Stream, ConnectError> {
        let host = url
            .host_str()
            .ok_or_else(|| ConnectError::Transport("socket url has no host".into()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| ConnectError::Transport("socket url has no port".into()))?;
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| ConnectError::Transport(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        if url.scheme() != "wss" {
            return Ok(Stream::Plain(tcp));
        }
        let name =
            ServerName::try_from(host).map_err(|e| ConnectError::Transport(e.to_string()))?;
        let tls = TlsConnector::from(tls_config())
            .connect(name, tcp)
            .await
            .map_err(|e| ConnectError::Transport(e.to_string()))?;
        Ok(Stream::Tls(Box::new(tls)))
    }

    impl AsyncRead for Stream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
                Stream::Tls(s) => Pin::new(s).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
                Stream::Tls(s) => Pin::new(s).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Plain(s) => Pin::new(s).poll_flush(cx),
                Stream::Tls(s) => Pin::new(s).poll_flush(cx),
            }
        }

        fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Stream::Plain(s) => Pin::new(s).poll_close(cx),
                Stream::Tls(s) => Pin::new(s).poll_close(cx),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Heartbeat: packages/client-runtime/src/rpc/session.ts:78-164
// ---------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Beat {
    Disabled,
    SendPing,
    TimedOut,
    WaitUntil(Instant),
}

/// Idle-only client pings: ping only after `interval` with no inbound frame, and time out
/// only once a ping was actually sent.
pub(crate) struct Heartbeat {
    interval: Duration,
    timeout: Duration,
    last_inbound: Instant,
    first_ping: Option<Instant>,
    last_ping: Option<Instant>,
}

impl Heartbeat {
    pub(crate) fn new(interval: Duration, timeout: Duration, now: Instant) -> Self {
        Heartbeat {
            interval,
            timeout,
            last_inbound: now,
            first_ping: None,
            last_ping: None,
        }
    }

    pub(crate) fn inbound(&mut self, now: Instant) {
        self.last_inbound = now;
        self.first_ping = None;
        self.last_ping = None;
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Beat {
        if self.interval.is_zero() {
            return Beat::Disabled;
        }
        let Some(first) = self.first_ping else {
            let next_ping = self.last_inbound + self.interval;
            if now < next_ping {
                return Beat::WaitUntil(next_ping);
            }
            self.first_ping = Some(now);
            self.last_ping = Some(now);
            return Beat::SendPing;
        };
        let timeout_at = self.ping_deadline(first);
        if now >= timeout_at {
            return Beat::TimedOut;
        }
        let next_ping = self.last_ping.unwrap_or(first) + self.interval;
        if now >= next_ping {
            self.last_ping = Some(now);
            return Beat::SendPing;
        }
        Beat::WaitUntil(timeout_at.min(next_ping))
    }

    fn ping_deadline(&self, first: Instant) -> Instant {
        (self.last_inbound + self.timeout).max(first + self.interval.min(self.timeout))
    }

    // We cannot read a reply or run the heartbeat while awaiting a full socket.
    async fn write(
        &self,
        write: impl Future<Output = Result<(), tungstenite::Error>>,
    ) -> Result<(), Disconnect> {
        let deadline = self.first_ping.map_or_else(
            || async_io::Timer::after(self.timeout),
            |first| async_io::Timer::at(self.ping_deadline(first)),
        );
        futures::select_biased! {
            result = write.fuse() => result.map_err(|e| Disconnect::Socket(e.to_string())),
            _ = FutureExt::fuse(deadline) => Err(Disconnect::PingTimeout),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The I/O driver
// ---------------------------------------------------------------------------------------------

struct StreamEntry {
    events: mpsc::UnboundedSender<StreamEvent>,
    byte_windowed: bool,
    unacked: u32,
}

#[derive(Default)]
struct Pending {
    unary: HashMap<RequestId, oneshot::Sender<Settled>>,
    streams: HashMap<RequestId, StreamEntry>,
}

impl Pending {
    fn contains(&self, id: &RequestId) -> bool {
        self.unary.contains_key(id) || self.streams.contains_key(id)
    }

    fn settle(&mut self, id: &RequestId, settled: Settled) {
        if let Some(tx) = self.unary.remove(id) {
            let _ = tx.send(settled);
        } else if let Some(entry) = self.streams.remove(id) {
            let _ = entry.events.unbounded_send(StreamEvent::End(settled));
        }
    }

    fn settle_all(&mut self, error: impl Fn() -> TransportError) {
        for (_, tx) in self.unary.drain() {
            let _ = tx.send(Settled::Transport(error()));
        }
        for (_, entry) in self.streams.drain() {
            let _ = entry
                .events
                .unbounded_send(StreamEvent::End(Settled::Transport(error())));
        }
    }

    fn ids(&self) -> Vec<RequestId> {
        self.unary
            .keys()
            .chain(self.streams.keys())
            .cloned()
            .collect()
    }
}

type Socket = async_tungstenite::WebSocketStream<transport::Stream>;

async fn drive(
    socket: Socket,
    mut commands: mpsc::UnboundedReceiver<Command>,
    status: DriverStatus,
    mut heartbeat: Heartbeat,
    mut ack_window: u32,
) -> SessionEnd {
    let (mut sink, frames) = socket.split();
    let mut frames = frames.fuse();
    let mut pending = Pending::default();
    let mut joiner = FrameJoiner::default();

    macro_rules! send {
        ($message:expr) => {
            if let Err(reason) = heartbeat
                .write(sink.send(Message::text($message.encode())))
                .await
            {
                break SessionEnd::Lost(reason);
            }
        };
    }

    let end = loop {
        let timer = match heartbeat.tick(Instant::now()) {
            Beat::Disabled => async_io::Timer::never(),
            Beat::SendPing => {
                send!(Outbound::Ping);
                continue;
            }
            Beat::TimedOut => break SessionEnd::Lost(Disconnect::PingTimeout),
            Beat::WaitUntil(at) => async_io::Timer::at(at),
        };
        let mut timer = FutureExt::fuse(timer);
        futures::select_biased! {
            frame = frames.next() => {
                let text = match frame {
                    None => break SessionEnd::Lost(Disconnect::Closed),
                    Some(Err(e)) => break SessionEnd::Lost(Disconnect::Socket(e.to_string())),
                    Some(Ok(Message::Close(_))) => break SessionEnd::Lost(Disconnect::Closed),
                    Some(Ok(Message::Text(text))) => text,
                    // Binary and control frames still prove liveness.
                    Some(Ok(_)) => { heartbeat.inbound(Instant::now()); continue; }
                };
                heartbeat.inbound(Instant::now());
                let Some(json) = joiner.push(text.as_str()) else { continue };
                let Ok(inbound) = serde_json::from_str::<Inbound>(&json) else { continue };
                handle_inbound(inbound, &mut pending);
            }
            command = commands.next() => match command {
                None | Some(Command::Close) => {
                    status.0.store(CLOSED, Ordering::Release);
                    let ids = pending.ids();
                    pending.settle_all(|| TransportError::Closed);
                    // The peer might already be gone. A local close is final either way.
                    let _ = heartbeat.write(close_socket(&mut sink, ids)).await;
                    break SessionEnd::ClosedByClient;
                }
                Some(Command::Request { id, tag, payload, sink: reply }) => {
                    match reply {
                        Sink::Unary(tx) => { pending.unary.insert(id.clone(), tx); }
                        Sink::Stream(events) => {
                            let byte_windowed = BYTE_WINDOWED_STREAMS.contains(&&*tag);
                            pending.streams.insert(id.clone(), StreamEntry { events, byte_windowed, unacked: 0 });
                        }
                    }
                    send!(Outbound::request(&id, &tag, &payload));
                }
                // packages/client-runtime/src/rpc/session.ts:505-526
                Some(Command::Ack(id)) => {
                    let Some(entry) = pending.streams.get_mut(&id) else { continue };
                    if !entry.byte_windowed && ack_window > 1 {
                        entry.unacked += 1;
                        if entry.unacked < ack_window { continue; }
                    }
                    entry.unacked = 0;
                    send!(Outbound::Ack { request_id: &id });
                }
                Some(Command::Interrupt(id)) => {
                    // Settle locally and never wait for the server: an id it already
                    // finished gets no reply at all.
                    if !pending.contains(&id) { continue; }
                    pending.settle(&id, Settled::Transport(TransportError::Closed));
                    send!(Outbound::Interrupt { request_id: &id });
                }
                Some(Command::SetAckWindow(advertised)) => {
                    ack_window = resolve_ack_window(advertised);
                }
            },
            _ = timer => {}
        }
    };

    let end = if matches!(end, SessionEnd::Lost(_)) && !status.mark_lost() {
        SessionEnd::ClosedByClient
    } else {
        end
    };
    let in_flight = if matches!(end, SessionEnd::ClosedByClient) {
        TransportError::Closed
    } else {
        TransportError::Lost
    };
    pending.settle_all(|| in_flight.clone());
    // Commands queued after the socket died were never written.
    commands.close();
    while let Ok(command) = commands.try_recv() {
        let unsent = Settled::Transport(if matches!(end, SessionEnd::ClosedByClient) {
            TransportError::Closed
        } else {
            TransportError::NotSent
        });
        match command {
            Command::Request {
                sink: Sink::Unary(tx),
                ..
            } => {
                let _ = tx.send(unsent);
            }
            Command::Request {
                sink: Sink::Stream(tx),
                ..
            } => {
                let _ = tx.unbounded_send(StreamEvent::End(unsent));
            }
            _ => {}
        }
    }
    end
}

async fn close_socket(
    sink: &mut async_tungstenite::WebSocketSender<transport::Stream>,
    ids: Vec<RequestId>,
) -> Result<(), tungstenite::Error> {
    for id in ids {
        sink.send(Message::text(
            Outbound::Interrupt { request_id: &id }.encode(),
        ))
        .await?;
    }
    sink.send(Message::text(Outbound::Eof.encode())).await?;
    sink.close(None).await
}

fn handle_inbound(inbound: Inbound, pending: &mut Pending) {
    match inbound.tag.as_str() {
        "Chunk" => {
            let Some(id) = inbound.request_id else { return };
            if let Some(entry) = pending.streams.get(&id)
                && !inbound.values.is_empty()
            {
                let _ = entry
                    .events
                    .unbounded_send(StreamEvent::Chunk(inbound.values));
            }
        }
        "Exit" => {
            let (Some(id), Some(exit)) = (inbound.request_id, inbound.exit) else {
                return;
            };
            let settled = if exit.tag == "Success" {
                Settled::Success(exit.value)
            } else {
                Settled::Failure(exit)
            };
            pending.settle(&id, settled);
        }
        // Effect RpcClient.ts:801-815 fails every in-flight request; the socket stays open.
        "Defect" => {
            let defect = inbound.defect.unwrap_or(Value::Null);
            pending.settle_all(|| TransportError::ProtocolDefect(defect.clone()));
        }
        // Pong and unknown future tags only count as liveness.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_graceful_write_does_not_turn_close_into_loss() {
        use async_tungstenite::WebSocketStream;
        use tungstenite::protocol::Role;

        async_io::block_on(async {
            let listener = async_net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let tcp = async_net::TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let mut peer = WebSocketStream::from_raw_socket(
                listener.accept().await.unwrap().0,
                Role::Server,
                None,
            )
            .await;
            let mut socket =
                WebSocketStream::from_raw_socket(transport::Stream::Plain(tcp), Role::Client, None)
                    .await;
            peer.close(None).await.unwrap();
            assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
            // The peer remains connected, but tungstenite now refuses any further data frames.
            let (tx, rx) = mpsc::unbounded();
            tx.unbounded_send(Command::Close).unwrap();
            let status = Arc::new(AtomicU8::new(OPEN));
            let end = drive(
                socket,
                rx,
                DriverStatus(status.clone()),
                Heartbeat::new(
                    Duration::from_secs(5),
                    Duration::from_secs(15),
                    Instant::now(),
                ),
                1,
            )
            .await;
            assert!(matches!(end, SessionEnd::ClosedByClient), "{end:?}");
            assert_eq!(status.load(Ordering::Acquire), CLOSED);
        });
    }

    #[test]
    fn dropping_the_unpolled_driver_invalidates_the_handle() {
        async_io::block_on(async {
            let listener = async_net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = SessionConfig::new(
                format!("http://{}", listener.local_addr().unwrap())
                    .parse()
                    .unwrap(),
                Auth::Bearer("fixture".into()),
            );
            let (_peer, opened) = futures::join!(
                async {
                    async_tungstenite::accept_async(listener.accept().await.unwrap().0)
                        .await
                        .unwrap()
                },
                open(&config, None, None, 1)
            );
            let (session, driver) = opened.unwrap();
            assert!(session.is_open());
            drop(driver);
            assert!(!session.is_open());
        });
    }

    #[test]
    fn zero_ping_interval_disables_heartbeat() {
        let now = Instant::now();
        let mut hb = Heartbeat::new(Duration::ZERO, Duration::from_secs(15), now);
        for at in [now, now + Duration::from_secs(30)] {
            assert!(!matches!(hb.tick(at), Beat::SendPing | Beat::TimedOut));
        }
    }

    #[test]
    fn socket_url_replaces_owned_params_but_keeps_route_metadata() {
        let mut c = SessionConfig::new(
            "https://host.example".parse().unwrap(),
            Auth::Bearer("t".into()),
        );
        c.ws_url = Some("wss://host.example/ws?wsTicket=stale&ackWindow=1&ackWindow=2&orchestrationProtocol=1&frameParts=0&clientSurface=cli&route=a&route=b".parse().unwrap());
        for ticket in [Some("new/ticket"), None] {
            let url = c.socket_url(ticket).unwrap();
            let values = |key: &str| {
                url.query_pairs()
                    .filter(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
                    .collect::<Vec<_>>()
            };
            assert_eq!(values("ackWindow"), ["4"]);
            assert_eq!(values("orchestrationProtocol"), ["2"]);
            assert_eq!(values("frameParts"), ["1"]);
            assert_eq!(values("wsTicket"), ticket.into_iter().collect::<Vec<_>>());
            assert_eq!(values("route"), ["a", "b"]);
            assert_eq!(values("clientSurface"), ["cli"]);
        }
    }

    #[test]
    fn heartbeat_pings_only_when_idle_and_times_out_only_after_a_ping() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut hb = Heartbeat::new(s(5), s(15), t0);
        assert_eq!(hb.tick(t0 + s(4)), Beat::WaitUntil(t0 + s(5)));
        hb.inbound(t0 + s(4));
        assert_eq!(hb.tick(t0 + s(8)), Beat::WaitUntil(t0 + s(9)));
        assert_eq!(hb.tick(t0 + s(9)), Beat::SendPing);
        // Re-ping every interval while unanswered; time out at max(lastInbound+15, firstPing+5).
        assert_eq!(hb.tick(t0 + s(10)), Beat::WaitUntil(t0 + s(14)));
        assert_eq!(hb.tick(t0 + s(14)), Beat::SendPing);
        assert_eq!(hb.tick(t0 + s(18)), Beat::WaitUntil(t0 + s(19)));
        assert_eq!(hb.tick(t0 + s(19)), Beat::TimedOut);
        // Any inbound frame disarms the timeout.
        let mut hb = Heartbeat::new(s(5), s(15), t0);
        assert_eq!(hb.tick(t0 + s(5)), Beat::SendPing);
        hb.inbound(t0 + s(6));
        assert_eq!(hb.tick(t0 + s(30)), Beat::SendPing);
    }

    #[test]
    fn ack_window_is_clamped() {
        assert_eq!(resolve_ack_window(None), 1);
        assert_eq!(resolve_ack_window(Some(0)), 1);
        assert_eq!(resolve_ack_window(Some(4)), 4);
        assert_eq!(resolve_ack_window(Some(9)), 4);
    }

    #[test]
    fn socket_url_adds_protocol_and_negotiation_params() {
        let mut c = SessionConfig::new(
            "https://host.example:8443".parse().unwrap(),
            Auth::Bearer("t".into()),
        );
        c.client.os = "macOS";
        let url = c.socket_url(Some("tk")).unwrap();
        assert_eq!(
            url.as_str(),
            "wss://host.example:8443/ws?orchestrationProtocol=2&frameParts=1&ackWindow=4&clientSurface=desktop&clientDeviceType=desktop&clientOs=macOS&wsTicket=tk"
        );
    }
}
