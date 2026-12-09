//! Where the server runtime lives and which data directory it may use.

use std::env;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::ServerError;

/// How to launch the server; `--bootstrap-fd 0` is appended at spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl ServerCommand {
    /// `TERN_SERVER_CMD`, else the bundled `<exe>/../Resources/t3-runtime/t3`, else
    /// `node apps/server/src/bin.ts` from a source checkout above the executable.
    pub fn locate() -> Result<Self, ServerError> {
        if let Some(raw) = env::var_os("TERN_SERVER_CMD") {
            return Self::parse(&raw.to_string_lossy());
        }
        let exe = env::current_exe()?;
        if let Some(program) = bundled_runtime(&exe) {
            return Ok(Self {
                program,
                args: Vec::new(),
            });
        }
        if let Some(entry) = find_dev_server_entry(&exe) {
            return Ok(Self::node(&entry));
        }
        Err(ServerError::RuntimeNotFound { exe })
    }

    /// Splits on whitespace, so paths with spaces are not supported here.
    pub fn parse(raw: &str) -> Result<Self, ServerError> {
        let mut parts = raw.split_whitespace().map(str::to_owned);
        let program = parts.next().ok_or(ServerError::EmptyCommand)?;
        Ok(Self {
            program: program.into(),
            args: parts.collect(),
        })
    }

    /// `node <entry>`, finding `node` even when launched from Finder with a minimal `PATH`.
    pub fn node(entry: &Path) -> Self {
        Self {
            program: find_node(),
            args: vec![entry.display().to_string()],
        }
    }
}

pub fn bundled_runtime(exe: &Path) -> Option<PathBuf> {
    let candidate = exe.parent()?.parent()?.join("Resources/t3-runtime/t3");
    candidate.is_file().then_some(candidate)
}

/// The server entry of the checkout containing `start`, for `cargo run` from a source tree.
pub fn find_dev_server_entry(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join("apps/server/src/bin.ts"))
        .find(|entry| entry.is_file())
}

fn find_node() -> PathBuf {
    let from_path = env::var_os("PATH")
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join("node"));
    from_path
        .chain(["/opt/homebrew/bin/node", "/usr/local/bin/node"].map(PathBuf::from))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from("node"))
}

/// `TERN_T3_HOME`, else `<data dir>/Tern/t3-home` (`~/Library/Application Support` on macOS).
pub fn default_home() -> Result<PathBuf, ServerError> {
    if let Some(home) = env::var_os("TERN_T3_HOME") {
        return Ok(home.into());
    }
    dirs::data_dir()
        .map(|dir| dir.join("Tern").join("t3-home"))
        .ok_or(ServerError::NoDataDir)
}

/// Refuses `~/.t3` and an inherited `T3CODE_HOME`, and anything under them outside a nested
/// source checkout: that is an installed app's live state, and a second server there would either
/// exit 78 or, worse, migrate it.
pub fn ensure_safe_home(home: &Path) -> Result<(), ServerError> {
    let protected: Vec<PathBuf> = dirs::home_dir()
        .map(|user| user.join(".t3"))
        .into_iter()
        .chain(env::var_os("T3CODE_HOME").map(PathBuf::from))
        .collect();
    check_home(home, &protected)
}

pub(crate) fn check_home(home: &Path, protected: &[PathBuf]) -> Result<(), ServerError> {
    if !home.is_absolute() {
        return Err(ServerError::RelativeHome(home.to_owned()));
    }
    let resolved = resolve(home);
    for root in protected {
        let root_resolved = resolve(root);
        if is_within(&resolved, &root_resolved) && !in_nested_checkout(&resolved, &root_resolved) {
            return Err(ServerError::ProtectedHome {
                home: home.to_owned(),
                protected: root.clone(),
            });
        }
    }
    Ok(())
}

/// Lexically drops `.`/`..`, then canonicalizes the deepest existing ancestor so symlinks into a
/// protected directory are caught even when the leaf does not exist yet.
fn resolve(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    let mut rest = Vec::new();
    let mut existing = normal.as_path();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            return rest
                .iter()
                .rev()
                .fold(canonical, |acc, part| acc.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => return normal,
        }
    }
}

/// A source checkout below the protected root (the app keeps worktrees in `~/.t3/worktrees`) is
/// user code, not app state, so its own scratch dirs such as `<checkout>/.t3/home-dev` are fine.
fn in_nested_checkout(home: &Path, root: &Path) -> bool {
    home.ancestors()
        .take_while(|dir| *dir != root && is_within(dir, root))
        .any(|dir| dir.join(".git").exists())
}

fn is_within(path: &Path, root: &Path) -> bool {
    // APFS and NTFS are case-insensitive by default, so `~/.T3` is `~/.t3`.
    let key = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let part = AsRef::<OsStr>::as_ref(&c).to_string_lossy();
                if cfg!(any(target_os = "macos", windows)) {
                    part.to_lowercase()
                } else {
                    part.into_owned()
                }
            })
            .collect()
    };
    key(path).starts_with(&key(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_dot_t3_and_everything_under_it() {
        let user = tempfile::tempdir().unwrap();
        let dot_t3 = user.path().join(".t3");
        std::fs::create_dir_all(dot_t3.join("userdata")).unwrap();
        let protected = [dot_t3.clone()];

        for home in [
            dot_t3.clone(),
            dot_t3.join("userdata"),
            dot_t3.join("not-yet/created"),
            user.path().join("elsewhere/../.t3/dev"),
            user.path().join("./.t3"),
        ] {
            let err = check_home(&home, &protected).unwrap_err();
            assert!(matches!(err, ServerError::ProtectedHome { .. }), "{home:?}");
            assert!(err.to_string().contains("TERN_T3_HOME"));
        }

        // A plain directory under ~/.t3 is still the app's, so it stays refused.
        std::fs::create_dir_all(dot_t3.join("caches/x")).unwrap();
        assert!(check_home(&dot_t3.join("caches/x/home"), &protected).is_err());

        assert!(check_home(&user.path().join(".t3-tern"), &protected).is_ok());
        assert!(check_home(&user.path().join("Tern/t3-home"), &protected).is_ok());
    }

    #[test]
    fn allows_scratch_home_inside_a_checkout_under_dot_t3() {
        let user = tempfile::tempdir().unwrap();
        let dot_t3 = user.path().join(".t3");
        let checkout = dot_t3.join("worktrees/repo/wt-1");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join(".git"), "gitdir: elsewhere").unwrap();
        let protected = [dot_t3.clone()];
        assert!(check_home(&checkout.join(".t3/home-s1"), &protected).is_ok());
        // ~/.t3 itself and its other children are not rescued by a checkout below them.
        assert!(check_home(&dot_t3, &protected).is_err());
        assert!(check_home(&dot_t3.join("worktrees/repo"), &protected).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_into_dot_t3() {
        let user = tempfile::tempdir().unwrap();
        let dot_t3 = user.path().join(".t3");
        std::fs::create_dir_all(&dot_t3).unwrap();
        let link = user.path().join("innocent");
        std::os::unix::fs::symlink(&dot_t3, &link).unwrap();
        assert!(check_home(&link.join("home"), &[dot_t3]).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_case_variant_of_dot_t3() {
        let user = tempfile::tempdir().unwrap();
        let dot_t3 = user.path().join(".t3");
        assert!(check_home(&user.path().join(".T3/userdata"), &[dot_t3]).is_err());
    }

    #[test]
    fn real_dot_t3_is_refused() {
        let home = dirs::home_dir().unwrap().join(".t3");
        assert!(ensure_safe_home(&home).is_err());
        assert!(ensure_safe_home(&home.join("userdata")).is_err());
    }

    #[test]
    fn relative_home_is_refused() {
        assert!(matches!(
            check_home(Path::new("t3-home"), &[]),
            Err(ServerError::RelativeHome(_))
        ));
    }

    #[test]
    fn parses_override_command() {
        let command = ServerCommand::parse("  node /x/apps/server/src/bin.ts ").unwrap();
        assert_eq!(command.program, PathBuf::from("node"));
        assert_eq!(command.args, vec!["/x/apps/server/src/bin.ts"]);
        assert!(matches!(
            ServerCommand::parse("   "),
            Err(ServerError::EmptyCommand)
        ));
    }

    #[test]
    fn finds_dev_entry_from_build_dir() {
        let entry = find_dev_server_entry(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(entry.ends_with("apps/server/src/bin.ts"));
    }
}
