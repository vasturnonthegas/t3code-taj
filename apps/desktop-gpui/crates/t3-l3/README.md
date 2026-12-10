# t3-l3

L3 integration harness: `t3-server-host` launches a real T3 server (fd-3 bootstrap, readiness
proof, bootstrap-token exchange) and `t3-client` drives it through typed RPCs and streams.

```sh
vp run --filter @t3tools/desktop-gpui l3      # T3_L3=1 cargo test -p t3-l3 --test scenarios
```

Needs `vp i` (the server runs from `apps/server/src/bin.ts`) and the pinned Rust toolchain.
Without `T3_L3=1` every scenario returns at once, so a plain `cargo test` stays hermetic.
`T3_L3_KEEP=1` keeps each temp home (with `server-output.log`) after a passing run; a failing
run always keeps it.

## Adding a scenario

```rust
#[test]
fn my_scenario() {
    let Some(h) = t3_l3::Harness::start() else { return };
    h.block_on(async {
        let session = h.session().await;
        let (project, _) = h.create_project(&session, "demo").await;
        let thread = h.launch_replay_thread(&session, &project, "t", "hi", "showcase").await;
        // typed calls and streams through `session`, `h.client()`, `h.host()`
    });
}
```

`Harness` owns a fresh T3 home under `$TMPDIR`, a server on its own port and a supervised
client, so scenarios run in parallel. The home is seeded with `Replay (dev)` as the default
model and every real provider off (mirroring `scripts/scenarios/start-app.ts`), because a
desktop-launched server does not register the replay agent itself. `Options::seed_state_db`
COPIES a `statev2.sqlite` fixture in. Drop (or `stop()`) shuts the client and host down and, for
the pids the host reported, sweeps any surviving process group. It never matches processes by
name and never touches `~/.t3`.

Other tools: `add_proxied_client` (a loopback relay that can `sever()` the socket or
`hold_replies`), `crash_server`, `wait_host_event`, `shell_snapshot`, `session_after`.
