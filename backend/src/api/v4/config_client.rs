use crate::api::AppState;
use crate::error::ApiResult;
use crate::mattermost_compat::{capabilities, id::encode_mm_id, mm_version};
use crate::models::email::MailProviderSettings;
use crate::models::server_config::{AuthConfig, SiteConfig};
use axum::{
    extract::{Query, State},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/config/client", get(get_client_config))
        .route("/license/client", get(get_client_license))
}

#[derive(Deserialize)]
pub struct LicenseQuery {
    pub format: Option<String>,
}

pub async fn get_client_config(
    State(state): State<AppState>,
    Query(query): Query<LicenseQuery>,
) -> ApiResult<impl IntoResponse> {
    if !matches!(query.format.as_deref(), Some("old")) {
        return Ok((
            axum::http::StatusCode::NOT_IMPLEMENTED,
            Json(serde_json::json!({
                "id": "api.config.client.old_format.app_error",
                "message": "The new format for client config is not supported yet. Please provide \"format=old\" in the request.",
                "detailed_error": "",
                "request_id": "",
                "status_code": 501
            })),
        ));
    }

    let (site, auth) = sqlx::query_as::<
        _,
        (sqlx::types::Json<SiteConfig>, sqlx::types::Json<AuthConfig>),
    >("SELECT site, authentication FROM server_config WHERE id = 'default'")
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .map(|row| (row.0 .0, row.1 .0))
    .unwrap_or_else(|| (SiteConfig::default(), AuthConfig::default()));

    // Get email settings from provider system
    let provider_settings: Option<MailProviderSettings> = sqlx::query_as(
        r#"
        SELECT * FROM mail_provider_settings
        WHERE enabled = true AND is_default = true
        ORDER BY tenant_id NULLS LAST
        LIMIT 1
        "#,
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    let diagnostic_id = diagnostic_id(&site);
    Ok((
        axum::http::StatusCode::OK,
        Json(legacy_config(
            &site,
            &auth,
            provider_settings.as_ref(),
            &diagnostic_id,
            state.config.compatibility.mobile_sso_code_exchange,
        )),
    ))
}

pub async fn get_client_license(
    State(_state): State<AppState>,
    Query(query): Query<LicenseQuery>,
) -> ApiResult<impl IntoResponse> {
    // Mattermost only serves the legacy licence payload and rejects a missing
    // or unknown `format` with 400 (`channels/api4/license.go`). RustChat has
    // no modern licence payload to expose, so keep the same contract.
    if !matches!(query.format.as_deref(), Some("old")) {
        return Err(crate::error::AppError::BadRequest(
            "api.license.client.old_format.app_error: The client licence endpoint requires \"format=old\"."
                .to_string(),
        ));
    }

    Ok(Json(legacy_license()))
}

/// Capability fields in the `format=old` license payload.
const LICENSE_FIELDS: &[(&str, &str)] = &[
    ("LDAP", "ldap"),
    ("LDAPGroups", "ldap"),
    ("MFA", "mfa"),
    ("SAML", "saml"),
    ("GoogleOAuth", "google_oauth"),
    ("Office365OAuth", "office365_oauth"),
    ("OpenId", "oidc"),
    ("Compliance", "compliance"),
    ("Elasticsearch", "elasticsearch"),
    ("DataRetention", "data_retention"),
    ("SharedChannels", "shared_channels"),
    ("RemoteClusterService", "remote_cluster"),
];

/// `format=old` license payload. RustChat runs as an unlicensed "free" build:
/// commercial entitlements are reported as `false` unless the manifest says the
/// corresponding capability is actually implemented. Capability booleans still
/// come from the manifest.
fn legacy_license() -> serde_json::Value {
    let mut body = serde_json::json!({
        "IsLicensed": "false", "Cluster": "false", "Metrics": "false",
        "MHPNS": "false", "Announcement": "false",
        "IDLoadedPushNotifications": "false", "EmailNotificationContents": "false",
        "MessageExport": "false", "CustomPermissionsSchemes": "false",
        "GuestAccounts": "false", "GuestAccountsPermissions": "false",
        "CustomTermsOfService": "false", "LockTeammateNameDisplay": "false",
        "Cloud": "false", "OutgoingOAuthConnections": "false",
        "SelfHostedProducts": "false", "SkuShortName": "free", "Users": "0",
    });
    for &(field, feature) in LICENSE_FIELDS {
        body[field] = capabilities::client_flag(feature).into();
    }
    body
}

fn legacy_config(
    site: &SiteConfig,
    auth: &AuthConfig,
    provider_settings: Option<&MailProviderSettings>,
    diagnostic_id: &str,
    mobile_sso_code_exchange_enabled: bool,
) -> serde_json::Value {
    // Extract email settings from provider or use defaults
    let send_email_notifications = provider_settings
        .map(|p| p.enabled && !p.from_address.is_empty())
        .unwrap_or(false);
    let enable_email_batching = false; // Not yet implemented in provider system
    let email_notification_content = "full"; // Default value
    let calls_enabled = capabilities::client_flag("calls") == "true";
    use serde_json::{json, Map, Value};

    let mut map = Map::new();
    let insert = |map: &mut Map<String, Value>, key: &str, value: &str| {
        map.insert(key.to_string(), Value::String(value.to_string()));
    };

    // Every capability boolean is derived from the manifest (ADR-010).
    for &(feature, field) in capabilities::CLIENT_CONFIG_FIELDS {
        insert(&mut map, field, capabilities::client_flag(feature));
    }
    let native_profile = if crate::services::native_push::native_push_enabled() {
        "true"
    } else {
        "false"
    };
    insert(&mut map, "NativePushProfile", native_profile);

    insert(&mut map, "AboutLink", &site.about_link);
    insert(
        &mut map,
        "AllowDownloadLogs",
        bool_str(site.allow_download_logs),
    );
    insert(
        &mut map,
        "AndroidAppDownloadLink",
        &site.android_app_download_link,
    );
    insert(&mut map, "AndroidLatestVersion", "");
    insert(&mut map, "AndroidMinVersion", "");
    insert(&mut map, "AppDownloadLink", &site.app_download_link);
    insert(
        &mut map,
        "AppsPluginEnabled",
        capabilities::client_flag("plugins"),
    );
    insert(&mut map, "AsymmetricSigningPublicKey", "");
    insert(&mut map, "BuildDate", "");
    insert(&mut map, "BuildEnterpriseReady", "false");
    insert(&mut map, "BuildHash", "");
    insert(&mut map, "BuildHashEnterprise", "none");
    insert(&mut map, "BuildNumber", mm_version());
    insert(&mut map, "CWSURL", "");
    insert(&mut map, "CustomBrandText", &site.custom_brand_text);
    insert(
        &mut map,
        "CustomDescriptionText",
        &site.custom_description_text,
    );
    insert(&mut map, "DefaultClientLocale", &site.default_locale);
    insert(&mut map, "SiteName", &site.site_name);
    insert(&mut map, "SiteURL", &site.site_url);
    insert(&mut map, "Version", mm_version());
    insert(&mut map, "DiagnosticId", diagnostic_id);
    insert(
        &mut map,
        "EnableCustomBrand",
        bool_str(site.enable_custom_brand),
    );
    insert(
        &mut map,
        "EnableCustomEmoji",
        bool_str(site.enable_custom_emoji),
    );
    insert(&mut map, "EnableEmojiPicker", "true"); // Required for mobile reactions
    insert(&mut map, "EnableGifPicker", "true"); // Required for GIF picker in mobile
    insert(&mut map, "EnableFile", bool_str(site.enable_file));
    insert(
        &mut map,
        "EnableUserStatuses",
        bool_str(site.enable_user_statuses),
    );
    insert(&mut map, "EnableAskCommunityLink", "true");
    insert(&mut map, "EnableBotAccountCreation", "true");
    insert(&mut map, "EnableClientMetrics", "true");
    insert(&mut map, "EnableComplianceExport", "false");
    insert(&mut map, "EnableDesktopLandingPage", "true");
    insert(
        &mut map,
        "EnableDiagnostics",
        bool_str(site.diagnostics_enabled),
    );
    insert(
        &mut map,
        "DiagnosticsEnabled",
        bool_str(site.diagnostics_enabled),
    );
    insert(
        &mut map,
        "EnableGuestAccounts",
        bool_str(auth.enable_guest_accounts),
    );
    insert(&mut map, "EnableJoinLeaveMessageByDefault", "true");
    // Enterprise auth methods are advertised only when both the manifest
    // supports them and the server configuration enables them.
    insert(
        &mut map,
        "EnableLdap",
        bool_str(capabilities::client_flag("ldap") == "true" && auth.enable_ldap),
    );
    insert(
        &mut map,
        "EnableMultifactorAuthentication",
        bool_str(
            capabilities::client_flag("mfa") == "true" && auth.enable_multifactor_authentication,
        ),
    );
    insert(
        &mut map,
        "EnableOpenServer",
        bool_str(auth.enable_open_server),
    );
    insert(
        &mut map,
        "EnableSaml",
        bool_str(capabilities::client_flag("saml") == "true" && auth.enable_saml),
    );
    insert(
        &mut map,
        "EnableSignInWithEmail",
        bool_str(auth.enable_email_password && auth.enable_sign_in_with_email),
    );
    insert(
        &mut map,
        "EnableSignInWithUsername",
        bool_str(auth.enable_email_password && auth.enable_sign_in_with_username),
    );
    insert(
        &mut map,
        "EnableSignUpWithEmail",
        bool_str(auth.allow_registration && auth.enable_sign_up_with_email),
    );
    insert(
        &mut map,
        "EnableSignUpWithGitLab",
        bool_str(auth.enable_sign_up_with_gitlab),
    );
    insert(
        &mut map,
        "EnableSignUpWithGoogle",
        bool_str(auth.enable_sign_up_with_google),
    );
    insert(
        &mut map,
        "EnableSignUpWithOffice365",
        bool_str(auth.enable_sign_up_with_office365),
    );
    insert(
        &mut map,
        "EnableSignUpWithOpenId",
        bool_str(auth.enable_sign_up_with_openid),
    );
    insert(
        &mut map,
        "EnableUserCreation",
        bool_str(auth.allow_registration && auth.enable_user_creation),
    );
    // MFA enforcement is only honoured when the manifest supports MFA; the
    // server config alone must not expose an unimplemented capability.
    let mfa_enforced =
        auth.enforce_multifactor_authentication && capabilities::client_flag("mfa") == "true";
    insert(
        &mut map,
        "EnforceMultifactorAuthentication",
        bool_str(mfa_enforced),
    );
    insert(&mut map, "FeatureFlagAppsEnabled", "false");
    // ABAC and custom profile attributes are not implemented (ABAC has no
    // backend; custom profile creation is a 501 stub), so they are not
    // advertised until implemented and tracked in the capability manifest.
    insert(&mut map, "FeatureFlagAttributeBasedAccessControl", "false");
    insert(&mut map, "FeatureFlagChannelBookmarks", "true");
    insert(&mut map, "FeatureFlagCloudAnnualRenewals", "false");
    insert(&mut map, "FeatureFlagCloudDedicatedExportUI", "false");
    insert(&mut map, "FeatureFlagCloudIPFiltering", "false");
    insert(&mut map, "FeatureFlagConsumePostHook", "false");
    insert(&mut map, "FeatureFlagContentFlagging", "false");
    insert(&mut map, "FeatureFlagCustomProfileAttributes", "false");
    insert(&mut map, "FeatureFlagDeprecateCloudFree", "false");
    insert(&mut map, "FeatureFlagEnableExportDirectDownload", "false");
    insert(&mut map, "FeatureFlagEnableRemoteClusterService", "false");
    insert(&mut map, "FeatureFlagEnableSharedChannelsDMs", "false");
    insert(
        &mut map,
        "FeatureFlagEnableSharedChannelsMemberSync",
        "false",
    );
    insert(
        &mut map,
        "FeatureFlagEnableSharedChannelsPlugins",
        capabilities::client_flag("shared_channels"),
    );
    insert(
        &mut map,
        "FeatureFlagEnableSyncAllUsersForRemoteCluster",
        "false",
    );
    insert(
        &mut map,
        "FeatureFlagExperimentalAuditSettingsSystemConsoleUI",
        "true",
    );
    insert(
        &mut map,
        "FeatureFlagMobileSSOCodeExchange",
        bool_str(mobile_sso_code_exchange_enabled),
    );
    insert(&mut map, "FeatureFlagMoveThreadsEnabled", "false");
    insert(&mut map, "FeatureFlagNormalizeLdapDNs", "false");
    insert(&mut map, "FeatureFlagNotificationMonitoring", "true");
    insert(&mut map, "FeatureFlagOnboardingTourTips", "true");
    insert(&mut map, "FeatureFlagPermalinkPreviews", "false");
    insert(&mut map, "FeatureFlagStreamlinedMarketplace", "true");
    insert(&mut map, "FeatureFlagTestBoolFeature", "false");
    insert(&mut map, "FeatureFlagTestFeature", "off");
    insert(&mut map, "FeatureFlagWebSocketEventScope", "true");
    insert(&mut map, "FeatureFlagWysiwygEditor", "false");
    insert(&mut map, "FileLevel", "INFO");
    insert(&mut map, "ForgotPasswordLink", "");
    insert(&mut map, "GitLabButtonColor", "");
    insert(&mut map, "GitLabButtonText", "");
    insert(
        &mut map,
        "GuestAccountsEnforceMultifactorAuthentication",
        bool_str(mfa_enforced),
    );
    insert(&mut map, "HasImageProxy", "false");
    insert(&mut map, "HelpLink", &site.help_link);
    insert(&mut map, "HideGuestTags", "false");
    insert(&mut map, "IosAppDownloadLink", &site.ios_app_download_link);
    insert(&mut map, "IosLatestVersion", "");
    insert(&mut map, "IosMinVersion", "");
    insert(&mut map, "LdapLoginButtonBorderColor", "");
    insert(&mut map, "LdapLoginButtonColor", "");
    insert(&mut map, "LdapLoginButtonTextColor", "");
    insert(&mut map, "LdapLoginFieldName", "");
    insert(&mut map, "MobileExternalBrowser", "false");
    insert(
        &mut map,
        "PasswordMinimumLength",
        &auth.password_min_length.to_string(),
    );
    insert(
        &mut map,
        "PasswordEnableForgotLink",
        bool_str(auth.password_enable_forgot_link),
    );
    insert(
        &mut map,
        "PasswordRequireLowercase",
        bool_str(auth.password_require_lowercase),
    );
    insert(
        &mut map,
        "PasswordRequireNumber",
        bool_str(auth.password_require_number),
    );
    insert(
        &mut map,
        "PasswordRequireSymbol",
        bool_str(auth.password_require_symbol),
    );
    insert(
        &mut map,
        "PasswordRequireUppercase",
        bool_str(auth.password_require_uppercase),
    );
    insert(
        &mut map,
        "PluginsEnabled",
        capabilities::client_flag("plugins"),
    );
    insert(&mut map, "PrivacyPolicyLink", &site.privacy_policy_link);
    insert(&mut map, "ReportAProblemLink", &site.report_a_problem_link);
    insert(&mut map, "ReportAProblemMail", "");
    insert(&mut map, "ReportAProblemType", "default");
    insert(&mut map, "SamlLoginButtonBorderColor", "");
    insert(&mut map, "SamlLoginButtonColor", "");
    insert(&mut map, "SamlLoginButtonText", "");
    insert(&mut map, "SamlLoginButtonTextColor", "");
    insert(&mut map, "ServiceEnvironment", &site.service_environment);
    insert(&mut map, "SupportEmail", &site.support_email);
    insert(&mut map, "TelemetryId", diagnostic_id);
    insert(&mut map, "TermsOfServiceLink", &site.terms_of_service_link);
    insert(&mut map, "WebsocketPort", "80");
    insert(&mut map, "WebsocketSecurePort", "443");
    insert(&mut map, "WebsocketURL", "");
    insert(
        &mut map,
        "PostEditTimeLimit",
        &site.post_edit_time_limit_seconds.to_string(),
    );
    let allow_edit_post = if site.post_edit_time_limit_seconds == 0 {
        "never"
    } else if site.post_edit_time_limit_seconds > 0 {
        "time_limit"
    } else {
        "always"
    };
    insert(&mut map, "AllowEditPost", allow_edit_post);
    insert(&mut map, "MaxReactionsPerPost", "50");
    // Typing indicators (used by Mattermost mobile/web clients).
    // Mobile defaults to `false` when missing, which disables typing emits.
    insert(&mut map, "EnableUserTypingMessages", "true");
    // Activity-based typing emits every 2s to avoid per-keystroke websocket traffic.
    insert(&mut map, "TimeBetweenUserTypingUpdatesMilliseconds", "2000");
    insert(&mut map, "MaxNotificationsPerChannel", "1000");

    // Add calls-related settings for mobile app. Every calls boolean below
    // derives from the same manifest flag so they can never disagree.
    insert(&mut map, "EnableCalls", bool_str(calls_enabled));
    insert(&mut map, "AllowEnableCalls", bool_str(calls_enabled));
    insert(&mut map, "DefaultEnabled", bool_str(calls_enabled));
    insert(&mut map, "EnableRinging", bool_str(calls_enabled));

    // Push notifications settings
    insert(
        &mut map,
        "SendPushNotifications",
        bool_str(site.send_push_notifications),
    );
    insert(
        &mut map,
        "EnablePushNotifications",
        bool_str(site.send_push_notifications),
    );
    insert(
        &mut map,
        "PushNotificationServer",
        "https://push.mattermost.com",
    ); // Dummy value, actual push goes through our proxy
    insert(&mut map, "PushNotificationContents", "full"); // full, generic, or id

    // Email notifications settings (from provider system)
    insert(
        &mut map,
        "SendEmailNotifications",
        bool_str(send_email_notifications),
    );
    insert(
        &mut map,
        "EnableEmailBatching",
        bool_str(enable_email_batching),
    );
    insert(
        &mut map,
        "EmailNotificationContentsType",
        email_notification_content,
    );

    // WebSocket settings for stable connections
    insert(&mut map, "WebsocketURL", &site.websocket_url);
    insert(&mut map, "WebsocketPort", &site.websocket_port);
    insert(&mut map, "WebsocketSecurePort", &site.websocket_secure_port);
    insert(&mut map, "EnableReliableWebSockets", "true");

    // Add PluginSettings for calls plugin (required by mobile app)
    map.insert(
        "PluginSettings".to_string(),
        json!({
            "EnableCalls": calls_enabled,
            "AllowEnableCalls": calls_enabled,
            "DefaultEnabled": calls_enabled,
            "EnableRinging": calls_enabled,
            "Plugins": {
                "com.mattermost.calls": {
                    "enable": calls_enabled,
                    "allowenablecalls": calls_enabled,
                    "enable ringing": calls_enabled,
                    "defaultenabled": calls_enabled
                }
            }
        }),
    );

    // Add essential fields for mobile
    insert(
        &mut map,
        "EnableMobileFileDownload",
        bool_str(site.enable_mobile_file_download),
    );
    insert(
        &mut map,
        "EnableMobileFileUpload",
        bool_str(site.enable_mobile_file_upload),
    );
    insert(&mut map, "NoAccounts", bool_str(!auth.allow_registration));
    insert(&mut map, "EmailLoginButtonBorderColor", "#2389D7");
    insert(&mut map, "EmailLoginButtonColor", "#0000");
    insert(&mut map, "EmailLoginButtonTextColor", "#2389D7");
    insert(&mut map, "OpenIdButtonColor", "");
    insert(&mut map, "OpenIdButtonText", "");

    Value::Object(map)
}

fn diagnostic_id(site: &SiteConfig) -> String {
    let seed = if !site.site_url.is_empty() {
        site.site_url.as_bytes()
    } else if !site.site_name.is_empty() {
        site.site_name.as_bytes()
    } else {
        b"rustchat"
    };

    let mut hasher = Sha256::new();
    hasher.update(seed);
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);

    Uuid::from_slice(&bytes)
        .map(encode_mm_id)
        .unwrap_or_else(|_| encode_mm_id(Uuid::new_v4()))
}

fn bool_str(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

#[cfg(test)]
mod tests {
    use super::{legacy_config, legacy_license, LICENSE_FIELDS};
    use crate::mattermost_compat::capabilities::{
        client_flag, feature, FeatureStatus, CLIENT_CONFIG_FIELDS,
    };
    use crate::models::server_config::{AuthConfig, SiteConfig};

    #[test]
    fn client_config_flags_match_manifest() {
        let config = legacy_config(
            &SiteConfig::default(),
            &AuthConfig::default(),
            None,
            "",
            false,
        );
        for &(feature, field) in CLIENT_CONFIG_FIELDS {
            assert_eq!(
                config[field],
                client_flag(feature),
                "`{field}` / `{feature}`"
            );
        }
        assert_eq!(config["SAML"], "false");
        assert_eq!(config["OpenId"], "true");
        assert_eq!(
            config["NativePushProfile"],
            if crate::services::native_push::native_push_enabled() {
                "true"
            } else {
                "false"
            }
        );
        assert_eq!(config["PluginsEnabled"], client_flag("plugins"));
        assert_eq!(config["AppsPluginEnabled"], client_flag("plugins"));
        assert_eq!(
            config["FeatureFlagEnableSharedChannelsPlugins"],
            client_flag("shared_channels")
        );

        // Unimplemented features must not be advertised even when the
        // corresponding client feature flag exists.
        assert_eq!(config["FeatureFlagAttributeBasedAccessControl"], "false");
        assert_eq!(config["FeatureFlagCustomProfileAttributes"], "false");

        let calls = client_flag("calls");
        assert_eq!(calls, "true");
        for field in [
            "EnableCalls",
            "AllowEnableCalls",
            "DefaultEnabled",
            "EnableRinging",
        ] {
            assert_eq!(config[field], calls, "top-level `{field}`");
            assert_eq!(
                config["PluginSettings"][field],
                calls == "true",
                "PluginSettings `{field}`"
            );
            assert_eq!(
                config["PluginSettings"]["Plugins"]["com.mattermost.calls"][calls_field(field)],
                calls == "true",
                "calls plugin setting for `{field}`"
            );
        }

        let license = legacy_license();
        for &(field, feature) in LICENSE_FIELDS {
            assert_eq!(
                license[field],
                client_flag(feature),
                "`{field}` / `{feature}`"
            );
        }
    }

    fn calls_field(field: &str) -> &str {
        match field {
            "EnableCalls" => "enable",
            "AllowEnableCalls" => "allowenablecalls",
            "DefaultEnabled" => "defaultenabled",
            "EnableRinging" => "enable ringing",
            other => panic!("unexpected calls field `{other}`"),
        }
    }

    #[test]
    fn enterprise_auth_flags_require_manifest_support() {
        let auth = AuthConfig {
            enable_ldap: true,
            enable_multifactor_authentication: true,
            enable_saml: true,
            ..AuthConfig::default()
        };
        let config = legacy_config(&SiteConfig::default(), &auth, None, "", false);

        // The manifest does not support these features, so enabled server
        // config must not advertise them to clients.
        assert_eq!(config["EnableLdap"], "false");
        assert_eq!(config["EnableMultifactorAuthentication"], "false");
        assert_eq!(
            config["GuestAccountsEnforceMultifactorAuthentication"],
            "false"
        );
        assert_eq!(config["EnableSaml"], "false");
    }

    #[test]
    fn legacy_license_is_honest_about_unsupported_features() {
        let license = legacy_license();
        // Mattermost's unlicensed payload guarantees `IsLicensed`. RustChat's
        // `SkuShortName` and capability flags are an extension, exercised here
        // directly so the route contract test can stay MM-only.
        assert_eq!(license["IsLicensed"], "false");
        assert_eq!(license["SkuShortName"], "free");

        for &(field, key) in LICENSE_FIELDS {
            if feature(key).map(|capability| capability.status) == Some(FeatureStatus::Unsupported)
            {
                assert_eq!(license[field], "false", "`{field}` / `{key}`");
            }
        }

        for field in [
            "Cluster",
            "Metrics",
            "MHPNS",
            "Announcement",
            "IDLoadedPushNotifications",
            "EmailNotificationContents",
            "MessageExport",
            "CustomPermissionsSchemes",
            "GuestAccounts",
            "GuestAccountsPermissions",
            "CustomTermsOfService",
            "LockTeammateNameDisplay",
            "Cloud",
            "OutgoingOAuthConnections",
            "SelfHostedProducts",
        ] {
            assert_eq!(license[field], "false", "commercial flag `{field}`");
        }
    }
}
