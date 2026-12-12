//! E3-T3: durable writer floor lifecycle against a migrated database.

use std::time::Duration;

use rustchat::config::RealtimeReplayConfig;
use rustchat::realtime::RealtimeReplayWriter;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app, TestApp};

mod common;

fn writer_config() -> RealtimeReplayConfig {
    RealtimeReplayConfig {
        enabled: true,
        flush_interval_ms: 25,
        ..RealtimeReplayConfig::default()
    }
}

async fn wait_for_floor_reap(writer: &RealtimeReplayWriter, connection_id: Uuid) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while writer.assigned_floor(connection_id).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "writer floor was not reaped after a successful flush"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn session_assigned_seq(app: &TestApp, connection_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT assigned_seq FROM realtime_connection_sessions WHERE connection_id = $1",
    )
    .bind(connection_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("read durable session")
}

#[tokio::test]
async fn abandoned_dirty_floor_persists_its_head_then_is_reaped() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-writer-floor-user").await;
    let writer = RealtimeReplayWriter::spawn(
        app.db_pool.clone(),
        writer_config(),
        Some("node-test".to_string()),
        CancellationToken::new(),
    );

    let connection_id = Uuid::new_v4();
    writer.enqueue(
        connection_id,
        user.id,
        1,
        "posted".to_string(),
        json!({ "seq": 1 }),
    );
    assert_eq!(writer.assigned_floor(connection_id), Some(1));

    // The state is gone while the floor is still dirty. The writer must keep
    // the floor long enough for the assigned head to reach durable state, then
    // reap it instead of leaking an entry forever.
    writer.forget_connection(connection_id);
    assert_eq!(
        writer.assigned_floor(connection_id),
        Some(1),
        "a dirty floor must survive forget_connection"
    );

    wait_for_floor_reap(&writer, connection_id).await;
    assert_eq!(session_assigned_seq(&app, connection_id).await, 1);

    let stored: Vec<i64> = sqlx::query_scalar(
        "SELECT seq FROM realtime_connection_events WHERE connection_id = $1 ORDER BY seq",
    )
    .bind(connection_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read stored events");
    assert_eq!(stored, vec![1]);
}
