// Existing route tests are kept beside their parsing helper in this module.
#![allow(clippy::items_after_test_module)]

use super::{encode_mm_id, mm, parse_mm_or_uuid, ApiResult, AppState, MmAuthUser};
use crate::models::post::PostResponse;
use crate::repositories::PostRepository;
use axum::{
    extract::{Path, Query, State},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
pub struct Pagination {
    pub page: Option<u64>,
    pub per_page: Option<u64>,
    /// Post ID to fetch posts before (for backward pagination)
    pub before: Option<String>,
    /// Post ID to fetch posts after (for forward pagination)  
    pub after: Option<String>,
    /// Timestamp in milliseconds to fetch posts since (for incremental sync)
    pub since: Option<i64>,
}

fn parse_since_timestamp(since: i64) -> ApiResult<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp_millis(since)
        .ok_or_else(|| crate::error::AppError::BadRequest("Invalid since timestamp".to_string()))
}

pub async fn get_posts(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(channel_id): Path<String>,
    Query(pagination): Query<Pagination>,
) -> ApiResult<Json<mm::PostList>> {
    let channel_id =
        parse_mm_or_uuid(&channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;

    let repo = PostRepository::new(state.db.clone());

    // Check channel membership first
    repo.require_channel_membership(channel_id, auth.user_id)
        .await?;

    let per_page = pagination.per_page.unwrap_or(60).min(200) as i64;

    // Determine query type based on pagination params
    let mut posts: Vec<PostResponse> = if let Some(since) = pagination.since {
        // Incremental sync: get posts created or edited since timestamp
        let since_time = parse_since_timestamp(since)?;

        repo.list_since(channel_id, since_time, per_page)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    } else if let Some(before) = &pagination.before {
        // Cursor pagination: get posts before a specific post
        let before_id = parse_mm_or_uuid(before).ok_or_else(|| {
            crate::error::AppError::BadRequest("Invalid before post_id".to_string())
        })?;

        let (before_time, before_seq) = repo
            .get_post_cursor(channel_id, before_id)
            .await?
            .ok_or_else(|| crate::error::AppError::BeforePostNotFound)?;

        repo.list_before(channel_id, before_time, before_seq, per_page)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    } else if let Some(after) = &pagination.after {
        // Cursor pagination: get posts after a specific post
        let after_id = parse_mm_or_uuid(after).ok_or_else(|| {
            crate::error::AppError::BadRequest("Invalid after post_id".to_string())
        })?;

        let (after_time, after_seq) = repo
            .get_post_cursor(channel_id, after_id)
            .await?
            .ok_or_else(|| crate::error::AppError::AfterPostNotFound)?;

        repo.list_after(channel_id, after_time, after_seq, per_page)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        // Standard page-based pagination
        let page = pagination.page.unwrap_or(0);
        let offset = (page * per_page as u64) as i64;

        repo.list_by_channel(channel_id, per_page, offset)
            .await?
            .into_iter()
            .map(Into::into)
            .collect()
    };

    crate::services::posts::populate_files(&state, &mut posts).await?;

    // Determine prev/next post IDs for pagination hints
    let (prev_post_id, next_post_id) = if !posts.is_empty() {
        let first_id = encode_mm_id(posts.first().unwrap().id);
        let last_id = encode_mm_id(posts.last().unwrap().id);
        // If using before/after, provide the opposite cursor
        if pagination.before.is_some() {
            (last_id, String::new())
        } else if pagination.after.is_some() {
            (String::new(), first_id)
        } else {
            (String::new(), String::new())
        }
    } else {
        (String::new(), String::new())
    };

    let (order, posts_map) = crate::api::v4::posts::build_mm_posts_map(&state, posts).await?;

    Ok(Json(mm::PostList {
        order,
        posts: posts_map,
        next_post_id,
        prev_post_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::parse_since_timestamp;
    use crate::error::AppError;

    #[test]
    fn parse_since_timestamp_accepts_epoch_millis() {
        let parsed = parse_since_timestamp(1_700_000_000_000).expect("valid timestamp");
        assert_eq!(parsed.timestamp_millis(), 1_700_000_000_000);
    }

    #[test]
    fn parse_since_timestamp_rejects_out_of_range_values() {
        let err = parse_since_timestamp(i64::MAX).expect_err("invalid timestamp should fail");
        assert!(
            matches!(err, AppError::BadRequest(message) if message == "Invalid since timestamp")
        );
    }
}

#[derive(Deserialize)]
pub struct PinnedPostsQuery {
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}

/// GET /channels/{channel_id}/pinned - Get pinned posts
pub async fn get_pinned_posts(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(channel_id): Path<String>,
    Query(query): Query<PinnedPostsQuery>,
) -> ApiResult<Json<mm::PostList>> {
    let channel_id =
        parse_mm_or_uuid(&channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;

    let repo = PostRepository::new(state.db.clone());

    // Verify membership
    repo.require_channel_membership(channel_id, auth.user_id)
        .await?;

    let per_page = query.per_page.unwrap_or(100).min(100) as i64;
    let page = query.page.unwrap_or(0) as i64;
    let offset = page * per_page;

    let mut posts: Vec<PostResponse> = repo
        .list_pinned_posts(channel_id, per_page, offset)
        .await?
        .into_iter()
        .map(|p| p.into())
        .collect();

    crate::services::posts::populate_files(&state, &mut posts).await?;

    let (order, posts_map) = crate::api::v4::posts::build_mm_posts_map(&state, posts).await?;

    Ok(Json(mm::PostList {
        order,
        posts: posts_map,
        next_post_id: String::new(),
        prev_post_id: String::new(),
    }))
}

/// Path for pin/unpin operations
#[derive(Deserialize)]
pub struct PinPath {
    pub channel_id: String,
    pub post_id: String,
}

/// POST /channels/{channel_id}/posts/{post_id}/pin - Pin a post
pub async fn pin_post(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(path): Path<PinPath>,
) -> ApiResult<impl IntoResponse> {
    // Mattermost 9.5 `saveIsPinnedPost` authorizes with
    // `SessionHasPermissionToChannelByPost(post_id, PermissionReadChannelContent)` and
    // ignores the channel id in the request path. Match that: the path id is parsed only
    // so malformed input still yields a 400, then authorization uses the post's real
    // channel. This stops a member of channel A from pinning a post in channel B.
    parse_mm_or_uuid(&path.channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;
    let post_id =
        parse_mm_or_uuid(&path.post_id).ok_or_else(|| crate::error::AppError::InvalidPostId)?;

    let repo = PostRepository::new(state.db.clone());

    let post_channel_id = repo
        .get_post_channel_id_optional(post_id)
        .await?
        .ok_or_else(|| crate::error::AppError::PostNotFound)?;

    // Verify membership on the post's real channel, not the path channel.
    repo.require_channel_membership(post_channel_id, auth.user_id)
        .await?;

    // Pin the post
    repo.pin_post(post_id).await?;

    Ok(Json(json!({"status": "OK"})))
}

/// POST /channels/{channel_id}/posts/{post_id}/unpin - Unpin a post
pub async fn unpin_post(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(path): Path<PinPath>,
) -> ApiResult<impl IntoResponse> {
    // Mattermost 9.5 `saveIsPinnedPost` authorizes with
    // `SessionHasPermissionToChannelByPost(post_id, PermissionReadChannelContent)` and
    // ignores the channel id in the request path. Match that: the path id is parsed only
    // so malformed input still yields a 400, then authorization uses the post's real
    // channel. This stops a member of channel A from unpinning a post in channel B.
    parse_mm_or_uuid(&path.channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;
    let post_id =
        parse_mm_or_uuid(&path.post_id).ok_or_else(|| crate::error::AppError::InvalidPostId)?;

    let repo = PostRepository::new(state.db.clone());

    let post_channel_id = repo
        .get_post_channel_id_optional(post_id)
        .await?
        .ok_or_else(|| crate::error::AppError::PostNotFound)?;

    // Verify membership on the post's real channel, not the path channel.
    repo.require_channel_membership(post_channel_id, auth.user_id)
        .await?;

    // Unpin the post
    repo.unpin_post(post_id).await?;

    Ok(Json(json!({"status": "OK"})))
}
