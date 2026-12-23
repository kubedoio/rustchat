//! Agent runtime service
//!
//! Triggers agent responses when AI agents are mentioned in posts.

use std::sync::Arc;
use std::time::Instant;

use dashmap::DashMap;
use futures_util::StreamExt;
use regex::Regex;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::models as mm;
use crate::models::{EntityType, PostResponse};
use crate::realtime::{EventType, WsBroadcast, WsEnvelope, WsHub};
use crate::repositories::agent_usage_repository::AgentUsageRepository;
use crate::repositories::{AgentRepository, PostRepository, UserRepository};
use crate::services::agent_memory::AgentMemoryService;
use crate::services::agent_rate_limiter::{AgentRateLimiter, RateLimitResult};
use crate::services::knowledge::embedder::OpenAiEmbedder;
use crate::services::knowledge::vector_store::PgVectorStore;
use crate::services::llm::{ChatMessage, CompletionRequest, LlmError, ProviderRegistry};
use crate::services::tools::executor::ToolExecutor;
use crate::services::tools::registry::ToolRegistry;

pub struct AgentRuntime {
    db: sqlx::PgPool,
    ws_hub: Arc<WsHub>,
    provider_registry: Arc<ProviderRegistry>,
    embedder: Option<Arc<OpenAiEmbedder>>,
    vector_store: Option<Arc<PgVectorStore>>,
    tool_registry: Option<Arc<ToolRegistry>>,
    rate_limiter: Arc<AgentRateLimiter>,
    semaphores: DashMap<Uuid, Arc<Semaphore>>,
    /// Per-(agent, triggering user) trigger windows: a single user must not
    /// be able to burn an agent's entire rate budget (and LLM spend) by
    /// spamming mentions while other users are starved.
    trigger_windows: DashMap<(Uuid, Uuid), (std::time::Instant, u32)>,
}

/// Maximum agent triggers a single user may cause per agent per minute.
const MAX_TRIGGERS_PER_USER_PER_MINUTE: u32 = 6;
/// Window for the per-user trigger limit.
const TRIGGER_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
/// Prune the trigger-window index once it grows past this many entries.
const TRIGGER_INDEX_PRUNE_THRESHOLD: usize = 10_000;

impl AgentRuntime {
    pub fn new(
        db: sqlx::PgPool,
        ws_hub: Arc<WsHub>,
        provider_registry: Arc<ProviderRegistry>,
        embedder: Option<Arc<OpenAiEmbedder>>,
        vector_store: Option<Arc<PgVectorStore>>,
        tool_registry: Option<Arc<ToolRegistry>>,
    ) -> Self {
        let rate_limiter = Arc::new(AgentRateLimiter::new(10, 100_000));
        Self {
            db,
            ws_hub,
            provider_registry,
            embedder,
            vector_store,
            tool_registry,
            rate_limiter,
            semaphores: DashMap::new(),
            trigger_windows: DashMap::new(),
        }
    }

    #[tracing::instrument(skip(self, post), fields(post_id = %post.id, channel_id = %channel_id))]
    pub async fn handle_post_created(
        &self,
        post: &PostResponse,
        channel_id: Uuid,
    ) -> ApiResult<()> {
        let agent_repo = AgentRepository::new(&self.db);
        let mut triggers: std::collections::HashMap<Uuid, AgentTriggerType> =
            std::collections::HashMap::new();

        // 1. Respond to mentions
        let mentions = parse_mentions(&post.message);
        if !mentions.is_empty() {
            let user_repo = UserRepository::new(&self.db);
            let users = user_repo
                .get_by_usernames(&mentions, None)
                .await
                .map_err(AppError::Database)?;

            for u in users.into_iter().filter(|u| {
                u.entity_type == EntityType::Agent && u.is_active && u.deleted_at.is_none()
            }) {
                triggers.insert(u.id, AgentTriggerType::Mention);
            }
        }

        // 2. Respond to all messages (agents with respond_to_all in this channel)
        let channel_agents = agent_repo
            .list_channel_agents(channel_id)
            .await
            .map_err(AppError::Database)?;
        for config in channel_agents {
            let caps: crate::models::agent::AgentCapabilities =
                serde_json::from_value(config.capabilities).unwrap_or_default();
            if caps.respond_to_all {
                triggers
                    .entry(config.user_id)
                    .or_insert(AgentTriggerType::RespondToAll);
            }
        }

        if triggers.is_empty() {
            return Ok(());
        }

        // Loop guard: an agent-authored post must not auto-trigger other
        // agents — two respond_to_all agents in one channel would otherwise
        // ping-pong forever, flooding the channel and burning tokens.
        // Explicit mentions still work (mentioning an agent is an explicit
        // instruction, even when the author is another agent).
        if triggers
            .values()
            .any(|t| matches!(t, AgentTriggerType::RespondToAll))
        {
            let author = UserRepository::new(&self.db)
                .get_by_id(post.user_id)
                .await
                .map_err(AppError::Database)?;
            if author
                .map(|u| u.entity_type == EntityType::Agent)
                .unwrap_or(false)
            {
                tracing::debug!(
                    author_id = %post.user_id,
                    "Suppressing respond_to_all triggers for agent-authored post (loop guard)"
                );
                triggers.retain(|_, t| matches!(t, AgentTriggerType::Mention));
                if triggers.is_empty() {
                    return Ok(());
                }
            }
        }

        for (agent_user_id, trigger_type) in triggers {
            // Prevent agent from triggering itself (infinite loop)
            if post.user_id == agent_user_id {
                tracing::debug!(agent_id = %agent_user_id, "Skipping self-triggered agent response");
                continue;
            }

            // Per-triggering-user limit: one user spamming @agent must not
            // consume the agent's whole budget while other users are starved.
            if !self.allow_trigger(agent_user_id, post.user_id) {
                tracing::warn!(
                    agent_id = %agent_user_id,
                    user_id = %post.user_id,
                    limit = MAX_TRIGGERS_PER_USER_PER_MINUTE,
                    "Agent trigger throttled per user"
                );
                continue;
            }

            // Check channel settings
            let settings = agent_repo
                .get_channel_settings(agent_user_id, channel_id)
                .await
                .map_err(AppError::Database)?;

            let is_active_in_channel = match &settings {
                Some(s) => s.is_active,
                None => false,
            };

            if !is_active_in_channel {
                continue;
            }

            // Check rate limits
            match self.rate_limiter.check_request(agent_user_id) {
                RateLimitResult::Allowed => {}
                RateLimitResult::Throttled { retry_after_secs } => {
                    tracing::warn!(
                        agent_id = %agent_user_id,
                        retry_after = retry_after_secs,
                        "Agent rate limited (requests)"
                    );
                    continue;
                }
            }

            match self.rate_limiter.check_tokens(agent_user_id) {
                RateLimitResult::Allowed => {}
                RateLimitResult::Throttled { retry_after_secs } => {
                    tracing::warn!(
                        agent_id = %agent_user_id,
                        retry_after = retry_after_secs,
                        "Agent rate limited (tokens)"
                    );
                    continue;
                }
            }

            // Get or create per-agent semaphore
            let semaphore = self
                .semaphores
                .entry(agent_user_id)
                .or_insert_with(|| Arc::new(Semaphore::new(1)))
                .clone();

            let db = self.db.clone();
            let ws_hub = self.ws_hub.clone();
            let provider_registry = self.provider_registry.clone();
            let embedder = self.embedder.clone();
            let vector_store = self.vector_store.clone();
            let tool_registry = self.tool_registry.clone();
            let rate_limiter = self.rate_limiter.clone();
            let post_clone = post.clone();

            tokio::spawn(async move {
                let _permit = match semaphore.acquire().await {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::error!(
                            error = %e,
                            agent_id = %agent_user_id,
                            "Agent semaphore closed"
                        );
                        return;
                    }
                };

                if let Err(e) = run_agent_response(
                    db,
                    ws_hub,
                    provider_registry,
                    embedder,
                    vector_store,
                    tool_registry,
                    rate_limiter,
                    agent_user_id,
                    channel_id,
                    &post_clone,
                    trigger_type,
                )
                .await
                {
                    tracing::error!(
                        error = %e,
                        agent_id = %agent_user_id,
                        "Agent response failed"
                    );
                }
            });
        }

        Ok(())
    }

    /// Check and consume one trigger from the per-(agent, user) window.
    fn allow_trigger(&self, agent_user_id: Uuid, user_id: Uuid) -> bool {
        // Opportunistic prune so the index cannot grow without bound.
        if self.trigger_windows.len() > TRIGGER_INDEX_PRUNE_THRESHOLD {
            self.trigger_windows
                .retain(|_, (window_start, _)| window_start.elapsed() < TRIGGER_WINDOW);
        }

        let mut entry = self
            .trigger_windows
            .entry((agent_user_id, user_id))
            .or_insert((std::time::Instant::now(), 0));
        let (window_start, count) = *entry;
        if window_start.elapsed() >= TRIGGER_WINDOW {
            *entry = (std::time::Instant::now(), 1);
            true
        } else if count < MAX_TRIGGERS_PER_USER_PER_MINUTE {
            entry.1 += 1;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum AgentTriggerType {
    Mention,
    RespondToAll,
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_response(
    db: sqlx::PgPool,
    ws_hub: Arc<WsHub>,
    provider_registry: Arc<ProviderRegistry>,
    embedder: Option<Arc<OpenAiEmbedder>>,
    vector_store: Option<Arc<PgVectorStore>>,
    tool_registry: Option<Arc<ToolRegistry>>,
    rate_limiter: Arc<AgentRateLimiter>,
    agent_user_id: Uuid,
    channel_id: Uuid,
    trigger_post: &PostResponse,
    trigger_type: AgentTriggerType,
) -> ApiResult<()> {
    let result = async {
        let agent_repo = AgentRepository::new(&db);

        // Fetch agent config
        let config = agent_repo
            .get_config_by_user_id(agent_user_id)
            .await
            .map_err(AppError::Database)?
            .ok_or_else(|| AppError::NotFound("Agent config not found".to_string()))?;

        if !config.is_active {
            return Ok(());
        }

        let capabilities: crate::models::agent::AgentCapabilities =
            serde_json::from_value(config.capabilities.clone()).unwrap_or_default();

        // Honor the trigger-type-specific capability
        match trigger_type {
            AgentTriggerType::Mention if !capabilities.respond_to_mentions => return Ok(()),
            AgentTriggerType::RespondToAll if !capabilities.respond_to_all => return Ok(()),
            _ => {}
        }

        // Build context
        let memory_service = AgentMemoryService::new(db.clone());
        let memory_service =
            if let (Some(embedder), Some(vector_store)) = (&embedder, &vector_store) {
                memory_service.with_rag(embedder.clone(), vector_store.clone())
            } else {
                memory_service
            };

        let max_messages = config.max_context_messages;
        let use_rag = config.rag_enabled && capabilities.use_rag;
        let query = &trigger_post.message;
        let mut messages = memory_service
            .build_context(agent_user_id, channel_id, max_messages, use_rag, query)
            .await?;

        // Add the trigger post as the last user message (if not already present)
        let trigger_already_last = messages
            .last()
            .map(|m| {
                m.role == crate::services::llm::MessageRole::User
                    && m.content.contains(&trigger_post.message)
            })
            .unwrap_or(false);

        if !trigger_already_last {
            let trigger_content = format!(
                "{}: {}",
                trigger_post.username.as_deref().unwrap_or("unknown"),
                trigger_post.message
            );
            messages.push(ChatMessage::user(
                trigger_content,
                trigger_post.username.clone(),
            ));
        }

        // Estimate input tokens before messages are consumed
        let tokens_input = estimate_tokens(&messages) as i32;

        // Call LLM
        let start_time = Instant::now();
        let provider = provider_registry
            .get(&config.provider)
            .map_err(|e| AppError::ExternalService(e.to_string()))?;

        let request = CompletionRequest {
            system_prompt: config.system_prompt.clone(),
            messages,
            model: config.model.clone(),
            temperature: config.temperature,
            max_tokens: config.max_output_tokens as u32,
        };

        let stream_post_id = Uuid::new_v4();
        let response_text;

        // Determine whether to use tool calling
        let has_tools = tool_registry
            .as_ref()
            .map(|r| !r.is_empty())
            .unwrap_or(false);

        if has_tools {
            // Tool calling requires the full response to parse <tool_call> blocks,
            // so we use the non-streaming complete() path.
            let executor = ToolExecutor::new(tool_registry.clone().unwrap());
            response_text = executor
                .execute_with_tools(provider.as_ref(), request)
                .await
                .map_err(|e| AppError::ExternalService(e.to_string()))?;
        } else {
            // Try streaming first
            match provider.complete_stream(request.clone()).await {
                Ok(mut stream) => {
                    let mut accumulated = String::new();
                    let mut last_broadcast = Instant::now();

                    while let Some(chunk_result) = stream.next().await {
                        match chunk_result {
                            Ok(chunk) => {
                                accumulated.push_str(&chunk);

                                // Debounce: broadcast every 100ms or every 5 tokens
                                if last_broadcast.elapsed().as_millis() > 100 {
                                    let event = WsEnvelope {
                                        msg_type: "event".to_string(),
                                        event: "agent_stream_chunk".to_string(),
                                        seq: None,
                                        channel_id: Some(channel_id),
                                        data: serde_json::json!({
                                            "content": accumulated.clone(),
                                            "agent_id": agent_user_id,
                                            "post_id": stream_post_id,
                                        }),
                                        broadcast: Some(WsBroadcast {
                                            channel_id: Some(channel_id),
                                            team_id: None,
                                            user_id: None,
                                            exclude_user_id: Some(agent_user_id),
                                            user_ids: None,
                                        }),
                                    };
                                    ws_hub.broadcast(event).await;
                                    last_broadcast = Instant::now();
                                }
                            }
                            Err(e) => {
                                tracing::error!(error = %e, "Stream chunk error");
                                // Send error event
                                let event = WsEnvelope {
                                    msg_type: "event".to_string(),
                                    event: "agent_stream_error".to_string(),
                                    seq: None,
                                    channel_id: Some(channel_id),
                                    data: serde_json::json!({
                                        "message": format!("Streaming error: {}", e),
                                        "agent_id": agent_user_id,
                                        "post_id": stream_post_id,
                                    }),
                                    broadcast: Some(WsBroadcast {
                                        channel_id: Some(channel_id),
                                        team_id: None,
                                        user_id: None,
                                        exclude_user_id: Some(agent_user_id),
                                        user_ids: None,
                                    }),
                                };
                                ws_hub.broadcast(event).await;
                                return Err(e.into());
                            }
                        }
                    }

                    // Stream complete — broadcast final accumulated content before complete event
                    if !accumulated.is_empty() {
                        let event = WsEnvelope {
                            msg_type: "event".to_string(),
                            event: "agent_stream_chunk".to_string(),
                            seq: None,
                            channel_id: Some(channel_id),
                            data: serde_json::json!({
                                "content": accumulated.clone(),
                                "agent_id": agent_user_id,
                                "post_id": stream_post_id,
                            }),
                            broadcast: Some(WsBroadcast {
                                channel_id: Some(channel_id),
                                team_id: None,
                                user_id: None,
                                exclude_user_id: Some(agent_user_id),
                                user_ids: None,
                            }),
                        };
                        ws_hub.broadcast(event).await;
                    }

                    response_text = accumulated;

                    // Send complete event
                    let event = WsEnvelope {
                        msg_type: "event".to_string(),
                        event: "agent_stream_complete".to_string(),
                        seq: None,
                        channel_id: Some(channel_id),
                        data: serde_json::json!({
                            "agent_id": agent_user_id,
                            "post_id": stream_post_id,
                        }),
                        broadcast: Some(WsBroadcast {
                            channel_id: Some(channel_id),
                            team_id: None,
                            user_id: None,
                            exclude_user_id: Some(agent_user_id),
                            user_ids: None,
                        }),
                    };
                    ws_hub.broadcast(event).await;
                }
                Err(LlmError::Config(_)) => {
                    // Streaming not supported, fall back to complete
                    let completion = provider.complete(request).await?;
                    response_text = completion.content;
                }
                Err(e) => return Err(e.into()),
            }
        }

        // Log usage
        let latency_ms = start_time.elapsed().as_millis() as i32;
        let tokens_output =
            estimate_tokens(&[ChatMessage::assistant(response_text.clone())]) as i32;

        let usage_repo = AgentUsageRepository::new(&db);
        if let Err(e) = usage_repo
            .log_usage(
                agent_user_id,
                channel_id,
                "mention",
                tokens_input,
                tokens_output,
                latency_ms,
                &config.model,
            )
            .await
        {
            tracing::error!(error = %e, "Failed to log agent usage");
        }

        // Record token usage for rate limiting
        let total_tokens = (tokens_input + tokens_output) as u32;
        rate_limiter.record_tokens(agent_user_id, total_tokens);

        if response_text.trim().is_empty() {
            return Ok(());
        }

        // Create post as agent user, reusing the stream placeholder ID so the
        // frontend can replace the temporary streaming message with the real one.
        let post_repo = PostRepository::new(db.clone());
        let mut tx = db.begin().await.map_err(AppError::Database)?;
        let created_post = post_repo
            .create_post_in_tx_with_id(
                &mut tx,
                stream_post_id,
                channel_id,
                agent_user_id,
                None, // root_post_id
                &response_text,
                serde_json::json!({
                    "from_agent": true,
                    "agent_id": agent_user_id.to_string(),
                }),
                &[],  // file_ids
                None, // client_msg_id
            )
            .await?;
        tx.commit().await.map_err(AppError::Database)?;

        // Build PostResponse for broadcasting
        let agent_user = UserRepository::new(&db)
            .get_by_id_unchecked(agent_user_id)
            .await
            .map_err(AppError::Database)?
            .ok_or_else(|| AppError::NotFound("Agent user not found".to_string()))?;

        let post_response = PostResponse {
            id: created_post.id,
            channel_id: created_post.channel_id,
            user_id: created_post.user_id,
            root_post_id: created_post.root_post_id,
            message: created_post.message,
            props: created_post.props,
            file_ids: created_post.file_ids,
            is_pinned: created_post.is_pinned,
            created_at: created_post.created_at,
            edited_at: created_post.edited_at,
            deleted_at: created_post.deleted_at,
            reply_count: created_post.reply_count,
            last_reply_at: created_post.last_reply_at,
            username: Some(agent_user.username.clone()),
            avatar_url: agent_user.avatar_url.clone(),
            email: Some(agent_user.email.clone()),
            is_bot: true,
            files: vec![],
            reactions: vec![],
            is_saved: false,
            client_msg_id: None,
            seq: created_post.seq,
        };

        // Broadcast via WebSocket
        let mm_post = mm::Post::from(post_response.clone());
        let posted = crate::mattermost_compat::posted::build_posted_data(
            &db,
            channel_id,
            mm_post,
            Some(agent_user.username.clone()),
        )
        .await;
        let broadcast = WsEnvelope::event(EventType::MessageCreated, posted, Some(channel_id))
            .with_broadcast(WsBroadcast {
                channel_id: Some(channel_id),
                team_id: None,
                user_id: None,
                exclude_user_id: None,
                user_ids: None,
            });

        ws_hub.broadcast(broadcast).await;

        // Store memory
        if capabilities.use_memory {
            if let Err(e) = memory_service
                .store_turn(agent_user_id, channel_id, trigger_post.id, &response_text)
                .await
            {
                tracing::error!(error = %e, "Failed to store agent memory");
            }
        }

        Ok(())
    }
    .await;

    if let Err(ref e) = result {
        tracing::error!(error = %e, agent_id = %agent_user_id, "Agent response failed");
        let event = WsEnvelope {
            msg_type: "event".to_string(),
            event: "agent_error".to_string(),
            seq: None,
            channel_id: Some(channel_id),
            data: serde_json::json!({
                "message": "Agent is temporarily unavailable. Please try again later.",
                "agent_id": agent_user_id,
            }),
            broadcast: Some(WsBroadcast {
                channel_id: Some(channel_id),
                team_id: None,
                user_id: None,
                exclude_user_id: Some(agent_user_id),
                user_ids: None,
            }),
        };
        ws_hub.broadcast(event).await;
    }

    result
}

fn estimate_tokens(messages: &[ChatMessage]) -> usize {
    // Naive estimate: ~4 chars per token
    messages.iter().map(|m| m.content.len() / 4).sum()
}

/// Parse @mentions from a message, excluding code blocks and URLs.
fn parse_mentions(message: &str) -> Vec<String> {
    let mention_re = Regex::new(r"@([a-zA-Z0-9_\-\.]+)").expect("valid regex");
    let mut mentions = Vec::new();
    let mut in_code_block = false;

    for line in message.lines() {
        // Track fenced code blocks (```)
        if line.trim_start().starts_with("```") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            continue;
        }

        // Find mentions in this line, skipping inline code segments
        for mat in mention_re.find_iter(line) {
            let start = mat.start();
            let prefix = &line[..start];
            // Skip inline code: odd number of backticks before mention
            let backtick_count = prefix.matches('`').count();
            if backtick_count % 2 == 1 {
                continue;
            }

            let mention = mat.as_str()[1..].to_string(); // strip @
            if !mentions.contains(&mention) {
                mentions.push(mention);
            }
        }
    }

    mentions
}

#[cfg(test)]
mod trigger_limit_tests {
    use super::*;

    fn runtime() -> AgentRuntime {
        AgentRuntime::new(
            sqlx::PgPool::connect_lazy("postgres://localhost/none").unwrap(),
            WsHub::new(),
            Arc::new(ProviderRegistry::new()),
            None,
            None,
            None,
        )
    }

    #[tokio::test]
    async fn per_user_trigger_limit_allows_then_throttles() {
        let rt = runtime();
        let agent = Uuid::new_v4();
        let user = Uuid::new_v4();

        for i in 0..MAX_TRIGGERS_PER_USER_PER_MINUTE {
            assert!(
                rt.allow_trigger(agent, user),
                "trigger {} must be allowed",
                i + 1
            );
        }
        assert!(
            !rt.allow_trigger(agent, user),
            "trigger beyond the per-user limit must be throttled"
        );
    }

    #[tokio::test]
    async fn per_user_trigger_limit_is_independent_per_agent() {
        let rt = runtime();
        let user = Uuid::new_v4();
        let agent_a = Uuid::new_v4();
        let agent_b = Uuid::new_v4();

        for _ in 0..MAX_TRIGGERS_PER_USER_PER_MINUTE {
            assert!(rt.allow_trigger(agent_a, user));
        }
        assert!(!rt.allow_trigger(agent_a, user));
        // The same user has a fresh budget against a different agent.
        assert!(rt.allow_trigger(agent_b, user));
    }

    #[tokio::test]
    async fn per_user_trigger_limit_is_independent_per_user() {
        let rt = runtime();
        let agent = Uuid::new_v4();
        let user_a = Uuid::new_v4();
        let user_b = Uuid::new_v4();

        for _ in 0..MAX_TRIGGERS_PER_USER_PER_MINUTE {
            assert!(rt.allow_trigger(agent, user_a));
        }
        assert!(!rt.allow_trigger(agent, user_a));
        // Another user is not starved by the first user's spam.
        assert!(rt.allow_trigger(agent, user_b));
    }
}
