//! Upload-session expiry cleanup
//!
//! Upload sessions buffer uploaded bytes in the database (`upload_sessions.
//! file_data` bytea) until the client finalizes them. Sessions carry a 24h
//! `expires_at`, but nothing enforced it: an abandoned session (client
//! crashed, never finalized) leaked its row — and every buffered byte —
//! forever, letting any channel member bloat the database unboundedly by
//! repeatedly starting uploads they never finish.
//!
//! This worker drains expired sessions in bounded batches, oldest first.

use sqlx::PgPool;
use tokio::time::{interval, Duration};
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

use crate::repositories::UploadRepository;

/// Rows (and buffered bytes) removed per DELETE statement.
const DELETE_BATCH_SIZE: i64 = 500;

/// Bound the full pass to at most 10,000 rows while holding the job lock.
const MAX_BATCHES_PER_PASS: usize = 20;

/// Stable, job-specific PostgreSQL advisory lock key (`RUSTUPLD`).
pub const UPLOAD_CLEANUP_LOCK_KEY: i64 = 0x5255_5354_5550_4c44;

/// How often the worker scans for expired sessions.
const SCAN_INTERVAL: Duration = Duration::from_secs(3600);

#[derive(Debug, PartialEq, Eq)]
pub enum CleanupPassOutcome {
    NotOwner,
    Completed(u64),
    Cancelled,
}

/// Spawn the upload-session expiry cleanup worker.
pub fn spawn_upload_session_cleanup(
    db: PgPool,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = interval(SCAN_INTERVAL);

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = ticker.tick() => {}
            }

            match run_cleanup_pass(&db, &shutdown).await {
                Ok(CleanupPassOutcome::Completed(removed)) if removed > 0 => {
                    info!(sessions_removed = removed, "Expired upload sessions purged");
                }
                Ok(CleanupPassOutcome::Completed(_)) => {
                    tracing::debug!("No expired upload sessions to purge")
                }
                Ok(CleanupPassOutcome::NotOwner) => {
                    tracing::debug!("Upload-session cleanup is owned by another node")
                }
                Ok(CleanupPassOutcome::Cancelled) => break,
                Err(e) => error!(error = %e, "Upload-session cleanup pass failed"),
            }
        }

        info!("Upload-session cleanup worker stopped");
    })
}

/// Run at most [`MAX_BATCHES_PER_PASS`] batches under a transaction-scoped
/// owner lock. `NotOwner` means another backend currently owns this job.
///
/// The lock and deletes share one transaction: if its PostgreSQL connection is
/// lost, the deletes roll back before another worker can acquire ownership.
pub async fn run_cleanup_pass(
    db: &PgPool,
    shutdown: &CancellationToken,
) -> Result<CleanupPassOutcome, sqlx::Error> {
    let mut tx = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(CleanupPassOutcome::Cancelled),
        tx = db.begin() => tx?,
    };
    let owns_job: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(UPLOAD_CLEANUP_LOCK_KEY)
        .fetch_one(&mut *tx)
        .await?;
    if !owns_job {
        tx.rollback().await?;
        return Ok(CleanupPassOutcome::NotOwner);
    }

    let mut total_removed: u64 = 0;

    for _ in 0..MAX_BATCHES_PER_PASS {
        let removed = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(CleanupPassOutcome::Cancelled),
            result = UploadRepository::delete_expired_sessions_in_transaction(
                &mut tx,
                DELETE_BATCH_SIZE,
            ) => result?,
        };
        total_removed += removed;
        if removed < DELETE_BATCH_SIZE as u64 {
            break;
        }
    }

    if shutdown.is_cancelled() {
        return Ok(CleanupPassOutcome::Cancelled);
    }
    tx.commit().await?;
    Ok(CleanupPassOutcome::Completed(total_removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_scan_interval_is_not_tight() {
        // The worker scans hourly; a tighter interval would hammer the
        // sessions table for no benefit (sessions live 24h).
        assert!(SCAN_INTERVAL >= Duration::from_secs(60));
    }
}
