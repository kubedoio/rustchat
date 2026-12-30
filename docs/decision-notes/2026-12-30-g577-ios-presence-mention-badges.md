# Decision Note: #577 iOS presence and mention badges

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

`LiteAppModel` holds bounded `presence` (`[String: String]`, max 500 entries, `online|away|dnd|offline` only), team `mentionCount` from `TeamUnread`, and server-backed per-channel mention/unread counts. Initial presence loads in one `POST /api/v4/users/status/ids` batch capped at 100 DM-peer and sender IDs, guarded by `workspaceGen` and `MessagingSession` identity; WS `status_change` applies live updates. Badges render separately (`@N` with `N mentions`, `N` with `N unread messages`) and clear on `channel_viewed`, channel open, logout, and session end.

## Why

`posted` WS payloads carry `post`/`channel_type`/`sender_name` and no mention count, while `post_unread` carries `channel_id`/`msg_count`/`mention_count`; per-channel mention counts are therefore never inferred from message text or copied from team totals. Presence text is whitelisted and rendered with indicator symbols plus `Text(verbatim:)`, with explicit accessibility labels and 44pt interactive targets so color and untrusted strings are never relied on for meaning.
