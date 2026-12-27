//! Webhook delivery service
//!
//! Handles incoming webhook execution (POST to create message) and
//! outgoing webhook triggers (send HTTP request on new posts).

use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::middleware::reliability::{send_reqwest_with_retry, RetryCondition, RetryConfig};
use crate::models::{IncomingWebhook, OutgoingWebhook, OutgoingWebhookPayload, WebhookPayload};
use crate::services::posts;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Maximum number of outgoing webhook deliveries that may be in flight at once
/// for a single message. This bounds memory and connection usage when many
/// callback URLs are configured.
const MAX_CONCURRENT_OUTGOING_WEBHOOKS: usize = 10;

/// IPv4 address embedded in an IPv6 address by a transition mechanism.
///
/// Covers IPv4-mapped (`::ffff:a.b.c.d`), IPv4-translated (`::ffff:0:a.b.c.d`),
/// deprecated IPv4-compatible (`::a.b.c.d`), NAT64 (`64:ff9b::/96`) and 6to4
/// (`2002::/16`). Without this, `[64:ff9b::a9fe:a9fe]` reaches 169.254.169.254
/// through a NAT64 gateway.
pub(crate) fn embedded_ipv4(v6: std::net::Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    let s = v6.segments();
    let from = |hi: u16, lo: u16| {
        std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8)
    };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    match s {
        [0, 0, 0, 0, 0xffff, 0, hi, lo] => Some(from(hi, lo)),
        // ::/96 except :: and ::1, which are handled as IPv6.
        [0, 0, 0, 0, 0, 0, hi, lo] if (hi, lo) > (0, 1) => Some(from(hi, lo)),
        [0x0064, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(from(hi, lo)),
        [0x2002, hi, lo, ..] => Some(from(hi, lo)),
        _ => None,
    }
}

/// Comprehensive check for private, reserved, or otherwise unsafe IP addresses.
pub(crate) fn is_private_or_reserved_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                // 0.0.0.0/8 ("this network"; 0.x.y.z reaches loopback on Linux)
                || octets[0] == 0
                // 100.64.0.0/10 (shared/CGNAT address space)
                || (octets[0] == 100 && (octets[1] & 0b11000000) == 0b01000000)
                // 192.0.0.0/24 (IETF protocol assignments; e.g. Oracle Cloud metadata 192.0.0.192)
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                // 198.18.0.0/15 (benchmarking range)
                || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
                // 192.88.99.0/24 (deprecated 6to4 relay anycast)
                || (octets[0] == 192 && octets[1] == 88 && octets[2] == 99)
                // 240.0.0.0/4 (reserved, includes broadcast)
                || octets[0] >= 240
        }
        IpAddr::V6(v6) => {
            // Judge transition addresses by the IPv4 address they reach. This
            // prevents SSRF bypasses where IPv6 literal syntax (mapped, NAT64,
            // 6to4, ...) is used to reach IPv4-internal hosts.
            if let Some(v4) = embedded_ipv4(v6) {
                return is_private_or_reserved_ip(IpAddr::V4(v4));
            }

            let segments = v6.segments();

            // ::/96 (unspecified, loopback, and deprecated IPv4-compatible
            // addresses such as ::127.0.0.1).
            if segments[0..6] == [0, 0, 0, 0, 0, 0] {
                return true;
            }

            if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
                return true;
            }
            // 64:ff9b:1::/48 (local-use NAT64; embedded address is operator-defined)
            if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
                return true;
            }
            // 2001::/32 (Teredo; the embedded client address is obfuscated)
            if segments[0] == 0x2001 && segments[1] == 0 {
                return true;
            }
            // fe80::/10 (link-local)
            if segments[0] & 0xffc0 == 0xfe80 {
                return true;
            }
            // fec0::/10 (deprecated site-local)
            if segments[0] & 0xffc0 == 0xfec0 {
                return true;
            }
            // fc00::/7 (unique local addresses)
            if segments[0] & 0xfe00 == 0xfc00 {
                return true;
            }
            // 2001:db8::/32 (IPv6 documentation range)
            if segments[0] == 0x2001 && segments[1] == 0x0db8 {
                return true;
            }
            // 100::/64 (discard-only prefix)
            if segments[0] == 0x0100 && segments[1] == 0 && segments[2] == 0 && segments[3] == 0 {
                return true;
            }
            // 2001:2::/48 (benchmarking)
            if segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0 {
                return true;
            }
            // 2001::/32 (Teredo) embeds IPv4 and is not a normal provider endpoint.
            if segments[0] == 0x2001 && segments[1] == 0 {
                return true;
            }
            // 2001:10::/28 (ORCHID) and 2001:20::/28 (ORCHIDv2)
            if segments[0] == 0x2001
                && ((segments[1] & 0xfff0) == 0x0010 || (segments[1] & 0xfff0) == 0x0020)
            {
                return true;
            }
            // 2002::/16 (6to4) embeds an IPv4 address; delegate to the IPv4 checks.
            if segments[0] == 0x2002 {
                let embedded = std::net::Ipv4Addr::new(
                    (segments[1] >> 8) as u8,
                    segments[1] as u8,
                    (segments[2] >> 8) as u8,
                    segments[2] as u8,
                );
                return is_private_or_reserved_ip(IpAddr::V4(embedded));
            }
            // Only global unicast (2000::/3) is acceptable for outbound calls.
            segments[0] & 0xe000 != 0x2000
        }
    }
}

fn is_disallowed_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return true;
    }
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "metadata"
        || host.ends_with(".internal")
        || host.ends_with(".local")
        || host == "instance-data"
}

/// Error returned when a URL is rejected by the hardened outbound HTTP policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HardenedUrlError {
    InvalidUrl,
    DisallowedScheme,
    CredentialsInUrl,
    DisallowedPort,
    DisallowedHost,
    DisallowedAddress,
    DnsResolutionFailed,
}

impl std::fmt::Display for HardenedUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HardenedUrlError::InvalidUrl => write!(f, "invalid URL"),
            HardenedUrlError::DisallowedScheme => write!(f, "URL scheme is not allowed"),
            HardenedUrlError::CredentialsInUrl => {
                write!(f, "URL must not contain embedded credentials")
            }
            HardenedUrlError::DisallowedPort => write!(f, "URL port is not allowed"),
            HardenedUrlError::DisallowedHost => write!(f, "URL host is not allowed"),
            HardenedUrlError::DisallowedAddress => {
                write!(f, "URL resolves to a disallowed network address")
            }
            HardenedUrlError::DnsResolutionFailed => write!(f, "URL host could not be resolved"),
        }
    }
}

impl std::error::Error for HardenedUrlError {}

/// Policy for outbound HTTP requests that must not reach internal networks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HardenedClientPolicy {
    /// Allow `http://` in addition to `https://` (explicit non-production use only).
    pub(crate) allow_http: bool,
    /// Allow loopback/private networks (explicit test/development override only).
    pub(crate) allow_private_networks: bool,
    /// Restrict explicit ports to 80/443 (legacy webhook callback policy).
    pub(crate) restrict_standard_ports: bool,
    /// Per-request timeout.
    pub(crate) timeout: Duration,
}

impl HardenedClientPolicy {
    pub(crate) fn webhook_callback() -> Self {
        Self {
            allow_http: true,
            allow_private_networks: false,
            restrict_standard_ports: true,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Synchronously validate a URL against the hardened outbound HTTP policy.
pub(crate) fn validate_hardened_url(
    url: &str,
    policy: &HardenedClientPolicy,
) -> Result<reqwest::Url, HardenedUrlError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| HardenedUrlError::InvalidUrl)?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(HardenedUrlError::CredentialsInUrl);
    }

    match parsed.scheme() {
        "https" => {}
        "http" if policy.allow_http => {}
        _ => return Err(HardenedUrlError::DisallowedScheme),
    }

    if policy.restrict_standard_ports {
        if let Some(port) = parsed.port() {
            if port != 80 && port != 443 {
                return Err(HardenedUrlError::DisallowedPort);
            }
        }
    }

    match parsed.host().ok_or(HardenedUrlError::InvalidUrl)? {
        url::Host::Ipv4(ip) => {
            if !policy.allow_private_networks && is_private_or_reserved_ip(IpAddr::V4(ip)) {
                return Err(HardenedUrlError::DisallowedAddress);
            }
        }
        url::Host::Ipv6(ip) => {
            if !policy.allow_private_networks && is_private_or_reserved_ip(IpAddr::V6(ip)) {
                return Err(HardenedUrlError::DisallowedAddress);
            }
        }
        url::Host::Domain(domain) => {
            if is_disallowed_hostname(domain) {
                return Err(HardenedUrlError::DisallowedHost);
            }
        }
    }

    Ok(parsed)
}

/// Build a reqwest client pinned to the validated IP addresses for `url`.
///
/// For IP-literal URLs this validates the address and returns a no-redirect,
/// proxy-free client. For domain URLs it resolves the hostname once, verifies
/// that every returned address is public, and configures the client with
/// `resolve` so reqwest connects to the vetted addresses instead of performing
/// a second DNS lookup. This closes the DNS-rebinding SSRF window.
pub(crate) async fn hardened_http_client(
    url: &str,
    policy: &HardenedClientPolicy,
) -> Result<(reqwest::Client, reqwest::Url), HardenedUrlError> {
    let parsed = validate_hardened_url(url, policy)?;
    let host = parsed.host().ok_or(HardenedUrlError::InvalidUrl)?;
    let port = parsed
        .port_or_known_default()
        .ok_or(HardenedUrlError::InvalidUrl)?;

    #[allow(
        clippy::disallowed_methods,
        reason = "URL and DNS answers were validated above and pinned below"
    )]
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(policy.timeout)
        .connect_timeout(Duration::from_secs(5))
        // Bypass system proxies so the pinned addresses are the only route used.
        // Without this, a proxy could re-resolve the hostname and defeat SSRF checks.
        .no_proxy();

    match host {
        url::Host::Ipv4(ip) => {
            if !policy.allow_private_networks && is_private_or_reserved_ip(IpAddr::V4(ip)) {
                return Err(HardenedUrlError::DisallowedAddress);
            }
        }
        url::Host::Ipv6(ip) => {
            if !policy.allow_private_networks && is_private_or_reserved_ip(IpAddr::V6(ip)) {
                return Err(HardenedUrlError::DisallowedAddress);
            }
        }
        url::Host::Domain(hostname) => {
            let hostname = hostname.to_owned();
            let lookup = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((hostname.as_str(), port)),
            )
            .await;
            let Ok(Ok(addrs)) = lookup else {
                return Err(HardenedUrlError::DnsResolutionFailed);
            };
            let addrs: Vec<SocketAddr> = addrs.collect();
            if addrs.is_empty() {
                return Err(HardenedUrlError::DnsResolutionFailed);
            }
            if !policy.allow_private_networks && !callback_addresses_are_safe(&addrs) {
                return Err(HardenedUrlError::DisallowedAddress);
            }
            builder = builder.resolve_to_addrs(&hostname, &addrs);
        }
    }

    let client = builder.build().map_err(|_| HardenedUrlError::InvalidUrl)?;
    Ok((client, parsed))
}

/// Validates that a URL is safe for webhook callbacks (no SSRF to internal networks)
pub fn is_valid_callback_url(url: &str) -> bool {
    validate_hardened_url(url, &HardenedClientPolicy::webhook_callback()).is_ok()
}

/// Build a reqwest client for a webhook callback URL.
pub(crate) async fn callback_http_client(url: &str) -> Option<(reqwest::Client, reqwest::Url)> {
    hardened_http_client(url, &HardenedClientPolicy::webhook_callback())
        .await
        .ok()
}

/// Returns true only when every resolved address is safe and at least one address exists.
/// An empty resolution list is rejected because `Iterator::all` vacuously returns true.
pub(crate) fn callback_addresses_are_safe(addrs: &[SocketAddr]) -> bool {
    if addrs.is_empty() {
        return false;
    }
    addrs
        .iter()
        .all(|socket_addr| !is_private_or_reserved_ip(socket_addr.ip()))
}

/// Execute an incoming webhook - creates a post in the target channel
pub async fn execute_incoming_webhook(
    state: &AppState,
    token: &str,
    payload: WebhookPayload,
) -> ApiResult<()> {
    // 1. Find the webhook by token
    let hook: IncomingWebhook =
        sqlx::query_as("SELECT * FROM incoming_webhooks WHERE token = $1 AND is_active = true")
            .bind(token)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| AppError::NotFound("Webhook not found or inactive".to_string()))?;

    // 2. Get the bot user or creator as the poster
    let poster_id =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE is_bot = true LIMIT 1")
            .fetch_optional(&state.db)
            .await?
            .unwrap_or(hook.creator_id);

    // 3. Build props with override info
    let mut props = payload.props.as_object().cloned().unwrap_or_default();
    if let Some(username) = &payload.username {
        props.insert("override_username".to_string(), serde_json::json!(username));
    }
    if let Some(icon) = &payload.icon_url {
        props.insert("override_icon_url".to_string(), serde_json::json!(icon));
    }
    props.insert("from_webhook".to_string(), serde_json::json!(true));
    props.insert(
        "webhook_display_name".to_string(),
        serde_json::json!(hook.display_name),
    );

    // 4. Create the post
    let input = crate::models::CreatePost {
        message: payload.text,
        root_post_id: None,
        file_ids: vec![],
        props: Some(serde_json::Value::Object(props)),
        client_msg_id: None,
    };

    posts::create_post(state, poster_id, hook.channel_id, input, None).await?;

    Ok(())
}

/// Select the outgoing webhooks that may deliver a message from `channel_id`.
///
/// A hook observes only channels its creator can currently read. Delivery must
/// never be wider than read access, so the creator must be a member of the
/// source channel and must still be an active account.
///
/// This floor is deliberately stricter than the current post-read path
/// (`PostRepository::require_channel_membership` checks only
/// `channel_members`): it also requires a live team membership for
/// `public`/`private` channels, so a stale `channel_members` row left behind
/// when a user leaves the team (#540) cannot leak, and it skips soft-deleted
/// channels and deactivated creators. Direct and group channels skip the team
/// floor because a DM participant need not share the creator's team. As a
/// result, an admin-created team-wide hook (`channel_id IS NULL`) sees only the
/// channels that admin belongs to.
pub async fn select_deliverable_outgoing_hooks(
    db: &sqlx::PgPool,
    channel_id: Uuid,
    team_id: Uuid,
) -> ApiResult<Vec<OutgoingWebhook>> {
    let hooks = sqlx::query_as::<_, OutgoingWebhook>(
        r#"
        SELECT h.*
        FROM outgoing_webhooks h
        JOIN channels c ON c.id = $2
        JOIN users u ON u.id = h.creator_id
        WHERE h.is_active = true
          AND h.team_id = $1
          AND (h.channel_id IS NULL OR h.channel_id = $2)
          AND c.deleted_at IS NULL
          AND u.is_active = true
          AND u.deleted_at IS NULL
          AND EXISTS (
              SELECT 1 FROM channel_members cm
              WHERE cm.channel_id = $2 AND cm.user_id = h.creator_id
          )
          AND (
              c.type IN ('direct', 'group')
              OR EXISTS (
                  SELECT 1 FROM team_members tm
                  WHERE tm.team_id = h.team_id AND tm.user_id = h.creator_id
              )
          )
        "#,
    )
    .bind(team_id)
    .bind(channel_id)
    .fetch_all(db)
    .await?;

    Ok(hooks)
}

/// Check for outgoing webhook triggers and execute them
pub async fn check_outgoing_triggers(
    state: &AppState,
    channel_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    username: &str,
    channel_name: &str,
    message: &str,
) -> ApiResult<()> {
    // 1. Get words from message
    let first_word = message.split_whitespace().next().unwrap_or("");
    let message_lower = message.to_lowercase();

    // 2. Find matching outgoing webhooks whose creator may read this channel
    let hooks = select_deliverable_outgoing_hooks(&state.db, channel_id, team_id).await?;

    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_OUTGOING_WEBHOOKS));

    for hook in hooks {
        let matched_word = hook.trigger_words.iter().find(|tw| {
            let tw_lower = tw.to_lowercase();
            match hook.trigger_when.as_str() {
                "first_word" => first_word.to_lowercase() == tw_lower,
                _ => message_lower.contains(&tw_lower), // "any" match
            }
        });

        if let Some(trigger_word) = matched_word {
            // Build payload
            let payload = OutgoingWebhookPayload {
                token: hook.token.clone(),
                team_id,
                channel_id,
                channel_name: channel_name.to_string(),
                user_id,
                user_name: username.to_string(),
                text: message.to_string(),
                trigger_word: trigger_word.clone(),
            };

            // Spawn async task to call each callback URL (filter out SSRF-risky URLs)
            for url in &hook.callback_urls {
                if !is_valid_callback_url(url) {
                    tracing::warn!("Skipping outgoing webhook to invalid URL: {}", url);
                    continue;
                }
                let url = url.clone();
                let payload = payload.clone();
                let content_type = hook
                    .content_type
                    .clone()
                    .unwrap_or_else(|| "application/json".to_string());

                let semaphore = semaphore.clone();

                tokio::spawn(async move {
                    let Ok(permit) = semaphore.acquire_owned().await else {
                        tracing::warn!("Outgoing webhook semaphore closed");
                        return;
                    };
                    let _permit = permit;
                    let Some((client, parsed_url)) = callback_http_client(&url).await else {
                        tracing::warn!("Skipping outgoing webhook to unsafe URL: {}", url);
                        return;
                    };

                    let request = client
                        .post(parsed_url.as_str())
                        .header("Content-Type", &content_type)
                        .json(&payload)
                        .timeout(Duration::from_secs(30));

                    let retry_config = RetryConfig {
                        max_attempts: 3,
                        initial_delay: Duration::from_millis(150),
                        max_delay: Duration::from_secs(2),
                        backoff_multiplier: 2.0,
                        retry_if: RetryCondition::Default,
                    };

                    let result = send_reqwest_with_retry(
                        request,
                        &retry_config,
                        |e| e.to_string(),
                        || "failed to clone outgoing webhook request".to_string(),
                    )
                    .await;

                    if let Err(e) = result {
                        tracing::warn!("Outgoing webhook to {} failed: {}", url, e);
                    }
                });
            }

            // Only trigger once per message
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_resolution_is_rejected() {
        let addrs: Vec<SocketAddr> = vec![];
        assert!(!callback_addresses_are_safe(&addrs));
    }

    #[test]
    fn only_public_addresses_are_accepted() {
        let addrs = vec![
            "1.1.1.1:443".parse::<SocketAddr>().unwrap(),
            "9.9.9.9:443".parse::<SocketAddr>().unwrap(),
        ];
        assert!(callback_addresses_are_safe(&addrs));
    }

    #[test]
    fn any_private_address_is_rejected() {
        let addrs = vec![
            "1.1.1.1:443".parse::<SocketAddr>().unwrap(),
            "192.168.1.1:443".parse::<SocketAddr>().unwrap(),
        ];
        assert!(!callback_addresses_are_safe(&addrs));
    }

    #[test]
    fn transition_and_reserved_addresses_in_dns_results_are_rejected() {
        for addr in [
            "[64:ff9b::a9fe:a9fe]:443",  // NAT64 -> 169.254.169.254
            "[2002:7f00:1::]:443",       // 6to4 -> 127.0.0.1
            "[::7f00:1]:443",            // IPv4-compatible -> 127.0.0.1
            "[::ffff:0:a00:1]:443",      // IPv4-translated -> 10.0.0.1
            "[2001:0:4136:e378::1]:443", // Teredo
            "0.1.2.3:443",
            "192.0.0.192:443",
            "240.0.0.1:443",
        ] {
            let addrs = vec![addr.parse::<SocketAddr>().unwrap()];
            assert!(
                !callback_addresses_are_safe(&addrs),
                "{addr} must be rejected"
            );
        }
        // Public addresses reached through NAT64/6to4 stay allowed.
        for addr in ["[64:ff9b::101:101]:443", "[2002:101:101::]:443"] {
            let addrs = vec![addr.parse::<SocketAddr>().unwrap()];
            assert!(
                callback_addresses_are_safe(&addrs),
                "{addr} should be allowed"
            );
        }
    }

    #[test]
    fn callback_url_allows_default_ports() {
        assert!(is_valid_callback_url("http://example.com/path"));
        assert!(is_valid_callback_url("https://example.com/path"));
        assert!(is_valid_callback_url("http://example.com:80/path"));
        assert!(is_valid_callback_url("https://example.com:443/path"));
    }

    #[test]
    fn callback_url_rejects_arbitrary_ports() {
        assert!(!is_valid_callback_url("http://example.com:8080/path"));
        assert!(!is_valid_callback_url("https://example.com:8443/path"));
        assert!(!is_valid_callback_url("http://1.1.1.1:25/path"));
        assert!(!is_valid_callback_url("http://1.1.1.1:22/path"));
    }
}
