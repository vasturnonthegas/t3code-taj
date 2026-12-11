// Driver for the current Electron desktop app (`apps/desktop`). A driver knows how to launch the
// app, drive it like a user, and report raw timing samples; it never computes statistics. A GPUI
// driver exports the same `createDriver` shape (see ../README.md).
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodePath from "node:path";

import { CdpPage, listPages } from "../lib/cdp.mjs";
import { killTree, sleep, spawnLogged } from "../lib/proc.mjs";
import { freePort } from "../lib/seed.mjs";

const SELECTORS = {
  threadRow: '[data-testid="sidebar-row-card"]',
  composer: ".composer-tiptap",
  timelineScroller: ".messages-timeline-scroll",
};
// Fixed by the driver contract (README.md): every driver must present this logical viewport.
const VIEWPORT = { width: 1100, height: 780 };
const GESTURE_PX = 6000;
const GESTURE_SPEED_PX_PER_S = 6000;
const PAGINATION_WAIT_MS = 1500;
const PAGINATION_POLL_MS = 100;
const KEY_ALPHABET = "the quick brown fox jumps over the lazy dog ";
const KEY_GAP_MS = 30;
const KEY_MAX_PAINT_WAIT_MS = 500;
const q = (selector) => `document.querySelector(${JSON.stringify(selector)})`;

// Collects frames only while the timeline is scrolling. `work` is the main-thread cost of a
// frame (rAF callback start to the first task after style, layout and paint), `interval` the
// time since the previous frame. Neither includes GPU raster/composite time.
const FRAME_PROBE = `(() => {
  const state = (window.__benchFrames = { on: false, intervals: [], work: [], scrolled: 0 });
  const channel = new MessageChannel();
  const starts = [];
  channel.port1.onmessage = () => {
    const start = starts.shift();
    if (start !== undefined) state.work.push(performance.now() - start);
  };
  let lastTimestamp = 0;
  let lastTop = null;
  const tick = (timestamp) => {
    if (!state.on) return;
    const scroller = ${q(SELECTORS.timelineScroller)};
    const top = scroller ? scroller.scrollTop : 0;
    if (lastTimestamp && lastTop !== null && top !== lastTop) {
      state.intervals.push(timestamp - lastTimestamp);
      state.scrolled += Math.abs(top - lastTop);
      starts.push(performance.now());
      channel.port2.postMessage(0);
    }
    lastTimestamp = timestamp;
    lastTop = top;
    requestAnimationFrame(tick);
  };
  state.start = () => {
    state.on = true;
    lastTimestamp = 0;
    lastTop = null;
    requestAnimationFrame(tick);
  };
  state.stop = () => {
    state.on = false;
  };
  return true;
})()`;

// Keypress-to-paint: from the keydown event's own timestamp to the first task after the next
// frame's style, layout and paint.
const KEY_PROBE = `(() => {
  const state = (window.__benchKeys = { latencies: [], eventTimeSkew: [] });
  const channel = new MessageChannel();
  const starts = [];
  channel.port1.onmessage = () => {
    const start = starts.shift();
    if (start !== undefined) state.latencies.push(performance.now() - start);
  };
  window.addEventListener(
    "keydown",
    (event) => {
      const origin = event.timeStamp;
      state.eventTimeSkew.push(performance.now() - origin);
      requestAnimationFrame(() => {
        starts.push(origin);
        channel.port2.postMessage(0);
      });
    },
    true,
  );
  return true;
})()`;

const PAGE_READY = `(() => {
  if (!${q(SELECTORS.threadRow)}) return false;
  const composer = ${q(SELECTORS.composer)};
  if (!composer) return false;
  composer.focus();
  return composer === document.activeElement || composer.contains(document.activeElement);
})()`;

const DISPLAY_HZ = `new Promise((resolve) => {
  const intervals = [];
  let first = 0;
  let last = 0;
  const tick = (t) => {
    first ||= t;
    if (last) intervals.push(t - last);
    last = t;
    if (t - first < 1000) return requestAnimationFrame(tick);
    intervals.sort((a, b) => a - b);
    resolve(1000 / intervals[Math.floor(intervals.length / 2)]);
  };
  requestAnimationFrame(tick);
})`;

const REQUIRED_BUILD = [
  "apps/desktop/dist-electron/main.cjs",
  "apps/web/dist/index.html",
  "apps/server/dist",
];

/** Called by run.mjs before seeding so a missing build costs seconds. */
export const preflight = ({ repoRoot }) => {
  for (const required of REQUIRED_BUILD) {
    if (!NodeFS.existsSync(NodePath.join(repoRoot, required))) {
      throw new Error(`${required} is missing; run \`vp run build:desktop\` (or pass --build)`);
    }
  }
};

export const createDriver = ({ repoRoot, runDir }) => {
  const desktopDir = NodePath.join(repoRoot, "apps/desktop");
  const requireFromDesktop = NodeModule.createRequire(NodePath.join(desktopDir, "package.json"));
  const electronPath = requireFromDesktop("electron");
  const electronVersion = requireFromDesktop("electron/package.json").version;
  let child;
  let page;
  let startedAt;
  let cdpPort;

  const connect = async (deadline) => {
    for (;;) {
      if (child.child.exitCode !== null) throw new Error(`Electron exited:\n${child.tail()}`);
      if (performance.now() > deadline) throw new Error(`no page target:\n${child.tail()}`);
      try {
        const [target] = await listPages(cdpPort);
        if (target) {
          return await CdpPage.connect(target.webSocketDebuggerUrl);
        }
      } catch {
        // DevTools endpoint not up yet
      }
      await sleep(20);
    }
  };

  /** Sizes the window so the page sees VIEWPORT; the default window already matches on current builds. */
  const fixViewport = async (target) => {
    for (let attempt = 0; attempt < 3; attempt++) {
      const inner = await target.evaluate("({ width: innerWidth, height: innerHeight })");
      if (inner.width === VIEWPORT.width && inner.height === VIEWPORT.height) return;
      const { windowId, bounds } = await target.send("Browser.getWindowForTarget");
      await target.send("Browser.setWindowBounds", {
        windowId,
        bounds: {
          windowState: "normal",
          width: bounds.width + VIEWPORT.width - inner.width,
          height: bounds.height + VIEWPORT.height - inner.height,
        },
      });
      await sleep(150);
    }
  };

  return {
    name: "electron",
    description: `Electron ${electronVersion}, unpackaged production bundles (vp run build:desktop)`,
    versions: { electron: electronVersion },
    method: {
      launch:
        "`electron dist-electron/main.cjs --remote-debugging-port` with Chromium's mock keychain and occlusion/background throttling disabled, `T3CODE_PORT` on a free port, auto-update off. Pids are captured at spawn; teardown kills only that tree.",
      coldStart:
        "`performance.now()` at spawn, polled every ~20 ms over CDP until a sidebar thread row exists and `.composer-tiptap` accepts focus.",
      scroll: `\`Input.synthesizeScrollGesture\` mouse-wheel gestures of ${GESTURE_PX} px at ${GESTURE_SPEED_PX_PER_S} px/s on \`.messages-timeline-scroll\`, starting at the bottom of the thread and moving towards older messages; when fewer than ${GESTURE_PX} px remain above, scroll to the top, wait up to ${PAGINATION_WAIT_MS} ms (polling every ${PAGINATION_POLL_MS} ms) for an older page to load and continue if one did, otherwise reverse for one gesture towards newer messages. A rAF probe records every frame in which \`scrollTop\` changed.`,
      keystrokes: `\`Input.dispatchKeyEvent\` keyDown with text then keyUp, characters from "${KEY_ALPHABET}" cycling; the next key is sent after the previous key's paint was observed (at most ${KEY_MAX_PAINT_WAIT_MS} ms) plus ${KEY_GAP_MS} ms. Latency is the keydown event timestamp to the first task after the next frame's style, layout and paint.`,
      frameWork:
        "Frame work (Electron) is the main-thread time from the rAF callback start to the first task after that frame's style, layout and paint; GPU raster and composite are not included. It excludes the vsync wait.",
      limits: [
        "Production bundles (`vp run build:desktop`) run from the worktree with an unpackaged Electron binary, not an asar-packaged, signed `.app`; renderer, server and GPU/utility process mix are the same, startup could differ slightly.",
        "Frame work is main-thread time only. GPU raster and composite time is not captured (no Tracing).",
        "Synthetic wheel gestures are not trackpad momentum scrolling. Keystroke latency excludes the OS-to-app input hop.",
      ],
    },

    /** Spawns the app; resolves with its root PID. Everything below it is measured. */
    async launch() {
      preflight({ repoRoot });
      const serverPort = await freePort();
      cdpPort = await freePort();
      const env = { ...process.env, HOME: NodePath.join(runDir, "home") };
      for (const name of [
        "ELECTRON_RUN_AS_NODE",
        "VITE_DEV_SERVER_URL",
        "VITE_HTTP_URL",
        "VITE_WS_URL",
      ]) {
        delete env[name];
      }
      env.T3CODE_HOME = NodePath.join(runDir, "t3");
      env.T3CODE_PORT = `${serverPort}`;
      env.T3CODE_DISABLE_AUTO_UPDATE = "1";
      startedAt = performance.now();
      child = spawnLogged(
        electronPath,
        [
          "dist-electron/main.cjs",
          `--remote-debugging-port=${cdpPort}`,
          // A fake HOME has no login keychain; without this Chromium blocks on a modal dialog.
          "--use-mock-keychain",
          // An occluded or backgrounded window stops painting, which would void the frame samples.
          "--disable-backgrounding-occluded-windows",
          "--disable-renderer-backgrounding",
          "--disable-background-timer-throttling",
        ],
        { cwd: desktopDir, env },
      );
      return child.child.pid;
    },

    /** Milliseconds from spawn until a thread list row is rendered and the composer holds focus. */
    async waitInteractive() {
      const deadline = startedAt + 120_000;
      page = await connect(deadline);
      await fixViewport(page);
      for (;;) {
        if (performance.now() > deadline) throw new Error("app never became interactive");
        try {
          if (await page.evaluate(PAGE_READY)) return performance.now() - startedAt;
        } catch {
          // execution context swapped during navigation
        }
        await sleep(20);
      }
    },

    /** Debug aid: evaluates an expression in the renderer. Not part of the driver contract. */
    evaluate: (expression) => page.evaluate(expression),

    /** Logical viewport and device pixel ratio the page actually has (the contract wants 1100x780 at 2x). */
    viewport: () => page.evaluate("({ width: innerWidth, height: innerHeight, devicePixelRatio })"),

    /** Idle display cadence: median rAF interval over one second, in Hz. */
    displayHz: () => page.evaluate(DISPLAY_HZ),

    /** Opens the seeded thread from the sidebar; resolves with ms until its timeline scrolls. */
    async openBigThread() {
      const started = performance.now();
      await page.evaluate(`${q(SELECTORS.threadRow)}.click()`);
      for (;;) {
        if (performance.now() - started > 60_000) throw new Error("thread never rendered");
        const ready = await page.evaluate(`(() => {
          const scroller = ${q(SELECTORS.timelineScroller)};
          if (!scroller || scroller.scrollHeight <= scroller.clientHeight * 2) return false;
          const bottom = scroller.scrollHeight - scroller.clientHeight;
          if (bottom - scroller.scrollTop > 2) scroller.scrollTop = bottom;
          return bottom - scroller.scrollTop <= 2;
        })()`);
        // Opening a thread lands on the latest message; the benchmark scrolls up from there.
        if (ready) return performance.now() - started;
        await sleep(20);
      }
    },

    /** Scrolls the thread's timeline with wheel gestures for `durationMs`; returns frame samples. */
    async scroll({ durationMs }) {
      await page.evaluate(FRAME_PROBE);
      const { x, y } = await page.evaluate(`(() => {
        const r = ${q(SELECTORS.timelineScroller)}.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
      })()`);
      const { scrollHeightBeforePx, startedAtBottom } = await page.evaluate(`(() => {
        const e = ${q(SELECTORS.timelineScroller)};
        return {
          scrollHeightBeforePx: e.scrollHeight,
          startedAtBottom: e.scrollHeight - e.clientHeight - e.scrollTop <= 2,
        };
      })()`);
      await page.evaluate("window.__benchFrames.start()");
      const end = performance.now() + durationMs;
      let gestures = 0;
      const metrics = () =>
        page.evaluate(`(() => {
          const e = ${q(SELECTORS.timelineScroller)};
          return { top: e.scrollTop, height: e.scrollHeight };
        })()`);
      // CDP: positive yDistance scrolls up (towards older messages).
      const gesture = async (yDistance) => {
        await page.send("Input.synthesizeScrollGesture", {
          x,
          y,
          yDistance,
          speed: GESTURE_SPEED_PX_PER_S,
          gestureSourceType: "mouse",
        });
        gestures += 1;
      };
      while (performance.now() < end) {
        const { top, height } = await metrics();
        if (top >= GESTURE_PX) {
          await gesture(GESTURE_PX);
          continue;
        }
        // Fewer than a gesture's distance above: go to the top, which is what makes older messages
        // page in, and give them time to arrive. Only when nothing loads is the history over.
        if (top > 2) await gesture(top);
        let grew = false;
        for (let waited = 0; waited < PAGINATION_WAIT_MS && !grew; waited += PAGINATION_POLL_MS) {
          await sleep(PAGINATION_POLL_MS);
          grew = (await metrics()).height > height;
        }
        if (!grew) await gesture(-GESTURE_PX);
      }
      await sleep(100);
      const samples = await page.evaluate(
        "(window.__benchFrames.stop(), { intervals: __benchFrames.intervals, work: __benchFrames.work, scrolled: __benchFrames.scrolled })",
      );
      const scrollHeightAfterPx = await page.evaluate(
        `${q(SELECTORS.timelineScroller)}.scrollHeight`,
      );
      return {
        startedAtBottom,
        scrollHeightBeforePx,
        scrollHeightAfterPx,
        frameWorkMs: samples.work,
        frameIntervalMs: samples.intervals,
        scrolledPx: samples.scrolled,
        gestures,
      };
    },

    /** Types `count` characters into the focused composer; returns keydown-to-paint latencies. */
    async typeKeys({ count }) {
      await page.evaluate(KEY_PROBE);
      await page.evaluate(`${q(SELECTORS.composer)}.focus()`);
      for (let index = 0; index < count; index++) {
        const text = KEY_ALPHABET[index % KEY_ALPHABET.length];
        const code = text === " " ? "Space" : `Key${text.toUpperCase()}`;
        await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: text, text, code });
        await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: text, code });
        // Let each keystroke paint before the next so samples don't overlap.
        for (
          const started = performance.now();
          performance.now() - started < KEY_MAX_PAINT_WAIT_MS;
        ) {
          if ((await page.evaluate("__benchKeys.latencies.length")) > index) break;
          await sleep(5);
        }
        await sleep(KEY_GAP_MS);
      }
      const { latencies, eventTimeSkew } = await page.evaluate("__benchKeys");
      return { latenciesMs: latencies, eventTimeSkewMs: eventTimeSkew };
    },

    async close() {
      page?.close();
      if (child) await killTree(child.child.pid);
    },
  };
};
