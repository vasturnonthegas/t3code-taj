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
    pub clear_env: bool,
    pub bootstrap_line: String,
    pub control_channel: bool,
}

pub struct Spawned {
    pub group: Arc<ProcessGroup>,
    pub control: Option<File>,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// Signals reach the group only while its leader is unreaped, so the pid cannot have been reused.
pub struct ProcessGroup {
    pid: i32,
    leader_reaped: Mutex<bool>,
    #[cfg(test)]
    before_kill: Option<Box<dyn Fn(i32, i32) + Send + Sync>>,
}

impl ProcessGroup {
    fn new(pid: i32) -> Self {
        Self {
            pid,
            leader_reaped: Mutex::new(false),
            #[cfg(test)]
            before_kill: None,
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// `setsid` makes the child the permanent leader. Serialize even signal 0 with `waitpid`.
    pub fn signal(&self, signal: i32) -> bool {
        let reaped = self.leader_reaped.lock().unwrap_or_else(|e| e.into_inner());
        if *reaped {
            return false;
        }
        #[cfg(test)]
        if let Some(observe) = &self.before_kill {
            observe(-self.pid, signal);
        }
        unsafe { libc::kill(-self.pid, signal) == 0 }
    }

    fn sweep_before_reap(&self, grace: Duration) {
        // Darwin returns EPERM for a group containing only the unreaped zombie leader.
        if !self.signal(libc::SIGTERM) {
            return;
        }
        let wait = |duration| {
            let deadline = Instant::now() + duration;
            while self.signal(0) {
                // On Linux even a lone zombie passes kill(-pgid, 0).
                #[cfg(target_os = "linux")]
                if !linux_has_other_group_members(self.pid).unwrap_or(true) {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(GROUP_POLL_INTERVAL);
            }
        };
        wait(grace);
        // Also covers a member that forked as the Linux process-table scan passed it.
        if self.signal(libc::SIGKILL) {
            wait(Duration::from_secs(1));
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_has_other_group_members(leader: i32) -> io::Result<bool> {
    for entry in std::fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if pid != leader && unsafe { libc::getpgid(pid) } == leader {
            return Ok(true);
        }
    }
    Ok(false)
}

fn high_cloexec_dup(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC returns a fresh descriptor we then own.
    let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, HIGH_FD_FLOOR) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

fn bootstrap_input(line: &[u8]) -> io::Result<OwnedFd> {
    let (read, mut write) = io::pipe()?;
    // Node gives fd 3 one second before falling back to web mode. Queue the entire
    // envelope and EOF before spawn; an oversized envelope must fail, not block.
    if unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    write.write_all(line)?;
    // Close the writer before anything else so a concurrent fork elsewhere in the
    // process holds it for as short a window as possible.
    drop(write);
    high_cloexec_dup(read.into())
}

/// `on_exit` runs on a watcher thread once the process has exited and been reaped.
pub fn spawn(
    spec: SpawnSpec,
    on_exit: impl FnOnce(ExitStatus) + Send + 'static,
) -> io::Result<Spawned> {
    let bootstrap_read = bootstrap_input(spec.bootstrap_line.as_bytes())?;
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
    if spec.clear_env {
        command.env_clear();
    }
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

    let group = Arc::new(ProcessGroup::new(pid));
    let watcher_group = Arc::clone(&group);
    let watcher = thread::Builder::new()
        .name(format!("t3-server-exit-{pid}"))
        .spawn(move || on_exit(wait_for_exit(&watcher_group, super::TERMINATE_GRACE)));
    if let Err(error) = watcher {
        // Without a watcher nobody could reap or report this child; do not leave it running.
        group.signal(libc::SIGKILL);
        let _ = wait_for_exit(&group, super::TERMINATE_GRACE);
        return Err(error);
    }

    Ok(Spawned {
        group,
        control,
        stdout,
        stderr,
    })
}

/// An empty group's numeric id could be reused after reap (NodeChildProcessSpawner.ts:32-33).
/// The sole waiter keeps the leader a zombie until the last group sweep syscall has returned.
fn wait_for_exit(group: &ProcessGroup, grace: Duration) -> ExitStatus {
    let pid = group.pid;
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
        if result == 0 {
            group.sweep_before_reap(grace);
            break;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    let mut reaped = group
        .leader_reaped
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_is_readable_to_eof_before_the_child_starts() {
        use std::io::Read;
        use std::time::{Duration, Instant};

        let line = b"{\"mode\":\"desktop\",\"port\":12345}\n";
        let mut input = File::from(bootstrap_input(line).unwrap());
        // A missing write or an open writer must fail the test rather than hang it.
        assert_eq!(
            unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        let mut bytes = vec![0; line.len()];
        input.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, line);
        // A sibling test's fork can hold a copy of the writer until its exec, so EOF
        // may lag briefly; a writer that is really leaked never closes and fails here.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut rest = [0u8; 1];
        loop {
            match input.read(&mut rest) {
                Ok(0) => break,
                Ok(_) => panic!("bytes after the bootstrap line"),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "bootstrap writer never closed");
                    let mut poll = libc::pollfd {
                        fd: input.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    unsafe { libc::poll(&mut poll, 1, 50) };
                }
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn child_env(clear_env: bool) -> String {
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "test -n \"${CARGO_MANIFEST_DIR+x}\" && echo CARGO_MANIFEST_DIR=1; test -n \"${T3_HOST_ENV_PROBE+x}\" && echo T3_HOST_ENV_PROBE=1"
                    .into(),
            ],
            cwd: std::env::temp_dir(),
            env_patch: vec![("T3_HOST_ENV_PROBE".into(), Some("1".into()))],
            clear_env,
            bootstrap_line: "{}\n".into(),
            control_channel: false,
        };
        let (exited, exit) = std::sync::mpsc::channel();
        let mut spawned = spawn(spec, move |status| {
            let _ = exited.send(status);
        })
        .unwrap();
        let mut output = String::new();
        std::io::Read::read_to_string(&mut spawned.stdout, &mut output).unwrap();
        assert_eq!(
            exit.recv_timeout(Duration::from_secs(10)).unwrap(),
            ExitStatus::Code(0)
        );
        output
    }

    #[test]
    fn clear_env_passes_only_the_patch() {
        // cargo exports this to every test process; it stands in for any inherited variable.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let inherited = child_env(false);
        assert!(inherited.contains("CARGO_MANIFEST_DIR=1"), "{inherited}");
        assert!(inherited.contains("T3_HOST_ENV_PROBE=1"), "{inherited}");
        let cleared = child_env(true);
        assert!(!cleared.contains("CARGO_MANIFEST_DIR=1"), "{cleared}");
        assert!(cleared.contains("T3_HOST_ENV_PROBE=1"), "{cleared}");
        for output in [inherited, cleared] {
            assert!(
                output.lines().count() <= 2,
                "the probe reports only presence, not the environment: {output}"
            );
        }
    }

    #[test]
    fn exit_watcher_sweeps_grandchild_before_reaping_leader() {
        // The background sleep inherits the pipe; EOF proves it died, without probing a stale pid.
        let mut child = Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 8 & exit 17"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut group = ProcessGroup::new(pid);
        group.before_kill = Some(Box::new({
            let calls = Arc::clone(&calls);
            move |target, signal| {
                assert_eq!(target, -pid);
                let mut info = unsafe { std::mem::zeroed() };
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                    )
                };
                let reaped = result != 0;
                calls.lock().unwrap().push((signal, reaped));
                assert!(!reaped, "must not issue a syscall against a recycled pgid");
                assert_eq!(unsafe { info.si_pid() }, pid, "sweep must follow exit");
            }
        }));
        assert_eq!(
            wait_for_exit(&group, Duration::from_millis(200)),
            ExitStatus::Code(17)
        );
        assert!(!group.signal(libc::SIGKILL), "late stop must not signal");
        assert_eq!(child.wait().unwrap_err().raw_os_error(), Some(libc::ECHILD));
        assert!(calls.lock().unwrap().contains(&(libc::SIGTERM, false)));
        assert!(calls.lock().unwrap().contains(&(libc::SIGKILL, false)));
        let mut pipe = libc::pollfd {
            fd: child.stdout.as_ref().unwrap().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut pipe, 1, 500) }, 1);
        assert_ne!(pipe.revents & libc::POLLHUP, 0);
    }
}
