//! A candidate can change between the outbox scan and the delivery attempt.

use rustchat::jobs::email_worker::claim_due_email;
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
