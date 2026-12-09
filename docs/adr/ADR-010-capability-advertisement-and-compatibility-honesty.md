# ADR-010: Capability Advertisement and Compatibility Honesty

**Date:** 2026-12-08
**Status:** Accepted
**Acceptance:** Maintainer direction on 2026-12-08 ("proceed with Production-safe").
**Risk tier:** architectural (protocol/public contract)
**Related:** ADR-008, ADR-009, `backend/compat/**`, `backend/src/api/v4/**`
(both elevated paths)

## Context

The Mattermost-facing surface currently mixes three different meanings of
"supported":

1. a real handler with behaviour and tests;
2. a handler that returns an empty collection or `{"status":"OK"}` without doing
   anything (`backend/src/api/v4/users/sessions.rs:174-176`,
   `tokens.rs:6-31`, `posts.rs:963-976`);
3. an explicit `501` (`backend/src/api/v4/stubs.rs`,
   `stub_not_implemented` at `:207-215`).

Clients cannot distinguish (1) from (2). The server also advertises capabilities
that do not exist: `/api/v4/config/client` returns `"SAML":"true"`,
`"LDAP":"true"`, `"MFA":"true"`, `"Compliance":"true"` and
`"Elasticsearch":"true"` (`backend/src/api/v4/config_client.rs:90-105`), and
`MM_VERSION` claims `10.11.10` (`backend/src/mattermost_compat/mod.rs:6`), so
clients render dead login buttons and exercise routes that 501.

Explicit `501` is honest and acceptable. False success is not: it corrupts client
state, hides outages, and makes every compatibility claim untestable.

## Options considered

1. **Implement every advertised feature before GA.** Rejected as a sequencing
   strategy: it makes honesty contingent on the largest work items and leaves
   the false-success window open for months.
2. **Remove all v4 compatibility claims until parity is complete.** Rejected:
   it discards a genuinely useful, working mobile-critical surface.
3. **Declare capabilities once, in a machine-readable manifest, and derive
   advertising, routing behaviour, docs and CI from it (chosen).** Supported
   means "handler + contract test". Everything else is explicitly partial or
   unsupported, with a stable 501 shape.

## Decision

### Single source of truth

Add `backend/compat/capabilities.json`, embedded into the binary with
`include_str!` (no runtime file IO), schema-versioned and validated at startup
and in CI. It declares:

- `schema_version` and `mm_compat_version`;
- a `features` map: feature key → `supported` | `partial` | `unsupported`,
  with `since`, `note` and `contract_test` (a test identifier);
- a `route_overrides` map of explicit overrides for routes that are **not**
  fully implemented (method + path template → status + reason). Routes absent
  from `route_overrides` and present in the router are treated as `implemented`,
  but only when a contract test exists. Per-route contract-test enforcement is
  E1-T1b2; the E1-T1b1 validator only checks presence and consistency (route
  exists, override shape, stub scan, config/version drift), not test execution.

The manifest does not duplicate the router. A CI check regenerates the route
inventory from source (the same technique as `tools/mm-compat`) and fails when:

- a route returns 501 or a success-shaped no-op but is missing from the
  override map;
- an override names a route that does not exist;
- a feature is `supported` without a contract test;
- `docs/reference/compatibility-matrix.md` disagrees with the manifest.

The E1-T1b1 validator owns the presence/consistency checks (override target
exists, stub scan, manifest/config/version agreement). Executing the named
contract tests and syncing the docs are E1-T1b2.

### Behaviour rules

- **Unsupported** routes return HTTP `501` with the Mattermost error shape:
  `{"id":"api.context.501","message":"...","detailed_error":"...","request_id":"","status_code":501}`,
  plus `x-mm-compat: unsupported`. No exceptions, no empty 200s.
- **Partial** routes may return success, but the manifest must state the missing
  semantics, and the compatibility docs must show them.
- **Supported** routes must have at least one contract test asserting the
  response shape and the key behavioural fields, not just the status code.

### Client configuration and version

`GET /api/v4/config/client` derives every feature boolean from the manifest. A
feature that is `unsupported` is advertised as `"false"`; `partial` is
`"false"` unless the client can function with the missing semantics, and that
exception must be listed in the manifest. No hardcoded `"true"`.

`MM_VERSION` becomes the manifest's `mm_compat_version`, starting at a baseline
the contract suite actually passes (proposed `9.5.0`). It may be raised only
when the corresponding contract tests pass. It is no longer a decorative
constant.

### Documentation

`docs/reference/compatibility-matrix.md` and `docs/compatibility-scope.md`
become generated/checked views of the manifest plus test results. Hand-written
percentages ("41/41", "8/8") are removed unless a test produces them.

### Migration of false-success handlers

Every handler currently returning success without doing work must end in one of
two honest states: implemented for real (when the work belongs to another
Production-safe epic) or converted to `501`. Conversion is staged because the v4
surface is large:

- **E1-T2a** converts the mobile-critical session, personal-token and post
  acknowledgement routes.
- **E1-T2b** converts every remaining route flagged by the manifest stub scan,
  including the non-empty fake-JSON handlers.

While a flagged route is still a success-shaped stub it must be recorded in the
manifest with `"enforced": false` (contract §2). That flag is machine-checkable
debt, not an accepted end state: `validate_capabilities.py --strict` fails while
any `enforced: false` entry remains, and that command becomes a required gate
before the Production-safe release is declared. Advertising is already honest in
the meantime because `/api/v4/config/client` reports the feature as unavailable.

## Consequences

- **Positive:** clients stop showing dead features; compatibility claims become
  testable; 501 rate becomes a measurable signal; docs stop drifting.
- **Negative:** Mattermost clients will expose fewer features until the
  corresponding epics land. This is intentional and preferable to broken
  buttons. Some clients gate UI on `/config/client`, so feature availability
  will visibly change at rollout.
- **Security:** advertised auth methods (SAML/LDAP/MFA) become false, removing
  a misleading attack-surface signal.
- **Maintenance:** adding a feature now requires a manifest entry and a contract
  test, which is the point.
- **Risk:** `mm_compat_version` changes can alter client gating. Roll out with a
  release note and monitor client error rates; the value is configurable for
  emergency rollback.

## Testing requirements

- Manifest schema validation and startup fail-fast on invalid data.
- Route-inventory diff: no unlisted stub or success-shaped no-op.
- A contract test that every `supported` feature is `"true"` in
  `/config/client` and every `unsupported` feature is `"false"`.
- Compatibility matrix generation/check in CI.
- Regression test that unsupported routes return 501 with the exact error shape
  and header.
