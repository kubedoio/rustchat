use axum::{body::Bytes, http::HeaderMap, response::Response};

use super::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::error::ApiResult;

// Personal access tokens are not implemented yet. Every route in this module
// is a success-shaped no-op today, so all of them report the standard
// capability-manifest 501 instead of an empty 200.

pub async fn get_user_tokens(
    _auth: MmAuthUser,
    axum::extract::Path(_user_id): axum::extract::Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn get_tokens() -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn revoke_token(_headers: HeaderMap, _body: Bytes) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn get_token(
    axum::extract::Path(_token_id): axum::extract::Path<String>,
) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn disable_token(_headers: HeaderMap, _body: Bytes) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn enable_token(_headers: HeaderMap, _body: Bytes) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}

pub async fn search_tokens(_headers: HeaderMap, _body: Bytes) -> ApiResult<Response> {
    Ok(unsupported("personal_access_tokens"))
}
