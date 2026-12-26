use anyhow::anyhow;
use serde::Deserialize;

/// RustShare knowledge-base sync configuration.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RustShareIntegrationConfig {
    /// Hosts that sync sources may reach even though they resolve to private
    /// addresses or use non-standard ports, e.g. a RustShare instance on the
    /// same internal network. Entries are `host` or `host:port`. Everything
    /// else is limited to the public internet on ports 80/443, and cloud
    /// metadata addresses are always blocked.
    ///
    /// env: `RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS` (comma-separated)
    #[serde(default)]
    pub trusted_hosts: Vec<String>,
}

impl RustShareIntegrationConfig {
    pub(super) fn apply_env(&mut self) -> anyhow::Result<()> {
        if let Ok(raw) = std::env::var("RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS") {
            self.trusted_hosts = super::parse_csv_list(&raw);
        }

        // Fail at startup rather than on the first sync.
        crate::services::outbound_http::OutboundPolicy::with_trusted_hosts(&self.trusted_hosts)
            .map_err(|error| anyhow!("RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS: {error}"))?;
        Ok(())
    }
}
