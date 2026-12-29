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
