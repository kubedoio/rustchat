# Testing Model

**Last updated:** 2026-12-08

---

## Overview

rustchat uses several test layers. Backend library tests can run without live infrastructure, while backend integration tests require PostgreSQL, Redis, and S3-compatible storage. The frontend has unit/component tests, E2E tests, and build-time type checking.

| Layer | Location | Scope | Infrastructure required |
|---|---|---|---|
| Backend unit | `backend/src/` | Pure logic, mappers, auth helpers, config, realtime helpers | None |
| Backend integration | `backend/tests/` | HTTP API, services, DB queries | PostgreSQL + Redis + S3 |
| Compat contract | `backend/compat/tests/` | Mattermost v4 response shape validation helpers | None (helpers only; not a runnable test target) |
| Frontend unit/component | `frontend/src/**/*.test.ts` | Stores, components, API behavior | None |
| Frontend E2E | `frontend/e2e/` | Playwright browser automation | Running full stack |
| Frontend build | `frontend` | TypeScript compilation + Vite build | None |

---

## 1. Backend Unit Tests

**Location:** `backend/src/`
**Framework:** Rust `#[test]` and `tokio::test`

These tests cover pure logic and small async units that do not need the integration stack.

```bash
cd backend
cargo test --lib
```

---

## 2. Backend Integration Tests

**Location:** `backend/tests/`
**Framework:** Rust `tokio::test`

These tests start real HTTP servers against a real database and assert on full request/response cycles. They are not mocked.

**Required environment:**
```bash
export RUSTCHAT_TEST_DATABASE_URL=postgres://user:pass@localhost/rustchat_test
export RUSTCHAT_TEST_REDIS_URL=redis://localhost:6379
export RUSTCHAT_TEST_S3_ENDPOINT=http://localhost:9000
export RUSTCHAT_TEST_S3_ACCESS_KEY=testaccesskey
export RUSTCHAT_TEST_S3_SECRET_KEY=testsecretkey
export RUSTCHAT_TEST_S3_BUCKET=rustchat-test
```

**Run all integration tests:**
```bash
cd backend
cargo test --no-fail-fast
```

**Run a single test file:**
```bash
cd backend
cargo test --test channels_test
```

**Run with output:**
```bash
cd backend
cargo test -- --nocapture 2>&1 | head -100
```

**Note:** `cargo test --lib` runs only library unit tests. The integration test suite under `backend/tests/` is separate and requires infrastructure.

---

## 3. Compat Contract Validation

**Location:** `backend/compat/tests/contract_validation.rs`
**Purpose:** Validation utility functions that check Mattermost v4 JSON response shapes

This file is a real Cargo test target (`[[test]] contract_validation` in
`backend/Cargo.toml`). Run its `#[cfg(test)]` cases with:

```bash
cd backend
cargo test --test contract_validation
```

The functions (e.g. `validate_user_response`, `validate_channel_response`)
check response field presence and format. They are also referenced by
`tools/mm-compat/check_contract_schemas.py`, which validates the JSON schemas
under `backend/compat/contracts/` and a representative payload for each.

The schema checker supports `$schema`, `$id`, `$comment`, `$ref`, `title`,
`description`, `default`, `examples`, `deprecated`, `readOnly`, `writeOnly`,
`type`, `properties`, `required`, `items`, `enum`, `minLength`, `format`
(`email` only), `definitions`, `$defs`, `allOf`, `anyOf`, and `oneOf`.
Unsupported keywords — including `pattern`, numeric bounds,
`additionalProperties`, `not`, `if`/`then`/`else`, and other `format` values —
fail closed with an `unsupported JSON Schema keyword` error rather than being
silently ignored. The checker always compares the reviewed `required` set, so
removing or emptying `required` fails even if the representative payload omits
the same fields.

**The compat workflow (`compat.yml`)** runs on pull requests and pushes to
`main` and has three jobs. `Compatibility Complete` will be the merge-blocking
aggregate once the RI-C06 branch-protection change is applied:

- **`capabilities`:** runs `validate_capabilities.py --check`/`--strict`
  (manifest vs. route inventory), `check_contract_tests.py` (contract tests and
  docs), `check_contract_schemas.py` (schemas and payloads), and the compat
  tooling unit tests.
- **`analyze`:** downloads the Mattermost OpenAPI baseline, extracts paths,
  generates the report, and runs `check_route_drift.py`, which fails on
  non-allowlisted route-inventory, manifest/inventory, OpenAPI, or
  documented-mobile-path drift. Mobile calls are matched exactly and against
  single-segment `{param}` templates, so a concrete ID such as
  `/runs/run123/property_fields` maps to the documented
  `/runs/{id}/property_fields` template. Known pre-existing mismatches are
  listed with reasons in `tools/mm-compat/route_drift_allowlist.json`.
- **`compatibility-complete`:** always-running aggregate; `Compatibility
  Complete` will be the stable required context after RI-C06 is applied. A
  failed or skipped member fails the aggregate.

```bash
cd tools/mm-compat
./openapi/download_openapi.sh
python openapi/extract_paths.py
python report/merge_and_diff.py
python check_route_drift.py
```

`download_openapi.sh` pins the reviewed spec SHA256 and rejects a mismatch, an
empty download, invalid YAML, or a suspiciously small path set. When the
upstream spec changes intentionally, download it, review the path/schema diff,
update `EXPECTED_SHA256` in that script, regenerate the output, and remove only
the allowlist entries that the reviewed baseline made stale. Never update the
pin just to make CI green.

Contract schemas: `backend/compat/contracts/` — JSON schema definitions per entity type.

Feature availability is defined by `backend/compat/capabilities.json`, not by the report. See the capability-manifest contract at `docs/plans/production-safe-2026-12/contracts/capability-manifest.md`, plus `docs/compatibility-scope.md` and `docs/reference/compatibility-matrix.md`, for the compatibility surface definition.

---

## 4. Frontend Unit and Component Tests

**Location:** `frontend/src/**/*.test.ts`
**Framework:** Vitest

```bash
cd frontend
npm run test:unit
```

---

## 5. Frontend E2E Tests

**Location:** `frontend/e2e/`
**Framework:** Playwright

The live specs (`auth.spec.ts`, `composer.spec.ts`, `settings_parity.spec.ts`,
`dm-consistency.spec.ts`, `websocket-disconnection.spec.ts`) run against a real
PostgreSQL/Redis/RustFS stack, a real backend binary and the real Vite SPA.
`scripts/e2e-live-stack.sh` starts the infrastructure and backend, seeds the
admin/second user/team/channels (plus a direct-message channel) through the
API, and runs the requested Playwright command twice consecutively. The script
exports `VITE_E2E=true`; the E2E-only browser helpers in
`frontend/src/e2e/testHelpers.ts` close/open the real WebSocket and are never
installed by a normal production build. The shared `openLiveApp` setup waits
for `window.__RUSTCHAT_E2E__` (bounded) before a spec uses it, so the unawaited
bootstrap import cannot race the tests.

**Build the backend binary once**, then run the live suite:
```bash
cd backend && cargo build --bin rustchat && cd ..
scripts/e2e-live-stack.sh run -- e2e/auth.spec.ts e2e/composer.spec.ts e2e/settings_parity.spec.ts e2e/dm-consistency.spec.ts e2e/websocket-disconnection.spec.ts --project=chromium
```

Set `E2E_SKIP_SERVICES=1` to use an already-running local Postgres/Redis/RustFS
(the default URLs are documented at the top of the script). The fast
`frontend-e2e` CI job runs `e2e/smoke.spec.ts` and needs no backend.

**Run the fast smoke spec only:**
```bash
cd frontend
npm run test:e2e -- e2e/smoke.spec.ts --project=chromium
```

**Update snapshots** (when intentional UI changes are made):
```bash
cd frontend
npx playwright test --update-snapshots
```

After updating snapshots, commit the new baseline files in `frontend/e2e/`.

### E2E quarantine and result policy

The checked policy lives in `frontend/e2e/quarantine.json`:

```json
{
  "expectedTests": 37,
  "quarantine": []
}
```

`expectedTests` is the deliberate number of tests in the five live specs. Update
it only when the suite intentionally changes. Every quarantined test must be
listed in `quarantine` with:

| Field | Meaning |
|---|---|
| `spec` | Spec file path, e.g. `e2e/dm-consistency.spec.ts` |
| `test` | Exact test title (or full `describe › test` title) |
| `owner` | Person/team accountable for fixing or renewing it |
| `expires` | ISO date (`YYYY-MM-DD`) after which the entry is invalid |
| `issue` or `reason` | Link/reference or short explanation |

`node scripts/check-e2e-quarantine.mjs` validates the metadata before the suite
(malformed JSON, bad `expectedTests`, missing fields, duplicate entries, or an
expired date).

`scripts/e2e-live-stack.sh` enables the Playwright JSON reporter for live runs
and, after **each** invocation, runs:

```bash
node scripts/check-e2e-results.mjs frontend/test-results/live-run-N.json
```

The checker fails if the report is missing/empty, the test count differs from
`expectedTests`, any test is `unexpected`/`flaky`, a test is skipped without a
matching quarantine entry, or an entry is unused/expired/malformed. It also
fails when executed tests are fewer than `expectedTests` minus the quarantined
skips, so losing `PLAYWRIGHT_LIVE=1` (which makes every spec skip through
`test.skip(!isLiveRun())`) cannot pass silently. Any test that actually skips in
a live run (via `test.skip`, `test.fixme`, or at runtime) must therefore have a
checked quarantine entry. Matching is exact: a bare test title, the documented
`describe › test` title, or the legacy file-prefixed full title is accepted,
while substrings, wildcards, and near misses are not.

`node scripts/test-e2e-results-checker.mjs [playwright-report.json]` is a
self-test for that matching. With no argument it uses a synthetic report; with
a live report path it uses the real suite nesting. It marks one described test
as skipped and verifies that the `describe › test` form is accepted as used and
that a near miss still fails.

Per-run reports are kept under
`frontend/test-results/`; Playwright artifacts use the
`test-results/artifacts` subdirectory so later runs do not delete earlier
reports.

Live Playwright runs use `retries: 0`; non-live runs keep the CI retry policy.
Quarantines must be renewed explicitly rather than extended implicitly.

---

## 6. Frontend Build Check

The frontend CI (`ci.yml`) runs `npm run build` as a build-time type check.

```bash
cd frontend
npm run build
```

Expected: exits 0 with no TypeScript errors.

---

## 6. CI Gates

| Workflow | What it runs | Required to merge | Triggers |
|---|---|---|---|
| `ci.yml` | `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --lib`, frontend dependency policy/format/lint/unit/build, Docker Compose validation and image dry-runs, frontend E2E | Yes | PR + push to `main` |
| `security.yml` | CodeQL, cargo audit, cargo deny, npm audit, dependency review | Yes | PR + push to `main` + weekly |
| `compat.yml` | Capability manifest, route inventory, contract tests/docs, contract schemas, and OpenAPI drift (including documented mobile paths missing from the router), aggregated as `Compatibility Complete` | Pending `Compatibility Complete` (RI-C06): the workflow runs on every PR, but live branch protection does not require that context yet | PR + push to `main` |
| `dco.yml` | DCO sign-off verification | Yes | PR + push to `main` |
| `integration.yml` | Full backend integration tests with live DB/Redis/S3 behind an always-running `Backend Integration Tests` gate | Yes (pending live application; suite runs only for backend/compose changes) | Every PR + push to `main` + nightly schedule + manual |
| `docker-publish.yml` | Multi-arch Docker build + push to GHCR | N/A | Push to `main` and tag push |
| `release.yml` | Changelog generation + GitHub Release + container images | N/A | `v*` tag push only |

RustSec advisory checks in `security.yml` run against a pinned database; see [advisory-refresh.md](./advisory-refresh.md) for the pin, the scheduled drift report, and the refresh procedure.

**Backend integration merge gate:** the full integration suite takes several minutes and requires live infrastructure, so it stays path-filtered. `integration.yml` starts on every pull request, but the heavy `Backend Integration Suite` runs only when `backend/**`, `docker-compose.integration.yml`, or the integration workflow changed. The always-running `Backend Integration Tests` job is the stable merge context: on a PR it passes a skipped suite only when change detection succeeded and found no relevant changes, and it fails closed when the suite was required but skipped, failed, cancelled, or never produced a result. On `push`, `schedule`, and `workflow_dispatch` the suite is always required. The context is pending live application to branch protection; see [`ci-gates.md`](./ci-gates.md) and [`github-protection.md`](../github-protection.md). PRs still run `cargo test --lib` (unit tests) for fast feedback.

---

## 7. Test Requirements by Risk Tier

Per `.governance/risk-tiers.yml`:

| Tier | Tests required | Notes |
|---|---|---|
| `standard` | Recommended | Typos, UI polish, CI improvements |
| `elevated` | **Mandatory** | Auth, permissions, API behavior, schema, compat paths |
| `architectural` | **Mandatory** | Architecture changes, storage model, protocol changes |

For elevated changes to the compat surface: compat contract tests must pass. For auth changes: backend integration tests covering the auth paths must pass.

---

## 8. Running the Full Test Suite Locally

### Fast checks (no infrastructure needed)

```bash
# Backend unit tests
cd backend && cargo test --lib

# Backend formatting + linting
cd backend && cargo fmt --all -- --check && cargo clippy --all-targets --all-features -- -D warnings

# Frontend build check
cd frontend && npm ci --ignore-scripts && npm run apply:dependency-patches && npm run build
```

### Integration tests (requires Docker)

```bash
# 1. Start test infrastructure
docker compose -f docker-compose.integration.yml up -d

# 2. Wait for services (or use your own wait tool)
# PostgreSQL on 127.0.0.1:55432
# Redis on 127.0.0.1:56379
# S3 (RustFS) on 127.0.0.1:59000

# 3. Run backend integration tests
cd backend
export RUSTCHAT_TEST_DATABASE_URL=postgres://rustchat:rustchat@127.0.0.1:55432/rustchat
export RUSTCHAT_TEST_REDIS_URL=redis://127.0.0.1:56379/
export RUSTCHAT_TEST_S3_ENDPOINT=http://127.0.0.1:59000
export RUSTCHAT_TEST_S3_ACCESS_KEY=testaccesskey
export RUSTCHAT_TEST_S3_SECRET_KEY=testsecretkey
export RUSTCHAT_TEST_S3_BUCKET=test-bucket
cargo test --no-fail-fast

# 4. Clean up
docker compose -f docker-compose.integration.yml down -v
```

### E2E tests (requires full stack running)

```bash
# Start the full application first:
#   docker compose up -d --build
# Then run Playwright:
cd frontend
npx playwright test
```

For environment setup details see [Local Setup](./local-setup.md).
