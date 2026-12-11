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
//! Every harness owns a fresh T3 home under `$TMPDIR` and its own server on its own port. It
//! never signals a process itself: crashes go through the host's guarded handle, and stopping
//! relies on the host's sweep-before-reap. It never touches `~/.t3`. See `README.md`.

pub mod proxy;

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use futures::FutureExt;
use serde_json::{Value, json};
use t3_client::methods::{
    OrchestrationDispatchCommand, OrchestrationSubscribeShell, ProjectsMutate,
};
use t3_client::{Auth, ConnectionState, Session, SessionConfig, Supervisor, SupervisorConfig};
use t3_server_host::{Connection, HostEvent, ServerHost, ServerHostConfig, ServerLayout};

pub use proxy::Proxy;

/// Opt-in switch: without it every scenario returns immediately, so plain `cargo test` stays fast.
pub const ENABLE_ENV: &str = "T3_L3";
/// Keeps the temp home (and its `server-output.log`) after a passing run.
pub const KEEP_ENV: &str = "T3_L3_KEEP";

const READY_TIMEOUT: Duration = Duration::from_secs(240);
const PORT_ATTEMPTS: usize = 5;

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

#[derive(Clone, Debug)]
pub struct StopReport {
    /// Server pids the host reported over this harness's lifetime.
    pub pids: Vec<u32>,
    /// Reported pids whose process group still existed after the host stopped. Report only: the
    /// harness never signals them, because after the host reaped a leader its pgid may be reused.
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
    environment_id: String,
    connection: Connection,
    proxies: Mutex<Vec<(Supervisor, Proxy)>>,
    report: Option<StopReport>,
    /// `stop()` handed the report to the caller, who asserts on it; Drop then only cleans up.
    report_returned: bool,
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
        let log = home.join("server-output.log");
        let mut seen = Vec::new();
        let mut attempt = 0;
        // The server cannot bind port 0 (the bootstrap's PortSchema starts at 1), so a probed port
        // can still be taken before the server binds it. Then the run fails with EADDRINUSE and
        // the harness retries on a fresh port instead of letting the host restart onto it.
        let (host, events, connection) = loop {
            attempt += 1;
            let log_start = std::fs::metadata(&log).map_or(0, |m| m.len());
            let host =
                ServerHost::launch(host_config(&home, free_port())).expect("launch server host");
            let events = host.events();
            match wait_boot(&events, &mut seen, &log, log_start) {
                Boot::Ready(connection) => break (host, events, connection),
                Boot::AddrInUse if attempt < PORT_ATTEMPTS => {
                    eprintln!("l3: port {} was taken; retrying", host.port());
                    host.shutdown();
                }
                Boot::AddrInUse => panic!("no free port after {attempt} attempts"),
                Boot::Failed(reason) => {
                    panic!(
                        "server did not become ready: {reason}\nlog: {}",
                        log.display()
                    )
                }
            }
        };

        let (client, environment_id) = connect_client(&connection.http_base_url, &connection);
        eprintln!(
            "l3 home {} server pid {} port {}",
            home.display(),
            connection.pid,
            host.port()
        );
        Self {
            home,
            client: Some(client),
            host: Some(host),
            events,
            seen: Mutex::new(seen),
            environment_id,
            connection,
            proxies: Mutex::new(Vec::new()),
            report: None,
            report_returned: false,
        }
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

    /// SIGKILLs the live server's process group through the host, which delivers it only while
    /// the group leader is unreaped (a crash, as far as the host can tell). Returns that pid.
    pub fn crash_server(&self) -> u32 {
        self.host()
            .signal_active_group(libc::SIGKILL)
            .expect("a live, unreaped server group to crash")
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

    /// A new, empty directory under the fixture home, named by a generated id.
    pub fn fixture_dir(&self) -> PathBuf {
        let parent = self.home.join("workspaces");
        std::fs::create_dir_all(&parent).expect("create workspaces dir");
        let dir = parent.join(uuid());
        std::fs::create_dir(&dir).expect("create fixture dir");
        let canonical = dir.canonicalize().expect("canonical fixture dir");
        assert!(
            canonical.starts_with(&self.home),
            "fixture dir {} escapes the fixture home {}",
            canonical.display(),
            self.home.display()
        );
        canonical
    }

    /// Creates a git workspace in a fresh fixture dir and a project titled `title` for it.
    /// Returns `(project_id, workspace)`.
    pub async fn create_project(&self, session: &Session, title: &str) -> (String, PathBuf) {
        let workspace = self.fixture_dir();
        std::fs::write(workspace.join("README.md"), "l3\n").expect("write README");
        let git = |args: &[&str]| {
            let status = isolated_git(&self.home)
                .args(args)
                .current_dir(&workspace)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["add", "--", "README.md"]);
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

    /// Creates an idle thread on the free `Replay (dev)` provider. Returns its id.
    pub async fn create_replay_thread(
        &self,
        session: &Session,
        project_id: &str,
        title: &str,
        replay_model: &str,
    ) -> String {
        let thread_id = uuid();
        dispatch(
            session,
            json!({
                "type": "thread.create",
                "commandId": uuid(),
                "threadId": thread_id,
                "projectId": project_id,
                "title": title,
                "createdBy": "user",
                "creationSource": "web",
                "modelSelection": {"instanceId": "devReplay", "model": replay_model},
                "runtimeMode": "full-access",
                "interactionMode": "default",
                "branch": null,
                "worktreePath": null,
            }),
        )
        .await;
        thread_id
    }

    /// Sends `text` as a user message, which starts a turn. Returns the message id.
    pub async fn send_message(&self, session: &Session, thread_id: &str, text: &str) -> String {
        let message_id = uuid();
        dispatch(
            session,
            json!({
                "type": "message.dispatch",
                "commandId": uuid(),
                "threadId": thread_id,
                "messageId": message_id,
                "text": text,
                "attachments": [],
                "createdBy": "user",
                "creationSource": "web",
                "dispatchMode": {"type": "start_immediately"},
            }),
        )
        .await;
        message_id
    }

    /// The first `snapshot` item of a typed `orchestration.subscribeShell` stream, as JSON
    /// (`projects`, `threads`, ...). The stream is dropped, which interrupts it.
    pub async fn shell_snapshot(&self, session: &Session) -> Value {
        let mut stream = shell_stream(session);
        loop {
            let item = next_shell_item(&mut stream).await;
            if item["kind"] == "snapshot" {
                return item["snapshot"].clone();
            }
        }
    }

    /// Waits on one shell subscription until project `project_id` is listed: in its snapshot, or
    /// in a later `project.updated` item.
    pub async fn await_project(&self, session: &Session, project_id: &str, secs: u64) {
        let mut stream = shell_stream(session);
        within("the project to be listed", secs, async {
            loop {
                let item = next_shell_item(&mut stream).await;
                let listed = match item["kind"].as_str() {
                    Some("snapshot") => item["snapshot"]["projects"]
                        .as_array()
                        .expect("snapshot projects")
                        .iter()
                        .any(|p| p["id"] == project_id),
                    Some("project.updated") => item["project"]["id"] == project_id,
                    _ => false,
                };
                if listed {
                    return;
                }
            }
        })
        .await;
    }

    /// Stops the client, then the server, and reports whether any reported process group
    /// survived; the caller asserts on it. Dropping the harness instead fails on a leftover.
    pub fn stop(mut self) -> StopReport {
        self.report_returned = true;
        self.teardown()
    }

    fn teardown(&mut self) -> StopReport {
        if let Some(report) = &self.report {
            return report.clone();
        }
        self.proxies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        if let Some(host) = self.host.take() {
            // Returns once every run was swept and reaped by the host's exit watcher.
            host.shutdown();
        }
        let mut pids = vec![self.connection.pid];
        for event in self.host_events() {
            let pid = match event {
                HostEvent::Started { pid } | HostEvent::Exited { pid, .. } => pid,
                HostEvent::Ready(connection) => connection.pid,
                _ => continue,
            };
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        let leftover = pids.iter().copied().filter(|&p| group_exists(p)).collect();
        let report = StopReport { pids, leftover };
        self.report = Some(report.clone());
        report
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let report = self.teardown();
        let leaked = !report.leftover.is_empty();
        if leaked || std::thread::panicking() || std::env::var_os(KEEP_ENV).is_some() {
            eprintln!("l3: kept {}", self.home.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.home);
        }
        if leaked && !self.report_returned && !std::thread::panicking() {
            panic!(
                "server process groups survived the host's stop: {:?}",
                report.leftover
            );
        }
    }
}

enum Boot {
    Ready(Connection),
    AddrInUse,
    Failed(String),
}

fn wait_boot(
    events: &Receiver<HostEvent>,
    seen: &mut Vec<HostEvent>,
    log: &Path,
    log_start: u64,
) -> Boot {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(remaining) else {
            return Boot::Failed(format!("not ready within {READY_TIMEOUT:?}"));
        };
        seen.push(event.clone());
        match event {
            HostEvent::Ready(connection) => return Boot::Ready(connection),
            HostEvent::Exited { reason, .. } => {
                if log_tail(log, log_start).contains("EADDRINUSE") {
                    return Boot::AddrInUse;
                }
                eprintln!("l3: server exited before ready ({reason}); the host restarts it");
            }
            HostEvent::StateDirOwned => return Boot::Failed("another server owns the home".into()),
            HostEvent::AuthFailed { reason } => return Boot::Failed(reason),
            HostEvent::Stopped => return Boot::Failed("the host stopped".into()),
            _ => {}
        }
    }
}

fn log_tail(log: &Path, from: u64) -> String {
    let bytes = std::fs::read(log).unwrap_or_default();
    let from = usize::try_from(from).unwrap_or(usize::MAX).min(bytes.len());
    String::from_utf8_lossy(&bytes[from..]).into_owned()
}

async fn dispatch(session: &Session, command: Value) {
    let kind = command["type"].as_str().unwrap_or_default().to_owned();
    let payload = serde_json::from_value(command).expect("dispatch payload");
    if let Err(error) = session.call::<OrchestrationDispatchCommand>(&payload).await {
        panic!("orchestration.dispatchCommand {kind}: {error:?}");
    }
}

type ShellStream = t3_client::RpcStream<
    <OrchestrationSubscribeShell as t3_client::RpcMethod>::Success,
    <OrchestrationSubscribeShell as t3_client::RpcMethod>::Error,
>;

fn shell_stream(session: &Session) -> ShellStream {
    let payload = serde_json::from_value(json!({})).expect("subscribeShell payload");
    session.stream::<OrchestrationSubscribeShell>(&payload)
}

async fn next_shell_item<S, T, E>(stream: &mut S) -> Value
where
    S: futures::Stream<Item = Result<T, E>> + Unpin,
    T: serde::Serialize,
    E: std::fmt::Debug,
{
    use futures::StreamExt;
    let item = within("a shell stream item", 30, stream.next())
        .await
        .expect("shell stream ended")
        .expect("shell stream item");
    serde_json::to_value(&item).expect("encode shell item")
}

/// True while any process in group `pid` exists. Reads the process table and never signals,
/// because a freed pgid can belong to an unrelated group.
/// Panics when `ps` cannot be inspected: a failed inspection must not read as a clean stop.
pub fn group_exists(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-A", "-o", "pgid="])
        .output()
        .expect("run ps to inspect process groups");
    assert!(output.status.success(), "ps failed: {:?}", output.status);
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
    let parent = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let home = create_fixture_home(&parent, &live_installs()).expect("create fixture home");
    let userdata = home.join("userdata");
    std::fs::create_dir(&userdata).expect("create userdata");
    std::fs::create_dir(home.join("tmp")).expect("create tmp");
    if let Some(db) = &options.seed_state_db {
        // Copy, never link: the server migrates and writes this file.
        std::fs::copy(db, userdata.join("statev2.sqlite")).expect("copy seed database");
    }
    write_settings(&home);
    home
}

/// Every place the developer's live T3 install can be: `.t3` under the account's home directory
/// (from the password database, so an overridden `HOME` cannot hide it), under `$HOME` when that
/// differs, and `$T3CODE_HOME` when exported.
pub fn live_installs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = account_home() {
        roots.push(home.join(".t3"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        roots.push(PathBuf::from(home).join(".t3"));
    }
    if let Some(custom) = std::env::var_os("T3CODE_HOME").filter(|h| !h.is_empty()) {
        roots.push(PathBuf::from(custom));
    }
    roots
}

fn account_home() -> Option<PathBuf> {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: getpwuid_r writes into `pwd` and `buf`, both live for this call; `result` is
    // null on failure and otherwise points at `pwd`.
    let rc = unsafe {
        libc::getpwuid_r(libc::geteuid(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result)
    };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    // SAFETY: on success pw_dir is a NUL-terminated string inside `buf`.
    let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) };
    Some(PathBuf::from(OsString::from_vec(dir.to_bytes().to_vec())))
}

/// Creates `<parent>/t3-l3.XXXXXX` exclusively with mode 0700 and returns its canonical path.
/// Refuses, before creating anything, a parent that resolves (through any symlink) into any of
/// `live` (see [`live_installs`]). Fails closed when no live install location is known.
pub fn create_fixture_home(parent: &Path, live: &[PathBuf]) -> io::Result<PathBuf> {
    if live.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot locate the live T3 install to keep the fixture out of it",
        ));
    }
    let parent = parent.canonicalize()?;
    for root in live {
        let resolved = root.canonicalize().unwrap_or_else(|_| {
            // Not created yet: resolve the nearest existing ancestor so a symlinked home still
            // compares by its real path.
            let mut existing = root.as_path();
            let mut rest = Vec::new();
            while let Some(name) = existing.file_name() {
                rest.push(name.to_owned());
                existing = existing.parent().unwrap_or(Path::new("/"));
                if let Ok(real) = existing.canonicalize() {
                    return rest.iter().rev().fold(real, |acc, n| acc.join(n));
                }
            }
            root.clone()
        });
        if parent.starts_with(&resolved) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "temp parent {} is inside the live install {}",
                    parent.display(),
                    resolved.display()
                ),
            ));
        }
    }
    let mut template = parent.join("t3-l3.XXXXXX").into_os_string().into_vec();
    template.push(0);
    // SAFETY: `template` is a writable NUL-terminated buffer that mkdtemp fills in place.
    let created = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
    if created.is_null() {
        return Err(io::Error::last_os_error());
    }
    template.pop();
    Ok(PathBuf::from(OsString::from_vec(template)))
}

/// Everything the fixture server's environment holds: the inherited `PATH` (node, git), a temp
/// `HOME` and `TMPDIR`, and the T3 switches the harness needs. Nothing else from the developer's
/// shell reaches it, so no provider credential, `T3CODE_*` export or XDG/config dir does either.
fn server_env(home: &Path) -> Vec<(OsString, Option<OsString>)> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    vec![
        ("PATH".into(), Some(path)),
        // Keeps provider discovery and shell hydration off the developer's real home.
        ("HOME".into(), Some(home.as_os_str().to_owned())),
        ("TMPDIR".into(), Some(home.join("tmp").into_os_string())),
        ("T3CODE_TELEMETRY_ENABLED".into(), Some("false".into())),
        (
            "T3CODE_AUTO_BOOTSTRAP_PROJECT_FROM_CWD".into(),
            Some("0".into()),
        ),
    ]
}

/// The desktop-path launch configuration for a prepared home.
pub fn host_config(home: &Path, port: u16) -> ServerHostConfig {
    let mut config = ServerHostConfig::new(
        ServerLayout::Development {
            repo_root: repo_root(),
        },
        home,
    );
    config.node = node_path();
    // Chosen by the harness, not the host's 3773 scan: concurrent harnesses cannot collide.
    config.port = Some(port);
    config.clear_env = true;
    config.env = server_env(home);
    config.output_log = Some(home.join("server-output.log"));
    config
}

/// git with nothing from the caller's git environment or config: no `GIT_DIR`, `GIT_INDEX_FILE`,
/// `GIT_WORK_TREE`, global or system config, or hooks path.
fn isolated_git(home: &Path) -> Command {
    let mut git = Command::new("git");
    git.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "user.name=l3", "-c", "user.email=l3@example.invalid"])
        .args(["-c", "commit.gpgsign=false"]);
    git
}

/// A free loopback port below every OS's ephemeral range (macOS 49152+, Linux 32768+), so an
/// outgoing connection of a sibling scenario cannot be assigned it. A port taken between this
/// probe and the server's bind is retried by [`Harness::boot`].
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

fn node_path() -> PathBuf {
    let node = std::env::var("T3_L3_NODE").unwrap_or_else(|_| "node".to_owned());
    which(&node).unwrap_or_else(|| PathBuf::from(node))
}

/// Mirrors `scripts/scenarios/start-app.ts` `prepareHome`: `Replay (dev)` is the default model
/// and every real provider is off, so no turn can reach a paid model. A source-run server only
/// seeds the replay instance itself in `vp run dev` (`--dev-url`), which a desktop launch lacks.
fn write_settings(home: &Path) {
    let agent = repo_root().join("apps/server/scripts/dev-replay-agent.ts");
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
                "commandPath": node_path(),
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
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

pub fn uuid() -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn server_env_is_the_allowlist_and_nothing_else() {
        let config = host_config(Path::new("/fixture/home"), 4000);
        assert!(config.clear_env, "the server must not inherit the shell");
        let keys: Vec<&OsStr> = config.env.iter().map(|(k, _)| k.as_os_str()).collect();
        assert_eq!(
            keys,
            [
                "PATH",
                "HOME",
                "TMPDIR",
                "T3CODE_TELEMETRY_ENABLED",
                "T3CODE_AUTO_BOOTSTRAP_PROJECT_FROM_CWD"
            ]
            .map(OsStr::new)
        );
        let value = |key: &str| {
            config
                .env
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| v.clone())
        };
        assert_eq!(value("HOME"), Some("/fixture/home".into()));
        assert_eq!(value("TMPDIR"), Some("/fixture/home/tmp".into()));
    }

    #[test]
    fn fixture_home_refuses_the_live_install_and_is_private() {
        let scratch = create_fixture_home(&std::env::temp_dir(), &live_installs()).unwrap();
        let fake_home = scratch.join("user");
        let userdata = fake_home.join(".t3/userdata");
        std::fs::create_dir_all(userdata.join("nested")).unwrap();
        let link = scratch.join("link-into-userdata");
        std::os::unix::fs::symlink(&userdata, &link).unwrap();
        for parent in [
            fake_home.join(".t3"),
            userdata.clone(),
            userdata.join("nested"),
            link,
        ] {
            let error = create_fixture_home(&parent, &[fake_home.join(".t3")]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{parent:?}");
        }
        assert_eq!(std::fs::read_dir(&userdata).unwrap().count(), 1);

        let first = create_fixture_home(&scratch, &[fake_home.join(".t3")]).unwrap();
        let second = create_fixture_home(&scratch, &[fake_home.join(".t3")]).unwrap();
        assert_ne!(first, second);
        let mode = std::fs::metadata(&first).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(
            create_fixture_home(&scratch, &[]).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn live_installs_ignore_an_overridden_home() {
        let account = account_home().expect("account home");
        assert!(live_installs().contains(&account.join(".t3")));
    }
}
