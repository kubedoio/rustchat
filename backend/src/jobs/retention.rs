//! Retention job for scheduled data cleanup
//!
//! This module provides a background task that periodically cleans up
//! old messages and files based on the server's retention configuration.

use std::collections::HashSet;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sqlx::{pool::PoolConnection, Connection, PgConnection, PgPool, Postgres};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::config::RetentionJobConfig;
use crate::error::AppError;
use crate::storage::{ListObjectsResult, ListedObject, ObjectStorage};

/// Batch size for retention file cleanup. Records are fetched and deleted in
/// bounded batches so a very large backlog does not load every expired row into
/// memory at once.
const RETENTION_FILE_BATCH: u64 = 500;

/// Minimum grace period for orphan-scan age filtering. Config values below this
/// floor are clamped so that an in-flight upload cannot be deleted before its
/// `files` row is committed.
const ORPHAN_SCAN_MIN_AGE_FLOOR_SECONDS: u64 = 60;

/// Session advisory lock reserved for the generic retention worker.
pub const RETENTION_WORKER_LOCK_KEY: i64 = 0x5254_5250_4c59_3032;

#[derive(Debug, PartialEq, Eq)]
pub enum RetentionPassOutcome {
    NotOwner,
    Completed {
        orphan_scan_completed: bool,
        cleanup_error: Option<String>,
    },
    Cancelled,
}

async fn ensure_retention_owner(
    connection: &mut PoolConnection<Postgres>,
) -> Result<(), sqlx::Error> {
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
         AND pid = pg_backend_pid() AND granted \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1)",
    )
    .bind(RETENTION_WORKER_LOCK_KEY)
    .fetch_one(&mut **connection)
    .await?;
    if held {
        Ok(())
    } else {
        Err(sqlx::Error::Protocol(
            "retention advisory lock ownership was lost".into(),
        ))
    }
}

/// Retention job configuration (days-based, from server_config).
#[derive(Debug, Clone)]
pub struct RetentionConfig {
    pub message_retention_days: i64,
    pub file_retention_days: i64,
}

/// Statistics from a retention cleanup run.
#[derive(Debug, Default)]
pub struct RetentionStats {
    pub messages_deleted: u64,
    pub files_deleted: u64,
    pub file_keys: Vec<String>,
    pub file_delete_errors: u64,
}

/// A file row that is eligible for retention cleanup.
#[derive(Clone)]
pub struct ExpiredFileRecord {
    pub key: String,
    pub id: Uuid,
    pub uploader_id: Uuid,
    pub thumbnail_key: Option<String>,
}

/// Statistics from an orphan S3 object scan.
#[derive(Debug, Default)]
pub struct OrphanScanStats {
    pub pages_scanned: u64,
    pub objects_scanned: u64,
    pub orphans_deleted: u64,
    pub orphan_delete_errors: u64,
}

/// Backend storage operations required by [`run_retention_cleanup`].
#[async_trait]
pub trait RetentionStore: Send + Sync {
    /// Delete messages older than `cutoff`. Returns number of rows deleted.
    async fn delete_old_messages(
        &self,
        cutoff: DateTime<Utc>,
        connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error>;

    /// Fetch up to `limit` file rows older than `cutoff`, oldest first.
    async fn fetch_expired_file_records(
        &self,
        cutoff: DateTime<Utc>,
        limit: u64,
        connection: Option<&mut PgConnection>,
    ) -> Result<Vec<ExpiredFileRecord>, sqlx::Error>;

    /// Delete file rows whose keys are in `keys`. Returns number of rows deleted.
    async fn delete_files_by_keys(
        &self,
        keys: &[&str],
        connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error>;
}

/// PostgreSQL implementation of [`RetentionStore`].
pub struct PgRetentionStore<'a>(pub &'a PgPool);

#[async_trait]
impl RetentionStore for PgRetentionStore<'_> {
    async fn delete_old_messages(
        &self,
        cutoff: DateTime<Utc>,
        connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error> {
        let query =
            sqlx::query("DELETE FROM posts WHERE created_at < $1 AND NOT is_pinned").bind(cutoff);
        let result = match connection {
            Some(connection) => query.execute(connection).await?,
            None => query.execute(self.0).await?,
        };

        Ok(result.rows_affected())
    }

    async fn fetch_expired_file_records(
        &self,
        cutoff: DateTime<Utc>,
        limit: u64,
        connection: Option<&mut PgConnection>,
    ) -> Result<Vec<ExpiredFileRecord>, sqlx::Error> {
        let query = sqlx::query_as::<_, (Uuid, Uuid, String, Option<String>)>(
            "SELECT id, uploader_id, key, thumbnail_key FROM files \
             WHERE created_at < $1 ORDER BY created_at LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit as i64);
        let records = match connection {
            Some(connection) => query.fetch_all(connection).await?,
            None => query.fetch_all(self.0).await?,
        };

        Ok(records
            .into_iter()
            .map(|(id, uploader_id, key, thumbnail_key)| ExpiredFileRecord {
                id,
                uploader_id,
                key,
                thumbnail_key,
            })
            .collect())
    }

    async fn delete_files_by_keys(
        &self,
        keys: &[&str],
        connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error> {
        let query = sqlx::query("DELETE FROM files WHERE key = ANY($1::text[])").bind(keys);
        let result = match connection {
            Some(connection) => query.execute(connection).await?,
            None => query.execute(self.0).await?,
        };

        Ok(result.rows_affected())
    }
}

/// Backend storage operations required by [`run_orphan_scan`].
#[async_trait]
pub trait OrphanStore: Send + Sync {
    /// Return the subset of `keys` that exist in the `files` table.
    async fn filter_existing_keys(
        &self,
        keys: &[String],
        connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error>;

    /// Return the subset of derivative object `keys` (under `thumbnails/` or
    /// `previews/`) that are still referenced by a row in the `files` table.
    async fn filter_existing_derivative_keys(
        &self,
        keys: &[String],
        connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error>;
}

/// PostgreSQL implementation of [`OrphanStore`].
pub struct PgOrphanStore<'a>(pub &'a PgPool);

#[async_trait]
impl OrphanStore for PgOrphanStore<'_> {
    async fn filter_existing_keys(
        &self,
        keys: &[String],
        connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error> {
        let query = sqlx::query_as("SELECT key FROM files WHERE key = ANY($1::text[])").bind(keys);
        let existing_keys: Vec<(String,)> = match connection {
            Some(connection) => query.fetch_all(connection).await?,
            None => query.fetch_all(self.0).await?,
        };

        Ok(existing_keys.into_iter().map(|r| r.0).collect())
    }

    async fn filter_existing_derivative_keys(
        &self,
        keys: &[String],
        connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error> {
        let mut prefixes = Vec::with_capacity(keys.len());
        let mut index_prefixes = Vec::with_capacity(keys.len());

        for (index, key) in keys.iter().enumerate() {
            if let Some(prefix) = derivative_key_to_main_prefix(key) {
                prefixes.push(prefix.clone());
                index_prefixes.push((index, prefix));
            }
        }

        if prefixes.is_empty() {
            return Ok(HashSet::new());
        }

        let query =
            sqlx::query_as("SELECT key FROM files WHERE key LIKE ANY($1::text[])").bind(&prefixes);
        let existing_rows: Vec<(String,)> = match connection {
            Some(connection) => query.fetch_all(connection).await?,
            None => query.fetch_all(self.0).await?,
        };
        let existing_main_keys: Vec<String> = existing_rows.into_iter().map(|r| r.0).collect();

        let mut existing_derivatives = HashSet::new();
        for (index, prefix) in index_prefixes {
            // `prefix` is a SQL LIKE pattern ending in '%'; compare the literal stem.
            let literal = prefix.trim_end_matches('%');
            if existing_main_keys.iter().any(|k| k.starts_with(literal)) {
                existing_derivatives.insert(keys[index].clone());
            }
        }

        Ok(existing_derivatives)
    }
}

/// Convert a derivative object key such as `thumbnails/{uploader_id}/{file_id}.jpg`
/// or `previews/{uploader_id}/{file_id}.jpg` into the main file key wildcard
/// `files/{uploader_id}/{file_id}.%` used to look up the parent row.
fn derivative_key_to_main_prefix(key: &str) -> Option<String> {
    let parts: Vec<&str> = key.split('/').collect();
    if parts.len() < 3 {
        return None;
    }

    let file_stem = parts[2]
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(parts[2]);
    Some(format!("files/{}/{}.%", parts[1], file_stem))
}

/// Run the retention cleanup job.
///
/// File rows are deleted only after their corresponding S3 object has been
/// removed (or is already absent). If S3 deletion fails for a particular key,
/// the error is logged and processing continues; that row is left in place for
/// the next run.
pub async fn run_retention_cleanup<S: ObjectStorage>(
    db: &PgPool,
    storage: &S,
    config: RetentionConfig,
) -> Result<RetentionStats, sqlx::Error> {
    run_retention_cleanup_with_store(&PgRetentionStore(db), storage, config).await
}

/// Testable version of [`run_retention_cleanup`] that accepts any
/// [`RetentionStore`] implementation.
pub async fn run_retention_cleanup_with_store<S: ObjectStorage, R: RetentionStore>(
    store: &R,
    storage: &S,
    config: RetentionConfig,
) -> Result<RetentionStats, sqlx::Error> {
    run_retention_cleanup_inner(store, storage, config, None).await
}

async fn run_retention_cleanup_inner<S: ObjectStorage, R: RetentionStore>(
    store: &R,
    storage: &S,
    config: RetentionConfig,
    mut owner: Option<&mut PoolConnection<Postgres>>,
) -> Result<RetentionStats, sqlx::Error> {
    let mut stats = RetentionStats::default();

    // Clean up old messages
    if config.message_retention_days > 0 {
        let cutoff = Utc::now() - Duration::days(config.message_retention_days);

        check_owner(&mut owner).await?;
        let connection = owner.as_deref_mut().map(|connection| &mut **connection);
        stats.messages_deleted = store.delete_old_messages(cutoff, connection).await?;
        info!(
            "Retention: Deleted {} messages older than {} days",
            stats.messages_deleted, config.message_retention_days
        );
    }

    // Clean up old files
    if config.file_retention_days > 0 {
        let cutoff = Utc::now() - Duration::days(config.file_retention_days);
        let mut total_deleted: u64 = 0;
        let mut file_keys: Vec<String> = Vec::new();

        // Process expired files in bounded batches (oldest first). Rows are
        // removed as they are processed, so re-fetching from the cutoff is a
        // stable keyset and never loads the whole backlog into memory.
        loop {
            check_owner(&mut owner).await?;
            let connection = owner.as_deref_mut().map(|connection| &mut **connection);
            let records = store
                .fetch_expired_file_records(cutoff, RETENTION_FILE_BATCH, connection)
                .await?;
            if records.is_empty() {
                break;
            }

            let mut deleted_keys: Vec<&str> = Vec::with_capacity(records.len());

            for record in &records {
                check_owner(&mut owner).await?;
                let mut all_deleted = true;

                // Delete derivative objects first. If the primary delete fails we
                // keep the files row for retry; derivatives are best-effort and must
                // not prevent removing a row whose primary object is already gone.
                if let Some(thumbnail_key) = &record.thumbnail_key {
                    check_owner(&mut owner).await?;
                    if let Err(e) = storage.delete_object(thumbnail_key).await {
                        stats.file_delete_errors += 1;
                        warn!(
                            error = %e,
                            key = %thumbnail_key,
                            "Retention: failed to delete thumbnail S3 object"
                        );
                    }
                }

                let preview_key = format!("previews/{}/{}.jpg", record.uploader_id, record.id);
                check_owner(&mut owner).await?;
                if let Err(e) = storage.delete_object(&preview_key).await {
                    stats.file_delete_errors += 1;
                    warn!(
                        error = %e,
                        key = %preview_key,
                        "Retention: failed to delete preview S3 object"
                    );
                }

                check_owner(&mut owner).await?;
                if let Err(e) = storage.delete_object(&record.key).await {
                    all_deleted = false;
                    stats.file_delete_errors += 1;
                    warn!(
                        error = %e,
                        key = %record.key,
                        "Retention: failed to delete primary S3 object; leaving files row for retry"
                    );
                }

                if all_deleted {
                    deleted_keys.push(record.key.as_str());
                }
                file_keys.push(record.key.clone());
            }

            if !deleted_keys.is_empty() {
                check_owner(&mut owner).await?;
                let connection = owner.as_deref_mut().map(|connection| &mut **connection);
                total_deleted += store
                    .delete_files_by_keys(&deleted_keys, connection)
                    .await?;
            }
        }

        stats.files_deleted = total_deleted;
        stats.file_keys = file_keys;
        info!(
            "Retention: Deleted {} files older than {} days ({} S3 errors)",
            stats.files_deleted, config.file_retention_days, stats.file_delete_errors
        );
    }

    Ok(stats)
}

async fn check_owner(owner: &mut Option<&mut PoolConnection<Postgres>>) -> Result<(), sqlx::Error> {
    if let Some(connection) = owner.as_deref_mut() {
        ensure_retention_owner(connection).await?;
    }
    Ok(())
}

/// Run an orphan S3 object scan.
///
/// Lists objects in the configured bucket and deletes any object whose key is
/// not referenced by a row in the `files` table. The scan is paginated and
/// throttled to avoid overwhelming S3 or the database.
pub async fn run_orphan_scan<S: ObjectStorage>(
    db: &PgPool,
    storage: &S,
    config: &RetentionJobConfig,
) -> Result<OrphanScanStats, AppError> {
    run_orphan_scan_with_store(&PgOrphanStore(db), storage, config).await
}

/// Testable version of [`run_orphan_scan`] that accepts any [`OrphanStore`]
/// implementation.
pub async fn run_orphan_scan_with_store<S: ObjectStorage, O: OrphanStore>(
    store: &O,
    storage: &S,
    config: &RetentionJobConfig,
) -> Result<OrphanScanStats, AppError> {
    run_orphan_scan_inner(store, storage, config, None).await
}

async fn run_orphan_scan_inner<S: ObjectStorage, O: OrphanStore>(
    store: &O,
    storage: &S,
    config: &RetentionJobConfig,
    mut owner: Option<&mut PoolConnection<Postgres>>,
) -> Result<OrphanScanStats, AppError> {
    let mut stats = OrphanScanStats::default();
    let max_keys = config
        .orphan_scan_page_size
        .clamp(1, 1000)
        .try_into()
        .unwrap_or(1000);
    let page_delay = StdDuration::from_millis(config.orphan_scan_page_delay_ms.max(1));
    let effective_min_age_seconds = config
        .orphan_scan_min_age_seconds
        .max(ORPHAN_SCAN_MIN_AGE_FLOOR_SECONDS);
    if effective_min_age_seconds != config.orphan_scan_min_age_seconds {
        warn!(
            configured = config.orphan_scan_min_age_seconds,
            floor = ORPHAN_SCAN_MIN_AGE_FLOOR_SECONDS,
            "Orphan scan min_age_seconds below safe floor; clamping"
        );
    }
    let min_age_cutoff = Utc::now() - Duration::seconds(effective_min_age_seconds as i64);

    for prefix in ["files/", "thumbnails/", "previews/"] {
        let mut continuation_token: Option<String> = None;

        loop {
            check_owner(&mut owner).await.map_err(AppError::from)?;
            let page = storage
                .list_objects(Some(prefix), continuation_token.as_deref(), max_keys)
                .await?;

            process_orphan_page(
                store,
                storage,
                prefix,
                &page,
                min_age_cutoff,
                &mut stats,
                &mut owner,
            )
            .await?;

            continuation_token = page.next_continuation_token.clone();
            stats.pages_scanned += 1;
            stats.objects_scanned += page.keys.len() as u64;

            if continuation_token.is_none() {
                break;
            }

            tokio::time::sleep(page_delay).await;
        }
    }

    info!(
        "Orphan scan complete: {} objects scanned, {} orphans deleted, {} errors",
        stats.objects_scanned, stats.orphans_deleted, stats.orphan_delete_errors
    );

    Ok(stats)
}

async fn process_orphan_page<S: ObjectStorage, O: OrphanStore>(
    store: &O,
    storage: &S,
    prefix: &str,
    page: &ListObjectsResult,
    min_age_cutoff: DateTime<Utc>,
    stats: &mut OrphanScanStats,
    owner: &mut Option<&mut PoolConnection<Postgres>>,
) -> Result<(), sqlx::Error> {
    if page.keys.is_empty() {
        return Ok(());
    }

    let candidate_keys: Vec<String> = page
        .objects
        .iter()
        .filter(|obj| is_old_enough_for_orphan_scan(obj, min_age_cutoff))
        .map(|obj| obj.key.clone())
        .collect();
    let skipped = page.keys.len() - candidate_keys.len();

    if skipped > 0 {
        info!(
            skipped,
            prefix, "Orphan scan: skipped recently-created objects that may be in-flight uploads"
        );
    }

    if candidate_keys.is_empty() {
        return Ok(());
    }

    check_owner(owner).await?;
    let existing = if prefix == "files/" {
        let connection = owner.as_deref_mut().map(|connection| &mut **connection);
        store
            .filter_existing_keys(&candidate_keys, connection)
            .await?
    } else {
        let connection = owner.as_deref_mut().map(|connection| &mut **connection);
        store
            .filter_existing_derivative_keys(&candidate_keys, connection)
            .await?
    };
    let orphans: Vec<&String> = candidate_keys
        .iter()
        .filter(|key| !existing.contains(*key))
        .collect();

    info!(
        "Orphan scan: page of {} objects, {} orphans found",
        candidate_keys.len(),
        orphans.len()
    );

    for key in orphans {
        check_owner(owner).await?;
        match storage.delete_object(key).await {
            Ok(()) => {
                stats.orphans_deleted += 1;
                info!(key = %key, "Orphan scan: deleted orphan object");
            }
            Err(e) => {
                stats.orphan_delete_errors += 1;
                warn!(error = %e, key = %key, "Orphan scan: failed to delete orphan object");
            }
        }
    }

    Ok(())
}

/// Returns true when an object's last-modified timestamp is old enough that
/// any in-flight upload should already have committed its `files` row.
fn is_old_enough_for_orphan_scan(obj: &ListedObject, cutoff: DateTime<Utc>) -> bool {
    obj.last_modified
        .map(|last_modified| last_modified <= cutoff)
        .unwrap_or(false)
}

/// Spawn the retention job as a background task.
///
/// Returns the task handle so the caller (the bootstrap runtime supervisor)
/// can join it during shutdown instead of detaching it.
pub fn spawn_retention_job(
    db: PgPool,
    storage: crate::storage::S3Client,
    job_config: RetentionJobConfig,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut restart_delay_secs = 1u64;

        loop {
            let db_for_run = db.clone();
            let storage_for_run = storage.clone();
            let config_for_run = job_config.clone();
            let shutdown_for_run = shutdown.clone();
            let run_handle = tokio::spawn(async move {
                run_retention_loop(
                    db_for_run,
                    storage_for_run,
                    config_for_run,
                    shutdown_for_run,
                )
                .await;
            });

            match run_handle.await {
                Ok(()) => {
                    warn!("Retention worker exited unexpectedly; restarting");
                }
                Err(join_error) => {
                    error!(
                        error = %join_error,
                        "Retention worker panicked; restarting"
                    );
                }
            }

            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(StdDuration::from_secs(restart_delay_secs)) => {}
            }
            restart_delay_secs = (restart_delay_secs * 2).min(60);
        }
    })
}

/// Run one generic retention pass under a single PostgreSQL session lock.
/// The lock is held from the config read through optional orphan scanning.
pub async fn run_retention_pass<S: ObjectStorage>(
    db: &PgPool,
    storage: &S,
    job_config: &RetentionJobConfig,
    run_orphan_scan: bool,
    shutdown: &CancellationToken,
) -> Result<RetentionPassOutcome, sqlx::Error> {
    let mut connection = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(RetentionPassOutcome::Cancelled),
        connection = db.acquire() => connection?,
    };
    connection.close_on_drop();
    let backend_pid: i32 = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(RetentionPassOutcome::Cancelled),
        result = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *connection) => result?,
    };
    let owns_pass: bool = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(RetentionPassOutcome::Cancelled),
        result = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(RETENTION_WORKER_LOCK_KEY)
            .fetch_one(&mut *connection) => result?,
    };
    if !owns_pass {
        connection.close().await?;
        return Ok(RetentionPassOutcome::NotOwner);
    }

    let pass = async {
        ensure_retention_owner(&mut connection).await?;
        let config_result: Result<Option<(i32, i32)>, sqlx::Error> = sqlx::query_as(
            "SELECT (compliance->'message_retention_days')::int, \
             (compliance->'file_retention_days')::int \
             FROM server_config WHERE id = 'default'",
        )
        .fetch_optional(&mut *connection)
        .await;
        let mut cleanup_error = None;
        let config = match config_result {
            Ok(config) => config,
            Err(error) => {
                cleanup_error = Some(error.to_string());
                None
            }
        };
        if let Some((message_days, file_days)) = config {
            if message_days > 0 || file_days > 0 {
                if let Err(error) = run_retention_cleanup_inner(
                    &PgRetentionStore(db),
                    storage,
                    RetentionConfig {
                        message_retention_days: message_days as i64,
                        file_retention_days: file_days as i64,
                    },
                    Some(&mut connection),
                )
                .await
                {
                    cleanup_error = Some(error.to_string());
                }
            }
        }
        let mut orphan_scan_completed = false;
        if run_orphan_scan {
            match run_orphan_scan_inner(
                &PgOrphanStore(db),
                storage,
                job_config,
                Some(&mut connection),
            )
            .await
            {
                Ok(_) => orphan_scan_completed = true,
                Err(error) => {
                    if cleanup_error.is_none() {
                        cleanup_error = Some(error.to_string());
                    }
                }
            }
        }
        Ok::<_, sqlx::Error>((orphan_scan_completed, cleanup_error))
    };

    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            let _ = connection.detach().close_hard().await;
            Ok(RetentionPassOutcome::Cancelled)
        }
        _ = monitor_retention_lock(db, backend_pid) => {
            let _ = connection.detach().close_hard().await;
            Err(sqlx::Error::Protocol("retention advisory lock connection was lost".into()))
        }
        result = pass => {
            let (orphan_scan_completed, cleanup_error) = result?;
            ensure_retention_owner(&mut connection).await?;
            let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
                .bind(RETENTION_WORKER_LOCK_KEY)
                .fetch_one(&mut *connection)
                .await?;
            if !unlocked {
                return Err(sqlx::Error::Protocol("retention advisory lock was not held during release".into()));
            }
            connection.close().await?;
            Ok(RetentionPassOutcome::Completed { orphan_scan_completed, cleanup_error })
        }
    }
}

async fn monitor_retention_lock(db: &PgPool, backend_pid: i32) {
    let mut connection = match PgConnection::connect_with(&db.connect_options()).await {
        Ok(connection) => connection,
        Err(_) => return,
    };
    loop {
        tokio::time::sleep(StdDuration::from_millis(100)).await;
        let held: Result<bool, sqlx::Error> = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
             AND pid = $1 AND granted \
             AND classid = ((($2 >> 32) & 4294967295)::oid) \
             AND objid = (($2 & 4294967295)::oid) AND objsubid = 1)",
        )
        .bind(backend_pid)
        .bind(RETENTION_WORKER_LOCK_KEY)
        .fetch_one(&mut connection)
        .await;
        if !matches!(held, Ok(true)) {
            return;
        }
    }
}

async fn run_retention_loop(
    db: PgPool,
    storage: crate::storage::S3Client,
    job_config: RetentionJobConfig,
    shutdown: CancellationToken,
) {
    // Run every hour
    let mut interval = tokio::time::interval(StdDuration::from_secs(3600));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_orphan_scan: Option<tokio::time::Instant> = None;
    let orphan_scan_interval = StdDuration::from_secs(job_config.orphan_scan_interval_hours * 3600);

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = interval.tick() => {}
        }

        let scan_orphans = job_config.orphan_scan_enabled
            && last_orphan_scan
                .map(|last| last.elapsed() >= orphan_scan_interval)
                .unwrap_or(true);
        match run_retention_pass(&db, &storage, &job_config, scan_orphans, &shutdown).await {
            Ok(RetentionPassOutcome::Completed {
                orphan_scan_completed,
                cleanup_error,
            }) => {
                if orphan_scan_completed {
                    last_orphan_scan = Some(tokio::time::Instant::now());
                }
                if let Some(error) = cleanup_error {
                    warn!(error, "retention pass cleanup or scan operation failed");
                }
            }
            Ok(RetentionPassOutcome::NotOwner) => {
                tracing::debug!("generic retention pass is owned by another node");
            }
            Ok(RetentionPassOutcome::Cancelled) => break,
            Err(error) => warn!(error = %error, "retention pass failed; will retry next tick"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use tokio::sync::Mutex;

    #[derive(Default, Clone)]
    struct InMemoryRetentionStore {
        file_records: Arc<Mutex<Vec<ExpiredFileRecord>>>,
        deleted_files: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl RetentionStore for InMemoryRetentionStore {
        async fn delete_old_messages(
            &self,
            _cutoff: DateTime<Utc>,
            _connection: Option<&mut PgConnection>,
        ) -> Result<u64, sqlx::Error> {
            Ok(0)
        }

        async fn fetch_expired_file_records(
            &self,
            _cutoff: DateTime<Utc>,
            limit: u64,
            _connection: Option<&mut PgConnection>,
        ) -> Result<Vec<ExpiredFileRecord>, sqlx::Error> {
            // Mirror the DB: each call returns the next batch and removes the
            // rows, so the driver's pagination loop terminates after the
            // backlog is drained.
            let mut records = self.file_records.lock().await;
            let take = (limit as usize).min(records.len());
            Ok(records.drain(..take).collect())
        }

        async fn delete_files_by_keys(
            &self,
            keys: &[&str],
            _connection: Option<&mut PgConnection>,
        ) -> Result<u64, sqlx::Error> {
            let mut deleted = self.deleted_files.lock().await;
            deleted.extend(keys.iter().map(|&k| k.to_string()));
            Ok(keys.len() as u64)
        }
    }

    #[derive(Default, Clone)]
    struct InMemoryOrphanStore {
        existing: Arc<HashSet<String>>,
    }

    impl InMemoryOrphanStore {
        fn with_existing(keys: &[&str]) -> Self {
            Self {
                existing: Arc::new(keys.iter().map(|s| s.to_string()).collect()),
            }
        }
    }

    #[async_trait]
    impl OrphanStore for InMemoryOrphanStore {
        async fn filter_existing_keys(
            &self,
            keys: &[String],
            _connection: Option<&mut PgConnection>,
        ) -> Result<HashSet<String>, sqlx::Error> {
            Ok(keys
                .iter()
                .filter(|k| self.existing.contains(*k))
                .cloned()
                .collect())
        }

        async fn filter_existing_derivative_keys(
            &self,
            keys: &[String],
            _connection: Option<&mut PgConnection>,
        ) -> Result<HashSet<String>, sqlx::Error> {
            Ok(keys
                .iter()
                .filter(|k| {
                    derivative_key_to_main_prefix(k)
                        .map(|prefix| {
                            // `prefix` is a SQL LIKE pattern ending in '%'.
                            let literal = prefix.trim_end_matches('%');
                            self.existing.iter().any(|main| main.starts_with(literal))
                        })
                        .unwrap_or(false)
                })
                .cloned()
                .collect())
        }
    }

    #[derive(Clone, Default)]
    struct MockStorage {
        deleted: Arc<Mutex<Vec<String>>>,
        listed: Arc<Mutex<Vec<Vec<String>>>>,
        fail_keys: Arc<HashSet<String>>,
        not_found_keys: Arc<HashSet<String>>,
        /// Per-key last-modified overrides. Keys not present default to the
        /// Unix epoch so they are always older than the orphan-scan grace period.
        last_modified: Arc<HashMap<String, DateTime<Utc>>>,
    }

    impl MockStorage {
        fn with_listing(pages: Vec<Vec<String>>) -> Self {
            Self {
                listed: Arc::new(Mutex::new(pages)),
                ..Default::default()
            }
        }

        fn with_failed_keys(fail_keys: &[&str]) -> Self {
            Self {
                fail_keys: Arc::new(fail_keys.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            }
        }

        fn with_not_found_keys(not_found_keys: &[&str]) -> Self {
            Self {
                not_found_keys: Arc::new(not_found_keys.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            }
        }
    }

    #[async_trait]
    impl ObjectStorage for MockStorage {
        async fn delete_object(&self, key: &str) -> Result<(), AppError> {
            if self.fail_keys.contains(key) {
                return Err(AppError::ExternalService(format!(
                    "mock delete failed for {}",
                    key
                )));
            }
            if self.not_found_keys.contains(key) {
                return Ok(());
            }
            self.deleted.lock().await.push(key.to_string());
            Ok(())
        }

        async fn list_objects(
            &self,
            prefix: Option<&str>,
            _continuation_token: Option<&str>,
            _max_keys: i32,
        ) -> Result<ListObjectsResult, AppError> {
            let mut listed = self.listed.lock().await;
            let page = if listed.is_empty() {
                Vec::new()
            } else {
                listed.remove(0)
            };
            let keys: Vec<String> = page
                .clone()
                .into_iter()
                .filter(|key| prefix.is_none_or(|p| key.starts_with(p)))
                .collect();
            let objects: Vec<ListedObject> = keys
                .iter()
                .map(|key| ListedObject {
                    key: key.clone(),
                    last_modified: self
                        .last_modified
                        .get(key)
                        .copied()
                        .or(Some(DateTime::UNIX_EPOCH)),
                })
                .collect();
            // Empty pages terminate pagination so prefix-scoped tests can feed
            // distinct pages to files/, thumbnails/, and previews/.
            let next_token = if keys.is_empty() || listed.is_empty() {
                None
            } else {
                Some("next".to_string())
            };
            Ok(ListObjectsResult {
                keys,
                objects,
                next_continuation_token: next_token,
            })
        }
    }

    fn test_retention_config() -> RetentionConfig {
        RetentionConfig {
            message_retention_days: 0,
            file_retention_days: 30,
        }
    }

    fn test_orphan_config() -> RetentionJobConfig {
        RetentionJobConfig {
            orphan_scan_enabled: true,
            orphan_scan_interval_hours: 24,
            orphan_scan_page_size: 10,
            orphan_scan_page_delay_ms: 1,
            orphan_scan_min_age_seconds: 300,
        }
    }

    #[test]
    fn spawn_retention_job_accepts_expected_arguments() {
        // Compile-time check that the public spawn API matches the expected signature.
        let _: fn(
            PgPool,
            crate::storage::S3Client,
            RetentionJobConfig,
            CancellationToken,
        ) -> tokio::task::JoinHandle<()> = spawn_retention_job;
    }

    fn file_record(key: &str) -> ExpiredFileRecord {
        ExpiredFileRecord {
            id: Uuid::new_v4(),
            uploader_id: Uuid::new_v4(),
            key: key.to_string(),
            thumbnail_key: None,
        }
    }

    fn preview_key(record: &ExpiredFileRecord) -> String {
        format!("previews/{}/{}.jpg", record.uploader_id, record.id)
    }

    #[tokio::test]
    async fn retention_cleanup_deletes_db_rows_when_s3_succeeds() {
        let records = vec![file_record("a"), file_record("b")];
        let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

        let store = InMemoryRetentionStore {
            file_records: Arc::new(Mutex::new(records)),
            ..Default::default()
        };
        let storage = MockStorage::default();

        let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
            .await
            .unwrap();

        assert_eq!(stats.files_deleted, 2);
        assert_eq!(stats.file_delete_errors, 0);
        assert_eq!(store.deleted_files.lock().await.as_slice(), &["a", "b"]);

        let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
        assert!(deleted.contains("a"));
        assert!(deleted.contains("b"));
        assert!(expected_previews.is_subset(&deleted));
        assert_eq!(deleted.len(), 4);
    }

    #[tokio::test]
    async fn retention_cleanup_preserves_db_rows_when_s3_fails() {
        let records = vec![file_record("a"), file_record("b")];
        let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

        let store = InMemoryRetentionStore {
            file_records: Arc::new(Mutex::new(records)),
            ..Default::default()
        };
        let storage = MockStorage::with_failed_keys(&["b"]);

        let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
            .await
            .unwrap();

        assert_eq!(stats.files_deleted, 1);
        assert_eq!(stats.file_delete_errors, 1);
        assert_eq!(store.deleted_files.lock().await.as_slice(), &["a"]);

        let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
        assert!(deleted.contains("a"));
        assert!(!deleted.contains("b"));
        assert!(expected_previews.is_subset(&deleted));
        assert_eq!(deleted.len(), 3);
    }

    #[tokio::test]
    async fn retention_cleanup_deletes_db_rows_when_s3_not_found() {
        let records = vec![file_record("a"), file_record("b")];
        let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

        let store = InMemoryRetentionStore {
            file_records: Arc::new(Mutex::new(records)),
            ..Default::default()
        };
        let storage = MockStorage::with_not_found_keys(&["b"]);

        let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
            .await
            .unwrap();

        assert_eq!(stats.files_deleted, 2);
        assert_eq!(stats.file_delete_errors, 0);
        assert_eq!(store.deleted_files.lock().await.as_slice(), &["a", "b"]);

        let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
        assert!(deleted.contains("a"));
        assert!(!deleted.contains("b"));
        assert!(expected_previews.is_subset(&deleted));
        assert_eq!(deleted.len(), 3);
    }

    #[tokio::test]
    async fn retention_cleanup_deletes_thumbnail_and_preview() {
        let mut record = file_record("files/u/1.txt");
        record.thumbnail_key = Some("thumbnails/u/1.jpg".to_string());
        let expected_preview = preview_key(&record);

        let store = InMemoryRetentionStore {
            file_records: Arc::new(Mutex::new(vec![record.clone()])),
            ..Default::default()
        };
        let storage = MockStorage::default();

        let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
            .await
            .unwrap();

        assert_eq!(stats.files_deleted, 1);
        assert_eq!(stats.file_delete_errors, 0);
        assert_eq!(
            store.deleted_files.lock().await.as_slice(),
            &["files/u/1.txt"]
        );

        let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
        assert!(deleted.contains("files/u/1.txt"));
        assert!(deleted.contains("thumbnails/u/1.jpg"));
        assert!(deleted.contains(&expected_preview));
        assert_eq!(deleted.len(), 3);
    }

    #[tokio::test]
    async fn retention_cleanup_deletes_row_when_derivative_fails() {
        let mut record = file_record("files/u/1.txt");
        record.thumbnail_key = Some("thumbnails/u/1.jpg".to_string());
        let expected_preview = preview_key(&record);

        let store = InMemoryRetentionStore {
            file_records: Arc::new(Mutex::new(vec![record.clone()])),
            ..Default::default()
        };
        // Thumbnail delete fails, primary and preview succeed.
        let storage = MockStorage::with_failed_keys(&["thumbnails/u/1.jpg"]);

        let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
            .await
            .unwrap();

        // The primary object is gone, so the files row must be removed even
        // though the derivative delete failed.
        assert_eq!(stats.files_deleted, 1);
        assert_eq!(stats.file_delete_errors, 1);
        assert_eq!(
            store.deleted_files.lock().await.as_slice(),
            &["files/u/1.txt"]
        );

        let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
        assert!(deleted.contains("files/u/1.txt"));
        assert!(deleted.contains(&expected_preview));
        assert!(!deleted.contains("thumbnails/u/1.jpg"));
        assert_eq!(deleted.len(), 2);
    }

    #[tokio::test]
    async fn orphan_scan_deletes_only_unreferenced_keys() {
        let store = InMemoryOrphanStore::with_existing(&["files/a", "files/c"]);
        let storage = MockStorage::with_listing(vec![vec![
            "files/a".to_string(),
            "files/b".to_string(),
            "files/c".to_string(),
        ]]);

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 3);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(stats.orphan_delete_errors, 0);
        assert_eq!(storage.deleted.lock().await.as_slice(), &["files/b"]);
    }

    #[tokio::test]
    async fn orphan_scan_continues_on_delete_failure() {
        let store = InMemoryOrphanStore::default();
        let storage = MockStorage {
            listed: Arc::new(Mutex::new(vec![vec![
                "files/a".to_string(),
                "files/b".to_string(),
            ]])),
            fail_keys: Arc::new(["files/b".to_string()].into_iter().collect()),
            ..Default::default()
        };

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 2);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(stats.orphan_delete_errors, 1);
        assert_eq!(storage.deleted.lock().await.as_slice(), &["files/a"]);
    }

    #[tokio::test]
    async fn orphan_scan_deletes_orphans_across_multiple_pages() {
        let store = InMemoryOrphanStore::with_existing(&["files/a", "files/c"]);
        let storage = MockStorage::with_listing(vec![
            vec!["files/a".to_string(), "files/b".to_string()],
            vec!["files/c".to_string(), "files/d".to_string()],
        ]);

        let mut config = test_orphan_config();
        config.orphan_scan_page_delay_ms = 0;

        let stats = run_orphan_scan_with_store(&store, &storage, &config)
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 4);
        assert_eq!(stats.pages_scanned, 4);
        assert_eq!(stats.orphans_deleted, 2);
        assert_eq!(stats.orphan_delete_errors, 0);

        let mut deleted = storage.deleted.lock().await.clone();
        deleted.sort();
        assert_eq!(deleted, vec!["files/b", "files/d"]);
    }

    #[tokio::test]
    async fn orphan_scan_respects_files_prefix() {
        let store = InMemoryOrphanStore::default();
        let storage = MockStorage::with_listing(vec![vec![
            "files/orphan.txt".to_string(),
            "other-bucket-object".to_string(),
            "logs/debug.log".to_string(),
        ]]);

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 1);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(
            storage.deleted.lock().await.as_slice(),
            &["files/orphan.txt"]
        );
    }

    #[tokio::test]
    async fn orphan_scan_deletes_unreferenced_thumbnail_objects() {
        let store = InMemoryOrphanStore::with_existing(&["files/u/1.txt"]);
        let storage = MockStorage::with_listing(vec![
            vec![],
            vec![
                "thumbnails/u/1.jpg".to_string(),
                "thumbnails/u/2.jpg".to_string(),
            ],
            vec![],
        ]);

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 2);
        assert_eq!(stats.pages_scanned, 4);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(stats.orphan_delete_errors, 0);
        assert_eq!(
            storage.deleted.lock().await.as_slice(),
            &["thumbnails/u/2.jpg"]
        );
    }

    #[tokio::test]
    async fn orphan_scan_deletes_unreferenced_preview_objects() {
        let store = InMemoryOrphanStore::with_existing(&["files/u/1.txt"]);
        let storage = MockStorage::with_listing(vec![
            vec![],
            vec![],
            vec![
                "previews/u/1.jpg".to_string(),
                "previews/u/3.jpg".to_string(),
            ],
        ]);

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 2);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(stats.orphan_delete_errors, 0);
        assert_eq!(
            storage.deleted.lock().await.as_slice(),
            &["previews/u/3.jpg"]
        );
    }

    #[tokio::test]
    async fn orphan_scan_skips_recent_objects_to_protect_in_flight_uploads() {
        let store = InMemoryOrphanStore::default();
        let storage = MockStorage {
            listed: Arc::new(Mutex::new(vec![vec![
                "files/orphan.txt".to_string(),
                "files/recent.txt".to_string(),
            ]])),
            last_modified: Arc::new(
                [("files/recent.txt".to_string(), Utc::now())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        };

        let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 2);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(stats.orphans_deleted, 1);
        assert_eq!(stats.orphan_delete_errors, 0);
        assert_eq!(
            storage.deleted.lock().await.as_slice(),
            &["files/orphan.txt"]
        );
    }

    #[tokio::test]
    async fn orphan_scan_clamps_zero_min_age_to_safe_floor() {
        let store = InMemoryOrphanStore::default();
        let storage = MockStorage {
            listed: Arc::new(Mutex::new(vec![vec!["files/orphan.txt".to_string()]])),
            last_modified: Arc::new(
                [("files/orphan.txt".to_string(), Utc::now())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        };

        let mut config = test_orphan_config();
        config.orphan_scan_min_age_seconds = 0;

        let stats = run_orphan_scan_with_store(&store, &storage, &config)
            .await
            .unwrap();

        assert_eq!(stats.objects_scanned, 1);
        assert_eq!(stats.pages_scanned, 3);
        assert_eq!(
            stats.orphans_deleted, 0,
            "recent object must not be deleted when min_age is clamped"
        );
        assert!(storage.deleted.lock().await.is_empty());
    }
}
