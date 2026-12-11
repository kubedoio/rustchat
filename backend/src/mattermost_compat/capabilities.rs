//! Capability manifest loader (ADR-010, `contracts/capability-manifest.md`).
//! The embedded JSON is the single source of truth for advertised capabilities.

use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};
use thiserror::Error;

pub const EMBEDDED_MANIFEST: &str = include_str!("../../compat/capabilities.json");
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureStatus {
    Supported,
    Partial,
    Unsupported,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureCapability {
    pub status: FeatureStatus,
    #[serde(default)]
    pub since: Option<String>,
    /// Only meaningful for `partial`: whether clients may enable the UI anyway.
    #[serde(default)]
    pub client_visible: Option<bool>,
    pub note: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub contract_test: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteOverride {
    pub status: FeatureStatus,
    pub reason: String,
    #[serde(default)]
    pub replaces: Option<String>,
    #[serde(default)]
    pub enforced: bool,
    /// Only meaningful for `partial`: names the test covering the route's
    /// status-only success envelope. Forbidden for `unsupported`.
    #[serde(default)]
    pub contract_test: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CapabilityManifest {
    pub schema_version: u32,
    pub mm_compat_version: String,
    pub updated_at: String,
    pub features: BTreeMap<String, FeatureCapability>,
    #[serde(default)]
    pub route_overrides: BTreeMap<String, RouteOverride>,
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("capability manifest is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("capability manifest schema_version {found} is unsupported; expected {expected}")]
    SchemaVersion { found: u32, expected: u32 },
    #[error("capability manifest is invalid: {0}")]
    Validation(String),
}

/// `/api/v4/config/client` field for each feature per capability-manifest §3.
/// `post_search` is intentionally absent: it has no client config boolean.
pub const CLIENT_CONFIG_FIELDS: &[(&str, &str)] = &[
    ("saml", "SAML"),
    ("ldap", "LDAP"),
    ("ldap", "LDAPGroups"),
    ("mfa", "MFA"),
    ("compliance", "Compliance"),
    ("elasticsearch", "Elasticsearch"),
    ("data_retention", "DataRetention"),
    ("plugins", "Plugins"),
    ("oauth_apps", "OAuthApps"),
    ("shared_channels", "SharedChannels"),
    ("remote_cluster", "RemoteCluster"),
    ("oidc", "OpenId"),
    ("google_oauth", "GoogleOAuth"),
    ("office365_oauth", "Office365OAuth"),
    ("calls", "CallsPlugin"),
];

/// Parsed manifest. Panics with a clear message on first use if the embedded
/// data is invalid; this is compile-time data, not request input.
pub fn manifest() -> &'static CapabilityManifest {
    static MANIFEST: OnceLock<CapabilityManifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        parse_manifest(EMBEDDED_MANIFEST)
            .unwrap_or_else(|error| panic!("invalid capability manifest: {error}"))
    })
}

/// Validate the embedded manifest without populating the cache. Startup calls
/// this so a malformed manifest fails fast instead of panicking on first
/// request.
pub fn validate() -> Result<(), ManifestError> {
    parse_manifest(EMBEDDED_MANIFEST).map(|_| ())
}

pub fn feature(key: &str) -> Option<&'static FeatureCapability> {
    manifest().features.get(key)
}

/// The `"true"`/`"false"` value advertised for a feature; unknown keys fail closed.
pub fn client_flag(key: &str) -> &'static str {
    match feature(key).map(|capability| (capability.status, capability.client_visible)) {
        Some((FeatureStatus::Supported, _)) | Some((FeatureStatus::Partial, Some(true))) => "true",
        _ => "false",
    }
}

/// Compatibility baseline advertised as `MM_VERSION`.
pub fn mm_version() -> &'static str {
    manifest().mm_compat_version.as_str()
}

fn parse_manifest(json: &str) -> Result<CapabilityManifest, ManifestError> {
    let manifest: CapabilityManifest = serde_json::from_str(json)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn validate_manifest(manifest: &CapabilityManifest) -> Result<(), ManifestError> {
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(ManifestError::SchemaVersion {
            found: manifest.schema_version,
            expected: SCHEMA_VERSION,
        });
    }
    if manifest.mm_compat_version.trim().is_empty()
        || manifest.updated_at.trim().is_empty()
        || manifest.features.is_empty()
    {
        return Err(invalid("manifest metadata and features must not be empty"));
    }
    let present = |value: Option<&str>| value.is_some_and(|value| !value.trim().is_empty());
    for (key, capability) in &manifest.features {
        let valid = match capability.status {
            FeatureStatus::Supported => {
                present(capability.since.as_deref()) && present(capability.contract_test.as_deref())
            }
            FeatureStatus::Partial => {
                present(capability.since.as_deref()) && present(capability.reason.as_deref())
            }
            FeatureStatus::Unsupported => {
                capability.since.is_none()
                    && capability.contract_test.is_none()
                    && present(capability.reason.as_deref())
            }
        };
        if !valid {
            return Err(invalid(format!(
                "feature `{key}` does not satisfy its `{:?}` field requirements",
                capability.status
            )));
        }
    }
    for (route, route_override) in &manifest.route_overrides {
        if route_override.status == FeatureStatus::Supported {
            return Err(invalid(format!("route override `{route}` is supported")));
        }
        if route_override.reason.trim().is_empty() {
            return Err(invalid(format!("route override `{route}` has no reason")));
        }
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> ManifestError {
    ManifestError::Validation(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use FeatureStatus::{Partial, Supported, Unsupported};

    const EXPECTED: [(&str, FeatureStatus); 16] = [
        ("calls", Partial),
        ("compliance", Unsupported),
        ("data_retention", Unsupported),
        ("elasticsearch", Unsupported),
        ("google_oauth", Supported),
        ("ldap", Unsupported),
        ("license", Partial),
        ("mfa", Unsupported),
        ("oauth_apps", Unsupported),
        ("office365_oauth", Partial),
        ("oidc", Supported),
        ("plugins", Unsupported),
        ("post_search", Partial),
        ("remote_cluster", Unsupported),
        ("saml", Unsupported),
        ("shared_channels", Unsupported),
    ];

    #[test]
    fn manifest_parses_and_validates() {
        let manifest = parse_manifest(EMBEDDED_MANIFEST).expect("embedded manifest must parse");
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.mm_compat_version, "9.5.0");
        assert_eq!(manifest.updated_at, "2026-12-09");
        assert_eq!(manifest.features.len(), EXPECTED.len());
        for (key, expected) in EXPECTED {
            assert_eq!(
                manifest.features[key].status, expected,
                "status for `{key}`"
            );
        }
        for key in ["calls", "post_search"] {
            assert_eq!(manifest.features[key].client_visible, Some(true));
        }
    }

    #[test]
    fn validate_accepts_embedded_manifest() {
        validate().expect("embedded manifest must validate without populating the cache");
    }

    #[test]
    fn route_overrides_parse() {
        let manifest = parse_manifest(EMBEDDED_MANIFEST).expect("embedded manifest must parse");
        assert!(!manifest.route_overrides.is_empty());
        // E1-T2 is complete: no `unsupported` override is still pending. A
        // pending route is now a `partial` implementation awaiting its E1-T2
        // follow-up; it keeps the pre-enforcement metadata shape whether or
        // not it already names a contract test.
        let pending = manifest
            .route_overrides
            .get("POST /users/sessions/device")
            .expect("pending partial override must exist");
        assert_eq!(pending.status, Partial);
        assert!(!pending.reason.trim().is_empty());
        assert!(pending.replaces.is_none());
        assert!(!pending.enforced);
        // The only E1-T2 replacement text left belongs to a converted
        // (enforced) shared-channel stub.
        let e1_t2 = manifest
            .route_overrides
            .get("GET /sharedchannels/users/{user_id}/can_dm/{other_user_id}")
            .expect("E1-T2 override must exist");
        assert!(e1_t2
            .replaces
            .as_deref()
            .is_some_and(|v| v.contains("E1-T2")));
        assert!(e1_t2.enforced);
        // `POST /notifications/ack` was the last pending E1-T2 route; it now
        // returns the standard 501 envelope.
        let ack = manifest
            .route_overrides
            .get("POST /notifications/ack")
            .expect("ack override must exist");
        assert_eq!(ack.status, Unsupported);
        assert!(ack.reason.contains("standard 501"));
        assert_eq!(ack.replaces.as_deref(), Some("already returns 501"));
        assert!(ack.enforced);
        // No `unsupported` override may remain un-enforced.
        assert!(manifest
            .route_overrides
            .values()
            .all(|override_| override_.status != Unsupported || override_.enforced));
        // Session routes implement the endpoint but keep the status-only
        // Mattermost envelope, so they are partial and name their contract test.
        let session = manifest
            .route_overrides
            .get("GET /users/me/sessions")
            .expect("session override must exist");
        assert_eq!(session.status, Partial);
        assert!(!session.enforced);
        assert!(session
            .contract_test
            .as_deref()
            .is_some_and(|v| v.starts_with("api_v4_session_management::")));
        let enforced = manifest
            .route_overrides
            .get("POST /ldap/sync")
            .expect("enforced override must exist");
        assert!(enforced.enforced);
        // A `partial` override may name the test covering its status-only
        // success envelope; this fixture keeps the real manifest untouched.
        let partial: RouteOverride = serde_json::from_str(
            r#"{
                "status": "partial",
                "reason": "still returns the status-only success envelope",
                "enforced": false,
                "contract_test": "api_v4_channels::delete_channel_contract"
            }"#,
        )
        .expect("partial route override with contract_test must deserialize");
        assert_eq!(partial.status, Partial);
        assert!(!partial.enforced);
        assert_eq!(
            partial.contract_test.as_deref(),
            Some("api_v4_channels::delete_channel_contract")
        );
    }

    #[test]
    fn version_matches_manifest() {
        assert_eq!(mm_version(), manifest().mm_compat_version);
        assert_eq!(mm_version(), "9.5.0");
    }

    #[test]
    fn rejects_unknown_schema_version() {
        let json = EMBEDDED_MANIFEST.replace("\"schema_version\": 1", "\"schema_version\": 2");
        assert!(matches!(
            parse_manifest(&json),
            Err(ManifestError::SchemaVersion { found: 2, .. })
        ));
    }

    fn assert_manifest_status(key: &str, expected: FeatureStatus, field: &str) {
        let capability = feature(key).unwrap();
        assert_eq!(capability.status, expected);
        assert_eq!(
            capability.client_visible,
            (expected == Partial).then_some(true)
        );
        assert_eq!(client_flag(key), "true");
        assert!(CLIENT_CONFIG_FIELDS
            .iter()
            .any(|&(mapped, mapped_field)| mapped == key && mapped_field == field));
    }

    #[test]
    fn manifest_oidc_status() {
        assert_manifest_status("oidc", Supported, "OpenId");
    }

    #[test]
    fn manifest_google_oauth_status() {
        assert_manifest_status("google_oauth", Supported, "GoogleOAuth");
    }

    #[test]
    fn manifest_office365_oauth_status() {
        assert_manifest_status("office365_oauth", Partial, "Office365OAuth");
    }

    #[test]
    fn manifest_calls_status() {
        assert_manifest_status("calls", Partial, "CallsPlugin");
    }

    #[test]
    fn manifest_post_search_status() {
        let capability = feature("post_search").unwrap();
        assert_eq!(capability.status, Partial);
        assert_eq!(capability.client_visible, Some(true));
        assert_eq!(client_flag("post_search"), "true");
    }
}
