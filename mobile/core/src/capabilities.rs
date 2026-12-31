//! #575 slice 2: fail-closed client capabilities and HTTP status classification (ADR-010/011).
//! Pin: backend `v0.6.2` `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`; no copy of `capabilities.json`.
use crate::{parse_bounded_json, CoreError, MAX_JSON_BYTES};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, fmt};
/// Minimum compatible `mm_compat_version` baseline (contract §4, manifest `9.5.0`).
pub const MIN_MM_VERSION: (u64, u64, u64) = (9, 5, 0);
const MAX_RETRY_AFTER_MS: u64 = 60_000;
const MAX_ERROR_ID_BYTES: usize = 128;
/// Request path; backend `get_client_config` returns 501 without `format=old`.
#[rustfmt::skip]
pub fn client_config_request_path() -> &'static str { "/api/v4/config/client?format=old" }
/// Typed capability errors; never echo body text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapabilityError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("missing, malformed, or incompatible compatibility baseline (< 9.5.0)")]
    IncompatibleVersion,
}
#[derive(Deserialize)]
struct RawConfig(BTreeMap<String, Value>);
/// Validated `format=old` capabilities: only exact string `"true"` enables a flag.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct ClientCapabilities { fields: BTreeMap<String, Value>, mm_version: String }
impl ClientCapabilities {
    /// Bounds input to ≤64 KiB. Requires `"Version"` (wire key for contract `MM_VERSION`/
    /// `mm_compat_version` at `config_client.rs:197`) as `major.minor.patch` ≥ 9.5.0; older or
    /// malformed baselines lack ratified v4/mobile guarantees and fail closed.
    #[rustfmt::skip]
    pub fn from_json(bytes: &[u8]) -> Result<Self, CapabilityError> {
        let fields = parse_bounded_json::<RawConfig>(bytes)?.0;
        let version = fields.get("Version").and_then(Value::as_str).unwrap_or("");
        if !parse_version(version).is_some_and(|v| v >= MIN_MM_VERSION) { return Err(CapabilityError::IncompatibleVersion); }
        let mm_version = version.to_owned();
        Ok(Self { fields, mm_version })
    }
    #[rustfmt::skip]
    pub fn mm_version(&self) -> &str { &self.mm_version }
    fn flag(&self, field: &str) -> bool {
        matches!(self.fields.get(field).and_then(Value::as_str), Some("true"))
    }
    #[rustfmt::skip]
    pub fn oidc_enabled(&self) -> bool { self.flag("OpenId") }
    #[rustfmt::skip]
    pub fn google_oauth_enabled(&self) -> bool { self.flag("GoogleOAuth") }
    #[rustfmt::skip]
    pub fn office365_oauth_enabled(&self) -> bool { self.flag("Office365OAuth") }
    #[rustfmt::skip]
    pub fn native_push_profile_enabled(&self) -> bool { self.flag("NativePushProfile") }
    /// Only `oidc`, `google_oauth`, `office365_oauth` can be true; non-Lite keys (`saml`, `ldap`,
    /// `mfa`, `plugins`, `compliance`, `data_retention`, `elasticsearch`, `shared_channels`,
    /// `remote_cluster`, `oauth_apps`, `calls` even at `CallsPlugin="true"`) return `false`.
    #[rustfmt::skip]
    pub fn feature_enabled(&self, feature: &str) -> bool {
        match feature {
            "oidc" => self.oidc_enabled(), "google_oauth" => self.google_oauth_enabled(),
            "office365_oauth" => self.office365_oauth_enabled(), _ => false }
    }
    /// `post_search` has no client-config field (`config_client.rs` `format=old` emits none).
    /// Never negotiated: #579 team search uses direct `POST /api/v4/teams/{id}/posts/search`
    /// plain-substring route fallback; `501` / `x-mm-compat: unsupported` surfaces
    /// `ApiErrorKind::Unsupported` (see `is_unsupported`), never a fake capability flag.
    #[rustfmt::skip]
    pub fn post_search_negotiated(&self) -> bool { false }
    /// Mobile file upload allowed iff `EnableFile=="true" && EnableMobileFileUpload=="true"`.
    #[rustfmt::skip]
    pub fn file_upload_enabled(&self) -> bool { self.flag("EnableFile") && self.flag("EnableMobileFileUpload") }
    /// Mobile file download allowed iff `EnableFile=="true" && EnableMobileFileDownload=="true"`.
    #[rustfmt::skip]
    pub fn file_download_enabled(&self) -> bool { self.flag("EnableFile") && self.flag("EnableMobileFileDownload") }
    /// User status updates allowed iff `EnableUserStatuses=="true"`.
    #[rustfmt::skip]
    pub fn status_enabled(&self) -> bool { self.flag("EnableUserStatuses") }
    /// Emoji picker / reactions UI allowed iff `EnableEmojiPicker=="true"` (`config_client.rs:209`).
    #[rustfmt::skip]
    pub fn reactions_enabled(&self) -> bool { self.flag("EnableEmojiPicker") }
    /// `MaxReactionsPerPost` wire value (string) parsed as bounded count (0..=10,000, default 50 when absent/malformed).
    #[rustfmt::skip]
    pub fn max_reactions_per_post(&self) -> u32 {
        self.fields.get("MaxReactionsPerPost").and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok()).filter(|&n| n <= 10_000).unwrap_or(50)
    }
}
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let parts: Vec<&str> = s.split('.').collect();
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 3 || !parts.iter().all(|part| digits(part)) {
        return None;
    }
    let (a, b, c) = (parts[0], parts[1], parts[2]);
    Some((a.parse().ok()?, b.parse().ok()?, c.parse().ok()?))
}
/// Fail-closed HTTP error categories for v4 requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[rustfmt::skip]
pub enum ApiErrorKind {
    InvalidRequest, Unauthorized, Forbidden, NotFound, Conflict,
    RateLimited, Unsupported, Server, MalformedResponse,
}
/// Typed non-leaking failure: `Debug`/`Display` omit `error_id`, messages, headers, and URLs.
#[derive(Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct ApiFailure { pub kind: ApiErrorKind, pub status: Option<u16>, pub retry_after_ms: Option<u64>, pub error_id: Option<String> }
impl ApiFailure {
    #[rustfmt::skip]
    pub fn is_retryable(&self) -> bool { matches!(self.kind, ApiErrorKind::RateLimited | ApiErrorKind::Server) }
    #[rustfmt::skip]
    pub fn is_unsupported(&self) -> bool { self.kind == ApiErrorKind::Unsupported }
}
#[rustfmt::skip]
impl fmt::Debug for ApiFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiFailure").field("kind", &self.kind).field("status", &self.status)
            .field("retry_after_ms", &self.retry_after_ms).field("retryable", &self.is_retryable()).finish()
    }
}
#[rustfmt::skip]
impl fmt::Display for ApiFailure { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "api failure: {:?} ({:?})", self.kind, self.status) } }
impl std::error::Error for ApiFailure {}

/// Classifies v4 status/headers; 2xx is `Ok(())` unless `x-mm-compat: unsupported` (normal routes
/// carry `x-mm-compat: 1`). `unsupported` fails closed on any status. 3xx/other 4xx map to
/// non-retryable `MalformedResponse` so token-bearing redirects are never auto-followed; callers
/// must pass all non-2xx responses here without following redirects.
pub fn classify_status(
    status: u16,
    retry_after_header: Option<&str>,
    compat_header: Option<&str>,
    body: &[u8],
) -> Result<(), ApiFailure> {
    let is_un = |t: &str| t.trim().eq_ignore_ascii_case("unsupported");
    let unsupported = compat_header.is_some_and(|h| h.split(',').any(is_un));
    let kind = if unsupported || status == 501 {
        ApiErrorKind::Unsupported
    } else if (200..=299).contains(&status) {
        return Ok(());
    } else {
        match status {
            400 | 422 => ApiErrorKind::InvalidRequest,
            401 => ApiErrorKind::Unauthorized,
            403 => ApiErrorKind::Forbidden,
            404 => ApiErrorKind::NotFound,
            409 => ApiErrorKind::Conflict,
            429 => ApiErrorKind::RateLimited,
            500..=599 => ApiErrorKind::Server,
            _ => ApiErrorKind::MalformedResponse,
        }
    };
    Err(ApiFailure {
        kind,
        status: Some(status),
        retry_after_ms: parse_retry_after(retry_after_header),
        error_id: parse_error_id(body),
    })
}
#[rustfmt::skip]
fn parse_retry_after(header: Option<&str>) -> Option<u64> {
    let raw = header?.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let ms = raw.parse::<u64>().ok()?.checked_mul(1_000)?;
    (ms <= MAX_RETRY_AFTER_MS).then_some(ms)
}
#[rustfmt::skip]
fn parse_error_id(body: &[u8]) -> Option<String> {
    if body.is_empty() || body.len() > MAX_JSON_BYTES { return None; }
    let value: Value = serde_json::from_slice(body).ok()?;
    let id = value.get("id").and_then(Value::as_str)
        .or_else(|| value.get("error").and_then(|e| e.get("id")).and_then(Value::as_str))?;
    let ok = !id.is_empty() && id.len() <= MAX_ERROR_ID_BYTES && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    ok.then(|| id.to_owned())
}
