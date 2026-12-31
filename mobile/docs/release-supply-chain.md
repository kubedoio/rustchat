# RustChat Lite mobile release engineering and supply chain

This document is the operator runbook for Android and iOS release builds of RustChat
Lite. It replaces the earlier embedded YAML snippet: the **single source of truth**
for release automation is the tracked workflow
[`/.github/workflows/mobile-release.yml`](../../.github/workflows/mobile-release.yml)
(adopted under `.github` CODEOWNERS workflow ownership). There is no second YAML copy
to keep in sync.

Scope and non-claims:

- The workflow builds, signs, hashes, generates SBOMs and SLSA/in-toto provenance,
  creates keyless Sigstore `cosign` blob signatures/bundles and GitHub build
  provenance attestations, and uploads release bundles as GitHub Actions artifacts.
- **The workflow never publishes an app to Google Play, TestFlight, GitHub Releases,
  or production.** Store distribution (Play internal testing and TestFlight) is a
  separate manual operator action with authorized human credentials, after release
  gates in #582, #583, and issue #719 are satisfied.
- Independent human security review and OWASP MASVS sign-off (#582) and physical
  device qualification (#583) are **not** satisfied by this automation.

## 1. Workflow jobs, triggers, and signing gates

Jobs in `mobile-release.yml`:

| Job | Runner | Environment / secrets | Purpose |
|---|---|---|---|
| `prepare` | `ubuntu-latest` | None (`contents: read` only) | Validates strict SemVer `X.Y.Z` for `lite-vX.Y.Z` tags (or workspace version on non-tag refs), computes `versionCode = major*1_000_000 + minor*1_000 + patch`, and derives `commit_timestamp` / `SOURCE_DATE_EPOCH` from `git log -1 --format=%ct`. |
| `android-build` | `ubuntu-latest` | **No secrets, no environment** | Builds unsigned release APK + AAB with `assembleRelease` / `bundleRelease` (`R8` full-mode minify and resource shrinking on), collects Maven `releaseRuntimeClasspath` coordinates via `mobile/scripts/sbom-maven.init.gradle`, and verifies that a `:app:clean` rebuild produces **byte-identical** APK and AAB SHA-256 hashes. Uploads `android-unsigned` handoff artifact (7-day retention). |
| `android-sign` | `ubuntu-latest` | `environment: mobile-release-signing`; `id-token: write`, `attestations: write` | **No Gradle build runs in this job.** Downloads the prebuilt unsigned APK/AAB, signs them with `apksigner` and `jarsigner` (passwords via `env:` references, never `argv`), verifies signatures and that both binaries were signed with the exact keystore certificate (SHA-256 fingerprint match), then generates SBOM, SLSA provenance, checksum manifest, cosign keyless bundles and GitHub attestation. Uploads `lite-android-release-<version>` (30-day retention). |
| `ios-archive` | `macos-latest` | **No secrets, no environment** | Builds Rust `RustChatLiteFFI.xcframework` and unsigned iOS Release `.xcarchive` (`CODE_SIGNING_ALLOWED=NO`), verifies `PrivacyInfo.xcprivacy` is bundled in `RustChatLite.app` and `CFBundleShortVersionString` / `CFBundleVersion` match release version, uploads `ios-unsigned-archive` (7-day retention). Runs on PRs so the archive path is continuously proven before merge. |
| `ios-sign` | `macos-latest` | `environment: mobile-release-signing`; `contents: read` only (no OIDC token) | Creates an ephemeral macOS keychain, imports the distribution `.p12` with `umask 077`, archives and exports a signed `.ipa` using App Store Connect API key auth (`-authenticationKeyPath/-ID/-IssuerID`, `-allowProvisioningUpdates`), verifies `codesign --verify --deep --strict`, `aps-environment=production`, `Authority=Apple Distribution`, bundle versions, and presence of `PrivacyInfo.xcprivacy`, cleans keychain/cert/key files in an `if: always()` step, and uploads handoff IPA `ios-signed-ipa` (7-day retention). |
| `ios-attest` | `ubuntu-latest` | **No secrets and no environment**; `id-token: write`, `attestations: write` | Downloads the exact signed IPA from `ios-sign` (bytes never rebuilt or modified), builds Cargo SBOM over it, SLSA provenance, `sha256sums.txt`, cosign keyless sign-blob bundles for `.ipa`/SBOM/provenance (verified inline with `cosign verify-blob` pinned to workflow+tag identity), GitHub `attest-build-provenance`, and uploads `lite-ios-release-<version>` (30-day retention). |

Trigger behavior:

| Event | `android-build` / `ios-archive` | `android-sign` / `ios-sign` / `ios-attest` |
|---|---|---|
| `pull_request` to `main` touching `mobile/**` or the workflow | Run (unsigned, secret-free) | **Never run** (`if:` requires `github.event_name == 'workflow_dispatch'`) |
| `push` of tag `lite-v*` | Run (unsigned) | **Do not run** on tag push alone (`inputs.sign` is false) |
| `workflow_dispatch` on a non-tag ref, `sign=true` | Run | **Do not run** (`github.ref_type == 'tag'` and `lite-v` prefix required) |
| `workflow_dispatch` on `lite-vX.Y.Z` tag ref, `sign=true` | Run (handoff) | **Pause for Environment reviewer approval** before running |

Protected signing configuration (applied via GitHub API on 2026-12-31 and verified):

- GitHub Environment `mobile-release-signing`:
  - Required reviewers: **`@senolcolak` and `@melisecolak`** (human accounts; the
    `zoorpha` automation account is **not** an environment reviewer and cannot
    approve its own signing run).
  - `can_admins_bypass: false`.
  - Custom deployment branch/tag policy: tag pattern `lite-v*`, `type: "tag"`, with
    `protected_branches: false` and `custom_branch_policies: true` — so signing
    cannot be approved for a branch ref.
  - GitHub REST reports `prevent_self_review` unset on this repository, but it is
    moot for agent runs because `zoorpha` is not among the two reviewer accounts.
  - **Environment secrets are intentionally NOT set by automation.** Until a human
    release owner adds the signing secrets listed below, any approved signing job
    fails closed with a missing-secret error and produces no signed release.
- Tag ruleset `Protect Lite mobile release tags` (ID `30988095`, active):
  - Applies to `refs/tags/lite-v*` with `deletion`, `non_fast_forward`, `update`, and
    `creation` restrictions, mirroring the server release tag ruleset
    (`Protect release tags` ID `14126218` on `refs/tags/v*`).
  - Existing bypass actors mirror the server release ruleset (OrganizationAdmin and
    repo roles 2/5); only maintainers can create protected release tags, and tag
    push still does not trigger signing by itself.

How to start a signed release (by a human maintainer only, after all release gates):

```bash
# After all release gates are green and tag points to verified commit on main:
git tag -s lite-v0.2.0 <verified-main-sha> -m "RustChat Lite 0.2.0"
git push origin refs/tags/lite-v0.2.0   # runs unsigned jobs only

gh workflow run mobile-release.yml --ref lite-v0.2.0 -f sign=true
# @senolcolak or @melisecolak reviews and approves the two environment deployment
# prompts in the Actions UI after inspecting the run SHA and job details.
```

Never push unsigned tags with `-f` or retag an existing `lite-v*` tag; tag ruleset
protections block update/non-fast-forward/deletion.

## 2. Secrets and non-secret variables (operator configuration)

Environment-scoped secrets on `mobile-release-signing` (never repository-wide
secrets, never committed, never echoed, never written to `$GITHUB_ENV`):

| Secret name | Platform | Contents |
|---|---|---|
| `ANDROID_KEYSTORE_BASE64` | Android | Base64 of the upload-key keystore (JKS or PKCS12; if store and key passwords differ use JKS, or PKCS12 with matching store/key passwords per JDK PKCS12 semantics). Store as single-line base64 (`base64 -w0` on Linux / `base64` on macOS). |
| `ANDROID_KEYSTORE_PASSWORD` | Android | Keystore store password. |
| `ANDROID_KEY_PASSWORD` | Android | Private key password. |
| `ANDROID_KEY_ALIAS` | Android | Upload key alias inside the keystore. |
| `IOS_DIST_CERT_P12_BASE64` | iOS | Base64 of exported Apple Distribution certificate + private key `.p12`. |
| `IOS_DIST_CERT_PASSWORD` | iOS | Password for the `.p12` export. |
| `IOS_ASC_KEY_ID` | iOS | App Store Connect API key ID (Team or App Manager role with app upload permission). |
| `IOS_ASC_ISSUER_ID` | iOS | App Store Connect API issuer ID. |
| `IOS_ASC_KEY_P8_BASE64` | iOS | Base64 of the App Store Connect API private key `AuthKey_<KEY_ID>.p8` (never commit `.p8`). |

Repository **Actions Variables** (`vars`, non-secret configuration — never put
service-account JSON or `.p8` keys here):

| Variable | Used for |
|---|---|
| `LITE_FCM_APP_ID` | Android Firebase app ID (non-secret client identifier compiled into `BuildConfig`). Required non-empty by `android-sign`. |
| `LITE_FCM_PROJECT_ID` | Android Firebase project ID (must match proxy `FIREBASE_PROJECT_ID`). Required non-empty by `android-sign`. |
| `LITE_FCM_SENDER_ID` | Android Firebase sender ID (numeric project number). Required non-empty by `android-sign`. |
| `IOS_DEVELOPMENT_TEAM` | Apple Developer Team ID (10-char team string) for automatic signing and `ExportOptions.plist`. |

Note on FCM public identifiers: RustChat Lite intentionally does **not** ship a
`google-services.json` or apply the `google-services` Gradle plugin. It initializes
`FirebaseApp` at runtime with `FirebaseOptions` from the three `LITE_FCM_*` values
above. These are public app identifiers that appear inside any APK/AAB; they are not
provider credentials. FCM **service-account** keys belong only on `push-proxy`.

## 3. Versioning policy

- Release tags: `lite-vMAJOR.MINOR.PATCH` with strict numeric SemVer (`X.Y.Z` only;
  prerelease tags such as `lite-v0.2.0-rc1` are rejected by `prepare` — cut release
  candidates from non-tag unsigned CI runs instead of unprotected tag namespaces).
- Android:
  - `versionName = X.Y.Z`, `versionCode = X*1_000_000 + Y*1_000 + Z` (valid for
    `0 <= X,Y,Z < 1000`; `prepare` rejects codes `< 1` or `> 2_100_000_000` so Google
    Play limits hold). `X.Y.Z` increasing therefore increases `versionCode`.
  - Non-tag builds default to `versionCode=1` / `versionName="0.1.0"` unless
    `LITE_VERSION_CODE` / `LITE_VERSION_NAME` Gradle properties or env vars are set.
  - `build.gradle.kts` also supports local Gradle signing via the four
    `ANDROID_KEYSTORE_*` env vars, and **fails closed** (`GradleException` before
    release packaging) if partial or nonexistent-keystore signing env is supplied
    on `assembleRelease` / `bundleRelease`. Debug/unit-test tasks are unaffected.
  - Google Play never accepts re-uploading the same `versionCode`. Every Play upload
    (including internal testing re-uploads) needs a new version tag with a higher
    `X.Y.Z` (or higher `versionCode`). Never reuse a tag for a rebuilt binary.
- iOS:
  - `Info.plist` uses `$(MARKETING_VERSION)` and `$(CURRENT_PROJECT_VERSION)` with
    project defaults `0.1.0` and `1`. CI passes `MARKETING_VERSION=$versionName` and
    `CURRENT_PROJECT_VERSION=$versionCode` to `xcodebuild`, and
    `ExportOptions.plist` sets `manageAppVersionAndBuildNumber = false` so Xcode
    never overwrites them during export.
  - App Store Connect/TestFlight rejects duplicate `CFBundleVersion` within the same
    marketing version; bump `X.Y.Z` per release candidate upload as with Android.
- SBOM metadata version: `release_supply_chain.py sbom --version <X.Y.Z>` overrides
  the CycloneDX metadata component version/bom-ref so SBOM metadata matches the
  release tag without rewriting `mobile/Cargo.toml` (which would otherwise require
  updating `mobile/Cargo.lock` and break `cargo --locked`).

## 4. Supply-chain outputs and verification

Each signed release artifact folder (`lite-android-release-<version>` and
`lite-ios-release-<version>`) contains only this explicit allowlist:

- Signed binary: `RustChatLite-android.apk`, `RustChatLite-android.aab`, or
  `RustChatLite-ios.ipa`.
- `<binary>.sigstore.json` — Sigstore bundle from keyless `cosign sign-blob`.
- `sbom.cdx.json` — CycloneDX 1.6 SBOM. Android includes reachable Cargo third-party
  components (workspace crates excluded as separate components and represented by
  the app component), resolved Maven `releaseRuntimeClasspath` components, and
  file entries with SHA-256 hashes of the exact signed APK/AAB. iOS includes Cargo
  components and the signed IPA SHA-256 file entry (no Maven components on iOS).
- `sbom.cdx.json.sigstore.json` — cosign bundle for the SBOM.
- `provenance.json` — SLSA Provenance v1 inside in-toto Statement v1, binding exact
  binary SHA-256 subjects to `sourceDigest` (commit SHA), workflow `builder.id`,
  deterministic git commit timestamps (`timestampPolicy=git-commit`), and platform
  parameter.
- `provenance.json.sigstore.json` — cosign bundle for provenance.
- `sha256sums.txt` — sha256sum-compatible lines over the binary (Android: APK+AAB).

Verification on an operator machine (Linux/macOS, `cosign` v3.1.6 pinned binary):

```bash
# 1. Checksums inside the downloaded release directory:
(cd extracted-release && sha256sum -c sha256sums.txt)   # macOS: shasum -a 256 -c sha256sums.txt

# 2. Verify each cosign bundle is bound to this repo, this workflow file, and a lite-v tag ref:
export ID_RE='^https://github\.com/kubedoio/rustchat/\.github/workflows/mobile-release\.yml@refs/tags/lite-v.*$'
for f in extracted-release/*.apk extracted-release/*.aab extracted-release/*.ipa; do
  [ -f "$f" ] || continue
  cosign verify-blob --bundle "$f.sigstore.json" \
    --certificate-identity-regexp "$ID_RE" \
    --certificate-oidc-issuer "https://token.actions.githubusercontent.com" "$f"
done
for f in extracted-release/sbom.cdx.json extracted-release/provenance.json; do
  cosign verify-blob --bundle "$f.sigstore.json" \
    --certificate-identity-regexp "$ID_RE" \
    --certificate-oidc-issuer "https://token.actions.githubusercontent.com" "$f"
done

# 3. Verify GitHub build provenance attestation:
gh attestation verify extracted-release/RustChatLite-android.apk --repo kubedoio/rustchat
gh attestation verify extracted-release/RustChatLite-android.aab --repo kubedoio/rustchat
gh attestation verify extracted-release/RustChatLite-ios.ipa --repo kubedoio/rustchat

# 4. Android signature + signer digest checks on operator machine with build-tools 36:
"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs RustChatLite-android.apk
jarsigner -verify RustChatLite-android.aab
```

Sigstore transparency-log disclosure: in GitHub Actions, keyless `cosign sign-blob` runs with cosign v3's default signing config (Fulcio short-lived OIDC certificate + **Rekor public transparency log** upload). Only the artifact **SHA-256 digest, signature, and public certificate metadata** go to Rekor — never the binary, SBOM contents, or source code. Release binaries are public deliverables, so their digests becoming publicly timestamped is expected; do not run keyless signing on private/unreleased confidential material without an explicit private Sigstore deployment decision.

iOS provenance scope note: the IPA is archived/exported on `ios-sign` (`macos-latest`)
inside protected environment `mobile-release-signing`, then transferred unmodified
to `ios-attest` (`ubuntu-latest`) via GitHub Actions run-scoped artifacts. The SLSA
provenance document and GitHub attestation are minted by `ios-attest` over the exact
received IPA bytes and bind the run's commit SHA and platform parameter; `ios-sign`
independently checked `codesign` and entitlements on the `.app` before upload.

## 5. Reproducibility policy and known ceilings

Deterministic / enforced:

- Full 40-character commit SHA pins for all GitHub Actions (`checkout`,
  `setup-java`, `setup-android`, `dtolnay/rust-toolchain`, `setup-gradle`,
  `upload-artifact`, `download-artifact`, `attest-build-provenance`), verified by
  workflow tests. `permissions: contents: read` at top level; only jobs that need
  OIDC/attestations receive `id-token: write` or `attestations: write`.
- Gradle `9.6.0` provisioned by `gradle/actions/setup-gradle` (no wrapper JAR is
  committed to the repository); JDK Temurin `21`; Android SDK `36` and NDK
  `29.0.14206865`; `cargo-ndk` `4.1.2` installed with `--locked`; Cargo builds pass
  `--locked` with committed `Cargo.lock` files. Gradle dependency repositories are
  restricted to `google()`, `mavenCentral()`, `gradlePluginPortal()` with
  `FAIL_ON_PROJECT_REPOS`.
- SBOM JSON and SLSA provenance JSON are canonicalized (sorted keys, sorted
  components/subjects, deterministic UUIDv5 serial for SBOM) and use explicit git
  commit timestamps rather than wall-clock build time, so identical inputs produce
  byte-identical SBOM/provenance files.
- `android-build` performs a real second clean build and asserts byte-identical
  SHA-256 checksums for both APK and AAB before uploading handoff artifacts.

Known ceilings (documented honestly, no overclaim):

- `dtolnay/rust-toolchain` is referenced by pinned commit SHA whose configured
  toolchain channel is `stable` (matching `mobile-ci.yml`). The exact `rustc` patch
  version therefore tracks the runner's stable channel resolution at run time; a
  future hardening step can pass a fixed `toolchain: "1.XX.Y"` input on the action
  (tracked as optional hardening under #719, does not affect signing isolation).
- Gradle dependency JAR verification metadata (`gradle/verification-metadata.xml`)
  is not committed yet; dependency integrity currently relies on HTTPS from Google
  Maven / Maven Central plus lockfiles for Cargo and SBOM hash recording. Added to
  #719 backlog, not claimed complete.
- APK/AAB reproducibility is verified across clean rebuilds on the same runner
  toolchain/architecture; cross-OS reproducibility is not claimed.

## 6. Privacy manifests and App Store / Play privacy declarations

iOS `mobile/ios/PrivacyInfo.xcprivacy` (bundled via Xcode Resources phase):

- `NSPrivacyTracking = false`, `NSPrivacyCollectedDataTypes = []` (RustChat project
  operator runs no analytics or tracking SDK; zero tracking domains).
- `NSPrivacyAccessedAPITypes`:
  - `NSPrivacyAccessedAPICategoryUserDefaults` → reason `CA92.1` (app-only settings
    such as push notification toggle/state in `IOSPushCoordinator.swift`; no App
    Group sharing or cross-app user tracking).
  - `NSPrivacyAccessedAPICategorySystemBootTime` → reason `35F9.1` (app-internal
    elapsed-time/timeout accounting in Rust core such as `Instant::now()` used by
    transport probes/WS deadlines; never used to derive device timestamps or
    tracking identifiers).
- Required review before TestFlight external testing: after the first TestFlight
  upload, a human release operator must inspect App Store Connect's App Review
  symbol scan emails (e.g. `ITMS-91053` missing API declaration). Rust standard
  library or transitive native dependencies can pull additional required-reason
  symbols; any Apple-flagged category must be investigated against actual binary
  usage and given an accurate approved reason code before re-upload. Never paste
  unrelated reason codes just to silence a warning.

`Info.plist` export compliance:

- `ITSAppUsesNonExemptEncryption = false` reflects that Lite uses standard TLS
  (HTTPS/WSS) and platform Keychain/Keystore encryption only and has **no E2EE or
  custom non-exempt encryption** (ADR-011/ADR-012 explicitly exclude E2EE). The
  human release owner must confirm this matches Apple's export compliance rules
  for their distribution jurisdictions before submission; if non-exempt crypto is
  ever added, update this key and documentation first.

App Store Connect **App Privacy** nutrition labels (entered manually in App Store
Connect UI — distinct from the bundled `PrivacyInfo.xcprivacy` XML):

- No advertising, analytics, crash-reporting third-party SDK, contacts, location,
  microphone, photo-library, or health data collection exists in the messaging
  binary (verified merged manifest/entitlements inventory).
- Conservative functional labels for operator review before submission:
  - Contact Info (email address) and Identifiers (user ID): purpose **App
    Functionality**, **Linked to User** = yes if displayed on the user's own account
    server, **Used for Tracking** = no. (For purely self-hosted single-server
    deployments operated by the end user, maintainer may confirm whether Apple's
    definition of "collection" by the app developer applies and document the
    decision on #719.)
  - User Content (messages/attachments transmitted to the configured server):
    purpose **App Functionality**, **Tracking** = no; user-generated messages are
    held transiently in memory (no persistent chat history database/outbox on
    device by design — #572 scope).
  - Diagnostics/purchases/ad data: not collected.
- Android Google Play Data safety form (Play Console manual form, maintainer
  reviewed): no ads SDK, no analytics SDK (`firebase-analytics` absent; only 5 stub
  `firebase.analytics.connector` interfaces from `firebase-measurement-connector`
  transitive classes, documented in PR #717), collects email/user ID/account data
  and user-generated messages solely for app functionality to the user's configured
  server, encrypted in transit via HTTPS/WSS, not shared with third parties by the
  app developer for ads/analytics. `POST_NOTIFICATIONS` is requested contextually
  only when the user taps Enable Notifications; FCM SDK adds standard transport
  services (`datatransport` job scheduler) documented in PR #717 — verify Play's
  current Data safety and push SDK disclosures with release reviewer at submission.

## 7. Android internal testing procedure (manual, gated, no public release)

Prerequisites before any upload:

1. Human release owner creates the Play Console app record with package name
   **`io.rustchat.lite.android`**, enrolls in **Play App Signing** (Google-managed
   app signing key) and registers the CI upload key's public certificate (SHA-256
   fingerprint of `ANDROID_KEYSTORE` alias from step 4 above). Never commit the
   keystore or Play service-account JSON.
2. Complete Play Console initial declarations (Data safety, content rating,
   target audience — not designed for children, news/health/other categories as
   applicable, sensitive permissions — none beyond notifications).
3. Release candidate has passed `android-build` reproducibility and an approved
   `android-sign` run (`mobile-release-signing`), plus required PR/tag checks.

Operator steps:

1. Download `lite-android-release-<version>` artifact from the specific approved
   workflow run ID (not by branch or mutable alias).
2. Run all checksum, `cosign verify-blob`, `gh attestation verify`, `apksigner`
   and `jarsigner` verification commands from section 4 locally. Abort on any
   mismatch or unexpected signer SHA-256 digest.
3. Open Google Play Console → app `io.rustchat.lite.android` → **Testing → Internal
   testing** → create/release a new internal release, uploading **only
   `RustChatLite-android.aab`** (never the APK for Play). Google Play App Signing
   re-signs final distribution APKs with Google's app signing key; `aab` upload is
   authenticated with our upload key verified in step 4.
4. Select internal tester email list (small private-beta group only; no open
   testing, closed public track, or production rollout). Save and review release;
   confirm release status shows no policy errors before rollout to internal testers.
5. Distribute opt-in link to private-beta testers. Verify on physical devices
   (#583 / #721): install from Play internal track, generic-only push on FCM, tap
   navigation, token rotation, logout/revocation cleanup, version/build numbers in
   Settings.
6. Rollback / halt for Android internal track:
   - Stop new installs immediately in Play Console: deactivate or pause the internal
     release track (or remove the build from internal testing).
   - Already-installed APKs cannot be remotely uninstalled or recalled by Play; for
     a privacy/security defect also disable server native push immediately via
     `NATIVE_PUSH_ENABLED=false` (see `docs/admin/push-notifications.md` rollout and
     emergency-disable runbook). Provider messages already handed to FCM cannot be
     recalled.
   - Ship a fixed build with a **strictly higher `versionCode`** (`lite-v` version
     bump). Production Android blocks same/lower `versionCode` upgrades without
     uninstalling app data; never instruct testers to clear app data unless
     re-login is acceptable (no persistent chat outbox, but session tokens are
     cleared and users must sign in again).

## 8. iOS TestFlight procedure (manual, gated, no public App Store release)

Prerequisites:

1. Human Apple Developer team admin registers App ID `io.rustchat.lite.ios` with
   **Push Notifications** capability enabled (no Background Modes remote-notification
   needed — Lite does not use `UIBackgroundModes`), creates the App Store Connect app
   record for bundle ID `io.rustchat.lite.ios`, and creates an App Store Connect API
   key with sufficient role for upload/signing.
2. Environment secrets `IOS_DIST_CERT_*` and `IOS_ASC_*` and repository variable
   `IOS_DEVELOPMENT_TEAM` configured by human release owner on
   `mobile-release-signing` (and `IOS_DEVELOPMENT_TEAM` in repo Actions Variables).
3. Server push-proxy is configured for the matching APNs environment:
   - TestFlight / App Store distribution builds have `aps-environment = production`
     (Release build setting `APS_ENVIRONMENT=production`), so push-proxy must have
     `APNS_USE_PRODUCTION=true` and `APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios`.
   - Local Debug device builds use `aps-environment = development` and require
     `APNS_USE_PRODUCTION=false` on proxy. Mismatching either produces
     `BadDeviceToken` / `DeviceTokenNotForTopic` → 410 → server deletes registration.
4. Signed IPA produced by an approved `ios-sign` + `ios-attest` run and all privacy /
   export / Data safety / independent security review gates (#582) satisfied.

Operator steps:

1. Download `lite-ios-release-<version>` from the specific approved run; verify
   `sha256sums.txt`, cosign bundles on `.ipa`, `sbom.cdx.json`, and `provenance.json`,
   and `gh attestation verify`. Confirm SBOM file entry SHA-256 equals IPA hash.
2. Upload to App Store Connect from an operator-controlled macOS or Linux machine
   (no CI upload step is automated) with Transporter (macOS GUI: drag-and-drop
   `RustChatLite-ios.ipa`, click Deliver) or `xcrun altool` with App Store Connect
   API key:
   - Place `AuthKey_<KEY_ID>.p8` in **`~/.appstoreconnect/private_keys/`** (mode
     `0600`, outside the repository — never in repo root or `./private_keys` inside
     checkout).
   - Run `xcrun altool --upload-app --type ios --file RustChatLite-ios.ipa --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID"` (or on Linux where `altool` is unavailable, use Transporter on macOS only; never install untrusted third-party upload tools).
3. Wait for App Store Connect processing (10–45 min typical). Open **TestFlight**
   tab: answer Export Compliance only if prompted (expected pre-declared via
   `ITSAppUsesNonExemptEncryption=false`; verify answer matches TLS-only usage),
   verify no missing-icon or missing-privacy-manifest warnings, and check App Review
   emails for required-reason API declarations (see section 6).
4. Add build to an **internal App Store Connect group** (internal team testers only,
   maximum App Store Connect team size) for first pass; **external TestFlight**
   group for private beta only after Beta App Review approval and explicit
   maintainer private-beta approval on #583/#721. No public App Store submission or
   release without separate authorization.
5. Rollback / halt for iOS TestFlight:
   - Remove the defective build from TestFlight groups in App Store Connect (or
     expire the build). Already-installed copies are not deleted from devices; also
     disable server native push (`NATIVE_PUSH_ENABLED=false`) for push privacy
     incidents and communicate an in-app/server advisory to testers.
   - Distribute a fixed build with a **higher `CFBundleVersion`** (new `lite-v*`
     tag version). Never re-upload a modified binary under the same build number.

## 9. Server compatibility and client/server rollback matrix

| Client / server combination | Native push behavior | Compatibility expectation |
|---|---|---|
| Lite client + pre-#580 server (or `NATIVE_PUSH_ENABLED=false`) | `GET /api/v4/config/client?format=old` returns `NativePushProfile != "true"`; client fails closed with zero `client_kind=lite` attach calls. | Messaging works over v4; no push attaches; zero legacy preview push to Lite rows because Lite tokens are never written to `user_devices`. |
| Lite client + #717 server with `NATIVE_PUSH_ENABLED=true` (after ratification & rollout) | Client attaches `client_kind="lite"` to dedicated `lite_push_devices` table; receives only generic `native_generic_v1` payloads with opaque `target_ref` and resolves via session-bound `POST /api/v4/push-targets/resolve`. | Generic lock-screen body `"New RustChat activity"`; call/VoIP push excluded on Lite rows (voice #584 deferred). |
| Mattermost / E6 legacy client + #717 server | `client_kind` omitted / `null` / `"mattermost"`; unchanged `user_devices` schema and rows, unchanged legacy v4 attach/detach response `{"status":"OK"}`, unchanged J7 preview payload bytes. | Byte-compatible with main for existing clients. |
| Mixed backend pool (pre-#580 + #717 binaries on same DB) or binary rollback to pre-#580 | Pre-#580 binaries only query `user_devices`; they **cannot see** `lite_push_devices` rows. While `NativePushProfile` is absent/`false` on old replicas, clients disable attach and push capability is unavailable on old replicas. | Zero preview-privacy leak structurally. Push delivery availability during mixed pools can be intermittent until all backends run #717 with flag enabled; documented trade-off favoring privacy. |
| Forward rollback after binary downgrade | `lite_push_devices` and `native_push_targets` remain expand-only tables untouched by old binary. Operator sets `NATIVE_PUSH_ENABLED=false` before/during downgrade to stop registration and native sends cleanly, or purges rows with operator SQL if registrations should not resume. | Schema rollback (dropping new tables) is optional and only done after disabling flag and verifying `sqlx` migration history handling; see admin runbook. |

## 10. Tests

Run from repository root with Python 3.11+ (stdlib only):

```bash
# Workflow isolation, bash -n on all run scripts, plists/pbxproj metadata, SBOM/provenance/signing units:
PYTHONDONTWRITEBYTECODE=1 python3 mobile/scripts/test_release_supply_chain.py -v

# Enable real offline Gradle SBOM init-script integration check (requires JDK 21 and Gradle 9.6.0):
PYTHONDONTWRITEBYTECODE=1 LITE_RUN_GRADLE_SBOM_TEST=1 \
  JAVA_HOME=/opt/android-tools/jdk-21 \
  GRADLE_BIN=/opt/android-tools/gradle-9.6.0/bin/gradle \
  python3 mobile/scripts/test_release_supply_chain.py -v

# Action and alias policy checks:
actionlint -no-color .github/workflows/mobile-release.yml
bash scripts/check-alias-policy.sh
```

`test_release_supply_chain.py` asserts on the real `.github/workflows/mobile-release.yml`
job graph, secret references (only inside `android-sign` and `ios-sign`), absence of
`secrets.`/`environment:` in all non-signing jobs, `if:` gate equality, 40-hex action
SHAs, no `eval`, no `$GITHUB_ENV`, no `|| true`, `if: always()` keystore/keychain
cleanup, certificate fingerprint matching, `bash -n` on every `run:` script, and
plist/Xcode/Gradle version & privacy wiring.
