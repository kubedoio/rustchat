# Epic E5 — Operability and Supply Chain

**Goal:** someone other than the author can deploy, upgrade, observe, back up and
recover RustChat without guessing.
**Depends on:** E1.
**Exit gate:** P6.
**Target:** 5 weeks (parallel with E2/E3).

**Execution:** one task per branch under the agent-execution contract (10 files /
300 lines). Tasks were split during planning (`T2a/T2b`, `T3a1/T3a2/T3b`,
`T5a/T5b`, `T7a/T7b`) so each branch stays inside the contract. The approved
design lives in `plans/E5-implementation-plan.md`.

## Status

**Complete — issue [#418](https://github.com/kubedoio/rustchat/issues/418)
closed 2026-12-14; P6 evidence delivered and shipped in `v0.6.0`.**

All E5 tasks are merged. The published `v0.6.0` release (tag `c6346d00`,
release run `49339881517`) carries the P6 evidence: multi-arch images scanned
per platform, keyless-signed with SPDX/SLSA attestations, digest-bound tags,
`Restore Evidence (P006)` passed on the exact tag, and a release dry run
rehearsed the same pipeline without publishing. See
[`docs/development/ci-gates.md`](../../../development/ci-gates.md) and
[`docs/operations/runbook-verification.md`](../../../operations/runbook-verification.md).

Merge map from issue #418: T1a #500, T1b #502, T2a #503, T2b #512, T3a1a #501,
T3a1b #504, T6 #499; T3a2 (#505), T3b (#510), T4 (#506), T5a (#507), T5b
(#508), T7a (#509) and T7b (#511) landed together in integration PR #517.
The manual full-stack gates in #259 remain unevidenced and are tracked there.

## Tasks

### E5-T1a — Production Compose images and hardening checker
- **Scope:** `docker-compose.prod.yml`, `.env.example`,
  `scripts/check-compose-hardening.sh`, `scripts/test-compose-hardening.sh`,
  `scripts/bump-version.sh`.
- **Deliverable:** prod compose references published release images (no
  `build:`), Postgres/Redis/RustFS pinned by version+digest, resource limits,
  healthchecks for every service, a complete `.env.example`, and no default
  secrets. The static checker enforces the contract; the version bump script
  keeps the image default in sync with `VERSION`.
- **Tests:** static hardening checker plus mutation tests; bump-script default
  update covered by the checker in the bump PR.
- **Risk:** elevated (deployment model).
- **Approvals:** maintainer.

### E5-T1b — CI compose validation, smoke deploy and deployment docs
- **Scope:** `.github/workflows/ci.yml`, `scripts/test-gate-propagation.sh`,
  `docs/deployment.md`, `docs/quickstart.md`, `docs/admin/installation.md`,
  `docs/development/ci-gates.md`.
- **Deliverable:** CI validates the prod Compose file with `--profile push` and
  a complete env, runs the hardening checker and its tests, and a path-filtered
  `compose-smoke` job pulls the published images, starts the stack, probes
  health and tears down. Docs use `pull`/`up`, published ports/images and the
  `--profile push` option.
- **Tests:** `docker compose -f docker-compose.prod.yml --profile push config`
  in CI; clean-runner smoke deploy; gate-propagation fixtures for the
  `CI Complete` member.
- **Risk:** elevated (deployment model).
- **Approvals:** maintainer.

### E5-T2a — Image scanning and secret scanning
- **Scope:** `.github/workflows/docker-build-push.yml`,
  `.github/workflows/release.yml`, `.github/workflows/promote.yml`,
  `.github/workflows/docker-publish.yml`, `.github/workflows/security.yml`,
  `scripts/check-image-security-policy.sh`,
  `scripts/test-image-security-policy.sh`, `scripts/test-gate-propagation.sh`,
  `.gitleaks.toml`, `docs/development/ci-gates.md`.
- **Deliverable:** Trivy HIGH/CRITICAL scan of every service platform digest in
  an all-services barrier **before** any release tag or moving alias is
  created; a fail-closed scan blocks the merge/tag job for releases, dry-runs,
  `main`/`nightly` promotions and the immutable `main` diagnostic images. PR
  builds stay `push: false` and run build/policy checks only (no registry scan
  of untrusted code). Gitleaks tree scan joins the `Security Complete`
  aggregate.
- **Tests:** policy checker mutation tests (scan removed, barrier removed,
  severity lowered, promotion scan disabled); `scripts/test-gate-propagation.sh`
  learns the new `Secret Scan` member; actionlint.
- **Risk:** elevated (release).
- **Approvals:** maintainer (release/supply chain).

### E5-T2b — Signing, provenance and release dry-run
- **Scope:** `.github/workflows/docker-build-push.yml`,
  `.github/workflows/docker-sign.yml` (new), `.github/workflows/release.yml`,
  `.github/workflows/release-dry-run.yml` (new),
  `scripts/check-image-security-policy.sh`,
  `scripts/test-image-security-policy.sh`, `scripts/check-alias-policy.sh`,
  `scripts/test-alias-policy.sh`, `docs/release-process.md`,
  `docs/development/ci-gates.md`.
- **Deliverable:** a two-phase release: `docker-build-push.yml` creates the
  multi-platform **index** at an immutable `staging-<run-id>-<attempt>`
  reference; `docker-sign.yml` scans that index, signs/attests the index digest
  (SPDX + SLSA provenance), verifies it, and only after every service succeeds
  applies the release/alias tags to the **same digest** with `crane tag`
  (verified by digest equality and `cosign verify` on the final tag). A
  separate `workflow_dispatch` dry-run produces the same signed evidence under
  immutable `dryrun-<run-id>-<attempt>` tags with no GitHub Release and no
  moving aliases. `main`/`nightly` promotions are scanned but not signed;
  release tags and release-owned aliases (`X.Y`, `latest`) are both.
- **Tests:** alias-policy checker accepts only the dry-run tag block and
  rejects aliases/expressions elsewhere; dry-run run URL and
  `cosign verify`/`verify-attestation` output recorded.
- **Risk:** elevated (release).
- **Approvals:** maintainer (release/supply chain).

### E5-T3a1a — Request correlation (HTTP and WebSocket)
- **Scope:** `backend/src/middleware/mod.rs`,
  `backend/src/middleware/request_id.rs` (new), `backend/src/api/mod.rs`,
  `backend/src/api/ws.rs`, `backend/src/api/websocket_core.rs`,
  `backend/tests/observability.rs` (new).
- **Deliverable:** `X-Request-ID` accept/generate/echo with a request span and
  a task-local correlation context; the id is logged on the v1 `/ws` handshake
  and carried by the connection span. No protocol change.
- **Tests:** request-id echo/generation/rejection of hostile values; WS upgrade
  response carries the id; `/live` and `/ready` remain public.
- **Risk:** elevated (middleware/WS handshake).
- **Approvals:** maintainer. The v4 WebSocket handler and
  `backend/src/realtime/**` are out of scope.

### E5-T3a1b — OTLP export and outbox job correlation
- **Scope:** `backend/Cargo.toml`, `backend/Cargo.lock`,
  `backend/src/telemetry/mod.rs`, `backend/src/main.rs`,
  `backend/src/services/email_service.rs`,
  `backend/src/jobs/email_worker.rs`, `backend/tests/observability.rs`.
- **Deliverable:** optional OTLP span export when
  `OTEL_EXPORTER_OTLP_ENDPOINT` is set, flushed on shutdown without changing
  the default JSON logging; the email outbox enqueue stores a server-owned,
  bounded `_rustchat_trace` object (request id + optional `traceparent`) in
  `payload_json`, overriding any caller-supplied key; the worker resumes it as
  the attempt span's parent (root span with `request_id` when OTLP is off or
  the context is invalid). No schema or protocol change; admin payload
  visibility is acknowledged and tested.
- **Tests:** outbox enqueue persists server-owned context; spoofed caller
  context is replaced; worker resumes a valid parent and falls back on invalid
  context; OTLP-off behaviour unchanged.
- **Risk:** elevated (telemetry/lifecycle).
- **Approvals:** maintainer.

### E5-T3a2 — RED metrics and metrics authentication
- **Scope:** `backend/src/telemetry/metrics.rs`, `backend/src/api/mod.rs`,
  `backend/src/api/health.rs`, `backend/src/config/**`, `.env.example`,
  `backend/tests/observability.rs`, `docs/development/ci-gates.md`.
- **Deliverable:** HTTP RED metrics recorded with route templates
  (`MatchedPath`, method, status, latency; bounded `unmatched` fallback, never
  raw URIs); active-connection and rate-limit counters wired. `/metrics` and
  `/stats` require `RUSTCHAT_METRICS_TOKEN` (constant-time compare) and return
  404 when it is unset; `/live` and `/ready` stay public. Metric **names** do
  not change; only labels and recording.
- **Tests:** metrics auth (401/404/200), route-normalised labels for
  parameterised paths, no token leakage, `/live`/`/ready` unchanged.
- **Risk:** elevated (metrics/health).
- **Approvals:** maintainer.

### E5-T3b — Alerting, dashboards and SLOs
- **Scope:** `deploy/observability/**` (new: Prometheus rules, alerts,
  Grafana dashboard, scrape README), `scripts/check-observability-assets.sh`,
  `scripts/test-observability-assets.sh`, `.github/workflows/ci.yml`,
  `docs/operations/slo.md` (new), `docs/development/ci-gates.md`.
- **Deliverable:** alert rules for 5xx rate, p99 latency, readiness, DB pool
  saturation, WS dropped messages, replay lag/resync; a minimal Grafana
  dashboard; scrape config using the bearer token; SLIs, targets and an
  error-budget policy.
- **Tests:** asset checker validates YAML/JSON, metric names exist in
  `telemetry/metrics.rs`, and dashboards parse; mutation tests fail on a
  renamed/missing metric; CI wiring.
- **Risk:** elevated.
- **Approvals:** maintainer.

### E5-T4 — Upgrade and rollback (maintenance window)
- **Scope:** `docs/operations/runbook.md`, `docs/release-process.md`,
  `scripts/upgrade-rehearsal.sh` (new), `scripts/test-upgrade-rehearsal.sh`
  (new), `.github/workflows/ci.yml`, `.github/workflows/nightly.yml`,
  `docs/development/ci-gates.md`.
- **Deliverable:** expand/contract migration policy; an honest
  maintenance-window upgrade procedure for the shipped single-host Compose
  topology (backup → stop → migrate/start → verify; no zero-downtime claim);
  rollback = previous image + pre-upgrade dump; startup migration advisory-lock
  behaviour documented. An N→N+1 rehearsal with seeded data measures downtime
  and proves data preservation; a rollback rehearsal proves the dump restores.
- **Tests:** rehearsal against the previous published image and HEAD with data
  assertions and a downtime bound; rollback rehearsal; static script tests for
  argument/timeout/failure handling; nightly run on `main`.
- **Risk:** elevated (migration/deploy).
- **Approvals:** maintainer (migration/deploy).

### E5-T5a — Backup/restore drill including object storage
- **Scope:** `scripts/backup-restore-check.sh`,
  `scripts/dr-consistency-check.sh` (new),
  `scripts/test-dr-consistency-check.sh` (new), `.github/workflows/ci.yml`,
  `.github/workflows/nightly.yml`, `.github/workflows/release.yml`.
- **Deliverable:** the DB drill records a seeded `files` row plus a matching
  object and verifies the reference and checksum after restore; the DR drill
  mirrors the object to backup storage, deletes/corrupts the source, restores
  it, and verifies the checksum and DB reference. Each job provisions its own
  digest-pinned RustFS service container (credentials, bucket, ports, env) —
  CI's existing RustFS container is job-local and not reusable. The script
  installs a checksum-verified pinned `mc` into its own temp directory (so it
  also works inside the pg16 client container) and creates the bucket
  idempotently. The drill runs in a scheduled job that is **not** path-filtered
  and in the release recovery evidence. DB-only mode stays usable with an
  explicit skip message.
- **Tests:** DB+object drill passes; missing object and checksum mismatch fail
  closed; scheduled drill publishes a result artifact.
- **Risk:** elevated (backup/DR).
- **Approvals:** maintainer.

### E5-T5b — RPO/RTO and recovery documentation
- **Scope:** `docs/admin/backup-restore.md`, `docs/operations/runbook.md`,
  `docs/deployment.md`, `docs/development/ci-gates.md`.
- **Deliverable:** declared RPO 24h (only when the documented daily job runs
  both the dump and the object mirror) and RTO 1h; retention, encryption and
  off-site requirements; PITR documented as an operator-supplied PostgreSQL
  capability; one consistent RustFS tool path (no mixed `rclone`/`mc` recipes);
  restore order (DB, then objects, then reference verification).
- **Tests:** docs link/config/hygiene/build; statements match the executed
  drill.
- **Risk:** standard.
- **Approvals:** maintainer.

### E5-T6 — Helm chart (closed as not planned)
- **Decision (2026-12-13):** Kubernetes/Helm is **not** a supported target.
  Compose is the only supported deployment path; `docs/admin/installation.md`
  already states that no chart or Kubernetes manifests ship. No
  `deploy/helm/rustchat/**` will be created.
- **Follow-up:** if Kubernetes support is ever adopted, it needs a new
  deployment-model decision and a tested chart; it is not part of this
  program.

### E5-T7a — Runbook and admin documentation fixes
- **Scope:** `docs/operations/runbook.md`, `docs/admin/installation.md`,
  `docs/admin/reverse-proxy.md`, `docs/admin/backup-restore.md`,
  `docs/deployment.md`, `docs/quickstart.md`.
- **Deliverable:** runbook reorganised around the supported Compose deployment
  with bare metal in a labelled appendix; first-time `.env` recipe includes
  every required Compose variable; no prod port-3000 commands; the
  `rustchat_http_requests_total` and
  `rustchat_http_request_duration_seconds_bucket` queries are kept and given
  the T3 label dimensions (`route`/`method`/`status`); the nonexistent
  `ws_handler` span filter is removed; reverse-proxy/installation service
  names, image names and ports corrected.
- **Tests:** docs checks; every corrected command is re-run in T7b.
- **Risk:** standard.
- **Approvals:** maintainer.

### E5-T7b — Executable-docs checker and verification evidence
- **Scope:** `docs/scripts/check-runbook.mjs` (new),
  `docs/scripts/test-check-runbook.mjs` (new), `docs/package.json`,
  `.github/workflows/docs-ci-cd.yml`,
  `docs/operations/runbook-verification.md` (new).
- **Deliverable:** a checker that validates documented compose service names,
  published image names, ports and env vars against `docker-compose*.yml` and
  `.env.example`, rejects `--build` for the prod compose and stale service
  names; mutation tests; an evidence file recording each executed command, the
  environment and the observed result.
- **Tests:** checker mutation tests; docs CI; execution evidence reviewed.
- **Risk:** standard.
- **Approvals:** maintainer.

## Exit checklist

- [x] T1a prod compose images + checker (#500)
- [x] T1b compose validation/smoke + docs (#502)
- [x] T2a image scan + secret scan gated (#503)
- [x] T2b signed/attested images and dry-run (#512)
- [x] T3a1a request correlation (HTTP/WS) (#501)
- [x] T3a1b OTLP + outbox job correlation (#504)
- [x] T3a2 RED metrics authenticated (#505, landed in #517)
- [x] T3b alerts/dashboards/SLOs (#510, landed in #517)
- [x] T4 maintenance-window upgrade + rollback rehearsed (#506, landed in #517)
- [x] T5a DB+object restore drill (#507, landed in #517)
- [x] T5b RPO/RTO documented (#508, landed in #517)
- [x] T6 Helm decision executed (not planned; Compose-only, 2026-12-13; #499)
- [x] T7a runbook/admin docs corrected (#509, landed in #517)
- [x] T7b runbook verified + evidence (#511, landed in #517; `docs/operations/runbook-verification.md`)
- [x] P6 gate demonstrated (shipped in v0.6.0; issue #418 closed 2026-12-14)
