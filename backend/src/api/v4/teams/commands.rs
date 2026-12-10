use axum::{extract::Path, extract::State};

use crate::api::v4::extractors::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::parse_mm_or_uuid;

pub async fn autocomplete_team_commands(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(team_id): Path<String>,
) -> ApiResult<axum::response::Response> {
    let team_id = parse_mm_or_uuid(&team_id).ok_or(AppError::InvalidTeamId)?;
    super::ensure_team_member(&state, team_id, auth.user_id).await?;
    Ok(unsupported("team_commands"))
}
