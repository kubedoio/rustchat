# RustChat Lite Resource Benchmark Protocol

**Status:** Proposed (2026-12-16) — applies to #574 prototype and later gates
**Related:** [ADR-011](../../adr/ADR-011-rustchat-lite-native-client.md),
[compatibility baseline](./compatibility-baseline.md),
[threat model](./threat-model-masvs.md)
**Baseline:** `fa17c4b5` (2026-12-16)

Budgets in ADR-011 are provisional until measured in the #574 dual-platform
prototype. Record the exact commit, build toolchain versions, device/OS, build
configuration, raw outputs and commands as evidence; unrun measurements are not
passes. Do not commit credentials, device tokens or personal data.

## Reference device matrix

| Role | Device | OS / ABI | Notes |
|---|---|---|---|
| Android budget reference | Google Pixel 6a | Android 14 (API 34), `arm64-v8a` | Required for budget pass/fail |
| Android minimum-OS reference | Google Pixel 4a | Android 10 (API 29), `arm64-v8a` | Minimum-OS qualification/smoke requirement; not a budget device unless maintainers broaden gates |
| Android secondary | Google Pixel 8 | Android 15 (API 35), `arm64-v8a` | Regression/delta evidence |
| iOS budget reference | Apple iPhone SE (3rd generation) | iOS 17, arm64 | Required for budget pass/fail |
| iOS minimum-OS reference | Apple iPhone 8 | iOS 16, arm64 | Minimum-OS qualification/smoke requirement; not a budget device unless maintainers broaden gates |
| iOS secondary | Apple iPhone 15 | iOS 18, arm64 | Regression/delta evidence |
| CI/smoke only | Android emulator API 34 (arm64 image) / iPhone SE 3 simulator | matching SDKs | Not a substitute for real-device size/memory/startup evidence |

Proposed supported release matrix: Android 10+ (API 29+) `arm64-v8a`, iOS 16+
arm64 phones. Budget gates use the listed budget reference devices; minimum-OS
behavior is a separate qualification requirement/risk until a budget device runs
that OS. Maintainers confirm exact devices before #574 begins.

## Budgets and measurement definitions

| Budget | Definition | Pass threshold |
|---|---|---|
| Android compressed per-device download | APK set delivered to Pixel 6a via `bundletool` device spec (compressed download size) | ≤ 10 MB |
| iOS thinned download | App Store/TestFlight thinned install size for declared device (record IPA size separately; do not equate IPA with thinned size) | ≤ 15 MB |
| Active messaging memory | After login → channel open → 100 messages/render idle: Android total PSS from `dumpsys meminfo`; iOS physical footprint from Instruments/xctrace | ≤ 100 MB |
| p95 cold start | Force-stopped/terminated launch from app-emitted `LITE_COLD_START_BEGIN` (process/Application start) to `LITE_FIRST_INTERACTIVE` (first interactive frame after auth/bootstrap; login screen when signed out), 20 launches, same recorded auth state per run, discard nothing, compute p95; `am start -W` `TotalTime` is only a cross-check, not the pass metric | ≤ 1.5 s |
| Periodic background polling | App-initiated HTTP/WS/timer work while foregrounded idle or after backgrounding for 30 min with no user action; exclude OS push delivery handled outside app | Zero periodic polling |

If a device tool/capability is unavailable, report the gap explicitly; do not
substitute simulator numbers for real-device budget passes. Compare platform
HTTPS/WSS adapters vs minimal Rust transport in #574 for binary-size delta,
memory, TLS/enterprise-CA behavior, cancellation and lifecycle correctness.

## Repeatable measurement commands (#574)

Prefix commands with recorded `git rev-parse HEAD`, OS/tool versions and build
variant. Use disposable test credentials only.

### Android (release build, Pixel 6a connected via adb)

```bash
./gradlew :app:assembleRelease
bundletool build-apks --bundle=app/build/outputs/bundle/release/app-release.aab \
  --output=build/lite.apks --mode=default
# Create a Pixel 6a device spec (or capture from `adb shell getprop`), then:
bundletool get-size total --apks=build/lite.apks --device-spec=pixel6a.json
bundletool install-apks --apks=build/lite.apks --device-id=<serial>
adb shell dumpsys package <pkg> | grep -E 'versionName|firstInstallTime'
# Memory after scripted login/channel/100-message idle:
adb shell dumpsys meminfo <pkg> | grep -E 'TOTAL PSS|TOTAL RSS'
# Cold start (repeat 20x). Preserve the seeded signed-in secure-storage state
# across force-stops; do not clear app data between runs. Record auth state
# per run; run signed-out baseline once with cleared app data for login-screen
# timing. App emits LITE_COLD_START_BEGIN and LITE_FIRST_INTERACTIVE markers:
adb logcat -c
adb shell am force-stop <pkg>
adb shell am start -W -n <pkg>/.MainActivity
adb logcat -d -s <LITE_TAG>:I > /tmp/cold-start-$i.log  # repeat i=1..20
# Idle/background polling/network/battery check (30 min, no interaction):
adb shell dumpsys batterystats --reset
adb shell dumpsys netstats detail > /tmp/net-before.txt
adb shell dumpsys jobscheduler | grep <pkg>
adb shell dumpsys alarm | grep <pkg>
# background/wait 30 min, then compare:
adb shell dumpsys netstats detail > /tmp/net-after.txt
adb shell dumpsys batterystats --charged <pkg> | head -80
adb logcat -d | grep -iE '<pkg>|websocket|http' > /tmp/idle-log.txt
```

Compute each run's `LITE_FIRST_INTERACTIVE - LITE_COLD_START_BEGIN` from the 20
marker logs and take p95 (keep raw logs and `am start -W` TotalTime as a
cross-check; markers are required for an interactive-frame pass); verify zero
app-initiated requests in idle logs/netstats and no periodic
JobScheduler/AlarmManager entries. If using a local proxy/tcpdump, record the
capture window and filter out OS/APNs traffic.

### iOS (release archive, iPhone SE 3 connected via Xcode/devicectl)

```bash
xcodebuild -scheme RustChatLite -configuration Release \
  -destination 'generic/platform=iOS' \
  -archivePath build/RustChatLite.xcarchive archive
xcodebuild -exportArchive -archivePath build/RustChatLite.xcarchive \
  -exportPath build/ipa -exportOptionsPlist ExportOptions.plist
stat -f '%z bytes %N' build/ipa/*.ipa
# Record App Store Connect/TestFlight thinned size when available; otherwise
# report IPA size + installed .app size and mark thinned size unmeasured.
xcrun devicectl device install app --device <UDID> build/RustChatLite.app
# Memory/physical footprint and App Launch timing (Instruments/xctrace):
xcrun xctrace record --template 'App Launch' --device <UDID> \
  --launch <bundle-id> --output build/launch.trace
xcrun xctrace record --template 'Activity Monitor' --device <UDID> \
  --launch <bundle-id> --output build/memory.trace
# Network/energy during 30 min background/idle:
xcrun xctrace record --template 'Network' --device <UDID> \
  --attach <bundle-id> --output build/idle-network.trace
xcrun xctrace record --template 'Energy Log' --device <UDID> \
  --attach <bundle-id> --time-limit 30m --output build/idle-energy.trace
```

Repeat launch 20 times on device, export timings from `launch.trace`, compute
p95. Confirm no `BGAppRefreshTask`/`BGProcessingTask` registration, no periodic
timers, and no app-initiated network during the background window; push receipt
handled by the OS is not an app poll. Report memory as physical footprint under
the scripted workspace state.

## Exception and budget-change process

If a measurement exceeds a budget, do not silently relax it or claim pass:

1. Re-run on the named reference device with recorded commands/raw artifacts;
   check configuration errors first.
2. If still over budget, file an exception ADR (Status Proposed) naming the
   budget, measured value, device/build/commit, delta, cause and mitigation.
3. Maintainer review must approve the exception or a budget change; until then
   the affected phase gate remains open. Record accepted changes in ADR-011
   (or its successor) and later update this protocol.
4. Include measured deltas for dependency/build changes in #574–#583 evidence;
   re-measure affected budgets when adding dependencies or native SDKs.

## Evidence checklist

- Commit SHA, build commands, toolchain/SDK/Gradle/Xcode/Cargo/UniFFI versions.
- Device model/OS/ABI/UDID class (no secrets), release configuration and build flags.
- Raw size/memory/startup/idle network/battery outputs and p95 calculation.
- Transport adapter comparison results and FFI/lifecycle findings from #574.
- Explicit list of unmeasured items and why; prototype evidence is not a
  production release or security approval.
