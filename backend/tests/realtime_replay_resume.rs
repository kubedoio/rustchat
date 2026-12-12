//! E3-T3: durable fallback and resume against a migrated database.
//!
//! These tests construct a `ConnectionStore::with_replay` directly (rather than
//! through the feature-flagged bootstrap) so they can control the durable
//! writer: `writer: None` keeps everything flushed synchronously by the test,
//! and a long `flush_interval_ms` keeps the writer-shadow test from flushing
//! in the background.

use std::sync::Arc;

use chrono::Duration;
use rustchat::config::RealtimeReplayConfig;
use rustchat::realtime::{
    ConnectionStore, FlushEvent, FlushGroup, RealtimeReplayStore, RealtimeReplayWriter,
    ReplayContext, ResumeSource,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app, TestApp};

mod common;

fn replay_config() -> RealtimeReplayConfig {
    RealtimeReplayConfig {
        enabled: true,
        // An hour: nothing flushes in the background during a test.
        flush_interval_ms: 3_600_000,
        ..RealtimeReplayConfig::default()
    }
}

fn replay_store(app: &TestApp, writer: Option<Arc<RealtimeReplayWriter>>) -> Arc<ConnectionStore> {
    replay_store_with_config(app, writer, replay_config())
}

fn replay_store_with_config(
    app: &TestApp,
    writer: Option<Arc<RealtimeReplayWriter>>,
    config: RealtimeReplayConfig,
) -> Arc<ConnectionStore> {
    ConnectionStore::with_replay(
        CancellationToken::new(),
        Some(ReplayContext {
            pool: app.db_pool.clone(),
            config,
            writer,
        }),
    )
}

/// A pool that fails every query, used to keep the writer's queue unflushed so
/// a test can observe the process-local assigned floor deterministically.
fn unreachable_pool() -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/rustchat")
        .expect("build lazy test pool")
}

fn durable_store(app: &TestApp) -> RealtimeReplayStore {
    RealtimeReplayStore::new(app.db_pool.clone(), Duration::hours(24))
}

async fn seed_session(
    app: &TestApp,
    connection_id: Uuid,
    user_id: Uuid,
    assigned_seq: i64,
    seqs: impl IntoIterator<Item = i64>,
) {
    let group = FlushGroup {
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
    };
    durable_store(app)
        .flush_connection(&group)
        .await
        .expect("seed durable replay session");
}

async fn persisted_seqs(app: &TestApp, connection_id: Uuid) -> Vec<i64> {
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
async fn durable_exact_replay_keeps_connection_id_and_seeds_above_assigned() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-exact-user").await;
    let connection_id = Uuid::new_v4();
    let connection_id_str = connection_id.to_string();

    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id_str.clone()), user.id, Some(3))
        .await;

    assert!(outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Durable);
    assert!(outcome.resync.is_none());
    assert_eq!(outcome.state.connection_id, connection_id_str);
    assert_eq!(
        outcome.missed.iter().map(|msg| msg.seq).collect::<Vec<_>>(),
        vec![4, 5]
    );
    assert_eq!(outcome.missed[0].message, json!({ "seq": 4 }));

    // Seeding is max(assigned, requested) + 1.
    assert_eq!(
        store.queue_message(&connection_id_str, json!({ "event": "posted" })),
        Some(6)
    );
    assert_eq!(
        persisted_seqs(&app, connection_id).await,
        vec![1, 2, 3, 4, 5]
    );
}

#[tokio::test]
async fn restart_at_the_assigned_head_replays_nothing_and_seeds_the_next_seq() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t6-head-user").await;
    let connection_id = Uuid::new_v4();
    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    // A new store simulates a process restart: no in-memory state survives.
    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(5))
        .await;

    assert!(outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Durable);
    assert!(outcome.missed.is_empty());
    assert_eq!(
        store.queue_message(&connection_id.to_string(), json!({ "event": "posted" })),
        Some(6)
    );
}

#[tokio::test]
async fn replayed_rows_are_not_rebuffered_so_repeat_reconnects_use_durable() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t6-repeat-user").await;
    let connection_id = Uuid::new_v4();
    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    let store = replay_store(&app, None);
    let first = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(3))
        .await;
    assert_eq!(first.source, ResumeSource::Durable);
    assert_eq!(
        first.missed.iter().map(|msg| msg.seq).collect::<Vec<_>>(),
        vec![4, 5]
    );

    // Replayed rows are deliberately not re-buffered. A quick second reconnect
    // must fall back to durable again rather than returning a partial memory
    // replay or resyncing.
    let second = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(3))
        .await;
    assert!(second.is_resumed);
    assert_eq!(second.source, ResumeSource::Durable);
    assert!(second.resync.is_none());
    assert_eq!(
        second.missed.iter().map(|msg| msg.seq).collect::<Vec<_>>(),
        vec![4, 5]
    );
}

#[tokio::test]
async fn seeding_never_reuses_a_persisted_sequence() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-seed-user").await;
    let store = replay_store(&app, None);

    // requested == assigned: seed above the persisted head.
    let equal_id = Uuid::new_v4();
    seed_session(&app, equal_id, user.id, 5, 1..=5).await;
    let equal = store
        .resume_or_create(Some(equal_id.to_string()), user.id, Some(5))
        .await;
    assert_eq!(equal.source, ResumeSource::Durable);
    assert!(equal.missed.is_empty());
    assert_eq!(
        store.queue_message(&equal_id.to_string(), json!({ "event": "posted" })),
        Some(6)
    );

    // requested far behind: still seeded above assigned, never at requested.
    let behind_id = Uuid::new_v4();
    seed_session(&app, behind_id, user.id, 5, 1..=5).await;
    let behind = store
        .resume_or_create(Some(behind_id.to_string()), user.id, Some(1))
        .await;
    assert_eq!(behind.source, ResumeSource::Durable);
    assert_eq!(
        behind.missed.iter().map(|msg| msg.seq).collect::<Vec<_>>(),
        vec![2, 3, 4, 5]
    );
    let next = store
        .queue_message(&behind_id.to_string(), json!({ "event": "posted" }))
        .expect("resumed connection accepts messages");
    assert_eq!(next, 6);
    assert!(
        !persisted_seqs(&app, behind_id).await.contains(&next),
        "a new event may never reuse a persisted seq"
    );
}

#[tokio::test]
async fn requested_above_assigned_resyncs_durable_watermark_behind() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-ahead-user").await;
    let connection_id = Uuid::new_v4();
    let requested_id = connection_id.to_string();

    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(requested_id.clone()), user.id, Some(9))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    assert_ne!(outcome.state.connection_id, requested_id);

    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(resync.last_seq, Some(5));
    assert_eq!(resync.connection_id, outcome.state.connection_id);
}

#[tokio::test]
async fn lost_durable_tail_resyncs_durable_watermark_behind() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-tail-user").await;
    let connection_id = Uuid::new_v4();

    // assigned 5 but only 1..=3 actually persisted; 4-5 were the lost tail.
    seed_session(&app, connection_id, user.id, 5, 1..=3).await;

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(5))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(resync.last_seq, Some(3));
}

#[tokio::test]
async fn compaction_gap_resyncs_and_never_replays_rows_above_the_hole() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-gap-user").await;
    let connection_id = Uuid::new_v4();

    seed_session(&app, connection_id, user.id, 10, 1..=10).await;
    let trimmed = durable_store(&app)
        .trim_connection_events(connection_id, 5)
        .await
        .expect("trim the oldest half");
    assert_eq!(trimmed, 5);
    assert_eq!(
        persisted_seqs(&app, connection_id).await,
        vec![6, 7, 8, 9, 10]
    );

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(3))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(
        outcome.missed.is_empty(),
        "rows above the hole must never be spliced onto the prefix"
    );
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_gap_truncated");
    assert_eq!(resync.last_seq, Some(10));
}

#[tokio::test]
async fn expired_session_resyncs_session_expired() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-expired-user").await;
    let connection_id = Uuid::new_v4();

    seed_session(&app, connection_id, user.id, 3, 1..=3).await;
    sqlx::query(
        "UPDATE realtime_connection_sessions \
         SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(connection_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(1))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "session_expired");
    assert_eq!(resync.last_seq, None);
}

#[tokio::test]
async fn durable_user_mismatch_is_a_fresh_stream_without_replay() {
    let app = spawn_app().await;
    let owner = create_test_user(&app.db_pool, "e3t3-owner-user").await;
    let attacker = create_test_user(&app.db_pool, "e3t3-attacker-user").await;
    let connection_id = Uuid::new_v4();
    let owner_connection_id = connection_id.to_string();

    seed_session(&app, connection_id, owner.id, 3, 1..=3).await;

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(owner_connection_id.clone()), attacker.id, Some(1))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    assert!(
        outcome.resync.is_none(),
        "the hijack guard uses a new connection id as the reset signal"
    );
    assert_ne!(outcome.state.connection_id, owner_connection_id);

    // The owner's durable session is untouched.
    let rows = durable_store(&app)
        .load_replay_rows(connection_id, 0, 100)
        .await
        .expect("owner rows remain");
    assert_eq!(rows.events.len(), 3);
}

// The memory-gap -> durable-fallback branch is exercised by the pure
// `replay_gap` unit tests plus the durable tests above. This asserts the
// prominent memory path still replays exactly and reports Memory.
#[tokio::test]
async fn contiguous_memory_resume_replays_exactly() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-memory-user").await;
    let store = replay_store(&app, None);

    let created = store.resume_or_create(None, user.id, None).await;
    let connection_id = created.state.connection_id.clone();
    assert_eq!(created.source, ResumeSource::Fresh);
    for seq in 1..=3 {
        assert_eq!(
            store.queue_message(&connection_id, json!({ "event": "posted", "seq": seq })),
            Some(seq)
        );
    }
    store.disconnect_connection(&connection_id);

    let outcome = store
        .resume_or_create(Some(connection_id.clone()), user.id, Some(1))
        .await;

    assert!(outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Memory);
    assert!(outcome.resync.is_none());
    assert_eq!(outcome.state.connection_id, connection_id);
    assert_eq!(
        outcome.missed.iter().map(|msg| msg.seq).collect::<Vec<_>>(),
        vec![2, 3]
    );
}

#[tokio::test]
async fn queue_message_shadows_into_the_writer_without_waiting_for_a_flush() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-writer-user").await;

    let shutdown = CancellationToken::new();
    let writer = RealtimeReplayWriter::spawn(
        unreachable_pool(),
        replay_config(),
        Some("node-test".to_string()),
        shutdown.clone(),
    );
    let store = replay_store(&app, Some(writer.clone()));

    let created = store.resume_or_create(None, user.id, None).await;
    let connection_id = created.state.connection_id.clone();

    assert_eq!(
        store.queue_message(
            &connection_id,
            json!({ "event": "posted", "data": { "x": 1 } })
        ),
        Some(1)
    );

    // The ring buffer still holds the message and the writer observed the
    // sequence synchronously (its floor is updated before any flush).
    assert_eq!(created.state.get_missed_messages(0).len(), 1);
    let durable_id = Uuid::parse_str(&connection_id).expect("connection id is a uuid");
    assert_eq!(writer.assigned_floor(durable_id), Some(1));

    shutdown.cancel();
    // Keep the handle alive so the writer task is not dropped before cancel.
    drop(writer);
}

#[tokio::test]
async fn session_with_assigned_tail_but_no_rows_resyncs() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-empty-user").await;
    let connection_id = Uuid::new_v4();

    // Every flush failed after the session row was created, or the cap was
    // misconfigured: the stream assigned five events but nothing is replayable.
    durable_store(&app)
        .upsert_session(connection_id, user.id, Some("node-test"), 5)
        .await
        .expect("create assigned-only session");

    let store = replay_store(&app, None);
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(0))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
}

#[tokio::test]
async fn replay_longer_than_the_fetch_cap_resyncs_instead_of_truncating() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-cap-user").await;
    let connection_id = Uuid::new_v4();

    // Ten durable rows but the replay window can only fetch three. The resume
    // must not hand back a prefix and seed above the rest.
    seed_session(&app, connection_id, user.id, 10, 1..=10).await;
    let config = RealtimeReplayConfig {
        enabled: true,
        flush_interval_ms: 3_600_000,
        max_events_per_connection: 3,
        ..RealtimeReplayConfig::default()
    };
    let store = replay_store_with_config(&app, None, config);

    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(0))
        .await;

    assert!(!outcome.is_resumed);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_gap_truncated");
    assert_eq!(resync.last_seq, Some(10));
}

#[tokio::test]
async fn durable_rows_short_of_the_assigned_head_resync() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-short-tail-user").await;
    let connection_id = Uuid::new_v4();

    // Session assigned 10 but only 1..=5 reached durable storage.
    seed_session(&app, connection_id, user.id, 10, 1..=5).await;
    let store = replay_store(&app, None);

    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(2))
        .await;

    assert!(!outcome.is_resumed);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(resync.last_seq, Some(5));
}

#[tokio::test]
async fn unflushed_writer_floor_above_the_session_resyncs() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-floor-user").await;
    let writer = RealtimeReplayWriter::spawn(
        unreachable_pool(),
        replay_config(),
        Some("node-test".to_string()),
        CancellationToken::new(),
    );
    let store = replay_store(&app, Some(writer.clone()));
    // A second store shares the writer but has no in-memory state for the
    // connection, so the resume must go through the durable path directly
    // instead of hitting the memory-ring gap rule.
    let resuming_store = replay_store(&app, Some(writer));
    let created = store.resume_or_create(None, user.id, None).await;
    let connection_id = created.state.connection_id.clone();
    let durable_id = Uuid::parse_str(&connection_id).expect("connection id is a uuid");

    // Durable state exists but has not seen any event yet. Enough events are
    // assigned in memory to evict the ring prefix, forcing the durable lookup,
    // while the writer still holds them unflushed.
    durable_store(&app)
        .upsert_session(durable_id, user.id, Some("node-test"), 0)
        .await
        .expect("create durable session");
    for seq in 1..=200 {
        assert_eq!(
            store.queue_message(&connection_id, json!({ "event": "posted", "seq": seq })),
            Some(seq)
        );
    }

    let outcome = resuming_store
        .resume_or_create(Some(connection_id), user.id, Some(0))
        .await;

    assert!(!outcome.is_resumed);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
}

#[tokio::test]
async fn session_owned_by_another_node_resyncs_with_a_fresh_id() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-owner-user").await;
    let connection_id = Uuid::new_v4();
    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    // The session was last written by node-test; this store's writer is a
    // different node. It cannot see that node's process-local assignments.
    let writer = RealtimeReplayWriter::spawn(
        unreachable_pool(),
        replay_config(),
        Some("node-other".to_string()),
        CancellationToken::new(),
    );
    let store = replay_store(&app, Some(writer));

    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(3))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert_ne!(outcome.state.connection_id, connection_id.to_string());
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(outcome.state.current_sequence(), 1);
}

#[tokio::test]
async fn unknown_process_identity_fails_closed_instead_of_replaying() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-noid-user").await;
    let connection_id = Uuid::new_v4();
    seed_session(&app, connection_id, user.id, 5, 1..=5).await;

    // The session says node-test wrote it, but this process has no durable
    // identity and therefore cannot prove it owns those unflushed sequences.
    let writer = RealtimeReplayWriter::spawn(
        unreachable_pool(),
        replay_config(),
        None,
        CancellationToken::new(),
    );
    let store = replay_store(&app, Some(writer));

    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(3))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert_ne!(outcome.state.connection_id, connection_id.to_string());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
}

#[tokio::test]
async fn memory_gap_falls_back_to_durable_when_durable_covers_the_head() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-memgap-ok-user").await;
    let store = replay_store(&app, None);

    let created = store.resume_or_create(None, user.id, None).await;
    let connection_id = created.state.connection_id.clone();
    for seq in 1..=200 {
        assert_eq!(
            store.queue_message(&connection_id, json!({ "event": "posted", "seq": seq })),
            Some(seq)
        );
    }
    // The 128-entry ring now holds only the tail, so a resume from 0 has a
    // memory gap. Make durable state cover the whole assigned stream (as the
    // writer would have, over time).
    seed_session(
        &app,
        Uuid::parse_str(&connection_id).expect("connection id is a uuid"),
        user.id,
        200,
        1..=200,
    )
    .await;

    let outcome = store
        .resume_or_create(Some(connection_id.clone()), user.id, Some(0))
        .await;

    assert!(outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Durable);
    assert!(outcome.resync.is_none());
    assert_eq!(outcome.state.connection_id, connection_id);
    assert_eq!(outcome.missed.len(), 200);
    assert_eq!(outcome.missed.first().map(|msg| msg.seq), Some(1));
    assert_eq!(outcome.missed.last().map(|msg| msg.seq), Some(200));
    assert_eq!(
        store.queue_message(&connection_id, json!({ "event": "posted" })),
        Some(201)
    );
}

#[tokio::test]
async fn memory_gap_resyncs_when_durable_is_behind_the_memory_head() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t3-memgap-short-user").await;
    let store = replay_store(&app, None);

    let created = store.resume_or_create(None, user.id, None).await;
    let connection_id = created.state.connection_id.clone();
    for seq in 1..=200 {
        assert_eq!(
            store.queue_message(&connection_id, json!({ "event": "posted", "seq": seq })),
            Some(seq)
        );
    }
    // Durable only got through 100 while memory assigned 200: replaying from
    // durable would silently skip 101..200, so the resume must resync.
    seed_session(
        &app,
        Uuid::parse_str(&connection_id).expect("connection id is a uuid"),
        user.id,
        100,
        1..=100,
    )
    .await;

    let outcome = store
        .resume_or_create(Some(connection_id.clone()), user.id, Some(0))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    let resync = outcome.resync.expect("expected a resync notice");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(resync.last_seq, Some(100));
}
