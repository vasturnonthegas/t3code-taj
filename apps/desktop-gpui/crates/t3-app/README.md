# t3-app

Phase 1 native desktop shell (`t3-gpui` binary): starts the bundled server through `t3-server-host`,
connects with `t3-client`, follows `t3-state`, and shows projects, threads and a read-only,
virtualized thread timeline. No composer, sending, approvals or settings (Phase 2).

```sh
cargo run --manifest-path apps/desktop-gpui/Cargo.toml -p t3-app
```

Development builds use the checkout's `apps/server` (`dist/bin.mjs` if built, else `src/bin.ts`) and the
home `~/.t3-gpui-dev`; release builds default to `~/.t3`, like Electron. Debug builds refuse the live
`~/.t3` home, and automated runs (any automation flag below, `T3_APP_IT`, `T3_GPUI_CONTROL_SOCKET`) must
name their home explicitly. Development builds and automated runs refuse live `~/.t3` unless
`T3_GPUI_ALLOW_LIVE_HOME=1` is set.

| Flag (env)                                            | Meaning                                                  |
| ----------------------------------------------------- | -------------------------------------------------------- |
| `--base-dir` (`T3CODE_HOME`)                          | T3 home passed to the server                             |
| `--port` (`T3CODE_PORT`)                              | server port; default: first free from 3773               |
| `--window-size WxH` (`T3_GPUI_WINDOW_SIZE`)           | logical window size, default 1100x780                    |
| `--open-thread first\|<id>` (`T3_GPUI_OPEN_THREAD`)   | open a thread as soon as the shell lists it              |
| `--quit-after-open-ms` (`T3_GPUI_QUIT_AFTER_OPEN_MS`) | quit that long after the thread first renders            |
| `--ready-file` (`T3_GPUI_READY_FILE`)                 | also write the ready line here                           |
| `--bench-scroll-ms` (`T3_GPUI_BENCH_SCROLL_MS`)       | scroll the opened thread and print `T3_GPUI_FRAME_STATS` |
| `--repo-root`, `--node`                               | server checkout and Node binary (development layout)     |

Stdout signals: `T3_GPUI_READY {…}` (thread list rendered), `T3_GPUI_THREAD_OPEN {…}`,
`T3_GPUI_FRAME_STATS {…}`.

```sh
cargo test -p t3-app                                              # unit + GPUI view tests
T3_APP_IT=1 T3_APP_IT_SEED_DB=<statev2.sqlite> cargo test -p t3-app --test live -- --nocapture
```

The live test needs a display, `vp i`, and copies the seed database into a fresh home under `$TMPDIR`.
Accessibility ids (`window`, `sidebar`, `thread-list`, `thread-row:<id>`, `timeline`,
`message:<messageId>`, `item:<turnItemId>`, `button:load-earlier`, `sync-status`) are set with
`accessibility_id` and roles per ADR 0016, for the control socket's tree (1e).

`--bench-scroll-ms` enables GPUI's `profiler` frame events only for the bench. `frameWorkMs` is measured
from `FrameTiming::draw_start` to the matching `PresentTiming::present_end`; on macOS that end is
immediately after `PlatformWindow::draw` returns. This shell paints no native views and normally uses the
non-transactional present path, so that return is the return of the frame's last Metal command-buffer
commit apart from a small amount of outer-platform bookkeeping. If GPUI's transactional present path is
active, `waitUntilScheduled()` and `drawable.present()` after commit are inside the measurement; GPUI does
not expose hooks that would let this crate subtract them. GPUI rev 531fd5d also does not expose whether
`CAMetalLayer.nextDrawable()` blocked inside presentation, so any such drawable wait is included as well.
GPU execution time after commit is not included.
