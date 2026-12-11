// Message framing and driver flow against a fake control-socket server (no GPUI app needed).
//   node --test apps/desktop-gpui/bench/test/gpui-driver.test.mjs
import * as NodeAssert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeTest from "node:test";

import { ControlClient, ControlError, LineSplitter } from "../lib/control-client.mjs";
import { createDriver, preflight } from "../drivers/gpui.mjs";

const { after, describe, it } = NodeTest;
const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3gp-"));
after(() => NodeFS.rmSync(tmp, { recursive: true, force: true }));
// The driver's preflight requires the built server, which a test checkout need not have.
const repoRoot = NodePath.join(tmp, "repo");
NodeFS.mkdirSync(NodePath.join(repoRoot, "apps/server/dist"), { recursive: true });
NodeFS.writeFileSync(NodePath.join(repoRoot, "apps/server/dist/bin.mjs"), "");

const hello = { event: "hello", protocol: 1, app: "fake", version: "0", build: "test", pid: 1 };

/** Starts a fake server; `onLine(socket, message)` answers requests. */
const fakeServer = async (name, onConnect, onLine) => {
  const path = NodePath.join(tmp, `${name}.sock`);
  const server = NodeNet.createServer((socket) => {
    socket.setEncoding("utf8");
    onConnect?.(socket);
    const splitter = new LineSplitter();
    socket.on("data", (chunk) => {
      for (const line of splitter.push(chunk)) onLine(socket, JSON.parse(line));
    });
    socket.on("error", () => {});
  });
  await new Promise((resolve) => server.listen(path, resolve));
  return { path, close: () => server.close() };
};
const send = (socket, message) => socket.write(`${JSON.stringify(message)}\n`);

describe("LineSplitter", () => {
  it("joins a line split across chunks and splits several lines in one chunk", () => {
    const splitter = new LineSplitter();
    NodeAssert.deepEqual(splitter.push('{"a":'), []);
    NodeAssert.deepEqual(splitter.push('1}\n{"b":2}\n{"c"'), ['{"a":1}', '{"b":2}']);
    NodeAssert.deepEqual(splitter.push(":3}\n"), ['{"c":3}']);
  });

  it("keeps multi-byte characters intact and ignores empty lines", () => {
    const splitter = new LineSplitter();
    NodeAssert.deepEqual(splitter.push('{"t":"héllo → 日本"}\n\n'), ['{"t":"héllo → 日本"}']);
  });
});

describe("ControlClient framing", () => {
  it("requires hello, then matches out-of-order responses to their ids", async () => {
    const server = await fakeServer(
      "order",
      (socket) => send(socket, hello),
      (socket, message) => {
        if (message.cmd === "slow") {
          setTimeout(
            () => send(socket, { id: message.id, ok: true, result: { which: "slow" } }),
            40,
          );
        } else {
          send(socket, { id: message.id, ok: true, result: { which: "fast" } });
        }
      },
    );
    const client = await ControlClient.connect(server.path);
    NodeAssert.equal(client.hello.protocol, 1);
    const slow = client.request("slow");
    const fast = client.request("fast");
    NodeAssert.deepEqual(await fast, { which: "fast" });
    NodeAssert.deepEqual(await slow, { which: "slow" });
    client.close();
    server.close();
  });

  it("reassembles a response written in pieces, and two responses in one write", async () => {
    const server = await fakeServer(
      "pieces",
      (socket) => send(socket, hello),
      (socket, message) => {
        const body = `${JSON.stringify({ id: message.id, ok: true, result: { text: "é".repeat(50) } })}\n`;
        if (message.cmd === "split") {
          const buffer = Buffer.from(body);
          socket.write(buffer.subarray(0, 7));
          setTimeout(() => socket.write(buffer.subarray(7)), 20);
        } else {
          socket.write(body + `${JSON.stringify({ id: 999, ok: true, result: {} })}\n`);
        }
      },
    );
    const client = await ControlClient.connect(server.path);
    NodeAssert.equal((await client.request("split")).text, "é".repeat(50));
    NodeAssert.equal((await client.request("joined")).text, "é".repeat(50));
    client.close();
    server.close();
  });

  it("turns an error response into a ControlError with code and details", async () => {
    const server = await fakeServer(
      "error",
      (socket) => send(socket, hello),
      (socket, message) =>
        send(socket, {
          id: message.id,
          ok: false,
          error: { code: "not_found", message: "no node", details: { id: "x" } },
        }),
    );
    const client = await ControlClient.connect(server.path);
    await NodeAssert.rejects(client.request("act", { target: "x" }), (error) => {
      NodeAssert.ok(error instanceof ControlError);
      NodeAssert.equal(error.code, "not_found");
      NodeAssert.deepEqual(error.details, { id: "x" });
      return true;
    });
    client.close();
    server.close();
  });

  it("writes one JSON line per request", async () => {
    const lines = [];
    const server = await fakeServer(
      "wire",
      (socket) => send(socket, hello),
      (socket, message) => {
        lines.push(message);
        send(socket, { id: message.id, ok: true, result: {} });
      },
    );
    const client = await ControlClient.connect(server.path);
    await client.request("ping");
    await client.request("tree", { root: "timeline", depth: 0 });
    NodeAssert.deepEqual(lines, [
      { id: 1, cmd: "ping" },
      { id: 2, cmd: "tree", params: { root: "timeline", depth: 0 } },
    ]);
    client.close();
    server.close();
  });

  it("rejects an unknown protocol version and rejects pending requests when the server closes", async () => {
    const bad = await fakeServer(
      "badproto",
      (socket) => send(socket, { ...hello, protocol: 2 }),
      () => {},
    );
    await NodeAssert.rejects(ControlClient.connect(bad.path), /protocol 2/);
    bad.close();

    const dropping = await fakeServer(
      "drop",
      (socket) => send(socket, hello),
      (socket) => socket.destroy(),
    );
    const client = await ControlClient.connect(dropping.path);
    await NodeAssert.rejects(client.request("ping"), /closed/);
    dropping.close();
  });

  it("fails fast when the server never says hello", async () => {
    const silent = await fakeServer("silent", undefined, () => {});
    await NodeAssert.rejects(
      ControlClient.connect(silent.path, { helloTimeoutMs: 100 }),
      /no hello/,
    );
    silent.close();
  });
});

// A stand-in app: a shell script that execs node on a fake that serves the protocol on the
// socket named by T3_GPUI_CONTROL_SOCKET.
const writeFakeApp = (dir, { serve = true, frameWorkMethod } = {}) => {
  const script = NodePath.join(dir, "fake-app.mjs");
  NodeFS.writeFileSync(
    script,
    `
import * as Net from "node:net";
process.umask(0o177);
const path = process.env.T3_GPUI_CONTROL_SOCKET;
if (process.env.T3_GPUI_WINDOW_SIZE !== "1100x780") throw new Error("viewport not requested");
const state = { offsetY: 18000, contentHeight: 19000, viewportHeight: 640, mounted: false };
const scrollState = () => ({ ...state, atStart: false, atEnd: state.offsetY + state.viewportHeight >= state.contentHeight - 2 });
const handlers = {
  ready: () => ({ interactiveMs: 100, viewport: { width: 1100, height: 780, scaleFactor: 2 }, displayHz: 120, versions: { gpui: "fake" } }),
  tree: (p) => p.root === "thread-list"
    ? { root: { id: "thread-list", children: [{ id: "thread-row:t1" }] } }
    : { root: { id: "timeline", scroll: state.mounted ? scrollState() : undefined } },
  act: () => { state.mounted = true; state.offsetY = state.contentHeight - state.viewportHeight; return { treeRevision: 1 }; },
  scroll: (p) => {
    const frames = 5;
    state.offsetY = Math.max(0, Math.min(state.contentHeight - state.viewportHeight, state.offsetY + p.distancePx));
    return { frameWorkMethod: ${JSON.stringify(frameWorkMethod)}, scrolledPx: Math.abs(p.distancePx), frames, frameWorkMs: [1, 2, 3, 4, 5], frameIntervalMs: [8, 8, 8, 8, 8], gpuTimeMs: [0.5, null, 0.5, 0.5, 0.5], contentHeightAfterPx: state.contentHeight };
  },
  type: (p) => ({ frameWorkMethod: ${JSON.stringify(frameWorkMethod)}, latenciesMs: Array.from(p.text, (_, i) => i === 1 ? 500 : 3), timedOut: [1] }),
};
const server = Net.createServer((socket) => {
  socket.setEncoding("utf8");
  socket.write(JSON.stringify({ event: "hello", protocol: 1, app: "fake", version: "0", build: "test", pid: process.pid }) + "\\n");
  let pending = "";
  socket.on("data", (chunk) => {
    pending += chunk;
    const lines = pending.split("\\n");
    pending = lines.pop();
    for (const line of lines) {
      const { id, cmd, params } = JSON.parse(line);
      const handler = handlers[cmd];
      socket.write(JSON.stringify(handler ? { id, ok: true, result: handler(params ?? {}) } : { id, ok: false, error: { code: "unknown_command", message: cmd } }) + "\\n");
    }
  });
});
${serve ? "server.listen(path);" : "setInterval(() => {}, 1000);"}
`,
  );
  const bin = NodePath.join(dir, "fake-gpui");
  NodeFS.writeFileSync(bin, `#!/bin/sh\nexec "${process.execPath}" "${script}" "$@"\n`);
  NodeFS.chmodSync(bin, 0o755);
  return bin;
};

describe("gpui driver", () => {
  it("refuses an unsafe socket parent or occupied path without unlinking anything", async () => {
    const dir = NodeFS.mkdtempSync(NodePath.join(tmp, "safe-"));
    const bin = writeFakeApp(dir);
    const launch = async (runDir) => {
      const driver = createDriver({ repoRoot, runDir, env: { ...process.env, T3_GPUI_BIN: bin } });
      try {
        await driver.launch();
      } finally {
        await driver.close();
      }
    };
    const file = NodePath.join(dir, "ctl.sock");
    NodeFS.writeFileSync(file, "keep");
    await NodeAssert.rejects(launch(dir), /socket path already exists/);
    NodeAssert.equal(NodeFS.readFileSync(file, "utf8"), "keep");
    NodeFS.chmodSync(dir, 0o770);
    await NodeAssert.rejects(launch(dir), /unsafe socket directory/);
    NodeFS.chmodSync(dir, 0o700);
    const link = NodePath.join(tmp, "dir-link");
    NodeFS.symlinkSync(dir, link);
    await NodeAssert.rejects(launch(link), /unsafe socket directory/);
  });

  it("fails fast with a clear message when the app binary is absent", () => {
    NodeAssert.throws(
      () => preflight({ repoRoot, env: { T3_GPUI_BIN: NodePath.join(tmp, "missing") } }),
      /GPUI app binary not found .*control-socket/,
    );
  });

  it("fails fast naming the build command when the built server is absent", () => {
    const dir = NodeFS.mkdtempSync(NodePath.join(tmp, "nodist-"));
    const bin = writeFakeApp(dir);
    NodeAssert.throws(
      () =>
        preflight({
          repoRoot: NodeFS.mkdtempSync(NodePath.join(tmp, "norepo-")),
          env: { T3_GPUI_BIN: bin },
        }),
      /Built server not found .*apps\/server\/dist\/bin\.mjs.*vp run --filter t3 build/,
    );
  });

  for (const frameWorkMethod of ["display-sync-off", undefined]) {
    it(`drives the whole contract with frameWorkMethod ${frameWorkMethod}`, async () => {
      const dir = NodeFS.mkdtempSync(NodePath.join(tmp, "app-"));
      const bin = writeFakeApp(dir, { frameWorkMethod });
      const runDir = NodeFS.mkdtempSync(NodePath.join(tmp, "run-"));
      const driver = createDriver({ repoRoot, runDir, env: { ...process.env, T3_GPUI_BIN: bin } });
      try {
        NodeAssert.ok(Number.isInteger(await driver.launch()));
        NodeAssert.ok((await driver.waitInteractive()) > 0);
        NodeAssert.equal(driver.interactiveMs, 100);
        NodeAssert.deepEqual(await driver.viewport(), {
          width: 1100,
          height: 780,
          devicePixelRatio: 2,
        });
        NodeAssert.equal(await driver.displayHz(), 120);
        NodeAssert.ok((await driver.openBigThread()) >= 0);
        const scroll = await driver.scroll({ durationMs: 300 });
        NodeAssert.equal(scroll.startedAtBottom, true);
        NodeAssert.equal(scroll.frameWorkMethod, frameWorkMethod ?? null);
        NodeAssert.ok(scroll.gestures >= 1);
        NodeAssert.equal(scroll.frameWorkMs.length, scroll.gestures * 5);
        NodeAssert.equal(scroll.frameIntervalMs.length, scroll.gestures * 5);
        NodeAssert.equal(scroll.gpuTimeMs.length, scroll.gestures * 4);
        // Three full gestures up, then a short one to the top (fewer than 6,000 px remained).
        NodeAssert.ok(scroll.scrolledPx > 6000 && scroll.scrolledPx <= scroll.gestures * 6000);
        const keys = await driver.typeKeys({ count: 10 });
        NodeAssert.equal(keys.latenciesMs.length, 10);
        NodeAssert.equal(keys.frameWorkMethod, frameWorkMethod ?? null);
        NodeAssert.deepEqual(keys.timedOut, [1]);
        NodeAssert.equal(driver.versions.gpui, "fake");
        NodeAssert.equal(driver.versions.protocol, 1);
      } finally {
        await driver.close();
      }
    });
  }

  it("reports an app that exits or never opens the socket, with its output", async () => {
    const dir = NodeFS.mkdtempSync(NodePath.join(tmp, "app-"));
    const bin = NodePath.join(dir, "dies");
    NodeFS.writeFileSync(bin, "#!/bin/sh\necho 'boom: no gpu' >&2\nexit 3\n");
    NodeFS.chmodSync(bin, 0o755);
    const runDir = NodeFS.mkdtempSync(NodePath.join(tmp, "run-"));
    const driver = createDriver({ repoRoot, runDir, env: { ...process.env, T3_GPUI_BIN: bin } });
    await driver.launch();
    await NodeAssert.rejects(
      driver.waitInteractive(),
      /exited before opening its control socket[\s\S]*boom: no gpu/,
    );
    await driver.close();

    const quiet = writeFakeApp(NodeFS.mkdtempSync(NodePath.join(tmp, "app-")), { serve: false });
    const runDir2 = NodeFS.mkdtempSync(NodePath.join(tmp, "run-"));
    const slow = createDriver({
      repoRoot,
      runDir: runDir2,
      connectTimeoutMs: 300,
      env: { ...process.env, T3_GPUI_BIN: quiet },
    });
    await slow.launch();
    await NodeAssert.rejects(slow.waitInteractive(), /control socket never appeared/);
    await slow.close();
  });
});
