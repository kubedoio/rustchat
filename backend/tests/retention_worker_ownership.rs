//! Cross-pool ownership tests for the generic scheduled retention pass.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use async_trait::async_trait;
use rustchat::{
    config::RetentionJobConfig,
    error::AppError,
    jobs::retention::{run_retention_pass, RetentionPassOutcome, RETENTION_WORKER_LOCK_KEY},
    storage::{ListObjectsResult, ObjectStorage},
};
use sqlx::{postgres::PgPoolOptions, Connection, PgConnection};
use tokio::{
    sync::{Mutex, Notify},
    time::{sleep, timeout, Duration},
};
use tokio_util::sync::CancellationToken;

use crate::common::{create_test_channel, create_test_team, create_test_user, spawn_app};

mod common;

static RETENTION_TEST_LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Default)]
struct BlockingStorage {
    started: Arc<Notify>,
    release: Arc<Notify>,
    deletes: Arc<AtomicUsize>,
    block: bool,
    fail_key: Option<String>,
}

impl BlockingStorage {
    async fn wait_until_delete_starts(&self) {
        timeout(std::time::Duration::from_secs(5), self.started.notified())
            .await
            .expect("retention should start its object delete");
    }
}

#[async_trait]
impl ObjectStorage for BlockingStorage {
    async fn delete_object(&self, key: &str) -> Result<(), AppError> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        if self.block {
            self.release.notified().await;
        }
        if self.fail_key.as_deref() == Some(key) {
            return Err(AppError::Internal(
                "injected object deletion failure".into(),
            ));
        }
        Ok(())
    }

    async fn list_objects(
        &self,
        _prefix: Option<&str>,
        _continuation_token: Option<&str>,
        _max_keys: i32,
    ) -> Result<ListObjectsResult, AppError> {
        Ok(ListObjectsResult::default())
    }
}

async fn peer_pool(app: &common::TestApp) -> sqlx::PgPool {
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("independent peer pool")
}

async fn seed_expired_file(db: &sqlx::PgPool, suffix: &str) -> String {
    let user = create_test_user(db, &format!("retention-owner-{suffix}")).await;
    let key = format!("files/{}/old-{suffix}.txt", user.id);
    sqlx::query(
        "UPDATE server_config SET compliance = jsonb_set(compliance, \
         '{file_retention_days}', '1'::jsonb) WHERE id = 'default'",
    )
    .execute(db)
    .await
    .expect("enable file retention for the test");
    sqlx::query(
        "INSERT INTO files (uploader_id, name, key, mime_type, size, created_at) \
         VALUES ($1, 'old.txt', $2, 'text/plain', 1, now() - interval '2 days')",
    )
    .bind(user.id)
    .bind(&key)
    .execute(db)
    .await
    .expect("seed expired file");
    key
}

fn job_config() -> RetentionJobConfig {
    RetentionJobConfig {
        orphan_scan_enabled: false,
        ..RetentionJobConfig::default()
    }
}

async fn run_retention_pass_after_contention<S: ObjectStorage>(
    db: &sqlx::PgPool,
    storage: &S,
    shutdown: &CancellationToken,
) -> Result<RetentionPassOutcome, sqlx::Error> {
    loop {
        let outcome = run_retention_pass(db, storage, &job_config(), false, shutdown).await?;
        if outcome != RetentionPassOutcome::NotOwner {
            return Ok(outcome);
        }
        sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn retention_contender_skips_and_cancellation_releases_the_lock() {
    let _serial = RETENTION_TEST_LOCK.lock().await;
    let app = spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(200)).await;
    let peer = peer_pool(&app).await;
    let key = seed_expired_file(&app.db_pool, "cancel").await;
    let storage = BlockingStorage {
        block: true,
        ..Default::default()
    };
    let shutdown = CancellationToken::new();
    let task_db = peer.clone();
    let task_storage = storage.clone();
    let task_shutdown = shutdown.clone();
    let task = tokio::spawn(async move {
        run_retention_pass_after_contention(&task_db, &task_storage, &task_shutdown).await
    });
    storage.wait_until_delete_starts().await;

    assert_eq!(
        run_retention_pass(
            &app.db_pool,
            &BlockingStorage::default(),
            &job_config(),
            false,
            &CancellationToken::new(),
        )
        .await
        .expect("contender pass"),
        RetentionPassOutcome::NotOwner
    );

    shutdown.cancel();
    assert_eq!(
        timeout(std::time::Duration::from_secs(3), task)
            .await
            .expect("cancellation should stop the pass")
            .expect("retention task should join")
            .expect("cancelled pass should not error"),
        RetentionPassOutcome::Cancelled
    );

    let remains: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM files WHERE key = $1)")
        .bind(&key)
        .fetch_one(&app.db_pool)
        .await
        .expect("check row after cancellation");
    assert!(
        remains,
        "cancelled in-flight delete must preserve its DB row"
    );

    let mut probe = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("dedicated lock probe connection");
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(RETENTION_WORKER_LOCK_KEY)
        .fetch_one(&mut probe)
        .await
        .expect("probe lock after cancellation");
    assert!(acquired, "cancelled worker must release its session lock");
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(RETENTION_WORKER_LOCK_KEY)
        .execute(&mut probe)
        .await
        .expect("release probe lock");
    probe.close().await.expect("close lock probe connection");
}

#[tokio::test]
async fn retention_pass_finishes_with_single_connection_pool() {
    let _serial = RETENTION_TEST_LOCK.lock().await;
    let app = spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(200)).await;
    sqlx::query(
        "UPDATE server_config SET compliance = jsonb_set( \
         jsonb_set(compliance, '{message_retention_days}', '0'::jsonb), \
         '{file_retention_days}', '0'::jsonb) WHERE id = 'default'",
    )
    .execute(&app.db_pool)
    .await
    .expect("disable retention cleanup for pool-capacity test");
    let single_connection_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("single-connection pool");

    let outcome = timeout(
        std::time::Duration::from_secs(10),
        run_retention_pass_after_contention(
            &single_connection_pool,
            &BlockingStorage::default(),
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("monitor must not starve the one-connection pool")
    .expect("retention pass");
    assert!(matches!(
        outcome,
        RetentionPassOutcome::Completed {
            orphan_scan_completed: false,
            cleanup_error: None,
        }
    ));
}

#[tokio::test]
async fn failed_primary_delete_is_deferred_without_blocking_later_rows() {
    let _serial = RETENTION_TEST_LOCK.lock().await;
    let app = spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(200)).await;
    let failed_key = seed_expired_file(&app.db_pool, "primary-failure").await;
    let successful_key = seed_expired_file(&app.db_pool, "after-failure").await;
    let storage = BlockingStorage {
        fail_key: Some(failed_key.clone()),
        ..Default::default()
    };

    let outcome = timeout(
        std::time::Duration::from_secs(3),
        run_retention_pass_after_contention(&app.db_pool, &storage, &CancellationToken::new()),
    )
    .await
    .expect("a failed primary delete must not trap the scheduled pass")
    .expect("retention pass should complete with a deferred row");
    assert!(matches!(outcome, RetentionPassOutcome::Completed { .. }));

    let rows: Vec<String> =
        sqlx::query_scalar("SELECT key FROM files WHERE key = ANY($1::text[]) ORDER BY key")
            .bind([&failed_key, &successful_key])
            .fetch_all(&app.db_pool)
            .await
            .expect("check retained and deleted rows");
    assert_eq!(rows, vec![failed_key]);
    assert_eq!(
        storage.deletes.load(Ordering::SeqCst),
        4,
        "process each batch row once, then defer failed primary deletion"
    );
}

#[tokio::test]
async fn retention_owner_connection_loss_allows_bounded_takeover() {
    let _serial = RETENTION_TEST_LOCK.lock().await;
    let app = spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(200)).await;
    let peer = peer_pool(&app).await;
    let key = seed_expired_file(&app.db_pool, "takeover").await;
    let storage = BlockingStorage {
        block: true,
        ..Default::default()
    };
    let task_db = peer.clone();
    let task_storage = storage.clone();
    let task = tokio::spawn(async move {
        run_retention_pass_after_contention(&task_db, &task_storage, &CancellationToken::new())
            .await
    });
    storage.wait_until_delete_starts().await;

    let backend_pid: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1 \
         AND pid <> pg_backend_pid() ORDER BY pid DESC LIMIT 1",
    )
    .bind(RETENTION_WORKER_LOCK_KEY)
    .fetch_one(&app.db_pool)
    .await
    .expect("find retention owner backend");
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(backend_pid)
        .fetch_one(&app.db_pool)
        .await
        .expect("terminate lock owner backend");
    assert!(terminated);

    assert!(matches!(
        timeout(std::time::Duration::from_secs(3), task)
            .await
            .expect("lost owner should stop promptly")
            .expect("retention task should join"),
        Err(sqlx::Error::Protocol(_))
    ));
    assert_eq!(
        storage.deletes.load(Ordering::SeqCst),
        1,
        "owner loss must prevent subsequent old-owner object deletes"
    );

    let takeover_storage = BlockingStorage::default();
    assert!(matches!(
        timeout(
            std::time::Duration::from_secs(3),
            run_retention_pass_after_contention(
                &app.db_pool,
                &takeover_storage,
                &CancellationToken::new(),
            )
        )
        .await
        .expect("another node should take ownership promptly")
        .expect("takeover pass"),
        RetentionPassOutcome::Completed { .. }
    ));
    let remains: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM files WHERE key = $1)")
        .bind(&key)
        .fetch_one(&app.db_pool)
        .await
        .expect("check row after takeover");
    assert!(!remains, "takeover should finish file cleanup");
}

#[tokio::test]
async fn terminating_owner_cancels_blocked_database_cleanup_before_takeover() {
    let _serial = RETENTION_TEST_LOCK.lock().await;
    let app = spawn_app().await;
    app.state.shutdown.cancel();
    sleep(Duration::from_millis(200)).await;
    let peer = peer_pool(&app).await;
    let user = create_test_user(&app.db_pool, "retention-db-owner").await;
    let team = create_test_team(&app.db_pool, &user, "retention-db-team").await;
    let channel = create_test_channel(&app.db_pool, &team, &user, "retention-db-channel").await;
    sqlx::query(
        "UPDATE server_config SET compliance = jsonb_set( \
         jsonb_set(compliance, '{message_retention_days}', '1'::jsonb), \
         '{file_retention_days}', '0'::jsonb) WHERE id = 'default'",
    )
    .execute(&app.db_pool)
    .await
    .expect("configure message retention");
    let post_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO posts (channel_id, user_id, message, created_at) \
         VALUES ($1, $2, 'old retention row', now() - interval '2 days') RETURNING id",
    )
    .bind(channel.id)
    .bind(user.id)
    .fetch_one(&app.db_pool)
    .await
    .expect("seed expired post");

    let mut blocker = app.db_pool.begin().await.expect("begin row blocker");
    sqlx::query("SELECT id FROM posts WHERE id = $1 FOR UPDATE")
        .bind(post_id)
        .fetch_one(&mut *blocker)
        .await
        .expect("lock expired post");

    let task_db = peer.clone();
    let task = tokio::spawn(async move {
        run_retention_pass_after_contention(
            &task_db,
            &BlockingStorage::default(),
            &CancellationToken::new(),
        )
        .await
    });

    let owner_pid = timeout(Duration::from_secs(5), async {
        loop {
            let pid: Option<i32> = sqlx::query_scalar(
                "SELECT a.pid FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
                 WHERE l.locktype = 'advisory' AND l.granted \
                 AND l.classid = ((($1 >> 32) & 4294967295)::oid) \
                 AND l.objid = (($1 & 4294967295)::oid) AND l.objsubid = 1 \
                 AND a.wait_event_type = 'Lock' AND a.query ILIKE '%DELETE FROM posts%' \
                 AND a.pid <> pg_backend_pid() LIMIT 1",
            )
            .bind(RETENTION_WORKER_LOCK_KEY)
            .fetch_optional(&app.db_pool)
            .await
            .expect("inspect blocked owner query");
            if let Some(pid) = pid {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("owner should run cleanup on its lock-owning backend");

    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(owner_pid)
        .fetch_one(&app.db_pool)
        .await
        .expect("terminate lock-owning backend");
    assert!(terminated);
    assert!(
        timeout(Duration::from_secs(3), task)
            .await
            .expect("terminated owner query should stop promptly")
            .expect("retention task should join")
            .is_err(),
        "terminated owner must not report a completed pass"
    );

    let old_query_still_running: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1 \
         AND query ILIKE '%DELETE FROM posts%')",
    )
    .bind(owner_pid)
    .fetch_one(&app.db_pool)
    .await
    .expect("check old cleanup query stopped");
    assert!(
        !old_query_still_running,
        "owner termination must stop its in-flight SQL"
    );

    blocker.commit().await.expect("release row blocker");
    assert!(matches!(
        timeout(
            Duration::from_secs(3),
            run_retention_pass_after_contention(
                &app.db_pool,
                &BlockingStorage::default(),
                &CancellationToken::new(),
            )
        )
        .await
        .expect("takeover should finish in bounded time")
        .expect("takeover pass"),
        RetentionPassOutcome::Completed { .. }
    ));
    let remains: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
        .bind(post_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("check post after takeover");
    assert!(!remains, "takeover should delete the expired post");
}
