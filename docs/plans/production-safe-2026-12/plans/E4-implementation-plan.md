# E4 — Verification Gates Implementation Plan

**Epic:** [E4](../epics/E4-verification-gates.md)
**Exit gate:** P5 — integration, compatibility contract and real E2E are
merge-required.
**Owner:** orchestrator (`@senolcolak`); one subagent per task.
**Baseline:** `main` @ `7632d823` (E3 complete).

## 1. Goal

CI must prove behaviour, not just compilation and 200s. E4 turns three
advisory signals into merge gates:

1. backend integration tests for backend changes;
2. the compatibility manifest/route/schema contract; and
3. E2E journeys driven against a real backend, not route mocks.

It also removes the two remaining verification loopholes: the migration matrix
still starts from `v0.4.1`, and release candidates can skip backup/restore
evidence because the job is path-filtered.

## 2. Audit at baseline

| Task | Actual state | Required change |
|---|---|---|
| T1 | `Backend Integration Tests` is advisory and path-filtered; the merge gate is `CI Complete` + `Security Complete` + `dco-check`; `ci-aggregate.sh` treats `skipped` as acceptable | A non-skippable integration context for backend changes, plus a negative test |
| T2 | CI runs only `e2e/auth.spec.ts` on chromium; it mocks 21 API routes, composer mocks 3, settings mocks 22; dm/ws specs are not run and assume helpers that do not exist in `src/` | A live-stack harness and real-backend specs, delivered as two stacked PRs |
| T3 | `validate_capabilities.py` and `check_contract_tests.py` run in `compat.yml`, but the workflow is not required; the OpenAPI `analyze` job only uploads reports; `backend/compat/tests/contract_validation.rs` has no Cargo target | Fail on drift/schema violations and make the contract a merge gate |
| T4 | `migration-matrix.sh` defaults to `v0.4.1` with a pinned fallback SHA | Default to `v0.5.1`, pin its commit, guard the release version |
| T5 | `Backup Restore` only runs when migrations/script/CI files change; release gate only waits for existing checks | Run restore evidence on every release candidate |
| T6 | 13 placeholder `#[ignore]` tests in `test_entity_registration.rs`, 1 ignored fixture test, 1 intentional performance test | Delete/convert placeholders, allowlist the intentional ignore, add a guard |

## 3. Decisions

- **D1 — T1 gate shape.** `integration.yml` runs on every PR. A small
  `detect-changes` job sets `backend`/`compose`; the heavy
  `backend-integration` suite is conditional. A final, always-running
  `Backend Integration Tests` gate job consumes the suite result and *fails when
  the suite was skipped while backend changes were detected*. The gate job is
  the stable required context, so it can never be silently skipped.
- **D2 — T2 split.** T2a delivers the live-stack harness plus `auth` and
  `composer`. T2b delivers `settings`, `dm` and `websocket` with an explicit
  flake/quarantine policy. Each spec must use the real backend; route-mocked
  variants are removed rather than kept as a parallel suite.
- **D3 — T3 gate shape.** `contract_validation.rs` becomes a real Cargo test
  target. `compat.yml` gains an always-running `Compatibility Complete`
  aggregate that fails on manifest drift, route-inventory drift, OpenAPI drift
  and contract-schema violations. That aggregate becomes a required context.
- **D4 — T4 base version.** The matrix derives its default base from `VERSION`
  (`v$(cat VERSION)`) and pins the matching commit as a fallback. A mismatch
  between the default and `VERSION` is a CI error, so the base moves with every
  release.
- **D5 — T5 release evidence.** Release candidates run restore evidence from
  `release.yml` on the exact tagged commit, independent of path filters. The
  same script remains path-filtered in `ci.yml` for change-level feedback.
- **D6 — T6 allowlist.** Deleted placeholders are removed with a comment
  explaining they never asserted anything. The intentional performance test is
  the only allowlisted `#[ignore]`, with a reason and an owning command.
  `scripts/check-ignored-tests.sh` fails on any unlisted or stale allowlist
  entry.
- **D7 — Gate-set changes.** T1, T3 and T5 change the merge/release gate set.
  Each PR updates `docs/development/ci-gates.md` and
  `docs/github-protection.md` in the same change (RI-C06), and the required
  contexts are applied with the GitHub API only after the PR is approved.

## 4. Delivery order

| Order | Task | Branch | Why this order |
|---|---|---|---|
| 1 | T4 | `prod-safe/E4/T4-migration-base` | Small, no gate-set change |
| 2 | T5 | `prod-safe/E4/T5-release-recovery` | Release gate, independent of E2E |
| 3 | T6 | `prod-safe/E4/T6-test-debt` | Removes noise before new gates |
| 4 | T3 | `prod-safe/E4/T3-compat-gate` | Independent of E2E |
| 5 | T1 | `prod-safe/E4/T1-integration-gate` | Landed before T2a; adds the required integration context |
| 6 | T2a | `prod-safe/E4/T2a-live-e2e-harness` | Builds the live-stack harness on the applied gate set |
| 7 | T2b | `prod-safe/E4/T2b-live-settings-dm-ws` | Stacks on T2a |
| 8 | P5 | `prod-safe/E4/T7-p5-evidence` | Epic/docs evidence once all gates are live |

All branches are cut from `main` after the previous PR merges; T2b stacks on
T2a. Every PR is reviewed by a review subagent before creation and by the
required code owner before merge.

## 5. Task designs

### E4-T4 — Migration matrix from the current release

**Files:** `scripts/migration-matrix.sh`,
`scripts/test-migration-matrix-diagnostics.sh`, docs comments.

**Changes:**

1. Replace the hard-coded default `v0.4.1` with a derived
   `v${VERSION}` default (read from the repository `VERSION` file), while
   keeping `MIGRATION_MATRIX_TAG` as an explicit override.
2. Pin the `v0.5.1` commit as `BASE_TAG_FALLBACK_SHA`; document that the pin
   moves with the default.
3. Fail before touching Postgres when the default base tag does not match
   `VERSION` (catches a forgotten bump) or when neither the tag nor the pin
   exists.
4. Extend the database-free diagnostics test with a case proving a modified
   migration since the base fails the append-only guard, and a case proving a
   stale default/tag mismatch fails.

**Acceptance:** `scripts/test-migration-matrix-diagnostics.sh` passes; a local
DB-backed run with `MIGRATION_MATRIX_TAG=v0.5.1` passes; a deliberately broken
migration fails with the append-only message.

**Risk:** standard.

### E4-T6 — Remove test debt

**Files:** `backend/tests/test_entity_registration.rs`,
`backend/tests/fixtures/mod.rs`, `backend/tests/test_api_key_auth.rs`,
`scripts/check-ignored-tests.sh` (new), `.github/workflows/ci.yml`,
`scripts/test-check-ignored-tests.sh` (new).

**Changes:**

1. Delete `test_entity_registration.rs`: all 13 tests are placeholder bodies
   (several are empty) and assert nothing. The entity-registration behaviour is
   covered by `test_api_key_auth.rs` and the admin/entity integration tests; if
   a gap is found, port the missing assertion into an existing real test rather
   than keeping a stub.
2. Remove the ignored `fixtures` self-test or convert it to a real
   `#[sqlx::test]` that executes `seed_data.sql` against the test database.
3. Keep `test_api_key_auth_performance_with_entities` ignored, with a stable
   allowlist entry naming the reason and the manual command.
4. Add `scripts/check-ignored-tests.sh` with an allowlist (file, test name,
   reason). It fails on:
   - an `#[ignore]` not in the allowlist;
   - an allowlist entry with no matching ignored test;
   - a missing reason.
5. Add a self-test with positive/negative fixtures and run both from the
   existing `Security Regression Guards` job.

**Acceptance:** `rg '#\[ignore' backend/tests backend/src` matches only
allowed entries; the guard and its self-test pass; `cargo test --lib` and the
affected integration target compile.

**Risk:** standard.

### E4-T3 — Compatibility contract gate

**Files:** `backend/Cargo.toml`, `backend/compat/tests/contract_validation.rs`,
`.github/workflows/compat.yml`, `tools/mm-compat/check_contract_schemas.py`
(new), `tools/mm-compat/tests/test_check_contract_schemas.py` (new),
`docs/development/ci-gates.md`, `docs/github-protection.md`.

**Changes:**

1. Add a `[[test]]` target for `contract_validation` so the existing validators
   and their tests are compiled and run by `cargo test --all-targets`.
2. Add `check_contract_schemas.py`: validates every
   `backend/compat/contracts/*.schema.json` is well-formed JSON Schema, every
   schema is referenced by the contract docs/tests, and representative payloads
   from the contract tests have the required fields. Deliberate drift (drop a
   required field or an unknown schema) must fail.
3. Make the OpenAPI `analyze` job fail on route-inventory drift instead of only
   uploading a report. The baseline diff (`capture` not in OpenAPI, plus
   RustChat routes not in the manifest) becomes an error budget with an
   explicit, reviewed allowlist if needed.
4. Add an always-running `Compatibility Complete` job that aggregates
   `capabilities` and `analyze`, and make it a required context. Update the gate
   docs in the same PR.
5. Verify `check_contract_tests.py --cargo-test-list` finds the new target in
   the integration job.

**Acceptance:** removing a manifest entry, renaming a route, or dropping a
required schema field fails the compat workflow; `cargo test --test
contract_validation` passes; docs and manifest stay in sync.

**Risk:** elevated (compat tooling and gate set).

### E4-T5 — Backup/restore evidence on every release candidate

**Files:** `.github/workflows/release.yml`,
`.github/workflows/ci.yml` (input wiring if needed),
`docs/development/ci-gates.md`, `docs/github-protection.md`.

**Changes:**

1. Add a `recovery-evidence` job to `release.yml` on the exact tag that starts
   Postgres and runs `scripts/backup-restore-check.sh`, regardless of changed
   paths.
2. Make the release `gate` job depend on `recovery-evidence` (or add the
   evidence job to the release gate's required evidence) so a failed restore
   blocks publication.
3. Keep the path-filtered `Backup Restore` job in `ci.yml` for change-level
   feedback; document the two roles (continuous vs release-candidate).
4. Optionally add a `workflow_dispatch` input to release for a dry run.

**Acceptance:** a tag/RC dry run executes the restore check even when no
migration file changed; a deliberately corrupted dump fails the gate.

**Risk:** standard.

### E4-T2a — Live-stack E2E harness

**Files:** `docker-compose.e2e.yml` (new or extend
`docker-compose.integration.yml`), `frontend/playwright.config.ts`,
`frontend/e2e/auth.spec.ts`, `frontend/e2e/composer.spec.ts`,
`frontend/e2e/support/**` (new), `.github/workflows/ci.yml`.

**Changes:**

1. Add a deterministic live stack: Postgres, Redis, S3 (RustFS), the backend
   binary, and the frontend preview/dev server. Seed a bootstrap admin, a
   second user, one team, and two channels through the real API.
2. Add Playwright global setup that logs in through the real endpoint and
   stores the session, replacing hardcoded JWTs.
3. Convert `auth.spec.ts` and `composer.spec.ts` to the live stack: no
   `page.route('**/api/v1/**')` mocks, no fake WebSocket, real login and real
   message persistence.
4. Keep the existing chromium-only job for speed; add the live job behind the
   frontend/backend change filters.

**Acceptance:** `npm run test:e2e -- e2e/auth.spec.ts e2e/composer.spec.ts
--project=chromium` passes twice consecutively against the live stack.

**Risk:** elevated (CI runtime and flake).

### E4-T2b — Live-stack specs for settings, DM and WebSocket

**Files:** `frontend/e2e/settings_parity.spec.ts`,
`frontend/e2e/dm-consistency.spec.ts`,
`frontend/e2e/websocket-disconnection.spec.ts`,
`frontend/e2e/support/**`, `frontend/src/**` (test-only helpers),
`frontend/playwright.config.ts`.

**Changes:**

1. Convert settings parity to the real preferences endpoints; keep snapshots
   deterministic.
2. Convert DM consistency to two real users, a real DM channel, and real
   presence/custom-status updates.
3. Replace the missing `window.testHelpers` with a development/E2E-only helper
   module that exposes deterministic disconnect/reconnect and unread-count
   hooks, guarded by `import.meta.env.VITE_E2E`.
4. Add a quarantine policy: a flaky spec must be skipped with an owner and
   expiry, recorded in a checked file; no silent retries-only acceptance.
5. Run all five specs twice consecutively in CI before the suite is declared
   green.

**Acceptance:** all five specs pass twice consecutively against the live stack;
the flake allowlist is empty or has an owner/expiry.

**Risk:** elevated.

### E4-T1 — Integration required on PR

**Files:** `.github/workflows/integration.yml`,
`.github/workflows/ci.yml` (only if the reusable path is chosen),
`scripts/integration-gate.sh` (new),
`scripts/test-gate-propagation.sh`, `docs/development/ci-gates.md`,
`docs/github-protection.md`.

**Changes:**

1. Remove the PR path filter from `integration.yml`; add `detect-changes`
   with `backend` and `compose` outputs.
2. Rename the heavy job to `Backend Integration Suite` and make it conditional
   on those outputs.
3. Add an always-running `Backend Integration Tests` gate job that:
   - succeeds when the suite succeeded;
   - succeeds when backend changes were not detected and the suite was
     skipped;
   - **fails when backend changes were detected and the suite was skipped**;
   - fails on any non-success suite result.
4. Add `scripts/integration-gate.sh` and negative/positive tests in
   `scripts/test-gate-propagation.sh` (including the skipped-when-required
   case).
5. Add `Backend Integration Tests` to the required merge contexts and update
   both gate docs in the same PR.

**Acceptance:** a docs-only PR gets a green `Backend Integration Tests` gate
without running the suite; a backend PR with a skipped suite is red; the
negative tests pass.

**Risk:** elevated (CI policy and branch protection).

### E4-T7 — P5 evidence

**Files:** epic checklist, `docs/development/ci-gates.md`,
`docs/github-protection.md`, this plan.

**Changes:** record that the three gates are required, attach the two
consecutive green E2E runs, the compat drift negative test and the
release-recovery run, and check the E4 exit checklist.

**Recorded (2026-12-13):**

- Live required contexts: `CI Complete`, `Security Complete`,
  `Backend Integration Tests`, `Compatibility Complete`, `dco-check`, with
  `strict`; `scripts/verify-protection.sh` passes against the repository.
  The pasted output is in `docs/github-protection.md`.
- Integration: PR #496 (frontend/CI-only changes) passed the required
  `Backend Integration Tests` context
  ([150862075953](https://github.com/kubedoio/rustchat/actions/runs/49045552324/job/150862075953))
  while `Backend Integration Suite` was skipped; the gate-propagation matrix
  proves a skipped suite on a backend PR fails, and a failed `detect-changes`
  fails closed.
- Real E2E: PR #496's `Frontend E2E (Live Stack)` job
  ([150862146751](https://github.com/kubedoio/rustchat/actions/runs/49045552243/job/150862146751))
  ran with `E2E_RUNS: 2`: run 1 `37 passed (4.3m)`, run 2 `37 passed (4.2m)`,
  each followed by `e2e results: OK (37 tests: 37 executed, 0 quarantined
  skip(s); expectedTests=37; checked …/live-run-N.json)`.
- Compatibility drift: a clean `check_route_drift.py` run on `main` passes;
  appending a non-allowlisted `GET /e4-drift-negative-proof` inventory row
  exits 1; removing the required `roles` field from
  `backend/compat/contracts/user.schema.json` exits 1.
- Release recovery: the post-merge `Backup Restore` job on `main` (run
  49045512797) passed; `scripts/backup-restore-check.sh` was also executed
  locally against PostgreSQL 16 with 96 migrations and a full
  dump → fresh-database restore equality check. The tag-scoped
  `Restore Evidence (P006)` job runs on the next release candidate.
- Migration base: `Migration Matrix` derives `v0.5.1` from `VERSION` and is
  part of `CI Complete`.

## 6. Validation per task

1. Targeted test first (script test, `cargo test --test ...`, or the affected
   Playwright spec).
2. `cargo fmt --all -- --check` and `cargo clippy --all-targets
   --all-features -- -D warnings` for Rust changes.
3. `scripts/test-gate-propagation.sh` for any aggregate/gate change.
4. Full CI is the final proof; no PR is created with a known-red targeted
   test.
5. Review subagent pass before PR creation; required code-owner approval before
   merge.

## 7. Risks and mitigations

- **Runtime:** the live E2E stack adds build/startup time. Mitigate by caching,
  using the preview build, and keeping the live job path-filtered until T1
  makes it required.
- **Flake:** real WebSocket timing and snapshots can flake. Mitigate with the
  T2b quarantine policy, deterministic seeds, and two consecutive runs.
- **Gate deadlock:** a required context that is skipped can never turn green.
  D1's always-running gate prevents this; T1's negative test proves it.
- **Compat false positives:** the OpenAPI baseline may include known gaps.
  Mitigate with a reviewed, explicit allowlist and a drift-only failure rather
  than a blanket "all routes present" assertion.
- **Branch protection drift:** apply settings with the API only after the PR
  merges, then run `scripts/verify-protection.sh` and record the output.

## 8. Rollback

Each task is one PR and can be reverted independently. Gate-set changes are
reverted in the order T1 → T5 → T3; branch-protection contexts are removed via
the API in the same rollback. No migration or protocol change is involved in
E4.
