//! OIDC Discovery Service
//!
//! Implements OIDC discovery (RFC 8414) with in-memory caching.

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::error::AppError;
use crate::middleware::reliability::{
    with_resilience, CircuitBreaker, CircuitError, RetryCondition, RetryConfig,
};
use crate::services::webhooks::{
    hardened_http_client, validate_hardened_url, HardenedClientPolicy, HardenedUrlError,
};

/// Maximum accepted OIDC discovery document size.
pub(crate) const MAX_OIDC_DISCOVERY_BYTES: usize = 256 * 1024;
/// Maximum accepted JWKS document size.
pub(crate) const MAX_OIDC_JWKS_BYTES: usize = 1024 * 1024;
/// Maximum accepted token endpoint response size.
pub(crate) const MAX_OIDC_TOKEN_BYTES: usize = 256 * 1024;
/// Maximum accepted userinfo response size.
pub(crate) const MAX_OIDC_USERINFO_BYTES: usize = 256 * 1024;

/// Security policy for OIDC issuer and discovery-derived endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OidcEndpointPolicy {
    /// Require HTTPS for all OIDC endpoints (production default).
    pub require_https: bool,
    /// Explicit non-production test/development override allowing loopback
    /// and private network targets.
    pub allow_private_networks: bool,
}

impl OidcEndpointPolicy {
    pub fn strict() -> Self {
        Self {
            require_https: true,
            allow_private_networks: false,
        }
    }

    pub fn for_config(config: &Config) -> Self {
        Self {
            require_https: config.is_production(),
            allow_private_networks: !config.is_production() && config.oidc_allow_private_endpoints,
        }
    }

    fn client_policy(&self) -> HardenedClientPolicy {
        HardenedClientPolicy {
            allow_http: !self.require_https,
            allow_private_networks: self.allow_private_networks,
            restrict_standard_ports: false,
            timeout: Duration::from_secs(15),
        }
    }
}

/// Synchronously validate an OIDC endpoint URL (scheme, credentials, host,
/// IP-literal range, fragment). DNS resolution happens in [`hardened_endpoint_client`].
pub(crate) fn validate_oidc_endpoint_url_syntax(
    url: &str,
    policy: &OidcEndpointPolicy,
) -> Result<reqwest::Url, HardenedUrlError> {
    let parsed = validate_hardened_url(url, &policy.client_policy())?;
    if parsed.fragment().is_some() {
        return Err(HardenedUrlError::InvalidUrl);
    }
    Ok(parsed)
}

/// Validate an OIDC issuer URL (also rejects query strings).
pub(crate) fn validate_oidc_issuer_url_syntax(
    url: &str,
    policy: &OidcEndpointPolicy,
) -> Result<reqwest::Url, HardenedUrlError> {
    let parsed = validate_oidc_endpoint_url_syntax(url, policy)?;
    if parsed.query().is_some() {
        return Err(HardenedUrlError::InvalidUrl);
    }
    Ok(parsed)
}

/// Build a hardened, DNS-pinned, no-redirect HTTP client for an OIDC endpoint.
pub(crate) async fn hardened_endpoint_client(
    url: &str,
    policy: &OidcEndpointPolicy,
) -> Result<(reqwest::Client, reqwest::Url), HardenedUrlError> {
    validate_oidc_endpoint_url_syntax(url, policy)?;
    hardened_http_client(url, &policy.client_policy()).await
}

/// Read a response body with a hard size limit.
pub(crate) async fn read_limited_bytes(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, AppError> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            return Err(AppError::ExternalService(
                "OIDC response exceeded size limit".to_string(),
            ));
        }
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        tracing::warn!(error = %e, "Failed to read OIDC response body");
        AppError::ExternalService("Failed to read OIDC response".to_string())
    })? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::ExternalService(
                "OIDC response exceeded size limit".to_string(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Read and deserialize a size-limited OIDC JSON response.
pub(crate) async fn read_limited_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<T, AppError> {
    let body = read_limited_bytes(response, max_bytes).await?;
    serde_json::from_slice(&body).map_err(|e| {
        tracing::warn!(error = %e, "Failed to parse OIDC response JSON");
        AppError::ExternalService("Failed to parse OIDC response".to_string())
    })
}

/// Cached discovery result with TTL
struct CachedDiscovery {
    result: DiscoveryResult,
    fetched_at: Instant,
}

/// OIDC Discovery result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryResult {
    /// Authorization endpoint URL
    pub authorization_endpoint: String,
    /// Token endpoint URL
    pub token_endpoint: String,
    /// UserInfo endpoint URL
    pub userinfo_endpoint: Option<String>,
    /// JWKS URI for signature verification
    pub jwks_uri: String,
    /// Issuer identifier
    pub issuer: String,
    /// Supported scopes
    pub scopes_supported: Option<Vec<String>>,
    /// Supported response types
    pub response_types_supported: Option<Vec<String>>,
    /// Supported subject types
    pub subject_types_supported: Option<Vec<String>>,
    /// Supported ID token signing algorithms
    pub id_token_signing_alg_values_supported: Option<Vec<String>>,
}

/// OIDC Discovery service with caching
pub struct OidcDiscoveryService {
    /// In-memory cache: issuer_url -> cached result
    cache: Arc<DashMap<String, CachedDiscovery>>,
    /// Cache TTL (default: 1 hour)
    ttl: Duration,
    /// Outbound endpoint validation policy
    policy: OidcEndpointPolicy,
    /// Circuit breaker for outbound OIDC calls
    circuit_breaker: Arc<CircuitBreaker>,
    /// Retry policy for transient OIDC failures
    retry_config: RetryConfig,
}

impl OidcDiscoveryService {
    /// Create a new discovery service with default 1-hour TTL and strict policy.
    pub fn new() -> Self {
        Self::with_ttl_and_policy(Duration::from_secs(3600), OidcEndpointPolicy::strict())
    }

    /// Create a discovery service using the application configuration policy.
    pub fn for_config(config: &Config) -> Self {
        Self::with_ttl_and_policy(
            Duration::from_secs(3600),
            OidcEndpointPolicy::for_config(config),
        )
    }

    /// Create a new discovery service with custom TTL (strict policy).
    pub fn with_ttl(ttl: Duration) -> Self {
        Self::with_ttl_and_policy(ttl, OidcEndpointPolicy::strict())
    }

    /// Create a new discovery service with a custom policy.
    pub fn with_policy(policy: OidcEndpointPolicy) -> Self {
        Self::with_ttl_and_policy(Duration::from_secs(3600), policy)
    }

    /// Create a new discovery service with custom TTL and policy.
    pub fn with_ttl_and_policy(ttl: Duration, policy: OidcEndpointPolicy) -> Self {
        Self {
            cache: Arc::new(DashMap::new()),
            ttl,
            policy,
            circuit_breaker: CircuitBreaker::default_config("oidc-discovery"),
            retry_config: RetryConfig {
                retry_if: RetryCondition::Default,
                ..Default::default()
            },
        }
    }

    pub fn policy(&self) -> OidcEndpointPolicy {
        self.policy
    }

    async fn validate_derived_endpoint(&self, name: &str, url: &str) -> Result<(), AppError> {
        let url = url.trim();
        if url.is_empty() {
            return Err(AppError::ExternalService(format!(
                "OIDC discovery returned an empty {}",
                name
            )));
        }
        hardened_endpoint_client(url, &self.policy)
            .await
            .map(|_| ())
            .map_err(|e| {
                tracing::warn!(endpoint = name, error = %e, "OIDC discovery endpoint rejected");
                AppError::ExternalService(format!("OIDC {} rejected: {}", name, e))
            })
    }

    /// Discover OIDC configuration for an issuer
    pub async fn discover(&self, issuer_url: &str) -> Result<DiscoveryResult, AppError> {
        let issuer = issuer_url.trim().trim_end_matches('/');
        if issuer.is_empty() {
            return Err(AppError::ExternalService(
                "OIDC issuer URL is empty".to_string(),
            ));
        }
        validate_oidc_issuer_url_syntax(issuer, &self.policy)
            .map_err(|e| AppError::ExternalService(format!("OIDC issuer URL rejected: {}", e)))?;

        // Check cache first
        if let Some(cached) = self.cache.get(issuer) {
            if cached.fetched_at.elapsed() < self.ttl {
                tracing::debug!(issuer = %issuer, "Using cached OIDC discovery result");
                return Ok(cached.result.clone());
            }
            // Cache expired, remove it
            drop(cached);
            self.cache.remove(issuer);
        }

        // Fetch fresh discovery document using a hardened, DNS-pinned client.
        let discovery_url = format!("{}/.well-known/openid-configuration", issuer);
        let (client, parsed_discovery_url) = hardened_endpoint_client(&discovery_url, &self.policy)
            .await
            .map_err(|e| {
                AppError::ExternalService(format!("OIDC discovery URL rejected: {}", e))
            })?;
        tracing::debug!(url = %parsed_discovery_url, "Fetching OIDC discovery document");

        let response = with_resilience(&self.circuit_breaker, &self.retry_config, {
            let client = client.clone();
            let request_url = parsed_discovery_url.clone();
            move || {
                let client = client.clone();
                let request_url = request_url.clone();
                async move {
                    client.get(request_url).send().await.map_err(|e| {
                        tracing::warn!(error = %e, "Failed to fetch OIDC discovery document");
                        AppError::ExternalService("Failed to fetch OIDC discovery".to_string())
                    })
                }
            }
        })
        .await
        .map_err(map_circuit_error)?;

        if !response.status().is_success() {
            let status = response.status();
            tracing::warn!(status = %status, "OIDC discovery endpoint returned non-success status");
            return Err(AppError::ExternalService(format!(
                "OIDC discovery failed with status {}",
                status
            )));
        }

        let discovery: OpenIdConfiguration =
            read_limited_json(response, MAX_OIDC_DISCOVERY_BYTES).await?;

        // Validate required fields
        if discovery.authorization_endpoint.is_empty() {
            return Err(AppError::ExternalService(
                "OIDC discovery missing authorization_endpoint".to_string(),
            ));
        }
        if discovery.token_endpoint.is_empty() {
            return Err(AppError::ExternalService(
                "OIDC discovery missing token_endpoint".to_string(),
            ));
        }
        if discovery.jwks_uri.is_empty() {
            return Err(AppError::ExternalService(
                "OIDC discovery missing jwks_uri".to_string(),
            ));
        }

        // Validate issuer matches (case-sensitive exact match per OIDC spec)
        if discovery.issuer != issuer {
            tracing::warn!(
                expected_issuer = %issuer,
                discovered_issuer = %discovery.issuer,
                "OIDC discovery issuer mismatch"
            );
            return Err(AppError::ExternalService(
                "OIDC issuer mismatch".to_string(),
            ));
        }

        // Validate every discovery-derived endpoint with the same SSRF policy
        // before callers can use them for authorization/token/JWKS/userinfo.
        self.validate_derived_endpoint("authorization_endpoint", &discovery.authorization_endpoint)
            .await?;
        self.validate_derived_endpoint("token_endpoint", &discovery.token_endpoint)
            .await?;
        self.validate_derived_endpoint("jwks_uri", &discovery.jwks_uri)
            .await?;
        if let Some(ref userinfo_endpoint) = discovery.userinfo_endpoint {
            self.validate_derived_endpoint("userinfo_endpoint", userinfo_endpoint)
                .await?;
        }

        let result = DiscoveryResult {
            authorization_endpoint: discovery.authorization_endpoint,
            token_endpoint: discovery.token_endpoint,
            userinfo_endpoint: discovery.userinfo_endpoint,
            jwks_uri: discovery.jwks_uri,
            issuer: discovery.issuer,
            scopes_supported: discovery.scopes_supported,
            response_types_supported: discovery.response_types_supported,
            subject_types_supported: discovery.subject_types_supported,
            id_token_signing_alg_values_supported: discovery.id_token_signing_alg_values_supported,
        };

        // Cache the result
        self.cache.insert(
            issuer.to_string(),
            CachedDiscovery {
                result: result.clone(),
                fetched_at: Instant::now(),
            },
        );

        Ok(result)
    }

    /// Fetch JWKS from the given URI
    pub async fn fetch_jwks(&self, jwks_uri: &str) -> Result<Jwks, AppError> {
        let (client, parsed_jwks_uri) = hardened_endpoint_client(jwks_uri.trim(), &self.policy)
            .await
            .map_err(|e| AppError::ExternalService(format!("JWKS URL rejected: {}", e)))?;
        tracing::debug!(url = %parsed_jwks_uri, "Fetching JWKS");

        let response = with_resilience(&self.circuit_breaker, &self.retry_config, {
            let client = client.clone();
            let request_url = parsed_jwks_uri.clone();
            move || {
                let client = client.clone();
                let request_url = request_url.clone();
                async move {
                    client.get(request_url).send().await.map_err(|e| {
                        tracing::warn!(error = %e, "Failed to fetch JWKS");
                        AppError::ExternalService("Failed to fetch JWKS".to_string())
                    })
                }
            }
        })
        .await
        .map_err(map_circuit_error)?;

        if !response.status().is_success() {
            let status = response.status();
            tracing::warn!(status = %status, "JWKS endpoint returned non-success status");
            return Err(AppError::ExternalService(format!(
                "JWKS fetch failed with status {}",
                status
            )));
        }

        let jwks: Jwks = read_limited_json(response, MAX_OIDC_JWKS_BYTES).await?;

        Ok(jwks)
    }

    /// Clear the cache (useful for testing or admin operations)
    pub fn clear_cache(&self) {
        self.cache.clear();
    }

    /// Get cache statistics (for debugging/monitoring)
    pub fn cache_stats(&self) -> (usize, usize) {
        let total = self.cache.len();
        let expired = self
            .cache
            .iter()
            .filter(|entry| entry.fetched_at.elapsed() >= self.ttl)
            .count();
        (total, expired)
    }
}

impl Default for OidcDiscoveryService {
    fn default() -> Self {
        Self::new()
    }
}

fn map_circuit_error(err: CircuitError<AppError>) -> AppError {
    match err {
        CircuitError::Open => AppError::ExternalService(
            "OIDC endpoint temporarily unavailable (circuit open)".to_string(),
        ),
        CircuitError::Inner(inner) => inner,
    }
}

/// OpenID Connect Discovery response
/// See: https://openid.net/specs/openid-connect-discovery-1_0.html
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct OpenIdConfiguration {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub userinfo_endpoint: Option<String>,
    pub jwks_uri: String,
    #[serde(default)]
    pub scopes_supported: Option<Vec<String>>,
    #[serde(default)]
    pub response_types_supported: Option<Vec<String>>,
    #[serde(default)]
    pub subject_types_supported: Option<Vec<String>>,
    #[serde(default)]
    pub id_token_signing_alg_values_supported: Option<Vec<String>>,
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    pub claims_supported: Option<Vec<String>>,
}

/// JSON Web Key Set
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

/// JSON Web Key
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwk {
    pub kty: String,
    pub kid: Option<String>,
    #[serde(rename = "use")]
    pub use_: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub alg: Option<String>,
    pub x5c: Option<Vec<String>>,
    pub x5t: Option<String>,
    #[serde(rename = "x5t#S256")]
    pub x5t_s256: Option<String>,
    pub n: Option<String>,   // RSA modulus
    pub e: Option<String>,   // RSA exponent
    pub crv: Option<String>, // EC curve
    pub x: Option<String>,   // EC x coordinate
    pub y: Option<String>,   // EC y coordinate
    #[serde(rename = "d")]
    pub d: Option<String>, // Private key (should not be present in JWKS)
}

/// Find a signing key in JWKS by key ID
pub fn find_signing_key<'a>(jwks: &'a Jwks, kid: Option<&str>) -> Option<&'a Jwk> {
    jwks.keys.iter().find(|key| {
        // Key must be for signing
        let is_signing = key.use_.as_deref() == Some("sig") || key.use_.is_none();

        // If kid is specified, match it; otherwise return first valid signing key
        let kid_matches = kid.is_none_or(|k| key.kid.as_deref() == Some(k));

        is_signing && kid_matches
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oidc_provider_type_defaults() {
        use crate::models::SsoProviderType;

        assert_eq!(
            SsoProviderType::GitHub.default_scopes(),
            vec!["read:user", "user:email"]
        );
        assert_eq!(
            SsoProviderType::Google.default_scopes(),
            vec!["openid", "profile", "email"]
        );
        assert_eq!(
            SsoProviderType::Oidc.default_scopes(),
            vec!["openid", "profile", "email"]
        );

        assert!(SsoProviderType::Google.uses_oidc_discovery());
        assert!(SsoProviderType::Oidc.uses_oidc_discovery());
        assert!(!SsoProviderType::GitHub.uses_oidc_discovery());
    }

    #[test]
    fn test_cache_stats() {
        let service = OidcDiscoveryService::with_ttl(Duration::from_secs(3600));
        assert_eq!(service.cache_stats(), (0, 0));
    }
    fn test_policy() -> OidcEndpointPolicy {
        OidcEndpointPolicy {
            require_https: false,
            allow_private_networks: true,
        }
    }

    async fn spawn_mock(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn validates_endpoint_schemes_credentials_and_ranges() {
        let strict = OidcEndpointPolicy::strict();
        for rejected in [
            "http://1.1.1.1/.well-known/openid-configuration",
            "http://accounts.google.com/.well-known/openid-configuration",
            "ftp://1.1.1.1/token",
            "file:///etc/passwd",
            "https://user:password@1.1.1.1/token",
            "https://127.0.0.1/token",
            "https://10.0.0.1/token",
            "https://172.16.0.1/token",
            "https://192.168.1.1/token",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/token",
            "https://198.18.0.1/token",
            "https://0.1.2.3/token",
            "https://[::1]/token",
            "https://[fe80::1]/token",
            "https://[fc00::1]/token",
            "https://[::ffff:127.0.0.1]/token",
            "https://[2001:db8::1]/token",
            "https://localhost/token",
            "https://metadata.google.internal/computeMetadata/v1",
            "https://service.internal/token",
            "https://1.1.1.1/token#fragment",
        ] {
            assert!(
                validate_oidc_endpoint_url_syntax(rejected, &strict).is_err(),
                "expected strict rejection for {rejected}"
            );
        }

        assert!(validate_oidc_endpoint_url_syntax(
            "https://1.1.1.1/.well-known/openid-configuration",
            &strict
        )
        .is_ok());
        assert!(
            validate_oidc_endpoint_url_syntax("https://[2606:4700:4700::1111]/token", &strict)
                .is_ok()
        );

        let non_production = OidcEndpointPolicy {
            require_https: false,
            allow_private_networks: false,
        };
        assert!(validate_oidc_endpoint_url_syntax("http://1.1.1.1/token", &non_production).is_ok());
        assert!(
            validate_oidc_endpoint_url_syntax("http://127.0.0.1/token", &non_production).is_err()
        );
        assert!(validate_oidc_endpoint_url_syntax(
            "https://metadata.google.internal/token",
            &test_policy()
        )
        .is_err());
        assert!(
            validate_oidc_endpoint_url_syntax("http://127.0.0.1:1234/token", &test_policy())
                .is_ok()
        );
    }

    #[test]
    fn issuer_validation_rejects_query_and_fragment() {
        let policy = test_policy();
        assert!(validate_oidc_issuer_url_syntax("https://1.1.1.1/realm?x=1", &policy).is_err());
        assert!(validate_oidc_issuer_url_syntax("https://1.1.1.1/realm#frag", &policy).is_err());
        assert!(validate_oidc_issuer_url_syntax("https://1.1.1.1/realms/test", &policy).is_ok());
    }

    #[tokio::test]
    async fn discovery_rejects_private_issuer_before_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = hits.clone();
        let router = axum::Router::new().route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || {
                let hits = hits_for_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let (issuer, handle) = spawn_mock(router).await;
        let service = OidcDiscoveryService::with_policy(OidcEndpointPolicy {
            require_https: false,
            allow_private_networks: false,
        });
        let result = service.discover(&issuer).await;
        handle.abort();
        assert!(result.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn discovery_does_not_follow_redirects() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_for_route = target_hits.clone();
        let target_router = axum::Router::new().route(
            "/latest/meta-data",
            axum::routing::get(move || {
                let target_hits = target_hits_for_route.clone();
                async move {
                    target_hits.fetch_add(1, Ordering::SeqCst);
                    "secret"
                }
            }),
        );
        let (target_base, target_handle) = spawn_mock(target_router).await;

        let redirect_target = format!("{target_base}/latest/meta-data");
        let discovery_router = axum::Router::new().route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || {
                let redirect_target = redirect_target.clone();
                async move {
                    (
                        axum::http::StatusCode::FOUND,
                        [(axum::http::header::LOCATION, redirect_target)],
                    )
                }
            }),
        );
        let (issuer, discovery_handle) = spawn_mock(discovery_router).await;
        let service = OidcDiscoveryService::with_policy(test_policy());
        let result = service.discover(&issuer).await;
        discovery_handle.abort();
        target_handle.abort();

        assert!(result.is_err());
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn discovery_rejects_oversized_response() {
        let body = "x".repeat(MAX_OIDC_DISCOVERY_BYTES + 1024);
        let router = axum::Router::new().route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || {
                let body = body.clone();
                async move { body }
            }),
        );
        let (issuer, handle) = spawn_mock(router).await;
        let service = OidcDiscoveryService::with_policy(test_policy());
        let result = service.discover(&issuer).await;
        handle.abort();

        let err = result.expect_err("oversized discovery response must be rejected");
        assert!(
            err.to_string().contains("size limit"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn discovery_rejects_invalid_derived_endpoint() {
        let issuer_holder = Arc::new(std::sync::Mutex::new(String::new()));
        let issuer_for_route = issuer_holder.clone();
        let router = axum::Router::new().route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || {
                let issuer = issuer_for_route.lock().unwrap().clone();
                async move {
                    axum::Json(serde_json::json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": "http://metadata.google.internal/latest/meta-data",
                        "jwks_uri": format!("{issuer}/jwks"),
                        "userinfo_endpoint": format!("{issuer}/userinfo"),
                    }))
                }
            }),
        );
        let (issuer, handle) = spawn_mock(router).await;
        *issuer_holder.lock().unwrap() = issuer.clone();

        let service = OidcDiscoveryService::with_policy(test_policy());
        let result = service.discover(&issuer).await;
        handle.abort();

        let err = result.expect_err("invalid derived endpoint must be rejected");
        assert!(
            err.to_string().contains("token_endpoint"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn discovery_accepts_valid_local_provider_with_explicit_test_policy() {
        let issuer_holder = Arc::new(std::sync::Mutex::new(String::new()));
        let issuer_for_route = issuer_holder.clone();
        let router = axum::Router::new().route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || {
                let issuer = issuer_for_route.lock().unwrap().clone();
                async move {
                    axum::Json(serde_json::json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": format!("{issuer}/token"),
                        "jwks_uri": format!("{issuer}/jwks"),
                        "userinfo_endpoint": format!("{issuer}/userinfo"),
                    }))
                }
            }),
        );
        let (issuer, handle) = spawn_mock(router).await;
        *issuer_holder.lock().unwrap() = issuer.clone();

        let service = OidcDiscoveryService::with_policy(test_policy());
        let result = service.discover(&issuer).await.expect("discovery succeeds");
        handle.abort();

        assert_eq!(result.issuer, issuer);
        assert_eq!(result.token_endpoint, format!("{issuer}/token"));
        assert_eq!(result.jwks_uri, format!("{issuer}/jwks"));
    }
}
