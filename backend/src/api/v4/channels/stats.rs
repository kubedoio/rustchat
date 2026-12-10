use axum::{
    extract::{Path, State},
    Json,
};

use super::{encode_mm_id, mm, parse_mm_or_uuid, ApiResult, AppState, MmAuthUser};

pub async fn get_channel_stats(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(channel_id): Path<String>,
) -> ApiResult<Json<mm::ChannelStats>> {
    let channel_id =
        parse_mm_or_uuid(&channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;
    let is_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(channel_id)
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    if !is_member {
        return Err(crate::error::AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }

    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM channel_members WHERE channel_id = $1")
            .bind(channel_id)
            .fetch_one(&state.db)
            .await?;

    Ok(Json(mm::ChannelStats {
        channel_id: encode_mm_id(channel_id),
        member_count,
    }))
}

pub async fn get_channel_timezones(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(channel_id): Path<String>,
) -> ApiResult<axum::response::Response> {
    let channel_id =
        parse_mm_or_uuid(&channel_id).ok_or_else(|| crate::error::AppError::InvalidChannelId)?;
    ensure_channel_member(&state, channel_id, auth.user_id).await?;
    Ok(crate::api::v4::stubs::unsupported("channel_timezones"))
}

/// Require the caller to belong to the channel before a compatibility stub
/// returns its standard 501, mirroring the membership gate on real handlers.
async fn ensure_channel_member(
    state: &AppState,
    channel_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> ApiResult<()> {
    let repo = crate::repositories::ChannelRepository::new(&state.db);
    if !repo.is_channel_member(channel_id, user_id).await? {
        return Err(crate::error::AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }
    Ok(())
}
