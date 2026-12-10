//! L3 integration harness: drives `t3-server-host` and `t3-client` against a real T3 server.
//!
//! ```ignore
//! #[test]
//! fn my_scenario() {
//!     let Some(h) = t3_l3::Harness::start() else { return }; // skipped unless T3_L3=1
//!     h.block_on(async {
//!         let session = h.session().await;
//!         // ... typed calls through t3_client ...
//!     });
//! } // dropping `h` stops the server and removes the temp home
//! ```
//!
//! Every harness owns a fresh T3 home under `$TMPDIR`, its own server on its own port, and
//! signals only the process ids `t3-server-host` reported for children it spawned. It never
//! touches `~/.t3`. See `README.md`.

pub mod proxy;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use futures::FutureExt;
use serde_json::{Value, json};
use t3_client::methods::{OrchestrationLaunchThread, OrchestrationSubscribeShell, ProjectsMutate};
use t3_client::{Auth, ConnectionState, Session, SessionConfig, Supervisor, SupervisorConfig};
use t3_server_host::{Connection, HostEvent, ServerHost, ServerHostConfig, ServerLayout};

pub use proxy::Proxy;

/// Opt-in switch: without it every scenario returns immediately, so plain `cargo test` stays fast.
pub const ENABLE_ENV: &str = "T3_L3";
/// Keeps the temp home (and its `server-output.log`) after a passing run.
pub const KEEP_ENV: &str = "T3_L3_KEEP";

const READY_TIMEOUT: Duration = Duration::from_secs(240);

pub fn enabled() -> bool {
    std::env::var(ENABLE_ENV).as_deref() == Ok("1")
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .expect("repo root")
}

/// Panics with `what` if `f` does not finish in `secs`.
pub async fn within<T>(what: &str, secs: u64, f: impl Future<Output = T>) -> T {
    futures::select! {
        value = f.fuse() => value,
        () = FutureExt::fuse(async_io::Timer::after(Duration::from_secs(secs)).map(|_| ())) => {
            panic!("timed out after {secs}s: {what}")
        }
    }
}

#[derive(Default)]
pub struct Options {
    /// A `statev2.sqlite` to COPY into the temp home before the server starts.
    pub seed_state_db: Option<PathBuf>,
}

pub struct StopReport {
    /// Server pids this harness captured over its lifetime.
    pub pids: Vec<u32>,
    /// Captured pids whose process group still existed after the stop.
    pub leftover: Vec<u32>,
}

pub struct Harness {
    home: PathBuf,
    // Field order is drop order: the client goes first, then the server host (which waits for
    // the process group to exit).
    client: Option<Supervisor>,
    host: Option<ServerHost>,
    events: Receiver<HostEvent>,
    seen: Mutex<Vec<HostEvent>>,
    pids: Mutex<Vec<u32>>,
    environment_id: String,
    connection: Connection,
    proxies: Mutex<Vec<(Supervisor, Proxy)>>,
}

impl Harness {
    /// Starts a server and a connected client, or returns `None` (and says so) unless `T3_L3=1`.
    pub fn start() -> Option<Self> {
        Self::start_with(Options::default())
    }

    pub fn start_with(options: Options) -> Option<Self> {
        if !enabled() {
            eprintln!("skipped: set {ENABLE_ENV}=1 to run against a real server");
            return None;
        }
        Some(Self::boot(options))
    }

    fn boot(options: Options) -> Self {
        let home = prepare_home(&options);
        let config = host_config(&home, free_port());

        let host = ServerHost::launch(config).expect("launch server host");
        let events = host.events();
        let connection = match host.wait_ready(READY_TIMEOUT) {
            Ok(connection) => connection,
            Err(error) => panic!(
                "server did not become ready: {error}\nlog: {}",
                home.join("server-output.log").display()
            ),
        };

        let (client, environment_id) = connect_client(&connection.http_base_url, &connection);
        let harness = Self {
            home,
            client: Some(client),
            host: Some(host),
            events,
            seen: Mutex::new(Vec::new()),
            pids: Mutex::new(vec![connection.pid]),
            environment_id,
            connection,
            proxies: Mutex::new(Vec::new()),
        };
        eprintln!(
            "l3 home {} server pid {} port {}",
            harness.home.display(),
            harness.connection.pid,
            harness.host().port()
        );
        harness
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn host(&self) -> &ServerHost {
        self.host.as_ref().expect("host is running")
    }

    /// The supervised client connected directly to the server.
    pub fn client(&self) -> &Supervisor {
        self.client.as_ref().expect("client is running")
    }

    /// The connection `t3-server-host` proved and authenticated at boot.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn environment_id(&self) -> &str {
        &self.environment_id
    }

    /// The current server pid, as reported by the host for the child it spawned.
    pub fn server_pid(&self) -> u32 {
        self.host()
            .connection()
            .map_or(self.connection.pid, |connection| connection.pid)
    }

    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        async_io::block_on(future)
    }

    /// The live session once connected (30 s).
    pub async fn session(&self) -> Session {
        within("client connects", 30, self.client().connected())
            .await
            .expect("client connects")
    }

    /// Waits for a session newer than `generation`.
    pub async fn session_after(&self, generation: u64, secs: u64) -> Session {
        let mut sessions = self.client().watch_session();
        within(
            "a replacement session",
            secs,
            sessions.wait_for(|s| s.as_ref().is_some_and(|s| s.generation() > generation)),
        )
        .await
        .flatten()
        .expect("replacement session")
    }

    /// Host events seen so far plus any that arrived since.
    pub fn host_events(&self) -> Vec<HostEvent> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(event) = self.events.try_recv() {
            seen.push(event);
        }
        seen.clone()
    }

    /// Blocks until a host event after those already consumed satisfies `accept`.
    pub fn wait_host_event(
        &self,
        timeout: Duration,
        mut accept: impl FnMut(&HostEvent) -> bool,
    ) -> HostEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(remaining) {
                Ok(event) => {
                    self.seen
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(event.clone());
                    if accept(&event) {
                        return event;
                    }
                }
                Err(error) => panic!("no matching host event within {timeout:?}: {error}"),
            }
        }
    }

    /// Records a pid that came from a host event, so teardown checks it too.
    pub fn capture_pid(&self, pid: u32) {
        let mut pids = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }

    /// SIGKILLs the current server's process group (a crash, as far as the host can tell). Only
    /// ever signals the pid the host spawned.
    pub fn crash_server(&self) -> u32 {
        let pid = self.server_pid();
        self.capture_pid(pid);
        assert!(pid > 1, "refusing to signal pid {pid}");
        let rc = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        assert_eq!(rc, 0, "kill -KILL of the server group {pid} failed");
        pid
    }

    /// A second client that reaches the server through a [`Proxy`] the scenario controls.
    /// Returns the index to pass to [`Self::proxied`].
    pub fn add_proxied_client(&self) -> usize {
        let proxy = Proxy::start(self.host().port()).expect("start proxy");
        let (client, _) = connect_client(&proxy.http_base(), &self.connection);
        let mut proxies = self.proxies.lock().unwrap_or_else(|e| e.into_inner());
        proxies.push((client, proxy));
        proxies.len() - 1
    }

    pub fn proxied<T>(&self, index: usize, f: impl FnOnce(&Supervisor, &Proxy) -> T) -> T {
        let proxies = self.proxies.lock().unwrap_or_else(|e| e.into_inner());
        let (client, proxy) = &proxies[index];
        f(client, proxy)
    }

    /// The proxied client's session newer than `generation` (0: any live session).
    pub async fn proxied_session_after(&self, index: usize, generation: u64, secs: u64) -> Session {
        let mut sessions = self.proxied(index, |client, _| client.watch_session());
        within(
            "the proxied client's session",
            secs,
            sessions.wait_for(|s| {
                s.as_ref()
                    .is_some_and(|s| generation == 0 || s.generation() > generation)
            }),
        )
        .await
        .flatten()
        .expect("proxied session")
    }

    /// Creates a git workspace under the home and a project for it. Returns `(project_id, workspace)`.
    pub async fn create_project(&self, session: &Session, title: &str) -> (String, PathBuf) {
        let workspace = self.home.join("workspaces").join(title);
        std::fs::create_dir_all(&workspace).expect("create workspace");
        std::fs::write(workspace.join("README.md"), "l3\n").expect("write README");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=l3", "-c", "user.email=l3@example.invalid"])
                .args(args)
                .current_dir(&workspace)
                .env_remove("GIT_DIR")
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["add", "--all"]);
        git(&["commit", "--quiet", "--message", "Initial commit"]);
        let project_id = uuid();
        let payload = json!({
            "type": "project.create",
            "commandId": uuid(),
            "projectId": project_id,
            "title": title,
            "workspaceRoot": workspace.to_string_lossy(),
        });
        let payload = serde_json::from_value(payload).expect("project.create payload");
        session
            .call::<ProjectsMutate>(&payload)
            .await
            .expect("projects.mutate project.create");
        (project_id, workspace)
    }

    /// Launches a thread on the free `Replay (dev)` provider and plays `message` as its first
    /// turn. Retries while the replay provider still advertises only its placeholder model.
    pub async fn launch_replay_thread(
        &self,
        session: &Session,
        project_id: &str,
        title: &str,
        message: &str,
        replay_model: &str,
    ) -> String {
        let payload = json!({
            "commandId": uuid(),
            "projectId": project_id,
            "title": title,
            "modelSelection": {"instanceId": "devReplay", "model": replay_model},
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "workspaceStrategy": {"type": "root"},
            "initialMessage": {"text": message, "attachments": []},
        });
        let payload: <OrchestrationLaunchThread as t3_client::RpcMethod>::Payload =
            serde_json::from_value(payload).expect("launchThread payload");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match session.call::<OrchestrationLaunchThread>(&payload).await {
                Ok(launched) => {
                    return serde_json::to_value(&launched).expect("encode")["threadId"]
                        .as_str()
                        .expect("threadId")
                        .to_owned();
                }
                Err(error) => {
                    let text = format!("{error:?}");
                    assert!(
                        Instant::now() < deadline,
                        "launchThread kept failing: {text}"
                    );
                    async_io::Timer::after(Duration::from_millis(250)).await;
                }
            }
        }
    }

    /// The first `snapshot` item of a typed `orchestration.subscribeShell` stream, as JSON
    /// (`projects`, `threads`, ...). The stream is dropped, which interrupts it.
    pub async fn shell_snapshot(&self, session: &Session) -> Value {
        use futures::StreamExt;
        let payload = serde_json::from_value(json!({})).expect("subscribeShell payload");
        let mut stream = session.stream::<OrchestrationSubscribeShell>(&payload);
        loop {
            let item = within("shell snapshot", 30, stream.next())
                .await
                .expect("shell stream ended before its snapshot")
                .expect("shell stream item");
            let item = serde_json::to_value(&item).expect("encode shell item");
            if item["kind"] == "snapshot" {
                return item["snapshot"].clone();
            }
        }
    }

    /// Stops the client, then the server, and reports whether any captured process group
    /// survived. Dropping the harness does the same without the report.
    pub fn stop(mut self) -> StopReport {
        self.teardown()
    }

    fn teardown(&mut self) -> StopReport {
        self.proxies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        if let Some(host) = self.host.take() {
            // Waits until the server process and its group are gone.
            host.shutdown();
        }
        let pids = self.pids.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let leftover: Vec<u32> = pids.iter().copied().filter(|&p| group_exists(p)).collect();
        for &pid in &leftover {
            // Our own captured group, and only ours. pid 0/1 can never be captured.
            if pid > 1 {
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            }
        }
        StopReport { pids, leftover }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let report = self.teardown();
        if !report.leftover.is_empty() {
            eprintln!("l3: killed leaked server groups {:?}", report.leftover);
        }
        if std::thread::panicking() || std::env::var_os(KEEP_ENV).is_some() {
            eprintln!("l3: kept {}", self.home.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }
}

/// True while any process in group `pid` exists. Reads the process table, because signalling a
/// freed pgid could hit an unrelated group.
pub fn group_exists(pid: u32) -> bool {
    let Ok(output) = Command::new("ps").args(["-A", "-o", "pgid="]).output() else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim().parse() == Ok(pid))
}

fn connect_client(http_base: &str, connection: &Connection) -> (Supervisor, String) {
    let base: url::Url = http_base.parse().expect("http base url");
    let descriptor = async_io::block_on(t3_client::http::fetch_descriptor(&base))
        .expect("environment descriptor");
    let mut config = SupervisorConfig::new(SessionConfig::new(
        base,
        Auth::Bearer(connection.bearer_token.as_str().into()),
    ));
    config.expected_environment_id = Some(descriptor.environment_id.clone());
    (Supervisor::start(config), descriptor.environment_id)
}

/// A fresh temp T3 home with `Replay (dev)` seeded (and `options.seed_state_db` copied in).
pub fn prepare_home(options: &Options) -> PathBuf {
    let root = repo_root();
    assert!(
        root.join("node_modules").is_dir(),
        "run `vp i` before T3_L3=1"
    );
    let home = fresh_home();
    let userdata = home.join("userdata");
    std::fs::create_dir_all(&userdata).expect("create userdata");
    if let Some(db) = &options.seed_state_db {
        // Copy, never link: the server migrates and writes this file.
        std::fs::copy(db, userdata.join("statev2.sqlite")).expect("copy seed database");
    }
    write_settings(&home, &root);
    home
}

/// The desktop-path launch configuration for a prepared home.
pub fn host_config(home: &Path, port: u16) -> ServerHostConfig {
    let mut config = ServerHostConfig::new(
        ServerLayout::Development {
            repo_root: repo_root(),
        },
        home,
    );
    // Chosen by the harness, not the host's 3773 scan: concurrent harnesses cannot collide.
    config.port = Some(port);
    config
        .env
        .push(("T3CODE_TELEMETRY_ENABLED".into(), Some("false".into())));
    // Keeps provider discovery and shell hydration off the developer's real home.
    config
        .env
        .push(("HOME".into(), Some(home.as_os_str().to_owned())));
    config.env.push((
        "T3CODE_AUTO_BOOTSTRAP_PROJECT_FROM_CWD".into(),
        Some("0".into()),
    ));
    config.output_log = Some(home.join("server-output.log"));
    config
}

/// A free loopback port below every OS's ephemeral range (macOS 49152+, Linux 32768+): an
/// outgoing connection of a sibling scenario can grab an ephemeral port between our probe and
/// the server's bind, and the server then silently listens elsewhere.
pub fn free_port() -> u16 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
        ^ (u64::from(std::process::id()) << 32)
        ^ NEXT.fetch_add(0x9e37_79b9, Ordering::SeqCst);
    loop {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let port = 12_000 + (seed % 20_000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn fresh_home() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let home = tmp.join(format!(
        "t3-l3.{}.{}.{nanos}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&home).expect("create temp home");
    let real = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(real) = real {
        assert!(
            !home.starts_with(real.join(".t3")),
            "the harness must never run under ~/.t3"
        );
    }
    home
}

/// Mirrors `scripts/scenarios/start-app.ts` `prepareHome`: `Replay (dev)` is the default model
/// and every real provider is off, so no turn can reach a paid model. A source-run server only
/// seeds the replay instance itself in `vp run dev` (`--dev-url`), which a desktop launch lacks.
fn write_settings(home: &Path, repo_root: &Path) {
    let node = std::env::var("T3_L3_NODE").unwrap_or_else(|_| "node".to_owned());
    let node = which(&node).unwrap_or_else(|| PathBuf::from(node));
    let agent = repo_root.join("apps/server/scripts/dev-replay-agent.ts");
    assert!(agent.is_file(), "missing {}", agent.display());
    let mut instances = serde_json::Map::new();
    for driver in [
        "codex",
        "claudeAgent",
        "cursor",
        "muse",
        "pi",
        "opencode",
        "antigravity",
    ] {
        let mut instance = json!({"driver": driver, "enabled": false});
        if driver == "codex" {
            // A command that only fails, like the scenario shim.
            instance["config"] = json!({"binaryPath": "/usr/bin/false"});
        }
        instances.insert(driver.to_owned(), instance);
    }
    instances.insert(
        "devReplay".into(),
        json!({
            "displayName": "Replay (dev)",
            "driver": "acpRegistry",
            "config": {
                "source": "local",
                "commandPath": node,
                "commandArgs": [agent],
            },
        }),
    );
    let settings: Value = json!({
        "defaultModelSelection": {"instanceId": "devReplay", "model": "showcase"},
        "providerInstances": instances,
    });
    std::fs::write(
        home.join("userdata/settings.json"),
        serde_json::to_vec_pretty(&settings).expect("encode settings"),
    )
    .expect("write settings.json");
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

fn uuid() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0u8; 16];
    // Unique per call within and across processes; the server only needs distinct ids.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    bytes[..8].copy_from_slice(&(nanos as u64).to_le_bytes());
    bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    bytes[12..].copy_from_slice(&(COUNTER.fetch_add(1, Ordering::SeqCst) as u32).to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Waits for the client to report `Connected` at or after `generation`.
pub async fn wait_connected(client: &Supervisor, generation: u64, secs: u64) {
    let mut states = client.watch_state();
    within(
        "client connected",
        secs,
        states.wait_for(|state| {
            matches!(state, ConnectionState::Connected { generation: g } if *g >= generation)
        }),
    )
    .await;
}
