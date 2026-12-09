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

## Packaging (macOS)

One command builds an ad-hoc signed `Tern.app` that runs its own server: no source checkout and no global Node needed at runtime. It needs Apple Silicon, `vp i` done, the repo-pinned Node (`engines.node` in the root `package.json`) and `vp` on `PATH`, and Rust 1.100.

```sh
apps/desktop-gpui/packaging/build-macos.sh        # add --dmg for a disk image
# -> apps/desktop-gpui/target/release/bundle/Tern.app (~426 MB; Tern-<version>-arm64.dmg ~190 MB)
```

It runs the same steps as the release workflow's CLI archive (`vp run --filter t3 build`, the resource monitor, `node apps/server/scripts/cli.ts build-exe`, `scripts/build-cli-archive.ts`), then `cargo build --release --locked`, and assembles:

- `Contents/MacOS/tern`
- `Contents/Resources/t3-runtime/`: the server executable `t3` (Node single-executable, 153 MB), `client/` (web UI so browsers and phones can still pair, 156 MB), `node_modules/` (native addons, 88 MB), `resource-monitor/`. `t3_server::ServerCommand::locate` finds `t3` here.
- `Contents/Resources/Tern.icns` (from `packaging/icon/tern.svg`; `node packaging/icon/render.mjs` regenerates it) and `THIRD_PARTY_NOTICES.txt` (Rust crates in `tern`, the embedded Node.js, and the server's `client/third-party-licenses.json`).
- `Contents/Info.plist` from `packaging/macos/Info.plist`: bundle id `dev.vasturnonthegas.tern`, the `tern` URL scheme, version from `Cargo.toml`.

A local build carries no quarantine flag, so dragging it to /Applications just works. A copy that was downloaded is blocked by Gatekeeper because it is not notarized: open it once, then allow it under System Settings → Privacy & Security → Open Anyway (or `xattr -dr com.apple.quarantine /Applications/Tern.app`). Tern uses its own home (`~/Library/Application Support/Tern/t3-home`), so it runs beside the Electron app.

To check a build, run the bundled binary with a scratch home and look for the runtime path in the process list (`open -n` is fine outside agent sandboxes):

```sh
TERN_T3_HOME=/tmp/tern-home TERN_CLIENT_DIR=/tmp/tern-client Tern.app/Contents/MacOS/tern
```

### Signed releases (not done yet)

- **Signing:** `TERN_SIGN_IDENTITY="Developer ID Application: …"` signs the runtime (through `T3CODE_CLI_MAC_SIGN_IDENTITY`, with the JIT entitlements in `apps/server/resources/cli-entitlements.plist`) and `tern` with the hardened runtime and `packaging/macos/entitlements.plist`.
- **Notarization:** submit the signed `.dmg` with `xcrun notarytool submit --wait` (App Store Connect key, as `APPLE_API_KEY*` in the release workflow), then `xcrun stapler staple` the `.dmg`.
- **Updates:** none yet. The Electron app's `electron-updater` feed cannot serve Tern; use `cargo-packager-updater` or a small GitHub-release feed.
- **CI:** one macOS arm64 job in the release workflow that reuses the CLI archive the workflow already builds (download it instead of rebuilding), runs `build-macos.sh --dmg` with the signing secrets, notarizes, and uploads the `.dmg`. Intel Macs need an x64 server executable, which the release workflow does not build yet.
