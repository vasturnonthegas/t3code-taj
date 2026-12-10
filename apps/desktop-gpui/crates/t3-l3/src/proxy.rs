//! A loopback TCP relay between a client and the server, so a scenario can drop the socket or
//! stall the server's replies without touching the server process.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Default)]
struct State {
    held: AtomicBool,
    stopped: AtomicBool,
    accepted: AtomicUsize,
    live: Mutex<Vec<TcpStream>>,
}

pub struct Proxy {
    port: u16,
    state: Arc<State>,
}

impl Proxy {
    /// Relays every connection accepted on a fresh loopback port to `upstream_port`.
    pub fn start(upstream_port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State::default());
        let accept_state = Arc::clone(&state);
        thread::Builder::new()
            .name("t3-l3-proxy".into())
            .spawn(move || {
                while !accept_state.stopped.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((client, _)) => {
                            let _ = client.set_nonblocking(false);
                            if let Ok(server) =
                                TcpStream::connect((Ipv4Addr::LOCALHOST, upstream_port))
                            {
                                accept_state.accepted.fetch_add(1, Ordering::SeqCst);
                                relay(&accept_state, client, server);
                            }
                        }
                        Err(_) => thread::sleep(Duration::from_millis(10)),
                    }
                }
            })?;
        Ok(Self { port, state })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn http_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Connections relayed so far.
    pub fn accepted(&self) -> usize {
        self.state.accepted.load(Ordering::SeqCst)
    }

    /// Stops (`true`) or resumes (`false`) delivering the server's bytes to the client. Requests
    /// still reach the server; the client sees silence.
    pub fn hold_replies(&self, held: bool) {
        self.state.held.store(held, Ordering::SeqCst);
    }

    /// Closes every relayed connection abruptly. New connections are still accepted.
    pub fn sever(&self) {
        let mut live = self.state.live.lock().unwrap_or_else(|e| e.into_inner());
        for stream in live.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::SeqCst);
        self.state.held.store(false, Ordering::SeqCst);
        self.sever();
    }
}

fn relay(state: &Arc<State>, client: TcpStream, server: TcpStream) {
    {
        let mut live = state.live.lock().unwrap_or_else(|e| e.into_inner());
        for stream in [&client, &server] {
            if let Ok(clone) = stream.try_clone() {
                live.push(clone);
            }
        }
    }
    let upstream = (client.try_clone(), server.try_clone());
    if let (Ok(client_read), Ok(server_write)) = upstream {
        pump(Arc::clone(state), client_read, server_write, false);
    }
    pump(Arc::clone(state), server, client, true);
}

fn pump(state: Arc<State>, mut from: TcpStream, mut to: TcpStream, replies: bool) {
    let _ = thread::Builder::new()
        .name("t3-l3-pump".into())
        .spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            while let Ok(read @ 1..) = from.read(&mut buffer) {
                while replies
                    && state.held.load(Ordering::SeqCst)
                    && !state.stopped.load(Ordering::SeqCst)
                {
                    thread::sleep(Duration::from_millis(10));
                }
                if to.write_all(&buffer[..read]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(Shutdown::Both);
            let _ = from.shutdown(Shutdown::Both);
        });
}
