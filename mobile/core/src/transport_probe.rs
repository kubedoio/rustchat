//! G1 (#574) feature-gated rustls HTTPS probe and WS auth frame codec; not linked into FFI/UI builds.
use crate::{LiteUser, MAX_JSON_BYTES};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

type TlsStream = StreamOwned<ClientConnection, TcpStream>;
pub type Target<'a> = (&'a str, u16, &'a [u8]); // ponytail: IPv4/DNS host only (no IPv6 Host brackets).

macro_rules! ensure {
    ($c:expr, $e:expr) => {
        if !$c {
            return Err($e);
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error("transport operation timed out")]
    Timeout,
    #[error("TLS handshake or transport I/O failed")]
    Transport,
    #[error("invalid, rejected, or unbounded response")]
    InvalidResponse,
}
use ProbeError::{InvalidResponse as BAD, Timeout as TO, Transport as TR};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsEvent {
    AuthOk(u64),
    AuthFail,
    Hello,
    Other,
}

pub fn challenge_frame(token: &str, seq: u64) -> String {
    json!({"action": "authentication_challenge", "seq": seq, "data": {"token": token}}).to_string()
}
pub fn classify_frame(text: &str) -> WsEvent {
    let v = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let seq = v.get("seq_reply").and_then(Value::as_u64);
    match (s("event"), s("status"), seq) {
        (Some("hello"), _, _) => WsEvent::Hello,
        (_, Some("OK"), Some(n)) => WsEvent::AuthOk(n),
        (_, Some("FAIL"), _) => WsEvent::AuthFail,
        _ => WsEvent::Other,
    }
}
fn remain(d: Instant) -> Result<Duration, ProbeError> {
    d.checked_duration_since(Instant::now())
        .filter(|x| !x.is_zero())
        .ok_or(TO)
}
impl From<io::Error> for ProbeError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TO,
            _ => TR,
        }
    }
}

fn tls_connect(t: Target<'_>, tok: &str, d: Instant) -> Result<TlsStream, ProbeError> {
    let vt = !tok.is_empty() && tok.len() <= 4096 && !tok.contains(['\r', '\n']);
    ensure!(vt, TR);
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(t.2)).map_err(|_| TR)?;
    #[allow(deprecated)] // ponytail: ring provider lacks PQ kx group; avoids PQ size cost.
    let provider = rustls::crypto::ring::default_provider();
    let b = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| TR)?;
    let cfg = b.with_root_certificates(roots).with_no_client_auth();
    let mut addrs = (t.0, t.1).to_socket_addrs()?;
    let found = addrs.find_map(|a| TcpStream::connect_timeout(&a, remain(d).ok()?).ok());
    let tcp = found.ok_or(TR)?;
    tcp.set_write_timeout(Some(remain(d)?))?;
    let name = ServerName::try_from(t.0.to_owned()).map_err(|_| TR)?;
    let cc = ClientConnection::new(Arc::new(cfg), name).map_err(|_| TR)?;
    let mut tls = TlsStream::new(cc, tcp);
    while tls.conn.is_handshaking() {
        tls.sock.set_read_timeout(Some(remain(d)?))?;
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(tls)
}

pub fn fetch_me(t: Target<'_>, tok: &str, to: Duration) -> Result<LiteUser, ProbeError> {
    let d = Instant::now().checked_add(to).ok_or(TO)?;
    let mut tls = tls_connect(t, tok, d)?;
    tls.sock.set_read_timeout(Some(remain(d)?))?;
    let req = format!(
        "GET /api/v4/users/me HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {tok}\r\nConnection: close\r\n\r\n",
        t.0, t.1
    );
    tls.write_all(req.as_bytes())?;
    tls.flush()?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(head.len() < 8192, BAD);
        tls.sock.set_read_timeout(Some(remain(d)?))?;
        let mut b = [0u8; 1];
        tls.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let text = std::str::from_utf8(&head).map_err(|_| BAD)?;
    let mut lines = text.split("\r\n");
    let first = lines.next().and_then(|l| l.split_once(' '));
    let ok200 = |r: &str| r == "200" || r.starts_with("200 ");
    let ok = first.is_some_and(|(p, r)| matches!(p, "HTTP/1.1" | "HTTP/1.0") && ok200(r));
    ensure!(ok, BAD);
    let mut cl: Option<usize> = None;
    for l in lines.take_while(|l| !l.is_empty()) {
        let (k, v) = l.split_once(':').ok_or(BAD)?;
        ensure!(!k.eq_ignore_ascii_case("transfer-encoding"), BAD);
        if k.eq_ignore_ascii_case("content-length") {
            ensure!(cl.is_none(), BAD);
            cl = Some(v.trim().parse().map_err(|_| BAD)?);
        }
    }
    let n = cl.ok_or(BAD)?;
    ensure!(n > 0 && n <= MAX_JSON_BYTES, BAD);
    let mut body = vec![0u8; n];
    for chunk in body.chunks_mut(4096) {
        tls.sock.set_read_timeout(Some(remain(d)?))?;
        tls.read_exact(chunk)?;
    }
    LiteUser::from_json(&body).map_err(|_| BAD)
}
fn b64(data: &[u8]) -> String {
    const A: &[u8; 65] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
    let enc = |c: &[u8]| {
        let n = u32::from_be_bytes([0, c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)]);
        let (p, a) = (c.len() * 6, [18, 12, 6, 0]);
        a.map(|sh| A[[((n >> sh) & 63) as usize, 64][usize::from(p < 18 - sh)]] as char)
    };
    data.chunks(3).flat_map(enc).collect()
}
fn send_frame(tls: &mut TlsStream, op: u8, data: &[u8], d: Instant) -> Result<(), ProbeError> {
    let mut mask = [0u8; 4];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut mask).map_err(|_| TR)?;
    let (n, e) = (data.len(), (1 - usize::from(data.len() >= 126)) * 2);
    let mut head = vec![0x80 | op, 0x80 | n.min(126) as u8];
    head.extend_from_slice(&(n as u16).to_be_bytes()[e..]);
    head.extend_from_slice(&mask);
    head.extend((0..data.len()).map(|i| data[i] ^ mask[i % 4]));
    tls.sock.set_write_timeout(Some(remain(d)?))?;
    tls.write_all(&head)
        .and(tls.flush())
        .map_err(ProbeError::from)
}
type R<T> = Result<T, ProbeError>;
fn read_frame(tls: &mut TlsStream, d: Instant) -> R<(u8, Vec<u8>)> {
    let mut read = |buf: &mut [u8]| -> Result<(), ProbeError> {
        for chunk in buf.chunks_mut(4096) {
            tls.sock.set_read_timeout(Some(remain(d)?))?;
            tls.read_exact(chunk)?;
        }
        Ok(())
    };
    let mut h = [0u8; 2];
    read(&mut h)?;
    let (op, b1) = (h[0] & 0x0F, h[1]);
    ensure!(h[0] & 0xF0 == 0x80 && b1 & 0x80 == 0, BAD);
    ensure!(matches!(op, 0x1 | 0x8 | 0x9 | 0xA), BAD);
    let n7 = b1 & 0x7F;
    ensure!(op == 0x1 || n7 <= 125, BAD);
    let ext = usize::from(n7 == 126) * 2 + usize::from(n7 == 127) * 8;
    let mut lbuf = [0u8; 8];
    read(&mut lbuf[8 - ext..])?;
    let n = u64::from_be_bytes(lbuf) | (u64::from(n7) * u64::from(ext == 0));
    ensure!(n <= MAX_JSON_BYTES as u64, BAD);
    ensure!((n7 != 126 || n >= 126) && (n7 != 127 || n >= 65536), BAD);
    let mut body = vec![0u8; n as usize];
    read(&mut body)?;
    Ok((op, body))
}
pub fn probe_ws(t: Target<'_>, tok: &str, challenge: bool, to: Duration) -> R<WsEvent> {
    let d = Instant::now().checked_add(to).ok_or(TO)?;
    let mut tls = tls_connect(t, tok, d)?;
    let mut nonce = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce).map_err(|_| TR)?;
    let key = b64(&nonce);
    let auth = format!("Authorization: Bearer {tok}\r\n").repeat(usize::from(!challenge));
    let req = format!(
        "GET /api/v4/websocket HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n{auth}\r\n",
        t.0, t.1
    );
    tls.sock.set_write_timeout(Some(remain(d)?))?;
    tls.write_all(req.as_bytes())?;
    tls.flush()?;
    let (mut head, mut b) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(head.len() < 8192, BAD);
        tls.sock.set_read_timeout(Some(remain(d)?))?;
        tls.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let mut lines = std::str::from_utf8(&head).map_err(|_| BAD)?.split("\r\n");
    let first = lines.next().unwrap_or("");
    let (p, r) = first.split_once(' ').unwrap_or(("", ""));
    let ok101 = r == "101" || r.starts_with("101 ");
    ensure!(matches!(p, "HTTP/1.1" | "HTTP/1.0") && ok101, BAD);
    let (mut up, mut conn, mut accept) = (None, false, None);
    for l in lines.take_while(|l| !l.is_empty()) {
        let (k, v) = l.split_once(':').ok_or(BAD)?;
        ensure!(!k.eq_ignore_ascii_case("transfer-encoding"), BAD);
        if k.eq_ignore_ascii_case("upgrade") {
            ensure!(up.is_none(), BAD);
            up = Some(v.trim().eq_ignore_ascii_case("websocket"));
        } else if k.eq_ignore_ascii_case("connection") {
            let mut parts = v.split(',');
            conn |= parts.any(|s| s.trim().eq_ignore_ascii_case("upgrade"));
        } else if k.eq_ignore_ascii_case("sec-websocket-accept") {
            ensure!(accept.is_none(), BAD);
            accept = Some(v.trim());
        }
    }
    let digest_in = [key.as_bytes(), b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"].concat();
    let dg = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &digest_in);
    let expect = b64(dg.as_ref());
    ensure!(
        up == Some(true) && conn && accept == Some(expect.as_str()),
        BAD
    );
    if challenge {
        send_frame(&mut tls, 0x1, challenge_frame(tok, 7).as_bytes(), d)?;
    }
    loop {
        remain(d)?;
        let (op, body) = read_frame(&mut tls, d)?;
        match op {
            0x9 => send_frame(&mut tls, 0xA, &body, d)?,
            0xA => {}
            0x8 => {
                let _ = send_frame(&mut tls, 0x8, &[], d);
                return Err(BAD);
            }
            _ => {
                let ev = classify_frame(std::str::from_utf8(&body).map_err(|_| BAD)?);
                if matches!(ev, WsEvent::Hello | WsEvent::AuthFail) {
                    return Ok(ev);
                }
            }
        }
    }
}
