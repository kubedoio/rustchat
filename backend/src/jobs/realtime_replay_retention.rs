//! Retention and cap enforcement for durable realtime replay state.
//!
//! ADR-009 keeps replay state for `realtime_replay.retention_hours` and caps
//! stored events per connection. The writer enforces the cap on every flush;
//! this job is the backstop that:
//!
//! * deletes expired sessions (events cascade) in bounded batches;
//! * trims every still-over-cap connection oldest-first;
//! * stops between batches when the application shuts down.
//!
//! Deletion is always prefix-only. An interior hole would make a later replay
//! silently skip events, which the contract forbids.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::config::RealtimeReplayConfig;
use crate::realtime::{replay_store::retention_duration, RealtimeReplayStore};
use crate::telemetry::metrics;

/// How often the backstop runs.
pub const RETENTION_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Expired sessions deleted per batch. Events cascade with the session row.
pub const SESSION_DELETE_BATCH: i64 = 500;

/// Connections considered for trimming per query.
pub const TRIM_BATCH: i64 = 100;

/// Upper bound on batches per run so one huge backlog cannot monopolize a
/// runtime worker; the next tick continues.
pub const MAX_BATCHES_PER_RUN: usize = 20;

/// Facts from one retention pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RealtimeReplayRetentionStats {
    pub expired_sessions: u64,
    pub trimmed_connections: u64,
    pub trimmed_events: u64,
    /// Batches attempted (sessions + trim), useful for bounded-run tests.
    pub batches: usize,
}

/// Spawn the periodic retention worker.
///
/// The caller must only spawn this when durable replay is enabled; the flag is
/// re-checked here so a mis-wire cannot prune state for a disabled feature.
pub fn spawn_realtime_replay_retention(
    pool: sqlx::PgPool,
    config: RealtimeReplayConfig,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if !config.enabled {
            return;
        }

        let store = RealtimeReplayStore::new(pool, retention_duration(config.retention_hours));
        let mut interval = tokio::time::interval(RETENTION_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick; the writer already trims on flush.
        interval.tick().await;

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = interval.tick() => {}
            }

            match run_realtime_replay_retention(&store, &config, &shutdown).await {
                Ok(stats) if stats.expired_sessions > 0 || stats.trimmed_events > 0 => {
                    info!(
                        expired_sessions = stats.expired_sessions,
                        trimmed_connections = stats.trimmed_connections,
                        trimmed_events = stats.trimmed_events,
                        batches = stats.batches,
                        "realtime replay retention pass complete"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(
                        error = %error,
                        "realtime replay retention pass failed; will retry next tick"
                    );
                }
            }
        }
    })
}

/// Run one bounded retention pass.
///
/// Public so DB-backed tests can assert the exact pruning behavior without
/// waiting for a ten-minute tick.
pub async fn run_realtime_replay_retention(
    store: &RealtimeReplayStore,
    config: &RealtimeReplayConfig,
    shutdown: &CancellationToken,
) -> sqlx::Result<RealtimeReplayRetentionStats> {
    let mut stats = RealtimeReplayRetentionStats::default();

    // Expired sessions first: their event rows cascade away, reducing the
    // amount of per-connection trimming needed below.
    for _ in 0..MAX_BATCHES_PER_RUN {
        if shutdown.is_cancelled() {
            break;
        }
        let deleted = store.delete_expired_sessions(SESSION_DELETE_BATCH).await?;
        if deleted > 0 {
            stats.batches += 1;
            stats.expired_sessions += deleted;
        }
        if (deleted as i64) < SESSION_DELETE_BATCH {
            break;
        }
    }

    // Prefix-only cap enforcement. `max(1)` keeps a misconfigured zero from
    // wiping every replayable event.
    let cap = config.max_events_per_connection.max(1);
    for _ in 0..MAX_BATCHES_PER_RUN {
        if shutdown.is_cancelled() {
            break;
        }
        let connections = store.over_cap_connections(cap, TRIM_BATCH).await?;
        if connections.is_empty() {
            break;
        }

        stats.batches += 1;
        let mut trimmed_any = false;
        for connection_id in connections {
            if shutdown.is_cancelled() {
                break;
            }
            match store.trim_connection_events(connection_id, cap).await {
                Ok(deleted) => {
                    if deleted > 0 {
                        trimmed_any = true;
                        stats.trimmed_connections += 1;
                        stats.trimmed_events += deleted;
                    }
                }
                Err(error) => {
                    // One broken connection must not block the rest; the next
                    // pass retries it.
                    warn!(
                        connection_id = %connection_id,
                        error = %error,
                        "realtime replay retention trim failed"
                    );
                }
            }
        }

        // A batch shorter than the limit means no more over-cap connections.
        if !trimmed_any {
            break;
        }
    }

    if stats.expired_sessions > 0 || stats.trimmed_events > 0 {
        metrics::record_realtime_replay_pruned(stats.expired_sessions, stats.trimmed_events);
    }

    Ok(stats)
}
