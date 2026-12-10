# t3-client

Headless transport for the native desktop client. It holds one WebSocket RPC session with a T3 Code server: typed unary calls and streams, auth on upgrade, per-chunk acks, cancellation, idle heartbeats, and reconnect. It has no GPUI dependency. Shell and thread state (the reducers for `subscribeShell` / `subscribeThread`) live elsewhere; see [Plugging in state](#plugging-in-state-1c2).

The protocol source of truth is [`docs/wire-protocol.md`](../../docs/wire-protocol.md). This crate ports the semantics of `packages/client-runtime/src/rpc/{session.ts,client.ts}` and `connection/supervisor.ts`.

## Run

```sh
cargo test --locked --manifest-path apps/desktop-gpui/Cargo.toml -p t3-client
T3_CLIENT_IT=1 cargo test --locked --manifest-path apps/desktop-gpui/Cargo.toml -p t3-client --test live -- --nocapture
```

The first command runs unit tests and fake-server protocol tests. The second runs against the real server and needs `vp i`. It starts `node apps/server/src/bin.ts --base-dir <fresh dir under $TMPDIR> --host 127.0.0.1 --port <free>` with `HOME` set to that same directory. It then mints a one-time pairing code with `bin.ts auth pairing create --json --base-dir <same dir>` and exchanges it through `http::exchange_credential`. The test never touches `~/.t3/userdata` and kills only the child it spawned. In an agent sandbox that denies reads of `*secret*` paths, run it unsandboxed, because the server imports `packages/contracts/src/secretReference.ts`.

## Architecture

```
GPUI / any executor                    t3-client-io thread (async-io reactor)
───────────────────                    ──────────────────────────────────────
Supervisor ──control (mpsc)──────────▶ run(): establish → drive → backoff → …
  watch_state()  ◀──Watch──────────────  state transitions
  watch_session()◀──Watch──────────────  Some(Session) / None
Session::call / stream ──Command (mpsc)─▶ drive(): one select loop over
  CallFuture   ◀──oneshot─────────────    socket frames · commands · heartbeat timer
  RpcStream    ◀──mpsc (chunks, end)──
```

- **Runtime.** Each `Supervisor` owns one dedicated thread that runs `async_io::block_on`. Socket, TLS and timer work all happens there. The handles that cross threads are only `futures::channel` types and a small `Watch` built on `event-listener`. As a result, `CallFuture`, `RpcStream` and `WatchReceiver::changed()` can be awaited on GPUI's executor, a test's `block_on`, or a thread pool, and none of them needs an ambient runtime. tokio was rejected because its I/O and timer types panic outside a tokio runtime context. Using it would mean running a tokio runtime next to GPUI's executor and keeping every await off it. The smol-family crates used here (`async-io`, `async-net`, `async-tungstenite` 0.33, `futures` 0.3) are the same ones the pinned GPUI already uses, and they need no global runtime. HTTP (`ureq`, blocking) runs on `blocking`'s pool and is exposed as plain futures.
- **Session vs. supervisor.** A `Session` is bound to one socket and never outlives it. The `Supervisor` creates sessions, proves each one ready, publishes it, and replaces it after a loss. A reconnect always starts a new id space at `0`.
- **Typed API.** `build.rs` reads `../t3-contracts/schema/methods.json`, which is the table t3-contracts generates its slot aliases from. From it, the build emits one marker per RPC (`methods::ServerProbe`, …). Each marker implements `RpcMethod` with `TAG` and the `t3_contracts::<module>::{Payload, Success, Error}` aliases, plus either `UnaryMethod` or `StreamMethod`. Calling a unary method as a stream, or the reverse, fails at compile time. The eight slots that are still opaque JSON (e.g. `orchestration.subscribeShell.success`) are `serde_json::Value` in t3-contracts, so `stream::<OrchestrationSubscribeShell>` already yields `Value`. `call_raw` / `stream_raw` accept any tag.
- **Decoding off the I/O thread.** The driver keeps result and item bodies as `Box<RawValue>`. The consumer decodes them with serde into the generated type when it polls, so a slow decode never blocks the socket.

```rust
let mut config = SupervisorConfig::new(SessionConfig::new(base, Auth::Bearer(token.into())));
config.expected_environment_id = Some(env_id);
let sup = Supervisor::start(config);
let session = sup.connected().await?;
let settings = session.call::<methods::ServerGetSettings>(&empty_payload()).await?;
let mut events = session.stream::<methods::SubscribeServerLifecycle>(&empty_payload());
while let Some(event) = events.next().await { /* typed ServerLifecycleStreamEvent */ }
// drop(events) sends Interrupt and settles locally
```

Credentials and peer response bodies are omitted from this crate's diagnostics. Do not enable raw wire tracing for `tungstenite` with real credentials: its handshake trace logs the serialized upgrade, including the `Authorization` header or ticket URL.

## Ported behaviors

| Behavior                                                                                                                                                                            | TS source                                                                                                             | Here                                                                 |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| One JSON envelope per text frame. `headers: []` is always sent. Ids are monotonic from 0 per socket, and their JSON type is preserved (`1` ≠ `"1"`)                                 | `.repos/effect/packages/effect/src/rpc/RpcClient.ts:208,262`; wire-protocol.md §1.4                                   | `wire.rs` `RequestId`, `Outbound`                                    |
| `?frameParts=1` and `?ackWindow=4` on every socket                                                                                                                                  | `packages/client-runtime/src/rpc/session.ts:422-424`                                                                  | `SessionConfig::socket_url`                                          |
| Frame-part reassembly (U+001E prefix). Any part counts as liveness                                                                                                                  | `packages/shared/src/socketFrameParts.ts:80-102`                                                                      | `wire::FrameJoiner`                                                  |
| Effective ack window = `clamp(advertised ?? 1, 1, 4)`                                                                                                                               | `packages/client-runtime/src/rpc/session.ts:73-76`                                                                    | `resolve_ack_window`                                                 |
| Ack once per Chunk (not per value), after the chunk reaches the consumer's buffer. No Ack once the consumer is gone                                                                 | `.repos/effect/packages/effect/src/rpc/RpcClient.ts:565-581`                                                          | `RpcStream::poll_next`                                               |
| Count-windowed Ack batching. `terminal.attach` / `terminal.observe` always ack 1-for-1                                                                                              | `packages/client-runtime/src/rpc/session.ts:485-487,505-526`; `packages/shared/src/socketFrameParts.ts:12-15`         | `drive()` `Command::Ack`                                             |
| Window refresh from a later advertisement                                                                                                                                           | `packages/client-runtime/src/rpc/session.ts:689-691`                                                                  | `Session::set_advertised_ack_window`                                 |
| Interrupt clears window bookkeeping and settles locally. A finished or unknown id gets no reply, so the client never waits for a second Exit                                        | `packages/client-runtime/src/rpc/session.ts:497-501`; wire-protocol.md §3.3                                           | `drive()` `Command::Interrupt`; `Drop` on `CallFuture` / `RpcStream` |
| Exit/Chunk/Defect bookkeeping. A `Defect` without `requestId` fails every in-flight request and leaves the socket open                                                              | `packages/client-runtime/src/rpc/session.ts:464-479`; `.repos/effect/packages/effect/src/rpc/RpcClient.ts:801-804`    | `handle_inbound`                                                     |
| An undecodable stream item ends only that request                                                                                                                                   | `.repos/effect/packages/effect/src/rpc/RpcClient.ts:744-753` (`orDie`)                                                | `RpcStream::poll_next` (yields `Codec`, then interrupts)             |
| Idle-only client pings: ping after 5 s with no inbound frame. Once a ping is sent, time out at `max(lastInbound + 15 s, firstPing + min(5 s, 15 s))`. Any inbound frame resets both | `packages/client-runtime/src/rpc/session.ts:66-67,78-164`; `packages/client-runtime/src/rpc/protocol.ts:13`           | `session::Heartbeat`                                                 |
| Socket open timeout 15 s; establishment timeout 15 s                                                                                                                                | `packages/client-runtime/src/rpc/session.ts:66`; `packages/client-runtime/src/connection/supervisor.ts:63`            | `SessionConfig::open_timeout`, `SupervisorConfig::establish_timeout` |
| Readiness is one answered RPC (`server.probe`). An authorization failure on it is a blocked permission error                                                                        | `packages/client-runtime/src/rpc/session.ts:267-282,889-906`                                                          | `supervisor::establish`                                              |
| Retry ladder `ceiling = min(300 s, 1 s·2^(n+1))`, `delay = ceiling/2 + ceiling/2·rand`                                                                                              | `packages/client-runtime/src/connection/supervisor.ts:233-236`                                                        | `retry_delay`                                                        |
| First loss of an established session on a fresh ladder retries in 125–250 ms and still counts toward the ladder                                                                     | `packages/client-runtime/src/connection/supervisor.ts:56,1773-1790`                                                   | `session_loss_delay`, `run()`                                        |
| The ladder resets only after 30 s connected, or on an explicit retry                                                                                                                | `packages/client-runtime/src/connection/supervisor.ts:96,1588-1603,1724-1733,1809-1812`                               | `run()`, `Supervisor::retry`                                         |
| Blocked failures (auth/protocol/environment) park without backoff until the user retries                                                                                            | `packages/client-runtime/src/connection/supervisor.ts:1747-1765`                                                      | `ConnectionState::Failed`, `ConnectError::is_blocked`                |
| A reconnect never resumes old ids or replays in-flight requests. A request lost with its socket reports an unknown outcome                                                          | `packages/client-runtime/src/rpc/client.ts:124-128`; wire-protocol.md §4.1                                            | `TransportError::Lost` vs `NotSent`                                  |
| No live session means the request fails instead of queueing                                                                                                                         | `packages/client-runtime/src/rpc/client.ts:179-197`                                                                   | `Supervisor::call` → `NotSent`                                       |
| Environment and protocol checks before connecting                                                                                                                                   | `packages/client-runtime/src/rpc/session.ts:812-819`; `packages/client-runtime/src/connection/compatibility.ts:14-36` | `establish` (`discover`, `expected_environment_id`)                  |
| `rpc` wsTicket with fallback to the bare route on 404                                                                                                                               | `packages/client-runtime/src/authorization/remote.ts:196-215`                                                         | `http::mint_ws_ticket`                                               |
| Pairing-code / bootstrap credential exchange at `POST /oauth/token`                                                                                                                 | wire-protocol.md §2.2; `packages/client-runtime/src/authorization/remote.ts:147-172`                                  | `http::exchange_credential`                                          |
| Graceful close: interrupt everything in flight, `Eof`, close. Do not wait for the server's close                                                                                    | wire-protocol.md §1.4 (`Eof`)                                                                                         | `Session::close`, `Supervisor::shutdown`                             |

## Deliberate differences

- **Readiness uses `server.probe`, not the first `subscribeServerConfig` snapshot.** The TS session keeps a config subscription open and calls the session ready on its first snapshot (`session.ts:683-821`). That snapshot is server-config _state_, and the TS client also uses it for clock calibration and replay to later subscribers. Those parts belong with the state layer. Here, discovery (`/.well-known/t3/environment`) checks the protocol version and environment id and supplies `wsAckWindow`. The probe proves an RPC round trip.
- **No wake/resume probing, silent-socket checks, route switching, or approval-pending fast retries** (`supervisor.ts:66-105,1777-1789`). Those exist for mobile suspend/resume and for multi-route T3 Connect. The idle heartbeat plus the ladder covers a desktop client on one route. Those features can be added when relay routes come.
- **No client-side permission guard** (`client.ts:206-230`, `CLIENT_GUARDED_RPC_SCOPES`). That is UX gating, and the server enforces scopes on every RPC anyway. It belongs in the app layer that knows the session's scopes.
- **Closing the published session directly reconnects.** The TS session's lifetime belongs to the supervisor. Here a consumer could call `Session::close()`, and the supervisor treats that like a loss. To stop for good, use `Supervisor::shutdown()`.
- **Request ids restart at 0 per socket**, which matches Effect's client. `IdKind::String` exists only so that type preservation can be tested end to end.

## Plugging in state (1c2)

Durable subscriptions follow `subscribeDynamicMapped` (`packages/client-runtime/src/rpc/client.ts:315-523`). The loop below runs on an executor of the state layer's choosing:

```rust
let mut sessions = supervisor.watch_session();
loop {
    let Some(session) = sessions.get() else { sessions.changed().await; continue };
    let input = reducer.resume_input();            // e.g. afterSequence from the reducer's cursor
    let mut items = session.stream::<methods::OrchestrationSubscribeShell>(&input);
    // race items.next() against sessions.changed(); on each item: reducer.apply(item)
    // on Err(RpcError::Failure(EnvironmentAuthorizationError…)): stop, never auto-retry
    // on Err(Transport(_)) or a new session: loop and resubscribe with fresh resume input
}
```

The transport never replays: it hands each new `Session` to whoever subscribes, and the reducer's cursor decides the resume input (wire-protocol.md §4.2–4.3). Items arrive as `serde_json::Value` until t3-contracts types the inner codecs. Only the reducer's decode step changes then; this crate does not.

## Not covered yet

- DPoP proofs and renewal (§2.3–2.4), and the desktop launch flow: bootstrap-token HMAC derivation and the readiness proof (§2.2 Path A). `exchange_credential` accepts a derived bootstrap token, but nothing derives one yet.
- `wss://` goes through `futures-rustls` with webpki roots, but no test exercises TLS.
- The generated contract types are `deny_unknown_fields`, so a newer server that adds a field breaks typed decoding of that body with `RpcError::Codec`. The raw variants still work. This is a t3-contracts policy question.
