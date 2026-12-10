//! Mattermost mobile/web compatibility API stubs
//!
//! Consolidated placeholder and stub endpoints to satisfy protocol requirements
//! for features not implemented in this build.

use crate::api::v4::extractors::MmAuthUser;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::parse_mm_or_uuid;
use axum::{
    extract::{Path, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde_json::{json, Value};

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        // AI stubs
        .route("/ai/agents", get(get_ai_agents))
        .route("/ai/services", get(get_ai_services))
        .route("/agents", get(get_agents))
        .route("/agents/status", get(get_agents_status))
        .route("/llmservices", get(get_llm_services))
        // Cloud stubs
        .route("/cloud/limits", get(get_cloud_limits))
        .route("/cloud/products", get(get_cloud_products))
        .route("/cloud/payment", post(create_cloud_payment_info))
        .route("/cloud/payment/confirm", post(confirm_cloud_payment))
        .route("/cloud/customer", get(get_cloud_customer))
        .route(
            "/cloud/customer/address",
            put(update_cloud_customer_address),
        )
        .route("/cloud/subscription", get(get_cloud_subscription))
        .route("/cloud/installation", get(get_cloud_installation))
        .route(
            "/cloud/subscription/invoices",
            get(get_cloud_subscription_invoices),
        )
        .route("/cloud/webhook", post(cloud_webhook))
        .route(
            "/cloud/preview/modal_data",
            get(get_cloud_preview_modal_data),
        )
        // Cluster stubs
        .route("/cluster/status", get(get_cluster_status))
        .route("/remotecluster", get(get_remote_clusters))
        .route("/remotecluster/{remote_id}", get(get_remote_cluster))
        .route(
            "/remotecluster/{remote_id}/generate_invite",
            post(generate_remote_cluster_invite),
        )
        .route(
            "/remotecluster/accept_invite",
            post(accept_remote_cluster_invite),
        )
        .route(
            "/remotecluster/{remote_id}/sharedchannelremotes",
            get(get_remote_cluster_shared_channels),
        )
        .route(
            "/remotecluster/{remote_id}/channels/{channel_id}/invite",
            post(invite_remote_cluster_to_channel),
        )
        .route(
            "/remotecluster/{remote_id}/channels/{channel_id}/uninvite",
            post(uninvite_remote_cluster_from_channel),
        )
        // Compliance stubs
        .route(
            "/compliance/reports",
            get(get_compliance_reports).post(create_compliance_report),
        )
        .route(
            "/compliance/reports/{report_id}",
            get(get_compliance_report),
        )
        .route(
            "/compliance/reports/{report_id}/download",
            get(download_compliance_report),
        )
        // Dialogs stubs
        .route("/actions/dialogs/open", post(open_dialog))
        .route("/actions/dialogs/submit", post(submit_dialog))
        .route("/actions/dialogs/lookup", post(lookup_dialog))
        // IP Filtering stubs
        .route("/ip_filtering", get(get_ip_filters))
        .route("/ip_filtering/my_ip", get(get_my_ip))
        // LDAP stubs
        .route("/ldap/sync", post(sync_ldap))
        .route("/ldap/test", post(test_ldap))
        .route("/ldap/test_connection", post(test_ldap_connection))
        .route("/ldap/test_diagnostics", post(test_ldap_diagnostics))
        .route("/ldap/groups", get(get_ldap_groups))
        .route("/ldap/groups/{remote_id}/link", post(link_ldap_group))
        .route("/ldap/migrateid", post(ldap_migrate_id))
        .route(
            "/ldap/certificate/public",
            post(add_ldap_public_certificate).delete(remove_ldap_public_certificate),
        )
        .route(
            "/ldap/certificate/private",
            post(add_ldap_private_certificate).delete(remove_ldap_private_certificate),
        )
        .route(
            "/ldap/users/{user_id}/group_sync_memberships",
            post(sync_ldap_user_group_sync_memberships),
        )
        // Recaps stubs
        .route("/recaps", get(get_recaps))
        .route("/recaps/{recap_id}", get(get_recap))
        .route("/recaps/{recap_id}/read", post(mark_recap_read))
        .route("/recaps/{recap_id}/regenerate", post(regenerate_recap))
        // SAML stubs
        .route("/saml/metadata", get(get_saml_metadata))
        .route("/saml/metadatafromidp", post(get_saml_metadata_from_idp))
        .route(
            "/saml/certificate/idp",
            post(add_saml_idp_certificate).delete(remove_saml_idp_certificate),
        )
        .route(
            "/saml/certificate/public",
            post(add_saml_public_certificate).delete(remove_saml_public_certificate),
        )
        .route(
            "/saml/certificate/private",
            post(add_saml_private_certificate).delete(remove_saml_private_certificate),
        )
        .route("/saml/certificate/status", get(get_saml_certificate_status))
        .route("/saml/reset_auth_data", post(reset_saml_auth_data))
        // Shared Channels stubs
        .route("/sharedchannels/{team_id}", get(get_shared_channels))
        .route(
            "/sharedchannels/remote_info/{remote_id}",
            get(get_remote_cluster_info),
        )
        .route(
            "/sharedchannels/{channel_id}/remotes",
            get(get_channel_remotes),
        )
        .route(
            "/sharedchannels/users/{user_id}/can_dm/{other_user_id}",
            get(can_dm_user),
        )
        // Data Retention stubs
        .route(
            "/data_retention/policy",
            get(get_global_data_retention_policy),
        )
        .route(
            "/data_retention/policies_count",
            get(get_data_retention_policies_count),
        )
        .route("/data_retention/policies", get(get_data_retention_policies))
        .route(
            "/data_retention/policies/{policy_id}",
            get(get_data_retention_policy),
        )
        .route(
            "/data_retention/policies/{policy_id}/teams",
            get(get_teams_for_retention_policy).post(add_teams_to_retention_policy),
        )
        .route(
            "/data_retention/policies/{policy_id}/teams/search",
            post(search_teams_for_retention_policy).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::middleware::rate_limit::search_ip_rate_limit,
            )),
        )
        .route(
            "/data_retention/policies/{policy_id}/channels",
            get(get_channels_for_retention_policy).post(add_channels_to_retention_policy),
        )
        .route(
            "/data_retention/policies/{policy_id}/channels/search",
            post(search_channels_for_retention_policy).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::middleware::rate_limit::search_ip_rate_limit,
            )),
        )
        .route(
            "/users/{user_id}/data_retention/team_policies",
            get(get_user_team_policies),
        )
        .route(
            "/users/{user_id}/data_retention/channel_policies",
            get(get_user_channel_policies),
        )
        .route("/nps", post(submit_nps))
}

pub fn brand_router() -> Router<AppState> {
    Router::new().route(
        "/brand/image",
        get(get_brand_image)
            .post(upload_brand_image)
            .delete(delete_brand_image),
    )
}

// ==========================================
// Helper functions
// ==========================================

/// Legacy `501` helper kept for stub-specific ids/messages.
///
/// The v4 normalization middleware rewrites every `501` to the standard
/// capability-manifest §5 body and sets `x-mm-compat: unsupported`, so the
/// legacy id/message here never reach the wire.
fn stub_not_implemented(id: &str, message: &str, detailed: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "id": id,
            "message": message,
            "detailed_error": detailed,
            "request_id": "",
            "status_code": 501
        })),
    )
}

/// Standard `501 Not Implemented` response for an unsupported route.
///
/// Implements the capability-manifest contract (§5): every unsupported route
/// emits this exact body shape plus `x-mm-compat: unsupported`. Converted
/// success-shaped no-ops must use this helper rather than returning an empty
/// collection or `{"status":"OK"}`.
///
/// The v4 response-normalization middleware rewrites every `501` to this same
/// shape, so the wire contract holds even for legacy helpers. This helper is
/// idempotent under that middleware: it already emits the standard body.
pub(crate) fn unsupported(detailed_error: &str) -> Response {
    let mut response = (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "id": "api.context.501",
            "message": "This endpoint is not implemented on this server",
            "detailed_error": detailed_error,
            "request_id": "",
            "status_code": 501
        })),
    )
        .into_response();

    response.headers_mut().insert(
        axum::http::header::HeaderName::from_static("x-mm-compat"),
        HeaderValue::from_static("unsupported"),
    );

    response
}

// ==========================================
// Handlers
// ==========================================

// AI
async fn get_ai_agents(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("agents"))
}
async fn get_ai_services(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("agents"))
}
async fn get_agents(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("agents"))
}
async fn get_agents_status(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("agents"))
}
async fn get_llm_services(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("agents"))
}

/// Reject callers without `system:manage` before a compatibility stub returns
/// its standard 501. Unsupported system-admin routes must still forbid plain
/// members rather than advertise the endpoint as merely unimplemented.
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to manage system settings".to_string(),
        ));
    }
    Ok(())
}

// Brand
//
// Mattermost 9.5 serves the brand image without a permission check
// (`APIHandlerTrustRequester`) and answers 404 when no custom image is
// configured, which is an honest answer rather than a success-shaped stub.
async fn get_brand_image(_s: State<AppState>) -> ApiResult<axum::response::Response> {
    Ok((StatusCode::NOT_FOUND, "No brand image").into_response())
}
async fn upload_brand_image(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("brand_image"))
}
async fn delete_brand_image(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("brand_image"))
}

// Cloud
//
// Mattermost 9.5 requires `SysconsoleWriteBilling` for cloud mutations
// (`POST /cloud/payment*`, `PUT /cloud/customer/address`),
// `SysconsoleReadBilling` for the customer and subscription-invoice reads,
// and `SysconsoleReadIPFilters` for installation; all map to RustChat's
// `SYSTEM_MANAGE`.
// `GET /cloud/limits`, `/cloud/products`, `/cloud/subscription`, and
// `/cloud/preview/modal_data` only require a session, and the webhook's
// cloud API key is unavailable in this build, so it uses a session too.
async fn get_cloud_limits(_a: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("cloud_limits"))
}
async fn get_cloud_products(_a: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("cloud_products"))
}
async fn create_cloud_payment_info(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_payment"))
}
async fn confirm_cloud_payment(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_payment"))
}
async fn get_cloud_customer(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_customer"))
}
async fn update_cloud_customer_address(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_customer"))
}
async fn get_cloud_subscription(_a: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("cloud_subscription"))
}
async fn get_cloud_installation(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_installation"))
}
async fn get_cloud_subscription_invoices(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("cloud_subscription"))
}
/// Mattermost 9.5 requires a cloud API key here (`CloudAPIKeyRequired`).
/// RustChat has no cloud API key mechanism, so a session is the closest
/// available gate.
async fn cloud_webhook(_a: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("cloud_webhook"))
}
async fn get_cloud_preview_modal_data(_a: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("cloud_preview"))
}

// Cluster
async fn get_cluster_status(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn get_remote_clusters(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn get_remote_cluster(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn generate_remote_cluster_invite(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn accept_remote_cluster_invite(
    _s: State<AppState>,
    _a: MmAuthUser,
    Json(_b): Json<Value>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn get_remote_cluster_shared_channels(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn invite_remote_cluster_to_channel(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path((_r, _c)): Path<(String, String)>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}
async fn uninvite_remote_cluster_from_channel(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path((_r, _c)): Path<(String, String)>,
) -> ApiResult<Response> {
    Ok(unsupported("remote_cluster"))
}

// Compliance
async fn get_compliance_reports(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("compliance"))
}
async fn create_compliance_report(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("compliance"))
}
async fn get_compliance_report(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("compliance"))
}
async fn download_compliance_report(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("compliance"))
}

// Dialogs
async fn open_dialog(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok(stub_not_implemented(
        "api.actions.dialogs.open.not_implemented.app_error",
        "Interactive dialogs are not implemented.",
        "POST /api/v4/actions/dialogs/open is not supported in this server.",
    ))
}
async fn submit_dialog(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok(stub_not_implemented(
        "api.actions.dialogs.submit.not_implemented.app_error",
        "Interactive dialogs are not implemented.",
        "POST /api/v4/actions/dialogs/submit is not supported in this server.",
    ))
}
async fn lookup_dialog(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok(stub_not_implemented(
        "api.actions.dialogs.lookup.not_implemented.app_error",
        "Interactive dialogs are not implemented.",
        "POST /api/v4/actions/dialogs/lookup is not supported in this server.",
    ))
}

// IP Filtering
async fn get_ip_filters(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("ip_filtering"))
}
async fn get_my_ip(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("ip_filtering"))
}

// LDAP
async fn sync_ldap(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok(stub_not_implemented(
        "api.ldap.not_implemented",
        "LDAP feature is not implemented.",
        "LDAP endpoints are available but backend LDAP operations are not implemented.",
    ))
}
async fn test_ldap(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn test_ldap_connection(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn test_ldap_diagnostics(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn get_ldap_groups(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn link_ldap_group(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn ldap_migrate_id(
    _s: State<AppState>,
    _a: MmAuthUser,
    Json(_b): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn add_ldap_public_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn remove_ldap_public_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn add_ldap_private_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn remove_ldap_private_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}
async fn sync_ldap_user_group_sync_memberships(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    sync_ldap(_s, _a).await
}

// Recaps
//
// Recaps are absent from the Mattermost 9.5 reference; the E1-T2b
// specification therefore gates them on a valid session only.
async fn get_recaps(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("recaps"))
}
async fn get_recap(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("recaps"))
}
async fn mark_recap_read(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("recaps"))
}
async fn regenerate_recap(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("recaps"))
}

// SAML
async fn get_saml_metadata(_s: State<AppState>) -> ApiResult<Response> {
    Ok(unsupported("saml"))
}
fn saml_not_implemented() -> ApiResult<(StatusCode, Json<Value>)> {
    Ok(stub_not_implemented(
        "api.saml.not_implemented",
        "SAML feature is not implemented.",
        "SAML endpoints are available but backend SAML operations are not implemented.",
    ))
}
async fn get_saml_metadata_from_idp(
    _s: State<AppState>,
    _a: MmAuthUser,
    Json(_b): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn add_saml_idp_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn remove_saml_idp_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn add_saml_public_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn remove_saml_public_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn add_saml_private_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn remove_saml_private_certificate(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}
async fn get_saml_certificate_status(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("saml"))
}
async fn reset_saml_auth_data(
    _s: State<AppState>,
    _a: MmAuthUser,
    Json(_b): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    saml_not_implemented()
}

// Shared Channels
//
// `/sharedchannels/{team_id}` mirrors the Mattermost 9.5 `PermissionViewTeam`
// gate: the caller must be a member of the requested team. The other shared
// channel routes are session-only: `remote_info` is additionally gated on
// remote-cluster support in Mattermost, and `{channel_id}/remotes` is absent
// from the 9.5 reference, so the E1-T2b specification uses a session gate.
async fn get_shared_channels(
    state: State<AppState>,
    auth: MmAuthUser,
    Path(team_id): Path<String>,
) -> ApiResult<Response> {
    let team_id = parse_mm_or_uuid(&team_id).ok_or(AppError::InvalidTeamId)?;
    crate::api::v4::teams::ensure_team_member(&state, team_id, auth.user_id).await?;
    Ok(unsupported("shared_channels"))
}
async fn get_remote_cluster_info(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("shared_channels"))
}
async fn get_channel_remotes(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("shared_channels"))
}
/// `GET /sharedchannels/users/{user_id}/can_dm/{other_user_id}`
///
/// This route is absent from Mattermost 9.5. In the master branch it is an
/// `APISessionRequired(canUserDirectMessage)` endpoint that answers
/// `{"can_dm": bool}` from shared-channel membership rules. The program keeps
/// it session-only (any authenticated user may call it), and the eligibility
/// check is not implemented in this build, so it returns the standard 501
/// instead of fabricating `true`.
async fn can_dm_user(_a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("shared_channels"))
}

// Data Retention
async fn get_global_data_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_data_retention_policies_count(
    _s: State<AppState>,
    _a: MmAuthUser,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_data_retention_policies(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_data_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_teams_for_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn add_teams_to_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
    Json(_b): Json<Value>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn search_teams_for_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
    Json(_b): Json<Value>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_channels_for_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn add_channels_to_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
    Json(_b): Json<Value>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn search_channels_for_retention_policy(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
    Json(_b): Json<Value>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_user_team_policies(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}
async fn get_user_channel_policies(
    _s: State<AppState>,
    _a: MmAuthUser,
    Path(_id): Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("data_retention"))
}

// NPS
//
// NPS is not a Mattermost 9.5 core API route; the E1-T2b program therefore
// gates this RustChat compatibility route on a valid session only.
async fn submit_nps(_s: State<AppState>, _a: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("nps"))
}
