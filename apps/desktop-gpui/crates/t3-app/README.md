# t3-app

Phase 1 native desktop shell (`t3-gpui` binary): starts the bundled server through `t3-server-host`,
connects with `t3-client`, follows `t3-state`, and shows projects, threads and a read-only,
virtualized thread timeline. No composer, sending, approvals or settings (Phase 2).

```sh
cargo run --manifest-path apps/desktop-gpui/Cargo.toml -p t3-app
```

Development builds use the checkout's `apps/server` (`dist/bin.mjs` if built, else `src/bin.ts`) and the
home `~/.t3-gpui-dev`; release builds default to `~/.t3`, like Electron. Debug builds refuse the live
`~/.t3` home, and automated runs (any flag below, `T3_APP_IT`, `T3_GPUI_CONTROL_SOCKET`) must name their
home explicitly.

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
Accessibility ids (`sidebar`, `thread-list`, `thread-row:<id>`, `timeline`, `message-row:<id>`,
`sync-status`) are set with `accessibility_id` and roles per ADR 0016, for the control socket's tree (1e).
