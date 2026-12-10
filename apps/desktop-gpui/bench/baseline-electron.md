# Baseline: electron

Electron 44.10.1, unpackaged production bundles (vp run build:desktop). Measured 2026-12-10T20:38:20.971Z at commit `5c30b614e70bf648a840c76aee085615614174a0`.
Machine: Apple M5 Max, 18 (6 Super and 12 Performance) cores, 48 GB, Darwin 25.6.0 (darwin arm64), Node v26.5.0.
Display cadence while idle: 120.48 Hz (median rAF rate).

Workload: one project, one thread of 5000 messages
(`chat` profile, 5032 timeline items), viewport 1100x780 CSS px at 2x,
5 fresh launches (N=5), idle window 30s, scroll window 20s, 200 keystrokes.
With N=5, "p95 across runs" is effectively the worst run.

## Memory (all processes: main, renderer, GPU, utility, bundled server)

| Metric                                 | Median    | p95 across runs | Range           | Runs |
| -------------------------------------- | --------- | --------------- | --------------- | ---- |
| Total RSS, idle 30s on thread view     | 686.03 MB | 769.15 MB       | 677.88 – 787.11 | 5    |
| Total RSS, after scrolling             | 591.64 MB | 694.17 MB       | 507.25 – 702    | 5    |
| Footprint, idle (macOS phys_footprint) | 679.1 MB  | 689.82 MB       | 621.3 – 691     | 5    |
| Footprint, after scrolling             | 867.9 MB  | 881.02 MB       | 838 – 882       | 5    |

RSS is `ps` RSS summed over the process tree rooted at the launched PID. It counts shared framework
pages once per process, so it over-reports; footprint is shown for reference. The kill gate uses RSS.
RSS can fall while the app is busy because macOS compresses idle pages (footprint rises over the same
window), so compare RSS runs only when both sides are sampled at the same point in the sequence.

## Latency

| Metric                                                                         | Median     | p95 across runs | Range             | Runs |
| ------------------------------------------------------------------------------ | ---------- | --------------- | ----------------- | ---- |
| Cold start to interactive (spawn to thread list rendered and composer focused) | 2192.87 ms | 3247.03 ms      | 1749.75 – 3424.78 | 5    |
| Open the big thread (click to scrollable timeline)                             | 203.7 ms   | 298.67 ms       | 182.06 – 320.98   | 5    |

## Scroll frame time (9268 scrolling frames pooled across runs)

| Measure                                               | p50 | p95  | p99  | max  |
| ----------------------------------------------------- | --- | ---- | ---- | ---- |
| Frame work: main-thread rAF start to after paint (ms) | 1.1 | 6.7  | 8.1  | 63.9 |
| Frame interval: time between scrolling frames (ms)    | 8.3 | 15.8 | 17.7 | 83.4 |

Per-run p95 of frame work: median 6.7 ms, worst 7.3 ms.
The kill gate's "p95 frame time <= 8 ms" is read as frame work, because on a 120 Hz display the frame interval
cannot go below about 8.3 ms.

## Keypress to paint in the composer (1000 keystrokes pooled)

| p50    | p95     | p99      | max     |
| ------ | ------- | -------- | ------- |
| 3.8 ms | 5.91 ms | 16.41 ms | 53.8 ms |

## Method

- **Isolation.** Each run copies a seeded home to a temp dir and launches with `HOME` and `T3CODE_HOME` pointing into
  it, a free `T3CODE_PORT`, and auto-update off. `~/.t3` is never read or written. The seeded home is cleaned up afterwards.
- **Seeding.** The source server plus the `Replay (dev)` provider (registered in the isolated `settings.json`) replays two real
  `bench-heavy` turns through the CLI. Turn 2 is then cloned into 2498 more runs straight into
  `statev2.sqlite` (new run, node, message and item IDs; timestamps spread 90 s apart), giving 5000 messages.
  `chat` keeps user and assistant messages; `heavy` also clones the tool, reasoning and todo items.
  Every message repeats one markdown reply, so rendering cost is uniform.
- **Launch.** `electron dist-electron/main.cjs --remote-debugging-port` with Chromium's mock keychain and
  occlusion/background throttling disabled. Pids are captured at spawn; teardown kills only that tree.
- **Memory.** `ps` over the tree rooted at the spawned PID. Idle is sampled after the thread has been open for
  30s untouched. After-scroll is sampled 2 s after the scroll window.
- **Cold start.** `performance.now()` at spawn, polled every ~20 ms over CDP until a sidebar thread row exists and
  `.composer-tiptap` accepts focus.
- **Scroll.** `Input.synthesizeScrollGesture` wheel gestures (6,000 px at 6,000 px/s towards older messages; turn around at the top once no older page loads)
  on `.messages-timeline-scroll`; a rAF probe records every frame in which `scrollTop` changed.
- **Keystrokes.** `Input.dispatchKeyEvent` keydown with text, one every ~30 ms plus paint wait; latency is the keydown
  event timestamp to the first task after the next frame's style, layout and paint.

## Limits of this baseline

- Production bundles (`vp run build:desktop`) run from the worktree with an unpackaged Electron binary. It is not an
  asar-packaged, signed `.app`; renderer, server and GPU/utility process mix are the same, startup could differ slightly.
- Frame work is main-thread time only. GPU raster and composite time is not captured (no Tracing).
- Synthetic wheel gestures are not trackpad momentum scrolling. Keystroke latency excludes the OS-to-app input hop.
- The window is real, on the host display, so another app drawing GPU load can add noise.
