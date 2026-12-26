# RustChat Agent & Contributor Guide

Canonical entry point for AI agents and human contributors working in the RustChat repository.

## Project Overview

RustChat is a self-hosted team communication platform. The runtime is split into focused services; compatibility analysis is handled by offline tooling.

```
rustchat/
├── backend/          # Rust API server (Axum + SQLx + PostgreSQL)
│   ├── src/          # api (v1 + v4), auth, bootstrap, calls, config, db,
│   │                 # error, integrations, jobs, mattermost_compat,
│   │                 # middleware, models, realtime, repositories,
│   │                 # services, storage, telemetry
│   ├── migrations/   # SQLx database migrations
│   └── tests/        # Integration tests
├── frontend/         # Vue 3 + TypeScript SPA
│   ├── src/          # core, features, api, components, composables
│   └── e2e/          # Playwright tests
├── push-proxy/       # Rust service for FCM/APNS mobile push notifications
├── mobile/           # Native Lite prototype (Rust core/UniFFI, Android + iOS shells)
│   ├── core/          # Backend-independent protocol core
│   ├── ffi/           # UniFFI boundary and generated bindings
│   ├── android/       # Kotlin/Compose prototype app
│   └── ios/           # SwiftUI prototype app
├── docs/             # Architecture, development, and operational docs
├── scripts/          # Utility and smoke-test scripts
└── tools/mm-compat/  # Offline Mattermost compatibility analysis tooling
```

## Technology Stack

| Layer | Stack |
|---|---|
| Backend | Rust 1.95+, Axum 0.8, Tokio, SQLx, PostgreSQL 16+ (with pgvector), Redis 7+, S3-compatible storage |
| Frontend | Vue 3.5+, TypeScript 5.9+, Vite 8+, Pinia 3+, Tailwind CSS 4+ |
| Push Proxy | Rust 1.95+, Axum 0.8, Tokio, FCM (HTTP v1), APNS (JWT) |
| Compat analysis | Python tooling under `tools/mm-compat/` |

## Build, Test, and Validation

Run the checks that match CI for the area you changed.

### Backend

Fast checks (no running services needed):

```bash
cd backend
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --lib
```

Backend integration tests require PostgreSQL, Redis, and S3-compatible storage:

```bash
docker compose -f docker-compose.integration.yml up -d
# export the test env vars documented in docs/development/testing.md
cargo test --no-fail-fast
```

### Push Proxy

`push-proxy/` is a separate Cargo workspace. If you change this service, run the same Rust checks there:

```bash
cd push-proxy
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

### Frontend

```bash
cd frontend
npm ci --ignore-scripts
npm run apply:dependency-patches
npm run build
npm run test:unit
```

E2E tests require a running full stack; see `docs/development/testing.md`.

### Mobile Android Prototype

Requires JDK 21, Gradle 9.6.0, Android SDK platform/build tools 36, NDK 29.0.14206865, Rust stable with Android targets, and `cargo-ndk` 4.1.2. Run the connected test with an Android emulator or device available. From the repo root:

```bash
cd mobile
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --locked
cargo deny check
cargo audit
cargo install cargo-ndk --version 4.1.2 --locked
cargo ndk --platform 29 --target arm64-v8a --target x86_64 \
  --output-dir android/app/src/main/jniLibs build --release --locked -p rustchat-lite-ffi
./scripts/generate-bindings.sh "$PWD/android/app/build/generated/uniffi"
cd android
gradle :app:testDebugUnitTest :app:connectedDebugAndroidTest :app:assembleRelease :app:bundleRelease
```

The Android app is a G1 feasibility shell. It exercises local ID normalization through UniFFI and does not connect to a backend.

### Mobile iOS Prototype

Requires Xcode with iOS SDKs and Rust stable. From the repo root on macOS:

```bash
cd mobile
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
./scripts/build-ios-xcframework.sh
cd ios
xcodebuild -project RustChatLite.xcodeproj -scheme RustChatLite \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  CODE_SIGNING_ALLOWED=NO build
xcodebuild -project RustChatLite.xcodeproj -scheme RustChatLite \
  -sdk iphoneos -destination 'generic/platform=iOS' \
  -configuration Release CODE_SIGNING_ALLOWED=NO build
```

The iOS app is a G1 feasibility shell. It exercises local ID normalization through UniFFI and does not connect to a backend. Device installation requires a separately provisioned signing identity.

## AI Agent Boundaries

Boundaries are enforced by path scope. When in doubt, ask for human review rather than guessing.

| Agent | Allowed paths | Prohibited / gated paths |
|---|---|---|
| `backend-agent` | `backend/src/**`, `backend/tests/**`, `backend/migrations/**`, `push-proxy/**` | `backend/src/auth/**` (explicit approval); `backend/src/api/v4/**` (compat-reviewer co-approval); `backend/src/mattermost_compat/**` (compat-reviewer co-approval); `.governance/**`; `frontend/**` |
| `frontend-agent` | `frontend/src/**`, `frontend/e2e/**` | `backend/**`; `.governance/**` |
| `compat-agent` | Read-only: `backend/compat/**`, `backend/src/api/v4/**`, `backend/src/mattermost_compat/**`, `tools/mm-compat/**` | Writes only to `previous-analyses/**`, `docs/superpowers/specs/**`, `docs/superpowers/plans/**`; cannot approve PRs or write production code |
| `mobile-agent` | `mobile/**`, `docs/decision-notes/**` (human review required; decision notes + index) | `backend/**` (incl. v4/compat — compat flow only), `push-proxy/**`, `frontend/**`, `.governance/**`, `.github/**`, `docs/adr/**`; `elevated`/`architectural` need maintainer sponsorship (human-review policy today) |

**General rule:** changes to auth, permissions, protocol/storage model, API contract, or migrations require human review.

Source of truth for boundaries: `.governance/agent-contracts.yml`.

## Detailed Guides

- [`docs/development/testing.md`](docs/development/testing.md) — test layers, env vars, CI gates
- [`docs/development/code-style.md`](docs/development/code-style.md) — Rust and TypeScript/Vue conventions
- [`docs/contributor-workflow.md`](docs/contributor-workflow.md) — fork/branch/PR workflow
- [`docs/architecture/overview.md`](docs/architecture/overview.md) — system design and data flow
- [`docs/agent-guides/README.md`](docs/agent-guides/README.md) — agent-specific reference links

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org/):

```text
feat: add channel search endpoint
fix: correct JWT expiry calculation
docs: update contributor guide
test: add channel permission tests
refactor: simplify message rendering
```

Every commit must be signed off per the Developer Certificate of Origin (`DCO.md`):

```bash
git commit -s -m "feat: add channel search endpoint"
```

DCO is enforced in CI; PRs with unsigned commits will fail the required check.

## Agent Context and Token Efficiency

Treat planning and execution as separate context phases. A planning agent may inspect architecture and cross-service boundaries as needed; once it identifies the affected area, the implementation agent must start from that bounded scope instead of rediscovering the repository.

### Search and reading discipline

- Prefer `rg`, `git grep`, targeted directory listings, and bounded file reads over recursive filesystem scans or broad source dumps.
- Respect `.gitignore` and `.rgignore`. Do not search Rust `target/`, `node_modules/`, frontend/docs build output, coverage/Playwright reports, caches, worktrees, local Mattermost checkouts, generated compatibility output, or agent-tool state unless explicitly required.
- Keep `.governance/**`, migrations, architecture docs, and compatibility specs searchable; they can define mandatory behavior and review boundaries.
- Do not re-read unchanged files just to recover context. Use targeted reads and `git diff` after edits.
- Avoid streaming large compiler/test/docker logs into model context. Capture noisy output and inspect the relevant error lines or a bounded tail.

### Scope before execution

Before editing, identify:

- runtime area: `backend`, `push-proxy`, `frontend`, `mobile` (native Lite workspace once created), or offline compatibility tooling;
- gated paths or required human review from `.governance/agent-contracts.yml`;
- files/symbols expected to change;
- smallest test set that proves the behavior;
- external services needed, if any.

Do not make a backend executor re-scan frontend or compatibility tooling when the plan already established that they are out of scope. Expand only when implementation or test evidence requires it.

### Validation ladder

Validate the changed runtime independently first:

```bash
# Backend: start with the smallest relevant unit/test target.
cd backend
cargo check
cargo test --lib <relevant-test-or-module-filter>

# Push proxy is a separate Cargo workspace.
cd push-proxy
cargo check
cargo test <relevant-test-filter>
```

For frontend work, begin with the affected unit tests/type/build checks rather than starting the full stack or E2E environment. Start PostgreSQL/Redis/S3 and run backend integration tests only when the behavior requires those boundaries.

After targeted validation succeeds, run the complete checks required by the existing **Build, Test, and Validation** section for every area touched. Context efficiency changes the order and repetition of checks; it never weakens CI, governance, security, compatibility, or final validation requirements.
