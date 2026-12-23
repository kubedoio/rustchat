use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use deadpool_redis::redis::AsyncCommands;
use rustchat::error::AppError;
use rustchat::jobs::session_lock::SessionLockOutcome;
use rustchat::services::unread_dirty_reconcile::{
    run_unread_reconcile_locked_once, run_unread_reconcile_locked_with, UNREAD_RECONCILER_LOCK_KEY,
};
use rustchat::services::unreads::sync_user_unread_cache;
use sqlx::{Connection, PgConnection};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod common;

static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    user_id: Uuid,
    channel_id: Uuid,
    team_id: Uuid,
}

impl Fixture {
    fn dirty_key(&self) -> String {
        format!("rc:unread:v2:dirty:{}", self.user_id)
    }

    fn claim_key(&self) -> String {
        format!("rc:unread:v2:dirty-claim:{}", self.user_id)
    }

    fn member(&self) -> String {
        format!("channel:{}", self.channel_id)
    }

    fn v2_hash(&self) -> String {
        format!("rc:unread:v2:uc:{}:{}", self.user_id, self.channel_id)
    }
}

async fn seed_fixture(post_count: i64) -> (common::TestApp, Fixture) {
    let mut config = common::test_config();
    config.unread.unread_v2_enabled = false;
    let mut app = common::spawn_app_with_config(config).await;
    let mut state = (*app.state).clone();
    state.shutdown = CancellationToken::new();
    app.state = Arc::new(state);

    let username = format!("ur_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let user = common::create_test_user(&app.db_pool, &username).await;
    let team = common::create_test_team(&app.db_pool, &user, "ur-team").await;
    let channel = common::create_test_channel(&app.db_pool, &team, &user, "ur-chan").await;
    for i in 0..post_count {
        sqlx::query("INSERT INTO posts (channel_id, user_id, message) VALUES ($1, $2, $3)")
            .bind(channel.id)
            .bind(user.id)
            .bind(format!("unread message {i}"))
            .execute(&app.db_pool)
            .await
            .expect("insert unread post");
    }

    (
        app,
        Fixture {
            user_id: user.id,
            channel_id: channel.id,
            team_id: team.id,
        },
    )
}

async fn key_exists(app: &common::TestApp, key: &str) -> bool {
    let mut conn = app.state.redis.get().await.expect("redis conn");
    conn.exists(key).await.expect("EXISTS")
}

async fn v2_msg_count(app: &common::TestApp, fixture: &Fixture) -> Option<i64> {
    let mut conn = app.state.redis.get().await.expect("redis conn");
    redis::cmd("HGET")
        .arg(fixture.v2_hash())
        .arg("msg_count")
        .query_async(&mut conn)
        .await
        .expect("HGET msg_count")
}

async fn cleanup_redis(app: &common::TestApp, fixture: &Fixture) {
    let mut conn = app.state.redis.get().await.expect("redis conn");
    let keys = vec![
        fixture.dirty_key(),
        fixture.claim_key(),
        format!("rc:unread:{}:{}", fixture.user_id, fixture.channel_id),
        format!("rc:unread_team:{}:{}", fixture.user_id, fixture.team_id),
        fixture.v2_hash(),
        format!("rc:unread:v2:ut:{}:{}", fixture.user_id, fixture.team_id),
    ];
    let _: () = conn.del(keys).await.expect("cleanup DEL");
}

#[tokio::test]
async fn dirty_marker_added_during_rebuild_survives() {
    let _serial = TEST_SERIAL.lock().await;
    let (app, fixture) = seed_fixture(2).await;
    let dirty_key = fixture.dirty_key();
    let member = fixture.member();
    {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        let _: i64 = redis::cmd("SADD")
            .arg(&dirty_key)
            .arg(&member)
            .query_async(&mut conn)
            .await
            .expect("seed SADD");
    }

    let dirty_for_hook = dirty_key.clone();
    let member_for_hook = member.clone();
    let target_user = fixture.user_id;
    // Hook runs after the DB cache rebuild and before claim deletion: pre-fix the
    // interleaved SADD is wiped by the unconditional DEL, post-fix it survives.
    let first = run_unread_reconcile_locked_with((*app.state).clone(), move |state, uid| {
        let dirty_key = dirty_for_hook.clone();
        let member = member_for_hook.clone();
        async move {
            sync_user_unread_cache(&state, uid).await?;
            if uid == target_user {
                let mut conn = state.redis.get().await.unwrap();
                let _: i64 = redis::cmd("SADD")
                    .arg(&dirty_key)
                    .arg(&member)
                    .query_async(&mut conn)
                    .await
                    .unwrap();
            }
            Ok(())
        }
    })
    .await
    .expect("pass 1");

    assert!(matches!(first, SessionLockOutcome::Completed(n) if n >= 1));
    assert!(
        key_exists(&app, &dirty_key).await,
        "concurrent SADD must survive"
    );
    assert!(
        !key_exists(&app, &fixture.claim_key()).await,
        "claim key must be deleted on success"
    );

    let second = run_unread_reconcile_locked_once(&app.state)
        .await
        .expect("pass 2");
    assert!(matches!(second, SessionLockOutcome::Completed(n) if n >= 1));
    assert!(!key_exists(&app, &dirty_key).await);
    assert!(!key_exists(&app, &fixture.claim_key()).await);
    assert_eq!(v2_msg_count(&app, &fixture).await, Some(2));
    let legacy: Option<i64> = {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        conn.get(format!(
            "rc:unread:{}:{}",
            fixture.user_id, fixture.channel_id
        ))
        .await
        .expect("GET legacy count")
    };
    assert_eq!(legacy, Some(2));

    cleanup_redis(&app, &fixture).await;
}

#[tokio::test]
async fn rebuild_failure_merges_claim_back_immediately() {
    let _serial = TEST_SERIAL.lock().await;
    let (app, fixture) = seed_fixture(1).await;
    let dirty_key = fixture.dirty_key();
    let member1 = fixture.member();
    let member2 = format!("channel:{}", Uuid::new_v4());
    {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        let _: i64 = redis::cmd("SADD")
            .arg(&dirty_key)
            .arg(&member1)
            .query_async(&mut conn)
            .await
            .expect("seed SADD");
    }

    let ok_count = Arc::new(AtomicUsize::new(0));
    let ok_count_hook = ok_count.clone();
    let target_user = fixture.user_id;
    let dirty_for_hook = dirty_key.clone();
    let member2_for_hook = member2.clone();
    let reconciled = run_unread_reconcile_locked_with((*app.state).clone(), move |state, uid| {
        let dirty_key = dirty_for_hook.clone();
        let member2 = member2_for_hook.clone();
        let ok_count = ok_count_hook.clone();
        async move {
            if uid == target_user {
                let mut conn = state.redis.get().await.unwrap();
                let _: i64 = redis::cmd("SADD")
                    .arg(&dirty_key)
                    .arg(&member2)
                    .query_async(&mut conn)
                    .await
                    .unwrap();
                return Err(AppError::Internal("injected rebuild failure".into()));
            }
            sync_user_unread_cache(&state, uid).await?;
            ok_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .expect("failing pass returns Ok after per-user handling");
    let SessionLockOutcome::Completed(reconciled) = reconciled else {
        panic!("expected completed pass, got {reconciled:?}");
    };

    assert_eq!(reconciled, ok_count.load(Ordering::SeqCst));
    assert!(!key_exists(&app, &fixture.claim_key()).await);
    let members: HashSet<String> = {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        redis::cmd("SMEMBERS")
            .arg(&dirty_key)
            .query_async(&mut conn)
            .await
            .expect("SMEMBERS")
    };
    assert_eq!(members.len(), 2);
    assert!(members.contains(&member1) && members.contains(&member2));

    run_unread_reconcile_locked_once(&app.state)
        .await
        .expect("retry pass");
    assert!(!key_exists(&app, &dirty_key).await);
    assert_eq!(v2_msg_count(&app, &fixture).await, Some(1));

    cleanup_redis(&app, &fixture).await;
}

#[tokio::test]
async fn orphan_claim_key_from_crashed_pass_is_recovered() {
    let _serial = TEST_SERIAL.lock().await;
    let (app, fixture) = seed_fixture(1).await;
    let claim_key = fixture.claim_key();
    {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        let _: i64 = redis::cmd("SADD")
            .arg(&claim_key)
            .arg(fixture.member())
            .query_async(&mut conn)
            .await
            .expect("seed orphan claim SADD");
        assert!(!key_exists(&app, &fixture.dirty_key()).await);

        // SCAN pattern for dirty keys must not match dirty-claim: keys.
        let mut cursor = 0u64;
        loop {
            let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg("rc:unread:v2:dirty:*")
                .arg("COUNT")
                .arg(10000)
                .query_async(&mut conn)
                .await
                .expect("SCAN dirty keys");
            assert!(!keys.contains(&claim_key), "claim key matched dirty SCAN");
            if next == 0 {
                break;
            }
            cursor = next;
        }
    }

    let reconciled = run_unread_reconcile_locked_once(&app.state)
        .await
        .expect("recovery pass");
    assert!(matches!(reconciled, SessionLockOutcome::Completed(n) if n >= 1));
    assert!(!key_exists(&app, &claim_key).await);
    assert!(!key_exists(&app, &fixture.dirty_key()).await);
    assert_eq!(v2_msg_count(&app, &fixture).await, Some(1));

    cleanup_redis(&app, &fixture).await;
}

#[tokio::test]
async fn singleton_pass_lock_skips_concurrent_reconciler() {
    let _serial = TEST_SERIAL.lock().await;
    let (app, fixture) = seed_fixture(1).await;
    {
        let mut conn = app.state.redis.get().await.expect("redis conn");
        let _: i64 = redis::cmd("SADD")
            .arg(fixture.dirty_key())
            .arg(fixture.member())
            .query_async(&mut conn)
            .await
            .expect("seed SADD");
    }

    let mut lock_conn = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("lock conn");
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(UNREAD_RECONCILER_LOCK_KEY)
        .fetch_one(&mut lock_conn)
        .await
        .expect("pg_try_advisory_lock");
    assert!(locked);

    let mut state = (*app.state).clone();
    state.shutdown = CancellationToken::new();

    let skipped = run_unread_reconcile_locked_once(&state)
        .await
        .expect("locked pass while held");
    assert_eq!(skipped, SessionLockOutcome::NotOwner);
    assert!(key_exists(&app, &fixture.dirty_key()).await);

    let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
        .bind(UNREAD_RECONCILER_LOCK_KEY)
        .fetch_one(&mut lock_conn)
        .await
        .expect("pg_advisory_unlock");
    assert!(released);
    lock_conn.close().await.expect("close lock conn");

    let completed = run_unread_reconcile_locked_once(&state)
        .await
        .expect("locked pass after unlock");
    assert!(matches!(completed, SessionLockOutcome::Completed(n) if n >= 1));
    assert!(!key_exists(&app, &fixture.dirty_key()).await);
    assert_eq!(v2_msg_count(&app, &fixture).await, Some(1));

    cleanup_redis(&app, &fixture).await;
}
