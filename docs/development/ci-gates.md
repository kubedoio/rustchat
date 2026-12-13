# CI Gates: Merge, Promotion, Release

Canonical definition of RustChat's three distinct repository-health states
(ADR-006 §1, RI-C01). This document is the source of truth for the required
check sets; `.github/workflows/*.yml` and `docs/github-protection.md` must match
it.

These three states must not be collapsed into one misleading "green" job.

## Why three states

1. **Mergeable** — the pull request satisfies the protected merge-gate set.
2. **Promotable main** — the merged commit has also satisfied the required
   post-merge health checks used for moving development aliases/artifacts.
3. **Releasable** — the exact release candidate satisfies the release-gate set,
   including release-only migration/recovery evidence.

A post-merge integration/recovery failure does not retroactively unmerge a PR;
it marks `main` **degraded / not promotable** and blocks moving aliases and
releases until repaired.

## Merge gate

Once the pending RI-C06 gate-set change is applied, a PR may merge into `main`
only after branch protection on `main` (required reviews, CODEOWNERS,
conversation resolution) and these stable required status-check contexts pass:

| Context | Workflow | Proven property |
|---|---|---|
| `CI Complete` | `ci.yml` (aggregate) | backend/frontend/push-proxy build, lint, unit, e2e, docker validate, release build, migration matrix (RI-C07), backup/restore evidence (P006 recovery) |
| `Security Complete` | `security.yml` (aggregate) | CodeQL, cargo-audit, cargo-deny, npm-audit (high), dependency-review |
| `Backend Integration Tests` (pending application — RI-C06) | `integration.yml` (always-running gate) | backend integration suite on backend/compose changes; fails closed when a required suite is skipped, failed, cancelled, or missing |
| `Compatibility Complete` (pending application — RI-C06) | `compat.yml` (aggregate) | capability manifest, route inventory, contract tests/docs, contract schemas, OpenAPI drift, documented mobile paths missing from the router |
| `dco-check` | `dco.yml` | every commit signed off per DCO |

The final post-application required set is `CI Complete`, `Security Complete`,
`Backend Integration Tests`, `Compatibility Complete`, and `dco-check`.

`Backend Integration Tests` is the stable merge context from `integration.yml`
(RI-C06). The workflow starts on every pull request, but the heavy
`Backend Integration Suite` runs only when `backend/**`,
`docker-compose.integration.yml`, or the integration workflow changed. The
always-running `Backend Integration Tests` gate applies
`scripts/integration-gate.sh`: a skipped suite passes only on a pull request
whose change detection succeeded and found no relevant changes. A skipped
suite is a failure on every non-PR event and on PRs where the suite was
required; failures, cancellations, and missing results always fail. The live
branch protection does **not** yet require this context; the orchestrator
applies it only after this gate-set change is approved and merged.

`Compatibility Complete` will be the stable compatibility-gate context
(RI-C06). It is always-running and aggregates the `capabilities` and `analyze`
jobs, so a failed or skipped member cannot be masked. The live branch
protection does **not** yet require it; the orchestrator applies the context
only after this gate-set change is approved and merged. See
[`docs/github-protection.md`](../github-protection.md) for the pending
application record. Until it is applied live, do not describe the context as
enforced branch protection. `scripts/verify-protection.sh` also encodes the
post-RI-C06 set, so its required-context check is expected to fail until the
orchestrator applies the change.

### Compatibility gate

`compat.yml` runs for every pull request. Once the pending RI-C06 branch
protection change is applied, `Compatibility Complete` is the single stable
context that blocks merge. The `capabilities` job validates the manifest and
documentation (`validate_capabilities.py --check`/`--strict`,
`check_contract_tests.py`) and the contract schemas
(`check_contract_schemas.py`). The `analyze` job downloads the Mattermost
OpenAPI baseline, generates the report, and then runs
`check_route_drift.py`; it fails on non-allowlisted route-inventory,
manifest/inventory, OpenAPI, or documented-mobile-path drift, including
concrete mobile IDs that match a documented `{param}` template.
`backend/compat/tests/contract_validation.rs` is a real Cargo test target and
runs in the normal `cargo test --all-targets` integration build.

Known pre-existing mismatches are listed explicitly in
`tools/mm-compat/route_drift_allowlist.json`; every entry carries a reason and
becomes a failure once it is no longer needed. There is no prefix or wildcard
allowlist.

To prove the gate locally, introduce a deliberate drift in a scratch copy (not
in the commit) and run the matching check:

```bash
# Drop a required field from a scratch copy of the user schema.
cp -r backend/compat/contracts /tmp/broken-contracts
# edit /tmp/broken-contracts/user.schema.json to remove "roles" from required
python3 tools/mm-compat/check_contract_schemas.py \
  --contracts-dir /tmp/broken-contracts

# After generating the OpenAPI baseline, point --inventory at a scratch CSV
# containing an extra implemented=yes row and run check_route_drift.py.
```

The compat tooling unit tests exercise the same negative cases:
`python3 -m unittest discover -s tools/mm-compat/tests`.

## Promotion gate

Required before a moving development alias (`main`, `nightly`, `nightly-*`) or
a moving artifact may represent a merged `main` commit as **promoted/healthy**.

| Context | Reason |
|---|---|
| `CI Complete` | build/test integrity |
| `Security Complete` | dependency/security integrity |
| `dco-check` | provenance of the commit |
| `Backend Integration Tests` | post-merge integration health (nightly, on `main`); also the fail-closed merge context on every PR (pending live application, RI-C06) |

Enforcement: `.github/workflows/promote.yml` runs `scripts/promotion-gate.sh`
against the exact commit and refuses to advance any moving alias unless every
promotion-required check is completed and green. SHA-scoped diagnostic images
produced by `docker-publish.yml` on push are **not** promoted aliases.

Promotions also serialize through a workflow-level concurrency group, and a
`workflow_run` promotion whose target is no longer the head of `main` exits
successfully without moving any alias (the newer commit is responsible for the
aliases); explicit `workflow_dispatch` backfills are exempt from the tip check
but publish only the immutable `nightly-<sha>` tag, never the shared `main` /
`nightly` aliases. The release/promotion alias policy is guarded statically by
`scripts/check-alias-policy.sh`.

### Workflow lint (PR level)

Every pull request runs the `Workflow Lint` job in `ci.yml`, which is part of
the required `CI Complete` check. It runs three guards against the workflow
sources:

| Step | Guard |
|---|---|
| `actionlint -no-color` | GitHub Actions syntax/semantics (`go install ...@v1.7.12`, immutable via the Go module proxy/sumdb) |
| `scripts/check-alias-policy.sh` | allowlisted `release.yml` / `promote.yml` tag sets plus a repo-wide scan for ungated or dynamic moving release aliases in `tags:` / `flavor:` inputs |
| `scripts/test-alias-policy.sh` | positive/negative regression cases for the policy checker itself |

The Release workflow's `validate` job re-runs `scripts/check-alias-policy.sh`
against the exact tagged commit, so a bypass that lands through a direct push
to a tag still fails the release gate.

## Release gate

Required before a stable or release-candidate artifact is published from the
exact candidate commit. Enforced by `.github/workflows/release.yml`:

| Context / evidence | Purpose |
|---|---|
| `CI Complete` | build/test integrity of the exact commit |
| `Security Complete` | dependency/security integrity of the exact commit |
| `dco-check` | provenance |
| `Backend Integration Tests` | post-merge integration health |
| version/changelog validation | VERSION/Cargo.toml/package.json/CHANGELOG agreement |
| alias policy (`scripts/check-alias-policy.sh`) | prereleases cannot move `X.Y`/`latest`; promotions serialize |
| migration upgrade matrix (RI-C07, P006) | empty→HEAD and latest-stable→HEAD readiness |
| restore evidence (P006) | `Restore Evidence (P006)` in `release.yml` runs `scripts/backup-restore-check.sh` on the exact `v*.*.*` tag regardless of changed paths; image publication and the GitHub Release depend on it |
| Buzz deterministic compatibility (RI-C08, P007) | **Planned — not yet enforced in the release gate.** No Buzz compatibility job exists in `release.yml` or `ci.yml` at this revision. |

Migration/recovery evidence (RI-C07, P006) is continuously proven by jobs in
`ci.yml` that feed the required `CI Complete` check. The migration matrix
(RI-C07) is now a required CI job: `Migration Matrix` in `ci.yml` runs
`scripts/migration-matrix.sh` on every change to `backend/migrations/**`,
proving empty→HEAD and latest-published-stable→HEAD convergence with
repository-critical column readiness checks. The upgrade base follows the
repository `VERSION` file (default `v<version>`), so it moves with each
release; `MIGRATION_MATRIX_TAG` remains an explicit override.

Backup/restore recovery evidence (P006) is proven at two levels. For
change-level feedback, the path-filtered `Backup Restore` job in `ci.yml` runs
`scripts/backup-restore-check.sh` on every change to `backend/migrations/**`,
the script, or the CI workflow. Independently, the `Restore Evidence (P006)`
job in `release.yml` runs the same check on every `v*.*.*` tag push, against
the exact tagged commit, regardless of which paths changed; `docker-release`
and the GitHub Release job depend on it, so a failed restore blocks the
release. The check applies all migrations, seeds representative data, takes a
custom-format `pg_dump`, restores it into a fresh database, and asserts that
schema objects, sqlx migration bookkeeping, row counts, content checksums, and
referential integrity are identical after the round trip — the same procedure
documented for operators in `docs/operations/runbook.md`.

Buzz deterministic compatibility (RI-C08, P007) is **planned but not yet
enforced**: at this revision neither `release.yml` nor `ci.yml` contains a Buzz
compatibility job, so the release gate above can pass without one. Activating
RI-C08 requires a future workflow change plus matching updates to this document
and `docs/github-protection.md` under the change procedure below.

## Verification

```bash
# Deterministic negative tests for failure propagation (RI-C01/RI-C03):
scripts/test-gate-propagation.sh

# Database-free migration-matrix diagnostic regression test (exit-code contract):
scripts/test-migration-matrix-diagnostics.sh
```

This harness runs in CI as part of the `Security Regression Guards` job on
every run, so a regression in the aggregate or promotion-gate logic fails the
`CI Complete` required check.

The same job runs `scripts/test-migration-matrix-diagnostics.sh`, a
database-free regression test for the migration matrix's schema-diff
diagnostics. A fake `pg_dump` serving fixtures proves that schema differences
exit 1 with a bounded unified diff, `pg_dump` failures are reported explicitly,
PostgreSQL 18 `\restrict`/`transaction_timeout` dump noise is normalized, and
the old `diff | head` pipeline would surface its raw SIGPIPE/pipe status
(141/2) rather than being masked as a generic `fail()` exit 1. Throwaway git
fixtures also prove that a modified or deleted migration fails the append-only
guard, and that a stale `VERSION`-derived base tag or a stale pinned fallback
(belonging to another release) fails before any Postgres call. Static checks
cover both `scripts/migration-matrix.sh` and
`scripts/lib/schema-diff.sh`, and the `migrations` path filter runs the
DB-backed `Migration Matrix` job when either file changes.

## Change procedure

Any change to a gate set must update this document, the corresponding workflow,
and `docs/github-protection.md` in the same PR (RI-C06).
