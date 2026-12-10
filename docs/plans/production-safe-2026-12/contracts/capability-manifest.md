# Contract: Capability Manifest

Implements [ADR-010](../../../adr/ADR-010-capability-advertisement-and-compatibility-honesty.md).

## 1. File and format

Canonical file: `backend/compat/capabilities.json`, embedded with
`include_str!`. A second copy must never exist. Schema:

```json
{
  "schema_version": 1,
  "mm_compat_version": "9.5.0",
  "updated_at": "2026-12-08",
  "features": {
    "<feature-key>": {
      "status": "supported",
      "since": "0.6.0",
      "note": "human-readable limitation",
      "contract_test": "api_v4_posts::search_contract"
    }
  },
  "route_overrides": {
    "<METHOD> <path template>": {
      "status": "partial",
      "enforced": false,
      "reason": "why",
      "replaces": "status-only success envelope covered by a contract test",
      "contract_test": "api_v4_x::test_name"
    }
  }
}
```

A route-level `contract_test` is optional and allowed only on `partial`; it is
forbidden on `unsupported`.

Enums:

- `status`: `supported` | `partial` | `unsupported`.
- `enforced`: required boolean on every override. `true` means the handler
  already returns the standard `501`. `false` means the route is not yet
  converted to `501`: either an `unsupported` success-shaped stub, or a
  `partial` implementation that still returns the Mattermost status-only
  success envelope (see §2).
- `contract_test`: required for a `supported` feature, optional for a `partial`
  feature or `partial` route override, forbidden for `unsupported`. A
  route-level value names the test that covers that route's status-only success
  envelope. It must be a non-empty string with no surrounding whitespace;
  `null` or any other non-string is rejected whenever the key is present.
- `since`: required for `supported` and `partial`.
- `reason`: required for `unsupported` and `partial`.

## 2. Semantics

- `supported` — real behaviour plus a contract test asserting shape and key
  fields. Advertised as available.
- `partial` — works for a documented subset. Advertised per the feature's
  `client_visible` rule (default `false` if the missing semantics would make the
  client misbehave).
- `unsupported` — returns `501` with the standard shape and
  `x-mm-compat: unsupported`. Never returns `200` with an empty body.

**Transitional rule (until E1-T2 completes):** every override must carry
`enforced`. `true` means the handler already returns the standard `501`.
`false` means the route has not been converted to `501` yet: an `unsupported`
success-shaped stub must still be converted, while a `partial` real
implementation may instead be reclassified once its status-only success
envelope is covered by a contract test. A `partial` override that names a
non-empty route-level `contract_test` counts as resolved for `--strict`;
`--strict` does not inspect the test itself. `check_contract_tests.py` verifies
the name in source mode and, with `--cargo-test-list`, that Cargo builds it; the
integration job runs the suite. Its `enforced` remains `false` because it does
not return `501`. `validate_capabilities.py --strict` must pass before GA.
The status enum is unchanged.

Every v4 route must resolve to exactly one status:

1. absent from `route_overrides` **and** present in the router → `supported`
   (subject to the stub scan below);
2. present in `route_overrides` → the declared status.

The stub scan treats these as non-implemented and therefore requiring an
override:

- `stub_not_implemented(...)` (`backend/src/api/v4/stubs.rs`);
- `status_ok()` used as a no-op mutation handler;
- `Ok(Json(vec![]))` / `Ok(Json(json!({})))` in a mutation or lookup handler
  where an empty result is not semantically meaningful;
- direct status-only success literals such as
  `Json(json!({"status": "OK"}))` or
  `Json(serde_json::json!({"success": true}))`, including when the handler also
  performs I/O (the literal is not hidden by `.await`/SQL);
- `501` literals, including `StatusCode::from_u16(501)` and `(501, ...)`.

## 3. Client configuration mapping

`GET /api/v4/config/client` is derived, never hardcoded.

| Feature key | Config field(s) |
|---|---|
| `saml` | `SAML` |
| `ldap` | `LDAP`, `LDAPGroups` |
| `mfa` | `MFA` |
| `compliance` | `Compliance` |
| `elasticsearch` | `Elasticsearch` |
| `data_retention` | `DataRetention` |
| `plugins` | `Plugins` |
| `oauth_apps` | `OAuthApps` (new, if present) |
| `shared_channels` | `SharedChannels` |
| `remote_cluster` | `RemoteCluster` |
| `oidc` | `OpenId` |
| `google_oauth` | `GoogleOAuth` |
| `office365_oauth` | `Office365OAuth` |
| `calls` | `CallsPlugin` (if present) |

Rule: `supported` → `"true"`; `partial` → `"true"` only if `client_visible` is
`true`; `unsupported` → `"false"`.

## 4. Version

`MM_VERSION` reads `mm_compat_version`. The value must be the lowest baseline
the contract suite passes, proposed `9.5.0` initially. Raising it requires the
corresponding contract tests in the same change. No change without a release
note.

## 5. Standard 501

```http
HTTP/1.1 501 Not Implemented
Content-Type: application/json
x-mm-compat: unsupported

{
  "id": "api.context.501",
  "message": "This endpoint is not implemented on this server",
  "detailed_error": "<feature key or route reason>",
  "request_id": "<request id>",
  "status_code": 501
}
```

No handler may emit a different shape for "unsupported".

## 6. CI checks (must fail the build)

1. JSON parses and validates against the schema (types, enums, required fields).
2. Every override key matches a real router route.
3. Stub scan: every detected non-implemented handler has an override. The scan
   is heuristic. It detects structural stubs (`stub_not_implemented`,
   `unsupported`, empty results, `status_ok` no-ops, `501` literals) and small
   status-only success literals (`{"status": "OK"}`, `{"success": true}`, and
   similar status/success/message objects), independent of whether the handler
   also performs I/O. It follows local helper calls up to three levels, so a
   handler that delegates to a 501 helper is classified by that helper's
   markers. It cannot prove semantic completeness: a handler that returns a
   plausible non-empty payload is treated as supported unless another marker
   fires. It also rejects a mixed handler that contains both a `501` marker and
   a success-shaped return when the override claims `enforced: true`.
4. Every `supported` feature **and every `partial` override with a route-level
   `contract_test`** has a contract test that exists and passes.
   `check_contract_tests.py` checks both feature and route-level entries.
5. The manifest is internally consistent with the client mapping for every
   feature. Runtime `GET /api/v4/config/client` output is covered by Rust tests
   under `backend/src/mattermost_compat`, not by this validator.
6. `docs/reference/compatibility-matrix.md` matches the manifest (generated or
   checked).
7. `MM_VERSION` equals `mm_compat_version`.

Check 4 has two halves. `compat.yml` runs
`tools/mm-compat/check_contract_tests.py` as the fast, merge-blocking pre-check:
it requires each named `contract_test` to be an existing
`#[test]`/`#[tokio::test]` function under `backend/tests/**` or
`backend/src/**`, textually, after blanking comments and literals. That proves
the function exists in a scanned source file; it does not prove Cargo compiles
it. The `Integration Tests` workflow runs the same script with
`--cargo-test-list` against `cargo test --all-targets -- --list` output, so a
name Cargo does not build (cfg-disabled or outside a compiled target) fails
there; that job then executes the suites, covering "exists and passes". This
Cargo-listing step is not a separate required check: it rides along with the
integration job that already builds every target, adding no extra build. Check
6 is enforced by the same script, which compares both documentation files with
the manifest.

## 7. Documentation

`docs/reference/compatibility-matrix.md` and `docs/compatibility-scope.md` are
generated from the manifest plus test results, or checked against it. Hand-typed
coverage numbers are forbidden.

## 8. Acceptance tests

- `GET /api/v4/config/client` returns `false` for every unsupported feature.
- A route override returns 501 with the exact body and header.
- A supported feature has a passing contract test named in the manifest.
- Removing a manifest entry while leaving a stub fails CI.
- Changing `MM_VERSION` without updating `mm_compat_version` fails CI.
