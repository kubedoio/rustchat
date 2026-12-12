//! Presence fan-out scoping.
//!
//! Presence and status updates are only delivered to users who share at least
//! one team with the subject, plus the subject themselves.

use uuid::Uuid;

use crate::api::AppState;
use crate::realtime::{WsBroadcast, WsEnvelope};
use crate::repositories::TeamRepository;

/// Broadcast a presence envelope to the subject's shared-team audience.
///
/// If the audience lookup fails the broadcast is skipped and logged instead of
/// falling back to a global fan-out: scoping is a privacy property, and a
/// missed status update is recoverable from the status snapshot.
pub async fn broadcast_presence_to_audience(
    state: &AppState,
    subject_user_id: Uuid,
    event: WsEnvelope,
) {
    let audience = match TeamRepository::new(&state.db)
        .list_presence_audience(subject_user_id)
        .await
    {
        Ok(audience) => audience,
        Err(error) => {
            tracing::warn!(
                %error,
                user_id = %subject_user_id,
                "Skipping presence broadcast: audience lookup failed"
            );
            return;
        }
    };

    state
        .ws_hub
        .broadcast(event.with_broadcast(WsBroadcast {
            channel_id: None,
            team_id: None,
            user_id: None,
            exclude_user_id: None,
            user_ids: Some(audience),
        }))
        .await;
}
