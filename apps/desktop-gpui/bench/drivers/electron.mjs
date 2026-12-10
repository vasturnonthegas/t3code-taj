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

export const createDriver = ({ repoRoot, runDir }) => {
  const desktopDir = NodePath.join(repoRoot, "apps/desktop");
  const requireFromDesktop = NodeModule.createRequire(NodePath.join(desktopDir, "package.json"));
  const electronPath = requireFromDesktop("electron");
  const electronVersion = requireFromDesktop("electron/package.json").version;
  let child;
  let page;
  let startedAt;
  let cdpPort;

  const requireBuilt = () => {
    for (const required of [
      "apps/desktop/dist-electron/main.cjs",
      "apps/web/dist/index.html",
      "apps/server/dist",
    ]) {
      if (!NodeFS.existsSync(NodePath.join(repoRoot, required))) {
        throw new Error(`${required} is missing; run \`vp run build:desktop\` (or pass --build)`);
      }
    }
  };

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

  return {
    name: "electron",
    description: `Electron ${electronVersion}, unpackaged production bundles (vp run build:desktop)`,
    versions: { electron: electronVersion },

    /** Spawns the app; resolves with its root PID. Everything below it is measured. */
    async launch() {
      requireBuilt();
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

    /** CSS-pixel viewport and device pixel ratio; Electron's default window size is not scriptable over CDP. */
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
          return Boolean(scroller && scroller.scrollHeight > scroller.clientHeight * 2);
        })()`);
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
      const scrollHeightBeforePx = await page.evaluate(
        `${q(SELECTORS.timelineScroller)}.scrollHeight`,
      );
      await page.evaluate("window.__benchFrames.start()");
      const end = performance.now() + durationMs;
      let gestures = 0;
      const metrics = () =>
        page.evaluate(`(() => {
          const e = ${q(SELECTORS.timelineScroller)};
          return { top: e.scrollTop, height: e.scrollHeight };
        })()`);
      const GESTURE_PX = 6000;
      while (performance.now() < end) {
        let { top, height } = await metrics();
        // Near the top, older messages page in; give that a moment before turning around.
        for (let waited = 0; top < GESTURE_PX && waited < 1500; waited += 100) {
          await sleep(100);
          const next = await metrics();
          if (next.height > height) break;
          ({ top, height } = next);
        }
        // CDP: positive yDistance scrolls up (towards older messages).
        await page.send("Input.synthesizeScrollGesture", {
          x,
          y,
          yDistance: top < GESTURE_PX ? -GESTURE_PX : GESTURE_PX,
          speed: GESTURE_PX,
          gestureSourceType: "mouse",
        });
        gestures += 1;
      }
      await sleep(100);
      const samples = await page.evaluate(
        "(window.__benchFrames.stop(), { intervals: __benchFrames.intervals, work: __benchFrames.work, scrolled: __benchFrames.scrolled })",
      );
      const scrollHeightAfterPx = await page.evaluate(
        `${q(SELECTORS.timelineScroller)}.scrollHeight`,
      );
      return {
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
      const alphabet = "the quick brown fox jumps over the lazy dog ";
      for (let index = 0; index < count; index++) {
        const text = alphabet[index % alphabet.length];
        const code = text === " " ? "Space" : `Key${text.toUpperCase()}`;
        await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: text, text, code });
        await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: text, code });
        // Let each keystroke paint before the next so samples don't overlap.
        for (let wait = 0; wait < 100; wait++) {
          if ((await page.evaluate("__benchKeys.latencies.length")) > index) break;
          await sleep(5);
        }
        await sleep(30);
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
