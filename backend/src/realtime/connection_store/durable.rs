//! Durable replay resume and shadow plumbing for [`ConnectionStore`].
//!
//! Split out of the connection store so the in-memory fast path stays small
//! and the durable path (ADR-009) has one home. Access is via
//! `ConnectionStore`; these types are re-exported from the parent module.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use sqlx::PgPool;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::config::RealtimeReplayConfig;
use crate::realtime::replay_store::{RealtimeReplayStore, SessionReplayLookup};
use crate::realtime::replay_writer::RealtimeReplayWriter;

use super::{ConnectionState, ConnectionStore, SequencedMessage, DURABLE_OP_TIMEOUT};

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
pub(super) struct ReplayRuntime {
    pub(super) store: RealtimeReplayStore,
    pub(super) writer: Option<Arc<RealtimeReplayWriter>>,
    pub(super) max_events_per_connection: i64,
}

impl fmt::Debug for ReplayRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayRuntime")
            .field("max_events_per_connection", &self.max_events_per_connection)
            .field("has_writer", &self.writer.is_some())
            .finish_non_exhaustive()
    }
}

impl ConnectionStore {
    /// Drop the writer's per-connection high-water mark once its state is gone.
    ///
    /// With no live state there can be no further enqueues; retaining the floor
    /// would only leak one entry per connection id.
    pub(super) fn forget_writer_floor(&self, connection_id: &str) {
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
    pub(super) fn spawn_touch_session(&self, connection_id: &str) {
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
        // Serialize resumes for the same connection id. Without this, two
        // reconnects can both snapshot the same state and install competing
        // successors, allowing one to erase the other's assignment.
        let _resume_guard = match connection_id.as_deref() {
            Some(conn_id) => Some(self.resume_lock(conn_id).lock().await),
            None => None,
        };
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
                    SessionReplayLookup::Active { session, rows } => {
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

                            // The state may have been removed by cleanup (or a
                            // close) while we waited for its assign lock. Do
                            // not install a successor over a state we no
                            // longer own; fail closed with an explicit resync.
                            if let Some(old) = old_state.as_ref() {
                                let still_current = self
                                    .connections
                                    .get(conn_id.as_str())
                                    .is_some_and(|current| Arc::ptr_eq(current.value(), old));
                                if !still_current {
                                    warn!(
                                        connection_id = %conn_id,
                                        "Connection state was replaced during durable resume; resyncing"
                                    );
                                    let state = self.create_fresh_connection(user_id);
                                    let new_conn_id = state.connection_id.clone();
                                    return ResumeOutcome {
                                        state,
                                        is_resumed: false,
                                        missed: Vec::new(),
                                        source: ResumeSource::Fresh,
                                        resync: Some(ResyncNotice {
                                            reason: "durable_watermark_behind".to_string(),
                                            connection_id: new_conn_id,
                                            last_seq: Some(
                                                session.durable_seq.min(session.assigned_seq),
                                            ),
                                        }),
                                    };
                                }
                            }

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
                            // Fail closed when this process has no durable
                            // identity: without one it cannot prove it owns
                            // the session, so replaying in place could reuse
                            // another process's unflushed sequences.
                            let foreign_owner = match runtime.writer.as_ref() {
                                Some(writer) => match writer.node_id() {
                                    Some(local) => session.node_id.as_deref() != Some(local),
                                    None => true,
                                },
                                None => false,
                            };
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
                    SessionReplayLookup::Expired => {
                        pending_resync = Some(("session_expired".to_string(), None));
                    }
                    SessionReplayLookup::Missing => {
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
