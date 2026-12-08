# Mobile Compatibility Matrix

This page tracks headline compatibility for Mattermost clients.

For implementation details, protected paths, and contract testing workflow:
- See [Compatibility Scope](../compatibility-scope.md)
- See [Development Compatibility Guide](../development/compatibility.md)

## Coverage Source

Coverage is defined by [`backend/compat/capabilities.json`](../../backend/compat/capabilities.json).
That manifest is authoritative; this page does not publish hand-typed totals.
Do not copy endpoint or event counts into documentation; the manifest is
authoritative and CI validation is defined by the capability-manifest contract.

Unsupported feature families in the current manifest include MFA, SAML, LDAP,
compliance export, data retention, plugins, shared channels, remote clusters,
OAuth apps, and Elasticsearch-backed search. Their v4 endpoints return `501`
(or are absent); `/api/v4/config/client` reports them as disabled.

## Current Notes

| Endpoint | Status | Impact | Planned |
|---|---|---|---|
| `POST /api/v4/emoji` | Implemented | Custom emoji upload available | ✅ Shipped |
| `POST /api/v4/posts/search` | Implemented | Basic post search available; advanced Mattermost search semantics remain limited | Improve later |
| `GET /api/v4/users/ids` | Implemented | Batch user fetch for DM surfaces | ✅ Shipped |
| Advanced post actions: move, restore, reveal, burn, rewrite, interactive actions | Explicit `501` | Avoids false success for unsupported mutations | Implement selectively when product behavior exists |

## Notes

- The mobile-critical metric is not the same as full Mattermost API v4 coverage.
- Full v4 surface analysis remains lower because RustChat intentionally focuses on mobile and desktop client viability first.
- Avatar URL normalization now converts all presigned S3 URLs to stable `/api/v4/users/{id}/image` paths, eliminating 403 errors from expired links.
- Websocket reconnect snapshots include rich status (`text`, `emoji`, `expires_at`) in addition to plain presence.
