//! Opaque native push target resolution for Proposed ADR-012 / issue #580.

use axum::{
    extract::{rejection::JsonRejection, State},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::{Deserialize, Serialize};

use super::extractors::MmAuthUser;
use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::encode_mm_id;
use crate::repositories::SessionRepository;
use crate::services::native_push::{is_valid_target_ref, target_token_hash};

#[derive(Debug, Deserialize)]
struct ResolveTargetRequest {
    target_ref: String,
}

#[derive(Debug, Serialize)]
struct ResolveTargetResponse {
    channel_id: String,
    post_id: String,
    team_id: String,
    expires_at_ms: i64,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/push-targets/resolve", post(resolve_push_target))
}

fn target_not_found() -> AppError {
    AppError::NotFound("Push target not found".to_string())
}

async fn resolve_push_target(
    State(state): State<AppState>,
    auth: MmAuthUser,
    body: Result<Json<ResolveTargetRequest>, JsonRejection>,
) -> Response {
    let input = match body {
        Ok(Json(input)) => input,
        Err(err) if err.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE => {
            return err.into_response();
        }
        Err(_) => {
            return AppError::BadRequest("Invalid push target body".to_string()).into_response();
        }
    };

    let result: ApiResult<_> = async {
        let sid = auth.sid.ok_or_else(target_not_found)?;
        if !is_valid_target_ref(&input.target_ref) {
            return Err(target_not_found());
        }
        let token_hash = target_token_hash(&input.target_ref);

        let row = SessionRepository::new(&state.db)
            .resolve_native_push_target(&token_hash, auth.user_id, sid)
            .await?
            .ok_or_else(target_not_found)?;

        // Match `mappers::From<Channel> for mm::Channel`: DM and group channels
        // report an empty `team_id` in v4 JSON.
        let team_id = match row.channel_type.as_str() {
            "direct" | "group" => String::new(),
            _ => encode_mm_id(row.team_id),
        };

        Ok((
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(ResolveTargetResponse {
                channel_id: encode_mm_id(row.channel_id),
                post_id: row.post_id.map(encode_mm_id).unwrap_or_default(),
                team_id,
                expires_at_ms: row.expires_at.timestamp_millis(),
            }),
        ))
    }
    .await;

    result.into_response()
}
