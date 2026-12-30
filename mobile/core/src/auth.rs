//! Pure-Rust auth and mobile OAuth/PKCE protocol helpers (#576, core under #575 pin `v0.6.2`).
//! Shells own OS CSPRNG/SHA-256, HTTP, and secure storage. Password login shells MUST read the
//! bare `Token` response header (never `Authorization` `Token <jwt>` or cookies), disable cookie
//! storage and auto-redirect, and pass that header value to `SecretToken::from_header_value`.
use crate::session::ServerOrigin;
use crate::{parse_bounded_json, CoreError};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};

pub const MOBILE_OAUTH_REDIRECT_URL: &str = "mmauth://callback";
const REDIRECT_TO_QUERY: &str = "redirect_to=mmauth%3A%2F%2Fcallback";
const MAX_TOKEN_BYTES: usize = 4096;
const MAX_CALLBACK_URL_BYTES: usize = 8192;
const MAX_LOGIN_CODE_BYTES: usize = 512;
const MAX_PROVIDER_KEY_BYTES: usize = 64;
const SENSITIVE_KEYS: [&str; 5] = ["token", "access_token", "id_token", "jwt", "authorization"];

#[derive(Clone, PartialEq, Eq)]
pub struct SecretToken(String);
#[rustfmt::skip]
impl SecretToken {
    /// Accepts a bare token (outer whitespace trimmed), e.g. the raw `Token` header or SSO JSON
    /// `token`. Embedded spaces are rejected, so `"Bearer ..."` / `"Token ..."` fail cleanly.
    pub fn from_header_value(value: &str) -> Result<Self, CoreError> {
        let t = value.trim();
        if t.is_empty() { return Err(CoreError::EmptyInput); }
        if t.len() > MAX_TOKEN_BYTES { return Err(CoreError::InputTooLarge { actual: t.len(), max: MAX_TOKEN_BYTES }); }
        if !t.bytes().all(|b| b.is_ascii_graphic()) { return Err(CoreError::InvalidInput); }
        Ok(Self(t.to_owned()))
    }
    pub fn expose_secret(&self) -> &str { &self.0 }
}
#[rustfmt::skip]
impl fmt::Debug for SecretToken { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("SecretToken(<redacted>)") } }
#[rustfmt::skip]
#[derive(Deserialize)] struct RawSsoToken { token: String }
/// Parses `POST /api/v4/users/login/sso/code-exchange` 200 JSON (`csrf` ignored).
#[rustfmt::skip]
pub fn sso_token_from_json(bytes: &[u8]) -> Result<SecretToken, CoreError> { SecretToken::from_header_value(&parse_bounded_json::<RawSsoToken>(bytes)?.token) }
#[rustfmt::skip]
#[derive(Serialize)] struct PasswordLoginBody<'a> { login_id: &'a str, password: &'a str }
#[rustfmt::skip]
pub fn build_password_login_body(login_id: &str, password: &str) -> Result<Vec<u8>, CoreError> {
    let login_id = login_id.trim();
    if login_id.is_empty() || login_id.chars().any(char::is_control) { return Err(CoreError::InvalidInput); }
    if login_id.len() > 128 { return Err(CoreError::InputTooLarge { actual: login_id.len(), max: 128 }); }
    if password.is_empty() || password.contains('\0') { return Err(CoreError::InvalidInput); }
    if password.len() > 65_536 { return Err(CoreError::InputTooLarge { actual: password.len(), max: 65_536 }); }
    serde_json::to_vec(&PasswordLoginBody { login_id, password }).map_err(|_| CoreError::InvalidJson)
}
#[rustfmt::skip]
#[derive(Serialize)] struct SsoExchangeBody<'a> { login_code: &'a str, code_verifier: &'a str, state: &'a str }
#[rustfmt::skip]
pub fn build_sso_exchange_body(login_code: &str, code_verifier: &str, state: &str) -> Result<Vec<u8>, CoreError> {
    validate_login_code(login_code)?; validate_pkce_verifier(code_verifier)?; validate_pkce_state(state)?;
    serde_json::to_vec(&SsoExchangeBody { login_code, code_verifier, state }).map_err(|_| CoreError::InvalidJson)
}
#[rustfmt::skip]
fn validate_b64url(s: &str, min: usize, max: usize) -> Result<(), CoreError> {
    if (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) { Ok(()) } else { Err(CoreError::InvalidInput) }
}
#[rustfmt::skip]
pub fn validate_pkce_state(s: &str) -> Result<(), CoreError> { validate_b64url(s, 43, 43) }
#[rustfmt::skip]
pub fn validate_pkce_challenge(s: &str) -> Result<(), CoreError> { validate_b64url(s, 43, 43) }
#[rustfmt::skip]
pub fn validate_pkce_verifier(s: &str) -> Result<(), CoreError> { validate_b64url(s, 43, 128) }

/// Relative path+query for `GET /api/v1/oauth2/{provider_key}/login` with mobile SSO binding.
/// Interpolated segments are restricted to path/query-safe characters, so string interpolation
/// needs no percent-encoder and path/query injection is impossible by construction.
#[rustfmt::skip]
pub fn build_mobile_oauth_login_path(provider_key: &str, state: &str, code_challenge: &str) -> Result<String, CoreError> {
    use CoreError::InvalidInput as Bad;
    if provider_key.is_empty() || !provider_key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) { return Err(Bad); }
    if provider_key.len() > MAX_PROVIDER_KEY_BYTES { return Err(CoreError::InputTooLarge { actual: provider_key.len(), max: MAX_PROVIDER_KEY_BYTES }); }
    validate_pkce_state(state)?; validate_pkce_challenge(code_challenge)?;
    Ok(format!("/api/v1/oauth2/{provider_key}/login?mobile=true&state={state}&code_challenge={code_challenge}&code_challenge_method=S256&{REDIRECT_TO_QUERY}"))
}
#[rustfmt::skip]
#[derive(Clone, PartialEq, Eq)] pub struct MobileOAuthCallback { pub login_code: String }
#[rustfmt::skip]
impl MobileOAuthCallback { pub fn into_code(self) -> String { self.login_code } }
#[rustfmt::skip]
impl fmt::Debug for MobileOAuthCallback { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("MobileOAuthCallback { login_code: <redacted> }") } }
#[rustfmt::skip]
fn validate_login_code(code: &str) -> Result<(), CoreError> {
    if code.len() > MAX_LOGIN_CODE_BYTES { return Err(CoreError::InputTooLarge { actual: code.len(), max: MAX_LOGIN_CODE_BYTES }); }
    let ok = code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
    if code.is_empty() || !ok { return Err(CoreError::InvalidInput); }
    Ok(())
}
#[rustfmt::skip]
fn hex_val(b: u8) -> Option<u8> { match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), b'A'..=b'F' => Some(b - b'A' + 10), _ => None } }
#[rustfmt::skip]
fn percent_decode(s: &str, max_out: usize) -> Result<String, CoreError> {
    use CoreError::InvalidInput as Bad;
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if out.len() >= max_out { return Err(CoreError::InputTooLarge { actual: b.len(), max: max_out }); }
        match b[i] {
            b'%' => { out.push((hex_val(*b.get(i + 1).ok_or(Bad)?).ok_or(Bad)? << 4) | hex_val(*b.get(i + 2).ok_or(Bad)?).ok_or(Bad)?); i += 3; }
            b'+' => { out.push(b' '); i += 1; } byte => { out.push(byte); i += 1; }
        }
    }
    if out.iter().any(|b| b.is_ascii_control()) { return Err(Bad); }
    String::from_utf8(out).map_err(|_| Bad)
}
#[rustfmt::skip]
fn valid_query_key(key: &str) -> bool { let mut it = key.bytes(); matches!(it.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_')) && it.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) }

/// Strictly parses `<mmauth://callback>?login_code=..&code=..&srv=..` (`callback.rs:286-297` at pin).
/// Backend echoes NO `state`; state is verified at code exchange. Token query params, duplicate
/// keys, fragments, and any `srv` canonical origin != `expected_origin` are rejected.
#[rustfmt::skip]
pub fn parse_mobile_oauth_callback(redirect_url: &str, expected_origin: &ServerOrigin, allow_insecure_local: bool) -> Result<MobileOAuthCallback, CoreError> {
    use CoreError::InvalidInput as Bad;
    if redirect_url.is_empty() { return Err(CoreError::EmptyInput); }
    if redirect_url.len() > MAX_CALLBACK_URL_BYTES { return Err(CoreError::InputTooLarge { actual: redirect_url.len(), max: MAX_CALLBACK_URL_BYTES }); }
    if !redirect_url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') || redirect_url.contains('#') { return Err(Bad); }
    let (scheme, rest) = redirect_url.split_once("://").ok_or(Bad)?;
    if !scheme.eq_ignore_ascii_case("mmauth") { return Err(Bad); }
    let query = rest.strip_prefix("callback?").ok_or(Bad)?;
    let (mut seen, mut login_code, mut legacy_code, mut srv) = (HashSet::new(), None, None, None);
    for pair in query.split('&') {
        let (raw_key, raw_val) = pair.split_once('=').filter(|(_, v)| !v.contains('=')).ok_or(Bad)?;
        let key = percent_decode(raw_key, 64)?;
        if !valid_query_key(&key) || !seen.insert(key.clone()) || SENSITIVE_KEYS.contains(&key.to_ascii_lowercase().as_str()) { return Err(Bad); }
        let val = percent_decode(raw_val, MAX_CALLBACK_URL_BYTES)?;
        match key.as_str() { "login_code" => login_code = Some(val), "code" => legacy_code = Some(val), "srv" => srv = Some(val), _ => {} }
    }
    let (login_code, srv) = (login_code.ok_or(Bad)?, srv.ok_or(Bad)?);
    validate_login_code(&login_code)?;
    if legacy_code.is_some_and(|c| c != login_code) || srv.is_empty() { return Err(Bad); }
    let origin = ServerOrigin::parse(&srv, allow_insecure_local)?;
    if origin.as_str() != expected_origin.as_str() { return Err(Bad); }
    Ok(MobileOAuthCallback { login_code })
}
