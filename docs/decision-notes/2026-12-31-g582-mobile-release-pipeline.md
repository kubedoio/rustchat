# Decision Note: #582 mobile release pipeline adoption, signing isolation, and versioning

**Date:** 2026-12-31
**PR:** #717
**Risk tier:** elevated (`.github/workflows/**` owned under `.github/CODEOWNERS` by `@senolcolak @zoorpha`; user-authorized release engineering scope)

## What was decided

Adopt `.github/workflows/mobile-release.yml` directly as the single source of truth (replacing the markdown YAML copy) with unsigned secret-free Android APK/AAB and iOS `.xcarchive` jobs running on `pull_request` and tag pushes, and signing jobs gated by `workflow_dispatch` with `sign=true` on a `lite-v*` tag ref plus protected GitHub Environment `mobile-release-signing` (human reviewers `@senolcolak`/`@melisecolak`, `can_admins_bypass=false`, tag-only deployment policy `lite-v*`) and protected tag ruleset `30988095`. Sign prebuilt Android APK/AAB with `apksigner`/`jarsigner` (no Gradle executes with Android signing secrets) and verify signer SHA-256 certificate fingerprint equals the keystore certificate; sign iOS via ephemeral keychain + App Store Connect API key and verify `codesign`, `aps-environment=production`, and Apple Distribution authority before transferring unmodified IPA to a secret-free Linux attestation job. Version from `lite-vX.Y.Z` (`versionCode = major*1_000_000 + minor*1_000 + patch`, `MARKETING_VERSION`/`CURRENT_PROJECT_VERSION`), add `PrivacyInfo.xcprivacy` (UserDefaults `CA92.1`, SystemBootTime `35F9.1`, no tracking/collected data), and generate per-release CycloneDX SBOM (`--version` override), SLSA provenance pinned to git commit timestamps, `sha256sums.txt`, keyless cosign bundles, and GitHub attestations.

## Why

Keeping the YAML in a markdown block duplicated a 287-line file and drifted; reading the real workflow file in tests proves the shipped pipeline's exact secret isolation, `if:` gates, `bash -n` syntax, and action SHA pins. Building unsigned artifacts in secret-free jobs and signing prebuilt binaries shrinks the trusted computing base while letting PR CI prove Android reproducibility and iOS archive/privacy-manifest bundling before merge. Store upload is intentionally omitted from automation so publication stays manual and gated on #582/#583/#719 human approvals.

## Scope and removal condition

Touches `.github/workflows/mobile-release.yml`, `mobile/android/app/build.gradle.kts` (version/env FCM overrides and release-task-only partial signing guard), `mobile/ios/Info.plist`, `PrivacyInfo.xcprivacy`, `ExportOptions.plist`, `project.pbxproj`, `mobile/scripts/release_supply_chain.py` (`--version` option, default unchanged) and tests/docs. No signing keys, provider credentials, or store upload steps are added; remove or adjust only through CODEOWNERS-reviewed changes to the workflow and release runbook.
