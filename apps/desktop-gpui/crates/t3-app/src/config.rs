//! Launch configuration: flags and environment, resolved once at startup.
//!
//! The bench driver contract (`bench/README.md`, `bench/drivers/gpui.mjs`) sets `HOME`,
//! `T3CODE_HOME`, `T3CODE_PORT` and `T3_GPUI_WINDOW_SIZE`; flags override the environment.
//! A run that automation starts must name its home explicitly, so a test can never fall back to
//! the developer's real data.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_WINDOW: (f32, f32) = (1100.0, 780.0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// Leave selection to the user.
    None,
    /// Open the thread with the most recent activity, as soon as the shell lists one.
    First,
    Thread(String),
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    /// T3 home handed to the server (`--base-dir`).
    pub base_dir: PathBuf,
    pub window: (f32, f32),
    pub port: Option<u16>,
    /// Checkout whose `apps/server` the development layout runs.
    pub repo_root: PathBuf,
    pub node: PathBuf,
    pub open: OpenTarget,
    /// Quit this long after the opened thread first renders (smoke tests).
    pub quit_after_open: Option<Duration>,
    /// Written (and `T3_GPUI_READY` printed to stdout) once the thread list is rendered.
    pub ready_file: Option<PathBuf>,
    /// After the thread opens, scroll it towards older messages for this long and print the
    /// per-frame work statistics. Measurement only; never on in normal use.
    pub bench_scroll: Option<Duration>,
    /// Debug control socket path (`T3_GPUI_CONTROL_SOCKET`); only builds with the
    /// `control-socket` feature accept it.
    pub control_socket: Option<PathBuf>,
}

impl AppConfig {
    pub fn from_process() -> Result<Self, String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        Self::parse(&args, &|name| std::env::var(name).ok())
    }

    pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let host = Host {
            account_home: account_home(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
        };
        Self::parse_on(args, env, &host)
    }

    fn parse_on(
        args: &[String],
        env: &dyn Fn(&str) -> Option<String>,
        host: &Host,
    ) -> Result<Self, String> {
        // An empty variable is treated as unset.
        let env = |name: &str| env(name).filter(|value| !value.is_empty());
        let mut flags = Flags::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = |name: &str| {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match arg.as_str() {
                "--base-dir" => flags.base_dir = Some(value("--base-dir")?),
                "--window-size" => flags.window = Some(value("--window-size")?),
                "--port" => flags.port = Some(value("--port")?),
                "--repo-root" => flags.repo_root = Some(value("--repo-root")?),
                "--node" => flags.node = Some(value("--node")?),
                "--open-thread" => flags.open = Some(value("--open-thread")?),
                "--quit-after-open-ms" => {
                    flags.quit_after_open = Some(value("--quit-after-open-ms")?)
                }
                "--ready-file" => flags.ready_file = Some(value("--ready-file")?),
                "--bench-scroll-ms" => flags.bench_scroll = Some(value("--bench-scroll-ms")?),
                other => return Err(format!("unknown argument `{other}`")),
            }
        }
        let pick = |flag: &Option<String>, var: &str| flag.clone().or_else(|| env(var));

        let home = env("HOME").map(PathBuf::from);
        let explicit_home = pick(&flags.base_dir, "T3CODE_HOME").map(PathBuf::from);
        let open = match pick(&flags.open, "T3_GPUI_OPEN_THREAD").as_deref() {
            None | Some("") => OpenTarget::None,
            Some("first") => OpenTarget::First,
            Some(id) => OpenTarget::Thread(id.to_owned()),
        };
        let quit_after_open = parse_ms(pick(&flags.quit_after_open, "T3_GPUI_QUIT_AFTER_OPEN_MS"))?;
        let bench_scroll = parse_ms(pick(&flags.bench_scroll, "T3_GPUI_BENCH_SCROLL_MS"))?;
        if bench_scroll.is_some() && !cfg!(feature = "bench-probe") {
            return Err(
                "--bench-scroll-ms / T3_GPUI_BENCH_SCROLL_MS needs a build with the `bench-probe` \
                 feature (cargo build -p t3-app --features bench-probe)"
                    .into(),
            );
        }
        let ready_file = pick(&flags.ready_file, "T3_GPUI_READY_FILE").map(PathBuf::from);
        let control_socket = env("T3_GPUI_CONTROL_SOCKET").map(PathBuf::from);
        if control_socket.is_some() && !cfg!(feature = "control-socket") {
            return Err(
                "T3_GPUI_CONTROL_SOCKET needs a build with the `control-socket` feature \
                 (cargo build -p t3-app --features control-socket)"
                    .into(),
            );
        }
        let automated = open != OpenTarget::None
            || quit_after_open.is_some()
            || bench_scroll.is_some()
            || ready_file.is_some()
            || env("T3_APP_IT").is_some()
            || env("T3_GPUI_CONTROL_SOCKET").is_some();

        let base_dir = match explicit_home {
            Some(dir) => dir,
            None if automated => {
                return Err(
                    "automated runs must name an isolated home: pass --base-dir or set T3CODE_HOME"
                        .into(),
                );
            }
            None => default_home(home.as_deref())?,
        };
        if (cfg!(debug_assertions) || automated)
            && env("T3_GPUI_ALLOW_LIVE_HOME").as_deref() != Some("1")
        {
            let live = live_homes(host, home.as_deref(), env("T3CODE_HOME").as_deref());
            if live.is_empty() {
                return Err(
                    "cannot determine the account home needed to keep this run out of the live \
                     T3 home (set HOME, or T3_GPUI_ALLOW_LIVE_HOME=1 to override)"
                        .into(),
                );
            }
            if let Some(root) = inside_live_home(&base_dir, &live, &host.cwd) {
                return Err(format!(
                    "{} is inside the live T3 home {}; development builds and automated runs do \
                     not run against it (set T3_GPUI_ALLOW_LIVE_HOME=1 to override)",
                    base_dir.display(),
                    root.display()
                ));
            }
        }

        let window = match pick(&flags.window, "T3_GPUI_WINDOW_SIZE") {
            Some(text) => parse_window(&text)?,
            None => DEFAULT_WINDOW,
        };
        let port = match pick(&flags.port, "T3CODE_PORT") {
            Some(text) => Some(
                text.parse::<u16>()
                    .map_err(|_| format!("invalid port `{text}`"))?,
            ),
            None => None,
        };
        let repo_root = pick(&flags.repo_root, "T3_GPUI_REPO_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(compiled_repo_root);
        let node = pick(&flags.node, "T3_GPUI_NODE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("node"));
        Ok(AppConfig {
            base_dir,
            window,
            port,
            repo_root,
            node,
            open,
            quit_after_open,
            ready_file,
            bench_scroll,
            control_socket,
        })
    }
}

#[derive(Default)]
struct Flags {
    base_dir: Option<String>,
    window: Option<String>,
    port: Option<String>,
    repo_root: Option<String>,
    node: Option<String>,
    open: Option<String>,
    quit_after_open: Option<String>,
    ready_file: Option<String>,
    bench_scroll: Option<String>,
}

fn parse_ms(text: Option<String>) -> Result<Option<Duration>, String> {
    text.map(|t| {
        t.parse::<u64>()
            .map(Duration::from_millis)
            .map_err(|_| format!("invalid milliseconds `{t}`"))
    })
    .transpose()
}

pub fn parse_window(text: &str) -> Result<(f32, f32), String> {
    let bad = || format!("invalid window size `{text}` (expected WIDTHxHEIGHT)");
    let (w, h) = text.split_once(['x', 'X']).ok_or_else(bad)?;
    let (w, h) = (
        w.trim().parse::<f32>().map_err(|_| bad())?,
        h.trim().parse::<f32>().map_err(|_| bad())?,
    );
    if w < 200.0 || h < 200.0 || w > 10_000.0 || h > 10_000.0 {
        return Err(bad());
    }
    Ok((w, h))
}

/// Debug builds keep their own home so they never touch the installed app's data; release
/// builds follow Electron (`~/.t3`, state in `~/.t3/userdata`).
fn default_home(home: Option<&Path>) -> Result<PathBuf, String> {
    let home = home.ok_or("HOME is not set; pass --base-dir")?;
    Ok(if cfg!(debug_assertions) {
        home.join(".t3-gpui-dev")
    } else {
        home.join(".t3")
    })
}

/// What the live-home guard needs from the machine; injected so tests never read the real one.
struct Host {
    /// From the password database, so an overridden `HOME` cannot hide the real install.
    account_home: Option<PathBuf>,
    cwd: PathBuf,
}

/// Every place the developer's live T3 install can be (mirrors `t3-l3`'s `live_installs`):
/// `.t3` under the account home and under `$HOME`, plus a custom `$T3CODE_HOME` when it resolves
/// under the account home. Only the account home counts there: harnesses override `$HOME` with
/// a temp root that may itself hold the isolated `T3CODE_HOME` they pass on purpose. Empty when
/// no home is known.
fn live_homes(host: &Host, env_home: Option<&Path>, t3code_home: Option<&str>) -> Vec<PathBuf> {
    let account = host
        .account_home
        .as_deref()
        .map(|home| resolve(home, &host.cwd));
    let homes: Vec<PathBuf> = [host.account_home.as_deref(), env_home]
        .into_iter()
        .flatten()
        .filter(|home| !home.as_os_str().is_empty())
        .map(|home| resolve(home, &host.cwd))
        .fold(Vec::new(), |mut homes, home| {
            if !homes.contains(&home) {
                homes.push(home);
            }
            homes
        });
    let mut live: Vec<PathBuf> = homes.iter().map(|home| home.join(".t3")).collect();
    if let Some(custom) = t3code_home
        .map(str::trim)
        .filter(|custom| !custom.is_empty())
    {
        let custom = resolve(Path::new(custom), &host.cwd);
        if account.is_some_and(|home| custom.starts_with(home)) && !live.contains(&custom) {
            live.push(custom);
        }
    }
    live
}

/// The live root `base_dir` equals or lies inside (directly, or through its `userdata`, which
/// may itself be a symlink elsewhere).
fn inside_live_home(base_dir: &Path, live: &[PathBuf], cwd: &Path) -> Option<PathBuf> {
    let base = resolve(base_dir, cwd);
    live.iter()
        .find(|root| {
            [resolve(root, cwd), resolve(&root.join("userdata"), cwd)]
                .iter()
                .any(|forbidden| base.starts_with(forbidden))
        })
        .cloned()
}

/// Absolute, `..`-free and symlink-resolved as far as the path exists: the nearest existing
/// ancestor is canonicalized and the missing tail is appended lexically. Relative paths resolve
/// against `cwd`.
fn resolve(path: &Path, cwd: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut normalized = PathBuf::from("/");
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                // `..` after a symlink means the link's parent, so resolve what precedes it.
                normalized = canonicalize_existing(&normalized);
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    canonicalize_existing(&normalized)
}

fn canonicalize_existing(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            return tail.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (
            existing.file_name().map(ToOwned::to_owned),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn account_home() -> Option<PathBuf> {
    // SAFETY: `passwd` is plain old data; getpwuid_r fills it below.
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: getpwuid_r writes into `pwd` and `buf`, both live for this call; `result` is
    // null on failure and otherwise points at `pwd`.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    // SAFETY: on success pw_dir is a NUL-terminated string inside `buf`.
    let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) };
    let dir = PathBuf::from(OsString::from_vec(dir.to_bytes().to_vec()));
    dir.is_absolute().then_some(dir)
}

/// This checkout, fixed at build time (`apps/desktop-gpui/crates/t3-app` → repo root). Packaged
/// builds replace it with a bundled server (Phase 4).
fn compiled_repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_host() -> Host {
        Host {
            account_home: Some(PathBuf::from("/account")),
            cwd: PathBuf::from("/work"),
        }
    }

    fn parse_with(args: &[&str], env: &[(&str, &str)], host: &Host) -> Result<AppConfig, String> {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        AppConfig::parse_on(
            &args,
            &|name| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()),
            host,
        )
    }

    fn parse(args: &[&str], env: &[(&str, &str)]) -> Result<AppConfig, String> {
        parse_with(args, env, &fake_host())
    }

    /// A fresh directory standing in for a home; never the real one.
    struct TempHome(PathBuf);

    impl TempHome {
        fn new(tag: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "t3-app-config-{tag}.{}.{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(dir.join(".t3/userdata")).unwrap();
            TempHome(dir)
        }

        fn path(&self, rest: &str) -> String {
            self.0.join(rest).to_string_lossy().into_owned()
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn refused(result: Result<AppConfig, String>) -> bool {
        matches!(result, Err(error) if error.contains("live T3 home"))
    }

    #[test]
    fn bench_environment_is_honoured() {
        let config = parse(
            &[],
            &[
                ("HOME", "/run/home"),
                ("T3CODE_HOME", "/run/t3"),
                ("T3CODE_PORT", "4123"),
                ("T3_GPUI_WINDOW_SIZE", "1100x780"),
            ],
        )
        .unwrap();
        assert_eq!(config.base_dir, PathBuf::from("/run/t3"));
        assert_eq!(config.port, Some(4123));
        assert_eq!(config.window, (1100.0, 780.0));
    }

    #[test]
    fn flags_beat_environment() {
        let config = parse(
            &["--base-dir", "/flag", "--window-size", "900x700"],
            &[("T3CODE_HOME", "/env"), ("T3_GPUI_WINDOW_SIZE", "1100x780")],
        )
        .unwrap();
        assert_eq!(config.base_dir, PathBuf::from("/flag"));
        assert_eq!(config.window, (900.0, 700.0));
    }

    #[test]
    fn automation_without_a_home_is_refused() {
        let error = parse(&["--open-thread", "first"], &[("HOME", "/h")]).unwrap_err();
        assert!(error.contains("isolated home"), "{error}");
        let error = parse(&[], &[("HOME", "/h"), ("T3_APP_IT", "1")]).unwrap_err();
        assert!(error.contains("isolated home"), "{error}");
    }

    #[test]
    fn empty_variables_are_unset() {
        let error = parse(
            &["--open-thread", "first"],
            &[("HOME", "/h"), ("T3CODE_HOME", "")],
        )
        .unwrap_err();
        assert!(error.contains("isolated home"), "{error}");
        let config = parse(&[], &[("HOME", "/h"), ("T3_GPUI_READY_FILE", "")]).unwrap();
        assert_eq!(
            config.ready_file, None,
            "an empty ready file is not automation"
        );
    }

    #[test]
    fn default_home_is_never_the_live_userdata_in_development() {
        let config = parse(&[], &[("HOME", "/h")]).unwrap();
        if cfg!(debug_assertions) {
            assert_eq!(config.base_dir, PathBuf::from("/h/.t3-gpui-dev"));
        } else {
            assert_eq!(config.base_dir, PathBuf::from("/h/.t3"));
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn development_refuses_the_live_home() {
        for live in ["/h/.t3", "/h/.t3/userdata", "/h/.t3/other", "/account/.t3"] {
            assert!(
                refused(parse(&["--base-dir", live], &[("HOME", "/h")])),
                "{live}"
            );
        }
        assert!(parse(&["--base-dir", "/h/t3-other"], &[("HOME", "/h")]).is_ok());
    }

    #[test]
    fn ready_file_is_automation_and_needs_an_isolated_home() {
        let error = parse(&["--ready-file", "/tmp/ready"], &[("HOME", "/h")]).unwrap_err();
        assert!(error.contains("isolated home"), "{error}");
        let error =
            parse(&[], &[("HOME", "/h"), ("T3_GPUI_READY_FILE", "/tmp/ready")]).unwrap_err();
        assert!(error.contains("isolated home"), "{error}");
    }

    #[test]
    fn automated_runs_refuse_the_live_home() {
        assert!(refused(parse(
            &["--base-dir", "/h/.t3", "--ready-file", "/tmp/ready"],
            &[("HOME", "/h")],
        )));
        let config = parse(
            &["--base-dir", "/h/.t3", "--ready-file", "/tmp/ready"],
            &[("HOME", "/h"), ("T3_GPUI_ALLOW_LIVE_HOME", "1")],
        )
        .unwrap();
        assert_eq!(config.base_dir, PathBuf::from("/h/.t3"));
    }

    #[test]
    fn a_symlink_into_the_live_home_is_refused() {
        let home = TempHome::new("symlink");
        let elsewhere = TempHome::new("symlink-target");
        let link = elsewhere.0.join("link");
        std::os::unix::fs::symlink(home.0.join(".t3"), &link).unwrap();
        let base = link.join("userdata").to_string_lossy().into_owned();
        assert!(refused(parse(
            &["--base-dir", &base, "--ready-file", "/tmp/ready"],
            &[("HOME", &home.path(""))],
        )));
    }

    #[test]
    fn a_symlinked_userdata_target_is_refused() {
        let home = TempHome::new("userdata-link");
        let target = TempHome::new("userdata-target");
        std::fs::remove_dir(home.0.join(".t3/userdata")).unwrap();
        std::os::unix::fs::symlink(&target.0, home.0.join(".t3/userdata")).unwrap();
        assert!(refused(parse(
            &[
                "--base-dir",
                &target.path("nested"),
                "--ready-file",
                "/tmp/ready"
            ],
            &[("HOME", &home.path(""))],
        )));
    }

    #[test]
    fn parent_segments_are_resolved_before_the_check() {
        let home = TempHome::new("dotdot");
        let base = home.path("not-yet/../.t3/userdata");
        assert!(refused(parse(
            &["--base-dir", &base, "--ready-file", "/tmp/ready"],
            &[("HOME", &home.path(""))],
        )));
    }

    #[test]
    fn a_relative_base_dir_resolves_against_the_cwd() {
        let home = TempHome::new("relative");
        let host = Host {
            account_home: None,
            cwd: home.0.clone(),
        };
        assert!(refused(parse_with(
            &["--base-dir", ".t3", "--ready-file", "/tmp/ready"],
            &[("HOME", &home.path(""))],
            &host,
        )));
        assert!(
            parse_with(
                &["--base-dir", "scratch", "--ready-file", "/tmp/ready"],
                &[("HOME", &home.path(""))],
                &host,
            )
            .is_ok()
        );
    }

    #[test]
    fn the_account_home_is_live_even_when_home_is_overridden() {
        let account = TempHome::new("account");
        let bench_home = TempHome::new("bench-home");
        let host = Host {
            account_home: Some(account.0.clone()),
            cwd: PathBuf::from("/"),
        };
        assert!(refused(parse_with(
            &["--ready-file", "/tmp/ready"],
            &[
                ("HOME", &bench_home.path("")),
                ("T3CODE_HOME", &account.path(".t3")),
            ],
            &host,
        )));
        // A custom T3CODE_HOME under the account home is a live install too.
        assert!(refused(parse_with(
            &[
                "--base-dir",
                &account.path("custom-t3/x"),
                "--ready-file",
                "/tmp/ready"
            ],
            &[
                ("HOME", &bench_home.path("")),
                ("T3CODE_HOME", &account.path("custom-t3")),
            ],
            &host,
        )));
        // A harness's isolated home is not, even nested under the `HOME` it overrides.
        assert!(
            parse_with(
                &["--ready-file", "/tmp/ready"],
                &[
                    ("HOME", &bench_home.path("")),
                    ("T3CODE_HOME", &bench_home.path("t3")),
                ],
                &host,
            )
            .is_ok()
        );
    }

    #[test]
    fn without_home_the_account_home_still_guards_and_unknown_fails_closed() {
        let account = TempHome::new("account-only");
        let host = Host {
            account_home: Some(account.0.clone()),
            cwd: PathBuf::from("/"),
        };
        assert!(refused(parse_with(
            &[
                "--base-dir",
                &account.path(".t3"),
                "--ready-file",
                "/tmp/ready"
            ],
            &[],
            &host,
        )));
        let nobody = Host {
            account_home: None,
            cwd: PathBuf::from("/"),
        };
        let error = parse_with(
            &["--base-dir", "/isolated", "--ready-file", "/tmp/ready"],
            &[],
            &nobody,
        )
        .unwrap_err();
        assert!(
            error.contains("cannot determine the account home"),
            "{error}"
        );
    }

    #[test]
    fn bench_scroll_needs_the_probe_feature() {
        let result = parse(&["--bench-scroll-ms", "100"], &[("T3CODE_HOME", "/t")]);
        if cfg!(feature = "bench-probe") {
            assert!(result.is_ok());
        } else {
            let error = result.unwrap_err();
            assert!(error.contains("bench-probe"), "{error}");
        }
    }

    #[test]
    fn control_socket_needs_its_feature_and_an_isolated_home() {
        let env = [("T3_GPUI_CONTROL_SOCKET", "/run/ctl.sock")];
        let result = parse(&[], &env);
        if cfg!(feature = "control-socket") {
            let error = result.unwrap_err();
            assert!(error.contains("must name an isolated home"), "{error}");
            let config =
                parse(&[], &[env[0], ("T3CODE_HOME", "/t")]).expect("socket with a named home");
            assert_eq!(config.control_socket, Some(PathBuf::from("/run/ctl.sock")));
        } else {
            let error = parse(&[], &[env[0], ("T3CODE_HOME", "/t")]).unwrap_err();
            assert!(error.contains("control-socket"), "{error}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--window-size", "wide"], &[("T3CODE_HOME", "/t")]).is_err());
        assert!(parse(&["--port", "x"], &[("T3CODE_HOME", "/t")]).is_err());
        assert!(parse(&["--nope"], &[("T3CODE_HOME", "/t")]).is_err());
    }
}
