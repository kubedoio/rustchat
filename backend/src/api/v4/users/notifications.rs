use axum::response::Response;

use super::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::error::ApiResult;

pub async fn get_notifications(_auth: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("notifications"))
}

pub async fn update_notifications(_auth: MmAuthUser) -> ApiResult<Response> {
    Ok(unsupported("notifications"))
}
