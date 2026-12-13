# Epic E4 — Verification Gates

**Goal:** CI proves behaviour, not just compilation and 200s.
**Depends on:** E1 (manifest/contract shape).
**Exit gate:** P5.
**Target:** 4 weeks (parallel with E1/E2).

## Tasks

### E4-T1 — Integration tests required on PR
- **Scope:** `.github/workflows/ci.yml`, `.github/workflows/integration.yml`,
  `docs/development/ci-gates.md`, `docs/github-protection.md`.
- **Deliverable:** `Backend Integration Tests` becomes a required context for
  backend changes; aggregate gate fails if a required job is skipped.
- **Tests:** negative test that a skipped integration job fails the aggregate.
- **Risk:** elevated (CI policy). Maintainer approval.

### E4-T2 — Real-backend E2E for all specs
- **Scope:** `frontend/e2e/**`, `.github/workflows/ci.yml`,
  `frontend/playwright.config.ts`.
- **Deliverable:** all five specs run against a live stack, not mocks; flaky
  specs fixed or quarantined with an owner.
- **Tests:** suite green twice consecutively.
- **Risk:** standard/elevated.

### E4-T3 — Compatibility contract gate
- **Scope:** `.github/workflows/compat.yml`, `tools/mm-compat/**`,
  `backend/compat/**`, `backend/tests/`.
- **Deliverable:** CI fails on route-inventory drift, manifest inconsistency and
  contract-schema violations; `backend/compat/tests/contract_validation.rs`
  becomes a real test target.
- **Tests:** deliberate drift PR check documented and verified.
- **Risk:** elevated (compat tooling).

### E4-T4 — Migration matrix from the current release
- **Scope:** `scripts/migration-matrix.sh`, `.github/workflows/ci.yml`.
- **Deliverable:** upgrade path is `v0.5.1 → HEAD` (not `v0.4.1`); base tag
  updated per release.
- **Tests:** matrix job green; a deliberately broken migration fails.
- **Risk:** standard.

### E4-T5 — Backup/restore evidence on every release candidate
- **Scope:** `.github/workflows/ci.yml`, `scripts/backup-restore-check.sh`.
- **Deliverable:** restore verification runs for release candidates regardless
  of path filters.
- **Tests:** job green on a release branch.
- **Risk:** standard.

### E4-T6 — Remove test debt
- **Scope:** `backend/tests/test_entity_registration.rs` and remaining
  `#[ignore]` DB tests.
- **Deliverable:** ignored tests either run in the integration job or are
  deleted with a reason; no silent skip.
- **Tests:** count of `#[ignore]` is zero or listed in an allowlist.
- **Risk:** standard.

## Exit checklist

- [x] T1 integration required
- [x] T2 real E2E green
- [x] T3 compat gate fails on drift
- [x] T4 matrix from v0.5.1
- [x] T5 restore evidence
- [x] T6 no unowned ignored tests
- [x] P5 gate demonstrated

Evidence for each item is recorded in
[`docs/development/ci-gates.md`](../../../development/ci-gates.md#e4--p5-evidence-2026-12-13).
