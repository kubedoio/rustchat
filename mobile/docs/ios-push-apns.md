# RustChat Lite iOS APNs Push Integration (#581)

Scope: native iOS alert push using `UNUserNotificationCenter` and APNs only (no third-party packages). Follows the #580 native push contract (`profile` `native_generic_v1` on the backend/proxy path) under Proposed [ADR-012](../../docs/adr/ADR-012-native-mobile-push-notification-contract.md). ADR-012 remains `Proposed` until maintainer, compatibility, and security ratification.

**Backend/proxy rollout state:** session-bound `user_devices.session_id` attach/detach, the `NativePushProfile` capability flag, and `POST /api/v4/push-targets/resolve` are the **required companion #580 backend/proxy contract, staged separately** (not yet present on `main` `b29e1817`). ADR-012 remains `Proposed` until maintainer, compatibility, and security ratification. The client's fail-closed `nativePushProfileSupported` gate prevents any attach on servers lacking support: against an older or unmerged server without `"NativePushProfile": "true"` (and `Version >= 9.5.0`), capability check returns false and the client stays in `.unsupportedServer` with zero attach calls.

## Bundle ID, entitlements, and provisioning

- App bundle ID: `io.rustchat.lite.ios` (`PRODUCT_BUNDLE_IDENTIFIER` on app target Debug and Release).
- `RustChatLite.entitlements` contains only `aps-environment = $(APS_ENVIRONMENT)`. The app target build configurations set `APS_ENVIRONMENT = development` (Debug) and `production` (Release), and `"CODE_SIGN_ENTITLEMENTS[sdk=iphoneos*]" = RustChatLite.entitlements`.
- Entitlements are applied **only** to `iphoneos*` SDK builds. Simulator builds do not use the APNs entitlement. Existing `SimulatorKeychain.entitlements` linker flags, `SimulatorKeychain.entitlements` itself, and target-level `CODE_SIGNING_ALLOWED = NO` are unchanged, so hosted macOS CI simulator builds/tests and unsigned `iphoneos` Release build checks remain unaffected.
- Signed maintainer device/release builds must override signing (for example `CODE_SIGNING_ALLOWED=YES` with a valid Apple Team/provisioning profile) and use an App Store / Ad Hoc / development provisioning profile for `io.rustchat.lite.ios` with **Push Notifications** capability enabled. The profile's APNs environment must match `aps-environment` (`development` for Debug/development provisioning, `production` for Release production provisioning). Variable substitution of `$(APS_ENVIRONMENT)` in entitlements is done by Xcode's process-product-packaging step.
- `Info.plist` is unchanged: no `UIBackgroundModes` `remote-notification` (ADR-012 rejects silent push), no VoIP background mode, and no extra usage-description strings (push uses user notification permission requested programmatically).

## Push-proxy and backend operator configuration

- Backend must advertise `"NativePushProfile": "true"` in `GET /api/v4/config/client?format=old` (alongside a compatible `Version` such as `9.5.0`, which `native_push_profile_supported` requires). The client never attaches on servers without this capability or with a missing/older `Version` / non-string `"true"` value.
- Push-proxy APNs provider credentials stay server-side and are never bundled in the app:
  - `APNS_KEY_PATH` — path to Apple `.p8` auth key
  - `APNS_KEY_ID` — Apple auth key ID
  - `APNS_TEAM_ID` — Apple Developer Team ID
  - `APNS_BUNDLE_ID` — fallback APNs topic (e.g. legacy Mattermost bundle ID)
  - `APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios` — APNs topic override for native Lite generic pushes (contract §6), so Lite pushes never use a Mattermost topic. Never derived from client request bodies.
- `APNS_USE_PRODUCTION` must match the app's APNs environment: `false` for development (`aps-environment = development`, sandbox APNs) and `true` for production (`aps-environment = production`). The app asks push-proxy to send `profile: "native_generic_v1"` via server-side registration rows; APNs payload is visible alert only (`apns-push-type: alert`, `apns-priority: 10`) with hardcoded `aps.alert` title `"RustChat"`, body `"New RustChat activity"`, `sound: "default"`, and optional top-level `target_ref`.

## Permissions, registration, and local state

- Permission scope is minimal: only `[.alert, .sound]`. The client never requests `.badge`, `.criticalAlert`, `.timeSensitive` special entitlements, or `.carPlay`. No custom badges are set.
- **Contextual permission UX**: app launch and login do **not** auto-prompt. `PushRegistrationCoordinator.syncRegistration()` runs after workspace setup only when local opt-in is enabled (default `true` per account) and checks:
  1. Active `StoredSession` from `SessionKeychainStore` (else `.disabledByUser`, no network).
  2. Local opt-in boolean in `UserDefaults` (non-sensitive; key is sanitized `origin|userId` prefix, no token or `target_ref` stored).
  3. `GET <origin>/api/v4/config/client?format=old` via redirect-refusing `LiteHTTPClient` → `nativePushProfileSupported(configBytes:)`. False → `.unsupportedServer`, zero attach calls.
  4. OS permission (`UNUserNotificationCenter.current().notificationSettings()`):
     - `denied` → `.permissionDenied` (UI offers Open system Settings via `UIApplication.openSettingsURLString`).
     - `notDetermined` → `.permissionRequired` (UI shows "Enable notifications" button; only explicit user action calls `enableFromUserAction()` / `setDevicePushEnabled(true)` → `requestAuthorization(options: [.alert, .sound])`).
     - `authorized` → calls `UIApplication.shared.registerForRemoteNotifications()` on the main queue. When an APNs token arrives via AppDelegate `didRegisterForRemoteNotificationsWithDeviceToken`, `handleAPNsTokenData(_:)` hex-encodes lowercase, checks non-empty and hex length `<= 255` (rejects oversized/empty before network), re-checks capability + permission, builds `liteDeviceIdForInstall(platform: "ios", installIdHex:)` and `buildLiteDeviceAttachBody` (`client_kind: "lite"`), and sends `PUT <origin>/api/v4/users/sessions/device` with Bearer token.
- Per-install `installIdHex` (random 32-char lowercase hex from `UUID().uuidString` without hyphens, non-secret) is persisted in `UserDefaults` so `device_id` is stable `ios_lite_<32 lowercase hex>:` for the install. The APNs device token itself is kept **only in memory** for the current launch (never UserDefaults, never logged); fresh APNs registration on each launch refreshes it, and token rotation re-attaches upserting the same `device_id` with the new token.
- Attach and capability-config responses (like resolve and channel fetch below) require `2xx` **and** `classifyHttpStatus(status:retryAfterHeader:compatHeader:).ok == true` via case-insensitive header lookup, so HTTP 200 with `x-mm-compat: unsupported` fails closed. Non-2xx/`unsupported` attach, network failure, or `didFailToRegisterForRemoteNotificationsWithError` sets static `.registrationFailed` label. Raw `error.localizedDescription`, error payloads, and device tokens are never logged or shown in UI banners. State labels are static strings from `PushRegistrationState.label`.

## Lifecycle, detach, and privacy cleanup

- `LiteAppModel` exposes optional injected hooks `pushSessionEnding` and `pushWorkspaceReady` (default `nil`, so existing `LiteAppModel` unit tests and `makeUITestModel()` perform zero push network or APNs calls) plus `@Published workspaceReady` and `openPushThread(rootId:channelId:teamId:)`.
- `LiteDefaultRootView` wires production hooks to `IOSPushBridge.shared`. Logout (`logout()`), session-ended/revocation (`handleSessionEnded(expectedGen:)`), and account switch via password or SSO login invoke `pushSessionEnding` with the captured `StoredSession` **before** keychain removal or session revocation so best-effort detach still has a valid Bearer token.
- Detach/cleanup (`PushRegistrationCoordinator.cleanup`):
  - Clears in-memory last token hex, pending cold-start `target_ref`, and shared `FfiPushDedup` (`clear()`).
  - Calls `UNUserNotificationCenter.current().removeAllDeliveredNotifications()` and `removeAllPendingNotificationRequests()` so previous-account notifications are removed on logout/account switch/disable.
  - Best-effort `DELETE <origin>/api/v4/users/sessions/device` with JSON body from `buildLiteDeviceDetachBody(deviceId:)` and the session Bearer token (ephemeral no-cookie `LiteHTTPClient` refusing redirects, max 64 KiB reply). Because `URLRequest.timeoutInterval` is an idle timeout on Darwin, the entire detach HTTP call is also wrapped in `runWithWallClockTimeout(seconds:)` with a **2.0 s wall-clock deadline** (within the ≤ 3 s contract ceiling; plus 5 s request idle timeout). The timeout races the operation against `Task.sleep` in a task group and calls `cancelAll()` on expiry — task cancellation cancels the underlying `URLSession.bytes(for:)` task on Darwin — so a trickling/blackholed server cannot stall local keychain wipe (observed completion ~2.0 s, test bound `< 2.5 s`). Non-2xx, `x-mm-compat: unsupported`, timeout, or network failure still completes local cleanup.
  - Explicit device push disable additionally calls `UIApplication.shared.unregisterForRemoteNotifications()` and persists opt-in `false` for that account. Logout/account switch does **not** call global `unregisterForRemoteNotifications()`, leaving APNs delivery available for the next signed-in account.
- Server defense in depth: session-bound `user_devices.session_id` and send-time `get_user_devices` session-revocation/expiry/token-version guards block delivery after server-side session revoke, and server session-revoke transactions delete Lite rows by `session_id`. Offline limitation: a detach attempted while the server is unreachable cannot remove the row immediately (and a sid-less/PAT token cannot detach Lite rows). **Already-queued APNs notifications cannot be recalled** once handed to Apple; clearing local notification center removes ones already delivered to the device when the app runs, but a notification sitting on Apple/APNs or already displayed on a locked screen is outside the app's recall control.

## Secure cold-start and warm-start routing

- `AppDelegate` sets `UNUserNotificationCenter.current().delegate = self` early in `didFinishLaunchingWithOptions` (no permission prompt and no APNs registration at launch).
- `willPresent` only inspects whether `userInfo["aps"]` contains an `alert`; it returns `[.banner, .sound]` if present and `[]` otherwise. It never constructs or edits notification content from custom fields (`body`, `message`, `sender_name`, etc. are ignored).
- `didReceive` and `launchOptions[.remoteNotification]` extract only `target_ref` if it is a `String` (`PushTargetRouter.extractTargetRef`); non-string values extract as `nil`. Both call paths plus `launchOptions` feed `IOSPushBridge` and dedup via `FfiPushDedup` prevents double navigation. `completionHandler()` is always called immediately.
- Cold start: if `LiteAppModel` is not yet workspace-ready and an active stored session exists, the bridge holds at most one pending `target_ref` **in memory only** until `workspaceReady` is true after `loadChannels()`; it never persists `target_ref` to disk. If session restore settles on the login screen or no active stored session exists, pending state is dropped and nothing is retained across login.
- Router policy (`PushTargetRouter.handleTargetRef` → `PushRouteOutcome`):
  1. No active session or model not ready/logged in → `.droppedUnauthenticated` (no navigation, no network).
  2. `nil`/empty/whitespace-only ref (while ready and logged in) → `openFallback(nil)` (default channel list via `backToChannels()`, no error banner), `.openInboxFallback`, zero network.
  3. `buildPushTargetResolveBody(targetRef:)` local validation **before** `dedup.markIfNew` — malformed URLs, control characters, >128 bytes, or spaces → `.openInboxFallback` with static banner `"Notification unavailable — showing channels"` and **zero** resolve network requests (repeated malformed refs still fall back cleanly).
  4. `dedup.markIfNew(targetRef:)` false (duplicate valid ref) → `.ignoredDuplicate`, no network/navigation.
  5. `POST <session.origin>/api/v4/push-targets/resolve` with `{"target_ref": ref}`, Bearer token, ephemeral redirect-refusing transport, 64 KiB reply cap. Response must pass both `2xx` and `classifyHttpStatus` (`x-mm-compat: unsupported` rejected even on HTTP 200). Non-2xx (401/403/404/410/500), `unsupported`, or transport error/timeout → `unmark` + inbox fallback with static banner; never reads message/cached prior content from push payload.
  6. On 2xx: `parseResolvedPushTarget` then `gatePushTarget` (charset/length, server/account equality, `expires_at_ms > nowMs`). Rejected or expired → inbox fallback.
  7. Re-reads active session after `await` and compares `origin`, `userId`, and `token` plus model readiness — if account/session switched mid-flight returns `.droppedUnauthenticated` and performs **no** navigation for old-account data.
  8. Matches channel by canonical ID in loaded `model.channels` (normalizing with `normalizeId` if needed), else fetches authoritative `GET /api/v4/channels/{channelId}` (same `classifyHttpStatus` + `2xx` check) and parses with `parseChannel`, rejecting channel-ID mismatches or 403/404/`unsupported` to `unmark` + inbox fallback (never fabricates dummy `ChannelRecord` fields).
  9. Opens via `LiteAppModel.openChannel(_:)`; when `postId` is non-empty also calls `openPushThread` which presents `AdvancedThreadDetailView` in a root `.sheet` (`model.pushThreadRoute`) using the existing verified `AdvancedMessagingModel.openThread(rootId:channelId:teamId:limit:)` flow. Fallback closes push thread sheet, returns to channel list (`backToChannels()` clears `activeChannelId`/messages and dismisses channel-scoped sheets), and sets static `statusBanner` `"Notification unavailable — showing channels"`.


**Single-flight dedup and `unmark` retry contract (`PushDedupTracker` / `FfiPushDedup`):**
- `dedup.markIfNew(targetRef:)` is marked immediately before the resolve HTTP call so concurrent duplicate taps are single-flight suppressed (second tap while first is in flight or after success returns `.ignoredDuplicate` with no extra HTTP and never calls `unmark`).
- Every non-navigating failure/drop **after** the mark calls `dedup.unmark(targetRef: ref)` before returning: resolve non-2xx/`unsupported`/transport failure, `parseResolvedPushTarget` failure, `gatePushTarget` rejection (e.g. expiry), account/session change detected after await (pre-channel-open), and channel-not-in-loaded-list fetch failure/mismatch. A later tap of the same `target_ref` therefore issues a fresh resolve request and can succeed when the server recovers.
- Local `buildPushTargetResolveBody` validation runs **before** `markIfNew`, so malformed refs never occupy dedup and never need `unmark`. Once `openChannel` has been called (navigation attempted/succeeded), the ref remains marked. `PushDedupTracker.unmark` in core removes only the matching entry via `position` + `remove` (order of remaining entries preserved; capacity clamp/eviction invariants unchanged) and FFI `FfiPushDedup.unmark` uses the same poison-safe mutex lock.
- AppDelegate's `willPresent` and `didReceive` delegate methods are `nonisolated` (UIKit/UserNotifications delegate callbacks are not main-actor guaranteed); `pushWillPresentOptions` is a top-level nonisolated pure function, `extractTargetRef` is `nonisolated static func`, and tap routing hops onto `Task { @MainActor in ... }` with immediate `completionHandler()`.

## UI-test and simulator boundaries

- When `LITE_UI_TEST_MOCK == "1"` (set by `RustChatLiteUITests`), `IOSPushBridge` ignores token callbacks, notification routing, workspace sync, and session-ending detach, and `LiteUITestRootView` never wires push hooks into its `LiteAppModel`. View rendering alone never calls `requestAuthorization` or `registerForRemoteNotifications`.
- Remote APNs delivery requires a **physical device** and signed provisioning with Push capability; iOS Simulator cannot receive remote APNs tokens. Unit tests on simulator inject fake HTTP transports, fake permission closures, in-memory `StoredSession` values, and fake notification-removal closures — they are **not** physical APNs delivery evidence.

## Simulator unit tests added

`RustChatLiteTests/IOSPushCoordinatorTests.swift`:
- `testCapabilityFalseBlocksAttachOnSyncAndTokenPaths` — missing/`"false"`/boolean-true `NativePushProfile`, missing `Version`, or invalid config JSON → `.unsupportedServer`, zero attach calls on both sync and direct token paths.
- `testAttachSuccessSendsExactPutAndLiteBodyWithoutTokenInDeviceId` — exact `PUT` URL/headers/JSON `client_kind == "lite"`, `token` hex, canonical `ios_lite_<32hex>:` `device_id` via FFI, token absent from `device_id`; nil-session sync/token paths make no network calls.
- `testTokenRotationAttachesSameDeviceIdWithRotatedToken` — two tokens → two attach calls, identical `device_id`, rotated token, `.registered`.
- `testHexConversionAndOversizeTokenRejectedBeforeAnyNetworkCall` — fixed 16-byte `[0x0a, 0xff, ...]` fixture hex conversion, empty Data and 128-byte Data (256 hex chars) rejected before any HTTP, 127-byte Data (254 hex chars) accepted.
- `testPermissionStatesAndContextualRequestOnlyOnExplicitAction` — `.denied` and `.notDetermined` block attach; zero prompts on init or `syncRegistration`; contextual prompt fires exactly once on explicit `enableFromUserAction()`; already-authorized OS permission triggers APNs `registerForRemoteNotifications` closure.
- `testDisableDetachClearsDedupNotificationsAndPendingAndSurvivesHTTPFailure` — `DELETE` body/headers exact, `removeAllDeliveredNotifications`/pending removal and pending-target clear called, `FfiPushDedup.clear()` verified, explicit disable calls `unregisterForRemoteNotifications` and persists per-account opt-in `false`, session-end cleanup does not unregister APNs, throwing HTTP and HTTP 500 detach still complete local cleanup, UserDefaults contains no raw token/`target_ref`.
- `testPureTargetRefExtractionAndForegroundPresentationOptions` — `target_ref` extraction ignores extra canary keys, rejects non-strings; `willPresent` options are `[.banner, .sound]` only with `aps.alert` and `[]` otherwise.

`RustChatLiteTests/PushTargetRouterTests.swift`:
- `testMalformedTargetRefsFallbackWithZeroResolveNetworkCalls` — URL, >128 B, NUL/newline/control chars, spaces → fallback banner, repeated malformed refs still fall back, zero HTTP calls.
- `testResolveHTTPFailuresAndTimeoutFallbackWithoutChannelOpen` — 401/403/404/410/500 and timed-out transport → fallback, no channel/thread open, server error body canary never surfaced.
- `testExpiredResolveTargetRejectedByGateWithoutChannelOpen` — past `expires_at_ms` and exact `now` boundary rejected by `gatePushTarget` → fallback, no channel open.
- `testValidResolveOpensChannelAndThreadOrChannelOnly` — valid thread target opens channel once + thread callback with `postId`/`teamId`; empty `postId` opens channel only; empty resolve `teamId` on thread uses channel `teamId`; verifies POST URL, Bearer header, and exact `{"target_ref": ...}` body.
- `testDuplicateTargetRefIgnoredUntilDedupCleared` — second tap ignored with unchanged resolve HTTP count; `dedup.clear()` re-enables resolution.
- `testAccountSwitchMidResolveDropsResultWithoutNavigation` — session user B swapped in during A's resolve await → `.droppedUnauthenticated`, zero navigation callbacks; not-ready/on-login and nil-session cases drop with zero HTTP.
- `testNilAndEmptyTargetRefRouteToDefaultChannelsWithoutResolve` — `nil`, `""`, whitespace → default channels route, zero network, no error banner.
- `testChannelMissingFromLoadedListFetchedAuthoritativelyOrFallsBack` — loaded-channel miss fetches `GET /api/v4/channels/{id}` and parses via `parseChannel`; 403 or mismatched returned channel ID → inbox fallback with no channel open.
- `testHostileNotificationPayloadOnlyUsesTargetRefAndServerResolution` — canary `sender_name`/`channel_name`/`body`/`message`/`channel_id`/`post_id` in `userInfo` ignored; non-string `target_ref` → nil path fallback; canary strings never reach banners or navigation.
- `testLiteAppModelLifecycleHooksAndPushThreadState` — real `LiteAppModel` login/logout/`handleSessionEnded` fire hooks with the pre-wipe session token, set/reset `workspaceReady`, and `openPushThread`/`logout` manage `pushThreadRoute`.
- `testHTTPStatus200WithCompatUnsupportedHeaderFailsAttachAndCapability` — HTTP 200 with `x-mm-compat: unsupported` on attach → `.registrationFailed` (not `.registered`), on config → `.unsupportedServer` with zero attach; mixed-case header key lookup and `classifyHttpStatus` `.ok` helper verified.
- `testDetachWallClockTimeoutBoundsSlowTransportAndHelper` — 5 s trickling mock transport on detach completes in `< 2.5 s` wall-clock (2.0 s deadline, ≤ 3 s ceiling) with local cleanup finished; timeout helper tested directly for timeout `false` and fast-completion `true`.
- `testTransientResolveFailureUnmarksForRetryAndSuccessKeepsDedup` — first resolve 503 → fallback + unmark; second tap with same ref issues a second resolve HTTP and opens channel on 200; third tap after success → `.ignoredDuplicate` with HTTP count unchanged.
- `testCompatUnsupportedAndChannelFetchFailureUnmarkForRetry` — HTTP 200 + `x-mm-compat: unsupported` on resolve and on channel-by-ID fetch → fallback without opening channel and `unmark` allows immediate successful retry after header clears.

Capability-loop test in `IOSPushCoordinatorTests` asserts every recorded request is the config GET only (config fetch expected, attach forbidden) for unsupported-server cases.

Rust core/FFI tests for `unmark`: `push_dedup_tracker_unmark_retry_order_and_unknown_noop` (core integration test) and `ffi_dedup_unmark_releases_only_target_ref` (FFI unit test).
