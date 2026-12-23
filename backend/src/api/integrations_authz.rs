//! Authorization helpers for the v1 integration endpoints.
//!
//! Kept in their own module so `api::integrations` stays within its RI-C05
//! module-growth budget, and so the creation rules for integrations are
//! reviewable in one place: team membership is the floor, channel-scoped hooks
//! additionally require channel membership on the requested team, and
//! team-wide outgoing hooks require team administration because they observe
//! every channel in the team, including private ones. Team-wide slash commands
//! require the same team administration because executing one dispatches
//! channel context and the command token to an external URL.

use uuid::Uuid;

use super::AppState;
use crate::auth::policy::permissions;
use crate::auth::AuthUser;
use crate::error::{ApiResult, AppError};
use crate::repositories::{ChannelRepository, TeamRepository};

/// Verify the user is a member of the specified team.
pub(crate) async fn ensure_team_member(
    state: &AppState,
    team_id: Uuid,
    user_id: Uuid,
) -> ApiResult<()> {
    if !ChannelRepository::new(&state.db)
        .is_team_member(team_id, user_id)
        .await?
    {
        return Err(AppError::NotOnTeam);
    }
    Ok(())
}

/// Verify the caller may attach an integration to `channel_id` in `team_id`.
///
/// Mirrors the v4 hook creation contract: the channel must exist, belong to the
/// requested team, and the caller must be a member of it.
pub(crate) async fn ensure_channel_member(
    state: &AppState,
    team_id: Uuid,
    channel_id: Uuid,
    user_id: Uuid,
) -> ApiResult<()> {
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
        .is_channel_member(channel_id, user_id)
        .await?
    {
        return Err(AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }

    Ok(())
}

/// Verify the caller may create a team-wide integration.
///
/// True when a role claim names organization administration.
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

/// Team administration is scoped: `SYSTEM_MANAGE` is global, an `org_admin`
/// may only administer teams in its own organization, and otherwise the caller
/// needs an administrative membership role on this specific team. The denial
/// message is supplied by the caller so each integration surface can explain
/// which capability it requires.
async fn ensure_team_manager(
    state: &AppState,
    auth: &AuthUser,
    team_id: Uuid,
    denial_message: &str,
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
        return Err(AppError::Forbidden(denial_message.to_string()));
    };

    // Team-administrative roles are scoped to this team's membership rows.
    let role = TeamRepository::new(&state.db)
        .get_member_role(team_id, auth.user_id)
        .await?;
    if matches!(role.as_deref(), Some("admin" | "owner" | "team_admin")) {
        return Ok(());
    }

    // `admin` is an explicit alias for `org_admin` in the policy engine and is
    // assignable via the admin user APIs, so both spellings grant the same
    // scope. `has_org_admin_role` splits the claim the way `PolicyEngine` does
    // (whitespace and commas), because SSO role mappings copy their configured
    // string into `users.role` without validating it.
    if !auth.legacy_jwt && has_org_admin_role(&auth.role) && auth.org_id == Some(team.org_id) {
        return Ok(());
    }

    Err(AppError::Forbidden(denial_message.to_string()))
}

/// A team-wide outgoing hook receives messages from every channel in the team,
/// including private channels the creator may not be able to read, so plain
/// team membership must not be enough to create one.
pub(crate) async fn ensure_team_integration_manager(
    state: &AppState,
    auth: &AuthUser,
    team_id: Uuid,
) -> ApiResult<()> {
    ensure_team_manager(
        state,
        auth,
        team_id,
        "Team-wide webhooks require team administration",
    )
    .await
}

/// A team-wide slash command is executable by any member of the team and its
/// execution forwards channel context and the command token to an external
/// URL, so creating one requires the same team administration as a team-wide
/// outgoing hook.
pub(crate) async fn ensure_team_slash_command_manager(
    state: &AppState,
    auth: &AuthUser,
    team_id: Uuid,
) -> ApiResult<()> {
    ensure_team_manager(
        state,
        auth,
        team_id,
        "Team-wide slash commands require team administration",
    )
    .await
}
