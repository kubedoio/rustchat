//! E3-T7a: deterministic failure-injection matrix for durable realtime delivery.
//!
//! Each test maps to a row of `docs/plans/production-safe-2026-12/contracts/
//! realtime-delivery.md` §7 that was not already covered by the per-slice
//! suites. Coverage includes duplicate flushes, writer flush failure, restart
//! tails, replay racing compaction (both a concurrent join and an in-flight
//! uncommitted compaction), slow-client queue saturation, and Redis subscriber
//! reconnect. Tests use unique connection/user ids and bounded polling
//! (`tokio::time::timeout` plus a short condition loop) instead of fixed sleeps
//! for eventual state. Shared helpers live in `failure_matrix_support`.

use std::sync::Arc;
use std::time::Duration;

use futures_util::SinkExt;
use rustchat::config::RealtimeReplayConfig;
use rustchat::realtime::{RealtimeReplayWriter, ResumeSource, WsHub};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::{mpsc, Barrier};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{create_test_user, spawn_app};
use crate::failure_matrix_support::*;

mod common;
mod failure_matrix_support;

/// Compaction scenario shared by the replay/compaction race tests: a contiguous
/// stream of `RACE_TOTAL` rows is compacted down to `RACE_CAP`, so the retained
/// prefix starts at `RETAINED_MIN`.
const RACE_TOTAL: i64 = 100;
const RACE_CAP: i64 = 20;
const RETAINED_MIN: i64 = RACE_TOTAL - RACE_CAP + 1;

/// Contract §7 row: duplicate flush -> one row per `(connection_id, seq)`.
///
/// Two separate flush transactions persist the same sequences. The second
/// insert must affect zero rows and leave both watermarks untouched.
#[tokio::test]
async fn duplicate_writer_flush_keeps_one_row_per_connection_sequence() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-duplicate-flush-user").await;
    let connection_id = Uuid::new_v4();

    // One flush batch per pass, so each enqueue pass is a real flush
    // transaction. The long interval means only the full batch triggers it.
    const BATCH: i64 = 4;
    let writer = RealtimeReplayWriter::spawn(
        app.db_pool.clone(),
        RealtimeReplayConfig {
            enabled: true,
            flush_interval_ms: 3_600_000,
            flush_batch: BATCH as usize,
            ..RealtimeReplayConfig::default()
        },
        Some("node-test".to_string()),
        CancellationToken::new(),
    );

    for seq in 1..=BATCH {
        writer.enqueue(
            connection_id,
            user.id,
            seq,
            "posted".to_string(),
            json!({ "seq": seq }),
        );
    }
    wait_for_durable_seq(&app, connection_id, BATCH).await;
    let first_flush = session_xmin(&app, connection_id).await;
    assert_eq!(persisted_seqs(&app, connection_id).await, vec![1, 2, 3, 4]);

    // Second real flush of the same sequences. Waiting for the session
    // transaction id to change proves a new flush committed even though the
    // duplicate insert leaves every visible column unchanged.
    for seq in 1..=BATCH {
        writer.enqueue(
            connection_id,
            user.id,
            seq,
            "posted".to_string(),
            json!({ "seq": seq }),
        );
    }
    wait_for_session_flush(&app, connection_id, first_flush).await;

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

/// Contract §7 row: replay races compaction.
///
/// A replay and a prefix compaction run concurrently on the same connection.
/// Whichever snapshot the replay observes (before or after the trim), the
/// outcome must either be a contiguous stream from `after_seq + 1` or an
/// explicit `durable_gap_truncated` resync. An interior hole is never valid.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_racing_compaction_never_returns_a_hole() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-replay-compaction-race-user").await;
    let user_id = user.id;
    let connection_store = replay_store(&app, None);

    // Vary the request across and around the retained prefix (11..=100 before
    // trim; 81..=100 after) so the loop exercises requests on both sides of the
    // compaction boundary.
    for (iteration, after_seq) in [0_i64, 40, 79, 80, 90, 99, 100].into_iter().enumerate() {
        let connection_id = Uuid::new_v4();
        durable_store(&app)
            .flush_connection(&flush_group(
                connection_id,
                user_id,
                RACE_TOTAL,
                1..=RACE_TOTAL,
            ))
            .await
            .expect("seed durable replay range");

        // Both tasks wait on the same barrier, then hit PostgreSQL together:
        // the replay snapshot and the prefix delete genuinely overlap.
        let barrier = Arc::new(Barrier::new(2));

        let trim_store = durable_store(&app);
        let trim_barrier = Arc::clone(&barrier);
        let trim_task = tokio::spawn(async move {
            trim_barrier.wait().await;
            trim_store
                .trim_connection_events(connection_id, RACE_CAP)
                .await
        });

        let replay_store = Arc::clone(&connection_store);
        let replay_barrier = Arc::clone(&barrier);
        let replay_task = tokio::spawn(async move {
            replay_barrier.wait().await;
            replay_store
                .resume_or_create(Some(connection_id.to_string()), user_id, Some(after_seq))
                .await
        });

        let (trim_result, replay_result) = timeout(Duration::from_secs(10), async {
            tokio::join!(trim_task, replay_task)
        })
        .await
        .expect("replay/compaction race finished without deadlock");

        let deleted = trim_result
            .expect("trim task joined")
            .expect("compaction ran");
        let outcome = replay_result.expect("replay task joined");
        assert_eq!(
            deleted,
            (RACE_TOTAL - RACE_CAP) as u64,
            "iteration {iteration}: compaction must remove the oldest rows"
        );

        assert_contiguous_or_resync(&outcome, after_seq, RACE_TOTAL, RETAINED_MIN);
    }
}

/// Contract §7 row: replay races an *in-flight* compaction.
///
/// A trim transaction deletes the oldest rows but is held uncommitted while the
/// replay takes its snapshot. The replay must see the pre-compaction stream
/// consistently; once the trim commits, a new replay below the retained prefix
/// must resync instead of returning rows above the hole.
#[tokio::test]
async fn replay_held_against_uncommitted_compaction_stays_consistent_then_resyncs() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t7-uncommitted-compaction-user").await;
    let connection_id = Uuid::new_v4();

    durable_store(&app)
        .flush_connection(&flush_group(
            connection_id,
            user.id,
            RACE_TOTAL,
            1..=RACE_TOTAL,
        ))
        .await
        .expect("seed durable replay range");

    let after_seq = 10;
    let mut compaction = app
        .db_pool
        .begin()
        .await
        .expect("begin compaction transaction");

    // Mirrors `RealtimeReplayStore::trim_connection_events`; the statement must
    // be the real prefix-only compaction, not a test-only approximation.
    let deleted = sqlx::query(
        r#"
        WITH excess AS (
            SELECT GREATEST(COUNT(*) - $2, 0) AS n
            FROM realtime_connection_events
            WHERE connection_id = $1
        )
        DELETE FROM realtime_connection_events
        WHERE connection_id = $1
          AND seq IN (
              SELECT seq
              FROM realtime_connection_events
              WHERE connection_id = $1
              ORDER BY seq ASC
              LIMIT (SELECT n FROM excess)
          )
        "#,
    )
    .bind(connection_id)
    .bind(RACE_CAP)
    .execute(&mut *compaction)
    .await
    .expect("run in-flight compaction")
    .rows_affected();
    assert_eq!(deleted, (RACE_TOTAL - RACE_CAP) as u64);

    // The trim is uncommitted, so the replay snapshot must still see the whole
    // contiguous stream and return it without a hole.
    let pre_commit_store = replay_store(&app, None);
    let before_commit = timeout(
        Duration::from_secs(10),
        pre_commit_store.resume_or_create(
            Some(connection_id.to_string()),
            user.id,
            Some(after_seq),
        ),
    )
    .await
    .expect("pre-commit replay finished");
    assert!(before_commit.is_resumed);
    assert_eq!(before_commit.source, ResumeSource::Durable);
    let pre_commit_seqs: Vec<i64> = before_commit
        .missed
        .iter()
        .map(|message| message.seq)
        .collect();
    assert_eq!(
        pre_commit_seqs,
        ((after_seq + 1)..=RACE_TOTAL).collect::<Vec<_>>(),
        "an uncommitted compaction must not expose an interior hole"
    );

    compaction.commit().await.expect("commit compaction");

    // After the commit, the requested sequence is below the retained prefix, so
    // the replay must resync as `durable_gap_truncated` rather than splice
    // 81..=100 onto 11..=80.
    let post_commit_store = replay_store(&app, None);
    let after_commit = post_commit_store
        .resume_or_create(Some(connection_id.to_string()), user.id, Some(after_seq))
        .await;
    assert!(!after_commit.is_resumed);
    assert!(after_commit.missed.is_empty());
    let resync = after_commit
        .resync
        .expect("a committed prefix compaction must force a resync");
    assert_eq!(resync.reason, "durable_gap_truncated");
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

    // Detach this process's writer handle. The spawned writer task is NOT
    // stopped or joined: it keeps the last Arc alive and stays dormant on its
    // one-hour flush interval, so 4..=5 never reach durable storage. This
    // simulates a node that lost the process before persisting its tail. The
    // restarted writer below has no process-local floor for this connection.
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

/// Contract §7 row: slow client -> `queue_full` resync and a usable socket.
///
/// The actor is parked at its debug gate, the per-connection command queue is
/// filled to capacity, and one extra hub event overflows it. The test asserts
/// that at least one `resync_required(queue_full)` reaches the client and that a
/// later normal event is still delivered on the same socket. Exact-once
/// coalescing is a control-channel property covered by the actor unit test
/// `queue_full_resync_is_coalesced_on_the_control_channel`; this test does not
/// repeat that claim.
#[cfg(debug_assertions)]
#[tokio::test]
async fn slow_client_queue_saturation_emits_queue_full_and_socket_remains_usable() {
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

    // One more event overflows the queue and raises the queue-full signal.
    app.state
        .ws_hub
        .broadcast_local(personal_event(user_id, Uuid::new_v4()))
        .await;
    wait_until("queue-full signal", EVENTUAL, || {
        dropped_count("actor_send_failed") > dropped_baseline
    })
    .await;

    // Release the actor and drain its backlog. At least one queue-full resync
    // must reach the client; earlier queued events may arrive before or after.
    *ACTOR_GATE_USER.lock().expect("actor gate lock") = None;

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut queue_full_resyncs = 0usize;
    while queue_full_resyncs == 0 {
        let frame = recv_json(&mut ws, deadline).await;
        if frame["event"] == "resync_required" {
            assert_eq!(frame["data"]["reason"], "queue_full");
            queue_full_resyncs += 1;
        }
    }

    assert!(
        queue_full_resyncs >= 1,
        "saturating the actor queue must surface a queue_full resync"
    );

    // The socket stays usable: a later normal event is eventually delivered on
    // the same connection, even if backlogged frames precede it.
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

    loop {
        let frame = recv_json(&mut ws, deadline).await;
        if frame["event"] == "error" && frame["data"]["probe"] == json!(usable_probe) {
            break;
        }
    }
}
