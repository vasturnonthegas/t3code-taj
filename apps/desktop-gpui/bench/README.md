# Desktop benchmark

Re-runnable benchmark for the Electron→GPUI desktop migration. The recorded Electron numbers are in
[baseline-electron.md](./baseline-electron.md) / [.json](./baseline-electron.json) (profile `chat`, the gate
workload) and [baseline-electron-heavy.md](./baseline-electron-heavy.md) / [.json](./baseline-electron-heavy.json)
(profile `heavy`, reported only).

```sh
vp run build:desktop                                 # production bundles the Electron driver runs
node apps/desktop-gpui/bench/run.mjs --keep          # full baseline: 5 launches; prints the golden path for reuse
node apps/desktop-gpui/bench/run.mjs --profile heavy  # tool calls, diffs, command output; writes baseline-<driver>-heavy.*
node apps/desktop-gpui/bench/run.mjs --quick         # 1 launch, short windows, writes to a temp dir; never a gate input
node apps/desktop-gpui/bench/run.mjs --driver gpui --golden <same-golden-dir>
node apps/desktop-gpui/bench/run.mjs --compare apps/desktop-gpui/bench/baseline-electron.json apps/desktop-gpui/bench/baseline-gpui.json
node apps/desktop-gpui/bench/report.mjs apps/desktop-gpui/bench/baseline-electron.json   # print one result's gate block
node --test apps/desktop-gpui/bench/test/*.test.mjs                                      # driver framing vs a fake socket server, gate rules, server-entry check
```

`--help` lists the flags and defaults. Everything runs against a throwaway home under `$TMPDIR` (fake `HOME` and
`T3CODE_HOME`, seeded by [lib/seed.mjs](./lib/seed.mjs), with an isolated git config); nothing touches `~/.t3`.
`vp run build:desktop` can rewrite `apps/desktop/src/preview/AnnotationStyles.generated.ts`; revert it, it is not part of a bench change.

## Kill gate (orchestrator decision D10)

Phase 1 passes only if the GPUI client beats Electron on the same machine, with the same seed profile, in
**full mode (never `--quick`), N=5 launches per app**:

| Criterion  | Statistic                                                                  | Threshold              |
| ---------- | -------------------------------------------------------------------------- | ---------------------- |
| RSS        | median over the 5 runs of idle-30s total process-tree RSS                  | GPUI ≤ 0.60 × Electron |
| Frame work | median over the 5 runs of the per-run p95 of `frameWorkMs` while scrolling | ≤ 8.0 ms               |

The pooled p95 of `frameWorkMs` is printed next to it. Everything else is **reported, not gating**: `phys_footprint`
(idle and after scroll), cold start, keypress latency, frame interval p95, and the `heavy` profile.
With N=5 a p95 across runs is the worst run, so no gate statistic uses one. `run.mjs --compare` prints PASS, FAIL
or INVALID (non-eligible inputs: quick mode, N≠5, non-`chat` profile, different machine, message count, seed or
viewport) with both numbers and the threshold; exit code 0, 1, 2.

Every run on both sides must use the full contract below, verify 5,000 messages in its copied database,
measure positive finite idle RSS and physical footprint, and return a positive finite frame-work p95.
Starting at the bottom, it must record at least **100 scrolling frames** (five samples in the top 5%)
and **60,000 logical px** of actual movement (half the nominal 20 s × 6,000 px/s). These floors reject
empty or token gestures; they do not assert that all 5,000 messages were displayed. A missing measurement
invalidates the comparison, not just that run. A max/min idle RSS ratio above 1.25 prints a warning,
not a different verdict; footprint alongside RSS helps distinguish noisy RSS from a change in memory use.

Electron runs the built `apps/server/dist/bin.mjs`, but the GPUI app silently falls back to `apps/server/src/bin.ts`
(much more RSS) when that build is missing. The GPUI driver therefore fails fast in preflight without the build
(`vp run --filter t3 build`), and every run records `serverEntry` from the argv of the app's own process tree;
anything other than `dist` makes the GPUI result, and so `--compare`, INVALID.

## Driver contract

`run.mjs` owns seeding, run sequencing, memory sampling and statistics. A driver only launches and drives the app and
hands back raw samples. `drivers/<name>.mjs` exports `createDriver({ repoRoot, runDir })` and optionally
`preflight({ repoRoot })` (throws before seeding when the app is not built). The Electron driver talks CDP; the GPUI
driver talks the [control socket](../docs/control-socket.md).

### Fixed conditions every driver must meet

| Condition        | Value                                                                                                                                                                                                                                                                                                                                     |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Logical viewport | **1100×780 at 2× device scale** (2200×1560 physical). `viewport()` must report what the window really has; `--compare` is INVALID if the two sides differ.                                                                                                                                                                                |
| Workload         | the seeded home: one project, one thread of 5,000 messages. Same seed on both sides.                                                                                                                                                                                                                                                      |
| Initial state    | after `openBigThread()` the timeline sits at the **bottom** (latest message). `scroll()` reports `startedAtBottom`; `false` voids the run.                                                                                                                                                                                                |
| Scroll gesture   | wheel, **6,000 px per gesture at 6,000 px/s**, direction **towards older messages** (up) from the bottom.                                                                                                                                                                                                                                 |
| Pagination wait  | when fewer than 6,000 px remain above the viewport, scroll to the very top (this is what makes older messages page in), then wait up to **1,500 ms**, polling every **100 ms**, for the content height to grow. If it grew, continue upwards; if not, the history is over: reverse for one gesture (6,000 px towards newer) and continue. |
| Scroll window    | gestures back to back until `scrollSeconds` (20 s) elapse; a gesture in flight finishes.                                                                                                                                                                                                                                                  |
| Keystrokes       | characters of `"the quick brown fox jumps over the lazy dog "` in order, cycling, into the composer (never sent). Next key goes out after the previous key's paint was observed (**at most 500 ms**) **plus 30 ms**. 200 keys.                                                                                                            |
| Idle             | after the thread is open, 30 s untouched, then memory is sampled. After-scroll memory is sampled 2 s after the scroll window.                                                                                                                                                                                                             |
| Display          | real window on the host display; occlusion/backgrounding must not throttle painting.                                                                                                                                                                                                                                                      |

### Members

| Member                   | Contract                                                                                                                                                                                                                                                                                                                      |
| ------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `description`            | String recorded in the result.                                                                                                                                                                                                                                                                                                |
| `versions`               | **Object** of strings, e.g. `{ electron: "44.10.1" }` or `{ gpui: "531fd5df", protocol: 1 }`; recorded as `driverVersions`. May be a getter filled in after `ready`.                                                                                                                                                          |
| `method`                 | Object of prose for the report: `launch`, `coldStart`, `scroll`, `keystrokes`, `frameWork` (strings) and `limits` (string array). The report prints it, so a GPUI result never carries Electron wording.                                                                                                                      |
| `launch()`               | Start the app with `runDir/home` as `HOME` and `runDir/t3` as the T3 base dir, on free ports, auto-update off. Resolves with the root PID; every process below it counts toward memory, so the server must be its child. A debug control socket (GPUI) lives **inside `runDir`** (`<runDir>/ctl.sock`, ≤ 103 bytes on macOS). |
| `waitInteractive()`      | Resolves with ms since `launch()` once the thread list is rendered and the composer can take focus.                                                                                                                                                                                                                           |
| `viewport()`             | Required. `{ width, height, devicePixelRatio }`, the real logical viewport.                                                                                                                                                                                                                                                   |
| `displayHz()`            | Optional. Measured presentation rate while idle.                                                                                                                                                                                                                                                                              |
| `openBigThread()`        | Open the only thread (5,000 messages); resolves with ms until it is scrollable **and at the bottom**.                                                                                                                                                                                                                         |
| `scroll({ durationMs })` | Scroll as specified above. Returns `{ frameWorkMs[], frameIntervalMs[], gpuTimeMs[]?, scrolledPx, gestures, startedAtBottom, scrollHeightBeforePx, scrollHeightAfterPx }`: one entry per frame in which the scroll position moved. `gpuTimeMs` is optional, reported only.                                                    |
| `typeKeys({ count })`    | Type as specified above. Returns `{ latenciesMs[], eventTimeSkewMs[]? }`, key event to the first paint containing it.                                                                                                                                                                                                         |
| `close()`                | Kill only the PIDs this driver spawned. `run.mjs` also kills a spawned PID on SIGINT/SIGTERM and forgets it after `close()`.                                                                                                                                                                                                  |

### Definitions

- **`frameWorkMs`, Electron:** main-thread time from the rAF callback start to the first task after that frame's style,
  layout and paint. GPU raster/composite is not included.
- **`frameWorkMs`, GPUI (native):** CPU time from the start of the frame's draw to the return of its Metal commit. It
  includes input handling folded into the frame, layout, paint (scene building) and encode/commit, and
  aims to exclude any wait for vsync or the drawable. It is not the interval between frames, and not the time from input event to
  the end of paint (that would include waiting for the next vsync and inflate GPUI). GPU execution time goes in `gpuTimeMs`.
  The report lists each GPUI run's `frameWorkMethod` (`display-sync-off` disables the drawable's vsync wait; `raw` leaves it unchanged) and marks a comparison INVALID if recorded methods differ, ignoring missing values from older builds.
- **`frameIntervalMs`:** time between consecutive frame starts; vsync-bound (≈ 8.3 ms at 120 Hz), reported only.
- **Keypress latency:** key event timestamp to the end of the first frame that contains the character; excludes the
  OS-to-app hop on both sides.
- **RSS:** `ps` RSS summed over the process tree rooted at the spawned PID. **Footprint:** macOS `footprint`, same tree.

## Seeding

`lib/seed.mjs` runs the source server with the `Replay (dev)` provider through two real `bench-heavy` turns, then
clones turn 2 straight into the isolated `statev2.sqlite` until the thread has the requested message count. Clones
get new ids (including tool-call and plan uuids) and one of the 24 markdown templates in
[lib/seed-content.mjs](./lib/seed-content.mjs) (several code languages, lists, tables) with its own numbers, plus a
distinct user prompt, so replies are not byte-identical. The server is registered for cleanup so SIGINT kills it, and
git runs with an isolated environment (no global config, signing or hooks).

The golden directory contains `bench-seed.json`: counts from the seeded thread and the SHA-256 of its closed,
checkpointed `statev2.sqlite`. Each launch checks its private copy against this manifest **before timing**.
The result records the manifest plus the verified count and hash for each run. Reuse the same golden for
both drivers; independently replayed seeds have different ids/timestamps even at the same message count.
Keep the golden private (it contains an isolated app home). If it is lost, collect a new pair; old results
without seed identity are not valid gate inputs.

- `chat` (default, the gate workload): user and assistant messages.
- `heavy`: also every tool call, file diff, command output, reasoning and plan item of the cloned turns.

## Results

Each `baseline-*.json` records the run config, per-run samples, seed stats, the git commit **and whether the
worktree was dirty** (`git.dirty`, `git.dirtyFiles`), the machine, the driver's versions and method, and the
computed `gate` block. A baseline taken from a dirty tree is not reproducible; commit first.
