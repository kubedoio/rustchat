//! E3-T5: durable replay retention/cap backstop against a migrated database.

use rustchat::config::RealtimeReplayConfig;
use rustchat::jobs::realtime_replay_retention::run_realtime_replay_retention;
use rustchat::realtime::{FlushEvent, FlushGroup, RealtimeReplayStore};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app, TestApp};

mod common;

fn config(max_events_per_connection: i64) -> RealtimeReplayConfig {
    RealtimeReplayConfig {
        enabled: true,
        max_events_per_connection,
        ..RealtimeReplayConfig::default()
    }
}

fn store(app: &TestApp) -> RealtimeReplayStore {
    RealtimeReplayStore::new(app.db_pool.clone(), chrono::Duration::hours(24))
}

async fn seed(
    app: &TestApp,
    connection_id: Uuid,
    user_id: Uuid,
    seqs: impl IntoIterator<Item = i64>,
) {
    let seqs: Vec<i64> = seqs.into_iter().collect();
    let assigned = seqs.iter().copied().max().unwrap_or(0);
    let group = FlushGroup {
        connection_id,
        user_id,
        node_id: Some("node-test".to_string()),
        assigned_seq: assigned,
        events: seqs
            .into_iter()
            .map(|seq| FlushEvent {
                seq,
                event: "posted".to_string(),
                payload: json!({ "seq": seq }),
            })
            .collect(),
    };
    store(app)
        .flush_connection(&group)
        .await
        .expect("seed durable replay state");
}

async fn seqs(app: &TestApp, connection_id: Uuid) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT seq FROM realtime_connection_events WHERE connection_id = $1 ORDER BY seq",
    )
    .bind(connection_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read stored seqs")
}

async fn session_exists(app: &TestApp, connection_id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM realtime_connection_sessions WHERE connection_id = $1)",
    )
    .bind(connection_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("check session")
}

#[tokio::test]
async fn retention_deletes_expired_sessions_and_trims_over_cap_connections() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t5-retention-user").await;
    let replay_store = store(&app);

    let active_id = Uuid::new_v4();
    seed(&app, active_id, user.id, 1..=10).await;

    let expired_id = Uuid::new_v4();
    seed(&app, expired_id, user.id, 1..=3).await;
    sqlx::query(
        "UPDATE realtime_connection_sessions \
         SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(expired_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    let stats = run_realtime_replay_retention(&replay_store, &config(4), &CancellationToken::new())
        .await
        .expect("run retention");

    assert_eq!(stats.expired_sessions, 1);
    assert_eq!(stats.trimmed_connections, 1);
    assert_eq!(stats.trimmed_events, 6);
    assert!(stats.batches >= 2);

    // Expired session and its events are gone.
    assert!(!session_exists(&app, expired_id).await);
    assert!(seqs(&app, expired_id).await.is_empty());

    // Active connection keeps exactly the newest cap rows, prefix-only.
    assert_eq!(seqs(&app, active_id).await, vec![7, 8, 9, 10]);
    assert!(session_exists(&app, active_id).await);

    // A second pass has nothing left to do.
    let second =
        run_realtime_replay_retention(&replay_store, &config(4), &CancellationToken::new())
            .await
            .expect("run retention again");
    assert_eq!(second, Default::default());
}

#[tokio::test]
async fn retention_stops_before_touching_state_when_cancelled() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t5-cancel-user").await;
    let connection_id = Uuid::new_v4();
    seed(&app, connection_id, user.id, 1..=10).await;

    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let stats = run_realtime_replay_retention(&store(&app), &config(4), &shutdown)
        .await
        .expect("run cancelled retention");

    assert_eq!(stats, Default::default());
    assert_eq!(
        seqs(&app, connection_id).await,
        (1..=10).collect::<Vec<_>>()
    );
}
