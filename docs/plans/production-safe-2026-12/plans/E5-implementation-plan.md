# E5 — Operability and Supply Chain Implementation Plan

**Epic:** [E5](../epics/E5-operability-and-supply-chain.md)
**Exit gate:** P6 — someone other than the author can deploy, upgrade, observe,
back up and recover RustChat without guessing.
**Owner:** orchestrator (`@senolcolak`); one subagent per task.
**Baseline:** `main` @ `53d0a93c` (E1–E4 complete, v0.5.1).

## 1. Goal

Turn the supported Compose deployment into an operable product:

1. production deployments run published, pinned, scanned and signed images;
2. an operator can see what the service is doing (traces, RED metrics, alerts,
   SLOs) and the metrics endpoint is not public;
3. upgrades and rollbacks are rehearsed and honestly described (the supported
   topology is single-host Compose, so the upgrade is a maintenance window, not
   zero-downtime);
4. backup/restore covers the database **and** object storage, with declared
   RPO/RTO, a real object restore, and a scheduled drill;
5. the runbook and admin docs are executable, not aspirational.

Non-goals: a Helm chart, Kubernetes support, a new HA topology, database schema
changes, replacing Compose, or carrying trace context across the wire protocol.

## 2. Baseline audit (short)

| Task | Actual state | Required change |
|---|---|---|
| T1 | prod Compose builds all three Rust services; Postgres/Redis tag-only; no limits; frontend/push-proxy lack prod healthchecks; `.env.example` lacks `POSTGRES_PASSWORD`; docs say `--build` and curl port 3000 | Published images, digest pins, limits, healthchecks, complete env, corrected docs, static + smoke checks (split T1a/T1b) |
| T2 | release publishes unsigned, unscanned images; SPDX SBOMs generated after publication; no cosign, Trivy, provenance or in-repo secret scan; no dry-run; `main`/`nightly` aliases advance unscanned | All-service scan barrier before tags (release + promotion), secret scan, index signing before release tags, immutable dry-run |
| T3 | JSON fmt logging only; no OTLP; `request_span!` unused; HTTP RED metrics defined but never recorded; `/metrics` and `/stats` public; no alerts/dashboards/SLOs | Optional OTLP, request-id propagation (HTTP→WS and email outbox), route-normalised RED, token auth, alert rules, dashboard, SLOs |
| T4 | migrations run at startup under sqlx's advisory lock; no expand/contract policy; no upgrade-with-data rehearsal; runbook claims an unshipped three-node zero-downtime roll; rollback is image-pin only | Maintenance-window policy, N→N+1 rehearsal with data, rollback rehearsal, honest runbook |
| T5 | DB dump/restore evidence is strong and release-gated; object storage absent from the drill; no RPO/RTO/PITR; backup job path-filtered so nightly usually skips it | Declared RPO/RTO, object backup **and restore**, scheduled non-filtered drill, PITR guidance |
| T6 | installation docs already state Kubernetes is unsupported and no `deploy/helm` exists; program still called Helm "conditional" | Record the Compose-only decision and close T6 |
| T7 | runbook mixes bare metal and Compose, `.env` recipe misses required vars, prod port 3000, dead metric/span references; admin docs have stale service/image names | Executable Compose path, corrected references, checker, execution evidence |

## 3. Decisions

- **D1 — Compose-only.** Kubernetes/Helm is **not planned**. T6 records the
  decision; no chart is built. Installation docs keep stating that Kubernetes is
  unsupported.
- **D2 — T1 image contract.** Production Compose runs
  `ghcr.io/kubedoio/rustchat-{backend,frontend,push-proxy}:${RUSTCHAT_VERSION}`
  with `RUSTCHAT_VERSION` defaulting to the repository `VERSION`. A static
  checker fails if the default drifts from `VERSION`, if a `build:` block is
  reintroduced, if a base image lacks a digest, or if a healthcheck/limit is
  missing. `scripts/bump-version.sh` updates that default in the same change as
  the other version files, so a release bump cannot leave CI red.
- **D3 — T2a scan barrier before every tag.** The `build` matrix pushes
  per-platform digests. A `security` job needs the whole `build` matrix and
  scans every platform digest for all three services with Trivy
  HIGH/CRITICAL + `--ignore-unfixed` + exit code 1. The `merge` job needs
  `security`, so any failed scan leaves the digests untagged for releases,
  dry-runs, `main`/`nightly` promotions and the immutable `main` diagnostic
  images. Every `push: true` caller (`release`, `promote`, `docker-publish`)
  therefore passes `scan: true`; PR builds remain `push: false` and run
  build/policy checks only, so untrusted code is never pushed for scanning.
- **D4 — T2b signs the final index, then tags it.** `merge` builds the
  multi-platform OCI **index** and attaches only an immutable
  `staging-<run-id>-<attempt>-<service>` tag, uploading a
  `staging-ref-<service>` artifact. When `defer_tags: true`, it applies no
  release/alias tags. A separate reusable workflow, `docker-sign.yml`, downloads
  the staging refs, scans each staging index, generates the SPDX SBOM, signs and
  attests the **index digest** (SPDX + SLSA provenance), and verifies the
  signature. Only after every service succeeds does it apply the release/alias
  tags to the same digest with `crane tag`, then assert
  `crane digest repo:<tag> == <signed index digest>` and verify with
  `cosign verify`/`verify-attestation` pinned to
  `--certificate-oidc-issuer https://token.actions.githubusercontent.com` and
  `--certificate-identity-regexp` for the signing workflow's repository/ref.
  This closes the index-digest gap: the signed digest is exactly what users
  pull. Signing runs only in `docker-sign.yml`, called by `release.yml` and
  `release-dry-run.yml`, both of which grant `id-token: write` and
  `packages: write`; `docker-build-push.yml` and the promotion/publish callers
  never request OIDC, so no caller permission ceiling is exceeded.
- **D5 — T2b dry-run is a separate workflow.** `release.yml` stays tag-only.
  `release-dry-run.yml` (`workflow_dispatch`) calls `docker-build-push.yml`
  with `scan: true`, `defer_tags: true`, then `docker-sign.yml` with immutable
  `dryrun-<run-id>-<attempt>` tags, records digests and verifies signatures. It
  never creates a GitHub Release and never moves an alias.
  `check-alias-policy.sh` gets an allowlist entry for the dry-run workflow, an
  entry for the `image-sign` call in `release.yml`, and a narrowly scoped
  renderer exception for `docker-sign.yml`'s own
  `tags: ${{ inputs.tags }}` metadata step; mutation tests cover all three.
- **D6 — T3 metrics authentication.** `/metrics` and `/stats` move behind a
  static bearer token (`RUSTCHAT_METRICS_TOKEN`); when the token is unset the
  routes return 404. `/live` and `/ready` stay public. OTLP is optional and
  enabled only when `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
- **D7 — T3 trace continuity scope.** Delivered continuity: HTTP request id →
  WS handshake (v1 `/ws`), and HTTP request id/trace context → email outbox job
  through a server-owned reserved `_rustchat_trace` key in
  `email_outbox.payload_json`, resumed as the worker span's parent. A
  task-local context set by the request middleware supplies the values without
  changing `enqueue_email` call sites; caller-supplied keys are overwritten;
  values are length/charset validated on read. With OTLP disabled the worker
  starts a root span carrying `request_id`. No schema or wire-protocol change,
  no v4 WebSocket changes, and cross-service propagation is explicitly not
  claimed. `payload_json` is admin-visible; trace ids are not credentials, and
  a test asserts no auth material is added.
- **D8 — T4 upgrade model.** Compose stays single-host. The upgrade is a
  **maintenance window**: dump first, stop, migrate/start, verify, roll
  forward; rollback restores the pre-upgrade dump and the previous image. The
  runbook's zero-downtime claim is removed. Rehearsals prove data preservation,
  measured downtime and rollback.
- **D9 — T5 declared targets and object recovery.** RPO is 24 hours **only
  when the documented daily job runs both the database dump and the object
  mirror**; RTO is 1 hour. The DR drill proves object recoverability by
  mirroring to backup storage, deleting the source object, restoring it, and
  verifying the checksum plus the restored `files` row. PITR is documented as
  operator-supplied, not shipped.
- **D10 — T7 executable docs.** The runbook is reorganised by deployment model
  (Compose primary, bare metal appendix). A checker validates documented
  service names, image names, ports and env vars against the Compose files and
  `.env.example`; an evidence file records the commands executed.
- **D11 — Gate impact.** `Secret Scan` joins the `Security Complete` internals
  and `compose-smoke` joins `CI Complete`; the required merge contexts do not
  change, so RI-C06 requires updating `docs/development/ci-gates.md` and
  `scripts/test-gate-propagation.sh` in the same PRs. T4's rehearsal stays a
  path-filtered + nightly job, not a required member.

## 4. Delivery order

| Wave | Task | Branch | Why |
|---|---|---|---|
| 0 | T6 + this plan | `prod-safe/E5/T6-helm-decision` | Records the deployment decision and plan before implementation |
| 1 | T1a | `prod-safe/E5/T1a-compose-images` | Defines the image/env/checker contract |
| 2 | T1b | `prod-safe/E5/T1b-ci-compose` | Wires CI validation/smoke and docs |
| 3 | T2a | `prod-safe/E5/T2a-image-scan` | Rebases on T1b's CI aggregate changes |
| 4 | T2b | `prod-safe/E5/T2b-image-signing` | Builds on T2a's scan barrier |
| 5 | T3a1a | `prod-safe/E5/T3a1a-request-id` | Request correlation |
| 5 | T3a1b | `prod-safe/E5/T3a1b-otlp-outbox` | OTLP + outbox correlation; after T3a1a |
| 6 | T3a2 | `prod-safe/E5/T3a2-red-metrics` | Uses T3a1a's middleware |
| 7 | T3b | `prod-safe/E5/T3b-observability-assets` | Uses the metric labels from T3a2 |
| 8 | T4 | `prod-safe/E5/T4-upgrade-rollback` | Uses T1a/T1b's deployment shape and T3 metric names |
| 9 | T5a | `prod-safe/E5/T5a-backup-drill` | Extends the maintenance-window procedure |
| 9 | T5b | `prod-safe/E5/T5b-dr-docs` | Documents T5a's executed drill |
| 10 | T7a | `prod-safe/E5/T7a-runbook-fixes` | Fixes docs against the final procedures |
| 11 | T7b | `prod-safe/E5/T7b-runbook-checker` | Verifies the corrected commands |

All tasks are sequential: T1a/T1b and T2a all touch the CI aggregate/gate tests,
and the remaining tasks share middleware, runbook or CI files. Each branch is
updated onto `main` after the previous merge. Every PR is reviewed by a review
subagent before creation and by the required code owner before merge.

## 5. Task designs

### E5-T6 — Helm decision (with this plan)

**Files:** `docs/plans/production-safe-2026-12/README.md`,
`docs/plans/production-safe-2026-12/epics/E5-operability-and-supply-chain.md`,
this plan.

**Changes:** record Compose-only, check T6, keep the installation docs'
unsupported/Kubernetes wording intact, land the plan in the same PR.

**Acceptance:** docs checks pass; no active document claims Helm/Kubernetes
support; T6 recorded as not planned.

**Risk:** standard.

### E5-T1a — Production Compose images and hardening checker

**Files (5):** `docker-compose.prod.yml`, `.env.example`,
`scripts/check-compose-hardening.sh` (new),
`scripts/test-compose-hardening.sh` (new), `scripts/bump-version.sh`.

**Changes:**

1. Replace every `build:` block with
   `image: ${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-backend:${RUSTCHAT_VERSION:-0.5.1}`
   (and frontend/push-proxy). The default must equal `VERSION`.
2. Pin `pgvector/pgvector:pg16` and `redis:7-alpine` to version **and** digest;
   add the RustFS version label next to its existing digest.
3. Add CPU/memory limits to every service and healthchecks for frontend and
   push-proxy; keep Postgres/Redis/RustFS ports unpublished.
4. Add `POSTGRES_PASSWORD`, `RUSTCHAT_VERSION`/`RUSTCHAT_IMAGE_PREFIX` and every
   prod-required public endpoint to `.env.example`; document Redis as
   internal-only without auth (no published port, no default credential).
5. `scripts/check-compose-hardening.sh` statically enforces the above and the
   `RUSTCHAT_VERSION`/`VERSION` match; `scripts/test-compose-hardening.sh`
   proves each mutation fails.
6. `scripts/bump-version.sh` rewrites the `RUSTCHAT_VERSION` default in
   `docker-compose.prod.yml` alongside the other version files, so the checker
   never fails on a legitimate version bump.

**Acceptance:** checker tests pass; the prod file renders in CI (T1b); no
default secret; image default equals `VERSION`.

**Validation:** `bash scripts/test-compose-hardening.sh`;
`bash scripts/check-compose-hardening.sh`; shellcheck; `git diff --check`.
Docker is unavailable locally, so `docker compose config` is proven in T1b/CI.

**Risk/approvals:** elevated (deployment model); maintainer.

### E5-T1b — CI compose validation, smoke deploy and deployment docs

**Files (6):** `.github/workflows/ci.yml`, `scripts/test-gate-propagation.sh`,
`docs/deployment.md`, `docs/quickstart.md`, `docs/admin/installation.md`,
`docs/development/ci-gates.md`.

**Changes:**

1. `ci.yml` `docker-validate` runs the checker and its test, and
   `docker compose -f docker-compose.prod.yml --profile push config` with a
   complete generated env (including `POSTGRES_PASSWORD`, S3/RustFS keys,
   push-proxy key, JWT/encryption, site/CORS and admin bootstrap). Extend the
   `docker` path filter to `docker-compose.prod.yml`, `.env.example`, the
   checker and its test.
2. Add a `compose-smoke` job that pulls the published `RUSTCHAT_VERSION`
   images (GHCR login with `GITHUB_TOKEN`, `packages: read`), starts the stack
   (`up -d` without the `push` profile, so no Firebase/APNS files are
   required), waits for health, asserts `GET /api/v1/health/live` through the
   frontend proxy on 8080, prints diagnostics on failure and always tears down.
3. Add `compose-smoke` to `CI Complete` (skipped for unrelated paths) and
   extend `scripts/test-gate-propagation.sh` fixtures and `ci-gates.md`
   (success/skipped/failure/cancelled/missing).
4. Update deployment/quickstart/installation docs to
   `docker compose -f docker-compose.prod.yml pull` then `up -d`; remove
   `--build`; replace port-3000 checks with 8080/8443 and the health endpoint;
   keep the Kubernetes-unsupported wording intact.

**Acceptance:** config validation with `--profile push` and the full env;
checker tests pass; the smoke job passes on a clean runner; gate-propagation
tests pass; docs no longer instruct `--build` or port 3000 for prod.

**Validation:** `bash scripts/test-gate-propagation.sh`; actionlint; computed
compose config and smoke job in CI; targeted docs checks.

**Risk/approvals:** elevated (deployment model); maintainer. Paths are outside
the backend/frontend agent contracts, so the orchestrator executes this task.

### E5-T2a — Image scanning and secret scanning

**Files (10):** `.github/workflows/docker-build-push.yml`,
`.github/workflows/release.yml`, `.github/workflows/promote.yml`,
`.github/workflows/docker-publish.yml`, `.github/workflows/security.yml`,
`scripts/check-image-security-policy.sh` (new),
`scripts/test-image-security-policy.sh` (new),
`scripts/test-gate-propagation.sh`, `.gitleaks.toml` (new),
`docs/development/ci-gates.md`.

**Changes:**

1. Add a `scan` input (default `false`) to `docker-build-push.yml`. Add a
   `security` job with `needs: [prepare, build]`, running whenever
   `inputs.push && inputs.scan`; matrix over the three services; download that
   service's platform digests, log in to GHCR (`packages: read`), install pinned
   Trivy (checksum verified), and scan every `repository@sha256:<digest>` with
   `--severity HIGH,CRITICAL --exit-code 1 --ignore-unfixed`.
2. `merge` gains `security` in `needs`, creating the all-services barrier: no
   tag of any service is created unless every service passed.
3. `release.yml`, `promote.yml` and `docker-publish.yml` pass `scan: true`.
   PR callers stay `push: false` and run build/policy checks only. A failed
   scan therefore blocks release tags, `main`/`nightly` aliases and the
   immutable `sha-<sha>` diagnostic images.
4. Add a `Secret Scan` job to `security.yml` using a pinned gitleaks binary
   (checksum verified) with `gitleaks dir --redact --no-banner --exit-code 1`
   and `.gitleaks.toml`; document GitGuardian as complementary history
   scanning.
5. Include `Secret Scan` in `security-complete` and teach
   `scripts/test-gate-propagation.sh` the new member (missing/failed/cancelled
   fixtures fail the aggregate).
6. `scripts/check-image-security-policy.sh` asserts: release, promotion and
   diagnostic publish enable scan; security depends on the full build matrix;
   merge depends on security; scan severity and exit code are correct; secret
   scan is a member.
   Mutation tests cover each removal.
7. Update `docs/development/ci-gates.md`.

**Acceptance:** policy checker + mutation tests pass; gate-propagation tests
pass; actionlint passes; a release/promotion-shaped run scans before tagging.

**Validation:** `bash scripts/test-image-security-policy.sh`;
`bash scripts/test-gate-propagation.sh`; actionlint; shellcheck.

**Risk/approvals:** elevated (release); maintainer.

### E5-T2b — Index signing, provenance and release dry-run

**Files (10):** `.github/workflows/docker-build-push.yml`,
`.github/workflows/docker-sign.yml` (new), `.github/workflows/release.yml`,
`.github/workflows/release-dry-run.yml` (new),
`scripts/check-image-security-policy.sh`,
`scripts/test-image-security-policy.sh`, `scripts/check-alias-policy.sh`,
`scripts/test-alias-policy.sh`, `docs/release-process.md`,
`docs/development/ci-gates.md`.

**Changes:**

1. `docker-build-push.yml`: add a `defer_tags` input (default `false`). The
   `merge` job always creates the index with an immutable
   `staging-<run-id>-<attempt>-<service>` tag and uploads a
   `staging-ref-<service>` artifact; when `defer_tags` is true it applies no
   `inputs.tags`. When false it applies the final tags exactly as today (after
   the scan barrier). Add `provenance: mode=max` to the platform builds.
2. `docker-sign.yml` (new, `workflow_call`): inputs `tags` (literal block) and
   optional `services`. Steps: download `staging-ref-*`; for each service
   resolve the staging digest; Trivy-scan the staging index
   (HIGH/CRITICAL fail); generate an SPDX SBOM (syft, `linux/amd64`, documented);
   `cosign sign --yes` the index digest; `cosign attest --yes --type spdxjson`
   and `--type slsaprovenance` with a predicate generated from the GitHub
   context; `cosign verify`/`verify-attestation` the staging ref. Only after
   **all** services succeed, apply every tag with `crane tag
   repo@sha256:<index> <tag>`, then assert `crane digest repo:<tag>` equals the
   signed index digest and `cosign verify repo:<tag>` succeeds. Upload SBOMs,
   digests and verification logs as `image-security-*`. Permissions:
   `contents: read`, `packages: write`, `id-token: write`. `crane` is pinned
   with a checksum.
3. `release.yml`: `docker-release` passes `scan: true`, `defer_tags: true`;
   the tag block moves to the new `image-sign` job's `with: tags:` (using the
   same semver/gated-alias lines); `image-sign` needs `docker-release` and uses
   `docker-sign.yml`; `image-evidence` needs `image-sign` and records digests
   from the final tags; `release` needs `image-evidence`. No `id-token` is
   granted anywhere in `docker-build-push.yml`, so promotion callers are
   unaffected.
4. `release-dry-run.yml`: `workflow_dispatch` builds the dispatched commit
   (`github.sha`; no alternate-ref input), calls `docker-build-push.yml` with
   `push: true`, `scan: true`, `defer_tags: true`, then `docker-sign.yml` with
   `type=raw,value=dryrun-<run-id>-<attempt>` tags; records digests and
   verification evidence; no GitHub Release and no alias.
5. `check-alias-policy.sh`: replace the `release.yml` `docker-release` tag
   allowlist with the `image-sign` call's tag block; allowlist the dry-run
   workflow's `dryrun-...` block; add a narrow renderer exception for
   `docker-sign.yml`'s `sign` job `tags: ${{ inputs.tags }}` metadata step
   (the value it renders is always one of the two allowlisted callers, and the
   exception is limited to that file/job); reject aliases/`latest`/`{{major}}`
   anywhere else. Extend `test-alias-policy.sh` with positive and negative
   cases (extra tag, alias in dry-run, dynamic tag outside the allowed
   file/job).
6. Extend `scripts/check-image-security-policy.sh`: signing workflow exists and
   is called by release/dry-run; permissions include `id-token` and `packages`;
   tags are applied only after all services sign; digest equality and
   OIDC-pinned `cosign verify`/`verify-attestation` on the final tag are
   present; dry-run passes scan/sign and cannot move aliases.
7. Update `docs/release-process.md` and `docs/development/ci-gates.md`.

**Acceptance:** a dry-run produces scanned, signed, attested images; the
recorded `cosign verify`/`verify-attestation` succeeds on the final
`dryrun-...` tag; a real release verifies the final `vX.Y.Z`/`X.Y`/`latest`
tags; mutated workflows fail the checkers; alias tests pass.

**Validation:** policy and alias tests; actionlint; shellcheck; dry-run
dispatch (CI-only evidence; local Docker unavailable).

**Risk/approvals:** elevated (release/supply chain); maintainer.

### E5-T3a1a — Request correlation (HTTP and WebSocket)

**Files (6):** `backend/src/middleware/mod.rs`,
`backend/src/middleware/request_id.rs` (new), `backend/src/api/mod.rs`,
`backend/src/api/ws.rs`, `backend/src/api/websocket_core.rs`,
`backend/tests/observability.rs` (new).

**Changes:**

1. `request_id.rs`: accept `X-Request-ID` matching
   `[A-Za-z0-9._-]{1,128}` or generate a UUIDv4; insert it into request
   extensions and the response header; run the inner service inside a
   `tokio::task_local!` correlation scope and add `request_id` to the request
   span. Register in the API router.
2. `api/ws.rs` and `api/websocket_core.rs`: log the correlation id on the
   handshake and carry it in the per-connection span. No protocol change; the
   upgrade response carries the header through the middleware.
3. Tests: echo/generate/reject hostile values (length, charset, newline);
   WS upgrade response header; `/live` and `/ready` remain public and
   unaffected.

**Acceptance:** tests pass; fmt/clippy clean; request ids appear on HTTP
responses and WS handshake logs.

**Validation:** `cargo test --lib`, `cargo test --test observability`, fmt,
clippy.

**Risk/approvals:** elevated (middleware/WS handshake); maintainer.

### E5-T3a1b — OTLP export and outbox job correlation

**Files (7):** `backend/Cargo.toml`, `backend/Cargo.lock`,
`backend/src/telemetry/mod.rs`, `backend/src/main.rs`,
`backend/src/services/email_service.rs`, `backend/src/jobs/email_worker.rs`,
`backend/tests/observability.rs`.

**Changes:**

1. Add OTLP crates compatible with the pinned tracing stack. When
   `OTEL_EXPORTER_OTLP_ENDPOINT` is set, install a batch span exporter plus the
   existing JSON fmt layer; keep `RUST_LOG` behaviour. Add a shutdown flush hook
   in `main.rs`; without the env var, behaviour is unchanged.
2. `email_service.rs`: read the task-local correlation context and merge a
   server-owned `_rustchat_trace` object (`request_id`, optional `traceparent`)
   into `payload_json`, overwriting any caller-supplied `_rustchat_trace`.
   Validate `request_id` and `traceparent` format/length before writing.
3. `email_worker.rs`: extract and validate `_rustchat_trace`; make the attempt
   span a child of the stored `traceparent` when OTLP is enabled, otherwise a
   root span with `request_id`; invalid/missing context falls back to a root
   span. Never log payload contents.
4. Tests: enqueue persists server-owned context; spoofed caller context is
   replaced; valid context resumes, invalid falls back; OTLP-off unchanged; no
   auth material is added to the payload.

**Acceptance:** tests pass; fmt/clippy clean; outbox rows carry trace context
and worker spans carry `request_id`.

**Validation:** `cargo test --lib`, `cargo test --test observability`, fmt,
clippy.

**Risk/approvals:** elevated (telemetry/lifecycle); maintainer.

### E5-T3a2 — RED metrics and metrics authentication

**Files (7):** `backend/src/telemetry/metrics.rs`, `backend/src/api/mod.rs`,
`backend/src/api/health.rs`, `backend/src/config/**`, `.env.example`,
`backend/tests/observability.rs`, `docs/development/ci-gates.md`.

**Changes:**

1. Keep the existing metric **names** (`rustchat_http_requests_total`,
   `rustchat_http_request_duration_seconds`); add bounded
   `method`/`route`/`status` labels to the histogram and record both metrics
   from one middleware using `MatchedPath` only, with an `unmatched` fallback.
   Never label by raw URI. Wire the active-connection and rate-limit counters
   at their existing choke points.
2. Add `RUSTCHAT_METRICS_TOKEN` config (secret, optional). `/metrics` and
   `/stats` require `Authorization: Bearer <token>` with a constant-time
   comparison; unset token → 404. Keep `/live` and `/ready` public.
3. Update `.env.example` and `ci-gates.md`; the T3b scrape README documents the
   bearer token.
4. `/metrics` refreshes the DB-pool gauges (as `/stats` already does) so
   Prometheus never scrapes stale pool data; `/stats` keeps its side effect.
5. Tests: 401 wrong/missing token, 404 when unset, 200 with the token;
   parameterised route yields one bounded label set; a `/metrics` scrape
   populates the pool gauges; `/live`/`/ready` unchanged.

**Acceptance:** metrics are populated and route-normalised; unauthenticated
`/metrics` and `/stats` are not reachable; tests pass.

**Validation:** `cargo test --lib`, targeted integration test, fmt, clippy.

**Risk/approvals:** elevated (metrics/health); maintainer.

### E5-T3b — Alerting, dashboards and SLOs

**Files (~9):** `deploy/observability/prometheus/rules.yml` (new),
`deploy/observability/prometheus/alerts.yml` (new),
`deploy/observability/grafana/rustchat-dashboard.json` (new),
`deploy/observability/README.md` (new),
`scripts/check-observability-assets.sh` (new),
`scripts/test-observability-assets.sh` (new), `.github/workflows/ci.yml`,
`docs/operations/slo.md` (new), `docs/development/ci-gates.md`.

**Changes:**

1. Alert rules for 5xx rate, p99 latency, readiness failure, DB pool
   saturation, WS dropped messages, replay lag and `resync_required`, using
   only metric names that exist in `telemetry/metrics.rs`.
2. A minimal Grafana dashboard (RED, WS, replay, DB pool) with a stable
   datasource template variable.
3. Scrape/alertmanager examples using `Authorization: Bearer
   ${RUSTCHAT_METRICS_TOKEN}`.
4. `docs/operations/slo.md`: SLIs, targets, error-budget policy and the alert
   mapping.
5. `scripts/check-observability-assets.sh`: validate YAML/JSON syntax, assert
   every metric referenced by rules/dashboard exists in `metrics.rs`, and
   assert `/metrics` auth guidance is present; mutation tests fail on a
   renamed/missing metric or invalid JSON. Wire into `ci.yml`.

**Acceptance:** checker + mutation tests pass; dashboards parse; docs build.

**Validation:** `bash scripts/test-observability-assets.sh`; actionlint; docs
checks.

**Risk/approvals:** elevated; maintainer.

### E5-T4 — Upgrade and rollback (maintenance window)

**Files (7):** `docs/operations/runbook.md`, `docs/release-process.md`,
`scripts/upgrade-rehearsal.sh` (new), `scripts/test-upgrade-rehearsal.sh`
(new), `.github/workflows/ci.yml`, `.github/workflows/nightly.yml`,
`docs/development/ci-gates.md`.

**Changes:**

1. Document the migration policy: append-only migrations, expand/contract for
   destructive changes (add nullable → backfill → switch reads → drop in a
   later release), startup migration behaviour, sqlx advisory-lock
   serialization, backup-before-upgrade, and the single-host maintenance-window
   limitation. Remove the unshipped three-node zero-downtime procedure.
2. `scripts/upgrade-rehearsal.sh`: start the previous published backend
   (`RUSTCHAT_UPGRADE_BASE_VERSION`, default 0.5.1) against
   Postgres/Redis/RustFS; seed representative data; take a pre-upgrade dump;
   measure stop/start; start the HEAD backend; wait for readiness; assert data
   and migration counts plus a smoke request; record measured downtime and fail
   above `RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS` (default 120). Then roll back:
   stop HEAD, restore the dump, start the base image, assert the same data.
3. `scripts/test-upgrade-rehearsal.sh`: database-free static tests for
   argument validation, timeout/target parsing, and fail-closed behaviour with
   stubbed docker/psql/curl.
4. Add an `Upgrade Rehearsal` CI job for PRs touching migrations, the scripts,
   deployment docs or workflows (path-filtered, not a `CI Complete` member),
   plus a nightly run on `main`. Document why it is not a required merge
   context.
5. Document rollback: previous image + pre-upgrade dump; forward-fix preferred
   for additive migrations. Record measured results.

**Acceptance:** static tests pass; CI rehearsal completes with data intact,
downtime under target and successful rollback; docs no longer claim
zero-downtime for Compose.

**Validation:** `bash scripts/test-upgrade-rehearsal.sh`; shellcheck;
actionlint; CI rehearsal; docs checks.

**Risk/approvals:** elevated (migration/deploy); maintainer.

### E5-T5a — Backup/restore drill including object storage

**Files (6):** `scripts/backup-restore-check.sh`,
`scripts/dr-consistency-check.sh` (new),
`scripts/test-dr-consistency-check.sh` (new), `.github/workflows/ci.yml`,
`.github/workflows/nightly.yml`, `.github/workflows/release.yml`.

**Changes:**

1. Extend `backup-restore-check.sh` with `--with-objects` (env:
   `RUSTCHAT_S3_ENDPOINT`, `RUSTCHAT_S3_BUCKET`, keys). The script installs a
   checksum-verified pinned `mc` into its own temp directory (or uses
   `RUSTCHAT_MC_BIN`), so it works both on the runner and inside the
   `pgvector/pgvector:pg16` client container, and creates the bucket
   idempotently. After seeding, upload a deterministic object and insert a
   `files` row for the seeded user with matching key/size/sha256; dump/restore;
   verify the restored row and fetch the object to compare the checksum.
   Without the flag, keep the DB-only path and print an explicit
   `SKIP: object storage not configured` message.
2. `scripts/dr-consistency-check.sh`: upload/seed → `mc mirror` bucket to a
   backup location → delete the source object (and corrupt a copy) → restore
   from backup → verify size/sha256 and the DB row; fail closed on a missing or
   mismatched object.
3. `scripts/test-dr-consistency-check.sh`: mutation tests for missing object,
   checksum mismatch, empty backup and missing env, plus a dry-run argument
   test.
4. Provision RustFS per job: add a digest-pinned RustFS service container
   (credentials, `rustchat` bucket creation, port) to the CI `Backup Restore`
   job, a new nightly `DR Drill` job, and the release `recovery-evidence` job.
   Pass `RUSTCHAT_S3_*` into the pg16 client container (the script installs
   `mc` itself, so no host binary needs mounting). The nightly job is **not**
   path-filtered and uploads a result artifact/summary.
5. `release.yml` `recovery-evidence` runs
   `backup-restore-check.sh --with-objects`, so releases prove both legs.

**Acceptance:** DB+object drill passes; missing object and checksum mismatch
fail; scheduled drill produces an artifact; release evidence covers objects.

**Validation:** `bash scripts/test-dr-consistency-check.sh`; local/CI drill with
RustFS; shellcheck; actionlint.

**Risk/approvals:** elevated (backup/DR); maintainer.

### E5-T5b — RPO/RTO and recovery documentation

**Files (4):** `docs/admin/backup-restore.md`,
`docs/operations/runbook.md`, `docs/deployment.md`,
`docs/development/ci-gates.md`.

**Changes:** declare RPO 24h (conditional on the daily dump + object mirror)
and RTO 1h; add retention, encryption, off-site copy and verification
requirements; document PITR as operator-supplied (`wal_level`, archiving) and
not shipped; reconcile every example (including `docs/deployment.md`) to one
RustFS tool path; document restore order (DB → objects → reference
verification) and the measured drill result.

**Acceptance:** docs checks pass; statements match the executed drill; no mixed
`rclone`/`mc` or unsupported RPO claim remains.

**Risk:** standard.

### E5-T7a — Runbook and admin documentation fixes

**Files (6):** `docs/operations/runbook.md`, `docs/admin/installation.md`,
`docs/admin/reverse-proxy.md`, `docs/admin/backup-restore.md`,
`docs/deployment.md`, `docs/quickstart.md`.

**Changes:** reorganise the runbook around Compose with a labelled bare-metal
appendix; complete the first-time `.env` recipe with every required variable;
remove prod port-3000 commands; keep the existing
`rustchat_http_requests_total`/`rustchat_http_request_duration_seconds_bucket`
queries but add the T3 `route`/`method`/`status` label dimensions; remove the
`ws_handler` span filter; fix reverse-proxy `version: '3.8'`, image names and
Nginx upstream service names/ports.

**Acceptance:** docs checks pass; no stale service/image/port reference remains;
Kubernetes is still explicitly documented as unsupported (do **not** remove
that notice).

**Risk:** standard.

### E5-T7b — Executable-docs checker and verification evidence

**Files (5):** `docs/scripts/check-runbook.mjs` (new),
`docs/scripts/test-check-runbook.mjs` (new), `docs/package.json`,
`.github/workflows/docs-ci-cd.yml`,
`docs/operations/runbook-verification.md` (new).

**Changes:** checker validates compose service names, published image names,
documented ports and env vars against `docker-compose*.yml`/`.env.example`,
rejects `--build` for the prod compose and stale `rustchat_backend`/`3000`
prod references; mutation tests for each rule; wire into `docs:check-*` and
docs CI. Evidence file lists each executable command, the environment, and the
observed result; commands that cannot be executed are recorded with a reason
and follow-up.

**Acceptance:** docs link/config/hygiene/build pass; checker mutation tests
pass; evidence exists.

**Risk:** standard.

## 6. Validation per task

1. Targeted tests first (script tests, `cargo test`, integration test, docs
   checker).
2. `cargo fmt --all -- --check` and `cargo clippy --all-targets
   --all-features -- -D warnings` for Rust changes.
3. `scripts/test-gate-propagation.sh` for any aggregate change.
4. `actionlint` for workflows; `shellcheck`/`bash -n` for scripts.
5. Docs checks (`docs:check-links`, `docs:check-config`, `docs:check-hygiene`,
   `docs:build`) for documentation.
6. Full CI is the final proof; no PR is created with a known-red targeted test.
7. A review subagent pass before PR creation, then the required code-owner
   approval before merge.

Local Docker is unavailable, so compose config/smoke, image scan/sign/dry-run,
upgrade rehearsal and the DR drill are validated in CI; local validation uses
the Postgres/Redis/RustFS stack and database-free mutation tests. This
limitation is stated in each PR.

## 7. Risks and mitigations

- **Index-digest mismatch:** signing the index and tagging by digest is
  verified with `crane digest` equality and `cosign verify` on the final tag;
  no rebuild happens after signing.
- **Partial tags:** `docker-sign.yml` signs/verifies **all** services before
  applying any tag; a mid-tag registry failure is documented and re-running is
  safe because digests are immutable.
- **Keyless signing permissions:** only `docker-sign.yml` requests
  `id-token: write`; its two callers grant it. `docker-build-push.yml` never
  requests OIDC, so `promote`/`docker-publish`/PR callers keep their current
  ceilings.
- **Trivy false positives:** `--ignore-unfixed` and a reviewed ignore file only
  for accepted findings; never blanket-downgrade.
- **Alias policy:** release tags move to `image-sign`; the checker allowlist and
  mutation tests move with them; dry-run tags are immutable and allowlisted.
- **Cardinality:** RED labels use `MatchedPath` only with an `unmatched`
  fallback; a test asserts one label set for a parameterised route.
- **Metrics lockout:** token documented in scrape config; tests cover
  missing/wrong token; `/live` and `/ready` unaffected.
- **Trace spoofing/exposure:** `_rustchat_trace` is server-owned, validated and
  overwritten; admin payload exposure tested; no auth material stored.
- **Upgrade cost/flakiness:** path-filtered + nightly, bounded timeout, cached
  images, deterministic readiness waits.
- **DR flakiness:** per-job RustFS with healthcheck, bounded startup retries
  only, stable keys/checksums, fail-closed messages.
- **Docs churn:** T4/T5/T7 are sequential and rebased after each merge.
- **Hidden gate change:** `compose-smoke` and `Secret Scan` members are
  reflected in gate-propagation fixtures and `ci-gates.md` (RI-C06).

## 8. Rollback

Each task is one PR and can be reverted independently:

- T1: restore the previous prod Compose/docs and aggregate member.
- T2a/T2b: remove the scan/sign inputs and jobs; published images remain valid.
- T3a1a/T3a1b/T3a2: disable OTLP with the env var; revert middleware/metrics
  auth only with a documented exposure decision.
- T3b: remove assets/checker; runtime unaffected.
- T4: revert docs/scripts; no schema change.
- T5a/T5b: revert drill/docs; existing DB restore evidence remains.
- T6: revert the decision note.
- T7a/T7b: revert docs/checker; no runtime impact.

No migration or protocol change is introduced by E5. Branch-protection
contexts are unchanged.

## 9. Execution and evidence

- Plan and T6 land first.
- One subagent per task; no subagent pushes, opens PRs, or merges. The
  orchestrator reviews, fixes, pushes and merges.
- Each PR records the commands run and their results, including CI-only
  evidence links (compose smoke, image dry-run, upgrade rehearsal, DR drill).
- The P6 evidence table is written in T7b after all gates are demonstrated, in
  the same style as E4's P5 evidence.

## 10. Review corrections

### First review (2026-12-13)

1. Partial/unsigned releases — scan barrier added.
2. Dry-run incompatibility — separate workflow.
3. Signing permissions — explicit `id-token`/`packages`.
4. Trace continuity narrowed — epic amended.
5. Zero-downtime changed — epic amended to maintenance window.
6. Object existence ≠ recovery — mirror/delete/restore drill.
7. Task scopes vs contract — exact manifests and splits.
8. T1 validation gap — push profile, full env, path filters, smoke deploy.
9. Missing CI/regression files — added.
10. Oversized tasks — split.
11. T7 wording — unsupported notice retained.

### Second review (2026-12-13)

1. **Signatures did not cover the pulled index** — replaced digest signing with
   an index staging reference, index signing, and `crane tag` after
   verification (D4).
2. **Moving aliases bypassed the barrier** — `promote.yml` now passes
   `scan: true`; release tags and aliases are signed; `main`/`nightly` are
   scanned but unsigned, stated explicitly (D3/D4).
3. **OIDC permission ceiling** — signing isolated in `docker-sign.yml`, called
   only by release/dry-run, which grant the permissions; the multi-arch workflow
   never requests OIDC (D4).
4. **PR scan acceptance** — PRs stay `push: false`; registry scans run on
   release/promotion/dry-run only (D3).
5. **T3a1 file limit** — split into T3a1a (request correlation) and T3a1b
   (OTLP + outbox); `middleware/mod.rs` and `main.rs` are in scope.
6. **Outbox context mechanism** — task-local capture, server-owned reserved
   key, validation, spoof/OTLP-off tests, admin exposure acknowledged (D7).
7. **RustFS reuse assumption** — per-job RustFS provisioning specified for CI,
   nightly and release (T5a).
8. **`compose-smoke` gate semantics** — added to `CI Complete` with
   gate-propagation fixtures, so T1 precedes T2a (D11, §4).
9. **T2a file count** — corrected to the actual manifest.
10. **Issue #418 mapping** — body will be regenerated from the split epic
    checklist before implementation starts.
11. **Stale metric names** — T3a2 keeps the metric names; T7a keeps the queries
    and adds the label dimensions.

### Third review (2026-12-13)

1. **`docker-publish.yml` would stall** — added to T2a and now passes
   `scan: true`, so every pushed image passes the barrier.
2. **`docker-sign.yml` alias renderer** — narrow file/job exception added to
   `check-alias-policy.sh` with mutation tests; OIDC identity/issuer pinning
   added to signature verification.
3. **`mc` inside the pg16 container** — the script installs its own pinned
   binary in a temp dir; no host-binary assumption.
4. **Dry-run `ref`** — removed; the dispatched commit is built.
5. **Mixed storage tools in `docs/deployment.md`** — added to T5b.
6. **Stale DB-pool gauges** — `/metrics` now refreshes them in T3a2.
