# Compatibility Scope

This page is the canonical entry point for Mattermost compatibility expectations.

## Compatibility Commitment

RustChat prioritizes compatibility with Mattermost mobile and desktop clients on `/api/v4/*` and `/api/v4/websocket`.

## Current Coverage

Coverage is defined by [`backend/compat/capabilities.json`](../backend/compat/capabilities.json)
and summarised in the [compatibility matrix](./reference/compatibility-matrix.md).
This page does not publish hand-typed endpoint or event totals. Both pages are
checked against the manifest in CI by the `compat` workflow running
`tools/mm-compat/check_contract_tests.py`; update the manifest and these lists
together, and CI fails if they disagree.

Previously tracked gaps now implemented:
- `POST /api/v4/emoji`
- `POST /api/v4/posts/search`

Known limitations:
- Post edit history is exposed as an embedded `edit_history` array on `Post` objects (each entry has `timestamp` and `message`). Mattermost 9.5 instead exposes `GET /api/v4/posts/{post_id}/edit_history` returning `Post[]` and does not define an embedded `Post.edit_history` field. RustChat keeps the embedded field for E1-T8 fidelity; clients relying on the Mattermost endpoint still need that route.
- Post search is currently a basic message search implementation, not full Mattermost advanced search parity.
- Advanced post action endpoints that RustChat does not implement are declared `unsupported` in the capability manifest. All `unsupported` route overrides have `"enforced": true` and return explicit Mattermost-shaped `501` responses instead of success-shaped stubs; routes marked `"enforced": false` in `route_overrides` are `partial` routes with real handler implementations and route-level `contract_test` entries.
- Unread mention counting uses token-boundary matching for `@user`, `@all`, `@channel`, and `@here`; persisted mention-target storage and full Mattermost notification preference parity remain future work.

## Unsupported Features

These feature families are declared `unsupported` in
[`backend/compat/capabilities.json`](../backend/compat/capabilities.json) and
advertised as disabled by `/api/v4/config/client`. All `unsupported` route
overrides have `"enforced": true` and return the standard `501` body with
`x-mm-compat: unsupported` (no success-shaped stubs); `"enforced": false`
route overrides in the manifest are `partial` routes with real handler
implementations and route-level `contract_test` entries.

<!-- capabilities:unsupported:start -->
- `compliance`
- `data_retention`
- `elasticsearch`
- `ldap`
- `mfa`
- `oauth_apps`
- `plugins`
- `remote_cluster`
- `saml`
- `shared_channels`
<!-- capabilities:unsupported:end -->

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
