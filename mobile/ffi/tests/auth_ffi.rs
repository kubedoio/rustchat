use rustchat_lite_ffi::auth_ffi::*;
use rustchat_lite_ffi::FfiError::{InputTooLarge, InvalidInput, InvalidJson};
use std::str;

const CODE: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
const VER: &str = "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVV";
const STATE: &str = "SSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSS";

#[test]
fn password_and_sso_exchange_bodies() {
    let pw = |l: &str, p: &str| auth_password_login_body(l.into(), p.into());
    assert_eq!(
        str::from_utf8(&pw(" alice ", "p@ss\"word\\").unwrap()).unwrap(),
        r#"{"login_id":"alice","password":"p@ss\"word\\"}"#
    );
    for (l, p, e) in [
        ("", "pw", InvalidInput),
        ("a\nb", "pw", InvalidInput),
        ("alice", "pw\0", InvalidInput),
    ] {
        assert_eq!(pw(l, p), Err(e));
    }
    assert_eq!(pw(&"x".repeat(129), "pw"), Err(InputTooLarge));
    assert_eq!(pw("alice", &"x".repeat(65_537)), Err(InputTooLarge));
    let s = String::from_utf8(pw("alice", " pw ").unwrap()).unwrap();
    assert!(s.contains(r#""password":" pw ""#));

    let sso = |c: &str, v: &str, s: &str| auth_sso_exchange_body(c.into(), v.into(), s.into());
    let body = sso(CODE, VER, STATE).unwrap();
    let want = format!(r#"{{"login_code":"{CODE}","code_verifier":"{VER}","state":"{STATE}"}}"#);
    assert_eq!(str::from_utf8(&body).unwrap(), want);
    assert_eq!(sso("bad code", VER, STATE), Err(InvalidInput));
}

#[test]
fn login_token_header_validation() {
    let hdr = |s: &str| auth_login_token_from_header(s.into());
    assert_eq!(hdr("eyJabc.def.ghi").unwrap(), "eyJabc.def.ghi");
    assert_eq!(hdr("  eyJabc.def.ghi \r\n").unwrap(), "eyJabc.def.ghi");
    for bad in [
        "",
        "   ",
        "Bearer xyz",
        "Bearer xyz\r",
        "tok\nen",
        "tok\ten",
    ] {
        assert_eq!(hdr(bad), Err(InvalidInput), "{bad:?}");
    }
    assert_eq!(hdr(&"t".repeat(4097)), Err(InputTooLarge));
    assert_eq!(hdr(&"t".repeat(4096)).unwrap().len(), 4096);
}

#[test]
fn sso_token_response_parsing_and_redaction() {
    let sso = |b: &[u8]| auth_sso_token_from_response(b.to_vec());
    assert_eq!(
        sso(br#"{"token":"tok_abc-123","csrf":""}"#).unwrap(),
        "tok_abc-123"
    );
    for (raw, e) in [
        (&br#"{"token":""}"#[..], InvalidInput),
        (br#"{}"#, InvalidJson),
        (b"{broken", InvalidJson),
        (b"", InvalidInput),
    ] {
        assert_eq!(sso(raw), Err(e));
    }
    assert_eq!(sso(&[b' '; 65_537]), Err(InputTooLarge));
    let err = sso(br#"{"token":"MARKER_SECRET_TOKEN bad"}"#).unwrap_err();
    assert_eq!(err, InvalidInput);
    assert!(!format!("{err:?}").contains("MARKER_SECRET_TOKEN"));
}

#[test]
fn mobile_oauth_login_path_and_redirect_url() {
    let path = auth_mobile_oauth_login_path("oidc".into(), STATE.into(), "A".repeat(43)).unwrap();
    let want = format!(
        "/api/v1/oauth2/oidc/login?mobile=true&state={STATE}&code_challenge={}&code_challenge_method=S256&redirect_to=mmauth%3A%2F%2Fcallback",
        "A".repeat(43)
    );
    assert_eq!(path, want);
    let p = |c: &str, pk: &str| auth_mobile_oauth_login_path(pk.into(), STATE.into(), c.into());
    let r = p(&"B".repeat(43), "oidc").unwrap();
    assert!(r.contains(&"B".repeat(43)));
    assert_eq!(p(&"B".repeat(43), &"p".repeat(65)), Err(InputTooLarge));
    for bad in ["../x", "a?b", ""] {
        let r = auth_mobile_oauth_login_path(bad.into(), STATE.into(), "A".repeat(43));
        assert_eq!(r, Err(InvalidInput));
    }
    assert_eq!(auth_mobile_redirect_url(), "mmauth://callback");
}

#[test]
fn mobile_oauth_callback_parsing() {
    const ORIG: &str = "https://chat.example.com";
    let cb = |u: &str, o: &str, i: bool| auth_parse_mobile_oauth_callback(u.into(), o.into(), i);
    let url = |x: &str, s: &str| format!("mmauth://callback?login_code={CODE}&srv={s}{x}");
    let with_legacy = url(&format!("&code={CODE}"), "https%3A%2F%2Fchat.example.com");
    let plain = url(&format!("&code={CODE}"), ORIG);
    for u in [with_legacy, plain] {
        assert_eq!(cb(&u, ORIG, false).unwrap(), CODE);
    }
    assert_eq!(cb(&"u".repeat(8193), ORIG, false), Err(InputTooLarge));
    for u in [
        url("", "https://evil.example.com"),
        url("&token=abc", ORIG),
        url("", "https%3A%2F%ZZ2Fchat.example.com"),
    ] {
        assert_eq!(cb(&u, ORIG, false), Err(InvalidInput));
    }
    assert_eq!(
        cb(&url("", "http://10.0.2.2"), "http://10.0.2.2", false),
        Err(InvalidInput)
    );
    assert_eq!(
        cb(&url("", "http://10.0.2.2"), "http://10.0.2.2", true).unwrap(),
        CODE
    );
}

#[test]
fn pkce_triple_check() {
    let pkce = |s: &str, v: &str, c: &str| auth_pkce_valid(s.into(), v.into(), c.into());
    assert!(pkce(STATE, VER, &"A".repeat(43)));
    assert!(pkce(STATE, &"V".repeat(128), &"A".repeat(43)));
    for (s, v, c) in [
        ("S".repeat(42), VER.into(), "A".repeat(43)),
        ("S".repeat(44), VER.into(), "A".repeat(43)),
        (STATE.into(), "V".repeat(42), "A".repeat(43)),
        (STATE.into(), format!("{}+", &VER[..42]), "A".repeat(43)),
        (STATE.into(), format!("{}/", &VER[..42]), "A".repeat(43)),
        (STATE.into(), VER.into(), format!("{}=", "A".repeat(42))),
    ] {
        assert!(!pkce(&s, &v, &c));
    }
}
