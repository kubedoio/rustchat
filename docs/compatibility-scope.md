# Compatibility Scope

This page is the canonical entry point for Mattermost compatibility expectations.

## Compatibility Commitment

RustChat prioritizes compatibility with Mattermost mobile and desktop clients on `/api/v4/*` and `/api/v4/websocket`.

## Current Coverage

Coverage is defined by [`backend/compat/capabilities.json`](../backend/compat/capabilities.json)
and summarised in the [compatibility matrix](./reference/compatibility-matrix.md).
This page does not publish hand-typed endpoint or event totals.

Previously tracked gaps now implemented:
- `POST /api/v4/emoji`
- `POST /api/v4/posts/search`

Known limitations:
- Post search is currently a basic message search implementation, not full Mattermost advanced search parity.
- Advanced post action endpoints that RustChat does not implement return explicit Mattermost-shaped `501` responses instead of success-shaped no-ops.
- Unread mention counting uses token-boundary matching for `@user`, `@all`, `@channel`, and `@here`; persisted mention-target storage and full Mattermost notification preference parity remain future work.
- Plugins, LDAP, SAML, MFA, compliance export, data retention, shared channels, remote clusters, and OAuth apps are unsupported. Their compatibility endpoints return `501` (or are absent) and `/api/v4/config/client` reports them as disabled.

## Protected Compatibility Surface

Changes in these paths should be treated as compatibility-sensitive:
- `backend/src/api/v4/`
- `backend/src/mattermost_compat/`
- `backend/compat/`
- `backend/src/realtime/`

## Verification Expectations

When compatibility-sensitive changes are made:

```bash
# Compatibility workflow
cd backend
cargo test --no-fail-fast -- --nocapture
```

Also review compatibility guidance in:
- [Development Compatibility Guide](./development/compatibility.md)
- [Reference Compatibility Matrix](./reference/compatibility-matrix.md)
