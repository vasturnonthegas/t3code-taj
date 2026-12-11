# t3-l3

L3 integration harness: `t3-server-host` launches a real T3 server (fd-3 bootstrap, readiness
proof, bootstrap-token exchange) and `t3-client` drives it through typed RPCs and streams.

```sh
vp run --filter @t3tools/desktop-gpui l3      # T3_L3=1 cargo test -p t3-l3 --test scenarios
```

Needs `vp i` (the server runs from `apps/server/src/bin.ts`) and the pinned Rust toolchain.
In an agent sandbox that denies reads of `*secret*` paths, run it unsandboxed: the server imports
`packages/contracts/src/secretReference.ts`. Without `T3_L3=1` every scenario returns at once, so
a plain `cargo test` stays hermetic. `T3_L3_KEEP=1` keeps each temp home (with
`server-output.log`) after a passing run; a failing run always keeps it.

## Adding a scenario

```rust
#[test]
fn my_scenario() {
    let Some(h) = t3_l3::Harness::start() else { return };
    h.block_on(async {
        let session = h.session().await;
        let (project, _) = h.create_project(&session, "demo").await;
        let thread = h.create_replay_thread(&session, &project, "t", "showcase").await;
        // subscribe first, then start the turn, so its events stream instead of being snapshotted
        h.send_message(&session, &thread, "hi").await;
        // typed calls and streams through `session`, `h.client()`, `h.host()`
    });
}
```

`Harness` owns a fresh T3 home, a server on its own port and a supervised client, so scenarios
run in parallel. The home is created with `mkdtemp` (mode 0700) under the canonical `$TMPDIR`,
which is refused if it resolves into a live install root (the account home's `~/.t3`, a distinct
`$HOME/.t3`, or a normalized `$T3CODE_HOME`) or into the independent target of that root's
`userdata` symlink. It is seeded with `Replay (dev)` as the default
model and every real provider off (mirroring `scripts/scenarios/start-app.ts`), because a
desktop-launched server does not register the replay agent itself. `Options::seed_state_db`
COPIES a `statev2.sqlite` fixture in.

The server starts from an empty environment plus `PATH`, a temp `HOME` and `TMPDIR`, and the T3
switches the harness needs (`ServerHostConfig::clear_env`), so no provider credential or
`T3CODE_*` export from the developer's shell reaches it. Fixture workspaces live under the home in
directories named by generated ids, and their git runs without the caller's `GIT_*` variables or
global/system config.

The harness never signals a process itself. `crash_server` goes through
`ServerHost::signal_active_group` (feature `test-support`), which reaches the group only while the
host has not reaped its leader. Drop (or `stop()`) shuts the client and host down; the host sweeps
each group before reaping it. Afterwards the harness only reads the process table. Surviving
groups and inspection failures are data in `StopReport` (a failing report keeps the fixture home);
scenarios assert on them through `stop()`. Drop never panics, so an unrelated test panic cannot
become an abort.

Other tools: `add_proxied_client` (a loopback relay that can `sever()` the socket,
`hold_replies`, and passively decodes what the client sent: `client_messages`),
`wait_host_event`, `shell_snapshot`, `await_project`, `session_after`.
