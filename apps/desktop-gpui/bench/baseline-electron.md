# Baseline: electron

Electron 44.10.1, unpackaged production bundles (vp run build:desktop). Measured 2026-12-10T23:14:03.263Z at commit `dd01e76e75d428289b2b5e0f9e5ffdd38efc663f` (clean tree).
Machine: Apple M5 Max, 18 (6 Super and 12 Performance) cores, 48 GB, Darwin 25.6.0 (darwin arm64), Node v26.5.0.
Display cadence while idle: 120.48 Hz (median).

Workload: one project, one thread of 5000 messages
(`chat` profile, 5032 timeline items, 2410 distinct assistant texts), viewport 1100x780 logical px at 2x,
5 fresh launches (N=5), idle window 30s, scroll window 20s, 200 keystrokes.

## Gate (decision D10)

```text
Gate D10 (electron): eligible
  RSS   median over runs of idle total process-tree RSS: 774.55 MB   per run [774.55, 677.19, 680, 990.53, 805.78]
        GPUI must be <= 0.6 x Electron, i.e. <= 464.7 MB against this baseline
  Frame median over runs of per-run p95 frameWorkMs: 5.4 ms   per run [5, 7, 7.3, 5.4, 5.2]   (limit 8 ms; Electron also meets it)
        pooled p95 (reported): 5.9 ms
  Reported only: footprint idle 634.4 MB, footprint after scroll 769.3 MB, cold start 2118.67 ms, keypress p95 4.8 ms, frame interval p95 10.3 ms
```

Gate statistics are medians over the 5 runs; with N=5 a p95 across runs is just the worst run, so none is used
for memory. Frame work gates on the median of the per-run p95; the pooled p95 is printed beside it. Footprint,
cold start, keypress latency, frame interval and the `heavy` profile are reported, not gating.

## Memory (Electron: every process in the tree)

| Metric                                 | Median    | Range              | Per run                             |
| -------------------------------------- | --------- | ------------------ | ----------------------------------- |
| Total RSS, idle 30s on thread view     | 774.55 MB | 677.19 – 990.53 MB | 774.55, 677.19, 680, 990.53, 805.78 |
| Total RSS, after scrolling             | 701.92 MB | 527.81 – 881.22 MB | 844.39, 603, 701.92, 527.81, 881.22 |
| Footprint, idle (macOS phys_footprint) | 634.4 MB  | 585 – 679.8 MB     | 634.4, 679.8, 676.5, 585, 600.5     |
| Footprint, after scrolling             | 769.3 MB  | 710.3 – 797.8 MB   | 756.5, 797.8, 780.2, 769.3, 710.3   |

RSS is `ps` RSS summed over the process tree rooted at the launched PID. It counts shared framework
pages once per process, so it over-reports; footprint is shown for reference. The gate uses RSS.
RSS can fall while the app is busy because macOS compresses idle pages, so compare RSS only when both sides
are sampled at the same point in the sequence.

## Latency

| Metric                                                   | Median     | Range                | Per run                                     |
| -------------------------------------------------------- | ---------- | -------------------- | ------------------------------------------- |
| Cold start to interactive                                | 2118.67 ms | 1784.02 – 4935.13 ms | 1943.96, 2310.36, 4935.13, 1784.02, 2118.67 |
| Open the big thread (click to scrollable, at the bottom) | 190.44 ms  | 172.76 – 362.57 ms   | 172.76, 362.57, 286.33, 190.44, 188.48      |

## Scroll frame time (6848 scrolling frames pooled across runs)

| Measure             | p50 | p95  | p99  | max  |
| ------------------- | --- | ---- | ---- | ---- |
| Frame work (ms)     | 1.6 | 5.9  | 8.3  | 66.1 |
| Frame interval (ms) | 8.3 | 10.4 | 17.2 | 74.4 |

Per-run p95 of frame work: median 5.4 ms, worst 7.3 ms.
Frame work (Electron) is the main-thread time from the rAF callback start to the first task after that frame's style, layout and paint; GPU raster and composite are not included. It excludes the vsync wait.
The gate reads frame work, not frame interval: on a 120 Hz display the interval cannot go below about 8.3 ms.

## Keypress to paint in the composer (1000 keystrokes pooled)

| p50  | p95    | p99      | max      |
| ---- | ------ | -------- | -------- |
| 4 ms | 7.3 ms | 18.04 ms | 119.9 ms |

## Method

- **Isolation.** Each run copies a seeded home to a temp dir and runs Electron with `HOME` and `T3CODE_HOME` pointing into
  it. `~/.t3` is never read or written. The seeded home is deleted afterwards.
- **Seeding.** The source server plus the `Replay (dev)` provider replays two real `bench-heavy` turns through the CLI. Turn 2 is
  then cloned into 2498 more runs straight into `statev2.sqlite` (new run, node, message, item and tool-call IDs; timestamps spread 90 s apart),
  giving 5000 messages. Each clone gets one of 24 markdown templates (code in several languages, lists, tables)
  with its own numbers and a distinct user prompt, so no two replies are identical.
  `chat` keeps user and assistant messages; `heavy` also clones every tool call, diff, command output, reasoning and plan item.
- **Launch.** `electron dist-electron/main.cjs --remote-debugging-port` with Chromium's mock keychain and occlusion/background throttling disabled, `T3CODE_PORT` on a free port, auto-update off. Pids are captured at spawn; teardown kills only that tree.
- **Cold start.** `performance.now()` at spawn, polled every ~20 ms over CDP until a sidebar thread row exists and `.composer-tiptap` accepts focus.
- **Scroll.** `Input.synthesizeScrollGesture` mouse-wheel gestures of 6000 px at 6000 px/s on `.messages-timeline-scroll`, starting at the bottom of the thread and moving towards older messages; when fewer than 6000 px remain above, wait up to 1500 ms (polling every 100 ms) for an older page to load, then reverse. A rAF probe records every frame in which `scrollTop` changed.
- **Keystrokes.** `Input.dispatchKeyEvent` keyDown with text then keyUp, characters from "the quick brown fox jumps over the lazy dog " cycling; the next key is sent after the previous key's paint was observed (at most 500 ms) plus 30 ms. Latency is the keydown event timestamp to the first task after the next frame's style, layout and paint.

## Limits of this baseline

- Production bundles (`vp run build:desktop`) run from the worktree with an unpackaged Electron binary, not an asar-packaged, signed `.app`; renderer, server and GPU/utility process mix are the same, startup could differ slightly.
- Frame work is main-thread time only. GPU raster and composite time is not captured (no Tracing).
- Synthetic wheel gestures are not trackpad momentum scrolling. Keystroke latency excludes the OS-to-app input hop.
- The window is real, on the host display, so another app drawing GPU load can add noise.
