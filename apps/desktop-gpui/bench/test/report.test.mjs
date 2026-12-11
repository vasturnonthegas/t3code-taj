import * as NodeAssert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeTest from "node:test";

import { compareResults, computeGate, renderGate } from "../report.mjs";

const result = (driver) => ({
  driver,
  machine: { chip: "M5", cores: "18", memory: "48 GB", os: "Darwin" },
  config: {
    quick: false,
    runs: 5,
    messages: 5000,
    profile: "chat",
    idleSeconds: 30,
    scrollSeconds: 20,
    keys: 200,
  },
  seed: {
    threadId: "t1",
    profile: "chat",
    messages: 5000,
    runs: 2500,
    nodes: 5000,
    turnItems: 5032,
    distinctAssistantTexts: 2410,
    dbSha256: "a".repeat(64),
  },
  metrics: {
    scrollFrameWork: { pooledMs: { p95: 8 } },
    footprintIdleMb: { median: 400 },
    footprintAfterScrollMb: {},
    rssAfterScrollMb: {},
    coldStartMs: {},
    keypressToPaint: { perRunP95Ms: {} },
    scrollFrameInterval: { perRunP95Ms: {} },
  },
  runs: Array.from({ length: 5 }, (_, i) => ({
    run: i + 1,
    coldStartMs: 1000 + i,
    seededMessages: 5000,
    dbSha256: "a".repeat(64),
    serverEntry: { kind: "dist", entries: ["/repo/apps/server/dist/bin.mjs"] },
    memoryIdle: { rssMb: driver === "gpui" ? 300 : 500, footprintMb: 400 },
    viewport: { width: 1100, height: 780, devicePixelRatio: 2 },
    scroll: {
      startedAtBottom: true,
      frames: 100,
      frameWorkMs: { n: 100, p95: 8 },
      scrolledPx: 60000,
    },
  })),
});

NodeTest.test("D10 passes at both limits and fails just beyond either limit", () => {
  const e = result("electron");
  const g = result("gpui");
  NodeAssert.equal(compareResults(e, g).verdict, "PASS");
  for (const r of g.runs) r.memoryIdle.rssMb = 300.001;
  NodeAssert.equal(compareResults(e, g).verdict, "FAIL");
  for (const r of g.runs) {
    r.memoryIdle.rssMb = 300;
    r.scroll.frameWorkMs.p95 = 8.001;
  }
  NodeAssert.equal(compareResults(e, g).verdict, "FAIL");
});

for (const driver of ["electron", "gpui"]) {
  NodeTest.test(`D10 rejects incomplete measurements in even one ${driver} run`, () => {
    for (const mutate of [
      (r) => {
        r.memoryIdle.rssMb = null;
      },
      (r) => {
        r.memoryIdle.rssMb = 0;
      },
      (r) => {
        delete r.memoryIdle;
      },
      (r) => {
        r.memoryIdle.footprintMb = null;
      },
      (r) => {
        r.scroll.frameWorkMs.p95 = null;
      },
      (r) => {
        r.scroll.frameWorkMs.p95 = "3";
      },
      (r) => {
        r.scroll.frames = r.scroll.frameWorkMs.n = 99;
      },
      (r) => {
        r.scroll.scrolledPx = 59999;
      },
      (r) => {
        r.scroll.startedAtBottom = false;
      },
      (r) => {
        r.viewport.width = 640;
      },
      (r) => {
        r.seededMessages = 4998;
      },
    ]) {
      const e = result("electron");
      const g = result("gpui");
      mutate((driver === "electron" ? e : g).runs[4]);
      const verdict = compareResults(e, g);
      NodeAssert.equal(verdict.verdict, "INVALID", String(mutate));
      NodeAssert.match(verdict.text, /run 5/i);
    }
  });
}

NodeTest.test("D10 is INVALID when a GPUI run did not launch the built server", () => {
  for (const serverEntry of [
    { kind: "src", entries: ["/repo/apps/server/src/bin.ts"] },
    { kind: "unknown", entries: [] },
    undefined,
  ]) {
    const g = result("gpui");
    g.runs[2].serverEntry = serverEntry;
    const verdict = compareResults(result("electron"), g);
    NodeAssert.equal(verdict.verdict, "INVALID");
    NodeAssert.match(verdict.text, /run 3: server entry was/);
  }
});

NodeTest.test("D10 compares only known GPUI scroll methods and reports them in run order", () => {
  const e = result("electron");
  const g = result("gpui");
  g.runs[0].scroll.frameWorkMethod = "raw";
  g.runs[1].scroll.frameWorkMethod = "raw";
  g.runs[2].scroll.frameWorkMethod = null;
  NodeAssert.equal(compareResults(e, g).verdict, "PASS");
  g.runs[4].scroll.frameWorkMethod = "display-sync-off";
  const comparison = compareResults(e, g);
  NodeAssert.equal(comparison.verdict, "INVALID");
  NodeAssert.match(comparison.text, /mixed.*frameWorkMethod/);
  for (const text of [comparison.text, renderGate(computeGate(g))])
    NodeAssert.match(text, /\[raw, raw, not recorded, not recorded, display-sync-off\]/);
});

NodeTest.test(
  "committed Electron baselines retain their eligibility and have no GPUI method line",
  () => {
    for (const profile of ["chat", "heavy"]) {
      const file = profile === "chat" ? "baseline-electron.json" : "baseline-electron-heavy.json";
      const gate = computeGate(
        JSON.parse(NodeFS.readFileSync(new URL(`../${file}`, import.meta.url))),
      );
      NodeAssert.equal(gate.eligible, profile === "chat");
      NodeAssert.doesNotMatch(renderGate(gate), /frameWorkMethod/);
    }
  },
);

NodeTest.test(
  "D10 rejects missing or different golden identities, even with identical requested counts",
  () => {
    for (const mutate of [
      (e, g) => {
        e.seed = g.seed = null;
      },
      (e, g) => {
        delete e.seed.dbSha256;
        delete g.seed.dbSha256;
      },
      (_e, g) => {
        g.seed.dbSha256 = "b".repeat(64);
        for (const r of g.runs) r.dbSha256 = g.seed.dbSha256;
      },
      (e, g) => {
        e.seed.messages = g.seed.messages = 4998;
      },
      (e, g) => {
        delete e.seed.turnItems;
        delete g.seed.turnItems;
      },
    ]) {
      const e = result("electron");
      const g = result("gpui");
      mutate(e, g);
      NodeAssert.equal(compareResults(e, g).verdict, "INVALID", String(mutate));
    }
  },
);

NodeTest.test("RSS dispersion is visible beside footprint without changing the verdict", () => {
  const e = result("electron");
  e.runs[4].memoryIdle.rssMb = 650;
  const g = result("gpui");
  NodeAssert.equal(compareResults(e, g).verdict, "PASS");
  for (const text of [compareResults(e, g).text, renderGate(computeGate(e))]) {
    NodeAssert.match(text, /WARNING.*electron.*RSS/i);
    NodeAssert.match(text, /footprint.*400 MB/i);
  }
});

for (const driver of ["electron", "gpui"]) {
  NodeTest.test(`D10 rejects a duplicated or renumbered ${driver} run`, () => {
    for (const mutate of [
      (runs) => {
        runs[4] = runs[0];
      },
      (runs) => {
        runs[4] = { ...runs[0], run: 5 };
      },
      (runs) => {
        runs[4] = { ...runs[4], run: 4 };
      },
    ]) {
      const e = result("electron");
      const g = result("gpui");
      mutate((driver === "electron" ? e : g).runs);
      const verdict = compareResults(e, g);
      NodeAssert.equal(verdict.verdict, "INVALID", String(mutate));
      NodeAssert.match(verdict.text, /run 5/i);
    }
  });
}
