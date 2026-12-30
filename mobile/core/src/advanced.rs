//! Issue #579 advanced messaging core models, validators, request builders, and response parsers.
//! Pure Rust + serde/serde_json; pin verified against backend at `d96a1b05` (`origin/main`).
//! All errors are non-leaking `CoreError` variants (never echo terms, filenames, emoji, or content).

use crate::{
    normalize_mm_id, parse_bounded_json, protocol::Post, protocol::PostPage, CoreError as E,
    MAX_JSON_BYTES, MAX_MESSAGE_CHARS, MAX_USERNAME_BYTES,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_THREAD_LIMIT: u32 = 60;
pub const MAX_THREAD_LIMIT: u32 = 100;
pub const DEFAULT_FOLLOWED_PER_PAGE: u32 = 25;
pub const MAX_FOLLOWED_PER_PAGE: u32 = 100;
pub const DEFAULT_SEARCH_PER_PAGE: u32 = 50;
pub const MAX_SEARCH_PER_PAGE: u32 = 200;
pub const MAX_SEARCH_TERMS_CHARS: usize = 256;
pub const MAX_EMOJI_NAME_BYTES: usize = 64;
pub const MAX_FILE_BATCH_ITEMS: usize = 10;
pub const SERVER_MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const SERVER_MAX_DOCUMENT_BYTES: u64 = 25 * 1024 * 1024;
pub const SERVER_MAX_ZIP_BYTES: u64 = 50 * 1024 * 1024;
/// Conservative client per-file cap for `zip` (server per-file cap is 50 MiB, but whole multipart
/// request body `LARGE_BODY_LIMIT` is 50 MiB including boundaries/headers).
pub const CLIENT_MAX_ZIP_FILE_BYTES: u64 = 48 * 1024 * 1024;
/// Conservative client total file-bytes budget per upload batch (leaves >=2 MiB multipart overhead).
pub const MAX_UPLOAD_BATCH_FILE_BYTES: u64 = 48 * 1024 * 1024;
/// Server image decode dimension guard (`backend/src/api/v4/files.rs` `MAX_IMAGE_DECODE_DIMENSION`).
pub const MAX_SOURCE_IMAGE_DIMENSION: u32 = 8192;
pub const DEFAULT_PREVIEW_TARGET_DIM: u32 = 1024;
pub const THUMBNAIL_PREVIEW_TARGET_DIM: u32 = 400;
pub const MAX_DECODED_RGBA_BYTES: u64 = 16 * 1024 * 1024;

const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
const MAX_PAGE_BYTES: usize = PostPage::MAX_PAGE_BYTES;
const MAX_PAGE_ITEMS: usize = PostPage::MAX_PAGE_ITEMS;
const MAX_PATH_PAGE: u32 = 10_000_000;

fn ensure(ok: bool, err: E) -> Result<(), E> {
    ok.then_some(()).ok_or(err)
}

fn parse_capped<T: DeserializeOwned>(bytes: &[u8], max: usize) -> Result<T, E> {
    ensure(!bytes.is_empty(), E::EmptyInput)?;
    ensure(
        bytes.len() <= max,
        E::InputTooLarge {
            actual: bytes.len(),
            max,
        },
    )?;
    serde_json::from_slice(bytes).map_err(|_| E::InvalidJson)
}

fn to_json<T: Serialize>(value: &T) -> Result<String, E> {
    serde_json::to_string(value).map_err(|_| E::InvalidJson)
}

fn norm_opt(s: &str) -> Result<String, E> {
    if s.is_empty() {
        Ok(String::new())
    } else {
        normalize_mm_id(s)
    }
}

/// Normalizes a path user segment: exact `"me"` or a canonical 26-char MM / 36-char UUID ID.
/// Rejects slashes, query chars, whitespace, and control chars without percent-encoding tricks.
pub fn normalize_user_segment(user_id: &str) -> Result<String, E> {
    if user_id == "me" {
        Ok("me".to_owned())
    } else {
        normalize_mm_id(user_id)
    }
}

pub fn is_valid_status(status: &str) -> bool {
    matches!(status, "online" | "away" | "dnd" | "offline")
}

pub fn is_valid_push_value(value: &str) -> bool {
    matches!(value, "all" | "mention" | "none")
}

fn is_valid_email_value(value: &str) -> bool {
    matches!(value, "true" | "false")
}

fn is_valid_desktop_value(value: &str) -> bool {
    matches!(value, "default" | "all" | "mention" | "none")
}

/// Strict Mattermost DELETE-path emoji short name: 1..=64 bytes of `[a-zA-Z0-9-_+]`
/// (`validate_emoji_name` in `backend/src/api/v4/posts/reactions.rs`). Never percent-encodes.
pub fn validate_emoji_short_name(emoji_name: &str) -> Result<(), E> {
    let ok = !emoji_name.is_empty()
        && emoji_name.len() <= MAX_EMOJI_NAME_BYTES
        && emoji_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+'));
    ensure(ok, E::InvalidInput)
}

/// Add-reaction body emoji validation: 1..=64 bytes, no control chars (server also accepts literal
/// Unicode emoji names via `get_short_name_for_emoji`/`is_valid_emoji_name`).
pub fn validate_emoji_body_name(emoji_name: &str) -> Result<(), E> {
    ensure(!emoji_name.trim().is_empty(), E::InvalidInput)?;
    ensure(
        emoji_name.len() <= MAX_EMOJI_NAME_BYTES,
        E::InputTooLarge {
            actual: emoji_name.len(),
            max: MAX_EMOJI_NAME_BYTES,
        },
    )?;
    ensure(!emoji_name.chars().any(char::is_control), E::InvalidInput)
}

// ---------------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------------

pub const CREATE_POST_PATH: &str = "/api/v4/posts";

#[derive(Serialize)]
struct ReplyBody<'a> {
    channel_id: &'a str,
    message: &'a str,
    root_id: &'a str,
    file_ids: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    client_msg_id: Option<&'a str>,
}

/// `POST /api/v4/posts` reply body with required non-empty `root_id` (`PostDraft` allows `""`, so
/// replies use this dedicated builder). `message` may be empty/whitespace ONLY when `file_ids` is
/// non-empty (`posting.rs` rule). `file_ids` max 10 (server default `max_file_count`); `client_msg_id`
/// optional (trimmed, omitted if empty after trim, max 64 UTF-8 bytes after trim without interior
/// control chars, matching `posting.rs` `id.len() > 64` check). Returns JSON string.
pub fn build_reply_body(
    channel_id: &str,
    message: &str,
    root_id: &str,
    file_ids: &[String],
    client_msg_id: Option<&str>,
) -> Result<String, E> {
    let channel_id = normalize_mm_id(channel_id)?;
    ensure(!root_id.trim().is_empty(), E::InvalidInput)?;
    let root_id = normalize_mm_id(root_id)?;
    ensure(
        message.chars().count() <= MAX_MESSAGE_CHARS,
        E::InputTooLarge {
            actual: message.chars().count(),
            max: MAX_MESSAGE_CHARS,
        },
    )?;
    ensure(
        !message.trim().is_empty() || !file_ids.is_empty(),
        E::InvalidInput,
    )?;
    ensure(
        file_ids.len() <= MAX_FILE_BATCH_ITEMS,
        E::InputTooLarge {
            actual: file_ids.len(),
            max: MAX_FILE_BATCH_ITEMS,
        },
    )?;
    let mut canon_files = Vec::with_capacity(file_ids.len());
    for f in file_ids {
        canon_files.push(normalize_mm_id(f)?);
    }
    let client_msg_id = client_msg_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(c) = client_msg_id {
        ensure(
            c.len() <= 64,
            E::InputTooLarge {
                actual: c.len(),
                max: 64,
            },
        )?;
        ensure(!c.chars().any(char::is_control), E::InvalidInput)?;
    }
    to_json(&ReplyBody {
        channel_id: &channel_id,
        message,
        root_id: &root_id,
        file_ids: &canon_files,
        client_msg_id,
    })
}

/// `GET /api/v4/posts/{post_id}/thread` path+query. `post_id` must be the ROOT post ID (not a reply
/// ID); the backend prepends the root post to every thread page.
pub fn thread_posts_path(post_id: &str, limit: u32, cursor: Option<&str>) -> Result<String, E> {
    let post_id = normalize_mm_id(post_id)?;
    let mut q = format!(
        "/api/v4/posts/{post_id}/thread?limit={}",
        limit.clamp(1, MAX_THREAD_LIMIT)
    );
    if let Some(c) = cursor.filter(|s| !s.is_empty()) {
        q.push_str(&format!("&cursor={}", normalize_mm_id(c)?));
    }
    Ok(q)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadPostsPage {
    pub root: Post,
    pub replies: Vec<Post>,
    /// Deduplicated ordered posts for this page: root first, then replies in server `order`. The
    /// backend prepends root on every page, so callers accumulating pages should concatenate
    /// `replies` (or dedupe by ID) rather than concatenating `ordered_posts` raw.
    pub ordered_posts: Vec<Post>,
    /// Canonical post IDs matching `ordered_posts` positions (includes the root ID on every page).
    pub order: Vec<String>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct RawThreadPostsPage {
    order: Vec<String>,
    posts: BTreeMap<String, Value>,
    #[serde(default)]
    next_cursor: Option<String>,
}

impl ThreadPostsPage {
    /// Bounded by 4 MiB `MAX_PAGE_BYTES` and 1,000 raw items. Deduplicates `order` preserving first
    /// occurrence, verifies root (`root_id == ""`) first and replies belonging to `root.id`.
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        let raw: RawThreadPostsPage = parse_capped(bytes, MAX_PAGE_BYTES)?;
        ensure(
            raw.order.len() <= MAX_PAGE_ITEMS,
            E::InputTooLarge {
                actual: raw.order.len(),
                max: MAX_PAGE_ITEMS,
            },
        )?;
        ensure(
            raw.posts.len() <= MAX_PAGE_ITEMS,
            E::InputTooLarge {
                actual: raw.posts.len(),
                max: MAX_PAGE_ITEMS,
            },
        )?;
        let mut by_id: BTreeMap<String, Post> = BTreeMap::new();
        for (k, v) in raw.posts {
            let p = Post::from_json(&serde_json::to_vec(&v).map_err(|_| E::InvalidJson)?)?;
            ensure(normalize_mm_id(&k)? == p.id, E::InvalidId)?;
            ensure(by_id.insert(p.id.clone(), p).is_none(), E::InvalidId)?;
        }
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        let mut ordered_posts = Vec::new();
        for id in &raw.order {
            let id = normalize_mm_id(id)?;
            if seen.insert(id.clone()) {
                let p = by_id.get(&id).ok_or(E::InvalidInput)?.clone();
                order.push(id);
                ordered_posts.push(p);
            }
        }
        let root = ordered_posts.first().ok_or(E::EmptyInput)?.clone();
        ensure(root.root_id.is_empty(), E::InvalidInput)?;
        let replies = ordered_posts[1..].to_vec();
        ensure(
            replies.iter().all(|r| r.root_id == root.id),
            E::InvalidInput,
        )?;
        let next_cursor = match raw.next_cursor.filter(|s| !s.is_empty()) {
            Some(c) => Some(normalize_mm_id(&c)?),
            None => None,
        };
        Ok(Self {
            root,
            replies,
            ordered_posts,
            order,
            next_cursor,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadParticipant {
    pub id: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostInThread {
    pub id: String,
    pub channel_id: String,
    pub user_id: String,
    pub message: String,
    pub create_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub reply_count: i64,
    pub last_reply_at: i64,
    pub last_viewed_at: i64,
    pub participants: Vec<ThreadParticipant>,
    pub post: PostInThread,
    pub unread_replies: i64,
    pub unread_mentions: i64,
    pub is_following: bool,
}

#[derive(Deserialize)]
struct RawParticipant {
    id: String,
    username: String,
}

#[derive(Deserialize)]
struct RawPostInThread {
    id: String,
    channel_id: String,
    user_id: String,
    message: String,
    create_at: i64,
}

#[derive(Deserialize)]
struct RawThread {
    id: String,
    reply_count: i64,
    last_reply_at: i64,
    last_viewed_at: i64,
    #[serde(default)]
    participants: Vec<RawParticipant>,
    post: RawPostInThread,
    unread_replies: i64,
    unread_mentions: i64,
    #[serde(default)]
    is_following: Option<bool>,
}

impl TryFrom<RawThread> for Thread {
    type Error = E;
    fn try_from(r: RawThread) -> Result<Self, E> {
        ensure(
            r.reply_count >= 0 && r.unread_replies >= 0 && r.unread_mentions >= 0,
            E::InvalidInput,
        )?;
        ensure(
            r.last_reply_at >= 0 && r.last_viewed_at >= 0 && r.post.create_at >= 0,
            E::InvalidInput,
        )?;
        ensure(
            r.participants.len() <= MAX_PAGE_ITEMS,
            E::InputTooLarge {
                actual: r.participants.len(),
                max: MAX_PAGE_ITEMS,
            },
        )?;
        let mut seen = BTreeSet::new();
        let mut participants = Vec::new();
        for p in r.participants {
            let id = normalize_mm_id(&p.id)?;
            ensure(
                !p.username.is_empty() && p.username.len() <= MAX_USERNAME_BYTES,
                E::InvalidInput,
            )?;
            if seen.insert(id.clone()) {
                participants.push(ThreadParticipant {
                    id,
                    username: p.username,
                });
            }
        }
        Ok(Self {
            id: normalize_mm_id(&r.id)?,
            reply_count: r.reply_count,
            last_reply_at: r.last_reply_at,
            last_viewed_at: r.last_viewed_at,
            participants,
            post: PostInThread {
                id: normalize_mm_id(&r.post.id)?,
                channel_id: normalize_mm_id(&r.post.channel_id)?,
                user_id: normalize_mm_id(&r.post.user_id)?,
                message: r.post.message,
                create_at: r.post.create_at,
            },
            unread_replies: r.unread_replies,
            unread_mentions: r.unread_mentions,
            is_following: r.is_following.unwrap_or(false),
        })
    }
}

impl Thread {
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        Self::try_from(parse_bounded_json::<RawThread>(bytes)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadListResponse {
    pub threads: Vec<Thread>,
    pub total: i64,
    pub total_unread_threads: i64,
    pub total_unread_mentions: i64,
}

#[derive(Deserialize)]
struct RawThreadListResponse {
    #[serde(default)]
    threads: Vec<RawThread>,
    total: i64,
    total_unread_threads: i64,
    total_unread_mentions: i64,
}

impl ThreadListResponse {
    /// Uses 2 MiB list byte bound (25 threads with participants exceed 64 KiB) and <=100 threads
    /// (server clamps `per_page` to 100). Pass `per_page` (clamped 1..=100) to bound returned items.
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        let raw: RawThreadListResponse = parse_capped(bytes, MAX_LIST_BYTES)?;
        ensure(
            raw.threads.len() <= MAX_FOLLOWED_PER_PAGE as usize,
            E::InputTooLarge {
                actual: raw.threads.len(),
                max: MAX_FOLLOWED_PER_PAGE as usize,
            },
        )?;
        ensure(
            raw.total >= 0 && raw.total_unread_threads >= 0 && raw.total_unread_mentions >= 0,
            E::InvalidInput,
        )?;
        Ok(Self {
            threads: raw
                .threads
                .into_iter()
                .map(Thread::try_from)
                .collect::<Result<_, _>>()?,
            total: raw.total,
            total_unread_threads: raw.total_unread_threads,
            total_unread_mentions: raw.total_unread_mentions,
        })
    }
}

pub fn followed_threads_path(
    user_id: &str,
    team_id: &str,
    page: u32,
    per_page: u32,
    unread: bool,
) -> Result<String, E> {
    let u = normalize_user_segment(user_id)?;
    let t = normalize_mm_id(team_id)?;
    let page = page.min(MAX_PATH_PAGE);
    let per_page = per_page.clamp(1, MAX_FOLLOWED_PER_PAGE);
    Ok(format!(
        "/api/v4/users/{u}/teams/{t}/threads?page={page}&per_page={per_page}&unread={unread}"
    ))
}

pub fn thread_following_path(user_id: &str, team_id: &str, thread_id: &str) -> Result<String, E> {
    let u = normalize_user_segment(user_id)?;
    let t = normalize_mm_id(team_id)?;
    let th = normalize_mm_id(thread_id)?;
    Ok(format!(
        "/api/v4/users/{u}/teams/{t}/threads/{th}/following"
    ))
}

pub fn thread_mark_read_path(
    user_id: &str,
    team_id: &str,
    thread_id: &str,
    timestamp_ms: i64,
) -> Result<String, E> {
    ensure(timestamp_ms >= 0, E::InvalidInput)?;
    let u = normalize_user_segment(user_id)?;
    let t = normalize_mm_id(team_id)?;
    let th = normalize_mm_id(thread_id)?;
    Ok(format!(
        "/api/v4/users/{u}/teams/{t}/threads/{th}/read/{timestamp_ms}"
    ))
}

// ---------------------------------------------------------------------------
// Team search
// ---------------------------------------------------------------------------

pub fn team_search_path(team_id: &str) -> Result<String, E> {
    let t = normalize_mm_id(team_id)?;
    Ok(format!("/api/v4/teams/{t}/posts/search"))
}

#[derive(Serialize)]
struct SearchBody<'a> {
    terms: &'a str,
    page: u32,
    per_page: u32,
    is_or_search: bool,
    time_zone_offset: i32,
    include_deleted_channels: bool,
}

/// Validates plain-substring `terms` (trimmed non-empty, <=256 chars, no control chars; server does
/// `ILIKE %terms%` and escapes `%`/`_` — NO `in:`/`from:` operators). `page` clamps to `0..=10_000_000`,
/// `per_page` clamps to `1..=200` (recommended default `50`). Returns request JSON string.
pub fn build_search_body(terms: &str, page: i64, per_page: u32) -> Result<String, E> {
    let terms = terms.trim();
    ensure(!terms.is_empty(), E::InvalidInput)?;
    let chars = terms.chars().count();
    ensure(
        chars <= MAX_SEARCH_TERMS_CHARS,
        E::InputTooLarge {
            actual: chars,
            max: MAX_SEARCH_TERMS_CHARS,
        },
    )?;
    ensure(!terms.chars().any(char::is_control), E::InvalidInput)?;
    let page = page.clamp(0, i64::from(MAX_PATH_PAGE)) as u32;
    to_json(&SearchBody {
        terms,
        page,
        per_page: per_page.clamp(1, MAX_SEARCH_PER_PAGE),
        is_or_search: false,
        time_zone_offset: 0,
        include_deleted_channels: false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPostsPage {
    pub order: Vec<String>,
    pub posts: BTreeMap<String, Post>,
    pub has_more: bool,
}

impl SearchPostsPage {
    /// Server `next_post_id` is always `""` (`search.rs`), so callers advance `page + 1` while
    /// `has_more`. `has_more` is `raw order.len() == per_page` (clamped 1..=200); `order` and `posts`
    /// are bounded to at most `per_page` items. Uses 4 MiB page / 1,000 raw item caps via `PostPage`.
    pub fn from_json(bytes: &[u8], per_page: u32) -> Result<Self, E> {
        let per_page = per_page.clamp(1, MAX_SEARCH_PER_PAGE) as usize;
        let page = PostPage::from_json(bytes)?;
        let has_more = page.order.len() == per_page;
        let order: Vec<String> = page.order.into_iter().take(per_page).collect();
        let mut posts = page.posts;
        posts.retain(|id, _| order.contains(id));
        Ok(Self {
            order,
            posts,
            has_more,
        })
    }
}

// ---------------------------------------------------------------------------
// Reactions
// ---------------------------------------------------------------------------

pub const ADD_REACTION_PATH: &str = "/api/v4/reactions";

pub fn build_add_reaction_body(
    user_id: &str,
    post_id: &str,
    emoji_name: &str,
) -> Result<String, E> {
    // Server parses `user_id` with `parse_mm_or_uuid` and checks `== auth.user_id` ("me" rejected).
    let user_id = normalize_mm_id(user_id)?;
    let post_id = normalize_mm_id(post_id)?;
    validate_emoji_body_name(emoji_name)?;
    to_json(
        &serde_json::json!({ "user_id": user_id, "post_id": post_id, "emoji_name": emoji_name }),
    )
}

pub fn remove_reaction_path(post_id: &str, emoji_name: &str) -> Result<String, E> {
    let post_id = normalize_mm_id(post_id)?;
    validate_emoji_short_name(emoji_name)?;
    Ok(format!(
        "/api/v4/users/me/posts/{post_id}/reactions/{emoji_name}"
    ))
}

pub fn list_reactions_path(post_id: &str) -> Result<String, E> {
    let post_id = normalize_mm_id(post_id)?;
    Ok(format!("/api/v4/posts/{post_id}/reactions"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaction {
    pub user_id: String,
    pub post_id: String,
    pub emoji_name: String,
    pub create_at: i64,
    pub update_at: i64,
    pub delete_at: i64,
    pub channel_id: String,
    pub remote_id: String,
}

#[derive(Deserialize)]
struct RawReaction {
    user_id: String,
    post_id: String,
    emoji_name: String,
    create_at: i64,
    #[serde(default)]
    update_at: i64,
    #[serde(default)]
    delete_at: i64,
    #[serde(default)]
    channel_id: String,
    #[serde(default)]
    remote_id: String,
}

impl TryFrom<RawReaction> for Reaction {
    type Error = E;
    fn try_from(r: RawReaction) -> Result<Self, E> {
        validate_emoji_body_name(&r.emoji_name)?;
        ensure(
            r.create_at >= 0 && r.update_at >= 0 && r.delete_at >= 0 && r.remote_id.len() <= 128,
            E::InvalidInput,
        )?;
        Ok(Self {
            user_id: normalize_mm_id(&r.user_id)?,
            post_id: normalize_mm_id(&r.post_id)?,
            emoji_name: r.emoji_name,
            create_at: r.create_at,
            update_at: r.update_at,
            delete_at: r.delete_at,
            channel_id: norm_opt(&r.channel_id)?,
            remote_id: r.remote_id,
        })
    }
}

impl Reaction {
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        Self::try_from(parse_bounded_json::<RawReaction>(bytes)?)
    }
}

pub fn parse_reaction_list(bytes: &[u8]) -> Result<Vec<Reaction>, E> {
    let raw: Vec<RawReaction> = parse_capped(bytes, MAX_LIST_BYTES)?;
    ensure(
        raw.len() <= MAX_PAGE_ITEMS,
        E::InputTooLarge {
            actual: raw.len(),
            max: MAX_PAGE_ITEMS,
        },
    )?;
    raw.into_iter().map(Reaction::try_from).collect()
}

// ---------------------------------------------------------------------------
// Pin / unpin & common `{"status":"OK"}` acknowledgement
// ---------------------------------------------------------------------------

pub fn pin_post_path(post_id: &str) -> Result<String, E> {
    Ok(format!("/api/v4/posts/{}/pin", normalize_mm_id(post_id)?))
}

pub fn unpin_post_path(post_id: &str) -> Result<String, E> {
    Ok(format!("/api/v4/posts/{}/unpin", normalize_mm_id(post_id)?))
}

pub fn pinned_posts_path(channel_id: &str, page: u32, per_page: u32) -> Result<String, E> {
    let ch = normalize_mm_id(channel_id)?;
    Ok(format!(
        "/api/v4/channels/{ch}/pinned?page={}&per_page={}",
        page.min(MAX_PATH_PAGE),
        per_page.clamp(1, 100)
    ))
}

#[derive(Deserialize)]
struct RawStatusOk {
    status: String,
}

/// Validates `{"status":"OK"}` (`pin`/`unpin`, remove reaction, update preferences). Non-leaking.
pub fn parse_status_ok(bytes: &[u8]) -> Result<(), E> {
    let r: RawStatusOk = parse_bounded_json(bytes)?;
    ensure(r.status == "OK", E::InvalidInput)
}

// ---------------------------------------------------------------------------
// Status & preferences (`notify_props` merge)
// ---------------------------------------------------------------------------

pub const UPDATE_MY_STATUS_PATH: &str = "/api/v4/users/me/status";
pub const USER_PREFERENCES_PATH: &str = "/api/v4/users/me/preferences";
pub const PROFILE_PATCH_PATH: &str = "/api/v4/users/me/patch";

pub fn build_status_body(status: &str, user_id: Option<&str>) -> Result<String, E> {
    ensure(is_valid_status(status), E::InvalidInput)?;
    // `update_my_status` parses non-null `user_id` with `parse_mm_or_uuid` (rejects `"me"`) and
    // requires it to equal the authenticated user; `None` omits it for self.
    let uid = match user_id.filter(|s| !s.is_empty()) {
        Some(u) => Some(normalize_mm_id(u)?),
        None => None,
    };
    to_json(&serde_json::json!({ "status": status, "user_id": uid }))
}

pub fn build_push_preference_body(user_id: &str, value: &str) -> Result<String, E> {
    ensure(is_valid_push_value(value), E::InvalidInput)?;
    let uid = normalize_mm_id(user_id)?;
    // Server requires 1..=100 preference items (`MAX_UPDATE_PREFERENCES`); this builder emits 1.
    to_json(&[serde_json::json!({
        "user_id": uid,
        "category": "notifications",
        "name": "push",
        "value": value,
    })])
}

fn parse_notify_props_object(current_json: &str) -> Result<Map<String, Value>, E> {
    if current_json.trim().is_empty() {
        return Ok(Map::new());
    }
    ensure(
        current_json.len() <= MAX_JSON_BYTES,
        E::InputTooLarge {
            actual: current_json.len(),
            max: MAX_JSON_BYTES,
        },
    )?;
    serde_json::from_str::<Map<String, Value>>(current_json).map_err(|_| E::InvalidJson)
}

/// Merges profile `notify_props` while preserving existing keys (`desktop`/`email`/`mark_unread`/…).
/// Server `patch_me` overwrites the whole `notify_props` JSON column with `COALESCE($5, notify_props)`
/// (`users/profile.rs`), so callers MUST send the merged object back. `push` in `all|mention|none`,
/// `email` in `"true"|"false"` (string), `desktop` in `default|all|mention|none`. Input <=64 KiB.
pub fn merge_profile_notify_props(
    current_json: &str,
    push: Option<&str>,
    email: Option<&str>,
    desktop: Option<&str>,
) -> Result<String, E> {
    if let Some(v) = push {
        ensure(is_valid_push_value(v), E::InvalidInput)?;
    }
    if let Some(v) = email {
        ensure(is_valid_email_value(v), E::InvalidInput)?;
    }
    if let Some(v) = desktop {
        ensure(is_valid_desktop_value(v), E::InvalidInput)?;
    }
    let mut map = parse_notify_props_object(current_json)?;
    if let Some(v) = push {
        map.insert("push".into(), Value::String(v.into()));
    }
    if let Some(v) = email {
        map.insert("email".into(), Value::String(v.into()));
    }
    if let Some(v) = desktop {
        map.insert("desktop".into(), Value::String(v.into()));
    }
    to_json(&map)
}

/// Full JSON body `{"notify_props":{...merged...}}` for `PUT /api/v4/users/me/patch`.
pub fn build_profile_notify_props_patch(
    current_json: &str,
    push: Option<&str>,
    email: Option<&str>,
    desktop: Option<&str>,
) -> Result<String, E> {
    let merged = merge_profile_notify_props(current_json, push, email, desktop)?;
    let map: Map<String, Value> = serde_json::from_str(&merged).map_err(|_| E::InvalidJson)?;
    to_json(&serde_json::json!({ "notify_props": map }))
}

/// Merges channel `notify_props` while preserving `mark_unread` and other keys. Server
/// `update_member_notify_props` replaces `notify_props = $1` (`channel_repository.rs:468`), and the
/// PUT body IS the merged object itself (no wrapper). `push` in `all|mention|none`; `mark_unread`
/// (if provided) in `all|mention|none`.
pub fn merge_channel_notify_props(
    current_json: &str,
    push: Option<&str>,
    mark_unread: Option<&str>,
) -> Result<String, E> {
    if let Some(v) = push {
        ensure(is_valid_push_value(v), E::InvalidInput)?;
    }
    if let Some(v) = mark_unread {
        ensure(is_valid_push_value(v), E::InvalidInput)?;
    }
    let mut map = parse_notify_props_object(current_json)?;
    if let Some(v) = push {
        map.insert("push".into(), Value::String(v.into()));
    }
    if let Some(v) = mark_unread {
        map.insert("mark_unread".into(), Value::String(v.into()));
    }
    to_json(&map)
}

pub fn channel_notify_props_path(channel_id: &str, user_id: &str) -> Result<String, E> {
    let ch = normalize_mm_id(channel_id)?;
    let u = normalize_user_segment(user_id)?;
    Ok(format!("/api/v4/channels/{ch}/members/{u}/notify_props"))
}

// ---------------------------------------------------------------------------
// Files: extension/size pre-upload validation, FileInfo DTOs, bounded preview policy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAttachment {
    /// Safe basename (directory components on both `/` and `\` stripped).
    pub filename: String,
    /// Canonical lowercase extension.
    pub extension: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub max_size_bytes: u64,
}

/// Pre-upload filename + size validator matching `backend/src/api/file_validation.rs`
/// `ALLOWED_EXTENSIONS` and `constants.rs` limits:
/// - images `png,jpg,jpeg,gif,webp`: max 10 MiB
/// - docs `pdf,txt,md`: max 25 MiB
/// - `zip`: server per-file max 50 MiB, client conservative max 48 MiB (`CLIENT_MAX_ZIP_FILE_BYTES`)
///
/// Rejects `size_bytes == 0` (server size check is `size > max`, but image/pdf/zip fail magic-byte
/// sniffing on empty files; mobile uniformly rejects empty files), `svg`/office/executables,
/// hidden/dot-prefixed or dot/space-trailing names, NUL/control chars, and non-canonical stems.
/// `filename` is a Rust `String` (already UTF-8). Server still verifies magic bytes and full text
/// UTF-8 content on upload.
pub fn validate_attachment(filename: &str, size_bytes: u64) -> Result<ValidatedAttachment, E> {
    ensure(
        !filename.is_empty() && filename.len() <= 1024,
        E::InvalidInput,
    )?;
    ensure(!filename.chars().any(char::is_control), E::InvalidInput)?;
    ensure(size_bytes > 0, E::InvalidInput)?;
    let base = filename.rsplit(['/', '\\']).next().unwrap_or("");
    ensure(
        base == base.trim() && base.len() <= 255 && base.len() >= 3,
        E::InvalidInput,
    )?;
    ensure(
        !base.starts_with('.') && !base.ends_with('.'),
        E::InvalidInput,
    )?;
    let (stem, ext_raw) = base.rsplit_once('.').ok_or(E::InvalidInput)?;
    ensure(
        !stem.is_empty() && !stem.ends_with('.') && !stem.ends_with(' '),
        E::InvalidInput,
    )?;
    let ext = ext_raw.to_ascii_lowercase();
    let (mime, client_max) = match ext.as_str() {
        "png" => ("image/png", SERVER_MAX_IMAGE_BYTES),
        "jpg" | "jpeg" => ("image/jpeg", SERVER_MAX_IMAGE_BYTES),
        "gif" => ("image/gif", SERVER_MAX_IMAGE_BYTES),
        "webp" => ("image/webp", SERVER_MAX_IMAGE_BYTES),
        "pdf" => ("application/pdf", SERVER_MAX_DOCUMENT_BYTES),
        "txt" => ("text/plain", SERVER_MAX_DOCUMENT_BYTES),
        "md" => ("text/markdown", SERVER_MAX_DOCUMENT_BYTES),
        "zip" => ("application/zip", CLIENT_MAX_ZIP_FILE_BYTES),
        _ => return Err(E::InvalidInput),
    };
    if size_bytes > client_max {
        return Err(E::InputTooLarge {
            actual: usize::try_from(size_bytes).unwrap_or(usize::MAX),
            max: usize::try_from(client_max).unwrap_or(usize::MAX),
        });
    }
    Ok(ValidatedAttachment {
        filename: base.to_owned(),
        extension: ext,
        mime_type: mime.to_owned(),
        size_bytes,
        max_size_bytes: client_max,
    })
}

/// Checks total raw file bytes in one multipart upload against the 48 MiB client batch budget
/// (keeps whole request under server 50 MiB `LARGE_BODY_LIMIT`).
pub fn validate_upload_batch_bytes(total_file_bytes: u64) -> Result<(), E> {
    ensure(
        total_file_bytes <= MAX_UPLOAD_BATCH_FILE_BYTES,
        E::InputTooLarge {
            actual: usize::try_from(total_file_bytes).unwrap_or(usize::MAX),
            max: MAX_UPLOAD_BATCH_FILE_BYTES as usize,
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub id: String,
    pub user_id: String,
    pub post_id: String,
    pub channel_id: String,
    pub name: String,
    pub extension: String,
    pub size: i64,
    pub mime_type: String,
    pub width: i64,
    pub height: i64,
    pub has_preview_image: bool,
    pub create_at: i64,
    pub update_at: i64,
    pub delete_at: i64,
}

#[derive(Deserialize)]
struct RawFileInfo {
    id: String,
    user_id: String,
    #[serde(default)]
    post_id: String,
    #[serde(default)]
    channel_id: String,
    name: String,
    extension: String,
    size: i64,
    mime_type: String,
    #[serde(default)]
    width: i64,
    #[serde(default)]
    height: i64,
    #[serde(default)]
    has_preview_image: bool,
    create_at: i64,
    #[serde(default)]
    update_at: i64,
    #[serde(default)]
    delete_at: i64,
}

impl TryFrom<RawFileInfo> for FileInfo {
    type Error = E;
    fn try_from(r: RawFileInfo) -> Result<Self, E> {
        ensure(
            !r.name.is_empty() && r.name.len() <= 1024 && !r.name.chars().any(char::is_control),
            E::InvalidInput,
        )?;
        ensure(
            !r.extension.is_empty()
                && r.extension.len() <= 16
                && r.extension.bytes().all(|b| b.is_ascii_alphanumeric()),
            E::InvalidInput,
        )?;
        ensure(
            r.size >= 0 && r.size <= SERVER_MAX_ZIP_BYTES as i64,
            E::InvalidInput,
        )?;
        ensure(
            r.mime_type.len() <= 128 && r.width >= 0 && r.height >= 0,
            E::InvalidInput,
        )?;
        ensure(
            r.create_at >= 0 && r.update_at >= 0 && r.delete_at >= 0,
            E::InvalidInput,
        )?;
        Ok(Self {
            id: normalize_mm_id(&r.id)?,
            user_id: normalize_mm_id(&r.user_id)?,
            post_id: norm_opt(&r.post_id)?,
            channel_id: norm_opt(&r.channel_id)?,
            name: r.name,
            extension: r.extension.to_ascii_lowercase(),
            size: r.size,
            mime_type: r.mime_type,
            width: r.width,
            height: r.height,
            has_preview_image: r.has_preview_image,
            create_at: r.create_at,
            update_at: r.update_at,
            delete_at: r.delete_at,
        })
    }
}

impl FileInfo {
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        Self::try_from(parse_bounded_json::<RawFileInfo>(bytes)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUploadResponse {
    pub file_infos: Vec<FileInfo>,
    pub client_ids: Vec<String>,
}

#[derive(Deserialize)]
struct RawFileUploadResponse {
    #[serde(default)]
    file_infos: Vec<RawFileInfo>,
    #[serde(default)]
    client_ids: Vec<String>,
}

impl FileUploadResponse {
    /// 64 KiB `parse_bounded_json` cap (`mini_preview` is always `None` on server upload path) and
    /// at most `MAX_FILE_BATCH_ITEMS` (10) `file_infos` and `client_ids`.
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        let raw: RawFileUploadResponse = parse_bounded_json(bytes)?;
        ensure(
            raw.file_infos.len() <= MAX_FILE_BATCH_ITEMS,
            E::InputTooLarge {
                actual: raw.file_infos.len(),
                max: MAX_FILE_BATCH_ITEMS,
            },
        )?;
        ensure(
            raw.client_ids.len() <= MAX_FILE_BATCH_ITEMS,
            E::InputTooLarge {
                actual: raw.client_ids.len(),
                max: MAX_FILE_BATCH_ITEMS,
            },
        )?;
        ensure(
            raw.client_ids.iter().all(|c| c.len() <= 128),
            E::InvalidInput,
        )?;
        Ok(Self {
            file_infos: raw
                .file_infos
                .into_iter()
                .map(FileInfo::try_from)
                .collect::<Result<_, _>>()?,
            client_ids: raw.client_ids,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewDecodePlan {
    pub can_decode: bool,
    /// Power-of-two subsampling factor compatible with Android `inSampleSize`.
    pub sample_size: i64,
    pub target_width: i64,
    pub target_height: i64,
    /// RGBA byte count (`target_width * target_height * 4`), always <= 16 MiB when `can_decode`.
    pub decoded_bytes: i64,
}

/// Bounded image decode policy shared by Android and iOS. `width == 0 || height == 0` (non-previewable
/// dimensions) returns `can_decode: false` with zeroed sizes; negative or `>8192` source dimensions
/// fail closed (`InputTooLarge`/`InvalidInput`). `target_max_dim` clamps to `1..=2048` (pass
/// `DEFAULT_PREVIEW_TARGET_DIM` 1024 or `THUMBNAIL_PREVIEW_TARGET_DIM` 400). Chooses a power-of-two
/// `sample_size` so subsampled dimensions fit within `target_max_dim` and decoded RGBA <= 16 MiB.
pub fn preview_decode_plan(
    width: i64,
    height: i64,
    target_max_dim: i64,
) -> Result<PreviewDecodePlan, E> {
    ensure(width >= 0 && height >= 0, E::InvalidInput)?;
    if width == 0 || height == 0 {
        return Ok(PreviewDecodePlan {
            can_decode: false,
            sample_size: 1,
            target_width: 0,
            target_height: 0,
            decoded_bytes: 0,
        });
    }
    ensure(
        width <= i64::from(MAX_SOURCE_IMAGE_DIMENSION)
            && height <= i64::from(MAX_SOURCE_IMAGE_DIMENSION),
        E::InputTooLarge {
            actual: width.max(height) as usize,
            max: MAX_SOURCE_IMAGE_DIMENSION as usize,
        },
    )?;
    let cap = target_max_dim.clamp(1, 2048) as u64;
    let (w, h) = (width as u64, height as u64);
    let mut sample: u64 = 1;
    loop {
        let tw = w.div_ceil(sample);
        let th = h.div_ceil(sample);
        let bytes = tw.saturating_mul(th).saturating_mul(4);
        if tw <= cap && th <= cap && bytes <= MAX_DECODED_RGBA_BYTES {
            return Ok(PreviewDecodePlan {
                can_decode: true,
                sample_size: sample as i64,
                target_width: tw as i64,
                target_height: th as i64,
                decoded_bytes: bytes as i64,
            });
        }
        sample *= 2;
    }
}

/// Preview content policy: only static-decodable raster images (`image/jpeg|png|webp|gif`, gif
/// rendered as first still frame) get `"image"` preview; `"text/plain"` gets `"text_metadata"`
/// (never rendered HTML); everything else (SVG, HTML, office, pdf, zip, `text/markdown`, etc.) is
/// `"download_only"` (explicit user download to bounded temp file only).
pub fn file_preview_policy(mime_type: &str) -> &'static str {
    match mime_type {
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" => "image",
        "text/plain" => "text_metadata",
        _ => "download_only",
    }
}

pub fn file_preview_path(file_id: &str) -> Result<String, E> {
    Ok(format!(
        "/api/v4/files/{}/preview",
        normalize_mm_id(file_id)?
    ))
}

pub fn file_thumbnail_path(file_id: &str) -> Result<String, E> {
    Ok(format!(
        "/api/v4/files/{}/thumbnail",
        normalize_mm_id(file_id)?
    ))
}

pub fn file_download_path(file_id: &str) -> Result<String, E> {
    Ok(format!("/api/v4/files/{}", normalize_mm_id(file_id)?))
}

pub fn file_info_path(file_id: &str) -> Result<String, E> {
    Ok(format!("/api/v4/files/{}/info", normalize_mm_id(file_id)?))
}
