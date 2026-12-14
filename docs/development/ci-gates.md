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

A PR may merge into `main` only after branch protection on `main` (required
reviews, CODEOWNERS, conversation resolution) and these stable required
status-check contexts pass:

| Context | Workflow | Proven property |
|---|---|---|
| `CI Complete` | `ci.yml` (aggregate) | backend/frontend/push-proxy build, lint, unit, e2e, docker validate, release build, migration matrix (RI-C07), backup/restore evidence (P006 recovery) |
| `Security Complete` | `security.yml` (aggregate) | CodeQL, cargo-audit, cargo-deny, npm-audit (high), dependency-review |
| `Backend Integration Tests` | `integration.yml` (always-running gate) | backend integration suite on backend/compose changes; fails closed when a required suite is skipped, failed, cancelled, or missing |
| `Compatibility Complete` | `compat.yml` (aggregate) | capability manifest, route inventory, contract tests/docs, contract schemas, OpenAPI drift, documented mobile paths missing from the router |
| `dco-check` | `dco.yml` | every commit signed off per DCO |

The required set is `CI Complete`, `Security Complete`,
`Backend Integration Tests`, `Compatibility Complete`, and `dco-check`. It was
applied to live `main` protection on 2026-12-13 (RI-C06) and
`scripts/verify-protection.sh` passes against the live repository; see
[`docs/github-protection.md`](../github-protection.md) for the verification
record.

`Backend Integration Tests` is the stable merge context from `integration.yml`
(RI-C06). The workflow starts on every pull request, but the heavy
`Backend Integration Suite` runs only when `backend/**`,
`docker-compose.integration.yml`, or the integration workflow changed. The
always-running `Backend Integration Tests` gate applies
`scripts/integration-gate.sh`: a skipped suite passes only on a pull request
whose change detection succeeded and found no relevant changes. A skipped
suite is a failure on every non-PR event and on PRs where the suite was
required; failures, cancellations, and missing results always fail. This
context is required on `main` since 2026-12-13.

`Compatibility Complete` is the stable compatibility-gate context (RI-C06). It
is always-running and aggregates the `capabilities` and `analyze` jobs, so a
failed or skipped member cannot be masked. It is required on `main` since
2026-12-13; `scripts/verify-protection.sh` checks the live set.

### Compatibility gate

`compat.yml` runs for every pull request, and `Compatibility Complete` is the
single stable context that blocks merge. The `capabilities` job validates the manifest and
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

### Observability endpoints

`backend/tests/observability.rs` runs in the `Backend Integration Suite` (part
of the required `Backend Integration Tests` context) and enforces the
operational-surface contract:

| Route | Access |
|---|---|
| `/api/v1/health/live`, `/api/v1/health/ready` | public, unchanged |
| `/api/v1/health/metrics` (Prometheus), `/api/v1/health/stats` (JSON) | `Authorization: Bearer $RUSTCHAT_METRICS_TOKEN` |

When `RUSTCHAT_METRICS_TOKEN` is unset both operational routes return `404`
rather than `401`, so an unconfigured deployment does not advertise them.
With a token configured, a missing or wrong credential returns `401` with a
`WWW-Authenticate: Bearer` challenge, and scrapes must send the bearer header.
The same test file asserts that parameterised routes are labelled by router
template (one bounded label set, never the raw URI) and that a `/metrics`
scrape refreshes the DB-pool gauges. This changes no API contract beyond
authentication of those two operational routes.

### Observability asset checker (non-member)

`deploy/observability/` contains deploy-only Prometheus recording/alerting
rules, an Alertmanager example, a Grafana dashboard and a scrape README. None
of it is wired into the application; the assets are examples an operator copies
into their own Prometheus/Grafana stack.

`scripts/check-observability-assets.sh` is a fail-closed static checker for
those assets. It validates YAML/JSON syntax, asserts that every metric
referenced by `rules.yml`, `alerts.yml` or the dashboard is registered in
`backend/src/telemetry/metrics.rs` (histogram `_bucket`/`_sum`/`_count` names
map to the base name), requires the stable `${DS_PROMETHEUS}` datasource
variable with no hard-coded UID, requires the named alerts to carry
`severity`, `for` and a `runbook_url`, and requires the scrape README to carry
the Bearer-token/404/401 and Alertmanager guidance. It also checks the
PromQL shape used by these assets: `status` must use an exact class value
(not `status=~"5.."`), `histogram_quantile` must aggregate with
`sum by (le, ...)`, selector and aggregation labels must exist on the
referenced metric family, and alert annotation placeholders must be produced
by the alert expression.
`scripts/test-observability-assets.sh` is its database-free mutation suite:
23 cases cover a renamed/missing metric, recording-rule drift, a
`status=~"5.."` selector, a `histogram_quantile` without `sum by (le)`, a
selector/aggregation label missing from the metric family, an annotation
referencing a dropped label, invalid YAML/JSON, a malformed rule group, a
hard-coded datasource UID, missing alerts/severity/`for`/runbook, missing auth
guidance, a missing Alertmanager sample, an undocumented readiness gap and a
missing rules file.

The checker and its tests are also run locally as:

```bash
bash scripts/check-observability-assets.sh
bash scripts/test-observability-assets.sh
```

The observability asset checker is **not** a required `CI Complete` member:
no new job or required status-check context is added, and the `ci-complete`
`needs:` list is unchanged. It runs as additional steps inside the existing
`Repository Integrity` job, so a regression surfaces through that
already-required member without changing gate membership. The readiness alert
is intentionally absent from `alerts.yml` because the backend exports no
readiness metric; the documented fallback (external blackbox probe) is covered
by the checker so the gap cannot silently turn into an invented metric name.

## Promotion gate

Required before a moving development alias (`main`, `nightly`, `nightly-*`) or
a moving artifact may represent a merged `main` commit as **promoted/healthy**.

| Context | Reason |
|---|---|
| `CI Complete` | build/test integrity |
| `Security Complete` | dependency/security integrity |
| `dco-check` | provenance of the commit |
| `Backend Integration Tests` | post-merge integration health (nightly, on `main`); also the fail-closed merge context on every PR |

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

## E4 / P5 evidence (2026-12-13)

P5 — "integration, compatibility contract and real E2E are merge-required" —
is demonstrated by the evidence below. It is recorded here so the claim can be
re-checked rather than taken on trust.

| Gate | Live requirement | Evidence |
|---|---|---|
| Integration | `Backend Integration Tests` required and always-running; heavy suite conditional on backend/compose changes | `scripts/test-gate-propagation.sh` (33 cases); PR #496 (no backend changes) passed `Backend Integration Tests` ([job 150862075953](https://github.com/kubedoio/rustchat/actions/runs/49045552324/job/150862075953)) with `Backend Integration Suite` skipped; the negative matrix proves a backend PR with a skipped suite is red |
| Compatibility | `Compatibility Complete` required and always-running | `python3 tools/mm-compat/check_route_drift.py` passes on `main`; adding a non-allowlisted implemented inventory row (`GET /e4-drift-negative-proof`) exits 1; removing a required contract-schema field (`roles` from `user.schema.json`) exits 1 |
| Real E2E | Five specs run against the live stack, twice consecutively, with per-run result checks | PR #496 `Frontend E2E (Live Stack)` ([job 150862146751](https://github.com/kubedoio/rustchat/actions/runs/49045552243/job/150862146751)): `E2E_RUNS: 2`, run 1 `37 passed (4.3m)` and run 2 `37 passed (4.2m)`, each followed by `e2e results: OK (37 tests: 37 executed, 0 quarantined skip(s); expectedTests=37; checked …/live-run-N.json)` |
| Migration base | Matrix defaults to the `VERSION`-derived release tag | `Migration Matrix` job in `CI Complete` |
| Release recovery | `Restore Evidence (P006)` runs on every `v*.*.*` tag, independent of path filters | `Backup Restore` on post-merge `main` run [49045512797](https://github.com/kubedoio/rustchat/actions/runs/49045512797) passed; the same script was run locally against PostgreSQL 16 (96 migrations, dump → fresh-database restore → identical schema/bookkeeping/data/integrity). The tag-scoped release job is defined in `release.yml` and runs at the next release candidate |

`scripts/verify-protection.sh` is the authoritative check that the live branch
protection matches this document; its recorded 2026-12-13 output is in
[`docs/github-protection.md`](../github-protection.md).
