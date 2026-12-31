//! UniFFI exports for native push v1 device registration and target gating (#580/#581).
use super::FfiError;
use rustchat_lite_core::capabilities::ClientCapabilities;
use rustchat_lite_core::push_contract as pc;
use rustchat_lite_core::push_contract::{TargetFallbackReason, TargetGateDecision};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiResolvedPushTarget {
    pub channel_id: String,
    pub post_id: String,
    pub team_id: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPushFallbackReason {
    Malformed,
    ServerMismatch,
    AccountMismatch,
    Expired,
    TooLong,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiPushTargetDecision {
    pub resolve_after_auth: bool,
    pub fallback_reason: Option<FfiPushFallbackReason>,
}

#[derive(uniffi::Object)]
pub struct FfiPushDedup {
    inner: Mutex<pc::PushDedupTracker>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[uniffi::export]
impl FfiPushDedup {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(pc::PushDedupTracker::new(256)),
        })
    }

    pub fn mark_if_new(&self, target_ref: String) -> bool {
        lock(&self.inner).mark_if_new(&target_ref)
    }

    pub fn unmark(&self, target_ref: String) {
        lock(&self.inner).unmark(&target_ref);
    }

    pub fn clear(&self) {
        lock(&self.inner).clear();
    }
}

#[uniffi::export]
pub fn push_device_attach_path() -> String {
    pc::push_device_attach_path().to_owned()
}

#[uniffi::export]
pub fn push_target_resolve_path() -> String {
    pc::push_target_resolve_path().to_owned()
}

#[uniffi::export]
pub fn lite_device_id_for_install(
    platform: String,
    install_id_hex: String,
) -> Result<String, FfiError> {
    pc::lite_device_id_for_install(&platform, &install_id_hex).map_err(FfiError::from)
}

#[uniffi::export]
pub fn build_lite_device_attach_body(device_id: String, token: String) -> Result<String, FfiError> {
    pc::build_lite_device_attach_body(&device_id, &token).map_err(FfiError::from)
}

#[uniffi::export]
pub fn build_lite_device_detach_body(device_id: String) -> Result<String, FfiError> {
    pc::build_device_detach_body(&device_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn build_push_target_resolve_body(target_ref: String) -> Result<String, FfiError> {
    pc::build_push_target_resolve_body(&target_ref).map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_resolved_push_target(bytes: Vec<u8>) -> Result<FfiResolvedPushTarget, FfiError> {
    let t = pc::parse_resolved_push_target(&bytes).map_err(FfiError::from)?;
    Ok(FfiResolvedPushTarget {
        channel_id: t.channel_id,
        post_id: t.post_id,
        team_id: t.team_id,
        expires_at_ms: t.expires_at_ms,
    })
}

#[uniffi::export]
pub fn gate_push_target(
    candidate: String,
    expected_server_origin: String,
    target_server_origin: String,
    expected_account_id: String,
    target_account_id: String,
    now_ms: i64,
    expires_at_ms: i64,
) -> FfiPushTargetDecision {
    let reason = |r| {
        Some(match r {
            TargetFallbackReason::Malformed => FfiPushFallbackReason::Malformed,
            TargetFallbackReason::ServerMismatch => FfiPushFallbackReason::ServerMismatch,
            TargetFallbackReason::AccountMismatch => FfiPushFallbackReason::AccountMismatch,
            TargetFallbackReason::Expired => FfiPushFallbackReason::Expired,
            TargetFallbackReason::TooLong => FfiPushFallbackReason::TooLong,
            TargetFallbackReason::Empty => FfiPushFallbackReason::Empty,
        })
    };
    match pc::evaluate_push_target(
        &candidate,
        &expected_server_origin,
        &target_server_origin,
        &expected_account_id,
        &target_account_id,
        now_ms,
        expires_at_ms,
    ) {
        TargetGateDecision::ResolveAfterAuth => FfiPushTargetDecision {
            resolve_after_auth: true,
            fallback_reason: None,
        },
        TargetGateDecision::InboxFallback(r) => FfiPushTargetDecision {
            resolve_after_auth: false,
            fallback_reason: reason(r),
        },
    }
}

#[uniffi::export]
pub fn native_push_profile_supported(config_bytes: Vec<u8>) -> bool {
    ClientCapabilities::from_json(&config_bytes)
        .map(|c| c.native_push_profile_enabled())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_push_target_maps_all_decisions() {
        const ORIGIN: &str = "https://chat.example.com";
        let gate = |cand: &str, orig: &str, acct: &str, now: i64, exp: i64| {
            gate_push_target(
                cand.into(),
                ORIGIN.into(),
                orig.into(),
                "user-1".into(),
                acct.into(),
                now,
                exp,
            )
        };
        assert_eq!(
            gate("Abc-123_XYZ", ORIGIN, "user-1", 1_000, 1_001),
            FfiPushTargetDecision {
                resolve_after_auth: true,
                fallback_reason: None,
            }
        );
        for (decision, want) in [
            (
                gate("", ORIGIN, "user-1", 0, 10),
                FfiPushFallbackReason::Empty,
            ),
            (
                gate(&"a".repeat(129), ORIGIN, "user-1", 0, 10),
                FfiPushFallbackReason::TooLong,
            ),
            (
                gate("bad/ref", ORIGIN, "user-1", 0, 10),
                FfiPushFallbackReason::Malformed,
            ),
            (
                gate("okref", "https://other.example.com", "user-1", 0, 10),
                FfiPushFallbackReason::ServerMismatch,
            ),
            (
                gate("okref", ORIGIN, "user-2", 0, 10),
                FfiPushFallbackReason::AccountMismatch,
            ),
            (
                gate("okref", ORIGIN, "user-1", 10, 10),
                FfiPushFallbackReason::Expired,
            ),
        ] {
            assert_eq!(
                decision,
                FfiPushTargetDecision {
                    resolve_after_auth: false,
                    fallback_reason: Some(want),
                }
            );
        }
    }

    #[test]
    fn ffi_dedup_and_paths_and_bodies() {
        let dedup = FfiPushDedup::new();
        assert!(dedup.mark_if_new("ref-1".into()));
        assert!(!dedup.mark_if_new("ref-1".into()));
        assert!(!dedup.mark_if_new("bad ref".into()));
        assert!(dedup.mark_if_new("ref-2".into()));
        dedup.clear();
        assert!(dedup.mark_if_new("ref-1".into()));

        assert_eq!(push_device_attach_path(), "/api/v4/users/sessions/device");
        assert_eq!(push_target_resolve_path(), "/api/v4/push-targets/resolve");
        let id = lite_device_id_for_install(
            "android".into(),
            "123e4567-e89b-12d3-a456-426614174000".into(),
        )
        .unwrap();
        assert_eq!(id, "android_lite_123e4567e89b12d3a456426614174000:");
        let body = build_lite_device_attach_body(id.clone(), "tok123".into()).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"device_id": id, "token": "tok123", "client_kind": "lite"})
        );
        assert_eq!(
            build_lite_device_detach_body(id.clone()).unwrap(),
            format!("{{\"device_id\":\"{id}\"}}")
        );
        assert_eq!(
            build_push_target_resolve_body("Ab_c-1".into()).unwrap(),
            "{\"target_ref\":\"Ab_c-1\"}"
        );
        assert!(build_push_target_resolve_body("bad/ref".into()).is_err());

        let parsed = parse_resolved_push_target(
            br#"{"channel_id":"123e4567-e89b-12d3-a456-426614174000","post_id":"","team_id":"","expires_at_ms":99}"#
                .to_vec(),
        )
        .unwrap();
        assert_eq!(parsed.channel_id, "ne9rk39eucjp8jnsejubef4yyy");
        assert_eq!(parsed.post_id, "");
        assert_eq!(parsed.expires_at_ms, 99);
    }

    #[test]
    fn ffi_dedup_unmark_releases_only_target_ref() {
        let dedup = FfiPushDedup::new();
        assert!(dedup.mark_if_new("failed-ref".into()));
        assert!(dedup.mark_if_new("kept-ref".into()));
        assert!(!dedup.mark_if_new("failed-ref".into()));
        dedup.unmark("failed-ref".into());
        dedup.unmark("never-tracked".into());
        assert!(dedup.mark_if_new("failed-ref".into()));
        assert!(!dedup.mark_if_new("kept-ref".into()));
    }

    #[test]
    fn native_push_profile_flag_fail_closed() {
        let on = br#"{"Version":"9.5.0","NativePushProfile":"true"}"#;
        assert!(native_push_profile_supported(on.to_vec()));
        for off in [
            br#"{"Version":"9.5.0","NativePushProfile":"false"}"#.as_slice(),
            br#"{"Version":"9.5.0"}"#.as_slice(),
            br#"{"NativePushProfile":"true"}"#.as_slice(),
            b"not json".as_slice(),
            b"".as_slice(),
        ] {
            assert!(!native_push_profile_supported(off.to_vec()));
        }
    }
}
