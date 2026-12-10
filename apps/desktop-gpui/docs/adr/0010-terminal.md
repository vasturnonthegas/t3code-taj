# ADR 0010: Integrated Terminal Emulator (`alacritty_terminal`)

## Status

Accepted (Engine pre-decided: `alacritty_terminal`)

## Context

T3 Code's integrated terminal is remote-ready by design: pseudo-terminals (PTYs) live on the Node server, not inside the desktop UI process.

- **Server-side PTY ownership**: `apps/server/src/terminal/NodePtyAdapter.ts:38-42` spawns OS shells via `node-pty`, managed by `apps/server/src/terminal/Manager.ts:113-139` (up to 5,000 lines / 8 MiB persisted scrollback, 120×30 default grid, subprocess polling, and environment sanitization).
- **WebSocket RPC contract**: Clients control sessions via `terminal.open`, `terminal.attach`, `terminal.observe`, `terminal.write`, `terminal.resize`, `terminal.clear`, and `terminal.close` (`packages/contracts/src/rpc.ts:595-601`).
- **Streamed byte protocol & backpressure**: `terminal.attach` streams `TerminalAttachStreamEvent` (`snapshot`, `output`, `exited`, `closed`, `error`, `cleared`, `restarted`, `activity` — `packages/contracts/src/terminal.ts:427-506`). `apps/server/src/terminal/OutputProtocol.ts:17-64` applies a byte-windowed ACK protocol (`MAX_PENDING_CHUNKS = 8`, `MAX_PENDING_BYTES = 64 KiB`). Snapshots carry bounded UTF-8 history plus an optional `historySequenceState` so clients skip split escape sequences (`packages/contracts/src/terminal.ts:131-218,352-379`).
- **Current web/Electron renderer**: `apps/web/src/terminal/ghostty/README.md:1-19` wraps `libghostty-vt` compiled to WebAssembly (`core.ts`, Canvas 2D `renderer.ts`, DOM/IME/selection `surface.ts:549-620`) mounted inside `apps/web/src/components/ThreadTerminalDrawer.tsx:60-64`.

The GPUI desktop client replaces the Electron renderer while keeping the server PTY architecture and RPC wire protocol unchanged.

## Decision

**Embed `alacritty_terminal` (Apache-2.0) as the VT state machine + Build a clean-room MIT GPUI terminal view.**

1. **RPC byte-stream driver (no local PTY)**: Instantiate `alacritty_terminal::term::Term<T3TermEventProxy>` and `alacritty_terminal::vte::ansi::Processor` directly—bypassing `alacritty_terminal::tty::new`. Feed `snapshot.history` (respecting `historySequenceState` continuation skipping) and every `output.data` UTF-8 chunk into `processor.advance(&mut term, bytes)`. On `Event::PtyWrite(reply)`, emit `terminal.write` with `reply: true` (`packages/contracts/src/terminal.ts:301-303`) so the server deduplicates DA/DSR/DECRQM replies across attached viewers.
2. **Clean-room GPUI rendering**: Implement a GPUI `Entity` + custom `Element` (`request_layout` / `prepaint` / `paint`) that locks `Term` once per frame, iterates `term.renderable_content()`, merges contiguous same-background cells into batched `paint_quad` calls, and batches contiguous same-style foreground runs through `window.text_system().shape_line`. Compute cell metrics (`cell_width`, `line_height`) from the configured monospace font and emit debounced `terminal.resize` RPCs (`cols` 1..=1000, `rows` 1..=500) on container resize.
3. **Strict GPL boundary**: Zed's `crates/terminal` and `crates/terminal_view` prove that `alacritty_terminal` pairs well with GPUI at 120 Hz, but Zed's application crates are **GPL-3.0**. This MIT repository MUST NOT depend on, vendor, or copy code from Zed's terminal crates; only Apache-2.0/MIT crates (`alacritty_terminal`, `vte`, `gpui`) are permitted.
4. **Input, keys, and IME**: Translate GPUI `KeyDownEvent`s into xterm/VT sequences honoring `TermMode` (`APP_CURSOR`, `APP_KEYPAD`, `MODIFY_OTHER_KEYS`, `KITTY_KEYBOARD`, `SGR_MOUSE`). Implement `gpui::EntityInputHandler` on the terminal view so CJK/dead-key IME commits write UTF-8 via `terminal.write`. Chunk pastes at `TERMINAL_WRITE_MAX_LENGTH` (`65_536` UTF-16 units) with `bracketedPaste` phase metadata when `TermMode::BRACKETED_PASTE` is active (`packages/contracts/src/terminal.ts:288-325`). Intercept app-level terminal drawer/tab shortcuts before VT encoding.
5. **Selection, clipboard, and links**: Use `alacritty_terminal::selection::Selection` for cell (drag), semantic word (double-click), and line (triple-click) selection; extract selected text via `Term::bounds_to_string()` into GPUI's clipboard. Support Cmd/Ctrl-click URL and workspace file-path link detection matching `apps/web/src/terminal-links.ts`.
6. **Performance budget**: Parse incoming RPC byte chunks on a dedicated background task (or bounded per-tick budget) behind a `parking_lot::Mutex` (or snapshot swap) so high-throughput output (`yes`, builds) coalesces between vsync ticks and never stalls the UI thread. Reuse shaped line caches across unchanged rows and bundle the MIT Symbols Nerd Font fallback (`apps/web/src/terminal/ghostty/fonts/LICENSE`).

## Consequences

- **Positive**: Native GPU-rendered terminal with zero WASM/Canvas overhead; full compatibility with local, SSH, Tailscale, and T3 Connect remote PTYs; battle-tested VT100/xterm/24-bit color/reflow emulation under Apache-2.0.
- **Negative**: We own and maintain a clean-room GPUI terminal view (~1.5k–2.5k LOC for key encoding, mouse reporting, selection, scrollbar, link hit-testing, and cursor rendering) instead of reusing Zed's GPL crates.
- **Divergence from web**: Web/Android use `libghostty-vt` while GPUI uses `alacritty_terminal`. Subtle escape-sequence differences (e.g., Kitty graphics protocol, synchronized output edge cases) must be tracked in parity tests.

## Risks

- **Lock contention under flood output**: Holding the `Term` mutex during heavy `processor.advance()` bursts could block `paint()`. *Mitigation*: Process chunks in ≤ 16 KiB slices yielding between slices, and leverage server ACK backpressure (`OutputProtocol.ts:17-23`) by delaying stream ACKs when the parse queue saturates.
- **Terminal-query storms in multi-client sessions**: Both web and GPUI viewers answer DA/DSR queries. *Mitigation*: Always set `reply: true` on `Event::PtyWrite` writes so the server forwards only one viewer's response (`packages/contracts/src/terminal.ts:301-303`).
- **Keybinding / IME edge cases across OSes**: Option-as-Alt on macOS and dead keys differ from DOM `KeyboardEvent`. *Mitigation*: Port T3's shortcut precedence tests (`apps/web/src/components/ThreadTerminalDrawer.tsx:67-78`) to GPUI unit tests.

## Alternatives Considered

- **`libghostty-vt` via C FFI**: Matches web/Android byte-for-byte (MIT), and avoids VT divergence. Rejected because `alacritty_terminal` is pre-decided, pure Rust with zero Zig toolchain build dependency in Cargo, and has mature `RenderableContent` / `Selection` / reflow APIs.
- **Reuse Zed's `terminal` / `terminal_view` crates**: Rejected immediately due to GPL-3.0 copyleft incompatibility with T3 Code's MIT license.
- **`wezterm-term` (MIT)**: Rich feature set (Sixel/Kitty graphics), but heavier dependency graph and less idiomatic snapshot API for GPUI than `alacritty_terminal`.

## Sources

- `alacritty_terminal` crate (Apache-2.0): https://docs.rs/alacritty_terminal/latest/alacritty_terminal/
- Alacritty repository & license: https://github.com/alacritty/alacritty/blob/master/LICENSE-APACHE
- `vte` ANSI parser crate (Apache-2.0/MIT): https://docs.rs/vte/latest/vte/
- Zed license (GPL-3.0 for app crates, Apache-2.0 for `gpui`): https://github.com/zed-industries/zed/blob/main/LICENSE-GPL
