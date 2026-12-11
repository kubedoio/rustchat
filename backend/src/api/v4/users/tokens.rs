//! Personal access token CRUD for the owning user; only hashes persist.
//! PAT bearer authentication (E2-T5b) rejects disabled, revoked, and expired
//! tokens in the shared extractors even though this module only owns CRUD.

use axum::{
    extract::{rejection::JsonRejection, Path, Query, State},
    Json,
};
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{status_ok, MmAuthUser};
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use crate::models::session::{NewUserToken, UserToken};
use crate::repositories::TokenRepository;

#[derive(Deserialize)]
pub struct CreateTokenRequest {
    pub description: String,
    pub expires_at: Option<i64>,
}

#[derive(Deserialize)]
pub struct TokenIdRequest {
    pub token_id: String,
}
#[derive(Deserialize)]
pub struct SearchTokensRequest {
    pub term: String,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TokenPageQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

const DEFAULT_PER_PAGE: i64 = 60;
const MAX_PER_PAGE: i64 = 200;

impl TokenPageQuery {
    fn limit_offset(&self) -> (i64, i64) {
        limit_offset(self.page, self.per_page)
    }
}

fn limit_offset(page: Option<i64>, per_page: Option<i64>) -> (i64, i64) {
    let per_page = per_page.unwrap_or(DEFAULT_PER_PAGE).clamp(1, MAX_PER_PAGE);
    (per_page, page.unwrap_or(0).max(0).saturating_mul(per_page))
}

/// Map any axum JSON rejection to the 400 invalid-parameter contract.
fn invalid_json_body<T>(payload: Result<Json<T>, JsonRejection>) -> ApiResult<Json<T>> {
    payload.map_err(|_| AppError::BadRequest("Invalid token body".to_string()))
}

fn token_json(token: UserToken, secret: Option<String>) -> serde_json::Value {
    let mut value = serde_json::json!({
        "id": encode_mm_id(token.id),
        "user_id": encode_mm_id(token.user_id),
        "description": token.description,
        "is_active": token.is_active,
        "create_at": token.created_at.timestamp_millis(),
        "expires_at": token.expires_at.map_or(0, |at| at.timestamp_millis()),
    });
    if let Some(secret) = secret {
        value["token"] = serde_json::json!(secret);
    }
    value
}
fn validate_description(description: &str) -> ApiResult<()> {
    if description.trim().is_empty() {
        return Err(AppError::BadRequest("description is required".to_string()));
    }
    if description.chars().count() > 255 {
        return Err(AppError::BadRequest(
            "description must be 255 characters or fewer".to_string(),
        ));
    }
    Ok(())
}
fn parse_expiry(value: Option<i64>) -> ApiResult<Option<DateTime<Utc>>> {
    match value {
        None | Some(0) => Ok(None),
        Some(millis) if millis < 0 => Err(AppError::BadRequest(
            "expires_at must not be negative".to_string(),
        )),
        Some(millis) => DateTime::from_timestamp_millis(millis)
            .map(Some)
            .ok_or_else(|| AppError::BadRequest("Invalid expires_at".to_string())),
    }
}
fn resolve_target_user(user_id: &str, auth: &MmAuthUser) -> ApiResult<uuid::Uuid> {
    let target = if user_id == "me" {
        auth.user_id
    } else {
        parse_mm_or_uuid(user_id)
            .ok_or_else(|| AppError::BadRequest("Invalid user ID".to_string()))?
    };
    if target != auth.user_id {
        return Err(AppError::Forbidden(
            "Cannot access another user's tokens".into(),
        ));
    }
    Ok(target)
}
async fn load_token(state: &AppState, auth: &MmAuthUser, token_id: &str) -> ApiResult<UserToken> {
    if token_id.trim().is_empty() {
        return Err(AppError::BadRequest("token_id is required".to_string()));
    }
    let id = parse_mm_or_uuid(token_id)
        .ok_or_else(|| AppError::BadRequest("Invalid token ID".to_string()))?;
    let token = TokenRepository::new(&state.db)
        .get_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("Token not found".to_string()))?;
    if token.user_id != auth.user_id {
        return Err(AppError::Forbidden(
            "Cannot access another user's tokens".into(),
        ));
    }
    Ok(token)
}
pub async fn create_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(user_id): Path<String>,
    payload: Result<Json<CreateTokenRequest>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let user_id = resolve_target_user(&user_id, &auth)?;
    let Json(input) = invalid_json_body(payload)?;
    validate_description(&input.description)?;
    let expires_at = parse_expiry(input.expires_at)?;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let secret = format!("rct_{}", hex::encode(bytes));
    let new_token = NewUserToken {
        user_id,
        token_hash: hex::encode(Sha256::digest(secret.as_bytes())),
        token_prefix: secret[..12].to_string(),
        description: input.description,
        scopes: Vec::new(),
        expires_at,
    };
    let created = TokenRepository::new(&state.db).create(&new_token).await?;
    Ok(Json(token_json(created, Some(secret))))
}
pub async fn get_user_tokens(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(user_id): Path<String>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    let user_id = resolve_target_user(&user_id, &auth)?;
    let rows = TokenRepository::new(&state.db)
        .list_for_user(user_id)
        .await?;
    Ok(Json(
        rows.into_iter().map(|row| token_json(row, None)).collect(),
    ))
}
pub async fn get_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(token_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let token = load_token(&state, &auth, &token_id).await?;
    Ok(Json(token_json(token, None)))
}
pub async fn revoke_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    payload: Result<Json<TokenIdRequest>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let Json(input) = invalid_json_body(payload)?;
    let token = load_token(&state, &auth, &input.token_id).await?;
    let deleted = TokenRepository::new(&state.db)
        .delete(token.id, token.user_id)
        .await?;
    if deleted == 0 {
        return Err(AppError::NotFound("Token not found".to_string()));
    }
    Ok(status_ok())
}
async fn set_token_active(
    state: AppState,
    auth: MmAuthUser,
    payload: Result<Json<TokenIdRequest>, JsonRejection>,
    active: bool,
) -> ApiResult<Json<serde_json::Value>> {
    let Json(input) = invalid_json_body(payload)?;
    let token = load_token(&state, &auth, &input.token_id).await?;
    let updated = TokenRepository::new(&state.db)
        .set_active(token.id, token.user_id, active)
        .await?;
    if updated == 0 {
        return Err(AppError::NotFound("Token not found".to_string()));
    }
    Ok(status_ok())
}
pub async fn disable_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    payload: Result<Json<TokenIdRequest>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    set_token_active(state, auth, payload, false).await
}
pub async fn enable_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    payload: Result<Json<TokenIdRequest>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    set_token_active(state, auth, payload, true).await
}
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to manage system settings".to_string(),
        ));
    }
    Ok(())
}

pub async fn get_tokens(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Query(page): Query<TokenPageQuery>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    ensure_system_manage(&auth)?;
    let (limit, offset) = page.limit_offset();
    let rows = TokenRepository::new(&state.db)
        .list_all(limit, offset)
        .await?;
    Ok(Json(
        rows.into_iter().map(|row| token_json(row, None)).collect(),
    ))
}

pub async fn search_tokens(
    State(state): State<AppState>,
    auth: MmAuthUser,
    payload: Result<Json<SearchTokensRequest>, JsonRejection>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    ensure_system_manage(&auth)?;
    let Json(input) = invalid_json_body(payload)?;
    if input.term.trim().is_empty() {
        return Err(AppError::BadRequest("term is required".to_string()));
    }
    let (limit, offset) = limit_offset(input.page, input.per_page);
    let rows = TokenRepository::new(&state.db)
        .search_all(&input.term, limit, offset)
        .await?;
    Ok(Json(
        rows.into_iter().map(|row| token_json(row, None)).collect(),
    ))
}
