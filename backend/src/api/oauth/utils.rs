use axum::http::{header, HeaderMap};
use std::time::Duration;

use crate::error::{ApiResult, AppError};
use crate::middleware::reliability::{send_reqwest_with_retry, RetryCondition, RetryConfig};
use crate::repositories::OAuthRepository;

use super::{
    OAuthStatePayload, DEFAULT_APP_CUSTOM_URL_SCHEMES, DEFAULT_OAUTH_REDIRECT_PATH,
    OAUTH_BINDING_COOKIE, OAUTH_BINDING_COOKIE_PATH, OAUTH_EXCHANGE_COOKIE,
    OAUTH_EXCHANGE_COOKIE_MAX_AGE_SECONDS, OAUTH_STATE_PREFIX, OAUTH_STATE_TTL_SECONDS,
};

/// Generate Redis key for OAuth state
pub fn oauth_state_key(state: &str) -> String {
    format!("{}{}", OAUTH_STATE_PREFIX, state)
}

/// Sanitize a post-login redirect target against the configured RustChat origin.
///
/// Accepts only same-origin relative paths (or same-origin absolute URLs) and
/// returns the normalized path/query/fragment. Anything containing backslashes
/// (raw or encoded), control characters, whitespace, protocol-relative or
/// encoded separators, traversal segments, or cross-origin targets falls back
/// to [`DEFAULT_OAUTH_REDIRECT_PATH`].
pub fn sanitize_redirect_path(redirect_uri: Option<String>, site_url: &str) -> String {
    redirect_uri
        .as_deref()
        .and_then(|raw| normalize_safe_redirect(raw, site_url))
        .unwrap_or_else(|| DEFAULT_OAUTH_REDIRECT_PATH.to_string())
}

fn contains_encoded_separator(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("%2f") || lower.contains("%5c")
}

fn has_disallowed_decoded_chars(value: &str) -> bool {
    if value.chars().any(|c| c.is_control()) {
        return true;
    }
    let path_part = value.split(['?', '#']).next().unwrap_or(value);
    path_part.chars().any(|c| c.is_whitespace())
}

fn normalize_safe_redirect(raw: &str, site_url: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    // Reject raw control characters, CR/LF, whitespace and backslashes before
    // any decoding. These can be normalized by browsers or HTTP headers in
    // ways that change the target origin.
    if raw
        .chars()
        .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
    {
        return None;
    }

    // Inspect the raw value and iteratively percent-decoded forms to catch
    // single/double-encoded backslashes, separators, control chars and
    // traversal segments.
    let mut decoded = raw.to_string();
    let mut stable = false;
    for _ in 0..8 {
        if contains_encoded_separator(&decoded)
            || decoded.contains('\\')
            || has_disallowed_decoded_chars(&decoded)
            || decoded.starts_with("//")
            || decoded.contains("..")
        {
            return None;
        }
        match urlencoding::decode(&decoded) {
            Ok(next) => {
                let next = next.into_owned();
                if next == decoded {
                    stable = true;
                    break;
                }
                decoded = next;
            }
            Err(_) => return None,
        }
    }
    if !stable {
        return None;
    }

    let base = url::Url::parse(site_url.trim()).ok()?;
    if !matches!(base.scheme(), "http" | "https") {
        return None;
    }

    let parsed = if raw.starts_with('/') {
        base.join(raw).ok()?
    } else {
        let parsed = url::Url::parse(raw).ok()?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return None;
        }
        parsed
    };

    if !matches!(parsed.scheme(), "http" | "https")
        || !same_origin(&parsed, &base)
        || parsed.path().starts_with("//")
        || parsed.path().contains('\\')
    {
        return None;
    }

    let mut safe = parsed.path().to_string();
    if safe.is_empty() {
        safe.push('/');
    }
    if let Some(query) = parsed.query() {
        safe.push('?');
        safe.push_str(query);
    }
    if let Some(fragment) = parsed.fragment() {
        safe.push('#');
        safe.push_str(fragment);
    }
    Some(safe)
}

fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub fn append_query_param(path: &str, key: &str, value: &str) -> String {
    let encoded_value = urlencoding::encode(value);
    if path.contains('?') {
        format!("{}&{}={}", path, key, encoded_value)
    } else {
        format!("{}?{}={}", path, key, encoded_value)
    }
}

pub fn read_cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    cookie_header.split(';').find_map(|pair| {
        let mut parts = pair.trim().splitn(2, '=');
        let key = parts.next()?.trim();
        let value = parts.next()?.trim();
        if key == name && !value.is_empty() {
            Some(value.to_string())
        } else {
            None
        }
    })
}

pub fn build_exchange_code_cookie(code: &str, secure: bool) -> String {
    format!(
        "{}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{}",
        OAUTH_EXCHANGE_COOKIE,
        code,
        OAUTH_EXCHANGE_COOKIE_MAX_AGE_SECONDS,
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_exchange_code_cookie(secure: bool) -> String {
    format!(
        "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{}",
        OAUTH_EXCHANGE_COOKIE,
        if secure { "; Secure" } else { "" }
    )
}

/// Generate a high-entropy browser-binding secret for the OAuth state cookie.
pub fn generate_browser_binding_secret() -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use rand::{rngs::OsRng, RngCore};

    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Hash a browser-binding secret for storage in the OAuth state payload.
pub fn hash_browser_binding(secret: &str) -> String {
    use sha2::{Digest, Sha256};

    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// Constant-time comparison of a presented binding secret against a stored hash.
pub fn verify_browser_binding(secret: &str, expected_hash: &str) -> bool {
    let actual = hash_browser_binding(secret);
    constant_time_eq(actual.as_bytes(), expected_hash.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn build_oauth_binding_cookie(secret: &str, secure: bool) -> String {
    format!(
        "{}={}; Path={}; Max-Age={}; HttpOnly; SameSite=Lax{}",
        OAUTH_BINDING_COOKIE,
        secret,
        OAUTH_BINDING_COOKIE_PATH,
        OAUTH_STATE_TTL_SECONDS,
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_oauth_binding_cookie(secure: bool) -> String {
    format!(
        "{}=; Path={}; Max-Age=0; HttpOnly; SameSite=Lax{}",
        OAUTH_BINDING_COOKIE,
        OAUTH_BINDING_COOKIE_PATH,
        if secure { "; Secure" } else { "" }
    )
}

/// Validate that the callback requester is bound to the initiating login.
///
/// Web flows require the HttpOnly browser-binding cookie to match the hash
/// stored with the one-time OAuth state. Mobile flows do not rely on browser
/// cookies; they must provide explicit mobile state + PKCE challenge values
/// that are later verified during the exchange-code redemption.
pub(crate) fn validate_oauth_state_binding(
    stored_state: &OAuthStatePayload,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    if stored_state.is_mobile {
        let has_state = stored_state
            .mobile_sso_state
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty());
        let has_challenge = stored_state
            .mobile_sso_code_challenge
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty());
        if !has_state || !has_challenge {
            return Err(AppError::BadRequest(
                "Mobile OAuth login is missing client binding parameters".to_string(),
            ));
        }
        if let Some(method) = stored_state.mobile_sso_code_challenge_method.as_deref() {
            if !method.eq_ignore_ascii_case("S256") {
                return Err(AppError::BadRequest(
                    "Unsupported mobile SSO challenge method".to_string(),
                ));
            }
        }
        return Ok(());
    }

    let expected_hash = stored_state
        .browser_binding_hash
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            AppError::BadRequest("OAuth login session is missing browser binding".to_string())
        })?;
    let presented = read_cookie_value(headers, OAUTH_BINDING_COOKIE)
        .ok_or_else(|| AppError::BadRequest("OAuth login session cookie is missing".to_string()))?;
    if !verify_browser_binding(&presented, expected_hash) {
        return Err(AppError::BadRequest(
            "OAuth login session binding mismatch".to_string(),
        ));
    }
    Ok(())
}

pub async fn send_with_retry(
    request: reqwest::RequestBuilder,
    context: &'static str,
) -> Result<reqwest::Response, AppError> {
    let external_service_context = context.to_owned();
    let clone_context = context.to_owned();
    let retry_config = RetryConfig {
        max_attempts: 3,
        initial_delay: Duration::from_millis(150),
        max_delay: Duration::from_secs(2),
        backoff_multiplier: 2.0,
        retry_if: RetryCondition::Default,
    };

    send_reqwest_with_retry(
        request,
        &retry_config,
        move |e| AppError::ExternalService(format!("{}: {}", external_service_context, e)),
        move || {
            AppError::Internal(format!(
                "Failed to clone request builder: {}",
                clone_context
            ))
        },
    )
    .await
}

/// Generate PKCE code verifier (43-128 chars per RFC 7636)
pub fn generate_code_verifier() -> String {
    use rand::Rng;
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut rng = rand::thread_rng();
    (0..128)
        .map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char)
        .collect()
}

/// Generate PKCE code challenge from verifier (S256 method)
pub fn generate_code_challenge(verifier: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};

    let hash = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hash)
}

/// Generate nonce for OIDC
pub fn generate_nonce() -> String {
    use uuid::Uuid;
    Uuid::new_v4().to_string()
}

/// Get site URL from database (server config) with fallback to environment variable
pub async fn get_site_url(db: &sqlx::PgPool) -> String {
    let db_url = OAuthRepository::new(db)
        .get_site_config()
        .await
        .ok()
        .flatten()
        .and_then(|site| {
            let url = site.site_url;
            if url.is_empty() {
                None
            } else {
                Some(url)
            }
        });

    // Fall back to environment variable if not set in database
    db_url.unwrap_or_else(|| {
        std::env::var("RUSTCHAT_SITE_URL").unwrap_or_else(|_| "http://localhost:8080".to_string())
    })
}

pub fn validate_mobile_redirect_to(
    redirect_to: &str,
    allowed_schemes: &[String],
) -> ApiResult<String> {
    let trimmed = redirect_to.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
    {
        return Err(AppError::BadRequest(
            "Invalid mobile redirect URL".to_string(),
        ));
    }
    let mut decoded = trimmed.to_string();
    let mut stable = false;
    for _ in 0..8 {
        if contains_encoded_separator(&decoded)
            || decoded.contains('\\')
            || decoded.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(AppError::BadRequest(
                "Invalid mobile redirect URL".to_string(),
            ));
        }
        match urlencoding::decode(&decoded) {
            Ok(next) => {
                let next = next.into_owned();
                if next == decoded {
                    stable = true;
                    break;
                }
                decoded = next;
            }
            Err(_) => {
                return Err(AppError::BadRequest(
                    "Invalid mobile redirect URL".to_string(),
                ))
            }
        }
    }
    if !stable {
        return Err(AppError::BadRequest(
            "Invalid mobile redirect URL".to_string(),
        ));
    }

    let parsed = url::Url::parse(trimmed)
        .map_err(|_| AppError::BadRequest("Invalid mobile redirect URL".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return Err(AppError::BadRequest(
            "Invalid mobile redirect URL".to_string(),
        ));
    }

    let effective_schemes: Vec<String> = if allowed_schemes.is_empty() {
        DEFAULT_APP_CUSTOM_URL_SCHEMES
            .iter()
            .map(|value| value.to_string())
            .collect()
    } else {
        allowed_schemes.to_vec()
    };

    let is_allowed_scheme = effective_schemes
        .iter()
        .filter_map(|value| {
            let normalized = value
                .trim()
                .trim_end_matches("://")
                .trim_end_matches(':')
                .to_ascii_lowercase();
            if normalized.is_empty()
                || !normalized
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            {
                None
            } else {
                Some(normalized)
            }
        })
        .any(|scheme| parsed.scheme().eq_ignore_ascii_case(&scheme));

    if !is_allowed_scheme {
        return Err(AppError::BadRequest(
            "Invalid mobile redirect URL scheme".to_string(),
        ));
    }

    if parsed.host_str() != Some("callback")
        || !parsed.path().is_empty()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(AppError::BadRequest(
            "Invalid mobile redirect callback host".to_string(),
        ));
    }

    Ok(trimmed.to_string())
}

pub async fn get_mobile_custom_url_schemes(db: &sqlx::PgPool) -> Vec<String> {
    let config = OAuthRepository::new(db)
        .get_site_config()
        .await
        .ok()
        .flatten();

    let schemes = config
        .map(|site| site.app_custom_url_schemes)
        .unwrap_or_default();

    if schemes.is_empty() {
        DEFAULT_APP_CUSTOM_URL_SCHEMES
            .iter()
            .map(|value| value.to_string())
            .collect()
    } else {
        schemes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn read_cookie_value_extracts_named_cookie() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            axum::http::HeaderValue::from_static("foo=bar; RCOAUTHCODE=abc123; baz=qux"),
        );

        let value = read_cookie_value(&headers, "RCOAUTHCODE");
        assert_eq!(value.as_deref(), Some("abc123"));
    }

    #[test]
    fn read_cookie_value_returns_none_when_missing() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            axum::http::HeaderValue::from_static("foo=bar; baz=qux"),
        );

        let value = read_cookie_value(&headers, "RCOAUTHCODE");
        assert!(value.is_none());
    }

    #[test]
    fn exchange_cookie_builders_include_security_attributes() {
        let set_cookie = build_exchange_code_cookie("code123", true);
        assert!(set_cookie.contains("RCOAUTHCODE=code123"));
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
        assert!(set_cookie.contains("Secure"));

        let clear_cookie = clear_exchange_code_cookie(true);
        assert!(clear_cookie.contains("RCOAUTHCODE="));
        assert!(clear_cookie.contains("Max-Age=0"));
    }
    const SITE: &str = "https://chat.example.com";

    #[test]
    fn sanitize_redirect_path_rejects_bypass_variants() {
        let rejected = [
            "",
            "//evil.com",
            "///evil.com",
            "/\\evil.com",
            "/%5Cevil.com",
            "/%5cevil.com",
            "/%255Cevil.com",
            "\\\\evil.com",
            "/%2Fevil.com",
            "/foo%2fbar",
            "/foo%2Fbar",
            "/foo%252fbar",
            "%2F%2Fevil.com",
            "/%252F%252Fevil.com",
            "/%252525252fevil.com",
            "https://evil.com",
            "http://chat.example.com/path",
            "https://chat.example.com.evil.com/path",
            "https://evil.com\\@chat.example.com",
            "javascript:alert(1)",
            "/foo\r\nbar",
            "/foo bar",
            "/foo\tbar",
            "/foo/../bar",
            "/%2e%2e/bar",
            "/%252e%252e/bar",
            "/%00evil",
            "/%20evil",
            "/foo%09bar",
            "/foo%0d%0aSet-Cookie:x",
            "https://chat.example.com//evil.com",
        ];
        for input in rejected {
            assert_eq!(
                sanitize_redirect_path(Some(input.to_string()), SITE),
                DEFAULT_OAUTH_REDIRECT_PATH,
                "expected rejection for {input:?}"
            );
        }
        assert_eq!(sanitize_redirect_path(None, SITE), "/");
    }

    #[test]
    fn sanitize_redirect_path_preserves_safe_paths() {
        let valid = [
            ("/", "/"),
            ("/channels/town-square", "/channels/town-square"),
            ("/messages/@user", "/messages/@user"),
            ("/search?q=rustchat", "/search?q=rustchat"),
            ("/search?q=hello%20world", "/search?q=hello%20world"),
            (
                "https://chat.example.com/channels/town-square",
                "/channels/town-square",
            ),
            (
                "https://chat.example.com:443/path?x=1#frag",
                "/path?x=1#frag",
            ),
        ];
        for (input, expected) in valid {
            assert_eq!(
                sanitize_redirect_path(Some(input.to_string()), SITE),
                expected,
                "unexpected result for {input:?}"
            );
        }
    }

    #[test]
    fn validate_mobile_redirect_to_rejects_malformed_targets() {
        let schemes = vec!["mmauth://".to_string(), "customscheme://".to_string()];
        for valid in ["mmauth://callback", "customscheme://callback"] {
            assert_eq!(validate_mobile_redirect_to(valid, &schemes).unwrap(), valid);
        }
        for invalid in [
            "",
            "javascript:alert(1)",
            "mmauth://evil/callback",
            "mmauth://callback.evil",
            "mmauth://user@callback",
            "mmauth://callback:443",
            "mmauth://callback/path",
            "mmauth://callback?x=1",
            "mmauth://callback#frag",
            "mmauth://callback\\@evil",
            "mmauth://callback%5c@evil",
            "mmauth://callback%25255c@evil",
            "mmauth://callback\nnext",
            "rustchat://callback",
        ] {
            assert!(
                validate_mobile_redirect_to(invalid, &schemes).is_err(),
                "expected mobile redirect rejection for {invalid:?}"
            );
        }
    }

    #[test]
    fn browser_binding_cookie_and_hash_helpers() {
        let secret = generate_browser_binding_secret();
        let other = generate_browser_binding_secret();
        assert_eq!(secret.len(), 43);
        assert_ne!(secret, other);

        let hash = hash_browser_binding(&secret);
        assert_ne!(hash, secret);
        assert!(verify_browser_binding(&secret, &hash));
        assert!(!verify_browser_binding(&other, &hash));

        let cookie = build_oauth_binding_cookie(&secret, true);
        assert!(cookie.starts_with(&format!("RCOAUTHSTATE={secret};")));
        assert!(cookie.contains("Path=/api/v1/oauth2"));
        assert!(cookie.contains("Max-Age=300"));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Lax"));
        assert!(cookie.contains("; Secure"));

        let dev_cookie = build_oauth_binding_cookie(&secret, false);
        assert!(!dev_cookie.contains("Secure"));

        let cleared = clear_oauth_binding_cookie(true);
        assert!(cleared.starts_with("RCOAUTHSTATE=;"));
        assert!(cleared.contains("Max-Age=0"));
        assert!(cleared.contains("Secure"));
    }

    fn test_state(
        is_mobile: bool,
        browser_binding_hash: Option<&str>,
        mobile_sso_state: Option<&str>,
        mobile_sso_code_challenge: Option<&str>,
        method: Option<&str>,
    ) -> OAuthStatePayload {
        OAuthStatePayload {
            provider_key: "provider".to_string(),
            redirect_after: "/".to_string(),
            created_at: chrono::Utc::now().timestamp(),
            browser_binding_hash: browser_binding_hash.map(ToOwned::to_owned),
            nonce: None,
            code_verifier: None,
            code_challenge_method: None,
            is_mobile,
            mobile_sso_state: mobile_sso_state.map(ToOwned::to_owned),
            mobile_sso_code_challenge: mobile_sso_code_challenge.map(ToOwned::to_owned),
            mobile_sso_code_challenge_method: method.map(ToOwned::to_owned),
            mobile_redirect_to: None,
        }
    }

    #[test]
    fn oauth_state_binding_requires_matching_web_cookie() {
        let secret = generate_browser_binding_secret();
        let hash = hash_browser_binding(&secret);
        let state = test_state(false, Some(&hash), None, None, None);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("RCOAUTHSTATE={secret}")).unwrap(),
        );
        assert!(validate_oauth_state_binding(&state, &headers).is_ok());

        let mut missing = HeaderMap::new();
        missing.insert(header::COOKIE, HeaderValue::from_static("other=1"));
        assert!(validate_oauth_state_binding(&state, &missing).is_err());

        let mut mismatch = HeaderMap::new();
        mismatch.insert(
            header::COOKIE,
            HeaderValue::from_static("RCOAUTHSTATE=wrong-secret"),
        );
        assert!(validate_oauth_state_binding(&state, &mismatch).is_err());

        let legacy_state = test_state(false, None, None, None, None);
        assert!(validate_oauth_state_binding(&legacy_state, &headers).is_err());
    }

    #[test]
    fn oauth_state_binding_requires_mobile_pkce_binding() {
        let state = test_state(
            true,
            None,
            Some("mobile-state"),
            Some("challenge"),
            Some("S256"),
        );
        assert!(validate_oauth_state_binding(&state, &HeaderMap::new()).is_ok());

        let missing_state = test_state(true, None, None, Some("challenge"), Some("S256"));
        assert!(validate_oauth_state_binding(&missing_state, &HeaderMap::new()).is_err());

        let missing_challenge = test_state(true, None, Some("mobile-state"), None, Some("S256"));
        assert!(validate_oauth_state_binding(&missing_challenge, &HeaderMap::new()).is_err());

        let plain = test_state(
            true,
            None,
            Some("mobile-state"),
            Some("challenge"),
            Some("PLAIN"),
        );
        assert!(validate_oauth_state_binding(&plain, &HeaderMap::new()).is_err());
    }
}
