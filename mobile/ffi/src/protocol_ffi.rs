//! UniFFI exports for #575 protocol DTOs, REST models, capabilities, HTTP classification, and WS events.
use super::FfiError;
#[rustfmt::skip]
use rustchat_lite_core::{capabilities::{classify_status, ApiErrorKind, CapabilityError, ClientCapabilities}, events::{parse_ws_frame, WsEvent}, models::{self, SessionInfo, Team, TeamUnread, UserStatus}, protocol::{Channel, Post, PostPage}};

macro_rules! rec {
    ($($name:ident { $($field:ident : $ty:ty),* $(,)? }),* $(,)?) => { $(
        #[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
        pub struct $name { $(pub $field: $ty),* }
    )* };
}

rec! {
    ChannelRecord { id: String, team_id: String, channel_type: String, display_name: String, name: String, header: String, purpose: String, last_post_at: i64 },
    PostRecord { id: String, channel_id: String, user_id: String, root_id: String, message: String, post_type: String, create_at: i64, update_at: i64, delete_at: i64, is_pinned: bool, file_ids: Vec<String> },
    PostPageRecord { order: Vec<String>, posts: Vec<PostRecord>, oldest_post_id: Option<String>, newest_post_id: Option<String> },
    TeamRecord { id: String, name: String, display_name: String, team_type: String },
    TeamUnreadRecord { team_id: String, msg_count: i64, mention_count: i64 },
    UserStatusRecord { user_id: String, status: String, manual: bool, last_activity_at: i64 },
    SessionInfoRecord { id: String, user_id: String, device_id: String, create_at: i64, expires_at: i64, last_activity_at: i64, is_oauth: bool },
    CapabilityFlagsRecord { mm_version: String, oidc: bool, google_oauth: bool, office365_oauth: bool },
    HttpStatusRecord { ok: bool, kind: String, status: i64, retry_after_ms: Option<i64>, retryable: bool },
    WsEventRecord {
        kind: String, is_snapshot_refresh: bool, seq: Option<i64>, post: Option<PostRecord>,
        channel_id: Option<String>, user_id: Option<String>, post_id: Option<String>,
        connection_id: Option<String>, reason: Option<String>, last_seq: Option<i64>,
        status: Option<String>, msg_count: Option<i64>, mention_count: Option<i64>,
        channel_type: Option<String>, sender_name: Option<String>, server_version: Option<String>,
        event_name: Option<String>,
    },
}

macro_rules! conv {
    ($core:ty => $ffi:ident { $($f:ident),* $(,)? }) => {
        impl From<$core> for $ffi {
            fn from(v: $core) -> Self { Self { $($f: v.$f),* } }
        }
    };
}

conv!(Channel => ChannelRecord { id, team_id, channel_type, display_name, name, header, purpose, last_post_at });
conv!(Post => PostRecord { id, channel_id, user_id, root_id, message, post_type, create_at, update_at, delete_at, is_pinned, file_ids });
conv!(Team => TeamRecord { id, name, display_name, team_type });
conv!(TeamUnread => TeamUnreadRecord { team_id, msg_count, mention_count });
conv!(UserStatus => UserStatusRecord { user_id, status, manual, last_activity_at });
conv!(SessionInfo => SessionInfoRecord { id, user_id, device_id, create_at, expires_at, last_activity_at, is_oauth });

impl From<PostPage> for PostPageRecord {
    #[rustfmt::skip]
    fn from(page: PostPage) -> Self {
        let oldest_post_id = page.order.iter().filter_map(|id| page.posts.get(id)).min_by_key(|p| p.create_at).map(|p| p.id.clone());
        let newest_post_id = page.order.iter().filter_map(|id| page.posts.get(id)).max_by_key(|p| p.create_at).map(|p| p.id.clone());
        let posts = page.order.iter().filter_map(|id| page.posts.get(id)).cloned().map(PostRecord::from).collect();
        Self { order: page.order, posts, oldest_post_id, newest_post_id }
    }
}
impl From<ClientCapabilities> for CapabilityFlagsRecord {
    #[rustfmt::skip]
    fn from(c: ClientCapabilities) -> Self {
        Self { mm_version: c.mm_version().to_owned(), oidc: c.oidc_enabled(), google_oauth: c.google_oauth_enabled(), office365_oauth: c.office365_oauth_enabled() }
    }
}
impl WsEventRecord {
    #[rustfmt::skip]
    fn base(kind: &str) -> Self {
        Self { kind: kind.into(), is_snapshot_refresh: false, seq: None, post: None, channel_id: None, user_id: None, post_id: None, connection_id: None, reason: None, last_seq: None, status: None, msg_count: None, mention_count: None, channel_type: None, sender_name: None, server_version: None, event_name: None }
    }
}
impl From<WsEvent> for WsEventRecord {
    #[rustfmt::skip]
    fn from(ev: WsEvent) -> Self {
        let is_snapshot_refresh = ev.is_snapshot_refresh();
        let mut r = match ev {
            WsEvent::Hello { seq, connection_id, server_version } => Self { seq: Some(seq), connection_id: Some(connection_id), server_version: Some(server_version), ..Self::base("hello") },
            WsEvent::ResyncRequired { reason, connection_id, last_seq } => Self { reason: Some(reason), connection_id: Some(connection_id), last_seq, ..Self::base("resync_required") },
            WsEvent::Posted { seq, post, channel_type, sender_name } => Self { seq: Some(seq), post: Some(post.into()), channel_type: Some(channel_type), sender_name: Some(sender_name), ..Self::base("posted") },
            WsEvent::PostEdited { seq, post } => Self { seq: Some(seq), post: Some(post.into()), ..Self::base("post_edited") },
            WsEvent::PostDeleted { seq, post } => Self { seq: Some(seq), post: Some(post.into()), ..Self::base("post_deleted") },
            WsEvent::PostUnread { seq, channel_id, post_id, msg_count, mention_count } => Self { seq: Some(seq), channel_id: Some(channel_id), post_id: Some(post_id), msg_count: Some(msg_count), mention_count: Some(mention_count), ..Self::base("post_unread") },
            WsEvent::ChannelViewed { seq, channel_id } => Self { seq: Some(seq), channel_id: Some(channel_id), ..Self::base("channel_viewed") },
            WsEvent::StatusChange { seq, user_id, status } => Self { seq: Some(seq), user_id: Some(user_id), status: Some(status), ..Self::base("status_change") },
            WsEvent::Other { event, seq } => Self { event_name: Some(event), seq, ..Self::base("other") },
        };
        r.is_snapshot_refresh = is_snapshot_refresh;
        r
    }
}

#[uniffi::export]
#[rustfmt::skip]
pub fn parse_channel(bytes: Vec<u8>) -> Result<ChannelRecord, FfiError> { Channel::from_json(&bytes).map(Into::into).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_post(bytes: Vec<u8>) -> Result<PostRecord, FfiError> { Post::from_json(&bytes).map(Into::into).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_post_page(bytes: Vec<u8>) -> Result<PostPageRecord, FfiError> { PostPage::from_json(&bytes).map(Into::into).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_channel_list(bytes: Vec<u8>) -> Result<Vec<ChannelRecord>, FfiError> { models::parse_channel_list(&bytes).map(|v| v.into_iter().map(Into::into).collect()).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_team_list(bytes: Vec<u8>) -> Result<Vec<TeamRecord>, FfiError> { models::parse_team_list(&bytes).map(|v| v.into_iter().map(Into::into).collect()).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_team_unread(bytes: Vec<u8>) -> Result<TeamUnreadRecord, FfiError> { TeamUnread::from_json(&bytes).map(Into::into).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_status_list(bytes: Vec<u8>) -> Result<Vec<UserStatusRecord>, FfiError> { models::parse_status_list(&bytes).map(|v| v.into_iter().map(Into::into).collect()).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_session_list(bytes: Vec<u8>) -> Result<Vec<SessionInfoRecord>, FfiError> { models::parse_session_list(&bytes).map(|v| v.into_iter().map(Into::into).collect()).map_err(FfiError::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_client_capabilities(bytes: Vec<u8>) -> Result<CapabilityFlagsRecord, FfiError> {
    ClientCapabilities::from_json(&bytes).map(Into::into).map_err(|e| match e {
        CapabilityError::Core(c) => c.into(),
        CapabilityError::IncompatibleVersion => FfiError::InvalidInput,
    })
}
#[uniffi::export]
#[rustfmt::skip]
pub fn classify_http_status(status: i64, retry_after_header: Option<String>, compat_header: Option<String>) -> HttpStatusRecord {
    let Ok(code) = u16::try_from(status) else {
        return HttpStatusRecord {
            ok: false,
            kind: "malformed_response".into(),
            status,
            retry_after_ms: None,
            retryable: false,
        };
    };
    match classify_status(
        code,
        retry_after_header.as_deref(),
        compat_header.as_deref(),
        &[],
    ) {
        Ok(()) => HttpStatusRecord {
            ok: true,
            kind: "ok".into(),
            status: i64::from(code),
            retry_after_ms: None,
            retryable: false,
        },
        Err(f) => {
            let kind = match f.kind {
                ApiErrorKind::InvalidRequest => "invalid_request",
                ApiErrorKind::Unauthorized => "unauthorized",
                ApiErrorKind::Forbidden => "forbidden",
                ApiErrorKind::NotFound => "not_found",
                ApiErrorKind::Conflict => "conflict",
                ApiErrorKind::RateLimited => "rate_limited",
                ApiErrorKind::Unsupported => "unsupported",
                ApiErrorKind::Server => "server",
                ApiErrorKind::MalformedResponse => "malformed_response",
            };
            HttpStatusRecord {
                ok: false,
                kind: kind.into(),
                status: f.status.map(i64::from).unwrap_or(status),
                retry_after_ms: f.retry_after_ms.map(|v| v.min(i64::MAX as u64) as i64),
                retryable: f.is_retryable(),
            }
        }
    }
}
#[uniffi::export]
#[rustfmt::skip]
pub fn posts_page_query(before_id: Option<String>, after_id: Option<String>, per_page: i64) -> Result<String, FfiError> {
    let per_page = per_page.clamp(1, i64::from(models::MAX_PER_PAGE)) as u32;
    models::posts_page_query(before_id.as_deref(), after_id.as_deref(), per_page).map_err(FfiError::from)
}
#[uniffi::export]
#[rustfmt::skip]
pub fn shrink_per_page_on_oversize(current: i64) -> Option<i64> { u32::try_from(current).ok().and_then(models::shrink_per_page_on_oversize).map(i64::from) }
#[uniffi::export]
#[rustfmt::skip]
pub fn parse_ws_event(bytes: Vec<u8>) -> Result<WsEventRecord, FfiError> { parse_ws_frame(&bytes).map(Into::into).map_err(FfiError::from) }
