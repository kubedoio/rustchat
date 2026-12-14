//! Database connection pool environment overrides.
//!
//! The nested `db_pool.*` keys are not reachable through the `config` crate
//! source used by [`Config::load`](crate::config::Config::load) (no nesting
//! separator), so `RUSTCHAT_DB_POOL_*` is read explicitly. The historical bare
//! `DB_POOL_*` names keep working as a fallback; the prefixed form wins.

use anyhow::Result;

use super::{parse_u32_env, parse_u64_env, DbPoolConfig};

/// Apply `RUSTCHAT_DB_POOL_*` (falling back to `DB_POOL_*`) overrides; blank
/// values are unset and invalid or impossible sizes error naming the variable.
pub fn apply_db_pool_env_overrides_to(pool: &mut DbPoolConfig) -> Result<()> {
    if let Some((name, raw)) = env_prefer_prefixed("DB_POOL_MAX_CONNECTIONS") {
        pool.max_connections = parse_u32_env(&name, &raw)?;
    }
    if let Some((name, raw)) = env_prefer_prefixed("DB_POOL_MIN_CONNECTIONS") {
        pool.min_connections = parse_u32_env(&name, &raw)?;
    }
    if let Some((name, raw)) = env_prefer_prefixed("DB_POOL_ACQUIRE_TIMEOUT") {
        pool.acquire_timeout_secs = parse_u64_env(&name, &raw)?;
    }
    if let Some((name, raw)) = env_prefer_prefixed("DB_POOL_IDLE_TIMEOUT") {
        pool.idle_timeout_secs = parse_u64_env(&name, &raw)?;
    }
    if let Some((name, raw)) = env_prefer_prefixed("DB_POOL_MAX_LIFETIME") {
        pool.max_lifetime_secs = parse_u64_env(&name, &raw)?;
    }
    validate_pool(pool)
}

/// Return the first non-blank value, preferring `RUSTCHAT_<base>` over `<base>`.
fn env_prefer_prefixed(base: &str) -> Option<(String, String)> {
    let prefixed = format!("RUSTCHAT_{base}");
    super::non_blank_env(&prefixed)
        .map(|raw| (prefixed, raw))
        .or_else(|| super::non_blank_env(base).map(|raw| (base.to_string(), raw)))
}

fn validate_pool(pool: &DbPoolConfig) -> Result<()> {
    for (value, name) in [
        (
            pool.max_connections as u64,
            "RUSTCHAT_DB_POOL_MAX_CONNECTIONS",
        ),
        (
            pool.acquire_timeout_secs,
            "RUSTCHAT_DB_POOL_ACQUIRE_TIMEOUT",
        ),
        (pool.idle_timeout_secs, "RUSTCHAT_DB_POOL_IDLE_TIMEOUT"),
        (pool.max_lifetime_secs, "RUSTCHAT_DB_POOL_MAX_LIFETIME"),
    ] {
        if value == 0 {
            anyhow::bail!("{name} (or its bare DB_POOL_* form) must be greater than 0");
        }
    }
    if pool.min_connections > pool.max_connections {
        anyhow::bail!(
            "RUSTCHAT_DB_POOL_MIN_CONNECTIONS may not exceed \
             RUSTCHAT_DB_POOL_MAX_CONNECTIONS: {} > {}",
            pool.min_connections,
            pool.max_connections
        );
    }
    Ok(())
}
