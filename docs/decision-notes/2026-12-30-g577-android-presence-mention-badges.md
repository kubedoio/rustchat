# Decision Note: #577 Android presence and mention badges

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

Android renders user presence as plain `Text` labels (`Online`, `Away`, `Do not disturb`, `Offline`) with explicit `Presence: <status>` semantics on DM channel rows, the open DM header, and known message senders, sourced from bounded `POST /api/v4/users/status/ids` batches (up to 50 visible user IDs) and live WS `status_change` events into an LRU cache capped at 200 users. Mention counts are rendered as a separate `@N` badge (`contentDescription` `"N mentions"`) distinct from the message-count `(M)` badge (`"M unread messages"`): channel mentions come from server `mention_count` in `GET /api/v4/users/me/teams/{team_id}/channels/members` and WS `post_unread` events, while team `mention_count` from `GET /api/v4/users/me/teams/unread` drives a header team-mentions badge. Both badges clear on channel open/view and WS `channel_viewed`, refresh on snapshot reload, and are wiped on logout, session end, or account switch. The existing `MessagingTransport` interface is unchanged.

## Why

Reusing `MessagingTransport` and existing FFI parsers (`parse_status_list`) keeps fake transports compiling and bounds payload/status sizes via FFI validation. Deriving DM peers from canonical/legacy DM channel names and sender IDs already in the loaded message page avoids unbounded member-list fetching. Separating server-driven mention counts from message unread counts prevents mentions from being conflated with general traffic and lets `markViewed`/`channel_viewed` clear mentions deterministically. Rendering strictly with plain `Text` and `displayText` control-character stripping keeps markup and control characters inert without HTML/WebView surfaces or new manifest permissions.
