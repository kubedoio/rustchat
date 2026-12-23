//! Email Worker
//!
//! Background worker that processes the email outbox queue.
//! Handles retries with exponential backoff, rate limiting, and error tracking.

use chrono::{Duration, Utc};
use sqlx::PgPool;
use tokio::time::interval;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn, Instrument};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use uuid::Uuid;

use crate::middleware::request_id::traceparent_parent_context;
use crate::models::email::{EmailEventType, EmailOutbox, MailProviderSettings};
use crate::services::email_provider::{EmailAddress, EmailContent, SmtpProvider};
use crate::services::email_service::{extract_trace_context, EmailTraceContext};

// EmailOutbox represents PostgreSQL INET as text. Use the same projection
// during claiming and event recording, including rows with an origin address.
const OUTBOX_COLUMNS: &str = "
    id, tenant_id, workflow_key, template_family_id, template_version, locale,
    recipient_email, recipient_user_id, subject, body_text, body_html, payload_json,
    headers_json, status, priority, scheduled_at, send_after, attempt_count,
    max_attempts, next_attempt_at, last_error_category, last_error_message,
    provider_id, provider_message_id, sent_at, throttle_key, created_at, updated_at,
    created_by, host(source_ip) AS source_ip, source_service";

/// Claim only a still-due candidate. A concurrent update makes PostgreSQL
/// recheck the predicates before returning the row to the winning worker.
/// The lease starts here so later candidates do not age while waiting for SMTP.
pub async fn claim_due_email(db: &PgPool, id: Uuid) -> Result<Option<EmailOutbox>, sqlx::Error> {
    sqlx::query_as(&format!(
        r#"
        UPDATE email_outbox
        SET status = 'sending', updated_at = NOW()
        WHERE id = $1 AND status = 'queued'
          AND (scheduled_at IS NULL OR scheduled_at <= NOW())
          AND (send_after IS NULL OR send_after <= NOW())
          AND (next_attempt_at IS NULL OR next_attempt_at <= NOW())
        RETURNING {OUTBOX_COLUMNS}
        "#
    ))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Configuration for the email worker
#[derive(Debug, Clone)]
pub struct EmailWorkerConfig {
    /// How often to check for new emails (seconds)
    pub poll_interval_secs: u64,
    /// How many emails to process per batch
    pub batch_size: i64,
    /// Maximum retry attempts
    pub max_retries: i32,
    /// Base delay for exponential backoff (seconds)
    pub retry_base_delay_secs: i64,
    /// Maximum delay between retries (seconds)
    pub retry_max_delay_secs: i64,
    /// Whether to process scheduled emails
    pub process_scheduled: bool,
    /// Rate limit: max emails per second per provider
    pub rate_limit_per_second: f64,
}

impl Default for EmailWorkerConfig {
    fn default() -> Self {
        Self {
            poll_interval_secs: 10,
            batch_size: 100,
            max_retries: 3,
            retry_base_delay_secs: 60,
            retry_max_delay_secs: 3600,
            process_scheduled: true,
            rate_limit_per_second: 10.0,
        }
    }
}

/// Statistics from a worker run
#[derive(Debug, Default)]
pub struct WorkerStats {
    pub processed: u64,
    pub sent: u64,
    pub failed: u64,
    pub rate_limited: u64,
    pub quiet_hours_delayed: u64,
}

/// Email worker
pub struct EmailWorker {
    db: PgPool,
    config: EmailWorkerConfig,
    encryption_key: String,
}

impl EmailWorker {
    /// Create a new email worker
    pub fn new(db: PgPool, config: EmailWorkerConfig, encryption_key: String) -> Self {
        Self {
            db,
            config,
            encryption_key,
        }
    }

    /// Run the worker loop, exiting cleanly when `shutdown` is cancelled.
    pub async fn run(&self, shutdown: CancellationToken) {
        info!(
            "Email worker started (poll_interval={}s, batch_size={})",
            self.config.poll_interval_secs, self.config.batch_size
        );

        let mut interval = interval(tokio::time::Duration::from_secs(
            self.config.poll_interval_secs,
        ));

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = interval.tick() => {}
            }

            match self.process_batch().await {
                Ok(stats) => {
                    if stats.processed > 0 {
                        info!(
                            "Email batch processed: {} sent, {} failed, {} rate_limited",
                            stats.sent, stats.failed, stats.rate_limited
                        );
                    }
                }
                Err(e) => {
                    error!("Email worker error: {}", e);
                }
            }
        }
    }

    /// Process a batch of pending emails
    async fn process_batch(&self) -> Result<WorkerStats, sqlx::Error> {
        let mut stats = WorkerStats::default();

        // Crash recovery first: if a previous worker run died between
        // marking a row `sending` and completing delivery, that row would
        // otherwise be stuck (and the email silently lost) forever.
        let reclaimed = self.reclaim_stale_sending().await?;
        if reclaimed > 0 {
            warn!(
                reclaimed,
                "Reclaimed emails stuck in 'sending' after a worker crash"
            );
        }

        // Get pending emails
        let pending = self.pending_email_ids().await?;

        if pending.is_empty() {
            return Ok(stats);
        }

        debug!("Processing {} pending emails", pending.len());

        for id in pending {
            let Some(email) = claim_due_email(&self.db, id).await? else {
                continue;
            };
            match self.process_email(email).await {
                Ok(()) => {
                    stats.processed += 1;
                    stats.sent += 1;
                }
                Err(WorkerError::RateLimited) => {
                    stats.rate_limited += 1;
                }
                Err(WorkerError::QuietHours) => {
                    stats.quiet_hours_delayed += 1;
                }
                Err(WorkerError::StaleOutcome) => {}
                Err(e) => {
                    error!("Failed to process email: {}", e);
                    stats.failed += 1;
                }
            }

            // Small delay to respect rate limits
            tokio::time::sleep(tokio::time::Duration::from_millis(
                (1000.0 / self.config.rate_limit_per_second) as u64,
            ))
            .await;
        }

        Ok(stats)
    }

    /// Get pending emails from the outbox
    async fn pending_email_ids(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        let now = Utc::now();

        let emails: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id FROM email_outbox
            WHERE status = 'queued'
              AND (scheduled_at IS NULL OR scheduled_at <= $1)
              AND (send_after IS NULL OR send_after <= $1)
              AND (next_attempt_at IS NULL OR next_attempt_at <= $1)
            ORDER BY 
                CASE priority 
                    WHEN 'high' THEN 1 
                    WHEN 'normal' THEN 2 
                    WHEN 'low' THEN 3 
                END,
                created_at ASC
            LIMIT $2
            "#,
        )
        .bind(now)
        .bind(self.config.batch_size)
        .fetch_all(&self.db)
        .await?;

        Ok(emails)
    }

    /// Reset rows stuck in `sending` past the lease window back to `queued`.
    ///
    /// Crash recovery, mirroring `integration_outbox::reclaim_stale_in_flight`:
    /// if the worker dies after marking an email `sending` but before the
    /// delivery attempt finishes, the row would never be picked up again
    /// (`pending_email_ids` only selects `queued`). Retrying after the lease
    /// is safe: a delivery that actually completed before the crash is, at
    /// worst, re-sent — the same posture as the existing retry logic for
    /// transient send failures.
    async fn reclaim_stale_sending(&self) -> Result<u64, sqlx::Error> {
        /// Lease window: comfortably above one batch (rate-limited) send
        /// plus provider timeouts, but short enough to recover quickly.
        const SENDING_LEASE_SECS: f64 = 600.0;

        let result = sqlx::query(
            r#"
            UPDATE email_outbox
            SET status = 'queued', updated_at = NOW()
            WHERE status = 'sending'
              AND updated_at < NOW() - make_interval(secs => $1)
            "#,
        )
        .bind(SENDING_LEASE_SECS)
        .execute(&self.db)
        .await?;
        Ok(result.rows_affected())
    }

    /// Process a single email
    ///
    /// The attempt span resumes the server-owned `_rustchat_trace` stored at
    /// enqueue time as a remote parent. Without a usable context this is a root
    /// span; payload contents are never attached or logged.
    async fn process_email(&self, email: EmailOutbox) -> Result<(), WorkerError> {
        let trace = extract_trace_context(&email.payload_json.0);
        let span = email_attempt_span(email.id, trace.as_ref());
        self.process_email_inner(email).instrument(span).await
    }

    async fn process_email_inner(&self, email: EmailOutbox) -> Result<(), WorkerError> {
        // Get provider
        let (provider, provider_settings) = match self
            .get_or_create_provider(email.provider_id, email.tenant_id)
            .await
        {
            Ok(provider_and_settings) => provider_and_settings,
            Err(e) => {
                if !self.handle_delivery_error(&email, &e.to_string()).await? {
                    return Err(WorkerError::StaleOutcome);
                }
                return Err(e);
            }
        };

        // Build addresses
        let from = EmailAddress::with_name(
            &provider_settings.from_address,
            &provider_settings.from_name,
        );
        let to = EmailAddress::new(&email.recipient_email);

        // Build content
        let content = EmailContent {
            subject: email.subject.clone(),
            body_text: email.body_text.clone().unwrap_or_default(),
            body_html: email.body_html.clone(),
            headers: vec![], // Could extract from headers_json
        };

        // Try to send
        match provider.send_email(&from, &to, &content).await {
            Ok(result) => {
                // Success. Deliberately do not log the recipient or payload:
                // outbox payloads may contain message content and links.
                if !self.mark_sent(&email, &result.server_response).await? {
                    return Err(WorkerError::StaleOutcome);
                }
                info!("Email sent: id={}", email.id);
                Ok(())
            }
            Err(e) => {
                if !self.handle_delivery_error(&email, &e.to_string()).await? {
                    return Err(WorkerError::StaleOutcome);
                }
                Err(WorkerError::Provider(e.to_string()))
            }
        }
    }

    async fn handle_delivery_error(
        &self,
        email: &EmailOutbox,
        error_msg: &str,
    ) -> Result<bool, sqlx::Error> {
        let error_category = classify_error(error_msg);

        // Check if we should retry
        let applied = if email.attempt_count < email.max_attempts.min(self.config.max_retries) {
            let next_attempt = calculate_backoff(
                email.attempt_count,
                self.config.retry_base_delay_secs,
                self.config.retry_max_delay_secs,
            );

            if self
                .schedule_retry(email, &error_category, error_msg, next_attempt)
                .await?
            {
                warn!(
                    "Email failed, scheduled retry: id={}, attempt={}/{}, next_attempt={}",
                    email.id,
                    email.attempt_count + 1,
                    email.max_attempts,
                    next_attempt
                );
                true
            } else {
                debug!("Ignoring stale email retry outcome: id={}", email.id);
                false
            }
        } else {
            // Max retries exceeded
            if self.mark_failed(email, &error_category, error_msg).await? {
                error!(
                    "Email failed permanently: id={}, attempts={}, error={}",
                    email.id, email.attempt_count, error_msg
                );
                true
            } else {
                debug!("Ignoring stale email failed outcome: id={}", email.id);
                false
            }
        };

        Ok(applied)
    }

    /// Get or create a mail provider
    async fn get_or_create_provider(
        &self,
        provider_id: Option<Uuid>,
        tenant_id: Option<Uuid>,
    ) -> Result<(SmtpProvider, MailProviderSettings), WorkerError> {
        // First, determine which provider to use
        let settings = if let Some(id) = provider_id {
            // Use specific provider
            self.get_provider_settings(id).await?
        } else {
            // Get default provider for tenant
            self.get_default_provider(tenant_id).await?
        };

        let settings = settings
            .ok_or_else(|| WorkerError::Configuration("No mail provider available".to_string()))?;

        // Create new provider
        let provider = SmtpProvider::new(settings.clone(), &self.encryption_key)
            .await
            .map_err(|e| WorkerError::Configuration(format!("Failed to create provider: {}", e)))?;

        Ok((provider, settings))
    }

    /// Get provider settings by ID
    async fn get_provider_settings(
        &self,
        id: Uuid,
    ) -> Result<Option<MailProviderSettings>, sqlx::Error> {
        let settings: Option<MailProviderSettings> =
            sqlx::query_as("SELECT * FROM mail_provider_settings WHERE id = $1 AND enabled = true")
                .bind(id)
                .fetch_optional(&self.db)
                .await?;

        Ok(settings)
    }

    /// Get default provider for tenant
    async fn get_default_provider(
        &self,
        tenant_id: Option<Uuid>,
    ) -> Result<Option<MailProviderSettings>, sqlx::Error> {
        let settings: Option<MailProviderSettings> = sqlx::query_as(
            r#"
            SELECT * FROM mail_provider_settings
            WHERE (tenant_id = $1 OR (tenant_id IS NULL AND $1 IS NULL))
              AND enabled = true
              AND is_default = true
            ORDER BY tenant_id NULLS LAST
            LIMIT 1
            "#,
        )
        .bind(tenant_id)
        .fetch_optional(&self.db)
        .await?;

        if settings.is_some() {
            return Ok(settings);
        }

        // If no default, try any enabled provider in the same scope first.
        let any: Option<MailProviderSettings> = sqlx::query_as(
            r#"
            SELECT * FROM mail_provider_settings
            WHERE (tenant_id = $1 OR (tenant_id IS NULL AND $1 IS NULL))
              AND enabled = true
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(tenant_id)
        .fetch_optional(&self.db)
        .await?;
        if any.is_some() {
            return Ok(any);
        }

        // If tenant-specific lookup failed, fall back to global provider.
        if tenant_id.is_some() {
            let global_default: Option<MailProviderSettings> = sqlx::query_as(
                r#"
                SELECT * FROM mail_provider_settings
                WHERE tenant_id IS NULL
                  AND enabled = true
                  AND is_default = true
                ORDER BY created_at ASC
                LIMIT 1
                "#,
            )
            .fetch_optional(&self.db)
            .await?;
            if global_default.is_some() {
                warn!(
                    tenant_id = ?tenant_id,
                    "No tenant-specific mail provider configured; falling back to global default provider"
                );
                return Ok(global_default);
            }

            let global_any: Option<MailProviderSettings> = sqlx::query_as(
                r#"
                SELECT * FROM mail_provider_settings
                WHERE tenant_id IS NULL
                  AND enabled = true
                ORDER BY created_at ASC
                LIMIT 1
                "#,
            )
            .fetch_optional(&self.db)
            .await?;
            if global_any.is_some() {
                warn!(
                    tenant_id = ?tenant_id,
                    "No tenant-specific mail provider configured; falling back to first enabled global provider"
                );
                return Ok(global_any);
            }
        }

        Ok(None)
    }

    /// Mark email as sent, only if this worker still holds the claim lease.
    pub async fn mark_sent(
        &self,
        email: &EmailOutbox,
        _server_response: &str,
    ) -> Result<bool, sqlx::Error> {
        let now = Utc::now();

        let result = sqlx::query(
            r#"
            UPDATE email_outbox SET
                status = 'sent',
                sent_at = $2,
                updated_at = NOW()
            WHERE id = $1 AND status = 'sending' AND updated_at = $3
            "#,
        )
        .bind(email.id)
        .bind(now)
        .bind(email.updated_at)
        .execute(&self.db)
        .await?;

        if result.rows_affected() == 1 {
            self.record_event(email.id, EmailEventType::Sent, None, None)
                .await?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Schedule a retry, only if this worker still holds the claim lease.
    pub async fn schedule_retry(
        &self,
        email: &EmailOutbox,
        error_category: &str,
        error_message: &str,
        next_attempt: chrono::DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"
            UPDATE email_outbox SET
                status = 'queued',
                attempt_count = attempt_count + 1,
                next_attempt_at = $2,
                last_error_category = $3,
                last_error_message = $4,
                updated_at = NOW()
            WHERE id = $1 AND status = 'sending' AND updated_at = $5
            "#,
        )
        .bind(email.id)
        .bind(next_attempt)
        .bind(error_category)
        .bind(error_message)
        .bind(email.updated_at)
        .execute(&self.db)
        .await?;

        if result.rows_affected() == 1 {
            self.record_event(
                email.id,
                EmailEventType::Failed,
                Some(error_category),
                Some(error_message),
            )
            .await?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Mark email as permanently failed, only if this worker still holds the claim lease.
    pub async fn mark_failed(
        &self,
        email: &EmailOutbox,
        error_category: &str,
        error_message: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"
            UPDATE email_outbox SET
                status = 'failed',
                last_error_category = $2,
                last_error_message = $3,
                updated_at = NOW()
            WHERE id = $1 AND status = 'sending' AND updated_at = $4
            "#,
        )
        .bind(email.id)
        .bind(error_category)
        .bind(error_message)
        .bind(email.updated_at)
        .execute(&self.db)
        .await?;

        if result.rows_affected() == 1 {
            self.record_event(
                email.id,
                EmailEventType::Failed,
                Some(error_category),
                Some(error_message),
            )
            .await?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Record an email event
    async fn record_event(
        &self,
        outbox_id: Uuid,
        event_type: EmailEventType,
        error_category: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        // Get outbox info first
        let outbox: EmailOutbox = sqlx::query_as(&format!(
            "SELECT {OUTBOX_COLUMNS} FROM email_outbox WHERE id = $1"
        ))
        .bind(outbox_id)
        .fetch_one(&self.db)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO email_events (
                outbox_id, tenant_id, workflow_key, event_type,
                recipient_email, recipient_user_id, template_family_id, template_version, locale,
                provider_id, error_category, error_message
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            "#,
        )
        .bind(outbox_id)
        .bind(outbox.tenant_id)
        .bind(&outbox.workflow_key)
        .bind(event_type.as_str())
        .bind(&outbox.recipient_email)
        .bind(outbox.recipient_user_id)
        .bind(outbox.template_family_id)
        .bind(outbox.template_version)
        .bind(&outbox.locale)
        .bind(outbox.provider_id)
        .bind(error_category)
        .bind(error_message)
        .execute(&self.db)
        .await?;

        Ok(())
    }
}

/// Build the span for one delivery attempt.
///
/// A valid `traceparent` stored with the outbox row becomes the span's remote
/// parent. When no OpenTelemetry layer is installed (OTLP export disabled),
/// `set_parent` is a harmless no-op and the span remains a root span carrying
/// the stored `request_id` (when available). Span fields never include payload
/// contents.
pub fn email_attempt_span(outbox_id: Uuid, trace: Option<&EmailTraceContext>) -> tracing::Span {
    let span = tracing::info_span!(
        "email_worker.attempt",
        request_id = tracing::field::Empty,
        outbox_id = %outbox_id,
    );

    if let Some(request_id) = trace.and_then(|trace| trace.request_id.as_deref()) {
        span.record("request_id", request_id);
    }

    if let Some(traceparent) = trace.and_then(|trace| trace.traceparent.as_deref()) {
        match traceparent_parent_context(traceparent) {
            Some(parent) => {
                if let Err(error) = span.set_parent(parent) {
                    debug!(error = %error, "could not resume stored trace context");
                }
            }
            None => {
                debug!("stored traceparent is not a valid W3C trace context; using root span")
            }
        }
    }

    span
}

/// Errors specific to the worker
#[derive(Debug)]
#[allow(dead_code)]
enum WorkerError {
    Database(sqlx::Error),
    Configuration(String),
    Provider(String),
    RateLimited,
    QuietHours,
    StaleOutcome,
}

impl From<sqlx::Error> for WorkerError {
    fn from(e: sqlx::Error) -> Self {
        WorkerError::Database(e)
    }
}

impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkerError::Database(e) => write!(f, "Database error: {}", e),
            WorkerError::Configuration(msg) => write!(f, "Configuration error: {}", msg),
            WorkerError::Provider(msg) => write!(f, "Provider error: {}", msg),
            WorkerError::RateLimited => write!(f, "Rate limited"),
            WorkerError::QuietHours => write!(f, "In quiet hours"),
            WorkerError::StaleOutcome => write!(f, "stale email claim outcome ignored"),
        }
    }
}

/// Calculate exponential backoff
fn calculate_backoff(
    attempt_count: i32,
    base_delay_secs: i64,
    max_delay_secs: i64,
) -> chrono::DateTime<Utc> {
    let delay = base_delay_secs * (2_i64.pow(attempt_count as u32));
    let delay = delay.min(max_delay_secs);

    // Add some jitter (±10%)
    let jitter = (delay as f64 * 0.1) as i64;
    let delay = delay + rand::random::<i64>().rem_euclid(jitter * 2) - jitter;

    Utc::now() + Duration::seconds(delay)
}

/// Classify an error message
fn classify_error(error: &str) -> String {
    let lower = error.to_lowercase();

    if lower.contains("authentication") || lower.contains("auth") || lower.contains("535") {
        "auth_failed".to_string()
    } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("ssl") {
        "tls_error".to_string()
    } else if lower.contains("dns") || lower.contains("resolve") {
        "dns_error".to_string()
    } else if lower.contains("timeout") || lower.contains("timed out") {
        "timeout".to_string()
    } else if lower.contains("relay") || lower.contains("denied") || lower.contains("550") {
        "relay_denied".to_string()
    } else if lower.contains("rate") || lower.contains("throttle") || lower.contains("421") {
        "rate_limited".to_string()
    } else if lower.contains("recipient") || lower.contains("mailbox") {
        "invalid_recipient".to_string()
    } else {
        "smtp_error".to_string()
    }
}

/// Spawn the email worker as a background task.
///
/// Returns the task handle so the caller (the bootstrap runtime supervisor)
/// can join it during shutdown instead of detaching it.
pub fn spawn_email_worker(
    db: PgPool,
    config: EmailWorkerConfig,
    encryption_key: String,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut restart_delay_secs = 1u64;

        loop {
            let db_for_run = db.clone();
            let config_for_run = config.clone();
            let encryption_key_for_run = encryption_key.clone();
            let shutdown_for_run = shutdown.clone();

            let run_handle = tokio::spawn(async move {
                let worker = EmailWorker::new(db_for_run, config_for_run, encryption_key_for_run);
                worker.run(shutdown_for_run).await;
            });

            match run_handle.await {
                Ok(()) => {
                    warn!("Email worker exited unexpectedly; restarting");
                }
                Err(join_error) => {
                    error!(error = %join_error, "Email worker panicked; restarting");
                }
            }

            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(tokio::time::Duration::from_secs(restart_delay_secs)) => {}
            }
            restart_delay_secs = (restart_delay_secs * 2).min(60);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::trace::{SpanId, TraceContextExt, TracerProvider as _};
    use opentelemetry_sdk::testing::trace::new_test_exporter;
    use opentelemetry_sdk::trace::{SdkTracerProvider, SpanData};
    use tracing_subscriber::layer::SubscriberExt as _;

    const VALID_TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    /// Run `email_attempt_span` under a real tracing-opentelemetry subscriber
    /// backed by the SDK test exporter and return the exported span.
    async fn exported_attempt_span(trace: Option<&EmailTraceContext>) -> SpanData {
        let (exporter, mut exported, _shutdown) = new_test_exporter();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter)
            .build();
        let tracer = provider.tracer("email-worker-test");
        let subscriber =
            tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));

        tracing::subscriber::with_default(subscriber, || {
            let span = email_attempt_span(Uuid::nil(), trace);
            let _entered = span.enter();
        });

        provider.force_flush().expect("attempt span should flush");
        exported.recv().await.expect("attempt span should export")
    }

    #[test]
    fn spawn_email_worker_accepts_cancellation_token() {
        // Compile-time check that the public spawn API accepts a shutdown token.
        let _: fn(
            PgPool,
            EmailWorkerConfig,
            String,
            CancellationToken,
        ) -> tokio::task::JoinHandle<()> = spawn_email_worker;
    }

    #[test]
    fn stored_traceparent_resumes_remote_parent() {
        let context =
            traceparent_parent_context(VALID_TRACEPARENT).expect("valid traceparent parses");
        let span = context.span();
        let span_context = span.span_context();

        assert_eq!(
            span_context.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        assert_eq!(span_context.span_id().to_string(), "00f067aa0ba902b7");
        assert!(span_context.is_remote());
        assert!(span_context.is_sampled());
    }

    #[test]
    fn invalid_traceparent_does_not_yield_a_parent() {
        for invalid in [
            "",
            "not-a-traceparent",
            "00-00000000000000000000000000000000-0000000000000000-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        ] {
            assert!(
                traceparent_parent_context(invalid).is_none(),
                "{invalid:?} must not become a parent context"
            );
        }
    }

    #[tokio::test]
    async fn attempt_span_resumes_stored_traceparent_as_remote_parent() {
        let trace = EmailTraceContext {
            request_id: Some("worker.req-1".to_owned()),
            traceparent: Some(VALID_TRACEPARENT.to_owned()),
        };
        let span = exported_attempt_span(Some(&trace)).await;

        assert_eq!(span.name.as_ref(), "email_worker.attempt");
        assert_eq!(
            span.span_context.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        assert_eq!(
            span.parent_span_id.to_string(),
            "00f067aa0ba902b7",
            "stored traceparent span id must become the remote parent"
        );
        assert!(span.parent_span_is_remote);

        let request_id = span
            .attributes
            .iter()
            .find(|kv| kv.key.as_str() == "request_id")
            .expect("request_id attribute should be recorded");
        assert_eq!(request_id.value.as_str(), "worker.req-1");
    }

    #[tokio::test]
    async fn attempt_span_is_root_without_stored_context() {
        let span = exported_attempt_span(None).await;
        assert_eq!(
            span.parent_span_id,
            SpanId::INVALID,
            "a missing stored context must not invent a parent"
        );
    }

    #[tokio::test]
    async fn attempt_span_is_root_when_traceparent_is_absent_or_invalid() {
        for traceparent in [
            None,
            Some("00-00000000000000000000000000000000-0000000000000000-01"),
        ] {
            let trace = EmailTraceContext {
                request_id: Some("worker.req-2".to_owned()),
                traceparent: traceparent.map(str::to_owned),
            };
            let span = exported_attempt_span(Some(&trace)).await;
            assert_eq!(
                span.parent_span_id,
                SpanId::INVALID,
                "{traceparent:?} must not become a parent"
            );

            let request_id = span
                .attributes
                .iter()
                .find(|kv| kv.key.as_str() == "request_id")
                .expect("request_id attribute should be recorded");
            assert_eq!(request_id.value.as_str(), "worker.req-2");
        }
    }
}
