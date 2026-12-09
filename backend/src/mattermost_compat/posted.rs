//! Resolve the identity fields Mattermost clients expect on a `posted` event.
//!
//! The websocket envelope mapper runs once per connected recipient, so the
//! channel and author must be resolved upstream, once per post, and carried in
//! the envelope. These helpers do that resolution.

use sqlx::PgPool;
use uuid::Uuid;

use super::{
    id::parse_mm_or_uuid,
    models::{Channel, Post, PostedData},
};
use crate::models::channel::Channel as InternalChannel;
use crate::repositories::{ChannelRepository, UserRepository};

/// Mattermost channel identity for a `posted` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelIdentity {
    pub display_name: String,
    pub name: String,
    pub channel_type: String,
    pub team_id: String,
}

/// Build channel identity from a stored channel.
///
/// Direct and group messages have no team, so their `team_id` is deliberately
/// empty rather than the internal placeholder team stored on the row.
pub fn channel_identity(channel: InternalChannel) -> ChannelIdentity {
    let mm_channel: Channel = channel.into();
    let team_id = match mm_channel.channel_type.as_str() {
        "D" | "G" => String::new(),
        _ => mm_channel.team_id,
    };

    ChannelIdentity {
        display_name: mm_channel.display_name,
        name: mm_channel.name,
        channel_type: mm_channel.channel_type,
        team_id,
    }
}

/// Resolve the complete `posted` payload for a post.
///
/// The channel is loaded once and the author is only looked up when the caller
/// could not already supply a username. Missing records produce empty identity
/// fields instead of fabricated placeholders.
pub async fn build_posted_data(
    db: &PgPool,
    channel_id: Uuid,
    post: Post,
    sender_name: Option<String>,
) -> PostedData {
    let identity = match ChannelRepository::new(db)
        .get_by_id_optional(channel_id)
        .await
    {
        Ok(Some(channel)) => channel_identity(channel),
        Ok(None) => ChannelIdentity::empty(),
        Err(error) => {
            crate::telemetry::metrics::POSTED_IDENTITY_LOOKUP_FAILURES_TOTAL
                .with_label_values(&["channel"])
                .inc();
            tracing::warn!(
                post_id = %post.id,
                channel_id = %channel_id,
                error = %error,
                "failed to resolve posted channel identity; event will carry empty channel fields"
            );
            ChannelIdentity::empty()
        }
    };

    let sender_name = match sender_name.filter(|name| !name.trim().is_empty()) {
        Some(name) => name,
        None => resolve_username(db, &post.id, &post.user_id).await,
    };

    PostedData {
        post,
        channel_display_name: identity.display_name,
        channel_name: identity.name,
        channel_type: identity.channel_type,
        sender_name,
        team_id: identity.team_id,
    }
}

impl ChannelIdentity {
    fn empty() -> Self {
        Self {
            display_name: String::new(),
            name: String::new(),
            channel_type: String::new(),
            team_id: String::new(),
        }
    }
}

async fn resolve_username(db: &PgPool, post_id: &str, encoded_user_id: &str) -> String {
    let Some(user_id) = parse_mm_or_uuid(encoded_user_id) else {
        return String::new();
    };

    match UserRepository::new(db).get_username(user_id).await {
        Ok(Some(username)) => username,
        Ok(None) => String::new(),
        Err(error) => {
            crate::telemetry::metrics::POSTED_IDENTITY_LOOKUP_FAILURES_TOTAL
                .with_label_values(&["author"])
                .inc();
            tracing::warn!(
                post_id = %post_id,
                user_id = %user_id,
                error = %error,
                "failed to resolve posted sender name; event will carry an empty sender name"
            );
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{channel_identity, ChannelIdentity};
    use crate::models::channel::{Channel, ChannelType};
    use chrono::Utc;
    use uuid::Uuid;

    fn channel(channel_type: ChannelType, name: &str, team_id: Uuid) -> Channel {
        Channel {
            id: Uuid::new_v4(),
            team_id,
            channel_type,
            name: name.to_string(),
            display_name: Some(format!("{name} display")),
            purpose: None,
            header: None,
            is_archived: false,
            creator_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            deleted_at: None,
        }
    }

    #[test]
    fn channel_identity_matches_mattermost_types_and_team_rules() {
        let team_id = Uuid::new_v4();
        let cases = [
            ("public", ChannelType::Public, "O", true),
            ("private", ChannelType::Private, "P", true),
            ("direct", ChannelType::Direct, "D", false),
            ("group", ChannelType::Group, "G", false),
        ];

        for (label, channel_type, expected_type, has_team) in cases {
            let identity: ChannelIdentity = channel_identity(channel(channel_type, label, team_id));
            assert_eq!(identity.channel_type, expected_type, "{label} type");
            assert_eq!(identity.name, label, "{label} name");
            assert_eq!(
                identity.display_name,
                format!("{label} display"),
                "{label} display name"
            );
            if has_team {
                assert_eq!(
                    identity.team_id,
                    crate::mattermost_compat::id::encode_mm_id(team_id),
                    "{label} team id"
                );
            } else {
                assert!(
                    identity.team_id.is_empty(),
                    "{label} must not advertise a team"
                );
            }
        }
    }
}
