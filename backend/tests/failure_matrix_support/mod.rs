//! Shared helpers for the E3-T7a realtime failure-injection matrix.
//!
//! Kept out of the test file so the matrix stays readable. Every helper is
//! deterministic: eventual state is reached by a bounded condition loop, not a
//! fixed sleep.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use futures_util::StreamExt;
use rustchat::config::RealtimeReplayConfig;
use rustchat::realtime::{
    ConnectionStore, EventType, FlushEvent, FlushGroup, RealtimeReplayStore, RealtimeReplayWriter,
    ReplayContext, WsBroadcast, WsEnvelope,
};
use rustchat::telemetry::metrics::{REALTIME_REPLAY_DROPPED_TAIL, WS_DROPPED_MESSAGES_TOTAL};
use serde_json::{json, Value};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{TestApp, WsStream};

pub const POLL: Duration = Duration::from_millis(10);
pub const EVENTUAL: Duration = Duration::from_secs(5);
pub const RECONNECT_EVENTUAL: Duration = Duration::from_secs(20);

pub fn replay_config() -> RealtimeReplayConfig {
    RealtimeReplayConfig {
        enabled: true,
        // Durable work is driven explicitly by each test.
        flush_interval_ms: 3_600_000,
        ..RealtimeReplayConfig::default()
    }
}

pub fn flush_group(
    connection_id: Uuid,
    user_id: Uuid,
    assigned_seq: i64,
    seqs: impl IntoIterator<Item = i64>,
) -> FlushGroup {
    FlushGroup {
        connection_id,
        user_id,
        node_id: Some("node-test".to_string()),
        assigned_seq,
        events: seqs
            .into_iter()
            .map(|seq| FlushEvent {
                seq,
                event: "posted".to_string(),
                payload: json!({ "seq": seq }),
            })
            .collect(),
    }
}

pub fn durable_store(app: &TestApp) -> RealtimeReplayStore {
    RealtimeReplayStore::new(app.db_pool.clone(), ChronoDuration::hours(24))
}

pub fn replay_store(
    app: &TestApp,
    writer: Option<Arc<RealtimeReplayWriter>>,
) -> Arc<ConnectionStore> {
    ConnectionStore::with_replay(
        CancellationToken::new(),
        Some(ReplayContext {
            pool: app.db_pool.clone(),
            config: replay_config(),
            writer,
        }),
    )
}

pub async fn persisted_seqs(app: &TestApp, connection_id: Uuid) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT seq FROM realtime_connection_events WHERE connection_id = $1 ORDER BY seq ASC",
    )
    .bind(connection_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read persisted event seqs")
}

pub async fn durable_watermarks(app: &TestApp, connection_id: Uuid) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT assigned_seq, durable_seq, gap_floor \
         FROM realtime_connection_sessions WHERE connection_id = $1",
    )
    .bind(connection_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("read durable watermarks")
}

/// Transaction id currently owning the session row.
///
/// Every durable flush runs in its own transaction and updates the session, so
/// a changed `xmin` proves a later flush committed even when the flush was a
/// duplicate insert that left every visible column unchanged.
pub async fn session_xmin(app: &TestApp, connection_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT xmin::text::bigint \
         FROM realtime_connection_sessions WHERE connection_id = $1",
    )
    .bind(connection_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("read session xmin")
}

/// Wait until a flush transaction newer than `previous_xmin` has committed.
pub async fn wait_for_session_flush(app: &TestApp, connection_id: Uuid, previous_xmin: i64) {
    timeout(EVENTUAL, async {
        loop {
            if session_xmin(app, connection_id).await != previous_xmin {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for a new flush transaction"));
}

/// Assert the contract invariant for a replay that raced a compaction.
///
/// Either the outcome is a contiguous replay that starts exactly after the
/// requested sequence, or it is an explicit `durable_gap_truncated` resync with
/// no partial rows. An interior hole is never acceptable.
pub fn assert_contiguous_or_resync(
    outcome: &rustchat::realtime::ResumeOutcome,
    after_seq: i64,
    total: i64,
    retained_min: i64,
) {
    let missed: Vec<i64> = outcome.missed.iter().map(|message| message.seq).collect();
    if outcome.is_resumed {
        assert_eq!(
            outcome.source,
            rustchat::realtime::ResumeSource::Durable,
            "a resumed stream must come from durable rows"
        );
        assert!(
            outcome.resync.is_none(),
            "a resumed stream must not also carry a resync notice"
        );
        let expected: Vec<i64> = ((after_seq + 1)..=total).collect();
        assert_eq!(
            missed, expected,
            "a resumed replay must be contiguous from requested+1 with no interior hole"
        );
    } else {
        assert!(
            missed.is_empty(),
            "a resync must not carry a partial prefix as if it were the tail"
        );
        let resync = outcome
            .resync
            .as_ref()
            .expect("a non-resumed replay must carry an explicit resync notice");
        assert_eq!(
            resync.reason, "durable_gap_truncated",
            "compaction that removed needed rows must resync as durable_gap_truncated"
        );
        assert!(
            after_seq.saturating_add(1) < retained_min,
            "only a request below the retained prefix may resync"
        );
    }
}

/// Poll a synchronous condition within a hard deadline.
pub async fn wait_until(label: &str, wait: Duration, mut condition: impl FnMut() -> bool) {
    timeout(wait, async {
        loop {
            if condition() {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
}

pub async fn wait_for_durable_seq(app: &TestApp, connection_id: Uuid, expected: i64) {
    timeout(EVENTUAL, async {
        loop {
            let durable: Option<i64> = sqlx::query_scalar(
                "SELECT durable_seq FROM realtime_connection_sessions WHERE connection_id = $1",
            )
            .bind(connection_id)
            .fetch_optional(&app.db_pool)
            .await
            .expect("poll durable watermark");

            if durable.unwrap_or(0) >= expected {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for durable_seq >= {expected}"));
}

pub fn hub_event_count() -> u64 {
    rustchat::telemetry::metrics::WS_MESSAGES_TOTAL
        .with_label_values(&["sent", "hub_event"])
        .get()
}

pub fn dropped_count(reason: &str) -> u64 {
    WS_DROPPED_MESSAGES_TOTAL.with_label_values(&[reason]).get()
}

pub fn dropped_tail_total() -> u64 {
    REALTIME_REPLAY_DROPPED_TAIL.get()
}

pub fn personal_event(user_id: Uuid, probe: Uuid) -> WsEnvelope {
    WsEnvelope::event(EventType::Error, json!({ "probe": probe }), None).with_broadcast(
        WsBroadcast {
            channel_id: None,
            team_id: None,
            user_id: Some(user_id),
            exclude_user_id: None,
            user_ids: None,
        },
    )
}

pub async fn recv_json(ws: &mut WsStream, deadline: Instant) -> Value {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            left > Duration::ZERO,
            "timed out waiting for websocket frame"
        );
        let message = timeout(left, ws.next())
            .await
            .expect("timed out waiting for websocket frame")
            .expect("websocket closed unexpectedly")
            .expect("websocket frame should be valid");

        if let WsMessage::Text(text) = message {
            return serde_json::from_str(&text).expect("frame should be valid JSON");
        }
    }
}

pub async fn register_and_login(app: &TestApp, username: &str) -> (String, Uuid) {
    let suffix = Uuid::new_v4();
    let username = format!("{username}-{suffix}");
    let email = format!("{username}@example.test");
    let org_id = Uuid::new_v4();

    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("{username}-org"))
        .execute(&app.db_pool)
        .await
        .expect("create test organization");

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request failed")
        .error_for_status()
        .expect("register should succeed");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!",
        }))
        .send()
        .await
        .expect("login request failed")
        .error_for_status()
        .expect("login should succeed");

    let token = login
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("token header missing")
        .to_string();

    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered user id");

    (token, user_id)
}

#[cfg(debug_assertions)]
pub async fn assert_cluster_delivery(
    rx: &mut tokio::sync::broadcast::Receiver<String>,
    probe: Uuid,
) {
    let frame = timeout(EVENTUAL, rx.recv())
        .await
        .expect("cluster broadcast was not delivered")
        .expect("local broadcast receiver closed");
    let parsed: Value = serde_json::from_str(&frame).expect("cluster frame should be JSON");
    assert_eq!(parsed["event"], "error");
    assert_eq!(parsed["data"]["probe"], json!(probe));
}
