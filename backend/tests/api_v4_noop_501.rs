#![allow(clippy::needless_borrows_for_generic_args)]
//! Regression tests for E1-T2: success-shaped no-ops must return the standard
//! capability-manifest 501 instead of an empty `200`.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const DETAIL_SESSIONS: &str = "user_sessions";
const DETAIL_TOKENS: &str = "personal_access_tokens";
const DETAIL_ACK: &str = "post_acknowledgements";
const DETAIL_LDAP: &str =
    "LDAP endpoints are available but backend LDAP operations are not implemented.";
const DETAIL_CUSTOM_PROFILE: &str =
    "The compatibility surface is present, but this operation is not implemented in this build.";
const DETAIL_FALLBACK: &str =
    "The requested Mattermost v4 endpoint is not available in this build.";

async fn setup_user(app: &common::TestApp) -> (String, String, String, String) {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Noop 501 Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("Failed to create organization");

    let username = format!("noop{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Noop 501",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("Failed to register user.");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("Failed to log in.");

    assert_eq!(200, login.status().as_u16());
    let token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .unwrap()
        .to_string();

    let me: Value = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("Failed to fetch current user.")
        .json()
        .await
        .expect("current user should be JSON");

    let user_id = me["id"]
        .as_str()
        .expect("current user id should be present")
        .to_string();

    (token, user_id, email, password)
}

async fn assert_unsupported(response: reqwest::Response, detailed_error: &str) {
    assert_eq!(501, response.status().as_u16());
    assert_eq!(
        Some("unsupported"),
        response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "unsupported routes must advertise x-mm-compat: unsupported"
    );
    assert_eq!(
        Some("application/json"),
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        "standard 501 responses must be application/json"
    );

    let body: Value = response.json().await.expect("response should be JSON");
    assert_eq!(
        body,
        json!({
            "id": "api.context.501",
            "message": "This endpoint is not implemented on this server",
            "detailed_error": detailed_error,
            "request_id": "",
            "status_code": 501
        })
    );
}

#[tokio::test]
async fn session_routes_return_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    // These handlers always answer 501, so the path id is irrelevant. A fixed
    // placeholder avoids CodeQL treating the returned user id as sensitive data
    // flowing into the request URL.
    let get_routes = [
        "/api/v4/users/me/sessions".to_string(),
        "/api/v4/users/placeholder-user/sessions".to_string(),
    ];
    let post_routes = [
        "/api/v4/users/placeholder-user/sessions/revoke".to_string(),
        "/api/v4/users/placeholder-user/sessions/revoke/all".to_string(),
        "/api/v4/users/sessions/revoke/all".to_string(),
    ];

    for path in get_routes {
        let response = app
            .api_client
            .get(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_SESSIONS).await;
    }

    for path in post_routes {
        let response = app
            .api_client
            .post(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_SESSIONS).await;
    }
}

#[tokio::test]
async fn token_routes_return_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    let get_routes = [
        "/api/v4/users/placeholder-user/tokens".to_string(),
        "/api/v4/users/tokens".to_string(),
        "/api/v4/users/tokens/token123".to_string(),
    ];
    let post_routes = [
        "/api/v4/users/tokens/revoke".to_string(),
        "/api/v4/users/tokens/disable".to_string(),
        "/api/v4/users/tokens/enable".to_string(),
        "/api/v4/users/tokens/search".to_string(),
    ];

    for path in get_routes {
        let response = app
            .api_client
            .get(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_TOKENS).await;
    }

    for path in post_routes {
        let response = app
            .api_client
            .post(format!("{}{path}", app.address))
            .header("Authorization", &auth)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_unsupported(response, DETAIL_TOKENS).await;
    }
}

#[tokio::test]
async fn post_ack_route_returns_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;

    let response = app
        .api_client
        .post(format!(
            "{}/api/v4/posts/{}/ack",
            app.address,
            Uuid::new_v4()
        ))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();

    assert_unsupported(response, DETAIL_ACK).await;
}

#[tokio::test]
async fn legacy_helpers_and_fallback_are_normalized_to_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, email, password) = setup_user(&app).await;

    // Legacy `stub_not_implemented` route (LDAP).
    let ldap_response = app
        .api_client
        .post(format!("{}/api/v4/ldap/test", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_unsupported(ldap_response, DETAIL_LDAP).await;

    // Legacy `mm_not_implemented` route (custom profile fields) needs a
    // system-manager role, so promote the user and re-login for a fresh token.
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("Failed to promote user to system_admin");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("Failed to log in as system admin");
    assert_eq!(200, login.status().as_u16());
    let admin_token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .unwrap()
        .to_string();

    let custom_profile_response = app
        .api_client
        .post(format!(
            "{}/api/v4/custom_profile_attributes/fields",
            app.address
        ))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "Department", "type": "text"}))
        .send()
        .await
        .unwrap();
    assert_unsupported(custom_profile_response, DETAIL_CUSTOM_PROFILE).await;

    // Router fallback for an unknown v4 route.
    let fallback_response = app
        .api_client
        .get(format!("{}/api/v4/this-route-does-not-exist", app.address))
        .send()
        .await
        .unwrap();
    assert_unsupported(fallback_response, DETAIL_FALLBACK).await;

    // A normal 200 route still advertises the generic compatibility marker.
    let ok_response = app
        .api_client
        .get(format!("{}/api/v4/config/client?format=old", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(200, ok_response.status().as_u16());
    assert_eq!(
        Some("1"),
        ok_response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "non-501 v4 routes must advertise x-mm-compat: 1"
    );
}

const DETAIL_SAML: &str = "saml";
const DETAIL_REMOTE_CLUSTER: &str = "remote_cluster";
const DETAIL_COMPLIANCE: &str = "compliance";
const DETAIL_DATA_RETENTION: &str = "data_retention";
const DETAIL_IP_FILTERING: &str = "ip_filtering";
const DETAIL_OAUTH_APPS: &str = "oauth_apps";
const DETAIL_LICENSE: &str = "license";
const DETAIL_TRIAL_LICENSE: &str = "trial_license";
const DETAIL_UPGRADE: &str = "upgrade_to_enterprise";
const DETAIL_REDIRECT: &str = "system_redirect";
const DETAIL_INVALID_EMAILS: &str = "invalid_emails";
const DETAIL_AUDITS: &str = "audits";
const DETAIL_UPLOADS: &str = "uploads";
const DETAIL_MIGRATE_AUTH: &str = "migrate_auth";
const DETAIL_PASSWORD_RESET: &str = "password_reset";
const DETAIL_EMAIL_VERIFICATION: &str = "email_verification";
const DETAIL_MFA: &str = "mfa";
const DETAIL_RESET_FAILED_ATTEMPTS: &str = "reset_failed_attempts";
const DETAIL_TERMS_OF_SERVICE: &str = "terms_of_service";
const DETAIL_TYPING: &str = "typing";
const DETAIL_NOTIFICATIONS: &str = "notifications";
const DETAIL_USER_AUTH: &str = "user_auth";
const DETAIL_BRAND_IMAGE: &str = "brand_image";
const DETAIL_CLOUD_PRODUCTS: &str = "cloud_products";
const DETAIL_CLOUD_CUSTOMER: &str = "cloud_customer";
const DETAIL_CLOUD_SUBSCRIPTION: &str = "cloud_subscription";
const DETAIL_CLOUD_INSTALLATION: &str = "cloud_installation";
const DETAIL_CLOUD_PREVIEW: &str = "cloud_preview";
const DETAIL_CLOUD_PAYMENT: &str = "cloud_payment";
const DETAIL_CLOUD_LIMITS: &str = "cloud_limits";
const DETAIL_CLOUD_WEBHOOK: &str = "cloud_webhook";
const DETAIL_ANALYTICS: &str = "analytics";
const DETAIL_CONFIG_RELOAD: &str = "config_reload";
const DETAIL_CACHE_INVALIDATION: &str = "cache_invalidation";
const DETAIL_DATABASE_RECYCLE: &str = "database_recycle";
const DETAIL_SERVER_BUSY: &str = "server_busy";
const DETAIL_SERVER_RESTART: &str = "server_restart";
const DETAIL_INTEGRITY_CHECK: &str = "integrity_check";
const DETAIL_SCHEMA_VERSION: &str = "schema_version";
const DETAIL_SYSTEM_ONBOARDING: &str = "system_onboarding";
const DETAIL_EMAIL_TEST: &str = "email_test";
const DETAIL_SITE_URL_TEST: &str = "site_url_test";
const DETAIL_S3_TEST: &str = "s3_test";
const DETAIL_CONFIG_ENVIRONMENT: &str = "config_environment";
const DETAIL_CLIENT_LOGS: &str = "client_logs";
const DETAIL_VIEWED_NOTICES: &str = "viewed_notices";
const DETAIL_CLIENT_PERF: &str = "client_perf";
const DETAIL_PRODUCT_NOTICES: &str = "product_notices";
const DETAIL_CHANNEL_GROUPS: &str = "channel_groups";
const DETAIL_CHANNEL_SCHEME: &str = "channel_scheme";
const DETAIL_CHANNEL_MODERATIONS: &str = "channel_moderations";
const DETAIL_ACCESS_CONTROL: &str = "access_control";
const DETAIL_CHANNEL_TIMEZONES: &str = "channel_timezones";
const DETAIL_TEAM_COMMANDS: &str = "team_commands";
const DETAIL_AGENTS: &str = "agents";
const DETAIL_RECAPS: &str = "recaps";
const DETAIL_SHARED_CHANNELS: &str = "shared_channels";
const DETAIL_NPS: &str = "nps";
const DETAIL_ACCESS_CONTROL_POLICIES: &str = "access_control_policies";
const DETAIL_ROLES: &str = "roles";
const DETAIL_PLUGINS: &str = "plugins";
const DETAIL_REPORTS: &str = "reports";
const DETAIL_AUDIT_CERTIFICATE: &str = "audit_certificate";

/// Fire a request for a stubbed route. Mutation routes send an empty JSON body
/// so handlers that still extract one keep their signature. Path ids are fixed
/// placeholders so tainted record ids never flow into the request URL.
async fn assert_route_unsupported(
    app: &common::TestApp,
    auth: &str,
    method: reqwest::Method,
    path: &str,
    detailed_error: &str,
) {
    let request = app
        .api_client
        .request(method.clone(), format!("{}{path}", app.address))
        .header("Authorization", auth);
    let request = if method == reqwest::Method::POST || method == reqwest::Method::PUT {
        request.json(&json!({}))
    } else {
        request
    };
    let response = request.send().await.unwrap();
    assert_unsupported(response, detailed_error).await;
}

/// Assert a forbidden response is a real authorization denial, never the
/// `x-mm-compat: unsupported` 501 body. A stubbed route that leaks the
/// unsupported marker to a plain member has silently dropped its auth check.
async fn assert_forbidden(response: reqwest::Response, path: &str) {
    assert_eq!(
        403,
        response.status().as_u16(),
        "plain member must be forbidden on {path}"
    );
    assert_ne!(
        Some("unsupported"),
        response
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok()),
        "forbidden responses must never use the unsupported body for {path}"
    );
    let body: Value = response.json().await.expect("403 response should be JSON");
    assert_eq!(
        body["error"]["code"],
        json!("FORBIDDEN"),
        "member response for {path} must be a FORBIDDEN error"
    );
}

/// Fire a stub route without asserting the outcome, so callers can check a
/// 403 or a 501 from the same route table.
async fn send_route_request(
    app: &common::TestApp,
    auth: &str,
    method: reqwest::Method,
    path: &str,
) -> reqwest::Response {
    let request = app
        .api_client
        .request(method.clone(), format!("{}{path}", app.address))
        .header("Authorization", auth);
    let request = if method == reqwest::Method::POST || method == reqwest::Method::PUT {
        request.json(&json!({}))
    } else {
        request
    };
    request.send().await.unwrap()
}

/// Assert a route denies a caller that is allowed to reach it at all.
async fn assert_route_forbidden(
    app: &common::TestApp,
    auth: &str,
    method: reqwest::Method,
    path: &str,
) {
    let response = send_route_request(app, auth, method, path).await;
    assert_forbidden(response, path).await;
}

/// Send a request with an explicit client (so callers can bypass the test
/// client's cookie jar), optional auth, and an explicit JSON body.
async fn send_json_request(
    client: &reqwest::Client,
    address: &str,
    auth: Option<&str>,
    method: reqwest::Method,
    path: &str,
    payload: &Value,
) -> reqwest::Response {
    let mut request = client
        .request(method, format!("{address}{path}"))
        .json(payload);
    if let Some(auth) = auth {
        request = request.header("Authorization", auth);
    }
    request.send().await.unwrap()
}
#[tokio::test]
async fn fake_json_stub_routes_return_standard_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const PUT: reqwest::Method = reqwest::Method::PUT;
    const DELETE: reqwest::Method = reqwest::Method::DELETE;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        // SAML certificate status.
        (GET, "/api/v4/saml/certificate/status", DETAIL_SAML),
        (GET, "/api/v4/saml/metadata", DETAIL_SAML),
        // Cluster and remote-cluster invites.
        (GET, "/api/v4/cluster/status", DETAIL_REMOTE_CLUSTER),
        (GET, "/api/v4/remotecluster", DETAIL_REMOTE_CLUSTER),
        (
            GET,
            "/api/v4/remotecluster/placeholder-remote",
            DETAIL_REMOTE_CLUSTER,
        ),
        (
            POST,
            "/api/v4/remotecluster/placeholder-remote/generate_invite",
            DETAIL_REMOTE_CLUSTER,
        ),
        (
            POST,
            "/api/v4/remotecluster/accept_invite",
            DETAIL_REMOTE_CLUSTER,
        ),
        (
            GET,
            "/api/v4/remotecluster/placeholder-remote/sharedchannelremotes",
            DETAIL_REMOTE_CLUSTER,
        ),
        (
            POST,
            "/api/v4/remotecluster/placeholder-remote/channels/placeholder-channel/invite",
            DETAIL_REMOTE_CLUSTER,
        ),
        (
            POST,
            "/api/v4/remotecluster/placeholder-remote/channels/placeholder-channel/uninvite",
            DETAIL_REMOTE_CLUSTER,
        ),
        // Compliance.
        (GET, "/api/v4/compliance/reports", DETAIL_COMPLIANCE),
        (POST, "/api/v4/compliance/reports", DETAIL_COMPLIANCE),
        (
            GET,
            "/api/v4/compliance/reports/placeholder-report",
            DETAIL_COMPLIANCE,
        ),
        (
            GET,
            "/api/v4/compliance/reports/placeholder-report/download",
            DETAIL_COMPLIANCE,
        ),
        // Data retention.
        (GET, "/api/v4/data_retention/policy", DETAIL_DATA_RETENTION),
        (
            GET,
            "/api/v4/data_retention/policies_count",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/data_retention/policies",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/data_retention/policies/placeholder-policy",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/data_retention/policies/placeholder-policy/teams",
            DETAIL_DATA_RETENTION,
        ),
        (
            POST,
            "/api/v4/data_retention/policies/placeholder-policy/teams",
            DETAIL_DATA_RETENTION,
        ),
        (
            POST,
            "/api/v4/data_retention/policies/placeholder-policy/teams/search",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/data_retention/policies/placeholder-policy/channels",
            DETAIL_DATA_RETENTION,
        ),
        (
            POST,
            "/api/v4/data_retention/policies/placeholder-policy/channels",
            DETAIL_DATA_RETENTION,
        ),
        (
            POST,
            "/api/v4/data_retention/policies/placeholder-policy/channels/search",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/users/placeholder-user/data_retention/team_policies",
            DETAIL_DATA_RETENTION,
        ),
        (
            GET,
            "/api/v4/users/placeholder-user/data_retention/channel_policies",
            DETAIL_DATA_RETENTION,
        ),
        // IP filtering.
        (GET, "/api/v4/ip_filtering", DETAIL_IP_FILTERING),
        (GET, "/api/v4/ip_filtering/my_ip", DETAIL_IP_FILTERING),
        // OAuth applications and outgoing connections.
        (GET, "/api/v4/oauth/apps", DETAIL_OAUTH_APPS),
        (POST, "/api/v4/oauth/apps", DETAIL_OAUTH_APPS),
        (GET, "/api/v4/oauth/apps/placeholder-app", DETAIL_OAUTH_APPS),
        (PUT, "/api/v4/oauth/apps/placeholder-app", DETAIL_OAUTH_APPS),
        (
            DELETE,
            "/api/v4/oauth/apps/placeholder-app",
            DETAIL_OAUTH_APPS,
        ),
        (
            GET,
            "/api/v4/oauth/apps/placeholder-app/info",
            DETAIL_OAUTH_APPS,
        ),
        (
            POST,
            "/api/v4/oauth/apps/placeholder-app/regen_secret",
            DETAIL_OAUTH_APPS,
        ),
        (POST, "/api/v4/oauth/apps/register", DETAIL_OAUTH_APPS),
        (GET, "/api/v4/oauth/outgoing_connections", DETAIL_OAUTH_APPS),
        (
            POST,
            "/api/v4/oauth/outgoing_connections",
            DETAIL_OAUTH_APPS,
        ),
        (
            GET,
            "/api/v4/oauth/outgoing_connections/placeholder-connection",
            DETAIL_OAUTH_APPS,
        ),
        (
            PUT,
            "/api/v4/oauth/outgoing_connections/placeholder-connection",
            DETAIL_OAUTH_APPS,
        ),
        (
            DELETE,
            "/api/v4/oauth/outgoing_connections/placeholder-connection",
            DETAIL_OAUTH_APPS,
        ),
        (
            POST,
            "/api/v4/oauth/outgoing_connections/validate",
            DETAIL_OAUTH_APPS,
        ),
        // Commercial licence surface that any authenticated member may reach.
        (GET, "/api/v4/license/load_metric", DETAIL_LICENSE),
        (POST, "/api/v4/upgrade_to_enterprise", DETAIL_UPGRADE),
        (GET, "/api/v4/upgrade_to_enterprise/status", DETAIL_UPGRADE),
        // System redirect payload.
        (GET, "/api/v4/redirect_location", DETAIL_REDIRECT),
    ];

    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &auth, method.clone(), path, detailed_error).await;
    }
}

/// `/license/client` is the one honest licence handler: it reports an
/// unlicensed free build instead of a fabricated commercial entitlement, so it
/// is classified `partial` and must keep returning 200.
#[tokio::test]
async fn license_client_remains_partial_success() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");

    let current = app
        .api_client
        .get(format!("{}/api/v4/license/client", app.address))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    assert_eq!(200, current.status().as_u16());
    assert_eq!(
        Some("1"),
        current
            .headers()
            .get("x-mm-compat")
            .and_then(|value| value.to_str().ok())
    );
    let body: Value = current.json().await.expect("license should be JSON");
    assert_eq!(body["IsLicensed"], json!(false));

    let legacy = app
        .api_client
        .get(format!("{}/api/v4/license/client?format=old", app.address))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    assert_eq!(200, legacy.status().as_u16());
    let body: Value = legacy.json().await.expect("legacy license should be JSON");
    assert_eq!(body["IsLicensed"], json!("false"));
    assert_eq!(body["SkuShortName"], json!("free"));
}

/// Log in as an existing user and return the session token. Used after a test
/// promotes a member to `system_admin`, because permissions are resolved from
/// the database at login time.
async fn login_token(app: &common::TestApp, email: &str, password: &str) -> String {
    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("admin login request failed")
        .error_for_status()
        .expect("admin login should succeed");

    login
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("login should return a Token header")
        .to_string()
}

/// The licence and trial endpoints are `SYSTEM_MANAGE`-gated: a plain member
/// must get 403 (never the standard 501), while a `system_admin` gets the
/// standard 501 body. This guards against the earlier regression where the
/// conversion to a 501 stub silently dropped the authorization check.
#[tokio::test]
async fn license_admin_routes_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (reqwest::Method::GET, "/api/v4/license", DETAIL_LICENSE),
        (
            reqwest::Method::GET,
            "/api/v4/license/renewal",
            DETAIL_LICENSE,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/license/renewal",
            DETAIL_LICENSE,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/trial-license",
            DETAIL_TRIAL_LICENSE,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/trial-license/prev",
            DETAIL_TRIAL_LICENSE,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        let request = app
            .api_client
            .request(method.clone(), format!("{}{path}", app.address))
            .header("Authorization", &member_auth);
        let request = if *method == reqwest::Method::POST {
            request.json(&json!({}))
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(
            403,
            response.status().as_u16(),
            "plain member must be forbidden on {path}"
        );
        assert_ne!(
            Some("unsupported"),
            response
                .headers()
                .get("x-mm-compat")
                .and_then(|value| value.to_str().ok()),
            "forbidden responses must never use the unsupported body for {path}"
        );
        let body: Value = response.json().await.expect("403 response should be JSON");
        assert_eq!(
            body["error"]["code"],
            json!("FORBIDDEN"),
            "member response for {path} must be a FORBIDDEN error"
        );
    }

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }
}

/// System-admin user stubs must keep their `SYSTEM_MANAGE` gate: a plain
/// member gets 403 (with no unsupported marker), while a `system_admin` gets
/// the standard 501. Path ids are fixed placeholders because the handlers
/// either ignore them or reject them before returning the 501 body.
#[tokio::test]
async fn system_manage_user_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::GET,
            "/api/v4/users/invalid_emails",
            DETAIL_INVALID_EMAILS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/users/00000000-0000-0000-0000-000000000001/audits",
            DETAIL_AUDITS,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/placeholder-user/email/verify/member",
            DETAIL_EMAIL_VERIFICATION,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/placeholder-user/reset_failed_attempts",
            DETAIL_RESET_FAILED_ATTEMPTS,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/migrate_auth/ldap",
            DETAIL_MIGRATE_AUTH,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/migrate_auth/saml",
            DETAIL_MIGRATE_AUTH,
        ),
        (
            reqwest::Method::PUT,
            "/api/v4/users/placeholder-user/auth",
            DETAIL_USER_AUTH,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }
}

/// Self-service user stubs must not widen access beyond Mattermost 9.5:
/// audits/oauth/mfa/typing stay self-or-privileged, uploads are strictly
/// self-only, and terms of service ignores the path id. Paths use the literal
/// `"me"` or a locally generated UUID so no response id flows into a URL.
#[tokio::test]
async fn self_service_user_stubs_return_501_and_reject_other_users() {
    let app = spawn_app().await;
    let (token, _user_id, email, password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");
    let other_id = Uuid::new_v4();

    let own_routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::GET,
            "/api/v4/users/me/uploads",
            DETAIL_UPLOADS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/users/me/oauth/apps/authorized",
            DETAIL_OAUTH_APPS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/users/me/audits",
            DETAIL_AUDITS,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/me/mfa/generate",
            DETAIL_MFA,
        ),
        (reqwest::Method::PUT, "/api/v4/users/me/mfa", DETAIL_MFA),
        (
            reqwest::Method::POST,
            "/api/v4/users/me/terms_of_service",
            DETAIL_TERMS_OF_SERVICE,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/users/me/typing",
            DETAIL_TYPING,
        ),
    ];

    for (method, path, detailed_error) in own_routes {
        assert_route_unsupported(&app, &auth, method.clone(), path, detailed_error).await;
    }

    let other_routes: &[(reqwest::Method, String)] = &[
        (
            reqwest::Method::GET,
            format!("/api/v4/users/{other_id}/uploads"),
        ),
        (
            reqwest::Method::GET,
            format!("/api/v4/users/{other_id}/oauth/apps/authorized"),
        ),
        (
            reqwest::Method::GET,
            format!("/api/v4/users/{other_id}/audits"),
        ),
        (
            reqwest::Method::POST,
            format!("/api/v4/users/{other_id}/mfa/generate"),
        ),
        (
            reqwest::Method::PUT,
            format!("/api/v4/users/{other_id}/mfa"),
        ),
        (
            reqwest::Method::POST,
            format!("/api/v4/users/{other_id}/typing"),
        ),
    ];

    for (method, path) in other_routes {
        assert_route_forbidden(&app, &auth, method.clone(), path).await;
    }

    // `saveUserTermsOfService` always targets the session user and ignores the
    // path id, so a foreign id still gets the standard 501.
    assert_route_unsupported(
        &app,
        &auth,
        reqwest::Method::POST,
        &format!("/api/v4/users/{other_id}/terms_of_service"),
        DETAIL_TERMS_OF_SERVICE,
    )
    .await;

    // `org_admin` carries USER_MANAGE, but uploads are self-only and typing is
    // self-or-SYSTEM_MANAGE, so neither may widen to another user.
    sqlx::query("UPDATE users SET role = 'member org_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to org_admin");

    let org_admin_token = login_token(&app, &email, &password).await;
    let org_admin_auth = format!("Bearer {org_admin_token}");
    assert_route_forbidden(
        &app,
        &org_admin_auth,
        reqwest::Method::GET,
        &format!("/api/v4/users/{other_id}/uploads"),
    )
    .await;
    assert_route_unsupported(
        &app,
        &org_admin_auth,
        reqwest::Method::GET,
        "/api/v4/users/me/uploads",
        DETAIL_UPLOADS,
    )
    .await;
    assert_route_forbidden(
        &app,
        &org_admin_auth,
        reqwest::Method::POST,
        &format!("/api/v4/users/{other_id}/typing"),
    )
    .await;
    assert_route_unsupported(
        &app,
        &org_admin_auth,
        reqwest::Method::POST,
        "/api/v4/users/me/typing",
        DETAIL_TYPING,
    )
    .await;
}

/// Public password-reset stubs return the standard 501 without auth, while the
/// notification-settings endpoints require an authenticated member.
#[tokio::test]
async fn public_and_authenticated_user_stubs_return_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");
    let payload = json!({"email": "someone@example.com"});
    // The shared test client stores the login cookie, so a "no auth" request
    // from it would still be authenticated. Use a clean client for anonymity.
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let anonymous_get = anonymous
        .get(format!("{}/api/v4/users/notifications", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(
        401,
        anonymous_get.status().as_u16(),
        "reading notification settings requires authentication"
    );

    let member_get = app
        .api_client
        .get(format!("{}/api/v4/users/notifications", app.address))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    assert_unsupported(member_get, DETAIL_NOTIFICATIONS).await;

    for path in [
        "/api/v4/users/password/reset",
        "/api/v4/users/password/reset/send",
    ] {
        let response = send_json_request(
            &anonymous,
            &app.address,
            None,
            reqwest::Method::POST,
            path,
            &payload,
        )
        .await;
        assert_unsupported(response, DETAIL_PASSWORD_RESET).await;
    }

    let anonymous_update = send_json_request(
        &anonymous,
        &app.address,
        None,
        reqwest::Method::PUT,
        "/api/v4/users/notifications",
        &json!({}),
    )
    .await;
    assert_eq!(
        401,
        anonymous_update.status().as_u16(),
        "notification settings require authentication"
    );

    let member_update = send_json_request(
        &app.api_client,
        &app.address,
        Some(&auth),
        reqwest::Method::PUT,
        "/api/v4/users/notifications",
        &json!({}),
    )
    .await;
    assert_unsupported(member_update, DETAIL_NOTIFICATIONS).await;
}

/// Channel compatibility stubs are `SYSTEM_MANAGE`-gated: a plain member gets
/// 403 (with no unsupported marker), while a `system_admin` gets the standard
/// 501. Path ids are fixed placeholders because these handlers gate on the
/// permission before touching the path.
#[tokio::test]
async fn system_manage_channel_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::PUT,
            "/api/v4/channels/placeholder-channel/scheme",
            DETAIL_CHANNEL_SCHEME,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/members_minus_group_members",
            DETAIL_CHANNEL_GROUPS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/moderations",
            DETAIL_CHANNEL_MODERATIONS,
        ),
        (
            reqwest::Method::PUT,
            "/api/v4/channels/placeholder-channel/moderations/patch",
            DETAIL_CHANNEL_MODERATIONS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/access_control/attributes",
            DETAIL_ACCESS_CONTROL,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }
}

/// Membership-gated channel/team stubs must not leak the standard 501 to a
/// caller outside the channel or team, and must still return 501 to a member.
#[tokio::test]
async fn channel_and_team_membership_stubs_return_501_for_members() {
    let app = spawn_app().await;
    let (a_token, a_user_id, _a_email, _a_password) = setup_user(&app).await;
    let (b_token, _b_user_id, _b_email, _b_password) = setup_user(&app).await;
    let (_c_token, c_user_id, c_email, c_password) = setup_user(&app).await;
    let a_auth = format!("Bearer {a_token}");
    let b_auth = format!("Bearer {b_token}");
    let a_uuid = parse_mm_or_uuid(&a_user_id).expect("member id should decode");
    let c_uuid = parse_mm_or_uuid(&c_user_id).expect("guest id should decode");

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name) \
         SELECT $1, org_id, $2, $3 FROM users WHERE id = $4",
    )
    .bind(team_id)
    .bind(format!("noop-team-{}", team_id.simple()))
    .bind("Noop Team")
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(a_uuid)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");

    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type, creator_id) \
         VALUES ($1, $2, $3, $4, 'public', $5)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("noop-channel-{}", channel_id.simple()))
    .bind("Noop Channel")
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel_id)
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");

    // A belongs to the real channel and team.
    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/timezones"),
        DETAIL_CHANNEL_TIMEZONES,
    )
    .await;
    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/member_counts_by_group"),
        DETAIL_CHANNEL_GROUPS,
    )
    .await;
    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/common_teams"),
        DETAIL_CHANNEL_GROUPS,
    )
    .await;
    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/teams/{team_id}/commands/autocomplete"),
        DETAIL_TEAM_COMMANDS,
    )
    .await;

    // B is not a channel or team member.
    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/timezones"),
    )
    .await;
    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/member_counts_by_group"),
    )
    .await;
    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/common_teams"),
    )
    .await;
    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/teams/{team_id}/commands/autocomplete"),
    )
    .await;

    // C is a channel member but a guest: common teams explicitly rejects guests.
    sqlx::query("UPDATE users SET role = 'guest' WHERE id = $1")
        .bind(c_uuid)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to guest");
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel_id)
    .bind(c_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to add guest channel member");
    let c_guest_token = login_token(&app, &c_email, &c_password).await;
    let c_guest_auth = format!("Bearer {c_guest_token}");
    assert_route_forbidden(
        &app,
        &c_guest_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{channel_id}/common_teams"),
    )
    .await;

    // A non-existent channel must not be treated as a member channel.
    let unknown_channel = Uuid::new_v4();
    assert_route_forbidden(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/channels/{unknown_channel}/timezones"),
    )
    .await;
}

/// Channel stubs require authentication, `group/search` is available to any
/// authenticated member, and a malformed channel id is a client error rather
/// than a server error.
#[tokio::test]
async fn channel_stub_routes_require_auth_and_reject_malformed_ids() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    assert_route_unsupported(
        &app,
        &auth,
        reqwest::Method::POST,
        "/api/v4/channels/group/search",
        DETAIL_CHANNEL_GROUPS,
    )
    .await;

    let anonymous_routes: &[(reqwest::Method, &str)] = &[
        (reqwest::Method::POST, "/api/v4/channels/group/search"),
        (
            reqwest::Method::PUT,
            "/api/v4/channels/placeholder-channel/scheme",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/members_minus_group_members",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/member_counts_by_group",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/moderations",
        ),
        (
            reqwest::Method::PUT,
            "/api/v4/channels/placeholder-channel/moderations/patch",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/common_teams",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/access_control/attributes",
        ),
        (
            reqwest::Method::GET,
            "/api/v4/channels/placeholder-channel/timezones",
        ),
    ];

    for (method, path) in anonymous_routes {
        let request = anonymous.request(method.clone(), format!("{}{path}", app.address));
        let request = if *method == reqwest::Method::POST || *method == reqwest::Method::PUT {
            request.json(&json!({}))
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(
            401,
            response.status().as_u16(),
            "anonymous caller must be unauthenticated on {path}"
        );
    }

    let malformed = send_route_request(
        &app,
        &auth,
        reqwest::Method::GET,
        "/api/v4/channels/not-a-uuid/member_counts_by_group",
    )
    .await;
    assert_eq!(
        400,
        malformed.status().as_u16(),
        "a malformed channel id must be a client error"
    );
    let body: Value = malformed.json().await.expect("400 response should be JSON");
    assert_eq!(body["error"]["code"], json!("BAD_REQUEST"));
}

/// System-management stubs mirror Mattermost 9.5's `SYSTEM_MANAGE` gate: a
/// plain member gets 403 (never the standard 501), while a `system_admin`
/// gets the standard 501 body. Paths and bodies are fixed placeholders; no
/// response-derived id flows into a request URL.
#[tokio::test]
async fn system_manage_system_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const DELETE: reqwest::Method = reqwest::Method::DELETE;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (GET, "/api/v4/analytics/old", DETAIL_ANALYTICS),
        (POST, "/api/v4/config/reload", DETAIL_CONFIG_RELOAD),
        (POST, "/api/v4/caches/invalidate", DETAIL_CACHE_INVALIDATION),
        (POST, "/api/v4/database/recycle", DETAIL_DATABASE_RECYCLE),
        (GET, "/api/v4/server_busy", DETAIL_SERVER_BUSY),
        (POST, "/api/v4/server_busy", DETAIL_SERVER_BUSY),
        (DELETE, "/api/v4/server_busy", DETAIL_SERVER_BUSY),
        (POST, "/api/v4/restart", DETAIL_SERVER_RESTART),
        (POST, "/api/v4/integrity", DETAIL_INTEGRITY_CHECK),
        (GET, "/api/v4/system/schema/version", DETAIL_SCHEMA_VERSION),
        (
            POST,
            "/api/v4/system/onboarding/complete",
            DETAIL_SYSTEM_ONBOARDING,
        ),
        (POST, "/api/v4/email/test", DETAIL_EMAIL_TEST),
        (POST, "/api/v4/site_url/test", DETAIL_SITE_URL_TEST),
        (POST, "/api/v4/file/s3_test", DETAIL_S3_TEST),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }

    // The permission gate must run before body extraction: Mattermost returns
    // 403 for a member even when the request body is not valid JSON.
    let invalid_body = "{not-json";
    let member_invalid = app
        .api_client
        .post(format!("{}/api/v4/email/test", app.address))
        .header("Authorization", &member_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_forbidden(member_invalid, "/api/v4/email/test").await;

    let admin_invalid = app
        .api_client
        .post(format!("{}/api/v4/email/test", app.address))
        .header("Authorization", &admin_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_unsupported(admin_invalid, DETAIL_EMAIL_TEST).await;
}

/// Authenticated-only system stubs return 501 to a member and 401 without a
/// session; client performance telemetry is anonymous per the E1-T2b4
/// specification (the route is absent from the MM 9.5 reference). Product
/// notices additionally require team membership.
#[tokio::test]
async fn authenticated_system_stubs_return_501() {
    let app = spawn_app().await;
    let (a_token, a_user_id, _a_email, _a_password) = setup_user(&app).await;
    let (b_token, _b_user_id, _b_email, _b_password) = setup_user(&app).await;
    let a_auth = format!("Bearer {a_token}");
    let b_auth = format!("Bearer {b_token}");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let authenticated_routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::GET,
            "/api/v4/config/environment",
            DETAIL_CONFIG_ENVIRONMENT,
        ),
        (
            reqwest::Method::PUT,
            "/api/v4/system/notices/view",
            DETAIL_VIEWED_NOTICES,
        ),
        (reqwest::Method::POST, "/api/v4/logs", DETAIL_CLIENT_LOGS),
    ];

    for (method, path, detailed_error) in authenticated_routes {
        let response = send_json_request(
            &app.api_client,
            &app.address,
            Some(&a_auth),
            method.clone(),
            path,
            &json!({}),
        )
        .await;
        assert_unsupported(response, detailed_error).await;

        let response = send_json_request(
            &anonymous,
            &app.address,
            None,
            method.clone(),
            path,
            &json!({}),
        )
        .await;
        assert_eq!(
            401,
            response.status().as_u16(),
            "{path} requires authentication"
        );
    }

    let client_perf = send_json_request(
        &anonymous,
        &app.address,
        None,
        reqwest::Method::POST,
        "/api/v4/client_perf",
        &json!({}),
    )
    .await;
    assert_unsupported(client_perf, DETAIL_CLIENT_PERF).await;

    let team_id = Uuid::new_v4();
    let a_uuid = parse_mm_or_uuid(&a_user_id).expect("member id should decode");
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name) \
         SELECT $1, org_id, $2, $3 FROM users WHERE id = $4",
    )
    .bind(team_id)
    .bind(format!("noop-team-{}", team_id.simple()))
    .bind("Noop Team")
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(a_uuid)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");

    // A belongs to the team; B does not.
    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/system/notices/{team_id}"),
        DETAIL_PRODUCT_NOTICES,
    )
    .await;
    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/system/notices/{team_id}"),
    )
    .await;

    let malformed = app
        .api_client
        .get(format!(
            "{}/api/v4/system/notices/not-a-team-id",
            app.address
        ))
        .header("Authorization", &a_auth)
        .send()
        .await
        .unwrap();
    assert_eq!(
        400,
        malformed.status().as_u16(),
        "a malformed team id is a client error"
    );
}

/// malformed JSON is still forbidden rather than a 400.
#[tokio::test]
async fn system_manage_cloud_and_brand_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::POST,
            "/api/v4/brand/image",
            DETAIL_BRAND_IMAGE,
        ),
        (
            reqwest::Method::DELETE,
            "/api/v4/brand/image",
            DETAIL_BRAND_IMAGE,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/customer",
            DETAIL_CLOUD_CUSTOMER,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/subscription/invoices",
            DETAIL_CLOUD_SUBSCRIPTION,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/installation",
            DETAIL_CLOUD_INSTALLATION,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/cloud/payment",
            DETAIL_CLOUD_PAYMENT,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/cloud/payment/confirm",
            DETAIL_CLOUD_PAYMENT,
        ),
        (
            reqwest::Method::PUT,
            "/api/v4/cloud/customer/address",
            DETAIL_CLOUD_CUSTOMER,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    // A malformed body must not win over the authorization gate.
    let malformed_member = app
        .api_client
        .post(format!("{}/api/v4/cloud/payment", app.address))
        .header("Authorization", &member_auth)
        .header("content-type", "application/json")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_forbidden(malformed_member, "/api/v4/cloud/payment").await;

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }

    let malformed_admin = app
        .api_client
        .post(format!("{}/api/v4/cloud/payment", app.address))
        .header("Authorization", &admin_auth)
        .header("content-type", "application/json")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_unsupported(malformed_admin, DETAIL_CLOUD_PAYMENT).await;
}

/// These cloud stubs only require a session in Mattermost 9.5: the webhook
/// uses a cloud API key that is unavailable in this build, and the others have
/// no permission check (billing permission only selects sanitized data for
/// products/subscription). Members get the standard 501; anonymous callers
/// must still be unauthenticated, not 501.
#[tokio::test]
async fn session_only_cloud_stubs_return_501() {
    let app = spawn_app().await;
    let (member_token, _user_id, _email, _password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::GET,
            "/api/v4/cloud/limits",
            DETAIL_CLOUD_LIMITS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/products",
            DETAIL_CLOUD_PRODUCTS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/subscription",
            DETAIL_CLOUD_SUBSCRIPTION,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/cloud/preview/modal_data",
            DETAIL_CLOUD_PREVIEW,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/cloud/webhook",
            DETAIL_CLOUD_WEBHOOK,
        ),
    ];

    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &member_auth, method.clone(), path, detailed_error).await;
    }

    for (method, path, _detailed_error) in routes {
        let request = anonymous.request(method.clone(), format!("{}{path}", app.address));
        let request = if *method == reqwest::Method::POST {
            request.json(&json!({}))
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(
            401,
            response.status().as_u16(),
            "anonymous caller must be unauthenticated on {path}"
        );
    }
}

/// Authenticated-only AI, recap, shared-channel, and NPS stubs return the
/// standard 501 to a member and 401 without a session. Paths use fixed
/// placeholder ids so no response-derived id flows into a request URL.
#[tokio::test]
async fn authenticated_stub_group_returns_501() {
    let app = spawn_app().await;
    let (token, _user_id, _email, _password) = setup_user(&app).await;
    let auth = format!("Bearer {token}");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (GET, "/api/v4/agents", DETAIL_AGENTS),
        (GET, "/api/v4/agents/status", DETAIL_AGENTS),
        (GET, "/api/v4/ai/agents", DETAIL_AGENTS),
        (GET, "/api/v4/ai/services", DETAIL_AGENTS),
        (GET, "/api/v4/llmservices", DETAIL_AGENTS),
        (GET, "/api/v4/recaps", DETAIL_RECAPS),
        (GET, "/api/v4/recaps/placeholder-recap", DETAIL_RECAPS),
        (POST, "/api/v4/recaps/placeholder-recap/read", DETAIL_RECAPS),
        (
            POST,
            "/api/v4/recaps/placeholder-recap/regenerate",
            DETAIL_RECAPS,
        ),
        (
            GET,
            "/api/v4/sharedchannels/remote_info/placeholder-remote",
            DETAIL_SHARED_CHANNELS,
        ),
        (
            GET,
            "/api/v4/sharedchannels/placeholder-channel/remotes",
            DETAIL_SHARED_CHANNELS,
        ),
        (POST, "/api/v4/nps", DETAIL_NPS),
    ];

    for (method, path, detailed_error) in routes {
        let response = send_json_request(
            &app.api_client,
            &app.address,
            Some(&auth),
            method.clone(),
            path,
            &json!({}),
        )
        .await;
        assert_unsupported(response, detailed_error).await;

        let response = send_json_request(
            &anonymous,
            &app.address,
            None,
            method.clone(),
            path,
            &json!({}),
        )
        .await;
        assert_eq!(
            401,
            response.status().as_u16(),
            "{path} requires authentication"
        );
    }
}

/// `GET /sharedchannels/{team_id}` mirrors Mattermost 9.5's
/// `PermissionViewTeam` gate: a team member reaches the standard 501, a
/// non-member gets a real 403 without the unsupported marker, and a malformed
/// team id is a client error.
#[tokio::test]
async fn shared_channels_team_route_requires_team_membership() {
    let app = spawn_app().await;
    let (a_token, a_user_id, _a_email, _a_password) = setup_user(&app).await;
    let (b_token, _b_user_id, _b_email, _b_password) = setup_user(&app).await;
    let a_auth = format!("Bearer {a_token}");
    let b_auth = format!("Bearer {b_token}");
    let a_uuid = parse_mm_or_uuid(&a_user_id).expect("member id should decode");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name) \
         SELECT $1, org_id, $2, $3 FROM users WHERE id = $4",
    )
    .bind(team_id)
    .bind(format!("noop-shared-{}", team_id.simple()))
    .bind("Noop Shared Team")
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(a_uuid)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");

    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/sharedchannels/{team_id}"),
        DETAIL_SHARED_CHANNELS,
    )
    .await;

    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/sharedchannels/{team_id}"),
    )
    .await;

    let anonymous_response = anonymous
        .get(format!("{}/api/v4/sharedchannels/{team_id}", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(
        401,
        anonymous_response.status().as_u16(),
        "anonymous caller must be unauthenticated on the shared channel team route"
    );

    let malformed = send_route_request(
        &app,
        &a_auth,
        reqwest::Method::GET,
        "/api/v4/sharedchannels/not-a-team-id",
    )
    .await;
    assert_eq!(
        400,
        malformed.status().as_u16(),
        "a malformed team id must be a client error"
    );
    let body: Value = malformed.json().await.expect("400 response should be JSON");
    assert_eq!(body["error"]["code"], json!("BAD_REQUEST"));
}

/// The user report and audit certificate routes are `SYSTEM_MANAGE`-gated:
/// a plain member must get 403 (never the standard 501), while a
/// `system_admin` gets the standard 501 body. The malformed POST proves the
/// authorization gate still runs before any body handling.
#[tokio::test]
async fn system_manage_reports_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            reqwest::Method::GET,
            "/api/v4/reports/users",
            DETAIL_REPORTS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/reports/users/count",
            DETAIL_REPORTS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/reports/users/export",
            DETAIL_REPORTS,
        ),
        (
            reqwest::Method::POST,
            "/api/v4/reports/users/export",
            DETAIL_REPORTS,
        ),
        (
            reqwest::Method::GET,
            "/api/v4/audit_logs/certificate",
            DETAIL_AUDIT_CERTIFICATE,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    // A malformed body must not win over the authorization gate.
    let malformed_member = app
        .api_client
        .post(format!("{}/api/v4/reports/users/export", app.address))
        .header("Authorization", &member_auth)
        .header("content-type", "application/json")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_forbidden(malformed_member, "/api/v4/reports/users/export").await;

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }
}

/// `GET /sharedchannels/users/{user_id}/can_dm/{other_user_id}` is absent from
/// Mattermost 9.5 and kept session-only by the program: any authenticated
/// member reaches the standard 501, while anonymous callers are unauthenticated.
#[tokio::test]
async fn can_dm_route_requires_auth_and_returns_501() {
    let app = spawn_app().await;
    let (member_token, _user_id, _email, _password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");
    let path = "/api/v4/sharedchannels/users/placeholder-user/can_dm/placeholder-other";

    assert_route_unsupported(
        &app,
        &member_auth,
        reqwest::Method::GET,
        path,
        DETAIL_SHARED_CHANNELS,
    )
    .await;

    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let response = anonymous
        .get(format!("{}{path}", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(
        401,
        response.status().as_u16(),
        "anonymous caller must be unauthenticated on {path}"
    );
}

/// Access-control policy, role-patch, and plugin-marketplace stubs are
/// admin-only: Mattermost 9.5 gates role patching and the marketplace on
/// system-console permissions, and RustChat's access-control module is
/// admin-only, so all 20 routes require `SYSTEM_MANAGE`. A plain member gets
/// 403 (never the standard 501), while a `system_admin` gets the standard 501
/// body. Paths use fixed placeholder ids; no response-derived id flows into a
/// request URL.
#[tokio::test]
async fn system_manage_access_control_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const PUT: reqwest::Method = reqwest::Method::PUT;
    const DELETE: reqwest::Method = reqwest::Method::DELETE;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            GET,
            "/api/v4/access_control_policies",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            PUT,
            "/api/v4/access_control_policies",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/search",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            GET,
            "/api/v4/access_control_policies/placeholder-policy",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            DELETE,
            "/api/v4/access_control_policies/placeholder-policy",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            PUT,
            "/api/v4/access_control_policies/activate",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/activate",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            GET,
            "/api/v4/access_control_policies/placeholder-policy/activate",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/placeholder-policy/activate",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/placeholder-policy/assign",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            DELETE,
            "/api/v4/access_control_policies/placeholder-policy/unassign",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/placeholder-policy/unassign",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            GET,
            "/api/v4/access_control_policies/placeholder-policy/resources/channels",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/placeholder-policy/resources/channels/search",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/cel/test",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            GET,
            "/api/v4/access_control_policies/cel/visual_ast",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            POST,
            "/api/v4/access_control_policies/cel/visual_ast",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (
            GET,
            "/api/v4/access_control_policies/cel/autocomplete/fields",
            DETAIL_ACCESS_CONTROL_POLICIES,
        ),
        (PUT, "/api/v4/roles/placeholder-role/patch", DETAIL_ROLES),
        (GET, "/api/v4/plugins/marketplace", DETAIL_PLUGINS),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    // The permission gate must run before body extraction: the policy create
    // route answers 403 for a member even when the request body is not JSON.
    let invalid_body = "{not-json";
    let member_invalid = app
        .api_client
        .put(format!("{}/api/v4/access_control_policies", app.address))
        .header("Authorization", &member_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_forbidden(member_invalid, "/api/v4/access_control_policies").await;

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }

    let admin_invalid = app
        .api_client
        .put(format!("{}/api/v4/access_control_policies", app.address))
        .header("Authorization", &admin_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_unsupported(admin_invalid, DETAIL_ACCESS_CONTROL_POLICIES).await;
}

const DETAIL_CONTENT_FLAGGING: &str = "content_flagging";

/// Content flagging is absent from the Mattermost 9.5 checkout, so Mattermost
/// `master` `server/channels/api4/content_flagging.go` is the reference. Its
/// reviewer-only routes are gated by `requireTeamContentReviewer`, a per-team
/// role RustChat does not model, so they are tightened to `SYSTEM_MANAGE`; the
/// config read maps directly to `PermissionManageSystem`. A member must get a
/// real 403 (never the standard 501), and a `system_admin` gets the 501. The
/// table uses `PUT` for keep/remove and `GET` for the reviewers search: those
/// are the Mattermost master methods, so a passing table proves the router
/// registers them.
#[tokio::test]
async fn system_manage_content_flagging_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const PUT: reqwest::Method = reqwest::Method::PUT;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (
            GET,
            "/api/v4/content_flagging/config",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            GET,
            "/api/v4/content_flagging/flag/config",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            GET,
            "/api/v4/content_flagging/post/placeholder-post",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            GET,
            "/api/v4/content_flagging/post/placeholder-post/field_values",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            PUT,
            "/api/v4/content_flagging/post/placeholder-post/keep",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            PUT,
            "/api/v4/content_flagging/post/placeholder-post/remove",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            GET,
            "/api/v4/content_flagging/team/placeholder-team/reviewers/search",
            DETAIL_CONTENT_FLAGGING,
        ),
        (
            POST,
            "/api/v4/content_flagging/post/placeholder-post/assign/placeholder-reviewer",
            DETAIL_CONTENT_FLAGGING,
        ),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    // A malformed body must not win over the authorization gate.
    let malformed_member = app
        .api_client
        .put(format!(
            "{}/api/v4/content_flagging/post/placeholder/keep",
            app.address
        ))
        .header("Authorization", &member_auth)
        .header("content-type", "application/json")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_forbidden(
        malformed_member,
        "/api/v4/content_flagging/post/placeholder/keep",
    )
    .await;

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }

    let malformed_admin = app
        .api_client
        .put(format!(
            "{}/api/v4/content_flagging/post/placeholder/keep",
            app.address
        ))
        .header("Authorization", &admin_auth)
        .header("content-type", "application/json")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_unsupported(malformed_admin, DETAIL_CONTENT_FLAGGING).await;
}

/// `GET /content_flagging/team/{team_id}/status` mirrors Mattermost master's
/// `PermissionViewTeam` check: a team member reaches the standard 501, a
/// non-member gets a real 403, and a malformed team id is a client error.
/// `GET /content_flagging/fields` and
/// `POST /content_flagging/post/{post_id}/flag` are session-only in
/// Mattermost master (no permission check beyond the session and channel/post
/// authorization against a flagging store that does not exist here), so a
/// member gets 501 and an anonymous caller is unauthenticated.
#[tokio::test]
async fn content_flagging_team_status_requires_membership_and_session_routes_need_auth() {
    let app = spawn_app().await;
    let (a_token, a_user_id, _a_email, _a_password) = setup_user(&app).await;
    let (b_token, _b_user_id, _b_email, _b_password) = setup_user(&app).await;
    let a_auth = format!("Bearer {a_token}");
    let b_auth = format!("Bearer {b_token}");
    let a_uuid = parse_mm_or_uuid(&a_user_id).expect("member id should decode");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name) \
         SELECT $1, org_id, $2, $3 FROM users WHERE id = $4",
    )
    .bind(team_id)
    .bind(format!("noop-flag-{}", team_id.simple()))
    .bind("Noop Flag Team")
    .bind(a_uuid)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(a_uuid)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");

    assert_route_unsupported(
        &app,
        &a_auth,
        reqwest::Method::GET,
        &format!("/api/v4/content_flagging/team/{team_id}/status"),
        DETAIL_CONTENT_FLAGGING,
    )
    .await;

    assert_route_forbidden(
        &app,
        &b_auth,
        reqwest::Method::GET,
        &format!("/api/v4/content_flagging/team/{team_id}/status"),
    )
    .await;

    let malformed = send_route_request(
        &app,
        &a_auth,
        reqwest::Method::GET,
        "/api/v4/content_flagging/team/not-a-team-id/status",
    )
    .await;
    assert_eq!(
        400,
        malformed.status().as_u16(),
        "a malformed team id must be a client error"
    );

    let session_routes: &[(reqwest::Method, &str)] = &[
        (reqwest::Method::GET, "/api/v4/content_flagging/fields"),
        (
            reqwest::Method::POST,
            "/api/v4/content_flagging/post/placeholder-post/flag",
        ),
    ];

    for (method, path) in session_routes {
        assert_route_unsupported(&app, &a_auth, method.clone(), path, DETAIL_CONTENT_FLAGGING)
            .await;

        let response = send_json_request(
            &anonymous,
            &app.address,
            None,
            method.clone(),
            path,
            &json!({}),
        )
        .await;
        assert_eq!(
            401,
            response.status().as_u16(),
            "{path} requires authentication"
        );
    }
}

const DETAIL_BOTS: &str = "bots";
const DETAIL_SCHEMES: &str = "schemes";
const DETAIL_COMMANDS: &str = "commands";
const DETAIL_JOBS: &str = "jobs";
const DETAIL_IMPORTS: &str = "imports";
const DETAIL_EXPORTS: &str = "exports";

/// Bot and permission-scheme stubs are `SYSTEM_MANAGE`-gated: Mattermost scopes
/// them to bot ownership/system-console permissions that RustChat cannot
/// evaluate, so a plain member gets 403 (never the standard 501) while a
/// `system_admin` gets the standard 501 body. Path ids are fixed placeholders;
/// no response-derived id flows into a request URL.
#[tokio::test]
async fn system_manage_bot_and_scheme_stubs_forbid_members_and_return_501_for_system_admin() {
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const PUT: reqwest::Method = reqwest::Method::PUT;
    const DELETE: reqwest::Method = reqwest::Method::DELETE;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (GET, "/api/v4/bots/placeholder", DETAIL_BOTS),
        (PUT, "/api/v4/bots/placeholder", DETAIL_BOTS),
        (POST, "/api/v4/bots/placeholder/disable", DETAIL_BOTS),
        (POST, "/api/v4/bots/placeholder/enable", DETAIL_BOTS),
        (
            POST,
            "/api/v4/bots/placeholder/assign/placeholder",
            DETAIL_BOTS,
        ),
        (GET, "/api/v4/bots/placeholder/icon", DETAIL_BOTS),
        (POST, "/api/v4/bots/placeholder/icon", DETAIL_BOTS),
        (DELETE, "/api/v4/bots/placeholder/icon", DETAIL_BOTS),
        (
            POST,
            "/api/v4/bots/placeholder/convert_to_user",
            DETAIL_BOTS,
        ),
        (GET, "/api/v4/schemes", DETAIL_SCHEMES),
        (POST, "/api/v4/schemes", DETAIL_SCHEMES),
        (GET, "/api/v4/schemes/placeholder", DETAIL_SCHEMES),
        (PUT, "/api/v4/schemes/placeholder", DETAIL_SCHEMES),
        (PUT, "/api/v4/schemes/placeholder/patch", DETAIL_SCHEMES),
        (DELETE, "/api/v4/schemes/placeholder", DETAIL_SCHEMES),
        (GET, "/api/v4/schemes/placeholder/teams", DETAIL_SCHEMES),
        (GET, "/api/v4/schemes/placeholder/channels", DETAIL_SCHEMES),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }
}

/// Command, job, and import/export stubs are `SYSTEM_MANAGE`-gated because
/// Mattermost scopes them to command/team ownership, per-job-type permissions,
/// and `PermissionManageSystem` (plus `IsSystemAdmin` for imports). RustChat has
/// no command/job store to evaluate that, so a plain member gets 403 (never the
/// standard 501) while a `system_admin` gets the standard 501 body. A malformed
/// `POST /imports` body proves the authorization gate runs before body parsing.
#[tokio::test]
async fn system_manage_command_job_and_import_stubs_forbid_members_and_return_501_for_system_admin()
{
    let app = spawn_app().await;
    let (member_token, _user_id, email, password) = setup_user(&app).await;
    let member_auth = format!("Bearer {member_token}");

    const GET: reqwest::Method = reqwest::Method::GET;
    const POST: reqwest::Method = reqwest::Method::POST;
    const PUT: reqwest::Method = reqwest::Method::PUT;
    const DELETE: reqwest::Method = reqwest::Method::DELETE;

    let routes: &[(reqwest::Method, &str, &str)] = &[
        (GET, "/api/v4/commands/placeholder", DETAIL_COMMANDS),
        (PUT, "/api/v4/commands/placeholder", DETAIL_COMMANDS),
        (DELETE, "/api/v4/commands/placeholder", DETAIL_COMMANDS),
        (PUT, "/api/v4/commands/placeholder/move", DETAIL_COMMANDS),
        (
            POST,
            "/api/v4/commands/placeholder/regen_token",
            DETAIL_COMMANDS,
        ),
        (GET, "/api/v4/jobs/placeholder", DETAIL_JOBS),
        (GET, "/api/v4/jobs/placeholder/download", DETAIL_JOBS),
        (POST, "/api/v4/jobs/placeholder/cancel", DETAIL_JOBS),
        (GET, "/api/v4/jobs/type/placeholder", DETAIL_JOBS),
        (GET, "/api/v4/jobs/placeholder/status", DETAIL_JOBS),
        (GET, "/api/v4/exports", DETAIL_EXPORTS),
        (POST, "/api/v4/exports", DETAIL_EXPORTS),
        (GET, "/api/v4/exports/placeholder", DETAIL_EXPORTS),
        (DELETE, "/api/v4/exports/placeholder", DETAIL_EXPORTS),
        (GET, "/api/v4/imports", DETAIL_IMPORTS),
        (POST, "/api/v4/imports", DETAIL_IMPORTS),
        (GET, "/api/v4/imports/placeholder", DETAIL_IMPORTS),
    ];

    for (method, path, _detailed_error) in routes {
        assert_route_forbidden(&app, &member_auth, method.clone(), path).await;
    }

    // The permission gate must run before body extraction: the create-import
    // route answers 403 for a member even when the request body is not JSON.
    let invalid_body = "{not-json";
    let member_invalid = app
        .api_client
        .post(format!("{}/api/v4/imports", app.address))
        .header("Authorization", &member_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_forbidden(member_invalid, "/api/v4/imports").await;

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to system_admin");

    let admin_token = login_token(&app, &email, &password).await;
    let admin_auth = format!("Bearer {admin_token}");
    for (method, path, detailed_error) in routes {
        assert_route_unsupported(&app, &admin_auth, method.clone(), path, detailed_error).await;
    }

    let admin_invalid = app
        .api_client
        .post(format!("{}/api/v4/imports", app.address))
        .header("Authorization", &admin_auth)
        .header("Content-Type", "application/json")
        .body(invalid_body)
        .send()
        .await
        .unwrap();
    assert_unsupported(admin_invalid, DETAIL_IMPORTS).await;
}
