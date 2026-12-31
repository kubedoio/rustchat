# RustChat Lite real-provider push acceptance (#581)

Opt-in physical-device acceptance of RustChat Lite push notifications against a **real deployed backend + push-proxy** and **real FCM (Android) or APNs (iOS) providers**. Emulator and simulator runs are never accepted as physical evidence. Preflight and unexecuted checks are always reported with `status: "NOT_RUN"` and `delivery_verified: false` — this harness never claims unverified delivery.

Tool: `mobile/scripts/push_acceptance.py` (Python 3.12 stdlib only, injectable `runner`/`http_get`/`http_post` for offline unit tests).

## Verified backend and wire contracts

Routes and fields used by this runner (checked in source at baseline `40939bb5`):

| Operation | Method & path | Source evidence |
|---|---|---|
| Client config / `NativePushProfile` precheck / `Version` | `GET <origin>/api/v4/config/client?format=old` | `backend/src/api/v4/config_client.rs:18` route; `backend/src/api/mod.rs:219` `.nest("/api/v4", api_v4)`. `format=old` is mandatory (`config_client.rs:31-41` returns 501 otherwise). `Version` emitted at line 197; client parser `mobile/core/src/capabilities.rs:52` `native_push_profile_enabled()` accepts only exact string `"true"` for `NativePushProfile`. |
| Post canary message | `POST <origin>/api/v4/posts` with JSON `{"channel_id": ..., "message": "<canary>", "client_msg_id": "<canary>"}` and `Authorization: Bearer <LITE_PUSH_SEND_TOKEN_B>` | `backend/src/api/v4/posts.rs:91` `.route("/posts", post(create_post_handler))`; `CreatePostRequest` fields `channel_id`, `message` (required) and `client_msg_id` (optional) at `posts.rs:172-185`; `MmAuthUser` bearer auth at `posts.rs:190`. |

Why `POST /api/v4/system/notifications/test` (`backend/src/api/v4/system.rs:145-207`) is **not** used: it calls `send_push_to_user` with hardcoded preview strings `"Test Notification"` / `"This is a test push notification from RustChat"` and synthetic `test_channel_...`/`test_post_...` IDs — it does not exercise real channel-post fanout and does not prove generic-only payload delivery.

Prerequisite server behavior (dependency, not assumed):

- At baseline `40939bb5`, `config_client.rs` does **not yet** emit `NativePushProfile`, and `push_notifications.rs` currently builds message preview title/body. The real-provider acceptance run therefore requires the maintainer's generic-only push server slice to be deployed (the slice that emits `NativePushProfile: "true"` and delivers `"New RustChat activity"` generic-only cards).
- The harness **enforces** this precheck before posting any canary: if `GET /api/v4/config/client?format=old` does not return `"NativePushProfile": "true"`, it records static failure code `unsupported_server`, exits **1**, writes `delivery_verified: false`, `status: "NOT_RUN"`, and **never triggers** a legacy preview push during a generic-only privacy test.
- Real FCM HTTP v1 credentials (service account JSON) or APNS credentials (`.p8` auth key + key ID / team ID + topic, or VOIP/cert credentials as configured) live **only** on the push-proxy server / protected CI secret store. They are never passed to, read by, or uploaded from this script.

## Modes, flags, and environment variables

### Preflight (default; also explicit `--preflight-only`)

Runs tool checks (`adb version` via injected runner, or `xcrun` availability on macOS), reports configuration **presence booleans** without printing values, optionally checks server reachability via `GET <origin>/api/v4/config/client?format=old`, and always writes:

- `"status": "NOT_RUN"`, `"delivery_verified": false`, `"preflight_status": "PASS" | "FAIL"`, `"physical_device_verified": false`.
- On Linux with `--platform ios`, honestly reports `"ios_host_supported": false` and `tool_availability.ios_host_supported: false`.
- Exit **0** if preflight checks succeeded (clearly logging `delivery NOT_RUN`), exit **1** if preflight failed (e.g. insecure origin or unreachable given server).

```bash
cd /path/to/rustchat
python3 mobile/scripts/push_acceptance.py --preflight-only --platform android \
  --adb-bin /opt/android-sdk/platform-tools/adb --report /tmp/lite-preflight.json
# Exit 0; /tmp/lite-preflight.json has preflight_status=PASS, status=NOT_RUN, delivery_verified=false
```

Origin rules (`validate_origin`):

- `--run-real-provider` requires an `https://` origin (plain `http://` is refused **even for loopback**, exit **2**, code `insecure_origin`).
- Preflight allows `http://127.0.0.1` / `http://localhost` / `http://[::1]` only for local test servers; non-loopback plain HTTP is always refused.
- Embedded userinfo (`https://user:pw@host`), queries, fragments, and whitespace are rejected. Malformed URLs (such as `https://[::1` with an unclosed IPv6 bracket) raise static `OriginError("invalid server origin")` without echoing the raw URL or userinfo, and never crash with a `ValueError` traceback.

### HTTP transport security (redirects and proxies)

- All real HTTP calls (`default_http_get`, `default_http_post`) go through a dedicated module opener (`HTTP_OPENER`) and **never** call module-level `urllib.request.urlopen`.
- Redirects are **always refused**: custom `NoRedirectHandler(HTTPRedirectHandler)` raises `urllib.error.HTTPError` from `redirect_request` for any 301/302/303/307/308 response. `default_http_get`/`default_http_post` catch `HTTPError`, close the response, and return `(status_code, None)` — a 3xx status is never treated as 200 success (callers require `status == 200` for config or `200 <= status < 300` for post). This prevents `urllib`'s default cross-origin or `https` → `http` redirect behavior from forwarding `Authorization: Bearer` headers. Verified live in unit tests with **two local `http.server` instances** (server B records zero requests and zero Authorization headers for 301/302/307/308 GET and POST).
- The opener is built with `urllib.request.ProxyHandler({})`, which suppresses stdlib's default proxy handler so `HTTP_PROXY`/`HTTPS_PROXY` environment proxies are **ignored** and tokens never traverse an environment-configured proxy. Verified functionally with a proxy trap server in unit tests.

### `--run-real-provider` (Android physical FCM)

Secrets are read **only** from environment variables. Never pass tokens on the command line: `--token` and similar unknown flags are rejected by `argparse` with exit **2**, so secret values never appear in `ps` output or CI command traces.

| Input | Required for Android real run | Handling |
|---|---|---|
| `LITE_PUSH_SERVER_ORIGIN` (or non-secret `--server-origin`) | Yes | `https://` origin |
| `LITE_PUSH_TEST_TOKEN_A` | Yes | Account A bearer session token (device owner). Never printed or written raw. |
| `LITE_PUSH_SEND_TOKEN_B` | Yes | Peer account B bearer session token used to post the canary. Never printed or written raw. |
| `LITE_PUSH_CHANNEL_ID` (or `--channel-id`) | Yes | Shared channel ID between accounts A and B |
| `--android-serial` | Yes | Explicit device serial; **no implicit first device**. Must match `^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$`. Every `adb` call is `adb -s <serial> ...`. |
| `--adb-bin` | No | Path to `adb`; fallback `PATH` then `$ANDROID_HOME/platform-tools/adb` or `$ANDROID_SDK_ROOT/platform-tools/adb` |
| `--apk <path>` | No | Explicit regular `.apk` (no symlinks): SHA-256 computed locally and installed via `adb -s <serial> install -r <path>`. Without `--apk`, nothing is auto-installed; the installed app APK's SHA-256 is read via `sha256sum` on the device (never auto-installs arbitrary APKs silently). |
| `--timeout-seconds` (default `90`), `--poll-interval-seconds` (default `3`) | No | Local harness polling budget (the **test runner** polls via `adb`; the app does **not** background-poll). Both must be finite (`math.isfinite`) and strictly `> 0`; `inf`, `nan`, `0`, or negative values exit **2** with static failure `invalid_timeout` and `status: "NOT_RUN"`, `delivery_verified: false` (no traceback). |
| `--tap` | No | Parses `bounds="[x1,y1][x2,y2]"` of the `"New RustChat activity"` node and taps its center via `input tap`, then checks `dumpsys window` focus. **Passing `--tap` makes `cold_start_or_tap_opened_app` a required term in `delivery_verified`.** |
| `--target-ref` (or `LITE_PUSH_TARGET_REF`) | No | Opaque target ref expected to stay absent from **all** XML `text`/`content-desc` strings and full raw dump XML. Also added to the redaction secret list so it is never written raw in report/log output. |
| `LITE_PUSH_DEVICE_PUSH_TOKEN` | No | If supplied in env, raw FCM token that must never appear in the shade dump. |
| `LITE_PUSH_EXPECT_ABSENT_SENDER` | No | Sender display-name marker checked for absence from dump XML; result recorded as `checks.sender_marker_absent` (default `true` when not configured) and **required true in `delivery_verified` whenever configured**. |
| `--report <path>` | No | Default `./lite-push-acceptance-report.json`; written atomically with mode `0600`. **Before any checks run**, `main` atomically overwrites any existing file at `--report` with initial `{"status": "NOT_RUN", "delivery_verified": false, "preflight_status": "NOT_RUN", ...}` so a crash/error can never leave a stale `PASS` report on disk. |

Device and APK gates (in order, failing closed before any post):

1. `adb -s <serial> get-state` must be `device`.
2. Properties `ro.kernel.qemu`, `ro.hardware`, `ro.product.board`, `ro.product.model`, `ro.build.version.release`, `ro.build.fingerprint` are read via `getprop`. If **any** `getprop` call returns non-zero exit code, or `ro.kernel.qemu`/`ro.hardware`/`ro.product.model` is empty, the run fails closed before posting with static failure code **`device_props_unavailable`**, `physical_device_verified: false`, and `delivery_verified: false` (exit 1). Emulator indicators (case-insensitive) — `ro.kernel.qemu == "1"`, or any of `goldfish`, `ranchu`, `vbox`, `genymotion`, `bluestacks`, `nox`, `redroid`, `virtio`, `emulator`, `sdk_gphone` in `ro.hardware`, `ro.product.model`, or `ro.product.board` — cause immediate failure `emulator_detected` (`physical_device_verified: false`, `delivery_verified: false`). Non-secret `model`, `os_version`, `build_fingerprint` are recorded in `device`.
3. Package `io.rustchat.lite.android` must be present via `pm path` (else `package_not_installed`). `apk_sha256` is recorded.

Pre-trigger baseline and observation per poll iteration:

- After the `NativePushProfile` server precheck passes and **before** `http_post` posts the canary, the runner runs a best-effort `adb shell cmd notification cancel_all` and dumps the shade once to count baseline generic cards (`generic_count_baseline`, counting nodes with `"New RustChat activity"` in `text` or `content-desc`). Recorded fields: `generic_count_baseline`, `generic_count_after`, `notifications_clear_attempted`.
- Each poll iteration: `input keyevent KEYCODE_WAKEUP`, then `cmd statusbar expand-notifications`, `uiautomator dump /sdcard/lite_push_ui.xml`, read via `exec-out cat /sdcard/lite_push_ui.xml`, and **always** clean up with `shell rm -f /sdcard/lite_push_ui.xml` (in a `finally` block if reading fails) — no leftover files remain on the device. UI XML is parsed with `xml.etree.ElementTree`.
- Raw UI XML (which contains the canary if leaked) is **never** written to report or logs — only static booleans and `canary_sha256` are recorded.

Checks in report (`checks` dict) and exact `delivery_verified` formula:

- `generic_new_or_updated` (and `generic_present` set equal to it): becomes true once a poll observes `generic_count_after > generic_count_baseline` (strictly more generic cards than the pre-trigger baseline, so a stale generic card from an earlier push alone never satisfies it).
- `message_body_absent`: `lite-push-canary-<16 hex chars>` is absent from the dump XML. Latched false if **any** poll observes the canary (a later clean dump cannot erase an observed leak). Raw canary text is never stored — only `canary_sha256`.
- `token_absent`: `target_ref` (if supplied) is absent from both full raw XML and visible `text`/`content-desc` strings; device push token (if supplied) and session tokens A/B are absent from XML. Latched false once violated.
- `sender_marker_absent`: `true` when `LITE_PUSH_EXPECT_ABSENT_SENDER` is not set; otherwise `true` only if the marker never appeared in any polled dump (latched false once violated).
- `device_is_physical`: device passed all physical property and non-emulator checks.
- `cold_start_or_tap_opened_app`: `dumpsys window` `mCurrentFocus`/`mFocusedApp` matched `io.rustchat.lite.android/...` (non-secret `observed_focus` string recorded).

Exact formula (matches `run_real_android` code):

```text
delivery_verified = (
    generic_new_or_updated
    and message_body_absent
    and token_absent
    and device_is_physical
    and sender_marker_absent
    and (cold_start_or_tap_opened_app if --tap else true)
)
```

Only when all applicable terms hold does the report get `status: "PASS"` and exit `0`. Otherwise `status` is `"FAIL"` (or `"NOT_RUN"` when blocked before trigger), `delivery_verified` is `false`, static failure codes (`generic_notification_not_observed`, `message_body_leaked`, `token_or_target_leaked`, `sender_marker_leaked`, `tap_route_not_observed`) are added as applicable, and exit is non-zero.

### Report JSON fields and redaction guarantees

Report fields include: `schema_version` (`1`), `generated_at`, `mode`, `platform`, `status`, `delivery_verified`, `physical_device_verified`, `device` (`model`, `os_version`, `build_fingerprint`, `package_name`), `apk_sha256`, `server_origin` (public URL only), `server_version` (from config `Version`), `native_push_profile`, `generic_count_baseline`, `generic_count_after`, `canary_sha256`, `trigger_http_status`, `observed_focus`, `checks`, `failures`, and `preflight_status`/`config_present`/`tool_availability` in preflight.

Redaction, input-error, and failure-reporting rules:

- `failures` contains **static error codes only** (`missing_required_env`, `insecure_origin`, `invalid_timeout`, `device_props_unavailable`, `emulator_detected`, `package_not_installed`, `unsupported_server`, `post_trigger_failed`, `generic_notification_not_observed`, `message_body_leaked`, `token_or_target_leaked`, `sender_marker_leaked`, `tap_route_not_observed`, `invalid_input`, etc.) — never raw Python tracebacks, `ValueError` messages (which could echo a malformed URL/userinfo), HTTP response bodies, or exception strings.
- `main` catches unexpected `ValueError` at top level: overwrites the report with `status: "NOT_RUN"`, `delivery_verified: false`, static failure `["invalid_input"]`, and returns exit **2** cleanly with static stderr text (no traceback and no raw exception string). Combined with the pre-run `NOT_RUN` overwrite, a pre-populated `PASS` report is never left behind on errors.
- Before JSON serialization (and for CLI log output), secrets redacted include:
  - All non-empty env values whose key name matches `TOKEN|PASS|SECRET|KEY` **case-insensitively** (not restricted to `LITE_PUSH_` prefixes — catches keys like `MY_SERVICE_PASSWORD` or `GPG_KEY` too), with **no minimum length floor** on full-value replacement.
  - Explicit secret extras: `args.target_ref` and `LITE_PUSH_TARGET_REF` (full-value redaction).
  - For values of length `>= 16`, their **base64** (`b64encode`), URL-safe base64 (unpadded), URL-encoded (`urllib.parse.quote`), and `quote_plus` variants are also redacted in full.
  - Every **20-character sliding-window substring** of each of these full strings (including variants, length >= 20) is replaced with `<redacted>` (catches first-20-char prefixes and interior partial leaks). A placeholder sentinel prevents repeated redaction passes from mangling `<redacted>` itself.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Preflight passed (delivery still `NOT_RUN`) or Android real-provider `delivery_verified == true` (`status: "PASS"`) |
| 1 | Preflight failed, or Android real-provider run failed verification / emulator / package / server-capability / post gate |
| 2 | Usage/config refusal (`missing_required_env`, `insecure_origin` including malformed URL, `invalid_timeout`, invalid serial), unexpected `ValueError` caught safely (`NOT_RUN` written), iOS real-provider requested on non-macOS host, or report write error |
| 3 | iOS physical-device preflight verified on macOS, but automated physical APNs UI steps are not executed by this CLI — run the maintainer APNs runbook (`status: "NOT_RUN"`, `delivery_verified: false`) |

## Running Android physical acceptance

Prereqs: physical Android phone (USB debugging authorized; verify `adb -s <serial> get-state` prints `device` and `adb -s <serial> shell getprop ro.kernel.qemu` prints `0`), app `io.rustchat.lite.android` installed and logged in as test account A (real FCM token registered to A's user session), peer account B in a shared channel with A, deployed generic-only backend + push-proxy with real FCM credentials.

```bash
cd /path/to/rustchat
# Interactive env entry (does not echo secrets to terminal):
read -rsp "LITE_PUSH_TEST_TOKEN_A: " LITE_PUSH_TEST_TOKEN_A; export LITE_PUSH_TEST_TOKEN_A; echo
read -rsp "LITE_PUSH_SEND_TOKEN_B: " LITE_PUSH_SEND_TOKEN_B; export LITE_PUSH_SEND_TOKEN_B; echo
export LITE_PUSH_SERVER_ORIGIN="https://chat.maintainer.example"
export LITE_PUSH_CHANNEL_ID="<shared-channel-id>"

# 1. Preflight first (exit 0, delivery NOT_RUN):
python3 mobile/scripts/push_acceptance.py --preflight-only --platform android \
  --android-serial R58M... --report /tmp/lite-android-preflight.json

# 2. Background state run (leave app in background with shade closed on the phone):
python3 mobile/scripts/push_acceptance.py --run-real-provider --platform android \
  --android-serial R58M... --timeout-seconds 90 --poll-interval-seconds 3 --tap \
  --report /tmp/lite-android-real.json

unset LITE_PUSH_TEST_TOKEN_A LITE_PUSH_SEND_TOKEN_B
```

Android foreground / background / terminated matrix (#581): run the same command three times while manually setting the phone state right before triggering (script expands shade itself):

| App state on device | How maintainer prepares phone before running | Expected evidence |
|---|---|---|
| Foreground | Open `io.rustchat.lite.android` on Inbox/channel screen | Record `checks.generic_present` and whether OS banner appeared; verify no canary/sender leak if banner shown (`message_body_absent`, `token_absent`). Note: FCM `notification` vs `data` payload handling may keep foreground delivery in-app; document actual observed behavior, never mark NOT_RUN as PASS. |
| Background (warm process) | Press Home so launcher is focused | `delivery_verified == true` (already includes new-card delta over baseline, canary/target/token/sender absence, and `cold_start_or_tap_opened_app` when `--tap` used). |
| Process killed / swiped away | Swipe app card away from Recents (prefer swipe-away or `adb -s <serial> shell am kill io.rustchat.lite.android` over `am force-stop`) | Cold-start push arrival and `--tap` route into `io.rustchat.lite.android/.MainActivity`. Note: `adb shell am force-stop` intentionally suppresses FCM delivery on Android until manual launch (platform behavior) — do not use force-stop as the process-restart state unless explicitly testing force-stop suppression. |
| Token rotation (Android) | Log A out on device, log back in (or clear app data + log in to obtain a fresh FCM registration token) | New token registered; B post delivers to current device once with generic body; no stale-token leakage. |
| OS notifications disabled | Settings → Apps → RustChat Lite → Notifications off | No OS notification banner appears in shade (verify manually via screenshot or XML without expecting generic card; re-enable afterwards and re-verify PASS). |

## iOS real-provider APNs acceptance (#581)

Honest capability split of `push_acceptance.py`:

- On **any non-Darwin host** (`sys.platform != "darwin"`), `--run-real-provider --platform ios` exits **2** and prints the exact error `iOS real-provider acceptance requires a macOS host with Xcode and a physically connected device`. It writes the report (if `--report` is writable) with `delivery_verified: false`, `status: "NOT_RUN"`, `physical_device_verified: false`, `failures: ["ios_host_unsupported"]`.
- On **macOS**, `--run-real-provider --platform ios --ios-udid <UDID>` runs `xcrun xctrace list devices`, parses sections (`== Devices ==` vs `== Simulators ==`), excludes the host Mac line (no OS-version parenthesis group or non-device UDID length) and simulator UUID entries, and requires the explicit `--ios-udid` (or `LITE_PUSH_IOS_UDID`) to match a physical device entry. It also checks HTTPS origin and `NativePushProfile == "true"` when a server origin is configured. It then **stops with exit 3** and writes `physical_device_verified: true`, `delivery_verified: false`, `status: "NOT_RUN"`, `failures: ["ios_manual_runbook_required"]` — it never claims iOS physical delivery because full physical iOS UI automation is executed by the macOS XCUITest harness below.
- Parser unit tests cover physical iPhone lines, simulator lines, and host-Mac lines from `xctrace` output, and report/redaction logic is shared and tested.

### Physical APNs prerequisites and `aps-environment` matrix

A physical iPhone signed for production device build (`CODE_SIGNING_ALLOWED=YES`, valid `Apple Distribution` or `Apple Development` identity and provisioning profile — never simulator entitlements on device):

1. Build RustChat Lite for `iphoneos` with Rust XCFramework built (`mobile/scripts/build-ios-xcframework.sh`), overriding signing flags on `xcodebuild`:
   ```bash
   xcodebuild -project mobile/ios/RustChatLite.xcodeproj -scheme RustChatLite \
     -sdk iphoneos -destination 'generic/platform=iOS' -configuration Release \
     CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY="Apple Distribution" \
     DEVELOPMENT_TEAM="<TEAM_ID>" PROVISIONING_PROFILE_SPECIFIER="<PROFILE_NAME>" \
     CODE_SIGN_ENTITLEMENTS="<path-to-signed-entitlements.plist>" build
   ```
   Verify entitlements on the built `.app` before installing:
   `codesign -d --entitlements :- <path-to-built>/RustChatLite.app`
2. **`aps-environment` and APNs endpoint must match**:

   | Build / provisioning type | Required entitlement in `codesign` output | push-proxy APNs environment & host | Mismatch symptom |
   |---|---|---|---|
   | Development-signed debug/dev build | `"aps-environment" => "development"` | APNs sandbox / development (`api.sandbox.push.apple.com:443` HTTP/2 host per push-proxy config) | `BadDeviceToken` or push delivered to wrong APNs environment; token rejected |
   | Release / Ad Hoc / TestFlight / App Store distribution profile | `"aps-environment" => "production"` | APNs production (`api.push.apple.com:443`) | Push silently fails or `BadDeviceToken` if proxy still points at sandbox |

   Record the observed `aps-environment` value and push-proxy environment setting (non-secret config booleans/hostnames only) in the acceptance evidence manifest. APNs `.p8` private key, key ID, and team ID belong **only** in push-proxy's protected secret configuration — never in `mobile/`, never on the test client script, never uploaded.

3. Maintainer XCUITest execution on macOS (requires a Mac with Xcode + physical iPhone connected and trusted, app signed with `CODE_SIGNING_ALLOWED=YES`):
   - Run the existing or maintainer-authored UI test bundle on the physical device (`xcodebuild test -project ... -scheme ... -destination 'platform=iOS,id=<PHYSICAL_UDID>' CODE_SIGNING_ALLOWED=YES`), or use `xcrun xctrace record --device <PHYSICAL_UDID>` / screen recording for manual steps. Never use `simctl` or an iOS Simulator destination for #581 evidence.
   - XCUITest observes notifications on SpringBoard via `XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts` / notification list elements and their `.label` / `.value` strings (not raw internal payload dictionaries). For automation on a Mac, wrap each observed step into the same report JSON structure (`schema_version: 1`, `platform: "ios"`, `physical_device_verified: true` only after `xctrace` physical gate, `checks` booleans from observed elements, `delivery_verified` computed by the same conjunction `generic_new_or_updated && message_body_absent && token_absent && device_is_physical && sender_marker_absent` (plus `cold_start_or_tap_opened_app` whenever a tap/routing check is part of the pass criteria)), and run all strings through `push_acceptance.redact_data` with `collect_secrets(os.environ)` before saving.

### Step-by-step physical APNs checklist (maps to #581 ACs)

Use two real server accounts: A (owns the physical device; account ID recorded from authenticated `/users/me` on server, non-secret test account ID only) and B (peer posting canaries in a shared channel). Canary per attempt: `lite-push-canary-<hex>`. For every row, expected card checks are: generic body `"New RustChat activity"` present, canary absent, sender display name / `LITE_PUSH_EXPECT_ABSENT_SENDER` marker absent from card, and opaque `target_ref` absent from visible label/value text.

| # | Scenario | Exact steps | Expected observable & pass evidence | #581 AC |
|---|---|---|---|---|
| 1 | Foreground app | On physical iPhone open app on Inbox as A. Post canary via `POST <https-origin>/api/v4/posts` with B token. | Record whether an OS banner appears while foregrounded and whether an in-app generic notice appears; if any OS card shows, assert generic body present and canary/sender/`target_ref` absent. Never claim banner delivery if none appeared — record `status: "NOT_RUN"` for the banner check and `PASS` only for observed checks. | foreground |
| 2 | Background app | Press Home on physical device so SpringBoard is foreground. Trigger B post. | Within timeout a system notification card with generic body `"New RustChat activity"` appears on lock/home/notification center; `canary_absent: true`, `generic_body_present: true`, sender marker and `target_ref` absent. Store XCUITest screenshot/`.xcresult` attachment reference + SHA-256 hash. | background delivery + generic-only privacy |
| 3 | Terminated app (cold start from push) | Terminate app process (`XCUIApplication().terminate()` or app switcher swipe-up — not device power off). Trigger B post. | Notification arrives from FCM/APNs while app is not running (`generic_present`, `message_body_absent`, `token_absent` true). Tap card via SpringBoard element -> app cold-starts. | terminated / cold start |
| 4 | Cold start and notification tap routing | With app cold (terminated before trigger), tap the generic notification card. | App activates to foreground and resolves target after auth (or lands on Inbox when target resolution denies/absent). Record non-secret foreground bundle/activity state and route name (`Inbox`, `Channel`, etc.), never raw message body. For #581 tap-routing AC require route evidence captured in XCUITest (or app route marker screen) alongside delivery booleans. | cold start / tap target routing |
| 5 | APNs device token rotation | On the same physical device: log A out and back in, and/or delete and reinstall the app with the same bundle ID and log A in again (reinstall rotates APNs token on real hardware without debug hooks). Confirm `PUT`/`POST /api/v4/users/sessions/device` registered the new token row on server (check via server DB query `SELECT device_id, length(token) FROM user_devices` — never select full token into public logs). Trigger B post. | Push arrives at the device using the new registration; no duplicate stale preview notification; if proxy sends to revoked old token, APNs `410`/`BadDeviceToken` is handled cleanly by push-proxy without crash or leak. Record new registration row count and delivery result booleans. | token rotation |
| 6 | OS notifications disabled | iOS Settings → Notifications → RustChat Lite → disable Allow Notifications. Trigger B post and poll SpringBoard notification list for timeout. | **No OS notification banner appears** (`generic_notification_observed == false`, expected suppression — record `checks.os_notifications_disabled_suppressed: true` and `delivery_verified: false` because a banner was intentionally not delivered; never mark suppressed delivery as PASS and never treat expected suppression as a server bug). Re-enable OS notifications and re-run row 2 to confirm recovery. If testing server `device_notification_disabled` flag, toggle in-app setting and verify server respects it without leaking preview bodies. | disabled OS notifications |
| 7 | Revoked access before tap | B posts canary to a **private** channel while A is a member and notification arrives. Before A taps, remove A from channel (or revoke A's membership via maintainer API). A taps notification. | App performs authenticated resolution against `<origin>` (never trusts payload body) -> server returns 403/404 -> app falls back to Inbox; no cached canary text is rendered. Record HTTP status observed by XCUITest network monitor (`URLProtocol` / test server trace on Mac, not public proxy logs with tokens) and `fallback_to_inbox: true`. | revoked access |
| 8 | Deleted post target | B posts canary to shared channel; notification arrives. B (or maintainer) deletes that post via `DELETE <origin>/api/v4/posts/<post_id>` before A taps. A taps notification. | Authenticated fetch returns 404 -> Inbox fallback; canary body absent on screen; `fallback_to_inbox: true`. | deleted post |
| 9 | Old / expired target | Expired target case: (a) where the client gate receives target metadata with `expires_at_ms` (`mobile/core` `evaluate_push_target` contract from #580 prep: `expires_at_ms <= now_ms` returns `InboxFallback(Expired)`), stage an expired opaque target on the macOS test client harness and tap; or (b) verify server-side stale/expired post target returns 4xx and falls back to Inbox. | No unauthorized content shown; `fallback_to_inbox: true` with reason `Expired` (local gate) or HTTP 404/410 recorded by client harness (server resolution). | expired/old target |
| 10 | Account switch after notification | A logged in; notification for A's channel arrives and stays in shade. Log A out on device, log account C in. Tap A's old notification from shade. Separately, while C is active, have B post in a channel only A belongs to. | Tapping old notification under C's session checks `AccountMismatch` (or fails server auth resolution) and lands on Inbox; never renders A's channel/message content. No push for A-only channel is delivered to C's active account session. Record `fallback_to_inbox` and account context booleans. | account switch / wrong account |
| 11 | Wrong account / wrong server target pre-gate | On macOS XCUITest client harness (with URLProtocol/HTTP observer enabled) pass opaque target metadata with `target_account_id != active_account_id` and separately `target_server_origin != expected_server_origin`, plus a real server origin A session while configured app origin differs. | Local `evaluate_push_target` returns `AccountMismatch` / `ServerMismatch` -> `InboxFallback`; `ResolveAfterAuth` never fires cross-origin. Verify via HTTP observer that **no** request carrying A's `Authorization` bearer token was sent to a different origin. | wrong account / wrong server |
| 12 | Malformed target fallback | In macOS client harness feed target strings: empty `""`, `>128` bytes, containing `:` or control characters or non-ASCII (`target_server_origin` spoof strings like `"https://evil.example:..."`). | Local pre-gate returns `InboxFallback` (`Empty`, `TooLong`, `Malformed`), performs **zero** network fetch for the target, and renders Inbox. | malformed target fallback |

### Evidence hygiene and reproducibility on macOS

- Export test attachments from `.xcresult` (`xcrun xcresulttool export object ...` or Xcode GUI export) into a maintainer-owned evidence directory **outside** the repository (e.g. `$RUNNER_TEMP/push-evidence/` locally or protected maintainer artifact storage). Do not commit screenshots or `.xcresult` bundles to git.
- Compute SHA-256 checksums of exported evidence with `python3 mobile/scripts/release_supply_chain.py hashes --output <evidence-dir>/sha256sums.txt --artifacts <evidence-dir>/<files...>` (image/JSON files are fine; `.pem`/`.p8`/`.key` files and `secrets/` paths are refused by design).
- Device Console / `log stream` output for push troubleshooting can contain notification service payloads or device tokens on misconfigured devices: never attach raw unfiltered system logs to public issues. Filter or redact with `push_acceptance.redact_text` using the real token values before saving any log excerpt.

## What is verified here vs what needs maintainer execution

Verified in this repo on Linux without production credentials or physical devices:

- All Python unit tests (`PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s mobile/scripts -p 'test_*.py'`), including real two-server loopback `http.server` redirect tests proving 301/302/307/308 GET and POST never forward `Authorization` to a redirect target, `https` → `http` direct redirect-handler refusal, env proxy bypass test, mocked `adb`/`xcrun` tests for baseline-new-card delta, sender marker and `--tap` focus enforcement, stale-PASS report overwrite, `inf`/`nan` timeout refusal and malformed IPv6 URL clean exit 2, empty/failing `getprop` rejection, `vbox`/`redroid`/`genymotion` emulator markers, short/broad-env/base64/URL-encoded/`target_ref` redaction, `uiautomator` bounds parsing, iOS non-Darwin exit 2, and CLI token flag refusal.
- Real `adb version` preflight execution on this host (`/opt/android-sdk/platform-tools/adb`), exit 0 with `preflight_status: "PASS"` and `status: "NOT_RUN"`.

Requires maintainer-controlled execution (not claimed by this PR):

- Physical Android FCM acceptance with real deployed generic-only backend/push-proxy + FCM credentials + physical phone + real account tokens.
- Physical iOS APNs acceptance on a macOS host with Xcode + physical iPhone + matching `aps-environment`/APNs environment + maintainer XCUITest or manual runbook execution above. No iOS delivery has been executed or claimed here.
