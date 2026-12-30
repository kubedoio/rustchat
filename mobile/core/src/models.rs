//! Issue #575 REST DTOs (`Team`, `TeamUnread`, `UserStatus`, `SessionInfo`) and pagination helpers.
//! Pin `v0.6.2` `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`. List parsers bound bytes and `MAX_LIST_ITEMS`
//! (1,000) and fail closed with `InputTooLarge`; single objects use 64 KiB `parse_bounded_json`.
use crate::{normalize_mm_id, parse_bounded_json, protocol::Channel, CoreError as E};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;
/// Max items in any parsed list (matches `PostPage::MAX_PAGE_ITEMS`).
pub const MAX_LIST_ITEMS: usize = 1_000;
/// Outer cap for team/channel arrays (channel items also individually capped by `Channel::from_json`).
pub const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
/// Outer cap for status/session arrays (1 MiB).
pub const MAX_META_LIST_BYTES: usize = 1024 * 1024;
/// Conservative page size (backend default 60 in `channels/posts.rs:44`).
pub const DEFAULT_PER_PAGE: u32 = 60;
/// Backend `per_page.min(200)` ceiling (`backend/src/api/v4/channels/posts.rs:44`).
pub const MAX_PER_PAGE: u32 = 200;

#[rustfmt::skip] fn ensure(ok: bool, e: E) -> Result<(), E> { ok.then_some(()).ok_or(e) }
/// Two-pass: `Vec<IgnoredAny>` is a ZST vec (zero element heap allocation), bounding count before DOM/field decode.
#[rustfmt::skip]
fn parse_list<T: DeserializeOwned>(bytes: &[u8], max: usize) -> Result<Vec<T>, E> {
    ensure(!bytes.is_empty(), E::EmptyInput)?;
    ensure(bytes.len() <= max, E::InputTooLarge { actual: bytes.len(), max })?;
    let n = serde_json::from_slice::<Vec<serde::de::IgnoredAny>>(bytes).map_err(|_| E::InvalidJson)?.len();
    ensure(n <= MAX_LIST_ITEMS, E::InputTooLarge { actual: n, max: MAX_LIST_ITEMS })?;
    serde_json::from_slice(bytes).map_err(|_| E::InvalidJson)
}
#[rustfmt::skip]
#[derive(Deserialize)]
struct RawTeam { id: String, name: String, display_name: String, #[serde(rename = "type")] team_type: String }
/// Validated `mm::Team` (`models.rs:29-44`, no `member_count` on wire); `team_type` `O`/`I` (`mappers.rs:214-224`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Team { pub id: String, pub name: String, pub display_name: String, pub team_type: String }
#[rustfmt::skip]
impl Team { pub fn from_json(bytes: &[u8]) -> Result<Self, E> { Self::try_from(parse_bounded_json::<RawTeam>(bytes)?) } }
impl TryFrom<RawTeam> for Team {
    type Error = E;
    #[rustfmt::skip]
    fn try_from(r: RawTeam) -> Result<Self, E> {
        let id = normalize_mm_id(&r.id)?;
        ensure(!r.name.is_empty() && r.name.len() <= 128 && !r.display_name.is_empty(), E::InvalidInput)?;
        ensure(matches!(r.team_type.as_str(), "O" | "I"), E::InvalidInput)?;
        Ok(Self { id, name: r.name, display_name: r.display_name, team_type: r.team_type })
    }
}
#[rustfmt::skip]
#[derive(Deserialize)]
struct RawTeamUnread { team_id: String, msg_count: i64, mention_count: i64 }
/// Non-negative `mm::TeamUnread` (`models.rs:173-182`); extra count fields ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct TeamUnread { pub team_id: String, pub msg_count: i64, pub mention_count: i64 }
#[rustfmt::skip]
impl TeamUnread { pub fn from_json(bytes: &[u8]) -> Result<Self, E> { Self::try_from(parse_bounded_json::<RawTeamUnread>(bytes)?) } }
impl TryFrom<RawTeamUnread> for TeamUnread {
    type Error = E;
    #[rustfmt::skip]
    fn try_from(r: RawTeamUnread) -> Result<Self, E> {
        let team_id = normalize_mm_id(&r.team_id)?;
        ensure(r.msg_count >= 0 && r.mention_count >= 0, E::InvalidInput)?;
        Ok(Self { team_id, msg_count: r.msg_count, mention_count: r.mention_count })
    }
}
#[rustfmt::skip]
#[derive(Deserialize)]
struct RawUserStatus { user_id: String, status: String, manual: bool, last_activity_at: i64 }
/// `UserStatusResponse` (`v4/status.rs:59-65`); `dnd_end_time` optional and ignored (always 0 in backend).
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct UserStatus { pub user_id: String, pub status: String, pub manual: bool, pub last_activity_at: i64 }
#[rustfmt::skip]
impl UserStatus { pub fn from_json(bytes: &[u8]) -> Result<Self, E> { Self::try_from(parse_bounded_json::<RawUserStatus>(bytes)?) } }
impl TryFrom<RawUserStatus> for UserStatus {
    type Error = E;
    #[rustfmt::skip]
    fn try_from(r: RawUserStatus) -> Result<Self, E> {
        let user_id = normalize_mm_id(&r.user_id)?;
        let tok = !r.status.is_empty() && r.status.len() <= 32
            && r.status.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        ensure(tok && r.last_activity_at >= 0, E::InvalidInput)?;
        Ok(Self { user_id, status: r.status, manual: r.manual, last_activity_at: r.last_activity_at })
    }
}
#[rustfmt::skip]
#[derive(Deserialize)]
struct RawSessionInfo { id: String, user_id: String, device_id: String, create_at: i64, expires_at: i64, last_activity_at: i64, is_oauth: bool, #[serde(default)] token: Option<String> }
/// Non-secret session metadata (`session_json` in `users/sessions.rs:181-208`); `token` never stored.
/// Missing/`""` token accepted; non-empty token rejected fail-closed so token material never enters the DTO.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct SessionInfo { pub id: String, pub user_id: String, pub device_id: String, pub create_at: i64, pub expires_at: i64, pub last_activity_at: i64, pub is_oauth: bool }
#[rustfmt::skip]
impl SessionInfo { pub fn from_json(bytes: &[u8]) -> Result<Self, E> { Self::try_from(parse_bounded_json::<RawSessionInfo>(bytes)?) } }
impl TryFrom<RawSessionInfo> for SessionInfo {
    type Error = E;
    #[rustfmt::skip]
    fn try_from(r: RawSessionInfo) -> Result<Self, E> {
        ensure(r.token.as_deref().is_none_or(str::is_empty), E::InvalidInput)?;
        ensure(r.create_at >= 0 && r.expires_at >= 0 && r.last_activity_at >= 0, E::InvalidInput)?;
        Ok(Self { id: normalize_mm_id(&r.id)?, user_id: normalize_mm_id(&r.user_id)?, device_id: r.device_id, create_at: r.create_at, expires_at: r.expires_at, last_activity_at: r.last_activity_at, is_oauth: r.is_oauth })
    }
}
#[rustfmt::skip]
pub fn parse_team_list(bytes: &[u8]) -> Result<Vec<Team>, E> { parse_list::<RawTeam>(bytes, MAX_LIST_BYTES)?.into_iter().map(Team::try_from).collect() }
/// Bounded `users/me/channels` list reusing `Channel::from_json` per item (canonical IDs, D/G vs O/P rules).
#[rustfmt::skip]
pub fn parse_channel_list(bytes: &[u8]) -> Result<Vec<Channel>, E> {
    parse_list::<Value>(bytes, MAX_LIST_BYTES)?.into_iter().map(|v| Channel::from_json(&serde_json::to_vec(&v).map_err(|_| E::InvalidJson)?)).collect()
}
/// Bounded `POST /users/status/ids` array (`v4/status.rs:668` returns `Json<Vec<UserStatusResponse>>`).
#[rustfmt::skip]
pub fn parse_status_list(bytes: &[u8]) -> Result<Vec<UserStatus>, E> { parse_list::<RawUserStatus>(bytes, MAX_META_LIST_BYTES)?.into_iter().map(UserStatus::try_from).collect() }
#[rustfmt::skip]
pub fn parse_session_list(bytes: &[u8]) -> Result<Vec<SessionInfo>, E> { parse_list::<RawSessionInfo>(bytes, MAX_META_LIST_BYTES)?.into_iter().map(SessionInfo::try_from).collect() }

/// Query suffix WITH leading `?`, e.g. `?per_page=60&before=<canonical_id>` (plain page `?per_page=N`).
/// Cursor branches in `get_posts` (`channels/posts.rs:46-90`) never read `page` (default 0 otherwise), so `page`
/// is omitted; `before`+`after` rejected (`InvalidInput`) since backend would silently ignore `after`.
#[rustfmt::skip]
pub fn posts_page_query(before_id: Option<&str>, after_id: Option<&str>, per_page: u32) -> Result<String, E> {
    ensure(before_id.is_none() || after_id.is_none(), E::InvalidInput)?;
    let mut q = format!("?per_page={}", per_page.clamp(1, MAX_PER_PAGE));
    if let Some(b) = before_id { q.push_str(&format!("&before={}", normalize_mm_id(b)?)); }
    if let Some(a) = after_id { q.push_str(&format!("&after={}", normalize_mm_id(a)?)); }
    Ok(q)
}
/// Halves `per_page` after `PostPage` `InputTooLarge` (4 MiB `MAX_PAGE_BYTES` or 1,000 `MAX_PAGE_ITEMS`);
/// `None` at/below floor 20 tells callers to stop shrinking and surface the error.
#[rustfmt::skip]
pub fn shrink_per_page_on_oversize(current: u32) -> Option<u32> { (current > 20).then_some(current / 2) }
