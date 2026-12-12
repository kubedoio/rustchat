//! Connection Store for WebSocket session management and resumption
//!
//! Implements Mattermost-compatible session resumption with:
//! - Connection state retention for 5 minutes after disconnect
//! - Message buffering (last 128 messages per connection)
//! - Sequence number tracking for reliable delivery
//! - An optional PostgreSQL-backed durable shadow (ADR-009) used when the
//!   in-memory ring buffer can no longer satisfy a resume request.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::Value;
use sqlx::PgPool;
use tokio::time::interval;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, trace, warn};
use uuid::Uuid;

use crate::config::RealtimeReplayConfig;

use super::replay_store::RealtimeReplayStore;
use super::replay_writer::RealtimeReplayWriter;

/// Time to retain connection state after disconnect (5 minutes)
const CONNECTION_TTL: Duration = Duration::from_secs(300);
/// Maximum number of messages to buffer per connection
const MESSAGE_BUFFER_SIZE: usize = 128;
/// Interval for cleaning up expired connections
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
/// Upper bound on any single durable replay lookup so a slow database can
/// never stall the websocket handshake (ADR-009: reduce to memory/fresh).
const DURABLE_OP_TIMEOUT: Duration = Duration::from_secs(2);

/// A sequenced message for reliable delivery
#[derive(Debug, Clone)]
pub struct SequencedMessage {
    /// Sequence number (monotonically increasing)
    pub seq: i64,
    /// The message payload
    pub message: Value,
    /// Timestamp when message was buffered
    pub timestamp: Instant,
}

/// Connection state maintained for session resumption
#[derive(Debug)]
pub struct ConnectionState {
    /// Connection ID (UUID)
    pub connection_id: String,
    /// User ID associated with this connection
    pub user_id: Uuid,
    /// Current sequence number (next message will use this value)
    pub sequence: AtomicI64,
    /// Ring buffer of recent messages
    pub message_buffer: std::sync::Mutex<VecDeque<SequencedMessage>>,
    /// Last activity timestamp (for TTL)
    pub last_activity: std::sync::Mutex<Instant>,
    /// Whether this connection is currently active (has a WebSocket attached)
    pub is_active: std::sync::atomic::AtomicBool,
    /// Serializes sequence assignment with a durable resume that replaces
    /// this state. Prevents a racing enqueue from assigning after the resume's
    /// final seed sample.
    assign_lock: std::sync::Mutex<()>,
}

impl ConnectionState {
    /// Create a new connection state
    pub fn new(connection_id: String, user_id: Uuid, initial_seq: i64) -> Arc<Self> {
        Arc::new(Self {
            connection_id,
            user_id,
            sequence: AtomicI64::new(initial_seq),
            message_buffer: std::sync::Mutex::new(VecDeque::with_capacity(MESSAGE_BUFFER_SIZE)),
            last_activity: std::sync::Mutex::new(Instant::now()),
            is_active: std::sync::atomic::AtomicBool::new(true),
            assign_lock: std::sync::Mutex::new(()),
        })
    }

    /// Get the next sequence number and increment
    pub fn next_sequence(&self) -> i64 {
        self.sequence.fetch_add(1, Ordering::SeqCst)
    }

    /// Get current sequence number without incrementing
    pub fn current_sequence(&self) -> i64 {
        self.sequence.load(Ordering::SeqCst)
    }

    /// Highest sequence ever assigned by this connection (`next - 1`).
    pub fn highest_assigned_seq(&self) -> i64 {
        self.current_sequence() - 1
    }

    /// Lock the ring buffer, recovering a poisoned guard.
    ///
    /// A panic elsewhere must not turn the next reconnect into a handshake
    /// panic; the ring is a plain FIFO and remains readable.
    fn lock_buffer(&self) -> std::sync::MutexGuard<'_, VecDeque<SequencedMessage>> {
        self.message_buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Lock the activity timestamp, recovering a poisoned guard.
    fn lock_last_activity(&self) -> std::sync::MutexGuard<'_, Instant> {
        self.last_activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Serialize sequence assignment with durable state replacement.
    fn lock_assign(&self) -> std::sync::MutexGuard<'_, ()> {
        self.assign_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Oldest sequence still held in the ring buffer, if any.
    pub fn oldest_buffered_seq(&self) -> Option<i64> {
        self.lock_buffer().front().map(|msg| msg.seq)
    }

    /// Whether the in-memory ring cannot bridge `requested_seq` to the head.
    ///
    /// There is no gap when the client is not ahead of what was assigned
    /// (`requested_seq <= highest_assigned`) and the next event it needs was
    /// not evicted from the ring (`requested_seq + 1 >= oldest`). An empty
    /// buffer is treated as starting at `current_sequence()`, so a brand-new
    /// connection with `requested_seq = 0` is contiguous.
    pub fn replay_gap(&self, requested_seq: i64) -> bool {
        let next = self.current_sequence();
        let highest = next - 1;
        let oldest = self.oldest_buffered_seq().unwrap_or(next);
        requested_seq > highest || requested_seq.saturating_add(1) < oldest
    }

    /// Add a message to the buffer
    pub fn buffer_message(&self, seq: i64, message: Value) {
        let msg = SequencedMessage {
            seq,
            message,
            timestamp: Instant::now(),
        };

        let mut buffer = self.lock_buffer();

        // If buffer is full, remove oldest message (FIFO)
        if buffer.len() >= MESSAGE_BUFFER_SIZE {
            buffer.pop_front();
        }

        buffer.push_back(msg);

        // Update last activity
        *self.lock_last_activity() = Instant::now();

        trace!(
            connection_id = %self.connection_id,
            seq = seq,
            buffer_size = buffer.len(),
            "Message buffered"
        );
    }

    /// Get messages with sequence number greater than `since_seq`
    pub fn get_missed_messages(&self, since_seq: i64) -> Vec<SequencedMessage> {
        let buffer = self.lock_buffer();
        buffer
            .iter()
            .filter(|msg| msg.seq > since_seq)
            .cloned()
            .collect()
    }

    /// Mark connection as inactive (disconnected)
    pub fn mark_inactive(&self) {
        self.is_active.store(false, Ordering::SeqCst);
        *self.lock_last_activity() = Instant::now();
        debug!(
            connection_id = %self.connection_id,
            user_id = %self.user_id,
            "Connection marked inactive"
        );
    }

    /// Mark connection as active (reconnected)
    pub fn mark_active(&self) {
        self.is_active.store(true, Ordering::SeqCst);
        *self.lock_last_activity() = Instant::now();
        debug!(
            connection_id = %self.connection_id,
            user_id = %self.user_id,
            "Connection marked active"
        );
    }

    /// Update last activity timestamp
    pub fn touch(&self) {
        *self.lock_last_activity() = Instant::now();
    }

    /// Check if this connection has expired (inactive for too long)
    pub fn is_expired(&self) -> bool {
        if self.is_active.load(Ordering::SeqCst) {
            return false;
        }
        let last_activity = *self.lock_last_activity();
        Instant::now().duration_since(last_activity) > CONNECTION_TTL
    }
}

/// Inputs for the optional durable replay shadow.
///
/// `ConnectionStore::new` stays in-memory only; this context is only passed by
/// bootstrap (or tests) when `config.enabled` is true.
pub struct ReplayContext {
    pub pool: PgPool,
    pub config: RealtimeReplayConfig,
    pub writer: Option<Arc<RealtimeReplayWriter>>,
}

/// Where a resume request was satisfied from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeSource {
    /// In-memory ring buffer (the pre-E3 fast path).
    Memory,
    /// PostgreSQL durable replay rows.
    Durable,
    /// A brand-new stream.
    Fresh,
}

/// A failed resume that the connection must announce before `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncNotice {
    /// Contract reason (`replay_window_exceeded`, `durable_gap_truncated`, ...).
    pub reason: String,
    /// Connection id carried by the new/fresh stream in the payload.
    pub connection_id: String,
    /// Highest seq the server can account for, when known.
    pub last_seq: Option<i64>,
}

/// Result of [`ConnectionStore::resume_or_create`].
#[derive(Debug)]
pub struct ResumeOutcome {
    pub state: Arc<ConnectionState>,
    pub is_resumed: bool,
    pub missed: Vec<SequencedMessage>,
    pub source: ResumeSource,
    /// `Some` means `run_connection` must emit `resync_required` before hello.
    pub resync: Option<ResyncNotice>,
}

/// Runtime state for the durable replay shadow.
struct ReplayRuntime {
    store: RealtimeReplayStore,
    writer: Option<Arc<RealtimeReplayWriter>>,
    max_events_per_connection: i64,
}

impl fmt::Debug for ReplayRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayRuntime")
            .field("max_events_per_connection", &self.max_events_per_connection)
            .field("has_writer", &self.writer.is_some())
            .finish_non_exhaustive()
    }
}

/// Thread-safe connection store
#[derive(Debug)]
pub struct ConnectionStore {
    /// Active and recently-disconnected connections indexed by connection_id
    connections: DashMap<String, Arc<ConnectionState>>,
    /// Index: user_id -> connection_ids for quick lookup
    user_connections: DashMap<Uuid, Vec<String>>,
    /// Optional durable replay shadow (ADR-009).
    replay: Option<ReplayRuntime>,
}

impl ConnectionStore {
    /// Create a new connection store and start its background cleanup task.
    ///
    /// This constructor is intentionally in-memory only; the durable replay
    /// shadow is opt-in through [`ConnectionStore::with_replay`].
    pub fn new(shutdown: CancellationToken) -> Arc<Self> {
        let store = Arc::new(Self {
            connections: DashMap::new(),
            user_connections: DashMap::new(),
            replay: None,
        });
        store.spawn_cleanup(shutdown);
        store
    }

    /// Create a connection store with an optional durable replay shadow.
    ///
    /// When `replay` is `None`, `config.enabled` is false, or the pool is
    /// already closed, this behaves exactly like [`ConnectionStore::new`].
    pub fn with_replay(shutdown: CancellationToken, replay: Option<ReplayContext>) -> Arc<Self> {
        let replay = replay.and_then(|ctx| {
            if !ctx.config.enabled || ctx.pool.is_closed() {
                return None;
            }
            Some(ReplayRuntime {
                store: RealtimeReplayStore::new(
                    ctx.pool,
                    super::replay_store::retention_duration(ctx.config.retention_hours),
                ),
                writer: ctx.writer,
                max_events_per_connection: ctx.config.max_events_per_connection,
            })
        });

        let store = Arc::new(Self {
            connections: DashMap::new(),
            user_connections: DashMap::new(),
            replay,
        });
        store.spawn_cleanup(shutdown);
        store
    }

    /// Spawn the in-memory expiry sweep.
    ///
    /// Deliberately does no durable work: the replicated retention job owns
    /// durable expiry (slice 5), so flag-off and flag-on cleanup behave the
    /// same in memory.
    fn spawn_cleanup(self: &Arc<Self>, shutdown: CancellationToken) {
        let store_clone = self.clone();
        tokio::spawn(async move {
            let mut cleanup_interval = interval(CLEANUP_INTERVAL);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = cleanup_interval.tick() => {}
                }
                store_clone.cleanup_expired().await;
            }
        });
    }

    /// Whether the durable replay shadow is active for this store.
    pub fn replay_enabled(&self) -> bool {
        self.replay.is_some()
    }

    fn remove_from_user_index(&self, user_id: Uuid, connection_id: &str) {
        if let Some(mut conns) = self.user_connections.get_mut(&user_id) {
            conns.retain(|id| id != connection_id);
        }
        self.user_connections
            .remove_if(&user_id, |_, conns| conns.is_empty());
    }

    fn add_to_user_index(&self, user_id: Uuid, connection_id: &str) {
        self.user_connections
            .entry(user_id)
            .and_modify(|conns| conns.push(connection_id.to_string()))
            .or_insert_with(|| vec![connection_id.to_string()]);
    }

    /// Register a brand-new in-memory connection (fresh stream, seq starts at 1).
    fn create_fresh_connection(&self, user_id: Uuid) -> Arc<ConnectionState> {
        let new_conn_id = Uuid::new_v4().to_string();
        let state = ConnectionState::new(new_conn_id.clone(), user_id, 1);
        self.connections.insert(new_conn_id.clone(), state.clone());
        self.add_to_user_index(user_id, &new_conn_id);
        state
    }

    /// Drop the writer's per-connection high-water mark once its state is gone.
    ///
    /// With no live state there can be no further enqueues; retaining the floor
    /// would only leak one entry per connection id.
    fn forget_writer_floor(&self, connection_id: &str) {
        let Some(writer) = self
            .replay
            .as_ref()
            .and_then(|runtime| runtime.writer.as_ref())
        else {
            return;
        };
        if let Ok(connection_id) = Uuid::parse_str(connection_id) {
            writer.forget_connection(connection_id);
        }
    }

    /// Best-effort durable session refresh; never blocks the caller.
    fn spawn_touch_session(&self, connection_id: &str) {
        let Some(runtime) = self.replay.as_ref() else {
            return;
        };
        let Ok(connection_id) = Uuid::parse_str(connection_id) else {
            return;
        };
        spawn_touch_session(runtime.store.clone(), connection_id);
    }

    /// Best-effort session creation for a fresh stream. The first flush upserts
    /// anyway, so failures are logged and ignored.
    fn spawn_upsert_session(&self, connection_id: Uuid, user_id: Uuid) {
        let Some(runtime) = self.replay.as_ref() else {
            return;
        };
        let store = runtime.store.clone();
        let node_id = runtime
            .writer
            .as_ref()
            .and_then(|writer| writer.node_id())
            .map(str::to_string);
        tokio::spawn(async move {
            match tokio::time::timeout(
                DURABLE_OP_TIMEOUT,
                store.upsert_session(connection_id, user_id, node_id.as_deref(), 0),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!(
                    connection_id = %connection_id,
                    error = %error,
                    "Failed to create durable replay session for fresh stream"
                ),
                Err(_) => warn!(
                    connection_id = %connection_id,
                    "Timed out creating durable replay session for fresh stream"
                ),
            }
        });
    }

    /// Create a new connection or resume an existing one.
    ///
    /// Resolution order (ADR-009 design §3.4):
    /// 1. in-memory hit without a gap (unchanged fast path);
    /// 2. durable replay rows when the flag is on and a connection id was sent;
    /// 3. a fresh stream, optionally preceded by an explicit `resync_required`.
    ///
    /// Every durable failure degrades to memory/fresh; the websocket handshake
    /// is never failed by replay state.
    pub async fn resume_or_create(
        &self,
        connection_id: Option<String>,
        user_id: Uuid,
        requested_seq: Option<i64>,
    ) -> ResumeOutcome {
        let requested = requested_seq.unwrap_or(0).max(0);
        let resume_requested = connection_id.is_some();
        let mut rejected_resume = false;
        // Reason to emit before hello if this becomes a fresh stream.
        let mut pending_resync: Option<(String, Option<i64>)> = None;
        // Highest seq the in-memory stream assigned before its ring gap forced
        // a durable lookup. Durable replay must cover through this point or a
        // reconnect would silently skip the evicted middle.
        let mut memory_gap_head: Option<i64> = None;

        // 1. In-memory fast path.
        if let Some(ref conn_id) = connection_id {
            if let Some(existing) = self.connections.get(conn_id) {
                if existing.user_id == user_id {
                    if !existing.replay_gap(requested) {
                        existing.mark_active();
                        let missed = existing.get_missed_messages(requested);

                        debug!(
                            connection_id = %conn_id,
                            user_id = %user_id,
                            missed_count = missed.len(),
                            requested_seq = requested,
                            source = "memory",
                            "Connection resumed from memory"
                        );

                        return ResumeOutcome {
                            state: existing.clone(),
                            is_resumed: true,
                            missed,
                            source: ResumeSource::Memory,
                            resync: None,
                        };
                    }

                    // The ring can no longer bridge the gap. Ask durable state
                    // before falling back to an explicit resync; never return a
                    // truncated memory replay.
                    memory_gap_head = Some(existing.highest_assigned_seq());
                    pending_resync = Some((
                        "replay_window_exceeded".to_string(),
                        Some(existing.highest_assigned_seq()),
                    ));
                    debug!(
                        connection_id = %conn_id,
                        user_id = %user_id,
                        requested_seq = requested,
                        highest_assigned = existing.highest_assigned_seq(),
                        oldest_buffered = ?existing.oldest_buffered_seq(),
                        "Memory replay cannot bridge the requested sequence; trying durable replay"
                    );
                } else {
                    warn!(
                        connection_id = %conn_id,
                        expected_user = %existing.user_id,
                        actual_user = %user_id,
                        "User mismatch during connection resume"
                    );
                    rejected_resume = true;
                }
            }
        }

        // 2. Durable lookup. The session watermark and its rows must come from
        // one snapshot: reading them separately lets a flush in between make a
        // truncated replay look complete (or seed below an in-flight batch).
        let mut durable: Option<(Arc<ConnectionState>, Vec<SequencedMessage>)> = None;
        if let (Some(runtime), Some(ref conn_id)) = (self.replay.as_ref(), connection_id.as_ref()) {
            let limit = runtime.max_events_per_connection.max(1);
            let lookup = match Uuid::parse_str(conn_id) {
                Ok(durable_id) => match tokio::time::timeout(
                    DURABLE_OP_TIMEOUT,
                    runtime
                        .store
                        .load_session_with_rows(durable_id, requested, limit),
                )
                .await
                {
                    Ok(Ok(lookup)) => Some((durable_id, lookup)),
                    Ok(Err(error)) => {
                        warn!(
                            connection_id = %conn_id,
                            error = %error,
                            "Durable session/rows load failed; falling back"
                        );
                        None
                    }
                    Err(_) => {
                        warn!(
                            connection_id = %conn_id,
                            "Durable session/rows load timed out; falling back"
                        );
                        None
                    }
                },
                Err(_) => {
                    debug!(
                        connection_id = %conn_id,
                        "Requested connection id is not a UUID; skipping durable replay"
                    );
                    None
                }
            };

            if let Some((durable_id, lookup)) = lookup {
                match lookup {
                    super::replay_store::SessionReplayLookup::Active { session, rows } => {
                        if session.user_id != user_id {
                            warn!(
                                connection_id = %conn_id,
                                expected_user = %session.user_id,
                                actual_user = %user_id,
                                "User mismatch during durable replay resume"
                            );
                            // Hijack guard: fresh id, no replay, no resync.
                            pending_resync = None;
                        } else {
                            // Fence sequence assignment for the state we are
                            // about to replace. queue_message takes the same
                            // lock and re-checks membership, so no enqueue can
                            // slip between the writer-floor sample, seed
                            // computation, and swap.
                            let old_state = self
                                .connections
                                .get(conn_id.as_str())
                                .map(|entry| entry.value().clone());
                            let _assign_guard = old_state.as_ref().map(|state| state.lock_assign());

                            // Highest seq this node ever assigned to the
                            // connection. Read before the gap rules: a floor
                            // above the snapshot's `assigned_seq` means the
                            // snapshot predates an enqueue/flush, so its rows
                            // cannot describe the whole assigned stream.
                            let writer_floor = runtime
                                .writer
                                .as_ref()
                                .and_then(|writer| writer.assigned_floor(durable_id));
                            let below_gap_floor = session.gap_floor > 0
                                && requested.saturating_add(1) < session.gap_floor;
                            let below_oldest_row = rows
                                .min_seq
                                .is_some_and(|min| requested.saturating_add(1) < min);
                            // When the memory ring already lost the middle of
                            // this stream, durable replay is only safe if it is
                            // contiguous from `requested` through the point
                            // memory had assigned. Otherwise a resume would
                            // silently skip the evicted range.
                            let durable_behind_memory = memory_gap_head.is_some_and(|head| {
                                session.assigned_seq < head || session.durable_seq < head
                            });
                            let unflushed_above_session =
                                writer_floor.is_some_and(|floor| floor > session.assigned_seq);
                            // A session last written by another node may have
                            // process-local assignments this node cannot see.
                            // Replaying it here could reuse those sequence
                            // numbers, so force a fresh stream (new id) and an
                            // explicit resync instead.
                            let foreign_owner = runtime.writer.as_ref().is_some_and(|writer| {
                                session.node_id.as_deref() != writer.node_id()
                            });
                            // The stored row set must reach the session's
                            // assigned head; a shorter run means the tail was
                            // lost or is still in flight.
                            let tail_short = rows
                                .events
                                .last()
                                .is_some_and(|last| last.seq < session.assigned_seq);
                            // Gap rules; first match wins.
                            let gap_reason = if requested > session.assigned_seq {
                                // The client claims a seq the server never assigned.
                                Some("durable_watermark_behind")
                            } else if foreign_owner {
                                // Ownership is sticky for replay: another
                                // node's unflushed floor is not visible here.
                                Some("durable_watermark_behind")
                            } else if unflushed_above_session {
                                // Assigned events are not in this snapshot. A
                                // replay would skip them and seeding below the
                                // floor could reuse their seqs.
                                Some("durable_watermark_behind")
                            } else if durable_behind_memory {
                                Some("durable_watermark_behind")
                            } else if below_gap_floor || below_oldest_row {
                                // Backpressure hole or compaction/trim removed a
                                // row the client still needs.
                                Some("durable_gap_truncated")
                            } else if rows.has_more {
                                // The replay window could not cover the stored
                                // tail. Replaying the prefix would silently skip
                                // the rest, so force an explicit resync.
                                Some("durable_gap_truncated")
                            } else if rows.events.is_empty() && session.assigned_seq > requested {
                                // No rows above the requested seq. If the
                                // watermark shows they were once durable, trim
                                // removed them; otherwise the unflushed tail was
                                // lost. Either way a replay would deliver
                                // nothing, so force an explicit resync.
                                if session.durable_seq > requested {
                                    Some("durable_gap_truncated")
                                } else {
                                    Some("durable_watermark_behind")
                                }
                            } else if tail_short {
                                // Rows stop before the assigned head: the
                                // remaining tail was never durable.
                                Some("durable_watermark_behind")
                            } else if session.durable_seq < requested {
                                // Unflushed/lost tail cannot satisfy the request.
                                Some("durable_watermark_behind")
                            } else {
                                None
                            };

                            if let Some(reason) = gap_reason {
                                pending_resync = Some((
                                    reason.to_string(),
                                    Some(session.durable_seq.min(session.assigned_seq)),
                                ));
                                warn!(
                                    connection_id = %conn_id,
                                    requested_seq = requested,
                                    assigned_seq = session.assigned_seq,
                                    durable_seq = session.durable_seq,
                                    gap_floor = session.gap_floor,
                                    min_seq = ?rows.min_seq,
                                    has_more = rows.has_more,
                                    reason = reason,
                                    "Durable replay cannot bridge the requested sequence"
                                );
                            } else {
                                // Rebuild in memory under the SAME connection
                                // id. Seed at max(assigned, requested,
                                // memory head, writer floor) + 1: the `+1` is
                                // mandatory so a new event can never reuse a
                                // persisted or still-queued seq (ADR-009
                                // amendment 2). The writer floor closes the
                                // window where a batch containing seqs above the
                                // session's assigned_seq is still in flight.
                                let seed = session
                                    .assigned_seq
                                    .max(requested)
                                    .max(memory_gap_head.unwrap_or(0))
                                    .max(writer_floor.unwrap_or(0))
                                    .saturating_add(1);
                                let durable_conn_id = conn_id.to_string();
                                if let Some((_, old)) =
                                    self.connections.remove(durable_conn_id.as_str())
                                {
                                    self.remove_from_user_index(
                                        old.user_id,
                                        durable_conn_id.as_str(),
                                    );
                                }
                                let state =
                                    ConnectionState::new(durable_conn_id.clone(), user_id, seed);
                                state.mark_active();
                                self.connections
                                    .insert(durable_conn_id.clone(), state.clone());
                                self.add_to_user_index(user_id, durable_conn_id.as_str());

                                // Replayed rows are NOT re-buffered into the
                                // ring (design §3.4); a quick reconnect falls
                                // back to durable again.
                                let missed = rows
                                    .events
                                    .into_iter()
                                    .map(|row| SequencedMessage {
                                        seq: row.seq,
                                        message: row.payload,
                                        timestamp: Instant::now(),
                                    })
                                    .collect();

                                spawn_touch_session(runtime.store.clone(), durable_id);
                                pending_resync = None;
                                durable = Some((state, missed));
                            }
                        }
                    }
                    super::replay_store::SessionReplayLookup::Expired => {
                        pending_resync = Some(("session_expired".to_string(), None));
                    }
                    super::replay_store::SessionReplayLookup::Missing => {
                        // No durable row. A plain resume miss follows today's
                        // fresh-stream path (the new connection id is the reset
                        // signal). But if the memory ring also had a gap, keep
                        // the pending resync: a new connection id resets
                        // transport state, it does not tell the client that it
                        // lost events.
                    }
                }
            }
        }

        if let Some((state, missed)) = durable {
            debug!(
                connection_id = %state.connection_id,
                user_id = %user_id,
                missed_count = missed.len(),
                requested_seq = requested,
                source = "durable",
                "Connection resumed from durable replay rows"
            );
            return ResumeOutcome {
                state,
                is_resumed: true,
                missed,
                source: ResumeSource::Durable,
                resync: None,
            };
        }

        // 3. Fresh connection (today's behavior).
        //
        // If the requested id still has a stale in-memory entry whose ring can
        // no longer bridge the gap, drop it: the client is about to receive a
        // new id and an explicit resync, so keeping the old stream would only
        // let a later resume hit the same unserviceable gap again.
        if pending_resync.is_some() {
            if let Some(ref conn_id) = connection_id {
                if let Some((_, old)) = self.connections.remove(conn_id.as_str()) {
                    self.remove_from_user_index(old.user_id, conn_id.as_str());
                    self.forget_writer_floor(conn_id);
                }
            }
        }
        let state = self.create_fresh_connection(user_id);
        let new_conn_id = state.connection_id.clone();

        if self.replay.is_some() {
            if let Ok(new_id) = Uuid::parse_str(&new_conn_id) {
                self.spawn_upsert_session(new_id, user_id);
            }
        }

        if resume_requested {
            info!(
                requested_connection_id = ?connection_id,
                assigned_connection_id = %new_conn_id,
                requested_seq = requested,
                rejected_resume = rejected_resume,
                replay_enabled = self.replay.is_some(),
                resync_reason = pending_resync.as_ref().map(|(reason, _)| reason.as_str()),
                "Resume request could not be satisfied; creating fresh websocket stream"
            );
        }

        debug!(
            connection_id = %new_conn_id,
            user_id = %user_id,
            resume_requested = resume_requested,
            requested_seq = requested,
            rejected_resume = rejected_resume,
            "New connection created"
        );

        // Never attach a resync notice to a genuinely fresh connect.
        let resync = pending_resync.map(|(reason, last_seq)| ResyncNotice {
            reason,
            connection_id: new_conn_id,
            last_seq,
        });

        ResumeOutcome {
            state,
            is_resumed: false,
            missed: Vec::new(),
            source: ResumeSource::Fresh,
            resync,
        }
    }

    /// Get connection state by ID
    pub fn get_connection(&self, connection_id: &str) -> Option<Arc<ConnectionState>> {
        self.connections.get(connection_id).map(|e| e.clone())
    }

    /// Remove a connection
    pub fn remove_connection(&self, connection_id: &str) {
        if let Some((_, state)) = self.connections.remove(connection_id) {
            state.mark_inactive();

            // Remove from user index and drop the index entry entirely once it
            // is empty, so per-user Vec entries cannot accumulate forever.
            self.remove_from_user_index(state.user_id, connection_id);
            self.forget_writer_floor(connection_id);

            // Refresh the durable session's expiry on disconnect (best effort;
            // never blocks the caller).
            self.spawn_touch_session(connection_id);

            debug!(
                connection_id = %connection_id,
                user_id = %state.user_id,
                "Connection removed (marked for expiration)"
            );
        }
    }

    /// Mark connection as disconnected but keep state for potential resumption
    pub fn disconnect_connection(&self, connection_id: &str) {
        if let Some(state) = self.connections.get(connection_id) {
            state.mark_inactive();
            // Refresh expires_at per ADR-009 design §3.3 step 5.
            self.spawn_touch_session(connection_id);
            debug!(
                connection_id = %connection_id,
                user_id = %state.user_id,
                "Connection disconnected (state retained for resume)"
            );
        }
    }

    /// Queue a message to be sent to a connection (also buffers it)
    ///
    /// Signature and in-memory behavior are unchanged. When the durable shadow
    /// is enabled every sequenced payload is also handed to the writer, whose
    /// `enqueue` is synchronous and non-blocking (no await on the live path).
    pub fn queue_message(&self, connection_id: &str, event: Value) -> Option<i64> {
        let state = self
            .connections
            .get(connection_id)
            .map(|entry| entry.value().clone())?;

        // Hold the assign lock while checking that this state is still the
        // installed one. A durable resume takes the same lock before sampling
        // its seed and swapping the state, so an enqueue cannot land between
        // the seed sample and the swap. If the state was replaced while this
        // call waited, drop the event instead of assigning on a dead stream.
        let _assign = state.lock_assign();
        let still_current = self
            .connections
            .get(connection_id)
            .is_some_and(|current| Arc::ptr_eq(current.value(), &state));
        if !still_current {
            return None;
        }

        let seq = state.next_sequence();

        if let Some(writer) = self
            .replay
            .as_ref()
            .and_then(|runtime| runtime.writer.as_ref())
        {
            let event_name = event
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            match Uuid::parse_str(connection_id) {
                Ok(durable_id) => {
                    writer.enqueue(durable_id, state.user_id, seq, event_name, event.clone());
                }
                Err(_) => {
                    debug!(
                        connection_id = %connection_id,
                        "Skipping durable replay shadow: connection id is not a UUID"
                    );
                }
            }
        }

        state.buffer_message(seq, event);
        Some(seq)
    }

    /// Get all connection IDs for a user
    pub fn get_user_connections(&self, user_id: Uuid) -> Vec<String> {
        self.user_connections
            .get(&user_id)
            .map(|e| e.clone())
            .unwrap_or_default()
    }

    /// Clean up expired connections
    async fn cleanup_expired(&self) {
        let mut expired = Vec::new();

        for entry in self.connections.iter() {
            if entry.value().is_expired() {
                expired.push(entry.key().clone());
            }
        }

        for conn_id in &expired {
            if let Some((_, state)) = self.connections.remove(conn_id) {
                // Remove from user index and drop the index entry entirely
                // once it is empty (prevents unbounded index growth).
                self.remove_from_user_index(state.user_id, conn_id);
                self.forget_writer_floor(conn_id);

                debug!(
                    connection_id = %conn_id,
                    user_id = %state.user_id,
                    "Expired connection state purged"
                );
            }
        }

        if !expired.is_empty() {
            trace!(count = expired.len(), "Expired connections cleaned up");
        }
    }

    /// Get store statistics for monitoring
    pub fn stats(&self) -> ConnectionStoreStats {
        ConnectionStoreStats {
            total_connections: self.connections.len(),
            active_connections: self
                .connections
                .iter()
                .filter(|e| e.value().is_active.load(Ordering::SeqCst))
                .count(),
            inactive_connections: self
                .connections
                .iter()
                .filter(|e| !e.value().is_active.load(Ordering::SeqCst))
                .count(),
            unique_users: self.user_connections.len(),
        }
    }
}

impl Default for ConnectionStore {
    fn default() -> Self {
        // This won't spawn the cleanup task - use new() instead
        Self {
            connections: DashMap::new(),
            user_connections: DashMap::new(),
            replay: None,
        }
    }
}

/// Fire-and-forget durable session refresh.
fn spawn_touch_session(store: RealtimeReplayStore, connection_id: Uuid) {
    tokio::spawn(async move {
        match tokio::time::timeout(DURABLE_OP_TIMEOUT, store.touch_session(connection_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(
                connection_id = %connection_id,
                error = %error,
                "Failed to refresh durable replay session"
            ),
            Err(_) => warn!(
                connection_id = %connection_id,
                "Timed out refreshing durable replay session"
            ),
        }
    });
}

/// Statistics for monitoring
#[derive(Debug, Clone)]
pub struct ConnectionStoreStats {
    pub total_connections: usize,
    pub active_connections: usize,
    pub inactive_connections: usize,
    pub unique_users: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_connection_state_sequence() {
        let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

        assert_eq!(state.current_sequence(), 0);
        assert_eq!(state.next_sequence(), 0);
        assert_eq!(state.current_sequence(), 1);
        assert_eq!(state.next_sequence(), 1);
        assert_eq!(state.current_sequence(), 2);
    }

    #[test]
    fn test_message_buffering() {
        let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

        // Add some messages
        for i in 0..10 {
            state.buffer_message(i, json!({"test": i}));
        }

        // Get missed messages
        let missed = state.get_missed_messages(5);
        assert_eq!(missed.len(), 4); // seq 6, 7, 8, 9
        assert_eq!(missed[0].seq, 6);
        assert_eq!(missed[3].seq, 9);
    }

    #[test]
    fn test_buffer_size_limit() {
        let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

        // Add more messages than buffer size
        for i in 0..(MESSAGE_BUFFER_SIZE + 10) as i64 {
            state.buffer_message(i, json!({"test": i}));
        }

        let buffer = state.message_buffer.lock().expect("mutex poisoned");
        assert_eq!(buffer.len(), MESSAGE_BUFFER_SIZE);
    }

    #[test]
    fn replay_gap_helper_covers_empty_contiguous_evicted_and_ahead() {
        // Empty ring: a fresh stream requested at 0 is contiguous.
        let empty = ConnectionState::new("empty".to_string(), Uuid::new_v4(), 1);
        assert_eq!(empty.highest_assigned_seq(), 0);
        assert_eq!(empty.oldest_buffered_seq(), None);
        assert!(!empty.replay_gap(0));

        // Contiguous ring: seq 1..=5 assigned and buffered.
        let contiguous = ConnectionState::new("contiguous".to_string(), Uuid::new_v4(), 1);
        for _ in 0..5 {
            let seq = contiguous.next_sequence();
            contiguous.buffer_message(seq, json!({"seq": seq}));
        }
        assert_eq!(contiguous.highest_assigned_seq(), 5);
        assert_eq!(contiguous.oldest_buffered_seq(), Some(1));
        assert!(!contiguous.replay_gap(0));
        assert!(!contiguous.replay_gap(3));
        assert!(!contiguous.replay_gap(5));

        // Evicted prefix: only 11..=138 remain after 138 assignments.
        let evicted = ConnectionState::new("evicted".to_string(), Uuid::new_v4(), 1);
        for _ in 0..(MESSAGE_BUFFER_SIZE + 10) {
            let seq = evicted.next_sequence();
            evicted.buffer_message(seq, json!({"seq": seq}));
        }
        assert_eq!(evicted.highest_assigned_seq(), 138);
        assert_eq!(evicted.oldest_buffered_seq(), Some(11));
        assert!(evicted.replay_gap(5), "needed prefix was evicted");
        assert!(!evicted.replay_gap(12), "next needed seq is still buffered");

        // Client ahead of what was ever assigned.
        assert!(contiguous.replay_gap(9));
    }

    #[tokio::test]
    async fn test_resume_or_create() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();

        // Create new connection
        let created = store.resume_or_create(None, user_id, None).await;
        assert!(!created.is_resumed);
        assert_eq!(created.source, ResumeSource::Fresh);
        assert!(created.missed.is_empty());
        assert!(created.resync.is_none());

        let conn_id = created.state.connection_id.clone();

        // Add some messages
        for i in 0..5 {
            store.queue_message(&conn_id, json!({"msg": i}));
        }

        // Disconnect
        store.disconnect_connection(&conn_id);

        // Resume
        let resumed = store
            .resume_or_create(Some(conn_id.clone()), user_id, Some(3))
            .await;

        assert!(resumed.is_resumed);
        assert_eq!(resumed.source, ResumeSource::Memory);
        assert!(resumed.resync.is_none());
        assert_eq!(resumed.missed.len(), 2); // seq 4 and 5
        assert_eq!(resumed.missed[0].seq, 4);
        assert_eq!(resumed.missed[1].seq, 5);
        assert_eq!(resumed.state.connection_id, conn_id);
    }

    #[tokio::test]
    async fn test_memory_gap_without_durable_returns_replay_window_resync() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();

        let created = store.resume_or_create(None, user_id, None).await;
        let conn_id = created.state.connection_id.clone();
        for i in 0..5 {
            store.queue_message(&conn_id, json!({"msg": i}));
        }
        store.disconnect_connection(&conn_id);

        // The client claims a sequence above anything assigned; the memory ring
        // cannot satisfy it and durable replay is disabled (in-memory store).
        let outcome = store
            .resume_or_create(Some(conn_id.clone()), user_id, Some(9))
            .await;

        assert!(!outcome.is_resumed);
        assert_eq!(outcome.source, ResumeSource::Fresh);
        assert!(outcome.missed.is_empty());
        assert_ne!(outcome.state.connection_id, conn_id);

        let resync = outcome.resync.expect("gap must produce a resync notice");
        assert_eq!(resync.reason, "replay_window_exceeded");
        assert_eq!(resync.last_seq, Some(5));
        assert_eq!(resync.connection_id, outcome.state.connection_id);
    }

    #[tokio::test]
    async fn test_new_connection_first_queued_sequence_is_one() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();

        let created = store.resume_or_create(None, user_id, None).await;
        let first = store
            .queue_message(&created.state.connection_id, json!({"msg":"first"}))
            .expect("message should be queued");

        assert_eq!(first, 1);
    }

    #[tokio::test]
    async fn test_remove_connection_drops_empty_user_index_entry() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();

        let state_a = store.resume_or_create(None, user_id, None).await.state;
        let state_b = store.resume_or_create(None, user_id, None).await.state;

        store.remove_connection(&state_a.connection_id);
        // Entry survives while another connection for the user remains.
        assert!(store.user_connections.get(&user_id).is_some());
        assert_eq!(store.get_user_connections(user_id).len(), 1);

        store.remove_connection(&state_b.connection_id);
        // The per-user index entry must be removed entirely once empty, so
        // per-user Vec entries cannot accumulate unboundedly.
        assert!(store.user_connections.get(&user_id).is_none());
        assert!(store.get_user_connections(user_id).is_empty());
    }

    #[tokio::test]
    async fn test_new_connection_with_requested_sequence_starts_at_one() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();

        let created = store.resume_or_create(None, user_id, Some(10)).await;
        let first = store
            .queue_message(&created.state.connection_id, json!({"msg":"first"}))
            .expect("message should be queued");

        assert_eq!(first, 1);
    }

    #[tokio::test]
    async fn test_unknown_resume_connection_id_creates_new_connection_id() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let user_id = Uuid::new_v4();
        let requested_connection_id = Uuid::new_v4().to_string();

        let outcome = store
            .resume_or_create(Some(requested_connection_id.clone()), user_id, Some(10))
            .await;

        assert!(!outcome.is_resumed);
        assert_eq!(outcome.source, ResumeSource::Fresh);
        assert!(outcome.missed.is_empty());
        // Unknown id is the established reset signal: no resync notice.
        assert!(outcome.resync.is_none());
        assert_ne!(outcome.state.connection_id, requested_connection_id);

        let first = store
            .queue_message(&outcome.state.connection_id, json!({"msg":"first"}))
            .expect("message should be queued");
        assert_eq!(first, 1);
    }

    #[tokio::test]
    async fn test_resume_rejects_connection_hijack() {
        let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
        let owner_id = Uuid::new_v4();
        let attacker_id = Uuid::new_v4();

        let owner_conn = store.resume_or_create(None, owner_id, None).await.state;
        let owner_connection_id = owner_conn.connection_id.clone();
        store.disconnect_connection(&owner_connection_id);

        let outcome = store
            .resume_or_create(Some(owner_connection_id.clone()), attacker_id, Some(0))
            .await;

        assert!(!outcome.is_resumed);
        assert_eq!(outcome.source, ResumeSource::Fresh);
        assert!(outcome.missed.is_empty());
        assert!(outcome.resync.is_none());
        assert_ne!(outcome.state.connection_id, owner_connection_id);

        let original = store
            .get_connection(&owner_connection_id)
            .expect("original owner state should remain");
        assert_eq!(original.user_id, owner_id);
    }
}
