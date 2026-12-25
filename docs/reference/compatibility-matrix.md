# Mobile Compatibility Matrix

This page tracks headline compatibility for Mattermost clients.

For implementation details, protected paths, and contract testing workflow:
- See [Compatibility Scope](../compatibility-scope.md)
- See [Development Compatibility Guide](../development/compatibility.md)

## Coverage Source

Coverage is defined by [`backend/compat/capabilities.json`](../../backend/compat/capabilities.json).
That manifest is authoritative; this page does not publish hand-typed totals.
Do not copy endpoint or event counts into documentation.

The feature table below is checked against the manifest in CI by the `compat`
workflow running `tools/mm-compat/check_contract_tests.py` (capability-manifest
contract §6 check 6). Update the manifest and this table together; CI fails if
they disagree.

## Feature Status

| Feature | Status |
|---|---|
| `calls` | Partial |
| `compliance` | Unsupported |
| `data_retention` | Unsupported |
| `elasticsearch` | Unsupported |
| `google_oauth` | Supported |
| `ldap` | Unsupported |
| `license` | Partial |
| `mfa` | Unsupported |
| `oauth_apps` | Unsupported |
| `office365_oauth` | Partial |
| `oidc` | Supported |
| `plugins` | Unsupported |
| `post_search` | Partial |
| `remote_cluster` | Unsupported |
| `saml` | Unsupported |
| `shared_channels` | Unsupported |

`/api/v4/config/client` derives its capability booleans from the manifest for
the features that have a client config field (`CLIENT_CONFIG_FIELDS`).
`post_search` is intentionally absent: it is search behaviour, not a client
feature flag. All
`unsupported` route overrides have `"enforced": true` and return the standard
`501` body plus `x-mm-compat: unsupported` (no success-shaped stubs), while
routes marked `"enforced": false` in `route_overrides` are `partial` routes
with real handler implementations and route-level `contract_test` entries.
The per-route `status` and `enforced` flags in the manifest are authoritative. See the
[compatibility scope](../compatibility-scope.md) for the unsupported feature
list and the capability-manifest contract at
`docs/plans/production-safe-2026-12/contracts/capability-manifest.md`.

## Current Notes

| Endpoint | Status | Impact | Planned |
|---|---|---|---|
| `POST /api/v4/emoji` | Implemented | Custom emoji upload available | ✅ Shipped |
| `POST /api/v4/posts/search` | Implemented | Basic post search available; advanced Mattermost search semantics remain limited | Improve later |
| `GET /api/v4/users/ids` | Implemented | Batch user fetch for DM surfaces | ✅ Shipped |
| Advanced post actions: move, restore, reveal, burn, rewrite, interactive actions | Explicit `501` for all `unsupported` routes (`"enforced": true`); `"enforced": false` overrides are `partial` routes with real handler implementations | Avoids false success for unsupported mutations | Implement selectively when product behavior exists |

## Notes

- The mobile-critical metric is not the same as full Mattermost API v4 coverage.
- Full v4 surface analysis remains lower because RustChat intentionally focuses on mobile and desktop client viability first.
- Avatar URL normalization now converts all presigned S3 URLs to stable `/api/v4/users/{id}/image` paths, eliminating 403 errors from expired links.
- Websocket reconnect snapshots include rich status (`text`, `emoji`, `expires_at`) in addition to plain presence.
