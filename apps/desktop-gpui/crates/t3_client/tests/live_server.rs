//! End to end against a real Node server from this checkout, run with the free `Replay (dev)`
//! provider: connect, config + shell, create a thread, run a turn to completion, interrupt a
//! turn, then drop the socket and check the shell stream resumes from its cursor.
//!
//! Run: `cargo test -p t3_client --test live_server -- --ignored --nocapture` (outside the
//! sandbox; needs `vp i` in the checkout).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use t3_client::{Client, ConnectionState, Credentials, Error, Subscription};
use tokio::io::AsyncWriteExt as _;
use tokio::process::{Child, Command};
use tokio::time::{Instant, timeout};

const PORT: u16 = 14110;
const STEP: Duration = Duration::from_secs(60);

fn log(line: impl AsRef<str>) {
    println!("[live] {}", line.as_ref());
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The server child; killed if the test panics, stopped with SIGTERM otherwise.
struct Server {
    child: Child,
    pid: u32,
}

impl Server {
    async fn start(repo: &Path, home: &Path, token: &str, secret: &str) -> Self {
        let bootstrap = json!({
            "mode": "desktop",
            "noBrowser": true,
            "port": PORT,
            "t3Home": home,
            "host": "127.0.0.1",
            "desktopBootstrapToken": token,
            "desktopBootstrapSecret": secret,
            "tailscaleServeEnabled": false,
            "tailscaleServePort": 443,
        });
        let log_file = std::fs::File::create(home.join("server.log")).unwrap();
        let mut command = Command::new("node");
        command
            .arg(repo.join("apps/server/src/bin.ts"))
            .args(["--bootstrap-fd", "0", "--base-dir"])
            .arg(home)
            // A dev URL registers the Replay provider; nothing needs to listen there.
            .args(["--dev-url", "http://127.0.0.1:9"])
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(log_file.try_clone().unwrap())
            .stderr(log_file)
            .kill_on_drop(true);
        for (name, _) in std::env::vars() {
            if name.starts_with("T3CODE_") || name.starts_with("VITE_") {
                command.env_remove(name);
            }
        }
        let mut child = command.spawn().expect("spawn node");
        let pid = child.id().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(format!("{bootstrap}\n").as_bytes())
            .await
            .unwrap();
        drop(stdin);
        log(format!(
            "spawned server pid {pid} on port {PORT}, home {}",
            home.display()
        ));
        Self { child, pid }
    }

    async fn stop(mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.pid.to_string()])
            .status();
        match timeout(Duration::from_secs(10), self.child.wait()).await {
            Ok(status) => log(format!("server pid {} exited: {:?}", self.pid, status)),
            Err(_) => {
                let _ = self.child.kill().await;
                log(format!(
                    "server pid {} killed after SIGTERM timeout",
                    self.pid
                ));
            }
        }
    }
}

async fn wait_until_up(base: &str) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(180);
    let started = Instant::now();
    while Instant::now() < deadline {
        if let Ok(response) = http
            .get(format!("{base}/.well-known/t3/environment"))
            .send()
            .await
            && response.status().is_success()
        {
            log(format!("server up after {:?}", started.elapsed()));
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("server did not come up; see server.log");
}

/// Reads items until `matches` returns true; returns that item.
async fn until(sub: &Subscription, what: &str, mut matches: impl FnMut(&Value) -> bool) -> Value {
    timeout(STEP, async {
        loop {
            let item = sub
                .next_item()
                .await
                .unwrap_or_else(|| panic!("stream ended waiting for {what}"))
                .unwrap_or_else(|e| panic!("stream failed waiting for {what}: {e}"));
            if matches(&item) {
                return item;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn wait_state(client: &Client, want: impl Fn(&ConnectionState) -> bool, what: &str) {
    let mut states = client.state();
    timeout(STEP, states.wait_for(|state| want(state)))
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
        .unwrap();
}

fn run_status(item: &Value) -> Option<(&str, &str)> {
    let event = &item["event"];
    if item["kind"] != "event"
        || !matches!(event["type"].as_str(), Some("run.created" | "run.updated"))
    {
        return None;
    }
    Some((
        event["payload"]["id"].as_str()?,
        event["payload"]["status"].as_str()?,
    ))
}

/// The replay provider advertises its models only after its first probe, so dispatch retries.
async fn send_message(client: &Client, thread_id: &str, text: &str, model: &str) -> Value {
    let deadline = Instant::now() + STEP;
    loop {
        let result = client
            .dispatch_command(json!({
                "type": "message.dispatch",
                "createdBy": "user",
                "creationSource": "web",
                "threadId": thread_id,
                "messageId": uuid(),
                "text": text,
                "attachments": [],
                "modelSelection": {"instanceId": "devReplay", "model": model},
                "dispatchMode": {"type": "start_immediately"},
            }))
            .await;
        match result {
            Err(Error::Rpc { message, .. })
                if message.contains("not advertised") && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            other => return other.expect("message.dispatch"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spawns a real node server on port 14110; run outside the sandbox with --ignored"]
async fn live_server_round_trip() {
    let repo: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let home = repo.join(".t3/home-p2").join(format!("run-{}", uuid()));
    let workspace = home.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("README.md"), "# live test\n").unwrap();

    let secret = format!("{}{}", uuid().replace('-', ""), uuid().replace('-', ""));
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let token = t3_client::desktop_bootstrap_token(&secret, now_ms);
    let server = Server::start(&repo, &home, &token, &secret).await;
    let base = format!("http://127.0.0.1:{PORT}");
    wait_until_up(&base).await;

    let client = Client::connect(Credentials::bootstrap(base.parse().unwrap(), token));
    wait_state(&client, |s| *s == ConnectionState::Connected, "connected").await;
    log("connected: token exchanged, ticket issued, /ws open");

    let config = client.subscribe_server_config();
    let snapshot = until(&config, "server config snapshot", |item| {
        item["type"] == "snapshot"
    })
    .await;
    let providers = snapshot["config"]["providers"]
        .as_array()
        .map_or(0, Vec::len);
    log(format!("server config snapshot: {providers} providers"));

    let shell = client.subscribe_shell();
    let snapshot = until(&shell, "shell snapshot", |item| item["kind"] == "snapshot").await;
    log(format!(
        "shell snapshot: sequence {}, {} projects, {} threads",
        snapshot["snapshot"]["snapshotSequence"],
        snapshot["snapshot"]["projects"]
            .as_array()
            .map_or(0, Vec::len),
        snapshot["snapshot"]["threads"]
            .as_array()
            .map_or(0, Vec::len),
    ));

    let project_id = uuid();
    client
        .call(
            "projects.mutate",
            json!({
                "type": "project.create",
                "commandId": uuid(),
                "projectId": project_id,
                "title": "Live test",
                "workspaceRoot": workspace,
            }),
        )
        .await
        .expect("project.create");
    until(&shell, "project.updated", |item| {
        item["kind"] == "project.updated" && item["project"]["id"] == project_id.as_str()
    })
    .await;
    log(format!(
        "project {project_id} created and seen on the shell stream"
    ));

    let thread_id = uuid();
    let created = client
        .dispatch_command(json!({
            "type": "thread.create",
            "createdBy": "user",
            "creationSource": "web",
            "threadId": thread_id,
            "projectId": project_id,
            "title": "Replay thread",
            "modelSelection": {"instanceId": "devReplay", "model": "showcase"},
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "branch": null,
            "worktreePath": null,
        }))
        .await
        .expect("thread.create");
    log(format!("thread.create -> {created}"));
    until(&shell, "thread.updated", |item| {
        item["kind"] == "thread.updated" && item["thread"]["id"] == thread_id.as_str()
    })
    .await;

    let thread = client.subscribe_thread(&thread_id);
    let snapshot = until(&thread, "thread snapshot", |item| {
        item["kind"] == "snapshot"
    })
    .await;
    log(format!(
        "thread snapshot at sequence {}",
        snapshot["snapshotSequence"]
    ));

    let sent = send_message(&client, &thread_id, "Show me what you can do", "showcase").await;
    log(format!("message.dispatch (showcase) -> {sent}"));
    let mut event_types = Vec::new();
    let done = until(&thread, "showcase run to finish", |item| {
        if let Some(kind) = item["event"]["type"].as_str() {
            event_types.push(kind.to_owned());
        }
        matches!(
            run_status(item),
            Some((_, "completed" | "failed" | "interrupted" | "cancelled"))
        )
    })
    .await;
    event_types.dedup();
    log(format!("thread events: {}", event_types.join(", ")));
    assert_eq!(run_status(&done).unwrap().1, "completed", "{done}");
    log(format!("run {} completed", run_status(&done).unwrap().0));

    let first_run = run_status(&done).unwrap().0.to_owned();
    send_message(&client, &thread_id, "Write a file", "approval").await;
    let active = until(
        &thread,
        "second run to start",
        |item| matches!(run_status(item), Some((id, "running" | "waiting")) if id != first_run),
    )
    .await;
    let (run_id, status) = run_status(&active).unwrap();
    let run_id = run_id.to_owned();
    log(format!("run {run_id} is {status}; interrupting"));
    client
        .dispatch_command(json!({
            "type": "run.interrupt",
            "threadId": thread_id,
            "runId": run_id,
        }))
        .await
        .expect("run.interrupt");
    let interrupted = until(&thread, "run to stop", |item| {
        matches!(run_status(item), Some((id, status)) if id == run_id && status != "waiting" && status != "running")
    })
    .await;
    assert_eq!(
        run_status(&interrupted).unwrap().1,
        "interrupted",
        "{interrupted}"
    );
    log(format!("run {run_id} interrupted"));

    client.reconnect();
    wait_state(
        &client,
        |s| matches!(s, ConnectionState::Reconnecting { .. }),
        "reconnecting",
    )
    .await;
    log("socket dropped; reconnecting");
    wait_state(&client, |s| *s == ConnectionState::Connected, "reconnected").await;
    log("reconnected");

    let second_thread = uuid();
    client
        .dispatch_command(json!({
            "type": "thread.create",
            "createdBy": "user",
            "creationSource": "web",
            "threadId": second_thread,
            "projectId": project_id,
            "title": "After reconnect",
            "modelSelection": {"instanceId": "devReplay", "model": "showcase"},
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "branch": null,
            "worktreePath": null,
        }))
        .await
        .expect("thread.create after reconnect");
    let resumed = until(&shell, "new thread on the resumed shell stream", |item| {
        let authoritative =
            item["kind"] == "snapshot" && item.get("resolvedRepositoryIdentityRoots").is_none();
        assert!(
            !authoritative,
            "resume should replay from the cursor, not resend a snapshot"
        );
        item["kind"] == "thread.updated" && item["thread"]["id"] == second_thread.as_str()
    })
    .await;
    log(format!(
        "shell stream resumed from its cursor: thread.updated sequence {} without a new snapshot",
        resumed["sequence"]
    ));

    client.shutdown();
    wait_state(&client, |s| *s == ConnectionState::Closed, "closed").await;
    server.stop().await;
    let _ = std::fs::remove_dir_all(&home);
    log("done");
}
