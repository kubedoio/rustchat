//! E3-T1: durable realtime replay repository against a migrated database.
//!
//! `spawn_app` creates a fresh database and runs every migration, so these
//! tests also prove `20261211000001_realtime_replay_outbox.sql` applies from
//! empty. The writer/resume paths are later slices; this suite asserts the
//! storage contract they depend on.

use chrono::Duration;
use rustchat::realtime::{FlushEvent, FlushGroup, FlushResult, RealtimeReplayStore, SessionLookup};
use serde_json::json;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app};

mod common;

fn retention() -> Duration {
    Duration::hours(24)
}

fn flush_group(
    connection_id: Uuid,
    user_id: Uuid,
    assigned_seq: i64,
    seqs: Vec<i64>,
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

async fn event_seqs(app: &common::TestApp, connection_id: Uuid) -> Vec<i64> {
    sqlx::query_scalar(
        r#"
        SELECT seq FROM realtime_connection_events
        WHERE connection_id = $1
        ORDER BY seq ASC
        "#,
    )
    .bind(connection_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("read persisted event seqs")
}

#[tokio::test]
async fn upsert_and_load_session_classifies_active_and_expired() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-session-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let connection_id = Uuid::new_v4();

    store
        .upsert_session(connection_id, user.id, Some("node-a"), 0)
        .await
        .expect("upsert session");

    let SessionLookup::Active(session) = store
        .load_session(connection_id)
        .await
        .expect("load active session")
    else {
        panic!("expected an active session");
    };
    assert_eq!(session.connection_id, connection_id);
    assert_eq!(session.user_id, user.id);
    assert_eq!(session.node_id.as_deref(), Some("node-a"));
    assert_eq!(session.assigned_seq, 0);
    assert_eq!(session.durable_seq, 0);
    assert_eq!(session.gap_floor, 0);
    assert!(session.expires_at > chrono::Utc::now());

    // Raising the assigned floor works; a lower value never reduces it.
    store
        .upsert_session(connection_id, user.id, None, 7)
        .await
        .expect("raise assigned floor");
    store
        .upsert_session(connection_id, user.id, None, 3)
        .await
        .expect("lower assigned floor is clamped");
    let SessionLookup::Active(session) = store
        .load_session(connection_id)
        .await
        .expect("reload session")
    else {
        panic!("expected an active session");
    };
    assert_eq!(session.assigned_seq, 7);
    assert_eq!(
        session.node_id.as_deref(),
        Some("node-a"),
        "a later upsert without node_id keeps the owning node"
    );

    assert!(matches!(
        store
            .load_session(Uuid::new_v4())
            .await
            .expect("load missing session"),
        SessionLookup::Missing
    ));

    sqlx::query(
        "UPDATE realtime_connection_sessions \
         SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(connection_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    assert!(matches!(
        store
            .load_session(connection_id)
            .await
            .expect("load expired session"),
        SessionLookup::Expired
    ));
}

#[tokio::test]
async fn flush_persists_events_and_duplicate_flush_is_idempotent() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-flush-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let connection_id = Uuid::new_v4();

    let first = store
        .flush_connection(&flush_group(connection_id, user.id, 3, vec![1, 2, 3]))
        .await
        .expect("first flush");
    assert_eq!(
        first,
        FlushResult {
            persisted: 3,
            durable_seq: 3,
            gap_floor: 0,
        }
    );

    let duplicate = store
        .flush_connection(&flush_group(connection_id, user.id, 3, vec![1, 2, 3]))
        .await
        .expect("duplicate flush");
    assert_eq!(
        duplicate,
        FlushResult {
            persisted: 0,
            durable_seq: 3,
            gap_floor: 0,
        }
    );
    assert_eq!(vec![1, 2, 3], event_seqs(&app, connection_id).await);

    // A dropped/unflushed tail raises assigned_seq but cannot raise durable_seq.
    let tail = store
        .flush_connection(&flush_group(connection_id, user.id, 5, vec![1, 2, 3]))
        .await
        .expect("flush with unflushed tail");
    assert_eq!(
        tail,
        FlushResult {
            persisted: 0,
            durable_seq: 3,
            gap_floor: 0,
        }
    );

    let SessionLookup::Active(session) = store
        .load_session(connection_id)
        .await
        .expect("load flushed session")
    else {
        panic!("expected an active session");
    };
    assert_eq!(session.assigned_seq, 5);
    assert_eq!(session.durable_seq, 3);
    assert_eq!(session.gap_floor, 0);
    assert_eq!(3, event_seqs(&app, connection_id).await.len());
}

#[tokio::test]
async fn backpressure_gap_keeps_durable_behind_and_old_rows_readable() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-gap-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let connection_id = Uuid::new_v4();

    store
        .flush_connection(&flush_group(connection_id, user.id, 10, (1..=10).collect()))
        .await
        .expect("flush contiguous prefix");

    // ADR-009 example: 11-64 were dropped by backpressure, 65-128 persisted.
    let gapped = store
        .flush_connection(&flush_group(
            connection_id,
            user.id,
            128,
            (65..=128).collect(),
        ))
        .await
        .expect("flush gapped tail");
    assert_eq!(
        gapped,
        FlushResult {
            persisted: 64,
            durable_seq: 10,
            gap_floor: 65,
        }
    );

    let SessionLookup::Active(session) = store
        .load_session(connection_id)
        .await
        .expect("load gapped session")
    else {
        panic!("expected an active session");
    };
    assert_eq!(session.assigned_seq, 128);
    assert_eq!(session.durable_seq, 10, "durable never crosses the hole");
    assert_eq!(session.gap_floor, 65);

    let rows = store
        .load_replay_rows(connection_id, 10, 1000)
        .await
        .expect("load replay rows");
    assert_eq!(
        (65..=128).collect::<Vec<_>>(),
        rows.events
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>()
    );
    assert_eq!(rows.min_seq, Some(1), "pre-gap rows are still present");
    assert_eq!(rows.events.first().unwrap().payload, json!({ "seq": 65 }));
}

#[tokio::test]
async fn trim_connection_events_deletes_oldest_first() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-trim-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let connection_id = Uuid::new_v4();

    store
        .flush_connection(&flush_group(connection_id, user.id, 10, (1..=10).collect()))
        .await
        .expect("flush ten events");

    let deleted = store
        .trim_connection_events(connection_id, 4)
        .await
        .expect("trim to newest four");
    assert_eq!(deleted, 6);
    assert_eq!(
        (7..=10).collect::<Vec<_>>(),
        event_seqs(&app, connection_id).await
    );

    let deleted = store
        .trim_connection_events(connection_id, 4)
        .await
        .expect("trim below the cap is a no-op");
    assert_eq!(deleted, 0);

    let deleted = store
        .trim_connection_events(connection_id, 0)
        .await
        .expect("trim to zero");
    assert_eq!(deleted, 4);
    assert!(event_seqs(&app, connection_id).await.is_empty());

    let rows = store
        .load_replay_rows(connection_id, 0, 100)
        .await
        .expect("load empty replay");
    assert!(rows.events.is_empty());
    assert_eq!(rows.min_seq, None);
}

#[tokio::test]
async fn trim_connection_events_with_holes_keeps_exact_cap() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-trim-hole-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let connection_id = Uuid::new_v4();

    // 40 events below a backpressure hole, then a long run above it. A
    // numeric cutoff (max_seq - cap) would delete 41 rows; the cap must retain
    // exactly the newest 128 replayable rows instead.
    let mut seqs: Vec<i64> = (1..=50).collect();
    seqs.extend(60..=177);
    store
        .flush_connection(&flush_group(connection_id, user.id, 177, seqs))
        .await
        .expect("flush events with a hole");

    let deleted = store
        .trim_connection_events(connection_id, 128)
        .await
        .expect("trim to cap across a hole");
    assert_eq!(deleted, 40);

    let remaining = event_seqs(&app, connection_id).await;
    assert_eq!(remaining.len(), 128);
    assert_eq!(remaining.first(), Some(&41));
    assert_eq!(remaining.last(), Some(&177));
}

#[tokio::test]
async fn delete_expired_sessions_cascades_events() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t1-expiry-user").await;
    let store = RealtimeReplayStore::new(app.db_pool.clone(), retention());
    let active_id = Uuid::new_v4();
    let expired_id = Uuid::new_v4();

    for connection_id in [active_id, expired_id] {
        store
            .flush_connection(&flush_group(connection_id, user.id, 3, vec![1, 2, 3]))
            .await
            .expect("flush session events");
    }

    sqlx::query(
        "UPDATE realtime_connection_sessions \
         SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(expired_id)
    .execute(&app.db_pool)
    .await
    .expect("expire one session");

    let deleted = store
        .delete_expired_sessions(10)
        .await
        .expect("delete expired sessions");
    assert_eq!(deleted, 1);
    assert!(event_seqs(&app, expired_id).await.is_empty());
    assert!(matches!(
        store
            .load_session(expired_id)
            .await
            .expect("load deleted session"),
        SessionLookup::Missing
    ));

    assert!(matches!(
        store
            .load_session(active_id)
            .await
            .expect("load live session"),
        SessionLookup::Active(_)
    ));
    assert_eq!(3, event_seqs(&app, active_id).await.len());

    assert_eq!(
        0,
        store
            .delete_expired_sessions(10)
            .await
            .expect("second expiry sweep is empty")
    );
}
