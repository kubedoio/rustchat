//! Durable realtime replay configuration (ADR-009).
//!
//! Defaults to disabled so the in-memory path remains the hot path until an
//! operator flips `REALTIME_REPLAY_ENABLED` after burn-in. Env overrides accept
//! both the bare `REALTIME_REPLAY_*` names and `RUSTCHAT_REALTIME_REPLAY_*`.

use anyhow::Result;
use serde::Deserialize;

use super::{parse_bool_env, parse_i64_env, parse_u64_env, parse_usize_env, Config};

/// Durable realtime replay configuration.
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

/// Read a config name, preferring the bare contract name over the
/// `RUSTCHAT_`-prefixed deployment form.
fn env_prefer_bare(bare: &str) -> Option<(String, String)> {
    if let Ok(raw) = std::env::var(bare) {
        return Some((bare.to_string(), raw));
    }
    let prefixed = format!("RUSTCHAT_{bare}");
    std::env::var(&prefixed).ok().map(|raw| (prefixed, raw))
}

impl Config {
    /// Apply durable replay env overrides.
    pub(super) fn apply_realtime_replay_env_overrides(&mut self) -> Result<()> {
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
}
