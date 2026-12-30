//! UniFFI exports for #579 advanced messaging: threads, team search, reactions, pin/unpin,
//! status/notify_props, files/previews, capability flags, and 501 fallback detection.
//! Owned values only; every parser/builder is bounded in `core` and maps to non-leaking `FfiError`.
use crate::{
    protocol_ffi::{PostPageRecord, PostRecord, UserStatusRecord},
    FfiError,
};
use rustchat_lite_core::{
    advanced as adv,
    capabilities::{classify_status, CapabilityError, ClientCapabilities},
    models::UserStatus,
    protocol::PostPage,
};

macro_rules! rec {
    ($($name:ident { $($field:ident : $ty:ty),* $(,)? }),* $(,)?) => { $(
        #[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
        pub struct $name { $(pub $field: $ty),* }
    )* };
}

rec! {
    ThreadParticipantRecord { id: String, username: String },
    PostInThreadRecord { id: String, channel_id: String, user_id: String, message: String, create_at: i64 },
    ThreadRecord {
        id: String, reply_count: i64, last_reply_at: i64, last_viewed_at: i64,
        participants: Vec<ThreadParticipantRecord>, post: PostInThreadRecord,
        unread_replies: i64, unread_mentions: i64, is_following: bool,
    },
    ThreadListRecord { threads: Vec<ThreadRecord>, total: i64, total_unread_threads: i64, total_unread_mentions: i64 },
    SearchPostsPageRecord { order: Vec<String>, posts: Vec<PostRecord>, has_more: bool },
    ReactionRecord {
        user_id: String, post_id: String, emoji_name: String, create_at: i64,
        update_at: i64, delete_at: i64, channel_id: String, remote_id: String,
    },
    ValidatedAttachmentRecord {
        filename: String, extension: String, mime_type: String, size_bytes: i64, max_size_bytes: i64,
    },
    FileInfoRecord {
        id: String, user_id: String, post_id: String, channel_id: String, name: String,
        extension: String, size: i64, mime_type: String, width: i64, height: i64,
        has_preview_image: bool, create_at: i64, update_at: i64, delete_at: i64,
    },
    FileUploadRecord { file_infos: Vec<FileInfoRecord>, client_ids: Vec<String> },
    PreviewDecodePlanRecord {
        can_decode: bool, sample_size: i64, target_width: i64, target_height: i64, decoded_bytes: i64,
    },
    AdvancedCapabilityFlagsRecord {
        file_upload: bool, file_download: bool, user_statuses: bool, reactions: bool,
        max_reactions_per_post: i64, post_search_negotiated: bool,
    },
}

impl From<adv::Thread> for ThreadRecord {
    fn from(t: adv::Thread) -> Self {
        Self {
            id: t.id,
            reply_count: t.reply_count,
            last_reply_at: t.last_reply_at,
            last_viewed_at: t.last_viewed_at,
            participants: t
                .participants
                .into_iter()
                .map(|p| ThreadParticipantRecord {
                    id: p.id,
                    username: p.username,
                })
                .collect(),
            post: PostInThreadRecord {
                id: t.post.id,
                channel_id: t.post.channel_id,
                user_id: t.post.user_id,
                message: t.post.message,
                create_at: t.post.create_at,
            },
            unread_replies: t.unread_replies,
            unread_mentions: t.unread_mentions,
            is_following: t.is_following,
        }
    }
}

impl From<adv::ThreadListResponse> for ThreadListRecord {
    fn from(r: adv::ThreadListResponse) -> Self {
        Self {
            threads: r.threads.into_iter().map(Into::into).collect(),
            total: r.total,
            total_unread_threads: r.total_unread_threads,
            total_unread_mentions: r.total_unread_mentions,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ThreadPostsPageRecord {
    pub root: PostRecord,
    pub replies: Vec<PostRecord>,
    /// Root first, then this page's replies. The backend prepends root on every page, so callers
    /// accumulating pages should concatenate `replies` (or dedupe by ID) rather than concatenating
    /// `ordered_posts` raw.
    pub ordered_posts: Vec<PostRecord>,
    /// Canonical post IDs matching `ordered_posts` positions (includes the root ID on every page).
    pub order: Vec<String>,
    pub next_cursor: Option<String>,
}

impl From<adv::ThreadPostsPage> for ThreadPostsPageRecord {
    fn from(p: adv::ThreadPostsPage) -> Self {
        Self {
            root: p.root.into(),
            replies: p.replies.into_iter().map(Into::into).collect(),
            ordered_posts: p.ordered_posts.into_iter().map(Into::into).collect(),
            order: p.order,
            next_cursor: p.next_cursor,
        }
    }
}

impl From<adv::SearchPostsPage> for SearchPostsPageRecord {
    fn from(p: adv::SearchPostsPage) -> Self {
        let posts = p
            .order
            .iter()
            .filter_map(|id| p.posts.get(id))
            .cloned()
            .map(PostRecord::from)
            .collect();
        Self {
            order: p.order,
            posts,
            has_more: p.has_more,
        }
    }
}

impl From<adv::Reaction> for ReactionRecord {
    fn from(r: adv::Reaction) -> Self {
        Self {
            user_id: r.user_id,
            post_id: r.post_id,
            emoji_name: r.emoji_name,
            create_at: r.create_at,
            update_at: r.update_at,
            delete_at: r.delete_at,
            channel_id: r.channel_id,
            remote_id: r.remote_id,
        }
    }
}

impl From<adv::ValidatedAttachment> for ValidatedAttachmentRecord {
    fn from(a: adv::ValidatedAttachment) -> Self {
        Self {
            filename: a.filename,
            extension: a.extension,
            mime_type: a.mime_type,
            size_bytes: a.size_bytes.min(i64::MAX as u64) as i64,
            max_size_bytes: a.max_size_bytes.min(i64::MAX as u64) as i64,
        }
    }
}

impl From<adv::FileInfo> for FileInfoRecord {
    fn from(f: adv::FileInfo) -> Self {
        Self {
            id: f.id,
            user_id: f.user_id,
            post_id: f.post_id,
            channel_id: f.channel_id,
            name: f.name,
            extension: f.extension,
            size: f.size,
            mime_type: f.mime_type,
            width: f.width,
            height: f.height,
            has_preview_image: f.has_preview_image,
            create_at: f.create_at,
            update_at: f.update_at,
            delete_at: f.delete_at,
        }
    }
}

impl From<adv::FileUploadResponse> for FileUploadRecord {
    fn from(r: adv::FileUploadResponse) -> Self {
        Self {
            file_infos: r.file_infos.into_iter().map(Into::into).collect(),
            client_ids: r.client_ids,
        }
    }
}

impl From<adv::PreviewDecodePlan> for PreviewDecodePlanRecord {
    fn from(p: adv::PreviewDecodePlan) -> Self {
        Self {
            can_decode: p.can_decode,
            sample_size: p.sample_size,
            target_width: p.target_width,
            target_height: p.target_height,
            decoded_bytes: p.decoded_bytes,
        }
    }
}

fn to_per_page(value: i64, max: i64) -> u32 {
    value.clamp(1, max) as u32
}

// --- Threads ---

#[uniffi::export]
pub fn reply_post_path() -> String {
    adv::CREATE_POST_PATH.to_owned()
}

/// JSON body for `POST /api/v4/posts` reply. `root_id` required; `message` may be empty only when
/// `file_ids` non-empty; `client_msg_id` optional (trimmed, omitted if empty after trim, max 64 UTF-8
/// bytes after trim).
#[uniffi::export]
pub fn build_reply_body(
    channel_id: String,
    message: String,
    root_id: String,
    file_ids: Vec<String>,
    client_msg_id: Option<String>,
) -> Result<String, FfiError> {
    adv::build_reply_body(
        &channel_id,
        &message,
        &root_id,
        &file_ids,
        client_msg_id.as_deref(),
    )
    .map_err(FfiError::from)
}

/// `GET /api/v4/posts/{post_id}/thread?limit={1..=100}&cursor={optional MM id}` path+query. `post_id`
/// must be the ROOT post ID (not a reply ID); the backend prepends root on every page.
#[uniffi::export]
pub fn thread_posts_path(
    post_id: String,
    limit: i64,
    cursor: Option<String>,
) -> Result<String, FfiError> {
    adv::thread_posts_path(
        &post_id,
        to_per_page(limit, i64::from(adv::MAX_THREAD_LIMIT)),
        cursor.as_deref(),
    )
    .map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_thread_posts_page(bytes: Vec<u8>) -> Result<ThreadPostsPageRecord, FfiError> {
    adv::ThreadPostsPage::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn followed_threads_path(
    user_id: String,
    team_id: String,
    page: i64,
    per_page: i64,
    unread: bool,
) -> Result<String, FfiError> {
    let page = page.clamp(0, i64::from(u32::MAX));
    adv::followed_threads_path(
        &user_id,
        &team_id,
        page as u32,
        to_per_page(per_page, i64::from(adv::MAX_FOLLOWED_PER_PAGE)),
        unread,
    )
    .map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_thread_list(bytes: Vec<u8>) -> Result<ThreadListRecord, FfiError> {
    adv::ThreadListResponse::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_thread(bytes: Vec<u8>) -> Result<ThreadRecord, FfiError> {
    adv::Thread::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

/// Shared path for follow (`PUT` with no body) and unfollow (`DELETE`); both return `200 Thread`.
#[uniffi::export]
pub fn thread_following_path(
    user_id: String,
    team_id: String,
    thread_id: String,
) -> Result<String, FfiError> {
    adv::thread_following_path(&user_id, &team_id, &thread_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn thread_mark_read_path(
    user_id: String,
    team_id: String,
    thread_id: String,
    timestamp_ms: i64,
) -> Result<String, FfiError> {
    adv::thread_mark_read_path(&user_id, &team_id, &thread_id, timestamp_ms).map_err(FfiError::from)
}

// --- Team search ---

#[uniffi::export]
pub fn team_search_path(team_id: String) -> Result<String, FfiError> {
    adv::team_search_path(&team_id).map_err(FfiError::from)
}

/// JSON body for `POST /api/v4/teams/{team_id}/posts/search`. Plain substring terms (no operators),
/// 1..=256 trimmed non-empty chars without control chars; `per_page` clamped 1..=200 (default 50).
#[uniffi::export]
pub fn build_search_body(terms: String, page: i64, per_page: i64) -> Result<String, FfiError> {
    adv::build_search_body(
        &terms,
        page,
        to_per_page(per_page, i64::from(adv::MAX_SEARCH_PER_PAGE)),
    )
    .map_err(FfiError::from)
}

/// Parses search page; `has_more` is `raw order.len() == per_page` and items bounded to `per_page`.
/// Caller advances `page + 1` while `has_more` is true (server `next_post_id` is always `""`).
#[uniffi::export]
pub fn parse_search_posts_page(
    bytes: Vec<u8>,
    per_page: i64,
) -> Result<SearchPostsPageRecord, FfiError> {
    adv::SearchPostsPage::from_json(
        &bytes,
        to_per_page(per_page, i64::from(adv::MAX_SEARCH_PER_PAGE)),
    )
    .map(Into::into)
    .map_err(FfiError::from)
}

// --- Reactions ---

#[uniffi::export]
pub fn add_reaction_path() -> String {
    adv::ADD_REACTION_PATH.to_owned()
}

#[uniffi::export]
pub fn build_add_reaction_body(
    user_id: String,
    post_id: String,
    emoji_name: String,
) -> Result<String, FfiError> {
    adv::build_add_reaction_body(&user_id, &post_id, &emoji_name).map_err(FfiError::from)
}

#[uniffi::export]
pub fn remove_reaction_path(post_id: String, emoji_name: String) -> Result<String, FfiError> {
    adv::remove_reaction_path(&post_id, &emoji_name).map_err(FfiError::from)
}

#[uniffi::export]
pub fn list_reactions_path(post_id: String) -> Result<String, FfiError> {
    adv::list_reactions_path(&post_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_reaction(bytes: Vec<u8>) -> Result<ReactionRecord, FfiError> {
    adv::Reaction::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_reaction_list(bytes: Vec<u8>) -> Result<Vec<ReactionRecord>, FfiError> {
    adv::parse_reaction_list(&bytes)
        .map(|v| v.into_iter().map(Into::into).collect())
        .map_err(FfiError::from)
}

// --- Pin / unpin ---

#[uniffi::export]
pub fn pin_post_path(post_id: String) -> Result<String, FfiError> {
    adv::pin_post_path(&post_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn unpin_post_path(post_id: String) -> Result<String, FfiError> {
    adv::unpin_post_path(&post_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn pinned_posts_path(channel_id: String, page: i64, per_page: i64) -> Result<String, FfiError> {
    let page = page.clamp(0, i64::from(u32::MAX)) as u32;
    adv::pinned_posts_path(&channel_id, page, to_per_page(per_page, 100)).map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_pinned_posts(bytes: Vec<u8>) -> Result<PostPageRecord, FfiError> {
    PostPage::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

/// Validates `{"status":"OK"}` from pin/unpin, remove reaction, and update preferences.
#[uniffi::export]
pub fn parse_status_ok(bytes: Vec<u8>) -> Result<(), FfiError> {
    adv::parse_status_ok(&bytes).map_err(FfiError::from)
}

// --- Status & preferences ---

#[uniffi::export]
pub fn update_my_status_path() -> String {
    adv::UPDATE_MY_STATUS_PATH.to_owned()
}

#[uniffi::export]
pub fn build_status_body(status: String, user_id: Option<String>) -> Result<String, FfiError> {
    adv::build_status_body(&status, user_id.as_deref()).map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_user_status(bytes: Vec<u8>) -> Result<UserStatusRecord, FfiError> {
    UserStatus::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn user_preferences_path() -> String {
    adv::USER_PREFERENCES_PATH.to_owned()
}

/// Single-item array JSON body for `PUT /api/v4/users/me/preferences` (`value` in `all|mention|none`).
/// Response is `{"status":"OK"}` (verify with `parse_status_ok`).
#[uniffi::export]
pub fn build_push_preference_body(user_id: String, value: String) -> Result<String, FfiError> {
    adv::build_push_preference_body(&user_id, &value).map_err(FfiError::from)
}

#[uniffi::export]
pub fn profile_patch_path() -> String {
    adv::PROFILE_PATCH_PATH.to_owned()
}

/// Returns merged profile `notify_props` JSON object (preserves untouched keys). Server replaces
/// whole object on patch — pass through `build_profile_notify_props_patch` for the PUT body.
#[uniffi::export]
pub fn merge_profile_notify_props(
    current_json: String,
    push: Option<String>,
    email: Option<String>,
    desktop: Option<String>,
) -> Result<String, FfiError> {
    adv::merge_profile_notify_props(
        &current_json,
        push.as_deref(),
        email.as_deref(),
        desktop.as_deref(),
    )
    .map_err(FfiError::from)
}

/// Full `{"notify_props":{...}}` JSON body for `PUT /api/v4/users/me/patch` preserving existing keys.
#[uniffi::export]
pub fn build_profile_notify_props_patch(
    current_json: String,
    push: Option<String>,
    email: Option<String>,
    desktop: Option<String>,
) -> Result<String, FfiError> {
    adv::build_profile_notify_props_patch(
        &current_json,
        push.as_deref(),
        email.as_deref(),
        desktop.as_deref(),
    )
    .map_err(FfiError::from)
}

/// Returns merged channel `notify_props` JSON object; this string IS the PUT request body.
#[uniffi::export]
pub fn merge_channel_notify_props(
    current_json: String,
    push: Option<String>,
    mark_unread: Option<String>,
) -> Result<String, FfiError> {
    adv::merge_channel_notify_props(&current_json, push.as_deref(), mark_unread.as_deref())
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn channel_notify_props_path(channel_id: String, user_id: String) -> Result<String, FfiError> {
    adv::channel_notify_props_path(&channel_id, &user_id).map_err(FfiError::from)
}

// --- Files & previews ---

#[uniffi::export]
pub fn validate_attachment(
    filename: String,
    size_bytes: i64,
) -> Result<ValidatedAttachmentRecord, FfiError> {
    let size = u64::try_from(size_bytes).map_err(|_| FfiError::InvalidInput)?;
    adv::validate_attachment(&filename, size)
        .map(Into::into)
        .map_err(FfiError::from)
}

/// Checks total raw file bytes across one multipart upload batch <= 48 MiB (server whole-request cap 50 MiB).
#[uniffi::export]
pub fn validate_upload_batch_bytes(total_file_bytes: i64) -> Result<(), FfiError> {
    let total = u64::try_from(total_file_bytes).map_err(|_| FfiError::InvalidInput)?;
    adv::validate_upload_batch_bytes(total).map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_file_info(bytes: Vec<u8>) -> Result<FileInfoRecord, FfiError> {
    adv::FileInfo::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

#[uniffi::export]
pub fn parse_file_upload_response(bytes: Vec<u8>) -> Result<FileUploadRecord, FfiError> {
    adv::FileUploadResponse::from_json(&bytes)
        .map(Into::into)
        .map_err(FfiError::from)
}

/// Shared bounded image decode plan. Pass `target_max_dim` 1024 for preview or 400 for thumbnail.
/// `width == 0 || height == 0` returns `can_decode: false`; dimensions >8192 rejected.
#[uniffi::export]
pub fn preview_decode_plan(
    width: i64,
    height: i64,
    target_max_dim: i64,
) -> Result<PreviewDecodePlanRecord, FfiError> {
    adv::preview_decode_plan(width, height, target_max_dim)
        .map(Into::into)
        .map_err(FfiError::from)
}

/// Returns `"image"` (jpeg/png/webp/gif; gif first still frame only), `"text_metadata"` (`text/plain`),
/// or `"download_only"` (svg/html/pdf/zip/office/… never rendered).
#[uniffi::export]
pub fn file_preview_policy(mime_type: String) -> String {
    adv::file_preview_policy(&mime_type).to_owned()
}

#[uniffi::export]
pub fn file_preview_path(file_id: String) -> Result<String, FfiError> {
    adv::file_preview_path(&file_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn file_thumbnail_path(file_id: String) -> Result<String, FfiError> {
    adv::file_thumbnail_path(&file_id).map_err(FfiError::from)
}

/// Original download path (`GET /api/v4/files/{id}`): use ONLY on explicit user action and stream
/// to a bounded temp file (respecting `FileInfo.size` / server limits); never auto-render.
#[uniffi::export]
pub fn file_download_path(file_id: String) -> Result<String, FfiError> {
    adv::file_download_path(&file_id).map_err(FfiError::from)
}

#[uniffi::export]
pub fn file_info_path(file_id: String) -> Result<String, FfiError> {
    adv::file_info_path(&file_id).map_err(FfiError::from)
}

// --- Capabilities & unsupported-route detection ---

#[uniffi::export]
pub fn parse_advanced_capabilities(
    bytes: Vec<u8>,
) -> Result<AdvancedCapabilityFlagsRecord, FfiError> {
    ClientCapabilities::from_json(&bytes)
        .map(|c| AdvancedCapabilityFlagsRecord {
            file_upload: c.file_upload_enabled(),
            file_download: c.file_download_enabled(),
            user_statuses: c.status_enabled(),
            reactions: c.reactions_enabled(),
            max_reactions_per_post: i64::from(c.max_reactions_per_post()),
            post_search_negotiated: c.post_search_negotiated(),
        })
        .map_err(|e| match e {
            CapabilityError::Core(core) => FfiError::from(core),
            CapabilityError::IncompatibleVersion => FfiError::InvalidInput,
        })
}

/// True when HTTP status/`x-mm-compat` classifies as unsupported (`501` or `x-mm-compat: unsupported`).
/// Gate explicitly unsupported endpoints (`/users/notifications`, `/notifications/ack`) off entirely
/// and use this to detect route fallback for direct team search on servers that disable it.
#[uniffi::export]
pub fn is_unsupported_api_error(status: i64, compat_header: Option<String>) -> bool {
    let Ok(code) = u16::try_from(status) else {
        return false;
    };
    matches!(classify_status(code, None, compat_header.as_deref(), &[]), Err(f) if f.is_unsupported())
}
