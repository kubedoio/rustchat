# Epic E5 — Operability and Supply Chain

**Goal:** someone other than the author can deploy, upgrade, observe, back up and
recover RustChat without guessing.
**Depends on:** E1.
**Exit gate:** P6.
**Target:** 5 weeks (parallel with E2/E3).

## Tasks

### E5-T1 — Production Compose hardening
- **Scope:** `docker-compose.prod.yml`, `docker-compose.yml`, docs.
- **Deliverable:** prod compose references published `0.5.x`/release images
  instead of building source; Postgres/Redis pinned by version+digest; resource
  limits; healthchecks; no default secrets.
- **Tests:** `docker compose config`; a smoke deploy from a clean host.
- **Risk:** elevated (deployment model).

### E5-T2 — Image signing, scanning, provenance
- **Scope:** `.github/workflows/release.yml`, `docker-build-push.yml`,
  `security.yml`, docs.
- **Deliverable:** Cosign signing, Trivy/Grype scan gating high/critical,
  provenance attestation, secret scanning; SBOMs retained.
- **Tests:** a release dry-run produces signed, scanned images and attestations.
- **Risk:** elevated (release).

### E5-T3 — Observability
- **Scope:** `backend/src/telemetry/**`, `backend/src/api/health.rs`,
  `deploy/observability/**` (new), docs.
- **Deliverable:** OTLP export; HTTP→WS→job trace/request id propagation;
  route-normalised RED metrics; alert rules; Grafana dashboard JSON; SLOs;
  `/metrics` and `/stats` authenticated or bound to an internal interface.
- **Tests:** trace continuity test; alert rule lint; metrics endpoint auth.
- **Risk:** elevated.

### E5-T4 — Upgrade and rollback
- **Scope:** `docs/operations/runbook.md`, `docs/release-process.md`,
  new upgrade test script.
- **Deliverable:** expand/contract migration policy; zero-downtime upgrade
  rehearsal; documented rollback; startup migration race avoided (migrate job or
  advisory lock).
- **Tests:** upgrade N→N+1 with traffic; rollback rehearsal.
- **Risk:** elevated (migration/deploy).

### E5-T5 — Backup, restore and DR
- **Scope:** `scripts/backup-restore-check.sh`, `docs/admin/backup-restore.md`,
  `docs/operations/runbook.md`, CI.
- **Deliverable:** declared RPO/RTO; automated restore drill; PITR guidance;
  object-storage consistency check.
- **Tests:** scheduled drill green; documented result.
- **Risk:** elevated.

### E5-T6 — Helm chart (conditional)
- **Condition:** run only if the maintainer confirms Kubernetes as a supported
  target. Otherwise close as "not planned" and remove the claim from
  `docs/admin/installation.md`.
- **Scope:** `deploy/helm/rustchat/**` (new).
- **Deliverable:** chart with Deployment/StatefulSet, Services, Ingress,
  Secrets, PDB, migrate Job, values for Postgres/Redis/S3.
- **Tests:** `helm lint` + kind install + smoke test.
- **Risk:** elevated.

### E5-T7 — Runbook verification
- **Scope:** `docs/operations/runbook.md`, `docs/admin/*`.
- **Deliverable:** every runbook command executed at least once in a test
  environment; stale versions/paths removed.
- **Tests:** docs CI + a checklist signed off.
- **Risk:** standard.

## Exit checklist

- [ ] T1 prod compose hardened
- [ ] T2 signing + scanning
- [ ] T3 traces/alerts/dashboards
- [ ] T4 upgrade + rollback rehearsed
- [ ] T5 restore drill
- [ ] T6 Helm decision executed
- [ ] T7 runbook verified
- [ ] P6 gate demonstrated
