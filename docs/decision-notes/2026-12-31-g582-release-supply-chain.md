# Decision Note: #582 release supply chain and #581 push acceptance tooling

**Date:** 2026-12-31
**Tracking:** #582, #581
**Risk tier:** elevated

## What was decided

Provide release supply-chain and real-provider push acceptance as standalone Python 3.12 stdlib scripts and a Gradle init script under `mobile/scripts/` (documented in `mobile/docs/release-supply-chain.md` and `mobile/docs/real-push-acceptance.md`), At original authoring this script layer avoided `.github/workflows/**` and relied on a maintainer-adoption snippet. Follow-up release-engineering work (issue #719, PR #717) has since **adopted the workflow directly at `.github/workflows/mobile-release.yml`** under workflow CODEOWNERS ownership with Android and iOS signing/attestation jobs, `--version` SBOM version override, and protected GitHub Environment `mobile-release-signing` + `lite-v*` tag ruleset. SBOM output is deterministic CycloneDX 1.6 (sorted `bom-ref`s, omitted wall-clock timestamp, UUIDv5 serial computed over canonical content), provenance is SLSA v1 / in-toto Statement v1 with only explicit CLI parameters and optional explicit timestamps, and all artifact commands refuse key extensions, `secrets/` directories, and symlinks. Real-provider push acceptance is opt-in, HTTPS-only, reads tokens only from environment variables, requires an explicit Android serial and rejects emulator properties, checks `NativePushProfile == "true"` before posting a canary so legacy preview pushes are never triggered, and reports static failure codes with full and 20-char substring secret redaction.

## Why

Scripts remain independently testable stdlib tools used by the now-adopted `.github/workflows/mobile-release.yml` (full details in `2026-12-31-g582-mobile-release-pipeline.md` and `mobile/docs/release-supply-chain.md`; signing jobs run only on manual dispatch on a `lite-v*` tag ref with `sign=true` after human environment review, never on PR or tag push). Reusing `cargo metadata` resolve closure plus `releaseRuntimeClasspath` `resolutionResult` metadata avoids full app compilation and avoids touching `app/build.gradle.kts`. Honest status reporting matters for #581: on Linux without physical devices — and on iOS where this cross-platform CLI performs preflight/UDID verification rather than full XCUITest automation — reports must remain `delivery_verified: false` and `status: "NOT_RUN"`, with static failure codes and environment-token redaction (including 20-char prefixes) protecting credentials and push tokens from evidence files.

## Scope and removal condition

Scope is limited to `mobile/scripts/{release_supply_chain.py,test_release_supply_chain.py,sbom-maven.init.gradle,push_acceptance.py,test_push_acceptance.py}`, two new docs under `mobile/docs/`, and this note; Dependabot exceptions (#108 `rsa` medium, #116 `glob` low fixed via #716 on `main`) carry owner `@senolcolak` and expiry `2027-03-31`. The exceptions and manual/maintainer CI steps are removed as their conditions close: upgrade `rsa`/`sqlx` once a patched release ships (closes #108); release engineering of adopted `mobile-release.yml` and store distribution runbooks is tracked under #719, and actual signing/store uploads remain gated on human environment approvals and credentials.
