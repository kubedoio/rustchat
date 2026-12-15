//! Authorization for slash-command execution.
//!
//! Both `POST /api/v1/commands/execute` and `POST /api/v4/commands/execute`
//! take `channel_id` and `team_id` straight from the request body, so the
//! shared dispatch entry point has to verify them before any command runs.
//! Some builtin handlers mutate state before a post is created: `/join` adds
//! the caller to a channel and `/call` changes call state, so the membership
//! check that guards post creation is too late.
//!
//! The rules depend on the source channel type:
//!
//! * Team channels (`Public`/`Private`) require the caller to be a member of
//!   both the channel and its team, and a supplied `team_id` must match the
//!   channel's team.
//! * `Direct`/`Group` channels only require channel membership. A DM is
//!   assigned to the creator's first team and, with the default DM ACL off,
//!   the other participant need not belong to that team, so enforcing a team
//!   floor there would break every cross-team DM. Their team id is therefore
//!   never compared, because Mattermost clients send the user's selected team.
//!
//! `/join` itself only self-joins public channels of the source team and
//! requires current team membership, so it cannot be used as a private-channel
//! read path or to enter a team the caller was removed from.

use super::integrations::CommandAuth;
use super::AppState;
use crate::error::{ApiResult, AppError};
use crate::models::{ChannelType, ExecuteCommand};
use crate::repositories::{ChannelRepository, TeamRepository};
use uuid::Uuid;

/// Whether `user_id` currently belongs to `team_id`.
///
/// Channel membership rows survive a team removal (see #540), so anything that
/// acts on a team must also check the live team row rather than trusting a
/// surviving `channel_members` row.
pub(crate) async fn is_current_team_member(
    state: &AppState,
    team_id: Uuid,
    user_id: Uuid,
) -> ApiResult<bool> {
    Ok(TeamRepository::new(&state.db)
        .is_team_member(team_id, user_id)
        .await?)
}

/// Authorize a slash-command execution against the channel it names.
///
/// Called from the shared dispatch entry point used by both API versions. It
/// requires the channel to exist, then enforces the team floor for team
/// channels (team id match and team membership) and, for every channel type,
/// channel membership before dispatching. `/join` mutates membership and
/// `/call` mutates call state, so this must run before the handlers rather than
/// relying on a later post-creation check.
pub(crate) async fn ensure_command_execution_allowed(
    state: &AppState,
    auth: &CommandAuth,
    payload: &ExecuteCommand,
) -> ApiResult<()> {
    let repo = ChannelRepository::new(&state.db);

    let channel = repo
        .get_by_id_optional(payload.channel_id)
        .await?
        .ok_or(AppError::ChannelNotFound)?;

    let is_team_channel = matches!(
        channel.channel_type,
        ChannelType::Public | ChannelType::Private
    );

    if is_team_channel {
        if let Some(team_id) = payload.team_id {
            if team_id != channel.team_id {
                return Err(AppError::Validation(
                    "Command team does not match the channel's team".to_string(),
                ));
            }
        }

        // A surviving channel membership (for example after a team removal,
        // see #540) is not enough to act on a team channel.
        if !is_current_team_member(state, channel.team_id, auth.user_id).await? {
            return Err(AppError::NotOnTeam);
        }
    }

    if !repo
        .is_channel_member(payload.channel_id, auth.user_id)
        .await?
    {
        return Err(AppError::Forbidden(
            "Not a member of this channel".to_string(),
        ));
    }

    Ok(())
}
