use super::ENV_LOCK;
use crate::config::pool::apply_db_pool_env_overrides_to;
use crate::config::security::apply_security_env_overrides_to;
use crate::config::{Config, DbPoolConfig, SecurityConfig};

const VARS: &[&str] = &[
    "RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED",
    "RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE",
    "RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE",
    "RUSTCHAT_SECURITY_TRUSTED_PROXIES",
    "RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY",
    "RUSTCHAT_DB_POOL_MAX_CONNECTIONS",
    "RUSTCHAT_DB_POOL_MIN_CONNECTIONS",
    "RUSTCHAT_DB_POOL_ACQUIRE_TIMEOUT",
    "RUSTCHAT_DB_POOL_IDLE_TIMEOUT",
    "RUSTCHAT_DB_POOL_MAX_LIFETIME",
    "DB_POOL_MAX_CONNECTIONS",
    "DB_POOL_MIN_CONNECTIONS",
    "DB_POOL_ACQUIRE_TIMEOUT",
    "DB_POOL_IDLE_TIMEOUT",
    "DB_POOL_MAX_LIFETIME",
];

fn locked_clean_env() -> EnvGuard {
    let guard = EnvGuard {
        _lock: ENV_LOCK.lock().unwrap(),
    };
    for var in VARS {
        std::env::remove_var(var);
    }
    guard
}

/// Holds the serial env lock and clears every variable this module touches on
/// drop, so a failing test cannot leak values into unrelated tests.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for var in VARS {
            std::env::remove_var(var);
        }
    }
}

fn minimal_config() -> Config {
    serde_json::from_str(
        r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
    )
    .expect("minimal config")
}

#[test]
fn security_env_overrides_map_to_fields() {
    let _guard = locked_clean_env();
    std::env::set_var("RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED", "false");
    std::env::set_var("RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE", "25");
    std::env::set_var("RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE", "45");
    std::env::set_var(
        "RUSTCHAT_SECURITY_TRUSTED_PROXIES",
        "127.0.0.1, , 10.0.0.0/8",
    );

    let mut security = SecurityConfig::default();
    apply_security_env_overrides_to(&mut security).unwrap();
    assert!(!security.rate_limit_enabled);
    assert_eq!(security.rate_limit_auth_per_minute, 25);
    assert_eq!(security.rate_limit_ws_per_minute, 45);
    assert_eq!(security.trusted_proxies, vec!["127.0.0.1", "10.0.0.0/8"]);
}

#[test]
fn security_env_overrides_reject_invalid_values() {
    let _guard = locked_clean_env();
    for (var, raw) in [
        ("RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED", "definitely"),
        ("RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE", "abc"),
        ("RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE", "0"),
        ("RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE", "abc"),
        ("RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE", "0"),
    ] {
        std::env::set_var(var, raw);
        let err = apply_security_env_overrides_to(&mut SecurityConfig::default()).unwrap_err();
        assert!(
            err.to_string().contains(var),
            "error must name {var} for {raw:?}: {err}"
        );
        std::env::remove_var(var);
    }
}

#[test]
fn security_env_oauth_delivery_is_read_for_validation() {
    let _guard = locked_clean_env();
    std::env::set_var("RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY", " query ");
    let mut security = SecurityConfig::default();
    apply_security_env_overrides_to(&mut security).unwrap();
    // `validate_security` lowercases and rejects anything but `cookie`; the
    // override must propagate the raw value instead of dropping it.
    assert_eq!(security.oauth_token_delivery, "query");
}

#[test]
fn security_env_blank_values_are_ignored() {
    let _guard = locked_clean_env();
    for blank in ["", "   "] {
        for var in VARS {
            std::env::set_var(var, blank);
        }
        let mut security = SecurityConfig::default();
        apply_security_env_overrides_to(&mut security).unwrap();
        assert!(security.rate_limit_enabled, "blank value {blank:?}");
        assert_eq!(security.rate_limit_auth_per_minute, 10);
        assert_eq!(security.rate_limit_ws_per_minute, 30);
        assert!(security.trusted_proxies.is_empty());
        assert_eq!(security.oauth_token_delivery, "cookie");
    }
}

#[test]
fn db_pool_env_overrides_map_to_fields() {
    let _guard = locked_clean_env();
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "40");
    std::env::set_var("RUSTCHAT_DB_POOL_MIN_CONNECTIONS", "4");
    std::env::set_var("RUSTCHAT_DB_POOL_ACQUIRE_TIMEOUT", "7");
    std::env::set_var("RUSTCHAT_DB_POOL_IDLE_TIMEOUT", "120");
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_LIFETIME", "900");
    let mut pool = DbPoolConfig::default();
    apply_db_pool_env_overrides_to(&mut pool).unwrap();
    assert_eq!((pool.max_connections, pool.min_connections), (40, 4));
    assert_eq!(pool.acquire_timeout_secs, 7);
    assert_eq!(pool.idle_timeout_secs, 120);
    assert_eq!(pool.max_lifetime_secs, 900);
}

#[test]
fn db_pool_prefixed_names_win_over_bare() {
    let _guard = locked_clean_env();
    // Prefixed wins even when the bare values are contradictory.
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "50");
    std::env::set_var("RUSTCHAT_DB_POOL_MIN_CONNECTIONS", "5");
    std::env::set_var("DB_POOL_MAX_CONNECTIONS", "5");
    std::env::set_var("DB_POOL_MIN_CONNECTIONS", "50");
    let mut pool = DbPoolConfig::default();
    apply_db_pool_env_overrides_to(&mut pool).unwrap();
    assert_eq!((pool.max_connections, pool.min_connections), (50, 5));
    // Bare names remain a fallback when the prefixed form is absent or blank.
    std::env::remove_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS");
    std::env::remove_var("RUSTCHAT_DB_POOL_MIN_CONNECTIONS");
    std::env::set_var("DB_POOL_MAX_CONNECTIONS", "30");
    std::env::set_var("DB_POOL_MIN_CONNECTIONS", "6");
    std::env::set_var("DB_POOL_ACQUIRE_TIMEOUT", "9");
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "  ");
    let mut pool = DbPoolConfig::default();
    apply_db_pool_env_overrides_to(&mut pool).unwrap();
    assert_eq!((pool.max_connections, pool.min_connections), (30, 6));
    assert_eq!(pool.acquire_timeout_secs, 9);
}

#[test]
fn db_pool_env_overrides_reject_invalid_values() {
    let _guard = locked_clean_env();
    for (var, raw) in [
        ("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "abc"),
        ("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "0"),
    ] {
        std::env::set_var(var, raw);
        let err = apply_db_pool_env_overrides_to(&mut DbPoolConfig::default()).unwrap_err();
        assert!(
            err.to_string().contains(var),
            "error must name {var} for {raw:?}: {err}"
        );
        std::env::remove_var(var);
    }
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "5");
    std::env::set_var("RUSTCHAT_DB_POOL_MIN_CONNECTIONS", "10");
    let err = apply_db_pool_env_overrides_to(&mut DbPoolConfig::default()).unwrap_err();
    assert!(
        err.to_string().contains("MIN_CONNECTIONS") && err.to_string().contains("MAX_CONNECTIONS"),
        "min > max must name both variables: {err}"
    );
}

#[test]
fn config_methods_apply_security_and_pool_overrides() {
    let _guard = locked_clean_env();
    std::env::set_var("RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE", "20");
    std::env::set_var("RUSTCHAT_DB_POOL_MAX_CONNECTIONS", "33");
    let mut config = minimal_config();
    config.apply_security_env_overrides().unwrap();
    config.apply_db_pool_env_overrides().unwrap();
    assert_eq!(config.security.rate_limit_auth_per_minute, 20);
    assert_eq!(config.db_pool.max_connections, 33);
}
