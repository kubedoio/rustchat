//! E3-T5: durable replay retention/cap backstop against a migrated database.

use rustchat::config::RealtimeReplayConfig;
use rustchat::jobs::realtime_replay_retention::{
    run_realtime_replay_retention, ReplayRetentionPassOutcome, REALTIME_REPLAY_RETENTION_LOCK_KEY,
};
use rustchat::realtime::{FlushEvent, FlushGroup, RealtimeReplayStore};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, Connection, PgConnection};
use tokio::time::{sleep, timeout, Duration};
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

    let outcome =
        run_realtime_replay_retention(&replay_store, &config(4), &CancellationToken::new())
            .await
            .expect("run retention");
    let ReplayRetentionPassOutcome::Completed(stats) = outcome else {
        panic!("retention pass should own and complete");
    };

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
    assert_eq!(
        second,
        ReplayRetentionPassOutcome::Completed(Default::default())
    );
}

#[tokio::test]
async fn retention_stops_before_touching_state_when_cancelled() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t5-cancel-user").await;
    let connection_id = Uuid::new_v4();
    seed(&app, connection_id, user.id, 1..=10).await;

    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let outcome = run_realtime_replay_retention(&store(&app), &config(4), &shutdown)
        .await
        .expect("run cancelled retention");

    assert_eq!(outcome, ReplayRetentionPassOutcome::Cancelled);
    assert_eq!(
        seqs(&app, connection_id).await,
        (1..=10).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn refreshed_session_survives_expiry_delete_waiting_on_row_lock() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e3t5-expiry-race-user").await;
    let connection_id = Uuid::new_v4();
    seed(&app, connection_id, user.id, 1..=2).await;
    sqlx::query(
        "UPDATE realtime_connection_sessions SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(connection_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    let mut blocker = app
        .db_pool
        .begin()
        .await
        .expect("begin refresh transaction");
    sqlx::query("SELECT connection_id FROM realtime_connection_sessions WHERE connection_id = $1 FOR UPDATE")
        .bind(connection_id)
        .fetch_one(&mut *blocker)
        .await
        .expect("lock expired session row");

    let replay_store = store(&app);
    let deleting = tokio::spawn(async move { replay_store.delete_expired_sessions(10).await });
    timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                 WHERE wait_event_type = 'Lock' \
                 AND datname = current_database() \
                 AND query ILIKE '%DELETE FROM realtime_connection_sessions%')",
            )
            .fetch_one(&app.db_pool)
            .await
            .expect("inspect delete lock wait");
            if waiting {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cleanup should select the expired row and wait on its lock");

    sqlx::query(
        "UPDATE realtime_connection_sessions SET expires_at = now() + interval '1 day' \
         WHERE connection_id = $1",
    )
    .bind(connection_id)
    .execute(&mut *blocker)
    .await
    .expect("refresh session expiry");
    blocker.commit().await.expect("commit refresh");

    let deleted = deleting
        .await
        .expect("delete task should finish")
        .expect("delete should succeed");
    assert_eq!(
        deleted, 0,
        "refreshed session must fail the outer expiry check"
    );
    assert!(session_exists(&app, connection_id).await);
    assert_eq!(seqs(&app, connection_id).await, vec![1, 2]);
}

#[tokio::test]
async fn retention_is_exclusive_writer_stays_available_and_owner_loss_allows_takeover() {
    let app = spawn_app().await;
    let peer = PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("independent peer pool");
    let user = create_test_user(&app.db_pool, "e3t5-owner-user").await;
    let expired_id = Uuid::new_v4();
    seed(&app, expired_id, user.id, 1..=2).await;
    sqlx::query(
        "UPDATE realtime_connection_sessions SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(expired_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    let mut owner = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("dedicated owner connection");
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(REALTIME_REPLAY_RETENTION_LOCK_KEY)
        .fetch_one(&mut owner)
        .await
        .expect("try retention lock");
    assert!(locked, "no startup retention pass should own the lock");

    assert!(matches!(
        run_realtime_replay_retention(
            &RealtimeReplayStore::new(peer.clone(), chrono::Duration::hours(24)),
            &config(4),
            &CancellationToken::new(),
        )
        .await
        .expect("contending pass"),
        ReplayRetentionPassOutcome::NotOwner
    ));
    assert!(session_exists(&app, expired_id).await);

    let live_id = Uuid::new_v4();
    seed(&app, live_id, user.id, 1..=2).await;
    assert_eq!(
        seqs(&app, live_id).await,
        vec![1, 2],
        "writer continues during retention ownership"
    );

    owner
        .close_hard()
        .await
        .expect("drop the owner's database session");
    let outcome = timeout(Duration::from_secs(5), async {
        loop {
            match run_realtime_replay_retention(
                &RealtimeReplayStore::new(peer.clone(), chrono::Duration::hours(24)),
                &config(4),
                &CancellationToken::new(),
            )
            .await
            .expect("takeover retention pass")
            {
                ReplayRetentionPassOutcome::NotOwner => sleep(Duration::from_millis(25)).await,
                outcome => break outcome,
            }
        }
    })
    .await
    .expect("ownership should transfer after connection loss");
    assert!(matches!(
        outcome,
        ReplayRetentionPassOutcome::Completed(stats) if stats.expired_sessions == 1
    ));
    assert!(!session_exists(&app, expired_id).await);
}

#[tokio::test]
async fn cancellation_during_retention_query_releases_session_lock() {
    let app = spawn_app().await;
    let peer = PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("independent peer pool");
    let user = create_test_user(&app.db_pool, "e3t5-cancel-owner-user").await;
    let connection_id = Uuid::new_v4();
    seed(&app, connection_id, user.id, 1..=1).await;
    sqlx::query(
        "UPDATE realtime_connection_sessions SET expires_at = now() - interval '1 minute' \
         WHERE connection_id = $1",
    )
    .bind(connection_id)
    .execute(&app.db_pool)
    .await
    .expect("expire session");

    let mut blocker = app
        .db_pool
        .begin()
        .await
        .expect("begin blocker transaction");
    sqlx::query(
        "SELECT connection_id FROM realtime_connection_sessions \
         WHERE connection_id = $1 FOR UPDATE",
    )
    .bind(connection_id)
    .fetch_one(&mut *blocker)
    .await
    .expect("block expiry delete on row lock");

    let shutdown = CancellationToken::new();
    let task_shutdown = shutdown.clone();
    let peer_store = RealtimeReplayStore::new(peer.clone(), chrono::Duration::hours(24));
    let retention = tokio::spawn(async move {
        run_realtime_replay_retention(&peer_store, &config(4), &task_shutdown).await
    });
    timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                 WHERE wait_event_type = 'Lock' \
                 AND datname = current_database() \
                 AND query ILIKE '%DELETE FROM realtime_connection_sessions%')",
            )
            .fetch_one(&app.db_pool)
            .await
            .expect("inspect cleanup lock wait");
            if waiting {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("retention should hold ownership and wait on the expired row");

    shutdown.cancel();
    assert_eq!(
        timeout(Duration::from_secs(3), retention)
            .await
            .expect("cancellation should interrupt the blocked retention query")
            .expect("retention task should finish")
            .expect("cancelled pass should not error"),
        ReplayRetentionPassOutcome::Cancelled
    );

    let mut probe = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("lock probe connection");
    let acquisition = timeout(Duration::from_secs(3), async {
        loop {
            let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(REALTIME_REPLAY_RETENTION_LOCK_KEY)
                .fetch_one(&mut probe)
                .await
                .expect("probe retention lock after cancellation");
            if acquired {
                break true;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if acquisition.is_err() {
        let holders: Vec<String> = sqlx::query_scalar(
            "SELECT format('pid=%s db=%s state=%s wait=%s/%s key=%s/%s/%s granted=%s query=%s', \
             a.pid, a.datname, a.state, COALESCE(a.wait_event_type, ''), \
             COALESCE(a.wait_event, ''), l.classid, l.objid, l.objsubid, l.granted, \
             left(a.query, 120)) \
             FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
             WHERE l.locktype = 'advisory' ORDER BY a.pid",
        )
        .fetch_all(&app.db_pool)
        .await
        .expect("inspect advisory lock holders");
        panic!("cancelled session did not release its advisory lock: {holders:?}");
    }
    let acquired = acquisition.expect("cancelled session should release its lock");
    assert!(acquired, "cancelled pass must release its session lock");
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(REALTIME_REPLAY_RETENTION_LOCK_KEY)
        .execute(&mut probe)
        .await
        .expect("release probe lock");
    blocker.commit().await.expect("release row lock");
}
