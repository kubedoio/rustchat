//! Durable realtime replay writer.
//!
//! One writer per process owns a bounded in-memory queue and flushes it to the
//! durable replay tables in group-commit batches. [`enqueue`] is synchronous
//! and non-blocking: the live WebSocket path must never await PostgreSQL.
//!
//! Backpressure drops only the *oldest unflushed* events and records the loss.
//! The next flush then leaves a `gap_floor` in the durable store, so replay can
//! tell "continue from here" apart from "a hole exists" (ADR-009 amendment 3).
//!
//! [`enqueue`]: RealtimeReplayWriter::enqueue

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::config::RealtimeReplayConfig;
use crate::telemetry::metrics;

use super::replay_store::{retention_duration, FlushEvent, FlushGroup, RealtimeReplayStore};

/// Minimum queue capacity, independent of the configured flush batch.
const MIN_QUEUE_CAPACITY: usize = 1024;

/// Multiplier applied to `flush_batch` when sizing the queue.
const QUEUE_CAPACITY_MULTIPLIER: usize = 8;

/// Upper bound on the shutdown drain so process exit is never blocked long.
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// One event waiting to be persisted.
#[derive(Debug, Clone)]
struct PendingEvent {
    connection_id: Uuid,
    user_id: Uuid,
    seq: i64,
    event: String,
    payload: Value,
}

/// Bounded FIFO queue used by the writer.
///
/// Kept pure so drop-oldest and drain semantics are unit-testable without a
/// database or a running task.
#[derive(Debug)]
struct ReplayQueue {
    events: VecDeque<PendingEvent>,
    capacity: usize,
}

impl ReplayQueue {
    fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// Push an event, evicting and returning the oldest event if the queue is
    /// already full.
    fn push(&mut self, event: PendingEvent) -> Option<PendingEvent> {
        let dropped = if self.events.len() >= self.capacity {
            self.events.pop_front()
        } else {
            None
        };
        self.events.push_back(event);
        dropped
    }

    /// Remove up to `limit` events from the front, preserving FIFO order.
    fn drain_batch(&mut self, limit: usize) -> Vec<PendingEvent> {
        let count = limit.min(self.events.len());
        self.events.drain(..count).collect()
    }

    /// Number of events currently queued.
    fn len(&self) -> usize {
        self.events.len()
    }
}

/// Highest sequence assigned to a connection, tracked even when the event that
/// carried it is dropped or its flush fails.
#[derive(Debug, Clone, Copy)]
struct SessionFloor {
    user_id: Uuid,
    /// Highest seq ever handed to the writer for this connection.
    assigned_seq: i64,
    /// Highest `assigned_seq` a successful flush has confirmed durable.
    persisted_seq: i64,
    /// The connection state was removed while this floor was still dirty.
    /// Reap it once a successful flush persists the remaining head.
    abandoned: bool,
}

/// Per-process durable replay writer.
pub struct RealtimeReplayWriter {
    store: RealtimeReplayStore,
    config: RealtimeReplayConfig,
    node_id: Option<String>,
    queue: Mutex<ReplayQueue>,
    /// Per-connection assigned high-water marks not yet confirmed durable.
    ///
    /// Kept independently of queued events so a dropped/failed tail still
    /// advances `assigned_seq` (and exposes the resulting hole) instead of
    /// disappearing with the event.
    floors: Mutex<HashMap<Uuid, SessionFloor>>,
    notify: Notify,
    shutdown: CancellationToken,
}

impl RealtimeReplayWriter {
    /// Spawn the writer task and return the shared handle.
    ///
    /// The writer runs for the lifetime of the process; cancellation of
    /// `shutdown` triggers one final bounded drain.
    pub fn spawn(
        pool: PgPool,
        config: RealtimeReplayConfig,
        node_id: Option<String>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let capacity = queue_capacity(&config);
        let writer = Arc::new(Self {
            store: RealtimeReplayStore::new(pool, retention_duration(config.retention_hours)),
            config,
            node_id,
            queue: Mutex::new(ReplayQueue::new(capacity)),
            floors: Mutex::new(HashMap::new()),
            notify: Notify::new(),
            shutdown,
        });

        let task = Arc::clone(&writer);
        tokio::spawn(async move { task.run().await });

        writer
    }

    /// Queue one event for durable persistence.
    ///
    /// Synchronous and non-blocking. If the queue is full, the oldest pending
    /// event is dropped first and counted in `realtime_replay_dropped_tail_total`.
    pub fn enqueue(
        &self,
        connection_id: Uuid,
        user_id: Uuid,
        seq: i64,
        event: String,
        payload: Value,
    ) {
        let pending = PendingEvent {
            connection_id,
            user_id,
            seq,
            event,
            payload,
        };

        {
            let mut floors = self.lock_floors();
            floors
                .entry(connection_id)
                .and_modify(|floor| {
                    floor.user_id = user_id;
                    floor.assigned_seq = floor.assigned_seq.max(seq);
                })
                .or_insert(SessionFloor {
                    user_id,
                    assigned_seq: seq,
                    persisted_seq: 0,
                    abandoned: false,
                });
        }

        let (depth, dropped) = {
            let mut queue = self.lock_queue();
            let dropped = queue.push(pending);
            (queue.len(), dropped.is_some())
        };

        if dropped {
            metrics::record_realtime_replay_dropped(1);
        }
        metrics::set_realtime_replay_queue_depth(depth as i64);

        if depth >= self.flush_batch() {
            self.notify.notify_one();
        }
    }

    fn flush_batch(&self) -> usize {
        self.config.flush_batch.max(1)
    }

    fn lock_queue(&self) -> MutexGuard<'_, ReplayQueue> {
        // A panic while holding the lock must not wedge the live path; the
        // queue is a plain FIFO, so recovering the poisoned guard is safe.
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_floors(&self) -> MutexGuard<'_, HashMap<Uuid, SessionFloor>> {
        self.floors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Highest seq ever assigned to `connection_id` on this node.
    ///
    /// The resume path seeds above this so it cannot reuse a sequence that is
    /// sitting in the writer queue or in an in-flight flush. It is also
    /// compared with the session snapshot: a floor above `assigned_seq` means
    /// the snapshot predates an enqueue/flush and cannot be replayed safely.
    pub fn assigned_floor(&self, connection_id: Uuid) -> Option<i64> {
        self.lock_floors()
            .get(&connection_id)
            .map(|floor| floor.assigned_seq)
    }

    /// Retire the high-water mark for a connection whose state is gone.
    ///
    /// A clean floor (nothing unpersisted) is dropped immediately. A dirty
    /// floor is retained and marked abandoned so the lost tail still reaches
    /// durable state; it is reaped after the next successful flush. This keeps
    /// cleanup from either leaking abandoned entries or discarding evidence of
    /// unflushed assignments.
    pub fn forget_connection(&self, connection_id: Uuid) {
        let mut floors = self.lock_floors();
        match floors.get_mut(&connection_id) {
            Some(floor) if floor.persisted_seq >= floor.assigned_seq => {
                floors.remove(&connection_id);
            }
            Some(floor) => floor.abandoned = true,
            None => {}
        }
    }

    /// The node id this writer stamps on durable sessions, if configured.
    pub fn node_id(&self) -> Option<&str> {
        self.node_id.as_deref()
    }

    /// Whether any connection still has an assigned head above its persisted
    /// watermark.
    fn has_dirty_floors(&self) -> bool {
        self.lock_floors()
            .values()
            .any(|floor| floor.assigned_seq > floor.persisted_seq)
    }

    fn drain_batch(&self, limit: usize) -> Vec<PendingEvent> {
        let batch = {
            let mut queue = self.lock_queue();
            queue.drain_batch(limit)
        };
        metrics::set_realtime_replay_queue_depth(self.queue_depth() as i64);
        batch
    }

    fn queue_depth(&self) -> usize {
        self.lock_queue().len()
    }

    /// Number of events currently waiting for a flush.
    ///
    /// Exposed for tests and operators; the writer never waits for it.
    pub fn pending_events(&self) -> usize {
        self.queue_depth()
    }

    async fn run(self: Arc<Self>) {
        let interval = Duration::from_millis(self.config.flush_interval_ms.max(1));
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // `interval` yields immediately on its first tick; consume it so the
        // first real flush happens after one interval unless notify fires.
        ticker.tick().await;

        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => {
                    self.shutdown_flush().await;
                    break;
                }
                _ = self.notify.notified() => {}
                _ = ticker.tick() => {}
            }

            self.flush_available().await;

            // Re-arm the notify while a full batch is still queued so a
            // backlog drains at batch speed instead of one batch per tick.
            if self.queue_depth() >= self.flush_batch() {
                self.notify.notify_one();
            }
        }
    }

    /// Whether a drained batch needs a durable flush.
    ///
    /// An empty event batch still flushes when a floor is dirty: a failed
    /// flush drops its events but must persist the assigned high-water mark.
    fn should_flush(&self, batch_len: usize) -> bool {
        batch_len > 0 || self.has_dirty_floors()
    }

    async fn flush_available(&self) {
        let batch = self.drain_batch(self.flush_batch());
        if !self.should_flush(batch.len()) {
            return;
        }
        // Dirty floors are flushed even with an empty event batch: a failed
        // flush drops its events but must still persist the assigned head.
        self.flush_events(batch).await;
    }

    async fn shutdown_flush(&self) {
        let drain = async {
            loop {
                let batch = self.drain_batch(self.flush_batch());
                if batch.is_empty() {
                    // One final attempt for floors left dirty by a failed
                    // flush; without it a restart could forget the assigned
                    // head entirely.
                    if self.has_dirty_floors() {
                        self.flush_events(Vec::new()).await;
                    }
                    break;
                }
                self.flush_events(batch).await;
            }
        };

        if tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, drain)
            .await
            .is_err()
        {
            tracing::warn!(
                timeout_secs = SHUTDOWN_FLUSH_TIMEOUT.as_secs(),
                "realtime replay writer shutdown flush timed out"
            );
        }
    }

    async fn flush_events(&self, batch: Vec<PendingEvent>) {
        let batch_len = batch.len();
        let mut groups = group_pending(batch);

        // Merge the assigned high-water marks into the groups. A connection
        // whose events were all dropped or whose previous flush failed still
        // needs a session-only update, otherwise its lost tail would vanish
        // from `assigned_seq` and a later resume could look complete.
        let floors: Vec<(Uuid, SessionFloor)> = self
            .lock_floors()
            .iter()
            .filter(|(_, floor)| floor.assigned_seq > floor.persisted_seq)
            .map(|(id, floor)| (*id, *floor))
            .collect();
        merge_floors(&mut groups, &floors, self.node_id.clone());

        let start = Instant::now();
        let mut max_lag = 0i64;
        let mut had_success = false;
        let mut failed_events = 0usize;

        for mut group in groups {
            group.node_id = self.node_id.clone();
            match self.store.flush_connection(&group).await {
                Ok(result) => {
                    had_success = true;
                    let lag = group.assigned_seq.saturating_sub(result.durable_seq).max(0);
                    max_lag = max_lag.max(lag);

                    // Mark only up to the flushed high-water mark. The floor
                    // itself is retained (so a resume seeds above every seq
                    // this node ever assigned); a concurrent enqueue may have
                    // raised `assigned_seq`, leaving it dirty for the next
                    // flush. Persistent retention also closes the window where
                    // a snapshot taken just before this commit would otherwise
                    // see neither the floor nor the new rows.
                    {
                        let mut floors = self.lock_floors();
                        if let Some(floor) = floors.get_mut(&group.connection_id) {
                            floor.persisted_seq = floor
                                .persisted_seq
                                .max(group.assigned_seq.min(floor.assigned_seq));
                            if floor.abandoned && floor.persisted_seq >= floor.assigned_seq {
                                floors.remove(&group.connection_id);
                            }
                        }
                    }

                    // Enforce the per-connection durable cap where the row count
                    // is known (design §3.6 step 2). Prefix-only deletion holds
                    // in the store, so this can never create an interior hole.
                    match self
                        .store
                        .trim_connection_events(
                            group.connection_id,
                            self.config.max_events_per_connection.max(1),
                        )
                        .await
                    {
                        Ok(deleted) => {
                            metrics::record_realtime_replay_pruned(0, deleted);
                        }
                        Err(error) => {
                            tracing::warn!(
                                connection_id = %group.connection_id,
                                error = %error,
                                "realtime replay trim failed; connection cap not enforced"
                            );
                        }
                    }
                }
                Err(error) => {
                    // The batch is not requeued: the next flush's watermark
                    // computation observes the resulting gap, and the retained
                    // floor persists the assigned high-water mark. Count only
                    // the events that were actually lost so operators can page
                    // on silent durability degradation without over-counting
                    // groups that succeeded in the same drain.
                    failed_events += group.events.len();
                    tracing::warn!(
                        connection_id = %group.connection_id,
                        events = group.events.len(),
                        error = %error,
                        "realtime replay flush failed; dropping unflushed batch"
                    );
                }
            }
        }

        let elapsed = start.elapsed();
        metrics::record_realtime_replay_flush(elapsed, batch_len);
        if had_success {
            metrics::set_realtime_replay_durable_lag(max_lag);
        }
        if failed_events > 0 {
            metrics::record_realtime_replay_dropped(failed_events as u64);
        }
    }
}

fn queue_capacity(config: &RealtimeReplayConfig) -> usize {
    config
        .flush_batch
        .max(1)
        .saturating_mul(QUEUE_CAPACITY_MULTIPLIER)
        .max(MIN_QUEUE_CAPACITY)
}

/// Merge unpersisted high-water marks into a flush batch.
///
/// A connection whose events were all dropped from the queue, or whose last
/// flush failed, still gets a session-only group so `assigned_seq` (and the
/// hole it exposes) reaches durable state.
fn merge_floors(
    groups: &mut Vec<FlushGroup>,
    floors: &[(Uuid, SessionFloor)],
    node_id: Option<String>,
) {
    for (connection_id, floor) in floors {
        match groups
            .iter_mut()
            .find(|group| group.connection_id == *connection_id)
        {
            Some(group) => {
                group.assigned_seq = group.assigned_seq.max(floor.assigned_seq);
            }
            None => groups.push(FlushGroup {
                connection_id: *connection_id,
                user_id: floor.user_id,
                node_id: node_id.clone(),
                assigned_seq: floor.assigned_seq,
                events: Vec::new(),
            }),
        }
    }
}

/// Group a drained batch by `(connection_id, user_id)`.
///
/// Groups appear in first-seen order and each group's events keep the order
/// they were drained in, which is the live sequence order per connection.
fn group_pending(events: Vec<PendingEvent>) -> Vec<FlushGroup> {
    let mut groups: Vec<FlushGroup> = Vec::new();
    let mut index: HashMap<(Uuid, Uuid), usize> = HashMap::new();

    for event in events {
        let key = (event.connection_id, event.user_id);
        if let Some(&position) = index.get(&key) {
            let group = &mut groups[position];
            group.assigned_seq = group.assigned_seq.max(event.seq);
            group.events.push(FlushEvent {
                seq: event.seq,
                event: event.event,
                payload: event.payload,
            });
        } else {
            index.insert(key, groups.len());
            groups.push(FlushGroup {
                connection_id: event.connection_id,
                user_id: event.user_id,
                node_id: None,
                assigned_seq: event.seq,
                events: vec![FlushEvent {
                    seq: event.seq,
                    event: event.event,
                    payload: event.payload,
                }],
            });
        }
    }

    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(connection: u128, user: u128, seq: i64) -> PendingEvent {
        PendingEvent {
            connection_id: Uuid::from_u128(connection),
            user_id: Uuid::from_u128(user),
            seq,
            event: "posted".to_string(),
            payload: json!({ "seq": seq }),
        }
    }

    fn seqs(events: &[PendingEvent]) -> Vec<i64> {
        events.iter().map(|event| event.seq).collect()
    }

    #[test]
    fn push_drops_oldest_event_at_capacity() {
        let mut queue = ReplayQueue::new(2);
        assert!(queue.push(event(1, 1, 1)).is_none());
        assert!(queue.push(event(1, 1, 2)).is_none());

        let dropped = queue.push(event(1, 1, 3)).expect("oldest must be dropped");
        assert_eq!(dropped.seq, 1);
        assert_eq!(queue.len(), 2);

        let drained = queue.drain_batch(10);
        assert_eq!(seqs(&drained), vec![2, 3]);
    }

    #[test]
    fn drain_preserves_fifo_order() {
        let mut queue = ReplayQueue::new(10);
        for seq in 1..=5 {
            queue.push(event(1, 1, seq));
        }

        let drained = queue.drain_batch(10);
        assert_eq!(seqs(&drained), vec![1, 2, 3, 4, 5]);
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn drain_respects_limit_and_leaves_remainder() {
        let mut queue = ReplayQueue::new(10);
        for seq in 1..=5 {
            queue.push(event(1, 1, seq));
        }

        let first = queue.drain_batch(2);
        assert_eq!(seqs(&first), vec![1, 2]);
        assert_eq!(queue.len(), 3);

        let rest = queue.drain_batch(10);
        assert_eq!(seqs(&rest), vec![3, 4, 5]);
    }

    #[test]
    fn queue_depth_tracks_length() {
        let mut queue = ReplayQueue::new(4);
        assert_eq!(queue.len(), 0);
        queue.push(event(1, 1, 1));
        queue.push(event(1, 1, 2));
        assert_eq!(queue.len(), 2);
        queue.drain_batch(1);
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn grouping_keeps_connections_separate() {
        let groups = group_pending(vec![
            event(1, 10, 1),
            event(2, 20, 1),
            event(1, 10, 2),
            event(2, 20, 2),
        ]);

        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].connection_id, Uuid::from_u128(1));
        assert_eq!(groups[1].connection_id, Uuid::from_u128(2));
        assert_eq!(groups[0].events.len(), 2);
        assert_eq!(groups[1].events.len(), 2);
        assert_eq!(groups[0].assigned_seq, 2);
        assert_eq!(groups[1].assigned_seq, 2);
    }

    #[test]
    fn grouping_preserves_per_connection_order() {
        let groups = group_pending(vec![
            event(1, 10, 1),
            event(2, 20, 1),
            event(1, 10, 2),
            event(2, 20, 2),
            event(1, 10, 3),
        ]);

        let first: Vec<i64> = groups[0].events.iter().map(|event| event.seq).collect();
        let second: Vec<i64> = groups[1].events.iter().map(|event| event.seq).collect();
        assert_eq!(first, vec![1, 2, 3]);
        assert_eq!(second, vec![1, 2]);
    }

    #[test]
    fn grouping_carries_user_id() {
        let groups = group_pending(vec![event(1, 42, 1), event(2, 43, 1)]);
        assert_eq!(groups[0].user_id, Uuid::from_u128(42));
        assert_eq!(groups[1].user_id, Uuid::from_u128(43));
    }

    #[test]
    fn merge_floors_keeps_dropped_tail_as_session_only_group() {
        let connection = Uuid::from_u128(1);
        let mut groups = Vec::new();
        let floor = SessionFloor {
            user_id: Uuid::from_u128(10),
            assigned_seq: 9,
            persisted_seq: 4,
            abandoned: false,
        };

        merge_floors(&mut groups, &[(connection, floor)], None);

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].assigned_seq, 9);
        assert!(groups[0].events.is_empty());
    }

    #[test]
    fn merge_floors_raises_an_existing_group_without_reordering_events() {
        let connection = Uuid::from_u128(1);
        let mut groups = group_pending(vec![event(1, 10, 2)]);
        let floor = SessionFloor {
            user_id: Uuid::from_u128(10),
            assigned_seq: 5,
            persisted_seq: 1,
            abandoned: false,
        };

        merge_floors(&mut groups, &[(connection, floor)], None);

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].assigned_seq, 5);
        assert_eq!(
            groups[0]
                .events
                .iter()
                .map(|event| event.seq)
                .collect::<Vec<_>>(),
            vec![2]
        );
    }

    fn test_writer() -> RealtimeReplayWriter {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/rustchat")
            .expect("build lazy pool");
        RealtimeReplayWriter {
            store: RealtimeReplayStore::new(pool, retention_duration(24)),
            config: RealtimeReplayConfig::default(),
            node_id: None,
            queue: Mutex::new(ReplayQueue::new(4)),
            floors: Mutex::new(HashMap::new()),
            notify: Notify::new(),
            shutdown: CancellationToken::new(),
        }
    }

    fn floor(assigned_seq: i64, persisted_seq: i64) -> SessionFloor {
        SessionFloor {
            user_id: Uuid::from_u128(1),
            assigned_seq,
            persisted_seq,
            abandoned: false,
        }
    }

    #[tokio::test]
    async fn forget_connection_drops_a_clean_floor() {
        let writer = test_writer();
        let connection = Uuid::from_u128(10);
        writer.lock_floors().insert(connection, floor(5, 5));

        writer.forget_connection(connection);

        assert_eq!(writer.assigned_floor(connection), None);
    }

    #[tokio::test]
    async fn forget_connection_retains_a_dirty_floor_until_persisted() {
        let writer = test_writer();
        let connection = Uuid::from_u128(10);
        writer.lock_floors().insert(connection, floor(5, 2));

        writer.forget_connection(connection);
        assert_eq!(writer.assigned_floor(connection), Some(5));
        assert!(writer.has_dirty_floors());

        // The next successful flush persists the head; a later cleanup reaps it.
        writer
            .lock_floors()
            .get_mut(&connection)
            .expect("dirty floor retained")
            .persisted_seq = 5;
        writer.forget_connection(connection);
        assert_eq!(writer.assigned_floor(connection), None);
        assert!(!writer.has_dirty_floors());
    }

    #[tokio::test]
    async fn empty_batch_flushes_only_when_a_floor_is_dirty() {
        let writer = test_writer();
        assert_eq!(writer.pending_events(), 0);
        assert!(!writer.should_flush(0), "clean empty queue must not flush");

        writer
            .lock_floors()
            .insert(Uuid::from_u128(10), floor(9, 4));
        assert!(
            writer.should_flush(0),
            "an empty event queue must not hide an unpersisted assigned head"
        );
        assert!(writer.should_flush(1));
    }

    #[test]
    fn queue_capacity_has_a_floor() {
        let small = RealtimeReplayConfig {
            flush_batch: 1,
            ..RealtimeReplayConfig::default()
        };
        assert_eq!(queue_capacity(&small), MIN_QUEUE_CAPACITY);

        let large = RealtimeReplayConfig {
            flush_batch: 512,
            ..RealtimeReplayConfig::default()
        };
        assert_eq!(queue_capacity(&large), 512 * QUEUE_CAPACITY_MULTIPLIER);
    }
}
