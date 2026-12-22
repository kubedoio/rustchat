//! Durable realtime replay repository.
//!
//! Owns every SQL statement that touches the E3 replay outbox. The in-memory
//! [`crate::realtime::ConnectionStore`] remains the hot path; this store is the
//! durable shadow described by ADR-009. All queries use runtime
//! `sqlx::query*` strings, so no compile-time checked SQL or offline query
//! cache is required.

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

/// Sanity cap for configured retention: ten years. Prevents a pathological
/// `u64` from overflowing `chrono::Duration` while still being effectively
/// "keep forever" for a chat deployment.
pub const MAX_RETENTION_HOURS: u64 = 24 * 365 * 10;

/// Convert configured retention hours into a non-panicking duration.
pub fn retention_duration(hours: u64) -> Duration {
    let clamped =
        i64::try_from(hours.min(MAX_RETENTION_HOURS)).unwrap_or(MAX_RETENTION_HOURS as i64);
    Duration::hours(clamped)
}

/// Durable replay storage backing one process.
#[derive(Clone)]
pub struct RealtimeReplayStore {
    pool: PgPool,
    retention: Duration,
}

impl RealtimeReplayStore {
    pub fn new(pool: PgPool, retention: Duration) -> Self {
        Self { pool, retention }
    }

    /// Acquire a dedicated connection for a bounded retention pass. The pass
    /// keeps its advisory lock on this connection while each query commits
    /// independently, so replay writers continue using the pool normally.
    pub async fn acquire_retention_connection(
        &self,
    ) -> sqlx::Result<sqlx::pool::PoolConnection<Postgres>> {
        self.pool.acquire().await
    }

    /// Terminate a retention backend after its in-flight query is cancelled.
    /// PostgreSQL may continue waiting on a row lock after the client future
    /// is dropped, so closing the client socket alone is not always prompt.
    pub async fn terminate_retention_backend(&self, backend_pid: i32) -> sqlx::Result<bool> {
        let mut connection = PgConnection::connect_with(&self.pool.connect_options()).await?;
        let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(backend_pid)
            .fetch_one(&mut connection)
            .await?;
        connection.close().await?;
        Ok(terminated)
    }

    pub async fn delete_expired_sessions_on(
        connection: &mut PgConnection,
        limit: i64,
    ) -> sqlx::Result<u64> {
        let result = sqlx::query(
            r#"
            DELETE FROM realtime_connection_sessions
            WHERE connection_id IN (
                SELECT connection_id
                FROM realtime_connection_sessions
                WHERE expires_at < now()
                ORDER BY expires_at ASC
                LIMIT $1
            )
              AND expires_at < now()
            "#,
        )
        .bind(limit.max(0))
        .execute(&mut *connection)
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn over_cap_connections_on(
        connection: &mut PgConnection,
        max_events: i64,
        limit: i64,
    ) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            r#"
            SELECT connection_id
            FROM realtime_connection_events
            GROUP BY connection_id
            HAVING COUNT(*) > $1
            ORDER BY connection_id ASC
            LIMIT $2
            "#,
        )
        .bind(max_events.max(0))
        .bind(limit.max(0))
        .fetch_all(&mut *connection)
        .await
    }

    pub async fn trim_connection_events_on(
        connection: &mut PgConnection,
        connection_id: Uuid,
        max_events: i64,
    ) -> sqlx::Result<u64> {
        let result = sqlx::query(
            r#"
            WITH excess AS (
                SELECT GREATEST(COUNT(*) - $2, 0) AS n
                FROM realtime_connection_events
                WHERE connection_id = $1
            )
            DELETE FROM realtime_connection_events
            WHERE connection_id = $1
              AND seq IN (
                  SELECT seq
                  FROM realtime_connection_events
                  WHERE connection_id = $1
                  ORDER BY seq ASC
                  LIMIT (SELECT n FROM excess)
              )
            "#,
        )
        .bind(connection_id)
        .bind(max_events.max(0))
        .execute(&mut *connection)
        .await?;
        Ok(result.rows_affected())
    }

    /// Create or refresh the durable session row for a connection.
    ///
    /// `assigned_floor` is the highest sequence assigned so far. On conflict
    /// it can only raise `assigned_seq`; it can never reduce it below an
    /// already-persisted or already-assigned value.
    pub async fn upsert_session(
        &self,
        connection_id: Uuid,
        user_id: Uuid,
        node_id: Option<&str>,
        assigned_floor: i64,
    ) -> sqlx::Result<()> {
        sqlx::query(UPSERT_SESSION_SQL)
            .bind(connection_id)
            .bind(user_id)
            .bind(node_id)
            .bind(assigned_floor.max(0))
            .bind(self.retention)
            .execute(&self.pool)
            .await
            .map(|_| ())
    }

    /// Look up a session and classify it as active, expired, or missing.
    ///
    /// A row that exists but is past `expires_at` stays distinguishable so the
    /// resume path can report `session_expired` rather than a generic miss.
    pub async fn load_session(&self, connection_id: Uuid) -> sqlx::Result<SessionLookup> {
        let row = sqlx::query_as::<_, SessionRow>(
            r#"
            SELECT connection_id,
                   user_id,
                   node_id,
                   assigned_seq,
                   durable_seq,
                   gap_floor,
                   expires_at,
                   (expires_at > now()) AS active
            FROM realtime_connection_sessions
            WHERE connection_id = $1
            "#,
        )
        .bind(connection_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(match row {
            None => SessionLookup::Missing,
            Some(row) if !row.active => SessionLookup::Expired,
            Some(row) => SessionLookup::Active(row.into()),
        })
    }

    /// Load replay rows after `after_seq`, plus the session-wide `MIN(seq)`.
    ///
    /// Both reads share one transaction so the gap check sees a consistent
    /// snapshot: the `LIMIT`-ed scan cannot reveal how far back the stored
    /// stream actually starts.
    pub async fn load_replay_rows(
        &self,
        connection_id: Uuid,
        after_seq: i64,
        limit: i64,
    ) -> sqlx::Result<ReplayRows> {
        let mut tx = self.pool.begin().await?;
        // The row scan and MIN(seq) gap check must see one snapshot; under the
        // default READ COMMITTED each statement gets a fresh snapshot and a
        // concurrent compaction could make them disagree.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;

        let events = sqlx::query_as::<_, ReplayEventRow>(
            r#"
            SELECT seq, event, payload
            FROM realtime_connection_events
            WHERE connection_id = $1 AND seq > $2
            ORDER BY seq ASC
            LIMIT $3
            "#,
        )
        .bind(connection_id)
        .bind(after_seq)
        .bind(limit.max(0).saturating_add(1))
        .fetch_all(&mut *tx)
        .await?;

        let min_seq: Option<i64> = sqlx::query_scalar(
            "SELECT MIN(seq) FROM realtime_connection_events WHERE connection_id = $1",
        )
        .bind(connection_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(finish_rows(events, min_seq, limit))
    }

    /// Read the session and its replay rows from one consistent snapshot.
    ///
    /// The resume path must not observe a session watermark from one commit and
    /// rows from a later one (a flush in between could make a truncated replay
    /// look complete). Both reads therefore share one REPEATABLE READ
    /// transaction, and `has_more` prevents a `LIMIT`-ed prefix from being
    /// mistaken for the whole tail.
    pub async fn load_session_with_rows(
        &self,
        connection_id: Uuid,
        after_seq: i64,
        limit: i64,
    ) -> sqlx::Result<SessionReplayLookup> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;

        let row = sqlx::query_as::<_, SessionRow>(
            r#"
            SELECT connection_id,
                   user_id,
                   node_id,
                   assigned_seq,
                   durable_seq,
                   gap_floor,
                   expires_at,
                   (expires_at > now()) AS active
            FROM realtime_connection_sessions
            WHERE connection_id = $1
            "#,
        )
        .bind(connection_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            tx.commit().await?;
            return Ok(SessionReplayLookup::Missing);
        };
        if !row.active {
            tx.commit().await?;
            return Ok(SessionReplayLookup::Expired);
        }

        let events = sqlx::query_as::<_, ReplayEventRow>(
            r#"
            SELECT seq, event, payload
            FROM realtime_connection_events
            WHERE connection_id = $1 AND seq > $2
            ORDER BY seq ASC
            LIMIT $3
            "#,
        )
        .bind(connection_id)
        .bind(after_seq)
        .bind(limit.max(0).saturating_add(1))
        .fetch_all(&mut *tx)
        .await?;

        let min_seq: Option<i64> = sqlx::query_scalar(
            "SELECT MIN(seq) FROM realtime_connection_events WHERE connection_id = $1",
        )
        .bind(connection_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(SessionReplayLookup::Active {
            session: ReplaySession::from(row),
            rows: finish_rows(events, min_seq, limit),
        })
    }

    /// Persist one connection's flush batch and advance its watermarks.
    ///
    /// Runs in a single transaction: session upsert, idempotent event insert,
    /// locked watermark read, then the watermark update. `persisted` counts
    /// only rows actually inserted; duplicate re-flushes affect zero rows and
    /// leave the watermarks unchanged.
    pub async fn flush_connection(&self, group: &FlushGroup) -> sqlx::Result<FlushResult> {
        let mut tx = self.pool.begin().await?;

        // The attempted set, not just the inserted set: rows identical in a
        // previous flush must still prove continuity when advancing. The
        // session watermark must also never sit below an event in the batch.
        let seqs: Vec<i64> = group.events.iter().map(|event| event.seq).collect();
        let max_attempted_seq = seqs.iter().copied().max().unwrap_or(0);
        let assigned_seq = group.assigned_seq.max(max_attempted_seq);

        sqlx::query(UPSERT_SESSION_SQL)
            .bind(group.connection_id)
            .bind(group.user_id)
            .bind(group.node_id.as_deref())
            .bind(assigned_seq)
            .bind(self.retention)
            .execute(&mut *tx)
            .await?;

        let mut persisted = 0usize;
        if !group.events.is_empty() {
            let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(
                "INSERT INTO realtime_connection_events (connection_id, seq, event, payload) ",
            );
            builder.push_values(group.events.iter(), |mut bind, event| {
                bind.push_bind(group.connection_id)
                    .push_bind(event.seq)
                    .push_bind(&event.event)
                    .push_bind(&event.payload);
            });
            builder.push(" ON CONFLICT (connection_id, seq) DO NOTHING");

            let result = builder.build().execute(&mut *tx).await?;
            persisted = result.rows_affected() as usize;
        }

        let (prev_durable, _prev_gap_floor): (i64, i64) = sqlx::query_as(
            r#"
            SELECT durable_seq, gap_floor
            FROM realtime_connection_sessions
            WHERE connection_id = $1
            FOR UPDATE
            "#,
        )
        .bind(group.connection_id)
        .fetch_one(&mut *tx)
        .await?;

        // Derive the contiguous prefix from the rows actually stored, not just
        // this batch: a batch can fill an old hole, start above stored rows, or
        // leave newer stored runs disconnected. Batch-only math would clear a
        // real gap or miss one introduced by a concurrent/earlier flush.
        let stored_seqs: Vec<i64> = sqlx::query_scalar(
            r#"
            SELECT seq
            FROM realtime_connection_events
            WHERE connection_id = $1 AND seq > $2
            ORDER BY seq ASC
            "#,
        )
        .bind(group.connection_id)
        .bind(prev_durable)
        .fetch_all(&mut *tx)
        .await?;

        let (durable_seq, gap_floor) = contiguous_tail(prev_durable, &stored_seqs);

        sqlx::query(
            r#"
            UPDATE realtime_connection_sessions
            SET assigned_seq = GREATEST(assigned_seq, $2, $3),
                durable_seq = $3,
                gap_floor = $4,
                last_activity_at = now(),
                expires_at = now() + $5
            WHERE connection_id = $1
            "#,
        )
        .bind(group.connection_id)
        .bind(assigned_seq)
        .bind(durable_seq)
        .bind(gap_floor)
        .bind(self.retention)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(FlushResult {
            persisted,
            durable_seq,
            gap_floor,
        })
    }

    /// Refresh activity/expiry without touching the watermarks.
    pub async fn touch_session(&self, connection_id: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            r#"
            UPDATE realtime_connection_sessions
            SET last_activity_at = now(),
                expires_at = now() + $2
            WHERE connection_id = $1
            "#,
        )
        .bind(connection_id)
        .bind(self.retention)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// Delete up to `limit` expired sessions (events cascade). Bounded so a
    /// retention run cannot hold one long transaction.
    pub async fn delete_expired_sessions(&self, limit: i64) -> sqlx::Result<u64> {
        let result = sqlx::query(
            r#"
            DELETE FROM realtime_connection_sessions
            WHERE connection_id IN (
                SELECT connection_id
                FROM realtime_connection_sessions
                WHERE expires_at < now()
                ORDER BY expires_at ASC
                LIMIT $1
            )
              AND expires_at < now()
            "#,
        )
        .bind(limit.max(0))
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }

    /// Connections currently holding more than `max_events` stored rows.
    ///
    /// The retention job trims these oldest-first in bounded batches; the
    /// writer's per-flush trim keeps the steady-state window enforced.
    pub async fn over_cap_connections(
        &self,
        max_events: i64,
        limit: i64,
    ) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            r#"
            SELECT connection_id
            FROM realtime_connection_events
            GROUP BY connection_id
            HAVING COUNT(*) > $1
            ORDER BY connection_id ASC
            LIMIT $2
            "#,
        )
        .bind(max_events.max(0))
        .bind(limit.max(0))
        .fetch_all(&self.pool)
        .await
    }

    /// Delete this connection's oldest events until at most `max_events` remain.
    ///
    /// Prefix-only and count-based: sequence numbers may contain holes (a
    /// backpressure drop or failed flush), so a numeric `max(seq) - cap`
    /// cutoff would discard replayable rows above the hole. Selecting the
    /// oldest `excess` rows by ordered primary key keeps exactly the newest
    /// `cap` rows and never creates an interior hole.
    pub async fn trim_connection_events(
        &self,
        connection_id: Uuid,
        max_events: i64,
    ) -> sqlx::Result<u64> {
        let result = sqlx::query(
            r#"
            WITH excess AS (
                SELECT GREATEST(COUNT(*) - $2, 0) AS n
                FROM realtime_connection_events
                WHERE connection_id = $1
            )
            DELETE FROM realtime_connection_events
            WHERE connection_id = $1
              AND seq IN (
                  SELECT seq
                  FROM realtime_connection_events
                  WHERE connection_id = $1
                  ORDER BY seq ASC
                  LIMIT (SELECT n FROM excess)
              )
            "#,
        )
        .bind(connection_id)
        .bind(max_events.max(0))
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }
}

const UPSERT_SESSION_SQL: &str = r#"
    INSERT INTO realtime_connection_sessions
        (connection_id, user_id, node_id, assigned_seq, expires_at)
    VALUES ($1, $2, $3, GREATEST($4, 0), now() + $5)
    ON CONFLICT (connection_id) DO UPDATE
    SET last_activity_at = now(),
        expires_at = now() + $5,
        node_id = COALESCE(EXCLUDED.node_id, realtime_connection_sessions.node_id),
        assigned_seq = GREATEST(
            realtime_connection_sessions.assigned_seq,
            EXCLUDED.assigned_seq,
            realtime_connection_sessions.durable_seq
        )
"#;

/// Classification of a durable session lookup.
#[derive(Debug, Clone)]
pub enum SessionLookup {
    Active(ReplaySession),
    Expired,
    Missing,
}

/// Durable session state surfaced to the resume path.
#[derive(Debug, Clone)]
pub struct ReplaySession {
    pub connection_id: Uuid,
    pub user_id: Uuid,
    pub node_id: Option<String>,
    pub assigned_seq: i64,
    pub durable_seq: i64,
    pub gap_floor: i64,
    pub expires_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    connection_id: Uuid,
    user_id: Uuid,
    node_id: Option<String>,
    assigned_seq: i64,
    durable_seq: i64,
    gap_floor: i64,
    expires_at: DateTime<Utc>,
    active: bool,
}

impl From<SessionRow> for ReplaySession {
    fn from(row: SessionRow) -> Self {
        Self {
            connection_id: row.connection_id,
            user_id: row.user_id,
            node_id: row.node_id,
            assigned_seq: row.assigned_seq,
            durable_seq: row.durable_seq,
            gap_floor: row.gap_floor,
            expires_at: row.expires_at,
        }
    }
}

/// One durable event row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReplayEventRow {
    pub seq: i64,
    pub event: String,
    pub payload: Value,
}

/// Result of a replay scan: ordered rows plus the stream's oldest stored seq.
#[derive(Debug, Clone)]
pub struct ReplayRows {
    pub events: Vec<ReplayEventRow>,
    pub min_seq: Option<i64>,
    /// True when more rows exist after `events` than the requested limit.
    ///
    /// A resume must treat this as an unserviceable replay rather than
    /// returning a prefix as if it were the whole tail.
    pub has_more: bool,
}

/// Session plus replay rows read from one consistent snapshot.
#[derive(Debug, Clone)]
pub enum SessionReplayLookup {
    Active {
        session: ReplaySession,
        rows: ReplayRows,
    },
    Expired,
    Missing,
}

/// One event handed to a flush batch.
#[derive(Debug, Clone)]
pub struct FlushEvent {
    pub seq: i64,
    pub event: String,
    pub payload: Value,
}

/// One connection's flush group.
#[derive(Debug, Clone)]
pub struct FlushGroup {
    pub connection_id: Uuid,
    pub user_id: Uuid,
    pub node_id: Option<String>,
    pub assigned_seq: i64,
    pub events: Vec<FlushEvent>,
}

/// Watermarks after a flush plus how many rows were newly inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushResult {
    pub persisted: usize,
    pub durable_seq: i64,
    pub gap_floor: i64,
}

/// Derive the contiguous-prefix watermarks from the stored sequence run.
///
/// `seqs` must be the connection's stored sequence numbers above
/// `prev_durable`, sorted ascending. Rules (ADR-009 amendment 3):
/// * `durable_seq` moves only through consecutive values starting at
///   `prev_durable + 1`; it never crosses a hole.
/// * `gap_floor` becomes the lowest seq of the first stored run above the
///   first hole, or `0` when the stream is contiguous through the stored head.
///
/// Deriving this from stored rows (not the batch) makes gap filling idempotent
/// and prevents a batch that only partially fills a hole from clearing the
/// marker.
pub fn contiguous_tail(prev_durable: i64, seqs: &[i64]) -> (i64, i64) {
    let mut durable = prev_durable.max(0);
    for &seq in seqs {
        if seq <= durable {
            continue;
        }
        if seq == durable + 1 {
            durable = seq;
        } else {
            // First stored row above the hole: `durable` is the last
            // contiguous seq and `seq` is the replayable floor above it.
            return (durable, seq);
        }
    }
    (durable, 0)
}

fn finish_rows(mut events: Vec<ReplayEventRow>, min_seq: Option<i64>, limit: i64) -> ReplayRows {
    let limit = usize::try_from(limit.max(0)).unwrap_or(usize::MAX);
    let has_more = events.len() > limit;
    events.truncate(limit);
    ReplayRows {
        events,
        min_seq,
        has_more,
    }
}

#[cfg(test)]
mod tests {
    use super::contiguous_tail;

    fn seqs(range: std::ops::RangeInclusive<i64>) -> Vec<i64> {
        range.collect()
    }

    #[test]
    fn contiguous_rows_advance_durable() {
        assert_eq!(contiguous_tail(0, &seqs(1..=10)), (10, 0));
        assert_eq!(contiguous_tail(10, &seqs(11..=20)), (20, 0));
        // Re-reading already-durable rows is a no-op.
        assert_eq!(contiguous_tail(10, &seqs(1..=12)), (12, 0));
    }

    #[test]
    fn rows_starting_above_durable_record_a_gap() {
        assert_eq!(contiguous_tail(0, &seqs(5..=8)), (0, 5));
        assert_eq!(contiguous_tail(10, &seqs(12..=15)), (10, 12));
    }

    #[test]
    fn interior_hole_sets_gap_to_first_seq_above_it() {
        // 11-13 are contiguous, 14 is missing, 15-18 form the run above.
        let stored = [11, 12, 13, 15, 16, 17, 18];
        assert_eq!(contiguous_tail(10, &stored), (13, 15));
    }

    #[test]
    fn filling_the_recorded_gap_clears_the_marker() {
        // Durable 10, hole 11-64; stored rows are 11-128 after the retry.
        assert_eq!(contiguous_tail(10, &seqs(11..=128)), (128, 0));
    }

    #[test]
    fn partial_gap_fill_keeps_the_marker() {
        // Stored rows are 11-60 plus a separate run 65-128. The prefix stops at
        // 60 and the marker must point at the run above the real hole.
        let mut stored: Vec<i64> = seqs(11..=60);
        stored.extend(seqs(65..=128));
        assert_eq!(contiguous_tail(10, &stored), (60, 65));

        // Filling the hole makes the whole stored run contiguous again.
        let mut filled: Vec<i64> = seqs(11..=60);
        filled.extend(seqs(61..=128));
        assert_eq!(contiguous_tail(10, &filled), (128, 0));

        // Only the partial run is stored: no row above 64 yet, so the caller's
        // gap is derived from the stored head, not assumed filled.
        assert_eq!(contiguous_tail(10, &seqs(11..=64)), (64, 0));
    }

    #[test]
    fn multiple_holes_report_the_first_run_above_the_first_hole() {
        // Stored 11-128 and 161-200: 129-160 is a real hole even though the
        // batch that filled 11-64 also carried 161-200.
        let mut stored: Vec<i64> = seqs(11..=128);
        stored.extend(seqs(161..=200));
        assert_eq!(contiguous_tail(10, &stored), (128, 161));
    }

    #[test]
    fn adr_backpressure_example_never_advances_across_the_hole() {
        // durable=10, no gap; backpressure dropped 11-64 and flushed 65-128.
        assert_eq!(contiguous_tail(10, &seqs(65..=128)), (10, 65));
    }

    #[test]
    fn existing_gap_is_kept_until_rows_above_it_are_filled() {
        assert_eq!(contiguous_tail(10, &seqs(65..=128)), (10, 65));
        assert_eq!(contiguous_tail(10, &seqs(90..=95)), (10, 90));
    }

    #[test]
    fn empty_stream_is_a_noop() {
        assert_eq!(contiguous_tail(10, &[]), (10, 0));
        assert_eq!(contiguous_tail(0, &[]), (0, 0));
    }
}
