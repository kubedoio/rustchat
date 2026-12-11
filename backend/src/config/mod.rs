//! Configuration module for rustchat
//!
//! Supports loading configuration from environment variables and .env files.

use anyhow::anyhow;
use serde::Deserialize;

pub mod security;

/// Application configuration
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Runtime environment (development, staging, production)
    #[serde(default = "default_environment")]
    pub environment: String,

    /// Allow permissive CORS (`Access-Control-Allow-Origin: *`) for local development.
    /// Defaults to false; never enable in production.
    #[serde(default = "default_allow_dev_cors")]
    pub allow_dev_cors: bool,

    /// Server host address
    #[serde(default = "default_host")]
    pub server_host: String,

    /// Server port
    #[serde(default = "default_port")]
    pub server_port: u16,

    /// PostgreSQL database URL
    pub database_url: String,

    /// Database connection pool configuration
    #[serde(default)]
    pub db_pool: DbPoolConfig,

    /// Redis connection URL
    #[serde(default = "default_redis_url")]
    pub redis_url: String,

    /// Require cluster websocket fan-out at startup.
    /// If true, startup fails when cluster pub/sub cannot be initialized.
    #[serde(default = "default_require_cluster_fanout")]
    pub require_cluster_fanout: bool,

    /// JWT secret key
    pub jwt_secret: String,

    /// Optional JWT issuer claim (`iss`) to embed and validate.
    #[serde(default)]
    pub jwt_issuer: Option<String>,

    /// Optional JWT audience claim (`aud`) to embed and validate.
    #[serde(default)]
    pub jwt_audience: Option<String>,

    /// Encryption key for sensitive data
    pub encryption_key: String,

    /// JWT token expiry in hours
    #[serde(default = "default_jwt_expiry")]
    pub jwt_expiry_hours: u64,

    /// Reject legacy JWTs that lack `sid`/`jti`/`ver`.
    ///
    /// Env: `AUTH_SESSION_ENFORCEMENT` (also accepted as
    /// `RUSTCHAT_AUTH_SESSION_ENFORCEMENT`). Defaults to `false` so the
    /// migration window does not sign users out on deploy. This escape hatch
    /// is temporary and must be removed before GA (target 2027-03-31).
    #[serde(default = "default_auth_session_enforcement")]
    pub auth_session_enforcement: bool,

    /// Log level (trace, debug, info, warn, error)
    #[serde(default = "default_log_level")]
    pub log_level: String,

    /// S3 endpoint URL
    #[serde(default)]
    pub s3_endpoint: Option<String>,

    /// Public S3 endpoint URL (for presigned URLs returned to clients)
    #[serde(default)]
    pub s3_public_endpoint: Option<String>,

    /// S3 bucket name
    #[serde(default = "default_s3_bucket")]
    pub s3_bucket: String,

    /// S3 access key
    #[serde(default)]
    pub s3_access_key: Option<String>,

    /// S3 secret key
    #[serde(default)]
    pub s3_secret_key: Option<String>,

    /// S3 region
    #[serde(default = "default_s3_region")]
    pub s3_region: String,

    /// Initial admin email
    #[serde(default)]
    pub admin_user: Option<String>,

    /// Initial admin password
    #[serde(default)]
    pub admin_password: Option<String>,

    /// Comma-separated CORS origin allowlist.
    /// Example: "https://chat.example.com,https://admin.example.com"
    #[serde(default)]
    pub cors_allowed_origins: Option<String>,

    /// Cloudflare Turnstile configuration
    #[serde(default)]
    pub turnstile: TurnstileConfig,

    /// Calls plugin configuration
    #[serde(default)]
    pub calls: CallsConfig,

    /// Security policy configuration
    #[serde(default)]
    pub security: SecurityConfig,

    /// Unread/read parity behavior configuration
    #[serde(default)]
    pub unread: UnreadConfig,

    /// Keycloak group sync configuration
    #[serde(default)]
    pub keycloak_sync: KeycloakSyncConfig,

    /// Messaging policy configuration
    #[serde(default)]
    pub messaging: MessagingConfig,

    /// Compatibility-oriented feature flags.
    #[serde(default)]
    pub compatibility: CompatibilityConfig,

    /// Retention job configuration.
    #[serde(default)]
    pub retention: RetentionJobConfig,

    /// Durable realtime replay configuration (ADR-009).
    #[serde(default)]
    pub realtime_replay: RealtimeReplayConfig,

    /// AI agent runtime configuration (LLM providers and tools).
    #[serde(default)]
    pub agents: AgentRuntimeConfig,

    /// Optional external integrations (Buzz bridge, ...).
    #[serde(default)]
    pub integrations: IntegrationsConfig,
}

/// Optional external integrations.
///
/// All integrations are disabled by default: RustChat runs as a fully
/// independent product unless an operator explicitly enables a bridge.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct IntegrationsConfig {
    /// Buzz relay bridge (optional, external).
    #[serde(default)]
    pub buzz: BuzzIntegrationConfig,
}

/// Buzz bridge configuration.
///
/// When disabled (the default) no Buzz worker is spawned, no mapping lookups
/// run on the post-creation path, and the admin API returns a clear error —
/// behavior is indistinguishable from a build without the integration.
#[derive(Debug, Clone, Deserialize)]
pub struct BuzzIntegrationConfig {
    /// Master switch for the Buzz bridge (env: `RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED`).
    #[serde(default)]
    pub enabled: bool,

    /// Dispatcher poll interval for due outbox rows.
    #[serde(default = "default_buzz_poll_interval_secs")]
    pub poll_interval_secs: u64,

    /// Maximum delivery attempts before a row is dead-lettered.
    #[serde(default = "default_buzz_max_attempts")]
    pub max_attempts: u32,

    /// Base delay for bounded exponential backoff (seconds).
    #[serde(default = "default_buzz_backoff_base_secs")]
    pub backoff_base_secs: u64,

    /// Maximum delay for bounded exponential backoff (seconds).
    #[serde(default = "default_buzz_backoff_max_secs")]
    pub backoff_max_secs: u64,

    /// Outbox rows claimed per dispatch cycle.
    #[serde(default = "default_buzz_batch_size")]
    pub batch_size: u32,

    /// Lease for in-flight rows; rows stuck longer are reclaimed (crash recovery).
    #[serde(default = "default_buzz_in_flight_lease_secs")]
    pub in_flight_lease_secs: u64,

    /// Whether this process runs the outbox dispatcher worker
    /// (env: `RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER`).
    ///
    /// Defaults to `true` so a single-instance deployment drains the outbox.
    /// Multi-instance deployments set this to `false` on every process except
    /// the designated drainer — delivery is `FOR UPDATE SKIP LOCKED` safe, so
    /// only one instance claims each row regardless.
    #[serde(default = "default_true")]
    pub run_dispatcher: bool,
}

impl Default for BuzzIntegrationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_interval_secs: default_buzz_poll_interval_secs(),
            max_attempts: default_buzz_max_attempts(),
            backoff_base_secs: default_buzz_backoff_base_secs(),
            backoff_max_secs: default_buzz_backoff_max_secs(),
            batch_size: default_buzz_batch_size(),
            in_flight_lease_secs: default_buzz_in_flight_lease_secs(),
            run_dispatcher: true,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_buzz_poll_interval_secs() -> u64 {
    5
}
fn default_buzz_max_attempts() -> u32 {
    10
}
fn default_buzz_backoff_base_secs() -> u64 {
    5
}
fn default_buzz_backoff_max_secs() -> u64 {
    3600
}
fn default_buzz_batch_size() -> u32 {
    20
}
fn default_buzz_in_flight_lease_secs() -> u64 {
    300
}

/// AI agent runtime configuration.
///
/// Provider and tool credentials are populated from the environment in
/// [`Config::load`] (see `apply_agent_env_overrides`) and are redacted in
/// `Debug` output so they cannot leak through logs.
#[derive(Clone, Default, Deserialize)]
pub struct AgentRuntimeConfig {
    /// OpenAI API key used for LLM completions and embeddings.
    ///
    /// Populated from `RUSTCHAT_OPENAI_API_KEY`, falling back to
    /// `OPENAI_API_KEY` for backward compatibility.
    #[serde(default)]
    pub openai_api_key: Option<String>,

    /// Tavily API key that enables the server-side web search tool.
    ///
    /// Populated from `TAVILY_API_KEY`.
    #[serde(default)]
    pub tavily_api_key: Option<String>,
}

impl std::fmt::Debug for AgentRuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRuntimeConfig")
            .field(
                "openai_api_key",
                &self.openai_api_key.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "tavily_api_key",
                &self.tavily_api_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Retention job configuration
#[derive(Debug, Clone, Deserialize)]
pub struct RetentionJobConfig {
    /// Enable periodic orphan S3 object scanning.
    #[serde(default = "default_orphan_scan_enabled")]
    pub orphan_scan_enabled: bool,

    /// How often to run the orphan scan, in hours.
    #[serde(default = "default_orphan_scan_interval_hours")]
    pub orphan_scan_interval_hours: u64,

    /// Maximum number of S3 keys to fetch per list request.
    #[serde(default = "default_orphan_scan_page_size")]
    pub orphan_scan_page_size: u32,

    /// Delay between orphan scan list pages, in milliseconds.
    #[serde(default = "default_orphan_scan_page_delay_ms")]
    pub orphan_scan_page_delay_ms: u64,

    /// Minimum age of an object before it can be considered an orphan, in
    /// seconds. This protects in-flight uploads where the S3 object is written
    /// before the `files` row is committed.
    #[serde(default = "default_orphan_scan_min_age_seconds")]
    pub orphan_scan_min_age_seconds: u64,
}

impl Default for RetentionJobConfig {
    fn default() -> Self {
        Self {
            orphan_scan_enabled: default_orphan_scan_enabled(),
            orphan_scan_interval_hours: default_orphan_scan_interval_hours(),
            orphan_scan_page_size: default_orphan_scan_page_size(),
            orphan_scan_page_delay_ms: default_orphan_scan_page_delay_ms(),
            orphan_scan_min_age_seconds: default_orphan_scan_min_age_seconds(),
        }
    }
}

/// Durable realtime replay configuration (ADR-009).
///
/// Defaults to disabled so the in-memory path remains the hot path until an
/// operator flips `REALTIME_REPLAY_ENABLED` after burn-in. Env overrides are
/// applied by `Config::apply_realtime_replay_env_overrides`, which accepts both
/// the bare `REALTIME_REPLAY_*` names and `RUSTCHAT_REALTIME_REPLAY_*`.
#[derive(Debug, Clone, Deserialize)]
pub struct RealtimeReplayConfig {
    /// Master switch for the durable replay shadow.
    #[serde(default = "default_realtime_replay_enabled")]
    pub enabled: bool,

    /// How long durable replay state is retained, in hours.
    #[serde(default = "default_realtime_replay_retention_hours")]
    pub retention_hours: u64,

    /// Cap on persisted events per connection.
    #[serde(default = "default_realtime_replay_max_events_per_connection")]
    pub max_events_per_connection: i64,

    /// Maximum unflushed tail age before a flush, in milliseconds.
    #[serde(default = "default_realtime_replay_flush_interval_ms")]
    pub flush_interval_ms: u64,

    /// Rows per flush batch.
    #[serde(default = "default_realtime_replay_flush_batch")]
    pub flush_batch: usize,
}

impl Default for RealtimeReplayConfig {
    fn default() -> Self {
        Self {
            enabled: default_realtime_replay_enabled(),
            retention_hours: default_realtime_replay_retention_hours(),
            max_events_per_connection: default_realtime_replay_max_events_per_connection(),
            flush_interval_ms: default_realtime_replay_flush_interval_ms(),
            flush_batch: default_realtime_replay_flush_batch(),
        }
    }
}

fn default_realtime_replay_enabled() -> bool {
    false
}

fn default_realtime_replay_retention_hours() -> u64 {
    24
}

fn default_realtime_replay_max_events_per_connection() -> i64 {
    10_000
}

fn default_realtime_replay_flush_interval_ms() -> u64 {
    250
}

fn default_realtime_replay_flush_batch() -> usize {
    128
}

/// Calls plugin configuration
#[derive(Debug, Clone, Deserialize)]
pub struct CallsConfig {
    /// Enable Calls plugin
    #[serde(default = "default_calls_enabled")]
    pub enabled: bool,

    /// RTC UDP port for WebRTC
    #[serde(default = "default_calls_udp_port")]
    pub udp_port: u16,

    /// RTC TCP port for WebRTC (if needed for firewall traversal)
    #[serde(default = "default_calls_tcp_port")]
    pub tcp_port: u16,

    /// ICE host override (public IP or hostname for NAT)
    #[serde(default)]
    pub ice_host_override: Option<String>,

    /// TURN server enabled (from TURN_SERVER_ENABLED env var)
    #[serde(default = "default_turn_server_enabled")]
    pub turn_server_enabled: bool,

    /// TURN server URL (from TURN_SERVER_URL env var)
    #[serde(default = "default_turn_server_url")]
    pub turn_server_url: String,

    /// TURN server username (from TURN_SERVER_USERNAME env var)
    #[serde(default)]
    pub turn_server_username: String,

    /// TURN server credential (from TURN_SERVER_CREDENTIAL env var)
    #[serde(default)]
    pub turn_server_credential: String,

    /// TURN credentials TTL in minutes
    #[serde(default = "default_turn_ttl")]
    pub turn_ttl_minutes: u64,

    /// TURN static auth secret (for REST API style ephemeral credentials)
    #[serde(default)]
    pub turn_static_auth_secret: String,

    /// STUN server URLs
    #[serde(default = "default_stun_servers")]
    pub stun_servers: Vec<String>,

    /// Call state backend mode: memory, redis, auto
    #[serde(default = "default_calls_state_backend")]
    pub state_backend: String,
}

impl Default for CallsConfig {
    fn default() -> Self {
        Self {
            enabled: default_calls_enabled(),
            udp_port: default_calls_udp_port(),
            tcp_port: default_calls_tcp_port(),
            ice_host_override: None,
            turn_server_enabled: default_turn_server_enabled(),
            turn_server_url: default_turn_server_url(),
            turn_server_username: String::new(),
            turn_server_credential: String::new(),
            turn_ttl_minutes: default_turn_ttl(),
            turn_static_auth_secret: String::new(),
            stun_servers: default_stun_servers(),
            state_backend: default_calls_state_backend(),
        }
    }
}

/// Unread/read parity configuration
#[derive(Debug, Clone, Deserialize)]
pub struct UnreadConfig {
    /// Enable unread cache v2 code paths.
    #[serde(default = "default_unread_v2_enabled")]
    pub unread_v2_enabled: bool,

    /// Enable websocket `post_unread` fan-out.
    #[serde(default = "default_post_unread_ws_enabled")]
    pub post_unread_ws_enabled: bool,

    /// Enable team unread v2 aggregation path.
    #[serde(default = "default_team_unread_v2_enabled")]
    pub team_unread_v2_enabled: bool,

    /// Enable collapsed threads semantics for unread behavior.
    #[serde(default = "default_collapsed_threads_enabled")]
    pub collapsed_threads_enabled: bool,

    /// Enable post priority/urgent mention counting.
    #[serde(default = "default_post_priority_enabled")]
    pub post_priority_enabled: bool,

    /// Auto-follow thread when marking reply unread.
    #[serde(default = "default_thread_auto_follow")]
    pub thread_auto_follow: bool,
}

impl Default for UnreadConfig {
    fn default() -> Self {
        Self {
            unread_v2_enabled: default_unread_v2_enabled(),
            post_unread_ws_enabled: default_post_unread_ws_enabled(),
            team_unread_v2_enabled: default_team_unread_v2_enabled(),
            collapsed_threads_enabled: default_collapsed_threads_enabled(),
            post_priority_enabled: default_post_priority_enabled(),
            thread_auto_follow: default_thread_auto_follow(),
        }
    }
}

/// Keycloak synchronization configuration
#[derive(Debug, Clone, Deserialize)]
pub struct KeycloakSyncConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_keycloak_provider_key")]
    pub provider_key: String,
    #[serde(default)]
    pub admin_base_url: String,
    #[serde(default)]
    pub realm: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default = "default_keycloak_interval_seconds")]
    pub interval_seconds: u64,
    #[serde(default = "default_keycloak_mapping_mode")]
    pub mapping_mode: String,
}

impl Default for KeycloakSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider_key: default_keycloak_provider_key(),
            admin_base_url: String::new(),
            realm: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            interval_seconds: default_keycloak_interval_seconds(),
            mapping_mode: default_keycloak_mapping_mode(),
        }
    }
}

/// Messaging policy configuration
#[derive(Debug, Clone, Deserialize)]
pub struct MessagingConfig {
    #[serde(default)]
    pub dm_acl_enabled: bool,
    #[serde(default = "default_status_expiry_poll_interval_seconds")]
    pub status_expiry_poll_interval_seconds: u64,
    #[serde(default = "default_max_message_length")]
    pub max_message_length: usize,
    #[serde(default = "default_max_file_count")]
    pub max_file_count: usize,
}

impl Default for MessagingConfig {
    fn default() -> Self {
        Self {
            dm_acl_enabled: false,
            status_expiry_poll_interval_seconds: default_status_expiry_poll_interval_seconds(),
            max_message_length: default_max_message_length(),
            max_file_count: default_max_file_count(),
        }
    }
}

/// Compatibility feature flags.
#[derive(Debug, Clone, Deserialize)]
pub struct CompatibilityConfig {
    /// Mirrors FeatureFlagMobileSSOCodeExchange behavior.
    #[serde(default = "default_compat_mobile_sso_code_exchange")]
    pub mobile_sso_code_exchange: bool,
}

impl Default for CompatibilityConfig {
    fn default() -> Self {
        Self {
            mobile_sso_code_exchange: default_compat_mobile_sso_code_exchange(),
        }
    }
}

fn default_compat_mobile_sso_code_exchange() -> bool {
    true
}

fn default_max_message_length() -> usize {
    4000
}

fn default_max_file_count() -> usize {
    10
}

fn default_calls_enabled() -> bool {
    false // Disabled by default
}

fn default_calls_udp_port() -> u16 {
    8443
}

fn default_calls_tcp_port() -> u16 {
    8443
}

fn default_turn_server_enabled() -> bool {
    false // Disabled by default; operators must explicitly enable and configure their own TURN server
}

fn default_turn_server_url() -> String {
    String::new() // Empty by default; set to your own TURN server when enabled
}

fn default_turn_ttl() -> u64 {
    1440 // 24 hours
}

fn default_stun_servers() -> Vec<String> {
    vec![
        "stun:stun.l.google.com:19302".to_string(),
        "stun:stun1.l.google.com:19302".to_string(),
        "stun:stun2.l.google.com:19302".to_string(),
        "stun:stun.services.mozilla.com".to_string(),
    ]
}

fn default_calls_state_backend() -> String {
    "auto".to_string()
}

fn default_unread_v2_enabled() -> bool {
    false
}

fn default_post_unread_ws_enabled() -> bool {
    true
}

fn default_team_unread_v2_enabled() -> bool {
    true
}

fn default_collapsed_threads_enabled() -> bool {
    true
}

fn default_post_priority_enabled() -> bool {
    false
}

fn default_thread_auto_follow() -> bool {
    true
}

fn default_keycloak_provider_key() -> String {
    "oidc-main".to_string()
}

fn default_keycloak_interval_seconds() -> u64 {
    300
}

fn default_keycloak_mapping_mode() -> String {
    "attributes_only".to_string()
}

fn default_status_expiry_poll_interval_seconds() -> u64 {
    5
}

/// Database connection pool configuration
#[derive(Debug, Clone, Deserialize)]
pub struct DbPoolConfig {
    /// Maximum number of connections in the pool
    #[serde(default = "default_db_pool_max_connections")]
    pub max_connections: u32,

    /// Minimum number of connections to maintain
    #[serde(default = "default_db_pool_min_connections")]
    pub min_connections: u32,

    /// Connection timeout in seconds
    #[serde(default = "default_db_pool_acquire_timeout")]
    pub acquire_timeout_secs: u64,

    /// Idle connection timeout in seconds
    #[serde(default = "default_db_pool_idle_timeout")]
    pub idle_timeout_secs: u64,

    /// Max connection lifetime in seconds
    #[serde(default = "default_db_pool_max_lifetime")]
    pub max_lifetime_secs: u64,
}

impl Default for DbPoolConfig {
    fn default() -> Self {
        Self {
            max_connections: default_db_pool_max_connections(),
            min_connections: default_db_pool_min_connections(),
            acquire_timeout_secs: default_db_pool_acquire_timeout(),
            idle_timeout_secs: default_db_pool_idle_timeout(),
            max_lifetime_secs: default_db_pool_max_lifetime(),
        }
    }
}

fn default_db_pool_max_connections() -> u32 {
    // Default: 20 connections (increased from conservative defaults)
    // Adjust based on your database capacity and load
    std::env::var("DB_POOL_MAX_CONNECTIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

fn default_db_pool_min_connections() -> u32 {
    // Default: 5 connections maintained
    std::env::var("DB_POOL_MIN_CONNECTIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
}

fn default_db_pool_acquire_timeout() -> u64 {
    // Default: 3 seconds to acquire a connection
    std::env::var("DB_POOL_ACQUIRE_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3)
}

fn default_db_pool_idle_timeout() -> u64 {
    // Default: 10 minutes
    std::env::var("DB_POOL_IDLE_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600)
}

fn default_db_pool_max_lifetime() -> u64 {
    // Default: 30 minutes
    std::env::var("DB_POOL_MAX_LIFETIME")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1800)
}

/// Security policy configuration
#[derive(Debug, Clone, Deserialize)]
pub struct SecurityConfig {
    /// OAuth token delivery method. Only `cookie` is supported.
    #[serde(default = "default_oauth_token_delivery")]
    pub oauth_token_delivery: String,

    /// Enable global rate limiting for auth endpoints
    #[serde(default = "default_rate_limit_enabled")]
    pub rate_limit_enabled: bool,

    /// Rate limit: requests per minute per IP for auth endpoints
    #[serde(default = "default_rate_limit_auth_per_minute")]
    pub rate_limit_auth_per_minute: u32,

    /// Rate limit: WebSocket connection attempts per minute per IP
    #[serde(default = "default_rate_limit_ws_per_minute")]
    pub rate_limit_ws_per_minute: u32,

    /// Trusted reverse-proxy addresses/CIDRs whose `X-Forwarded-For` /
    /// `X-Real-IP` headers are honored for per-IP rate limiting. When empty
    /// (the default), forwarding headers are ignored and the immediate peer
    /// address is used, so a directly-reachable client cannot spoof its IP to
    /// bypass throttling. Example: ["127.0.0.1", "10.0.0.0/8"].
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            oauth_token_delivery: default_oauth_token_delivery(),
            rate_limit_enabled: default_rate_limit_enabled(),
            rate_limit_auth_per_minute: default_rate_limit_auth_per_minute(),
            rate_limit_ws_per_minute: default_rate_limit_ws_per_minute(),
            trusted_proxies: Vec::new(),
        }
    }
}

fn default_oauth_token_delivery() -> String {
    // Secure-by-default: one-time code exchange flow.
    "cookie".to_string()
}

fn default_rate_limit_enabled() -> bool {
    true
}

fn default_rate_limit_auth_per_minute() -> u32 {
    10
}

fn default_rate_limit_ws_per_minute() -> u32 {
    30
}

/// Cloudflare Turnstile configuration
#[derive(Debug, Clone, Deserialize)]
pub struct TurnstileConfig {
    /// Enable Turnstile protection
    #[serde(default = "default_turnstile_enabled")]
    pub enabled: bool,
    /// Site key for frontend (public)
    #[serde(default)]
    pub site_key: String,
    /// Secret key for backend verification
    #[serde(default)]
    pub secret_key: String,
}

impl Default for TurnstileConfig {
    fn default() -> Self {
        Self {
            enabled: default_turnstile_enabled(),
            site_key: String::new(),
            secret_key: String::new(),
        }
    }
}

fn default_turnstile_enabled() -> bool {
    false // Disabled by default
}

fn default_host() -> String {
    "0.0.0.0".to_string()
}

fn default_environment() -> String {
    "production".to_string()
}

fn default_allow_dev_cors() -> bool {
    false
}

fn default_port() -> u16 {
    3000
}

fn default_redis_url() -> String {
    "redis://localhost:6379".to_string()
}

fn default_require_cluster_fanout() -> bool {
    false
}

fn default_jwt_expiry() -> u64 {
    24
}

fn default_auth_session_enforcement() -> bool {
    false
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_s3_bucket() -> String {
    "rustchat".to_string()
}

fn default_s3_region() -> String {
    "us-east-1".to_string()
}

fn default_orphan_scan_enabled() -> bool {
    false
}

fn default_orphan_scan_interval_hours() -> u64 {
    24
}

fn default_orphan_scan_page_size() -> u32 {
    1000
}

fn default_orphan_scan_page_delay_ms() -> u64 {
    100
}

fn default_orphan_scan_min_age_seconds() -> u64 {
    // Five minutes is long enough to cover the S3-write -> DB-commit window
    // for resumable and simple uploads while still allowing scans to clean up
    // stale objects promptly.
    300
}

impl Config {
    fn apply_integrations_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED") {
            self.integrations.buzz.enabled =
                parse_bool_env("RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_POLL_INTERVAL_SECS") {
            self.integrations.buzz.poll_interval_secs =
                parse_u64_env("RUSTCHAT_INTEGRATIONS_BUZZ_POLL_INTERVAL_SECS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_MAX_ATTEMPTS") {
            self.integrations.buzz.max_attempts =
                parse_u32_env("RUSTCHAT_INTEGRATIONS_BUZZ_MAX_ATTEMPTS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_BASE_SECS") {
            self.integrations.buzz.backoff_base_secs =
                parse_u64_env("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_BASE_SECS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_MAX_SECS") {
            self.integrations.buzz.backoff_max_secs =
                parse_u64_env("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_MAX_SECS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS") {
            self.integrations.buzz.in_flight_lease_secs =
                parse_u64_env("RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_BATCH_SIZE") {
            self.integrations.buzz.batch_size =
                parse_u32_env("RUSTCHAT_INTEGRATIONS_BUZZ_BATCH_SIZE", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER") {
            self.integrations.buzz.run_dispatcher =
                parse_bool_env("RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER", &raw)?;
        }
        Ok(())
    }

    fn apply_calls_env_overrides(&mut self) -> anyhow::Result<()> {
        // Primary calls env vars used by local docker-compose.
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_ENABLED") {
            self.calls.enabled = parse_bool_env("RUSTCHAT_CALLS_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_UDP_PORT") {
            self.calls.udp_port = parse_u16_env("RUSTCHAT_CALLS_UDP_PORT", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TCP_PORT") {
            self.calls.tcp_port = parse_u16_env("RUSTCHAT_CALLS_TCP_PORT", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_ICE_HOST_OVERRIDE") {
            let trimmed = raw.trim();
            self.calls.ice_host_override = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_STATE_BACKEND") {
            self.calls.state_backend = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_STUN_SERVERS") {
            self.calls.stun_servers = parse_csv_list(&raw);
        }

        // Mattermost-compatible TURN env vars used by deployments.
        if let Ok(raw) = std::env::var("TURN_SERVER_ENABLED") {
            self.calls.turn_server_enabled = parse_bool_env("TURN_SERVER_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("TURN_SERVER_URL") {
            self.calls.turn_server_url = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("TURN_SERVER_USERNAME") {
            self.calls.turn_server_username = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("TURN_SERVER_CREDENTIAL") {
            self.calls.turn_server_credential = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("TURN_SERVER_STATIC_AUTH_SECRET") {
            self.calls.turn_static_auth_secret = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("TURN_SERVER_TTL_MINUTES") {
            self.calls.turn_ttl_minutes = parse_u64_env("TURN_SERVER_TTL_MINUTES", &raw)?;
        }

        // Explicit RUSTCHAT_CALLS_* TURN vars, when present, take precedence.
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_SERVER_ENABLED") {
            self.calls.turn_server_enabled =
                parse_bool_env("RUSTCHAT_CALLS_TURN_SERVER_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_SERVER_URL") {
            self.calls.turn_server_url = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_SERVER_USERNAME") {
            self.calls.turn_server_username = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_SERVER_CREDENTIAL") {
            self.calls.turn_server_credential = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_STATIC_AUTH_SECRET") {
            self.calls.turn_static_auth_secret = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_CALLS_TURN_TTL_MINUTES") {
            self.calls.turn_ttl_minutes = parse_u64_env("RUSTCHAT_CALLS_TURN_TTL_MINUTES", &raw)?;
        }

        Ok(())
    }

    fn apply_unread_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_UNREAD_V2_ENABLED") {
            self.unread.unread_v2_enabled = parse_bool_env("RUSTCHAT_UNREAD_V2_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_POST_UNREAD_WS_ENABLED") {
            self.unread.post_unread_ws_enabled =
                parse_bool_env("RUSTCHAT_POST_UNREAD_WS_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_TEAM_UNREAD_V2_ENABLED") {
            self.unread.team_unread_v2_enabled =
                parse_bool_env("RUSTCHAT_TEAM_UNREAD_V2_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_COLLAPSED_THREADS_ENABLED") {
            self.unread.collapsed_threads_enabled =
                parse_bool_env("RUSTCHAT_COLLAPSED_THREADS_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_POST_PRIORITY_ENABLED") {
            self.unread.post_priority_enabled =
                parse_bool_env("RUSTCHAT_POST_PRIORITY_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_THREAD_AUTO_FOLLOW") {
            self.unread.thread_auto_follow = parse_bool_env("RUSTCHAT_THREAD_AUTO_FOLLOW", &raw)?;
        }
        Ok(())
    }

    fn apply_keycloak_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_ENABLED") {
            self.keycloak_sync.enabled = parse_bool_env("RUSTCHAT_KEYCLOAK_SYNC_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_PROVIDER_KEY") {
            self.keycloak_sync.provider_key = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_ADMIN_BASE_URL") {
            self.keycloak_sync.admin_base_url = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_REALM") {
            self.keycloak_sync.realm = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_CLIENT_ID") {
            self.keycloak_sync.client_id = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_CLIENT_SECRET") {
            self.keycloak_sync.client_secret = raw.trim().to_string();
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_INTERVAL_SECONDS") {
            self.keycloak_sync.interval_seconds =
                parse_u64_env("RUSTCHAT_KEYCLOAK_SYNC_INTERVAL_SECONDS", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_KEYCLOAK_SYNC_MAPPING_MODE") {
            self.keycloak_sync.mapping_mode = raw.trim().to_string();
        }
        Ok(())
    }

    fn apply_messaging_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_MESSAGING_DM_ACL_ENABLED") {
            self.messaging.dm_acl_enabled =
                parse_bool_env("RUSTCHAT_MESSAGING_DM_ACL_ENABLED", &raw)?;
        }
        if let Ok(raw) = std::env::var("RUSTCHAT_STATUS_EXPIRY_POLL_INTERVAL_SECONDS") {
            self.messaging.status_expiry_poll_interval_seconds =
                parse_u64_env("RUSTCHAT_STATUS_EXPIRY_POLL_INTERVAL_SECONDS", &raw)?;
        }
        Ok(())
    }

    fn apply_compatibility_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE") {
            self.compatibility.mobile_sso_code_exchange =
                parse_bool_env("RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE", &raw)?;
        }
        Ok(())
    }

    fn apply_retention_env_overrides(&mut self) -> anyhow::Result<()> {
        apply_retention_env_overrides_to(&mut self.retention)
    }

    /// Apply durable replay env overrides.
    ///
    /// Accepts both the bare `REALTIME_REPLAY_*` contract names and the
    /// `RUSTCHAT_REALTIME_REPLAY_*` deployment prefix. The bare name wins when
    /// both are set, matching the contract documentation.
    fn apply_realtime_replay_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Some((name, raw)) = env_prefer_bare("REALTIME_REPLAY_ENABLED") {
            self.realtime_replay.enabled = parse_bool_env(&name, &raw)?;
        }
        if let Some((name, raw)) = env_prefer_bare("REALTIME_REPLAY_RETENTION_HOURS") {
            self.realtime_replay.retention_hours = parse_u64_env(&name, &raw)?;
        }
        if let Some((name, raw)) = env_prefer_bare("REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION") {
            self.realtime_replay.max_events_per_connection = parse_i64_env(&name, &raw)?;
        }
        if let Some((name, raw)) = env_prefer_bare("REALTIME_REPLAY_FLUSH_INTERVAL_MS") {
            self.realtime_replay.flush_interval_ms = parse_u64_env(&name, &raw)?;
        }
        if let Some((name, raw)) = env_prefer_bare("REALTIME_REPLAY_FLUSH_BATCH") {
            self.realtime_replay.flush_batch = parse_usize_env(&name, &raw)?;
        }
        Ok(())
    }

    /// Read the bare `AUTH_SESSION_ENFORCEMENT` variable.
    ///
    /// The `config` crate handles `RUSTCHAT_AUTH_SESSION_ENFORCEMENT`; this
    /// keeps the shorter name from the E2 contract working as well.
    fn apply_auth_env_overrides(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("AUTH_SESSION_ENFORCEMENT") {
            self.auth_session_enforcement = parse_bool_env("AUTH_SESSION_ENFORCEMENT", &raw)?;
        }
        Ok(())
    }

    /// Populate agent runtime credentials from the environment.
    ///
    /// Keeps the historically supported variable names:
    /// `RUSTCHAT_OPENAI_API_KEY` (preferred), `OPENAI_API_KEY` (fallback),
    /// and `TAVILY_API_KEY`. The environment is parsed exactly once, during
    /// [`Config::load`]; runtime assembly must read these typed fields
    /// instead of calling `std::env::var` directly.
    fn apply_agent_env_overrides(&mut self) -> anyhow::Result<()> {
        let openai_key = std::env::var("RUSTCHAT_OPENAI_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .or_else(|| {
                std::env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|k| !k.trim().is_empty())
            });
        if openai_key.is_some() {
            self.agents.openai_api_key = openai_key;
        }

        let tavily_key = std::env::var("TAVILY_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty());
        if tavily_key.is_some() {
            self.agents.tavily_api_key = tavily_key;
        }

        Ok(())
    }

    /// Warn about contradictory agent configuration instead of failing
    /// startup: the agent runtime is optional and must never block boot.
    fn validate_agent_config(&self) {
        if self.agents.tavily_api_key.is_some() && self.agents.openai_api_key.is_none() {
            tracing::warn!(
                "TAVILY_API_KEY is configured but no LLM provider key is set; \
                 agent tools will not be registered until a provider is configured"
            );
        }
    }

    /// Load configuration from environment variables
    pub fn load() -> anyhow::Result<Self> {
        let mut builder = config::Config::builder();

        // Load RUSTCHAT_ prefixed variables
        builder = builder.add_source(
            config::Environment::default()
                .prefix("RUSTCHAT")
                .try_parsing(true),
        );

        // Load TURN_SERVER_ prefixed variables (for backwards compatibility with Mattermost-style env vars)
        builder = builder.add_source(
            config::Environment::default()
                .prefix("TURN_SERVER")
                .try_parsing(true)
                .separator("_"),
        );

        let config = builder.build()?;
        let mut settings: Config = config.try_deserialize()?;
        settings.apply_calls_env_overrides()?;
        settings.apply_unread_env_overrides()?;
        settings.apply_keycloak_env_overrides()?;
        settings.apply_messaging_env_overrides()?;
        settings.apply_compatibility_env_overrides()?;
        settings.apply_retention_env_overrides()?;
        settings.apply_realtime_replay_env_overrides()?;
        settings.apply_auth_env_overrides()?;
        settings.apply_agent_env_overrides()?;
        settings.apply_integrations_env_overrides()?;

        // Validate security settings
        settings.validate_security()?;
        settings.validate_agent_config();

        Ok(settings)
    }

    /// Validate security-critical configuration
    fn validate_security(&self) -> anyhow::Result<()> {
        let validation = security::validate_secrets(self);

        // Log all warnings
        for warning in &validation.warnings {
            tracing::warn!("Security configuration warning: {}", warning);
        }

        if self.is_production() && self.allow_dev_cors {
            anyhow::bail!("allow_dev_cors (permissive CORS) must not be enabled in production.");
        }

        if self.is_production() {
            // In production, fail fast on security issues
            if !validation.is_valid {
                for error in &validation.errors {
                    tracing::error!("Security configuration error: {}", error);
                }
                anyhow::bail!(
                    "Security validation failed with {} error(s). Fix the issues above before starting in production mode.",
                    validation.errors.len()
                );
            }
        } else {
            // In development, log errors but continue
            for error in &validation.errors {
                tracing::warn!("Security configuration issue (allowed in dev): {}", error);
            }
        }

        let oauth_delivery = self
            .security
            .oauth_token_delivery
            .trim()
            .to_ascii_lowercase();
        if oauth_delivery != "cookie" {
            anyhow::bail!(
                "Invalid RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY value '{}'. Query-token delivery has been removed; expected 'cookie'.",
                self.security.oauth_token_delivery
            );
        }

        if let Ok(raw) = std::env::var("RUSTCHAT_SECURITY_WS_ALLOW_QUERY_TOKEN") {
            let enabled = parse_bool_env("RUSTCHAT_SECURITY_WS_ALLOW_QUERY_TOKEN", &raw)?;
            if enabled {
                anyhow::bail!(
                    "RUSTCHAT_SECURITY_WS_ALLOW_QUERY_TOKEN=true is no longer supported. WebSocket query-token authentication has been removed."
                );
            } else {
                tracing::warn!(
                    "RUSTCHAT_SECURITY_WS_ALLOW_QUERY_TOKEN is deprecated and ignored. Remove it from your environment."
                );
            }
        }

        if self.is_production() {
            if self
                .jwt_issuer
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_none()
            {
                anyhow::bail!(
                    "RUSTCHAT_JWT_ISSUER is required in production and must be non-empty."
                );
            }
            if self
                .jwt_audience
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .is_none()
            {
                anyhow::bail!(
                    "RUSTCHAT_JWT_AUDIENCE is required in production and must be non-empty."
                );
            }

            if let Ok(site_url) = std::env::var("RUSTCHAT_SITE_URL") {
                let normalized = site_url.trim().to_ascii_lowercase();
                if !normalized.is_empty() && !normalized.starts_with("https://") {
                    anyhow::bail!(
                        "RUSTCHAT_SITE_URL must use https:// in production (current value: '{}').",
                        site_url
                    );
                }
            } else {
                anyhow::bail!("RUSTCHAT_SITE_URL is required in production and must use https://.");
            }

            if let Some(origins) = self.cors_allowed_origins.as_deref() {
                let insecure_origins: Vec<&str> = origins
                    .split(',')
                    .map(str::trim)
                    .filter(|origin| !origin.is_empty())
                    .filter(|origin| origin.to_ascii_lowercase().starts_with("http://"))
                    .collect();

                if !insecure_origins.is_empty() {
                    anyhow::bail!(
                        "In production, RUSTCHAT_CORS_ALLOWED_ORIGINS must use https:// only. Insecure origin(s): {}",
                        insecure_origins.join(", ")
                    );
                }
            }
        } else if let Ok(site_url) = std::env::var("RUSTCHAT_SITE_URL") {
            let normalized = site_url.trim().to_ascii_lowercase();
            if !normalized.is_empty() && !normalized.starts_with("https://") {
                tracing::warn!(
                    "RUSTCHAT_SITE_URL does not use https:// (allowed in non-production)"
                );
            }
        }

        Ok(())
    }

    pub fn is_production(&self) -> bool {
        matches!(
            self.environment.trim().to_ascii_lowercase().as_str(),
            "prod" | "production"
        )
    }
}

fn apply_retention_env_overrides_to(retention: &mut RetentionJobConfig) -> anyhow::Result<()> {
    if let Ok(raw) = std::env::var("RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED") {
        retention.orphan_scan_enabled =
            parse_bool_env("RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED", &raw)?;
    }
    if let Ok(raw) = std::env::var("RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS") {
        retention.orphan_scan_interval_hours =
            parse_u64_env("RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS", &raw)?;
    }
    if let Ok(raw) = std::env::var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE") {
        retention.orphan_scan_page_size =
            parse_u32_env("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE", &raw)?;
    }
    if let Ok(raw) = std::env::var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS") {
        retention.orphan_scan_page_delay_ms =
            parse_u64_env("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS", &raw)?;
    }
    if let Ok(raw) = std::env::var("RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS") {
        retention.orphan_scan_min_age_seconds =
            parse_u64_env("RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS", &raw)?;
    }
    Ok(())
}

/// Read `bare` first, then `RUSTCHAT_<bare>`.
///
/// Returns the variable name that supplied the value so parse errors point at
/// the operator's actual setting.
fn env_prefer_bare(bare: &str) -> Option<(String, String)> {
    if let Ok(raw) = std::env::var(bare) {
        return Some((bare.to_string(), raw));
    }
    let prefixed = format!("RUSTCHAT_{bare}");
    std::env::var(&prefixed).ok().map(|raw| (prefixed, raw))
}

fn parse_bool_env(name: &str, raw: &str) -> anyhow::Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(anyhow!("invalid boolean for {}: {}", name, raw)),
    }
}

fn parse_u16_env(name: &str, raw: &str) -> anyhow::Result<u16> {
    raw.trim()
        .parse::<u16>()
        .map_err(|e| anyhow!("invalid u16 for {}: {} ({})", name, raw, e))
}

fn parse_u32_env(name: &str, raw: &str) -> anyhow::Result<u32> {
    raw.trim()
        .parse::<u32>()
        .map_err(|e| anyhow!("invalid u32 for {}: {} ({})", name, raw, e))
}

fn parse_u64_env(name: &str, raw: &str) -> anyhow::Result<u64> {
    raw.trim()
        .parse::<u64>()
        .map_err(|e| anyhow!("invalid u64 for {}: {} ({})", name, raw, e))
}

fn parse_i64_env(name: &str, raw: &str) -> anyhow::Result<i64> {
    raw.trim()
        .parse::<i64>()
        .map_err(|e| anyhow!("invalid i64 for {}: {} ({})", name, raw, e))
}

fn parse_usize_env(name: &str, raw: &str) -> anyhow::Result<usize> {
    raw.trim()
        .parse::<usize>()
        .map_err(|e| anyhow!("invalid usize for {}: {} ({})", name, raw, e))
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

#[cfg(test)]
mod tests;
