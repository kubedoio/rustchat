//! Cross-node session advisory lock for the Buzz outbox dispatcher.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::integrations::buzz::connector::BuzzConnectorProvider;
use crate::integrations::buzz::dispatcher::dispatch_cycle;
use crate::jobs::session_lock::{run_session_locked, SessionLockOutcome};
use crate::state::AppState;

/// Advisory lock key for `"RTBUZZ01"`: serializes Buzz outbox drain cycles.
pub const BUZZ_OUTBOX_DISPATCH_LOCK_KEY: i64 = 0x5254_4255_5a5a_3031;

/// Run one Buzz outbox dispatch cycle under `BUZZ_OUTBOX_DISPATCH_LOCK_KEY`.
///
/// Residual inherited from `run_session_locked` on abrupt lock-session death:
/// PostgreSQL releases the lock before the local monitor cancels work, so a
/// peer can overlap briefly. External HTTP POSTs already sent are unfenced in
/// that window, but `dispatch_cycle` rebuilds Nostr `created_at` from
/// `record.created_at`, keeping event IDs deterministic so relays deduplicate
/// any duplicate submission by event id.
pub async fn run_buzz_outbox_cycle_locked(
    state: &AppState,
    provider: Arc<dyn BuzzConnectorProvider>,
) -> Result<SessionLockOutcome<()>, sqlx::Error> {
    let base_state = state.clone();
    let buzz_config = state.config.integrations.buzz.clone();
    let run = move |db: PgPool| async move {
        let mut s = base_state;
        s.db = db;
        dispatch_cycle(&s, provider.as_ref(), &buzz_config).await;
        Ok(())
    };
    run_session_locked(
        &state.db,
        BUZZ_OUTBOX_DISPATCH_LOCK_KEY,
        &state.shutdown,
        run,
    )
    .await
}

/// Spawn the Buzz outbox dispatcher loop guarded by a cross-node session lock.
///
/// Every node with `buzz.enabled && buzz.run_dispatcher` may run this loop:
/// each tick elects one drainer and standby nodes take over on failure.
///
/// Graceful shutdown cancels `state.shutdown`, which also cancels an active
/// `dispatch_cycle` mid-batch, leaving already-claimed rows `in_flight` until
/// `in_flight_lease_secs` expires (default 300s) when a surviving/next node
/// reclaims them. Setting `RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS=0`
/// disables stale reclaim and can therefore strand cancelled/crashed rows
/// indefinitely (manual SQL reset required); production deployments must keep
/// `in_flight_lease_secs > 0`.
pub fn spawn_locked_outbox_dispatcher(
    state: AppState,
    provider: Arc<dyn BuzzConnectorProvider>,
) -> JoinHandle<()> {
    let config = state.config.integrations.buzz.clone();
    let shutdown = state.shutdown.clone();
    tokio::spawn(async move {
        info!(
            poll_interval_secs = config.poll_interval_secs,
            "locked buzz outbox dispatcher started"
        );
        loop {
            let sleep = tokio::time::sleep(Duration::from_secs(config.poll_interval_secs.max(1)));
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    info!("locked buzz outbox dispatcher stopped");
                    break;
                }
                _ = sleep => {}
            }
            match run_buzz_outbox_cycle_locked(&state, provider.clone()).await {
                Ok(SessionLockOutcome::Completed(())) => {}
                Ok(SessionLockOutcome::NotOwner) => {
                    debug!("Another node holds the buzz outbox lock");
                }
                Ok(SessionLockOutcome::Cancelled) => break,
                Err(err) => {
                    warn!(error = %err, "Buzz outbox dispatch cycle failed");
                }
            }
        }
    })
}
