//! Health check endpoints
//!
//! Provides liveness and readiness probes for Kubernetes/Docker,
//! plus metrics endpoint for Prometheus.

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use std::collections::HashMap;

use super::AppState;
use crate::db;
use crate::telemetry::metrics;

#[derive(Serialize)]
pub struct LivenessResponse {
    status: &'static str,
    version: &'static str,
    uptime_seconds: u64,
}

#[derive(Serialize)]
pub struct ReadinessResponse {
    status: &'static str,
    database: &'static str,
    redis: &'static str,
    s3: &'static str,
    checks: HashMap<String, String>,
}

#[derive(Serialize)]
pub struct MetricsResponse {
    websocket_connections: i64,
    active_users: i64,
    db_pool_saturation: f64,
}

/// Build health check routes
///
/// `/live` and `/ready` are public probes. `/metrics` (Prometheus) and
/// `/stats` (JSON) are operational surfaces and are gated by
/// [`require_metrics_token`]; when `RUSTCHAT_METRICS_TOKEN` is unset both
/// return `404` so their existence is not advertised.
pub fn router(state: AppState) -> Router<AppState> {
    let operational = Router::new()
        .route("/metrics", get(metrics_endpoint))
        .route("/stats", get(stats))
        .route_layer(middleware::from_fn_with_state(state, require_metrics_token));

    Router::new()
        .route("/live", get(liveness))
        .route("/ready", get(readiness))
        .merge(operational)
}

/// Require `Authorization: Bearer <RUSTCHAT_METRICS_TOKEN>` for the operational
/// endpoints.
///
/// * Token configured, header matches → request continues.
/// * Token configured, header missing/wrong → `401 Unauthorized` with a
///   `WWW-Authenticate: Bearer` challenge.
/// * Token unset → `404 Not Found`, exactly as if the routes did not exist.
///
/// The configured token is never logged and only ever compared in constant
/// time (see [`constant_time_eq`]).
async fn require_metrics_token(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(expected) = state
        .config
        .security
        .metrics_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let presented = bearer_token(&request);
    if presented.is_some_and(|token| constant_time_eq(token, expected)) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "Unauthorized",
        )
            .into_response()
    }
}

/// Extract the credential from a `Bearer` authorization header.
fn bearer_token(request: &Request) -> Option<&str> {
    let value = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// Constant-time token comparison.
///
/// Both values are hashed first so the comparison runs over fixed-length
/// digests: there is no early return on a length or prefix mismatch and the
/// configured token is never compared as plaintext.
fn constant_time_eq(presented: &str, expected: &str) -> bool {
    use sha2::{Digest, Sha256};

    let presented = Sha256::digest(presented.as_bytes());
    let expected = Sha256::digest(expected.as_bytes());

    let mut diff = 0u8;
    for (a, b) in presented.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Liveness probe - checks if the application is running
async fn liveness(State(state): State<AppState>) -> Json<LivenessResponse> {
    let uptime = state.start_time.elapsed().as_secs();

    Json(LivenessResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        uptime_seconds: uptime,
    })
}

/// Readiness probe - checks if dependencies are available
async fn readiness(State(state): State<AppState>) -> Result<Json<ReadinessResponse>, StatusCode> {
    let mut checks = HashMap::new();

    // Check database
    let db_healthy = db::health_check(&state.db).await;
    checks.insert(
        "database".to_string(),
        if db_healthy {
            "ok".to_string()
        } else {
            "error".to_string()
        },
    );

    // Check Redis
    let redis_healthy = check_redis(&state.redis).await;
    checks.insert(
        "redis".to_string(),
        if redis_healthy {
            "ok".to_string()
        } else {
            "error".to_string()
        },
    );

    // WebSocket hub process-local health detail (informational)
    let ws_connections = state.ws_hub.count_connections().await;
    checks.insert(
        "websocket_hub".to_string(),
        format!("ok(connections={})", ws_connections),
    );

    // Check object storage
    let s3_healthy = state.s3_client.health_check().await;
    checks.insert(
        "s3".to_string(),
        if s3_healthy {
            "ok".to_string()
        } else {
            "error".to_string()
        },
    );

    // Check migration state: no failed migrations and no pending migrations
    // compared with the migrations embedded in this binary.
    let expected_migrations = sqlx::migrate!("./migrations").iter().count() as i64;
    let migration_healthy = match sqlx::query_as::<_, (i64, i64)>(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE success = true) AS applied_count,
            COUNT(*) FILTER (WHERE success = false) AS failed_count
        FROM _sqlx_migrations
        "#,
    )
    .fetch_one(&state.db)
    .await
    {
        Ok((applied_count, failed_count)) => {
            failed_count == 0 && applied_count >= expected_migrations
        }
        Err(err) => {
            tracing::warn!(error = %err, "Failed to query migration state");
            false
        }
    };
    checks.insert(
        "migrations".to_string(),
        if migration_healthy {
            format!("ok(applied={expected_migrations})")
        } else {
            "failed".to_string()
        },
    );

    // Check email outbox lag/pressure (operational readiness signal).
    let outbox_healthy = match check_email_outbox_pressure(&state.db).await {
        Ok((queued_old, oldest_age_secs)) => {
            let healthy = queued_old < 1000 && oldest_age_secs.unwrap_or(0) < 3600;
            checks.insert(
                "email_outbox".to_string(),
                if healthy {
                    format!(
                        "ok(queued_old={}, oldest_age_secs={})",
                        queued_old,
                        oldest_age_secs.unwrap_or(0)
                    )
                } else {
                    format!(
                        "degraded(queued_old={}, oldest_age_secs={})",
                        queued_old,
                        oldest_age_secs.unwrap_or(0)
                    )
                },
            );
            healthy
        }
        Err(err) => {
            tracing::warn!(error = %err, "Failed to evaluate email outbox readiness");
            checks.insert("email_outbox".to_string(), "error".to_string());
            false
        }
    };

    let all_healthy =
        db_healthy && redis_healthy && s3_healthy && outbox_healthy && migration_healthy;

    let response = ReadinessResponse {
        status: if all_healthy { "ok" } else { "degraded" },
        database: if db_healthy {
            "connected"
        } else {
            "disconnected"
        },
        redis: if redis_healthy {
            "connected"
        } else {
            "disconnected"
        },
        s3: if s3_healthy {
            "connected"
        } else {
            "disconnected"
        },
        checks,
    };

    if all_healthy {
        Ok(Json(response))
    } else {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    }
}

/// Prometheus metrics endpoint
///
/// Refreshes the DB-pool gauges before rendering so a Prometheus scrape can
/// never observe pool values left behind by an earlier `/stats` call (or by
/// nothing at all).
async fn metrics_endpoint(State(state): State<AppState>) -> impl IntoResponse {
    let _ = refresh_db_pool_gauges(&state);

    let encoder = prometheus::TextEncoder::new();
    let metric_families = prometheus::gather();

    match encoder.encode_to_string(&metric_families) {
        Ok(metrics) => (StatusCode::OK, metrics),
        Err(e) => {
            tracing::error!("Failed to encode metrics: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to encode metrics".to_string(),
            )
        }
    }
}

/// Internal stats endpoint (JSON format)
async fn stats(State(state): State<AppState>) -> Json<MetricsResponse> {
    let ws_connections = state.ws_hub.count_connections().await as i64;
    let active_users = state.ws_hub.online_users().await.len() as i64;

    // Update gauges
    metrics::WS_ACTIVE_CONNECTIONS.set(ws_connections);
    metrics::ACTIVE_USERS.set(active_users);
    let (_, db_pool_saturation) = refresh_db_pool_gauges(&state);

    Json(MetricsResponse {
        websocket_connections: ws_connections,
        active_users,
        db_pool_saturation,
    })
}

/// Snapshot the database pool and publish the pool gauges.
///
/// Shared by `/metrics` and `/stats` so both report identical, freshly
/// computed pool values instead of duplicating (and drifting from) the
/// arithmetic. Returns `(connections_in_use, saturation_ratio)`.
fn refresh_db_pool_gauges(state: &AppState) -> (i64, f64) {
    let max_connections = state.config.db_pool.max_connections.max(1) as f64;
    let current_size = state.db.size() as f64;
    let idle = state.db.num_idle() as f64;
    let in_use = (current_size - idle).max(0.0);
    let db_pool_saturation = (in_use / max_connections).clamp(0.0, 1.0);

    metrics::DB_CONNECTIONS_ACTIVE.set(in_use as i64);
    metrics::DB_POOL_SATURATION.set(db_pool_saturation);

    (in_use as i64, db_pool_saturation)
}

/// Check Redis connectivity
pub async fn check_redis(redis: &deadpool_redis::Pool) -> bool {
    match redis.get().await {
        Ok(mut conn) => deadpool_redis::redis::cmd("PING")
            .query_async::<Option<String>>(&mut conn)
            .await
            .is_ok(),
        Err(_) => false,
    }
}

/// Check email outbox pressure.
///
/// Returns:
/// - Number of queued emails older than 15 minutes.
/// - Age (seconds) of the oldest queued email, if any.
async fn check_email_outbox_pressure(db: &sqlx::PgPool) -> Result<(i64, Option<i64>), sqlx::Error> {
    let queued_old: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint
        FROM email_outbox
        WHERE status = 'queued'
          AND created_at < NOW() - INTERVAL '15 minutes'
        "#,
    )
    .fetch_one(db)
    .await?;

    let oldest_age_secs: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT EXTRACT(EPOCH FROM (NOW() - MIN(created_at)))::bigint
        FROM email_outbox
        WHERE status = 'queued'
        "#,
    )
    .fetch_one(db)
    .await?;

    Ok((queued_old, oldest_age_secs))
}
