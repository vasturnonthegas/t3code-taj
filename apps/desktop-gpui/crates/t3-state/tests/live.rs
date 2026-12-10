//! End-to-end against the real Node server. Opt in with `T3_STATE_IT=1`; needs `vp i`.
//!
//! Launches one disposable server with an explicit `--base-dir` under `$TMPDIR` (never the
//! user's real data). `--dev-url` registers the free `Replay (dev)` provider, so turns stream
//! recorded transcripts without a paid model. Projects and turns are made with the server's own
//! CLI. Only the child this test spawned is killed.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use t3_client::*;
use t3_state::{ShellState, Store, SyncStatus, ThreadState, TurnItem, sync};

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
    let home = tmp.join(format!("t3-state-it.{}.{stamp}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log = std::fs::File::create(home.join("server.log")).unwrap();
    let child = node(&home)
        .arg(repo_root().join("apps/server/src/bin.ts"))
        .arg("--base-dir")
        .arg(&home)
        .args([
            "--port",
            &port.to_string(),
            "--host",
            "127.0.0.1",
            "--no-browser",
        ])
        // Nothing listens here: it only marks a source dev server, which registers Replay.
        .args(["--dev-url", "http://127.0.0.1:9"])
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

    async fn wait_until_listening(&mut self) -> http::Descriptor {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("server exited early: {status}");
            }
            if let Ok(d) = http::fetch_descriptor(&self.base()).await {
                return d;
            }
            assert!(Instant::now() < deadline, "server never answered discovery");
            async_io::Timer::after(Duration::from_millis(250)).await;
        }
    }

    /// Runs the server's CLI against this home; returns stdout.
    fn cli(&self, args: &[&str], allow: &[i32]) -> Result<String, String> {
        let out = node(&self.home)
            .arg(repo_root().join("apps/server/src/bin.ts"))
            .args(args)
            .arg("--base-dir")
            .arg(&self.home)
            .output()
            .expect("run CLI");
        let code = out.status.code().unwrap_or(-1);
        if allow.contains(&code) {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "{args:?} exited {code}: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    }

    fn pairing_code(&self) -> String {
        json_from(
            &self
                .cli(&["auth", "pairing", "create", "--json"], &[0])
                .unwrap(),
        )["credential"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Starts a Replay turn; the provider advertises its models only after its first probe.
    fn start_thread(&self, project: &str, message: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let args = [
                "thread",
                "start",
                project,
                message,
                "--provider",
                "devReplay",
                "--model",
                "multi-turn",
                "--wait",
                "--json",
            ];
            match self.cli(&args, &[0, 2]) {
                Ok(out) => return json_from(&out)["threadId"].as_str().unwrap().to_owned(),
                Err(e) if e.contains("is not advertised") && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(e) => panic!("{e}"),
            }
        }
    }
}

fn json_from(stdout: &str) -> serde_json::Value {
    let start = stdout
        .find('{')
        .unwrap_or_else(|| panic!("no JSON in {stdout}"));
    serde_json::Deserializer::from_str(&stdout[start..])
        .into_iter()
        .next()
        .unwrap()
        .unwrap()
}

async fn until<T>(what: &str, store: &Store<T>, mut ready: impl FnMut(&T) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seen = store.version();
    while !store.read(&mut ready) {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| {
                panic!("timed out: {what}");
            });
        let changed = std::pin::pin!(store.changed(seen));
        let timer = std::pin::pin!(async_io::Timer::after(remaining));
        match futures::future::select(changed, timer).await {
            futures::future::Either::Left((version, _)) => seen = version,
            futures::future::Either::Right(_) => panic!("timed out: {what}"),
        }
    }
}

fn spawn<T: Send + Sync + 'static>(
    store: &Arc<Store<T>>,
    sessions: WatchReceiver<Option<Session>>,
    run: impl for<'a> FnOnce(
        WatchReceiver<Option<Session>>,
        &'a Store<T>,
    ) -> futures::future::BoxFuture<'a, ()>
    + Send
    + 'static,
) -> std::thread::JoinHandle<()> {
    let store = store.clone();
    std::thread::spawn(move || async_io::block_on(run(sessions, &store)))
}

/// What the timeline renders: (row id, text) for message rows, in order.
fn timeline(state: &ThreadState) -> Vec<(String, String)> {
    let p = state.projection.as_ref().expect("projection");
    p.rows
        .iter()
        .filter_map(|row| match p.row_item(row)? {
            TurnItem::UserMessage { text, .. } | TurnItem::AssistantMessage { text, .. } => {
                Some((row.source_item_id.clone(), text.clone()))
            }
            _ => None,
        })
        .collect()
}

fn settled(state: &ThreadState, user_messages: usize) -> bool {
    state.status == SyncStatus::Live
        && state.projection.as_ref().is_some_and(|p| {
            let users = p
                .rows
                .iter()
                .filter(|r| matches!(p.row_item(r), Some(TurnItem::UserMessage { .. })))
                .count();
            users == user_messages
                && p.rows.iter().any(|r| {
                    matches!(
                        p.row_item(r),
                        Some(TurnItem::AssistantMessage {
                            streaming: false,
                            ..
                        })
                    )
                })
                && !p.messages.iter().any(|m| m.streaming)
        })
}

#[test]
fn live_shell_and_thread_follow_the_server() {
    if std::env::var("T3_STATE_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set T3_STATE_IT=1 to run against a real server");
        return;
    }
    let mut server = start_server();
    let workspace = server.home.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = workspace.to_str().unwrap().to_owned();

    async_io::block_on(async {
        let descriptor = server.wait_until_listening().await;
        let token =
            http::exchange_credential(&server.base(), &server.pairing_code(), "t3-state live test")
                .await
                .expect("pairing code exchange");
        let mut config = SupervisorConfig::new(SessionConfig::new(
            server.base(),
            Auth::Bearer(token.access_token.clone()),
        ));
        config.expected_environment_id = Some(descriptor.environment_id.clone());
        let supervisor = Supervisor::start(config);

        // Shell: an empty environment, then a project and a thread arriving as live deltas.
        let shell = Arc::new(Store::new(ShellState::default()));
        let shell_driver = spawn(&shell, supervisor.watch_session(), |s, store| {
            Box::pin(sync::shell(s, store))
        });
        until("shell live", &shell, |s| s.status == SyncStatus::Live).await;
        let known: Vec<String> = shell.read(|s| s.projects.iter().map(|p| p.id.clone()).collect());
        eprintln!(
            "initial shell: {} projects, {} threads",
            known.len(),
            shell.read(|s| s.threads.len())
        );

        server.cli(&["project", "add", &workspace], &[0]).unwrap();
        until("project delta", &shell, |s| {
            s.projects.len() == known.len() + 1
        })
        .await;
        let project_id = shell.read(|s| {
            s.projects
                .iter()
                .find(|p| !known.contains(&p.id))
                .unwrap()
                .id
                .clone()
        });

        let thread_id = server.start_thread(&workspace, "Hello from the t3-state live test");
        until("thread delta", &shell, |s| {
            s.threads_for_project(&project_id)
                .any(|t| t.id == thread_id)
        })
        .await;

        // Thread: snapshot, then completion.
        let thread = Arc::new(Store::new(ThreadState::new(thread_id.clone())));
        let thread_driver = spawn(&thread, supervisor.watch_session(), |s, store| {
            Box::pin(sync::thread(s, store))
        });
        until("thread settled", &thread, |t| settled(t, 1)).await;
        let first = thread.read(timeline);
        eprintln!("timeline after turn 1: {first:?}");
        assert_eq!(first[0].1, "Hello from the t3-state live test");
        assert!(
            first
                .iter()
                .any(|(_, text)| !text.is_empty() && text != &first[0].1)
        );

        // A second turn streams in live, on the subscription already open.
        let sequence = thread.read(ThreadState::sequence);
        server
            .cli(
                &[
                    "thread",
                    "send",
                    &thread_id,
                    "Second message",
                    "--wait",
                    "--json",
                ],
                &[0, 2],
            )
            .unwrap();
        until("turn 2 streamed", &thread, |t| settled(t, 2)).await;
        assert!(thread.read(ThreadState::sequence) > sequence);

        // Drop the socket. Both stores keep their data, marked, then resume from their cursors.
        let shell_sequence = shell.read(|s| s.snapshot_sequence());
        let generation = supervisor.session().unwrap().generation();
        supervisor.session().unwrap().close();
        until("thread marked", &thread, |t| t.status != SyncStatus::Live).await;
        assert!(
            thread.read(|t| t.projection.is_some()),
            "stale data stays visible"
        );
        // A turn while the client is away must arrive exactly once after the resume.
        server
            .cli(
                &[
                    "thread",
                    "send",
                    &thread_id,
                    "Third message",
                    "--wait",
                    "--json",
                ],
                &[0, 2],
            )
            .unwrap();
        let mut sessions = supervisor.watch_session();
        sessions
            .wait_for(|s| s.as_ref().is_some_and(|s| s.generation() != generation))
            .await;
        until("shell resumed", &shell, |s| s.status == SyncStatus::Live).await;
        until("thread resumed", &thread, |t| settled(t, 3)).await;
        assert!(shell.read(|s| s.snapshot_sequence()) >= shell_sequence);

        // Reconciled state equals what a fresh subscription loads from the server.
        let fresh = Arc::new(Store::new(ThreadState::new(thread_id.clone())));
        let fresh_driver = spawn(&fresh, supervisor.watch_session(), |s, store| {
            Box::pin(sync::thread(s, store))
        });
        until("fresh snapshot", &fresh, |t| t.status == SyncStatus::Live).await;
        let resumed = thread.read(timeline);
        eprintln!("timeline after reconnect: {resumed:?}");
        assert_eq!(
            resumed,
            fresh.read(timeline),
            "resumed timeline matches a fresh load"
        );
        let ids: std::collections::HashSet<_> = resumed.iter().map(|(id, _)| id).collect();
        assert_eq!(ids.len(), resumed.len(), "no duplicated rows");
        let messages = |t: &ThreadState| {
            t.projection
                .as_ref()
                .unwrap()
                .messages
                .iter()
                .map(|m| (m.id.clone(), m.text.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(thread.read(messages), fresh.read(messages));
        assert_eq!(thread.read(messages).len(), 6, "3 prompts and 3 replies");
        assert!(
            thread.read(ThreadState::text_deltas_enabled),
            "streamed deltas matched local state"
        );

        // Shutting the supervisor down ends every driver.
        supervisor.shutdown();
        drop(supervisor);
        for driver in [shell_driver, thread_driver, fresh_driver] {
            driver.join().unwrap();
        }
        assert!(
            server.child.try_wait().unwrap().is_none(),
            "server must survive the client"
        );
    });
    let home = server.home.clone();
    drop(server);
    let _ = std::fs::remove_dir_all(home);
}
