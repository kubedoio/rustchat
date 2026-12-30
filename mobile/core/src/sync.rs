//! Pure-std foreground-only sync/reconnect/dedup engine + in-memory send tracker (#575, supports #578; ADR-011). Shells own sockets,
//! timers, HTTP, tokens, and OS jitter entropy. ALL `resync_required` reasons (incl. `session_expired`/unknown) emit coalesced
//! `RefreshSnapshot`, never re-auth. Snapshots replace local state atomically: correlate via `cursor_connection_id`/`cursor_seq`
//! and always call `on_snapshot_complete` on finish/cancel of the CURRENT fetch (ignore late completion after socket close).

use crate::events::{parse_ws_frame, WsEvent};
use crate::session::{is_terminal_auth_close, AccountNamespace, ServerOrigin};
use crate::{normalize_mm_id, CoreError, PostDraft};
use std::collections::VecDeque;
pub const MAX_RECONNECT_ATTEMPTS: u32 = 8;
pub const MAX_CLIENT_MSG_ID_BYTES: usize = 64;
pub const MAX_PENDING_SENDS: usize = 64;
pub const MAX_COMPLETED_SENDS: usize = 256;

/// `min(500 << min(attempt, 6), 30000) * (500 + min(jitter, 1000)) / 1000` -> bounded `[250, 45000]` ms, pure & saturating.
pub fn backoff_delay_ms(attempt: u32, jitter: u32) -> u64 {
    (500u64 << attempt.min(6)).min(30_000) * (500 + u64::from(jitter.min(1000))) / 1000
}

/// Key for `POST /api/v4/posts` JSON `client_msg_id` (alias `pending_post_id`; backend prefers `client_msg_id`, max 64 chars:
/// `posts.rs:176,226-234`, `posting.rs:758-768`). Charset `[A-Za-z0-9:-]` (UUID/MM-id safe).
#[rustfmt::skip]
pub fn validate_client_msg_id(s: &str) -> Result<String, CoreError> {
    if s.is_empty() { return Err(CoreError::EmptyInput); }
    if s.len() > MAX_CLIENT_MSG_ID_BYTES { return Err(CoreError::InputTooLarge { actual: s.len(), max: MAX_CLIENT_MSG_ID_BYTES }); }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b':') { return Err(CoreError::InvalidInput); }
    Ok(s.to_owned())
}
#[rustfmt::skip]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPhase { Idle, Connecting, Connected, Paused, Stopped, TerminalAuth }
#[rustfmt::skip]
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEffect { Connect, Disconnect, RefreshSnapshot, Event(WsEvent), ScheduleReconnect { delay_ms: u64, epoch: u64 }, AuthRequired }

/// Memory-only send dedup (ADR-011: no persistent outbox); retries reuse SAME key. Backend `idx_posts_client_msg_id_unique`
/// dedups per user iff channel/root/message/files match, else 409 (`posting.rs:869-920`).
#[rustfmt::skip]
#[derive(Debug, Default)]
pub struct OutboxTracker { pending: Vec<(String, PostDraft)>, completed: VecDeque<(String, String)> }
#[rustfmt::skip]
impl OutboxTracker {
    pub fn new() -> Self { Self::default() }
    pub fn pending_len(&self) -> usize { self.pending.len() }
    pub fn is_pending(&self, key: &str) -> bool { self.pending.iter().any(|(k, _)| k == key) }
    /// `Ok(true)` = send HTTP now; `Ok(false)` = identical draft already in flight. Same key + other draft -> `InvalidInput`.
    pub fn begin_send(&mut self, channel_id: &str, message: &str, root_id: &str, key: &str) -> Result<bool, CoreError> {
        validate_client_msg_id(key)?; let draft = PostDraft::new(channel_id, message, root_id)?;
        if let Some((_, old)) = self.pending.iter().find(|(k, _)| k == key) { return if old == &draft { Ok(false) } else { Err(CoreError::InvalidInput) }; }
        if self.pending.len() >= MAX_PENDING_SENDS { return Err(CoreError::InputTooLarge { actual: self.pending.len() + 1, max: MAX_PENDING_SENDS }); }
        self.pending.push((key.to_owned(), draft)); Ok(true)
    }
    pub fn mark_ambiguous(&mut self, key: &str) -> bool { self.is_pending(key) }
    pub fn retry_key(&self, key: &str) -> Option<String> { self.is_pending(key).then(|| key.to_owned()) }
    pub fn complete(&mut self, key: &str, server_post_id: &str) -> Result<(), CoreError> {
        validate_client_msg_id(key)?; let pid = normalize_mm_id(server_post_id)?;
        self.pending.retain(|(k, _)| k != key); self.completed.retain(|(k, _)| k != key); self.completed.push_back((key.to_owned(), pid));
        if self.completed.len() > MAX_COMPLETED_SENDS { self.completed.pop_front(); } Ok(())
    }
    pub fn abandon(&mut self, key: &str) -> bool { let n = self.pending.len(); self.pending.retain(|(k, _)| k != key); self.pending.len() != n } pub fn is_completed_post(&self, server_post_id: &str) -> bool { normalize_mm_id(server_post_id).is_ok_and(|id| self.completed.iter().any(|(_, p)| p == &id)) }
    pub fn post_id_for(&self, key: &str) -> Option<&str> { self.completed.iter().find(|(k, _)| k == key).map(|(_, p)| p.as_str()) }
    pub fn clear(&mut self) { self.pending.clear(); self.completed.clear(); }
}
#[rustfmt::skip]
#[derive(Debug)]
pub struct SyncEngine {
    namespace: AccountNamespace, phase: SyncPhase, foreground: bool, connection_id: Option<String>, last_seq: i64,
    attempt: u32, epoch: u64, snapshot_in_flight: bool, dirty_since_snapshot: bool,
}
#[rustfmt::skip]
impl SyncEngine {
    pub fn new(origin: ServerOrigin, user_id: &str) -> Result<Self, CoreError> {
        Ok(Self { namespace: AccountNamespace::new(&origin, user_id)?, phase: SyncPhase::Idle, foreground: true, connection_id: None, last_seq: 0, attempt: 0, epoch: 0, snapshot_in_flight: false, dirty_since_snapshot: false }) }
    pub fn namespace(&self) -> &AccountNamespace { &self.namespace }
    pub fn phase(&self) -> SyncPhase { self.phase }
    pub fn cursor_seq(&self) -> i64 { self.last_seq }
    pub fn cursor_connection_id(&self) -> Option<&str> { self.connection_id.as_deref() }
    pub fn needs_reauth(&self) -> bool { self.phase == SyncPhase::TerminalAuth }
    pub fn snapshot_in_flight(&self) -> bool { self.snapshot_in_flight }
    pub fn attempt(&self) -> u32 { self.attempt }
    pub fn on_unauthorized(&mut self) -> Vec<SyncEffect> { self.invalidate_auth() }
    pub fn on_abnormal_disconnect(&mut self) -> Vec<SyncEffect> { self.on_closed(1006) }
    /// `/api/v4/websocket` plus `?connection_id=..&sequence_number=..` for safe alphanumeric/`-` cursor; never carries token.
    pub fn connect_path(&self) -> String {
        let id = self.connection_id.as_deref().filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        match (id, self.last_seq >= 0) { (Some(id), true) => format!("/api/v4/websocket?connection_id={id}&sequence_number={}", self.last_seq), _ => "/api/v4/websocket".into() } }
    /// `start`/`stop` pair: `stop` is explicit teardown (`Stopped`, restart ONLY via `start`); `set_foreground` resumes `Paused`/`Idle`; `reset` clears cursor.
    pub fn start(&mut self) -> Vec<SyncEffect> {
        if self.phase == SyncPhase::TerminalAuth { return vec![SyncEffect::AuthRequired]; }
        self.foreground = true; self.attempt = 0; self.epoch = self.epoch.wrapping_add(1); self.phase = SyncPhase::Connecting; vec![SyncEffect::Connect] }
    pub fn stop(&mut self) -> Vec<SyncEffect> {
        self.foreground = false; self.epoch = self.epoch.wrapping_add(1); self.snapshot_in_flight = false; self.dirty_since_snapshot = false;
        if self.phase != SyncPhase::TerminalAuth { self.phase = SyncPhase::Stopped; } vec![SyncEffect::Disconnect]
    }
    pub fn reset(&mut self) -> Vec<SyncEffect> { self.connection_id = None; self.last_seq = 0; self.attempt = 0; self.stop() }
    pub fn set_foreground(&mut self, foreground: bool) -> Vec<SyncEffect> {
        if !foreground {
            let active = self.foreground && self.phase != SyncPhase::TerminalAuth; self.foreground = false; self.epoch = self.epoch.wrapping_add(1);
            if !matches!(self.phase, SyncPhase::TerminalAuth | SyncPhase::Stopped) { self.phase = SyncPhase::Paused; }
            return if active { vec![SyncEffect::Disconnect] } else { vec![] };
        }
        if matches!(self.phase, SyncPhase::Paused | SyncPhase::Idle) { self.start() } else if self.phase == SyncPhase::TerminalAuth { vec![SyncEffect::AuthRequired] } else { vec![] }
    }
    pub fn retry_now(&mut self) -> Vec<SyncEffect> {
        if !self.foreground || matches!(self.phase, SyncPhase::TerminalAuth | SyncPhase::Connecting | SyncPhase::Connected) { return vec![]; } self.start() }
    /// Clears cursor/auth state permanently; emits ONLY `AuthRequired` (shell closes socket & clears namespace cache).
    pub fn invalidate_auth(&mut self) -> Vec<SyncEffect> {
        self.phase = SyncPhase::TerminalAuth; self.connection_id = None; self.last_seq = 0;
        self.attempt = 0; self.epoch = self.epoch.wrapping_add(1); self.snapshot_in_flight = false; self.dirty_since_snapshot = false; vec![SyncEffect::AuthRequired]
    }
    /// Unexpected `1000` also backoffs; duplicate close while awaiting timer ignored; after cap enters `Idle` until `retry_now`/`start`.
    pub fn on_closed(&mut self, code: u16) -> Vec<SyncEffect> {
        if self.phase == SyncPhase::TerminalAuth { return vec![]; }
        if is_terminal_auth_close(code) { return self.invalidate_auth(); }
        if self.phase == SyncPhase::Stopped || (self.phase == SyncPhase::Idle && self.attempt > 0) { return vec![]; }
        if std::mem::replace(&mut self.snapshot_in_flight, false) { self.dirty_since_snapshot = true; }
        self.epoch = self.epoch.wrapping_add(1);
        if !self.foreground { self.phase = SyncPhase::Paused; return vec![]; }
        if self.attempt >= MAX_RECONNECT_ATTEMPTS { self.phase = SyncPhase::Idle; return vec![]; }
        self.attempt += 1; self.phase = SyncPhase::Idle;
        vec![SyncEffect::ScheduleReconnect { delay_ms: backoff_delay_ms(self.attempt - 1, (self.epoch % 1000) as u32), epoch: self.epoch }] }
    pub fn on_reconnect_timer(&mut self, epoch: u64) -> Vec<SyncEffect> {
        if epoch != self.epoch || !self.foreground || self.phase != SyncPhase::Idle { return vec![]; }
        self.epoch = self.epoch.wrapping_add(1); self.phase = SyncPhase::Connecting; vec![SyncEffect::Connect]
    }
    pub fn on_snapshot_complete(&mut self) -> Vec<SyncEffect> {
        if !self.snapshot_in_flight { return vec![]; }
        self.snapshot_in_flight = false; let dirty = std::mem::take(&mut self.dirty_since_snapshot);
        if dirty && self.phase == SyncPhase::Connected { self.snapshot_in_flight = true; return vec![SyncEffect::RefreshSnapshot]; }
        vec![]
    }
    fn request_refresh(&mut self, out: &mut Vec<SyncEffect>) {
        if self.snapshot_in_flight { self.dirty_since_snapshot = true; } else { self.snapshot_in_flight = true; self.dirty_since_snapshot = false; out.push(SyncEffect::RefreshSnapshot); }
    }
    /// Bad/oversized frames non-fatal `Ok(vec![])`. `seq <= cursor` dropped; gaps emit coalesced `RefreshSnapshot` AND `Event(ev)`. Business events
    /// only in `Connected`; `hello`/`resync` in `Connecting`/`Connected`. `hello` refreshes on cid change or seq rewind (`connection.rs:235-285`).
    pub fn on_ws_frame(&mut self, frame: &[u8]) -> Result<Vec<SyncEffect>, CoreError> {
        if !self.foreground || !matches!(self.phase, SyncPhase::Connecting | SyncPhase::Connected) { return Ok(vec![]); }
        let ev = match parse_ws_frame(frame) { Ok(ev) => ev, Err(_) => return Ok(vec![]) };
        let mut out = Vec::with_capacity(2);
        match &ev {
            WsEvent::Hello { seq, connection_id, .. } => {
                let replaced = self.connection_id.as_deref().is_some_and(|old| old != connection_id) || *seq < self.last_seq;
                self.connection_id = Some(connection_id.clone()); self.last_seq = *seq; self.attempt = 0; self.epoch = self.epoch.wrapping_add(1); self.phase = SyncPhase::Connected;
                if replaced || self.dirty_since_snapshot { self.request_refresh(&mut out); }
            }
            WsEvent::ResyncRequired { .. } => { self.request_refresh(&mut out); }
            _ => { if self.phase != SyncPhase::Connected { return Ok(vec![]); }
                let seq = match &ev {
                    WsEvent::Posted { seq, .. } | WsEvent::PostEdited { seq, .. } | WsEvent::PostDeleted { seq, .. } | WsEvent::PostUnread { seq, .. } | WsEvent::ChannelViewed { seq, .. } | WsEvent::StatusChange { seq, .. } => Some(*seq),
                    WsEvent::Other { seq, .. } => *seq, _ => None,
                };
                if let Some(s) = seq {
                    if s <= self.last_seq { return Ok(vec![]); }
                    if s > self.last_seq.saturating_add(1) { self.request_refresh(&mut out); }
                    self.last_seq = s;
                }
            }
        }
        out.push(SyncEffect::Event(ev)); Ok(out)
    }
}
