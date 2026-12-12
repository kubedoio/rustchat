//! Connection Store for WebSocket session management and resumption
//!
//! Implements Mattermost-compatible session resumption with:
//! - Connection state retention for 5 minutes after disconnect
//! - Message buffering (last 128 messages per connection)
//! - Sequence number tracking for reliable delivery
//! - An optional PostgreSQL-backed durable shadow (ADR-009) used when the
//!   in-memory ring buffer can no longer satisfy a resume request.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::Value;
use tokio::time::interval;
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace};
use uuid::Uuid;

use super::replay_store::RealtimeReplayStore;

mod durable;
#[cfg(test)]
mod tests;

use durable::ReplayRuntime;
pub use durable::{ReplayContext, ResumeOutcome, ResumeSource, ResyncNotice};

/// Time to retain connection state after disconnect (5 minutes)
const CONNECTION_TTL: Duration = Duration::from_secs(300);
/// Maximum number of messages to buffer per connection
const MESSAGE_BUFFER_SIZE: usize = 128;
/// Interval for cleaning up expired connections
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
/// Upper bound on any single durable replay lookup so a slow database can
/// never stall the websocket handshake (ADR-009: reduce to memory/fresh).
const DURABLE_OP_TIMEOUT: Duration = Duration::from_secs(2);

/// Stripes for the per-connection resume lock. Collisions only serialize
/// unrelated resumes; a fixed stripe count cannot leak entries for arbitrary
/// client-supplied connection ids.
const RESUME_LOCK_STRIPES: usize = 64;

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

/// Thread-safe connection store
#[derive(Debug)]
pub struct ConnectionStore {
    /// Active and recently-disconnected connections indexed by connection_id
    connections: DashMap<String, Arc<ConnectionState>>,
    /// Index: user_id -> connection_ids for quick lookup
    user_connections: DashMap<Uuid, Vec<String>>,
    /// Optional durable replay shadow (ADR-009).
    replay: Option<ReplayRuntime>,
    /// Serializes resume/install for the same connection id. Two concurrent
    /// reconnects must not both snapshot and replace the same state.
    resume_locks: Vec<tokio::sync::Mutex<()>>,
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
            resume_locks: new_resume_locks(),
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
            resume_locks: new_resume_locks(),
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

    /// Select the resume stripe for a connection id.
    fn resume_lock(&self, connection_id: &str) -> &tokio::sync::Mutex<()> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        connection_id.hash(&mut hasher);
        &self.resume_locks[(hasher.finish() as usize) % self.resume_locks.len()]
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
            resume_locks: new_resume_locks(),
        }
    }
}

fn new_resume_locks() -> Vec<tokio::sync::Mutex<()>> {
    (0..RESUME_LOCK_STRIPES)
        .map(|_| tokio::sync::Mutex::new(()))
        .collect()
}

/// Statistics for monitoring
#[derive(Debug, Clone)]
pub struct ConnectionStoreStats {
    pub total_connections: usize,
    pub active_connections: usize,
    pub inactive_connections: usize,
    pub unique_users: usize,
}
