# Wire Protocol Live Verification Probe (Isolated `$TMPDIR` Home)

This runbook verifies the worked example in [wire-protocol.md](./wire-protocol.md) against a real local T3 Code server **without touching `~/.t3/userdata`**.

> **Safety rule:** Always pass an isolated `--base-dir` under `$TMPDIR` (never `~/.t3/userdata`), capture the spawned server PID explicitly, and kill only that PID when done.

## 1. Start an Isolated Server in Desktop-Bootstrap Mode

Using a fresh temporary directory and a known `desktopBootstrapSecret` over FD 3 (matching `apps/desktop/src/backend/DesktopBackendConfiguration.ts:544-591` and `apps/server/src/bootstrap.ts:74-146`):

```bash
set -euo pipefail
PROBE_HOME="$(mktemp -d "${TMPDIR:-/tmp}/t3-wire-probe.XXXXXX")"
PROBE_PORT=13773
BOOTSTRAP_SECRET="probe-secret-$(openssl rand -hex 16)"
BOOTSTRAP_TOKEN="probe-fallback-$(openssl rand -hex 16)"

BOOTSTRAP_JSON=$(cat <<EOF
{"mode":"desktop","noBrowser":true,"port":${PROBE_PORT},"t3Home":"${PROBE_HOME}","host":"127.0.0.1","desktopBootstrapToken":"${BOOTSTRAP_TOKEN}","desktopBootstrapSecret":"${BOOTSTRAP_SECRET}","tailscaleServeEnabled":false,"tailscaleServePort":443}
EOF
)

# Launch server with bootstrap JSON delivered on FD 3
node apps/server/src/bin.ts --bootstrap-fd 3 3<<<"${BOOTSTRAP_JSON}" &
SERVER_PID=$!
trap 'kill "${SERVER_PID}" 2>/dev/null || true; rm -rf "${PROBE_HOME}"' EXIT
```

Wait until `GET /.well-known/t3/environment` responds `200`:

```bash
for _ in $(seq 1 30); do
  if curl -sf "http://127.0.0.1:${PROBE_PORT}/.well-known/t3/environment" > /dev/null; then
    break
  fi
  sleep 0.5
done
```

## 2. Run the Node Wire Probe (HTTP Auth + Raw WebSocket Frames)

Save or pipe the following script from `apps/server` (so Node's built-in `WebSocket` and `crypto` are available — zero external dependencies):

```js
// Run with: PROBE_PORT=13773 BOOTSTRAP_SECRET="..." node probe.mjs
import crypto from "node:crypto";

const port = process.env.PROBE_PORT ?? "13773";
const secret = process.env.BOOTSTRAP_SECRET;
if (!secret) throw new Error("Set BOOTSTRAP_SECRET");

const base = `http://127.0.0.1:${port}`;

// 1. Discovery
const desc = await fetch(`${base}/.well-known/t3/environment`).then((r) => r.json());
console.log("1. descriptor:", {
  environmentId: desc.environmentId,
  orchestrationProtocolVersion: desc.orchestrationProtocolVersion,
  wsAckWindow: desc.capabilities?.wsAckWindow,
});

// 2. Derive rotating desktop bootstrap token (12-hour HMAC window)
const windowIdx = Math.floor(Date.now() / (12 * 60 * 60 * 1000));
const derived = crypto
  .createHmac("sha256", Buffer.from(secret, "utf8"))
  .update(`t3-desktop-bootstrap:${windowIdx}`, "utf8")
  .digest("hex");

// 3. Exchange for Bearer access token at POST /oauth/token
const form = new URLSearchParams({
  grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
  subject_token: derived,
  subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
  requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
  client_label: "T3 Wire Probe",
  client_device_type: "desktop",
  client_os: "macOS",
});
const tokenRes = await fetch(`${base}/oauth/token`, {
  method: "POST",
  headers: { "content-type": "application/x-www-form-urlencoded" },
  body: form,
}).then((r) => r.json());
console.log("2. token_type:", tokenRes.token_type, "expires_in:", tokenRes.expires_in);

// 4. Mint a short-lived wsTicket (since standard WHATWG WebSocket cannot set Authorization headers;
//    a Rust tungstenite/tokio-tungstenite client can instead pass Authorization: Bearer directly!)
const ticketRes = await fetch(`${base}/api/auth/websocket-ticket/rpc`, {
  method: "POST",
  headers: { authorization: `Bearer ${tokenRes.access_token}` },
}).then((r) => r.json());
console.log("3. wsTicket minted, expiresAt:", ticketRes.expiresAt);

// 5. Connect /ws with orchestrationProtocol=2 and wsTicket
const wsUrl = new URL(`ws://127.0.0.1:${port}/ws`);
wsUrl.searchParams.set("orchestrationProtocol", "2");
wsUrl.searchParams.set("wsTicket", ticketRes.ticket);
wsUrl.searchParams.set("clientSurface", "desktop");

const ws = new WebSocket(wsUrl);
const nextFrame = () =>
  new Promise((resolve) => ws.addEventListener("message", (e) => resolve(JSON.parse(e.data)), { once: true }));

await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", reject, { once: true });
});

// 6. Unary call: server.probe
ws.send(JSON.stringify({ _tag: "Request", id: 0, tag: "server.probe", payload: {}, headers: [] }));
console.log("4. server.probe exit:", await nextFrame());

// 7. Stream subscription: subscribeServerLifecycle -> Chunk -> Ack -> Interrupt -> Exit
ws.send(
  JSON.stringify({ _tag: "Request", id: 1, tag: "subscribeServerLifecycle", payload: {}, headers: [] }),
);
const chunk = await nextFrame();
console.log("5. subscribeServerLifecycle chunk:", chunk._tag, "values:", chunk.values?.length);
ws.send(JSON.stringify({ _tag: "Ack", requestId: 1 }));

ws.send(JSON.stringify({ _tag: "Interrupt", requestId: 1 }));
console.log("6. interrupt exit:", await nextFrame());

// 8. Ping -> Pong
ws.send(JSON.stringify({ _tag: "Ping" }));
console.log("7. ping reply:", await nextFrame());

// 9. Negative check: payload schema decode failure (missing required threadId -> Exit Failure Die)
ws.send(
  JSON.stringify({
    _tag: "Request",
    id: 2,
    tag: "orchestration.getThreadProjection",
    payload: {},
    headers: [],
  }),
);
console.log("8. schema decode error exit:", await nextFrame());

ws.close();
```

## 3. Expected Observations to Confirm

1. `/.well-known/t3/environment` returns `orchestrationProtocolVersion: 2` and `capabilities.wsAckWindow: 4`.
2. Connecting to `/ws` *without* `orchestrationProtocol=2` returns HTTP `426` with `code: "orchestration_protocol_incompatible"`.
3. `server.probe` returns `{"_tag":"Exit","requestId":0,"exit":{"_tag":"Success","value":{"serverTime":"..."}}}`.
4. `subscribeServerLifecycle` delivers a `Chunk` with `values` containing `welcome` (and `ready` once startup finishes); sending `Interrupt` returns `Exit` with `cause: [{"_tag":"Interrupt","fiberId":...}]`.
5. `{"_tag":"Ping"}` returns `{"_tag":"Pong"}`.
6. Omitting required `threadId` on `orchestration.getThreadProjection` returns a per-request `Exit` `Failure` with a `Die` reason containing the formatted schema issue string (socket stays open).
7. A native Rust client (`tokio-tungstenite`) can skip Step 4 (`wsTicket`) entirely by sending `Authorization: Bearer <access_token>` directly on the `GET /ws?orchestrationProtocol=2` HTTP upgrade request.
