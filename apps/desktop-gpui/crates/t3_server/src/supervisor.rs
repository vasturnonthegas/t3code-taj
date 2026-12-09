//! The supervisor thread: spawn, prove readiness, restart with backoff, stop.

use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};
use url::Url;

use crate::auth::{bootstrap_token, random_challenge, random_secret, readiness_proof};
use crate::log::ChildLog;
use crate::{FailureReason, ServerCommand, ServerStatus, unix_ms};

/// Exit code of a server refused because another process owns its home (`desktopBootstrap.ts`).
pub const EXIT_HOME_OWNED: i32 = 78;
/// Exit code of a server refused by a managed policy.
pub const EXIT_MANAGED_POLICY: i32 = 77;
/// Consecutive launches that end without staying ready before the supervisor gives up.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;
pub const READINESS_TIMEOUT: Duration = Duration::from_secs(180);
const READINESS_INTERVAL: Duration = Duration::from_millis(100);
const READINESS_REQUEST_TIMEOUT: Duration = Duration::from_secs(1);
pub const TERMINATE_GRACE: Duration = Duration::from_secs(5);
const OUTPUT_DRAIN: Duration = Duration::from_secs(1);

/// Variables a parent shell may export that would override the bootstrap envelope
/// (server precedence is flag > env > bootstrap); `DesktopBackendConfiguration.ts` plus home/fd.
const CLEARED_ENV: &[&str] = &[
    "T3CODE_PORT",
    "T3CODE_MODE",
    "T3CODE_NO_BROWSER",
    "T3CODE_HOST",
    "T3CODE_DESKTOP_WS_URL",
    "T3CODE_DESKTOP_LAN_HOST",
    "T3CODE_DESKTOP_HTTPS_ENDPOINTS",
    "T3CODE_TAILSCALE_SERVE",
    "T3CODE_TAILSCALE_SERVE_PORT",
    "T3CODE_HOME",
    "T3CODE_BOOTSTRAP_FD",
    "T3CODE_DEV_URL",
];

/// Delay before restart number `attempt` (1-based): 500 ms doubling, capped at 10 s.
pub fn restart_delay(attempt: u32) -> Duration {
    let doublings = attempt.saturating_sub(1).min(16);
    Duration::from_millis(500 << doublings).min(Duration::from_secs(10))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap<'a> {
    mode: &'static str,
    no_browser: bool,
    port: u16,
    t3_home: &'a str,
    host: &'static str,
    desktop_bootstrap_token: String,
    desktop_bootstrap_secret: &'a str,
    desktop_readiness_secret: &'a str,
    tailscale_serve_enabled: bool,
    tailscale_serve_port: u16,
}

pub(crate) struct Supervisor {
    pub command: ServerCommand,
    pub home: PathBuf,
    pub port: u16,
    pub http_base: Url,
    pub bootstrap_secret: Arc<str>,
    pub pid: Arc<AtomicU32>,
    pub status: async_channel::Sender<ServerStatus>,
}

enum Outcome {
    Stop,
    Exited(ExitStatus),
    NotReady,
}

impl Supervisor {
    fn publish(&self, status: ServerStatus) {
        tracing::info!(?status, "server status");
        let _ = self.status.try_send(status);
    }

    fn fail(&self, reason: FailureReason, log: &Mutex<ChildLog>) {
        let log_tail = log.lock().map(|log| log.tail()).unwrap_or_default();
        self.publish(ServerStatus::Failed { reason, log_tail });
    }

    pub async fn run(self, mut stop: oneshot::Receiver<()>) {
        let log = Arc::new(Mutex::new(ChildLog::open(
            &self.home.join("logs").join("server-child.log"),
        )));
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(READINESS_REQUEST_TIMEOUT)
            .build()
            .expect("a plain HTTP client always builds");
        let mut failures = 0;
        self.publish(ServerStatus::Starting);
        loop {
            let readiness_secret = random_secret();
            let (mut child, readers) = match self.spawn(&readiness_secret, &log).await {
                Ok(spawned) => spawned,
                Err(err) => {
                    self.fail(FailureReason::Spawn(err.to_string()), &log);
                    return;
                }
            };
            self.pid.store(child.id().unwrap_or(0), Ordering::SeqCst);
            tracing::info!(pid = child.id(), "server child spawned");

            let ready = wait_ready(&http, &self.http_base, &readiness_secret);
            tokio::pin!(ready);
            let mut is_ready = false;
            let outcome = loop {
                tokio::select! {
                    _ = &mut stop => break Outcome::Stop,
                    exit = child.wait() => match exit {
                        Ok(status) => break Outcome::Exited(status),
                        Err(err) => {
                            tracing::warn!(%err, "waiting for the server failed");
                            break Outcome::NotReady;
                        }
                    },
                    proven = &mut ready, if !is_ready => {
                        if !proven {
                            break Outcome::NotReady;
                        }
                        is_ready = true;
                        failures = 0;
                        self.publish(ServerStatus::Ready { http_base: self.http_base.clone() });
                    }
                }
            };

            let last_exit = match outcome {
                Outcome::Stop => {
                    terminate(&mut child).await;
                    self.finish_child(readers).await;
                    self.publish(ServerStatus::Stopped);
                    return;
                }
                Outcome::NotReady => {
                    terminate(&mut child).await;
                    "the server did not prove readiness in time".to_owned()
                }
                Outcome::Exited(status) => status.to_string(),
            };
            self.finish_child(readers).await;

            if let Outcome::Exited(status) = outcome {
                match status.code() {
                    Some(EXIT_HOME_OWNED) => {
                        return self.fail(FailureReason::HomeOwnedElsewhere, &log);
                    }
                    Some(EXIT_MANAGED_POLICY) => {
                        return self.fail(FailureReason::ManagedPolicy, &log);
                    }
                    _ => {}
                }
            }

            failures += 1;
            if failures >= MAX_CONSECUTIVE_FAILURES {
                return self.fail(
                    FailureReason::CrashLoop {
                        attempts: failures,
                        last_exit,
                    },
                    &log,
                );
            }
            tracing::warn!(%last_exit, attempt = failures, "server stopped; restarting");
            self.publish(ServerStatus::Restarting { attempt: failures });
            tokio::select! {
                _ = &mut stop => {
                    self.publish(ServerStatus::Stopped);
                    return;
                }
                () = sleep(restart_delay(failures)) => {}
            }
        }
    }

    async fn spawn(
        &self,
        readiness_secret: &str,
        log: &Arc<Mutex<ChildLog>>,
    ) -> std::io::Result<(Child, [JoinHandle<()>; 2])> {
        std::fs::create_dir_all(&self.home)?;
        let home = self.home.to_string_lossy();
        let bootstrap = Bootstrap {
            mode: "desktop",
            no_browser: true,
            port: self.port,
            t3_home: &home,
            host: "127.0.0.1",
            desktop_bootstrap_token: bootstrap_token(&self.bootstrap_secret, unix_ms()),
            desktop_bootstrap_secret: &self.bootstrap_secret,
            desktop_readiness_secret: readiness_secret,
            tailscale_serve_enabled: false,
            tailscale_serve_port: 443,
        };
        let mut line = serde_json::to_vec(&bootstrap)?;
        line.push(b'\n');

        let mut command = Command::new(&self.command.program);
        command
            .args(&self.command.args)
            .args(["--bootstrap-fd", "0"])
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for name in CLEARED_ENV {
            command.env_remove(name);
        }
        let mut child = command.spawn().map_err(|err| {
            std::io::Error::new(
                err.kind(),
                format!("{}: {err}", self.command.program.display()),
            )
        })?;

        let pid = child.id().unwrap_or(0);
        tracing::info!(pid, port = self.port, "server child started");
        if let Ok(mut log) = log.lock() {
            log.line(&format!(
                "--- tern: started server pid {pid} on port {} ---",
                self.port
            ));
        }
        let mut stdin = child.stdin.take().expect("stdin is piped");
        // The server reads one line within 1 s, then ignores fd 0; a closed pipe is its problem to report.
        if let Err(err) = stdin.write_all(&line).await {
            tracing::warn!(%err, "writing the bootstrap envelope failed");
        }
        drop(stdin);

        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        Ok((
            child,
            [
                tokio::spawn(pump(stdout, log.clone())),
                tokio::spawn(pump(stderr, log.clone())),
            ],
        ))
    }

    /// Lets the readers flush the last lines (usually the reason it died) before the tail is read.
    async fn finish_child(&self, readers: [JoinHandle<()>; 2]) {
        self.pid.store(0, Ordering::SeqCst);
        for reader in readers {
            let abort = reader.abort_handle();
            if timeout(OUTPUT_DRAIN, reader).await.is_err() {
                abort.abort();
            }
        }
    }
}

async fn pump(stream: impl AsyncRead + Unpin, log: Arc<Mutex<ChildLog>>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Ok(mut log) = log.lock() {
            log.line(&line);
        }
    }
}

/// Polls until the server answers and proves it holds this launch's readiness secret.
async fn wait_ready(http: &reqwest::Client, base: &Url, secret: &str) -> bool {
    let deadline = Instant::now() + READINESS_TIMEOUT;
    loop {
        if probe_readiness(http, base, secret).await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(READINESS_INTERVAL).await;
    }
}

/// One readiness check. A stranger on the port answers the environment route but cannot
/// produce the HMAC proof, so it never counts as ready.
pub(crate) async fn probe_readiness(http: &reqwest::Client, base: &Url, secret: &str) -> bool {
    let Ok(environment) = base.join(".well-known/t3/environment") else {
        return false;
    };
    let up = http
        .get(environment)
        .send()
        .await
        .is_ok_and(|response| response.status().is_success());
    if !up {
        return false;
    }
    let challenge = random_challenge();
    let Ok(proof_url) = base.join(&format!(
        ".well-known/t3/desktop-readiness?challenge={challenge}"
    )) else {
        return false;
    };
    let Ok(response) = http.get(proof_url).send().await else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    let proven = response
        .text()
        .await
        .is_ok_and(|body| body.trim() == readiness_proof(secret, &challenge));
    if !proven {
        tracing::warn!(%base, "a listener answered without the readiness proof; ignoring it");
    }
    proven
}

/// SIGTERM, up to [`TERMINATE_GRACE`], then SIGKILL; always reaps the child.
pub(crate) async fn terminate(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    if let Some(pid) = child.id() {
        send_sigterm(pid);
    }
    if timeout(TERMINATE_GRACE, child.wait()).await.is_err() {
        tracing::warn!("server ignored SIGTERM for 5 s; killing it");
        let _ = child.kill().await;
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn send_sigterm(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: `kill` has no memory-safety preconditions; `pid` is our own unreaped child.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

#[cfg(not(unix))]
fn send_sigterm(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    #[test]
    fn backoff_doubles_from_500ms_to_10s() {
        let delays: Vec<u64> = (1..=7)
            .map(|attempt| restart_delay(attempt).as_millis() as u64)
            .collect();
        assert_eq!(delays, [500, 1000, 2000, 4000, 8000, 10_000, 10_000]);
        assert_eq!(restart_delay(u32::MAX), Duration::from_secs(10));
    }

    #[test]
    fn bootstrap_envelope_has_the_schema_keys() {
        let value = serde_json::to_value(Bootstrap {
            mode: "desktop",
            no_browser: true,
            port: 14120,
            t3_home: "/tmp/h",
            host: "127.0.0.1",
            desktop_bootstrap_token: "t".into(),
            desktop_bootstrap_secret: "s",
            desktop_readiness_secret: "r",
            tailscale_serve_enabled: false,
            tailscale_serve_port: 443,
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "mode": "desktop", "noBrowser": true, "port": 14120, "t3Home": "/tmp/h",
                "host": "127.0.0.1", "desktopBootstrapToken": "t", "desktopBootstrapSecret": "s",
                "desktopReadinessSecret": "r", "tailscaleServeEnabled": false, "tailscaleServePort": 443
            })
        );
    }

    /// A loopback HTTP listener that answers every request with `proof_body` for the proof route.
    async fn fake_server(proof_body: impl Fn(&str) -> String + Send + 'static) -> Url {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let body = match path.split_once("challenge=") {
                    Some((_, challenge)) => proof_body(challenge),
                    None => "{}".to_owned(),
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        base
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn readiness_accepts_only_the_right_proof() {
        let ours = fake_server(|challenge| readiness_proof("launch-secret", challenge)).await;
        assert!(probe_readiness(&client(), &ours, "launch-secret").await);
        assert!(!probe_readiness(&client(), &ours, "another-launch").await);

        let stranger = fake_server(|_| "not a proof".to_owned()).await;
        assert!(!probe_readiness(&client(), &stranger, "launch-secret").await);
    }

    #[tokio::test]
    async fn readiness_fails_when_nothing_listens() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        assert!(!probe_readiness(&client(), &base, "s").await);
    }
}
