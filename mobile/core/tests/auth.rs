use rustchat_lite_core::auth::*;
use rustchat_lite_core::session::ServerOrigin;
use rustchat_lite_core::CoreError;
use serde_json::Value;
const S43: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopq";
const C43: &str = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";
const CODE: &str = "AbC-012_xyz~.9";
const SRV: &str = "https%3A%2F%2Fchat.example.com";
const MARKER: &str = "secret-jwt-marker-999";
#[rustfmt::skip]
mod h {
    use super::*;
    pub fn pwstr(b: &[u8]) -> String { String::from_utf8(b.to_vec()).unwrap() }
    pub fn exp() -> ServerOrigin { ServerOrigin::parse("https://chat.example.com", false).unwrap() }
    pub fn cb(q: &str) -> String { format!("mmauth://callback?{q}") }
    pub fn good() -> String { cb(&format!("login_code={CODE}&code={CODE}&srv={SRV}")) }
    pub fn cbp(u: &str, local: bool) -> Result<MobileOAuthCallback, CoreError> { parse_mobile_oauth_callback(u, &exp(), local) }
    pub fn cok(u: &str) -> bool { cbp(u, true).is_ok() }
    pub fn pw_ok(l: &str, p: &str) -> bool { build_password_login_body(l, p).is_ok() } pub fn pw_eq(p: &str, want: &str) -> bool { serde_json::from_slice::<Value>(&build_password_login_body("u", p).unwrap()).unwrap()["password"] == want }
    pub fn pw_large(l: &str, p: &str) -> bool { matches!(build_password_login_body(l, p), Err(CoreError::InputTooLarge { .. })) }
    pub fn tok_large(s: &str) -> bool { matches!(SecretToken::from_header_value(s), Err(CoreError::InputTooLarge { .. })) }
    pub fn path_ok(p: &str, s: &str, c: &str) -> bool { build_mobile_oauth_login_path(p, s, c).is_ok() }
    pub fn code_ok(c: &str) -> bool { cbp(&cb(&format!("login_code={c}&srv={SRV}")), true).is_ok() }
    pub fn cb_large(n: usize) -> bool { matches!(cbp(&cb(&format!("login_code={}&srv={SRV}", "a".repeat(n))), false), Err(CoreError::InputTooLarge { .. })) }
    pub fn too_large<T>(r: Result<T, CoreError>) -> bool { matches!(r, Err(CoreError::InputTooLarge { .. })) }
}
use h::*;
#[test]
fn password_and_sso_bodies() {
    let pw = pwstr(&[
        0x70, 0x40, 0x73, 0x73, 0x22, 0x77, 0x6f, 0x72, 0x64, 0x5c, 0x3c, 0x73, 0x63, 0x72, 0x69,
        0x70, 0x74, 0x3e, 0x22, 0xf0, 0x9f, 0xa6, 0x80,
    ]);
    let body = build_password_login_body("  alice@example.com\t", &pw).unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["login_id"], "alice@example.com");
    let p_sp = pwstr(&[32, 32, 112, 119, 32, 32]);
    assert!(v["password"] == pw && pw_eq(&p_sp, &p_sp));
    assert_eq!(v.as_object().unwrap().len(), 2);
    let (p1, p_nul) = (pwstr(&[0x70]), pwstr(&[0x61, 0x00, 0x62]));
    #[rustfmt::skip] let _ = [("", p1.as_str()), ("   ", p1.as_str()), ("a\nb", p1.as_str()), ("a\0b", p1.as_str()), ("a\tb", p1.as_str()), ("u", ""), ("u", p_nul.as_str())].map(|(l, p)| assert!(!pw_ok(l, p)));
    let p_64k = String::from_utf8(vec![0x70; 65_536]).unwrap();
    assert!(pw_ok(&"a".repeat(128), &p_64k));
    assert!(pw_large(&"a".repeat(129), &p1));
    assert!(pw_large(
        "u",
        &String::from_utf8(vec![0x70; 65_537]).unwrap()
    ));
    let e = build_password_login_body(MARKER, &format!("{MARKER}{}", p_64k)).unwrap_err();
    assert!(!format!("{e}{e:?}").contains(MARKER));
    let body = build_sso_exchange_body(CODE, S43, S43).unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_object().unwrap().len(), 3);
    assert_eq!(v["login_code"], CODE);
    assert_eq!(v["code_verifier"], S43);
    assert_eq!(v["state"], S43);
    #[rustfmt::skip] let _ = [("", S43, S43), ("a b", S43, S43), ("a&b", S43, S43), (CODE, "short", S43), (CODE, S43, "short"), (CODE, S43, "")].map(|(c, ver, st)| assert!(build_sso_exchange_body(c, ver, st).is_err()));
}
#[test]
fn tokens_redaction_and_bounds() {
    let t = SecretToken::from_header_value(&format!("  {MARKER}\r\n")).unwrap();
    assert_eq!(t.expose_secret(), MARKER);
    assert_eq!(format!("{t:?}"), "SecretToken(<redacted>)");
    #[rustfmt::skip] let _ = ["", "   ", "a b", "a\u{7f}b", "tök", "a\nb"].map(|s| assert!(SecretToken::from_header_value(s).is_err()));
    #[rustfmt::skip] let _ = [format!("Bearer {MARKER}"), format!("Token {MARKER}")].map(|s| { let e = SecretToken::from_header_value(&s).unwrap_err(); assert!(!format!("{e}{e:?}").contains(MARKER)); });
    assert!(
        SecretToken::from_header_value(&"a".repeat(4096)).is_ok()
            && SecretToken::from_header_value("a~b").is_ok()
    );
    assert!(tok_large(&"a".repeat(4097)));
    let t = sso_token_from_json(format!(r#"{{"token":"{MARKER}","csrf":""}}"#).as_bytes()).unwrap();
    assert_eq!(t.expose_secret(), MARKER);
    assert_eq!(format!("{t:?}"), "SecretToken(<redacted>)");
    #[rustfmt::skip] let _ = [r#"{}"#, r#"{"token":""}"#, r#"{"token":"a b"}"#, r#"{"token":123}"#, "bad", ""].map(|s| assert!(sso_token_from_json(s.as_bytes()).is_err()));
    assert!(too_large(sso_token_from_json(&vec![b' '; 65_537])));
}
#[test]
fn pkce_and_login_path() {
    #[rustfmt::skip] let _ = [(0, false, false), (42, false, false), (43, true, true), (44, false, true), (128, false, true), (129, false, false)].map(|(n, st, ver)| { assert_eq!(validate_pkce_state(&"A".repeat(n)).is_ok(), st); assert_eq!(validate_pkce_challenge(&"A".repeat(n)).is_ok(), st); assert_eq!(validate_pkce_verifier(&"a".repeat(n)).is_ok(), ver); });
    #[rustfmt::skip] let _ = ["+", "/", "=", " ", "\n", "."].map(|ch| { let s = format!("{}{ch}", &S43[..42]); assert!(validate_pkce_state(&s).is_err() && validate_pkce_verifier(&s).is_err()); });
    #[rustfmt::skip] let _ = ["-_".repeat(22)[..43].to_owned()].map(|b| assert!(validate_pkce_state(&b).is_ok() && validate_pkce_challenge(&b).is_ok() && validate_pkce_verifier(&b).is_ok()));
    assert_eq!(MOBILE_OAUTH_REDIRECT_URL, "mmauth://callback");
    let got = build_mobile_oauth_login_path("google", S43, C43).unwrap();
    let want = format!("/api/v1/oauth2/google/login?mobile=true&state={S43}&code_challenge={C43}&code_challenge_method=S256&redirect_to=mmauth%3A%2F%2Fcallback");
    assert_eq!(got, want);
    #[rustfmt::skip] let _ = ["Keycloak-1_X".to_owned(), "a".repeat(64)].map(|pk| assert!(path_ok(&pk, S43, C43)));
    assert!(too_large(build_mobile_oauth_login_path(
        &"a".repeat(65),
        S43,
        C43
    )));
    #[rustfmt::skip] let _ = ["", "../a", "a/b", "a?b", "a#b", "a&b", "a%b", "a b", "a.b", "é", "a@b"].map(|pk| assert!(!path_ok(pk, S43, C43)));
    #[rustfmt::skip] let _ = [("google", "short", C43), ("google", S43, "short"), ("google", "", C43)].map(|(p, s, c)| assert!(!path_ok(p, s, c)));
}
#[test]
fn callback_positive_and_local_origins() {
    #[rustfmt::skip]
    let good_q = [format!("login_code={CODE}&code={CODE}&srv={SRV}"), format!("srv=https://chat.example.com&code={CODE}&login_code={CODE}"), format!("login_code={CODE}&srv={SRV}"), format!("login_code={CODE}&srv={SRV}&_a.0-b=ok"), format!("login_code={CODE}&srv=https%3a%2f%2fchat.example.com")];
    #[rustfmt::skip] let _ = good_q.map(|q| { let c = cbp(&cb(&q), false).unwrap(); assert_eq!(c.login_code, CODE); assert!(!format!("{c:?}").contains(CODE)); assert_eq!(c.into_code(), CODE); });
    assert!(cbp(&good().replace("mmauth://", "MMAUTH://"), false).is_ok());
    assert!(code_ok(&"a".repeat(512)));
    assert!(!code_ok(&"a".repeat(513)));
    assert!(cb_large(513));
    let local = ServerOrigin::parse("http://127.0.0.1:18065", true).unwrap();
    let u = "mmauth://callback?login_code=abc&srv=http%3A%2F%2F127.0.0.1%3A18065";
    assert!(parse_mobile_oauth_callback(u, &local, false).is_err());
    assert!(parse_mobile_oauth_callback(u, &local, true).is_ok());
    let v6 = ServerOrigin::parse("http://[::1]:18065", true).unwrap();
    let u6 = "mmauth://callback?login_code=abc&srv=http%3A%2F%2F%5B%3A%3A1%5D%3A18065";
    assert!(parse_mobile_oauth_callback(u6, &v6, true).is_ok());
}
#[test]
fn callback_attack_table() {
    assert_eq!(cbp("", false).unwrap_err(), CoreError::EmptyInput);
    assert!(too_large(cbp(&"m".repeat(8193), false)));
    let base = good();
    #[rustfmt::skip] let _ = ["http://callback?login_code=a", "mmauth.evil://callback?login_code=a", "mmauth://evil/callback?login_code=a", "mmauth://callback.evil?login_code=a", "mmauth://callback:443?login_code=a", "mmauth://user@callback?login_code=a", "mmauth://callback/path?login_code=a", "mmauth://callback/?login_code=a", "mmauth://callback?login_code=a#frag", "mmauth://callback?login_code=a b", "mmauth://callback?login_code=a\\b", "mmauth://callback?login_code=a\n", "mmauth://callback", "mmauth://callback?login_code=a&&srv=x", "mmauth:callback?login_code=a", "mmauth://callback/?login_code=abc&srv=https%3A%2F%2Fchat.example.com", "mmauth.evil://callback?login_code=abc&srv=https%3A%2F%2Fchat.example.com", "https://callback?login_code=abc&srv=https%3A%2F%2Fchat.example.com", "mmauth://callback?login_code=abc&srv=https%3A%2F%2Fchat.example.com#frag", "mmauth://callback?login_code=abc&srv=https%3A%2F%2Fchat.example.com&extra=1#frag"].map(|u| assert!(!cok(u), "{u}"));
    #[rustfmt::skip] let _ = ["&login_code=dup", "&srv=other", "&extra=1&extra=2", "&TOKEN=x", "&Access_Token=x", "&id_token=x", "&jwt=x", "&authorization=x", "&login%5Fcode=dup", "&bad%20key=1", "&9bad=1", "&novalue", "&a=b=c", "#f", "&code=othercode", "&key%00=1", "&extra=%00", "&-bad=1"].map(|sfx| assert!(!cok(&format!("{base}{sfx}")), "{sfx}"));
    #[rustfmt::skip] let _ = ["code=abc&srv=https%3A%2F%2Fchat.example.com", "login_code=abc", "login_code=abc&srv=", "login_code=%20&srv=x", "login_code=a%26b&srv=x", "login_code=a%3Db&srv=x", "login_code=a%2Fb&srv=x", "login_code=%FF&srv=x", "login_code=%00&srv=x", "login_code=%&srv=x", "login_code=%2&srv=x", "login_code=%GG&srv=x", "login_code=a+b&srv=x", "login_code=abc&srv=https%3A%2F%2Fother.example.com", "login_code=abc&srv=https%3A%2F%2Fchat.example.com%3A8443", "login_code=abc&srv=http%3A%2F%2Fchat.example.com", "login_code=abc&srv=http%3A%2F%2F127.0.0.1%3A18065", "login_code=aaa&code=bbb&srv=https%3A%2F%2Fchat.example.com", "login_code=abc&%6cogin_code=abc&srv=https%3A%2F%2Fchat.example.com", "login_code=ab%25cd&srv=https%3A%2F%2Fchat.example.com"].map(|q| assert!(!cok(&cb(q)), "{q}"));
}
#[test]
fn seeded_lcg_fuzz_no_panic_and_non_vacuous() {
    let (mut s, mut oks, mut errs) = (0x9e37_79b9_7f4a_7c15u64, 0usize, 0usize);
    #[rustfmt::skip] let mut next = || { s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); s };
    let (seed, alphabet) = (good(), b"%&=/?#:aAzZ019-_+~.%\\ ");
    for i in 0..12_000 {
        #[rustfmt::skip] let mut b: Vec<u8> = if i % 3 == 0 { (0..(next() % 128) as usize).map(|_| alphabet[(next() as usize) % alphabet.len()]).collect() } else { seed.as_bytes().to_vec() };
        #[rustfmt::skip] let _ = (0..(next() % 4)).map(|_| { let pos = (next() as usize) % (b.len() + 1); let byte = alphabet[(next() as usize) % alphabet.len()]; if pos < b.len() { b[pos] = byte; } else { b.push(byte); } });
        if i % 5 == 0 {
            b.truncate((next() as usize) % (b.len() + 1));
        }
        #[rustfmt::skip] let input = if i % 16 == 0 { format!("{seed}&extra={i}") } else { String::from_utf8_lossy(&b).into_owned() };
        let ok = cbp(&input, false).is_ok();
        oks += usize::from(ok);
        errs += usize::from(!ok);
        #[rustfmt::skip] let raw: Vec<u8> = (0..(next() % 64) as usize).map(|_| (next() & 0xff) as u8).collect();
        #[rustfmt::skip] let _ = std::str::from_utf8(&raw).ok().map(|t| cbp(t, false));
    }
    assert!(oks >= 500 && errs >= 5_000, "oks={oks} errs={errs}");
}
