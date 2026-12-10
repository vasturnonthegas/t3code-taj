# T3 Code WebSocket RPC Wire Protocol Specification (for Native / GPUI Clients)

> **Status:** Research specification derived from source at commit `5c30b614e7` (Effect `4.2.0`, `pnpm-workspace.yaml:77`; Orchestration Protocol v2, `packages/contracts/src/environment.ts:15`).
> **Audience:** Non-TypeScript clients (specifically the native Rust GPUI desktop client under `apps/desktop-gpui/`) speaking directly to the existing Node server (`apps/server`) over HTTP + WebSocket RPC.

---

## 1. Transport, Framing, and Message Envelopes

### 1.1 WebSocket Endpoint & Query Parameters

The server exposes a single WebSocket RPC route at **`GET /ws`** (`apps/server/src/ws.ts:4739-4741`).

| Query Parameter         | Required?   | Values / Semantics                                                                                                                                                                                                                                                                                                                                                               | Source                                                                                                                                            |
| ----------------------- | ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `orchestrationProtocol` | **Yes**     | Must equal `"2"`. Missing or mismatched values are rejected before upgrade with HTTP `426 Upgrade Required` JSON `{ code: "orchestration_protocol_incompatible", message, orchestrationProtocolVersion: 2 }`.                                                                                                                                                                    | `packages/contracts/src/environment.ts:15-17`, `apps/server/src/ws.ts:1280-1285`, `apps/server/src/ws.ts:4745-4754`                               |
| `wsTicket`              | Optional*   | Short-lived HMAC-signed WebSocket ticket minted via `POST /api/auth/websocket-ticket/rpc`. Required only if not authenticating via `Authorization` header or session cookie.                                                                                                                                                                                                     | `apps/server/src/auth/EnvironmentAuth.ts:695-698`, `apps/server/src/auth/EnvironmentAuth.ts:1597-1638`                                            |
| `dpop`                  | Conditional | Compact ES256 DPoP proof JWT bound to `wsTicket` when the ticket carries a `jkt` proof-key thumbprint and no `DPoP` HTTP header was sent on upgrade.                                                                                                                                                                                                                             | `apps/server/src/auth/EnvironmentAuth.ts:1607-1627`, `packages/client-runtime/src/authorization/remote.ts:328-350`                                |
| `frameParts`            | Optional    | Presence (`frameParts=1`) opts into server-side splitting of outbound text frames larger than 48 KiB (see §1.3). Omit to receive unsplit WebSocket frames.                                                                                                                                                                                                                       | `packages/shared/src/socketFrameParts.ts:7`, `apps/server/src/ws.ts:4866-4876`, `packages/client-runtime/src/rpc/session.ts:423`                  |
| `ackWindow`             | Optional    | Positive integer `1..4` (clamped by `MAX_SOCKET_ACK_WINDOW = 4`, invalid/omitted defaults to `1`). Controls count-windowed stream `Ack` batching (see §3.2).                                                                                                                                                                                                                     | `packages/shared/src/socketFrameParts.ts:8-10`, `packages/shared/src/socketFrameParts.ts:21-25`, `apps/server/src/ws.ts:4778-4780`                |
| `clientCapabilities`    | Optional    | Comma-separated opt-in wire shapes: `settingsSecretReferences`, `httpUsageLimitSources`. Omitting them causes the server to redact/emit legacy shapes.                                                                                                                                                                                                                           | `packages/contracts/src/environment.ts:21-25`, `apps/server/src/ws.ts:1287-1293`, `packages/client-runtime/src/connection/compatibility.ts:49-52` |
| Analytics params        | Optional    | `clientSurface` (`web\|desktop\|mobile\|cli`), `clientAppVersion`, `clientDeviceType` (`desktop\|phone\|tablet\|unknown`), `clientOs` (`macOS\|Windows\|Linux\|iOS\|Android\|ChromeOS\|other\|unknown`), `clientWebDeployment`, `clientBrowser`, `clientOsMajorVersion`, `clientDeviceModel`, `connectionMethod` (`direct\|ssh\|relay\|unknown`), `clientOwner`, `clientDevice`. | `packages/contracts/src/baseSchemas.ts:346-368`, `apps/server/src/ws.ts:1303-1343`, `packages/client-runtime/src/authorization/remote.ts:65-114`  |

### 1.2 Subprotocols & WebSocket Compression

- **Subprotocols (`Sec-WebSocket-Protocol`):** **None.** Neither `apps/server/src/ws.ts` nor `packages/client-runtime/src/rpc/session.ts` negotiates any WebSocket subprotocol on `/ws`. Do not send `Sec-WebSocket-Protocol`.
- **Compression (`permessage-deflate`):** The Node HTTP/WS server enables `websocket: { perMessageDeflate: true }` with context takeover (`apps/server/src/server.ts:430-434`). **Exception:** when the authenticated session has `session.subject === "desktop-bootstrap"`, the server explicitly deletes the `sec-websocket-extensions` header before upgrade (`apps/server/src/ws.ts:4770-4774`), disabling `permessage-deflate` for local/WSL desktop bootstrap connections.

### 1.3 Serialization & Framing

- **Effect RPC serialization:** Both server and client wire **`RpcSerialization.layerJson`** (plain whole-message JSON — **not** NDJSON, **not** JSON-RPC 2.0, **not** MsgPack, **not** SchemaBinary):
  - Server: `apps/server/src/ws.ts:4817` (`Layer.provideMerge(RpcSerialization.layerJson)`).
  - Client: `packages/client-runtime/src/rpc/session.ts:535`.
  - Implementation: `.repos/effect/packages/effect/src/rpc/RpcSerialization.ts:147-158`:
    - `contentType`: `"application/json"`, `includesFraming`: `false`.
    - `encode`: `JSON.stringify(message)` — **one WebSocket text frame per RPC envelope**.
    - `decode`: `JSON.parse(text)` — accepts either a single JSON object or a JSON array of envelopes (`Array.isArray(decoded) ? decoded : [decoded]`). Server always encodes single objects; client may send single objects (recommended) or JSON arrays.
    - Schema holes (`payload`, `values`, `exit`, `defect`) are encoded/decoded with `Schema.toCodecJson` (`.repos/effect/packages/effect/src/rpc/RpcSerialization.ts:41`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:543-562`).
- **Opt-in large-frame splitting (`?frameParts=1`):**
  - Enabled on the server only when the client passes `?frameParts=1` (`apps/server/src/ws.ts:4866-4876`).
  - `splitLargeSocketFrames` (`packages/shared/src/socketFrameParts.ts:19,34-77`) splits any outbound UTF-8 text frame larger than `SOCKET_FRAME_PART_BYTES = 48 * 1024` (`49,152` bytes) on non-surrogate code-point boundaries.
  - Every **non-final** part is prefixed with ASCII Record Separator **`\u001e`** (`0x1E`, which can never start valid JSON). The **final** part has **no prefix**.
  - Client reassembly (`joinSocketFrameParts`, `packages/shared/src/socketFrameParts.ts:80-102`): if a text frame starts with `"\u001e"`, append `frame.slice(1)` to a `pending` buffer (and count it as liveness — the TS client yields a synthetic `{"_tag":"Pong"}`, `packages/shared/src/socketFrameParts.ts:38,86-88`). On the next text frame _not_ starting with `"\u001e"`, concatenate `pending + frame`, reset `pending = ""`, and pass the reassembled JSON string to the RPC parser.
  - Because `frameParts` is opt-in, a v0 Rust client on loopback can omit `?frameParts=1` and receive whole WebSocket text frames, or opt in (`?frameParts=1`) on slow/remote links to keep frames under 48 KiB for liveness.

### 1.4 RPC Wire Message Envelopes (`RpcMessage`)

Defined in `.repos/effect/packages/effect/src/rpc/RpcMessage.ts:37-508` and handled in `.repos/effect/packages/effect/src/rpc/RpcServer.ts:961-1043`.

#### Client → Server (`FromClientEncoded`)

1. **`Request`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:76-87`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:972-1021`):

   ```json
   {
     "_tag": "Request",
     "id": 0,
     "tag": "server.probe",
     "payload": {},
     "headers": []
   }
   ```
   - `id`: `string | number`. Preserve the JSON type exactly: `1` and `"1"` are different request IDs. Match replies and send `Ack`/`Interrupt` with the original type (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:47-56,78`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:980-988,1028-1039`). Use monotonic integers starting at `0`, like Effect's `RpcClient` (`.repos/effect/packages/effect/src/rpc/RpcClient.ts:208,262`). Duplicate in-flight `id`s are silently ignored (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:267-269`). Non-string/non-number `id` triggers a socket-level `Defect` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:987`).
   - `tag`: RPC method name string from `WS_METHODS` (`packages/contracts/src/rpc.ts:520-790`) or `ORCHESTRATION_V2_WS_METHODS` (`packages/contracts/src/orchestrationV2.ts:4533-4557`). Currently **274** methods in `WsRpcGroup`: **240 unary** (45 with `Schema.Void` success) and **34 streaming** (`packages/contracts/src/rpc.ts:792-2965`). Every method has an explicit `payload` schema.
   - `payload`: JSON value matching `Schema.toCodecJson(rpc.payloadSchema)`.
   - `headers`: **Required!** Must be `[]` or `Array<[string, string]>`. On every incoming `Request`, `makeSocketProtocol` executes `headers.concat(message.headers)` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1836-1838`), where `headers` are the HTTP upgrade headers. Omitting `headers` appends `undefined` and causes `Headers.fromInput` to throw `"Invalid request headers"` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:928-936`).
   - Optional fields: `isNotification?: true` (fire-and-forget, server sends no `Exit` or `Chunk`), `discard?: true` (server replies `Exit(Success(null))` once handler starts, suppresses subsequent output), `traceId?: string`, `spanId?: string`, `sampled?: boolean` (note: T3 sets `disableTracing: true` in `WS_RPC_SERVER_OPTIONS`, `apps/server/src/ws.ts:4717-4720`, so server ignores RPC span propagation).

2. **`Ack`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:143-146`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:1028-1032`):

   ```json
   { "_tag": "Ack", "requestId": 1 }
   ```

   Acknowledges streamed `Chunk` delivery for `requestId` (see §3.2).

3. **`Interrupt`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:155-158`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:1033-1039`):

   ```json
   { "_tag": "Interrupt", "requestId": 1 }
   ```

   Cancels an in-flight unary or streaming request (see §3.3).

4. **`Ping`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:180-182`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:1022-1024`):

   ```json
   { "_tag": "Ping" }
   ```

   Application-level keepalive probe. Server replies immediately with `{"_tag":"Pong"}`.

5. **`Eof`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:168-170`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:236-240,1025-1027`):
   ```json
   { "_tag": "Eof" }
   ```
   `Eof` drains active fibers; it is not a WebSocket half-close. The server marks the client ended but still accepts `Ack` and `Interrupt` for active requests. Once drained (immediately if idle), it deletes the client record; the socket protocol's `end` is a no-op. Do not send new requests after `Eof` or wait for socket close as acknowledgement. For a long-lived stream, interrupt it rather than expecting `Eof` to cancel it (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:198-213,236-255,446-450,751-754,1874-1876`).

#### Server → Client (`FromServerEncoded`)

1. **`Chunk`** (streaming RPCs only; `.repos/effect/packages/effect/src/rpc/RpcMessage.ts:265-269`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:466-508`):

   ```json
   {
     "_tag": "Chunk",
     "requestId": 1,
     "values": [ { ... }, { ... } ]
   }
   ```

   `values` is always a **non-empty** JSON array (`NonEmptyReadonlyArray`) of encoded stream items (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:551-556`).

2. **`Exit` (Success)** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:294-297,321-325`):

   ```json
   {
     "_tag": "Exit",
     "requestId": 0,
     "exit": { "_tag": "Success", "value": { "serverTime": "2026-12-10T20:00:00.000Z" } }
   }
   ```

   Terminal response for a unary call or clean end of a stream. For `Schema.Void` unary methods and all streaming RPC completions, `exit.value` is **`null`** (`.repos/effect/packages/effect/src/rpc/Rpc.ts:1232-1236`, `.repos/effect/packages/effect/src/SchemaAST.ts:1054-1056`).

3. **`Exit` (Failure)** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:298-311,321-325`):

   ```json
   {
     "_tag": "Exit",
     "requestId": 0,
     "exit": {
       "_tag": "Failure",
       "cause": [
         {
           "_tag": "Fail",
           "error": {
             "_tag": "EnvironmentAuthorizationError",
             "message": "The authenticated token is missing required scope: settings:write.",
             "requiredScope": "orchestration:operate",
             "requiredPermission": "settings:write"
           }
         }
       ]
     }
   }
   ```

   `cause` is a flat array of `CauseReason` objects (`Fail | Die | Interrupt`; see §5).

4. **`Defect`** (connection-level fatal defect; `.repos/effect/packages/effect/src/rpc/RpcMessage.ts:364-367`, `.repos/effect/packages/effect/src/rpc/RpcServer.ts:511-521,1847`):

   ```json
   {
     "_tag": "Defect",
     "defect": { "name": "SyntaxError", "message": "Unexpected end of JSON input" }
   }
   ```

   Because `WS_RPC_SERVER_OPTIONS` sets `disableFatalDefects: true` (`apps/server/src/ws.ts:4717-4720`), handler defects do **not** emit socket-level `Defect` frames — they emit per-request `Exit` `Die` frames. Connection-level `Defect` is still emitted for malformed JSON frames, invalid `request.id` types, or unknown top-level `_tag`s (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:987,1041,1847`).

5. **`Pong`** (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:450-452`):
   ```json
   { "_tag": "Pong" }
   ```
   Sent both in reply to client `Ping` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1022-1024`) and **unsolicited** every 20 seconds of server outbound inactivity (`apps/server/src/socketHeartbeat.ts:8-11,28-40`).

### 1.5 Ping / Pong & Heartbeat Semantics

- **Server-side heartbeat (`withSocketHeartbeat`, `apps/server/src/socketHeartbeat.ts:8-59`):** Writes `{"_tag":"Pong"}` after `20 seconds` without any outbound write (keeps reverse proxies like nginx/ALB from closing idle sockets).
- **Client-side idle-only pings (`withIdleOnlyClientPings`, `packages/client-runtime/src/rpc/session.ts:67-68,78-164`):**
  - `DEFAULT_PING_INTERVAL = 5 seconds` (`packages/client-runtime/src/rpc/session.ts:67`), `PING_TIMEOUT = 15 seconds` (`packages/client-runtime/src/rpc/protocol.ts:13`).
  - Any inbound frame resets the idle timer (`packages/client-runtime/src/rpc/session.ts:151-156`). Only if `5s` elapse with zero inbound frames does the client send `{"_tag":"Ping"}` (`packages/client-runtime/src/rpc/session.ts:135-142`).
  - Once at least one `Ping` has been sent, if no inbound frame arrives by `max(lastInbound + 15s, firstPingSent + 5s)`, the client fails the socket with `"ping timeout"` (`packages/client-runtime/src/rpc/session.ts:109-124`).
  - Note: Effect's built-in `RpcClient.makeProtocolSocket` ping timers are disabled (`pingInterval: Duration.infinity, pingTimeout: Duration.infinity`, `packages/client-runtime/src/rpc/session.ts:449-452`) in favor of `withIdleOnlyClientPings`.

---

## 2. Authentication, Pairing, and Desktop Bootstrap Handshake

Authentication happens **exclusively at HTTP/WebSocket upgrade time** — there is **no** in-band WebSocket auth message (`docs/internals/04_environment-auth.md:28-31`, `apps/server/src/ws.ts:4758-4768`).

### 2.1 Unauthenticated Environment Discovery

Before authenticating, a client can fetch the server descriptor:

- **`GET /.well-known/t3/environment`** (`packages/contracts/src/environmentHttp.ts:607-609`, `apps/server/src/http.ts:575-580`)
- Returns `ExecutionEnvironmentDescriptor` (`packages/contracts/src/environment.ts:257-273`): `environmentId`, `label`, `platform`, `serverVersion`, `orchestrationProtocolVersion` (`2`), `databaseMigration`, `alwaysOn`, and `capabilities` (including `wsAckWindow`, `accessTokenRenewal`, etc.).
- Auth policy & session state check: **`GET /api/auth/session`** (`packages/contracts/src/environmentHttp.ts:614-618`, `apps/server/src/auth/http.ts:294-326`) returns `AuthSessionState` (`packages/contracts/src/auth.ts:538`), including `auth: ServerAuthDescriptor` (`policy`, `bootstrapMethods`, `sessionMethods`, `sessionCookieName`, `serverUpdateScope`).
- Server auth policies (`apps/server/src/auth/EnvironmentAuthPolicy.ts:22-41`):
  - `desktop-managed-local` (loopback + `mode: "desktop"`): `bootstrapMethods: ["desktop-bootstrap"]`
  - `remote-reachable` (non-loopback bind): `bootstrapMethods: ["desktop-bootstrap", "one-time-token"]` in desktop mode, or `["one-time-token"]` in web mode
  - `loopback-browser` (loopback + `mode: "web"`): `bootstrapMethods: ["one-time-token"]`
  - _(Note: `"unsafe-no-auth"` exists in the `ServerAuthPolicy` schema enum at `packages/contracts/src/auth.ts:13-18`, but `resolveServerAuthPolicy` never emits it.)_

### 2.2 Obtaining Credentials

#### Path A — Desktop App Bootstrapping Its Bundled Server (Primary GPUI Flow)

This is how Electron (`apps/desktop/src/backend/*`) spawns and authenticates to its bundled Node server, and how GPUI can do the exact same thing:

1. **Prepare the launch credentials.** Electron generates a random `desktopBootstrapSecret` once per host service and derives `desktopBootstrapToken` from that secret and the current time window (step 4). It is not an independent random fallback. A launch without the control FD also needs a fresh, separate `desktopReadinessSecret` (`apps/desktop/src/backend/DesktopBackendConfiguration.ts:544-556,805-839`).
2. **Spawn the Node server with `--bootstrap-fd 3`** (or `--bootstrap-fd 0` / `stdin` on WSL where extra FDs are dropped; `apps/desktop/src/backend/DesktopBackendConfiguration.ts:567-591`, `apps/desktop/src/backend/DesktopBackendManager.ts:82,517-528`):
   - Write **one newline-delimited JSON object** matching `DesktopBackendBootstrap` (`packages/contracts/src/desktopBootstrap.ts:10-36`) to the bootstrap FD, then close it.
   - Example for a launch using the HTTP readiness proof rather than a control FD:
     ```json
     {
       "mode": "desktop",
       "noBrowser": true,
       "port": 3773,
       "t3Home": "/path/to/t3-home",
       "host": "127.0.0.1",
       "desktopBootstrapToken": "<current-hex-hmac>",
       "desktopBootstrapSecret": "<random-hmac-secret>",
       "desktopReadinessSecret": "<fresh-per-launch-secret>",
       "tailscaleServeEnabled": false,
       "tailscaleServePort": 443
     }
     ```
   - The server reads one line (1,000 ms timeout) via `readBootstrapEnvelope` (`apps/server/src/bootstrap.ts:74-146`) and binds `config.desktopBootstrapSecret` / `config.desktopBootstrapToken` (`apps/server/src/cli/config.ts:392-394,550-552`).
3. **Verify that the listener belongs to the spawned child before sending a credential over HTTP.** Discovery (§2.1) tells you the listener's advertised protocol; a descriptor returning 200 on a fixed port does not identify the child. Electron waits for readiness before computing the exchange credential and checks readiness again on each exchange attempt (`apps/desktop/src/backend/DesktopLocalEnvironmentAuth.ts:84-110`).
   - Local Electron: wait for `serverReady` on the child's private control FD (FD 5), sent after HTTP starts (`apps/desktop/src/backend/DesktopBackendManager.ts:550-562,640-655`).
   - WSL/no control FD: send a fresh random challenge to `GET /.well-known/t3/desktop-readiness?challenge=<challenge>`. Verify the response is 200 **and** its body matches hex `HMAC-SHA256(key = utf8(desktopReadinessSecret), msg = utf8("t3-desktop-readiness:" + challenge))` for this launch. The secret is never sent in the URL. Abort on child exit or readiness timeout; do not fall back to discovery (`apps/desktop/src/backend/DesktopBackendConfiguration.ts:818-831`, `packages/shared/src/desktopReadinessProof.ts:6-29`, `apps/server/src/http.ts:586-605`).
4. **Derive the current rotating desktop bootstrap token** (`packages/shared/src/desktopBootstrapToken.ts:6-36`):
   - Window size: `DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS = 12 * 60 * 60 * 1000` (`43,200,000` ms = 12 hours).
   - Window index: `window = floor(nowEpochMs / 43_200_000)`.
   - Token: `hex(HMAC-SHA256(key = utf8(desktopBootstrapSecret), msg = utf8("t3-desktop-bootstrap:" + window)))`.
   - Server accepts `[current - 1, current, current + 1]` windows (`packages/shared/src/desktopBootstrapToken.ts:32`) and grants `AuthAdministrativeClientScopes` with `subject: "desktop-bootstrap"` (`apps/server/src/auth/PairingGrantStore.ts:405-412,536-545`).
   - _(Legacy fallback when `desktopBootstrapSecret` is omitted: `desktopBootstrapToken` is seeded with 24h TTL and `remainingUses: "unbounded"`, `apps/server/src/auth/PairingGrantStore.ts:414-426`.)_
5. **Exchange bootstrap token for a Bearer access token** (`apps/desktop/src/backend/DesktopLocalEnvironmentAuth.ts:95-134`, `packages/client-runtime/src/authorization/remote.ts:147-172`):
   - `POST /oauth/token` with `Content-Type: application/x-www-form-urlencoded` (`packages/contracts/src/auth.ts:231-242`):
     ```http
     POST /oauth/token HTTP/1.1
     Host: 127.0.0.1:3773
     Content-Type: application/x-www-form-urlencoded

     grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange&subject_token=<derived-hex-token>&subject_token_type=urn%3At3%3Aparams%3Aoauth%3Atoken-type%3Aenvironment-bootstrap&requested_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token&client_label=T3+Code+Desktop&client_device_type=desktop&client_os=macOS
     ```
   - Response (`200 application/json`, `AuthAccessTokenResult`, `packages/contracts/src/auth.ts:244-251`, `apps/server/src/auth/EnvironmentAuth.ts:1108-1122`):
     ```json
     {
       "access_token": "<base64url-payload>.<hmac-signature>",
       "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
       "token_type": "Bearer",
       "expires_in": 2592000,
       "scope": "orchestration:read orchestration:operate ... relay:configure"
     }
     ```
   - `replaceActiveForSubjectAndMethod: true` (`apps/server/src/auth/EnvironmentAuth.ts:1189`) replaces any prior `desktop-bootstrap` bearer session cleanly on re-exchange.

#### Path B — Pairing with a Remote Server (One-Time Pairing Token / URL)

1. A pairing URL looks like `http(s)://<host>/pair#token=<12-char-code>` (`apps/server/src/auth/EnvironmentAuth.ts:1550-1554`). The code is 12 characters from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ` (`packages/contracts/src/auth.ts:293-294`), with a 5-minute TTL (`DEFAULT_ONE_TIME_TOKEN_TTL_MINUTES`, `apps/server/src/auth/PairingGrantStore.ts:326`) or 24h for dev startup (`apps/server/src/auth/PairingGrantStore.ts:345`).
2. **Bearer or DPoP exchange via `POST /oauth/token`** (`apps/server/src/auth/http.ts:380-469`, `apps/server/src/auth/EnvironmentAuth.ts:1145-1214`):
   - Same `application/x-www-form-urlencoded` body as Path A, with `subject_token=<pairing-code>` and optional space-separated `scope` (narrowing only — unknown scopes are stripped, empty intersection returns `400 invalid_scope` / `scope_not_granted` before consuming the code).
   - **Without `DPoP` header:** an ordinary unbound pairing code yields a 30-day `Bearer` token (`apps/server/src/auth/SessionStore.ts:492`). A code issued with `bindToSessionKey` requires a proof from the matching key at exchange. An absent or mismatched key fails; it cannot downgrade the grant to Bearer (`apps/server/src/auth/http.ts:518-525`, `apps/server/src/auth/PairingGrantStore.ts:646-655,696-700`).
   - **With `DPoP: <compact ES256 JWT>` header:** binds the session to the client's P-256 public key thumbprint (`token_type: "DPoP"`, 1-hour access token TTL `RENEWABLE_ACCESS_TOKEN_TTL`, `apps/server/src/auth/EnvironmentAuth.ts:95,1185`). If the pairing grant is a plain one-time pairing link (`method === "one-time-token"`, `subject === "one-time-token"`), the server marks it renewable (`rnw: 1`) with a sliding 30-day renewal window (`RENEWABLE_SESSION_WINDOW`, `apps/server/src/auth/EnvironmentAuth.ts:96,1173-1188`).
3. **Browser cookie exchange** (not needed by GPUI): `POST /api/auth/browser-session` with JSON `{ "credential": "<token>" }` sets an `HttpOnly; SameSite=Lax; Path=/` cookie (`apps/server/src/auth/http.ts:216-241,328-378`). Cookie auth enforces browser `Origin` checks (`apps/server/src/auth/EnvironmentAuth.ts:802-821,894-903`).
4. **Reusable dev credential** (`apps/server/src/auth/ReusableDevAuth.ts:14-33`): When running in `mode === "web"` with `--dev-url` and `T3CODE_DEV_AUTH_TOKEN`, that token can be presented directly as a `subject_token` at `/oauth/token` or as a `Bearer` token. Ignored in `desktop` mode and production servers.

### 2.3 Carrying Credentials on `/ws` Upgrade

`authenticateWebSocketUpgrade(request, "rpc")` (`apps/server/src/auth/EnvironmentAuth.ts:1590-1642`) checks credentials in this exact precedence order:

1. **A nonblank `wsTicket` takes precedence over cookies and Authorization.** An invalid ticket, wrong audience, or failed ticket proof rejects the upgrade; the server does not retry with another credential (`apps/server/src/auth/EnvironmentAuth.ts:1597-1641`).
   - Minted over authenticated HTTP via `POST /api/auth/websocket-ticket/rpc` (`packages/contracts/src/environmentHttp.ts:643-649`, `apps/server/src/auth/http.ts:484-497`), returning `{ "ticket": "<payload>.<sig>", "expiresAt": "<ISO-UTC>" }` (`packages/contracts/src/auth.ts:253-257`). Older servers lacking `/:use` return 404 → fall back to `POST /api/auth/websocket-ticket` (`packages/client-runtime/src/authorization/remote.ts:201-215`).
   - Ticket TTL: **5 minutes** (`DEFAULT_WEBSOCKET_TOKEN_TTL`, `apps/server/src/auth/SessionStore.ts:493,1049-1084`).
   - For a DPoP session, minting the `rpc` ticket takes a POST proof hashing the **access token**. The ticket embeds `jkt`; upgrading requires a fresh proof by the same key, with `htm: "GET"`, `htu` the HTTP(S) `/ws` URL without query or fragment, and `ath = base64url(sha256(wsTicket))` (hash the **ticket**, not the access token). The server prefers the `DPoP` header over `?dpop=` and consumes the proof's `jti` (`packages/client-runtime/src/authorization/remote.ts:348-374`, `apps/server/src/auth/EnvironmentAuth.ts:1567-1571,1607-1627`, `packages/shared/src/dpopCommon.ts:11-20`).
2. **Direct HTTP upgrade headers (Recommended for GPUI Rust client)** (`apps/server/src/auth/EnvironmentAuth.ts:1641` → `authenticateRequest`, `apps/server/src/auth/EnvironmentAuth.ts:762-788,886-936`):
   - Without a nonblank ticket, `/ws` uses ordinary HTTP credential selection: `Cookie` (`sessionCookieName`) → `Authorization: Bearer <access_token>` → `Authorization: DPoP <access_token>` (with `DPoP: <proof>` where `ath = base64url(sha256(access_token))`) → legacy cookie → dev cookie.
   - `packages/client-runtime/src/authorization/remote.ts:279-298` and `packages/client-runtime/src/authorization/service.ts:67-73,270-277` explicitly support `directWebSocketHeaders: true` to send `Authorization: Bearer <token>` on the WebSocket upgrade directly without minting a ticket!
3. **DPoP proof format** (`packages/shared/src/dpop.ts:13-206`):
   - Compact JWS `<b64url(header)>.<b64url(payload)>.<b64url(raw-64-byte-r||s-ES256-sig)>`.
   - Header: `{ "typ": "dpop+jwt", "alg": "ES256", "jwk": { "kty": "EC", "crv": "P-256", "x": "<b64url-32B>", "y": "<b64url-32B>" } }` (must NOT contain `"d"`).
   - Payload: `{ "htm": "GET"|"POST", "htu": "https://host/path", "jti": "<unique-nonce>", "iat": <unix-seconds>, "ath"?: "<b64url-sha256-of-token>" }`.
   - Thumbprint (`jkt`): `base64url(sha256('{"crv":"P-256","kty":"EC","x":"...","y":"..."}'))` (`packages/shared/src/dpop.ts:88-104`).
   - Clock skew limit: `±300 seconds` (`DPOP_MAX_CLOCK_SKEW_SECONDS`, `packages/shared/src/dpop.ts:19,188-195`). Bootstrap exchange checks the proof but does **not** record its `jti`. Successful renewal consumes the `jti`; authenticated DPoP resource requests also consume it to prevent replay. Generate a fresh proof per request (`apps/server/src/auth/http.ts:393-426`, `apps/server/src/auth/dpop.ts:91-137`).

### 2.4 Token Refresh, Expiry, and Live Socket Invalidation

- **Bearer / Desktop-bootstrap sessions (30-day TTL):** Never self-renew via `/oauth/token` with `subject_token_type=access_token` (`apps/server/src/auth/EnvironmentAuth.ts:1171-1176`). For desktop-bootstrap, simply derive a fresh rotating bootstrap token from `desktopBootstrapSecret` and re-exchange at `POST /oauth/token`.
- **Renewable DPoP pairing sessions (1-hour token TTL, 30-day sliding window):** Renew in place via `POST /oauth/token` with a fresh `DPoP` header (no `ath` required on `/oauth/token`, `apps/server/src/auth/http.ts:394-425`) and form body:
  - `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`
  - `subject_token=<current-access-token>`
  - `subject_token_type=urn:ietf:params:oauth:token-type:access_token`
  - `requested_token_type=urn:ietf:params:oauth:token-type:access_token`
  - Client renews `60 seconds` before expiry (`DPOP_ACCESS_TOKEN_REFRESH_SKEW_MS = 60_000`, `packages/client-runtime/src/connection/model.ts:145`, `packages/client-runtime/src/authorization/service.ts:809-837`).
- **Live socket survival on renewal vs. revocation:** `apps/server/src/ws.ts:4881-4895` races the WebSocket RPC loop against `sessions.awaitInvalidation(session.sessionId, session.proofKeyThumbprint)` (`apps/server/src/auth/SessionStore.ts:1260-1339`).
  - If the session is revoked or expires without renewal, the server immediately closes the WebSocket.
  - If a DPoP session renews in place (extending `expiresAt`) or a successor session with the same `proofKeyThumbprint`, same `subject`, and a superset of original scopes is issued before expiry, `awaitInvalidation` chains onto it and **keeps the open WebSocket alive without interruption** (`apps/server/src/auth/SessionStore.ts:1304-1336`).

---

## 3. Streaming RPCs, Backpressure / Ack Semantics, and Cancellation

### 3.1 Chunk Delivery

There are **34 streaming RPCs** (`stream: true` in `packages/contracts/src/rpc.ts`, enumerated as `EnvironmentSubscriptionRpcTag | EnvironmentStreamCommandRpcTag` in `packages/client-runtime/src/rpc/client.ts:62-102`).

- The server pulls batches via `Stream.runForEachArray` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:503-508`) and emits `{"_tag":"Chunk","requestId":<id>,"values":[...]}` where `values` is a non-empty array of encoded items.
- Initial snapshot items are delivered via `rpcInitialItems(...)` (`apps/server/src/rpcInitialItems.ts:4-14`) so the initial chunk is released from memory once sent and (when `requestCompletionMarker: true` is passed on `subscribeThread`) shares the initial chunk with `{ kind: "synchronized" }` (`apps/server/src/ws.ts:1491-1500`).
- When a stream finishes cleanly, the server emits `{"_tag":"Exit","requestId":<id>,"exit":{"_tag":"Success","value":null}}` (`.repos/effect/packages/effect/src/rpc/Rpc.ts:1232-1236`).

### 3.2 Backpressure & `Ack` Semantics (`withOutputWindow`)

Effect's base `makeSocketProtocol` enables `supportsAck: true` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1879`), which normally blocks the server stream fiber on a per-request `Latch` after **every single `Chunk`** until the client sends `{"_tag":"Ack","requestId":<id>}` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:475-508`).

T3 Code wraps `RpcServer.Protocol` with **`withOutputWindow(protocol, { ackWindow })`** (`apps/server/src/terminal/OutputProtocol.ts:17-31,75-167`, wired at `apps/server/src/ws.ts:4778-4784`):

| Stream Category                                            | Methods                                                                                               | Server Window Limit                                                                                                 | `Ack` Cadence Required                                                                           | Source                                                                                                                                                                    |
| ---------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Byte-windowed streams** (`SOCKET_BYTE_WINDOWED_STREAMS`) | `terminal.attach`, `terminal.observe`                                                                 | `MAX_PENDING_CHUNKS = 8` **AND** `MAX_PENDING_BYTES = 64 KiB` (128 B overhead per event)                            | **Always 1 `Ack` per `Chunk`** (even when `?ackWindow=4` is set!)                                | `packages/shared/src/socketFrameParts.ts:12-15`, `apps/server/src/terminal/OutputProtocol.ts:17-23,124-126`, `packages/client-runtime/src/rpc/session.ts:485-487,507-509` |
| **Count-windowed streams** (`COUNT_WINDOWED_STREAMS`)      | `subscribeServerConfig`, `orchestration.subscribeShell`, `orchestration.subscribeThread`              | `MAX_PENDING_CHUNKS = 8`                                                                                            | `1 Ack` per `effectiveAckWindow` chunks (`1` if `?ackWindow` omitted; up to `4` when negotiated) | `apps/server/src/terminal/OutputProtocol.ts:27-31,120-128`                                                                                                                |
| **All other 29 streams**                                   | `subscribeServerLifecycle`, `subscribeAuthAccess`, `subscribeVcsStatus`, `git.runStackedAction`, etc. | If `ackWindow == 1`: stop-and-wait (1 chunk in flight). If `ackWindow > 1`: lazily count-windowed up to `8` chunks! | `1 Ack` per `effectiveAckWindow` chunks                                                          | `apps/server/src/terminal/OutputProtocol.ts:158-162`, `packages/client-runtime/src/rpc/session.ts:464-526`                                                                |

**How `withOutputWindow` works internally (`apps/server/src/terminal/OutputProtocol.ts:120-163`):**

- When the server sends a `Chunk` on a windowed stream and the window is **not yet full**, `withOutputWindow` immediately synthesizes an internal `Ack` into Effect's `RpcServer` latch so the server can keep producing up to `8` chunks without waiting for the network RTT.
- Once the window becomes full, `withOutputWindow` stops auto-acking and waits for client `Ack` frames. Each client `Ack` pops `1` entry (for byte-windowed streams) or `ackWindow` entries (for count-windowed streams) and re-opens the latch once the window drops below full.
- **Client negotiation rule (`packages/client-runtime/src/rpc/session.ts:73-76,399,424,505-526,689-691`):**
  1. Send `?ackWindow=4` on `/ws`.
  2. Set `effectiveAckWindow = min(4, descriptor.capabilities.wsAckWindow ?? 1)` (updated again from `subscribeServerConfig`'s initial snapshot `config.environment.capabilities.wsAckWindow`).
  3. For `terminal.attach` and `terminal.observe`: send `{"_tag":"Ack","requestId":<id>}` after **every** `Chunk`.
  4. For all other streams: increment the per-request counter once per `Chunk`, not per value in `values`. Send `{"_tag":"Ack","requestId":<id>}` every `effectiveAckWindow` chunks.
  5. **Simple v0 alternative:** omit `?ackWindow` (so server uses `ackWindow = 1`) and send `{"_tag":"Ack","requestId":<id>}` after **every** `Chunk` on every stream. **Warning:** never batch Acks on the client without negotiating `?ackWindow=<n>` and verifying `capabilities.wsAckWindow`, or streams will stall permanently after 8 chunks.

**Terminal output coalescing & overflow (`apps/server/src/terminal/OutputProtocol.ts:169-340`):**

- `terminalOutputStream` coalesces consecutive `output` events for the same `(threadId, terminalId)` within a `10 ms` window (`OUTPUT_WINDOW_NANOS = 10_000_000n`) into batches capped at `64 KiB`, flushing immediately on non-`output` lifecycle events. If server-side backlog exceeds `8 MiB` (`MAX_QUEUED_OUTPUT`), it drops queued deltas and re-subscribes from a fresh terminal snapshot (`resync`).

### 3.3 Cancelling a Stream (or Unary Request)

Send:

```json
{ "_tag": "Interrupt", "requestId": 1 }
```

- The server interrupts the fiber for `requestId` with `RpcSchema.ClientAbort.annotation` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:223-235,1033-1039`) and deletes its `withOutputWindow` state (`apps/server/src/terminal/OutputProtocol.ts:118-119`).
- Settle cancellation locally; never wait for a second `Exit`. A running request can end with an `Interrupt` cause, or its original result can win the race. Accept at most the original request's single terminal outcome. For an unknown or already-finished ID, the dispatcher constructs an interrupted exit, but the serializer drops it: there is no registered reply schema, and the original `Exit` deleted its entry (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:223-234,736-745`).
- On disconnect, the server automatically interrupts every active fiber for that socket (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:183-192,1804-1808`).

---

## 4. Reconnect and State Synchronization

### 4.1 Connection Lifecycle & Backoff (`packages/client-runtime`)

- **Single transport owner (`packages/client-runtime/src/connection/supervisor.ts:53-107,233-236`):**
  - Jittered exponential backoff: `ceiling = min(300_000, 1_000 * 2^(failureCount + 1))`, `delayMs = round(ceiling/2 + (ceiling/2) * random())` (`packages/client-runtime/src/connection/supervisor.ts:233-236`).
  - First loss of an established session on a fresh retry ladder: jittered 125–250 ms, not a fixed 250 ms. It counts toward subsequent backoff (`packages/client-runtime/src/connection/supervisor.ts:56,1773-1790`).
  - Backoff resets only after staying connected for `30 s` (`BACKOFF_RESET_AFTER_MS`, `packages/client-runtime/src/connection/supervisor.ts:96`).
  - Timeouts: socket open `15 s` (`SOCKET_OPEN_TIMEOUT`, `packages/client-runtime/src/rpc/session.ts:66`), establishment `15 s` (`packages/client-runtime/src/connection/supervisor.ts:63`), initial sync `75 s` (`packages/client-runtime/src/connection/supervisor.ts:65`).
  - **Liveness probe before reconnecting:** Instead of blindly tearing down a socket on wake/unanswered request, call unary `server.probe({})` (`packages/client-runtime/src/rpc/session.ts:889-906`, `apps/server/src/ws.ts:3219-3220`, returns `{ serverTime?: IsoDateTime }`).
- **Session readiness handshake (`packages/client-runtime/src/rpc/session.ts:683-821`):**
  - Immediately upon socket open, the client subscribes to **`subscribeServerConfig`**.
  - A session is not considered `ready` until the first `snapshot` event arrives and `config.environment.environmentId === expectedEnvironmentId` (`packages/client-runtime/src/rpc/session.ts:812-819`).
  - The first snapshot's `config.serverTime` also calibrates client clock offset (`packages/client-runtime/src/rpc/session.ts:737-744`).
- **Reconnect starts a new RPC session, not a continuation of Effect request IDs.** Never resume an old request ID or replay an in-flight mutation. The server may have committed it even if the reply was lost. Reconcile application state before an operation-specific retry (e.g., by `commandId`); resume subscriptions with application cursors, not RPC IDs (`packages/client-runtime/src/rpc/session.ts:805-820`, `packages/client-runtime/src/rpc/client.ts:243-253,357-379`, `docs/internals/09_connection-runtime.md:78-79`).
- **Durable subscriptions (`subscribeDynamicMapped`, `packages/client-runtime/src/rpc/client.ts:315-523`):** Automatically resubscribe on each new `RpcSession` with freshly computed resume inputs (`makeInput(session)`). Expected `EnvironmentAuthorizationError` failures are **never** auto-retried (`packages/client-runtime/src/rpc/client.ts:144-147,486-490`).

### 4.2 Shell Sync (`orchestration.subscribeShell`)

- **Two kinds of `snapshot`.** Test for the presence of `resolvedRepositoryIdentityRoots`, not the length of a row list. An unmarked snapshot is authoritative for the requested shell view: install its structure and `snapshotSequence`. A marked snapshot is metadata-only: its `threads` and `archivedThreads` are deliberately empty. Merge repository identities only, matching existing projects by ID and workspace root (accept explicit null for resolved roots); never replace rows or advance the cursor. Apply enrichment even if its sequence is already current (`apps/server/src/orchestration-v2/ShellStream.ts:785-830,833-840`, `packages/client-runtime/src/state/shellReducer.ts:65-108`).
- **Sequence space:** Global monotonic SQLite `applicationSequence` (`NonNegativeInt`). Advance on an authoritative snapshot, applied delta, or replay marker with `throughSequence`. A bare `synchronized` marks completion, not a cursor update. The server only emits these markers if `requestCompletionMarker: true` (`apps/server/src/ws.ts:1839-1845,1871-1877`).
- **Server resume algorithm (`planShellResume`, `apps/server/src/orchestration-v2/ShellStream.ts:45-99`, `apps/server/src/ws.ts:1886-1965`):**
  1. **`afterSequence` omitted (cold start):** Server emits an authoritative snapshot, possibly a marked enrichment snapshot, then the optional bare `synchronized` marker and live stream.
  2. **`afterSequence === headSequence`:** Nothing to replay. After optional enrichment the requested marker is `{ kind: "synchronized" }` **without `throughSequence`**, then the live stream (`apps/server/src/ws.ts:1871-1874,1930-1932,1963`).
  3. **Event replay (`0 < head - afterSequence <= 1000`):** If `afterSequence >= prunedThroughSequence` and stored raw payload bytes `<= 8 MiB` (`SHELL_RESUME_MAX_GAP = 1_000`, `SHELL_REPLAY_PAYLOAD_BUDGET_BYTES = 8 MiB`, `apps/server/src/orchestration-v2/ShellStream.ts:47-49,78-82`), replays coalesced events from the event store, emits `{ kind: "synchronized", throughSequence: head }`, then live tail.
  4. **Change-log replay:** A pruned shell cursor can still use the change log. When pruning or either cap rules out raw event replay, `shellChangesAfter(afterSequence)` can supply current rows/removals for changed entities if it covers the observed head. The requested marker then carries the log's `throughSequence`, even if filtering left no deltas (`apps/server/src/orchestration-v2/ShellStream.ts:76-98`, `apps/server/src/ws.ts:1871-1877,1925-1934`).
  5. **Snapshot fallback:** If the cursor is ahead, the change log cannot cover the range, or pruning overtakes the cursor during raw replay, the server sends an authoritative snapshot. With `httpSnapshotFallback: true` it instead emits `{ kind: "snapshot-required" }`; download `GET /api/orchestration/shell` with `x-t3-orchestration-protocol: 2` and resubscribe with its `snapshotSequence` (`apps/server/src/ws.ts:1896-1909,1945-1949`, `packages/contracts/src/environmentHttp.ts:810-816`).
- **Server guarantees & caveats:**
  - The server subscribes to live events _before_ reading persisted state (`apps/server/src/ws.ts:1551,1838`); clients **must** deduplicate overlap by ignoring items with `sequence <= lastAppliedSequence`, and only advance the cursor atomically after applying an item (`docs/internals/09_connection-runtime.md:75-77`).
  - If opting into `omitIdleSubagents: true` or `omitOlderSettled: true`, snapshots are intentionally partial — absence of a thread row does **not** mean deletion (`docs/internals/09_connection-runtime.md:50-57`).

### 4.3 Thread Detail Sync (`orchestration.subscribeThread`)

- **Sequence space:** The global event-store sequence filtered by thread, not a contiguous per-thread counter. Its high-water is `MAX(sequence)` for that thread's v2 events (zero if none). A jump from 10 to 15 need not mean data loss; use the last applied sequence, not an expected `previous + 1` (`apps/server/src/persistence/OrchestrationEventStore.ts:670-695`).
- **Server resume algorithm (`decideThreadResume`, `apps/server/src/orchestration-v2/ThreadStream.ts:31-40,119-138`, `apps/server/src/ws.ts:1552-1654`):**
  1. **`afterSequence` omitted:** Sends `{ kind: "snapshot", snapshotSequence, projection, ... }` (bounded window if `acceptBoundedSnapshot: true`, full projection otherwise), optional `{ kind: "synchronized" }` (if `requestCompletionMarker: true`), then live `event` (and `text-delta` if `acceptTextDeltas: true`) items.
  2. **`afterSequence` present:** Replay is eligible only within these bounds:
     - `afterSequence <= highWater`,
     - if behind `highWater`, `afterSequence >= prunedThroughSequence`,
     - `eventCount <= 128` (`THREAD_RESUME_MAX_REPLAY_EVENTS`, `apps/server/src/orchestration-v2/ThreadStream.ts:31`),
     - raw stored bytes `<= 1 MiB` (`THREAD_RESUME_MAX_RAW_PAYLOAD_BYTES`, `apps/server/src/orchestration-v2/ThreadStream.ts:36`) and encoded wire bytes `<= 1 MiB` (`THREAD_RESUME_MAX_REPLAY_ENCODED_BYTES`, `apps/server/src/orchestration-v2/ThreadStream.ts:33`).
       Passing the caps does not guarantee replay. A retained create event for an existing thread forces a snapshot; so does pruning that overtakes the cursor while the server reads the range. Accept a fresh snapshot on any resume (`apps/server/src/ws.ts:1604-1635`).
- **Client reducer behavior (`packages/client-runtime/src/state/threadStream.ts:45-94`):**
  - `kind === "snapshot"`: replaces thread projection and sets `sequence = item.snapshotSequence`.
  - `kind === "synchronized"` or `item.sequence <= state.sequence`: ignored (deduped).
  - `kind === "unknown-event"`: advances `sequence` only (forward compatibility).
  - `kind === "event"` / `kind === "text-delta"`: applies to projection and sets `sequence = item.sequence`.
- **Complementary HTTP routes** (all require `x-t3-orchestration-protocol: 2`, `packages/contracts/src/environmentHttp.ts:125-129,818-850`):
  - `GET /api/orchestration/threads/:threadId` (full snapshot)
  - `GET /api/orchestration/threads/:threadId/bounded` (bounded window + `historyCursor`)
  - `GET /api/orchestration/threads/:threadId/history` (older turns pagination)

### 4.4 Other Core Streams

- **`subscribeServerConfig`** (`apps/server/src/ws.ts:4414-4620`): Stateless; always starts with `{ version: 1, type: "snapshot", config }` (or `compactSnapshot` if opt-in compaction flags are set), followed by live `keybindingsUpdated`, `providerStatuses`, `settingsUpdated`, etc.
- **`subscribeServerLifecycle`** (`apps/server/src/ws.ts:4621-4640`): Emits buffered lifecycle events (`welcome`, `ready`, `legacyThreadMigration`) sorted by `sequence`, then live events with `sequence > snapshot.sequence`.
- **`subscribeAuthAccess`** (`apps/server/src/ws.ts:4641-4698`): Emits `{ version: 1, revision: 1, type: "snapshot", payload }` followed by live updates with monotonically incrementing `revision`.

---

## 5. Error Shapes (Wire JSON)

### 5.1 Pre-Upgrade HTTP Errors (Before WebSocket Handshake Completes)

- **Protocol version mismatch (`426 Upgrade Required`, `apps/server/src/ws.ts:4746-4753`):**
  ```json
  {
    "code": "orchestration_protocol_incompatible",
    "message": "Update this client to one that supports orchestration protocol 2.",
    "orchestrationProtocolVersion": 2
  }
  ```
- **Auth invalid (`401 Unauthorized`, `packages/contracts/src/environmentHttp.ts:200-217`, `apps/server/src/ws.ts:4759-4764`):**
  ```json
  {
    "_tag": "EnvironmentAuthInvalidError",
    "code": "auth_invalid",
    "reason": "missing_credential",
    "traceId": "4bf92f3577b34da6a3ce929d0e0e4736"
  }
  ```
  `reason` is `"missing_credential" | "invalid_credential"`. When DPoP fails, includes `"dpopFailureReason": "time_window" | "key_mismatch" | "request_mismatch" | "token_mismatch" | "replay" | "invalid_proof"` (`packages/contracts/src/baseSchemas.ts:94-101`).
- **HTTP API scoped/validation errors** (`packages/contracts/src/environmentHttp.ts:182-325`): `EnvironmentRequestInvalidError` (`400`), `EnvironmentScopeRequiredError` (`403`), `EnvironmentConnectApprovalPendingError` (`403`), `EnvironmentOperationForbiddenError` (`403`), `EnvironmentResourceNotFoundError` (`404`), `EnvironmentInternalError` (`500`). All serialize with `_tag`, `code`, `reason` (where applicable), and `traceId`.

### 5.2 Effect 4.2.0 `Cause` Wire Representation

**Important Effect v4 difference:** Unlike Effect v3's recursive `Cause` tree (`Empty` / `Sequential` / `Parallel`), Effect 4.2.0 encodes `Schema.Cause` as a **flat JSON array of `CauseReason` objects** (`.repos/effect/packages/effect/src/Schema.ts:11260-11291,11375-11382`, `.repos/effect/packages/effect/src/rpc/RpcMessage.ts:294-311`):

- `{ "_tag": "Fail", "error": <encoded typed error> }`
- `{ "_tag": "Die", "defect": <encoded Schema.Defect()> }`
- `{ "_tag": "Interrupt", "fiberId": <number | null> }` (`UndefinedOr(Finite)` encodes `undefined` as `null` under `toCodecJson`, `.repos/effect/packages/effect/src/Schema.ts:11266`, `.repos/effect/packages/effect/src/SchemaAST.ts:964-979`).

### 5.3 Typed RPC Failures (`Fail` Reason)

Every RPC's declared `error` union (including middleware error `EnvironmentAuthorizationError`) encodes inside `Exit.Failure`:

- **Missing scope (`EnvironmentAuthorizationError`, `packages/contracts/src/auth.ts:103-123,448-455`, `apps/server/src/auth/RpcAuthorization.ts:281-285`):**
  ```json
  {
    "_tag": "Exit",
    "requestId": 2,
    "exit": {
      "_tag": "Failure",
      "cause": [
        {
          "_tag": "Fail",
          "error": {
            "_tag": "EnvironmentAuthorizationError",
            "message": "The authenticated token is missing required scope: settings:write.",
            "requiredScope": "orchestration:operate",
            "requiredPermission": "settings:write"
          }
        }
      ]
    }
  }
  ```
- **Domain tagged error (`OrchestrationV2DispatchCommandError`, `packages/contracts/src/orchestrationV2.ts:5027-5035`):**
  ```json
  {
    "_tag": "Exit",
    "requestId": 3,
    "exit": {
      "_tag": "Failure",
      "cause": [
        {
          "_tag": "Fail",
          "error": {
            "_tag": "OrchestrationV2DispatchCommandError",
            "commandId": "cmd_01...",
            "commandType": "message.dispatch",
            "message": "Thread not found."
          }
        }
      ]
    }
  }
  ```

### 5.4 Request-Scoped Defects & Schema Decode Failures (`Die` Reason)

Because `WS_RPC_SERVER_OPTIONS.disableFatalDefects` is `true` (`apps/server/src/ws.ts:4717-4720`), handler defects, payload decode failures, unknown RPC tags, and bad request headers return a **per-request `Exit` with a `Die` reason** (leaving the WebSocket open for other requests):

- **Payload schema decode failure** (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1009-1017`): formatted via `SchemaIssue.defaultFormatter(error.issue)` as a plain JSON string in `defect`:
  ```json
  {
    "_tag": "Exit",
    "requestId": 4,
    "exit": {
      "_tag": "Failure",
      "cause": [
        {
          "_tag": "Die",
          "defect": "Expected string, got 123\n  at [\"threadId\"]"
        }
      ]
    }
  }
  ```
- **Unknown RPC method tag** (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:991-997`):
  ```json
  {
    "_tag": "Exit",
    "requestId": 5,
    "exit": {
      "_tag": "Failure",
      "cause": [{ "_tag": "Die", "defect": "Unknown request tag: foo.bar" }]
    }
  }
  ```
- **Invalid/missing `headers` field** (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:928-936`): `defect: "Invalid request headers"`.
- **Unhandled JS `Error` defect** (encoded via `Schema.Defect()` → `SchemaTransformation.defectFromJson`, `.repos/effect/packages/effect/src/SchemaTransformation.ts:1314-1363`):
  ```json
  {
    "_tag": "Exit",
    "requestId": 6,
    "exit": {
      "_tag": "Failure",
      "cause": [
        {
          "_tag": "Die",
          "defect": { "name": "Error", "message": "SQLITE_BUSY: database is locked" }
        }
      ]
    }
  }
  ```
  Note: `stack` is omitted by default (`options?.includeStack` is falsy); `cause` is recursively encoded if present; circular `Error` references encode as `"[Circular]"` (`.repos/effect/packages/effect/src/SchemaTransformation.ts:1323-1343`).

### 5.5 Connection-Level Protocol Defects (`Defect` Frame)

Emitted **without** a `requestId` when the frame itself cannot be dispatched — malformed JSON (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1843-1848`), non-string/non-number `request.id` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:986-988`), or unknown top-level `_tag` (`.repos/effect/packages/effect/src/rpc/RpcServer.ts:1040-1042`):

```json
{
  "_tag": "Defect",
  "defect": "Unknown request tag: BogusFrame"
}
```

Effect's `RpcClient` fails all in-flight requests upon receiving a `Defect` frame (`.repos/effect/packages/effect/src/rpc/RpcClient.ts:801-815`).

---

## 6. Effect 4.2.0 Schema Encoding Rules (`Schema.toCodecJson`)

> **Version note:** the server runs the installed `effect` 4.2.0 (`node_modules/effect`). Citations into `.repos/effect` point at the vendored 4.1.6 source; behavior cited here is identical in both, but `RpcServer.ts` line numbers shift by about +61 after line ~918 in 4.2.0.

Every RPC payload, stream chunk, and exit passes through `Schema.toCodecJson` (`.repos/effect/packages/effect/src/internal/schema/toCodec.ts:12-127`). A Rust client using `serde_json` must honor these exact encodings:

| Effect Schema Construct                                                           | Wire JSON Encoding                                                                                                                                                                                                                                                                                                | Concrete Example                                                                                                                         | Source / Contracts Usage                                                                                                                                                                                                                                          |
| --------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Branded IDs** (`Schema.brand`)                                                  | **Transparent** — plain JSON string (trimmed, non-empty) or integer. Zero wrapper.                                                                                                                                                                                                                                | `"thr_01JXYZ..."` (`ThreadId`), `42` (`RpcClientId`)                                                                                     | `packages/contracts/src/baseSchemas.ts:313-344`                                                                                                                                                                                                                   |
| **Tagged unions (`_tag`, `type`, `kind`)**                                        | Internally tagged flat JSON object (`#[serde(tag = "...")]`). Discriminator varies by schema: `_tag` (`Schema.TaggedStruct`, `Schema.TaggedError`, `RpcMessage`), `type` (`ServerConfigStreamEvent`, `OrchestrationV2Command`), `kind` (`OrchestrationV2ShellStreamItem`, `OrchestrationV2ThreadStreamItem`).     | `{"_tag":"pairing-code","access":"auto","code":"AUTO-Q8RZ3NWD5KTC"}` or `{"kind":"synchronized","throughSequence":42}`                   | `packages/contracts/src/auth.ts:647-657`, `packages/contracts/src/orchestrationV2.ts:2892-2947`, `packages/contracts/src/server.ts:1445-1474`                                                                                                                     |
| **`ForwardCompatibleUnion`**                                                      | Same flat tagged object on wire, but newer servers may add unknown discriminator values. Rust decoders should include an `#[serde(other)]` / fallback variant on forward-compatible unions.                                                                                                                       | `{"kind":"unknown-future-variant", ...}`                                                                                                 | `packages/contracts/src/baseSchemas.ts:218-244`                                                                                                                                                                                                                   |
| **`Schema.Option(T)`**                                                            | **Tagged object — NOT `null`!** `Some` is `{"_tag":"Some","value":<T>}`; `None` is `{"_tag":"None"}`.                                                                                                                                                                                                             | `{"_tag":"Some","value":"2026-12-10T12:00:00.000Z"}` / `{"_tag":"None"}`                                                                 | `.repos/effect/packages/effect/src/Schema.ts:16036-16078`; used in `packages/contracts/src/resourceTelemetry.ts:605-614`, `packages/contracts/src/vcs.ts:18,50`, `packages/contracts/src/sourceControl.ts:34,119-144`, `packages/contracts/src/server.ts:864-997` |
| **`Schema.OptionFromNullOr(T)`** & **`Schema.NullOr(T)`**                         | Nullable JSON value: `<T>` or `null`.                                                                                                                                                                                                                                                                             | `80` or `null`                                                                                                                           | `.repos/effect/packages/effect/src/Schema.ts:16101-16106`; `packages/contracts/src/resourceTelemetry.ts:401`                                                                                                                                                      |
| **`Schema.optionalKey(T)` vs `Schema.optional(T)`**                               | `optionalKey(T)` permits absence; a present key must satisfy `T`. `optional(T)` also permits `undefined` (JSON `null` via `toCodecJson`). For `optionalKey(NullOr(T))`, a present `null` is a real value, not a missing key.                                                                                      | `{}`, `{"environmentIcon":null}`, `{"environmentIcon":"laptop"}` are distinct patches (see §9.7).                                        | `.repos/effect/packages/effect/src/Schema.ts:2407-2409,2472-2475`, `.repos/effect/packages/effect/src/SchemaAST.ts:964-979`, `packages/contracts/src/settings.ts:2298`                                                                                            |
| **`IsoDateTime`**                                                                 | Plain `Schema.String`: commonly an ISO timestamp, but no date parsing, UTC requirement, or format validation at the wire boundary.                                                                                                                                                                                | `"not-a-date"` also satisfies this schema.                                                                                               | `packages/contracts/src/baseSchemas.ts:104`                                                                                                                                                                                                                       |
| **`Schema.DateTimeUtc` / `DateTimeUtcFromString`**                                | Encode UTC date-time values as ISO strings. These are date-time codecs, unlike `IsoDateTime`.                                                                                                                                                                                                                     | `"2026-12-10T20:01:24.123Z"`                                                                                                             | `.repos/effect/packages/effect/src/Schema.ts:11539-11555,11646-11672,11746-11753`; `packages/contracts/src/orchestrationV2.ts:350-352`                                                                                                                            |
| **`Schema.DateTimeZoned`**                                                        | A named zone appends `[zoneId]`; a fixed offset has no brackets.                                                                                                                                                                                                                                                  | `"2026-12-10T12:01:24.123-08:00[America/Los_Angeles]"` vs `"2026-12-10T12:01:24.123-08:00"`                                              | `.repos/effect/packages/effect/src/Schema.ts:11556-11572`, `.repos/effect/packages/effect/src/internal/dateTime.ts:1386-1393`                                                                                                                                     |
| **`Schema.BigInt`**                                                               | Base-10 decimal JSON **string** (`toCodecStringTree` → `bigIntToString`). _(Not currently used in WS contracts.)_                                                                                                                                                                                                 | `"9007199254740993"`                                                                                                                     | `.repos/effect/packages/effect/src/internal/schema/toCodec.ts:100-101`, `.repos/effect/packages/effect/src/SchemaAST.ts:2247-2249,5034-5037`                                                                                                                      |
| **`Schema.Uint8Array`**                                                           | **Standard Base64 string** (RFC 4648) under `toCodecJson`. _(In T3 Code, `Schema.Uint8Array` appears in HTTP raw-body routes with `HttpApiSchema.asUint8Array()` at `packages/contracts/src/environmentHttp.ts:1027,1126` and Electron IPC `packages/contracts/src/ipc.ts:1097-1120`, not currently in WS RPCs.)_ | `"SGVsbG8="`                                                                                                                             | `.repos/effect/packages/effect/src/Schema.ts:10608-10619`                                                                                                                                                                                                         |
| **`Schema.Class` / `Schema.TaggedClass` / `Schema.Error` / `Schema.TaggedError`** | **Flat JSON object** containing only the declared struct fields (plus `"_tag"` for `TaggedClass`/`TaggedError`). No wrapper object; `Schema.Error`/`TaggedError` do **not** emit JS `name` or `stack` unless declared as fields.                                                                                  | `{"_tag":"EnvironmentAuthorizationError","message":"...","requiredScope":"orchestration:operate","requiredPermission":"settings:write"}` | `.repos/effect/packages/effect/src/Schema.ts:17329-17447,17577-17792`; `packages/contracts/src/auth.ts:103-123,448-455`                                                                                                                                           |
| **`Data.TaggedError` as a defect**                                                | `Data.TaggedError("Foo")` sets the Error name to `"Foo"`. `Schema.Defect()` encodes `name`, `message`, and optional `cause`, not `_tag` or custom fields. Non-Error `Data.Class`/`Data.TaggedClass` values take the ordinary JSON path.                                                                           | `{"name":"Foo","message":"..."}` (defect), not `{"_tag":"Foo",...}` (typed failure).                                                     | `.repos/effect/packages/effect/src/internal/core.ts:710-718`, `.repos/effect/packages/effect/src/SchemaTransformation.ts:1314-1346`                                                                                                                               |
| **`Schema.Void` & `Schema.Undefined`**                                            | JSON **`null`** (`undefinedToNull`).                                                                                                                                                                                                                                                                              | `{"_tag":"Success","value":null}`                                                                                                        | `.repos/effect/packages/effect/src/SchemaAST.ts:964-979,1054-1056`                                                                                                                                                                                                |
| **`Schema.Number`** (without `isFinite`/`isInt`)                                  | Finite JSON number, OR string literals `"NaN"`, `"Infinity"`, `"-Infinity"`. (`Schema.Int` / `NonNegativeInt` / `Schema.Finite` stay plain JSON numbers.)                                                                                                                                                         | `3.14` or `"NaN"` or `"Infinity"`                                                                                                        | `.repos/effect/packages/effect/src/SchemaAST.ts:1995-2003,4302-4308`                                                                                                                                                                                              |
| **`Schema.RedactedFromValue(S)`**                                                 | Transparent unwrapped wire encoding of `S` (redaction is in-memory only).                                                                                                                                                                                                                                         | `"eyJ2IjoxLCJraW5kIjoid2Vic29ja2V0Ii...sig"` (`AuthWebSocketTicketResult.ticket`)                                                        | `.repos/effect/packages/effect/src/Schema.ts:16907-16926`; `packages/contracts/src/auth.ts:253-257`                                                                                                                                                               |

**Opt-in wire compaction schemas:** `withCompactShellStreamItemWire` (`packages/contracts/src/orchestrationV2ShellWire.ts:10-120`), `withRecordIdTable` (`packages/contracts/src/orchestrationV2IdTable.ts:4-120`), and compact `subscribeServerConfig` (`compactSnapshot`, `settingsPatched`, `providerStatusDeltas`, `checkStampDeltas`) only activate when the client explicitly sets opt-in boolean flags in the subscription request payload (`compactShell`, `compactIds`, `acceptCompactIds`, `sparseSettings`, `modelCapabilityProfiles`, etc.). Omitting those flags guarantees standard uncompacted JSON matching the base schemas.

---

## 7. Permission & Guard Model

### 7.1 Scopes (`AuthEnvironmentScope`)

`packages/contracts/src/auth.ts:31-70` defines 18 scopes (17 grantable; `review:write` is retired and grants no RPC access):

- **Orchestration & Workspace:** `orchestration:read`, `orchestration:operate`, `filesystem:read`, `filesystem:write`, `source-control:write`
- **Terminals & Previews:** `terminal:read`, `terminal:operate`, `preview:operate`
- **Settings, Providers & Maintenance:** `settings:write`, `providers:manage`, `environment:maintain`, `diagnostics:read`
- **Access & T3 Connect Relay:** `access:read`, `access:write`, `relay:read`, `relay:write`, `relay:configure`
- **Default grants:**
  - `AuthStandardClientScopes` (16 scopes — all grantable except `relay:configure`; `packages/contracts/src/auth.ts:156-173`).
  - `AuthAdministrativeClientScopes` (all 17 grantable scopes — granted to `desktop-bootstrap` sessions; `packages/contracts/src/auth.ts:175-178`, `apps/server/src/auth/PairingGrantStore.ts:418,539`).

### 7.2 Client-Side Guard (`CLIENT_GUARDED_RPC_SCOPES`)

- Defined in `packages/contracts/src/clientRpcPermissions.ts:21-155` and invoked by `authorizeRequest` before transmitting an RPC in `packages/client-runtime/src/rpc/client.ts:207-230,243,292`.
- Purpose: fast UX gating and preventing unauthorized UI mutations before round-tripping; covers an incremental subset of sensitive mutating methods plus 5 payload-aware rules in `clientRpcRequiredScopes` (`packages/contracts/src/clientRpcPermissions.ts:123-155`):
  - `git.preparePullRequestThread` with `mode === "worktree" && threadId !== undefined` → `[source-control:write, orchestration:operate]`
  - `git.runStackedAction` with `threadId !== undefined && action in ["create_pr", "commit_push_pr"]` → `[source-control:write, orchestration:read]`
  - `peerLinks.pairLink` → `[access:write, ...mcpClientScopes(input.access)]`
  - `guestShare.create` → `[access:write, orchestration:read]`
  - `server.checkSecretSource` → `[settings:write, providers:manage]`
- Clients check permissions via `sessionGrantsScope(session, scope)` (`packages/contracts/src/auth.ts:133-143`), preferring `session.permissions` when present and falling back to legacy parent scopes (`legacyParents`, `packages/contracts/src/auth.ts:103-113`) only for older servers.

### 7.3 Authoritative Server Enforcement (`RpcScopeAuthorization`)

Every RPC in `WsRpcGroup` passes through `RpcScopeAuthorization` middleware (`packages/contracts/src/rpc.ts:2685-2688,2965`), implemented in `apps/server/src/auth/RpcAuthorization.ts:45-401`:

1. **Exhaustive static map (`RPC_REQUIRED_SCOPES`, `apps/server/src/auth/RpcAuthorization.ts:45-268`):** Spreads `CLIENT_GUARDED_RPC_SCOPES` and statically maps **every single one of the 274 methods** in `WsRpcGroup` (`satisfies Readonly<Record<WsRpcMethod, AuthEnvironmentScope>>`). Any undeclared method throws (`apps/server/src/auth/RpcAuthorization.ts:270-279`).
2. **Additional server-enforced payload-dependent checks (`requiredScopesForRpcCall`, `apps/server/src/auth/RpcAuthorization.ts:333-377`):**
   - `server.retryResourceTelemetry` → `[environment:maintain, diagnostics:read]`
   - `assets.createUrl` → `filesystem:read` for `workspace-file` / `media-file` / `draft-workspace-file` / `native-app-icon` (`app-path`), else `orchestration:read`
   - `server.updateSettings` → dynamic scopes from `requiredScopesForServerSettingsPatch` (e.g., project scripts require `orchestration:operate`; secret references or `providerInstanceMutation` require `providers:manage`)
   - `device.simlockIdentity`, `device.easAccount`, `server.listTextGeneratorModels` when payload contains a secret reference → `[settings:write, providers:manage]`
   - `secrets.answerRequest` with `answer.type === "reference"` → `[orchestration:operate, providers:manage]`
   - `projects.mutate` → `requiredScopesForProjectMutation` (project scripts require `orchestration:operate`)
   - `orchestration.launchThread` / `orchestration.dispatchCommand` sending a provider sign-out prompt → appends `providers:manage` (`apps/server/src/auth/RpcAuthorization.ts:311-331,374-376`)
   - Handler-level check in `device.list` (`requiredScopeForDeviceList`, `apps/server/src/auth/RpcAuthorization.ts:398-401`): `retryHostId` or `updateTool` requires `orchestration:operate` instead of `orchestration:read`.
3. **Rejection:** Fails the request with typed `EnvironmentAuthorizationError` (see §5.3) carrying both legacy `requiredScope` and exact `requiredPermission` (`authScopeRequiredResponse`, `packages/contracts/src/auth.ts:116-124`).

---

## 8. Minimal Worked Example

Annotated end-to-end sequence for a native Rust client connecting to a local server (`http://127.0.0.1:3773`) with `desktop-bootstrap` or an unbound pairing code, using direct `Authorization: Bearer` headers (no `wsTicket` round trip), default `ackWindow=1` (omitted), and unsplit frames (`frameParts` omitted).

### Step 1 — Discover Environment (`HTTP`)

```http
GET /.well-known/t3/environment HTTP/1.1
Host: 127.0.0.1:3773
```

```http
HTTP/1.1 200 OK
Content-Type: application/json

{
  "environmentId": "env_01JEXAMPLE",
  "label": "MacBook Pro",
  "platform": { "os": "darwin", "arch": "arm64" },
  "serverVersion": "0.x.y",
  "orchestrationProtocolVersion": 2,
  "capabilities": { "repositoryIdentity": true, "wsAckWindow": 4 }
}
```

Verify `orchestrationProtocolVersion === 2` (`packages/client-runtime/src/connection/compatibility.ts:14-36`). For desktop bootstrap, independently verify child readiness as in §2.2 before step 2.

### Step 2 — Exchange Bootstrap Credential for Bearer Access Token (`HTTP`)

```http
POST /oauth/token HTTP/1.1
Host: 127.0.0.1:3773
Content-Type: application/x-www-form-urlencoded

grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange&subject_token=<desktop-hmac-or-pairing-code>&subject_token_type=urn%3At3%3Aparams%3Aoauth%3Atoken-type%3Aenvironment-bootstrap&requested_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token&client_label=T3+GPUI&client_device_type=desktop&client_os=macOS
```

```http
HTTP/1.1 200 OK
Cache-Control: no-store
Content-Type: application/json

{
  "access_token": "eyJ2IjoyLCJraW5kIjoic2Vzc2lvbiIs...signature",
  "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
  "token_type": "Bearer",
  "expires_in": 2592000,
  "scope": "orchestration:read orchestration:operate ... relay:configure"
}
```

### Step 3 — Upgrade WebSocket (`HTTP 101`)

```http
GET /ws?orchestrationProtocol=2&clientSurface=desktop&clientDeviceType=desktop&clientOs=macOS HTTP/1.1
Host: 127.0.0.1:3773
Upgrade: websocket
Connection: Upgrade
Authorization: Bearer eyJ2IjoyLCJraW5kIjoic2Vzc2lvbiIs...signature
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==
Sec-WebSocket-Version: 13
```

```http
HTTP/1.1 101 Switching Protocols
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=
```

_(No `Sec-WebSocket-Protocol`. No `Sec-WebSocket-Extensions` if `subject === "desktop-bootstrap"`.)_

### Step 4 — Unary Call (`server.probe`, `id: 0`)

- **Client → Server (text frame):**
  ```json
  { "_tag": "Request", "id": 0, "tag": "server.probe", "payload": {}, "headers": [] }
  ```
- **Server → Client (text frame):**
  ```json
  {
    "_tag": "Exit",
    "requestId": 0,
    "exit": { "_tag": "Success", "value": { "serverTime": "2026-12-10T20:01:24.123Z" } }
  }
  ```

### Step 5 — Stream Subscription (`subscribeServerLifecycle`, `id: 1`) + `Ack`

- **Client → Server (text frame):**
  ```json
  { "_tag": "Request", "id": 1, "tag": "subscribeServerLifecycle", "payload": {}, "headers": [] }
  ```
- **Server → Client (text frame — initial chunk):**
  ```json
  {
    "_tag": "Chunk",
    "requestId": 1,
    "values": [
      {
        "version": 1,
        "sequence": 1,
        "type": "welcome",
        "payload": {
          "environment": {
            "environmentId": "env_01JEXAMPLE",
            "label": "MacBook Pro",
            "platform": { "os": "darwin", "arch": "arm64" },
            "serverVersion": "0.x.y",
            "orchestrationProtocolVersion": 2,
            "capabilities": { "repositoryIdentity": true, "wsAckWindow": 4 }
          },
          "cwd": "/tmp/example",
          "projectName": "example"
        }
      },
      {
        "version": 1,
        "sequence": 2,
        "type": "ready",
        "payload": {
          "at": "2026-12-10T20:01:20.000Z",
          "environment": {
            "environmentId": "env_01JEXAMPLE",
            "label": "MacBook Pro",
            "platform": { "os": "darwin", "arch": "arm64" },
            "serverVersion": "0.x.y",
            "orchestrationProtocolVersion": 2,
            "capabilities": { "repositoryIdentity": true, "wsAckWindow": 4 }
          }
        }
      }
    ]
  }
  ```
- **Client → Server (text frame — acknowledge chunk so server can deliver future chunks):**
  ```json
  { "_tag": "Ack", "requestId": 1 }
  ```
  _(If the client had connected with `?ackWindow=4` and `capabilities.wsAckWindow >= 4`, it would instead send one `Ack` every 4 chunks for non-terminal streams, and still 1-for-1 for `terminal.attach` / `terminal.observe`.)_

### Step 6 — Cancel Stream (`Interrupt`)

- **Client → Server (text frame):**
  ```json
  { "_tag": "Interrupt", "requestId": 1 }
  ```
- **Server → Client (text frame — terminal exit):**
  ```json
  {
    "_tag": "Exit",
    "requestId": 1,
    "exit": { "_tag": "Failure", "cause": [{ "_tag": "Interrupt", "fiberId": 14 }] }
  }
  ```
  _(Note: `fiberId` may be a positive integer or `null`.)_

### Step 7 — Keepalive (`Ping` / `Pong`)

- **Client → Server (after 5s idle):** `{"_tag":"Ping"}`
- **Server → Client (immediate reply, and unsolicited every 20s idle):** `{"_tag":"Pong"}`

---

## 9. Open Questions & Gaps for a Non-TS (Rust GPUI) Client

No server changes are required to speak the core RPC protocol today, but the following gaps/quirks should be tracked during GPUI implementation:

1. **No machine-readable RPC schema artifact (OpenRPC / JSON Schema export):**
   Although Effect 4.2.0 includes `effect/rpc/OpenRpc` (`.repos/effect/packages/effect/src/rpc/OpenRpc.ts`), `packages/contracts` does not emit a generated JSON Schema or OpenRPC spec for the 274 `WsRpcGroup` methods. Keeping Rust `serde` types in sync with `packages/contracts/src/*.ts` will either require manual maintenance or adding a build-time TS generator script (e.g., walking `WsRpcGroup` with `Schema.toJsonSchemaDocument`).
2. **TS-only opt-in wire compaction transforms & shared default digests:**
   Opt-in bandwidth/memory optimizations (`compactShell`, `compactIds`, `acceptCompactIds`, `acceptDedupedBodies`, `acceptTextDeltas`, `sparseSettings`, `keybindingsOverridesOnly`, `modelCapabilityProfiles`) rely on TS-coded transforms (`packages/contracts/src/orchestrationV2ShellWire.ts`, `orchestrationV2IdTable.ts`) and compiled default digests (`KEYBINDINGS_DEFAULTS_DIGEST`, `SERVER_SETTINGS_DEFAULTS_DIGEST`). A v0 Rust client can omit all of them to get plain JSON, at higher bandwidth cost; adopting them later requires porting the exact transforms and exporting/syncing the digests.
3. **Desktop-host private POSIX FD side-channels (`DesktopBackendBootstrap`):**
   Electron passes optional extra FDs in `DesktopBackendBootstrap` (`packages/contracts/src/desktopBootstrap.ts:29-35`): `desktopTelemetryFd`/`desktopTelemetryControlFd` (FDs 4/5), `desktopBrowserFd`/`desktopBrowserControlFd` (FDs 6/7), and `desktopAppUpdate: true`. GPUI can omit these if it uses the launch readiness proof in §2.2 and does not need embedded browser automation, desktop-managed self-update, or host resource telemetry.
4. **Forced `permessage-deflate` disablement for `desktop-bootstrap`:**
   `apps/server/src/ws.ts:4770-4774` deletes `sec-websocket-extensions` for every `session.subject === "desktop-bootstrap"` upgrade. This is benign on loopback, but if GPUI connects to a WSL backend with `desktop-bootstrap`, WS compression stays off (HTTP gzip snapshots remain compressed).
5. **Non-WS HTTP & Media side-channels:**
   Large snapshots (`/api/orchestration/shell`, `/api/orchestration/threads/:threadId/*`), attachment uploads (`attachments.createUploadUrl`), signed workspace/media files (`assets.createUrl`), PR diffs (`/api/pull-requests/diff`), voice synthesis/transcription (`/api/voice/*`), and preview/device streams are HTTP/media routes (`packages/contracts/src/environmentHttp.ts`), not WS RPCs. GPUI needs an HTTP client sharing the same Bearer/DPoP credentials and sending `x-t3-orchestration-protocol: 2` on orchestration HTTP routes.
6. **`ClientSurface` analytics enum lacks a GPUI-specific value:**
   `packages/contracts/src/baseSchemas.ts:346` restricts `clientSurface` to `"web" | "desktop" | "mobile" | "cli"`. GPUI should report `clientSurface=desktop` (and optionally tag `clientAppVersion`) unless a future server change distinguishes Electron vs. GPUI.
7. **`Schema.Number` non-finite strings & `Schema.optional` vs. `Schema.optionalKey`:**
   Under `toCodecJson`, unconstrained `Schema.Number` can serialize `"NaN"`, `"Infinity"`, or `"-Infinity"` as JSON strings (`.repos/effect/packages/effect/src/SchemaAST.ts:1995-2003,4302-4308`). Model nullable patch fields with a tri-state type: `Absent` omits the key (leave alone), `Null` writes JSON `null` (reset), and `Value(T)` sets the value. Skip only `Absent`, not every Rust `None`. For example, the settings picker sends `environmentIcon: null` to restore the detected icon; `{}` leaves the override unchanged (`packages/contracts/src/settings.ts:2298`, `apps/web/src/components/settings/EnvironmentIconPicker.tsx:73-78`).
8. **`RequestId` wire type (`string | number`):**
   Use one ID family per connection (prefer integers). Preserve the original JSON type for correlation and control messages; Effect does not coerce IDs. Only the window bookkeeping stringifies keys (`.repos/effect/packages/effect/src/rpc/RpcMessage.ts:47-56`, `apps/server/src/terminal/OutputProtocol.ts:112-122,137-140`).
9. **Live verification coverage:**
   The [isolated loopback probe](./wire-protocol-probe.md) exercises launch proof, protocol rejection, desktop Bearer exchange, direct and ticket upgrades, unary and streaming frames, cancellation, a request-scoped defect, and liveness. DPoP, WSL, reconnect, and snapshot/replay rules here are source-derived, not end-to-end results from that probe.
