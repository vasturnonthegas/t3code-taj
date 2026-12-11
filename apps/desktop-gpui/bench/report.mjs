// Gate statistics, comparison and markdown for bench results. Imported by run.mjs; also a CLI:
//
//   node report.mjs <result.json>                     prints the gate block for one result
//   node report.mjs <electron.json> <gpui.json>       prints PASS / FAIL for the Phase 1 gate
import * as NodeFS from "node:fs";
import * as NodeURL from "node:url";

import { percentile } from "./lib/stats.mjs";

// Orchestrator decision D10 (Phase 1 hard kill gate). Change these only with a new decision.
export const GATE = Object.freeze({
  runs: 5,
  rssRatioMax: 0.6,
  frameWorkP95MaxMs: 8.0,
  minScrollFrames: 100,
  minScrolledPx: 60_000,
});

const round = (value, digits = 2) =>
  Number.isFinite(value) ? Math.round(value * 10 ** digits) / 10 ** digits : null;
const positive = (value) => Number.isFinite(value) && value > 0;
const median = (values) => (values.every(positive) ? percentile(values, 50) : null);
const ms = (value) => (Number.isFinite(value) ? `${round(value, 3)}` : "UNMEASURED");
const seedCounts = ["messages", "runs", "turnItems", "nodes", "distinctAssistantTexts"];

/** Why this result cannot serve as a gate input; empty when it can. */
const gateIneligibility = (result) => {
  const reasons = [];
  const config = result.config ?? {};
  const { seed } = result;
  if (config.quick !== false) reasons.push("not full mode");
  if (config.runs !== GATE.runs) reasons.push(`N=${config.runs}, gate needs N=${GATE.runs}`);
  if (config.profile !== "chat") reasons.push(`profile "${config.profile}", gate uses "chat"`);
  if (
    config.messages !== 5000 ||
    config.idleSeconds !== 30 ||
    config.scrollSeconds !== 20 ||
    config.keys !== 200
  )
    reasons.push("not the full 5000-message, 30s idle, 20s scroll, 200-key workload");
  if (
    !seed ||
    typeof seed.dbSha256 !== "string" ||
    !/^[a-f0-9]{64}$/.test(seed.dbSha256) ||
    typeof seed.threadId !== "string" ||
    !seed.threadId ||
    seed.profile !== config.profile ||
    seedCounts.some((key) => !Number.isSafeInteger(seed[key]) || seed[key] <= 0)
  )
    reasons.push("missing or invalid golden seed identity");
  if (seed?.messages !== config.messages)
    reasons.push("seeded message count differs from configuration");
  if (Object.values(pickMachine(result.machine)).some((v) => typeof v !== "string" || !v))
    reasons.push("missing machine identity");
  const runs = Array.isArray(result.runs) ? result.runs : [];
  if (runs.length !== GATE.runs) reasons.push(`expected ${GATE.runs} samples, got ${runs.length}`);
  const seen = new Map();
  for (const [index, run] of runs.entries()) {
    const invalid = (reason) => reasons.push(`run ${index + 1}: ${reason}`);
    if (run?.run !== index + 1) invalid(`run index ${run?.run}, expected ${index + 1}`);
    // Two runs never produce identical measurements; a repeat means a copied sample, not an independent run.
    const { run: _index, ...measurements } = run ?? {};
    const fingerprint = JSON.stringify(measurements);
    if (seen.has(fingerprint))
      invalid(`duplicates the measurements of run ${seen.get(fingerprint)}`);
    else seen.set(fingerprint, index + 1);
    const { scroll, viewport, memoryIdle } = run ?? {};
    if (run?.seededMessages !== config.messages || run?.dbSha256 !== seed?.dbSha256)
      invalid("copied seed does not match the configured message count and golden hash");
    // Electron always runs the built server; GPUI silently falls back to the much heavier source entry.
    if (result.driver === "gpui" && run?.serverEntry?.kind !== "dist")
      invalid(
        `server entry was ${run?.serverEntry?.kind ?? "not recorded"}, expected the built apps/server/dist/bin.mjs`,
      );
    if (!positive(memoryIdle?.rssMb)) invalid("missing or invalid idle RSS");
    if (!positive(memoryIdle?.footprintMb)) invalid("missing or invalid idle footprint");
    if (!positive(scroll?.frameWorkMs?.p95)) invalid("missing or invalid frameWorkMs p95");
    const n = scroll?.frameWorkMs?.n;
    if (!Number.isSafeInteger(n) || n < GATE.minScrollFrames || n !== scroll?.frames)
      invalid(`need at least ${GATE.minScrollFrames} measured scrolling frames`);
    if (
      !Number.isFinite(scroll?.scrolledPx) ||
      scroll.scrolledPx < GATE.minScrolledPx ||
      scroll.startedAtBottom !== true
    )
      invalid(`need at least ${GATE.minScrolledPx} px of scrolling starting at the bottom`);
    if (viewport?.width !== 1100 || viewport?.height !== 780 || viewport?.devicePixelRatio !== 2)
      invalid("expected viewport 1100x780 at 2x");
  }
  return reasons;
};

/**
 * The D10 gate numbers for one result:
 *  - RSS: median over runs of idle-window total process-tree RSS. Never a p95 of 5 values.
 *  - Frame: median over runs of the per-run p95 of frameWorkMs; pooled p95 is reported next to it.
 * Everything else is reported, not gating.
 */
export const computeGate = (result) => {
  const runs = Array.isArray(result.runs) ? result.runs : [];
  const rss = runs.map((run) => run?.memoryIdle?.rssMb);
  const footprint = runs.map((run) => run?.memoryIdle?.footprintMb);
  const framesP95 = runs.map((run) => run?.scroll?.frameWorkMs?.p95);
  const metrics = result.metrics;
  const reasons = gateIneligibility(result);
  const methods =
    result.driver === "gpui" ? runs.map((run) => run?.scroll?.frameWorkMethod ?? null) : undefined;
  if (methods && new Set(methods.filter((method) => method !== null)).size > 1)
    reasons.push("mixed scroll frameWorkMethod values across GPUI runs");
  const frameMedian = median(framesP95);
  return {
    definition: "D10",
    driver: result.driver,
    eligible: reasons.length === 0,
    ineligibleReasons: reasons,
    rss: {
      metric: "median over runs of idle total process-tree RSS",
      medianMb: median(rss),
      perRunMb: rss.map((value) => round(value)),
      maxMinRatio: rss.length && rss.every(positive) ? Math.max(...rss) / Math.min(...rss) : null,
      gpuiMaxRatioOfElectron: GATE.rssRatioMax,
    },
    frame: {
      metric: "median over runs of per-run p95 frameWorkMs",
      medianOfRunP95Ms: frameMedian,
      perRunP95Ms: framesP95,
      perRunMethods: methods,
      pooledP95Ms: metrics?.scrollFrameWork?.pooledMs?.p95,
      maxMs: GATE.frameWorkP95MaxMs,
      meetsFrameCriterion: positive(frameMedian) && frameMedian <= GATE.frameWorkP95MaxMs,
    },
    reported: {
      footprintIdleMedianMb: median(footprint),
      footprintIdlePerRunMb: footprint.map((value) => round(value)),
      footprintAfterScrollMedianMb: metrics?.footprintAfterScrollMb?.median,
      rssAfterScrollMedianMb: metrics?.rssAfterScrollMb?.median,
      coldStartMedianMs: metrics?.coldStartMs?.median,
      keypressP95MedianMs: metrics?.keypressToPaint?.perRunP95Ms?.median,
      frameIntervalP95MedianMs: metrics?.scrollFrameInterval?.perRunP95Ms?.median,
      profile: result.config?.profile,
    },
  };
};

const rssWarnings = (gate) =>
  Number.isFinite(gate.rss.maxMinRatio) && gate.rss.maxMinRatio > 1.25
    ? [
        `  WARNING: ${gate.driver} idle RSS max/min = ${round(gate.rss.maxMinRatio, 3)}x (> 1.25x); compare physical footprint for context.`,
      ]
    : [];

const frameMethodLines = (gate) =>
  gate.frame.perRunMethods
    ? [
        `        scroll frameWorkMethod per run [${gate.frame.perRunMethods.map((m) => m ?? "not recorded").join(", ")}]`,
      ]
    : [];

export const renderGate = (gate) => {
  const lines = [
    `Gate ${gate.definition} (${gate.driver}): ${gate.eligible ? "eligible" : `NOT ELIGIBLE (${gate.ineligibleReasons.join("; ")})`}`,
    `  RSS   ${gate.rss.metric}: ${ms(gate.rss.medianMb)} MB   per run [${gate.rss.perRunMb.join(", ")}]`,
    `        idle footprint (reported): ${ms(gate.reported.footprintIdleMedianMb)} MB   per run [${gate.reported.footprintIdlePerRunMb.join(", ")}]`,
    ...rssWarnings(gate),
    `        GPUI must be <= ${GATE.rssRatioMax} x Electron${gate.driver === "electron" && positive(gate.rss.medianMb) ? `, i.e. <= ${ms(gate.rss.medianMb * GATE.rssRatioMax)} MB against this baseline` : ""}`,
    `  Frame ${gate.frame.metric}: ${ms(gate.frame.medianOfRunP95Ms)} ms   per run [${gate.frame.perRunP95Ms.map(ms).join(", ")}]   (limit ${GATE.frameWorkP95MaxMs} ms${gate.driver === "electron" ? `; ${gate.frame.meetsFrameCriterion ? "Electron also meets it" : "Electron misses it"}` : `: ${gate.frame.meetsFrameCriterion ? "meets" : "MISSES"}`})`,
    `        pooled p95 (reported): ${ms(gate.frame.pooledP95Ms)} ms`,
    ...frameMethodLines(gate),
    `  Reported only: footprint after scroll ${ms(gate.reported.footprintAfterScrollMedianMb)} MB, cold start ${ms(gate.reported.coldStartMedianMs)} ms, keypress p95 ${ms(gate.reported.keypressP95MedianMs)} ms, frame interval p95 ${ms(gate.reported.frameIntervalP95MedianMs)} ms`,
  ];
  return lines.join("\n");
};

/** Verdict for the Phase 1 kill gate from an Electron and a GPUI result of the same workload. */
export const compareResults = (electron, gpui) => {
  const problems = [];
  if (electron.driver !== "electron")
    problems.push(`first file is driver "${electron.driver}", expected electron`);
  if (gpui.driver !== "gpui")
    problems.push(`second file is driver "${gpui.driver}", expected gpui`);
  const gates = [computeGate(electron), computeGate(gpui)];
  for (const gate of gates) {
    if (!gate.eligible) problems.push(`${gate.driver}: ${gate.ineligibleReasons.join("; ")}`);
  }
  const same = (label, a, b) => {
    if (JSON.stringify(a) !== JSON.stringify(b)) {
      problems.push(`${label} differs: ${JSON.stringify(a)} vs ${JSON.stringify(b)}`);
    }
  };
  same("machine", pickMachine(electron.machine), pickMachine(gpui.machine));
  for (const key of ["dbSha256", "threadId", "profile", ...seedCounts])
    same(`seed ${key}`, electron.seed?.[key], gpui.seed?.[key]);
  const [eg, gg] = gates;
  const rssLimit = positive(eg.rss.medianMb) ? eg.rss.medianMb * GATE.rssRatioMax : null;
  const rssLimitMb = round(rssLimit, 2);
  const comparable = positive(rssLimit) && positive(gg.rss.medianMb);
  const rssRatio = comparable ? round(gg.rss.medianMb / eg.rss.medianMb, 3) : null;
  const rssPass = comparable && gg.rss.medianMb <= rssLimit;
  const framePass = gg.frame.meetsFrameCriterion;
  const verdict = problems.length > 0 ? "INVALID" : rssPass && framePass ? "PASS" : "FAIL";
  const text = [
    `Phase 1 gate (D10): ${verdict}`,
    ...problems.map((problem) => `  invalid: ${problem}`),
    `  RSS   gpui ${ms(gg.rss.medianMb)} MB vs electron ${ms(eg.rss.medianMb)} MB = ${ms(rssRatio)}x   threshold <= ${GATE.rssRatioMax}x (${ms(rssLimitMb)} MB)   ${rssPass ? "pass" : "FAIL"}`,
    `        idle footprint (reported): gpui ${ms(gg.reported.footprintIdleMedianMb)} MB vs electron ${ms(eg.reported.footprintIdleMedianMb)} MB`,
    ...gates.flatMap(rssWarnings),
    `  Frame gpui ${ms(gg.frame.medianOfRunP95Ms)} ms (median of per-run p95)   threshold <= ${GATE.frameWorkP95MaxMs} ms   ${framePass ? "pass" : "FAIL"}   [pooled p95 ${ms(gg.frame.pooledP95Ms)} ms; electron ${ms(eg.frame.medianOfRunP95Ms)} ms]`,
    ...frameMethodLines(gg),
    "  Reported, not gating:",
    `    footprint scrolled gpui ${ms(gg.reported.footprintAfterScrollMedianMb)} MB vs electron ${ms(eg.reported.footprintAfterScrollMedianMb)} MB`,
    `    cold start         gpui ${ms(gg.reported.coldStartMedianMs)} ms vs electron ${ms(eg.reported.coldStartMedianMs)} ms`,
    `    keypress p95       gpui ${ms(gg.reported.keypressP95MedianMs)} ms vs electron ${ms(eg.reported.keypressP95MedianMs)} ms`,
    `    frame interval p95 gpui ${ms(gg.reported.frameIntervalP95MedianMs)} ms vs electron ${ms(eg.reported.frameIntervalP95MedianMs)} ms`,
  ].join("\n");
  return { verdict, rssPass, framePass, problems, text };
};

export const compareFiles = (files) => {
  try {
    const [electron, gpui] = files.map((file) => JSON.parse(NodeFS.readFileSync(file, "utf8")));
    const { text, verdict } = compareResults(electron, gpui);
    console.log(text);
    return verdict === "PASS" ? 0 : verdict === "FAIL" ? 1 : 2;
  } catch (error) {
    console.error(`Phase 1 gate (D10): INVALID\n  invalid input: ${error.message}`);
    return 2;
  }
};

const pickMachine = (machine) => ({
  chip: machine?.chip,
  cores: machine?.cores,
  memory: machine?.memory,
  os: machine?.os,
});

const driverLabel = (result) => (result.driver === "gpui" ? "GPUI" : "Electron");

const mdRow = (name, stat, unit) =>
  `| ${name} | ${ms(stat.median)} ${unit} | ${ms(stat.min)} – ${ms(stat.max)} ${unit} | ${stat.values.join(", ")} |`;

const METHOD_FALLBACK = {
  launch: "See the driver source.",
  coldStart: "Spawn to interactive, as defined in README.md.",
  scroll: "Wheel gestures on the thread timeline, as defined in README.md.",
  keystrokes: "Key events into the composer, as defined in README.md.",
  frameWork: "Driver-defined; see README.md.",
  limits: [],
};

/** Markdown for one result file; shared by every driver so tables stay comparable. */
export const renderMarkdown = (result) => {
  const { metrics, config, machine, seed } = result;
  const gate = computeGate(result);
  const method = { ...METHOD_FALLBACK, ...result.method };
  const frames = metrics.scrollFrameWork.pooledMs;
  const keys = metrics.keypressToPaint.pooledMs;
  const hz = result.displayHz;
  const size = result.runs[0]?.viewport;
  const viewport = size
    ? `${size.width}x${size.height} logical px at ${size.devicePixelRatio}x`
    : "unknown";
  const label = driverLabel(result);
  const dirty = result.git?.dirty
    ? `dirty tree (${result.git.dirtyFiles.length} changed paths)`
    : "clean tree";
  return `# Baseline: ${result.driver}${config.profile === "chat" ? "" : ` (${config.profile} profile, reported only)`}${config.quick ? " (QUICK RUN, not a baseline)" : ""}

${result.description}. Measured ${result.measuredAt} at commit \`${result.git?.commit ?? result.commit}\` (${dirty}).
Machine: ${machine.chip}, ${machine.cores} cores, ${machine.memory}, ${machine.os}, Node ${machine.node}.
Display cadence while idle: ${ms(hz.median)} Hz (median).

Workload: one project, one thread of ${seed ? seed.messages : config.messages} messages
(\`${config.profile}\` profile${seed ? `, ${seed.turnItems} timeline items, ${seed.distinctAssistantTexts} distinct assistant texts` : ""}), viewport ${viewport},
${config.runs} fresh launch${config.runs === 1 ? "" : "es"} (N=${config.runs}), idle window ${config.idleSeconds}s, scroll window ${config.scrollSeconds}s, ${config.keys} keystrokes.

## Gate (decision D10)

\`\`\`text
${renderGate(gate)}
\`\`\`

Gate statistics are medians over the ${config.runs} runs; with N=5 a p95 across runs is just the worst run, so none is used
for memory. Frame work gates on the median of the per-run p95; the pooled p95 is printed beside it. Footprint,
cold start, keypress latency, frame interval and the \`heavy\` profile are reported, not gating.

## Memory (${label}: every process in the tree)

| Metric | Median | Range | Per run |
| --- | --- | --- | --- |
${mdRow(`Total RSS, idle ${config.idleSeconds}s on thread view`, metrics.rssIdleMb, "MB")}
${mdRow("Total RSS, after scrolling", metrics.rssAfterScrollMb, "MB")}
${mdRow("Footprint, idle (macOS phys_footprint)", metrics.footprintIdleMb, "MB")}
${mdRow("Footprint, after scrolling", metrics.footprintAfterScrollMb, "MB")}

RSS is \`ps\` RSS summed over the process tree rooted at the launched PID. It counts shared framework
pages once per process, so it over-reports; footprint is shown for reference. The gate uses RSS.
RSS can fall while the app is busy because macOS compresses idle pages, so compare RSS only when both sides
are sampled at the same point in the sequence.

## Latency

| Metric | Median | Range | Per run |
| --- | --- | --- | --- |
${mdRow("Cold start to interactive", metrics.coldStartMs, "ms")}
${mdRow("Open the big thread (click to scrollable, at the bottom)", metrics.threadOpenMs, "ms")}

## Scroll frame time (${frames.n} scrolling frames pooled across runs)

| Measure | p50 | p95 | p99 | max |
| --- | --- | --- | --- | --- |
| Frame work (ms) | ${frames.p50} | ${frames.p95} | ${frames.p99} | ${frames.max} |
| Frame interval (ms) | ${metrics.scrollFrameInterval.pooledMs.p50} | ${metrics.scrollFrameInterval.pooledMs.p95} | ${metrics.scrollFrameInterval.pooledMs.p99} | ${metrics.scrollFrameInterval.pooledMs.max} |

Per-run p95 of frame work: median ${ms(metrics.scrollFrameWork.perRunP95Ms.median)} ms, worst ${ms(metrics.scrollFrameWork.perRunP95Ms.max)} ms.
${method.frameWork}
The gate reads frame work, not frame interval: on a 120 Hz display the interval cannot go below about 8.3 ms.

## Keypress to paint in the composer (${keys.n} keystrokes pooled)

| p50 | p95 | p99 | max |
| --- | --- | --- | --- |
| ${keys.p50} ms | ${keys.p95} ms | ${keys.p99} ms | ${keys.max} ms |

## Method

- **Isolation.** Each run copies a seeded home to a temp dir and runs ${label} with \`HOME\` and \`T3CODE_HOME\` pointing into
  it. \`~/.t3\` is never read or written. Run copies are discarded; \`--keep\` retains the original golden.
- **Seeding.** The source server plus the \`Replay (dev)\` provider replays two real \`bench-heavy\` turns through the CLI. Turn 2 is
  then cloned into ${seed ? seed.runs - 2 : "N"} more runs straight into \`statev2.sqlite\` (new run, node, message, item and tool-call IDs; timestamps spread 90 s apart),
  giving ${seed ? seed.messages : config.messages} messages. Each clone gets one of 24 markdown templates (code in several languages, lists, tables)
  with its own numbers and a distinct user prompt, so no two replies are identical.
  \`chat\` keeps user and assistant messages; \`heavy\` also clones every tool call, diff, command output, reasoning and plan item.
- **Launch.** ${method.launch}
- **Cold start.** ${method.coldStart}
- **Scroll.** ${method.scroll}
- **Keystrokes.** ${method.keystrokes}

## Limits of this baseline

${[...method.limits, "The window is real, on the host display, so another app drawing GPU load can add noise."].map((line) => `- ${line}`).join("\n")}
`;
};

if (
  process.argv[1] &&
  NodeURL.fileURLToPath(import.meta.url) === NodeFS.realpathSync(process.argv[1])
) {
  const files = process.argv.slice(2);
  if (files.length < 1 || files.length > 2) {
    console.error("usage: report.mjs <result.json> [<gpui result.json>]");
    process.exit(2);
  }
  if (files.length === 2) process.exit(compareFiles(files));
  const first = JSON.parse(NodeFS.readFileSync(files[0], "utf8"));
  console.log(renderGate(computeGate(first)));
}
