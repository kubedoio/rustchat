//! Services module

pub mod activity;
pub mod agent_memory;
pub mod agent_rate_limiter;
pub mod agent_runtime;
pub mod audit;
pub mod auth_config;
pub mod email_provider;
pub mod email_service;
pub mod email_verification;
pub mod llm;

pub mod group_membership_sync;
pub mod keycloak_sync;
pub mod knowledge;
pub mod membership_policies;
pub mod membership_reconciliation;
pub mod native_push;
pub mod oauth_token_exchange;
pub mod oidc_discovery;
pub mod outbound_http;
pub mod password_reset;
pub mod posts;
pub mod presence;
pub mod push_notifications;
pub mod rate_limit;
pub mod session_issuance;
pub mod session_revocation;
pub mod sync;
pub mod team_membership;
pub mod template_renderer;
pub mod tools;
pub mod turnstile;
pub mod unread_dirty_reconcile;
pub mod unreads;
pub mod webhooks;

#[cfg(test)]
mod webhooks_tests;
