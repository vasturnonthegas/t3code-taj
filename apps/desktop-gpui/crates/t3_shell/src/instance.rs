//! Single instance per client dir: the first launch listens on `<client dir>/tern.sock`; a later
//! launch hands its URLs (or a plain "activate") to it and exits.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Activate,
    Open(String),
}

pub enum Claim {
    /// This process is the instance; messages from later launches arrive here.
    Primary(async_channel::Receiver<Message>),
    /// A running instance took the launch.
    Forwarded,
    /// No socket (path too long, unwritable dir): run without single-instance.
    Unavailable(String),
}

pub fn socket_path(dir: &Path) -> PathBuf {
    dir.join("tern.sock")
}

pub fn claim(dir: &Path, urls: &[String]) -> Claim {
    if let Err(error) = std::fs::create_dir_all(dir) {
        return Claim::Unavailable(format!("{}: {error}", dir.display()));
    }
    let path = socket_path(dir);
    let messages: Vec<Message> = if urls.is_empty() {
        vec![Message::Activate]
    } else {
        urls.iter().cloned().map(Message::Open).collect()
    };
    // Two tries: a rival that binds between our failed connect and our bind wins the race.
    for _ in 0..2 {
        if let Ok(stream) = UnixStream::connect(&path) {
            return match forward(stream, &messages) {
                Ok(()) => Claim::Forwarded,
                Err(error) => {
                    Claim::Unavailable(format!("forwarding to running instance: {error}"))
                }
            };
        }
        let _ = std::fs::remove_file(&path);
        match UnixListener::bind(&path) {
            Ok(listener) => return Claim::Primary(listen(listener)),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => return Claim::Unavailable(format!("{}: {error}", path.display())),
        }
    }
    Claim::Unavailable(format!("{}: contested", path.display()))
}

fn forward(mut stream: UnixStream, messages: &[Message]) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut text = String::new();
    for message in messages {
        match message {
            Message::Activate => text.push_str("activate\n"),
            Message::Open(url) => {
                text.push_str("open ");
                text.push_str(&url.replace(['\n', '\r'], ""));
                text.push('\n');
            }
        }
    }
    text.push_str("end\n");
    stream.write_all(text.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply.trim() == "ok" {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("unexpected reply {reply:?}")))
    }
}

fn listen(listener: UnixListener) -> async_channel::Receiver<Message> {
    let (sender, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("tern-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                if serve(stream, &sender).is_err() && sender.is_closed() {
                    break;
                }
            }
        })
        .ok();
    receiver
}

fn serve(stream: UnixStream, sender: &async_channel::Sender<Message>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut writer = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        let message = match line.as_str() {
            "end" => break,
            "activate" => Message::Activate,
            _ => match line.strip_prefix("open ") {
                Some(url) => Message::Open(url.to_owned()),
                None => continue,
            },
        };
        sender
            .send_blocking(message)
            .map_err(|_| std::io::Error::other("app gone"))?;
    }
    writer.write_all(b"ok\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A short dir that may hold a socket, or `None` where sockets are forbidden (agent sandbox).
    fn socket_dir() -> Option<tempfile::TempDir> {
        // Unix socket paths are limited to ~104 bytes on macOS; `$TMPDIR` can be long.
        let dir = tempfile::Builder::new()
            .prefix("tern")
            .tempdir_in("/tmp")
            .or_else(|_| tempfile::tempdir())
            .unwrap();
        match UnixListener::bind(dir.path().join("probe.sock")) {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipped: unix sockets are not permitted here");
                None
            }
            _ => Some(dir),
        }
    }

    #[test]
    fn second_launch_forwards_to_the_first() {
        let Some(dir) = socket_dir() else { return };
        let Claim::Primary(messages) = claim(dir.path(), &[]) else {
            panic!("first launch should be primary");
        };
        assert!(matches!(
            claim(dir.path(), &["tern://thread/t1".into()]),
            Claim::Forwarded
        ));
        assert_eq!(
            messages.recv_blocking().unwrap(),
            Message::Open("tern://thread/t1".into())
        );
        assert!(matches!(claim(dir.path(), &[]), Claim::Forwarded));
        assert_eq!(messages.recv_blocking().unwrap(), Message::Activate);
    }

    #[test]
    fn takes_over_a_stale_socket() {
        let Some(dir) = socket_dir() else { return };
        drop(UnixListener::bind(socket_path(dir.path())).unwrap());
        assert!(socket_path(dir.path()).exists());
        assert!(matches!(claim(dir.path(), &[]), Claim::Primary(_)));
    }
}
