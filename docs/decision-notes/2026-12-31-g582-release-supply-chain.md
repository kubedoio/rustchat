# Decision Note: #582 release supply chain and #581 push acceptance tooling

**Date:** 2026-12-31
**Tracking:** #582, #581
**Risk tier:** elevated

## What was decided

Provide release supply-chain and real-provider push acceptance as standalone Python 3.12 stdlib scripts and a Gradle init script under `mobile/scripts/` (documented in `mobile/docs/release-supply-chain.md` and `mobile/docs/real-push-acceptance.md`), without editing Android/iOS build files, backend code, push-proxy code, or `.github/workflows/**`. SBOM output is deterministic CycloneDX 1.6 (sorted `bom-ref`s, omitted wall-clock timestamp, UUIDv5 serial computed over canonical content), provenance is SLSA v1 / in-toto Statement v1 with only explicit CLI parameters and optional explicit timestamps, and all artifact commands refuse key extensions, `secrets/` directories, and symlinks. Real-provider push acceptance is opt-in, HTTPS-only, reads tokens only from environment variables, requires an explicit Android serial and rejects emulator properties, checks `NativePushProfile == "true"` before posting a canary so legacy preview pushes are never triggered, and reports static failure codes with full and 20-char substring secret redaction.

## Why

Agents operating under the `mobile-agent` contract are prohibited from modifying `.github/**` and from widening build/release scope, so maintainer CI integration is delivered as a ready-to-adopt SHA-pinned workflow snippet (with `contents: read` default and `id-token: write`/`attestations: write` isolated to the sign/attest job) for maintainer adoption rather than an edited workflow. Reusing `cargo metadata` resolve closure plus `releaseRuntimeClasspath` `resolutionResult` metadata avoids full app compilation and avoids touching `app/build.gradle.kts`. Honest status reporting matters for #581: on Linux without physical devices — and on iOS where this cross-platform CLI performs preflight/UDID verification rather than full XCUITest automation — reports must remain `delivery_verified: false` and `status: "NOT_RUN"`, with static failure codes and environment-token redaction (including 20-char prefixes) protecting credentials and push tokens from evidence files.

## Scope and removal condition

Scope is limited to `mobile/scripts/{release_supply_chain.py,test_release_supply_chain.py,sbom-maven.init.gradle,push_acceptance.py,test_push_acceptance.py}`, two new docs under `mobile/docs/`, and this note; Dependabot exceptions (#108 `rsa` medium, #116 `glob` low with `15.0.14` fix tracked) carry owner `@senolcolak` and expiry `2027-03-31`. The exceptions and manual/maintainer CI steps are removed as their conditions close: bump `glob` to `15.0.14` (closes #116), upgrade `rsa`/`sqlx` once a patched release ships (closes #108), and let a maintainer adopt the documented `mobile-release.yml` workflow (replacing doc-embedded YAML once hosted in `.github/workflows/`).
