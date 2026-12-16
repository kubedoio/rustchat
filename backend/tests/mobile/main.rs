//! E6-T1a mobile light-client real-backend journey harness.
//!
//! Journey-to-test map:
//! - J1:
//!   - `j1_auth::j1_password_login_me_and_logout`
//!   - `j1_auth::j1_oidc_mobile_login_callback_and_code_exchange_issue_session`
//!   - `j1_sessions::j1_session_list_revoke_and_logout_all`
//!   - `j1_sessions::j1_expired_session_returns_unauthorized_with_reason`
//!   - `j1_sessions::j1_revoked_token_is_rejected_across_journeys`
//! - J2:
//!   - `j2_channels::j2_browse_team_and_public_private_dm_gm_channels`
//!   - `j2_channels::j2_unread_mentions_status_ids_and_channel_view`
//! - J10:
//!   - `j10_preferences::j10_preferences_theme_and_notification_prefs_persist`
//!   - `j10_preferences::j10_custom_status_expiry_and_clear`

#[path = "../common/mod.rs"]
mod common;

mod harness;
mod j10_preferences;
mod j1_auth;
mod j1_sessions;
mod j2_channels;
