use axum::{
    extract::{rejection::JsonRejection, Query, State},
    routing::{get, post},
    Json, Router,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/hooks/incoming",
            get(list_incoming_hooks).post(create_incoming_hook),
        )
        .route(
            "/hooks/incoming/{hook_id}",
            get(get_incoming_hook)
                .put(update_incoming_hook)
                .delete(delete_incoming_hook),
        )
        .route(
            "/hooks/outgoing",
            get(list_outgoing_hooks).post(create_outgoing_hook),
        )
        .route(
            "/hooks/outgoing/{hook_id}",
            get(get_outgoing_hook)
                .put(update_outgoing_hook)
                .delete(delete_outgoing_hook),
        )
        .route(
            "/hooks/outgoing/{hook_id}/regen_token",
            post(regen_outgoing_hook_token),
        )
        // Public incoming webhook endpoint (no auth required)
        .route("/hooks/{token}", post(execute_incoming_hook))
}
use crate::api::v4::extractors::MmAuthUser;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::{
    id::{encode_mm_id, parse_mm_or_uuid},
    models as mm,
};
use crate::models::{IncomingWebhook, OutgoingWebhook};
use crate::repositories::{ChannelRepository, IntegrationRepository, TeamRepository};
use axum::extract::Path;
use uuid::Uuid;

/// Check if user can manage a webhook (creator or system admin)
async fn can_manage_incoming_hook(
    state: &AppState,
    hook_id: Uuid,
    auth: &MmAuthUser,
) -> ApiResult<bool> {
    if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Ok(true);
    }
    let creator_id: Option<Uuid> = IntegrationRepository::new(&state.db)
        .get_incoming_webhook_creator_id(hook_id)
        .await?;
    Ok(creator_id == Some(auth.user_id))
}

async fn can_manage_outgoing_hook(
    state: &AppState,
    hook_id: Uuid,
    auth: &MmAuthUser,
) -> ApiResult<bool> {
    if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Ok(true);
    }
    let creator_id: Option<Uuid> = IntegrationRepository::new(&state.db)
        .get_outgoing_webhook_creator_id(hook_id)
        .await?;
    Ok(creator_id == Some(auth.user_id))
}

/// Denial shared by every caller who cannot manage a team, so a missing team
/// and an existing-but-unauthorized team produce an indistinguishable response.
const TEAM_WIDE_DENIED: &str = "Team-wide webhooks require team administration";

/// True when the token's role claim names organization administration.
///
/// `admin` is an explicit alias for `org_admin` in `Role::from_name`, and the
/// admin user endpoints can assign it, so both spellings are accepted. The
/// claim is split exactly as `PolicyEngine` splits it — on whitespace and on
/// commas — because SSO role mappings copy their configured string into
/// `users.role` without validating it, so a comma-separated claim is possible
/// and must not be less privileged here than it is in the policy engine.
fn has_org_admin_role(role: &str) -> bool {
    role.split(|c: char| c.is_whitespace() || c == ',')
        .any(|token| token == "org_admin" || token == "admin")
}

/// Verify the caller may create a team-wide outgoing hook.
///
/// Delivery is team-scoped: `services::webhooks::check_outgoing_triggers`
/// selects every active hook with `team_id = $1 AND (channel_id IS NULL OR
/// channel_id = $2)`, so a team-wide hook observes traffic from every channel
/// in the team, private channels included. Plain membership therefore must not
/// be enough to create one.
///
/// Privileged access is deliberately narrow: `SYSTEM_MANAGE` is global, a team
/// `admin`/`owner`/`team_admin` row only covers its own team, and `org_admin`
/// only covers teams in the caller's own organization. Holding `TEAM_MANAGE` is
/// not enough on its own because both `Role::team_admin` and `Role::org_admin`
/// grant it while the JWT role is global.
async fn ensure_team_integration_manager(
    state: &AppState,
    auth: &MmAuthUser,
    team_id: Uuid,
) -> ApiResult<()> {
    // Resolve the team before deciding: a system admin gets a not-found error
    // instead of a foreign-key failure on insert, and everyone else gets the
    // same 403 they would get for an existing team, so this endpoint is not a
    // team-existence oracle for callers who could not manage it anyway.
    let team = TeamRepository::new(&state.db)
        .get_team_by_id(team_id)
        .await?;

    if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        // System administration is genuinely global, and a system admin may
        // legitimately need to learn that the referenced team is missing.
        return team.map(|_| ()).ok_or(AppError::TeamNotFound);
    }

    let Some(team) = team else {
        return Err(AppError::Forbidden(TEAM_WIDE_DENIED.to_string()));
    };

    let role = TeamRepository::new(&state.db)
        .get_member_role(team_id, auth.user_id)
        .await?;
    if matches!(role.as_deref(), Some("admin" | "owner" | "team_admin")) {
        return Ok(());
    }

    if !auth.legacy_jwt && has_org_admin_role(&auth.role) && auth.org_id == Some(team.org_id) {
        return Ok(());
    }

    Err(AppError::Forbidden(TEAM_WIDE_DENIED.to_string()))
}

/// Verify the caller may create an outgoing hook for `team_id`.
///
/// Mirrors the v1 creation rules (`api::integrations_authz`): team membership is
/// the floor for channel-scoped hooks, and such a hook additionally requires the
/// channel to exist, to belong to the requested team, and the caller to be a
/// member of it. A team-wide hook requires team-wide administration instead,
/// because it observes every channel in the team.
async fn ensure_outgoing_hook_create_allowed(
    state: &AppState,
    auth: &MmAuthUser,
    team_id: Uuid,
    channel_id: Option<Uuid>,
) -> ApiResult<()> {
    let Some(channel_id) = channel_id else {
        return ensure_team_integration_manager(state, auth, team_id).await;
    };

    // v4 team removal deletes only the `team_members` row and leaves
    // `channel_members` behind, so without this floor a removed team member
    // keeps a persistent external delivery path into the old team.
    if !TeamRepository::new(&state.db)
        .is_team_member(team_id, auth.user_id)
        .await?
    {
        return Err(AppError::NotOnTeam);
    }

    let channel = ChannelRepository::new(&state.db)
        .get_by_id_optional(channel_id)
        .await?
        .ok_or(AppError::ChannelNotFound)?;

    if channel.team_id != team_id {
        return Err(AppError::Validation(
            "Channel does not belong to the specified team".to_string(),
        ));
    }

    if !ChannelRepository::new(&state.db)
        .is_channel_member(channel_id, auth.user_id)
        .await?
    {
        return Err(AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }

    Ok(())
}

#[derive(serde::Deserialize)]
pub struct CreateIncomingRequest {
    pub channel_id: String,
    pub display_name: String,
    pub description: String,
}

#[derive(serde::Deserialize)]
pub struct CreateOutgoingRequest {
    pub team_id: String,
    pub channel_id: Option<String>,
    pub display_name: String,
    pub description: String,
    pub trigger_words: Vec<String>,
    #[serde(rename = "trigger_when")]
    pub _trigger_when: i32,
    pub callback_urls: Vec<String>,
    pub content_type: String,
}

#[derive(serde::Deserialize)]
pub struct HooksQuery {
    pub team_id: Option<String>,
    #[serde(rename = "channel_id")]
    pub _channel_id: Option<String>,
    #[serde(default)]
    pub page: i64,
    #[serde(default = "default_per_page")]
    pub per_page: i64,
}

fn default_per_page() -> i64 {
    50
}

pub async fn create_incoming_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Json(input): Json<CreateIncomingRequest>,
) -> ApiResult<Json<mm::IncomingWebhook>> {
    let channel_id =
        parse_mm_or_uuid(&input.channel_id).ok_or_else(|| AppError::ValidationInvalidChannelId)?;

    // Get team_id for the channel and verify the caller is a member.
    // `fetch_optional` keeps an unknown or soft-deleted channel a 404 instead
    // of letting `fetch_one`'s RowNotFound surface as a 500.
    let team_id: Option<Uuid> =
        sqlx::query_scalar("SELECT team_id FROM channels WHERE id = $1 AND deleted_at IS NULL")
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?;
    let team_id = team_id.ok_or(AppError::ChannelNotFound)?;

    let is_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(channel_id)
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;
    if !is_member {
        return Err(AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }

    let hook: IncomingWebhook = IntegrationRepository::new(&state.db)
        .create_incoming_webhook(
            team_id,
            channel_id,
            auth.user_id,
            Some(&input.display_name),
            Some(&input.description),
            &Uuid::new_v4().to_string(),
            true,
        )
        .await?;

    // RustChat executes incoming hooks by token (`/api/v4/hooks/{token}`), so
    // this create response is the only point where the caller can learn it.
    // Read APIs (GET/list) map the token to `None` and must keep doing so.
    let token = hook.token.clone();
    let mut response = map_incoming_hook(hook);
    response.token = Some(token);
    Ok(Json(response))
}

pub async fn list_incoming_hooks(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Query(query): Query<HooksQuery>,
) -> ApiResult<Json<Vec<mm::IncomingWebhook>>> {
    let team_id = query.team_id.as_ref().and_then(|t| parse_mm_or_uuid(t));
    let creator_id = if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        None
    } else {
        Some(auth.user_id)
    };

    let hooks: Vec<IncomingWebhook> = IntegrationRepository::new(&state.db)
        .list_incoming_webhooks_paginated(
            team_id,
            creator_id,
            query.per_page,
            query.page * query.per_page,
        )
        .await?;

    Ok(Json(hooks.into_iter().map(map_incoming_hook).collect()))
}

pub async fn create_outgoing_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Json(input): Json<CreateOutgoingRequest>,
) -> ApiResult<Json<mm::OutgoingWebhook>> {
    let team_id =
        parse_mm_or_uuid(&input.team_id).ok_or_else(|| AppError::ValidationInvalidTeamId)?;

    // Mattermost's webapp initializes this field to `""` and submits it for a
    // team-wide hook, so an empty value is exactly the same as an omitted one.
    // A non-empty but malformed id stays a validation error rather than
    // silently becoming a team-wide hook.
    let channel_id = match input.channel_id.as_deref() {
        None | Some("") => None,
        Some(raw) => {
            Some(parse_mm_or_uuid(raw).ok_or_else(|| AppError::ValidationInvalidChannelId)?)
        }
    };

    // Authorize before validating callback URLs so a non-member cannot probe
    // the URL validator's behaviour.
    ensure_outgoing_hook_create_allowed(&state, &auth, team_id, channel_id).await?;

    // Validate callback URLs to prevent SSRF
    for url in &input.callback_urls {
        if !crate::services::webhooks::is_valid_callback_url(url) {
            return Err(AppError::BadRequest(format!(
                "Invalid callback URL (SSRF risk): {}",
                url
            )));
        }
    }

    let hook: OutgoingWebhook = IntegrationRepository::new(&state.db)
        .create_outgoing_webhook(
            team_id,
            channel_id,
            auth.user_id,
            Some(&input.display_name),
            Some(&input.description),
            &input.trigger_words,
            "first_word",
            &input.callback_urls,
            Some(&input.content_type),
            &Uuid::new_v4().to_string(),
            true,
        )
        .await?;

    // RustChat executes outgoing hooks with this token, so this create response
    // is the only point where the caller can learn it (Mattermost parity).
    // Read APIs (GET/list) map the token to `None` and must keep doing so.
    let token = hook.token.clone();
    let mut response = map_outgoing_hook(hook);
    response.token = Some(token);
    Ok(Json(response))
}

pub async fn list_outgoing_hooks(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Query(query): Query<HooksQuery>,
) -> ApiResult<Json<Vec<mm::OutgoingWebhook>>> {
    let team_id = query.team_id.as_ref().and_then(|t| parse_mm_or_uuid(t));
    let creator_id = if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        None
    } else {
        Some(auth.user_id)
    };

    let hooks: Vec<OutgoingWebhook> = IntegrationRepository::new(&state.db)
        .list_outgoing_webhooks_paginated(
            team_id,
            creator_id,
            query.per_page,
            query.page * query.per_page,
        )
        .await?;

    Ok(Json(hooks.into_iter().map(map_outgoing_hook).collect()))
}

fn map_incoming_hook(h: IncomingWebhook) -> mm::IncomingWebhook {
    mm::IncomingWebhook {
        id: encode_mm_id(h.id),
        create_at: h.created_at.timestamp_millis(),
        update_at: h.updated_at.timestamp_millis(),
        delete_at: 0,
        user_id: encode_mm_id(h.creator_id),
        channel_id: encode_mm_id(h.channel_id),
        team_id: encode_mm_id(h.team_id),
        display_name: h.display_name.unwrap_or_default(),
        description: h.description.unwrap_or_default(),
        token: None,
    }
}

fn map_outgoing_hook(h: OutgoingWebhook) -> mm::OutgoingWebhook {
    mm::OutgoingWebhook {
        id: encode_mm_id(h.id),
        create_at: h.created_at.timestamp_millis(),
        update_at: h.updated_at.timestamp_millis(),
        delete_at: 0,
        creator_id: encode_mm_id(h.creator_id),
        channel_id: h.channel_id.map(encode_mm_id).unwrap_or_default(),
        team_id: encode_mm_id(h.team_id),
        trigger_words: h.trigger_words,
        trigger_when: 0,
        callback_urls: h.callback_urls,
        display_name: h.display_name.unwrap_or_default(),
        description: h.description.unwrap_or_default(),
        content_type: h.content_type.unwrap_or_default(),
        token: None,
    }
}

async fn get_incoming_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
) -> ApiResult<Json<mm::IncomingWebhook>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Check ownership/permission
    if !can_manage_incoming_hook(&state, id, &auth).await? {
        return Err(AppError::Forbidden(
            "Cannot access this webhook".to_string(),
        ));
    }

    let hook: IncomingWebhook = IntegrationRepository::new(&state.db)
        .get_incoming_webhook_by_id(id)
        .await?
        .ok_or_else(|| AppError::WebhookNotFound)?;

    Ok(Json(map_incoming_hook(hook)))
}

#[derive(serde::Deserialize)]
pub struct UpdateIncomingRequest {
    pub display_name: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "channel_id")]
    pub _channel_id: Option<String>,
}

async fn update_incoming_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
    Json(input): Json<UpdateIncomingRequest>,
) -> ApiResult<Json<mm::IncomingWebhook>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Check ownership/permission
    if !can_manage_incoming_hook(&state, id, &auth).await? {
        return Err(AppError::Forbidden(
            "Cannot modify this webhook".to_string(),
        ));
    }

    let hook: IncomingWebhook = IntegrationRepository::new(&state.db)
        .update_incoming_webhook(
            id,
            input.display_name.as_deref(),
            input.description.as_deref(),
        )
        .await
        .map_err(|_| AppError::WebhookNotFound)?;

    Ok(Json(map_incoming_hook(hook)))
}

async fn delete_incoming_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Mattermost loads the hook before checking ownership, so an unknown id is
    // a 404 for every caller while a known hook owned by someone else is a 403.
    // Loading first keeps that split instead of collapsing both into 403.
    let hook = IntegrationRepository::new(&state.db)
        .get_incoming_webhook_by_id(id)
        .await?
        .ok_or_else(|| AppError::WebhookNotFound)?;
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) && hook.creator_id != auth.user_id {
        return Err(AppError::Forbidden(
            "Cannot delete this webhook".to_string(),
        ));
    }

    IntegrationRepository::new(&state.db)
        .delete_incoming_webhook(id)
        .await?;

    Ok(Json(serde_json::json!({"status": "OK"})))
}

async fn get_outgoing_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
) -> ApiResult<Json<mm::OutgoingWebhook>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Check ownership/permission
    if !can_manage_outgoing_hook(&state, id, &auth).await? {
        return Err(AppError::Forbidden(
            "Cannot access this webhook".to_string(),
        ));
    }

    let hook: OutgoingWebhook = IntegrationRepository::new(&state.db)
        .get_outgoing_webhook_by_id(id)
        .await?
        .ok_or_else(|| AppError::WebhookNotFound)?;

    Ok(Json(map_outgoing_hook(hook)))
}

#[derive(serde::Deserialize)]
pub struct UpdateOutgoingRequest {
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub trigger_words: Option<Vec<String>>,
    pub callback_urls: Option<Vec<String>>,
}

async fn update_outgoing_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
    Json(input): Json<UpdateOutgoingRequest>,
) -> ApiResult<Json<mm::OutgoingWebhook>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Check ownership/permission
    if !can_manage_outgoing_hook(&state, id, &auth).await? {
        return Err(AppError::Forbidden(
            "Cannot modify this webhook".to_string(),
        ));
    }

    // Validate callback URLs if provided
    if let Some(ref urls) = input.callback_urls {
        for url in urls {
            if !crate::services::webhooks::is_valid_callback_url(url) {
                return Err(AppError::BadRequest(format!(
                    "Invalid callback URL (SSRF risk): {}",
                    url
                )));
            }
        }
    }

    let hook: OutgoingWebhook = IntegrationRepository::new(&state.db)
        .update_outgoing_webhook(
            id,
            input.display_name.as_deref(),
            input.description.as_deref(),
            input.trigger_words.as_deref(),
            input.callback_urls.as_deref(),
        )
        .await
        .map_err(|_| AppError::WebhookNotFound)?;

    Ok(Json(map_outgoing_hook(hook)))
}

async fn delete_outgoing_hook(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // See `delete_incoming_hook`: load first so unknown ids are 404 and
    // foreign-owned hooks stay 403, matching Mattermost 9.5.
    let hook = IntegrationRepository::new(&state.db)
        .get_outgoing_webhook_by_id(id)
        .await?
        .ok_or_else(|| AppError::WebhookNotFound)?;
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) && hook.creator_id != auth.user_id {
        return Err(AppError::Forbidden(
            "Cannot delete this webhook".to_string(),
        ));
    }

    IntegrationRepository::new(&state.db)
        .delete_outgoing_webhook(id)
        .await?;

    Ok(Json(serde_json::json!({"status": "OK"})))
}

async fn regen_outgoing_hook_token(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(hook_id): Path<String>,
) -> ApiResult<Json<mm::OutgoingWebhook>> {
    let id = parse_mm_or_uuid(&hook_id).ok_or_else(|| AppError::ValidationInvalidHookId)?;

    // Check ownership/permission
    if !can_manage_outgoing_hook(&state, id, &auth).await? {
        return Err(AppError::Forbidden(
            "Cannot modify this webhook".to_string(),
        ));
    }

    let new_token = Uuid::new_v4().to_string().replace("-", "");

    let hook: OutgoingWebhook = IntegrationRepository::new(&state.db)
        .update_outgoing_hook_token(id, &new_token)
        .await
        .map_err(|_| AppError::WebhookNotFound)?;

    // The regeneration response is the only place the new token is returned.
    let token = hook.token.clone();
    let mut response = map_outgoing_hook(hook);
    response.token = Some(token);
    Ok(Json(response))
}

/// Public endpoint for executing incoming webhooks (no auth required)
async fn execute_incoming_hook(
    State(state): State<AppState>,
    Path(token): Path<String>,
    // Reject malformed or incomplete payloads with 400 instead of the
    // extractor's default 422; Mattermost clients treat a missing `text`
    // field as a bad request.
    payload: Result<Json<crate::models::WebhookPayload>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let Json(payload) = payload.map_err(|rejection| AppError::BadRequest(rejection.body_text()))?;
    crate::services::webhooks::execute_incoming_webhook(&state, &token, payload).await?;
    Ok(Json(serde_json::json!({"status": "OK"})))
}
