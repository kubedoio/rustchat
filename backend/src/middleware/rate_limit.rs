//! Rate limiting middleware
//!
//! ## Architecture
//!
//! Rate limiting in RustChat operates at two levels:
//!
//! ### 1. Entity-Level Rate Limiting (Implemented)
//! Authenticated requests (API keys) are rate limited per entity using Redis-backed
//! atomic counters. This is handled by:
//! - `services/rate_limit.rs` - RateLimitService with Lua scripts
//! - `auth/extractors.rs` - ApiKeyAuth and PolymorphicAuth call RateLimitService
//!
//! Tiers:
//! - HumanStandard: 1k req/hr
//! - AgentHigh: 10k req/hr
//! - ServiceUnlimited: no limit
//! - CIStandard: 5k req/hr
//!
//! ### 2. IP-Based Rate Limiting (Implemented)
//! Unauthenticated endpoints (login, registration, password reset) are rate limited
//! by IP address using Redis-backed fixed window counters.

use std::net::SocketAddr;

use crate::error::AppError;
use axum::{
    extract::{ConnectInfo, Request, State},
    middleware::Next,
    response::Response,
};
use deadpool_redis::redis::AsyncCommands;

/// Extract the client IP from trusted proxy headers or connection info.
///
/// Forwarding headers (`X-Forwarded-For`, `X-Real-IP`) are only honored when
/// the immediate peer address is present in `trusted_proxies`. Otherwise those
/// headers are ignored (the client could spoof them to bypass per-IP rate
/// limits) and the immediate peer address is used.
fn extract_client_ip(request: &Request, trusted_proxies: &[String]) -> Option<String> {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    client_ip_from_parts(peer, request.headers(), trusted_proxies)
}

/// Extract the client IP from a socket peer and request headers using the same
/// trusted-proxy rules as [`extract_client_ip`].
pub(crate) fn client_ip_from_parts(
    peer: Option<std::net::IpAddr>,
    headers: &axum::http::HeaderMap,
    trusted_proxies: &[String],
) -> Option<String> {
    if let Some(peer_ip) = peer {
        if peer_is_trusted_proxy(peer_ip, trusted_proxies) {
            if let Some(forwarded) = headers.get("X-Forwarded-For") {
                if let Ok(s) = forwarded.to_str() {
                    if let Some(ip) = s.split(',').next() {
                        let ip = ip.trim();
                        if !ip.is_empty() {
                            return Some(ip.to_string());
                        }
                    }
                }
            }

            if let Some(real_ip) = headers.get("X-Real-IP") {
                if let Ok(s) = real_ip.to_str() {
                    let ip = s.trim();
                    if !ip.is_empty() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }

    peer.map(|ip| ip.to_string())
}

/// Whether `peer` matches one of the configured trusted-proxy entries (an
/// exact address or a CIDR block).
fn peer_is_trusted_proxy(peer: std::net::IpAddr, trusted_proxies: &[String]) -> bool {
    trusted_proxies.iter().any(|entry| ip_matches(peer, entry))
}

fn ip_matches(ip: std::net::IpAddr, entry: &str) -> bool {
    let entry = entry.trim();
    if let Some((base, prefix)) = entry.split_once('/') {
        match (base.parse::<std::net::IpAddr>(), prefix.parse::<u8>()) {
            (Ok(base), Ok(prefix)) => cidr_contains(base, ip, prefix),
            _ => false,
        }
    } else {
        entry
            .parse::<std::net::IpAddr>()
            .map(|e| e == ip)
            .unwrap_or(false)
    }
}

fn cidr_contains(base: std::net::IpAddr, ip: std::net::IpAddr, prefix: u8) -> bool {
    use std::net::IpAddr;
    match (base, ip) {
        (IpAddr::V4(base), IpAddr::V4(ip)) => {
            let shift = (32 - u32::from(prefix.min(32))).min(32);
            let mask = if shift >= 32 { 0 } else { u32::MAX << shift };
            (u32::from(base) & mask) == (u32::from(ip) & mask)
        }
        (IpAddr::V6(base), IpAddr::V6(ip)) => {
            let shift = (128 - u32::from(prefix.min(128))).min(128);
            let mask = if shift >= 128 { 0 } else { u128::MAX << shift };
            (u128::from(base) & mask) == (u128::from(ip) & mask)
        }
        _ => false,
    }
}

/// Check an IP-based rate limit using a fixed window counter in Redis.
async fn check_ip_rate_limit(
    redis: &deadpool_redis::Pool,
    action: &str,
    ip: &str,
    window_secs: u64,
    max_requests: u64,
) -> Result<bool, AppError> {
    let mut conn = redis
        .get()
        .await
        .map_err(|e| AppError::Internal(format!("Redis connection error: {}", e)))?;

    let now = chrono::Utc::now().timestamp() as u64;
    let window = now / window_secs;
    let redis_key = format!("ratelimit:ip:{}:{}:{}", action, ip, window);

    let count: u64 = conn.incr(&redis_key, 1u64).await.map_err(AppError::Redis)?;
    let _: () = conn
        .expire(&redis_key, window_secs as i64)
        .await
        .map_err(AppError::Redis)?;

    Ok(count <= max_requests)
}

/// Rate limit middleware for registration endpoints
///
/// Limits registration attempts to 5 requests per 15 minutes per IP.
pub async fn register_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 15 * 60;
    const MAX_REQUESTS: u64 = 5;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for registration rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(&state.redis, "register", &ip, WINDOW_SECS, MAX_REQUESTS).await? {
        return Err(AppError::TooManyRequests(
            "Too many registration attempts. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

/// Rate limit middleware for auth endpoints
///
/// Limits auth attempts to 10 requests per 15 minutes per IP.
pub async fn auth_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 15 * 60;
    const MAX_REQUESTS: u64 = 10;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for auth rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(&state.redis, "auth", &ip, WINDOW_SECS, MAX_REQUESTS).await? {
        return Err(AppError::TooManyRequests(
            "Too many authentication attempts. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

/// Rate limit middleware for password reset endpoints
///
/// Limits password reset attempts to 3 requests per 15 minutes per IP.
pub async fn password_reset_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 15 * 60;
    const MAX_REQUESTS: u64 = 3;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for password reset rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(
        &state.redis,
        "password_reset",
        &ip,
        WINDOW_SECS,
        MAX_REQUESTS,
    )
    .await?
    {
        return Err(AppError::TooManyRequests(
            "Too many password reset attempts. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

/// Rate limit middleware for WebSocket endpoints
///
/// Limits WebSocket connection attempts to 20 connections per minute per IP.
pub async fn websocket_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 60;
    const MAX_REQUESTS: u64 = 20;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for websocket rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(&state.redis, "websocket", &ip, WINDOW_SECS, MAX_REQUESTS).await? {
        return Err(AppError::TooManyRequests(
            "Too many WebSocket connection attempts. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

/// Rate limit middleware for file upload endpoints
///
/// Limits file upload attempts to 30 requests per 15 minutes per IP.
pub async fn upload_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 15 * 60;
    const MAX_REQUESTS: u64 = 30;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for upload rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(&state.redis, "upload", &ip, WINDOW_SECS, MAX_REQUESTS).await? {
        return Err(AppError::TooManyRequests(
            "Too many file upload attempts. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

/// Rate limit middleware for search endpoints
///
/// Limits search requests to 60 requests per 1 minute per IP.
pub async fn search_ip_rate_limit(
    State(state): State<crate::api::AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !state.config.security.rate_limit_enabled {
        return Ok(next.run(request).await);
    }

    const WINDOW_SECS: u64 = 60;
    const MAX_REQUESTS: u64 = 60;

    let ip = match extract_client_ip(&request, &state.config.security.trusted_proxies) {
        Some(ip) => ip,
        None => {
            tracing::warn!("Unable to determine client IP for search rate limiting");
            return Ok(next.run(request).await);
        }
    };

    if !check_ip_rate_limit(&state.redis, "search", &ip, WINDOW_SECS, MAX_REQUESTS).await? {
        return Err(AppError::TooManyRequests(
            "Too many search requests. Please try again later.".to_string(),
            Some(WINDOW_SECS),
        ));
    }

    Ok(next.run(request).await)
}

// ============================================================================
// Legacy API - Kept for backward compatibility
// ============================================================================
// These types and functions are used by existing code (src/api/auth.rs, src/api/v4/users.rs).
// `check_rate_limit` provides per-account sliding window rate limiting.
// IP-level rate limiting is handled by the middleware functions above.

/// Per-account sliding-window rate limit configuration for auth endpoints
#[derive(Debug, Clone, Copy)]
pub struct RateLimitConfig {
    pub window_secs: u64,
    pub max_requests: u64,
}

impl RateLimitConfig {
    /// Create config for auth endpoints
    pub fn auth_per_minute(max_requests: u32) -> Self {
        Self {
            window_secs: 60,
            max_requests: max_requests as u64,
        }
    }
}

/// Rate limit check result for auth endpoints
#[derive(Debug, Clone, Copy)]
pub struct RateLimitResult {
    pub allowed: bool,
    pub remaining: u64,
    pub reset_at: u64,
}

/// Per-account rate limit check using a Redis sliding window.
///
/// Used by login handlers to throttle individual accounts independently of
/// IP-based limits enforced by the middleware above.
pub async fn check_rate_limit(
    redis: &deadpool_redis::Pool,
    config: &RateLimitConfig,
    key: &str,
) -> Result<RateLimitResult, AppError> {
    let now = chrono::Utc::now().timestamp();
    let window_start = now - config.window_secs as i64;
    let redis_key = format!("ratelimit:{}", key);

    let mut conn = redis
        .get()
        .await
        .map_err(|e| AppError::Internal(format!("Redis connection error: {}", e)))?;

    // Remove entries outside the sliding window
    let _: () = conn
        .zrembyscore(&redis_key, 0i64, window_start)
        .await
        .map_err(AppError::Redis)?;

    // Count remaining entries in the window
    let current_count: u64 = conn.zcard(&redis_key).await.map_err(AppError::Redis)?;

    if current_count >= config.max_requests {
        let reset_at = (now as u64) + config.window_secs;
        return Ok(RateLimitResult {
            allowed: false,
            remaining: 0,
            reset_at,
        });
    }

    // Record this attempt and set TTL
    let _: () = conn
        .zadd(&redis_key, now, now)
        .await
        .map_err(AppError::Redis)?;
    let _: () = conn
        .expire(&redis_key, config.window_secs as i64)
        .await
        .map_err(AppError::Redis)?;

    Ok(RateLimitResult {
        allowed: true,
        remaining: config.max_requests - current_count - 1,
        reset_at: (now as u64) + config.window_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::{extract_client_ip, RateLimitConfig};
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    #[test]
    fn auth_per_minute_uses_sixty_second_window() {
        let config = RateLimitConfig::auth_per_minute(10);
        assert_eq!(config.window_secs, 60);
        assert_eq!(config.max_requests, 10);
    }

    #[test]
    fn extract_client_ip_prefers_first_forwarded_for_ip_from_trusted_proxy() {
        let mut request = Request::builder()
            .header("X-Forwarded-For", "203.0.113.10, 10.0.0.2")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            443,
        )));
        let trusted = vec!["10.0.0.0/8".to_string()];

        assert_eq!(
            extract_client_ip(&request, &trusted).as_deref(),
            Some("203.0.113.10")
        );
    }

    #[test]
    fn extract_client_ip_ignores_forwarded_for_from_untrusted_peer() {
        // No trusted proxies configured (default): the spoofable forwarding
        // header must be ignored and the immediate peer address used instead,
        // so a directly-reachable client cannot rotate its IP to bypass limits.
        let mut request = Request::builder()
            .header("X-Forwarded-For", "203.0.113.10, 10.0.0.2")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 55)),
            443,
        )));
        let trusted: Vec<String> = Vec::new();

        assert_eq!(
            extract_client_ip(&request, &trusted).as_deref(),
            Some("203.0.113.55")
        );
    }

    #[test]
    fn extract_client_ip_uses_real_ip_from_trusted_proxy() {
        let mut request = Request::builder()
            .header("X-Real-IP", "203.0.113.20")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            443,
        )));
        let trusted = vec!["10.0.0.1".to_string()];

        assert_eq!(
            extract_client_ip(&request, &trusted).as_deref(),
            Some("203.0.113.20")
        );
    }

    #[test]
    fn extract_client_ip_falls_back_to_connect_info() {
        let mut request = Request::builder().body(Body::empty()).expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 30)),
            443,
        )));
        let trusted: Vec<String> = Vec::new();

        assert_eq!(
            extract_client_ip(&request, &trusted).as_deref(),
            Some("203.0.113.30")
        );
    }

    #[test]
    fn extract_client_ip_ignores_empty_forwarded_for_even_from_trusted_proxy() {
        let mut request = Request::builder()
            .header("X-Forwarded-For", "   ")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            443,
        )));
        let trusted = vec!["10.0.0.0/8".to_string()];

        assert_eq!(
            extract_client_ip(&request, &trusted).as_deref(),
            Some("10.0.0.1")
        );
    }
}
