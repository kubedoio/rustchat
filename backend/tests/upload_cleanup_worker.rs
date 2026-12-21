//! Cross-connection ownership checks for the upload cleanup job.

use rustchat::jobs::upload_cleanup::{
    run_cleanup_pass, CleanupPassOutcome, UPLOAD_CLEANUP_LOCK_KEY,
};
use rustchat::repositories::UploadRepository;
use sqlx::{postgres::PgPoolOptions, Connection, PgConnection};
use tokio::time::{sleep, timeout, Duration};
use uuid::Uuid;

use crate::common::{create_test_channel, create_test_team, create_test_user, spawn_app};

mod common;

#[tokio::test]
async fn upload_cleanup_skips_a_locked_pass_and_takes_over_after_release() {
    check_takeover(OwnerExit::Rollback).await;
}

#[tokio::test]
async fn upload_cleanup_takes_over_after_owner_connection_loss() {
    check_takeover(OwnerExit::Disconnect).await;
}

enum OwnerExit {
    Rollback,
    Disconnect,
}

async fn check_takeover(exit: OwnerExit) {
    let app = spawn_app().await;
    let second_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*app.db_pool.connect_options()).clone())
        .await
        .expect("second independent test pool should connect");
    let user = create_test_user(&app.db_pool, "upload-cleanup-owner").await;
    let team = create_test_team(&app.db_pool, &user, "upload-cleanup-team").await;
    let channel = create_test_channel(&app.db_pool, &team, &user, "upload-cleanup-channel").await;

    // Own the socket directly so losing it cannot return it to a pool.
    let mut owner = PgConnection::connect_with(&app.db_pool.connect_options())
        .await
        .expect("owner connection should be available");
    let mut tx = owner.begin().await.expect("owner transaction should begin");
    // The application's immediate startup pass may still own the lock.
    timeout(
        Duration::from_secs(5),
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(UPLOAD_CLEANUP_LOCK_KEY)
            .execute(&mut *tx),
    )
    .await
    .expect("startup cleanup should release the lock")
    .expect("owner should acquire job lock");

    let session_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO upload_sessions (id, user_id, channel_id, filename, file_size, expires_at) \
         VALUES ($1, $2, $3, 'expired.txt', 1, NOW() - INTERVAL '1 hour')",
    )
    .bind(session_id)
    .bind(user.id)
    .bind(channel.id)
    .execute(&second_pool)
    .await
    .expect("expired upload session should be seeded while owner lock is held");
    let removed = UploadRepository::delete_expired_sessions_in_transaction(&mut tx, 500)
        .await
        .expect("owner transaction should delete the expired session");
    assert_eq!(removed, 1);

    let shutdown = tokio_util::sync::CancellationToken::new();
    let competing_pass = timeout(
        Duration::from_secs(5),
        run_cleanup_pass(&second_pool, &shutdown),
    )
    .await
    .expect("non-owner must not block on the owner's uncommitted delete")
    .expect("non-owner pass should complete without error");
    assert_eq!(competing_pass, CleanupPassOutcome::NotOwner);

    match exit {
        OwnerExit::Rollback => tx
            .rollback()
            .await
            .expect("owner rollback should release transaction lock"),
        OwnerExit::Disconnect => {
            // SQLx queues a rollback on drop. Close the socket without flushing
            // it so PostgreSQL must abort the still-open transaction.
            drop(tx);
            owner.close_hard().await.expect("disconnect owner");
        }
    }
    let rows_after_rollback: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM upload_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&second_pool)
            .await
            .expect("rolled-back session should remain");
    assert_eq!(rows_after_rollback, 1, "delete rolls back with owner lock");
    // A concurrent reader can see the row even before PostgreSQL detects the
    // disconnect. A committed delete by the next owner proves recovery.
    let takeover_pass = timeout(Duration::from_secs(5), async {
        loop {
            match run_cleanup_pass(&second_pool, &shutdown)
                .await
                .expect("next owner pass should complete")
            {
                CleanupPassOutcome::NotOwner => sleep(Duration::from_millis(25)).await,
                outcome => break outcome,
            }
        }
    })
    .await
    .expect("cleanup ownership should transfer within five seconds");
    assert_eq!(takeover_pass, CleanupPassOutcome::Completed(1));

    app.state.shutdown.cancel();
}
