# Release Process

This document describes how RustChat releases are made, versioned, and published.

## Versioning Philosophy

RustChat follows [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html):

| Component | Meaning | Example |
|-----------|---------|---------|
| `MAJOR` | Incompatible API or behavior changes | `1.0.0` |
| `MINOR` | New features, backward compatible | `0.4.0` |
| `PATCH` | Bug fixes and security patches | `0.3.6` |

### Pre-1.0 Compatibility

Before `1.0.0`, minor version bumps **may include breaking changes**. Patch versions are safe to upgrade within the same minor line. Always review `CHANGELOG.md` before upgrading.

After `1.0.0`, SemVer guarantees strict backward compatibility within major versions.

## Release Channels

### Stable Releases

Stable releases are created from Git tags matching `v*.*.*` (e.g., `v0.3.6`). They are the recommended choice for production use.

**Container tags published:**

| Tag | Example | Behavior |
|-----|---------|----------|
| `X.Y.Z` | `0.3.6` | Immutable — points to exactly this release |
| `X.Y` | `0.3` | Rolling minor — receives latest patch in this minor line |
| `latest` | `latest` | Always points to the most recent stable release |

Container tags do **not** carry the Git tag's `v` prefix: Git tag `v0.5.1`
publishes image tag `0.5.1`. The two rolling aliases (`X.Y` and `latest`) are
updated **only** by stable `vX.Y.Z` Git tags; prereleases never move them (see
[Release Candidates](#release-candidates)). Stable release runs share the
`release-moving-aliases` concurrency group with `cancel-in-progress: false`, so
two tags pushed close together serialize their per-service alias pushes instead
of interleaving them.

**What happens when a stable tag is pushed:**
1. The `Release` workflow triggers
2. Validation checks run (VERSION file, backend/frontend/push-proxy manifests and lockfiles, CHANGELOG.md, alias policy)
3. Restore evidence (P006) runs `scripts/backup-restore-check.sh --with-objects` (database **and** objects) against a fresh PostgreSQL 16/pgvector database on the exact tagged commit; a failed restore blocks the remaining steps
4. Every platform digest of the multi-arch images (`linux/amd64`, `linux/arm64`) is scanned by Trivy (HIGH/CRITICAL, fixed vulnerabilities only) and pushed to GHCR; the merged multi-arch index is staged under an immutable `staging-<run-id>-<attempt>-<service>` tag
5. The `image-sign` job re-scans the staged index, generates an SPDX SBOM, signs the index digest with cosign keyless (GitHub OIDC), attaches SPDX and SLSA provenance attestations, verifies signature and attestations, and only then applies the `X.Y.Z` (`{{version}}`) tag and — for stable releases — the `X.Y` and `latest` aliases to that same digest
6. The `image-evidence` job resolves the immutable digest of every published tag, verifies the `X.Y` and `latest` aliases point at the same manifest, fails if a final version tag does not resolve to the signed staging digest (its digest record and final-tag signature verification log are required), and collects the SPDX SBOMs produced from the signed indexes
7. The digest record and SBOMs are attached to the GitHub Release as assets (`image-digests-<version>.txt`, `sbom-<service>-<version>.spdx.json`)
8. GitHub Release is created with changelog content and the evidence assets

### Release Candidates

Pre-release tags with a suffix trigger release candidate builds:

- Tag format: `v0.4.0-rc.1`, `v0.4.0-rc.2`
- Only the exact RC tag is published (e.g. `0.4.0-rc.1`)
- Neither `latest` nor the rolling `X.Y` alias (`0.4`) is created or moved —
  both keep pointing at the most recent stable release
- GitHub Release is marked as **pre-release**

RCs are useful for testing significant changes before declaring them stable.

### Development Images (`main`, `nightly`, `nightly-<sha>`)

Development images are built from the `main` branch by the promotion workflow,
not on a calendar schedule.

| Tag | Example | Behavior |
|-----|---------|----------|
| `main` | `main` | Rolling — points at the most recently promoted `main` commit |
| `nightly` | `nightly` | Rolling — same target as `main`; overwritten on every promotion (not "every night") |
| `nightly-<sha>` | `nightly-a1b2c3d` | Commit-stamped — identifies the exact promoted commit |

There is **no** `nightly-YYYYMMDD` tag: development images are not produced on a
calendar schedule.

**Only promotable commits get a `nightly-<sha>` image.** The moving aliases
advance only when the [promotion-gate check set](development/ci-gates.md)
(which includes the post-merge `Backend Integration Tests`) is green for the
exact commit **and** that commit is still the head of `main` when promotion runs
(RI-C03). A commit that fails a required post-merge integration check is not
promoted. A commit that was superseded by a newer merge, or whose queued
promotion run was replaced (GitHub keeps only one pending run per concurrency
group), is a clean no-op and is **not** rebuilt — so it never gets a
`nightly-<sha>` image. That is deliberate: a superseded promotion must not spend
an hour building an image whose aliases can never be published.

Every `main` commit still has a non-promoted, immutable diagnostic image
published by `docker-publish.yml`, tagged `sha-<full-sha>`. Use that image to
inspect a commit that was not promoted.

**Important:** Nightly images are **not stable**. They are built from a recent
`main` commit and may contain incomplete features or regressions. Use them only
for testing and feedback.

Nightly builds **do not** create GitHub Releases and **do not** update the
`latest` tag.

**Moving-alias promotion gate:** the `main`, `nightly`, and `nightly-*` moving
aliases are advanced by `.github/workflows/promote.yml` **only** after the
[promotion-gate check set](development/ci-gates.md) (which includes the
post-merge `Backend Integration Tests`) is green for the exact `main` commit
(RI-C03). A commit that fails a required post-merge integration check is not
promoted; only its non-promoted, SHA-scoped diagnostic image exists.

**Serialization and the main-tip check.** Promotions run in the
`promote-moving-aliases` concurrency group with `cancel-in-progress: false`, so
overlapping runs queue instead of interrupting an in-flight alias push. GitHub
keeps only **one pending run per concurrency group**: when several promotions
queue up, an older queued run can be replaced by a newer one (a queued
`workflow_dispatch` is replaceable in the same way). Every run re-checks that
its target is still the head of `main`; a superseded run exits successfully
without building or pushing anything. Once the tip check passes, the expected
SHA is passed into the reusable build workflow, which re-resolves `main`
immediately before publishing each manifest and fails closed if `main` moved
while the images were building.

**Manual backfills.** `promote.yml` can be dispatched with a `sha` input. By
default the main-tip check still applies, so dispatching an older commit exits
as superseded with a step summary that tells the operator to set
`allow_backfill=true`. That input is the only deliberate override of the tip
check. A backfill checks out and builds **the requested commit**, and stamps
that same SHA into the image's `VCS_REF`, so the image content and its build
metadata both match the request rather than the current head of `main` (the
reusable build workflow receives the resolved target as `source_sha` and rejects
anything that is not a full 40-character hex commit SHA before building). It
publishes **only** the immutable `nightly-<sha>` tag — never the shared `main`
or `nightly` aliases — so re-publishing an older commit cannot roll either alias
backwards. Use it only to re-publish a specific commit, never as a substitute
for normal promotion.

## Release Gate

A `v*.*.*` tag publishes only the **exact** tagged commit, and only after the
[release-gate set](development/ci-gates.md) is satisfied for that commit:
`CI Complete`, `Security Complete`, `dco-check`, `Backend Integration Tests`,
plus version/changelog validation, the migration matrix, and restore evidence
(`Restore Evidence (P006)` runs on the tag regardless of changed paths). Buzz
deterministic compatibility (RI-C08/P007) is **planned and not yet enforced**.

## Image Signing, Provenance, and Release Dry Runs

Release and dry-run images are signed **before** any release tag exists.

1. `docker-build-push.yml` snapshots each merged multi-arch index under an
   immutable, run-scoped `staging-<run-id>-<attempt>-<service>` tag and uploads
   a `staging-ref-<service>` artifact containing that ref and the registry
   digest. Callers that sign pass `defer_tags: true`, so the release tags are
   **not** applied here. Each platform push also carries buildx
   `provenance: mode=max`; that attestation is unsigned and is not the evidence
   downstream verifiers consume.
2. `docker-sign.yml` re-scans every concrete platform of the staging index with
   Trivy (HIGH/CRITICAL, fixed vulnerabilities only), generates one SPDX JSON
   SBOM with syft from the `linux/amd64` variant, then signs the **index
   digest** (`repo@sha256:...`) with `cosign sign` keyless (GitHub OIDC) and
   attaches two attestations: SPDX (`--type spdxjson`) and a SLSA provenance
   predicate (`--type slsaprovenance`) built from the GitHub context (repository,
   commit, ref, workflow, run id/attempt, service, signed digest). Signatures and
   attestations are verified immediately against the GitHub OIDC issuer and this
   repository's signing workflows.
3. Tag application is gated by an all-services scan/sign barrier: the tag step
   only starts after **every** requested service was scanned, signed, attested
   and verified, and it re-checks that signed-services marker first, so a
   partial signing run creates no tags at all. Once the barrier passes, tags are
   applied sequentially (per service and per tag, including the immutable
   `{{version}}` tag) with `crane tag`; each tag is then checked with
   `crane digest repo:<tag>` against the signed index digest and re-verified
   with `cosign verify`/`verify-attestation`. Because application is
   sequential, a registry failure partway through can leave earlier
   services/tags applied while later ones are missing. If that happens, recover
   by re-running signing for the missing service (reusing the same run-scoped
   staging index/digest) or, if a tag must be withdrawn, restore the prior
   digest before republishing; never hand-repoint a partially applied tag.
4. `image-evidence` records the digests of the **final** tags (not the staging
   tags) and re-checks `X.Y`/`latest` consistency for stable releases. It also
   binds the evidence to the signed indexes: for every service it requires the
   signing job's `digest-<service>.txt` and final-tag verification log, and
   fails if a final version tag does not resolve to exactly the signed staging
   digest. Only then are the SBOMs generated at signing time attached. Dry-run
   signatures produced by `release-dry-run.yml` are rehearsal evidence, not
   release evidence: they cover a `dryrun-<run-id>-<attempt>` tag and are never
   accepted as proof that a release image was signed.

`release-dry-run.yml` (manual dispatch, `main` recommended) rehearses this
end-to-end on `github.sha`: it builds and pushes, runs the scan barrier, signs
and attests, and applies exactly one immutable
`dryrun-<run-id>-<attempt>` tag per service. It never creates a GitHub Release
and never moves `X.Y`, `latest`, `main`, `nightly`, or `nightly-<sha>`.
Signing, attestation and tag application can only be exercised in GitHub
Actions: local Docker does not mint an OIDC token, so a local rehearsal proves
the workflow shape, not the registry outcome.

## Migration and Upgrade Policy

RustChat ships one supported topology: a single-host Compose deployment. An
upgrade is therefore a **maintenance window**, not a zero-downtime rolling
update. The operator procedure is in
[`docs/operations/runbook.md`](operations/runbook.md#upgrade-maintenance-window);
this section records the release-side rules.

- **Migrations are append-only.** Never edit, rename, reorder or delete a
  migration that has shipped: SQLx verifies each file's checksum from
  `_sqlx_migrations` at startup.
- **Destructive changes use expand/contract.** Add a nullable column or new
  object, backfill it, switch reads/writes to it, and drop/rename the old object
  in a **later** release. The previous image must keep working against the
  migrated schema so the image-pin rollback path stays valid.
- **Startup migration behaviour.** The backend runs `sqlx::migrate!` before it
  serves traffic. SQLx takes a PostgreSQL advisory lock, so concurrent starts
  serialize instead of racing; `/api/v1/health/ready` stays 503 until all
  embedded migrations are applied and none failed.
- **Back up before upgrading.** Operators take a custom-format `pg_dump` before
  stopping the old containers. It is the rollback source for destructive or
  unknown migrations.
- **Rollback = previous image + pre-upgrade dump.** Restoring the dump discards
  writes made after it. For additive migrations, roll forward with a patch
  release when those writes must be preserved.
- **No zero-downtime claim.** A single host publishes one backend port; stopping
  the old backend is part of the window.

Every release is rehearsed by `scripts/upgrade-rehearsal.sh`: it resolves the
previously published base from `RUSTCHAT_UPGRADE_BASE_IMAGE` (default
`ghcr.io/kubedoio/rustchat-backend:${RUSTCHAT_UPGRADE_BASE_VERSION}`, with
`RUSTCHAT_UPGRADE_BASE_VERSION` defaulting to `0.5.1`) and the candidate target
from `RUSTCHAT_UPGRADE_TARGET_IMAGE` (default the same prefix plus
`RUSTCHAT_VERSION`). It starts the base against digest-pinned
Postgres/Redis/RustFS, seeds a user/channel/message set, takes the pre-upgrade
dump, measures stop → target-ready downtime, asserts the rows and migration
count survive, then restores the dump and restarts the base image. The run fails
above `RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS` (default 120). `Upgrade Rehearsal`
runs path-filtered in CI and nightly on `main`; it is deliberately **not** a
member of `CI Complete` (see
[`docs/development/ci-gates.md`](development/ci-gates.md#upgrade-rehearsal-not-a-ci-complete-member)).

## Maintainer Release Checklist

Before cutting a release, run the readiness check:

```bash
./scripts/check-release-ready.sh
```

This validates formatting, clippy, version and lockfile consistency, and working
tree cleanliness.

Then follow this checklist:

- [ ] All CI checks pass on `main`
- [ ] `CHANGELOG.md` is updated with release notes
- [ ] `[Unreleased]` section is empty (all items moved to the versioned section)
- [ ] Version bumped in all versioned files. Run `./scripts/bump-version.sh X.Y.Z`,
      which updates the manifests and resyncs `backend/Cargo.lock`,
      `push-proxy/Cargo.lock`, and `frontend/package-lock.json`:
  - [ ] `VERSION`
  - [ ] `backend/Cargo.toml`
  - [ ] `frontend/package.json`
  - [ ] `push-proxy/Cargo.toml`
- [ ] `scripts/check-release-ready.sh` passes
- [ ] `scripts/release-notes-check.sh` passes
- [ ] No open security advisories blocking the release
- [ ] `Upgrade Rehearsal` is green for the release candidate commit (a
      path-filtered PR run or the nightly `main` run), proving data preservation,
      migrations at HEAD, measured downtime and rollback
- [ ] Container images build locally: `docker compose build`
- [ ] Commit the version bump: `git add -A && git commit -s -m "chore(release): bump version to X.Y.Z"`
- [ ] Tag: `git tag -s vX.Y.Z -m "Release vX.Y.Z"` (set `user.signingkey`, or pass `-u <key-id>`)
- [ ] Verify the tag signature: `git tag -v vX.Y.Z`
- [ ] Push: `git push origin main && git push origin vX.Y.Z`
- [ ] Wait for the `Release` workflow to complete
- [ ] Verify the GitHub Release and container images are published
- [ ] Verify the release assets include the image digest record and SBOMs
- [ ] Verify a published tag's signature and attestations (commands in
      [Verifying Published Images](#verifying-published-images)); optionally run
      the `Release Dry Run` workflow first to rehearse the same pipeline on `main`
- [ ] Announce in GitHub Discussions (optional)

## Example: Creating v0.4.0

```bash
# 1. Ensure you're on main and everything is clean
git checkout main
git pull origin main

# 2. Run readiness checks
./scripts/check-release-ready.sh
./scripts/release-notes-check.sh 0.4.0

# 3. Bump the version everywhere (manifests and lockfiles)
./scripts/bump-version.sh 0.4.0

# 4. Update CHANGELOG.md — move [Unreleased] items to [0.4.0]

# 5. Commit and tag
git add -A
git commit -s -m "chore(release): bump version to 0.4.0"
git tag -s v0.4.0 -m "Release v0.4.0"

# 6. Push
git push origin main
git push origin v0.4.0

# 7. The Release workflow triggers automatically
# Verify at: https://github.com/kubedoio/rustchat/actions
```

## Verifying Published Images

After a release completes, verify the images:

```bash
# List available tags for the backend image
skopeo list-tags docker://ghcr.io/kubedoio/rustchat-backend

# Pull and inspect a specific version (image tags omit the Git tag's `v`)
docker pull ghcr.io/kubedoio/rustchat-backend:0.5.1
docker pull ghcr.io/kubedoio/rustchat-frontend:0.5.1

# Verify multi-arch support
docker manifest inspect ghcr.io/kubedoio/rustchat-backend:0.5.1

# Verify the keyless signature and both attestations. The identity is the
# reusable signing workflow invoked at the release tag; pinning the issuer and
# identity is mandatory (an unconstrained `cosign verify` proves nothing).
cosign verify \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/kubedoio/rustchat/\.github/workflows/(docker-sign|release)\.yml@refs/tags/v[0-9].*$' \
  ghcr.io/kubedoio/rustchat-backend:0.5.1
cosign verify-attestation \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/kubedoio/rustchat/\.github/workflows/(docker-sign|release)\.yml@refs/tags/v[0-9].*$' \
  --type spdxjson ghcr.io/kubedoio/rustchat-backend:0.5.1
cosign verify-attestation \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/kubedoio/rustchat/\.github/workflows/(docker-sign|release)\.yml@refs/tags/v[0-9].*$' \
  --type slsaprovenance ghcr.io/kubedoio/rustchat-backend:0.5.1

# Confirm the tag still resolves to the digest recorded in the release assets
crane digest ghcr.io/kubedoio/rustchat-backend:0.5.1
```

**Identity policy.** Release artifacts are signed by the reusable
`docker-sign.yml` workflow invoked from the `Release` workflow at a
`refs/tags/v*` ref. GitHub's OIDC identity for a reusable workflow can report
either the called workflow (`docker-sign.yml`) or the caller (`release.yml`),
so the commands above accept exactly those two workflows and only at a release
tag; they cannot match a branch run or a dry run. Internally,
`docker-sign.yml` and `release-dry-run.yml` verify with a broader regexp —
`(docker-sign|release|release-dry-run)@refs/(heads|tags)/.+` — because the same
signing workflow is reused for `main` rehearsals and branch runs. That broad
identity intentionally accepts dry-run and branch signatures; it is for internal
verification only and **must not** be cited as proof of a release. Only the
tag-scoped identity above proves a released image was signed by the release
pipeline.

The Release workflow also attaches evidence assets to every GitHub Release:

- `image-digests-<version>.txt` — the immutable digest (`image@sha256:...`) of each
  service image and the per-platform child digests of the multi-arch index. For
  stable releases it also records the resolved `X.Y`/`latest` alias digests. To pin
  a deployment, reference the recorded digest directly
  (`ghcr.io/kubedoio/rustchat-backend@sha256:...`); it is immutable even if a moving
  tag is later re-published.
- `sbom-<service>-<version>.spdx.json` — an SPDX software bill of materials for each
  image (generated by `docker-sign.yml` from the signed multi-arch index; the
  `linux/amd64` variant is scanned).

The digest record is produced by `scripts/record-image-digests.sh`, which also
*enforces* alias consistency for stable releases: if `X.Y` or `latest` resolves to
anything other than the version tag's manifest, the workflow fails. Prereleases
record evidence without enforcement, since their aliases may legitimately point at
the previous stable release.

## Rollback Procedure

Operator rollback of a deployed Compose host (previous image + pre-upgrade
dump, with the measured maintenance window) is documented in
[`docs/operations/runbook.md`](operations/runbook.md#upgrade-maintenance-window).
The steps below cover release engineering after a bad **published** release.

If a stable release has a critical issue:

1. **Immediate:** Pin your deployments to the previous stable **image** tag (`X.Y.Z`) instead of `latest` or `X.Y`
2. **Fix:** Open a PR with the fix against `main`
3. **Patch release:** After merge, cut a new patch release (Git tag `vX.Y.Z`, image tag `X.Y.Z`) following the normal checklist
4. **Communication:** Post in GitHub Discussions about the issue and the fix

**Why we don't delete/re-tag:** Docker image tags and GitHub Releases should be treated as immutable. Re-tagging breaks caches and reproducibility. Always issue a patch release instead.

## Changelog Rules

- Follow [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
- Add changes under `[Unreleased]` during development
- Move items to a versioned section at release time
- Categorize as:
  - `Added` — New features
  - `Changed` — Changes to existing functionality
  - `Deprecated` — Soon-to-be-removed features
  - `Removed` — Removed features
  - `Fixed` — Bug fixes
  - `Security` — Vulnerability fixes

## GitHub Settings Required for Releases

The following settings must be enabled in the GitHub UI for releases to work:

1. **Actions permissions:**
   - Settings > Actions > General > Workflow permissions
   - Select "Read and write permissions" (needed for `GITHUB_TOKEN` to create releases)

2. **Packages permissions:**
   - Settings > Packages
   - Ensure packages are visible and linked to the repository
   - The `packages: write` permission in workflows enables GHCR publishing

3. **Protected tags:**
   - Settings > Rules > Tags
   - Pattern: `v*`
   - Restrict create/update/delete to maintainers
   - Prevents accidental or malicious tag manipulation

## Container Image Retention

RustChat publishes images to GitHub Container Registry (GHCR). Over time, untagged or branch-ref images accumulate.

### Recommended Retention Policy

| Image Pattern | Retention | Reason |
|---------------|-----------|--------|
| `v*.*.*` (stable) | Keep forever | Immutable release artifacts |
| `v*.*` (rolling minor) | Keep last 10 | Rolling tags |
| `latest` | Keep forever | Convenience tag |
| `nightly*` | Last 14 days | Testing builds |
| Branch / PR / SHA refs | Last 7 days | CI artifacts |

### How to Clean Up

Repository maintainers can clean up old images manually:

```bash
# List all tags for the backend image
skopeo list-tags docker://ghcr.io/kubedoio/rustchat-backend

# Delete a specific untagged manifest (requires GHCR delete permission)
# Note: GitHub Packages does not support deleting via CLI for multi-arch images easily.
# Use the GitHub web UI: Settings > Packages > rustchat-backend > Manage versions
```

To automate retention, consider enabling GitHub's built-in package retention or a scheduled workflow that prunes old `nightly-*` and branch-ref tags.

### Setting Up Automated Retention

1. Go to **Settings > Packages** in the repository
2. For each package (`rustchat-backend`, `rustchat-frontend`, `rustchat-push-proxy`):
   - Open **Package settings**
   - Set **Package versioning** retention rules if available
3. Alternatively, use a scheduled GitHub Actions workflow with `actions/delete-package-versions` to prune old nightly and branch tags.

---

## Automation Notes

- **Development image promotion:** Triggered by the post-merge `Integration Tests` workflow completing on `main` (and by manual dispatch). Advances `main`/`nightly`/`nightly-<sha>` only while the target is still `main` head. A manual `allow_backfill=true` dispatch builds and labels the requested commit and is limited to the immutable `nightly-<sha>` tag; it never moves the shared aliases.
- **Nightly:** The scheduled 02:00 UTC run is a full CI run on `main`; it no longer publishes images.
- **Stable:** Triggered only by pushing a `v*.*.*` tag. No automatic stable releases.
- **Dependabot** may open PRs for security fixes. These should be merged and released as patch versions promptly.
