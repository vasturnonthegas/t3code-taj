//! A loopback TCP relay between a client and the server, so a scenario can drop the socket or
//! stall the server's replies without touching the server process. It also passively decodes
//! the client's WebSocket messages, so a scenario can count what the client really sent.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;

#[derive(Default)]
struct State {
    held: AtomicBool,
    stopped: AtomicBool,
    accepted: AtomicUsize,
    live: Mutex<Vec<TcpStream>>,
    sent: Mutex<Vec<ClientMessage>>,
    decode_errors: Mutex<Vec<String>>,
}

/// One JSON envelope the client sent on a relayed WebSocket.
#[derive(Clone, Debug)]
pub struct ClientMessage {
    /// Which relayed connection (0-based, in accept order) carried it.
    pub connection: usize,
    pub envelope: Value,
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
                                let index = accept_state.accepted.fetch_add(1, Ordering::SeqCst);
                                relay(&accept_state, index, client, server);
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

    /// Every WebSocket message the client sent so far, in order per connection. A message is
    /// recorded before its bytes are forwarded, so once the server answered a later request on
    /// the same connection, everything the client sent before it is here.
    pub fn client_messages(&self) -> Vec<ClientMessage> {
        self.state
            .sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Client bytes the decoder could not read as WebSocket JSON envelopes.
    pub fn decode_errors(&self) -> Vec<String> {
        self.state
            .decode_errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

fn relay(state: &Arc<State>, index: usize, client: TcpStream, server: TcpStream) {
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
        pump(Arc::clone(state), client_read, server_write, Some(index));
    }
    pump(Arc::clone(state), server, client, None);
}

/// `decode_as`: the connection index when this pump carries client bytes to decode.
fn pump(state: Arc<State>, mut from: TcpStream, mut to: TcpStream, decode_as: Option<usize>) {
    let _ = thread::Builder::new()
        .name("t3-l3-pump".into())
        .spawn(move || {
            let mut decoder = decode_as.map(|_| ClientDecoder::default());
            let mut buffer = [0u8; 16 * 1024];
            while let Ok(read @ 1..) = from.read(&mut buffer) {
                if let (Some(decoder), Some(connection)) = (&mut decoder, decode_as) {
                    match decoder.push(&buffer[..read]) {
                        Ok(envelopes) => {
                            state.sent.lock().unwrap_or_else(|e| e.into_inner()).extend(
                                envelopes.into_iter().map(|envelope| ClientMessage {
                                    connection,
                                    envelope,
                                }),
                            )
                        }
                        Err(error) => state
                            .decode_errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("connection {connection}: {error}")),
                    }
                }
                while decode_as.is_none()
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

/// Client-to-server side of one connection: the HTTP upgrade request, then masked frames. Text
/// messages are JSON envelopes; a `?frameParts=1` split prefixes every non-final part with U+001E.
/// Plain HTTP connections (discovery) are passed over.
#[derive(Default)]
struct ClientDecoder {
    pending: Vec<u8>,
    upgraded: Option<bool>,
    message: Vec<u8>,
    parts: String,
    failed: bool,
}

impl ClientDecoder {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, String> {
        if self.failed || self.upgraded == Some(false) {
            return Ok(Vec::new());
        }
        self.pending.extend_from_slice(bytes);
        let result = self.drain();
        self.failed = result.is_err();
        result
    }

    fn drain(&mut self) -> Result<Vec<Value>, String> {
        if self.upgraded.is_none() {
            let Some(end) = self.pending.windows(4).position(|w| w == b"\r\n\r\n") else {
                return Ok(Vec::new());
            };
            let head = String::from_utf8_lossy(&self.pending[..end]).to_ascii_lowercase();
            let upgraded = head.contains("\r\nupgrade: websocket");
            self.upgraded = Some(upgraded);
            self.pending.drain(..end + 4);
            if !upgraded {
                self.pending.clear();
                return Ok(Vec::new());
            }
        }
        let mut envelopes = Vec::new();
        while let Some((fin, opcode, payload)) = take_frame(&mut self.pending)? {
            match opcode {
                0x0 | 0x1 => {
                    self.message.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(std::mem::take(&mut self.message))
                            .map_err(|e| format!("non-UTF-8 text message: {e}"))?;
                        if let Some(envelope) = self.join(&text)? {
                            envelopes.push(envelope);
                        }
                    }
                }
                0x8..=0xA => {}
                other => return Err(format!("unexpected client opcode {other:#x}")),
            }
        }
        Ok(envelopes)
    }

    fn join(&mut self, text: &str) -> Result<Option<Value>, String> {
        if let Some(part) = text.strip_prefix('\u{1e}') {
            self.parts.push_str(part);
            return Ok(None);
        }
        self.parts.push_str(text);
        let whole = std::mem::take(&mut self.parts);
        serde_json::from_str(&whole)
            .map(Some)
            .map_err(|e| format!("client message is not JSON: {e}"))
    }
}

/// Removes one complete frame from `buffer`: `(fin, opcode, unmasked payload)`.
fn take_frame(buffer: &mut Vec<u8>) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let fin = buffer[0] & 0x80 != 0;
    if buffer[0] & 0x70 != 0 {
        return Err("reserved bits set (compression is not negotiated)".into());
    }
    let opcode = buffer[0] & 0x0f;
    let masked = buffer[1] & 0x80 != 0;
    let (length, mut offset) = match buffer[1] & 0x7f {
        126 if buffer.len() >= 4 => (u64::from(u16::from_be_bytes([buffer[2], buffer[3]])), 4),
        127 if buffer.len() >= 10 => (
            u64::from_be_bytes(buffer[2..10].try_into().expect("8 bytes")),
            10,
        ),
        126 | 127 => return Ok(None),
        short => (u64::from(short), 2),
    };
    let length = usize::try_from(length).map_err(|_| "frame too large".to_owned())?;
    let mask = if masked {
        if buffer.len() < offset + 4 {
            return Ok(None);
        }
        let key: [u8; 4] = buffer[offset..offset + 4].try_into().expect("4 bytes");
        offset += 4;
        Some(key)
    } else {
        None
    };
    if buffer.len() < offset + length {
        return Ok(None);
    }
    let mut payload: Vec<u8> = buffer.drain(..offset + length).skip(offset).collect();
    if let Some(key) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i % 4];
        }
    }
    Ok(Some((fin, opcode, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let key = [0x12, 0x34, 0x56, 0x78];
        let mut out = vec![u8::from(fin) << 7 | opcode];
        match payload.len() {
            n if n < 126 => out.push(0x80 | n as u8),
            n => {
                out.push(0x80 | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        out.extend_from_slice(&key);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        out
    }

    #[test]
    fn decodes_masked_fragmented_and_frame_part_envelopes_split_anywhere() {
        let long = format!(r#"{{"tag":"a","pad":"{}"}}"#, "x".repeat(300));
        let mut wire = b"GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\r\n".to_vec();
        wire.extend(frame(true, 1, long.as_bytes()));
        wire.extend(frame(false, 1, br#"{"tag":"#));
        wire.extend(frame(true, 0, br#""b"}"#));
        wire.extend(frame(true, 9, b"ping"));
        wire.extend(frame(true, 1, "\u{1e}{\"tag\":".as_bytes()));
        wire.extend(frame(true, 1, br#""c"}"#));
        let mut decoder = ClientDecoder::default();
        let mut tags = Vec::new();
        for chunk in wire.chunks(7) {
            for envelope in decoder.push(chunk).unwrap() {
                tags.push(envelope["tag"].as_str().unwrap().to_owned());
            }
        }
        assert_eq!(tags, ["a", "b", "c"]);

        let mut http = ClientDecoder::default();
        let request = b"GET /.well-known/t3/environment HTTP/1.1\r\nHost: x\r\n\r\n\x81\x05";
        assert!(http.push(request).unwrap().is_empty());
    }
}
