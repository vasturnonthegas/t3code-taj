# ADR 0010: Integrated Terminal Emulator (`alacritty_terminal`)

## Status

Accepted (Engine pre-decided: `alacritty_terminal`)

## Context

T3 Code's integrated terminal is remote-ready by design: pseudo-terminals (PTYs) live on the Node server, not inside the desktop UI process.

- **Server-side PTY ownership**: The Node adapter calls `nodePty.spawn` with the requested shell, arguments, working directory, grid and environment (`apps/server/src/terminal/NodePtyAdapter.ts:357-364`). The manager sets the default history limits and grid (`apps/server/src/terminal/Manager.ts:113-139`).
- **WebSocket RPC contract**: Clients control sessions via `terminal.open`, `terminal.attach`, `terminal.observe`, `terminal.write`, `terminal.resize`, `terminal.clear`, and `terminal.close` (`packages/contracts/src/rpc.ts:595-601`).
- **Output and backpressure**: `terminal.attach` streams snapshots and session events (`packages/contracts/src/terminal.ts:491-506`). The ACK window is bounded by chunk count and bytes (`apps/server/src/terminal/OutputProtocol.ts:17-26`). The snapshot distinguishes incremental from full history and records whether an unfinished control sequence was omitted (`packages/contracts/src/terminal.ts:352-376`).
- **Current renderer**: Web uses `libghostty-vt` via WASM; its browser adapter owns rendering, input, IME and selection (`apps/web/src/terminal/ghostty/README.md:3-15`).

The GPUI desktop client replaces the Electron renderer while keeping the server PTY architecture and RPC wire protocol unchanged.

## Decision

**Embed `alacritty_terminal` (Apache-2.0) as the VT state machine + Build a clean-room MIT GPUI terminal view.**

1. **RPC byte-stream driver (no local PTY)**: Instantiate `alacritty_terminal::term::Term<T3TermEventProxy>` and `alacritty_terminal::vte::ansi::Processor` directly—bypassing `alacritty_terminal::tty::new`. Feed `snapshot.history` (respecting `historySequenceState` continuation skipping) and every `output.data` UTF-8 chunk into `processor.advance(&mut term, bytes)`. On `Event::PtyWrite(reply)`, emit `terminal.write` with `reply: true` (`packages/contracts/src/terminal.ts:301-303`) so the server deduplicates DA/DSR/DECRQM replies across attached viewers.
2. **Clean-room GPUI rendering**: Implement a GPUI `Entity` + custom `Element` (`request_layout` / `prepaint` / `paint`) that locks `Term` once per frame, iterates `term.renderable_content()`, merges contiguous same-background cells into batched `paint_quad` calls, and batches contiguous same-style foreground runs through `window.text_system().shape_line`. Compute cell metrics (`cell_width`, `line_height`) from the configured monospace font and emit debounced `terminal.resize` RPCs (`cols` 1..=1000, `rows` 1..=500) on container resize.
3. **License boundary**: Implement the view independently. Do not copy, vendor or depend on Zed's GPL terminal or terminal_view crates.
4. **Input, keys, and IME**: Reserve app shortcuts first. Encode remaining input according to `APP_CURSOR`, `APP_KEYPAD` and the negotiated mouse/keyboard flags. In [alacritty_terminal 0.26.0](https://docs.rs/alacritty_terminal/0.26.0/src/alacritty_terminal/term/mod.rs.html#53-86), `KITTY_KEYBOARD_PROTOCOL` is a mask, not an on/off switch: test `DISAMBIGUATE_ESC_CODES`, `REPORT_EVENT_TYPES`, `REPORT_ALTERNATE_KEYS`, `REPORT_ALL_KEYS_AS_ESC` and `REPORT_ASSOCIATED_TEXT` individually. xterm's `modifyOtherKeys` is not a `TermMode` flag; if needed for parity, track its negotiated level separately. Send committed IME text once via `terminal.write`; chunk pastes at 65,536 UTF-16 units without splitting surrogate pairs and use bracket markers plus `bracketedPaste` phases when `BRACKETED_PASTE` is active (`packages/contracts/src/terminal.ts:287-324`).
5. **Selection, clipboard, and links**: Use `alacritty_terminal::selection::Selection` for cell (drag), semantic word (double-click), and line (triple-click) selection; extract selected text via `Term::bounds_to_string()` into GPUI's clipboard. Support Cmd/Ctrl-click URL and workspace file-path link detection matching `apps/web/src/terminal-links.ts`.
6. **Performance budget**: Parse incoming RPC byte chunks on a dedicated background task (or bounded per-tick budget) behind a `parking_lot::Mutex` (or snapshot swap) so high-throughput output (`yes`, builds) coalesces between vsync ticks and never stalls the UI thread. Reuse shaped line caches across unchanged rows and bundle the MIT Symbols Nerd Font fallback (`apps/web/src/terminal/ghostty/fonts/LICENSE`).

## Consequences

- **Positive**: Native GPU-rendered terminal with zero WASM/Canvas overhead; full compatibility with local, SSH, Tailscale, and T3 Connect remote PTYs; battle-tested VT100/xterm/24-bit color/reflow emulation under Apache-2.0.
- **Negative**: We own and maintain a clean-room GPUI terminal view (~1.5k–2.5k LOC for key encoding, mouse reporting, selection, scrollbar, link hit-testing, and cursor rendering) instead of reusing Zed's GPL crates.
- **Divergence from web**: Web/Android use `libghostty-vt` while GPUI uses `alacritty_terminal`. Subtle escape-sequence differences (e.g., Kitty graphics protocol, synchronized output edge cases) must be tracked in parity tests.

## Risks

- **Lock contention under flood output**: Holding the `Term` mutex during heavy `processor.advance()` bursts could block `paint()`. Process bounded slices and delay stream ACKs when the parse queue saturates.
- **Terminal-query storms in multi-client sessions**: Both web and GPUI viewers answer DA/DSR queries. *Mitigation*: Always set `reply: true` on `Event::PtyWrite` writes so the server forwards only one viewer's response (`packages/contracts/src/terminal.ts:301-303`).
- **Keybinding / IME edge cases across OSes**: Test drawer shortcuts against VT input, including Option-as-Alt, dead keys, CJK commits and key release in Kitty event-reporting mode.

## Alternatives Considered

- **`libghostty-vt` via C FFI**: Matches web/Android byte-for-byte (MIT), and avoids VT divergence. Rejected because `alacritty_terminal` is pre-decided, pure Rust with zero Zig toolchain build dependency in Cargo, and has mature `RenderableContent` / `Selection` / reflow APIs.
- **Reuse Zed's `terminal` / `terminal_view` crates**: Rejected immediately due to GPL-3.0 copyleft incompatibility with T3 Code's MIT license.
- **`wezterm-term` (MIT)**: Rich feature set (Sixel/Kitty graphics), but heavier dependency graph and less idiomatic snapshot API for GPUI than `alacritty_terminal`.

## Sources

- `alacritty_terminal` crate (Apache-2.0): https://docs.rs/alacritty_terminal/latest/alacritty_terminal/
- Alacritty repository & license: https://github.com/alacritty/alacritty/blob/master/LICENSE-APACHE
- `vte` ANSI parser crate (Apache-2.0/MIT): https://docs.rs/vte/latest/vte/
- Zed license (GPL-3.0 for app crates, Apache-2.0 for `gpui`): https://github.com/zed-industries/zed/blob/main/LICENSE-GPL
