use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rustchat_lite_core::normalize_mm_id;
use rustchat_lite_core::transport_probe::{
    challenge_frame, classify_frame, fetch_me, probe_ws, ProbeError as E, WsEvent,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig as SCfg, ServerConnection, StreamOwned};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TOK: &str = "probe-secret-token-xyz";
const H: &str = "127.0.0.1";
const T: Duration = Duration::from_secs(3);
type Srv = Arc<SCfg>;
fn certs(sans: &[&str]) -> (Srv, Vec<u8>) {
    let (mut p, ck) = (CertificateParams::default(), KeyPair::generate().unwrap());
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = p.self_signed(&ck).unwrap();
    let names = sans.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let lp = CertificateParams::new(names).unwrap();
    let lk = KeyPair::generate().unwrap();
    let leaf = lp.signed_by(&lk, &ca, &ck).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(lk.serialize_der()));
    #[allow(deprecated)]
    let b = SCfg::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()));
    let b = b.with_safe_default_protocol_versions().unwrap();
    let cert = vec![leaf.der().clone()];
    let cfg = b.with_no_client_auth().with_single_cert(cert, key).unwrap();
    (Arc::new(cfg), ca.der().to_vec())
}
fn server(jobs: Vec<Option<(String, bool)>>, sans: &[&str]) -> (u16, Vec<u8>, JoinHandle<()>) {
    let (cfg, ca) = certs(sans);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = thread::spawn(move || {
        'jobs: for job in jobs {
            let (tcp, _) = l.accept().unwrap();
            tcp.set_read_timeout(Some(T)).unwrap();
            tcp.set_write_timeout(Some(T)).unwrap();
            let mut tls = StreamOwned::new(ServerConnection::new(cfg.clone()).unwrap(), tcp);
            while tls.conn.is_handshaking() {
                if tls.conn.complete_io(&mut tls.sock).is_err() {
                    continue 'jobs;
                }
            }
            if let Some((r, drip)) = job {
                let mut b = [0u8; 1024];
                let n = tls.read(&mut b).unwrap();
                let s = String::from_utf8_lossy(&b[..n]).to_lowercase();
                assert_eq!(s.lines().next(), Some("get /api/v4/users/me http/1.1"));
                assert!(s.contains(&format!("authorization: bearer {TOK}\r\n")));
                for c in r.as_bytes().chunks(if drip { 1 } else { r.len() }) {
                    if tls.write_all(c).and_then(|()| tls.flush()).is_err() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(if drip { 50 } else { 0 }));
                }
            }
        }
    });
    (port, ca, h)
}
#[test]
fn pure_frames() {
    let v: Value = serde_json::from_str(&challenge_frame(r#"a"b"#, 7)).unwrap();
    assert_eq!(v["action"], "authentication_challenge");
    assert!(v.get("type").is_none());
    assert_eq!(v["data"]["token"], r#"a"b"#);
    for (s, e) in [
        (r#"{"status":"OK","seq_reply":7}"#, WsEvent::AuthOk(7)),
        (r#"{"status":"OK","seq_reply":"7"}"#, WsEvent::Other),
        (r#"{"status":"FAIL","seq_reply":7}"#, WsEvent::AuthFail),
        (r#"{"event":"hello","seq":0}"#, WsEvent::Hello),
        ("x", WsEvent::Other),
    ] {
        assert_eq!(classify_frame(s), e);
    }
}
#[test]
fn https_strict_and_drip() {
    let uuid = "11111111-2222-4333-8444-555555555555";
    let body = format!(r#"{{"id":"{uuid}","username":"alice"}}"#);
    let good = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let big_head = format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(9000));
    let replies = vec![
        good.clone(),
        "HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n".into(),
        "HTTP/1.1 200 OK\r\nContent-Length: 70000\r\n\r\n".into(),
        "GARBAGE 200 OK\r\nContent-Length: 2\r\n\r\n{}".into(),
        "HTTP/1.1 0200 OK\r\nContent-Length: 2\r\n\r\n{}".into(),
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}".into(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n".into(),
        "HTTP/1.1 200 OK\r\nX-Other: 1\r\n\r\n{}".into(),
        big_head,
    ];
    let n = replies.len();
    let (port, ca, h) = server(
        replies.into_iter().map(|r| Some((r, false))).collect(),
        &[H],
    );
    let res: Vec<_> = (0..n).map(|_| fetch_me((H, port, &ca), TOK, T)).collect();
    h.join().unwrap();
    let u = res[0].as_ref().unwrap();
    assert_eq!(
        (&u.username[..], &u.id[..]),
        ("alice", normalize_mm_id(uuid).unwrap().as_str())
    );
    for r in &res[1..] {
        assert_eq!(r.as_ref().unwrap_err(), &E::InvalidResponse);
    }
    let (dp, dca, dh) = server(vec![Some((good, true))], &[H]);
    let t0 = Instant::now();
    let r = fetch_me((H, dp, &dca), TOK, Duration::from_millis(200));
    assert_eq!(r.unwrap_err(), E::Timeout);
    assert!(t0.elapsed() < Duration::from_millis(600));
    dh.join().unwrap();
}
#[test]
fn tls_rejections_keep_token_secret() {
    let (port, ca, h) = server(vec![None, None, None], &["wronghost.example"]);
    let (_, other_ca) = certs(&[H]);
    for (host, trust) in [(H, &other_ca[..]), (H, &ca[..]), ("localhost", &ca[..])] {
        let err = fetch_me((host, port, trust), TOK, T).unwrap_err();
        assert_eq!(err, E::Transport);
        assert!(!format!("{err:?} {err}").contains(TOK));
    }
    h.join().unwrap();
}
type WsSrv = StreamOwned<ServerConnection, std::net::TcpStream>;
type Job = Box<dyn FnOnce(&mut WsSrv) + Send>;
const ACC: &str = "Sec-WebSocket-Accept";
fn ws_head(tls: &mut WsSrv) -> String {
    let mut b = [0u8; 1024];
    let n = tls.read(&mut b).unwrap();
    String::from_utf8(b[..n].to_vec()).unwrap()
}
fn b64(d: &[u8]) -> String {
    const A: &[u8; 65] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
    let enc = |c: &[u8]| {
        let n = u32::from_be_bytes([0, c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)]);
        let (p, a) = (c.len() * 6, [18, 12, 6, 0]);
        a.map(|sh| A[[((n >> sh) & 63) as usize, 64][usize::from(p < 18 - sh)]] as char)
    };
    d.chunks(3).flat_map(enc).collect()
}
fn ws_101(req: &str) -> String {
    let tail = req.split("Sec-WebSocket-Key:").nth(1).unwrap_or("");
    let key = tail.lines().next().unwrap_or("").trim();
    let v = [key.as_bytes(), b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"].concat();
    let dg = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &v);
    format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{ACC}: {}\r\n\r\n", b64(dg.as_ref()))
}
fn ws_send(tls: &mut WsSrv, op: u8, data: &[u8]) {
    let (n, e) = (data.len(), (1 - usize::from(data.len() >= 126)) * 2);
    let mut f = vec![0x80 | op, n.min(126) as u8];
    f.extend_from_slice(&(n as u16).to_be_bytes()[e..]);
    f.extend_from_slice(data);
    tls.write_all(&f).and_then(|()| tls.flush()).unwrap();
}
fn cli_read(tls: &mut WsSrv) -> (u8, Vec<u8>) {
    let mut h = [0u8; 2];
    tls.read_exact(&mut h).unwrap();
    assert!(h[1] & 0x80 != 0 && h[1] & 0x7f != 127);
    let ext = usize::from(h[1] & 0x7f == 126) * 2;
    let mut lb = [0u8; 2];
    tls.read_exact(&mut lb[2 - ext..]).unwrap();
    let n = usize::from(u16::from_be_bytes(lb)) + usize::from(h[1] & 0x7f) * ((2 - ext) / 2);
    let (mut m, mut p) = ([0u8; 4], vec![0u8; n]);
    tls.read_exact(&mut m).unwrap();
    tls.read_exact(&mut p).unwrap();
    (0..p.len()).for_each(|i| p[i] ^= m[i % 4]);
    (h[0] & 0x0f, p)
}
fn rej_job(code: u8, tail: Vec<u8>) -> Job {
    Box::new(move |tls: &mut WsSrv| {
        let b = ws_101(&ws_head(tls));
        let r = match code {
            1 => b.replace("HTTP/1.1 101", "HTTP/1.1 401"),
            2 => b.replace(ACC, "Sec-WebSocket-Accept: wrong"),
            3 => b.replace(ACC, "sec-websocket-accept:x\r\nSec-WebSocket-Accept"),
            4 => b.replace("Upgrade: ", "Upgrade: bogus\r\nUpgrade: "),
            5 => b.replace("Upgrade: websocket", "Upgrade: bogus"),
            _ => b,
        };
        tls.write_all(&[r.as_bytes(), &tail].concat()).ok();
        if code == 0 {
            cli_read(tls); // drain client challenge so close sends FIN, not RST on unread bytes
        } else if code == 6 {
            cli_read(tls);
            assert_eq!(cli_read(tls).0, 0x8);
        }
        thread::sleep(Duration::from_millis(u64::from(code == 7) * 350));
    })
}
fn wss_server(jobs: Vec<Job>) -> (u16, Vec<u8>, JoinHandle<()>) {
    let (cfg, ca) = certs(&[H]);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = thread::spawn(move || {
        for job in jobs {
            let (tcp, _) = l.accept().unwrap();
            tcp.set_read_timeout(Some(T)).unwrap();
            tcp.set_write_timeout(Some(T)).unwrap();
            let sc = ServerConnection::new(cfg.clone()).unwrap();
            job(&mut StreamOwned::new(sc, tcp));
        }
    });
    (port, ca, h)
}
#[test]
fn ws_auth_modes_and_ping_pong() {
    let lt = "t".repeat(150);
    let chal = |tok: String, padded: bool| -> Job {
        Box::new(move |tls| {
            let req = ws_head(tls);
            assert!(!req.to_lowercase().contains("authorization:"));
            tls.write_all(ws_101(&req).as_bytes()).unwrap();
            let (op, p) = cli_read(tls);
            let v: Value = serde_json::from_slice(&p).unwrap();
            assert_eq!((op, v["seq"].as_u64()), (1, Some(7)));
            assert_eq!(v["action"], "authentication_challenge");
            assert_eq!(v["data"]["token"], tok);
            ws_send(tls, 0x9, b"hi");
            assert_eq!(cli_read(tls), (0xA, b"hi".to_vec()));
            let long = format!("{{\"event\":\"hello\",\"pad\":\"{}\"}}", "a".repeat(130));
            ws_send(tls, 0x1, br#"{"status":"OK","seq_reply":7}"#);
            let short = br#"{"event":"hello","seq":0}"# as &[u8];
            ws_send(tls, 0x1, [short, long.as_bytes()][usize::from(padded)]);
        })
    };
    let jobs: Vec<Job> = vec![
        Box::new(|tls| {
            let req = ws_head(tls);
            let low = req.to_lowercase();
            assert_eq!(req.lines().next(), Some("GET /api/v4/websocket HTTP/1.1"));
            assert!(low.contains(&format!("authorization: bearer {TOK}\r\n")));
            let r = ws_101(&req).replacen(ACC, "sec-websocket-accept", 1);
            tls.write_all(r.as_bytes()).unwrap();
            ws_send(tls, 0x1, br#"{"event":"hello","seq":0}"#);
        }),
        chal(TOK.to_owned(), false),
        chal(lt.clone(), true),
        Box::new(|tls| {
            let req = ws_head(tls);
            tls.write_all(ws_101(&req).as_bytes()).unwrap();
            cli_read(tls);
            ws_send(tls, 0x1, br#"{"status":"FAIL","seq_reply":7}"#);
        }),
    ];
    let (port, ca, h) = wss_server(jobs);
    assert_eq!(probe_ws((H, port, &ca), TOK, false, T), Ok(WsEvent::Hello));
    assert_eq!(probe_ws((H, port, &ca), TOK, true, T), Ok(WsEvent::Hello));
    assert_eq!(probe_ws((H, port, &ca), &lt, true, T), Ok(WsEvent::Hello));
    let af = probe_ws((H, port, &ca), TOK, true, T);
    assert_eq!(af, Ok(WsEvent::AuthFail));
    h.join().unwrap();
}
#[test]
fn ws_rejections_and_stall() {
    let mut jobs: Vec<Job> = (1..=5).map(|c| rej_job(c, vec![])).collect();
    let cases = vec![
        (0, b"\x81\x88\x01\x02\x03\x04abcd".to_vec()),
        (0, b"\xc1\x02aa".to_vec()),
        (0, b"\x01\x02aa".to_vec()),
        (0, b"\x82\x19{\"event\":\"hello\",\"seq\":0}".to_vec()),
        (0, b"\x81\x7e\0\x02aa".to_vec()),
        (0, b"\x81\x7f\0\0\0\0\0\0\0~aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec()),
        (0, b"\x81\x7f\0\0\0\0\0\x01\x11\x70".to_vec()),
        (0, b"\x89~\0~aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec()),
        (6, b"\x88\0".to_vec()),
        (7, b"\x81".to_vec()),
    ];
    cases
        .into_iter()
        .for_each(|(c, t)| jobs.push(rej_job(c, t)));
    let n = jobs.len();
    let (port, ca, h) = wss_server(jobs);
    for i in 0..n - 1 {
        let err = probe_ws((H, port, &ca), TOK, true, Duration::from_millis(800)).unwrap_err();
        assert_eq!(err, E::InvalidResponse, "case {i}");
        assert!(!format!("{err:?} {err}").contains(TOK));
    }
    let t0 = Instant::now();
    let err = probe_ws((H, port, &ca), TOK, true, Duration::from_millis(200)).unwrap_err();
    assert_eq!(err, E::Timeout);
    assert!(t0.elapsed() < Duration::from_millis(600));
    h.join().unwrap();
}
