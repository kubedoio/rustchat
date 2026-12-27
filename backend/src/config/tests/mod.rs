use std::sync::Mutex;

use super::*;

mod cors_defaults;
mod env_overrides;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn test_default_values() {
    assert_eq!(default_host(), "0.0.0.0");
    assert_eq!(default_port(), 3000);
    assert_eq!(default_log_level(), "info");
}

#[test]
fn oidc_private_endpoint_override_defaults_off_and_is_rejected_in_production() {
    let minimal = || -> Config {
        serde_json::from_str(
            r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
        )
        .expect("minimal config")
    };

    let config = minimal();
    assert!(!config.oidc_allow_private_endpoints);

    let mut production = minimal();
    production.environment = "production".to_string();
    production.oidc_allow_private_endpoints = true;
    let err = production
        .validate_security()
        .expect_err("production must reject private OIDC endpoint override");
    assert!(
        err.to_string().contains("oidc_allow_private_endpoints"),
        "unexpected error: {err}"
    );

    let mut development = minimal();
    development.environment = "development".to_string();
    development.oidc_allow_private_endpoints = true;
    development
        .validate_security()
        .expect("non-production may opt into local OIDC endpoints");
}

#[test]
fn test_auth_session_enforcement_defaults_off() {
    let config: Config = serde_json::from_str(
        r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
    )
    .expect("minimal config");
    assert!(!config.auth_session_enforcement);
}

#[test]
fn test_auth_session_enforcement_parses_env() {
    let _guard = ENV_LOCK.lock().unwrap();
    let minimal = || -> Config {
        serde_json::from_str(
            r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
        )
        .expect("minimal config")
    };

    for raw in ["true", "TRUE", "1", "false", "0"] {
        std::env::set_var("AUTH_SESSION_ENFORCEMENT", raw);
        let mut config = minimal();
        config.apply_auth_env_overrides().unwrap();
        assert_eq!(
            config.auth_session_enforcement,
            matches!(raw.to_ascii_lowercase().as_str(), "true" | "1"),
            "raw value {raw}"
        );
    }

    std::env::set_var("AUTH_SESSION_ENFORCEMENT", "definitely");
    let mut config = minimal();
    assert!(config.apply_auth_env_overrides().is_err());

    std::env::remove_var("AUTH_SESSION_ENFORCEMENT");
}

#[test]
fn test_metrics_token_env_override() {
    let _guard = ENV_LOCK.lock().unwrap();
    let minimal = || -> Config {
        serde_json::from_str(
            r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
        )
        .expect("minimal config")
    };

    std::env::remove_var("RUSTCHAT_METRICS_TOKEN");
    let mut config = minimal();
    config.apply_metrics_env_overrides();
    assert!(
        config.security.metrics_token.is_none(),
        "metrics token must have no default"
    );

    std::env::set_var("RUSTCHAT_METRICS_TOKEN", "  metrics-token-for-test  "); // pragma: allowlist secret
    let mut config = minimal();
    config.apply_metrics_env_overrides();
    assert_eq!(
        config.security.metrics_token.as_deref(),
        Some("metrics-token-for-test"),
        "surrounding whitespace must be trimmed"
    );

    std::env::set_var("RUSTCHAT_METRICS_TOKEN", "   ");
    let mut config = minimal();
    config.apply_metrics_env_overrides();
    assert!(
        config.security.metrics_token.is_none(),
        "a blank token must behave like an unset one (routes 404)"
    );

    // The token must never reach a log line or error report through `Debug`.
    std::env::set_var("RUSTCHAT_METRICS_TOKEN", "super-secret-scrape-token"); // pragma: allowlist secret
    let mut config = minimal();
    config.apply_metrics_env_overrides();
    let rendered = format!("{:?}", config.security);
    assert!(
        !rendered.contains("super-secret-scrape-token"),
        "Debug output must not contain the metrics token: {rendered}"
    );
    assert!(
        rendered.contains("<redacted>"),
        "Debug output must mark the token as redacted: {rendered}"
    );
    let whole_config = format!("{config:?}");
    assert!(
        !whole_config.contains("super-secret-scrape-token"),
        "the whole config's Debug output must not contain the metrics token"
    );

    std::env::remove_var("RUSTCHAT_METRICS_TOKEN");
}

#[test]
fn test_retention_job_defaults() {
    let config = RetentionJobConfig::default();
    assert!(!config.orphan_scan_enabled);
    assert_eq!(config.orphan_scan_interval_hours, 24);
    assert_eq!(config.orphan_scan_page_size, 1000);
    assert_eq!(config.orphan_scan_page_delay_ms, 100);
    assert_eq!(config.orphan_scan_min_age_seconds, 300);
}

#[test]
fn test_retention_env_overrides() {
    let _guard = ENV_LOCK.lock().unwrap();

    std::env::set_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED", "true");
    std::env::set_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS", "12");
    std::env::set_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE", "500");
    std::env::set_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS", "250");
    std::env::set_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS", "600");

    let mut config = RetentionJobConfig::default();
    apply_retention_env_overrides_to(&mut config).unwrap();

    assert!(config.orphan_scan_enabled);
    assert_eq!(config.orphan_scan_interval_hours, 12);
    assert_eq!(config.orphan_scan_page_size, 500);
    assert_eq!(config.orphan_scan_page_delay_ms, 250);
    assert_eq!(config.orphan_scan_min_age_seconds, 600);

    std::env::remove_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED");
    std::env::remove_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS");
    std::env::remove_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE");
    std::env::remove_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS");
    std::env::remove_var("RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS");
}

#[test]
fn test_realtime_replay_defaults() {
    let config = RealtimeReplayConfig::default();
    assert!(!config.enabled, "durable replay must be off by default");
    assert_eq!(config.retention_hours, 24);
    assert_eq!(config.max_events_per_connection, 10_000);
    assert_eq!(config.flush_interval_ms, 250);
    assert_eq!(config.flush_batch, 128);

    let parsed: Config = serde_json::from_str(
        r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
    )
    .expect("minimal config");
    assert!(!parsed.realtime_replay.enabled);
    assert_eq!(parsed.realtime_replay.retention_hours, 24);
    assert_eq!(parsed.realtime_replay.max_events_per_connection, 10_000);
    assert_eq!(parsed.realtime_replay.flush_interval_ms, 250);
    assert_eq!(parsed.realtime_replay.flush_batch, 128);
}

#[test]
fn test_realtime_replay_env_overrides() {
    let _guard = ENV_LOCK.lock().unwrap();

    let all_vars = [
        "REALTIME_REPLAY_ENABLED",
        "REALTIME_REPLAY_RETENTION_HOURS",
        "REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION",
        "REALTIME_REPLAY_FLUSH_INTERVAL_MS",
        "REALTIME_REPLAY_FLUSH_BATCH",
        "RUSTCHAT_REALTIME_REPLAY_ENABLED",
        "RUSTCHAT_REALTIME_REPLAY_RETENTION_HOURS",
        "RUSTCHAT_REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION",
        "RUSTCHAT_REALTIME_REPLAY_FLUSH_INTERVAL_MS",
        "RUSTCHAT_REALTIME_REPLAY_FLUSH_BATCH",
    ];
    let minimal = || -> Config {
        serde_json::from_str(
            r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
        )
        .expect("minimal config")
    };

    for var in all_vars {
        std::env::remove_var(var);
    }

    // Prefixed deployment names are accepted.
    std::env::set_var("RUSTCHAT_REALTIME_REPLAY_ENABLED", "true");
    std::env::set_var("RUSTCHAT_REALTIME_REPLAY_RETENTION_HOURS", "12");
    std::env::set_var("RUSTCHAT_REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION", "5000");
    std::env::set_var("RUSTCHAT_REALTIME_REPLAY_FLUSH_INTERVAL_MS", "500");
    std::env::set_var("RUSTCHAT_REALTIME_REPLAY_FLUSH_BATCH", "64");

    let mut config = minimal();
    config.apply_realtime_replay_env_overrides().unwrap();
    assert!(config.realtime_replay.enabled);
    assert_eq!(config.realtime_replay.retention_hours, 12);
    assert_eq!(config.realtime_replay.max_events_per_connection, 5000);
    assert_eq!(config.realtime_replay.flush_interval_ms, 500);
    assert_eq!(config.realtime_replay.flush_batch, 64);

    // The bare contract names take precedence when both are set.
    std::env::set_var("REALTIME_REPLAY_ENABLED", "false");
    std::env::set_var("REALTIME_REPLAY_RETENTION_HOURS", "6");
    std::env::set_var("REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION", "2500");
    std::env::set_var("REALTIME_REPLAY_FLUSH_INTERVAL_MS", "100");
    std::env::set_var("REALTIME_REPLAY_FLUSH_BATCH", "32");

    let mut config = minimal();
    config.apply_realtime_replay_env_overrides().unwrap();
    assert!(!config.realtime_replay.enabled);
    assert_eq!(config.realtime_replay.retention_hours, 6);
    assert_eq!(config.realtime_replay.max_events_per_connection, 2500);
    assert_eq!(config.realtime_replay.flush_interval_ms, 100);
    assert_eq!(config.realtime_replay.flush_batch, 32);

    // Invalid values surface as errors rather than being silently ignored.
    std::env::set_var("REALTIME_REPLAY_ENABLED", "definitely");
    let mut config = minimal();
    assert!(config.apply_realtime_replay_env_overrides().is_err());

    for var in all_vars {
        std::env::remove_var(var);
    }
}

#[test]
fn test_buzz_integration_defaults() {
    let config = BuzzIntegrationConfig::default();
    assert!(!config.enabled, "buzz bridge must be off by default");
    assert_eq!(config.poll_interval_secs, 5);
    assert_eq!(config.max_attempts, 10);
    assert_eq!(config.backoff_base_secs, 5);
    assert_eq!(config.backoff_max_secs, 3600);
    assert_eq!(config.batch_size, 20);
    assert_eq!(config.in_flight_lease_secs, 300);
    assert!(
        config.run_dispatcher,
        "single-instance default drains the outbox"
    );
}

#[test]
fn test_buzz_integration_env_overrides() {
    let _guard = ENV_LOCK.lock().unwrap();

    for var in [
        "RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED",
        "RUSTCHAT_INTEGRATIONS_BUZZ_POLL_INTERVAL_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_MAX_ATTEMPTS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_BASE_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_MAX_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BATCH_SIZE",
        "RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER",
    ] {
        std::env::remove_var(var);
    }

    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED", "true");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_POLL_INTERVAL_SECS", "2");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_MAX_ATTEMPTS", "5");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_BASE_SECS", "3");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_MAX_SECS", "120");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS", "30");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_BATCH_SIZE", "7");
    std::env::set_var("RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER", "false");

    let mut cfg: crate::config::Config = serde_json::from_str(
        r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
    )
    .expect("minimal config");
    cfg.apply_integrations_env_overrides().unwrap();
    let buzz = &cfg.integrations.buzz;

    assert!(buzz.enabled);
    assert_eq!(buzz.poll_interval_secs, 2);
    assert_eq!(buzz.max_attempts, 5);
    assert_eq!(buzz.backoff_base_secs, 3);
    assert_eq!(buzz.backoff_max_secs, 120);
    assert_eq!(buzz.in_flight_lease_secs, 30);
    assert_eq!(buzz.batch_size, 7);
    assert!(!buzz.run_dispatcher);

    for var in [
        "RUSTCHAT_INTEGRATIONS_BUZZ_ENABLED",
        "RUSTCHAT_INTEGRATIONS_BUZZ_POLL_INTERVAL_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_MAX_ATTEMPTS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_BASE_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BACKOFF_MAX_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_IN_FLIGHT_LEASE_SECS",
        "RUSTCHAT_INTEGRATIONS_BUZZ_BATCH_SIZE",
        "RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER",
    ] {
        std::env::remove_var(var);
    }
}

#[test]
fn test_rustshare_trusted_hosts_env_override() {
    let _guard = ENV_LOCK.lock().unwrap();
    let var = "RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS";
    let base = || -> crate::config::Config {
        serde_json::from_str(
            r#"{"database_url":"postgres://x:x@localhost/x","jwt_secret":"s","encryption_key":"k"}"#,
        )
        .expect("minimal config")
    };

    std::env::remove_var(var);
    let mut cfg = base();
    cfg.apply_integrations_env_overrides().unwrap();
    assert!(
        cfg.integrations.rustshare.trusted_hosts.is_empty(),
        "no internal hosts are trusted by default"
    );

    std::env::set_var(var, "rustshare:8080, files.internal");
    let mut cfg = base();
    cfg.apply_integrations_env_overrides().unwrap();
    assert_eq!(
        cfg.integrations.rustshare.trusted_hosts,
        vec!["rustshare:8080".to_string(), "files.internal".to_string()]
    );

    std::env::set_var(var, "http://rustshare:8080");
    let mut cfg = base();
    assert!(
        cfg.apply_integrations_env_overrides().is_err(),
        "malformed trusted host entries fail at startup"
    );

    std::env::remove_var(var);
}
