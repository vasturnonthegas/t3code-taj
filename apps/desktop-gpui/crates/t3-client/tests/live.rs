//! End-to-end against the real Node server. Opt in with `T3_CLIENT_IT=1`; needs `vp i`.
//!
//! Launches one disposable server with an explicit `--base-dir` under `$TMPDIR` (never the
//! user's real data), mints a one-time pairing code with the server's own CLI against that
//! directory, exchanges it for a Bearer token, then drives typed RPCs. Only the child this
//! test spawned is killed.

use futures::StreamExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use t3_client::methods::{
    FilesystemBrowse, ServerGetSettings, ServerProbe, SubscribeServerLifecycle,
};
use t3_client::*;
use t3_contracts::types::{FilesystemBrowseInput, ServerLifecycleStreamEvent};

struct Server {
    child: Child,
    home: PathBuf,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!(
                "server log kept at {}",
                self.home.join("server.log").display()
            );
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap()
}

fn node(home: &Path) -> Command {
    let mut cmd = Command::new("node");
    cmd.current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("T3CODE_TELEMETRY_ENABLED", "false");
    cmd
}

fn start_server() -> Server {
    let tmp = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let home = tmp.join(format!("t3-client-it.{}.{stamp}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log = std::fs::File::create(home.join("server.log")).unwrap();
    let child = node(&home)
        .arg(repo_root().join("apps/server/src/bin.ts"))
        .args(["--base-dir"])
        .arg(&home)
        .args([
            "--port",
            &port.to_string(),
            "--host",
            "127.0.0.1",
            "--no-browser",
        ])
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .expect("spawn node");
    eprintln!("isolated home {} child pid {}", home.display(), child.id());
    Server { child, home, port }
}

impl Server {
    fn base(&self) -> url::Url {
        format!("http://127.0.0.1:{}", self.port).parse().unwrap()
    }

    async fn wait_until_listening(&mut self) -> t3_client::http::Descriptor {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("server exited early: {status}");
            }
            if let Ok(d) = t3_client::http::fetch_descriptor(&self.base()).await {
                return d;
            }
            assert!(Instant::now() < deadline, "server never answered discovery");
            async_io::Timer::after(Duration::from_millis(250)).await;
        }
    }

    fn mint_pairing_code(&self) -> String {
        let out = node(&self.home)
            .arg(repo_root().join("apps/server/src/bin.ts"))
            .args(["auth", "pairing", "create", "--json", "--base-dir"])
            .arg(&self.home)
            .output()
            .expect("run pairing CLI");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let start = stdout.find('{').expect("pairing JSON");
        let json: serde_json::Value = serde_json::Deserializer::from_str(&stdout[start..])
            .into_iter()
            .next()
            .unwrap()
            .unwrap();
        json["credential"].as_str().unwrap().to_owned()
    }
}

async fn within<T>(what: &str, secs: u64, f: impl std::future::Future<Output = T>) -> T {
    use futures::FutureExt;
    futures::select! {
        v = f.fuse() => v,
        _ = FutureExt::fuse(async_io::Timer::after(Duration::from_secs(secs))) => panic!("timed out: {what}"),
    }
}

#[test]
fn live_server_round_trip() {
    if std::env::var("T3_CLIENT_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set T3_CLIENT_IT=1 to run against a real server");
        return;
    }
    let mut server = start_server();
    async_io::block_on(async {
        let descriptor = server.wait_until_listening().await;
        assert_eq!(descriptor.orchestration_protocol_version, 2);

        let code = server.mint_pairing_code();
        let token = http::exchange_credential(&server.base(), &code, "t3-client live test")
            .await
            .expect("pairing code exchange");
        assert_eq!(token.token_type, "Bearer");
        // One-time: the same code cannot be exchanged twice.
        assert!(
            http::exchange_credential(&server.base(), &code, "again")
                .await
                .is_err()
        );

        let mut config = SupervisorConfig::new(SessionConfig::new(
            server.base(),
            Auth::Bearer(token.access_token.clone()),
        ));
        config.expected_environment_id = Some(descriptor.environment_id.clone());
        let sup = Supervisor::start(config);
        let session = within("connect", 30, sup.connected())
            .await
            .expect("connect");

        // Three typed unary calls.
        let probe = session
            .call::<ServerProbe>(&empty_payload())
            .await
            .expect("server.probe");
        assert!(probe.server_time.is_some());
        let settings = session
            .call::<ServerGetSettings>(&empty_payload())
            .await
            .expect("server.getSettings");
        let settings = serde_json::to_value(&settings).unwrap();
        assert!(settings.is_object());
        let browse = session
            .call::<FilesystemBrowse>(&FilesystemBrowseInput {
                cwd: None,
                partial_path: format!("{}/", server.home.display()),
            })
            .await
            .expect("filesystem.browse");
        assert!(
            // Directories only: the server created `userdata` under our --base-dir.
            browse.entries.iter().any(|e| e.name == "userdata"),
            "{:?}",
            browse.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
        );

        // One typed stream: welcome and ready may share a Chunk; then cancel it.
        let mut lifecycle = session.stream::<SubscribeServerLifecycle>(&empty_payload());
        let (mut welcome, mut ready) = (false, false);
        while !(welcome && ready) {
            match within("lifecycle", 10, lifecycle.next()).await {
                Some(Ok(ServerLifecycleStreamEvent::Welcome { payload, .. })) => {
                    assert_eq!(
                        payload.environment.environment_id,
                        descriptor.environment_id
                    );
                    welcome = true;
                }
                Some(Ok(ServerLifecycleStreamEvent::Ready { .. })) => ready = true,
                Some(Ok(_)) => {}
                other => panic!("lifecycle stream: {other:?}"),
            }
        }
        assert!(lifecycle.request_id().is_some());
        drop(lifecycle); // Interrupt, settled locally.
        // The session is still healthy after the interrupt, and the server dropped the stream.
        session
            .call::<ServerProbe>(&empty_payload())
            .await
            .expect("probe after interrupt");

        // A request-scoped defect leaves the socket open.
        let bad = session
            .call_raw("orchestration.getThreadProjection", &serde_json::json!({}))
            .await;
        assert!(matches!(bad, Err(RpcError::Defect(_))), "{bad:?}");
        assert!(session.is_open());

        // A second client through a freshly minted wsTicket instead of the header.
        let mut ticket_config = SupervisorConfig::new(SessionConfig::new(
            server.base(),
            Auth::TicketFromBearer(token.access_token),
        ));
        ticket_config.discover = false;
        let ticket_sup = Supervisor::start(ticket_config);
        let ticket_session = within("ticket connect", 30, ticket_sup.connected())
            .await
            .unwrap();
        ticket_session
            .call::<ServerProbe>(&empty_payload())
            .await
            .unwrap();

        // Graceful close: Eof, then the supervisor reports Closed without waiting on the server.
        for s in [&sup, &ticket_sup] {
            let mut states = s.watch_state();
            s.shutdown();
            within(
                "closed",
                5,
                states.wait_for(|st| matches!(st, ConnectionState::Closed)),
            )
            .await;
        }
        assert!(matches!(
            session.call::<ServerProbe>(&empty_payload()).await,
            Err(RpcError::Transport(TransportError::Closed))
        ));
        assert!(
            server.child.try_wait().unwrap().is_none(),
            "server must survive the client"
        );
    });
    let home = server.home.clone();
    drop(server);
    let _ = std::fs::remove_dir_all(home);
}
