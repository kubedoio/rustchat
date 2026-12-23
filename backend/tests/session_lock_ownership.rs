use std::future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

mod common;

use rustchat::jobs::buzz_outbox_lock::BUZZ_OUTBOX_DISPATCH_LOCK_KEY;
use rustchat::jobs::realtime_replay_retention::REALTIME_REPLAY_RETENTION_LOCK_KEY;
use rustchat::jobs::retention::RETENTION_WORKER_LOCK_KEY;
use rustchat::jobs::session_lock::{
    run_session_locked, SessionLockOutcome, KEYCLOAK_SYNC_LOCK_KEY,
    MEMBERSHIP_FULL_RECONCILIATION_LOCK_KEY, STATUS_EXPIRY_LOCK_KEY,
};
use rustchat::jobs::upload_cleanup::UPLOAD_CLEANUP_LOCK_KEY;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

fn database_url() -> String {
    [
        "RUSTCHAT_TEST_DATABASE_URL",
        "RUSTCHAT_DATABASE_URL",
        "DATABASE_URL",
    ]
    .into_iter()
    .filter_map(|k| std::env::var(k).ok())
    .find(|u| !u.trim().is_empty())
    .unwrap_or_else(|| "postgres://rustchat:rustchat@127.0.0.1:55432/rustchat".to_string())
}

fn test_lock_key() -> i64 {
    let seq = NEXT_KEY.fetch_add(1, Ordering::Relaxed) as i64;
    0x5254_5400_0000_0000i64 + ((std::process::id() as i64 & 0xffff) << 16) + seq
}

async fn test_pool(max_connections: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url())
        .await
        .expect("connect test pool")
}

async fn held_lock_count(pool: &PgPool, key: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1",
    )
    .bind(key)
    .fetch_one(pool)
    .await
    .expect("pg_locks count")
}

async fn lock_holder_pid(pool: &PgPool, key: i64) -> i32 {
    sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1",
    )
    .bind(key)
    .fetch_one(pool)
    .await
    .expect("lock holder pid")
}

async fn terminate_pid(pid: i32) {
    let mut conn = PgConnection::connect(&database_url())
        .await
        .expect("terminator conn");
    let _: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&mut conn)
        .await
        .expect("terminate backend");
    conn.close().await.expect("close terminator");
}

type OwnerHandle = tokio::task::JoinHandle<Result<SessionLockOutcome<()>, sqlx::Error>>;

fn spawn_pending_owner(
    pool: &PgPool,
    key: i64,
    token: &CancellationToken,
) -> (OwnerHandle, Arc<Notify>) {
    let entered = Arc::new(Notify::new());
    let handle = tokio::spawn({
        let (pool, token, entered) = (pool.clone(), token.clone(), entered.clone());
        async move {
            run_session_locked(&pool, key, &token, move |_db| async move {
                entered.notify_one();
                future::pending::<Result<(), sqlx::Error>>().await
            })
            .await
        }
    });
    (handle, entered)
}

#[test]
fn lock_keys_are_distinct() {
    let keys = [
        STATUS_EXPIRY_LOCK_KEY,
        KEYCLOAK_SYNC_LOCK_KEY,
        MEMBERSHIP_FULL_RECONCILIATION_LOCK_KEY,
        REALTIME_REPLAY_RETENTION_LOCK_KEY,
        RETENTION_WORKER_LOCK_KEY,
        UPLOAD_CLEANUP_LOCK_KEY,
        rustchat::services::unread_dirty_reconcile::UNREAD_RECONCILER_LOCK_KEY,
        BUZZ_OUTBOX_DISPATCH_LOCK_KEY,
    ];
    for (i, a) in keys.iter().enumerate() {
        assert!(!keys[i + 1..].contains(a), "duplicate lock key {a:#x}");
    }
}

#[tokio::test]
async fn single_owner_runs_and_peer_acquires_after_completion() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let token = CancellationToken::new();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));

    let owner = {
        let (p1, token) = (p1.clone(), token.clone());
        let (entered, release) = (entered.clone(), release.clone());
        let (runs, active, max_active) = (runs.clone(), active.clone(), max_active.clone());
        tokio::spawn(async move {
            run_session_locked(&p1, key, &token, move |_db| async move {
                runs.fetch_add(1, Ordering::SeqCst);
                max_active.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                active.fetch_sub(1, Ordering::SeqCst);
                Ok::<(), sqlx::Error>(())
            })
            .await
        })
    };
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("owner started");

    for _ in 0..2 {
        let outcome = timeout(
            Duration::from_secs(2),
            run_session_locked(&p2, key, &token, |_db| async { Ok::<(), sqlx::Error>(()) }),
        )
        .await
        .expect("loser not blocked")
        .unwrap();
        assert_eq!(outcome, SessionLockOutcome::NotOwner);
    }
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "loser bodies must never run"
    );

    release.notify_one();
    let outcome = timeout(Duration::from_secs(5), owner)
        .await
        .expect("owner done")
        .unwrap()
        .unwrap();
    assert_eq!(outcome, SessionLockOutcome::Completed(()));
    let takeover = run_session_locked(&p2, key, &token, |_db| async { Ok::<_, sqlx::Error>(()) })
        .await
        .unwrap();
    assert_eq!(takeover, SessionLockOutcome::Completed(()));
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(held_lock_count(&p1, key).await, 0);
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn body_error_releases_lock_for_peer() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let token = CancellationToken::new();
    let failed = run_session_locked(&p1, key, &token, |_db| async {
        Err::<(), sqlx::Error>(sqlx::Error::Protocol("body failed".into()))
    })
    .await;
    assert!(failed
        .expect_err("body err")
        .to_string()
        .contains("body failed"));

    let peer = timeout(
        Duration::from_secs(2),
        run_session_locked(&p2, key, &token, |_db| async { Ok::<_, sqlx::Error>(42) }),
    )
    .await
    .expect("peer acquires within 2s")
    .unwrap();
    assert_eq!(peer, SessionLockOutcome::Completed(42));
    p1.close().await;
    p2.close().await;
    let check = test_pool(1).await;
    assert_eq!(held_lock_count(&check, key).await, 0);
    check.close().await;
}

#[tokio::test]
async fn shutdown_cancels_blocked_body_and_releases_lock_for_peer() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let token = CancellationToken::new();
    let (owner, entered) = spawn_pending_owner(&p1, key, &token);
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("body started");
    token.cancel();

    let cancelled = timeout(Duration::from_secs(5), owner)
        .await
        .expect("cancel bounded")
        .unwrap()
        .unwrap();
    assert_eq!(cancelled, SessionLockOutcome::Cancelled);
    let peer = timeout(
        Duration::from_secs(2),
        run_session_locked(&p2, key, &CancellationToken::new(), |_db| async {
            Ok::<(), sqlx::Error>(())
        }),
    )
    .await
    .expect("peer acquires after shutdown cleanup")
    .unwrap();
    assert_eq!(peer, SessionLockOutcome::Completed(()));
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn external_backend_termination_is_detected_and_allows_takeover() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let token = CancellationToken::new();
    let (owner, entered) = spawn_pending_owner(&p1, key, &token);
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("body started");
    terminate_pid(lock_holder_pid(&p2, key).await).await;

    let result = timeout(Duration::from_secs(5), owner)
        .await
        .expect("loss detected within 5s")
        .unwrap();
    assert!(
        result.is_err(),
        "expected Err after lock loss, got {result:?}"
    );
    let peer = timeout(
        Duration::from_secs(2),
        run_session_locked(&p2, key, &token, |_db| async { Ok::<_, sqlx::Error>(7) }),
    )
    .await
    .expect("peer acquires within 2s")
    .unwrap();
    assert_eq!(peer, SessionLockOutcome::Completed(7));

    let mut fresh = PgConnection::connect(&database_url()).await.unwrap();
    let owns_fresh: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(key)
        .fetch_one(&mut fresh)
        .await
        .unwrap();
    assert!(owns_fresh, "fresh connection must not hold stale lock");
    fresh.close().await.unwrap();
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn occupied_caller_pool_slot_does_not_block_lock_or_body() {
    let (key, p1, p2) = (test_lock_key(), test_pool(1).await, test_pool(1).await);
    let token = CancellationToken::new();
    let held_caller_conn = p1.acquire().await.expect("acquire sole caller slot");
    let outcome = timeout(
        Duration::from_secs(5),
        run_session_locked(&p1, key, &token, |db| async move {
            let value: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&db).await?;
            Ok::<i32, sqlx::Error>(value)
        }),
    )
    .await
    .expect("body query must not deadlock on occupied caller pool");
    assert_eq!(outcome.unwrap(), SessionLockOutcome::Completed(1));
    drop(held_caller_conn);

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let holder = {
        let (p2, token) = (p2.clone(), token.clone());
        let (entered, release) = (entered.clone(), release.clone());
        tokio::spawn(async move {
            run_session_locked(&p2, key, &token, move |_db| async move {
                entered.notify_one();
                release.notified().await;
                Ok::<(), sqlx::Error>(())
            })
            .await
        })
    };
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("holder started");
    let loser = timeout(
        Duration::from_secs(2),
        run_session_locked(&p1, key, &token, |_db| async { Ok::<(), sqlx::Error>(()) }),
    )
    .await
    .expect("loser must not deadlock")
    .unwrap();
    assert_eq!(loser, SessionLockOutcome::NotOwner);
    release.notify_one();
    timeout(Duration::from_secs(5), holder)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn pre_cancelled_shutdown_never_runs_body_or_takes_lock() {
    let (key, pool) = (test_lock_key(), test_pool(4).await);
    let token = CancellationToken::new();
    token.cancel();
    let calls = Arc::new(AtomicUsize::new(0));
    let outcome = run_session_locked(&pool, key, &token, {
        let calls = calls.clone();
        move |_db| async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<(), sqlx::Error>(())
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome, SessionLockOutcome::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(held_lock_count(&pool, key).await, 0);

    let acquired = run_session_locked(&pool, key, &CancellationToken::new(), |_db| async {
        Ok::<_, sqlx::Error>(())
    })
    .await
    .unwrap();
    assert_eq!(acquired, SessionLockOutcome::Completed(()));
    pool.close().await;
}

#[tokio::test]
async fn lock_loss_terminates_blocked_work_pool_sql_before_takeover() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let token = CancellationToken::new();
    let sleep_sql = format!(
        "SELECT pg_sleep(30) /* {} */",
        uuid::Uuid::new_v4().simple()
    );
    let owner = tokio::spawn({
        let (p1, body_sql) = (p1.clone(), sleep_sql.clone());
        async move {
            run_session_locked(&p1, key, &token, move |db| {
                let sql = body_sql.clone();
                async move {
                    let _: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&db).await?;
                    sqlx::query(&sql).execute(&db).await?;
                    Ok::<(), sqlx::Error>(())
                }
            })
            .await
        }
    });

    let (work_pid, app_name): (i32, String) = timeout(Duration::from_secs(5), async {
        loop {
            let row: Option<(i32, String)> = sqlx::query_as(
                "SELECT pid, application_name FROM pg_stat_activity \
                 WHERE datname = current_database() AND state = 'active' AND query = $1",
            )
            .bind(&sleep_sql)
            .fetch_optional(&p2)
            .await
            .expect("query pg_stat_activity");
            if let Some(row) = row {
                break row;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("tagged pg_sleep work session appears");
    terminate_pid(lock_holder_pid(&p2, key).await).await;

    let result = timeout(Duration::from_secs(5), owner)
        .await
        .expect("loss detected within 5s")
        .unwrap();
    assert!(
        result.is_err(),
        "expected Err after lock loss, got {result:?}"
    );

    timeout(Duration::from_secs(2), async {
        while sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pg_stat_activity WHERE pid = $1")
            .bind(work_pid)
            .fetch_one(&p2)
            .await
            .unwrap()
            != 0
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("old pg_sleep work session terminated before takeover");

    let peer = timeout(
        Duration::from_secs(5),
        run_session_locked(&p2, key, &CancellationToken::new(), |db| async move {
            let _: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&db).await?;
            Ok::<(), sqlx::Error>(())
        }),
    )
    .await
    .expect("peer acquires after old work SQL terminated")
    .unwrap();
    assert_eq!(peer, SessionLockOutcome::Completed(()));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database() AND application_name = $1",
        )
        .bind(&app_name)
        .fetch_one(&p2)
        .await
        .unwrap(),
        0,
        "no work-pool sessions from terminated pass left behind (pid {work_pid})"
    );
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn dropping_outer_future_detaches_inner_task_holding_lock() {
    let (key, p1, p2) = (test_lock_key(), test_pool(4).await, test_pool(4).await);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let token = CancellationToken::new();
    let mut fut = Box::pin({
        let (entered, release) = (entered.clone(), release.clone());
        run_session_locked(&p1, key, &token, move |_db| async move {
            entered.notify_one();
            release.notified().await;
            Ok::<(), sqlx::Error>(())
        })
    });
    tokio::select! {
        _ = &mut fut => panic!("runner finished before body release"),
        _ = entered.notified() => {}
    }
    drop(fut); // drops outer wrapper's JoinHandle, detaching spawned inner task

    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut probe = PgConnection::connect(&database_url()).await.unwrap();
    let acquired_early: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(key)
        .fetch_one(&mut probe)
        .await
        .unwrap();
    assert!(
        !acquired_early,
        "detached inner task must still hold lock after outer drop"
    );
    probe.close().await.unwrap();

    release.notify_one();
    timeout(Duration::from_secs(3), async {
        while held_lock_count(&p2, key).await != 0 {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("detached inner task unlocks after body completes within 3s");
    p1.close().await;
    p2.close().await;
}

#[tokio::test]
async fn manual_keycloak_sync_conflicts_while_singleton_lock_held() {
    let app = common::spawn_app().await;
    let mut lock_conn = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .unwrap();
    let owns: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(KEYCLOAK_SYNC_LOCK_KEY)
        .fetch_one(&mut lock_conn)
        .await
        .unwrap();
    assert!(owns);

    let err = timeout(
        Duration::from_secs(3),
        rustchat::services::keycloak_sync::run_full_sync(&app.state),
    )
    .await
    .expect("run_full_sync must not block on held lock")
    .expect_err("expected Conflict while lock held");
    assert!(
        matches!(err, rustchat::error::AppError::Conflict(_)),
        "expected Conflict, got {err:?}"
    );
    lock_conn.close().await.unwrap();
    app.state.shutdown.cancel();
    app.db_pool.close().await;
}
