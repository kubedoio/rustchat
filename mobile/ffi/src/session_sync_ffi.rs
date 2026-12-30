//! UniFFI stateful exports for #575 `SessionMachine`, `SyncEngine`, and `OutboxTracker`
//! (supports #576/#578). Objects hold no tokens; shells own secure storage and wipe persisted
//! namespace/storage keys independently of `logout`/`on_unauthorized` results.
use super::{protocol_ffi::WsEventRecord, FfiError};
use rustchat_lite_core::session::{is_terminal_auth_close, AccountNamespace, ServerOrigin};
use rustchat_lite_core::session::{
    SessionInvalidation, SessionMachine, SessionPhase, SessionSnapshot,
};
use rustchat_lite_core::sync::{backoff_delay_ms, validate_client_msg_id, OutboxTracker};
use rustchat_lite_core::sync::{SyncEffect, SyncEngine, SyncPhase};
use std::sync::{Arc, Mutex, MutexGuard};

macro_rules! rec {
    ($($name:ident { $($field:ident : $ty:ty),* $(,)? }),* $(,)?) => { $(
        #[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
        pub struct $name { $(pub $field: $ty),* }
    )* };
}

rec! {
    AccountNamespaceRecord { origin: String, user_id: String, storage_key: String },
    SessionSnapshotRecord { phase: String, generation: i64, pending_attempt: Option<i64>, origin: Option<String>, user_id: Option<String>, storage_key: Option<String> },
    SessionInvalidationRecord { applied: bool, generation: i64, had_active_session: bool },
    SyncEffectRecord { kind: String, delay_ms: Option<i64>, epoch: Option<i64> },
    FfiSyncBatch { effects: Vec<SyncEffectRecord>, events: Vec<WsEventRecord> },
}

/// Deliberately omits prior `namespace`: shells track persisted secure-storage keys themselves.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
#[rustfmt::skip]
pub struct LogoutFfiRecord {
    pub local_cleared: bool,
    pub server_revocation_confirmed: bool,
    pub generation: i64,
}

#[rustfmt::skip]
impl From<&AccountNamespace> for AccountNamespaceRecord {
    fn from(ns: &AccountNamespace) -> Self { Self { origin: ns.origin_str().to_owned(), user_id: ns.user_id().to_owned(), storage_key: ns.storage_key() } }
}
#[rustfmt::skip]
impl From<SessionSnapshot> for SessionSnapshotRecord {
    fn from(s: SessionSnapshot) -> Self {
        let ns = s.namespace.as_ref().map(AccountNamespaceRecord::from);
        Self { phase: match s.phase { SessionPhase::SignedOut => "signed_out", SessionPhase::Authenticating => "authenticating", SessionPhase::Active => "active" }.into(), generation: i64_of(s.generation), pending_attempt: s.pending_attempt.map(i64_of), origin: ns.as_ref().map(|n| n.origin.clone()), user_id: ns.as_ref().map(|n| n.user_id.clone()), storage_key: ns.map(|n| n.storage_key) }
    }
}
#[rustfmt::skip]
impl From<SessionInvalidation> for SessionInvalidationRecord {
    fn from(v: SessionInvalidation) -> Self { Self { applied: true, generation: i64_of(v.generation), had_active_session: v.had_active_session } }
}

#[rustfmt::skip]
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }
#[rustfmt::skip]
fn i64_of(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}
#[rustfmt::skip]
fn to_u32(v: i64) -> u32 {
    u32::try_from(v).unwrap_or(if v < 0 { 0 } else { u32::MAX })
}

#[rustfmt::skip]
fn batch(effects: Vec<SyncEffect>) -> FfiSyncBatch {
    let mut b = FfiSyncBatch { effects: Vec::new(), events: Vec::new() };
    for e in effects {
        let (kind, delay_ms, epoch) = match e {
            SyncEffect::Connect => ("connect", None, None),
            SyncEffect::Disconnect => ("disconnect", None, None),
            SyncEffect::RefreshSnapshot => ("refresh_snapshot", None, None),
            SyncEffect::AuthRequired => ("auth_required", None, None),
            SyncEffect::ScheduleReconnect { delay_ms, epoch } => ("schedule_reconnect", Some(i64_of(delay_ms)), Some(i64_of(epoch))),
            SyncEffect::Event(ev) => { b.events.push(ev.into()); continue; }
        };
        b.effects.push(SyncEffectRecord { kind: kind.into(), delay_ms, epoch });
    }
    b
}

#[derive(uniffi::Object)]
#[rustfmt::skip]
pub struct FfiSessionMachine {
    inner: Mutex<SessionMachine>,
}

#[uniffi::export]
#[rustfmt::skip]
impl FfiSessionMachine {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> { Arc::new(Self { inner: Mutex::new(SessionMachine::new()) }) }
    pub fn begin_login(&self, origin: String, allow_insecure_local: bool) -> Result<i64, FfiError> { Ok(i64_of(lock(&self.inner).begin_login(ServerOrigin::parse(&origin, allow_insecure_local).map_err(FfiError::from)?).attempt_id)) }
    pub fn cancel_login(&self, attempt_id: i64) -> bool { u64::try_from(attempt_id).is_ok_and(|id| lock(&self.inner).cancel_login(id)) }
    pub fn complete_login(&self, attempt_id: i64, user_id: String) -> Result<AccountNamespaceRecord, FfiError> { let id = u64::try_from(attempt_id).map_err(|_| FfiError::InvalidInput)?; Ok((&lock(&self.inner).complete_login(id, &user_id).map_err(FfiError::from)?).into()) }
    /// Call only after verified `/users/me` matching stored user ID and while captured generation is current.
    pub fn restore_verified(&self, origin: String, user_id: String, allow_insecure_local: bool) -> Result<AccountNamespaceRecord, FfiError> { let o = ServerOrigin::parse(&origin, allow_insecure_local).map_err(FfiError::from)?; Ok((&lock(&self.inner).restore_verified(&o, &user_id).map_err(FfiError::from)?).into()) }
    pub fn on_unauthorized(&self) -> SessionInvalidationRecord { lock(&self.inner).on_unauthorized().into() }
    pub fn on_terminal_close(&self, code: i64) -> Option<SessionInvalidationRecord> { u16::try_from(code).ok().and_then(|c| lock(&self.inner).on_terminal_close(c)).map(Into::into) }
    /// Clears in-memory state only; shells must wipe persisted secure-storage keys independently.
    pub fn logout(&self, server_revocation_confirmed: bool) -> LogoutFfiRecord { let o = lock(&self.inner).logout(server_revocation_confirmed); LogoutFfiRecord { local_cleared: o.local_cleared, server_revocation_confirmed: o.server_revocation_confirmed, generation: i64_of(o.generation) } }
    pub fn snapshot(&self) -> SessionSnapshotRecord { lock(&self.inner).snapshot().into() }
    pub fn is_generation_current(&self, generation: i64) -> bool { u64::try_from(generation).is_ok_and(|g| lock(&self.inner).is_generation_current(g)) }
}

#[uniffi::export]
#[rustfmt::skip]
pub fn is_terminal_ws_close(code: i64) -> bool { u16::try_from(code).is_ok_and(is_terminal_auth_close) }
#[uniffi::export]
#[rustfmt::skip]
pub fn canonical_server_origin(input: String, allow_insecure_local: bool) -> Result<String, FfiError> { Ok(ServerOrigin::parse(&input, allow_insecure_local).map_err(FfiError::from)?.as_str().to_owned()) }

#[derive(uniffi::Object)]
#[rustfmt::skip]
pub struct FfiSyncEngine {
    inner: Mutex<SyncEngine>,
}

#[uniffi::export]
#[rustfmt::skip]
impl FfiSyncEngine {
    #[uniffi::constructor]
    pub fn new(origin: String, user_id: String, allow_insecure_local: bool) -> Result<Arc<Self>, FfiError> { let o = ServerOrigin::parse(&origin, allow_insecure_local).map_err(FfiError::from)?; Ok(Arc::new(Self { inner: Mutex::new(SyncEngine::new(o, &user_id).map_err(FfiError::from)?) })) }
    pub fn phase(&self) -> String { match lock(&self.inner).phase() { SyncPhase::Idle => "idle", SyncPhase::Connecting => "connecting", SyncPhase::Connected => "connected", SyncPhase::Paused => "paused", SyncPhase::Stopped => "stopped", SyncPhase::TerminalAuth => "terminal_auth" }.into() }
    pub fn cursor_seq(&self) -> i64 { lock(&self.inner).cursor_seq() }
    pub fn cursor_connection_id(&self) -> Option<String> { lock(&self.inner).cursor_connection_id().map(str::to_owned) }
    pub fn needs_reauth(&self) -> bool { lock(&self.inner).needs_reauth() }
    pub fn snapshot_in_flight(&self) -> bool { lock(&self.inner).snapshot_in_flight() }
    pub fn connect_path(&self) -> String { lock(&self.inner).connect_path() }
    pub fn namespace_storage_key(&self) -> String { lock(&self.inner).namespace().storage_key() }
    pub fn namespace_user_id(&self) -> String { lock(&self.inner).namespace().user_id().to_owned() }
    pub fn start(&self) -> FfiSyncBatch { batch(lock(&self.inner).start()) }
    pub fn stop(&self) -> FfiSyncBatch { batch(lock(&self.inner).stop()) }
    pub fn reset(&self) -> FfiSyncBatch { batch(lock(&self.inner).reset()) }
    pub fn set_foreground(&self, foreground: bool) -> FfiSyncBatch { batch(lock(&self.inner).set_foreground(foreground)) }
    pub fn retry_now(&self) -> FfiSyncBatch { batch(lock(&self.inner).retry_now()) }
    pub fn invalidate_auth(&self) -> FfiSyncBatch { batch(lock(&self.inner).invalidate_auth()) }
    pub fn on_unauthorized(&self) -> FfiSyncBatch { batch(lock(&self.inner).on_unauthorized()) }
    pub fn on_closed(&self, code: i64) -> FfiSyncBatch { batch(lock(&self.inner).on_closed(u16::try_from(code).unwrap_or(0))) }
    pub fn on_abnormal_disconnect(&self) -> FfiSyncBatch { batch(lock(&self.inner).on_abnormal_disconnect()) }
    pub fn on_reconnect_timer(&self, epoch: i64) -> FfiSyncBatch { match u64::try_from(epoch) { Ok(e) => batch(lock(&self.inner).on_reconnect_timer(e)), Err(_) => batch(vec![]) } }
    pub fn on_snapshot_complete(&self) -> FfiSyncBatch { batch(lock(&self.inner).on_snapshot_complete()) }
    pub fn on_ws_frame(&self, frame: Vec<u8>) -> Result<FfiSyncBatch, FfiError> { Ok(batch(lock(&self.inner).on_ws_frame(&frame).map_err(FfiError::from)?)) }
}

#[uniffi::export]
#[rustfmt::skip]
pub fn sync_backoff_delay_ms(attempt: i64, jitter: i64) -> i64 { backoff_delay_ms(to_u32(attempt), to_u32(jitter)) as i64 }
#[uniffi::export]
#[rustfmt::skip]
pub fn validate_client_message_id(value: String) -> Result<String, FfiError> { validate_client_msg_id(&value).map_err(FfiError::from) }

#[derive(uniffi::Object)]
#[rustfmt::skip]
pub struct FfiOutboxTracker {
    inner: Mutex<OutboxTracker>,
}

#[uniffi::export]
#[rustfmt::skip]
impl FfiOutboxTracker {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> { Arc::new(Self { inner: Mutex::new(OutboxTracker::new()) }) }
    pub fn pending_len(&self) -> i64 { lock(&self.inner).pending_len() as i64 }
    pub fn is_pending(&self, key: String) -> bool { lock(&self.inner).is_pending(&key) }
    pub fn begin_send(&self, channel_id: String, message: String, root_id: String, key: String) -> Result<bool, FfiError> { lock(&self.inner).begin_send(&channel_id, &message, &root_id, &key).map_err(FfiError::from) }
    pub fn mark_ambiguous(&self, key: String) -> bool { lock(&self.inner).mark_ambiguous(&key) }
    pub fn retry_key(&self, key: String) -> Option<String> { lock(&self.inner).retry_key(&key) }
    pub fn complete(&self, key: String, server_post_id: String) -> Result<(), FfiError> { lock(&self.inner).complete(&key, &server_post_id).map_err(FfiError::from) }
    pub fn is_completed_post(&self, server_post_id: String) -> bool { lock(&self.inner).is_completed_post(&server_post_id) }
    pub fn post_id_for(&self, key: String) -> Option<String> { lock(&self.inner).post_id_for(&key).map(str::to_owned) }
    pub fn abandon(&self, key: String) -> bool { lock(&self.inner).abandon(&key) }
    pub fn clear(&self) { lock(&self.inner).clear() }
}
