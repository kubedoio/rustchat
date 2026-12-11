//! Typed audit logging helper

use serde_json::Value;
use uuid::Uuid;

use crate::error::AppError;
use crate::repositories::admin_repository::AdminRepository;

/// Security-sensitive and admin actions that should be recorded in the audit log.
pub enum AuditAction {
    UserSoftDelete,
    UserWipe,
    UserCreate,
    UserUpdate,
    UserDeactivate,
    TeamMemberAdd,
    TeamMemberRemove,
    TeamDelete,
    ChannelDelete,
    RolePermissionUpdate,
    ConfigUpdate,
    SsoConfigCreate,
    SsoConfigUpdate,
    SsoConfigDelete,
    EmailProviderCreate,
    EmailProviderUpdate,
    EmailProviderDelete,
    RetentionPolicyCreate,
    RetentionPolicyDelete,
    FileDownload,
    FileDownloadDenied,
    LoginSuccess,
    LoginFailed,
    PasswordChange,
    Logout,
    SessionRevoke,
    SessionRevokeAll,
    ApiKeyCreated,
    ApiKeyRevoked,
    BuzzConnectionCreate,
    BuzzConnectionUpdate,
    BuzzConnectionDelete,
    BuzzConnectionKeyRotate,
    BuzzMappingUpsert,
    BuzzMappingDelete,
    BuzzDeliveryRetry,
}

impl AuditAction {
    /// Machine-readable action identifier stored in the audit_logs table.
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditAction::UserSoftDelete => "user.soft_delete",
            AuditAction::UserWipe => "user.wipe",
            AuditAction::UserCreate => "user.create",
            AuditAction::UserUpdate => "user.update",
            AuditAction::UserDeactivate => "user.deactivate",
            AuditAction::TeamMemberAdd => "team.member_add",
            AuditAction::TeamMemberRemove => "team.member_remove",
            AuditAction::TeamDelete => "team.delete",
            AuditAction::ChannelDelete => "channel.delete",
            AuditAction::RolePermissionUpdate => "role.permission_update",
            AuditAction::ConfigUpdate => "config.update",
            AuditAction::SsoConfigCreate => "sso_config.create",
            AuditAction::SsoConfigUpdate => "sso_config.update",
            AuditAction::SsoConfigDelete => "sso_config.delete",
            AuditAction::EmailProviderCreate => "email_provider.create",
            AuditAction::EmailProviderUpdate => "email_provider.update",
            AuditAction::EmailProviderDelete => "email_provider.delete",
            AuditAction::RetentionPolicyCreate => "retention_policy.create",
            AuditAction::RetentionPolicyDelete => "retention_policy.delete",
            AuditAction::FileDownload => "file.download",
            AuditAction::FileDownloadDenied => "file.download_denied",
            AuditAction::LoginSuccess => "auth.login_success",
            AuditAction::LoginFailed => "auth.login_failed",
            AuditAction::PasswordChange => "auth.password_change",
            AuditAction::Logout => "auth.logout",
            AuditAction::SessionRevoke => "auth.session_revoke",
            AuditAction::SessionRevokeAll => "auth.session_revoke_all",
            AuditAction::ApiKeyCreated => "api_key.created",
            AuditAction::ApiKeyRevoked => "api_key.revoked",
            AuditAction::BuzzConnectionCreate => "buzz.connection_create",
            AuditAction::BuzzConnectionUpdate => "buzz.connection_update",
            AuditAction::BuzzConnectionDelete => "buzz.connection_delete",
            AuditAction::BuzzConnectionKeyRotate => "buzz.connection_key_rotate",
            AuditAction::BuzzMappingUpsert => "buzz.mapping_upsert",
            AuditAction::BuzzMappingDelete => "buzz.mapping_delete",
            AuditAction::BuzzDeliveryRetry => "buzz.delivery_retry",
        }
    }
}

/// Insert an audit log entry.
///
/// Calls [`AdminRepository::insert_audit_log`] directly with a typed action so callers
/// don't have to hard-code string constants.
pub async fn audit(
    db: &sqlx::PgPool,
    actor_user_id: Option<Uuid>,
    action: AuditAction,
    target_type: &str,
    target_id: Option<Uuid>,
    metadata: Value,
) -> Result<(), AppError> {
    AdminRepository::new(db)
        .insert_audit_log(
            actor_user_id,
            action.as_str(),
            target_type,
            target_id,
            metadata,
        )
        .await
}
