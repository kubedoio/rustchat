//! Session-revocation propagation.
//!
//! Revocation must be visible on every node, not just the node that handled
//! the revoke request. Revocation writes a monotonic tombstone into the local
//! cache and publishes `auth:revoke`; the listener started from bootstrap
//! applies the same tombstone on every other node. WebSocket socket closing is
//! now handled by the same listener, which closes matching local sockets.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use deadpool_redis::redis::{cmd, AsyncCommands, Script};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::error::AppError;
use crate::realtime::WsHub;

/// Redis pub/sub channel carrying revocation events.
pub const AUTH_REVOKE_CHANNEL: &str = "auth:revoke";

/// Maximum cache TTL for session and token-version entries.
pub const AUTH_CACHE_TTL_SECS: u64 = 60;

/// Revoked-session marker stored under `sess:{sid}`.
pub const REVOKED_MARKER: &str = "revoked";

/// Floor for revocation tombstone TTLs: one day.
///
/// This is not always the effective TTL. [`tombstone_ttl_secs`] raises it to
/// the configured JWT lifetime so a tombstone can never expire while a token it
/// revoked is still accepted; this constant is only the minimum.
pub const REVOCATION_TOMBSTONE_TTL_SECS: u64 = 86_400;

/// Effective tombstone TTL for a node with the given JWT lifetime.
///
/// At least [`REVOCATION_TOMBSTONE_TTL_SECS`], and never shorter than the
/// longest token the node can issue. Otherwise a token revoked while the
/// post-tombstone `user_sessions` write was failing would be accepted again
/// once the tombstone expired. Saturating arithmetic keeps an absurd configured
/// lifetime from panicking.
///
/// Operational constraint: the TTL is derived from the **current**
/// configuration. A token issued while `jwt_expiry_hours` was longer and
/// revoked *after* an operator lowers that setting receives the shorter TTL, so
/// this is not a guarantee that every tombstone outlives every token ever
/// issued. Operators who reduce the lifetime must drain or re-issue sessions
/// created under the old value.
pub fn tombstone_ttl_secs(jwt_expiry_hours: u64) -> u64 {
    REVOCATION_TOMBSTONE_TTL_SECS.max(jwt_expiry_hours.saturating_mul(3600))
}

/// Process-wide count of `auth:revoke` events that could not be applied after
/// retries. Metrics/health exposure is out of scope; the counter is logged.
pub static REVOCATION_EVICTION_FAILURES: AtomicU64 = AtomicU64::new(0);

/// Payload published when a session or all of a user's sessions are revoked.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRevoked {
    pub sid: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Current `users.token_version` when the revocation also invalidates
    /// every issued token. `None` for a logout that keeps the version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<i64>,
    /// Tombstone TTL the publisher used, so every node writes a tombstone that
    /// outlives the tokens it invalidates.
    ///
    /// Older nodes omit the field. Subscribers then fall back to
    /// [`REVOCATION_TOMBSTONE_TTL_SECS`], which keeps the pre-existing
    /// behaviour during a rolling upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone_ttl_secs: Option<u64>,
}

pub fn session_cache_key(sid: Uuid) -> String {
    format!("sess:{sid}")
}

pub fn user_version_cache_key(user_id: Uuid) -> String {
    format!("uver:{user_id}")
}

/// Monotonic compare-and-set for the token-version fence.
///
/// The fence must only ever move forwards, otherwise out-of-order pub/sub
/// (v1 delivered before v0) could move it back to a value that a revoked
/// token still matches. Writes when the key is absent or non-numeric, or when
/// the incoming version is strictly greater than the stored one. Equality is
/// a deliberate no-op so a replayed event can never extend the TTL forever.
/// A plain `SET ... NX` is not sufficient: a stale positive cache population
/// may have created an older value first, and a newer revocation must still
/// replace it. Returns `1` when written, `0` when a newer/equal fence was
/// kept (a no-op, not an error).
const MONOTONIC_VERSION_FENCE: &str = r#"
local cur = redis.call('GET', KEYS[1])
if cur == false or tonumber(cur) == nil or tonumber(ARGV[1]) > tonumber(cur) then
  redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2])
  return 1
end
return 0
"#;

/// Write the revocation tombstone (and version fence) on the local node.
///
/// Both writes are attempted; the first error is returned. `sess:{sid}` is
/// overwritten with the `revoked` marker so an in-flight `SET ... NX` cannot
/// resurrect a valid entry. `uver:{user_id}` is compare-and-set to the caller's
/// version only when it moves the fence forwards; otherwise it is left
/// untouched. Success does not imply the fence changed. `ttl_secs` is the
/// effective tombstone TTL from [`tombstone_ttl_secs`] (or the event's carried
/// value) and bounds both writes.
pub async fn mark_revoked(
    redis: &deadpool_redis::Pool,
    sid: Uuid,
    user_id: Uuid,
    current_version: Option<i64>,
    ttl_secs: u64,
) -> Result<(), AppError> {
    let mut conn = redis
        .get()
        .await
        .map_err(|e| AppError::ServiceUnavailable(format!("Redis unavailable: {e}")))?;

    let session_result: Result<String, redis::RedisError> = cmd("SET")
        .arg(session_cache_key(sid))
        .arg(REVOKED_MARKER)
        .arg("EX")
        .arg(ttl_secs)
        .query_async(&mut conn)
        .await;

    let version_result = match current_version {
        Some(version) => {
            let result: Result<i64, redis::RedisError> = Script::new(MONOTONIC_VERSION_FENCE)
                .key(user_version_cache_key(user_id))
                .arg(version)
                .arg(ttl_secs)
                .invoke_async(&mut conn)
                .await;
            Some(result)
        }
        None => None,
    };

    let session_error = session_result.err();
    let version_error = version_result.and_then(Result::err);

    if session_error.is_some() || version_error.is_some() {
        let first = session_error
            .or(version_error)
            .expect("at least one revocation write failed");
        return Err(AppError::Redis(first));
    }

    debug!(%sid, %user_id, ?current_version, "wrote session revocation tombstone");
    Ok(())
}

/// Apply the local tombstone and publish `auth:revoke` to the cluster.
///
/// Both the local write and the publish are attempted even when the other
/// fails; the first error is returned so callers cannot report success for a
/// partial revocation.
pub async fn publish_revoke(
    redis: &deadpool_redis::Pool,
    sid: Uuid,
    user_id: Uuid,
    reason: &str,
    current_version: Option<i64>,
    ttl_secs: u64,
) -> Result<(), AppError> {
    let event = SessionRevoked {
        sid,
        user_id,
        reason: Some(reason.to_string()),
        current_version,
        tombstone_ttl_secs: Some(ttl_secs),
    };
    let payload = serde_json::to_vec(&event)
        .map_err(|e| AppError::Internal(format!("Failed to serialize revocation event: {e}")))?;

    let local_result = mark_revoked(redis, sid, user_id, current_version, ttl_secs).await;
    let publish_result = publish_event(redis, &payload).await;

    local_result?;
    publish_result?;
    Ok(())
}

async fn publish_event(redis: &deadpool_redis::Pool, payload: &[u8]) -> Result<(), AppError> {
    let mut conn = redis
        .get()
        .await
        .map_err(|e| AppError::ServiceUnavailable(format!("Redis unavailable: {e}")))?;

    let _: i64 = conn.publish(AUTH_REVOKE_CHANNEL, payload).await?;
    Ok(())
}

/// Spawn the node-local `auth:revoke` subscriber.
///
/// The task reconnects with bounded exponential backoff (1s → 30s) and exits
/// when `shutdown` is cancelled.
pub fn spawn_revocation_listener(
    redis: deadpool_redis::Pool,
    redis_url: String,
    shutdown: CancellationToken,
    ws_hub: Arc<WsHub>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = Duration::from_secs(1);

        loop {
            if shutdown.is_cancelled() {
                break;
            }

            let started = std::time::Instant::now();
            match run_subscriber(&redis, &redis_url, &shutdown, &ws_hub).await {
                Ok(()) => break,
                Err(error) => {
                    warn!(
                        error = %error,
                        backoff_secs = backoff.as_secs(),
                        "auth:revoke subscriber disconnected; reconnecting"
                    );
                }
            }

            // A long-lived connection that drops should reconnect promptly.
            if started.elapsed() > Duration::from_secs(30) {
                backoff = Duration::from_secs(1);
            }

            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(backoff) => {}
            }

            backoff = (backoff * 2).min(Duration::from_secs(30));
        }

        info!("auth:revoke subscriber stopped");
    })
}

async fn run_subscriber(
    redis: &deadpool_redis::Pool,
    redis_url: &str,
    shutdown: &CancellationToken,
    ws_hub: &Arc<WsHub>,
) -> anyhow::Result<()> {
    let client = redis::Client::open(redis_url)?;
    let mut pubsub = client.get_async_pubsub().await?;
    pubsub.subscribe(AUTH_REVOKE_CHANNEL).await?;

    info!(
        channel = AUTH_REVOKE_CHANNEL,
        "subscribed to auth revocation events"
    );

    let mut messages = pubsub.on_message();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            message = messages.next() => {
                let Some(message) = message else {
                    anyhow::bail!("auth:revoke pub/sub stream ended");
                };

                let payload: Vec<u8> = message
                    .get_payload()
                    .map_err(|e| anyhow::anyhow!("failed to read auth:revoke payload: {e}"))?;

                match serde_json::from_slice::<SessionRevoked>(&payload) {
                    Ok(event) => apply_event_with_retries(redis, event, ws_hub).await,
                    Err(error) => {
                        warn!(%error, "ignoring malformed auth:revoke payload");
                    }
                }
            }
        }
    }
}

/// Map an `auth:revoke` event to its contract close code and scope.
fn close_action(event: &SessionRevoked) -> (u16, bool) {
    let reason = event.reason.as_deref().unwrap_or("");
    if reason.to_ascii_lowercase().contains("deactivat") {
        (4002, true)
    } else if event.current_version.is_some() || reason.contains("revoke_all") {
        (4003, true)
    } else {
        (4001, false)
    }
}

/// Apply a received `auth:revoke` event on this node.
///
/// Ordering guarantee: the WebSocket close is signalled before the revocation
/// tombstone is written. The event is authoritative, so cache eviction —
/// including all retry delays — must not delay the close. A failed eviction is
/// retried on the same schedule and counted in `REVOCATION_EVICTION_FAILURES`.
async fn apply_event_with_retries(
    redis: &deadpool_redis::Pool,
    event: SessionRevoked,
    ws_hub: &Arc<WsHub>,
) {
    const RETRY_DELAYS: [Duration; 3] = [
        Duration::from_millis(100),
        Duration::from_millis(500),
        Duration::from_secs(2),
    ];

    // Close first, evict second. The `auth:revoke` event itself is
    // authoritative, so a slow or failing Redis must never delay the
    // authoritative WebSocket close. Eviction is still retried below with the
    // full schedule, but only after every matching local socket has been
    // signalled.
    let (code, closed) = signal_close(ws_hub, &event).await;
    debug!(code, closed, "closed local sockets after auth:revoke");

    // An event published by an older node carries no TTL; keep the historic
    // one-day tombstone for it during a rolling upgrade.
    let ttl_secs = event
        .tombstone_ttl_secs
        .unwrap_or(REVOCATION_TOMBSTONE_TTL_SECS);

    let mut last_error = None;
    for attempt in 0..=RETRY_DELAYS.len() {
        match mark_revoked(
            redis,
            event.sid,
            event.user_id,
            event.current_version,
            ttl_secs,
        )
        .await
        {
            Ok(()) => {
                // A later success must not be reported as an exhausted retry.
                last_error = None;
                break;
            }
            Err(error) => {
                last_error = Some(error);
                if let Some(delay) = RETRY_DELAYS.get(attempt) {
                    tokio::time::sleep(*delay).await;
                }
            }
        }
    }

    if let Some(error) = last_error {
        let failures = REVOCATION_EVICTION_FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
        error!(
            sid = %event.sid,
            user_id = %event.user_id,
            failures,
            error = %error,
            "failed to apply auth:revoke after retries"
        );
    }

    // Defence in depth: a socket that completed hub registration before this
    // sweep is closed here even if it registered while the retries ran. A
    // registration that linearizes after this sweep's snapshot remains bounded
    // by the post-registration check and the 5-minute revalidation backstop.
    // The sweep itself is idempotent.
    let (_, reclosed) = signal_close(ws_hub, &event).await;
    if reclosed > 0 {
        debug!(
            code,
            signalled = reclosed,
            "second sweep signalled sockets still registered after eviction"
        );
    }
}

/// Signal the authoritative close for `event` on this node.
///
/// Returns the contract close code and the number of matching connections that
/// were signalled. Safe to call more than once for the same event: the hub only
/// signals connections that are still registered.
async fn signal_close(ws_hub: &Arc<WsHub>, event: &SessionRevoked) -> (u16, usize) {
    let (code, user_wide) = close_action(event);
    let closed = if user_wide {
        ws_hub
            .close_user_with_code(event.user_id, code, "session revoked")
            .await
    } else {
        ws_hub
            .close_session_with_code(event.sid, code, "session revoked")
            .await
    };
    (code, closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closes_sockets_even_when_tombstone_write_fails() {
        let redis = deadpool_redis::Config::from_url("redis://127.0.0.1:1/")
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .expect("build failing redis pool");
        let hub = WsHub::new();
        let user_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let (close_tx, close_rx) = tokio::sync::watch::channel(None);
        let (_conn, _rx) = hub
            .add_connection_with_close(user_id, "u".to_string(), Some(sid), close_tx)
            .await;

        apply_event_with_retries(
            &redis,
            SessionRevoked {
                sid,
                user_id,
                reason: Some("logout".to_string()),
                current_version: None,
                tombstone_ttl_secs: None,
            },
            &hub,
        )
        .await;

        let code = close_rx.borrow().as_ref().map(|signal| signal.code);
        assert_eq!(
            Some(4001),
            code,
            "eviction failure must not block the close"
        );
    }

    /// The authoritative close must be signalled before eviction is attempted.
    ///
    /// The stand-in Redis accepts one TCP connection and never answers, so the
    /// first `mark_revoked` attempt blocks instead of failing fast. Under the
    /// old ordering the close could not be signalled at all while Redis hung;
    /// with the close first it arrives immediately. The wait is deliberately
    /// generous so scheduler contention cannot turn this into a flake, and the
    /// pre-fix ordering still fails it regardless of load. Once the stand-in is
    /// stopped the remaining attempts fail fast, and awaiting the task proves
    /// the applier finishes (including its second sweep) after the close. The
    /// exact number of retry attempts is not asserted here; the ordering is what
    /// this test pins.
    #[tokio::test]
    async fn closes_sockets_while_eviction_is_blocked() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stand-in redis listener");
        let redis_addr = listener.local_addr().expect("read stand-in redis address");

        // Accept the first connection and hold it open without replying.
        let hanging_server = tokio::spawn(async move {
            if let Ok((socket, _peer)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(60)).await;
                drop(socket);
            }
        });

        let redis = deadpool_redis::Config::from_url(format!("redis://{redis_addr}/"))
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .expect("build hanging redis pool");
        let hub = Arc::new(WsHub::new());
        let user_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let (close_tx, mut close_rx) = tokio::sync::watch::channel(None);
        let (_conn, _rx) = hub
            .add_connection_with_close(user_id, "u".to_string(), Some(sid), close_tx)
            .await;

        let task = tokio::spawn({
            let hub = Arc::clone(&hub);
            async move {
                apply_event_with_retries(
                    &redis,
                    SessionRevoked {
                        sid,
                        user_id,
                        reason: Some("logout".to_string()),
                        current_version: None,
                        tombstone_ttl_secs: None,
                    },
                    &hub,
                )
                .await;
            }
        });

        tokio::time::timeout(Duration::from_secs(5), close_rx.changed())
            .await
            .expect("close must be signalled while eviction is still blocked")
            .expect("close channel must stay open until the event is applied");

        let signal = close_rx
            .borrow()
            .clone()
            .expect("close signal must be delivered");
        assert_eq!(4001, signal.code, "logout closes only the session");

        // Stop hanging: the blocked attempt fails and the retry schedule runs.
        hanging_server.abort();
        tokio::time::timeout(Duration::from_secs(15), task)
            .await
            .expect("eviction retries must complete once Redis stops hanging")
            .expect("revocation applier task must finish");
    }

    /// A socket that registers while eviction is still blocked must be closed
    /// too. The first sweep closes every socket present when the event arrives;
    /// the session can then be re-presented before eviction completes, and the
    /// second sweep closes it at the end of the retries instead of letting it
    /// survive to the 5-minute revalidation backstop.
    #[tokio::test]
    async fn closes_sockets_registered_during_eviction_retries() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stand-in redis listener");
        let redis_addr = listener.local_addr().expect("read stand-in redis address");

        // Accept the first connection and hold it open without replying, so
        // eviction stays blocked while the late socket registers. This pins the
        // interleaving instead of relying on the retry window's wall-clock size.
        let hanging_server = tokio::spawn(async move {
            if let Ok((socket, _peer)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(60)).await;
                drop(socket);
            }
        });

        let redis = deadpool_redis::Config::from_url(format!("redis://{redis_addr}/"))
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .expect("build hanging redis pool");
        let hub = Arc::new(WsHub::new());
        let user_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let event = SessionRevoked {
            sid,
            user_id,
            reason: Some("logout".to_string()),
            current_version: None,
            tombstone_ttl_secs: None,
        };

        let (first_tx, mut first_rx) = tokio::sync::watch::channel(None);
        let _first = hub
            .add_connection_with_close(user_id, "u1".to_string(), Some(sid), first_tx)
            .await;

        let task = tokio::spawn({
            let hub = Arc::clone(&hub);
            let event = event.clone();
            async move { apply_event_with_retries(&redis, event, &hub).await }
        });

        tokio::time::timeout(Duration::from_secs(5), first_rx.changed())
            .await
            .expect("the first sweep must close the socket present at event time")
            .expect("close channel must stay open until the event is applied");

        // Eviction is still blocked here, so this registration is guaranteed to
        // land between the first sweep and the final one.
        let (late_tx, late_rx) = tokio::sync::watch::channel(None);
        let _late = hub
            .add_connection_with_close(user_id, "u2".to_string(), Some(sid), late_tx)
            .await;

        // Stop hanging: the blocked attempt fails and the retries complete.
        hanging_server.abort();
        tokio::time::timeout(Duration::from_secs(15), task)
            .await
            .expect("the revocation applier must finish after its retries")
            .expect("the revocation applier task must not panic");

        let signal = late_rx
            .borrow()
            .clone()
            .expect("the second sweep must close a socket admitted during retries");
        assert_eq!(4001, signal.code, "logout closes only the session");
    }

    #[test]
    fn tombstone_ttl_floors_at_one_day() {
        for hours in [0, 1, 24] {
            assert_eq!(
                REVOCATION_TOMBSTONE_TTL_SECS,
                tombstone_ttl_secs(hours),
                "a {hours}h JWT must not shorten the one-day floor"
            );
        }
    }

    #[test]
    fn tombstone_ttl_follows_longer_jwt_lifetimes() {
        assert_eq!(172_800, tombstone_ttl_secs(48));
        assert_eq!(604_800, tombstone_ttl_secs(168));
    }

    #[test]
    fn tombstone_ttl_saturates() {
        assert_eq!(u64::MAX, tombstone_ttl_secs(u64::MAX));
    }

    /// A node that has not been upgraded publishes no `tombstone_ttl_secs`.
    /// Subscribers must keep the historic floor for it rather than failing to
    /// deserialize the event.
    #[test]
    fn legacy_event_without_ttl_deserializes() {
        let legacy = serde_json::json!({
            "sid": Uuid::nil(),
            "user_id": Uuid::nil(),
            "reason": "logout",
            "current_version": 7,
        });
        let event: SessionRevoked =
            serde_json::from_value(legacy).expect("legacy event must deserialize");
        assert_eq!(None, event.tombstone_ttl_secs);

        let with_ttl = serde_json::json!({
            "sid": Uuid::nil(),
            "user_id": Uuid::nil(),
            "reason": "logout",
            "current_version": 7,
            "tombstone_ttl_secs": 172_800,
        });
        let event: SessionRevoked =
            serde_json::from_value(with_ttl).expect("current event must deserialize");
        assert_eq!(Some(172_800), event.tombstone_ttl_secs);
    }
}
