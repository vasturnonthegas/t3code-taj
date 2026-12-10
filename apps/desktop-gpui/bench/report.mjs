const ms = (value) => (value === null || value === undefined ? "UNMEASURED" : `${value}`);
const row = (name, stat, unit) =>
  `| ${name} | ${ms(stat.median)} ${unit} | ${ms(stat.p95)} ${unit} | ${ms(stat.min)} – ${ms(stat.max)} | ${stat.runs} |`;

/** Markdown for one result file; shared by every driver so tables stay comparable. */
export const renderMarkdown = (result) => {
  const { metrics, config, machine, seed } = result;
  const frames = metrics.scrollFrameWork.pooledMs;
  const keys = metrics.keypressToPaint.pooledMs;
  const hz = result.displayHz;
  const size = result.runs[0]?.viewport;
  const viewport = size
    ? `${size.width}x${size.height} CSS px at ${size.devicePixelRatio}x`
    : "unknown";
  return `# Baseline: ${result.driver}${config.quick ? " (QUICK RUN, not a baseline)" : ""}

${result.description}. Measured ${result.measuredAt} at commit \`${result.commit}\`.
Machine: ${machine.chip}, ${machine.cores} cores, ${machine.memory}, ${machine.os}, Node ${machine.node}.
Display cadence while idle: ${ms(hz.median)} Hz (median rAF rate).

Workload: one project, one thread of ${seed ? seed.messages : config.messages} messages
(\`${config.profile}\` profile${seed ? `, ${seed.turnItems} timeline items` : ""}), viewport ${viewport},
${config.runs} fresh launch${config.runs === 1 ? "" : "es"} (N=${config.runs}), idle window ${config.idleSeconds}s, scroll window ${config.scrollSeconds}s, ${config.keys} keystrokes.
With N=${config.runs}, "p95 across runs" is effectively the worst run.

## Memory (all processes: main, renderer, GPU, utility, bundled server)

| Metric | Median | p95 across runs | Range | Runs |
| --- | --- | --- | --- | --- |
${row(`Total RSS, idle ${config.idleSeconds}s on thread view`, metrics.rssIdleMb, "MB")}
${row("Total RSS, after scrolling", metrics.rssAfterScrollMb, "MB")}
${row("Footprint, idle (macOS phys_footprint)", metrics.footprintIdleMb, "MB")}
${row("Footprint, after scrolling", metrics.footprintAfterScrollMb, "MB")}

RSS is \`ps\` RSS summed over the process tree rooted at the launched PID. It counts shared framework
pages once per process, so it over-reports; footprint is shown for reference. The kill gate uses RSS.
RSS can fall while the app is busy because macOS compresses idle pages (footprint rises over the same
window), so compare RSS runs only when both sides are sampled at the same point in the sequence.

## Latency

| Metric | Median | p95 across runs | Range | Runs |
| --- | --- | --- | --- | --- |
${row("Cold start to interactive (spawn to thread list rendered and composer focused)", metrics.coldStartMs, "ms")}
${row("Open the big thread (click to scrollable timeline)", metrics.threadOpenMs, "ms")}

## Scroll frame time (${frames.n} scrolling frames pooled across runs)

| Measure | p50 | p95 | p99 | max |
| --- | --- | --- | --- | --- |
| Frame work: main-thread rAF start to after paint (ms) | ${frames.p50} | ${frames.p95} | ${frames.p99} | ${frames.max} |
| Frame interval: time between scrolling frames (ms) | ${metrics.scrollFrameInterval.pooledMs.p50} | ${metrics.scrollFrameInterval.pooledMs.p95} | ${metrics.scrollFrameInterval.pooledMs.p99} | ${metrics.scrollFrameInterval.pooledMs.max} |

Per-run p95 of frame work: median ${ms(metrics.scrollFrameWork.perRunP95Ms.median)} ms, worst ${ms(metrics.scrollFrameWork.perRunP95Ms.max)} ms.
The kill gate's "p95 frame time <= 8 ms" is read as frame work, because on a 120 Hz display the frame interval
cannot go below about 8.3 ms.

## Keypress to paint in the composer (${keys.n} keystrokes pooled)

| p50 | p95 | p99 | max |
| --- | --- | --- | --- |
| ${keys.p50} ms | ${keys.p95} ms | ${keys.p99} ms | ${keys.max} ms |

## Method

- **Isolation.** Each run copies a seeded home to a temp dir and launches with \`HOME\` and \`T3CODE_HOME\` pointing into
  it, a free \`T3CODE_PORT\`, and auto-update off. \`~/.t3\` is never read or written. The seeded home is cleaned up afterwards.
- **Seeding.** The source server plus the \`Replay (dev)\` provider (registered in the isolated \`settings.json\`) replays two real
  \`bench-heavy\` turns through the CLI. Turn 2 is then cloned into ${seed ? seed.runs - 2 : "N"} more runs straight into
  \`statev2.sqlite\` (new run, node, message and item IDs; timestamps spread 90 s apart), giving ${seed ? seed.messages : config.messages} messages.
  \`chat\` keeps user and assistant messages; \`heavy\` also clones the tool, reasoning and todo items.
  Every message repeats one markdown reply, so rendering cost is uniform.
- **Launch.** \`electron dist-electron/main.cjs --remote-debugging-port\` with Chromium's mock keychain and
  occlusion/background throttling disabled. Pids are captured at spawn; teardown kills only that tree.
- **Memory.** \`ps\` over the tree rooted at the spawned PID. Idle is sampled after the thread has been open for
  ${config.idleSeconds}s untouched. After-scroll is sampled 2 s after the scroll window.
- **Cold start.** \`performance.now()\` at spawn, polled every ~20 ms over CDP until a sidebar thread row exists and
  \`.composer-tiptap\` accepts focus.
- **Scroll.** \`Input.synthesizeScrollGesture\` wheel gestures (6,000 px at 6,000 px/s towards older messages; turn around at the top once no older page loads)
  on \`.messages-timeline-scroll\`; a rAF probe records every frame in which \`scrollTop\` changed.
- **Keystrokes.** \`Input.dispatchKeyEvent\` keydown with text, one every ~30 ms plus paint wait; latency is the keydown
  event timestamp to the first task after the next frame's style, layout and paint.

## Limits of this baseline

- Production bundles (\`vp run build:desktop\`) run from the worktree with an unpackaged Electron binary. It is not an
  asar-packaged, signed \`.app\`; renderer, server and GPU/utility process mix are the same, startup could differ slightly.
- Frame work is main-thread time only. GPU raster and composite time is not captured (no Tracing).
- Synthetic wheel gestures are not trackpad momentum scrolling. Keystroke latency excludes the OS-to-app input hop.
- The window is real, on the host display, so another app drawing GPU load can add noise.
`;
};
