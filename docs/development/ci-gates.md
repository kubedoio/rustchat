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
| `CI Complete` | `ci.yml` (aggregate) | backend/frontend/push-proxy build, lint, unit, e2e, docker validate, production compose smoke, release build, migration matrix (RI-C07), backup/restore + object recovery evidence (P006) |
| `Security Complete` | `security.yml` (aggregate) | CodeQL, cargo-audit, cargo-deny, npm-audit (high), dependency-review, gitleaks secret scan, image/secret scanning policy |
| `Backend Integration Tests` | `integration.yml` (always-running gate) | backend integration suite on backend/compose changes; fails closed when a required suite is skipped, failed, cancelled, or missing |
| `Compatibility Complete` | `compat.yml` (aggregate) | capability manifest, route inventory, contract tests/docs, contract schemas, OpenAPI drift, documented mobile paths missing from the router |
| `dco-check` | `dco.yml` | every commit signed off per DCO |

The required set is `CI Complete`, `Security Complete`,
`Backend Integration Tests`, `Compatibility Complete`, and `dco-check`. It was
applied to live `main` protection on 2026-12-13 (RI-C06) and
`scripts/verify-protection.sh` passes against the live repository; see
[`docs/github-protection.md`](../github-protection.md) for the verification
record. The five required-context workflows also accept `merge_group` events
(added in #571). Live `main` currently has an active ruleset **"E6 temporary
merge queue"** (id `29695399`, `MERGE` strategy, no bypass actors), so PRs
targeting `main` must merge through the merge queue; see
[`docs/github-protection.md`](../github-protection.md) for its parameters and
intended-temporary status. `scripts/verify-protection.sh` does not yet verify
that ruleset. `Upgrade Rehearsal` is path-filtered/scheduled evidence and is
**not** a member of
`CI Complete` or any required context
([details](#upgrade-rehearsal-not-a-ci-complete-member)).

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

### Production Compose smoke

`ci.yml` also runs `Compose Smoke`, path-filtered by the `docker` change filter
(`docker-compose.prod.yml`, `.env.example`, the hardening checker and its tests,
the Dockerfiles, and the CI workflow). The job logs in to `ghcr.io` read-only
(`packages: read`), pulls the published `RUSTCHAT_VERSION` images, starts the
production stack with `--profile push`, waits for the frontend on
`http://localhost:8080` and `http://localhost:8080/api/v1/health/live`, prints
`docker compose ps`/logs on failure, and always tears the stack down with
`down -v`. It never pushes images.

`Compose Smoke` is a member of the `CI Complete` aggregate, so a failure blocks
merge. When an unrelated PR does not touch the docker filter, the job is
reported as `skipped` and the aggregate treats that as a pass; that skip is
path-filtered, not an opt-out.

`docker-validate` runs the dependency-free
`scripts/test-compose-hardening.sh` and `scripts/check-compose-hardening.sh`
against the real files, and renders
`docker compose -f docker-compose.prod.yml --profile push config` with a
complete generated `.env`.

### Upgrade Rehearsal (not a `CI Complete` member)

`ci.yml` runs an `Upgrade Rehearsal` job on pull requests whose change filter
matches the upgrade surface:

- `backend/migrations/**`
- `scripts/upgrade-rehearsal.sh`, `scripts/test-upgrade-rehearsal.sh`
- `docs/operations/runbook.md`, `docs/release-process.md`, `docs/deployment.md`,
  `docs/admin/installation.md`
- `docker-compose.prod.yml`, `docker/backend.Dockerfile`
- `.github/workflows/ci.yml`, `.github/workflows/nightly.yml`

The job always runs `bash scripts/test-upgrade-rehearsal.sh` first (database
free: argument/env validation, version/port/downtime parsing, exact image-ref
resolution and fail-closed stubs). It then builds the HEAD backend image, tags
it `upgrade-rehearsal-backend:0.0.0-head`
(`RUSTCHAT_UPGRADE_TARGET_IMAGE`), logs in to GHCR read-only, and runs
`scripts/upgrade-rehearsal.sh` with the published base
`ghcr.io/kubedoio/rustchat-backend:0.5.1` (`RUSTCHAT_UPGRADE_BASE_IMAGE`):
pinned Postgres/Redis/RustFS, base → HEAD, seeded user/channel/message, a
pre-upgrade dump, measured stop → target-ready downtime, seeded-data and
migration-count assertions, a smoke request, then dump restore and base-image
restart. The two image references are independent, so the local
`RUSTCHAT_IMAGE_PREFIX=upgrade-rehearsal` used to tag the build never becomes
the base pull target. The run fails when the outage exceeds
`RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS` (default 120 seconds). The summary and
log directory are uploaded as an artifact.

`nightly.yml` runs the same script on every scheduled `main` run, so the
procedure is proven even when no upgrade-related paths changed, and uploads the
summary/log artifact.

`Upgrade Rehearsal` is deliberately **not** a member of the `CI Complete`
aggregate and is not a required merge context. It needs Docker images, a
database, the container network and a wall-clock timing budget, so it is slower
and less deterministic than the static/unit jobs; making it merge-required
would put every PR behind an image build and a real Compose stack. It is
change-level feedback plus scheduled evidence, while the existing required
contexts and their counts are unchanged. No `CI_COMPLETE`/aggregate wiring was
added, so `scripts/test-gate-propagation.sh` keeps its existing member set.

### DR Drill (nightly, not a gate member)

`nightly.yml` runs a `DR Drill` job on every scheduled `main` run with **no**
path filter. It provisions the same tag-pinned PostgreSQL 16 image and the
digest-pinned RustFS service container as the merge-time `Backup Restore` job, runs the database-free drill
tests (`scripts/test-dr-consistency-check.sh`), then executes
`scripts/dr-consistency-check.sh`: seed a scratch database and two objects,
mirror to the backup target, delete the primary source object, corrupt the
secondary, restore from the backup, and verify size, sha256 and the `files`
rows. It fails closed on a missing object, an empty backup, checksum drift, a
mismatched row or an unreachable endpoint, and uploads the log, summary and
mirrored backup as a `dr-drill` artifact.

The drill is evidence for the documented **RPO 24 hours**, which holds only when
the operator's daily job runs both the database dump and the object mirror
([backup and restore](../admin/backup-restore.md)). Like `Upgrade Rehearsal`, it
is deliberately **not** a `CI Complete` member and not a required merge context:
it needs a real object store, a database and wall-clock time, so it is scheduled
evidence rather than per-PR feedback. Gate membership and the required contexts
are unchanged. A measured local run on 2026-12-14 (PostgreSQL 16.16,
digest-pinned RustFS `1.0.0-alpha.99`, pinned `mc`) reported 6/6 checks passed;
the result and environment are recorded in
[backup and restore](../admin/backup-restore.md#measured-drill-result-2026-12-14).

### Secret Scan (`Security Complete` member)

`security.yml` runs a `Secret Scan` job on every push, pull request and weekly
schedule. It installs a pinned gitleaks release (`v8.30.1`) with an explicit
SHA-256 check — no unpinned `curl | sh` installer — and scans the checked-out
tree with the command below:

```bash
gitleaks dir --redact --no-banner --exit-code 1 --config .gitleaks.toml .
```

`.gitleaks.toml` extends the upstream rule set (`[extend] useDefault = true`)
and allowlists only deliberate placeholder *values* by narrow regex
(`replace-me-with-...` in `.env.example`, documentation token placeholders, and
synthetic API keys in unit-test fixtures). Whole paths are not allowlisted;
`scripts/check-image-security-policy.sh` fails if a broad path glob is added.
GitGuardian remains the complementary server-side history scanner.

`Secret Scan` is a member of the `Security Complete` aggregate and its result
is passed explicitly to `scripts/ci-aggregate.sh`, so a failure or cancellation
blocks the aggregate (RI-C01). The job has no `if:` gate, so a skip would be a
wiring change rather than an intended opt-out; the shared aggregate policy
still treats a skip the same way it treats the PR-only `Dependency Review`
skip. The required merge contexts do not change.

### Image Security Policy (`Security Complete` member)

`security.yml` also runs a cheap `Image Security Policy` job on every push,
pull request and schedule. It checks out the repository with the same pinned
action as the other jobs (read-only `contents: read`, no registry login, no
gitleaks download) and runs both static checks:

```bash
bash scripts/check-image-security-policy.sh
bash scripts/test-image-security-policy.sh
```

The first proves the Trivy/secret-scan wiring in `docker-build-push.yml` and
`security.yml`; the second mutates each guarantee (including removal of this
job or its aggregate membership) and proves the checker fails. The gitleaks
runtime proof inside the test script is optional and is skipped here because
this job deliberately installs no binary.

Like `Secret Scan`, it is a member of the `Security Complete` aggregate through
`needs`, the `IMAGE_POLICY_RESULT` env and the explicit
`scripts/ci-aggregate.sh` argument list, so a failure, cancellation or missing
member fails the aggregate (RI-C01). The required merge contexts do not change.

### Image scan barrier (release, promotion, diagnostic publish)

`docker-build-push.yml` exposes a `scan` input (boolean, default `false`). Its
`build` matrix pushes each platform by digest only; a new `security` job reuses
the same platform-inclusive matrix (one scan per service × platform), needs the
whole `build` matrix, and scans each pushed `repository@sha256:<digest>` index
with a pinned, checksum-verified Trivy release and

```bash
trivy image --platform <platform> --severity HIGH,CRITICAL --exit-code 1 --ignore-unfixed <image>
```

The explicit `--platform` is required: `provenance: mode=max` makes every pushed
digest an index, so Trivy's default `linux/amd64` resolution cannot find a child
in the `linux/arm64` index. Each scan job downloads only its own
`digests-<service>-<platform>` artifact, so the scanned digest and the platform
argument can never diverge.

`merge` needs `security`, so a HIGH/CRITICAL finding in any service on any
platform leaves every digest untagged: no release tag, no moving alias and no
immutable `sha-<sha>` diagnostic tag is created from a failing image. Every
`push: true` caller — `release.yml`, `promote.yml` and `docker-publish.yml` —
passes `scan: true`. Pull-request builds (`docker-build.yml`) stay
`push: false` and run build/policy checks only, so untrusted code is never
pushed to the registry for scanning. A `push: true` caller that forgets
`scan: true` cannot tag either: the scan job is skipped and `merge` is skipped
with it.

`scripts/check-image-security-policy.sh` proves this statically and
`scripts/test-image-security-policy.sh` mutates each guarantee (scan input,
default, scan job, barrier, severity, exit code, `--ignore-unfixed`, checksum
verification, caller opt-in, PR path, OIDC, secret scan membership, gitleaks
config, image-policy job and aggregate membership) to prove the checker fails.
The same scripts also enforce the signing guarantees below (staging/deferred
tags, sign-job permissions and tool pins, signing-time scan, SBOM platform,
digest signing, attestations, OIDC verification, the signed-services tag
barrier, digest equality, release wiring and dry-run restrictions), one
mutation case per rule.

### Image signing and provenance (release and dry run, E5-T2b)

The scan barrier decides *whether* an index may be tagged; signing decides
*which digest* the tags may name. `docker-build-push.yml` accepts
`defer_tags` (boolean, default `false`). Its `merge` job always publishes the
merged multi-arch index under an immutable
`staging-<run-id>-<attempt>-<service>` tag and uploads a
`staging-ref-<service>` artifact containing that ref and the registry digest.
When `defer_tags` is `false` (promotion, diagnostic publish) the caller's tags
are applied exactly as before; when it is `true` (`release.yml`,
`release-dry-run.yml`) no caller tag is applied by the build workflow.

`docker-sign.yml` is a reusable workflow (`workflow_call`) with exactly
`contents: read`, `packages: write` and `id-token: write`. It downloads the
staging refs and, per service:

- re-scans every concrete platform of the staging index with the pinned Trivy
  (HIGH/CRITICAL, `--ignore-unfixed`, fail closed);
- generates an SPDX JSON SBOM with syft from the `linux/amd64` variant;
- signs the **index digest** (`repo@sha256:...`) keyless with cosign, then
  attaches SPDX (`--type spdxjson`) and SLSA provenance
  (`--type slsaprovenance`, predicate built from the GitHub context)
  attestations;
- verifies signature and attestations against the GitHub OIDC issuer and this
  repository's signing workflows.

Tag application is a separate step that first re-checks a `signed-services`
marker, so it runs only after **every** requested service signed. It applies
the rendered tags with `crane tag`, asserts `crane digest repo:<tag>` equals
the signed index digest, and re-runs `cosign verify`/`verify-attestation` on
each final tag. SBOMs, digests and verification logs are uploaded as
`image-security-*`.

`release.yml` therefore passes `scan: true` + `defer_tags: true`; its new
`image-sign` job owns the semver/alias tag block, and `image-evidence` needs
`image-sign`. `release-dry-run.yml` (manual dispatch on `github.sha`) runs the
same build and signing path with exactly one immutable
`dryrun-<run-id>-<attempt>` tag and cannot create a GitHub Release or move an
alias.

Neither `image-sign` nor `Release Dry Run` is a pull-request gate or a member
of `CI Complete`; the required contexts are unchanged. `docker-build-push.yml`
never requests OIDC, so callers that do not sign keep their existing permission
ceiling.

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

Both the promotion and the diagnostic publish call `docker-build-push.yml`
with `push: true, scan: true`, so the Trivy HIGH/CRITICAL scan barrier above
runs before any alias or `sha-<sha>` tag is created. A failing scan therefore
blocks `main`/`nightly` advancement exactly like a red promotion check.

Promotions also serialize through a workflow-level concurrency group, and a
`workflow_run` promotion whose target is no longer the head of `main` exits
successfully without moving any alias (the newer commit is responsible for the
aliases); explicit `workflow_dispatch` backfills are exempt from the tip check
but publish only the immutable `nightly-<sha>` tag, never the shared `main` /
`nightly` aliases. The release/promotion alias policy is guarded statically by
`scripts/check-alias-policy.sh`.

The gate polls its required contexts for up to 45 minutes
(`--wait-timeout 2700`) before failing closed, because a promotion starts as
soon as integration finishes while security checks may still be running on the
same commit.

### Workflow lint (PR level)

Every pull request runs the `Workflow Lint` job in `ci.yml`, which is part of
the required `CI Complete` check. It runs three guards against the workflow
sources:

| Step | Guard |
|---|---|
| `actionlint -no-color` | GitHub Actions syntax/semantics (`go install ...@v1.7.12`, immutable via the Go module proxy/sumdb) |
| `scripts/check-alias-policy.sh` | allowlisted `release.yml` `image-sign` / `release-dry-run.yml` / `promote.yml` tag sets plus a repo-wide scan for ungated or dynamic moving release aliases in `tags:` / `flavor:` inputs |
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
| restore + object evidence (P006, D9) | `Restore Evidence (P006)` in `release.yml` runs `scripts/backup-restore-check.sh --with-objects` on the exact `v*.*.*` tag regardless of changed paths, proving the database dump/restore and an object round trip; image publication and the GitHub Release depend on it |
| image scan barrier (E5-T2a) | `docker-release` calls `docker-build-push.yml` with `scan: true`; every service platform digest is Trivy-scanned (HIGH/CRITICAL, fixed only) before `merge` creates the staging index. A failed scan blocks signing and therefore both `image-evidence` and the GitHub Release |
| image signing and provenance (E5-T2b) | `docker-release` defers tags; `image-sign` calls `docker-sign.yml`, which re-scans the staged index, signs and attests the index digest keyless, and applies every tag with `crane tag` only after all services verified. `image-evidence` needs `image-sign` and the GitHub Release needs `image-evidence`, so an unsigned or mismatched digest cannot be released. Tags may be applied only when `crane digest` equals the signed index digest and `cosign verify`/`verify-attestation` pass on the final tag |
| Buzz deterministic compatibility (RI-C08, P007) | **Planned — not yet enforced in the release gate.** No Buzz compatibility job exists in `release.yml` or `ci.yml` at this revision. |

The gate polls for up to 45 minutes (`--wait-timeout 2700`) before failing,
because the contexts come from separate workflows and a required check that has
not been created yet looks identical to one that will never appear. The bound is
a fail-closed budget, not an approval: when it expires the gate fails and
nothing is published. It was raised from 30 to 45 minutes after the `v0.6.0`
gate expired six seconds before `Security Complete` arrived (`CodeQL Analysis`
had run 30m46s); that release completed by re-running the failed gate job once
the context existed. A timeout always requires such a rerun with the evidence
present — never a bypass.

Migration/recovery evidence (RI-C07, P006) is continuously proven by jobs in
`ci.yml` that feed the required `CI Complete` check. The migration matrix
(RI-C07) is now a required CI job: `Migration Matrix` in `ci.yml` runs
`scripts/migration-matrix.sh` on every change to `backend/migrations/**`,
proving empty→HEAD and latest-published-stable→HEAD convergence with
repository-critical column readiness checks. The upgrade base follows the
repository `VERSION` file (default `v<version>`), so it moves with each
release; `MIGRATION_MATRIX_TAG` remains an explicit override.

Backup/restore recovery evidence (P006) is proven at three levels and covers
both recovery legs (database and objects). For change-level feedback, the
path-filtered `Backup Restore` job in `ci.yml` runs
`scripts/backup-restore-check.sh --with-objects` on every change to
`backend/migrations/**`, the drill scripts, or the CI workflow, against a
tag-pinned PostgreSQL 16 image and the digest-pinned RustFS service container. Independently, the
`Restore Evidence (P006)` job in `release.yml` runs the same check on every
`v*.*.*` tag push, against the exact tagged commit, regardless of which paths
changed; `docker-release` and the GitHub Release job depend on it, so a failed
restore blocks the release. On a schedule, the nightly `DR Drill` (above) runs
`scripts/dr-consistency-check.sh` on every `main` revision. The database leg
applies all migrations, seeds representative data, takes a custom-format
`pg_dump`, restores it into a fresh database, and asserts that schema objects,
sqlx migration bookkeeping, row counts, content checksums, and referential
integrity are identical after the round trip. The object leg seeds an object and
its `files` row, restores the dump, and re-fetches the object to compare size and
sha256 — the same procedure documented for operators in
`docs/operations/runbook.md` and `docs/admin/backup-restore.md`.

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

# Static image/secret scanning policy plus one mutation test per guarantee.
# Both run in the `Image Security Policy` job in security.yml.
scripts/check-image-security-policy.sh
scripts/test-image-security-policy.sh

# Database-free upgrade/rollback rehearsal validation (the real rehearsal runs
# path-filtered in ci.yml and nightly on main).
scripts/test-upgrade-rehearsal.sh

# Database-free DR drill validation (the real object drill runs in nightly.yml;
# the CI `Backup Restore` job runs the object round trip).
scripts/test-dr-consistency-check.sh
```

`scripts/test-gate-propagation.sh` runs in CI as part of the
`Security Regression Guards` job on every run, so a regression in the aggregate
or promotion-gate logic fails the `CI Complete` required check.

`scripts/check-image-security-policy.sh` and
`scripts/test-image-security-policy.sh` run in the `Image Security Policy` job
in `security.yml` on every push, pull request and schedule, and that job is a
member of the `Security Complete` aggregate (RI-C01). No `ci.yml` change was
needed, and the required merge contexts are unchanged. The gitleaks runtime
proof in the test script remains optional: the job installs no gitleaks binary,
so it is skipped there but still runs locally when `GITLEAKS_BIN` is set.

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
| Integration | `Backend Integration Tests` required and always-running; heavy suite conditional on backend/compose changes | `scripts/test-gate-propagation.sh` (44 cases); PR #496 (no backend changes) passed `Backend Integration Tests` ([job 150862075953](https://github.com/kubedoio/rustchat/actions/runs/49045552324/job/150862075953)) with `Backend Integration Suite` skipped; the negative matrix proves a backend PR with a skipped suite is red |
| Compatibility | `Compatibility Complete` required and always-running | `python3 tools/mm-compat/check_route_drift.py` passes on `main`; adding a non-allowlisted implemented inventory row (`GET /e4-drift-negative-proof`) exits 1; removing a required contract-schema field (`roles` from `user.schema.json`) exits 1 |
| Real E2E | Five specs run against the live stack, twice consecutively, with per-run result checks | PR #496 `Frontend E2E (Live Stack)` ([job 150862146751](https://github.com/kubedoio/rustchat/actions/runs/49045552243/job/150862146751)): `E2E_RUNS: 2`, run 1 `37 passed (4.3m)` and run 2 `37 passed (4.2m)`, each followed by `e2e results: OK (37 tests: 37 executed, 0 quarantined skip(s); expectedTests=37; checked …/live-run-N.json)` |
| Migration base | Matrix defaults to the `VERSION`-derived release tag | `Migration Matrix` job in `CI Complete` |
| Release recovery | `Restore Evidence (P006)` runs on every `v*.*.*` tag, independent of path filters | `Backup Restore` on post-merge `main` run [49045512797](https://github.com/kubedoio/rustchat/actions/runs/49045512797) passed; the same script was run locally against PostgreSQL 16 (96 migrations, dump → fresh-database restore → identical schema/bookkeeping/data/integrity). The tag-scoped release job is defined in `release.yml` and runs at the next release candidate |

`scripts/verify-protection.sh` is the authoritative check that the live branch
protection matches this document; its recorded 2026-12-13 output is in
[`docs/github-protection.md`](../github-protection.md).
