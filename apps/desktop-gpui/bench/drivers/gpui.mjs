// Driver for the native GPUI client, over its debug control socket
// (apps/desktop-gpui/docs/control-socket.md). The app does not exist yet; this fails fast with a
// clear message until a binary built with the `control-socket` feature does.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { ControlClient } from "../lib/control-client.mjs";
import { killTree, sleep, spawnLogged } from "../lib/proc.mjs";
import { freePort } from "../lib/seed.mjs";
import { BUILT_SERVER_ENTRY } from "../lib/server-entry.mjs";

const DEFAULT_BINARY = "apps/desktop-gpui/target/release/t3-gpui";
const SOCKET_NAME = "ctl.sock";
const MAX_SOCKET_PATH = 103;
const GESTURE_PX = 6000;
const GESTURE_SPEED_PX_PER_S = 6000;
const PAGINATION_WAIT_MS = 1500;
const PAGINATION_POLL_MS = 100;
const KEY_ALPHABET = "the quick brown fox jumps over the lazy dog ";
const KEY_GAP_MS = 30;
const KEY_MAX_PAINT_WAIT_MS = 500;

export const binaryPath = (repoRoot, env = process.env) =>
  NodePath.resolve(repoRoot, env.T3_GPUI_BIN ?? DEFAULT_BINARY);

/** Called by run.mjs before seeding so a missing binary costs seconds, not a 5,000-message seed. */
export const preflight = ({ repoRoot, env = process.env }) => {
  const bin = binaryPath(repoRoot, env);
  if (!NodeFS.existsSync(bin)) {
    throw new Error(
      `GPUI app binary not found at ${bin}. The native client is not built yet: build it with the control-socket feature ` +
        `(cargo build --release --features control-socket, in apps/desktop-gpui) or point T3_GPUI_BIN at it. ` +
        "The socket protocol it must serve is in apps/desktop-gpui/docs/control-socket.md.",
    );
  }
  try {
    NodeFS.accessSync(bin, NodeFS.constants.X_OK);
  } catch {
    throw new Error(`GPUI app binary at ${bin} is not executable`);
  }
  // The app falls back to apps/server/src/bin.ts when the build is missing, which inflates RSS
  // against Electron's built server and makes the D10 comparison unfair.
  const serverEntry = NodePath.join(repoRoot, BUILT_SERVER_ENTRY);
  if (!NodeFS.existsSync(serverEntry)) {
    throw new Error(
      `Built server not found at ${serverEntry}. The GPUI app would silently run apps/server/src/bin.ts, ` +
        "which uses far more memory than the server Electron runs. Build it first: vp run --filter t3 build " +
        "(vp run build:desktop also does).",
    );
  }
};

const isRow = (node) => typeof node?.id === "string" && node.id.startsWith("thread-row:");

export const createDriver = ({
  repoRoot,
  runDir,
  connectTimeoutMs = 120_000,
  env = process.env,
}) => {
  const bin = binaryPath(repoRoot, env);
  let socketPath;
  let child;
  let client;
  let startedAt;
  let readyInfo = {};

  const timelineState = async () => {
    const { root } = await client.request("tree", { root: "timeline", depth: 0 });
    if (!root?.scroll) throw new Error("tree for `timeline` has no scroll state");
    return root.scroll;
  };

  const connect = async (deadline) => {
    for (;;) {
      if (child.child.exitCode !== null) {
        throw new Error(`GPUI app exited before opening its control socket:\n${child.tail()}`);
      }
      if (performance.now() > deadline) {
        throw new Error(
          `control socket never appeared at ${socketPath} within ${connectTimeoutMs} ms. ` +
            `Is the binary built with the control-socket feature?\n${child.tail()}`,
        );
      }
      const stat = NodeFS.lstatSync(socketPath, { throwIfNoEntry: false });
      if (stat) {
        if (!stat.isSocket() || stat.uid !== process.geteuid() || (stat.mode & 0o177) !== 0)
          throw new Error(`unsafe control socket: ${socketPath}`);
        let connected;
        try {
          connected = await ControlClient.connect(socketPath);
        } catch (error) {
          if (error.code !== "ECONNREFUSED" && error.code !== "ENOENT") throw error;
        }
        if (connected) {
          if (connected.hello.pid === child.child.pid) return connected;
          connected.close();
          throw new Error("control socket hello PID differs from spawned app");
        }
      }
      await sleep(10);
    }
  };

  const driver = {
    name: "gpui",
    description: `Native GPUI client (${NodePath.relative(repoRoot, bin) || bin}), release build with the debug control socket`,
    get versions() {
      return { ...readyInfo.versions, protocol: client?.hello?.protocol, binary: bin };
    },
    get interactiveMs() {
      return readyInfo.interactiveMs;
    },
    method: {
      launch: `The release binary with \`T3_GPUI_CONTROL_SOCKET=<runDir>/${SOCKET_NAME}\`, \`T3CODE_PORT\` on a free port and auto-update off; it spawns its bundled server as a child. Pids are captured at spawn; teardown kills only that tree.`,
      coldStart:
        "Wall clock from spawn until the control socket answers `ready` (thread list rendered, composer focusable); the app's own `interactiveMs` is recorded by the app for cross-checking.",
      scroll: `\`scroll\` commands of ${GESTURE_PX} px at ${GESTURE_SPEED_PX_PER_S} px/s on the \`timeline\` node, starting at the bottom of the thread and moving towards older messages; when fewer than ${GESTURE_PX} px remain above, scroll to the top, wait up to ${PAGINATION_WAIT_MS} ms (polling every ${PAGINATION_POLL_MS} ms) for an older page to load and continue if one did, otherwise reverse for one gesture towards newer messages. The app reports frame timings for every frame in which the offset changed.`,
      keystrokes: `\`type\` with characters from "${KEY_ALPHABET}" cycling; the app sends the next key after the previous key's paint was observed (at most ${KEY_MAX_PAINT_WAIT_MS} ms) plus ${KEY_GAP_MS} ms. Latency is key-down handed to the window to the end of the commit of the first frame containing the character.`,
      frameWork:
        "Frame work (GPUI) is CPU time from the start of the frame's draw (including input handling folded into it, layout, paint and Metal encode/commit) to the return of the commit, excluding the wait for vsync and for the drawable. GPU execution time is `gpuTimeMs`, reported separately when available.",
      limits: [
        "Frame work is CPU time only; GPU time is reported only when the app supplies `gpuTimeMs`.",
        "Input is injected at the window's event boundary, not by the OS, so the OS-to-app hop is excluded, as for the Electron baseline.",
        "The control socket listener is part of the measured process; it is idle unless a command is running.",
      ],
    },

    /** Spawns the app; resolves with its root PID. Everything below it is measured. */
    async launch() {
      preflight({ repoRoot, env });
      const dir = NodeFS.lstatSync(runDir);
      if (!dir.isDirectory() || dir.uid !== process.geteuid() || (dir.mode & 0o022) !== 0)
        throw new Error(`unsafe socket directory: ${runDir}`);
      socketPath = NodePath.join(NodeFS.realpathSync(runDir), SOCKET_NAME);
      if (Buffer.byteLength(socketPath) > MAX_SOCKET_PATH) {
        throw new Error(
          `control socket path is ${Buffer.byteLength(socketPath)} bytes, macOS allows ${MAX_SOCKET_PATH}: ${socketPath}. Use a shorter TMPDIR.`,
        );
      }
      if (NodeFS.lstatSync(socketPath, { throwIfNoEntry: false }))
        throw new Error(`socket path already exists: ${socketPath}`);
      const serverPort = await freePort();
      const childEnv = { ...env, HOME: NodePath.join(runDir, "home") };
      for (const name of ["VITE_HTTP_URL", "VITE_WS_URL", "ELECTRON_RUN_AS_NODE"])
        delete childEnv[name];
      childEnv.T3CODE_HOME = NodePath.join(runDir, "t3");
      childEnv.T3CODE_PORT = `${serverPort}`;
      childEnv.T3CODE_DISABLE_AUTO_UPDATE = "1";
      childEnv.T3_GPUI_CONTROL_SOCKET = socketPath;
      childEnv.T3_GPUI_WINDOW_SIZE = "1100x780";
      startedAt = performance.now();
      child = spawnLogged(bin, [], { cwd: runDir, env: childEnv });
      return child.child.pid;
    },

    /** Milliseconds from spawn until the app says it is interactive. */
    async waitInteractive() {
      client = await connect(startedAt + connectTimeoutMs);
      readyInfo = await client.request(
        "ready",
        { timeoutMs: connectTimeoutMs },
        { timeoutMs: connectTimeoutMs + 5_000 },
      );
      return performance.now() - startedAt;
    },

    /** Logical viewport in the same shape the Electron driver reports. */
    async viewport() {
      const { width, height, scaleFactor } = readyInfo.viewport ?? {};
      return { width, height, devicePixelRatio: scaleFactor };
    },

    async displayHz() {
      return readyInfo.displayHz ?? null;
    },

    /** Clicks the first thread row; resolves with ms until the timeline is scrollable and at the bottom. */
    async openBigThread() {
      const { root } = await client.request("tree", { root: "thread-list", depth: 1 });
      const row = root.children?.find(isRow);
      if (!row) throw new Error("no thread row in the thread list");
      const started = performance.now();
      await client.request("act", { action: "click", target: row.id });
      for (;;) {
        if (performance.now() - started > 60_000) throw new Error("thread never rendered");
        try {
          const state = await timelineState();
          if (state.contentHeight > state.viewportHeight * 2 && state.atEnd) {
            return performance.now() - started;
          }
        } catch {
          // timeline not mounted yet
        }
        await sleep(20);
      }
    },

    /** Scrolls the timeline with wheel gestures for `durationMs`; returns the per-frame samples. */
    async scroll({ durationMs }) {
      const first = await timelineState();
      const out = {
        startedAtBottom: first.atEnd,
        scrollHeightBeforePx: first.contentHeight,
        scrollHeightAfterPx: first.contentHeight,
        frameWorkMs: [],
        frameWorkMethod: null,
        frameIntervalMs: [],
        gpuTimeMs: [],
        scrolledPx: 0,
        gestures: 0,
      };
      const end = performance.now() + durationMs;
      // Negative distance scrolls towards the start (older messages).
      const gesture = async (distancePx) => {
        const result = await client.request("scroll", {
          target: "timeline",
          distancePx,
          velocityPxPerSec: GESTURE_SPEED_PX_PER_S,
          source: "wheel",
        });
        if (result.frameWorkMethod != null) {
          if (out.frameWorkMethod !== null && out.frameWorkMethod !== result.frameWorkMethod)
            throw new Error("GPUI scroll gestures reported different frameWorkMethod values");
          out.frameWorkMethod = result.frameWorkMethod;
        }
        out.frameWorkMs.push(...result.frameWorkMs);
        out.frameIntervalMs.push(...result.frameIntervalMs);
        out.gpuTimeMs.push(...(result.gpuTimeMs ?? []).filter((value) => value !== null));
        out.scrolledPx += result.scrolledPx;
        out.scrollHeightAfterPx = result.contentHeightAfterPx;
        out.gestures += 1;
      };
      while (performance.now() < end) {
        const { offsetY, contentHeight } = await timelineState();
        if (offsetY >= GESTURE_PX) {
          await gesture(-GESTURE_PX);
          continue;
        }
        // Fewer than a gesture's distance above: go to the top, which is what makes older messages
        // page in, and give them time to arrive. Only when nothing loads is the history over.
        if (offsetY > 2) await gesture(-offsetY);
        let grew = false;
        for (let waited = 0; waited < PAGINATION_WAIT_MS && !grew; waited += PAGINATION_POLL_MS) {
          await sleep(PAGINATION_POLL_MS);
          grew = (await timelineState()).contentHeight > contentHeight;
        }
        if (!grew) await gesture(GESTURE_PX);
      }
      return out;
    },

    /** Types `count` characters into the composer; returns key-to-paint latencies. */
    async typeKeys({ count }) {
      const text = Array.from(
        { length: count },
        (_, index) => KEY_ALPHABET[index % KEY_ALPHABET.length],
      ).join("");
      const result = await client.request(
        "type",
        { target: "composer", text, gapMs: KEY_GAP_MS, maxPaintWaitMs: KEY_MAX_PAINT_WAIT_MS },
        { timeoutMs: count * (KEY_GAP_MS + KEY_MAX_PAINT_WAIT_MS) + 10_000 },
      );
      return {
        latenciesMs: result.latenciesMs,
        timedOut: result.timedOut,
        frameWorkMethod: result.frameWorkMethod ?? null,
      };
    },

    async close() {
      client?.close();
      if (child) await killTree(child.child.pid);
    },
  };
  return driver;
};
