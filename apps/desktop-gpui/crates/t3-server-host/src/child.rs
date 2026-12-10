//! One server process: spawn with the bootstrap and control fds, observe its exit, and signal
//! its process group the way Effect's Node spawner does for Electron
//! (`.repos/effect/packages/platform/node-shared/src/NodeChildProcessSpawner.ts:126-128,523-633`):
//! the child leads its own group (`detached` defaults to true on POSIX,
//! `internal/nodeChildProcessSpawner.ts:45`), stop sends SIGTERM to the group, waits the grace,
//! then SIGKILLs the group.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{BOOTSTRAP_FD, CONTROL_FD};

/// Below this, parent-side copies could collide with the target fds 3 and 5 inside `pre_exec`.
const HIGH_FD_FLOOR: i32 = 10;
const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    Code(i32),
    Signal(i32),
}

impl ExitStatus {
    pub fn code(self) -> Option<i32> {
        match self {
            Self::Code(code) => Some(code),
            Self::Signal(_) => None,
        }
    }

    /// Electron's run reason strings (`DesktopBackendManager.ts:727-740`).
    pub fn reason(self) -> String {
        match self {
            Self::Code(code) => format!("code={code}"),
            Self::Signal(signal) => format!("killed by {}", signal_name(signal)),
        }
    }
}

fn signal_name(signal: i32) -> String {
    match signal {
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGINT => "SIGINT".into(),
        libc::SIGHUP => "SIGHUP".into(),
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        other => format!("signal {other}"),
    }
}

pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env_patch: Vec<(OsString, Option<OsString>)>,
    pub bootstrap_line: String,
    pub control_channel: bool,
}

pub struct Spawned {
    pub group: ProcessGroup,
    pub control: Option<File>,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// Signals reach the group only while its leader is unreaped, so the pid cannot have been reused.
#[derive(Clone)]
pub struct ProcessGroup {
    pid: i32,
    leader_reaped: Arc<Mutex<bool>>,
}

impl ProcessGroup {
    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// Signals the group if the leader has not been reaped. Returns whether a signal was sent.
    pub fn signal_while_leader_alive(&self, signal: i32) -> bool {
        let reaped = self.leader_reaped.lock().unwrap_or_else(|e| e.into_inner());
        if *reaped {
            return false;
        }
        // SAFETY: plain syscall; the unreaped leader keeps `pid` and its group id ours.
        unsafe {
            if libc::kill(-self.pid, signal) != 0 {
                libc::kill(self.pid, signal);
            }
        }
        true
    }

    /// After the leader exits, stops anything left in its group: SIGTERM, up to `grace`, then
    /// SIGKILL (Effect's release of an exited, group-owning child). EPERM means only zombies remain.
    pub fn sweep_after_exit(&self, grace: Duration) {
        let alive = || unsafe { libc::kill(-self.pid, 0) == 0 };
        if !alive() {
            return;
        }
        // SAFETY: plain syscalls on our own group id; members keep it from being reused.
        unsafe { libc::kill(-self.pid, libc::SIGTERM) };
        let deadline = Instant::now() + grace;
        while alive() && Instant::now() < deadline {
            thread::sleep(GROUP_POLL_INTERVAL);
        }
        if alive() {
            unsafe { libc::kill(-self.pid, libc::SIGKILL) };
            let deadline = Instant::now() + Duration::from_secs(1);
            while alive() && Instant::now() < deadline {
                thread::sleep(GROUP_POLL_INTERVAL);
            }
        }
    }
}

fn high_cloexec_dup(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC returns a fresh descriptor we then own.
    let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, HIGH_FD_FLOOR) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

/// `on_exit` runs on a watcher thread once the process has exited and been reaped.
pub fn spawn(
    spec: SpawnSpec,
    on_exit: impl FnOnce(ExitStatus) + Send + 'static,
) -> io::Result<Spawned> {
    let (bootstrap_read, bootstrap_write) = io::pipe()?;
    let bootstrap_read = high_cloexec_dup(bootstrap_read.into())?;
    let control = if spec.control_channel {
        let (read, write) = io::pipe()?;
        Some((
            File::from(OwnedFd::from(read)),
            high_cloexec_dup(write.into())?,
        ))
    } else {
        None
    };

    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in &spec.env_patch {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let bootstrap_child_fd = bootstrap_read.as_raw_fd();
    let control_child_fd = control.as_ref().map(|(_, write)| write.as_raw_fd());
    // SAFETY: only async-signal-safe calls between fork and exec. dup2 onto a different fd
    // clears FD_CLOEXEC on the target; the sources sit at >= 10, so they cannot be 3 or 5.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::dup2(bootstrap_child_fd, BOOTSTRAP_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(fd) = control_child_fd
                && libc::dup2(fd, CONTROL_FD) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(bootstrap_read);
    let control = control.map(|(read, write)| {
        drop(write);
        read
    });
    let pid = i32::try_from(child.id()).expect("pid fits in pid_t");
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    // The exit is collected with waitpid below, never through `child`.
    drop(child);

    // The server gives up on fd 3 after 1 s (apps/server/src/bootstrap.ts:86); write at once.
    // EPIPE only means the child already died, which the exit watcher reports.
    let mut bootstrap_write = File::from(OwnedFd::from(bootstrap_write));
    let _ = bootstrap_write.write_all(spec.bootstrap_line.as_bytes());
    drop(bootstrap_write);

    let leader_reaped = Arc::new(Mutex::new(false));
    let watcher_reaped = Arc::clone(&leader_reaped);
    let group = ProcessGroup { pid, leader_reaped };
    let watcher = thread::Builder::new()
        .name(format!("t3-server-exit-{pid}"))
        .spawn(move || on_exit(wait_for_exit(pid, &watcher_reaped)));
    if let Err(error) = watcher {
        // Without a watcher nobody could reap or report this child; do not leave it running.
        group.signal_while_leader_alive(libc::SIGKILL);
        let _ = wait_for_exit(pid, &group.leader_reaped);
        return Err(error);
    }

    Ok(Spawned {
        group,
        control,
        stdout,
        stderr,
    })
}

/// Blocks until `pid` exits without reaping it, marks it reaped under the lock that guards
/// signalling, then reaps it. A signal can therefore never reach a recycled pid.
fn wait_for_exit(pid: i32, leader_reaped: &Mutex<bool>) -> ExitStatus {
    loop {
        // SAFETY: zeroed siginfo_t is a valid out-parameter for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    let mut reaped = leader_reaped.lock().unwrap_or_else(|e| e.into_inner());
    let mut raw = 0;
    loop {
        // SAFETY: reaps our own child.
        let result = unsafe { libc::waitpid(pid, &mut raw, 0) };
        if result == pid || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    *reaped = true;
    if libc::WIFSIGNALED(raw) {
        ExitStatus::Signal(libc::WTERMSIG(raw))
    } else {
        ExitStatus::Code(libc::WEXITSTATUS(raw))
    }
}
