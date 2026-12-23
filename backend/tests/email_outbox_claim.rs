//! A candidate can change between the outbox scan and the delivery attempt.

use chrono::{DateTime, Duration, Utc};
use rustchat::jobs::email_worker::{claim_due_email, EmailWorker, EmailWorkerConfig};
use rustchat::models::email::EmailStatus;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

mod common;

#[tokio::test]
async fn only_one_worker_can_claim_a_due_email() -> Result<(), sqlx::Error> {
    let app = common::spawn_app().await;
    // Keep the application poller out of the race between the two claimants.
    app.state.shutdown.cancel();
    let db = &app.db_pool;
    let peer = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*db.connect_options()).clone())
        .await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO email_outbox (recipient_email, subject, source_ip)
         VALUES ('claim@example.test', 'Concurrent delivery', '192.0.2.1') RETURNING id",
    )
    .fetch_one(db)
    .await?;

    let (first, second) = tokio::try_join!(claim_due_email(db, id), claim_due_email(&peer, id))?;
    let claimed = match (first, second) {
        (Some(row), None) | (None, Some(row)) => row,
        _ => panic!("exactly one worker should receive the message"),
    };
    assert_eq!(claimed.id, id);
    assert_eq!(claimed.source_ip.as_deref(), Some("192.0.2.1"));
    assert_eq!(claimed.status, EmailStatus::Sending);
    assert!(claim_due_email(db, id).await?.is_none());

    // A worker holding an old candidate ID must respect a newly scheduled retry.
    sqlx::query(
        "UPDATE email_outbox SET status = 'queued',
         next_attempt_at = NOW() + INTERVAL '1 hour' WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    assert!(claim_due_email(&peer, id).await?.is_none());
    sqlx::query("UPDATE email_outbox SET next_attempt_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    assert!(claim_due_email(&peer, id).await?.is_some());

    sqlx::query("UPDATE email_outbox SET status = 'sent', sent_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    assert!(claim_due_email(db, id).await?.is_none());
    Ok(())
}

async fn event_count(db: &sqlx::PgPool, id: Uuid, event_type: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM email_events WHERE outbox_id = $1 AND event_type = $2")
        .bind(id)
        .bind(event_type)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn stale_worker_outcomes_cannot_overwrite_newer_claim() -> Result<(), sqlx::Error> {
    let app = common::spawn_app().await;
    app.state.shutdown.cancel();
    let db = &app.db_pool;
    let peer = PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*db.connect_options()).clone())
        .await?;
    let worker_a = EmailWorker::new(
        db.clone(),
        EmailWorkerConfig::default(),
        "test-key".to_string(),
    );
    let worker_b = EmailWorker::new(
        peer.clone(),
        EmailWorkerConfig::default(),
        "test-key".into(),
    );

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO email_outbox (recipient_email, subject, source_ip)
         VALUES ('fence-sent@example.test', 'Fenced delivery', '192.0.2.2') RETURNING id",
    )
    .fetch_one(db)
    .await?;

    let a_row = claim_due_email(db, id).await?.expect("A claims due email");
    // Trigger and statement NOW() share the transaction timestamp.
    let stored_updated_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM email_outbox WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await?;
    assert_eq!(stored_updated_at, a_row.updated_at);

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    sqlx::query("UPDATE email_outbox SET status = 'queued' WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    let b_row = claim_due_email(&peer, id)
        .await?
        .expect("B re-claims email");
    assert_eq!(b_row.status, EmailStatus::Sending);
    assert_ne!(b_row.updated_at, a_row.updated_at);

    assert!(!worker_a.mark_sent(&a_row, "250 OK").await?);
    assert!(
        !worker_a
            .schedule_retry(
                &a_row,
                "smtp_error",
                "timeout",
                Utc::now() + Duration::minutes(5)
            )
            .await?
    );
    assert!(
        !worker_a
            .mark_failed(&a_row, "smtp_error", "permanent timeout")
            .await?
    );

    let (status, sent_at, attempt_count, updated_at): (
        EmailStatus,
        Option<DateTime<Utc>>,
        i32,
        DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT status, sent_at, attempt_count, updated_at FROM email_outbox WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    assert_eq!(status, EmailStatus::Sending);
    assert!(sent_at.is_none());
    assert_eq!(attempt_count, 0);
    assert_eq!(updated_at, b_row.updated_at);
    assert_eq!(event_count(db, id, "sent").await, 0);
    assert_eq!(event_count(db, id, "failed").await, 0);

    assert!(worker_b.mark_sent(&b_row, "250 OK").await?);
    assert!(!worker_b.mark_sent(&b_row, "250 duplicate").await?);
    let (status, sent_at): (EmailStatus, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT status, sent_at FROM email_outbox WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await?;
    assert_eq!(status, EmailStatus::Sent);
    assert!(sent_at.is_some());
    assert_eq!(event_count(db, id, "sent").await, 1);
    Ok(())
}

#[tokio::test]
async fn stale_outcomes_cannot_overwrite_reclaimed_queued_row() -> Result<(), sqlx::Error> {
    let app = common::spawn_app().await;
    app.state.shutdown.cancel();
    let db = &app.db_pool;
    let worker_a = EmailWorker::new(
        db.clone(),
        EmailWorkerConfig::default(),
        "test-key".to_string(),
    );
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO email_outbox (recipient_email, subject, source_ip)
         VALUES ('fence-retry@example.test', 'Fenced retry', '192.0.2.3') RETURNING id",
    )
    .fetch_one(db)
    .await?;
    let a_row = claim_due_email(db, id).await?.expect("A claims due email");

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    sqlx::query("UPDATE email_outbox SET status = 'queued' WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    let requeued_updated_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM email_outbox WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await?;

    assert!(
        !worker_a
            .schedule_retry(
                &a_row,
                "smtp_error",
                "timeout",
                Utc::now() + Duration::minutes(5)
            )
            .await?
    );
    assert!(
        !worker_a
            .mark_failed(&a_row, "smtp_error", "permanent timeout")
            .await?
    );
    assert!(!worker_a.mark_sent(&a_row, "250 OK").await?);

    let (status, attempt_count, last_error, updated_at): (
        EmailStatus,
        i32,
        Option<String>,
        DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT status, attempt_count, last_error_message, updated_at FROM email_outbox WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    assert_eq!(status, EmailStatus::Queued);
    assert_eq!(attempt_count, 0);
    assert!(last_error.is_none());
    assert_eq!(updated_at, requeued_updated_at);
    assert_eq!(event_count(db, id, "failed").await, 0);
    assert_eq!(event_count(db, id, "sent").await, 0);
    Ok(())
}
