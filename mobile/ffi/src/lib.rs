//! UniFFI boundary for disposable G1 Lite prototype.
//! FFI safety boundary: all cross-FFI inputs/outputs are owned values (`String`,
//! `Vec<u8>`, UniFFI records, flat `FfiError`); no borrowed pointers or manual lifetime
//! sharing. UniFFI 0.33 macro glue handles unsafe buffer conversions; `core` pre-validates
//! lengths/chars before parsing and returns typed errors, never panicking on bad input.
use rustchat_lite_core::{CoreError, LiteUser, PostDraft};
pub mod advanced_ffi;
pub mod auth_ffi;
pub mod protocol_ffi;
pub mod push_ffi;
pub mod session_sync_ffi;
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("invalid input")]
    InvalidInput,
    #[error("input exceeds size limit")]
    InputTooLarge,
    #[error("invalid JSON payload")]
    InvalidJson,
    #[error("invalid Mattermost/v4 ID")]
    InvalidId,
}
impl From<CoreError> for FfiError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::EmptyInput | CoreError::InvalidInput => Self::InvalidInput,
            CoreError::InputTooLarge { .. } => Self::InputTooLarge,
            CoreError::InvalidJson => Self::InvalidJson,
            CoreError::InvalidId => Self::InvalidId,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiteUserRecord {
    pub id: String,
    pub username: String,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PostDraftRecord {
    pub channel_id: String,
    pub message: String,
    pub root_id: Option<String>,
}
#[uniffi::export]
pub fn parse_user(bytes: Vec<u8>) -> Result<LiteUserRecord, FfiError> {
    let user = LiteUser::from_json(&bytes).map_err(FfiError::from)?;
    let (id, username) = (user.id, user.username);
    Ok(LiteUserRecord { id, username })
}
#[uniffi::export]
pub fn build_post_draft(
    channel_id: String,
    message: String,
    root_id: String,
) -> Result<PostDraftRecord, FfiError> {
    let d = PostDraft::new(&channel_id, &message, &root_id).map_err(FfiError::from)?;
    let (channel_id, message, root_id) = (d.channel_id, d.message, d.root_id);
    Ok(PostDraftRecord {
        channel_id,
        message,
        root_id,
    })
}
#[uniffi::export]
pub fn normalize_id(id: String) -> Result<String, FfiError> {
    rustchat_lite_core::normalize_mm_id(&id).map_err(FfiError::from)
}
uniffi::setup_scaffolding!();
#[cfg(test)]
mod tests {
    use super::*;
    use rustchat_lite_core::{MAX_JSON_BYTES, MAX_MESSAGE_CHARS};
    use FfiError::*;
    const USER: &[u8] = br#"{"id":"NE9RK39EUCJP8JNSEJUBEF4YYY","username":"alice_dev","create_at":1766600000000,"props":{"k":"v"},"notify_props":{},"extra":[1]}"#;
    #[test]
    fn ffi_boundary_paths_and_bounds() {
        let u = parse_user(USER.to_vec()).unwrap();
        assert_eq!(u.id, "ne9rk39eucjp8jnsejubef4yyy");
        assert_eq!(u.username, "alice_dev");
        let uuid = "123e4567-e89b-12d3-a456-426614174000";
        assert_eq!(
            normalize_id(uuid.into()).unwrap(),
            "ne9rk39eucjp8jnsejubef4yyy"
        );
        assert!(matches!(normalize_id("bad id".into()), Err(InvalidId)));
        let big = vec![0u8; MAX_JSON_BYTES + 1];
        assert_eq!(parse_user(big), Err(InputTooLarge));
        assert_eq!(parse_user(b"{broken".to_vec()), Err(InvalidJson));
        assert_eq!(parse_user(vec![0xff, 0xfe]), Err(InvalidJson));
        assert_eq!(parse_user(Vec::new()), Err(InvalidInput));
        let ch = "ne9rk39eucjp8jnsejubef4yyy";
        let ok = build_post_draft(ch.into(), "hello".into(), "".into()).unwrap();
        assert_eq!(ok.root_id, None);
        let reply = build_post_draft(ch.into(), "re".into(), uuid.into()).unwrap();
        assert_eq!(reply.root_id.as_deref(), Some("ne9rk39eucjp8jnsejubef4yyy"));
        let bad_ch = build_post_draft("bad".into(), "hi".into(), "".into());
        assert_eq!(bad_ch, Err(InvalidId));
        let ws = build_post_draft(ch.into(), "  ".into(), "".into());
        assert_eq!(ws, Err(InvalidInput));
        let over = build_post_draft(ch.into(), "x".repeat(MAX_MESSAGE_CHARS + 1), "".into());
        assert_eq!(over, Err(InputTooLarge));
        assert!(build_post_draft(ch.into(), "x".repeat(MAX_MESSAGE_CHARS), "".into()).is_ok());
    }
}
