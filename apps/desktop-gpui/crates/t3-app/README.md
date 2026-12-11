# t3-app

Phase 1 native desktop shell (`t3-gpui` binary): starts the bundled server through `t3-server-host`,
connects with `t3-client`, follows `t3-state`, and shows projects, threads and a read-only,
virtualized thread timeline. No composer, sending, approvals or settings (Phase 2).

```sh
cargo run --manifest-path apps/desktop-gpui/Cargo.toml -p t3-app
```

Development builds use the checkout's `apps/server` (`dist/bin.mjs` if built, else `src/bin.ts`) and the
home `~/.t3-gpui-dev`; release builds default to `~/.t3`, like Electron. Automated runs (any automation
flag below, `T3_APP_IT`, `T3_GPUI_CONTROL_SOCKET`) must name their home explicitly. Development builds and
automated runs refuse a home inside a live install unless `T3_GPUI_ALLOW_LIVE_HOME=1` is set: `.t3` under
the account home (password database) and under `$HOME`, and a `T3CODE_HOME` under the account home. Paths
are compared after resolving symlinks and `..`; if no home can be determined the run is refused. Empty
environment variables count as unset.

| Flag (env)                                            | Meaning                                                                        |
| ----------------------------------------------------- | ------------------------------------------------------------------------------ |
| `--base-dir` (`T3CODE_HOME`)                          | T3 home passed to the server                                                   |
| `--port` (`T3CODE_PORT`)                              | server port; default: first free from 3773                                     |
| `--window-size WxH` (`T3_GPUI_WINDOW_SIZE`)           | logical window size, default 1100x780                                          |
| `--open-thread first\|<id>` (`T3_GPUI_OPEN_THREAD`)   | open a thread as soon as the shell lists it                                    |
| `--quit-after-open-ms` (`T3_GPUI_QUIT_AFTER_OPEN_MS`) | quit that long after the thread first renders                                  |
| `--ready-file` (`T3_GPUI_READY_FILE`)                 | also write the ready line here                                                 |
| `--bench-scroll-ms` (`T3_GPUI_BENCH_SCROLL_MS`)       | scroll the opened thread and print `T3_GPUI_FRAME_STATS` (needs `bench-probe`) |
| `--repo-root`, `--node`                               | server checkout and Node binary (development layout)                           |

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

`--bench-scroll-ms` needs the opt-in `bench-probe` Cargo feature (`cargo build --release -p t3-app
--features bench-probe`); without it the flag is refused at startup and GPUI is built without its
`profiler` feature, which otherwise allocates a frame journal and per-window histograms and records every
frame even while tracing is off. The perf-gate binary is built with the feature, so that profiler
bookkeeping is counted against GPUI in the measurement — conservative for the gate. The `control-socket`
feature implies `bench-probe`.

Each bench step dispatches one synthetic wheel event through the window's input path as a next-frame
callback, i.e. just before the draw that is measured, never during a draw. A draw is paired with GPUI's
present the way GPUI's own profiler pairs them (one pending draw, replaced by a newer draw, consumed by the
next present), and only this window's events count; a dropped draw or present loses that one sample.
`frameWorkMs` is measured
from `FrameTiming::draw_start` to the paired `PresentTiming::present_end`; on macOS that end is
immediately after `PlatformWindow::draw` returns. This shell paints no native views and normally uses the
non-transactional present path, so that return is the return of the frame's last Metal command-buffer
commit apart from a small amount of outer-platform bookkeeping. If GPUI's transactional present path is
active, `waitUntilScheduled()` and `drawable.present()` after commit are inside the measurement; GPUI does
not expose hooks that would let this crate subtract them. GPUI rev 531fd5d also does not expose whether
`CAMetalLayer.nextDrawable()` blocked inside presentation, so a raw interval can include a drawable wait.
A measuring session (`--bench-scroll-ms`, or the control socket's `scroll`/`type`) therefore sets
`CAMetalLayer.displaySyncEnabled = NO` and restores it afterwards, which stops `nextDrawable` waiting for vsync
without touching GPUI; `T3_GPUI_FRAME_WORK_METHOD=raw` skips that for before/after comparison. The method used
is reported as `frameWorkMethod`. GPU execution time after commit is not included.

## Control socket

`cargo build --release -p t3-app --features control-socket`, then run with
`T3_GPUI_CONTROL_SOCKET=<path>` under an isolated `T3CODE_HOME`. The protocol is
[docs/control-socket.md](../../docs/control-socket.md); `bench/drivers/gpui.mjs` is its main client. The socket
lives in a 0700-style directory owned by the user (checked before and after binding), is created with mode 0600,
refuses other users' connections, never listens on TCP and is removed on quit, panic and signal exits. The
feature is rejected by `compile_error!` together with `distribution`, and
`scripts/check-distribution-features.sh` asserts a distribution build resolves neither it nor `bench-probe`
nor GPUI's `profiler`.

`ready` waits until the sidebar has rendered, and, once a thread is open, until at least one of its rows has
painted. The tree's timeline children are the rows of the last draw (their bounds are recorded as they paint,
because GPUI reports none for a list pinned to its end); `contentHeight` is an estimate (see the spec).
