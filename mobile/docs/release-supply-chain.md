# RustChat Lite release supply chain (#582)

Scope: local, stdlib-only Python tooling under `mobile/scripts/` plus a Gradle init script that resolves Maven dependency coordinates without editing `mobile/android/*.gradle.kts`. The GitHub Actions workflow below is a **ready-to-adopt snippet for maintainers**: this change intentionally does **not** modify `.github/**` (the `mobile-agent` governance contract prohibits it).

Never place production signing keys, keystores, provisioning profiles, or `.p8` keys in the repository, test fixtures, command-line arguments, workflow logs, or uploaded build artifacts. Tests run without real credentials or real `cosign` (the tests use mock signer executables; `cosign` is absent from the development machine).

## Components

| File | Purpose |
|---|---|
| `mobile/scripts/release_supply_chain.py` | `sbom` (CycloneDX 1.6), `hashes` (`sha256sum`), `provenance` (SLSA v1 / in-toto Statement v1), `sign` (cosign wrapper) |
| `mobile/scripts/sbom-maven.init.gradle` | Adds `:app:liteSbomMavenDeps` from outside the Android build files |
| `mobile/scripts/test_release_supply_chain.py` | Stdlib `unittest` suite (unit, refusal, mock signer, real `cargo metadata`; opt-in real Gradle test) |

All scripts use Python 3.12 standard library modules only (`tomllib`, `json`, `hashlib`, `uuid`, `subprocess`, etc.).

## SBOM scope, format, and determinism

`sbom` writes CycloneDX 1.6 JSON with `bomFormat: "CycloneDX"`, `specVersion: "1.6"`, `version: 1`, and `metadata.component`:

```json
{"type": "application", "bom-ref": "rustchat-lite@<version>", "name": "rustchat-lite", "version": "<version>"}
```

`<version>` is read from `[workspace.package].version` in `mobile/Cargo.toml` via `tomllib` (`0.1.0` at this baseline).

Determinism rules:

- `components` are sorted by `bom-ref`; `dependencies` are sorted by `ref` and every `dependsOn` list is sorted and deduplicated; all JSON object keys are emitted with `sort_keys=True`.
- `metadata.timestamp` is omitted and timestamps are never generated from the wall clock.
- `serialNumber` is `urn:uuid:<uuid5>` using RFC 4122 UUIDv5 (`NAMESPACE_URL`) over the canonical JSON (`sort_keys=True`, compact separators) of the BOM *without* `serialNumber`. Identical inputs therefore produce **byte-identical files**, and the serial changes whenever SBOM content changes.
- Maven coordinate deduplication is by `bom-ref` and order-independent (conflicting JSON-line definitions for the same `bom-ref` resolve by lexicographically smallest canonical JSON).

Component scopes:

1. **Rust (third-party)**: runs `cargo metadata --format-version 1 --locked --manifest-path <repo>/mobile/Cargo.toml` with `cwd=<repo>/mobile`. Starting from workspace members (`rustchat-lite-core` in `mobile/core` and `rustchat-lite-ffi` in `mobile/ffi`, resolved via `metadata.workspace_members`), it walks the transitive closure of `resolve.nodes[].dependencies`. Non-workspace packages in that reachable closure become `type: "library"` components with `bom-ref = purl = pkg:cargo/<name>@<version>` (URL-encoded name/version). Workspace-internal crates (`rustchat-lite-core`, `rustchat-lite-ffi`) are **excluded** from third-party `components`, and any dependency edge pointing at them is pruned from `dependsOn`. Consequently every `dependsOn` entry is guaranteed to exist in the included third-party component `bom-ref` set (and the metadata application itself is `metadata.component`).
   - Scope caveat (intentional, documented): Cargo's `resolve.nodes` graph includes normal, build, target-specific, and dev dependency edges resolved for the workspace's declared manifests; it is the locked resolve-graph closure, not a single-target single-feature rustc link closure. Every included package is locked and genuinely referenced by that graph.
   - License strings (`MIT`, `Apache-2.0`, `MIT OR Apache-2.0`, non-SPDX expressions) are emitted as `{"license": {"name": "<license string>"}}` — never `"id"` — so compound or non-SPDX strings remain valid CycloneDX 1.6.
2. **Maven**: `--maven-deps-file <file>` (repeatable) reads `group:name:version` lines or single-line CycloneDX component JSON objects. Blank lines and `project :...` lines are skipped; `@aar`/extension suffixes on the version are stripped; coordinates are deduplicated and sorted. Maven components use `bom-ref = purl = pkg:maven/<group>/<name>@<version>` (exact Maven purl layout) plus `group`, `name`, `version`, `type: "library"`.
3. **Artifacts**: optional `--artifact <path>` adds a `type: "file"` component with a SHA-256 hash. `--skip-cargo` skips `cargo metadata` entirely for offline Maven-only/artifact-only or empty SBOM generation.

Maven coordinates via the Gradle init script (metadata-only resolution):

`sbom-maven.init.gradle` registers `:app:liteSbomMavenDeps` on project `:app` in `gradle.projectsEvaluated` and reads `configurations.getByName("releaseRuntimeClasspath").incoming.resolutionResult.allComponents`, keeping only `ModuleComponentIdentifier` instances and mapping `${group}:${module}:${version}`. Using `resolutionResult` resolves dependency *metadata* without downloading or unpacking JAR/AAR artifacts. Lines are sorted and deduplicated. Default output is `app/build/lite-maven-deps.txt`; override with `-PliteSbomOutput=<path>`.

Exact local commands (verified offline against baseline `40939bb5`):

```bash
cd /path/to/rustchat
export JAVA_HOME=/opt/android-tools/jdk-21        # or any JDK 21
export ANDROID_HOME=/opt/android-sdk
GRADLE=/opt/android-tools/gradle-9.6.0/bin/gradle # or `gradle` 9.6.0 on PATH

"$GRADLE" -p mobile/android -I mobile/scripts/sbom-maven.init.gradle \
  :app:liteSbomMavenDeps -PliteSbomOutput="$PWD/mobile/android/app/build/lite-maven-deps.txt" \
  --offline --max-workers=1 -Dorg.gradle.jvmargs=-Xmx1g

# Rust + Maven combined (verified: 108 Cargo + 110 Maven = 218 components)
python3 mobile/scripts/release_supply_chain.py sbom \
  --maven-deps-file mobile/android/app/build/lite-maven-deps.txt \
  --output sbom.cdx.json

# Optional release binary as a `file` component:
python3 mobile/scripts/release_supply_chain.py sbom \
  --maven-deps-file mobile/android/app/build/lite-maven-deps.txt \
  --artifact mobile/android/app/build/outputs/apk/release/app-release.apk \
  --output sbom.cdx.json

# Maven-only offline (no cargo invocation):
python3 mobile/scripts/release_supply_chain.py sbom \
  --skip-cargo --maven-deps-file /tmp/maven-deps.txt --output maven-sbom.cdx.json
```

## SHA-256 checksums (`hashes`)

```bash
python3 mobile/scripts/release_supply_chain.py hashes \
  --output dist/sha256sums.txt \
  --artifacts dist/app-release.apk dist/app-release.aab
# Equivalent positional form:
python3 mobile/scripts/release_supply_chain.py hashes --output dist/sha256sums.txt dist/app-release.apk
(cd dist && sha256sum -c sha256sums.txt)
```

- Writes standard `sha256sum` format `<64-hex>  <basename>\n` sorted by basename.
- Only **basenames** (never directory prefixes) are recorded so the manifest verifies in any staging directory.
- Duplicate basenames are rejected (exit 1). Writes are atomic, so a failure never leaves a partial manifest and refuses to overwrite an existing manifest when inputs fail validation.
- Basenames containing `\n`, `\r`, `\`, or any control character (`< 0x20` or `0x7f`) are rejected before writing (prevents `sha256sum` manifest line injection). `provenance` subjects and `sbom` file-component names apply the same basename check.
- `--output` itself is validated before writing: outputs with key suffixes (`.pem`, `.key`, etc.), inside a `secrets/` or `.secrets/` directory (checked on both raw and resolved parent paths), or symlinks are refused with no write.

## SLSA v1 provenance (`provenance`)

```bash
python3 mobile/scripts/release_supply_chain.py provenance \
  --output dist/provenance.json \
  --artifact dist/app-release.apk --artifact dist/app-release.aab \
  --source-digest "$(git rev-parse HEAD)" \
  --builder-id "https://github.com/kubedoio/rustchat/.github/workflows/mobile-release.yml" \
  --source-uri "https://github.com/kubedoio/rustchat" \
  --invocation-id "local/manual-test" \
  --entry-point ":app:assembleRelease :app:bundleRelease" \
  --parameter abi=arm64-v8a --parameter profile=release \
  --started-on "2026-12-31T10:00:00Z" --finished-on "2026-12-31T10:08:00Z"
```

Output shape:

- `_type: "https://in-toto.io/Statement/v1"`, `predicateType: "https://slsa.dev/provenance/v1"`.
- `subject`: `[{"name": "<basename>", "digest": {"sha256": "<hex>"}}]` sorted by name.
- `predicate.buildDefinition`: `buildType: "https://rustchat.kubedo.io/buildTypes/mobile-release/v1"`, `externalParameters` (`sourceUri`, `sourceDigest`, plus each explicit `--parameter key=value` pair as a top-level key in `externalParameters` and `entryPoint` when passed; collisions with `sourceUri`/`sourceDigest`/`entryPoint` are rejected), and `resolvedDependencies: [{"uri": <source-uri>, "digest": {"gitCommit": <40-hex>}}]`.
- `predicate.runDetails`: `builder.id` (must be non-empty; default `.../mobile-ci.yml`) and `metadata` containing `invocationId`, `startedOn`, `finishedOn` **only** when explicitly passed on the CLI.

Determinism and secret hygiene:

- `startedOn`/`finishedOn` are never defaulted from `datetime.now()`; omitting them yields byte-identical output across runs. Omit `metadata` entirely when none of the three metadata keys are given.
- `os.environ` is **never** copied into `externalParameters`. Only keys explicitly passed via `--parameter` (matching `^[A-Za-z_][A-Za-z0-9_.-]*$`, non-duplicate `key=value`) are recorded.
- `--source-digest` must be exactly 40 hex characters (normalized to lowercase).

## Signing (`sign`) and credential boundaries

By default `sign` runs **`cosign sign-blob`** on a local release file (matching `--artifact` which must be an existing regular local file). Pass `--oci` to run `cosign sign` on an OCI image reference instead.

```bash
# Local APK/AAB blob signing (default -> cosign sign-blob), file key reference (path only, never key bytes on argv):
python3 mobile/scripts/release_supply_chain.py sign \
  --artifact dist/app-release.aab --key /secure/runner-temp/signing.key \
  --output-signature dist/app-release.aab.sig --bundle dist/app-release.aab.bundle.json

# Local APK blob signing with KMS URI reference (any scheme:// URI accepted without a local file check):
python3 mobile/scripts/release_supply_chain.py sign \
  --artifact dist/app-release.apk --key "gcpkms://projects/.../cryptoKeys/release" \
  --bundle dist/app-release.apk.sigstore.json

# Keyless OIDC blob signing for local files (omits --key so cosign uses its ambient OIDC flow):
python3 mobile/scripts/release_supply_chain.py sign \
  --artifact dist/app-release.apk --keyless --bundle dist/app-release.apk.sigstore.json

# OCI image reference signing (runs `cosign sign --yes ... <ref>`):
python3 mobile/scripts/release_supply_chain.py sign \
  --artifact "ghcr.io/kubedoio/rustchat@sha256:<64-hex-digest>" --oci --keyless
```

Verify a keyless blob signature with an explicit certificate identity restricted to this repo's release workflow path and tag refs, and GitHub's OIDC issuer (flags verified against upstream cosign `v3.1.6` docs):

```bash
cosign verify-blob \
  --bundle dist/app-release.apk.sigstore.json \
  --certificate-identity-regexp '^https://github\.com/kubedoio/rustchat/\.github/workflows/mobile-release\.yml@refs/tags/lite-v.*$' \
  --certificate-oidc-issuer 'https://token.actions.githubusercontent.com' \
  dist/app-release.apk
```

Behavior and limits:

- Executes `[cosign_bin, "sign-blob" (or "sign" with --oci), "--yes", ...]` with an argument list (`shell=False`) and checks exit status; requested `--output-signature`/`--bundle` files must exist afterwards (and those output paths also pass the `--output` path guard). It never creates a placeholder or fake signature.
- Missing `cosign` (`FileNotFoundError`) exits **2** with static `error: cosign executable not found` (no traceback). Non-zero cosign exit exits **1** with **only** static `error: cosign failed with exit code <rc>` — raw cosign stderr/stdout is never copied into error messages (so stderr cannot leak signed payloads, local paths, or tokens).
- `--key` strings starting with `-----BEGIN` (inline PEM/private key material) are refused immediately with exit **2**. Non-URI `--key` paths must exist as regular files; a missing key path fails with static message `error: --key file does not exist` (never interpolating or echoing the supplied `--key` path/value). `--key` or `--keyless` is required.
- Local blob `--artifact` is subject to the artifact secret guard below. Production signing belongs exclusively in maintainer-controlled CI using protected environment-scoped secrets or GitHub OIDC keyless signing (`id-token: write` scoped **only** to the signing job, `attestations: write` only where GitHub artifact attestations are minted). Never configure signing keys or local developer defaults to read keys from the repo or `secrets/`.

## Secret/key refusal guard and output path guard

`hashes`, `provenance`, `sign` (non-`--oci` local blob mode), and `sbom --artifact` reject before writing any output. Maven `--maven-deps-file` JSON lines also validate `type` (must be string `"library"`, `"application"`, or `"framework"`; defaults to `"library"` when absent) and require `bom-ref`/`purl`/`group`/`name`/`version` (when present) to be strings free of control characters — invalid lines fail cleanly rather than emitting schema-invalid CycloneDX.

Artifact guard rules:

- Suffixes (case-insensitive): `.p8`, `.p12`, `.pem`, `.key`, `.keystore`, `.jks`.
- Any path component named `secrets` or `.secrets` (case-insensitive).
- Direct symbolic links (`path.is_symlink()`) are refused. Paths are canonicalized with `path.resolve(strict=True)` and the suffix and `secrets`/`.secrets` component checks are run **again on the resolved path** (catching a symlinked parent directory pointing into `secrets/`). Non-regular/non-existent files are refused.
- **Hardlinks** are refused: `resolved.stat().st_nlink > 1` (catches a file inside a normal directory hardlinked to a key file in a protected location).

`--output` guard (applied to `sbom`, `hashes`, and `provenance` outputs, plus `sign` signature/bundle outputs): refuses key suffixes, any `secrets` or `.secrets` path component on either the raw path or the path with resolved parent directory (`parent.resolve()` + `path.name`), and symlinked output targets — so tooling never writes an SBOM/manifest/report into a `secrets/` directory or overwrites a `.pem`/`.key` file.

## Android and iOS release signing configuration (maintainer pipeline)

Android release signing environment contract (implemented by the Android build-config change in `mobile/android/app/build.gradle.kts`; this PR only consumes/documents the matching contract):

| Variable | Meaning | Handling |
|---|---|---|
| `ANDROID_KEYSTORE_FILE` | Absolute path to decoded `.keystore`/`.jks` file in runner temp dir (outside repo) | Written from protected secret with `chmod 0600`, deleted in `if: always()` cleanup |
| `ANDROID_KEYSTORE_PASSWORD` | Keystore store password | Injected via job/step `env` from `${{ secrets.* }}`, never echoed or passed on `argv` |
| `ANDROID_KEY_ALIAS` | Key alias inside keystore | Non-secret alias; keep in protected environment config or secrets |
| `ANDROID_KEY_PASSWORD` | Key password | Injected via `env`, never echoed |

Never commit keystore files and never upload them (`actions/upload-artifact` `path` must be an explicit allowlist under `dist/`).

iOS device release signing (macOS runner with Xcode; baseline `mobile-ci.yml` builds with `CODE_SIGNING_ALLOWED=NO`):

- For a signed device build pass `-sdk iphoneos -configuration Release CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY="Apple Distribution"` plus `DEVELOPMENT_TEAM=<TEAM_ID>` and either `PROVISIONING_PROFILE_SPECIFIER=<profile-name>` (manual profiles installed on the runner) or `-allowProvisioningUpdates` (with Xcode/ASC API key configured by the maintainer — never place `.p8` files under `mobile/` or artifact dirs).
- `CODE_SIGN_ENTITLEMENTS` override: if passing `CODE_SIGN_ENTITLEMENTS=<path/to/release.entitlements>` on the `xcodebuild` command line, that plist **must** preserve `aps-environment` (`production` for App Store/production APNs, `development` only for debug/development push) and any keychain/application groups required by the app. Blindly overriding entitlements to drop `aps-environment` silently breaks APNs on physical devices; verify the final `.app` signature with `codesign -d --entitlements :- <app>` and confirm `aps-environment` matches the provisioning profile before archiving.

## Lower-risk dependency exceptions (verified 2026-12-31)

Reviewed via GitHub Dependabot Alerts API and local lockfile/tree inspection on `40939bb5`. Owner for both exceptions: `@senolcolak`. Review expiry: **2027-03-31** (90 days from 2026-12-31). Exceptions are lower-risk acceptances for release tooling, not dismissals of remediation.

| Alert | Package / manifest | Advisory & severity | Verified exposure | Fix / exception disposition | Owner & expiry | Mitigation & removal condition |
|---|---|---|---|---|---|---|
| Dependabot **#108** | `rsa` in `backend/Cargo.lock` (`sqlx-mysql` `0.8.6` lock entry) | `CVE-2023-49092` / `GHSA-c38w-74pg-36hr` (`RUSTSEC-2023-0071`, Marvin timing side-channel), **medium**, range `< 0.10.0` | `backend/Cargo.toml` declares `sqlx` with features `["runtime-tokio", "postgres", "uuid", "chrono", "json"]` — `mysql` feature is **not** enabled. `cargo tree --offline --locked -i rsa` on default host target prints `nothing to print` (empty tree). Locked `sqlx-mysql` is pulled only through inactive optional dependency metadata. | **No patched `0.9.x` release available**: first patched version listed is `0.10.0`, which is not yet released on crates.io. Temporary exception. | `@senolcolak`, expires **2027-03-31** (or immediate on release if fixed earlier) | MySQL feature stays disabled in backend builds; CI continues `cargo tree`/`cargo audit` checks. Remove exception immediately when a patched `sqlx`/`rsa` is released and bumped, or if `mysql` is enabled (at which point this exception is void). Re-check on RustSec advisory DB updates. |
| Dependabot **#116** | `glob` in `frontend/package-lock.json` (`15.0.9`) | `CVE-2026-162268` / `GHSA-w4g8-mp59-hhc3` (`childrenIgnored()` bypass), **low**, development dependency, range `>= 9.2.0, < 15.0.14` | `frontend/package-lock.json` development-only dependency at `15.0.9`; not shipped in RustChat Lite mobile runtime or signed release binaries. | **Fix available in `15.0.14`**, tracked for lockfile override bump by maintainer in a separate maintainer-scope PR (or same release PR). This exception applies **only if #116 is still open at release review** and expires **2027-03-31**. | `@senolcolak`, expires **2027-03-31** | Bump `glob` override to `>=15.0.14` to close outright; keep dev tooling patched; re-verify `npm ls glob` / `package-lock.json` before closing. |

## Ready-to-adopt GitHub Actions snippet (`.github/workflows/mobile-release.yml`)

Maintainer instructions before saving this file:

- Save as `.github/workflows/mobile-release.yml` (maintainers only — `mobile-agent` is prohibited from writing `.github/**`).
- Apply together with the `app/build.gradle.kts` signing-config change reading `ANDROID_KEYSTORE_FILE` / `ANDROID_KEYSTORE_PASSWORD` / `ANDROID_KEY_ALIAS` / `ANDROID_KEY_PASSWORD`. `build-android` stays **unsigned** and requires no signing secrets; `sign-and-attest` performs the signed release build.
- Configure a protected **GitHub Environment** named `mobile-release-signing` in repo Settings → Environments before running signed releases:
  - Add required reviewers (release maintainers) and restrict **deployment branches/tags** to a **tag ref rule** `lite-v*` (Settings → Environment → Deployment branches and tags → add tag pattern `lite-v*`, no branch deployment rules).
  - Store `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` as **environment-scoped** secrets on `mobile-release-signing` (never repo-wide secrets where PR workflows could read them).
- Trigger policy and `if` gate: `sign-and-attest` is gated by `if: ${{ inputs.sign == true && github.ref_type == 'tag' }}`. On a plain `push` tag event `inputs.sign` is unset/false, so tag pushes build only unsigned artifacts in `build-android`; signing runs only when a maintainer manually dispatches the workflow **on a tag ref** (e.g. `gh workflow run mobile-release.yml --ref lite-v0.1.0 -f sign=true`) and passes the Environment reviewers/branch-tag deployment policy. Review the `lite-v*` tag namespace with release owners before merging.
- All actions are pinned to **full commit SHAs** with version-tag comments, copied from existing repo workflows or resolved via `gh api` (`actions/attest-build-provenance` `v4.2.2` tag commit verified via GitHub API). Never relax to `@v4` or `@main`.
- Top-level permissions default to `contents: read`. Only the `sign-and-attest` job escalates `id-token: write` (keyless Sigstore OIDC) and `attestations: write` (GitHub artifact attestations). Neither job writes `packages`, and `artifact-metadata: write` is intentionally absent (`attest-build-provenance` with `push-to-registry` false/default does not need it). `subject-checksums` usage is kept (`subject-checksums: dist/sha256sums.txt`).
- Keystore handling: decoded with `umask 077` + `base64 -d` into `$RUNNER_TEMP/release-key.keystore` outside the repo, `chmod 600`, and removed in an `if: always()` cleanup step. All four `ANDROID_KEYSTORE_*` / `ANDROID_KEY_*` variables are passed via **step-level `env:` only** on the single Gradle build step — never exported via `$GITHUB_ENV`, never echoed or placed on `argv`.
- Never echo `${{ secrets.* }}` into logs or files inside the repo. Upload only the explicit allowlist under `dist/` (never `path: .`, never keystore or `.p8` files).
- `sha256sum -c sha256sums.txt` runs in the isolated `dist/` staging directory inside `build-android` (unsigned handoff) and **before** cosign sign-blob and attestation in `sign-and-attest` (after regenerating `sha256sums.txt` over the signed `.apk`/`.aab` binaries).

```yaml
name: Mobile Lite Release

on:
  workflow_dispatch:
    inputs:
      sign:
        description: "Run protected signed release build, keyless signing, and provenance attestation on a tag ref"
        type: boolean
        default: false
  push:
    tags:
      - "lite-v*"

permissions:
  contents: read

concurrency:
  group: mobile-lite-release-${{ github.ref }}
  cancel-in-progress: false

jobs:
  # Unsigned build only: never touches signing secrets or a GitHub Environment.
  build-android:
    name: Unsigned build, SBOM, checksums, SLSA statement
    runs-on: ubuntu-latest
    timeout-minutes: 60
    permissions:
      contents: read
    steps:
      - name: Check out repository
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1

      - name: Set up Java
        uses: actions/setup-java@d1374f8ac74474200d16ef8ecee22c7ae7a51880 # v6.3.0
        with:
          distribution: temurin
          java-version: "21"

      - name: Set up Android SDK
        uses: android-actions/setup-android@be39fa834029ff78f1a44aa3bb0819b8fc2bd8fd # v4.0.4

      - name: Install pinned Android SDK and NDK packages
        run: sdkmanager "platforms;android-36" "build-tools;36.0.0" "ndk;29.0.14206865"

      - name: Set up Rust Android targets
        uses: dtolnay/rust-toolchain@29eef336d9b2848a0b548edc03f92a220660cdb8 # stable
        with:
          targets: aarch64-linux-android

      - name: Set up Gradle
        uses: gradle/actions/setup-gradle@e8fca55a592a1b6a1217db26eec54c8faaf5aceb # v6.5.0
        with:
          gradle-version: "9.6.0"

      - name: Install cargo-ndk
        run: cargo install cargo-ndk --version 4.1.2 --locked

      - name: Generate bindings and build Rust FFI for Android
        working-directory: mobile
        run: |
          ./scripts/generate-bindings.sh "$GITHUB_WORKSPACE/mobile/android/app/build/generated/uniffi"
          cargo ndk --platform 29 --target arm64-v8a \
            --output-dir android/app/src/main/jniLibs \
            build --release --locked -p rustchat-lite-ffi

      - name: Build unsigned Android release APK and AAB
        working-directory: mobile/android
        run: gradle --no-daemon :app:assembleRelease :app:bundleRelease

      - name: Stage allowlisted unsigned artifacts only
        run: |
          mkdir -p dist
          find mobile/android/app/build/outputs/apk/release -maxdepth 1 -type f -name '*.apk' -exec install -m 0644 {} dist/ \;
          find mobile/android/app/build/outputs/bundle/release -maxdepth 1 -type f -name '*.aab' -exec install -m 0644 {} dist/ \;

      - name: Collect Maven coordinates (metadata-only init script)
        working-directory: mobile/android
        run: |
          gradle --no-daemon --max-workers=2 -Dorg.gradle.jvmargs=-Xmx1g \
            -I "$GITHUB_WORKSPACE/mobile/scripts/sbom-maven.init.gradle" \
            :app:liteSbomMavenDeps \
            -PliteSbomOutput="$GITHUB_WORKSPACE/dist/lite-maven-deps.txt"

      - name: Generate SBOM, unsigned SHA-256 sums, and SLSA statement for unsigned build
        env:
          RUN_URL: ${{ github.server_url }}/${{ github.repository }}/actions/runs/${{ github.run_id }}
          WORKFLOW_REF: ${{ github.server_url }}/${{ github.repository }}/.github/workflows/mobile-release.yml
        run: |
          python3 mobile/scripts/release_supply_chain.py sbom \
            --output dist/sbom.cdx.json \
            --maven-deps-file dist/lite-maven-deps.txt
          python3 mobile/scripts/release_supply_chain.py hashes \
            --output dist/sha256sums.txt \
            --artifacts dist/*.apk dist/*.aab
          (cd dist && sha256sum -c sha256sums.txt)
          python3 mobile/scripts/release_supply_chain.py provenance \
            --output dist/unsigned-provenance.json \
            --artifact dist/*.apk dist/*.aab \
            --source-digest "$GITHUB_SHA" \
            --source-uri "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" \
            --builder-id "$WORKFLOW_REF" \
            --invocation-id "$RUN_URL-unsigned" \
            --entry-point ":app:assembleRelease :app:bundleRelease (unsigned)"

      - name: Upload unsigned build allowlist
        uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02 # v4.6.2
        with:
          name: lite-unsigned-${{ github.sha }}
          if-no-files-found: error
          retention-days: 7
          path: |
            dist/*.apk
            dist/*.aab
            dist/sbom.cdx.json
            dist/unsigned-provenance.json
            dist/sha256sums.txt

  # Protected signed build: runs ONLY when explicitly dispatched with sign=true on a tag ref.
  sign-and-attest:
    name: Protected signed build, keyless cosign sign-blob, provenance attestation
    needs: build-android
    if: ${{ inputs.sign == true && github.ref_type == 'tag' }}
    environment: mobile-release-signing
    runs-on: ubuntu-latest
    timeout-minutes: 60
    permissions:
      contents: read
      id-token: write
      attestations: write
    steps:
      - name: Check out repository
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1

      - name: Set up Java
        uses: actions/setup-java@d1374f8ac74474200d16ef8ecee22c7ae7a51880 # v6.3.0
        with:
          distribution: temurin
          java-version: "21"

      - name: Set up Android SDK
        uses: android-actions/setup-android@be39fa834029ff78f1a44aa3bb0819b8fc2bd8fd # v4.0.4

      - name: Install pinned Android SDK and NDK packages
        run: sdkmanager "platforms;android-36" "build-tools;36.0.0" "ndk;29.0.14206865"

      - name: Set up Rust Android targets
        uses: dtolnay/rust-toolchain@29eef336d9b2848a0b548edc03f92a220660cdb8 # stable
        with:
          targets: aarch64-linux-android

      - name: Set up Gradle
        uses: gradle/actions/setup-gradle@e8fca55a592a1b6a1217db26eec54c8faaf5aceb # v6.5.0
        with:
          gradle-version: "9.6.0"

      - name: Install cargo-ndk
        run: cargo install cargo-ndk --version 4.1.2 --locked

      - name: Generate bindings and build Rust FFI for Android
        working-directory: mobile
        run: |
          ./scripts/generate-bindings.sh "$GITHUB_WORKSPACE/mobile/android/app/build/generated/uniffi"
          cargo ndk --platform 29 --target arm64-v8a \
            --output-dir android/app/src/main/jniLibs \
            build --release --locked -p rustchat-lite-ffi

      - name: Decode release keystore into runner temp (never in workspace or dist/)
        env:
          LITE_KEYSTORE_BASE64: ${{ secrets.ANDROID_KEYSTORE_BASE64 }}
        run: |
          set +x
          umask 077
          test -n "$LITE_KEYSTORE_BASE64"
          printf '%s' "$LITE_KEYSTORE_BASE64" | base64 -d > "$RUNNER_TEMP/release-key.keystore"
          chmod 600 "$RUNNER_TEMP/release-key.keystore"

      - name: Build signed Android release APK and AAB (passwords via step env only)
        working-directory: mobile/android
        env:
          ANDROID_KEYSTORE_FILE: ${{ runner.temp }}/release-key.keystore
          ANDROID_KEYSTORE_PASSWORD: ${{ secrets.ANDROID_KEYSTORE_PASSWORD }}
          ANDROID_KEY_ALIAS: ${{ secrets.ANDROID_KEY_ALIAS }}
          ANDROID_KEY_PASSWORD: ${{ secrets.ANDROID_KEY_PASSWORD }}
        run: |
          set +x
          gradle --no-daemon :app:assembleRelease :app:bundleRelease

      - name: Remove keystore from runner temp
        if: always()
        run: rm -f "$RUNNER_TEMP/release-key.keystore"

      - name: Stage signed allowlist and generate SHA-256 sums and SBOM (fail closed)
        run: |
          set -euo pipefail
          mkdir -p dist
          find mobile/android/app/build/outputs/apk/release -maxdepth 1 -type f -name '*.apk' -exec install -m 0644 {} dist/ \;
          find mobile/android/app/build/outputs/bundle/release -maxdepth 1 -type f -name '*.aab' -exec install -m 0644 {} dist/ \;
          python3 mobile/scripts/release_supply_chain.py hashes \
            --output dist/sha256sums.txt \
            --artifacts dist/*.apk dist/*.aab
          (cd dist && sha256sum -c sha256sums.txt)
          python3 mobile/scripts/release_supply_chain.py provenance \
            --output dist/provenance.json \
            --artifact dist/*.apk dist/*.aab \
            --source-digest "$GITHUB_SHA" \
            --source-uri "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" \
            --builder-id "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/.github/workflows/mobile-release.yml" \
            --invocation-id "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID" \
            --entry-point ":app:assembleRelease :app:bundleRelease (signed)"
          (cd dist && sha256sum -c sha256sums.txt)

      - name: Collect Maven coordinates for signed SBOM (metadata-only init script)
        working-directory: mobile/android
        run: |
          gradle --no-daemon --max-workers=2 -Dorg.gradle.jvmargs=-Xmx1g \
            -I "$GITHUB_WORKSPACE/mobile/scripts/sbom-maven.init.gradle" \
            :app:liteSbomMavenDeps \
            -PliteSbomOutput="$GITHUB_WORKSPACE/dist/lite-maven-deps.txt"

      - name: Generate signed SBOM with Cargo and Maven components (fail closed)
        run: |
          set -euo pipefail
          apk_path="$(find dist -maxdepth 1 -type f -name '*.apk' | sort | head -n 1)"
          test -f "$apk_path"
          test -s dist/lite-maven-deps.txt
          python3 mobile/scripts/release_supply_chain.py sbom \
            --output dist/sbom.cdx.json \
            --maven-deps-file dist/lite-maven-deps.txt \
            --artifact "$apk_path"

      - name: Verify staged SHA-256 digests before signing and attestation
        run: |
          (cd dist && sha256sum -c sha256sums.txt)

      - name: Install cosign v3.1.6 with pinned binary SHA-256 (same pin as docker-sign.yml)
        env:
          COSIGN_VERSION: "3.1.6"
          COSIGN_SHA256: "318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6"
        run: |
          cosign_bin="$RUNNER_TEMP/bin/cosign"
          mkdir -p "$RUNNER_TEMP/bin"
          curl -fsSL -o "$cosign_bin" \
            "https://github.com/sigstore/cosign/releases/download/v${COSIGN_VERSION}/cosign-linux-amd64"
          echo "${COSIGN_SHA256}  ${cosign_bin}" | sha256sum -c -
          chmod 0755 "$cosign_bin"
          echo "$RUNNER_TEMP/bin" >> "$GITHUB_PATH"
          "$cosign_bin" version

      - name: Keyless OIDC sign-blob via release_supply_chain.py (default subcommand behavior)
        run: |
          for f in dist/*.apk dist/*.aab; do
            python3 mobile/scripts/release_supply_chain.py sign \
              --artifact "$f" \
              --keyless \
              --bundle "$f.sigstore.json"
          done

      - name: Verify blob signatures and workflow identity before attestation
        env:
          EXPECTED_IDENTITY_REGEXP: ^https://github\.com/${{ github.repository }}/\.github/workflows/mobile-release\.yml@refs/tags/lite-v.*$
        run: |
          for f in dist/*.apk dist/*.aab; do
            cosign verify-blob \
              --bundle "$f.sigstore.json" \
              --certificate-identity-regexp "$EXPECTED_IDENTITY_REGEXP" \
              --certificate-oidc-issuer "https://token.actions.githubusercontent.com" \
              "$f"
          done

      - name: Attest GitHub build provenance over verified checksum manifest
        uses: actions/attest-build-provenance@4d101475d8b20a2381f78447822ac1eab6504dd8 # v4.2.2
        with:
          subject-checksums: dist/sha256sums.txt

      - name: Upload signed release allowlist
        uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02 # v4.6.2
        with:
          name: lite-release-signed-${{ github.sha }}
          if-no-files-found: error
          retention-days: 30
          path: |
            dist/*.apk
            dist/*.aab
            dist/*.sigstore.json
            dist/sbom.cdx.json
            dist/provenance.json
            dist/sha256sums.txt
```

Notes on the snippet:

- `sha256sums.txt` contains only binary `.apk`/`.aab` lines so `(cd dist && sha256sum -c sha256sums.txt)` passes cleanly both on the unsigned handoff (`lite-unsigned-*` artifact, 7-day retention) and after the signed rebuild in `sign-and-attest`. `unsigned-provenance.json` describes the unsigned handoff build and is intentionally not included in the signed release attestation; `provenance.json` is generated fresh over the signed binaries.
- `release_supply_chain.py sign` defaults to `cosign sign-blob` for local files, so the keyless step in `sign-and-attest` invokes `sign-blob` (not OCI `sign`). The `verify-blob` step restricts `--certificate-identity-regexp` to `https://github.com/<repo>/.github/workflows/mobile-release.yml@refs/tags/lite-v...` and issuer `https://token.actions.githubusercontent.com` so a signature minted for another repo, workflow, or non-tag ref is rejected.
- `release_supply_chain.py` is used directly from the checkout (`actions/checkout` pinned by full SHA in both jobs), so no unpinned script download is needed.

## Testing

Run from repository root (Python 3.12 stdlib only):

```bash
# Supply-chain suite including real offline Gradle init script and real cargo metadata:
PYTHONDONTWRITEBYTECODE=1 LITE_RUN_GRADLE_SBOM_TEST=1 python3 mobile/scripts/test_release_supply_chain.py -v

# Push acceptance suite (mocked device/HTTP fakes plus real two-server loopback redirect tests):
PYTHONDONTWRITEBYTECODE=1 python3 mobile/scripts/test_push_acceptance.py -v

# Discovery form (from repo root, full suite with Gradle test enabled):
PYTHONDONTWRITEBYTECODE=1 LITE_RUN_GRADLE_SBOM_TEST=1 python3 -m unittest discover -s mobile/scripts -p 'test_*.py'
```

`LITE_RUN_GRADLE_SBOM_TEST=1` runs the Gradle test offline against `mobile/android` with `--max-workers=1` and `-Dorg.gradle.jvmargs=-Xmx1g` (override binary with `GRADLE_BIN`). Without that variable the test skips cleanly on machines without the Android/Gradle toolchain; the real `cargo metadata` integration test always runs and asserts >50 components, graph integrity, and byte-identical output on two runs.
