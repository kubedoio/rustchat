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

use sqlx::Connection;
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

/// Session advisory lock reserved for replay retention ownership.
pub const REALTIME_REPLAY_RETENTION_LOCK_KEY: i64 = 0x5254_5250_4c59_3031;

/// Facts from one retention pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RealtimeReplayRetentionStats {
    pub expired_sessions: u64,
    pub trimmed_connections: u64,
    pub trimmed_events: u64,
    /// Batches attempted (sessions + trim), useful for bounded-run tests.
    pub batches: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReplayRetentionPassOutcome {
    NotOwner,
    Completed(RealtimeReplayRetentionStats),
    Cancelled,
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
                Ok(ReplayRetentionPassOutcome::Completed(stats))
                    if stats.expired_sessions > 0 || stats.trimmed_events > 0 =>
                {
                    info!(
                        expired_sessions = stats.expired_sessions,
                        trimmed_connections = stats.trimmed_connections,
                        trimmed_events = stats.trimmed_events,
                        batches = stats.batches,
                        "realtime replay retention pass complete"
                    );
                }
                Ok(ReplayRetentionPassOutcome::NotOwner) => {
                    tracing::debug!("realtime replay retention is owned by another node");
                }
                Ok(
                    ReplayRetentionPassOutcome::Completed(_)
                    | ReplayRetentionPassOutcome::Cancelled,
                ) => {}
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
) -> sqlx::Result<ReplayRetentionPassOutcome> {
    let mut connection = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(ReplayRetentionPassOutcome::Cancelled),
        connection = store.acquire_retention_connection() => connection?,
    };
    // A session lock must never be returned to the pool if this future is
    // cancelled or exits through an error while it is held.
    connection.close_on_drop();
    let backend_pid: i32 = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(ReplayRetentionPassOutcome::Cancelled),
        result = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *connection) => result?,
    };
    let owns_pass: bool = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(ReplayRetentionPassOutcome::Cancelled),
        result = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(REALTIME_REPLAY_RETENTION_LOCK_KEY)
            .fetch_one(&mut *connection) => result?,
    };
    if !owns_pass {
        connection.close().await?;
        return Ok(ReplayRetentionPassOutcome::NotOwner);
    }

    // Cancelling only between statements is insufficient: a retention query
    // can block on a row lock while this session owns the advisory lock. Drop
    // the in-flight query and its close-on-drop connection so PostgreSQL
    // releases ownership immediately on shutdown.
    let outcome = tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            let termination = store.terminate_retention_backend(backend_pid).await;
            let _ = connection.detach().close_hard().await;
            termination?;
            return Ok(ReplayRetentionPassOutcome::Cancelled);
        }
        outcome = run_owned_retention_pass(&mut connection, config, shutdown) => outcome,
    };
    if outcome.is_ok() {
        let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(REALTIME_REPLAY_RETENTION_LOCK_KEY)
            .fetch_one(&mut *connection)
            .await?;
        if !unlocked {
            return Err(sqlx::Error::Protocol(
                "replay retention advisory lock was not held during release".into(),
            ));
        }
        connection.close().await?;
    }
    outcome
}

async fn run_owned_retention_pass(
    connection: &mut sqlx::pool::PoolConnection<sqlx::Postgres>,
    config: &RealtimeReplayConfig,
    shutdown: &CancellationToken,
) -> sqlx::Result<ReplayRetentionPassOutcome> {
    let mut stats = RealtimeReplayRetentionStats::default();

    // Expired sessions first: their event rows cascade away, reducing the
    // amount of per-connection trimming needed below.
    for _ in 0..MAX_BATCHES_PER_RUN {
        if shutdown.is_cancelled() {
            return Ok(ReplayRetentionPassOutcome::Cancelled);
        }
        let deleted =
            RealtimeReplayStore::delete_expired_sessions_on(connection, SESSION_DELETE_BATCH)
                .await?;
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
            return Ok(ReplayRetentionPassOutcome::Cancelled);
        }
        let connections =
            RealtimeReplayStore::over_cap_connections_on(connection, cap, TRIM_BATCH).await?;
        if connections.is_empty() {
            break;
        }

        stats.batches += 1;
        let mut trimmed_any = false;
        for connection_id in connections {
            if shutdown.is_cancelled() {
                return Ok(ReplayRetentionPassOutcome::Cancelled);
            }
            match RealtimeReplayStore::trim_connection_events_on(connection, connection_id, cap)
                .await
            {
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

    if shutdown.is_cancelled() {
        Ok(ReplayRetentionPassOutcome::Cancelled)
    } else {
        Ok(ReplayRetentionPassOutcome::Completed(stats))
    }
}
