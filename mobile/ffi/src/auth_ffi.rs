//! UniFFI exports for #576 auth helpers; returns raw bytes/strings, never secret records.
use crate::FfiError;
use rustchat_lite_core::auth::{
    build_mobile_oauth_login_path, build_password_login_body, build_sso_exchange_body,
    parse_mobile_oauth_callback, sso_token_from_json, validate_pkce_challenge, validate_pkce_state,
    validate_pkce_verifier, MOBILE_OAUTH_REDIRECT_URL,
};
use rustchat_lite_core::session::ServerOrigin;

#[uniffi::export]
pub fn auth_password_login_body(login_id: String, password: String) -> Result<Vec<u8>, FfiError> {
    build_password_login_body(&login_id, &password).map_err(FfiError::from)
}

#[uniffi::export]
pub fn auth_sso_exchange_body(
    login_code: String,
    code_verifier: String,
    state: String,
) -> Result<Vec<u8>, FfiError> {
    build_sso_exchange_body(&login_code, &code_verifier, &state).map_err(FfiError::from)
}

/// LIVE CREDENTIAL: store directly into Android Keystore/Keychain-backed storage and NEVER log,
/// cache in plaintext preferences, or place in a URL.
#[uniffi::export]
pub fn auth_sso_token_from_response(bytes: Vec<u8>) -> Result<String, FfiError> {
    sso_token_from_json(&bytes)
        .map(|t| t.expose_secret().to_owned())
        .map_err(FfiError::from)
}

/// LIVE CREDENTIAL: validated bare `Token` header value. Store into secure storage immediately
/// and NEVER log the returned string.
#[uniffi::export]
pub fn auth_login_token_from_header(header_value: String) -> Result<String, FfiError> {
    rustchat_lite_core::auth::SecretToken::from_header_value(&header_value)
        .map(|t| t.expose_secret().to_owned())
        .map_err(FfiError::from)
}

/// Relative `/api/v1/oauth2/...` path+query; resolve against canonical `ServerOrigin` via URL builder.
#[uniffi::export]
pub fn auth_mobile_oauth_login_path(
    provider_key: String,
    state: String,
    code_challenge: String,
) -> Result<String, FfiError> {
    build_mobile_oauth_login_path(&provider_key, &state, &code_challenge).map_err(FfiError::from)
}

/// ONE-TIME 60s exchange code: exchange immediately once via `auth_sso_exchange_body` against
/// `/users/login/sso/code-exchange` and NEVER log the returned code.
#[uniffi::export]
pub fn auth_parse_mobile_oauth_callback(
    redirect_url: String,
    expected_origin: String,
    allow_insecure_local: bool,
) -> Result<String, FfiError> {
    let origin =
        ServerOrigin::parse(&expected_origin, allow_insecure_local).map_err(FfiError::from)?;
    parse_mobile_oauth_callback(&redirect_url, &origin, allow_insecure_local)
        .map(|c| c.into_code())
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn auth_mobile_redirect_url() -> String {
    MOBILE_OAUTH_REDIRECT_URL.to_string()
}

#[uniffi::export]
pub fn auth_pkce_valid(state: String, verifier: String, challenge: String) -> bool {
    validate_pkce_state(&state).is_ok()
        && validate_pkce_verifier(&verifier).is_ok()
        && validate_pkce_challenge(&challenge).is_ok()
}
