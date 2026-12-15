# Integrations Architecture

RustChat integrates with external systems through explicit, reviewed
boundaries. This document describes the integration surfaces that exist in the
architecture today and the rules that govern adding new ones.

## Integration surfaces

| Surface | Path | Purpose |
|---|---|---|
| Incoming webhooks | `backend/src/api/integrations.rs` | External systems post messages into channels via per-hook tokens |
| Outgoing webhooks | `backend/src/api/integrations.rs`, `backend/src/services/webhooks.rs` | RustChat POSTs payloads to operator-configured URLs on message events |
| Slash commands | `backend/src/api/integrations.rs` | `/command` handling with external command endpoints |
| Bots and API keys | entities model, `backend/src/api/v1/entities.rs` | Programmatic access for bots and integrations |
| Agent tools | `backend/src/services/tools/` | Server-side tools available to AI agents (e.g. Tavily web search) |
| RustShare sync | `backend/src/services/sync/rustshare/` | Knowledge-base document sync from RustShare for RAG |
| External connectors | `backend/src/integrations/` (see ADR-005) | Optional, isolated integrations with external collaboration systems |

## Security rules for integrations

These rules are enforced today and apply to any new integration:

- **Outgoing URL validation:** outgoing webhook and slash-command URLs are
  validated at creation time and resolved/validated again at request time,
  with redirects disabled, to prevent DNS-rebinding SSRF.
- **Credential isolation:** external credentials (webhook secrets, provider
  API keys) are encrypted at rest, never logged, and never returned by list
  responses. RustChat's execution route is token-based
  (`/api/v4/hooks/{token}`), so exactly these responses return a token:
  - The **v4** incoming-webhook create response returns the token, and the
    **v4** outgoing-webhook create and token-regeneration responses return it
    (the outgoing hook is unusable without the callback credential). v4 GET and
    list responses omit it.
  - The **v1** webhook create responses return the token to the creator, and
    `GET /api/v1/hooks/incoming/{id}` / `GET /api/v1/hooks/outgoing/{id}`
    return it only to the hook's creator or a caller with `ADMIN_FULL` (a
    full system admin; org and team admins do not qualify). The v1 list
    endpoints return token-free projections.
  - The **v1** slash-command create response returns the token to the creator,
    and `GET /api/v1/commands/{id}` returns it only to the command's creator or
    a caller with `ADMIN_FULL`. `GET /api/v1/commands?team_id=...` returns a
    token-free projection to any team member.
- **Membership enforcement:** webhook creation is authorized before callback
  URLs are validated, so a non-member cannot probe the SSRF validator.
  - **v1** creation requires team membership for both hook kinds. A
    channel-scoped hook additionally requires the channel to belong to the
    requested team and the caller to be a member of it; this extends the v4
    incoming-hook channel-membership principle with explicit team membership
    and channel/team consistency checks.
  - **v4** outgoing creation requires team membership for channel-scoped hooks,
    and additionally requires the channel to exist, to belong to the requested
    team, and the caller to be a member of it. An empty `channel_id` (what the
    Mattermost webapp submits) means a team-wide hook.
  - Creating a team-wide outgoing hook requires administration scoped to that
    team: system administration is global, an `org_admin` (or its `admin`
    alias) is limited to teams in its own organization, and otherwise a
    team-scoped `admin`/`owner`/`team_admin` membership role is required.
    `TEAM_MANAGE` alone is not sufficient, because the JWT role is global and
    both `team_admin` and `org_admin` grant it.
  - Creating a **v1** slash command requires team-scoped administration:
    system administration is global, an `org_admin` (or its `admin` alias) is
    limited to teams in its own organization, and otherwise a team-scoped
    `admin`/`owner`/`team_admin` membership role is required, because executing
    a custom command dispatches channel context and the command token to its
    external callback URL for any team member. Unlike v1 webhook creation there
    is no separate team-membership floor, so a non-member in that administrative
    scope may create a command, which any team member can then invoke.
    Authorization runs before trigger-format or callback-URL validation so a
    non-manager cannot probe the SSRF validator.
  - Creating a **v1** bot requires system administration (`SYSTEM_MANAGE`),
    because it mints a global bot user identity; team and organization
    administrators cannot create bots. Bot listing, reads, deletion, and token
    routes keep their existing owner/`ADMIN_FULL` scoping.
  - Incoming webhooks can only post into channels; file and message access
    always checks channel membership.
  - Outgoing delivery re-checks, per message, that the hook's creator is still
    a member of the source channel, still a member of the team for team
    channels, and still an active account, so a hook cannot deliver content its
    creator can no longer read. A team-wide hook therefore observes only the
    channels its creator currently belongs to: an administrator who is not a
    member of the team can create one, but it delivers from no team channel
    until the administrator joins both the team and the channels.
- **Optional by default:** integrations that depend on external credentials
  are registered only when their configuration is present. The application
  starts normally without them.

## External connector boundary (ADR-005)

Integrations with external collaboration systems (for example Buzz) follow the
rules in [ADR-005](../adr/ADR-005-rustchat-core-and-buzz-integration.md):

```text
RustChat core
    ↓
Integration service
    ↓
Connector interface (external protocol only)
    ↓
External system
```

- RustChat is always authoritative for RustChat-owned state.
- External system downtime or removal must not break RustChat core
  functionality.
- Deliveries to external systems go through a durable outbox with retries;
  RustChat transactions never block on external network success.
- Connector credentials are encrypted at rest, rotatable, and never exposed by
  list responses; the only responses that return a token are the ones
  enumerated in the credential-isolation rule above.
- Events created by a bridge carry a stable origin marker to prevent
  forwarding loops.

Integration-specific documentation lives in [docs/integrations/](../integrations/README.md).
