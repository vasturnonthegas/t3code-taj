#!/usr/bin/env node
// Re-runnable desktop benchmark. See README.md for the driver contract and the D10 kill gate.
//   node run.mjs [--driver electron|gpui] [--profile chat|heavy] [--quick]
//   node run.mjs --compare baseline-electron.json baseline-gpui.json
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import * as NodeUtil from "node:util";

import { sampleMemory } from "./lib/memory.mjs";
import { killTree, run, sleep } from "./lib/proc.mjs";
import { observeServerEntry } from "./lib/server-entry.mjs";
import { seedGolden, verifySeed } from "./lib/seed.mjs";
import { percentile, summarize } from "./lib/stats.mjs";
import { compareFiles, computeGate, renderGate, renderMarkdown } from "./report.mjs";

const benchDir = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const repoRoot = NodePath.resolve(benchDir, "../../..");

const { values: flags, positionals } = NodeUtil.parseArgs({
  allowPositionals: true,
  options: {
    compare: { type: "boolean", default: false },
    driver: { type: "string", default: "electron" },
    runs: { type: "string" },
    messages: { type: "string", default: "5000" },
    profile: { type: "string", default: "chat" },
    "idle-seconds": { type: "string" },
    "scroll-seconds": { type: "string" },
    keys: { type: "string" },
    quick: { type: "boolean", default: false },
    build: { type: "boolean", default: false },
    out: { type: "string" },
    golden: { type: "string" },
    keep: { type: "boolean", default: false },
    help: { type: "boolean", default: false },
  },
});

if (flags.help) {
  console.log(`usage: run.mjs [--driver electron|gpui] [--runs 5] [--messages 5000] [--profile chat|heavy]
  [--idle-seconds 30] [--scroll-seconds 20] [--keys 200] [--quick] [--build]
  [--out <dir>] [--golden <seeded dir to reuse>] [--keep]
       run.mjs --compare <baseline-electron.json> <baseline-gpui.json>

Defaults: --runs 5, --idle-seconds 30, --scroll-seconds 20, --keys 200. --quick uses 1 run, 5 s idle,
8 s scroll, 60 keys, writes to a temp dir, and is never a gate input.
Writes baseline-<driver>[-heavy].json and .md to --out (default: this directory).
--compare prints the Phase 1 gate verdict (D10): PASS exits 0, FAIL 1, INVALID inputs 2.`);
  process.exit(0);
}

if (flags.compare) {
  if (positionals.length !== 2) {
    console.error("usage: run.mjs --compare <baseline-electron.json> <baseline-gpui.json>");
    process.exit(2);
  }
  process.exit(compareFiles(positionals));
}

const quick = flags.quick;
if (flags.build && flags.driver !== "electron") {
  console.error(
    "--build only builds Electron; build GPUI with --release --features control-socket",
  );
  process.exit(2);
}
const config = {
  driver: flags.driver,
  runs: Number(flags.runs ?? (quick ? 1 : 5)),
  messages: Number(flags.messages),
  profile: flags.profile,
  idleSeconds: Number(flags["idle-seconds"] ?? (quick ? 5 : 30)),
  scrollSeconds: Number(flags["scroll-seconds"] ?? (quick ? 8 : 20)),
  keys: Number(flags.keys ?? (quick ? 60 : 200)),
  quick,
};
const outDir = flags.out
  ? NodePath.resolve(flags.out)
  : quick
    ? NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3bench-out-"))
    : benchDir;
const log = (message) => console.error(`[bench] ${message}`);

const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3bench-"));
// Root PIDs we spawned and have not closed yet: the seed server and each launched app.
const spawned = new Set();
const cleanup = async () => {
  for (const pid of spawned) {
    await killTree(pid).catch(() => {});
    spawned.delete(pid);
  }
  if (!flags.keep) NodeFS.rmSync(root, { recursive: true, force: true });
};
for (const signal of ["SIGINT", "SIGTERM"]) {
  process.once(signal, () => cleanup().finally(() => process.exit(130)));
}

const machine = () => {
  const sysctl = (name) => {
    try {
      return NodeChildProcess.execFileSync("sysctl", ["-n", name], { encoding: "utf8" }).trim();
    } catch {
      return null;
    }
  };
  const hardware = (() => {
    try {
      return NodeChildProcess.execFileSync("system_profiler", ["SPHardwareDataType"], {
        encoding: "utf8",
      });
    } catch {
      return "";
    }
  })();
  const field = (name) => new RegExp(`${name}: (.+)`).exec(hardware)?.[1]?.trim() ?? null;
  return {
    chip: field("Chip") ?? sysctl("machdep.cpu.brand_string") ?? NodeOS.cpus()[0]?.model,
    cores: field("Total Number of Cores") ?? `${NodeOS.cpus().length}`,
    memory: field("Memory") ?? `${Math.round(NodeOS.totalmem() / 2 ** 30)} GB`,
    // oxlint-disable-next-line t3code/no-global-process-runtime -- Standalone script has no Effect runtime.
    os: `${NodeOS.type()} ${NodeOS.release()} (${NodeOS.platform()} ${NodeOS.arch()})`,
    node: process.version,
  };
};

const timed = async (label, ms) => {
  log(`${label} (${Math.round(ms / 1000)}s)`);
  await sleep(ms);
};

const oneRun = async (driverModule, index, goldenDir, expectedSeed) => {
  const runDir = NodePath.join(root, `run-${index}`);
  NodeFS.cpSync(goldenDir, runDir, { recursive: true });
  const seed = await verifySeed(runDir, config);
  if (expectedSeed && seed.dbSha256 !== expectedSeed.dbSha256)
    throw new Error("golden database changed between runs");
  const driver = driverModule.createDriver({ repoRoot, runDir });
  const sample = { run: index, seededMessages: seed.messages, dbSha256: seed.dbSha256 };
  let pid;
  try {
    pid = await driver.launch();
    spawned.add(pid);
    sample.coldStartMs = await driver.waitInteractive();
    sample.interactiveMs = driver.interactiveMs;
    log(`run ${index}: interactive in ${Math.round(sample.coldStartMs)} ms`);
    sample.viewport = await driver.viewport?.();
    sample.memoryAtInteractive = sampleMemory(pid);
    sample.displayHz = await driver.displayHz?.();
    sample.threadOpenMs = await driver.openBigThread();
    if (!sample.viewport) throw new Error("driver.viewport() is required for the gate record");
    log(`run ${index}: thread open in ${Math.round(sample.threadOpenMs)} ms`);
    await timed(`run ${index}: idle`, config.idleSeconds * 1000);
    sample.memoryIdle = sampleMemory(pid);
    sample.serverEntry = observeServerEntry(pid);
    log(`run ${index}: scrolling`);
    const scroll = await driver.scroll({ durationMs: config.scrollSeconds * 1000 });
    await sleep(2000);
    sample.memoryAfterScroll = sampleMemory(pid);
    if (scroll.startedAtBottom === false) {
      throw new Error(
        "the timeline was not at the bottom when scrolling began; the workload would differ",
      );
    }
    if (!scroll.frameWorkMs.every((ms) => Number.isFinite(ms) && ms >= 0))
      throw new Error("scroll returned an invalid frame work duration");
    sample.scroll = {
      startedAtBottom: scroll.startedAtBottom ?? null,
      gpuTimeMs: scroll.gpuTimeMs?.length ? summarize(scroll.gpuTimeMs) : null,
      frameWorkMs: { ...summarize(scroll.frameWorkMs), p95: percentile(scroll.frameWorkMs, 95) },
      frameWorkMethod: scroll.frameWorkMethod,
      frameIntervalMs: summarize(scroll.frameIntervalMs),
      frames: scroll.frameWorkMs.length,
      scrolledPx: scroll.scrolledPx,
      gestures: scroll.gestures,
      timelineHeightPx: [scroll.scrollHeightBeforePx, scroll.scrollHeightAfterPx],
      framesOver16_7ms: scroll.frameWorkMs.filter((ms) => ms > 16.7).length,
      framesOver8ms: scroll.frameWorkMs.filter((ms) => ms > 8).length,
    };
    sample.rawFrameWorkMs = scroll.frameWorkMs;
    sample.rawFrameIntervalMs = scroll.frameIntervalMs;
    log(`run ${index}: typing`);
    const keys = await driver.typeKeys({ count: config.keys });
    sample.keypress = {
      latencyMs: summarize(keys.latenciesMs),
      timedOut: keys.timedOut,
      frameWorkMethod: keys.frameWorkMethod,
    };
    sample.rawKeyLatencyMs = keys.latenciesMs;
    sample.keypress.eventTimeSkewMs = summarize(keys.eventTimeSkewMs ?? []);
    sample.driverVersions = driver.versions;
    sample.driverDescription = driver.description;
    sample.driverMethod = driver.method;
    return { sample, seed };
  } finally {
    await driver.close();
    if (pid !== undefined) spawned.delete(pid);
    NodeFS.rmSync(runDir, { recursive: true, force: true });
  }
};

const across = (samples, pick) => {
  const values = samples.map(pick).filter((value) => value !== null && value !== undefined);
  if (values.length === 0) {
    return { runs: 0, median: null, min: null, max: null, values: [] };
  }
  return {
    runs: values.length,
    median: round(percentile(values, 50)),
    min: round(Math.min(...values)),
    max: round(Math.max(...values)),
    values: values.map(round),
  };
};
const byRole = (samples, pick) => {
  const roles = new Set(samples.flatMap((sample) => Object.keys(pick(sample).byRole)));
  return Object.fromEntries(
    [...roles].map((role) => [
      role,
      round(
        percentile(
          samples.map((sample) => pick(sample).byRole[role]?.rssMb ?? 0),
          50,
        ),
      ),
    ]),
  );
};
const omitRaw = (sample) =>
  Object.fromEntries(Object.entries(sample).filter(([key]) => !key.startsWith("raw")));
const round = (value) => Math.round(value * 100) / 100;

/** Commit and whether the worktree had uncommitted changes when the run started. */
const gitState = () => {
  const git = (...args) =>
    run("git", args, { cwd: repoRoot, stdio: ["ignore", "pipe", "ignore"] }).trimEnd();
  const dirtyFiles = git("status", "--porcelain")
    .split("\n")
    .filter(Boolean)
    // The result files this run is about to overwrite are not "dirt".
    .filter((line) => !/apps\/desktop-gpui\/bench\/baseline-/.test(line));
  return {
    commit: git("rev-parse", "HEAD"),
    branch: git("rev-parse", "--abbrev-ref", "HEAD"),
    dirty: dirtyFiles.length > 0,
    dirtyFiles: dirtyFiles.slice(0, 40),
  };
};

const main = async () => {
  const gitAtStart = gitState();
  if (gitAtStart.dirty)
    log(
      `warning: dirty worktree (${gitAtStart.dirtyFiles.length} changed paths); recorded in the result`,
    );
  const driverModule = await import(`./drivers/${config.driver}.mjs`);
  if (flags.build) {
    log("building desktop bundles (vp run build:desktop)");
    run("vp", ["run", "build:desktop"], { cwd: repoRoot, stdio: "inherit" });
  }
  // Fail on a missing build before spending minutes on seeding.
  driverModule.preflight?.({ repoRoot });
  let goldenDir = flags.golden && NodePath.resolve(flags.golden);
  let seed = null;
  if (!goldenDir) {
    goldenDir = NodePath.join(root, "golden");
    log(`seeding ${config.messages} messages (${config.profile})`);
    seed = await seedGolden({
      repoRoot,
      golden: goldenDir,
      messages: config.messages,
      profile: config.profile,
      onSpawn: (pid) => spawned.add(pid),
      onStop: (pid) => spawned.delete(pid),
    });
    log(`seeded ${JSON.stringify(seed)}`);
  }
  const samples = [];
  for (let index = 1; index <= config.runs; index++) {
    const { sample, seed: verified } = await oneRun(driverModule, index, goldenDir, seed);
    seed ??= verified;
    samples.push(sample);
  }

  const pooled = (key) => samples.flatMap((sample) => sample[key]);
  const result = {
    schema: 3,
    driver: config.driver,
    description: samples[0]?.driverDescription,
    driverVersions: samples[0]?.driverVersions,
    method: samples[0]?.driverMethod,
    measuredAt: new Date().toISOString(),
    commit: gitAtStart.commit,
    git: gitAtStart,
    machine: machine(),
    config,
    seed,
    displayHz: across(samples, (sample) => sample.displayHz),
    metrics: {
      rssIdleMb: across(samples, (sample) => sample.memoryIdle.rssMb),
      rssAfterScrollMb: across(samples, (sample) => sample.memoryAfterScroll.rssMb),
      rssIdleByRoleMb: byRole(samples, (sample) => sample.memoryIdle),
      rssAfterScrollByRoleMb: byRole(samples, (sample) => sample.memoryAfterScroll),
      footprintIdleMb: across(samples, (sample) => sample.memoryIdle.footprintMb),
      footprintAfterScrollMb: across(samples, (sample) => sample.memoryAfterScroll.footprintMb),
      coldStartMs: across(samples, (sample) => sample.coldStartMs),
      threadOpenMs: across(samples, (sample) => sample.threadOpenMs),
      scrollFrameWork: {
        pooledMs: summarize(pooled("rawFrameWorkMs")),
        perRunP50Ms: across(samples, (sample) => sample.scroll.frameWorkMs.p50),
        perRunP95Ms: across(samples, (sample) => sample.scroll.frameWorkMs.p95),
        perRunP99Ms: across(samples, (sample) => sample.scroll.frameWorkMs.p99),
      },
      scrollFrameInterval: {
        pooledMs: summarize(pooled("rawFrameIntervalMs")),
        perRunP95Ms: across(samples, (sample) => sample.scroll.frameIntervalMs.p95),
      },
      keypressToPaint: {
        pooledMs: summarize(pooled("rawKeyLatencyMs")),
        perRunP50Ms: across(samples, (sample) => sample.keypress.latencyMs.p50),
        perRunP95Ms: across(samples, (sample) => sample.keypress.latencyMs.p95),
      },
    },
    runs: samples.map((sample) => omitRaw(sample)),
  };
  result.gate = computeGate(result);

  NodeFS.mkdirSync(outDir, { recursive: true });
  const base = NodePath.join(
    outDir,
    `baseline-${config.driver}${config.profile === "chat" ? "" : `-${config.profile}`}`,
  );
  NodeFS.writeFileSync(`${base}.json`, `${JSON.stringify(result, null, 2)}\n`);
  NodeFS.writeFileSync(`${base}.md`, renderMarkdown(result));
  log(`wrote ${base}.json and ${base}.md`);
  if (flags.keep || flags.golden) log(`reuse this seed with --golden ${goldenDir}`);
  console.log(JSON.stringify(result, null, 2));
  console.error(`\n${renderGate(result.gate)}`);
};

try {
  await main();
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await cleanup();
}
