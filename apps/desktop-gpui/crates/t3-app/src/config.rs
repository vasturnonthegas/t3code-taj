//! Launch configuration: flags and environment, resolved once at startup.
//!
//! The bench driver contract (`bench/README.md`, `bench/drivers/gpui.mjs`) sets `HOME`,
//! `T3CODE_HOME`, `T3CODE_PORT` and `T3_GPUI_WINDOW_SIZE`; flags override the environment.
//! A run that automation starts must name its home explicitly, so a test can never fall back to
//! the developer's real data.

use std::path::{Path, PathBuf};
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
}

impl AppConfig {
    pub fn from_process() -> Result<Self, String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        Self::parse(&args, &|name| std::env::var(name).ok())
    }

    pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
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
        let ready_file = pick(&flags.ready_file, "T3_GPUI_READY_FILE").map(PathBuf::from);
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
        if let Some(home) = &home
            && is_live_home(&base_dir, home)
            && (cfg!(debug_assertions) || automated)
            && env("T3_GPUI_ALLOW_LIVE_HOME").as_deref() != Some("1")
        {
            return Err(format!(
                "{} is the live T3 home; development builds and automated runs do not run against it \
                 (set T3_GPUI_ALLOW_LIVE_HOME=1 to override)",
                base_dir.display()
            ));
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

fn is_live_home(base_dir: &Path, home: &Path) -> bool {
    let live = home.join(".t3");
    base_dir == live || base_dir.starts_with(live.join("userdata"))
}

/// This checkout, fixed at build time (`apps/desktop-gpui/crates/t3-app` → repo root). Packaged
/// builds replace it with a bundled server (Phase 4).
fn compiled_repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str], env: &[(&str, &str)]) -> Result<AppConfig, String> {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        AppConfig::parse(&args, &|name| {
            env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
        })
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
        for live in ["/h/.t3", "/h/.t3/userdata"] {
            let error = parse(&["--base-dir", live], &[("HOME", "/h")]).unwrap_err();
            assert!(error.contains("live T3 home"), "{error}");
        }
        assert!(parse(&["--base-dir", "/h/.t3/other"], &[("HOME", "/h")]).is_ok());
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
        let error = parse(
            &["--base-dir", "/h/.t3", "--ready-file", "/tmp/ready"],
            &[("HOME", "/h")],
        )
        .unwrap_err();
        assert!(error.contains("live T3 home"), "{error}");
        let config = parse(
            &["--base-dir", "/h/.t3", "--ready-file", "/tmp/ready"],
            &[("HOME", "/h"), ("T3_GPUI_ALLOW_LIVE_HOME", "1")],
        )
        .unwrap();
        assert_eq!(config.base_dir, PathBuf::from("/h/.t3"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--window-size", "wide"], &[("T3CODE_HOME", "/t")]).is_err());
        assert!(parse(&["--port", "x"], &[("T3CODE_HOME", "/t")]).is_err());
        assert!(parse(&["--nope"], &[("T3CODE_HOME", "/t")]).is_err());
    }
}
