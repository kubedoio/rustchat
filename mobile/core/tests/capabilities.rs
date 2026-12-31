#[rustfmt::skip]
use rustchat_lite_core::capabilities::{classify_status as cs, client_config_request_path, ApiErrorKind as K, ApiFailure, CapabilityError, ClientCapabilities as Caps};
use rustchat_lite_core::{CoreError, MAX_JSON_BYTES};
use serde_json::{json, Value};
const MARK: &str = "SECRETMARKER123";
const BASE: &str = r#"{"Version":"9.5.0","SAML":"true","LDAP":"true","LDAPGroups":"true","MFA":"true","Compliance":"true","Elasticsearch":"true","DataRetention":"true","Plugins":"true","OAuthApps":"true","SharedChannels":"true","RemoteCluster":"true","OpenId":"true","GoogleOAuth":"true","Office365OAuth":"true","CallsPlugin":"true","UnknownExtra":"ignored","AboutLink":"https://example.test"}"#;
#[rustfmt::skip]
fn caps(v: &Value) -> Result<Caps, CapabilityError> { Caps::from_json(&serde_json::to_vec(v).unwrap()) }

#[test]
fn capabilities_fail_closed_and_version_bound() {
    assert!(client_config_request_path() == "/api/v4/config/client?format=old");
    let c = Caps::from_json(BASE.as_bytes()).unwrap();
    assert_eq!(c.mm_version(), "9.5.0");
    assert!(c.oidc_enabled() && c.google_oauth_enabled() && c.office365_oauth_enabled());
    let denied = "saml|ldap|mfa|plugins|compliance|data_retention|elasticsearch|shared_channels|remote_cluster|oauth_apps|calls|post_search|bogus";
    assert!(denied.split('|').all(|k| !c.feature_enabled(k)));
    let oauth = ["oidc", "google_oauth", "office365_oauth"];
    assert!(oauth.iter().all(|k| c.feature_enabled(k)));
    assert!(!c.post_search_negotiated());
    assert!(!c.native_push_profile_enabled());
    assert!(!c.feature_enabled("NativePushProfile"));
    let mut v: Value = serde_json::from_str(BASE).unwrap();
    for (val, want) in [
        (json!("true"), true),
        (json!("false"), false),
        (json!(true), false),
        (json!("True"), false),
        (Value::Null, false),
    ] {
        v["NativePushProfile"] = val;
        assert_eq!(caps(&v).unwrap().native_push_profile_enabled(), want);
        assert!(!caps(&v).unwrap().feature_enabled("NativePushProfile"));
    }
    v.as_object_mut().unwrap().remove("NativePushProfile");
    assert!(!caps(&v).unwrap().native_push_profile_enabled());
    let mut v: Value = serde_json::from_str(BASE).unwrap();
    v.as_object_mut().unwrap().remove("OpenId");
    assert!(!caps(&v).unwrap().oidc_enabled());
    for val in [json!(true), json!("True"), json!("false"), Value::Null] {
        v["OpenId"] = val;
        assert!(!caps(&v).unwrap().oidc_enabled());
    }
    v["OpenId"] = json!("true");
    assert!(caps(&v).unwrap().oidc_enabled());
    for bad in "9.4.0|9.4.99|0.0.0|junk|9.5|9.5.0-rc1|+9.5.0|9.5.0.1|".split('|') {
        v["Version"] = json!(bad);
        assert_eq!(caps(&v), Err(CapabilityError::IncompatibleVersion));
    }
    v.as_object_mut().unwrap().remove("Version");
    assert_eq!(caps(&v), Err(CapabilityError::IncompatibleVersion));
    v["Version"] = json!("9.5.1");
    assert_eq!(caps(&v).unwrap().mm_version(), "9.5.1");
    assert!(Caps::from_json(b"{").is_err());
    assert!(Caps::from_json(b"") == Err(CapabilityError::Core(CoreError::EmptyInput)));
    let mut exact = String::from(BASE);
    exact.push_str(&" ".repeat(MAX_JSON_BYTES - exact.len()));
    assert_eq!(exact.len(), MAX_JSON_BYTES);
    assert!(Caps::from_json(exact.as_bytes()).is_ok());
    exact.push(' ');
    assert!(Caps::from_json(exact.as_bytes()).is_err());
}
#[test]
fn classify_status_matrix_retry_after_and_non_leakage() {
    assert!(cs(200, None, Some("1"), b"{}").is_ok() && cs(299, None, None, b"").is_ok());
    #[rustfmt::skip]
    let cases = [
        (301, K::MalformedResponse, false), (302, K::MalformedResponse, false), (307, K::MalformedResponse, false), (308, K::MalformedResponse, false),
        (400, K::InvalidRequest, false), (401, K::Unauthorized, false), (403, K::Forbidden, false), (404, K::NotFound, false),
        (409, K::Conflict, false), (422, K::InvalidRequest, false), (418, K::MalformedResponse, false), (429, K::RateLimited, true),
        (500, K::Server, true), (502, K::Server, true), (503, K::Server, true), (501, K::Unsupported, false),
    ];
    let body = format!(r#"{{"id":"{MARK}","message":"{MARK}","detailed_error":"{MARK}"}}"#);
    for (status, kind, retryable) in cases {
        let e = cs(status, None, Some("1"), body.as_bytes()).unwrap_err();
        assert!(e.kind == kind && e.status == Some(status) && e.is_retryable() == retryable);
        assert_eq!(e.error_id.as_deref(), Some(MARK));
        assert!(!format!("{e:?}").contains(MARK) && !e.to_string().contains(MARK));
    }
    assert!(cs(200, None, Some("unsupported"), b"").unwrap_err().kind == K::Unsupported);
    assert!(cs(400, None, Some("x, Unsupported"), b"").unwrap_err().kind == K::Unsupported);
    assert!(cs(200, None, Some("not-unsupported"), b"").is_ok());
    assert!(cs(200, None, Some("unsupported-v2"), b"").is_ok());
    assert_eq!(cs(501, None, None, b"{}").unwrap_err().kind, K::Unsupported);
    #[rustfmt::skip]
    let retries = [
        (Some("5"), Some(5_000)), (Some("60"), Some(60_000)), (Some("0"), Some(0)), (Some(" 60 "), Some(60_000)),
        (Some("61"), None), (Some("-1"), None), (Some("abc"), None), (Some("1.5"), None), (Some(""), None),
        (Some("18446744073709552"), None), (Some("18446744073709551615"), None),
        (Some("999999999999999999999"), None), (None, None),
    ];
    assert!(retries
        .iter()
        .all(|(h, e)| cs(429, *h, None, b"{}").unwrap_err().retry_after_ms == *e));
    #[rustfmt::skip]
    let bad_ids = [format!(r#"{{"id":"{}"}}"#, "a".repeat(129)), r#"{"id":"bad/id x"}"#.to_owned(), r#"{"id":""}"#.to_owned()];
    assert!(bad_ids.iter().all(|b| cs(400, None, None, b.as_bytes())
        .unwrap_err()
        .error_id
        .is_none()));
    let b128 = format!(r#"{{"id":"{}"}}"#, "a".repeat(128));
    assert!(
        cs(400, None, None, b128.as_bytes())
            .unwrap_err()
            .error_id
            .map(|s| s.len())
            == Some(128)
    );
    let pad = "x".repeat(MAX_JSON_BYTES);
    let oversized = format!(r#"{{"id":"api.ok","pad":"{pad}"}}"#);
    let e = cs(503, None, None, oversized.as_bytes()).unwrap_err();
    assert!(e.error_id.is_none() && e.is_retryable() && e.status == Some(503));
}
#[rustfmt::skip]
fn ok_caps(r: Result<Caps, CapabilityError>) -> bool {
    if let Ok(c) = &r { assert!(!c.feature_enabled("calls") && c.mm_version().len() >= 5); }
    if let Err(e) = &r { assert!(!format!("{e:?}{e}").contains(MARK)); }
    r.is_ok()
}
#[rustfmt::skip]
fn ok_http(r: &Result<(), ApiFailure>, status: u16, compat: Option<&str>) -> bool {
    if let Err(e) = r { assert!(!format!("{e:?}{e}").contains(MARK) && e.is_retryable() == matches!(e.kind, K::RateLimited | K::Server)); }
    if r.is_ok() { assert!((200..=299).contains(&status) && compat != Some("unsupported")); }
    r.is_ok()
}
#[test]
fn seeded_lcg_fuzz_non_vacuity() {
    let mut state: u64 = 0x575_9c81_8eb9_6a5d;
    #[rustfmt::skip]
    let mut next = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); state };
    let err_orig = format!(r#"{{"message":"{MARK}"}}"#).into_bytes();
    let (mut c_ok, mut h_ok) = (0, 0);
    for _ in 0..3_000 {
        let (mut buf, mut ebuf) = (BASE.as_bytes().to_vec(), err_orig.clone());
        for _ in 0..(next() % 4) {
            let r = next() as usize;
            let (i, j) = (r % buf.len(), r % ebuf.len());
            buf[i] = (r >> 8) as u8;
            ebuf[j] = (r >> 4) as u8;
        }
        buf.truncate((next() as usize) % (buf.len() + 1));
        ebuf.truncate((next() as usize) % (ebuf.len() + 1));
        c_ok += ok_caps(Caps::from_json(&buf)) as usize;
        let status = (200 + (next() % 350)) as u16;
        let compat = [None, Some("1"), Some("unsupported")][(next() % 3) as usize];
        let ra = [None, Some("5"), Some("60"), Some("61"), Some("bad")][(next() % 5) as usize];
        h_ok += ok_http(&cs(status, ra, compat, &ebuf), status, compat) as usize;
    }
    assert!(c_ok > 0 && c_ok < 3_000 && h_ok > 0 && h_ok < 3_000);
}

#[test]
fn real_v062_client_config_fixture_negotiates_caps() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/v062_real.json")).unwrap();
    let raw = serde_json::to_vec(&doc["config_client_old"]).unwrap();
    let caps = Caps::from_json(&raw).unwrap();
    assert_eq!(caps.mm_version(), "9.5.0");
    assert!(caps.oidc_enabled() && caps.google_oauth_enabled() && caps.office365_oauth_enabled());
    for non_lite in [
        "saml",
        "ldap",
        "mfa",
        "plugins",
        "calls",
        "compliance",
        "unknown_future_feature",
    ] {
        assert!(
            !caps.feature_enabled(non_lite),
            "non-Lite feature must stay disabled: {non_lite}"
        );
    }
}
