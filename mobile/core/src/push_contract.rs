//! Pure-Rust preparation for #580 under Proposed ADR-012 (non-ratifying, no UniFFI exports, no I/O).
//! Body builders target the live v4 device routes; target gating never authorizes content access.

use crate::{normalize_mm_id, parse_bounded_json, CoreError};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fmt};

pub const DEVICE_ATTACH_PATH: &str = "/api/v4/users/sessions/device";
pub const LITE_CLIENT_KIND: &str = "lite";
pub const PUSH_TARGET_RESOLVE_PATH: &str = "/api/v4/push-targets/resolve";
/// Leaves room for the canonical trailing `:` inside `user_devices.device_id VARCHAR(255)`.
pub const MAX_DEVICE_ID_BYTES: usize = 254;
/// Matches `user_devices.token VARCHAR(255)` so accepted tokens can actually be persisted.
pub const MAX_TOKEN_BYTES: usize = 255;
pub const MAX_TARGET_BYTES: usize = 128;
const MAX_RESOLVED_TARGET_BYTES: usize = 16 * 1024;

pub fn device_attach_path() -> &'static str {
    DEVICE_ATTACH_PATH
}

pub fn push_device_attach_path() -> &'static str {
    DEVICE_ATTACH_PATH
}

pub fn push_target_resolve_path() -> &'static str {
    PUSH_TARGET_RESOLVE_PATH
}

/// Builds `POST`/`PUT /api/v4/users/sessions/device` JSON with exact keys `device_id` and `token`.
///
/// `device_id` is the non-secret identifier/prefix (for example `"android_rn-v2"` or `"ios_rn-v2:"`);
/// a single optional trailing `:` is normalized to `"<base>:"`. The server stores that value, derives
/// `android`/`ios` from the prefix before `:`, and uses the body `token` fallback (embedded tokens are
/// rejected so `device_id` stays non-secret and `build_device_detach_body` can reproduce the exact key).
/// `platform` is omitted because `AttachDeviceRequest.platform` is ignored by the server.
///
/// # Secret handling
/// The returned JSON contains the secret push token and MUST NOT be logged or placed in error context.
pub fn build_device_attach_body(device_id: &str, token: &str) -> Result<String, CoreError> {
    let device_id = canonical_device_id(device_id)?;
    let token = validated_token(token)?;
    #[derive(Serialize)]
    struct AttachBody<'a> {
        device_id: &'a str,
        token: &'a str,
    }
    serde_json::to_string(&AttachBody {
        device_id: &device_id,
        token,
    })
    .map_err(|_| CoreError::InvalidJson)
}

/// Native Lite attach body with `client_kind: "lite"` and canonical `<base>:` `device_id`.
pub fn build_lite_device_attach_body(device_id: &str, token: &str) -> Result<String, CoreError> {
    let device_id = canonical_device_id(device_id)?;
    let token = validated_token(token)?;
    #[derive(Serialize)]
    struct LiteAttachBody<'a> {
        device_id: &'a str,
        token: &'a str,
        client_kind: &'static str,
    }
    serde_json::to_string(&LiteAttachBody {
        device_id: &device_id,
        token,
        client_kind: LITE_CLIENT_KIND,
    })
    .map_err(|_| CoreError::InvalidJson)
}

fn validated_token(token: &str) -> Result<&str, CoreError> {
    let token = token.trim();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CoreError::InvalidInput);
    }
    if token.len() > MAX_TOKEN_BYTES {
        return Err(CoreError::InputTooLarge {
            actual: token.len(),
            max: MAX_TOKEN_BYTES,
        });
    }
    Ok(token)
}

/// Canonical per-install Lite device id `<platform>_lite_<32 lowercase hex>:` from 32 hex chars or a 36-char UUID.
pub fn lite_device_id_for_install(
    platform: &str,
    install_id_hex: &str,
) -> Result<String, CoreError> {
    if !matches!(platform, "android" | "ios") {
        return Err(CoreError::InvalidInput);
    }
    let stripped: String = if install_id_hex.len() == 36 {
        install_id_hex.chars().filter(|&c| c != '-').collect()
    } else {
        install_id_hex.to_owned()
    };
    if stripped.len() != 32 || !stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::InvalidInput);
    }
    let id = format!("{platform}_lite_{}:", stripped.to_ascii_lowercase());
    canonical_device_id(&id)
}

/// Builds `DELETE /api/v4/users/sessions/device` JSON body `{"device_id": "<base>:"}`.
/// Server detach matches `device_id` without trimming, so this emits the identical canonical string
/// stored by attach. The returned body is a device identifier and must still not be logged as a secret.
pub fn build_device_detach_body(device_id: &str) -> Result<String, CoreError> {
    let device_id = canonical_device_id(device_id)?;
    #[derive(Serialize)]
    struct DetachBody<'a> {
        device_id: &'a str,
    }
    serde_json::to_string(&DetachBody {
        device_id: &device_id,
    })
    .map_err(|_| CoreError::InvalidJson)
}

fn canonical_device_id(device_id: &str) -> Result<String, CoreError> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput);
    }
    if trimmed.len() > MAX_DEVICE_ID_BYTES {
        return Err(CoreError::InputTooLarge {
            actual: trimmed.len(),
            max: MAX_DEVICE_ID_BYTES,
        });
    }
    let base = trimmed.strip_suffix(':').unwrap_or(trimmed);
    let known_prefix =
        base.starts_with("android") || base.starts_with("ios") || base.starts_with("apple");
    if base.contains(':')
        || !known_prefix
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(CoreError::InvalidInput);
    }
    Ok(format!("{base}:"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetFallbackReason {
    Malformed,
    ServerMismatch,
    AccountMismatch,
    Expired,
    TooLong,
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetGateDecision {
    /// Eligible ONLY to attempt authenticated server-side resolution after auth against the
    /// configured origin. NEVER authorizes opening content directly: the caller MUST fetch from and
    /// re-verify authorization with the server, and fall back to Inbox on 403/404, deleted, revoked,
    /// or stale targets (and clear local target state on account/server switch).
    ResolveAfterAuth,
    InboxFallback(TargetFallbackReason),
}

/// Pure local pre-resolution gate over an abstract opaque reference; never parses push wire schemas
/// or performs I/O. Reasons never carry the candidate target.
///
/// Caller contract: `expected_server_origin` and `expected_account_id` MUST come from the configured
/// authenticated session context (never from the push payload). `now_ms` MUST come from the trusted
/// local clock and `expires_at_ms` from trusted local/server resolution metadata for the candidate,
/// not trusted from an untrusted push claim alone. Server-side expiry and membership checks remain
/// authoritative even when this function returns `ResolveAfterAuth`.
pub fn evaluate_push_target(
    candidate: &str,
    expected_server_origin: &str,
    target_server_origin: &str,
    expected_account_id: &str,
    target_account_id: &str,
    now_ms: i64,
    expires_at_ms: i64,
) -> TargetGateDecision {
    use TargetFallbackReason as Reason;
    if candidate.is_empty() {
        return TargetGateDecision::InboxFallback(Reason::Empty);
    }
    if candidate.len() > MAX_TARGET_BYTES {
        return TargetGateDecision::InboxFallback(Reason::TooLong);
    }
    if !candidate
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return TargetGateDecision::InboxFallback(Reason::Malformed);
    }
    if target_server_origin != expected_server_origin {
        return TargetGateDecision::InboxFallback(Reason::ServerMismatch);
    }
    if target_account_id != expected_account_id {
        return TargetGateDecision::InboxFallback(Reason::AccountMismatch);
    }
    if expires_at_ms <= 0 || expires_at_ms <= now_ms {
        return TargetGateDecision::InboxFallback(Reason::Expired);
    }
    TargetGateDecision::ResolveAfterAuth
}

pub fn is_valid_target_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_TARGET_BYTES
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn build_push_target_resolve_body(target_ref: &str) -> Result<String, CoreError> {
    if !is_valid_target_ref(target_ref) {
        return Err(if target_ref.len() > MAX_TARGET_BYTES {
            CoreError::InputTooLarge {
                actual: target_ref.len(),
                max: MAX_TARGET_BYTES,
            }
        } else {
            CoreError::InvalidInput
        });
    }
    #[derive(Serialize)]
    struct ResolveBody<'a> {
        target_ref: &'a str,
    }
    serde_json::to_string(&ResolveBody { target_ref }).map_err(|_| CoreError::InvalidJson)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPushTarget {
    pub channel_id: String,
    pub post_id: String,
    pub team_id: String,
    pub expires_at_ms: i64,
}

#[derive(Deserialize)]
struct RawResolvedPushTarget {
    channel_id: String,
    post_id: String,
    team_id: String,
    expires_at_ms: i64,
}

pub fn parse_resolved_push_target(bytes: &[u8]) -> Result<ResolvedPushTarget, CoreError> {
    if bytes.len() > MAX_RESOLVED_TARGET_BYTES {
        return Err(CoreError::InputTooLarge {
            actual: bytes.len(),
            max: MAX_RESOLVED_TARGET_BYTES,
        });
    }
    let raw: RawResolvedPushTarget = parse_bounded_json(bytes)?;
    if raw.expires_at_ms <= 0 {
        return Err(CoreError::InvalidInput);
    }
    let channel_id = normalize_mm_id(&raw.channel_id)?;
    let post_id = if raw.post_id.is_empty() {
        String::new()
    } else {
        normalize_mm_id(&raw.post_id)?
    };
    let team_id = if raw.team_id.is_empty() {
        String::new()
    } else {
        normalize_mm_id(&raw.team_id)?
    };
    Ok(ResolvedPushTarget {
        channel_id,
        post_id,
        team_id,
        expires_at_ms: raw.expires_at_ms,
    })
}

pub struct PushDedupTracker {
    capacity: usize,
    items: VecDeque<String>,
}

impl PushDedupTracker {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(1, 512),
            items: VecDeque::new(),
        }
    }

    pub fn mark_if_new(&mut self, target_ref: &str) -> bool {
        if !is_valid_target_ref(target_ref) || self.items.iter().any(|r| r == target_ref) {
            return false;
        }
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(target_ref.to_owned());
        true
    }

    /// Removes `target_ref` if present, preserving order of remaining items and capacity semantics.
    /// Used to release a single-flight slot after a non-navigating resolve failure so a later tap retries.
    pub fn unmark(&mut self, target_ref: &str) {
        if let Some(pos) = self.items.iter().position(|r| r == target_ref) {
            self.items.remove(pos);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

impl fmt::Debug for PushDedupTracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushDedupTracker")
            .field("capacity", &self.capacity)
            .field("len", &self.items.len())
            .finish()
    }
}
