# t3-server-host

Launches, proves, authenticates to, supervises, and stops the local T3 server for the native GPUI desktop client. It is a port of Electron's backend manager (`apps/desktop/src/backend/`), not a new design. It has no GPUI or `t3-contracts` dependency.

```rust
let mut config = ServerHostConfig::new(ServerLayout::Development { repo_root }, base_dir);
config.node = node_path; // packaged apps pass their bundled Node
let host = ServerHost::launch(config)?;  // returns at once; supervision runs on a thread
let events = host.events();             // Receiver<HostEvent>, drained from GPUI's executor
let conn = host.wait_ready(timeout)?;   // { http_base_url, ws_url, bearer_token, pid }
host.shutdown();                        // or drop: same, waits for the process to exit
```

**Why blocking threads.** GPUI has its own executor, and the host does a small amount of I/O: one child, one control pipe, and a few loopback HTTP requests. A supervisor thread plus `std::sync::mpsc` events needs no runtime and works with any executor. A tokio dependency would bring a second runtime into the app for little benefit.

## Lifecycle

```
launch(config)
  │ select port (fixed, or scan from 3773: must bind on 127.0.0.1, 0.0.0.0 and ::)
  │ bootstrap secret := random 32 bytes (one per host)
  ▼
┌─ run ───────────────────────────────────────────────────────────────────────────┐
│ entry missing? ──────────────────────────────────────────────────────► restart │
│ readiness secret := random 32 bytes (fresh per launch)                          │
│ spawn: node <entry> --bootstrap-fd 3 --base-dir <base>   (own session/group)    │
│   fd 3 ← one JSON line {mode:"desktop", port, t3Home, host:127.0.0.1,           │
│          desktopBootstrapToken, desktopBootstrapSecret, desktopReadinessSecret, │
│          desktopTelemetryControlFd:5 (control mode)}, then closed               │
│   fd 5 → control channel (control mode)                                         │
│ Started{pid}                                                                    │
│   startup output → DatabaseMigrationProgress(Some({current, total}) | None)     │
│   control mode: wait for {"type":"serverReady"} on fd 5, then one               │
│                 GET /.well-known/t3/desktop-readiness?challenge=<fresh>         │
│                 must return HMAC(readinessSecret, "t3-desktop-readiness:"+c)    │
│   proof mode:   poll that endpoint every 100 ms (1 s per request) until valid   │
│   (no proof → no credential is ever sent; each readiness-timeout window emits   │
│    StartupFailure unless the output shows a database migration in progress)    │
│ ready: restart_attempt := 0                                                     │
│   token cached? reuse : POST /oauth/token with                                  │
│     subject_token = HMAC(bootstrapSecret, "t3-desktop-bootstrap:"+⌊now/12h⌋)    │
│     (retry 502/503/504/connect/timeout every 500 ms for ≤ 60 s while ready)     │
│ Ready{http_base_url, ws_url, bearer_token, pid}                                 │
│ child exits → waitid(WEXITED | WNOWAIT); zombie leader reserves the group id    │
│ sweep before reap: SIGTERM -pid, ≤ 5 s, SIGKILL -pid, ≤ 1 s                     │
│ waitpid + close signal gate under one lock; drain the last output (≤ 5 s)       │
│ Exited{pid, reason, code}                                                       │
└──────────────┬──────────────────────────────────────────────────────────────────┘
               │ code 78 → StateDirOwned, supervision stops (no restart)
               ▼
restart: delay = min(500 ms · 2^attempt, 10 s); attempt += 1; RestartScheduled
         attempt ≥ 3 or code 77 → StartupFailure with the last run's output tail; then run again

shutdown/drop: SIGTERM -pid → wait ≤ 5 s → SIGKILL if needed → await watcher sweep and reap → Stopped
```

## Electron behaviors ported

| Behavior                                                                                                                                                             | Electron source                                                                                                                                                                  |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Dev entry `rootDir/apps/server/dist/bin.mjs`, cwd = repo root; packaged entry `<serverRoot>/apps/server/dist/bin.mjs`, cwd = home                                    | `apps/desktop/src/app/DesktopEnvironment.ts:165-170,211,213`                                                                                                                     |
| Port: configured, else first port from 3773 that binds on 127.0.0.1, 0.0.0.0 and ::; chosen once, reused across restarts                                             | `apps/desktop/src/app/DesktopApp.ts:51-53,93-125,259`                                                                                                                            |
| Args `<entry> --bootstrap-fd 3`; one newline-terminated `DesktopBackendBootstrap` JSON on fd 3                                                                       | `apps/desktop/src/backend/DesktopBackendConfiguration.ts:544-576`, `DesktopBackendManager.ts:464,486-492,517-528`, `packages/contracts/src/desktopBootstrap.ts:10-36`            |
| Env: inherit parent env, clear `DESKTOP_BACKEND_ENV_NAMES`, set `T3CODE_DESKTOP_HOST_SCOPE` from the persisted `desktop-host-scope` file                             | `DesktopBackendConfiguration.ts:80-90,133-134,255-282,578-585`                                                                                                                   |
| Bootstrap secret generated once per host; launch token derived from it at config time                                                                                | `DesktopBackendConfiguration.ts:796-816,834-850`                                                                                                                                 |
| Control channel on fd 5; readiness = `serverReady` line; other control lines drained and ignored                                                                     | `DesktopBackendConfiguration.ts:555-556`, `DesktopBackendManager.ts:550-587,641-665`                                                                                             |
| HTTP readiness proof: fresh 32-byte secret per launch, fresh 16-byte challenge per poll, 100 ms interval, 1 s request timeout, non-matching answers keep polling     | `DesktopBackendConfiguration.ts:818-832`, `DesktopBackendManager.ts:47-49,387-423`, `packages/shared/src/httpReadiness.ts`, `packages/shared/src/desktopReadinessProof.ts:6-30`  |
| Readiness timeout 3 min, repeated while the child lives; each timeout reports a startup failure unless migrations are running                                        | `DesktopBackendManager.ts:47,640-676,710-714,1124-1142`, `packages/shared/src/databaseMigrationLog.ts:5-16`                                                                      |
| Startup stdout/stderr update the migration step; finish, readiness or run exit clears it. Late subscribers can read `snapshot().migration_progress`.                 | `apps/desktop/src/backend/DesktopBackendManager.ts:1030-1033,1104-1106,1124-1131,1144-1169`, `packages/shared/src/databaseMigrationLog.ts:18-42`                                 |
| Token derivation `HMAC-SHA256(secret, "t3-desktop-bootstrap:" + ⌊now/43 200 000⌋)` (checked against TS vectors in `tests/vectors.json`)                              | `packages/shared/src/desktopBootstrapToken.ts:6-36`                                                                                                                              |
| Exchange: current-window token, `POST /oauth/token` token-exchange form, label "T3 Code Desktop", device type desktop, 10 s per attempt, transient retry 500 ms/60 s | `apps/desktop/src/backend/DesktopLocalEnvironmentAuth.ts:20-35,73-134`, `packages/client-runtime/src/authorization/remote.ts:29-43,147-172`                                      |
| Bearer token cached for the host's lifetime and reused after restarts                                                                                                | `DesktopLocalEnvironmentAuth.ts:73-82,133`                                                                                                                                       |
| Restart backoff `min(500 ms · 2^attempt, 10 s)`; reset on ready; startup failure at attempt ≥ 3 or exit 77                                                           | `DesktopBackendManager.ts:43-44,61,335-336,1090-1105,1191-1255`                                                                                                                  |
| Exit 78 (state dir owned) stops supervision instead of restarting                                                                                                    | `DesktopBackendManager.ts:978,1049-1057`, `packages/contracts/src/desktopBootstrap.ts:5-8`                                                                                       |
| Missing entry and spawn failure schedule a restart                                                                                                                   | `DesktopBackendManager.ts:952-955,1175-1178`                                                                                                                                     |
| Exit reasons `code=N` / `killed by SIGNAME`; output tail of 4 000 UTF-16 units attached to startup failures                                                          | `DesktopBackendManager.ts:62,725-753,763-769,809-814,1144-1152,1220-1225`                                                                                                        |
| Child leads its own process group (Node `detached`, i.e. `setsid`); stop = SIGTERM to the group, 5 s grace, SIGKILL to the group, then wait for exit                 | `DesktopBackendManager.ts:51-57,524-525`, `.repos/effect/packages/platform/node-shared/src/internal/nodeChildProcessSpawner.ts:45`, `NodeChildProcessSpawner.ts:126-128,523-633` |
| After the leader exits, remaining group members are swept (SIGTERM, grace, SIGKILL)                                                                                  | `NodeChildProcessSpawner.ts:700-716,735-740`                                                                                                                                     |
| Stop on drop (Electron adds a scope finalizer)                                                                                                                       | `DesktopBackendManager.ts:1359`                                                                                                                                                  |
| Output captured and appended to a log file per run                                                                                                                   | `DesktopBackendManager.ts:522-523,608-633,1081-1083`                                                                                                                             |

## Deliberate differences

- **Explicit `--base-dir`.** Electron puts the home only in `bootstrap.t3Home`. An inherited `T3CODE_HOME` outranks that, while `--base-dir` outranks both (`apps/server/src/cli/config.ts:332-339`). The host passes both, so the base dir it is given is the one that is used.
- **Control-channel readiness also checks the HTTP proof once.** Electron trusts `serverReady` alone. The host also gives the local server a readiness secret and checks the proof once before it sends a credential, so the URL it authenticates against belongs to this child and not to another listener on the same port. If the check fails, the host reports a startup failure and terminates the run.
- **Telemetry, browser and update fds (Phases 3/4).** The host does not yet supply fds 4, 6 and 7, `resourceMonitorPath`, OTLP settings or `desktopAppUpdate`. The server treats absent fds as unavailable (`apps/server/src/resourceTelemetry/DesktopTelemetryReceiver.ts:453-456,538,562`).
- **Login-shell environment beyond PATH (Phase 2).** Today the host omits `shellEnvironmentPrepared` so the server hydrates PATH (`packages/contracts/src/desktopBootstrap.ts:22-23`, `apps/server/src/os-jank.ts:150-194`). This does not capture login-shell-only `SSH_AUTH_SOCK`, `LANG`/`LC_*`, CA certificate settings and other toolchain variables. Electron captures that allowlist and retries discovery (`apps/desktop/src/shell/DesktopShellEnvironment.ts:103-136,158-166,851-928`). The host also omits `T3CODE_DESKTOP_SHELL_DISCOVERY_PENDING`, since only the telemetry channel can clear it.
- **Bundled Node for packaged launches (Phase 4).** Electron runs its own binary with `ELECTRON_RUN_AS_NODE=1` and, when packaged, `--require compileCache.cjs` (`DesktopBackendConfiguration.ts:568-571,580`). The native client has no embedded Node, so `config.node` names one. It defaults to `node` on `PATH`. In development, if `apps/server/dist/bin.mjs` has not been built, the host falls back to `apps/server/src/bin.ts`, which runs directly on Node's type stripping (as in `docs/wire-protocol-probe.md`).
- **`ws_url` is `ws://127.0.0.1:<port>/ws`.** Electron advertises the bare origin. The client adds `orchestrationProtocol=2` and its other query parameters.
- **Group IDs are reserved until cleanup ends.** Effect warns that once a numeric PGID is recycled, even checking it can find an unrelated group (`.repos/effect/packages/platform/node-shared/src/NodeChildProcessSpawner.ts:32-33`). The watcher is the sole reaper. It leaves the leader a zombie for the entire sweep, then locks out concurrent stop signals across `waitpid` and permanently closes the signal gate. On Darwin 25.6 a group containing just the zombie returned `-1, errno=EPERM` to `kill(-pgid, 0)` before reap. Linux returned `0`; there the watcher checks `/proc` for other group members rather than spending the grace period waiting for its own zombie.
- **Orphan-recovery records (Phase 4)** (`DesktopBackendRecovery.ts`, `DesktopBackendPool.ts:63,260`). These depend on macOS audit tokens from a native helper. A backend orphaned by a crashed host still exits on its own: the server polls its parent pid and shuts down within about 2 s, plus a 5 s grace, when the launcher disappears (`apps/server/src/launcherWatch.ts:1-67`, used at `apps/server/src/cli/server.ts:50`).
- **Home-owner preflight (Phase 4)** (`DesktopHomeOwner.ts:68`, `DesktopApp.ts:240-257`). The host relies on the server's exit 78 when another server owns the home.
- **Network exposure, Tailscale Serve, WSL and Windows (Phase 4).** The host is local-only; the backend pool and WSL preflight-failure limits are not ported. The crate refuses to compile on Windows. `HostEvent::Exited` stands in for Electron's `onShutdown` hook.
- **Harness hooks, not desktop behavior.** `ServerHostConfig::clear_env` (off by default) starts the child from an empty environment plus the env patch, so a test server sees nothing from the developer's shell. The `test-support` feature adds `ServerHost::signal_active_group`, which signals the current run's group through the same unreaped-leader gate as stop, for crash injection (`crates/t3-l3`). Because `cargo build --workspace` unifies features across members, packaging builds the app alone with `-p` and the `distribution` feature, and `t3-server-host` refuses to compile with both `distribution` and `test-support` (same pattern as the control socket, `docs/control-socket.md`).

## Packaging checklist

- The GPUI app crate must forward the marker exactly as `distribution = ["t3-server-host/distribution"]`; do not enable `test-support` outside test harnesses.
- Package only the output of `cargo build -p <app> --release --features distribution` (with the packaging target/flags added as needed), never a workspace build in which `t3-l3` may have unified `test-support` into `t3-server-host`.
- Before packaging, run `apps/desktop-gpui/scripts/check-distribution-features.sh` from anywhere in the checkout. It prints the resolved normal/build feature tree and fails if `test-support` appears.

## Tests

```bash
# unit + hermetic launch tests (fake child, impostor listener)
cargo test --locked --manifest-path apps/desktop-gpui/Cargo.toml -p t3-server-host
# plus the real server from this checkout (needs `vp i`)
T3_HOST_IT=1 cargo test --locked --manifest-path apps/desktop-gpui/Cargo.toml -p t3-server-host
```

`tests/vectors.json` was generated from `packages/shared` with `node --input-type=module`, running the TypeScript `currentDesktopBootstrapToken`, `isValidDesktopBootstrapToken`, `desktopReadinessProof`, and `isValidDesktopReadinessProof` under `Mac.layerWebCrypto`.

The real-server tests use a fresh base dir under `$TMPDIR`, with `HOME` set to it, and only signal pids the host reports for its own child. They run outside a sandbox that hides `*secret*` paths, because the server imports `packages/contracts/src/secretReference.ts`.
