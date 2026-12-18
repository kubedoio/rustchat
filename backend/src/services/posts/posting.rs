//! Post creation: validation, transactional persistence, websocket fan-out,
//! automation and push notifications, plus playbook trigger handling.

use crate::mattermost_compat::models as mm;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::models::email::EmailPriority;
use crate::models::{
    normalize_avatar_url, Activity, ActivityType, ChannelMember, CreatePost, Post, PostResponse,
};
use crate::realtime::{EventType, WsBroadcast, WsEnvelope};
use crate::repositories::{
    ChannelRepository, EmailNotificationRepository, FileRepository, MemberPushPrefs,
    OAuthRepository, PlaybookRepository, PostRepository, UserRepository,
};
use crate::services::activity;
use crate::services::email_service::{EmailService, EmailServiceError, EnqueueOptions};
use crate::services::posts::parse_mentions;
use crate::services::posts::query::populate_files;

/// Returns true when the database error is the unique violation on the
/// partial unique index for client_msg_id.
fn is_client_msg_id_conflict(err: &sqlx::Error) -> bool {
    if let Some(db_err) = err.as_database_error() {
        db_err.code().as_deref() == Some("23505")
            && db_err.constraint() == Some("idx_posts_client_msg_id_unique")
    } else {
        false
    }
}

async fn validate_create_post(
    state: &AppState,
    user_id: Uuid,
    channel_id: Uuid,
    input: &CreatePost,
) -> ApiResult<Option<Uuid>> {
    ensure_permission(state, user_id, "post.create").await?;

    // Check membership
    let _: ChannelMember = PostRepository::new(state.db.clone())
        .require_channel_membership(channel_id, user_id)
        .await?;

    // Validate message
    if input.message.trim().is_empty() && input.file_ids.is_empty() {
        return Err(AppError::Validation("Message cannot be empty".to_string()));
    }

    // Validate root_post_id if provided
    let root_post_id = input.root_post_id;
    if let Some(r_id) = root_post_id {
        let root_post = PostRepository::new(state.db.clone())
            .get_post_by_id_and_channel(r_id, channel_id)
            .await?;

        if root_post.is_none() {
            return Err(AppError::BadRequest("Invalid root post".to_string()));
        }
    }

    // Max message length
    let max_len = state.config.messaging.max_message_length;
    if input.message.chars().count() > max_len {
        return Err(AppError::Validation(format!(
            "Message exceeds maximum length of {} characters",
            max_len
        )));
    }

    // Max file count
    let max_files = state.config.messaging.max_file_count;
    if input.file_ids.len() > max_files {
        return Err(AppError::Validation(format!(
            "Cannot attach more than {} files",
            max_files
        )));
    }

    Ok(root_post_id)
}

async fn build_post_response(
    state: &AppState,
    post: Post,
    user_id: Uuid,
    client_msg_id: Option<String>,
) -> ApiResult<PostResponse> {
    let (username, avatar_url, email, is_bot) = UserRepository::new(&state.db)
        .get_username_avatar_email(user_id)
        .await?;

    let mut response = PostResponse {
        id: post.id,
        channel_id: post.channel_id,
        user_id: post.user_id,
        root_post_id: post.root_post_id,
        message: post.message,
        props: post.props,
        file_ids: post.file_ids,
        is_pinned: post.is_pinned,
        created_at: post.created_at,
        edited_at: post.edited_at,
        deleted_at: post.deleted_at,
        username: Some(username),
        avatar_url,
        email: Some(email),
        is_bot,
        reply_count: post.reply_count,
        last_reply_at: post.last_reply_at,
        files: vec![],
        reactions: vec![],
        is_saved: false,
        client_msg_id,
        seq: post.seq,
    };
    response.avatar_url = normalize_avatar_url(response.user_id, response.avatar_url.as_deref());

    // Populate files if any
    if !response.file_ids.is_empty() {
        populate_files(state, std::slice::from_mut(&mut response)).await?;
    }

    Ok(response)
}

async fn broadcast_new_post(
    state: &AppState,
    channel_id: Uuid,
    response: &PostResponse,
    root_post_id: Option<Uuid>,
) {
    let event_type = if root_post_id.is_some() {
        EventType::ThreadReplyCreated
    } else {
        EventType::MessageCreated
    };

    let mm_post = mm::Post::from(response.clone());
    let posted = crate::mattermost_compat::posted::build_posted_data(
        &state.db,
        channel_id,
        mm_post,
        response.username.clone(),
    )
    .await;
    let broadcast =
        WsEnvelope::event(event_type, posted, Some(channel_id)).with_broadcast(WsBroadcast {
            channel_id: Some(channel_id),
            team_id: None,
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        });

    state.ws_hub.broadcast(broadcast).await;

    // If reply, broadcast update to root post
    if let Some(r_id) = root_post_id {
        let root_update = WsEnvelope::event(
            EventType::MessageUpdated,
            serde_json::json!({
                "id": r_id,
                "reply_count_inc": 1,
                "last_reply_at": response.created_at
            }),
            Some(channel_id),
        )
        .with_broadcast(WsBroadcast {
            channel_id: Some(channel_id),
            team_id: None,
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        });
        state.ws_hub.broadcast(root_update).await;
    }
}

async fn run_post_automation(
    state: &AppState,
    channel_id: Uuid,
    user_id: Uuid,
    response: &PostResponse,
    root_post_id: Option<Uuid>,
) {
    // Check for playbook triggers
    if root_post_id.is_none() {
        let _ = check_playbook_triggers(state, channel_id, &response.message).await;
    }

    // Check for outgoing webhook triggers
    if root_post_id.is_none() {
        // Get team_id for the channel
        if let Ok(Some(team_id)) = ChannelRepository::new(&state.db)
            .get_team_id(channel_id)
            .await
        {
            let channel_name = ChannelRepository::new(&state.db)
                .get_name(channel_id)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            let username = response.username.clone().unwrap_or_default();

            let _ = crate::services::webhooks::check_outgoing_triggers(
                state,
                channel_id,
                team_id,
                user_id,
                &username,
                &channel_name,
                &response.message,
            )
            .await;
        }
    }
}

/// Normalise a raw push preference value.
///
/// `all` and `none` are preserved; everything else (`mention`, `mentions`, empty
/// strings, unknown values) normalises to `mention`.
fn normalize_push_level(raw: &str) -> &'static str {
    let value = raw.trim();
    if value.eq_ignore_ascii_case("all") {
        "all"
    } else if value.eq_ignore_ascii_case("none") {
        "none"
    } else {
        "mention"
    }
}

/// Resolve the effective push level for a user.
///
/// The product writes notification settings to several stores, so precedence is
/// explicit and documented:
///
/// 1. channel `channel_members.notify_props.push`, if set and not `default`;
/// 2. `users.notify_props.push`, if set and non-empty (v4 profile patch);
/// 3. `user_preferences.notify_push` (web notification settings) — `all` →
///    `all`, `mentions`/`mention` → `mention`, `none` → `none`; auto-created
///    rows default to `mention`/`mentions`, not `all`;
/// 4. `mention`, matching Mattermost's fallback.
fn effective_push_level(
    channel_push: &str,
    user_profile_push: &str,
    user_pref_push: Option<&str>,
) -> &'static str {
    let channel = channel_push.trim();
    if !channel.is_empty() && !channel.eq_ignore_ascii_case("default") {
        return normalize_push_level(channel);
    }

    let profile = user_profile_push.trim();
    if !profile.is_empty() {
        return normalize_push_level(profile);
    }

    if let Some(pref) = user_pref_push {
        let pref = pref.trim();
        if !pref.is_empty() {
            return normalize_push_level(pref);
        }
    }

    "mention"
}

/// Detect the legacy web/who mute state.
///
/// Those flows persist `channel_members.notify_props.mark_unread = "mention"`
/// (and `"all"` on unmute) instead of writing `push:none`. A channel muted this
/// way must never push, regardless of any push level.
fn is_legacy_muted(mark_unread: &str) -> bool {
    mark_unread.trim().eq_ignore_ascii_case("mention")
}

/// Decide whether a single user should receive a push notification.
///
/// * a legacy `mark_unread = mention` mute never pushes;
/// * `none` (muted) never pushes, not even for direct messages or mentions;
/// * `all` always pushes;
/// * `mention` pushes for direct/group messages and for mentions, but not for
///   ordinary channel messages.
fn should_send_push(
    channel_push: &str,
    mark_unread: &str,
    user_profile_push: &str,
    user_pref_push: Option<&str>,
    is_dm: bool,
    is_mention: bool,
) -> bool {
    if is_legacy_muted(mark_unread) {
        return false;
    }

    match effective_push_level(channel_push, user_profile_push, user_pref_push) {
        "none" => false,
        "all" => true,
        _ => is_dm || is_mention,
    }
}

/// Return true when any parsed mention targets the whole channel.
///
/// `@all`, `@channel`, and `@here` are broadcast mentions. Username resolution
/// only handles literal usernames, so callers expand these to every candidate
/// member. `@here` is treated as channel-wide (best-effort) in this build.
fn contains_broadcast_mention(mentions: &[String]) -> bool {
    mentions.iter().any(|mention| {
        mention.eq_ignore_ascii_case("all")
            || mention.eq_ignore_ascii_case("channel")
            || mention.eq_ignore_ascii_case("here")
    })
}

/// Filter candidate users down to the ones eligible for a push notification.
///
/// Candidates need a matching preference row (i.e. active channel membership);
/// the sender is always excluded and duplicates are collapsed.
fn select_push_recipients(
    candidates: &[Uuid],
    prefs: &[MemberPushPrefs],
    is_dm: bool,
    mentioned_ids: &[Uuid],
    sender: Uuid,
) -> Vec<Uuid> {
    let prefs_by_user: HashMap<Uuid, &MemberPushPrefs> =
        prefs.iter().map(|p| (p.user_id, p)).collect();
    let mentioned: HashSet<Uuid> = mentioned_ids.iter().copied().collect();

    let mut seen = HashSet::new();
    let mut recipients = Vec::new();
    for &candidate in candidates {
        if candidate == sender || !seen.insert(candidate) {
            continue;
        }

        let Some(pref) = prefs_by_user.get(&candidate) else {
            // A candidate without a membership/prefs row must not receive a push.
            continue;
        };

        if should_send_push(
            &pref.channel_push,
            &pref.mark_unread,
            &pref.user_profile_push,
            pref.user_pref_push.as_deref(),
            is_dm,
            mentioned.contains(&candidate),
        ) {
            recipients.push(candidate);
        }
    }

    recipients
}

async fn send_push_notifications(
    state: &AppState,
    channel_id: Uuid,
    user_id: Uuid,
    post_id: Uuid,
    response: &PostResponse,
    mentions: &[String],
    username_for_push: String,
) {
    // Get channel info for push notifications. Push is best-effort: a failed
    // lookup is logged and skipped, never propagated to the post write.
    let channel_info = match ChannelRepository::new(&state.db)
        .get_channel_push_info(channel_id)
        .await
    {
        Ok(Some(info)) => info,
        Ok(None) => {
            tracing::warn!(
                channel_id = %channel_id,
                post_id = %post_id,
                "Skipping push notifications: channel not found"
            );
            return;
        }
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                post_id = %post_id,
                error = %error,
                "Skipping push notifications: failed to load channel info"
            );
            return;
        }
    };

    let (channel_name, channel_display_name, channel_type) = channel_info;

    // Direct and group messages share DM notification semantics; only 1:1
    // DMs change the notification payload/title.
    let is_dm = channel_type == "direct" || channel_type == "group";
    let is_direct = channel_type == "direct";
    let sender_name = username_for_push;
    let message_preview = truncate_preview(&response.message, 100);

    // Candidate recipients: the other DM/group participants, or every
    // channel member for a regular channel message (mention or ordinary).
    // Mention-level members are gated by `mentioned_ids`; `all` members get
    // every message, including ones that mention somebody else.
    let (candidates, mentioned_ids): (Vec<Uuid>, Vec<Uuid>) = if is_dm {
        let participants = match ChannelRepository::new(&state.db)
            .get_other_dm_participant(channel_id, user_id)
            .await
        {
            Ok(participants) => participants,
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    post_id = %post_id,
                    error = %error,
                    "Skipping push notifications: failed to load DM participants"
                );
                return;
            }
        };
        (participants, Vec::new())
    } else {
        let members = match ChannelRepository::new(&state.db)
            .get_all_member_ids(channel_id)
            .await
        {
            Ok(members) => members,
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    post_id = %post_id,
                    error = %error,
                    "Skipping push notifications: failed to load channel members"
                );
                return;
            }
        };

        let mentioned = if mentions.is_empty() {
            Vec::new()
        } else if contains_broadcast_mention(mentions) {
            // `@all`, `@channel`, and `@here` mention every channel member.
            members.clone()
        } else {
            let usernames = mentions.iter().map(|m| m.as_str()).collect::<Vec<_>>();
            match ChannelRepository::new(&state.db)
                .get_member_ids_by_usernames(channel_id, &usernames)
                .await
            {
                Ok(mentioned) => mentioned,
                Err(error) => {
                    tracing::warn!(
                        channel_id = %channel_id,
                        post_id = %post_id,
                        error = %error,
                        "Skipping push notifications: failed to resolve mentioned members"
                    );
                    return;
                }
            }
        };

        (members, mentioned)
    };

    // One bulk query resolves channel- and user-level push preferences.
    let prefs = if candidates.is_empty() {
        Vec::new()
    } else {
        match ChannelRepository::new(&state.db)
            .get_push_prefs_for_members(channel_id, &candidates)
            .await
        {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    post_id = %post_id,
                    error = %error,
                    "Skipping push notifications: failed to load member preferences"
                );
                return;
            }
        }
    };

    let members_to_notify =
        select_push_recipients(&candidates, &prefs, is_dm, &mentioned_ids, user_id);

    // Send push notifications asynchronously with bounded concurrency
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(50));
    for target_user_id in members_to_notify {
        // Don't notify the sender
        if target_user_id == user_id {
            continue;
        }

        let display_channel_name = if !channel_display_name.is_empty() {
            channel_display_name.clone()
        } else {
            channel_name.clone()
        };

        let state_clone = state.clone();
        let sender_name_clone = sender_name.clone();
        let message_preview_clone = message_preview.clone();

        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore closed");

        tokio::spawn(async move {
            let _permit = permit;
            match crate::services::push_notifications::send_message_notification(
                &state_clone,
                target_user_id,
                channel_id,
                display_channel_name,
                sender_name_clone,
                message_preview_clone,
                is_direct,
                post_id,
            )
            .await
            {
                Ok(count) if count > 0 => {
                    tracing::debug!(
                        user_id = %target_user_id,
                        "Sent push notification for message"
                    );
                }
                Ok(_) => {
                    // No devices to notify
                }
                Err(e) => {
                    tracing::debug!(
                        user_id = %target_user_id,
                        error = %e,
                        "Failed to send push notification for message"
                    );
                }
            }
        });
    }
}

/// Which post notification emails a member's preferences permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostEmailPreference {
    Disabled,
    MentionsOnly,
    All,
}

/// Parse one persisted email-preference encoding; `None` means "not set".
fn parse_email_preference(value: Option<&str>) -> Option<PostEmailPreference> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "false" | "0" | "none" | "off" | "disabled" | "no" => Some(PostEmailPreference::Disabled),
        "mentions" | "mention" => Some(PostEmailPreference::MentionsOnly),
        "true" | "1" | "all" | "on" | "enabled" | "yes" => Some(PostEmailPreference::All),
        _ => None,
    }
}

/// Combine `users.notify_props.email` (v4 profile) with
/// `user_preferences.notify_email` (web settings). The most restrictive
/// explicit value wins; when neither is set, post email stays enabled
/// (Mattermost's default). Per-workflow opt-ins remain enforced by
/// `EmailService::enqueue_email`.
fn email_preference(
    user_profile_email: Option<&str>,
    user_pref_email: Option<&str>,
) -> PostEmailPreference {
    let parsed = [
        parse_email_preference(user_profile_email),
        parse_email_preference(user_pref_email),
    ];
    if parsed.contains(&Some(PostEmailPreference::Disabled)) {
        PostEmailPreference::Disabled
    } else if parsed.contains(&Some(PostEmailPreference::MentionsOnly)) {
        PostEmailPreference::MentionsOnly
    } else {
        PostEmailPreference::All
    }
}

/// Enqueue notification emails for a committed post (best-effort).
///
/// Members other than the sender that are mentioned (literal username or a
/// broadcast `@all`/`@channel`/`@here`) use `mention_notifications`; everyone
/// else uses `offline_messages`. A `mentions` preference skips ordinary mail
/// and a legacy-muted channel skips both kinds. Email failures are logged and
/// never fail the post write.
async fn enqueue_post_notification_emails(
    state: &AppState,
    channel_id: Uuid,
    sender_id: Uuid,
    sender_name: &str,
    post_id: Uuid,
    post_message: &str,
    mentions: &[String],
) {
    let (channel_name, channel_display_name) = match ChannelRepository::new(&state.db)
        .get_channel_push_info(channel_id)
        .await
    {
        Ok(Some((name, display_name, _))) => (name, display_name),
        other => {
            tracing::warn!(%channel_id, %post_id, ?other, "Skipping notification emails: channel lookup failed");
            return;
        }
    };

    let recipients = match EmailNotificationRepository::new(&state.db)
        .get_email_recipients_for_members(channel_id, sender_id)
        .await
    {
        Ok(recipients) if !recipients.is_empty() => recipients,
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(%channel_id, %post_id, %error, "Skipping notification emails: failed to load recipients");
            return;
        }
    };

    // Mirror the push mention expansion: broadcast mentions reach every
    // recipient, literal usernames resolve to members of this channel only.
    let mentioned_ids: HashSet<Uuid> = if mentions.is_empty() {
        HashSet::new()
    } else if contains_broadcast_mention(mentions) {
        recipients.iter().map(|r| r.user_id).collect()
    } else {
        let usernames = mentions.iter().map(String::as_str).collect::<Vec<_>>();
        match ChannelRepository::new(&state.db)
            .get_member_ids_by_usernames(channel_id, &usernames)
            .await
        {
            Ok(ids) => ids.into_iter().collect(),
            Err(error) => {
                tracing::warn!(%channel_id, %post_id, %error, "Skipping notification emails: failed to resolve mentioned members");
                return;
            }
        }
    };

    let site = OAuthRepository::new(&state.db)
        .get_site_config()
        .await
        .ok()
        .flatten();
    let site_name = site
        .as_ref()
        .map(|config| config.site_name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "RustChat".to_string());
    let post_link = site
        .as_ref()
        .map(|config| config.site_url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
        .map(|base| format!("{base}/?channel={channel_id}&post={post_id}"))
        .unwrap_or_default();
    let channel_label = if channel_display_name.trim().is_empty() {
        channel_name
    } else {
        channel_display_name
    };
    let message_excerpt = truncate_preview(post_message, 200);
    let email_service = EmailService::new(state.db.clone());

    for recipient in recipients {
        let is_mention = mentioned_ids.contains(&recipient.user_id);
        let preference = email_preference(
            recipient.user_profile_email.as_deref(),
            recipient.user_pref_email.as_deref(),
        );
        if is_legacy_muted(&recipient.channel_mark_unread)
            || preference == PostEmailPreference::Disabled
            || (preference == PostEmailPreference::MentionsOnly && !is_mention)
        {
            continue;
        }

        let workflow_key = if is_mention {
            "mention_notifications"
        } else {
            "offline_messages"
        };
        let payload = serde_json::json!({
            "user_name": recipient.user_name,
            "sender_name": sender_name,
            "channel_name": channel_label,
            "message": message_excerpt,
            "post_link": post_link,
            "site_name": site_name,
        });
        let options = EnqueueOptions {
            priority: EmailPriority::Normal,
            throttle_key: Some(format!(
                "email:{workflow_key}:{channel_id}:{}",
                recipient.user_id
            )),
            created_by: Some(sender_id),
            ..Default::default()
        };

        match email_service
            .enqueue_email(
                workflow_key,
                &recipient.email,
                Some(recipient.user_id),
                payload,
                options,
            )
            .await
        {
            Ok(outbox_id) => {
                tracing::debug!(%post_id, %outbox_id, workflow = workflow_key, "Notification email enqueued");
            }
            Err(
                EmailServiceError::WorkflowDisabled(_)
                | EmailServiceError::UserOptedOut(_)
                | EmailServiceError::RateLimited(_),
            ) => {
                tracing::debug!(%post_id, workflow = workflow_key, "Notification email skipped by workflow or preference");
            }
            Err(error) => {
                tracing::warn!(%post_id, workflow = workflow_key, %error, "Failed to enqueue notification email");
            }
        }
    }
}

/// Create a new post with all DB side effects committed atomically.
pub async fn create_post(
    state: &AppState,
    user_id: Uuid,
    channel_id: Uuid,
    mut input: CreatePost,
    client_msg_id: Option<String>,
) -> ApiResult<PostResponse> {
    // `edit_history` is server-owned; clients may round-trip fetched props, so
    // strip it silently rather than rejecting the request.
    input.props = crate::mattermost_compat::props::sanitize_optional_client_props(input.props);

    let root_post_id = validate_create_post(state, user_id, channel_id, &input).await?;

    // Validate and normalize the persisted client_msg_id (covers v4 pending_post_id path).
    let client_msg_id = client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(id) = client_msg_id {
        if id.len() > 64 {
            return Err(AppError::Validation(
                "client_msg_id must be at most 64 characters".to_string(),
            ));
        }
    }

    // Pre-compute data needed before the transaction.
    let team_id_opt = ChannelRepository::new(&state.db)
        .get_team_id(channel_id)
        .await
        .ok()
        .flatten();
    let mentions = parse_mentions(&input.message);
    let mention_user_ids: Vec<Uuid> = if !mentions.is_empty() && team_id_opt.is_some() {
        UserRepository::new(&state.db)
            .get_ids_by_usernames(&mentions.iter().map(|m| m.as_str()).collect::<Vec<_>>())
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| *id != user_id)
            .collect()
    } else {
        vec![]
    };

    // Pre-resolve DM users (if any) so we don't need channel type lookup inside tx.
    let dm_users = if let Some(chan) = ChannelRepository::new(&state.db)
        .get_by_id_optional(channel_id)
        .await
        .ok()
        .flatten()
    {
        if chan.channel_type == crate::models::ChannelType::Direct {
            crate::models::parse_direct_channel_name(&chan.name)
        } else {
            None
        }
    } else {
        None
    };

    // Validate file attachments before starting tx (read-only)
    if !input.file_ids.is_empty() {
        let files = FileRepository::new(&state.db)
            .get_by_ids(&input.file_ids)
            .await?;

        // Verify all file IDs exist
        if files.len() != input.file_ids.len() {
            return Err(AppError::Validation(
                "One or more attached files do not exist".to_string(),
            ));
        }

        for file in &files {
            // Verify uploader is the post author
            if file.uploader_id != user_id {
                return Err(AppError::Forbidden(
                    "Cannot attach a file uploaded by another user".to_string(),
                ));
            }
            // Verify file belongs to the target channel (or is unassociated)
            if let Some(file_channel_id) = file.channel_id {
                if file_channel_id != channel_id {
                    return Err(AppError::Forbidden(
                        "File does not belong to this channel".to_string(),
                    ));
                }
            }
            // Verify file is not already attached to another post
            if file.post_id.is_some() {
                return Err(AppError::Validation(
                    "File is already attached to another post".to_string(),
                ));
            }
        }
    }

    // Optional Buzz integration: resolve the author label up front (read-only)
    // so the outbox enqueue inside the transaction stays cheap. When the
    // integration is disabled this is a single boolean check — no queries.
    let buzz_author_label = if state.config.integrations.buzz.enabled {
        UserRepository::new(&state.db)
            .get_by_id(user_id)
            .await
            .ok()
            .flatten()
            .map(|u| {
                u.display_name
                    .filter(|d| !d.trim().is_empty())
                    .unwrap_or(u.username)
            })
            .unwrap_or_else(|| "unknown".to_string())
    } else {
        String::new()
    };

    // ========================================================================
    // SERVICE-LEVEL TRANSACTION: all DB side effects inside, external after.
    // ========================================================================
    let mut tx = state.db.begin().await?;

    // 1. Insert post + reply count. If a concurrent request already inserted
    // the same client_msg_id, the unique index raises 23505; return that post.
    let post = match PostRepository::new(state.db.clone())
        .create_post_in_tx(
            &mut tx,
            channel_id,
            user_id,
            root_post_id,
            &input.message,
            input.props.clone().unwrap_or(serde_json::json!({})),
            &input.file_ids,
            client_msg_id,
        )
        .await
    {
        Ok(post) => post,
        Err(err) => {
            if let AppError::Database(ref sqlx_err) = err {
                if is_client_msg_id_conflict(sqlx_err) {
                    drop(tx);
                    if let Some(id) = client_msg_id {
                        if let Some(existing_id) = PostRepository::new(state.db.clone())
                            .find_post_by_client_msg_id(user_id, id)
                            .await?
                        {
                            let existing_post = PostRepository::new(state.db.clone())
                                .get_post_by_id(existing_id)
                                .await?
                                .ok_or_else(|| AppError::NotFound("Post not found".to_string()))?;

                            // Verify this is a true idempotent retry, not a reuse of
                            // client_msg_id for a different post.
                            let same_channel = existing_post.channel_id == channel_id;
                            let same_root = existing_post.root_post_id == root_post_id;
                            let same_message = existing_post.message == input.message;
                            let mut existing_file_ids = existing_post.file_ids.clone();
                            existing_file_ids.sort();
                            let mut request_file_ids = input.file_ids.clone();
                            request_file_ids.sort();
                            let same_files = existing_file_ids == request_file_ids;
                            if !same_channel || !same_root || !same_message || !same_files {
                                return Err(AppError::Conflict(
                                    "client_msg_id reused with different post content".to_string(),
                                ));
                            }

                            return build_post_response(
                                state,
                                existing_post,
                                user_id,
                                client_msg_id.map(|s| s.to_string()),
                            )
                            .await;
                        }
                    }
                }
            }
            return Err(err);
        }
    };

    // Link files to this post inside the transaction (with ownership re-validation)
    if !input.file_ids.is_empty() {
        let attached_ids = FileRepository::new(&state.db)
            .attach_files_to_post_in_tx(&mut tx, &input.file_ids, post.id, channel_id, user_id)
            .await?;

        if attached_ids.len() != input.file_ids.len() {
            return Err(AppError::Validation(
                "One or more files could not be attached".to_string(),
            ));
        }
    }

    // 2. Update props with mentions inside tx
    let mut props = post.props.as_object().cloned().unwrap_or_default();
    if !mentions.is_empty() {
        props.insert("mentions".to_string(), serde_json::json!(&mentions));
        PostRepository::new(state.db.clone())
            .update_props_in_tx(&mut tx, post.id, serde_json::Value::Object(props.clone()))
            .await?;
    }

    // 3. Reply activities inside tx
    let mut reply_activities: Vec<Activity> = Vec::new();
    if let Some(r_id) = root_post_id {
        if let Some((parent_user_id, parent_root_id)) = PostRepository::new(state.db.clone())
            .get_parent_info_in_tx(&mut tx, r_id)
            .await
            .ok()
            .flatten()
        {
            if parent_user_id != user_id {
                if let Some(team_id) = team_id_opt {
                    let activity_type = if parent_root_id.is_some() {
                        ActivityType::ThreadReply
                    } else {
                        ActivityType::Reply
                    };
                    let activity = activity::create_activity_in_tx(
                        &mut tx,
                        parent_user_id,
                        activity_type,
                        user_id,
                        channel_id,
                        team_id,
                        post.id,
                        Some(r_id),
                        Some(input.message.clone()),
                        None,
                    )
                    .await?;
                    reply_activities.push(activity);
                }
            }
        }
    }

    // 4. Mention activities inside tx
    let mut mention_activities: Vec<Activity> = Vec::new();
    if let Some(team_id) = team_id_opt {
        let member_ids = ChannelRepository::new(&state.db)
            .get_member_ids_by_user_ids_in_tx(&mut tx, channel_id, &mention_user_ids)
            .await
            .unwrap_or_default();
        for mentioned_user_id in member_ids {
            let activity = activity::create_activity_in_tx(
                &mut tx,
                mentioned_user_id,
                ActivityType::Mention,
                user_id,
                channel_id,
                team_id,
                post.id,
                root_post_id,
                Some(input.message.clone()),
                None,
            )
            .await?;
            mention_activities.push(activity);
        }
    }

    // 5. DM membership repair inside tx
    let mut dm_added_users: Vec<Uuid> = Vec::new();
    if let Some((u1, u2)) = dm_users {
        for target_user_id in [u1, u2] {
            if let Ok(added) = ChannelRepository::new(&state.db)
                .ensure_membership_in_tx(&mut tx, channel_id, target_user_id)
                .await
            {
                if added.is_some() {
                    dm_added_users.push(target_user_id);
                }
            }
        }
    }

    // 6. Author's read position inside tx
    crate::services::unreads::update_author_channel_read_in_tx(
        &mut tx, channel_id, user_id, post.seq,
    )
    .await?;

    // 7. Integration outbox (transactional): if this channel is bridged to a
    // Buzz channel, enqueue the outbound event in the same transaction so
    // the message and the delivery intent commit (or roll back) atomically.
    // A single boolean check when the integration is disabled.
    //
    // The integration is OPTIONAL and isolated: a failure to enqueue must
    // never fail or roll back the RustChat post itself. Because any error in
    // Postgres aborts the enclosing transaction, we guard the enqueue with a
    // SAVEPOINT and, on failure, roll back only the enqueue's work — leaving
    // the outer post transaction valid. The message is still created in
    // RustChat; only the outbound bridge intent for that message is dropped,
    // with an operator-visible warning.
    if state.config.integrations.buzz.enabled {
        let _ = sqlx::query("SAVEPOINT rustchat_buzz_enqueue")
            .execute(&mut *tx)
            .await;
        match crate::integrations::buzz::dispatcher::enqueue_message_created_in_tx(
            &mut tx,
            channel_id,
            post.id,
            post.root_post_id,
            &buzz_author_label,
            &input.message,
        )
        .await
        {
            Ok(()) => {
                let _ = sqlx::query("RELEASE SAVEPOINT rustchat_buzz_enqueue")
                    .execute(&mut *tx)
                    .await;
            }
            Err(e) => {
                tracing::warn!(
                    post_id = %post.id,
                    error = %e,
                    "Buzz integration enqueue failed; RustChat message created without a bridge intent"
                );
                let _ = sqlx::query("ROLLBACK TO SAVEPOINT rustchat_buzz_enqueue")
                    .execute(&mut *tx)
                    .await;
                let _ = sqlx::query("RELEASE SAVEPOINT rustchat_buzz_enqueue")
                    .execute(&mut *tx)
                    .await;
            }
        }
    }

    // Commit
    tx.commit().await?;
    // ========================================================================
    // POST-COMMIT: best-effort external effects only.
    // ========================================================================

    let mut response =
        build_post_response(state, post, user_id, client_msg_id.map(|s| s.to_string())).await?;
    response.props = serde_json::Value::Object(props);

    // Broadcast post over WS
    broadcast_new_post(state, channel_id, &response, root_post_id).await;

    // Broadcast reply activities over WS (full ActivityResponse shape)
    for activity in &reply_activities {
        activity::broadcast_activity(state, activity).await;
    }

    // Broadcast mention activities over WS (full ActivityResponse shape)
    for activity in &mention_activities {
        activity::broadcast_activity(state, activity).await;
    }

    // Automation (best-effort)
    run_post_automation(state, channel_id, user_id, &response, root_post_id).await;

    // Agent triggers (best-effort)
    if let Some(runtime) = state.agent_runtime.clone() {
        let post_clone = response.clone();
        let channel_id_clone = channel_id;
        tokio::spawn(async move {
            if let Err(e) = runtime
                .handle_post_created(&post_clone, channel_id_clone)
                .await
            {
                tracing::error!(error = %e, "Agent runtime failed");
            }
        });
    }

    // DM membership WS broadcast
    if !dm_added_users.is_empty() {
        if let Ok(Some(chan)) = ChannelRepository::new(&state.db)
            .get_by_id_optional(channel_id)
            .await
        {
            for target_user_id in dm_added_users {
                let event =
                    WsEnvelope::event(EventType::ChannelCreated, chan.clone(), Some(channel_id))
                        .with_broadcast(WsBroadcast {
                            user_id: Some(target_user_id),
                            channel_id: None,
                            team_id: None,
                            exclude_user_id: None,
                            user_ids: None,
                        });
                state.ws_hub.broadcast(event).await;
            }
        }
    }

    // Redis unread + WS unread broadcast
    let members = ChannelRepository::new(&state.db)
        .get_all_member_ids(channel_id)
        .await
        .unwrap_or_default();
    if let Some(team_id) = team_id_opt {
        if let Err(err) = crate::services::unreads::increment_unreads_external(
            state,
            channel_id,
            user_id,
            response.seq,
            team_id,
            members,
            &input.message,
        )
        .await
        {
            tracing::warn!(
                channel_id = %channel_id,
                error = %err,
                "Failed to increment unread counts for new post"
            );
        }
    }

    // Push notifications
    let username_for_push = response.username.clone().unwrap_or_default();
    send_push_notifications(
        state,
        channel_id,
        user_id,
        response.id,
        &response,
        &mentions,
        username_for_push,
    )
    .await;

    // Notification emails (best-effort; the post is already committed).
    let sender_name = response.username.clone().unwrap_or_default();
    enqueue_post_notification_emails(
        state,
        channel_id,
        user_id,
        &sender_name,
        response.id,
        &response.message,
        &mentions,
    )
    .await;

    Ok(response)
}

fn truncate_preview(message: &str, max_chars: usize) -> String {
    let mut chars = message.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

async fn ensure_permission(state: &AppState, user_id: Uuid, permission: &str) -> ApiResult<()> {
    let role = UserRepository::new(&state.db)
        .get_role_by_id(user_id)
        .await?;

    let allowed = UserRepository::new(&state.db)
        .has_permission(&role, permission)
        .await?;

    if !allowed {
        return Err(AppError::InsufficientPermissions);
    }

    Ok(())
}

async fn check_playbook_triggers(
    state: &AppState,
    channel_id: Uuid,
    message: &str,
) -> ApiResult<()> {
    // 1. Get team_id
    let channel_info = ChannelRepository::new(&state.db)
        .get_team_id(channel_id)
        .await?;

    if let Some(chan) = channel_info {
        // 2. Fetch playbooks with triggers
        let playbooks = PlaybookRepository::new(&state.db)
            .get_playbooks_with_triggers(chan)
            .await?;

        // 3. Find bot user (optional)
        let bot_user = UserRepository::new(&state.db).get_bot_user_id().await?;

        let lower_message = message.to_lowercase();

        for playbook in playbooks {
            if let Some(triggers) = &playbook.keyword_triggers {
                for trigger in triggers {
                    if !trigger.is_empty() && lower_message.contains(&trigger.to_lowercase()) {
                        // Match found
                        let system_msg = format!(
                            "**Playbook Trigger**: Keyword '{}' detected.\n[Start Run for {}](/playbooks/{}/start)",
                            trigger, playbook.name, playbook.id
                        );

                        // Insert post
                        let _ = PostRepository::new(state.db.clone())
                            .insert_post_no_returning(
                                channel_id,
                                bot_user.unwrap_or_else(Uuid::nil),
                                &system_msg,
                                serde_json::json!({
                                    "type": "system_playbook_trigger",
                                    "override_username": "Playbook Bot",
                                    "playbook_id": playbook.id
                                }),
                            )
                            .await
                            .ok();

                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        contains_broadcast_mention, effective_push_level, select_push_recipients, should_send_push,
        truncate_preview,
    };
    use crate::repositories::MemberPushPrefs;
    use uuid::Uuid;

    fn prefs(user_id: Uuid, channel_push: &str, user_profile_push: &str) -> MemberPushPrefs {
        prefs_with(user_id, channel_push, "", user_profile_push, None)
    }

    fn prefs_with(
        user_id: Uuid,
        channel_push: &str,
        mark_unread: &str,
        user_profile_push: &str,
        user_pref_push: Option<&str>,
    ) -> MemberPushPrefs {
        MemberPushPrefs {
            user_id,
            channel_push: channel_push.to_string(),
            mark_unread: mark_unread.to_string(),
            user_profile_push: user_profile_push.to_string(),
            user_pref_push: user_pref_push.map(str::to_string),
        }
    }

    #[test]
    fn truncate_preview_keeps_valid_utf8_boundaries() {
        let input = "🙂".repeat(101);
        let truncated = truncate_preview(&input, 100);

        assert_eq!(truncated, format!("{}...", "🙂".repeat(100)));
    }

    #[test]
    fn effective_push_level_prefers_channel_then_profile_then_web_settings() {
        // Channel value wins when set and not `default`.
        assert_eq!(effective_push_level("all", "none", Some("none")), "all");
        assert_eq!(effective_push_level("none", "all", Some("all")), "none");
        assert_eq!(
            effective_push_level("mention", "all", Some("all")),
            "mention"
        );

        // `default`/empty fall through to the v4 profile store.
        assert_eq!(effective_push_level("default", "all", Some("none")), "all");
        assert_eq!(effective_push_level("", "none", Some("all")), "none");

        // Empty profile falls through to the web notification setting.
        assert_eq!(effective_push_level("default", "", Some("all")), "all");
        assert_eq!(effective_push_level("", "", Some("mentions")), "mention");
        assert_eq!(effective_push_level("", "", Some("mention")), "mention");
        assert_eq!(effective_push_level("", "", Some("none")), "none");

        // No store is set: Mattermost's `mention` fallback.
        assert_eq!(effective_push_level("", "", None), "mention");
        assert_eq!(effective_push_level("default", "", Some("")), "mention");

        // Case-insensitive and whitespace tolerant.
        assert_eq!(effective_push_level(" ALL ", "", None), "all");
        assert_eq!(effective_push_level("", "", Some(" NONE ")), "none");
        assert_eq!(effective_push_level("", "MeNtIoNs", None), "mention");
    }

    #[test]
    fn should_send_push_covers_preference_matrix() {
        // (channel_level, user_profile_level, is_dm, is_mention, expected)
        let cases = [
            // DM / group DM: any level except `none` pushes, including `mention`.
            ("all", "mention", true, false, true),
            ("mention", "mention", true, false, true),
            ("none", "all", true, true, false),
            ("default", "all", true, false, true),
            ("default", "mention", true, false, true),
            ("default", "none", true, false, false),
            // Mentions: `all` and `mention` push, `none` never does.
            ("all", "none", false, true, true),
            ("mention", "none", false, true, true),
            ("none", "all", false, true, false),
            ("default", "all", false, true, true),
            ("default", "mention", false, true, true),
            ("default", "none", false, true, false),
            // Ordinary channel messages: only `all` pushes.
            ("all", "mention", false, false, true),
            ("mention", "all", false, false, false),
            ("none", "all", false, false, false),
            ("default", "all", false, false, true),
            ("default", "mention", false, false, false),
            // Absent/unknown values normalise to `mention`.
            ("", "", false, true, true),
            ("", "", false, false, false),
            ("bogus", "bogus", false, true, true),
            ("bogus", "bogus", false, false, false),
            ("default", "bogus", false, true, true),
            ("ALL", "", false, false, true),
        ];

        for (channel, user, is_dm, is_mention, expected) in cases {
            assert_eq!(
                should_send_push(channel, "", user, None, is_dm, is_mention),
                expected,
                "channel={channel:?} user={user:?} is_dm={is_dm} is_mention={is_mention}"
            );
        }
    }

    #[test]
    fn web_notification_settings_apply_when_other_stores_are_unset() {
        let cases = [
            (Some("all"), true, false, true),
            (Some("all"), false, false, true),
            (Some("mentions"), false, true, true),
            (Some("mentions"), false, false, false),
            (Some("mention"), true, false, true),
            (Some("none"), true, true, false),
            (None, false, true, true),
            (Some(""), false, false, false),
        ];

        for (web, is_dm, is_mention, expected) in cases {
            assert_eq!(
                should_send_push("", "", "", web, is_dm, is_mention),
                expected,
                "web={web:?} is_dm={is_dm} is_mention={is_mention}"
            );
        }
    }

    #[test]
    fn legacy_mark_unread_mute_suppresses_pushes_but_unmute_does_not() {
        // Web/who mute writes mark_unread=mention without push:none.
        assert!(!should_send_push(
            "default",
            "mention",
            "all",
            Some("all"),
            false,
            true
        ));
        assert!(!should_send_push("", "mention", "", None, true, true));

        // Even an explicit channel/user push level cannot override the mute.
        assert!(!should_send_push(
            "all",
            "mention",
            "all",
            Some("all"),
            false,
            true
        ));

        // Unmute writes mark_unread=all; it must not silence the member.
        assert!(should_send_push("default", "all", "all", None, false, true));
        assert!(should_send_push(
            "default", "all", "mention", None, false, true
        ));
        assert!(!should_send_push(
            "default", "all", "mention", None, false, false
        ));
    }

    #[test]
    fn broadcast_mentions_are_detected_case_insensitively() {
        for mention in ["all", "ALL", "channel", "Channel", "here", "HERE"] {
            assert!(
                contains_broadcast_mention(&[mention.to_string()]),
                "{mention} should be a broadcast mention"
            );
        }

        assert!(contains_broadcast_mention(&[
            "alice".to_string(),
            "channel".to_string()
        ]));
        assert!(!contains_broadcast_mention(&[
            "alice".to_string(),
            "bob".to_string()
        ]));
        assert!(!contains_broadcast_mention(&[]));
    }

    #[test]
    fn select_push_recipients_applies_prefs_and_excludes_sender() {
        let sender = Uuid::new_v4();
        let all_member = Uuid::new_v4();
        let mention_member = Uuid::new_v4();
        let muted_member = Uuid::new_v4();
        let default_all_member = Uuid::new_v4();
        let non_member = Uuid::new_v4();

        let candidates = vec![
            sender,
            all_member,
            mention_member,
            muted_member,
            default_all_member,
            non_member,
        ];
        // `non_member` deliberately has no preference row (not a member).
        let preferences = vec![
            prefs(sender, "all", "all"),
            prefs(all_member, "all", "mention"),
            prefs(mention_member, "mention", "all"),
            prefs(muted_member, "none", "all"),
            prefs(default_all_member, "default", "all"),
        ];

        // Ordinary message: only members at `all`, sender/muted/mention-level excluded.
        assert_eq!(
            select_push_recipients(&candidates, &preferences, false, &[], sender),
            vec![all_member, default_all_member]
        );

        // Mention: `all` and `mention` members, but never muted or the sender.
        assert_eq!(
            select_push_recipients(
                &candidates,
                &preferences,
                false,
                &[all_member, mention_member, muted_member],
                sender
            ),
            vec![all_member, mention_member, default_all_member]
        );

        // DM: everyone who has not muted, regardless of mention level.
        assert_eq!(
            select_push_recipients(&candidates, &preferences, true, &[], sender),
            vec![all_member, mention_member, default_all_member]
        );
    }

    #[test]
    fn select_push_recipients_mention_and_all_matrix_for_regular_channels() {
        let sender = Uuid::new_v4();
        let mentioned_mention = Uuid::new_v4(); // mentioned, effective `mention`
        let mentioned_none = Uuid::new_v4(); // mentioned but muted
        let nonmentioned_all = Uuid::new_v4(); // not mentioned, effective `all`
        let nonmentioned_mention = Uuid::new_v4(); // not mentioned, `mention`

        let candidates = vec![
            sender,
            mentioned_mention,
            mentioned_none,
            nonmentioned_all,
            nonmentioned_mention,
        ];
        let preferences = vec![
            prefs(sender, "all", "all"),
            prefs(mentioned_mention, "mention", "all"),
            prefs(mentioned_none, "none", "all"),
            prefs(nonmentioned_all, "all", "mention"),
            prefs(nonmentioned_mention, "mention", "all"),
        ];

        // Mention message: mentioned `mention` members and non-mentioned `all`
        // members both push; muted mentioned members and non-mentioned
        // `mention` members do not.
        assert_eq!(
            select_push_recipients(
                &candidates,
                &preferences,
                false,
                &[mentioned_mention, mentioned_none],
                sender
            ),
            vec![mentioned_mention, nonmentioned_all]
        );

        // Ordinary message: only `all` members push, even if somebody else was
        // mentioned in the message.
        assert_eq!(
            select_push_recipients(&candidates, &preferences, false, &[], sender),
            vec![nonmentioned_all]
        );
    }

    #[test]
    fn broadcast_mentions_reach_mention_level_members() {
        let sender = Uuid::new_v4();
        let mention_member = Uuid::new_v4();
        let all_member = Uuid::new_v4();
        let legacy_muted_member = Uuid::new_v4();

        let candidates = vec![sender, mention_member, all_member, legacy_muted_member];
        let preferences = vec![
            prefs(sender, "all", "all"),
            prefs(mention_member, "mention", "all"),
            prefs(all_member, "all", "all"),
            prefs_with(legacy_muted_member, "", "mention", "all", None),
        ];

        // `@all`/`@channel`/`@here` expands to every candidate, so `mention`
        // members are treated as mentioned. Legacy mute still wins.
        assert_eq!(
            select_push_recipients(&candidates, &preferences, false, &candidates, sender),
            vec![mention_member, all_member]
        );
    }

    #[test]
    fn select_push_recipients_uses_web_notification_preferences() {
        let sender = Uuid::new_v4();
        let web_all = Uuid::new_v4();
        let web_mentions = Uuid::new_v4();
        let web_none = Uuid::new_v4();

        let candidates = vec![web_all, web_mentions, web_none];
        let preferences = vec![
            prefs_with(web_all, "", "", "", Some("all")),
            prefs_with(web_mentions, "", "", "", Some("mentions")),
            prefs_with(web_none, "", "", "", Some("none")),
        ];

        // Ordinary channel message: only web `all` receives.
        assert_eq!(
            select_push_recipients(&candidates, &preferences, false, &[], sender),
            vec![web_all]
        );

        // Mention: web `all` and `mentions` receive; `none` never does.
        assert_eq!(
            select_push_recipients(
                &candidates,
                &preferences,
                false,
                &[web_all, web_mentions],
                sender
            ),
            vec![web_all, web_mentions]
        );
    }

    #[test]
    fn select_push_recipients_deduplicates_candidates() {
        let sender = Uuid::new_v4();
        let member = Uuid::new_v4();
        let preferences = vec![prefs(member, "all", "all")];

        assert_eq!(
            select_push_recipients(&[member, member, member], &preferences, false, &[], sender),
            vec![member]
        );
    }
}
