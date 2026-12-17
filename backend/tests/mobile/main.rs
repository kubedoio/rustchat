//! E6-T1 mobile light-client real-backend journey harness.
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
//! - J3:
//!   - `j3_posts::j3_read_page_backwards_live_post_and_mark_viewed`
//!   - `j3_posts::j3_send_pending_post_and_client_msg_id_retries_are_idempotent`
//!   - `j3_posts::j3_failed_send_leaves_no_post_and_retry_succeeds_after_membership`
//! - J4:
//!   - `j4_interactions::j4_react_unreact_edit_and_delete_own_post_with_live_events`
//!   - `j4_interactions::j4_member_pin_unpin_and_pinned_list`
//!   - `j4_interactions::j4_edit_delete_and_reaction_authorization_guards`
//!   - `j4_files::j4_upload_image_and_attach_preview_metadata`
//!   - `j4_files::j4_mobile_form_upload_requires_channel_membership`
//! - J9:
//!   - `j9_reconnect::j9_reconnect_with_sequence_number_replays_missed_events_once`
//!   - `j9_reconnect::j9_reconnect_snapshot_refreshes_offline_gap_and_continues`
//!   - `j9_reconnect::j9_resync_required_for_unservable_sequence_emits_fresh_stream_and_snapshot`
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
mod j3_posts;
mod j4_files;
mod j4_interactions;
mod j9_reconnect;
mod support;
