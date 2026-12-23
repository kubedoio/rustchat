//! Guarded outbound HTTP for destinations that users or tenant admins control.
//!
//! Any URL that does not come from the operator's own configuration (sync
//! source base URLs, webhook callbacks, connector endpoints, ...) must be
//! fetched through [`guarded_client`]. It enforces the SSRF policy at request
//! time, not just when the URL is saved:
//!
//! - only `http`/`https`, no embedded credentials;
//! - private, loopback, link-local, CGNAT and other reserved addresses are
//!   rejected, as are non-standard ports, unless the operator explicitly
//!   trusts the host via [`OutboundPolicy`];
//! - link-local addresses (cloud metadata endpoints) are rejected even for
//!   trusted hosts;
//! - DNS is resolved once and pinned, so the vetted addresses are the only
//!   ones contacted (no DNS rebinding);
//! - redirects are never followed and system proxies are bypassed.
//!
//! Constructing a bare `reqwest::Client` is denied by `clippy.toml`
//! (`disallowed-methods`); this module is the sanctioned place to do it.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use crate::services::webhooks::{
    callback_addresses_are_safe, embedded_ipv4, is_valid_callback_url,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OutboundUrlError {
    #[error("URL is not a valid absolute http(s) URL")]
    Invalid,
    #[error("URL is not allowed by the outbound request policy")]
    Disallowed,
    #[error("URL host could not be resolved")]
    Unresolvable,
    #[error("outbound HTTP client could not be built")]
    Client,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrustedHost {
    host: String,
    port: Option<u16>,
}

/// Operator-controlled exceptions to the default public-internet-only policy.
///
/// Entries are `host` (any port) or `host:port`; IPv6 literals use
/// `[addr]` or `[addr]:port`. Hosts are matched case-insensitively against the
/// URL host, so a trusted name only covers URLs that use that exact name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutboundPolicy {
    trusted_hosts: Vec<TrustedHost>,
}

impl OutboundPolicy {
    /// Only public internet destinations on ports 80/443.
    pub fn public_only() -> Self {
        Self::default()
    }

    /// Build a policy that additionally trusts the given operator-configured hosts.
    pub fn with_trusted_hosts<S: AsRef<str>>(entries: &[S]) -> Result<Self, String> {
        let trusted_hosts = entries
            .iter()
            .map(|entry| parse_trusted_host(entry.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { trusted_hosts })
    }

    fn trusts(&self, url: &reqwest::Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = normalize_host(host);
        let port = url.port_or_known_default();
        self.trusted_hosts
            .iter()
            .any(|t| t.host == host && t.port.is_none_or(|p| Some(p) == port))
    }
}

fn normalize_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn parse_trusted_host(entry: &str) -> Result<TrustedHost, String> {
    let entry = entry.trim();
    let invalid = || format!("invalid trusted host entry {entry:?}; expected host or host:port");

    // Split host and port by hand: anything that is not exactly `host` or
    // `host:port` is a typo that could widen the allowlist, so reject it.
    let (host, port) = if let Some(rest) = entry.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']').ok_or_else(invalid)?;
        let port = match tail {
            "" => None,
            _ => Some(tail.strip_prefix(':').ok_or_else(invalid)?),
        };
        (format!("[{addr}]"), port)
    } else {
        match entry.split_once(':') {
            Some((host, port)) => (host.to_string(), Some(port)),
            None => (entry.to_string(), None),
        }
    };
    let port = match port {
        None => None,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            Some(p.parse::<u16>().map_err(|_| invalid())?)
        }
        Some(_) => return Err(invalid()),
    };
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || "/?#@\\%".contains(c))
    {
        return Err(invalid());
    }

    // Reuse the URL parser so host normalisation (IDNA, IPv6 compression)
    // matches what `trusts` later sees in `Url::host_str`.
    let parsed: reqwest::Url = format!("http://{host}/").parse().map_err(|_| invalid())?;
    let host = normalize_host(parsed.host_str().ok_or_else(invalid)?);
    Ok(TrustedHost { host, port })
}

/// Addresses that are never acceptable, even for operator-trusted hosts.
///
/// Link-local covers cloud instance metadata (169.254.169.254, fe80::/10);
/// `fd00:ec2::254` is the AWS IMDS IPv6 endpoint.
fn is_always_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                // Oracle Cloud and Alibaba Cloud metadata endpoints.
                || v4 == std::net::Ipv4Addr::new(192, 0, 0, 192)
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = embedded_ipv4(v6) {
                return is_always_blocked(IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_unspecified()
                || v6.is_multicast()
                || s[0] & 0xffc0 == 0xfe80
                || s == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
                // Local-use NAT64 and Teredo hide the IPv4 address they reach.
                || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001)
                || (s[0] == 0x2001 && s[1] == 0)
        }
    }
}

/// Static checks that do not need DNS. Use when persisting a URL so obviously
/// bad destinations are rejected with a 4xx instead of failing later.
pub fn validate_destination(
    url: &str,
    policy: &OutboundPolicy,
) -> Result<reqwest::Url, OutboundUrlError> {
    let parsed: reqwest::Url = url.parse().map_err(|_| OutboundUrlError::Invalid)?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(OutboundUrlError::Invalid);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OutboundUrlError::Disallowed);
    }

    if policy.trusts(&parsed) {
        let literal = match parsed.host() {
            Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
            Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
            _ => None,
        };
        if literal.is_some_and(is_always_blocked) {
            return Err(OutboundUrlError::Disallowed);
        }
        return Ok(parsed);
    }

    if !is_valid_callback_url(url) {
        return Err(OutboundUrlError::Disallowed);
    }
    Ok(parsed)
}

/// Build a client bound to vetted addresses for `url`.
///
/// `timeout` bounds the whole request including the body; pick it per call
/// site (short for API calls, longer for bulk downloads).
pub async fn guarded_client(
    url: &str,
    policy: &OutboundPolicy,
    timeout: Duration,
) -> Result<(reqwest::Client, reqwest::Url), OutboundUrlError> {
    let parsed = validate_destination(url, policy)?;
    let trusted = policy.trusts(&parsed);

    #[allow(
        clippy::disallowed_methods,
        reason = "this is the guarded outbound client; destination is vetted above"
    )]
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout);

    match parsed.host() {
        Some(url::Host::Domain(hostname)) => {
            let port = parsed
                .port_or_known_default()
                .ok_or(OutboundUrlError::Invalid)?;
            let lookup =
                tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((hostname, port))).await;
            let Ok(Ok(addrs)) = lookup else {
                return Err(OutboundUrlError::Unresolvable);
            };
            let addrs: Vec<SocketAddr> = addrs.collect();
            let safe = if trusted {
                !addrs.is_empty() && addrs.iter().all(|a| !is_always_blocked(a.ip()))
            } else {
                callback_addresses_are_safe(&addrs)
            };
            if !safe {
                return Err(OutboundUrlError::Disallowed);
            }
            builder = builder.resolve_to_addrs(hostname, &addrs);
        }
        Some(url::Host::Ipv4(_)) | Some(url::Host::Ipv6(_)) => {
            // IP literals were fully vetted by `validate_destination`.
        }
        None => return Err(OutboundUrlError::Invalid),
    }

    let client = builder.build().map_err(|_| OutboundUrlError::Client)?;
    Ok((client, parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn public_only_rejects_internal_destinations() {
        let policy = OutboundPolicy::public_only();
        for url in [
            "http://127.0.0.1/",
            "http://localhost/",
            "http://10.0.0.1/",
            "http://192.168.1.10/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fd00:ec2::254]/",
            "http://[64:ff9b::a9fe:a9fe]/",
            "http://[64:ff9b::7f00:1]/",
            "http://[2002:7f00:1::]/",
            "http://[::7f00:1]/",
            "http://[::ffff:0:7f00:1]/",
            "http://[2001:0:4136:e378::1]/",
            "http://0.1.2.3/",
            "http://192.0.0.192/",
            "http://240.0.0.1/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://foo.localhost/",
            "http://localhost./",
            "http://metadata.google.internal./",
            "http://100.64.0.1/",
            "http://metadata.google.internal/",
            "http://1.1.1.1:8080/",
            "http://user:pass@1.1.1.1/",
        ] {
            assert_eq!(
                guarded_client(url, &policy, T).await.err(),
                Some(OutboundUrlError::Disallowed),
                "{url} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn rejects_non_http_schemes() {
        let policy = OutboundPolicy::public_only();
        for url in ["file:///etc/passwd", "gopher://1.1.1.1/", "not a url"] {
            assert_eq!(
                guarded_client(url, &policy, T).await.err(),
                Some(OutboundUrlError::Invalid),
                "{url} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn public_ip_literal_is_allowed() {
        let policy = OutboundPolicy::public_only();
        assert!(guarded_client("https://1.1.1.1/x", &policy, T)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn trusted_host_allows_private_address_and_port() {
        let policy = OutboundPolicy::with_trusted_hosts(&["10.0.0.5:8080", "localhost"]).unwrap();
        assert!(guarded_client("http://10.0.0.5:8080/api", &policy, T)
            .await
            .is_ok());
        assert!(guarded_client("http://localhost:3000/api", &policy, T)
            .await
            .is_ok());
        // Port is part of the trust entry.
        assert_eq!(
            guarded_client("http://10.0.0.5:9000/api", &policy, T)
                .await
                .err(),
            Some(OutboundUrlError::Disallowed)
        );
        // Other private hosts stay blocked.
        assert_eq!(
            guarded_client("http://10.0.0.6:8080/api", &policy, T)
                .await
                .err(),
            Some(OutboundUrlError::Disallowed)
        );
    }

    #[tokio::test]
    async fn metadata_addresses_blocked_even_when_trusted() {
        let policy = OutboundPolicy::with_trusted_hosts(&[
            "169.254.169.254",
            "[fd00:ec2::254]",
            "[64:ff9b::a9fe:a9fe]",
            "[64:ff9b:1::a9fe:a9fe]",
            "[2001:0:4136:e378::1]",
            "192.0.0.192",
            "100.100.100.200",
        ])
        .unwrap();
        for url in [
            "http://169.254.169.254/",
            "http://[fd00:ec2::254]/",
            "http://[64:ff9b::a9fe:a9fe]/",
            "http://[64:ff9b:1::a9fe:a9fe]/",
            "http://[2001:0:4136:e378::1]/",
            "http://192.0.0.192/",
            "http://100.100.100.200/",
        ] {
            assert_eq!(
                guarded_client(url, &policy, T).await.err(),
                Some(OutboundUrlError::Disallowed),
                "{url} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn trusted_host_matching_ignores_trailing_dot_and_case() {
        let policy = OutboundPolicy::with_trusted_hosts(&["LocalHost.:8080"]).unwrap();
        assert!(guarded_client("http://localhost:8080/", &policy, T)
            .await
            .is_ok());
        assert!(guarded_client("http://localhost.:8080/", &policy, T)
            .await
            .is_ok());
        // An explicit default port matches URLs that omit it.
        let policy = OutboundPolicy::with_trusted_hosts(&["localhost:80"]).unwrap();
        assert!(guarded_client("http://localhost/", &policy, T)
            .await
            .is_ok());
    }

    /// Complements the clippy `disallowed-methods` guardrail, which cannot
    /// match `Default` trait impls. Best effort: it catches
    /// `Client::default()`, `ClientBuilder::default()` and
    /// `let x: reqwest::Client = Default::default()` on one line (ignoring
    /// whitespace and comment-only lines), not renamed imports or multi-line
    /// forms. This file is scanned up to its test module.
    #[test]
    fn no_default_constructed_reqwest_clients() {
        const PATTERNS: [&str; 4] = [
            "Client::default(",
            "ClientBuilder::default(",
            ":reqwest::Client=Default::default(",
            ":reqwest::ClientBuilder=Default::default(",
        ];
        let this_file = std::path::Path::new(file!())
            .file_name()
            .unwrap()
            .to_owned();
        fn walk(dir: &std::path::Path, this_file: &std::ffi::OsStr, hits: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, this_file, hits);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let is_this_file = path.file_name() == Some(this_file);
                    let src = std::fs::read_to_string(&path).unwrap();
                    for (i, line) in src.lines().enumerate() {
                        let trimmed = line.trim_start();
                        if is_this_file && trimmed.starts_with("#[cfg(test)]") {
                            break;
                        }
                        if trimmed.starts_with("//") || trimmed.starts_with("/*") {
                            continue;
                        }
                        let code: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                        if PATTERNS.iter().any(|p| code.contains(p)) {
                            hits.push(format!("{}:{}", path.display(), i + 1));
                        }
                    }
                }
            }
        }
        let mut hits = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &this_file,
            &mut hits,
        );
        assert!(
            hits.is_empty(),
            "use services::outbound_http::guarded_client instead of a default reqwest client: {hits:?}"
        );
    }

    #[test]
    fn trusted_host_parsing() {
        let p = OutboundPolicy::with_trusted_hosts(&[
            " RustShare.Internal:8080 ",
            "files",
            "[fd12::1]:9000",
        ])
        .unwrap();
        assert_eq!(
            p.trusted_hosts,
            vec![
                TrustedHost {
                    host: "rustshare.internal".into(),
                    port: Some(8080)
                },
                TrustedHost {
                    host: "files".into(),
                    port: None
                },
                TrustedHost {
                    host: "[fd12::1]".into(),
                    port: Some(9000)
                },
            ]
        );
        for bad in [
            "",
            "http://x",
            "a/b",
            "u@h",
            "host:notaport",
            "host:",
            "host:8080?x",
            "host?x",
            "host#x",
            "host:80:80",
            "a b",
            "[::1]x",
            "host:99999",
        ] {
            assert!(
                OutboundPolicy::with_trusted_hosts(&[bad]).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }
}
