//! E3-T7a: deterministic failure-injection matrix for durable realtime delivery.
//!
//! Each test maps to a row of `docs/plans/production-safe-2026-12/contracts/
//! realtime-delivery.md` §7 that was not already covered by the per-slice
//! suites. Tests use unique connection/user ids and bounded polling
//! (`tokio::time::timeout` plus a short condition loop) instead of fixed sleeps
//! for eventual state. Shared helpers live in `failure_matrix_support`.

use std::time::Duration;

use futures_util::SinkExt;
use rustchat::config::RealtimeReplayConfig;
use rustchat::realtime::{RealtimeReplayWriter, ResumeSource, WsHub};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app};
use crate::failure_matrix_support::*;

mod common;
mod failure_matrix_support;

/// Contract §7 row: duplicate flush -> one row per `(connection_id, seq)`.
#[tokio::test]
async fn duplicate_writer_flush_keeps_one_row_per_connection_sequence() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-duplicate-flush-user").await;
    let connection_id = Uuid::new_v4();

    let writer = RealtimeReplayWriter::spawn(
        app.db_pool.clone(),
        RealtimeReplayConfig {
            enabled: true,
            flush_interval_ms: 20,
            ..RealtimeReplayConfig::default()
        },
        Some("node-test".to_string()),
        CancellationToken::new(),
    );

    // Enqueue the same sequence twice: a retried flush must not duplicate rows.
    for _ in 0..2 {
        for seq in 1..=4 {
            writer.enqueue(
                connection_id,
                user.id,
                seq,
                "posted".to_string(),
                json!({ "seq": seq }),
            );
        }
    }

    wait_for_durable_seq(&app, connection_id, 4).await;

    assert_eq!(persisted_seqs(&app, connection_id).await, vec![1, 2, 3, 4]);

    let duplicate_groups: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ( \
             SELECT connection_id, seq \
             FROM realtime_connection_events \
             WHERE connection_id = $1 \
             GROUP BY connection_id, seq \
             HAVING COUNT(*) > 1 \
         ) duplicated",
    )
    .bind(connection_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count duplicate event rows");
    assert_eq!(duplicate_groups, 0, "no (connection_id, seq) may repeat");

    assert_eq!(
        durable_watermarks(&app, connection_id).await,
        (4, 4, 0),
        "duplicate flushes leave the watermarks unchanged"
    );
    assert_eq!(writer.assigned_floor(connection_id), Some(4));
}

/// Contract §7 row: backpressure drops an interior unflushed range.
///
/// The store-level gap marker is already covered elsewhere; this asserts the
/// resume contract: a request inside the hole yields `resync_required` and
/// never a stream that splices 65..128 onto 1..10.
#[tokio::test]
async fn interior_backpressure_gap_resume_resyncs_instead_of_truncating() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-gap-resume-user").await;
    let connection_id = Uuid::new_v4();
    let store = durable_store(&app);

    let prefix = store
        .flush_connection(&flush_group(connection_id, user.id, 10, 1..=10))
        .await
        .expect("flush contiguous prefix");
    assert_eq!((prefix.durable_seq, prefix.gap_floor), (10, 0));

    // ADR-009 example: backpressure dropped 11-64, then 65-128 were persisted.
    let gapped = store
        .flush_connection(&flush_group(connection_id, user.id, 128, 65..=128))
        .await
        .expect("flush gapped tail");
    assert_eq!(
        (gapped.durable_seq, gapped.gap_floor),
        (10, 65),
        "durable must not cross the hole and must record its floor"
    );

    let connection_store = replay_store(&app, None);
    let outcome = connection_store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(10))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(
        outcome.missed.is_empty(),
        "rows above the hole must never be presented as a contiguous continuation"
    );
    let resync = outcome.resync.expect("a gap must force a resync notice");
    assert_eq!(resync.reason, "durable_gap_truncated");
    assert_eq!(resync.last_seq, Some(10));
    assert_eq!(
        connection_store.queue_message(&outcome.state.connection_id, json!({ "event": "posted" })),
        Some(1),
        "the fresh stream starts at a clean sequence"
    );
}

/// Contract §7 row: node restart with an unflushed tail.
///
/// A real restart loses the process-local writer floor. The durable session is
/// behind the sequence the client already saw, so the resume must resync
/// instead of silently continuing from the durable watermark.
#[tokio::test]
async fn restarted_writer_with_unflushed_tail_resyncs_at_the_durable_watermark() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-restart-user").await;
    let connection_id = Uuid::new_v4();

    // First "process": batch by size so 1..=3 flush, then assign 4..=5 with no
    // further flush before the simulated node kill.
    let first_writer = RealtimeReplayWriter::spawn(
        app.db_pool.clone(),
        RealtimeReplayConfig {
            enabled: true,
            flush_interval_ms: 3_600_000,
            flush_batch: 3,
            ..RealtimeReplayConfig::default()
        },
        Some("node-test".to_string()),
        CancellationToken::new(),
    );
    for seq in 1..=3 {
        first_writer.enqueue(
            connection_id,
            user.id,
            seq,
            "posted".to_string(),
            json!({ "seq": seq }),
        );
    }
    wait_for_durable_seq(&app, connection_id, 3).await;

    for seq in 4..=5 {
        first_writer.enqueue(
            connection_id,
            user.id,
            seq,
            "posted".to_string(),
            json!({ "seq": seq }),
        );
    }
    assert_eq!(first_writer.assigned_floor(connection_id), Some(5));

    // Drop this process's writer handle: the restarted process has no
    // process-local floor, and 4..=5 never reached durable storage.
    drop(first_writer);
    assert_eq!(persisted_seqs(&app, connection_id).await, vec![1, 2, 3]);
    assert_eq!(durable_watermarks(&app, connection_id).await, (3, 3, 0));

    let restarted_writer = RealtimeReplayWriter::spawn(
        app.db_pool.clone(),
        replay_config(),
        Some("node-test".to_string()),
        CancellationToken::new(),
    );
    let store = replay_store(&app, Some(restarted_writer));
    let outcome = store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(5))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    let resync = outcome
        .resync
        .expect("an unflushed tail must force a resync");
    assert_eq!(resync.reason, "durable_watermark_behind");
    assert_eq!(resync.last_seq, Some(3));
}

/// Contract §7 row: writer flush failure retains the assigned floor.
///
/// Closing the pool under the writer makes the flush fail. The assigned head
/// must stay visible (so a resume seeds above it) while both durable
/// watermarks remain at the last successfully flushed sequence. The failure is
/// observable through `realtime_replay_dropped_tail_total`.
#[tokio::test]
async fn writer_flush_failure_retains_assigned_floor_and_records_dropped_tail() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-flush-failure-user").await;
    let connection_id = Uuid::new_v4();

    durable_store(&app)
        .flush_connection(&flush_group(connection_id, user.id, 3, 1..=3))
        .await
        .expect("seed a durable prefix");

    // A second pool to the same database so closing it cannot affect the
    // assertions (or any other test) that use `app.db_pool`.
    let writer_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(200))
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("connect writer pool");

    let shutdown = CancellationToken::new();
    let writer = RealtimeReplayWriter::spawn(
        writer_pool.clone(),
        replay_config(),
        Some("node-test".to_string()),
        shutdown.clone(),
    );

    writer.enqueue(
        connection_id,
        user.id,
        4,
        "posted".to_string(),
        json!({ "seq": 4 }),
    );
    writer.enqueue(
        connection_id,
        user.id,
        5,
        "posted".to_string(),
        json!({ "seq": 5 }),
    );
    assert_eq!(writer.assigned_floor(connection_id), Some(5));

    let dropped_before = dropped_tail_total();
    writer_pool.close().await;
    // Cancellation performs the bounded shutdown drain, which is the flush
    // attempt that now fails.
    shutdown.cancel();

    wait_until(
        "failed flush to reach the dropped-tail metric",
        Duration::from_secs(10),
        || dropped_tail_total() >= dropped_before + 2,
    )
    .await;

    assert_eq!(
        writer.assigned_floor(connection_id),
        Some(5),
        "a failed flush must not discard the process-local assigned head"
    );
    assert_eq!(
        durable_watermarks(&app, connection_id).await,
        (3, 3, 0),
        "neither watermark may advance past unflushed rows"
    );
    assert_eq!(persisted_seqs(&app, connection_id).await, vec![1, 2, 3]);
    assert_eq!(
        writer.pending_events(),
        0,
        "the failed batch is not requeued"
    );
    assert!(
        dropped_tail_total() >= dropped_before + 2,
        "the lost unflushed events must be counted"
    );
}

/// Contract §7 row: Redis restart -> resubscribe and no silent gap.
///
/// The subscriber is interrupted through its production reconnect path (not a
/// fixed sleep): the control channel forces the pub/sub connection to drop, the
/// test waits for the next successful `SUBSCRIBE`, then a second
/// `ClusterBroadcast` publishes and the receiver hub delivers locally.
#[cfg(debug_assertions)]
#[tokio::test]
async fn redis_subscriber_resubscribes_after_forced_disconnect_and_delivers() {
    let app = spawn_app().await;
    let user_id = Uuid::new_v4();
    let receiver_hub = WsHub::new();
    let (cmd_tx, _cmd_rx) = mpsc::channel(8);
    let (_hub_connection_id, mut local_rx) = receiver_hub
        .add_connection(user_id, "e3t7-cluster-user".to_string(), cmd_tx)
        .await;

    let shutdown = CancellationToken::new();
    let receiver = rustchat::realtime::ClusterBroadcast::new(
        app.redis_pool.clone(),
        app.state.config.redis_url.clone(),
        receiver_hub.clone(),
    );
    receiver
        .start(shutdown.child_token())
        .await
        .expect("start cluster subscriber");
    let control = receiver.subscriber_control();

    wait_until("initial cluster subscription", EVENTUAL, || {
        control.subscription_count() >= 1
    })
    .await;

    let publisher = rustchat::realtime::ClusterBroadcast::new(
        app.redis_pool.clone(),
        app.state.config.redis_url.clone(),
        WsHub::new(),
    );

    let first_probe = Uuid::new_v4();
    publisher
        .broadcast_to_cluster(personal_event(user_id, first_probe))
        .await
        .expect("publish initial broadcast");
    assert_cluster_delivery(&mut local_rx, first_probe).await;

    // Force the subscriber connection to close and wait for resubscription.
    let subscriptions_before = control.subscription_count();
    control.force_disconnect();
    wait_until(
        "cluster resubscription after forced disconnect",
        RECONNECT_EVENTUAL,
        || control.subscription_count() > subscriptions_before,
    )
    .await;

    // A broadcast published after resubscription must reach the local hub.
    let second_probe = Uuid::new_v4();
    publisher
        .broadcast_to_cluster(personal_event(user_id, second_probe))
        .await
        .expect("publish after reconnect");
    assert_cluster_delivery(&mut local_rx, second_probe).await;

    shutdown.cancel();
}

/// Contract §7 row: slow client -> one coalesced `queue_full`, socket usable.
///
/// The actor is parked at its debug gate, the per-connection command queue is
/// filled exactly to capacity, and one extra hub event overflows it. Only one
/// resync token fits on the capacity-1 control channel, so exactly one
/// `resync_required(queue_full)` frame is emitted when the actor resumes. A
/// later broadcast still arrives on the same socket.
#[cfg(debug_assertions)]
#[tokio::test]
async fn slow_client_queue_saturation_emits_one_coalesced_queue_full_resync() {
    use std::sync::atomic::Ordering;

    use rustchat::realtime::{ACTOR_GATE_REACHED, ACTOR_GATE_USER};

    // `COMMAND_BUFFER_CAPACITY` in websocket_actor.rs.
    const COMMAND_BUFFER_CAPACITY: usize = 256;

    let app = spawn_app().await;
    let (token, user_id) = register_and_login(&app, "e3t7-slow-client").await;

    *ACTOR_GATE_USER.lock().expect("actor gate lock") = None;
    ACTOR_GATE_REACHED.store(false, Ordering::SeqCst);

    let mut ws = app.connect_ws_v4(&token).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_hello = false;
    let mut saw_presence = false;
    while !(saw_hello && saw_presence) {
        let frame = recv_json(&mut ws, deadline).await;
        match frame["event"].as_str() {
            Some("hello") => saw_hello = true,
            // `initialize_connection_state` broadcasts the online presence.
            Some("status_change") => saw_presence = true,
            _ => {}
        }
    }

    // Account for the presence broadcast before taking the baseline so it
    // cannot satisfy one of the per-event waits below.
    wait_until("presence hub-event accounting", EVENTUAL, || {
        hub_event_count() >= 1
    })
    .await;
    let hub_baseline = hub_event_count();
    let dropped_baseline = dropped_count("actor_send_failed");

    // Park the actor after it has consumed a client ping. A ping takes the
    // actor's control-frame branch, not the command queue, so this signal does
    // not disturb the fill count.
    *ACTOR_GATE_USER.lock().expect("actor gate lock") = Some(user_id);
    ACTOR_GATE_REACHED.store(false, Ordering::SeqCst);
    ws.send(WsMessage::Ping(Vec::new()))
        .await
        .expect("send ping");
    wait_until("actor to reach its test gate", EVENTUAL, || {
        ACTOR_GATE_REACHED.load(Ordering::SeqCst)
    })
    .await;

    // Fill the command queue one event at a time, waiting for the forwarding
    // task to confirm each `try_send` so the broadcast ring cannot overflow.
    for index in 0..COMMAND_BUFFER_CAPACITY {
        let probe = Uuid::new_v4();
        app.state
            .ws_hub
            .broadcast_local(personal_event(user_id, probe))
            .await;
        let expected = hub_baseline + index as u64 + 1;
        wait_until(
            &format!("hub event {index} to be forwarded"),
            EVENTUAL,
            || hub_event_count() >= expected,
        )
        .await;
    }

    // One more event overflows the queue and raises exactly one control token.
    app.state
        .ws_hub
        .broadcast_local(personal_event(user_id, Uuid::new_v4()))
        .await;
    wait_until("queue-full signal", EVENTUAL, || {
        dropped_count("actor_send_failed") > dropped_baseline
    })
    .await;

    // Release the actor and drain its backlog.
    *ACTOR_GATE_USER.lock().expect("actor gate lock") = None;

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut delivered = 0usize;
    let mut resyncs = 0usize;
    loop {
        let frame = recv_json(&mut ws, deadline).await;
        match frame["event"].as_str() {
            Some("resync_required") => {
                assert_eq!(frame["data"]["reason"], "queue_full");
                resyncs += 1;
                break;
            }
            Some("error") => delivered += 1,
            _ => {}
        }
    }

    assert_eq!(
        resyncs, 1,
        "one saturation burst must emit exactly one coalesced queue_full resync"
    );
    assert_eq!(
        delivered, COMMAND_BUFFER_CAPACITY,
        "every queued event must be drained before the coalesced resync"
    );

    // The socket stays usable: a later normal event is delivered, and it is
    // the next frame (no residual resync token).
    let usable_probe = Uuid::new_v4();
    let expected = hub_baseline + COMMAND_BUFFER_CAPACITY as u64 + 1;
    app.state
        .ws_hub
        .broadcast_local(personal_event(user_id, usable_probe))
        .await;
    wait_until("post-saturation event forwarding", EVENTUAL, || {
        hub_event_count() >= expected
    })
    .await;

    let frame = recv_json(&mut ws, deadline).await;
    assert_eq!(
        frame["event"], "error",
        "the next frame after the resync must be the normal event"
    );
    assert_eq!(frame["data"]["probe"], json!(usable_probe));
}
