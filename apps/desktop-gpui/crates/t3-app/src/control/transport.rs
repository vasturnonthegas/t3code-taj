//! The socket itself: a private Unix listener, peer authentication, and NDJSON framing.
//!
//! Connection threads only read lines and write replies. Every command runs on the app's main
//! thread (see `crate::control::run`), so this file never touches GPUI.

use super::proto::{self, ControlError};
use futures::FutureExt;
use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;
use mio::{Events, Interest, Poll, Token, Waker, unix::SourceFd};
use serde_json::{Value, json};
use std::ffi::{CStr, CString};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake};

/// macOS `sockaddr_un.sun_path` holds 104 bytes including the terminator.
pub const MAX_SOCKET_PATH: usize = 103;
const MAX_LINE: usize = 16 * 1024 * 1024;

/// One request, handed to the main thread. The connection thread blocks on `reply` before it
/// reads the connection's next line, so a connection's commands run strictly in order.
pub struct Job {
    pub id: Value,
    pub cmd: String,
    pub params: Value,
    pub reply: oneshot::Sender<String>,
    pub cancel: oneshot::Receiver<()>,
}

struct ReplyWake(Waker);

impl Wake for ReplyWake {
    fn wake(self: Arc<Self>) {
        let _ = self.0.wake();
    }
}

struct Bound {
    path: PathBuf,
    dir: OwnedFd,
    leaf: CString,
    dev: libc::dev_t,
    ino: libc::ino_t,
}

static BOUND: Mutex<Option<Bound>> = Mutex::new(None);

/// Restores the previous umask on every exit path from `bind`.
struct Umask(libc::mode_t);

impl Umask {
    fn restrict() -> Self {
        // SAFETY: umask(2) only swaps the process mask.
        Umask(unsafe { libc::umask(0o177) })
    }
}

impl Drop for Umask {
    fn drop(&mut self) {
        // SAFETY: as above; restores the mask `restrict` replaced.
        unsafe { libc::umask(self.0) };
    }
}

fn euid() -> u32 {
    // SAFETY: geteuid(2) has no preconditions.
    unsafe { libc::geteuid() }
}

fn too_long(path: &Path) -> Option<String> {
    let len = path.as_os_str().len();
    (len > MAX_SOCKET_PATH).then(|| {
        format!(
            "control socket path too long ({len} > {MAX_SOCKET_PATH}): {}",
            path.display()
        )
    })
}

/// Verifies the parent directory and returns the canonical socket path plus a held descriptor.
fn secure_parent(path: &Path) -> Result<(PathBuf, OwnedFd), String> {
    let leaf = path
        .file_name()
        .ok_or_else(|| format!("control socket path has no file name: {}", path.display()))?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let fail = |what: &str| format!("control socket directory {} {what}", parent.display());
    let lstat =
        std::fs::symlink_metadata(parent).map_err(|e| fail(&format!("is unusable: {e}")))?;
    if !lstat.file_type().is_dir() {
        return Err(fail("is not a real directory (symlinks are refused)"));
    }
    if lstat.uid() != euid() {
        return Err(fail("is not owned by the effective user"));
    }
    if lstat.mode() & 0o022 != 0 {
        return Err(fail("is group- or other-writable"));
    }
    let canonical =
        std::fs::canonicalize(parent).map_err(|e| fail(&format!("is unusable: {e}")))?;
    let c_path = std::ffi::CString::new(canonical.as_os_str().as_encoded_bytes())
        .map_err(|_| fail("contains a NUL byte"))?;
    // SAFETY: `c_path` is a valid NUL-terminated string; the descriptor is owned right below.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(fail(&format!(
            "could not be opened: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: `fd` was just returned by open(2) and nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let held = fd_identity(&fd).map_err(|e| fail(&format!("could not be re-checked: {e}")))?;
    if held != (lstat.dev(), lstat.ino()) {
        return Err(fail("changed while it was being checked"));
    }
    Ok((canonical.join(leaf), fd))
}

/// `(dev, ino)` of an open descriptor; `/dev/fd/N` is not an fstat on macOS.
fn fd_identity(fd: &OwnedFd) -> std::io::Result<(u64, u64)> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is open and `st` is a valid out-pointer for fstat(2).
    if unsafe { libc::fstat(std::os::fd::AsRawFd::as_raw_fd(fd), st.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fstat succeeded and initialised `st`.
    let st = unsafe { st.assume_init() };
    #[allow(clippy::unnecessary_cast)] // st_dev is i32 on macOS, u64 on Linux
    Ok((st.st_dev as u64, st.st_ino))
}

/// A leftover socket of ours is replaced only when nothing listens on it.
fn stat_at(dir: &OwnedFd, leaf: &CStr) -> std::io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::uninit();
    // SAFETY: the descriptor and basename are live; success initializes st.
    unsafe {
        if libc::fstatat(
            dir.as_raw_fd(),
            leaf.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        ) == 0
        {
            Ok(st.assume_init())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

fn unlink_at(dir: &OwnedFd, leaf: &CStr) -> std::io::Result<()> {
    // SAFETY: the descriptor and basename are live.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), leaf.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn clear_stale(path: &Path, dir: &OwnedFd, leaf: &CStr) -> Result<(), String> {
    let meta = match stat_at(dir, leaf) {
        Ok(st) => st,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot inspect {}: {e}", path.display())),
    };
    if meta.st_mode & libc::S_IFMT != libc::S_IFSOCK || meta.st_uid != euid() {
        return Err(format!(
            "{} exists and is not a stale control socket of this user",
            path.display()
        ));
    }
    match UnixStream::connect(path) {
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            unlink_at(dir, leaf).map_err(|e| format!("could not remove stale socket: {e}"))
        }
        _ => Err(format!("{} is in use", path.display())),
    }
}

/// Binds the socket and starts accepting. Call before any other thread exists: the umask is
/// process-wide while the socket is created.
pub fn bind(path: &Path, jobs: UnboundedSender<Job>, hello: Value) -> Result<(), String> {
    if let Some(message) = too_long(path) {
        return Err(message);
    }
    let (socket, dir) = secure_parent(path)?;
    if let Some(message) = too_long(&socket) {
        return Err(message);
    }
    let leaf = CString::new(socket.file_name().unwrap().as_encoded_bytes())
        .map_err(|_| "socket name contains a NUL byte")?;
    clear_stale(&socket, &dir, &leaf)?;
    let listener = {
        let _umask = Umask::restrict();
        UnixListener::bind(&socket).map_err(|e| format!("cannot bind {}: {e}", socket.display()))?
    };
    let meta =
        stat_at(&dir, &leaf).map_err(|e| format!("cannot inspect {}: {e}", socket.display()))?;
    if meta.st_mode & libc::S_IFMT != libc::S_IFSOCK || meta.st_uid != euid() {
        return Err(format!("{} is not our socket", socket.display()));
    }
    if meta.st_mode & 0o177 != 0 {
        let _ = unlink_at(&dir, &leaf);
        return Err(format!("{} is not private", socket.display()));
    }
    *BOUND.lock().unwrap_or_else(|p| p.into_inner()) = Some(Bound {
        path: socket,
        dir,
        leaf,
        dev: meta.st_dev,
        ino: meta.st_ino,
    });
    std::thread::Builder::new()
        .name("t3-control-accept".into())
        .spawn(move || accept_loop(listener, jobs, hello))
        .map_err(|e| format!("cannot start the control socket thread: {e}"))?;
    Ok(())
}

/// Unlinks the socket this process bound, and only if it is still that inode.
pub fn cleanup() {
    let mut guard = BOUND.lock().unwrap_or_else(|p| p.into_inner());
    let Some(bound) = guard.take() else {
        return;
    };
    if let Ok(meta) = stat_at(&bound.dir, &bound.leaf)
        && meta.st_mode & libc::S_IFMT == libc::S_IFSOCK
        && meta.st_dev == bound.dev
        && meta.st_ino == bound.ino
    {
        let _ = unlink_at(&bound.dir, &bound.leaf);
    }
}

fn peer_is_same_user(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let fd = stream.as_raw_fd();
    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: both out-pointers are live locals; `fd` is a connected socket.
        let status = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
        status == 0 && uid == euid()
    }
    #[cfg(target_os = "linux")]
    {
        let mut cred: libc::ucred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` and `len` are live locals sized as SO_PEERCRED expects.
        let status = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        status == 0 && len as usize == size_of::<libc::ucred>() && cred.uid == euid()
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "linux"
    )))]
    {
        let _ = fd;
        false
    }
}

fn accept_loop(listener: UnixListener, jobs: UnboundedSender<Job>, hello: Value) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        // Authenticated before hello or any command; a uid in JSON is not authentication.
        if !peer_is_same_user(&stream) {
            continue;
        }
        let (jobs, hello) = (jobs.clone(), hello.clone());
        let _ = std::thread::Builder::new()
            .name("t3-control-conn".into())
            .spawn(move || serve(stream, jobs, hello));
    }
}

/// One line without its newline, or `None` at end of input. A line longer than `MAX_LINE` is
/// skipped to its newline and reported as `Err`, leaving the connection usable.
fn read_line(reader: &mut impl BufRead) -> std::io::Result<Option<Result<Vec<u8>, ()>>> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            let last = if too_long { Err(()) } else { Ok(line.clone()) };
            return Ok((!line.is_empty() || too_long).then_some(last));
        }
        let newline = buffer.iter().position(|&byte| byte == b'\n');
        let take = newline.unwrap_or(buffer.len());
        if !too_long {
            if line.len() + take > MAX_LINE {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(&buffer[..take]);
            }
        }
        let consumed = newline.map_or(take, |at| at + 1);
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(Some(if too_long { Err(()) } else { Ok(line) }));
        }
    }
}

fn write(stream: &mut UnixStream, text: &str) -> bool {
    stream
        .write_all(text.as_bytes())
        .and_then(|()| stream.flush())
        .is_ok()
}

fn serve(stream: UnixStream, jobs: UnboundedSender<Job>, hello: Value) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut hello_line = hello.to_string();
    hello_line.push('\n');
    if !write(&mut writer, &hello_line) {
        return;
    }
    let mut reader = BufReader::new(stream);
    let Ok(mut poll) = Poll::new() else { return };
    let fd = writer.as_raw_fd();
    if poll
        .registry()
        .register(&mut SourceFd(&fd), Token(0), Interest::READABLE)
        .is_err()
    {
        return;
    }
    let Ok(wake) = Waker::new(poll.registry(), Token(1)) else {
        return;
    };
    let waker = Arc::new(ReplyWake(wake)).into();
    let mut cx = Context::from_waker(&waker);
    let mut events = Events::with_capacity(4);
    loop {
        let line = match read_line(&mut reader) {
            Ok(Some(line)) => line,
            Ok(None) | Err(_) => return,
        };
        let text = match line {
            Ok(bytes) => bytes,
            Err(()) => {
                let error = ControlError::bad(format!("line exceeds {MAX_LINE} bytes"));
                if !write(&mut writer, &proto::line(&Value::Null, &Err(error))) {
                    return;
                }
                continue;
            }
        };
        if text.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse(&text) {
            Err(rejected) => {
                let (id, error) = *rejected;
                if !write(&mut writer, &proto::line(&id, &Err(error))) {
                    return;
                }
            }
            Ok((id, cmd, params)) => {
                let (_connected, cancel) = oneshot::channel();
                let (reply, mut rx) = oneshot::channel();
                let job = Job {
                    id,
                    cmd,
                    params,
                    reply,
                    cancel,
                };
                if jobs.unbounded_send(job).is_err() {
                    return;
                }
                loop {
                    if let std::task::Poll::Ready(result) = rx.poll_unpin(&mut cx) {
                        let Ok(line) = result else { return };
                        if !write(&mut writer, &line) {
                            return;
                        }
                        break;
                    }
                    match poll.poll(&mut events, None) {
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => return,
                        Ok(()) => {}
                    }
                    // Edge-triggered: pipelined request bytes stay in order, unread until
                    // the reply. EOF wakes us even if those bytes are still buffered.
                    if events
                        .iter()
                        .any(|e| e.token() == Token(0) && (e.is_read_closed() || e.is_error()))
                    {
                        return;
                    }
                }
            }
        }
    }
}

/// `(id, cmd, params)`, or the id (null if unreadable) and the error to answer with.
type Rejected = Box<(Value, ControlError)>;

fn parse(bytes: &[u8]) -> Result<(Value, String, Value), Rejected> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| Box::new((Value::Null, ControlError::bad(format!("invalid JSON: {e}")))))?;
    let Some(object) = value.as_object() else {
        return Err(Box::new((
            Value::Null,
            ControlError::bad("request must be an object"),
        )));
    };
    let id = match object.get("id") {
        Some(id) if id.is_i64() || id.is_u64() || id.is_string() => id.clone(),
        Some(_) => {
            return Err(Box::new((
                Value::Null,
                ControlError::bad("`id` must be an integer or a string"),
            )));
        }
        None => return Err(Box::new((Value::Null, ControlError::bad("missing `id`")))),
    };
    let Some(cmd) = object.get("cmd").and_then(Value::as_str) else {
        return Err(Box::new((id, ControlError::bad("missing string `cmd`"))));
    };
    if !proto::COMMANDS.contains(&cmd) {
        return Err(Box::new((id, proto::unknown_command(cmd))));
    }
    let params = match object.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(params) if params.is_object() => params.clone(),
        Some(_) => {
            return Err(Box::new((
                id,
                ControlError::bad("`params` must be an object"),
            )));
        }
    };
    Ok((id, cmd.to_owned(), params))
}

/// Validates a path parameter: a direct child of the socket directory, no `..`, no symlink.
/// Returns the leaf name. Nothing is created here.
pub fn child_of_socket_dir(path: &str) -> Result<std::ffi::OsString, ControlError> {
    use super::proto::Code;
    let deny = |why: &str| {
        ControlError::new(Code::PathNotAllowed, format!("{path}: {why}"))
            .with_details(json!({ "path": path }))
    };
    let path = Path::new(path);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(deny("`..` components are not allowed"));
    }
    let bound = BOUND.lock().unwrap_or_else(|p| p.into_inner());
    let Some(bound) = bound.as_ref() else {
        return Err(deny("no control socket directory"));
    };
    let directory = bound.path.parent().unwrap_or(Path::new("/"));
    if path.parent() != Some(directory) {
        return Err(deny("must be a direct child of the socket's directory"));
    }
    // The directory must still be the one `bind` verified and holds open.
    let held = fd_identity(&bound.dir).ok();
    let current = std::fs::metadata(directory)
        .ok()
        .map(|m| (m.dev(), m.ino()));
    match (held, current) {
        (Some(held), Some(current)) if held == current => {}
        _ => return Err(deny("the socket's directory changed since it was verified")),
    }
    let leaf = path
        .file_name()
        .ok_or_else(|| deny("has no file name"))?
        .to_owned();
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(deny("is a symlink"));
    }
    Ok(leaf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::io::Cursor;

    #[test]
    fn disconnect_cancels_a_job_even_with_another_request_queued() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let (tx, mut jobs) = futures::channel::mpsc::unbounded();
        let worker = std::thread::spawn(move || serve(server, tx, json!({})));
        writeln!(client, r#"{{"id":1,"cmd":"scroll"}}"#).unwrap();
        let job = futures::executor::block_on(jobs.next()).unwrap();
        writeln!(client, r#"{{"id":2,"cmd":"ping"}}"#).unwrap();
        drop(client);
        let result = futures::executor::block_on(futures::future::select(
            job.cancel,
            Box::pin(async_io::Timer::after(std::time::Duration::from_secs(3))),
        ));
        assert!(matches!(result, futures::future::Either::Left((Err(_), _))));
        worker.join().unwrap();
    }

    #[test]
    fn lines_split_on_newlines_and_keep_a_final_unterminated_line() {
        let mut reader = Cursor::new(b"{\"a\":1}\n\n{\"b\":2}".to_vec());
        assert_eq!(
            read_line(&mut reader).unwrap().unwrap().unwrap(),
            b"{\"a\":1}"
        );
        assert_eq!(read_line(&mut reader).unwrap().unwrap().unwrap(), b"");
        assert_eq!(
            read_line(&mut reader).unwrap().unwrap().unwrap(),
            b"{\"b\":2}"
        );
        assert!(read_line(&mut reader).unwrap().is_none());
    }

    #[test]
    fn requests_are_validated_before_they_reach_the_app() {
        let ok = parse(br#"{"id":1,"cmd":"ping"}"#).unwrap();
        assert_eq!((ok.1.as_str(), ok.2), ("ping", json!({})));
        let (id, error) = *parse(b"nope").unwrap_err();
        assert_eq!((id, error.code), (Value::Null, proto::Code::BadRequest));
        let (id, error) = *parse(br#"{"id":"x","cmd":"fly"}"#).unwrap_err();
        assert_eq!((id, error.code), (json!("x"), proto::Code::UnknownCommand));
        let (_, error) = *parse(br#"{"id":1,"cmd":"ping","params":[]}"#).unwrap_err();
        assert_eq!(error.code, proto::Code::BadRequest);
    }

    #[test]
    fn long_socket_paths_are_refused_with_the_documented_message() {
        let path = PathBuf::from(format!("/{}", "x".repeat(120)));
        let message = too_long(&path).unwrap();
        assert!(message.starts_with("control socket path too long (121 > 103): "));
    }
}
