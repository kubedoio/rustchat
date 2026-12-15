//! Token-free API projections for the v1 integration list endpoints.
//!
//! Listing incoming or outgoing webhooks and slash commands is available to any
//! member of the team, so these responses must not carry the execution token:
//! knowing it is enough to post as the webhook or to invoke the command. The
//! token stays in the create response and in the owner/full-admin-gated item
//! `GET`.
//!
//! The projections live here rather than beside the handlers so
//! `api::integrations` does not grow past its RI-C05 module-growth budget. Each
//! struct mirrors its model field for field except `token`; `From<&Model>` is
//! the only construction path, so a renamed or retyped model field fails to
//! compile.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::models::{IncomingWebhook, OutgoingWebhook, SlashCommand};

/// Token-free projection of [`IncomingWebhook`] for list responses.
///
/// Any team member may list the team's hooks, so the execution token must not
/// be disclosed here: knowing it is enough to post as the webhook. The
/// owner/admin-gated `GET` still returns the full model.
#[derive(Debug, Clone, serde::Serialize)]
pub struct IncomingWebhookListItem {
    pub id: Uuid,
    pub team_id: Uuid,
    pub channel_id: Uuid,
    pub creator_id: Uuid,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<&IncomingWebhook> for IncomingWebhookListItem {
    fn from(webhook: &IncomingWebhook) -> Self {
        Self {
            id: webhook.id,
            team_id: webhook.team_id,
            channel_id: webhook.channel_id,
            creator_id: webhook.creator_id,
            display_name: webhook.display_name.clone(),
            description: webhook.description.clone(),
            is_active: webhook.is_active,
            created_at: webhook.created_at,
            updated_at: webhook.updated_at,
        }
    }
}

/// Token-free projection of [`OutgoingWebhook`] for list responses.
///
/// Same rationale as [`IncomingWebhookListItem`]: listing is available to any
/// team member, and the token is the credential the callback receiver uses to
/// authenticate RustChat.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OutgoingWebhookListItem {
    pub id: Uuid,
    pub team_id: Uuid,
    pub channel_id: Option<Uuid>,
    pub creator_id: Uuid,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub trigger_words: Vec<String>,
    pub trigger_when: String,
    pub callback_urls: Vec<String>,
    pub content_type: Option<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<&OutgoingWebhook> for OutgoingWebhookListItem {
    fn from(webhook: &OutgoingWebhook) -> Self {
        Self {
            id: webhook.id,
            team_id: webhook.team_id,
            channel_id: webhook.channel_id,
            creator_id: webhook.creator_id,
            display_name: webhook.display_name.clone(),
            description: webhook.description.clone(),
            trigger_words: webhook.trigger_words.clone(),
            trigger_when: webhook.trigger_when.clone(),
            callback_urls: webhook.callback_urls.clone(),
            content_type: webhook.content_type.clone(),
            is_active: webhook.is_active,
            created_at: webhook.created_at,
            updated_at: webhook.updated_at,
        }
    }
}

/// Token-free projection of [`SlashCommand`] for list responses.
///
/// Any team member may list the team's slash commands, so the execution token
/// must not be disclosed here: knowing it is enough to invoke the command. The
/// creator keeps the token from `create` and the owner/admin-gated `GET`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SlashCommandListItem {
    pub id: Uuid,
    pub team_id: Uuid,
    pub creator_id: Uuid,
    pub trigger: String,
    pub url: String,
    pub method: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub hint: Option<String>,
    pub icon_url: Option<String>,
    pub is_active: bool,
    pub auto_complete: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<&SlashCommand> for SlashCommandListItem {
    fn from(command: &SlashCommand) -> Self {
        Self {
            id: command.id,
            team_id: command.team_id,
            creator_id: command.creator_id,
            trigger: command.trigger.clone(),
            url: command.url.clone(),
            method: command.method.clone(),
            display_name: command.display_name.clone(),
            description: command.description.clone(),
            hint: command.hint.clone(),
            icon_url: command.icon_url.clone(),
            is_active: command.is_active,
            auto_complete: command.auto_complete,
            created_at: command.created_at,
            updated_at: command.updated_at,
        }
    }
}
