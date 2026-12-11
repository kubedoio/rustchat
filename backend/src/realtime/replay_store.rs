//! Durable realtime replay repository.
//!
//! Owns every SQL statement that touches the E3 replay outbox. The in-memory
//! [`crate::realtime::ConnectionStore`] remains the hot path; this store is the
//! durable shadow described by ADR-009. All queries use runtime
//! `sqlx::query*` strings, so no compile-time checked SQL or offline query
//! cache is required.

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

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
        .bind(limit.max(0))
        .fetch_all(&mut *tx)
        .await?;

        let min_seq: Option<i64> = sqlx::query_scalar(
            "SELECT MIN(seq) FROM realtime_connection_events WHERE connection_id = $1",
        )
        .bind(connection_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(ReplayRows { events, min_seq })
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

        let (prev_durable, prev_gap_floor): (i64, i64) = sqlx::query_as(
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

        let (durable_seq, gap_floor) = advance_watermarks(prev_durable, prev_gap_floor, &seqs);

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
            "#,
        )
        .bind(limit.max(0))
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }

    /// Delete this connection's oldest events until at most `max_events` remain.
    ///
    /// Uses a numeric cutoff (`seq <= max(seq) - max_events`) instead of a row
    /// count: sequence numbers are unique per connection, so the newest `N`
    /// numeric seqs are exactly the newest `N` stored rows. This keeps the
    /// per-flush trim an O(range delete) on the primary key rather than counting
    /// the whole connection on every flush. Deletion stays prefix-only; rows
    /// above a backpressure hole are never removed to make room below it.
    pub async fn trim_connection_events(
        &self,
        connection_id: Uuid,
        max_events: i64,
    ) -> sqlx::Result<u64> {
        let result = sqlx::query(
            r#"
            WITH newest AS (
                SELECT MAX(seq) AS max_seq
                FROM realtime_connection_events
                WHERE connection_id = $1
            )
            DELETE FROM realtime_connection_events
            WHERE connection_id = $1
              AND seq <= (SELECT max_seq - $2 FROM newest)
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

/// Advance the contiguous-prefix watermarks after a flush.
///
/// Rules (ADR-009 amendment 3):
/// * `durable_seq` moves only through consecutive values starting at
///   `prev_durable + 1`; it never crosses a hole.
/// * If the batch skips ahead, `gap_floor` records the lowest seq of the
///   contiguous run above the hole. An existing gap marker is never lowered.
/// * Once a recorded gap's hole is filled, the marker clears so the stream can
///   become contiguous again.
///
/// `seqs` should contain the batch's sequence numbers. When filling a
/// previously recorded gap, include the run above the gap so the prefix can
/// advance through it.
pub fn advance_watermarks(prev_durable: i64, prev_gap_floor: i64, seqs: &[i64]) -> (i64, i64) {
    let mut ordered: Vec<i64> = seqs.iter().copied().filter(|seq| *seq > 0).collect();
    ordered.sort_unstable();
    ordered.dedup();

    let durable_start = prev_durable.max(0);
    let mut durable = durable_start;
    let mut index = ordered.partition_point(|seq| *seq <= durable);
    while index < ordered.len() && ordered[index] == durable + 1 {
        durable = ordered[index];
        index += 1;
    }

    let gap_floor = if prev_gap_floor > 0 {
        // The recorded hole sits between `prev_durable` and `prev_gap_floor`.
        // It is filled once the contiguous prefix reaches the stored run above
        // it; otherwise the marker stays exactly as recorded.
        if durable + 1 >= prev_gap_floor {
            0
        } else {
            prev_gap_floor
        }
    } else {
        // `next` is by construction above `durable + 1`: anything below was
        // either already durable or is the hole this batch skipped.
        ordered.get(index).copied().unwrap_or(0)
    };

    (durable, gap_floor)
}

#[cfg(test)]
mod tests {
    use super::advance_watermarks;

    fn seqs(range: std::ops::RangeInclusive<i64>) -> Vec<i64> {
        range.collect()
    }

    #[test]
    fn contiguous_batch_advances_durable() {
        assert_eq!(advance_watermarks(0, 0, &seqs(1..=10)), (10, 0));
        assert_eq!(advance_watermarks(10, 0, &seqs(11..=20)), (20, 0));
    }

    #[test]
    fn batch_starting_above_durable_records_gap() {
        assert_eq!(advance_watermarks(0, 0, &seqs(5..=8)), (0, 5));
        assert_eq!(advance_watermarks(10, 0, &seqs(12..=15)), (10, 12));
    }

    #[test]
    fn interior_hole_sets_gap_to_first_seq_above_it() {
        // 11-13 are contiguous, 14 is missing, 15-18 form the run above.
        let batch = [11, 12, 13, 15, 16, 17, 18];
        assert_eq!(advance_watermarks(10, 0, &batch), (13, 15));
    }

    #[test]
    fn idempotent_reflush_does_not_move_watermarks() {
        assert_eq!(advance_watermarks(10, 0, &seqs(1..=10)), (10, 0));
        assert_eq!(advance_watermarks(10, 0, &seqs(1..=12)), (12, 0));
        // Duplicates and out-of-order input are deduped and sorted first.
        assert_eq!(advance_watermarks(10, 0, &[12, 11, 12, 11, 13]), (13, 0));
    }

    #[test]
    fn filling_the_recorded_gap_clears_the_marker() {
        // durable 10, hole 11-64 recorded as gap 65; the retry batch carries
        // the whole range, so the prefix advances through the old gap run.
        assert_eq!(advance_watermarks(10, 65, &seqs(11..=128)), (128, 0));
    }

    #[test]
    fn existing_gap_is_kept_until_filled() {
        // Rows above the existing hole do not lower or clear the marker.
        assert_eq!(advance_watermarks(10, 65, &seqs(90..=95)), (10, 65));
        // Partially filling the hole also keeps it: 11-20 still leaves 21-64.
        assert_eq!(advance_watermarks(10, 65, &seqs(11..=20)), (20, 65));
    }

    #[test]
    fn adr_backpressure_example_never_advances_across_the_hole() {
        // durable=10, no gap; backpressure dropped 11-64 and flushed 65-128.
        let (durable, gap_floor) = advance_watermarks(10, 0, &seqs(65..=128));
        assert_eq!(durable, 10);
        assert_eq!(gap_floor, 65);
    }

    #[test]
    fn empty_batch_is_a_noop() {
        assert_eq!(advance_watermarks(10, 0, &[]), (10, 0));
        assert_eq!(advance_watermarks(10, 65, &[]), (10, 65));
    }
}
