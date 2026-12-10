# Verify the native-client wire protocol on loopback

Run the block from the repository root with dependencies installed (`vp i`) and the Node version in `package.json`. It launches one disposable desktop-mode server and talks to it without an Effect client. It passes **`--base-dir` explicitly**: an inherited `T3CODE_HOME` wins over `bootstrap.t3Home` (`apps/server/src/cli/config.ts:251-253,332-346`). Never use `~/.t3/userdata`. Only the child handle captured at spawn is signalled. The temporary directory is private and retained for inspecting the server log.

Electron waits for `serverReady` on the local child's control FD. This probe instead uses the WSL/no-control-FD variant: prove possession of a fresh per-launch readiness secret before sending **any** bootstrap credential over HTTP. A 200 descriptor on a fixed port is not launch proof. The bootstrap envelope contains the current HMAC-derived `desktopBootstrapToken`, not a random fallback (`apps/desktop/src/backend/DesktopBackendManager.ts:556-562,640-655`, `apps/desktop/src/backend/DesktopBackendConfiguration.ts:818-839`, `apps/desktop/src/backend/DesktopLocalEnvironmentAuth.ts:84-110`, `packages/shared/src/desktopBootstrapToken.ts:15-33`).

```bash
node --input-type=module <<'JS'
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHmac, randomBytes, randomInt, timingSafeEqual } from "node:crypto";
import { once, on } from "node:events";
import { closeSync, mkdtempSync, openSync } from "node:fs";
import { get } from "node:http";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const home = mkdtempSync(join(process.env.TMPDIR || "/tmp", "t3-wire-probe."));
const port = randomInt(49152, 65536);
const base = `http://127.0.0.1:${port}`;
const socketUrl = `ws://127.0.0.1:${port}/ws?orchestrationProtocol=2`;
const secret = () => randomBytes(32).toString("hex");
const bootstrap = secret(), readiness = secret();
const hmac = (key, text) => createHmac("sha256", key).update(text).digest("hex");
const token = () => hmac(bootstrap, `t3-desktop-bootstrap:${Math.floor(Date.now() / 43_200_000)}`);
const log = openSync(join(home, "server.log"), "wx", 0o600);
const child = spawn(process.execPath, [
  resolve("apps/server/src/bin.ts"), "--base-dir", home, "--bootstrap-fd", "3",
], {
  cwd: home, env: { HOME: home, PATH: process.env.PATH, T3CODE_TELEMETRY_ENABLED: "false" },
  stdio: ["ignore", log, log, "pipe"],
});
closeSync(log);
console.log("Isolated home:", home, "child PID:", child.pid);
const stop = () => {
  if (child.pid && child.exitCode === null && child.signalCode === null) child.kill();
};
process.once("exit", stop);
process.once("SIGINT", () => process.exit(130));
process.once("SIGTERM", () => process.exit(143));
const lost = new AbortController();
child.once("error", (e) => lost.abort(e));
child.once("exit", (code, signal) => lost.abort(new Error(`child exited: ${code ?? signal}`)));
child.stdio[3].on("error", (e) => lost.abort(e));
child.stdio[3].end(JSON.stringify({
  mode: "desktop", noBrowser: true, port, host: "127.0.0.1", t3Home: home,
  desktopBootstrapSecret: bootstrap, desktopBootstrapToken: token(), desktopReadinessSecret: readiness,
  tailscaleServeEnabled: false, tailscaleServePort: 443,
}) + "\n");
const deadline = (ms) => AbortSignal.any([lost.signal, AbortSignal.timeout(ms)]);
const json = async (path, options = {}) => {
  const r = await fetch(base + path, { ...options, redirect: "error", signal: deadline(5000) });
  assert.equal(r.status, 200, `${path}: HTTP ${r.status}`);
  return r.json();
};

async function awaitLaunch() {
  const signal = deadline(30_000);
  while (true) {
    signal.throwIfAborted();
    const challenge = randomBytes(16).toString("hex");
    let response;
    try {
      response = await fetch(`${base}/.well-known/t3/desktop-readiness?challenge=${challenge}`,
        { signal, redirect: "error" });
    } catch (e) {
      if (e.cause?.code !== "ECONNREFUSED") throw e;
      await sleep(100, undefined, { signal });
      continue;
    }
    if (response.status === 503) { // Defensive: tolerate a transient 503 (static/dev fallback, apps/server/src/http.ts:916-921); any other status fails closed.
      await response.body?.cancel();
      await sleep(250, undefined, { signal });
      continue;
    }
    assert.equal(response.status, 200, "unexpected listener; no credential sent");
    const actual = Buffer.from((await response.text()).trim());
    const expected = Buffer.from(hmac(readiness, `t3-desktop-readiness:${challenge}`));
    assert.ok(actual.length === expected.length && timingSafeEqual(actual, expected),
      "wrong launch proof; no credential sent");
    return;
  }
}

async function check426() {
  // A real upgrade attempt, deliberately missing orchestrationProtocol.
  const req = get(base + "/ws", { signal: deadline(5000), headers: {
    Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13",
    "Sec-WebSocket-Key": randomBytes(16).toString("base64"),
  } });
  req.once("upgrade", (_, socket) => { socket.destroy(); req.destroy(new Error("unexpected 101")); });
  const [r] = await once(req, "response", { signal: deadline(5000) });
  assert.equal(r.statusCode, 426);
  let body = "";
  for await (const part of r) body += part;
  const error = JSON.parse(body);
  assert.equal(error.code, "orchestration_protocol_incompatible");
  assert.equal(error.orchestrationProtocolVersion, 2);
}

const sockets = [];
async function connect(url, options) {
  const ws = new WebSocket(url, options); // Node's WebSocketInit supports upgrade headers.
  sockets.push(ws);
  const closed = new AbortController();
  ws.addEventListener("error", () => closed.abort(new Error("socket error")));
  ws.addEventListener("close", () => closed.abort(new Error("socket closed")));
  const until = (ms) => AbortSignal.any([deadline(ms), closed.signal]);
  // Register once, before open or send: no frames fall between one-shot listeners.
  const frames = on(ws, "message", { signal: until(30_000) });
  await once(ws, "open", { signal: until(5000) });
  const send = (m) => ws.send(JSON.stringify(m));
  const request = (id, tag, payload = {}) => send({ _tag: "Request", id, tag, payload, headers: [] });
  async function receive(tag, id) {
    const signal = until(5000);
    const read = async () => {
      while (true) {
        const { done, value } = await frames.next();
        if (done) throw new Error("stream ended");
        const m = JSON.parse(value[0].data);
        if (m._tag === "Defect") throw new Error("connection-level defect");
        if (m._tag === "Chunk") send({ _tag: "Ack", requestId: m.requestId }); // once per Chunk
        if (m._tag === tag && m.requestId === id) return m;
        if (m._tag === "Pong" || m._tag === "Chunk") continue;
        throw new Error(`unexpected ${m._tag} for ${m.requestId}; wanted ${tag} for ${id}`);
      }
    };
    // A timeout fails this probe; never reuse a reader whose wait timed out.
    signal.throwIfAborted();
    return Promise.race([read(), once(signal, "abort").then(() => { throw signal.reason; })]);
  }
  return { request, receive, send };
}

try {
  await awaitLaunch();
  const desc = await json("/.well-known/t3/environment");
  assert.equal(desc.orchestrationProtocolVersion, 2);
  assert.equal(desc.capabilities.wsAckWindow, 4);
  await check426();
  const auth = await json("/oauth/token", { method: "POST", body: new URLSearchParams({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: token(), subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token", client_label: "GPUI probe",
  }) });
  assert.equal(auth.token_type, "Bearer");
  assert.ok(auth.access_token);
  const headers = { Authorization: `Bearer ${auth.access_token}` };
  const direct = await connect(socketUrl, { headers }); // no wsTicket, no cookie
  direct.request(0, "server.probe");
  const probe = (await direct.receive("Exit", 0)).exit;
  assert.equal(probe._tag, "Success");
  assert.equal(typeof probe.value.serverTime, "string");

  const { ticket } = await json("/api/auth/websocket-ticket/rpc", { method: "POST", headers });
  assert.ok(ticket);
  const rpc = await connect(`${socketUrl}&wsTicket=${encodeURIComponent(ticket)}`);
  rpc.request(1, "subscribeServerLifecycle");
  const seen = new Set();
  while (!seen.has("welcome") || !seen.has("ready")) {
    const { values } = await rpc.receive("Chunk", 1);
    assert.ok(Array.isArray(values) && values.length);
    for (const item of values) seen.add(item.type);
  }
  rpc.send({ _tag: "Interrupt", requestId: 1 });
  const exit = (await rpc.receive("Exit", 1)).exit; // live stream's one terminal outcome
  assert.equal(exit._tag, "Failure");
  assert.ok(exit.cause.some((r) => r._tag === "Interrupt"));
  rpc.request(2, "orchestration.getThreadProjection"); // missing threadId
  const bad = (await rpc.receive("Exit", 2)).exit;
  assert.equal(bad._tag, "Failure");
  assert.ok(bad.cause.some((r) => r._tag === "Die" && typeof r.defect === "string"));
  rpc.send({ _tag: "Ping" });
  await rpc.receive("Pong", undefined);
  lost.signal.throwIfAborted();
  console.log("PASS: launch proof, discovery, 426, direct Bearer RPC, ticket RPC, lifecycle/Ack, Interrupt, Die, Pong");
} finally {
  for (const ws of sockets) ws.close();
  stop();
}
JS
```

Success is the final `PASS` line and exit status zero. A child exit, failed proof, timeout, unexpected HTTP status, or mismatched terminal response fails the run. `welcome` and `ready` can share one Chunk. Pongs have no request ID: the probe checks liveness, not that a particular Pong was caused by its Ping. This run exercises desktop Bearer auth, not DPoP pairing/renewal, reconnect replay, or metadata-only snapshots.
