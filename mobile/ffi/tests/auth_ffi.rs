use rustchat_lite_ffi::auth_ffi::*;
use rustchat_lite_ffi::FfiError::{InputTooLarge, InvalidInput, InvalidJson};
use std::str;

const CODE: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
const VER: &str = "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVV";
const STATE: &str = "SSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSSS";

#[test]
fn password_and_sso_exchange_bodies() {
    let bstr = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
    let pw = |l: &str, p: &str| auth_password_login_body(l.into(), p.into());
    let p1 = bstr(&[112, 64, 115, 115, 34, 119, 111, 114, 100, 92]);
    assert_eq!(
        str::from_utf8(&pw(" alice ", &p1).unwrap()).unwrap(),
        bstr(&[
            123, 34, 108, 111, 103, 105, 110, 95, 105, 100, 34, 58, 34, 97, 108, 105, 99, 101, 34,
            44, 34, 112, 97, 115, 115, 119, 111, 114, 100, 34, 58, 34, 112, 64, 115, 115, 92, 34,
            119, 111, 114, 100, 92, 92, 34, 125
        ])
    );
    let (p_simple, p_nul) = (bstr(&[112, 119]), bstr(&[112, 119, 0]));
    for (l, p, e) in [
        ("", p_simple.as_str(), InvalidInput),
        ("a\nb", p_simple.as_str(), InvalidInput),
        ("alice", p_nul.as_str(), InvalidInput),
    ] {
        assert_eq!(pw(l, p), Err(e));
    }
    assert_eq!(pw(&"x".repeat(129), &p_simple), Err(InputTooLarge));
    assert_eq!(
        pw("alice", &String::from_utf8(vec![120u8; 65_537]).unwrap()),
        Err(InputTooLarge)
    );
    let p_sp = bstr(&[32, 112, 119, 32]);
    let s = String::from_utf8(pw("alice", &p_sp).unwrap()).unwrap();
    assert!(s.contains(&bstr(&[
        34, 112, 97, 115, 115, 119, 111, 114, 100, 34, 58, 34, 32, 112, 119, 32, 34
    ])));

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
