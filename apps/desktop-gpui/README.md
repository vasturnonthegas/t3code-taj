# Tern (GPUI desktop client)

An unofficial, experimental native desktop client based on the T3 Code source code, written in Rust on [GPUI](https://github.com/zed-industries/zed) via `gpui-kit` (Apache-2.0). It talks to the existing Node server over the same `t3` WebSocket protocol and runs it as a sidecar.

## Build

Needs Rust 1.100 (`rust-toolchain.toml`). Run cargo from this directory.

```sh
cargo build                          # target/debug/tern
cargo build --features t3_app/drive  # with the automation driver
cargo test
cargo clippy --workspace --all-targets --features t3_app/drive -- -D warnings
```

Never depend on Zed's GPL crates (`editor`, `terminal`, `terminal_view`, `markdown`, `ui`, `component`, `language`, `rope`).

## Crates

`t3_app` is the binary and wires everything. Each other crate under `crates/` owns one area; read its `lib.rs` header. Data flows `t3_server` (sidecar) → `t3_client` (tokio, wire) → `t3_state` (GPUI entity) → view crates. `t3_protocol` holds the wire types; `t3_chat_model` is the pure timeline model.

## Element ids

Every interactive element gets `.id("area.thing")` and the same string as `.accessibility_id(..)`, plus a role and label. Tests (`#[gpui_kit::test]`, see `crates/t3_threads/tests/ui.rs`) and the driver find elements by that id.

## Automation driver

A `--features t3_app/drive` build starts an in-process driver when `T3_DRIVE_DIR` is set. It renders the window itself, so it works for hidden windows and needs no macOS permissions.

```sh
export T3_DRIVE_DIR=$PWD/../../.t3/drive-1   # per instance; .t3 is gitignored
T3_DRIVE_DIR=$T3_DRIVE_DIR T3_DRIVE_PORT=0 target/debug/tern --hidden &
target/debug/t3-drive ping
target/debug/t3-drive screenshot --out $T3_DRIVE_DIR/shots/1.png
target/debug/t3-drive tree --text
target/debug/t3-drive click --id sidebar.settings
target/debug/t3-drive wait-for --state /app/route/kind=settings
target/debug/t3-drive type "hello" ; target/debug/t3-drive key enter
target/debug/t3-drive quit
```

`state` returns `{app: <AppState::to_json>, os_window, gpui_window}`; `wait-for --state` pointers use the same shape. Launch the app outside the agent sandbox (it blocks window-server access); drive it from inside (loopback TCP and the file spool both cross it).
