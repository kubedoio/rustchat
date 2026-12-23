use serde::Deserialize;
use uuid::Uuid;

use crate::api::v4::extractors::MmAuthUser;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::mappers::MmUserViewer;
use crate::models::User;

/// Build the viewer-aware serializer context for the authenticated caller.
pub(crate) fn viewer_for(auth: &MmAuthUser) -> MmUserViewer {
    MmUserViewer::new(
        auth.user_id,
        auth.has_permission(&permissions::SYSTEM_MANAGE),
    )
}

/// Resolve the organization scope for user directory queries.
///
/// Global administrators (`system:manage`) may query across organizations and
/// receive `None`. Every other caller must belong to an organization.
pub(crate) fn org_scope_for(auth: &MmAuthUser) -> ApiResult<Option<Uuid>> {
    if auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Ok(None);
    }
    match auth.org_id {
        Some(org_id) => Ok(Some(org_id)),
        None => Err(AppError::Forbidden("No organization access".to_string())),
    }
}

/// Whether `auth` may view the profile of `target`.
///
/// Self and global administrators always may. Other callers require both
/// accounts to belong to the same organization; callers without an
/// organization are denied.
pub(crate) fn can_view_profile(auth: &MmAuthUser, target: &User) -> bool {
    auth.user_id == target.id
        || auth.has_permission(&permissions::SYSTEM_MANAGE)
        || (auth.org_id.is_some() && auth.org_id == target.org_id)
}

pub fn normalize_notify_props(value: serde_json::Value) -> serde_json::Value {
    if value.is_null() {
        return serde_json::json!({"desktop": "default", "mark_unread": "all"});
    }

    if let Some(obj) = value.as_object() {
        if obj.is_empty() {
            return serde_json::json!({"desktop": "default", "mark_unread": "all"});
        }
    }

    value
}

pub fn parse_timezone_for_update(timezone: Option<&serde_json::Value>) -> Option<String> {
    let timezone = timezone?;
    let obj = timezone.as_object()?;

    let use_automatic = obj
        .get("useAutomaticTimezone")
        .and_then(|value| {
            value
                .as_bool()
                .or_else(|| value.as_str().map(|raw| raw.eq_ignore_ascii_case("true")))
        })
        .unwrap_or(true);

    let selected = if use_automatic {
        obj.get("automaticTimezone")
    } else {
        obj.get("manualTimezone")
    };

    selected
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum UsersByIdsRequest {
    Ids(Vec<String>),
    Wrapped { user_ids: Vec<String> },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum UsersByUsernamesRequest {
    Usernames(Vec<String>),
    Wrapped { usernames: Vec<String> },
}
