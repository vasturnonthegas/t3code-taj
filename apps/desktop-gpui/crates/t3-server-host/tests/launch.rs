//! Launch tests. The impostor tests run everywhere: a fake child plus a foreign listener on the
//! chosen port must never count as ready or receive a credential. The real-server tests need
//! `vp i` and run only with `T3_HOST_IT=1`; they launch `apps/server` from this checkout on a
//! fresh base dir under `$TMPDIR` and only ever signal pids the host reported for its own child.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use t3_server_host::{
    DatabaseMigrationProgress, HostEvent, ReadinessMode, ServerHost, ServerHostConfig, ServerLayout,
};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::header::AUTHORIZATION;

/// Real-server launches scan for the same free port; running two at once would race for it.
static REAL_SERVER: Mutex<()> = Mutex::new(());

fn fresh_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "t3-server-host-{label}-{}",
        t3_server_host::crypto::random_hex(6)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(home) = home {
        assert!(
            !dir.starts_with(home.join(".t3")),
            "tests must never touch ~/.t3"
        );
    }
    dir
}

fn next_event(
    events: &Receiver<HostEvent>,
    timeout: Duration,
    mut accept: impl FnMut(&HostEvent) -> bool,
) -> HostEvent {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(remaining) {
            Ok(event) if accept(&event) => return event,
            Ok(_) => {}
            Err(error) => panic!("no matching host event within {timeout:?}: {error}"),
        }
    }
}

fn process_exists(pid: u32) -> bool {
    unsafe { libc::getpgid(pid as i32) >= 0 }
}

fn group_exists(pid: u32) -> bool {
    // Read the process table instead of issuing even signal 0 against a freed PGID.
    let list = Command::new("ps")
        .args(["-A", "-o", "pgid="])
        .output()
        .unwrap();
    assert!(list.status.success());
    String::from_utf8(list.stdout)
        .unwrap()
        .lines()
        .any(|line| line.trim().parse() == Ok(pid))
}

// ---------------------------------------------------------------------------------------------
// Impostor: something else answers on the port. Discovery is not proof.
// ---------------------------------------------------------------------------------------------

struct Impostor {
    port: u16,
    oauth_requests: Arc<AtomicUsize>,
    readiness_requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Impostor {
    /// Answers 200 to everything, including the readiness endpoint, with a body that is not a proof.
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let oauth_requests = Arc::new(AtomicUsize::new(0));
        let readiness_requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (oauth, readiness, halt) = (
            Arc::clone(&oauth_requests),
            Arc::clone(&readiness_requests),
            Arc::clone(&stop),
        );
        thread::spawn(move || {
            while !halt.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                if request_line.contains("/oauth/token") {
                    oauth.fetch_add(1, Ordering::SeqCst);
                }
                if request_line.contains("/.well-known/t3/desktop-readiness") {
                    readiness.fetch_add(1, Ordering::SeqCst);
                }
                let body = "0000000000000000000000000000000000000000000000000000000000000000";
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            port,
            oauth_requests,
            readiness_requests,
            stop,
        }
    }
}

impl Drop for Impostor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// A fake checkout whose "node" is a shell script that optionally announces `serverReady` on
/// fd 5, then sleeps, so the host supervises a real process that never serves HTTP.
fn fake_checkout(announce_ready: bool) -> (PathBuf, PathBuf) {
    let root = fresh_dir("fake");
    std::fs::create_dir_all(root.join("apps/server/src")).unwrap();
    std::fs::write(root.join("apps/server/src/bin.ts"), "").unwrap();
    let script = root.join("fake-node");
    let announce = if announce_ready {
        "printf '{\"version\":1,\"type\":\"serverReady\"}\\n' >&5\n"
    } else {
        ""
    };
    // Reads the bootstrap envelope from fd 3 like the server, then idles.
    std::fs::write(
        &script,
        format!("#!/bin/sh\nread -r _ <&3\n{announce}exec sleep 60\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (root, script)
}

fn impostor_config(
    mode: ReadinessMode,
    announce_ready: bool,
    port: u16,
) -> (ServerHostConfig, PathBuf) {
    let (root, script) = fake_checkout(announce_ready);
    let mut config = ServerHostConfig::new(
        ServerLayout::Development {
            repo_root: root.clone(),
        },
        root.join("home"),
    );
    config.node = script;
    config.port = Some(port);
    config.readiness = mode;
    config.readiness_timeout = Duration::from_secs(2);
    (config, root)
}

#[test]
fn http_proof_mode_never_trusts_a_listener_that_answers_200() {
    let impostor = Impostor::start();
    let (config, root) = impostor_config(ReadinessMode::HttpProof, false, impostor.port);
    let host = ServerHost::launch(config).unwrap();
    let events = host.events();
    let failure = next_event(&events, Duration::from_secs(10), |e| {
        matches!(e, HostEvent::StartupFailure(_))
    });
    let HostEvent::StartupFailure(failure) = failure else {
        unreachable!()
    };
    assert_eq!(
        failure.reason,
        "The server started but did not become ready in time."
    );
    assert!(
        impostor.readiness_requests.load(Ordering::SeqCst) > 0,
        "the host polled the readiness proof"
    );
    assert!(host.connection().is_none());
    assert!(!host.snapshot().ready);
    let pid = host.snapshot().active_pid.expect("fake child is running");
    host.shutdown();
    assert_eq!(
        impostor.oauth_requests.load(Ordering::SeqCst),
        0,
        "no credential sent to an unproven listener"
    );
    assert!(
        !process_exists(pid) && !group_exists(pid),
        "shutdown leaves no process"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn control_channel_ready_still_requires_the_listener_to_prove_itself() {
    let impostor = Impostor::start();
    let (config, root) = impostor_config(ReadinessMode::ControlChannel, true, impostor.port);
    let host = ServerHost::launch(config).unwrap();
    let events = host.events();
    let HostEvent::StartupFailure(failure) = next_event(&events, Duration::from_secs(15), |e| {
        matches!(e, HostEvent::StartupFailure(_))
    }) else {
        unreachable!()
    };
    assert!(
        failure
            .reason
            .contains("did not prove it belongs to this launch"),
        "{failure:?}"
    );
    // The host terminates the impostor-shadowed run and schedules a restart.
    next_event(&events, Duration::from_secs(10), |e| {
        matches!(e, HostEvent::RestartScheduled { .. })
    });
    assert!(host.connection().is_none());
    host.shutdown();
    assert_eq!(
        impostor.oauth_requests.load(Ordering::SeqCst),
        0,
        "no credential sent to an unproven listener"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn exit_78_stops_supervision_instead_of_restarting() {
    let root = fresh_dir("owned");
    std::fs::create_dir_all(root.join("apps/server/src")).unwrap();
    std::fs::write(root.join("apps/server/src/bin.ts"), "").unwrap();
    let script = root.join("fake-node");
    std::fs::write(&script, "#!/bin/sh\nexit 78\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = ServerHostConfig::new(
        ServerLayout::Development {
            repo_root: root.clone(),
        },
        root.join("home"),
    );
    config.node = script;
    config.port = Some(
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port(),
    );
    let host = ServerHost::launch(config).unwrap();
    assert!(matches!(
        host.wait_ready(Duration::from_secs(10)),
        Err(t3_server_host::HostError::StateDirOwned)
    ));
    assert!(!host.snapshot().desired_running);
    host.shutdown();
    std::fs::remove_dir_all(root).unwrap();
}

fn scripted_host(body: &str) -> (ServerHost, std::fs::File, PathBuf) {
    let (config, root) = impostor_config(ReadinessMode::ControlChannel, false, 0);
    let path = root.join("steps");
    assert!(
        Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let steps = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    std::fs::write(
        &config.node,
        format!("#!/bin/sh\nexec 4<steps\nread -r _ <&4\n{body}\n"),
    )
    .unwrap();
    (ServerHost::launch(config).unwrap(), steps, root)
}

#[test]
fn migration_screen_tracks_output_and_clears_on_finish_and_exit() {
    let (host, mut steps, root) = scripted_host(
        r#"while IFS= read -r line <&4; do
              case "$line" in
                exit) exit 78 ;;
                *) printf '%s\n' "$line" >&2 ;;
              esac
           done"#,
    );
    let events = host.events();
    writeln!(steps, "start").unwrap();
    for (line, current) in [
        ("Upgrading database (1 of 3)", Some(1)),
        (r#"Upgrading database progress="2 of 3""#, Some(2)),
        ("Migrations ran successfully", None),
        (
            r#"{"message":"Upgrading database","progress": "3 of 3"}"#,
            Some(3),
        ),
        ("exit", None),
    ] {
        writeln!(steps, "{line}").unwrap();
        let expected = current.map(|current| DatabaseMigrationProgress { current, total: 3 });
        let event = next_event(&events, Duration::from_secs(5), |e| {
            matches!(e, HostEvent::DatabaseMigrationProgress(_))
        });
        assert_eq!(event, HostEvent::DatabaseMigrationProgress(expected));
        assert_eq!(host.snapshot().migration_progress, expected);
    }
    host.shutdown();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn restart_failure_includes_only_the_failing_runs_last_4000_chars() {
    for code in [1, 77] {
        let (host, mut steps, root) =
            scripted_host(&format!("printf '%04005d:end:%s' 0 $$ >&2\nexit {code}"));
        let events = host.events();
        writeln!(steps, "start").unwrap();
        let mut exited = None;
        let mut attempt = 0;
        let HostEvent::StartupFailure(failure) =
            next_event(&events, Duration::from_secs(10), |e| {
                match e {
                    HostEvent::Exited { pid, .. } => exited = Some(*pid),
                    HostEvent::RestartScheduled { attempt: n, .. } => {
                        attempt = *n;
                        writeln!(steps, "start").unwrap();
                    }
                    HostEvent::StartupFailure(_) => return true,
                    _ => {}
                }
                false
            })
        else {
            unreachable!()
        };
        let suffix = format!(":end:{}", exited.unwrap());
        assert_eq!(failure.managed_policy, code == 77);
        assert_eq!(attempt, if code == 77 { 1 } else { 3 });
        assert_eq!(failure.output, "0".repeat(4000 - suffix.len()) + &suffix);
        host.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }
}

// ---------------------------------------------------------------------------------------------
// The real server from this checkout.
// ---------------------------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap()
}

fn real_server_enabled() -> bool {
    if std::env::var_os("T3_HOST_IT").is_none() {
        eprintln!("skipping: set T3_HOST_IT=1 (after `vp i`) to launch the real server");
        return false;
    }
    assert!(
        repo_root().join("node_modules").is_dir(),
        "run `vp i` before T3_HOST_IT=1"
    );
    true
}

fn real_config(mode: ReadinessMode, base_dir: &Path) -> ServerHostConfig {
    let mut config = ServerHostConfig::new(
        ServerLayout::Development {
            repo_root: repo_root(),
        },
        base_dir,
    );
    config.readiness = mode;
    config
        .env
        .push(("T3CODE_TELEMETRY_ENABLED".into(), Some("false".into())));
    // Like wire-protocol-probe.md: keep provider discovery and shell hydration off the real home.
    config
        .env
        .push(("HOME".into(), Some(base_dir.as_os_str().to_owned())));
    config.output_log = Some(base_dir.join("server-output.log"));
    config
}

fn http_get(port: u16, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Upgrades `/ws` with the bearer token on the upgrade request, then runs `server.probe`.
fn authenticated_probe(
    ws_url: &str,
    bearer_token: Option<&str>,
) -> Result<serde_json::Value, String> {
    let mut request = format!("{ws_url}?orchestrationProtocol=2")
        .into_client_request()
        .unwrap();
    if let Some(token) = bearer_token {
        request
            .headers_mut()
            .insert(AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
    }
    let (mut socket, response) =
        tungstenite::connect(request).map_err(|error| error.to_string())?;
    assert_eq!(response.status(), 101);
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
    }
    socket
        .send(tungstenite::Message::text(
            r#"{"_tag":"Request","id":0,"tag":"server.probe","payload":{},"headers":[]}"#,
        ))
        .unwrap();
    loop {
        let message = socket.read().map_err(|error| error.to_string())?;
        let Ok(text) = message.to_text() else {
            continue;
        };
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        if value["_tag"] == "Exit" && value["requestId"] == 0 {
            let _ = socket.close(None);
            return Ok(value["exit"].clone());
        }
    }
}

fn assert_server_answers(connection: &t3_server_host::Connection, port: u16) {
    let (status, body) = http_get(port, "/.well-known/t3/environment");
    assert_eq!(status, 200, "{body}");
    let descriptor: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(descriptor["orchestrationProtocolVersion"], 2);

    let (status, body) = http_get(port, "/ws");
    assert_eq!(status, 426, "{body}");
    let error: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(error["code"], "orchestration_protocol_incompatible");

    let unauthenticated = authenticated_probe(&connection.ws_url, None);
    assert!(
        unauthenticated.as_ref().is_err_and(|e| e.contains("401")),
        "{unauthenticated:?}"
    );

    let exit = authenticated_probe(&connection.ws_url, Some(&connection.bearer_token)).unwrap();
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert!(exit["value"]["serverTime"].is_string(), "{exit}");
}

#[test]
fn real_server_control_channel_launch_auth_restart_and_shutdown() {
    if !real_server_enabled() {
        return;
    }
    let _serial = REAL_SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let base_dir = fresh_dir("it");
    let host = ServerHost::launch(real_config(ReadinessMode::ControlChannel, &base_dir)).unwrap();
    let events = host.events();
    let connection = host
        .wait_ready(Duration::from_secs(180))
        .unwrap_or_else(|error| {
            let log =
                std::fs::read_to_string(base_dir.join("server-output.log")).unwrap_or_default();
            panic!("server never became ready: {error}\n{log}")
        });
    let port = host.port();
    let first_pid = connection.pid;
    assert_eq!(host.snapshot().active_pid, Some(first_pid));
    assert_eq!(connection.http_base_url, format!("http://127.0.0.1:{port}"));
    assert_eq!(connection.ws_url, format!("ws://127.0.0.1:{port}/ws"));
    assert_server_answers(&connection, port);

    next_event(&events, Duration::from_secs(5), |e| {
        matches!(e, HostEvent::Ready(_))
    });
    let events = host.events();
    assert!(matches!(events.try_recv(), Ok(HostEvent::Ready(current)) if current == connection));

    // Crash the child the host spawned; the supervisor must restart and re-prove it.
    unsafe { libc::kill(first_pid as i32, libc::SIGKILL) };
    let exited = next_event(
        &events,
        Duration::from_secs(20),
        |e| matches!(e, HostEvent::Exited { pid, .. } if *pid == first_pid),
    );
    assert!(
        matches!(&exited, HostEvent::Exited { reason, code: None, .. } if reason == "killed by SIGKILL"),
        "{exited:?}"
    );
    let restart = next_event(&events, Duration::from_secs(5), |e| {
        matches!(e, HostEvent::RestartScheduled { .. })
    });
    assert!(
        matches!(restart, HostEvent::RestartScheduled { attempt: 1, delay, .. } if delay == Duration::from_millis(500))
    );
    let HostEvent::Ready(restarted) = next_event(&events, Duration::from_secs(180), |e| {
        matches!(e, HostEvent::Ready(_))
    }) else {
        unreachable!()
    };
    assert_ne!(restarted.pid, first_pid);
    assert!(!process_exists(first_pid), "the crashed child is gone");
    assert_eq!(
        host.snapshot().restart_attempt,
        0,
        "ready resets the backoff"
    );
    // Electron keeps its bearer token across restarts; the restarted server must accept it.
    assert_eq!(restarted.bearer_token, connection.bearer_token);
    assert_server_answers(&restarted, port);

    host.shutdown();
    assert!(
        !process_exists(restarted.pid),
        "shutdown leaves no server process"
    );
    assert!(
        !group_exists(restarted.pid),
        "shutdown leaves no process in the server's group"
    );
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok(),
        "the port is free again"
    );
    std::fs::remove_dir_all(base_dir).unwrap();
}

#[test]
fn real_server_http_proof_launch_and_drop() {
    if !real_server_enabled() {
        return;
    }
    let _serial = REAL_SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let base_dir = fresh_dir("it-proof");
    let host = ServerHost::launch(real_config(ReadinessMode::HttpProof, &base_dir)).unwrap();
    let connection = host.wait_ready(Duration::from_secs(180)).unwrap();
    assert_server_answers(&connection, host.port());
    drop(host);
    assert!(
        !process_exists(connection.pid) && !group_exists(connection.pid),
        "drop leaves no process"
    );
    std::fs::remove_dir_all(base_dir).unwrap();
}
