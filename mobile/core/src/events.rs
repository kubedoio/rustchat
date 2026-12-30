//! Issue #575 bounded WebSocket event parsing pinned to backend `v0.6.2` (`9c818eb9`).
use crate::{normalize_mm_id, protocol::Post, CoreError as E};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{from_slice, from_value, Value};

/// 4 MiB cap (`PostPage::MAX_PAGE_BYTES`); worst-case JSON escaping can exceed 4 MiB and fails closed.
pub const MAX_WS_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Validated WS event; unknown events land in `Other` (shells refresh unread/snapshot on hints).
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub enum WsEvent {
    Hello { seq: i64, connection_id: String, server_version: String },
    /// Replay-state resync only (ADR-009: even reason `session_expired` is replay expiry, not auth expiry).
    ResyncRequired { reason: String, connection_id: String, last_seq: Option<i64> },
    Posted { seq: i64, post: Post, channel_type: String, sender_name: String },
    PostEdited { seq: i64, post: Post },
    PostDeleted { seq: i64, post: Post },
    PostUnread { seq: i64, channel_id: String, post_id: String, msg_count: i64, mention_count: i64 },
    ChannelViewed { seq: i64, channel_id: String },
    StatusChange { seq: i64, user_id: String, status: String },
    Other { event: String, seq: Option<i64> },
}
impl WsEvent {
    /// True for every `ResyncRequired` reason per ADR-009 and `realtime-delivery.md` (§4): unknown and
    /// `session_expired` reasons all mean replay-state snapshot refresh on a still-authenticated socket.
    /// Auth termination arrives only via WS close 1008/4001/4002/4003 or HTTP 401, never `resync_required`.
    pub fn is_snapshot_refresh(&self) -> bool {
        matches!(self, Self::ResyncRequired { .. })
    }
}
macro_rules! raw {
    ($($n:ident { $($f:ident : $t:ty),* }),* $(,)?) => { $(
        #[derive(Deserialize, Default)]
        struct $n { $($f: $t),* }
    )* };
}
raw! {
    RawBcast { channel_id: Option<String> },
    RawHello { connection_id: String, server_version: String },
    RawResync { reason: String, connection_id: String, last_seq: Option<i64> },
    RawPosted { post: String, channel_type: String, sender_name: String },
    RawPostStr { post: String },
    RawChannel { channel_id: String },
    RawUnread { channel_id: String, post_id: String, msg_count: i64, mention_count: i64 },
    RawStatus { user_id: String, status: String },
}
#[derive(Deserialize)]
#[rustfmt::skip]
struct RawFrame {
    event: String,
    seq: Option<i64>,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    broadcast: RawBcast,
}
fn token_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_graphic())
}
fn de<T: DeserializeOwned>(v: Value) -> Result<T, E> {
    from_value(v).map_err(|_| E::InvalidInput)
}
fn post_of(bc: Option<&str>, s: &str) -> Result<Post, E> {
    let post = Post::from_json(s.as_bytes())?;
    if let Some(bc) = bc.filter(|c| !c.is_empty()) {
        if normalize_mm_id(bc)? != post.channel_id {
            return Err(E::InvalidInput);
        }
    }
    Ok(post)
}

/// Parses one bounded WebSocket frame; errors never echo frame text, IDs, or content.
#[rustfmt::skip]
pub fn parse_ws_frame(bytes: &[u8]) -> Result<WsEvent, E> {
    let (actual, max) = (bytes.len(), MAX_WS_FRAME_BYTES);
    if actual == 0 { return Err(E::EmptyInput); }
    if actual > max { return Err(E::InputTooLarge { actual, max }); }
    let raw: RawFrame = from_slice(bytes).map_err(|_| E::InvalidJson)?;
    if !token_ok(&raw.event, 64) || raw.seq.is_some_and(|n| n < 0) { return Err(E::InvalidInput); }
    let (oseq, data, bc_s) = (raw.seq, raw.data, raw.broadcast.channel_id); let bc = bc_s.as_deref(); let s = oseq.ok_or(E::InvalidInput);
    Ok(match raw.event.as_str() {
        "hello" => {
            let RawHello { connection_id, server_version } = de(data)?;
            if !token_ok(&connection_id, 64) || !token_ok(&server_version, 64) { return Err(E::InvalidInput); }
            WsEvent::Hello { seq: s?, connection_id, server_version }
        }
        "resync_required" => {
            let RawResync { reason, connection_id, last_seq } = de(data)?;
            let r_ok = !reason.is_empty() && reason.len() <= 64 && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            if !r_ok || !token_ok(&connection_id, 64) || last_seq.is_some_and(|n| n < 0) { return Err(E::InvalidInput); }
            WsEvent::ResyncRequired { reason, connection_id, last_seq }
        }
        "posted" => {
            let RawPosted { post, channel_type, sender_name } = de(data)?;
            let post = post_of(bc, &post)?;
            if !token_ok(&channel_type, 16) { return Err(E::InvalidInput); }
            WsEvent::Posted { seq: s?, post, channel_type, sender_name }
        }
        "post_edited" | "post_deleted" => {
            let post = post_of(bc, &de::<RawPostStr>(data)?.post)?;
            let (seq, event) = (s?, raw.event.as_str());
            if event == "post_edited" { WsEvent::PostEdited { seq, post } } else { WsEvent::PostDeleted { seq, post } }
        }
        "post_unread" => {
            let RawUnread { channel_id, post_id, msg_count, mention_count } = de(data)?;
            let (channel_id, post_id) = (normalize_mm_id(&channel_id)?, normalize_mm_id(&post_id)?);
            WsEvent::PostUnread { seq: s?, channel_id, post_id, msg_count, mention_count }
        }
        "channel_viewed" => {
            let RawChannel { channel_id } = de(data)?;
            WsEvent::ChannelViewed { seq: s?, channel_id: normalize_mm_id(&channel_id)? }
        }
        "status_change" => {
            let RawStatus { user_id, status } = de(data)?;
            if !token_ok(&status, 32) { return Err(E::InvalidInput); }
            WsEvent::StatusChange { seq: s?, user_id: normalize_mm_id(&user_id)?, status }
        }
        _ => WsEvent::Other { event: raw.event, seq: oseq },
    })
}
