# Desktop benchmark

Re-runnable benchmark for the Electron→GPUI desktop migration. The recorded Electron numbers
are in [baseline-electron.md](./baseline-electron.md) / [.json](./baseline-electron.json).

```sh
vp run build:desktop                                 # production bundles the Electron driver runs
node apps/desktop-gpui/bench/run.mjs                 # full baseline: 5 launches, writes baseline-<driver>.{json,md} here
node apps/desktop-gpui/bench/run.mjs --quick         # 1 launch, short windows, writes to a temp dir, prints JSON
node apps/desktop-gpui/bench/run.mjs --driver gpui   # loads drivers/gpui.mjs
```

`--help` lists the flags. Everything runs against a throwaway home under `$TMPDIR` (fake `HOME` and
`T3CODE_HOME`, seeded by [lib/seed.mjs](./lib/seed.mjs)); nothing touches `~/.t3`.

## Kill gate

The GPUI client must show at least 40% less total RSS and a scroll frame work p95 of 8 ms or less,
against the Electron numbers on the same machine and the same seeded thread.

## Plugging in a driver

`run.mjs` owns seeding, run sequencing, memory sampling and statistics. A driver only launches and
drives the app and hands back raw samples. `drivers/<name>.mjs` exports
`createDriver({ repoRoot, runDir })` returning:

| Member                    | Contract                                                                                                                                                                                                                                                                                                      |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `description`, `versions` | Strings recorded in the result.                                                                                                                                                                                                                                                                               |
| `launch()`                | Start the app with `runDir/home` as `HOME` and `runDir/t3` as the T3 base dir, on free ports. Resolves with the root PID; every process below it counts toward memory, so spawn the server as its child.                                                                                                      |
| `waitInteractive()`       | Resolves with ms since `launch()` once the thread list is rendered and the composer can take focus.                                                                                                                                                                                                           |
| `viewport()`              | Optional. `{ width, height, devicePixelRatio }` for the record.                                                                                                                                                                                                                                               |
| `displayHz()`             | Optional. Measured presentation rate while idle.                                                                                                                                                                                                                                                              |
| `openBigThread()`         | Open the only thread (5,000 messages); resolves with ms until it is scrollable.                                                                                                                                                                                                                               |
| `scroll({ durationMs })`  | Scroll the thread continuously. Returns `{ frameWorkMs[], frameIntervalMs[], scrolledPx, gestures, scrollHeightBeforePx, scrollHeightAfterPx }`, one entry per frame in which the scroll position moved. `frameWorkMs` is the CPU/main-thread cost of producing the frame, which is what the 8 ms gate reads. |
| `typeKeys({ count })`     | Type into the composer without sending. Returns `{ latenciesMs[] }`, key event to first paint containing it.                                                                                                                                                                                                  |
| `close()`                 | Kill only the PIDs this driver spawned.                                                                                                                                                                                                                                                                       |

A native client can report frame work as the time from input event to the end of its own paint
pass. It has no rAF and no CDP, so it must also expose whatever hook it needs to be scrolled and
typed into (an automation socket, or a synthetic input event injector).
