//! Post reminder creation (`POST /users/{user_id}/posts/{post_id}/reminder`).

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;

use super::{parse_mm_or_uuid, ApiResult, AppError, AppState, MmAuthUser};
use crate::auth::policy::permissions;
use crate::repositories::PostRepository;

#[derive(Deserialize)]
pub struct PostReminderRequest {
    /// Mattermost shape (`model.PostReminder`): Unix seconds.
    #[serde(default)]
    pub target_time: Option<i64>,
    /// RustChat legacy alias: Unix milliseconds.
    #[serde(default)]
    pub target_at: Option<i64>,
}

impl PostReminderRequest {
    /// Resolve the requested instant. `target_time` is the Mattermost field and
    /// is interpreted in seconds, exactly like `time.Unix(targetTime, 0)`.
    fn target_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        if let Some(seconds) = self.target_time {
            return chrono::DateTime::from_timestamp(seconds, 0);
        }

        self.target_at
            .and_then(chrono::DateTime::from_timestamp_millis)
    }
}

pub(super) async fn set_post_reminder(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path((user_id_str, post_id_str)): Path<(String, String)>,
    Json(input): Json<PostReminderRequest>,
) -> ApiResult<impl axum::response::IntoResponse> {
    // Mattermost validates the post before the user/permission checks
    // (`RequirePostId().RequireUserId()`), so a malformed post id is rejected
    // even for a caller that could not act on it.
    let post_id =
        parse_mm_or_uuid(&post_id_str).ok_or_else(|| AppError::ValidationInvalidPostId)?;

    let target_user_id = if user_id_str == "me" {
        auth.user_id
    } else {
        parse_mm_or_uuid(&user_id_str).ok_or_else(|| AppError::ValidationInvalidUserId)?
    };

    // Mattermost gates reminders to another user on `edit_other_users`, held by
    // the system-admin role.
    if target_user_id != auth.user_id && !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Cannot set reminder for others".to_string(),
        ));
    }

    let target_at = input
        .target_at()
        .ok_or(AppError::ValidationInvalidTargetAt)?;

    let repo = PostRepository::new(state.db.clone());

    // Mattermost authorizes reminder creation against the post's channel. Resolve the
    // post's real channel and require membership before writing the reminder. A missing
    // or deleted post and a post in a channel the caller cannot see both map to
    // PostNotFound so the response does not reveal channel/post existence.
    //
    // A system admin is allowed without a channel membership row, mirroring
    // `SessionHasPermissionToChannelByPost`, which falls back to the session's
    // own permissions.
    let channel_id = repo
        .get_post_channel_id_optional(post_id)
        .await?
        .ok_or(AppError::PostNotFound)?;
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        match repo
            .require_channel_membership(channel_id, auth.user_id)
            .await
        {
            Ok(_) => {}
            Err(AppError::NotAMember) => return Err(AppError::PostNotFound),
            Err(err) => return Err(err),
        }
    }

    repo.set_post_reminder(target_user_id, post_id, target_at)
        .await?;

    Ok(Json(serde_json::json!({"status": "OK"})))
}
