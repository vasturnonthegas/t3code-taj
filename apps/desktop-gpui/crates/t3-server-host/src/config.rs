//! Launch configuration: where the server entry lives, which port it binds, the child
//! environment and the bootstrap envelope. Ports `apps/desktop/src/backend/DesktopBackendConfiguration.ts`
//! (`resolvePrimaryStartConfig`) and the path rules of `apps/desktop/src/app/DesktopEnvironment.ts`.

use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

/// `DEFAULT_DESKTOP_BACKEND_PORT` (`apps/desktop/src/app/DesktopApp.ts:51`).
pub const DEFAULT_PORT: u16 = 3773;
/// `DESKTOP_BACKEND_PORT_PROBE_HOSTS` (`apps/desktop/src/app/DesktopApp.ts:53`).
const PORT_PROBE_HOSTS: [std::net::IpAddr; 3] = [
    std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
    std::net::IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    std::net::IpAddr::V6(Ipv6Addr::UNSPECIFIED),
];
/// `DEFAULT_BACKEND_READINESS_TIMEOUT` (`DesktopBackendManager.ts:47`): large databases migrate slowly.
pub const DEFAULT_READINESS_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// Local-only exposure binds loopback (`DesktopServerExposure.ts`, `DESKTOP_LOOPBACK_HOST`).
pub const LOOPBACK_HOST: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// Electron's primary backend reads its control channel on fd 5 (`DesktopBackendConfiguration.ts:556`).
pub const CONTROL_FD: i32 = 5;
/// `--bootstrap-fd 3` (`DesktopBackendConfiguration.ts:570-575`).
pub const BOOTSTRAP_FD: i32 = 3;
/// `DESKTOP_HOST_SCOPE_ENV` / `HOST_SCOPE_FILE_NAME` (`DesktopBackendConfiguration.ts:256-258`).
const HOST_SCOPE_ENV: &str = "T3CODE_DESKTOP_HOST_SCOPE";
const HOST_SCOPE_FILE_NAME: &str = "desktop-host-scope";
/// `DESKTOP_BACKEND_ENV_NAMES` (`DesktopBackendConfiguration.ts:80-90`), cleared so a desktop
/// launched from a configured shell cannot redirect its own backend.
const CLEARED_ENV_NAMES: [&str; 9] = [
    "T3CODE_PORT",
    "T3CODE_MODE",
    "T3CODE_NO_BROWSER",
    "T3CODE_HOST",
    "T3CODE_DESKTOP_WS_URL",
    "T3CODE_DESKTOP_LAN_HOST",
    "T3CODE_DESKTOP_HTTPS_ENDPOINTS",
    "T3CODE_TAILSCALE_SERVE",
    "T3CODE_TAILSCALE_SERVE_PORT",
];

/// Where the server code comes from.
#[derive(Clone, Debug)]
pub enum ServerLayout {
    /// A repository checkout. Electron dev resolves `rootDir/apps/server/dist/bin.mjs` with the
    /// repo root as cwd (`DesktopEnvironment.ts:165-166,211,213`).
    Development { repo_root: PathBuf },
    /// An installed app whose server tree sits at `server_root` (Electron: `app.asar`, or
    /// `resources/server.asar` on Windows; `DesktopEnvironment.ts:166-170,211`). Packaged
    /// backends run from the user's home directory (`DesktopEnvironment.ts:213`).
    Packaged { server_root: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerEntry {
    pub entry: PathBuf,
    pub cwd: PathBuf,
}

/// Resolves the entry script and working directory for `layout`.
///
/// Development prefers the built `apps/server/dist/bin.mjs` like Electron, then falls back to
/// `apps/server/src/bin.ts`, which Node runs directly with type stripping (as
/// `apps/desktop-gpui/docs/wire-protocol-probe.md` does), so a fresh checkout needs no build.
pub fn resolve_server_entry(layout: &ServerLayout, home_dir: &Path) -> ServerEntry {
    match layout {
        ServerLayout::Development { repo_root } => {
            let built = repo_root.join("apps/server/dist/bin.mjs");
            let entry = if built.is_file() {
                built
            } else {
                repo_root.join("apps/server/src/bin.ts")
            };
            ServerEntry {
                entry,
                cwd: repo_root.clone(),
            }
        }
        ServerLayout::Packaged { server_root } => ServerEntry {
            entry: server_root.join("apps/server/dist/bin.mjs"),
            cwd: home_dir.to_path_buf(),
        },
    }
}

/// How the host decides that the listener it is about to send credentials to is its own child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadinessMode {
    /// Electron's local primary: the child writes `serverReady` on its private control fd after
    /// HTTP starts (`DesktopBackendManager.ts:550-562,640-665`). The host additionally checks the
    /// HTTP readiness proof once, so the URL it sends credentials to provably reaches this child.
    ControlChannel,
    /// Electron's WSL backends, which have no extra fds: poll the readiness-proof endpoint with a
    /// fresh challenge until the body matches this launch's secret
    /// (`DesktopBackendConfiguration.ts:818-831`, `DesktopBackendManager.ts:387-423`).
    HttpProof,
}

#[derive(Clone, Debug)]
pub struct ServerHostConfig {
    /// Node executable. Electron runs its own binary as Node (`ELECTRON_RUN_AS_NODE`,
    /// `DesktopBackendConfiguration.ts:568,580`); the native client has no such runtime, so the
    /// caller names one (a bundled Node in a packaged app, `node` on `PATH` in development).
    pub node: PathBuf,
    pub layout: ServerLayout,
    /// The T3 home handed to the server with `--base-dir` and `bootstrap.t3Home`.
    pub base_dir: PathBuf,
    /// Fixed port, or `None` to scan from 3773 like Electron (`DesktopApp.ts:93-125`).
    pub port: Option<u16>,
    pub readiness: ReadinessMode,
    pub readiness_timeout: Duration,
    /// Applied after the Electron env patch: `Some` sets, `None` removes.
    pub env: Vec<(OsString, Option<OsString>)>,
    /// Starts the child from an empty environment instead of inheriting this process's, so only
    /// the env patch reaches it. Off by default (Electron's `extendEnv: true`); test harnesses
    /// turn it on to keep a developer's shell exports away from a fixture server.
    pub clear_env: bool,
    /// Appends the child's stdout and stderr here (Electron's per-instance backend output log).
    pub output_log: Option<PathBuf>,
    /// `client_label` on the bootstrap exchange (`DesktopLocalEnvironmentAuth.ts:101-104`).
    pub client_label: String,
}

impl ServerHostConfig {
    pub fn new(layout: ServerLayout, base_dir: impl Into<PathBuf>) -> Self {
        Self {
            node: PathBuf::from("node"),
            layout,
            base_dir: base_dir.into(),
            port: None,
            readiness: ReadinessMode::ControlChannel,
            readiness_timeout: DEFAULT_READINESS_TIMEOUT,
            env: Vec::new(),
            clear_env: false,
            output_log: None,
            client_label: "T3 Code Desktop".to_owned(),
        }
    }
}

/// First port from 3773 that binds on 127.0.0.1, 0.0.0.0 and :: (`DesktopApp.ts:93-125`).
pub fn select_port(start: u16) -> io::Result<u16> {
    (start..=u16::MAX)
        .find(|&port| {
            PORT_PROBE_HOSTS
                .iter()
                .all(|&host| TcpListener::bind(SocketAddr::new(host, port)).is_ok())
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("no free port in {start}..=65535"),
            )
        })
}

/// The server's state directory for an explicit base dir (`apps/server/src/config.ts:155`).
pub fn state_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("userdata")
}

/// `readOrCreateHostScope` (`DesktopBackendConfiguration.ts:265-282`): 32 hex chars persisted
/// beside the server state. Not a credential. A write failure still returns the fresh scope.
pub fn read_or_create_host_scope(state_dir: &Path) -> String {
    let path = state_dir.join(HOST_SCOPE_FILE_NAME);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim();
        if existing.len() == 32
            && existing
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return existing.to_owned();
        }
    }
    let scope = crate::crypto::random_hex(16);
    let _ = std::fs::create_dir_all(state_dir).and_then(|()| std::fs::write(&path, &scope));
    scope
}

pub(crate) struct LaunchSecrets<'a> {
    pub bootstrap_token: &'a str,
    pub bootstrap_secret: &'a str,
    pub readiness_secret: &'a str,
}

/// The one-line `DesktopBackendBootstrap` envelope (`packages/contracts/src/desktopBootstrap.ts:10-36`).
///
/// Omits `shellEnvironmentPrepared`, so the server hydrates PATH from the login shell itself
/// (`apps/server/src/os-jank.ts:150-194`), and every fd the native client does not serve.
pub(crate) fn bootstrap_envelope(
    config: &ServerHostConfig,
    port: u16,
    secrets: &LaunchSecrets<'_>,
) -> String {
    let mut envelope = Map::new();
    envelope.insert("mode".into(), json!("desktop"));
    envelope.insert("noBrowser".into(), json!(true));
    envelope.insert("port".into(), json!(port));
    envelope.insert("t3Home".into(), json!(config.base_dir.to_string_lossy()));
    envelope.insert("host".into(), json!(LOOPBACK_HOST.to_string()));
    envelope.insert(
        "desktopBootstrapToken".into(),
        json!(secrets.bootstrap_token),
    );
    envelope.insert(
        "desktopBootstrapSecret".into(),
        json!(secrets.bootstrap_secret),
    );
    envelope.insert(
        "desktopReadinessSecret".into(),
        json!(secrets.readiness_secret),
    );
    envelope.insert("tailscaleServeEnabled".into(), json!(false));
    // PortSchema rejects 0 even when Serve is disabled (DesktopBackendConfiguration.ts:632-634).
    envelope.insert("tailscaleServePort".into(), json!(443));
    if config.readiness == ReadinessMode::ControlChannel {
        envelope.insert("desktopTelemetryControlFd".into(), json!(CONTROL_FD));
    }
    let mut line = Value::Object(envelope).to_string();
    line.push('\n');
    line
}

pub(crate) fn server_args(entry: &ServerEntry, base_dir: &Path) -> Vec<OsString> {
    vec![
        entry.entry.clone().into_os_string(),
        "--bootstrap-fd".into(),
        BOOTSTRAP_FD.to_string().into(),
        // An inherited T3CODE_HOME outranks bootstrap.t3Home (apps/server/src/cli/config.ts:332-339).
        "--base-dir".into(),
        base_dir.as_os_str().to_owned(),
    ]
}

/// The Electron env patch (`DesktopBackendConfiguration.ts:578-585`) over the inherited
/// environment (`extendEnv: true`), followed by the caller's overrides.
pub(crate) fn child_env_patch(
    config: &ServerHostConfig,
    host_scope: &str,
) -> Vec<(OsString, Option<OsString>)> {
    let mut patch: Vec<(OsString, Option<OsString>)> = CLEARED_ENV_NAMES
        .iter()
        .map(|name| (OsString::from(name), None))
        .collect();
    patch.push((HOST_SCOPE_ENV.into(), Some(host_scope.into())));
    patch.extend(config.env.iter().cloned());
    patch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn development_prefers_built_entry_then_source() {
        let root =
            std::env::temp_dir().join(format!("t3-host-layout-{}", crate::crypto::random_hex(4)));
        let layout = ServerLayout::Development {
            repo_root: root.clone(),
        };
        let home = Path::new("/home/someone");
        assert_eq!(
            resolve_server_entry(&layout, home).entry,
            root.join("apps/server/src/bin.ts")
        );
        std::fs::create_dir_all(root.join("apps/server/dist")).unwrap();
        std::fs::write(root.join("apps/server/dist/bin.mjs"), "").unwrap();
        let entry = resolve_server_entry(&layout, home);
        assert_eq!(
            entry,
            ServerEntry {
                entry: root.join("apps/server/dist/bin.mjs"),
                cwd: root.clone()
            }
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn packaged_runs_built_entry_from_home() {
        let layout = ServerLayout::Packaged {
            server_root: PathBuf::from("/Applications/T3.app/Contents/Resources/app"),
        };
        let entry = resolve_server_entry(&layout, Path::new("/Users/someone"));
        assert_eq!(
            entry.entry,
            PathBuf::from("/Applications/T3.app/Contents/Resources/app/apps/server/dist/bin.mjs")
        );
        assert_eq!(entry.cwd, PathBuf::from("/Users/someone"));
    }

    #[test]
    fn envelope_carries_launch_secrets_and_control_fd_only_in_control_mode() {
        let mut config = ServerHostConfig::new(
            ServerLayout::Development {
                repo_root: "/r".into(),
            },
            "/tmp/home",
        );
        let secrets = LaunchSecrets {
            bootstrap_token: "tok",
            bootstrap_secret: "sec",
            readiness_secret: "rdy",
        };
        let line = bootstrap_envelope(&config, 4000, &secrets);
        assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["mode"], "desktop");
        assert_eq!(value["port"], 4000);
        assert_eq!(value["t3Home"], "/tmp/home");
        assert_eq!(value["host"], "127.0.0.1");
        assert_eq!(value["desktopBootstrapToken"], "tok");
        assert_eq!(value["desktopBootstrapSecret"], "sec");
        assert_eq!(value["desktopReadinessSecret"], "rdy");
        assert_eq!(value["desktopTelemetryControlFd"], CONTROL_FD);
        assert!(value.get("shellEnvironmentPrepared").is_none());
        assert!(value.get("desktopTelemetryFd").is_none());
        config.readiness = ReadinessMode::HttpProof;
        let value: Value =
            serde_json::from_str(&bootstrap_envelope(&config, 4000, &secrets)).unwrap();
        assert!(value.get("desktopTelemetryControlFd").is_none());
    }

    #[test]
    fn env_patch_clears_desktop_overrides_before_caller_overrides() {
        let mut config = ServerHostConfig::new(
            ServerLayout::Development {
                repo_root: "/r".into(),
            },
            "/h",
        );
        config.env.push(("T3CODE_PORT".into(), Some("1".into())));
        let patch = child_env_patch(&config, "abc");
        assert_eq!(patch.iter().position(|(k, _)| k == "T3CODE_PORT"), Some(0));
        assert_eq!(
            patch.last(),
            Some(&("T3CODE_PORT".into(), Some("1".into())))
        );
        assert!(patch.contains(&(HOST_SCOPE_ENV.into(), Some("abc".into()))));
    }

    #[test]
    fn host_scope_persists() {
        let dir =
            std::env::temp_dir().join(format!("t3-host-scope-{}", crate::crypto::random_hex(4)));
        let first = read_or_create_host_scope(&dir);
        assert_eq!(first.len(), 32);
        assert_eq!(read_or_create_host_scope(&dir), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn port_scan_skips_a_bound_port() {
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        assert_ne!(select_port(port).unwrap(), port);
    }
}
