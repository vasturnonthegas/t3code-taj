//! Real-server lifecycle. Needs `vp i` in the checkout and loopback sockets, so run it outside
//! the agent sandbox: `cargo test --offline -p t3_server -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use t3_server::{
    FailureReason, ServerCommand, ServerConfig, ServerHandle, ServerStatus, find_dev_server_entry,
};
use tokio::time::timeout;

fn repo_root() -> PathBuf {
    let entry = find_dev_server_entry(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    entry.ancestors().nth(4).unwrap().to_owned()
}

async fn next_status(handle: &ServerHandle, within: Duration) -> ServerStatus {
    let status = timeout(within, handle.status.recv())
        .await
        .expect("status within deadline")
        .expect("status channel open");
    println!("status: {status:?}");
    status
}

async fn wait_ready(handle: &ServerHandle) {
    loop {
        match next_status(handle, Duration::from_secs(180)).await {
            ServerStatus::Ready { http_base } => {
                assert_eq!(http_base, handle.http_base);
                return;
            }
            ServerStatus::Starting | ServerStatus::Restarting { .. } => {}
            other => panic!("expected Ready, got {other:?}"),
        }
    }
}

fn alive(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-p", &pid.to_string()])
        .output()
        .unwrap();
    print!("ps -p {pid}: {}", String::from_utf8_lossy(&out.stdout));
    out.status.success()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns the real server from source; needs `vp i` and runs outside the agent sandbox"]
async fn real_server_lifecycle() {
    let root = repo_root();
    let scratch = root.join(".t3/home-s1");
    std::fs::create_dir_all(&scratch).unwrap();
    let home = tempfile::tempdir_in(&scratch).unwrap();
    let entry = root.join("apps/server/src/bin.ts");
    let config = ServerConfig {
        command: ServerCommand::node(&entry),
        home: home.path().to_owned(),
        port_start: 14120,
    };

    let started = Instant::now();
    let server = ServerHandle::start(config.clone()).unwrap();
    wait_ready(&server).await;
    println!("ready in {:?} at {}", started.elapsed(), server.http_base);

    // Holding our bootstrap secret proves this is the server we launched, not a stranger.
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let token = http
        .post(server.http_base.join("oauth/token").unwrap())
        .form(&[
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            ("subject_token", server.bootstrap_token_now().as_str()),
            (
                "subject_token_type",
                "urn:t3:params:oauth:token-type:environment-bootstrap",
            ),
            (
                "requested_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            ),
            ("client_label", "Tern test"),
            ("client_device_type", "desktop"),
        ])
        .send()
        .await
        .unwrap();
    assert!(token.status().is_success(), "{:?}", token.text().await);
    let body: serde_json::Value = token.json().await.unwrap();
    assert!(body["access_token"].as_str().is_some_and(|t| !t.is_empty()));

    // A second server on the same home is refused with exit 78 and is not restarted.
    let rival = ServerHandle::start(ServerConfig {
        port_start: 14125,
        ..config
    })
    .unwrap();
    loop {
        match next_status(&rival, Duration::from_secs(60)).await {
            ServerStatus::Starting => {}
            ServerStatus::Failed { reason, log_tail } => {
                assert_eq!(reason, FailureReason::HomeOwnedElsewhere, "{log_tail}");
                break;
            }
            other => panic!("expected HomeOwnedElsewhere, got {other:?}"),
        }
    }
    drop(rival);

    // kill -9 once: exactly one restart, then Ready again on the same base URL.
    let first_pid = server.pid().unwrap();
    assert!(
        Command::new("kill")
            .args(["-9", &first_pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        next_status(&server, Duration::from_secs(10)).await,
        ServerStatus::Restarting { attempt: 1 }
    );
    wait_ready(&server).await;
    let second_pid = server.pid().unwrap();
    assert_ne!(first_pid, second_pid);
    assert!(!alive(first_pid));

    let stopping = Instant::now();
    let status = server.status.clone();
    server.shutdown().await;
    let took = stopping.elapsed();
    println!("shutdown took {took:?}");
    assert!(took < Duration::from_secs(7));
    assert_eq!(status.recv().await, Ok(ServerStatus::Stopped));
    assert!(!alive(second_pid), "server {second_pid} survived shutdown");

    let log = std::fs::read_to_string(home.path().join("logs/server-child.log")).unwrap();
    assert!(log.contains(&format!("started server pid {second_pid}")));
}
