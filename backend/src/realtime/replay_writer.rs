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

use chrono::Duration as ChronoDuration;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::config::RealtimeReplayConfig;
use crate::telemetry::metrics;

use super::replay_store::{FlushEvent, FlushGroup, RealtimeReplayStore};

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

/// Per-process durable replay writer.
pub struct RealtimeReplayWriter {
    store: RealtimeReplayStore,
    config: RealtimeReplayConfig,
    node_id: Option<String>,
    queue: Mutex<ReplayQueue>,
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
            store: RealtimeReplayStore::new(
                pool,
                ChronoDuration::hours(i64::try_from(config.retention_hours).unwrap_or(i64::MAX)),
            ),
            config,
            node_id,
            queue: Mutex::new(ReplayQueue::new(capacity)),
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

    async fn flush_available(&self) {
        let batch = self.drain_batch(self.flush_batch());
        if batch.is_empty() {
            return;
        }
        self.flush_events(batch).await;
    }

    async fn shutdown_flush(&self) {
        let drain = async {
            loop {
                let batch = self.drain_batch(self.flush_batch());
                if batch.is_empty() {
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
        let groups = group_pending(batch);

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
                    // computation observes the resulting gap. Count only the
                    // events that were actually lost so operators can page on
                    // silent durability degradation without over-counting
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
