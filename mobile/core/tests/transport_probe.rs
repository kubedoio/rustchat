use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rustchat_lite_core::normalize_mm_id;
use rustchat_lite_core::transport_probe::{
    challenge_frame, classify_frame, fetch_me, ProbeError as E, WsEvent,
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
