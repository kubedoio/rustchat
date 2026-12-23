mod common;

use std::sync::Arc;
use std::time::Duration;

use rustchat::bootstrap::workers::spawn_application_workers;
use rustchat::jobs::session_lock::{
    run_session_locked, SessionLockOutcome, STATUS_EXPIRY_LOCK_KEY,
};
use rustchat::realtime::WsHub;
use rustchat::state::AppState;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TEST_KEY_A: i64 = 0x5254_5445_5354_3031;
const TEST_KEY_B: i64 = 0x5254_5445_5354_3032;

struct CancelOnDrop(Vec<CancellationToken>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        for token in &self.0 {
            token.cancel();
        }
    }
}

async fn pool_on(app: &common::TestApp, max_connections: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("connect independent pool on shared test database")
}

async fn seed_expired_users(db: &PgPool, prefix: &str, batch: u32, count: i32) {
    let tag = format!("{prefix}{batch}-");
    sqlx::query(
        "INSERT INTO users (username, email, password_hash, status_text, status_emoji, status_expires_at, custom_status) \
         SELECT $1 || g, $1 || g || '@expiry.test', 'hash', 'busy', '🙂', \
                NOW() - INTERVAL '5 seconds', '\"busy\"'::jsonb \
         FROM generate_series(1, $2) AS g",
    )
    .bind(&tag)
    .bind(count)
    .execute(db)
    .await
    .expect("seed expired users");
}

async fn expired_remaining(db: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE username LIKE $1 AND status_expires_at IS NOT NULL",
    )
    .bind(format!("{prefix}%"))
    .fetch_one(db)
    .await
    .expect("count remaining expired users")
}

async fn cleared_count(db: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE username LIKE $1 AND status_expires_at IS NULL",
    )
    .bind(format!("{prefix}%"))
    .fetch_one(db)
    .await
    .expect("count cleared users")
}

async fn backend_count(db: &PgPool, pid: i32) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_stat_activity WHERE pid = $1 AND datname = current_database()",
    )
    .bind(pid)
    .fetch_one(db)
    .await
    .expect("count backend sessions by pid")
}

async fn clear_test_users(db: &PgPool, prefix: &str) {
    sqlx::query("DELETE FROM users WHERE username LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(db)
        .await
        .expect("clean up seeded users");
}

async fn lock_holder_pid(db: &PgPool, key: i64) -> Option<i32> {
    sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted \
         AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1 LIMIT 1",
    )
    .bind(key)
    .fetch_optional(db)
    .await
    .expect("query lock holder pid")
}

async fn wait_lock_holder(db: &PgPool, key: i64) -> i32 {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = lock_holder_pid(db, key).await {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("advisory lock holder appears within 5s")
}

fn worker_state(base: &AppState, db: PgPool, token: &CancellationToken) -> AppState {
    let mut state = base.clone();
    state.db = db;
    state.shutdown = token.clone();
    state.reconciliation_tx = None;
    state.ws_hub = WsHub::new();
    state.config.messaging.status_expiry_poll_interval_seconds = 1;
    state.config.unread.unread_v2_enabled = false;
    state.config.realtime_replay.enabled = false;
    state.config.integrations.buzz.enabled = false;
    state.config.retention.orphan_scan_enabled = false;
    state.config.keycloak_sync.enabled = false;
    state
}

#[tokio::test]
async fn two_runtime_supervisors_serialize_status_expiry_and_take_over() {
    let app = common::spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(300)).await;
    sqlx::query(
        "UPDATE server_config SET compliance = jsonb_set(jsonb_set(compliance, \
         '{message_retention_days}', '0'::jsonb), '{file_retention_days}', '0'::jsonb) \
         WHERE id = 'default'",
    )
    .execute(&app.db_pool)
    .await
    .expect("keep retention pass non-destructive");

    let pool1 = pool_on(&app, 6).await;
    let pool2 = pool_on(&app, 6).await;
    let monitor_pool = pool_on(&app, 2).await;
    let mut sample_conn = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("dedicated sampler connection");

    let token1 = CancellationToken::new();
    let token2 = CancellationToken::new();
    let sample_stop = CancellationToken::new();
    let _guard = CancelOnDrop(vec![token1.clone(), token2.clone(), sample_stop.clone()]);

    let s1 = worker_state(&app.state, pool1.clone(), &token1);
    let s2 = worker_state(&app.state, pool2.clone(), &token2);
    let (_voice_tx1, voice_rx1) = mpsc::channel(8);
    let (_voice_tx2, voice_rx2) = mpsc::channel(8);
    let (_recon_tx1, recon_rx1) = async_channel::unbounded();
    let (_recon_tx2, recon_rx2) = async_channel::unbounded();
    let sup1 = spawn_application_workers(s1, voice_rx1, recon_rx1);
    let sup2 = spawn_application_workers(s2, voice_rx2, recon_rx2);
    assert!(sup1.worker_names().contains(&"custom-status-expiry"));
    assert!(sup2.worker_names().contains(&"custom-status-expiry"));

    let sampler = tokio::spawn({
        let stop = sample_stop.clone();
        async move {
            let deadline = Instant::now() + Duration::from_secs(6);
            let (mut max_seen, mut positive_samples) = (0i64, 0u64);
            while Instant::now() < deadline {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = sleep(Duration::from_millis(20)) => {}
                }
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT pid) FROM pg_locks WHERE locktype = 'advisory' \
                     AND granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
                     AND classid = ((($1 >> 32) & 4294967295)::oid) \
                     AND objid = (($1 & 4294967295)::oid) AND objsubid = 1",
                )
                .bind(STATUS_EXPIRY_LOCK_KEY)
                .fetch_one(&mut sample_conn)
                .await
                .expect("sample status-expiry lock holders");
                if count > 0 {
                    positive_samples += 1;
                }
                max_seen = max_seen.max(count);
            }
            (max_seen, positive_samples)
        }
    });

    let prefix = format!("wlc1-{}-", &Uuid::new_v4().simple().to_string()[..12]);
    for batch in 0..20u32 {
        seed_expired_users(&pool1, &prefix, batch, 60).await;
        sleep(Duration::from_millis(250)).await;
    }
    let (max_seen, positive_samples) = timeout(Duration::from_secs(8), sampler)
        .await
        .expect("sampler finishes within window")
        .expect("sampler task join");
    assert!(
        max_seen <= 1,
        "concurrent advisory lock holders observed: {max_seen}"
    );
    assert!(
        positive_samples > 0,
        "sampler never observed status-expiry lock"
    );
    let cleared = cleared_count(&monitor_pool, &prefix).await;
    assert!(
        cleared > 0,
        "supervisors cleared at least one expired status"
    );

    // Test-only check: verifies bounded supervisor return and behavioral handoff to the
    // surviving supervisor (RuntimeSupervisor logs internal join timeouts, never returns them).
    token1.cancel();
    timeout(
        Duration::from_secs(15),
        sup1.shutdown_with_timeout(Duration::from_secs(10)),
    )
    .await
    .expect("supervisor 1 shuts down cleanly");

    seed_expired_users(&pool1, &prefix, 999, 80).await;
    timeout(Duration::from_secs(10), async {
        while expired_remaining(&pool2, &prefix).await != 0 {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("node 2 alone clears remaining and takeover batches within 10s");

    timeout(Duration::from_secs(15), async {
        token2.cancel();
        sup2.shutdown_with_timeout(Duration::from_secs(10)).await;
    })
    .await
    .expect("supervisor 2 shuts down cleanly");

    clear_test_users(&pool1, &prefix).await;
    pool1.close().await;
    pool2.close().await;
    monitor_pool.close().await;
}

async fn run_real_expiry(db: PgPool, mut base: AppState) -> Result<usize, sqlx::Error> {
    base.db = db;
    rustchat::api::v4::status::clear_expired_custom_statuses(&base)
        .await
        .map(|ids| ids.len())
        .map_err(|err| sqlx::Error::Protocol(err.to_string()))
}

#[tokio::test]
async fn abrupt_lock_session_kill_bounds_work_cleanup_and_converges() {
    let app = common::spawn_app().await;
    app.state.shutdown.cancel();

    let pool_a = pool_on(&app, 6).await;
    let pool_b = pool_on(&app, 6).await;
    let monitor = pool_on(&app, 3).await;
    let token_a = CancellationToken::new();
    let token_b = CancellationToken::new();
    let _guard = CancelOnDrop(vec![token_a.clone(), token_b.clone()]);

    let (pid_tx, pid_rx) = oneshot::channel::<i32>();
    let start_sleep = Arc::new(Notify::new());
    let mut handle_a = tokio::spawn({
        let pool_a = pool_a.clone();
        let token = token_a.clone();
        let start_sleep = start_sleep.clone();
        async move {
            run_session_locked(&pool_a, TEST_KEY_A, &token, move |db| async move {
                let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(&db)
                    .await?;
                let _ = pid_tx.send(pid);
                start_sleep.notified().await;
                sqlx::query("SELECT pg_sleep(30)").execute(&db).await?;
                Ok::<(), sqlx::Error>(())
            })
            .await
        }
    });

    let work_pid = timeout(Duration::from_secs(5), pid_rx)
        .await
        .expect("work pid sent within 5s")
        .expect("work pid channel open");
    let lock_pid_a = wait_lock_holder(&monitor, TEST_KEY_A).await;
    let app_name: String = sqlx::query_scalar(
        "SELECT application_name FROM pg_stat_activity WHERE pid = $1 AND datname = current_database()",
    )
    .bind(work_pid)
    .fetch_one(&monitor)
    .await
    .expect("read work session application_name");
    assert!(
        app_name.starts_with("rclock-"),
        "unexpected app_name {app_name}"
    );

    start_sleep.notify_one();
    timeout(Duration::from_secs(5), async {
        loop {
            let active: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database() \
                 AND application_name = $1 AND state = 'active' AND query LIKE '%pg_sleep(30)%'",
            )
            .bind(&app_name)
            .fetch_one(&monitor)
            .await
            .expect("poll active pg_sleep");
            if active > 0 {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pg_sleep(30) in flight before kill");

    let kill_at = Instant::now();
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(lock_pid_a)
        .fetch_one(&monitor)
        .await
        .expect("terminate A lock session");
    assert!(terminated, "pg_terminate_backend reported false");

    let (kill_to_b_ms, kill_to_a_ms) = tokio::join!(
        async {
            timeout(Duration::from_secs(3), async {
                loop {
                    let out = run_session_locked(&pool_b, TEST_KEY_A, &token_b, |_db| async move {
                        Ok::<(), sqlx::Error>(())
                    })
                    .await
                    .expect("B run_session_locked Ok");
                    match out {
                        SessionLockOutcome::Completed(()) => break,
                        SessionLockOutcome::NotOwner => sleep(Duration::from_millis(20)).await,
                        SessionLockOutcome::Cancelled => panic!("B pass unexpectedly cancelled"),
                    }
                }
            })
            .await
            .expect("B completes within 3s of kill");
            kill_at.elapsed().as_millis()
        },
        async {
            let res = timeout(Duration::from_secs(5), &mut handle_a)
                .await
                .expect("A exits within 5s of kill")
                .expect("A outer task join");
            assert!(res.is_err(), "expected lock-loss Err from A, got {res:?}");
            kill_at.elapsed().as_millis()
        },
    );
    println!(
        "abrupt lock kill: kill->B complete {kill_to_b_ms} ms, kill->A exit {kill_to_a_ms} ms"
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let work_left = backend_count(&monitor, work_pid).await;
            let named_left: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity WHERE application_name = $1 AND datname = current_database()",
            )
            .bind(&app_name)
            .fetch_one(&monitor)
            .await
            .expect("check work app_name gone");
            if work_left == 0 && named_left == 0 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("A work sessions terminated server-side by A exit + 1s");

    let base_state = worker_state(&app.state, pool_a.clone(), &token_a);
    let prefix2 = format!("wlc2-{}-", &Uuid::new_v4().simple().to_string()[..12]);
    seed_expired_users(&pool_a, &prefix2, 0, 50).await;

    let (a2_tx, a2_rx) = oneshot::channel::<i32>();
    let mut a2_handle = tokio::spawn({
        let pool_a = pool_a.clone();
        let token = token_a.clone();
        let base = base_state.clone();
        async move {
            run_session_locked(&pool_a, TEST_KEY_B, &token, move |db| {
                let base = base.clone();
                async move {
                    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                        .fetch_one(&db)
                        .await?;
                    let _ = a2_tx.send(pid);
                    sleep(Duration::from_secs(30)).await;
                    run_real_expiry(db, base).await
                }
            })
            .await
        }
    });
    let a2_work_pid = timeout(Duration::from_secs(5), a2_rx)
        .await
        .expect("A2 body entered gate within 5s")
        .expect("A2 ready channel open");
    let lock_pid_a2 = wait_lock_holder(&monitor, TEST_KEY_B).await;
    assert_eq!(
        lock_holder_pid(&monitor, TEST_KEY_B).await,
        Some(lock_pid_a2),
        "A2 lock backend still holds advisory lock before kill"
    );
    assert_eq!(backend_count(&monitor, a2_work_pid).await, 1);

    let a2_kill_at = Instant::now();
    let terminated_a2: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(lock_pid_a2)
        .fetch_one(&monitor)
        .await
        .expect("kill A2 lock session");
    assert!(terminated_a2, "pg_terminate_backend returned false for A2");

    let a2_out = timeout(Duration::from_secs(5), &mut a2_handle)
        .await
        .expect("A2 task finishes within 5s")
        .expect("A2 outer task join");
    let a2_err = a2_out.expect_err("A2 must fail with lock-loss Err, never Completed");
    let a2_exit_ms = a2_kill_at.elapsed().as_millis();
    println!("second-phase owner A2 outcome after lock kill: Err({a2_err}) in {a2_exit_ms} ms");

    assert_eq!(
        expired_remaining(&monitor, &prefix2).await,
        50,
        "A2 did 0 work"
    );

    let b2_at = Instant::now();
    let b2_cleared = timeout(Duration::from_secs(10), async {
        loop {
            let out = run_session_locked(&pool_b, TEST_KEY_B, &token_b, {
                let base = base_state.clone();
                move |db| {
                    let base = base.clone();
                    async move { run_real_expiry(db, base).await }
                }
            })
            .await
            .expect("B2 cleanup pass");
            match out {
                SessionLockOutcome::Completed(n) => break n,
                SessionLockOutcome::NotOwner => sleep(Duration::from_millis(20)).await,
                SessionLockOutcome::Cancelled => panic!("B2 pass unexpectedly cancelled"),
            }
        }
    })
    .await
    .expect("B2 completes cleanup pass within 10s");
    let b2_ms = b2_at.elapsed().as_millis();

    assert_eq!(expired_remaining(&monitor, &prefix2).await, 0);
    assert_eq!(cleared_count(&monitor, &prefix2).await, 50);
    assert_eq!(b2_cleared, 50, "B2 alone cleared all 50 users");
    println!("second-phase peer B2 Completed({b2_cleared}) in {b2_ms} ms (expired_remaining=0)");

    let final_out = timeout(Duration::from_secs(5), async {
        run_session_locked(&pool_a, TEST_KEY_B, &token_a, {
            let base = base_state.clone();
            move |db| async move { run_real_expiry(db, base).await }
        })
        .await
        .expect("final clean pass result")
    })
    .await
    .expect("final clean pass timeout");
    assert_eq!(final_out, SessionLockOutcome::Completed(0));
    assert_eq!(cleared_count(&monitor, &prefix2).await, 50);

    clear_test_users(&pool_a, &prefix2).await;
    pool_a.close().await;
    pool_b.close().await;
    monitor.close().await;
}
