# ADR-011: RustChat Lite Native Client

**Date:** 2026-12-16
**Status:** Accepted
**Risk tier:** architectural (new runtime/platform, security model, repository ownership)
**Related:** [#572](https://github.com/kubedoio/rustchat/issues/572),
[#573](https://github.com/kubedoio/rustchat/issues/573)–#584; ADR-008, ADR-009,
ADR-010; `docs/plans/rustchat-lite/**`
**Baseline:** `fa17c4b5` (2026-12-16)

> Accepted at G0 in PR #660 on 2026-12-25 (recorded on #573). `mobile/` workspace and `mobile-agent` scope approved; G1 code follows #574 approval gates.
> E6 contract docs/plans/production-safe-2026-12/contracts/mobile-light-client.md amended at G0 for the in-repo placement scope.

## Context

RustChat's supported mobile surfaces today are the responsive web SPA and
Mattermost-compatible clients over the v4 API. E7 (#572) proposes a small,
auditable, first-party messaging client for self-hosted RustChat on Android and
iOS, separate from the Production-safe E1–E6 program. It must reuse the v4
REST/WebSocket contract, capability manifest, and existing push proxy; it must
not fork Mattermost or wrap the desktop SPA. The main risks are native trust
boundaries, dependency and binary size, secure session/device handling, and
keeping the compatibility and resource claims honest.

## Alternatives considered

| Option | Trade-offs | Verdict |
|---|---|---|
| Rust/UniFFI protocol core + thin Kotlin/Compose and SwiftUI shells | Shared, testable, backend-independent protocol/sync core; native storage, accessibility and lifecycle; small runtime surface. Cost: two thin UI shells and UniFFI build/CI work; transport adapter choice must be benchmarked. | Accepted |
| Kotlin Multiplatform / Compose Multiplatform | Less UI duplication in Kotlin, but larger Kotlin/runtime dependency surface, iOS interop and SwiftUI/accessibility friction, binary size and startup risk, and a heavier Gradle toolchain. | Rejected for first release |
| Tauri | Reuses web UI via a WebView/HTML/JS runtime, violating the no-WebView/no-JS-engine constraint; larger native runtime and attack surface; poor fit for minimal permissions and predictable size. | Rejected |
| Flutter | Shared Dart UI is productive, but ships a rendering engine/runtime, grows download and memory footprint, and adds a large plugin/toolchain supply chain against the strict budgets. | Rejected |
| React Native | Requires a JavaScript engine and large JS/native dependency graph, conflicts with the no-JS-engine constraint, and raises size, startup and supply-chain risk. | Rejected |

A Mattermost mobile fork and a PWA-only approach were also considered and
rejected: the fork imports an incompatible product/runtime surface, while the
PWA cannot provide the proposed native secure-storage/notification/deep-link
guarantees without a WebView-based design.

## Decision

Adopt a shared Rust protocol/sync core with typed UniFFI bindings and thin
native shells: Kotlin/Jetpack Compose on Android and Swift/SwiftUI on iOS. The
core owns DTO parsing, strict ID normalization, capability negotiation, session
and sync interfaces; shells own platform UI, secure storage, lifecycle, push
registration and platform transport. #574 must benchmark platform HTTPS/WSS
adapters against a minimal Rust transport adapter (certificate validation,
enterprise CA handling, cancellation, callback ownership) before that detail is
fixed.

### Hard constraints

- Messaging-only first release: channels/DMs, unread state, threads/search,
  light interactions, bounded attachments, sessions/revocation, no-silent-loss
  reconnect, and native APNs/FCM notifications.
- No end-to-end encryption (E2EE) claim. Transport TLS protects hops only;
  server-side storage, search and push payloads remain server-visible.
- No WebView, executable HTML, JavaScript engine, analytics, plugins, or remote
  code/config updates. Server-provided content is untrusted plain data rendered
  by native widgets.
- No persistent message history or offline write outbox in default mode; keep
  only bounded in-memory UI state and optimistic send/retry.
- No unnecessary permissions: Internet/network, notification permission when
  requested, and user-initiated attachment picking only. No camera, microphone,
  location, contacts, or background location.
- No permanent background polling. Reconnect is foreground/lifecycle driven;
  background wakeups are limited to OS push delivery and user-initiated actions.
- Never import backend runtime crates (`rustchat` backend, Axum, SQLx, Redis,
  S3, etc.) or share the backend Cargo workspace/dependency graph.
- Reuse the v4 REST/WebSocket surface, `backend/compat/capabilities.json`,
  ADR-008 session revocation and ADR-009 replay/`resync_required` semantics, and
  the existing push-proxy HTTP/HMAC contract.
- Voice is not a Lite feature. It is a separate post-Lite ADR and build profile
  (#584), not an exit gate.

### Ratified workspace and repository placement

Adopted at G0: in-repository independent Cargo workspace at `mobile/` (`mobile/core`, `mobile/ffi`, `mobile/android`, `mobile/ios`) with own `Cargo.lock`, independent of `backend/Cargo.toml`, with no backend crate path dependencies.
Agent path scope, CODEOWNERS and ownership docs are updated in this G0 ratification change; mobile CI lands in G1.
Before #574 code starts, maintainer records G0 (or explicit G1 spike) approval on #573/#574.

### Supported OS/device matrix (proposed)

- Android 10+ (API 29+), `arm64-v8a` first release; emulators are CI/smoke only.
- iOS 16+, arm64 devices; simulators are CI/smoke only.
- Phones first; tablets and landscape polish are not first-release gates.
- Reference benchmark devices and exact commands are defined in
  `docs/plans/rustchat-lite/resource-benchmark-protocol.md`.

### CI, ownership and review policy (proposed)

- Mobile workspace builds/tests are path-filtered required checks: locked
  dependencies, license/advisory scan, SBOM, protocol fixtures/fuzz tests, both
  native release builds, ABI smoke tests, and budget checks from #574 onward.
- New paths need maintainer-approved ownership and review rules; no agent
  self-approval. Architectural changes require maintainer sponsorship and
  independent review; protocol/contract or gated v4 changes require compat
  co-approval per existing governance.
- Dependencies stay minimal and locked; generated UniFFI code is checked in or
  reproducibly generated, and its unsafe FFI boundary is documented/reviewed.
- Security hardening (#582) and real-device qualification (#583) are required
  before any beta claim.

### Phase gates

1. **G0 (#573):** docs baseline, ADR/threat-model/compat/budget protocol
   reviewed; maintainer approves ADR and new path ownership.
2. **G1 (#574):** disposable dual-platform prototype, real device smoke,
   transport comparison, measured baseline vs budgets; record ADR deltas.
3. **G2 (#575–#578):** shared core/UniFFI, auth/revocation, channels/messaging
   vertical slice and reconnect/dedupe on a pinned supported backend.
4. **G3 (#579–#581):** threads/search/interactions/attachments and
   session-bound push with cold-start routing.
5. **G4 (#582):** supply-chain/security hardening and independent review.
6. **G5 (#583):** real-device qualification, messaging-only beta, install/
   rollback guidance and honest supported/partial/unsupported claims.

### Provisional resource budgets (validate in #574)

| Budget | Target |
|---|---|
| Android compressed per-device download | ≤ 10 MB |
| iOS thinned download | ≤ 15 MB |
| Active messaging memory | ≤ 100 MB (Android total PSS; iOS physical footprint) |
| p95 cold start | ≤ 1.5 s on declared reference devices |
| Periodic background polling | Zero |

Exceptions require a maintainer-approved ADR with measured evidence; budgets
are not silently relaxed. Exact definitions and measurement commands live in
the resource benchmark protocol.

## Consequences

- **Positive:** small native trust boundary, shared protocol logic, explicit
  compatibility and privacy constraints, and measurable phase gates.
- **Cost:** two thin UI shells, UniFFI/ABI maintenance, native CI/build
  infrastructure, and a new governance path scope.
- **Risk:** budgets may be tightened or missed in #574; transport adapter choice,
  iOS/Android background policy and push privacy need prototype evidence.
- **Compatibility:** no backend protocol expansion is authorized by this ADR;
  unsupported routes/features remain unsupported and must not be advertised.
- **Security:** no E2EE is claimed; #582/#583 and the threat model must confirm
  controls and residual risks before beta.
