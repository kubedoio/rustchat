#!/usr/bin/env python3
"""Pure-stdlib Android instrumentation and iOS xcodebuild runners/parsers for live acceptance."""
from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

APP_PKG = "io.rustchat.lite.android"
TEST_PKG = "io.rustchat.lite.android.test"
ANDROID_RUNNER = "androidx.test.runner.AndroidJUnitRunner"
IOS_TEST_CLASS = "RustChatLiteTests.LiveBackendJourneyTests"

AUTH_ONLINE_METHODS = [
    "livePasswordLoginRestoreOnlineLogoutAndRevokesOnServer",
    "liveLogoutAllRevokesBothSessionsAndPreservesOtherAccount",
]
AUTH_PHASE1 = "offlineLogoutPhase1Login"
AUTH_PHASE2 = "offlineLogoutPhase2OfflineAndRecovery"
AUTH_PHASE3 = "offlineLogoutPhase3OnlineRecoveryWorks"
MESSAGING_METHODS = [
    "liveChannelDmNavigationPaginationAndUnread",
    "liveSendEditDeleteDmAndCrossUserVisibility",
    "liveAmbiguousRetryAndRealFailureRetryNoDuplicate",
]
WS_METHODS = [
    "livePeerPostedEditDeleteEventsArriveAndDedup",
    "liveReconnectReplayDedupAndOrdering",
    "liveRevocationDuringActiveWssStopsWithoutReconnectLoop",
]
WS_RESTART_METHOD = "liveServerRestartRecovery"
APP_STATE_LIVE_METHODS = [
    "liveAppStateFullJourney",
    "liveRemoteRevocationReturnsToLoginAndClearsCaches",
]
ADVANCED_METHODS = [
    "passwordChangeRevokesAllUserASessionsKeepsUserBAndRestores",
    "expiredSessionRejectedAndOtherAccountIsolated",
    "realReplayWindowExhaustionResyncReconnectAndSnapshotConvergence",
]
ADV_579_METHODS = [
    "liveThreadReplyPaginationFollowMarkReadAndUnfollow",
    "liveTeamSearchPagingAndPrivateContentAndAccessExclusion",
    "liveReactionsCrossUserAllCuratedNamesAndPinByOtherMember",
    "liveStatusPushAndProfileNotifyPropsRestore",
    "liveFilesUploadAttachMetadataInfoDownloadPreviewAndOutsiderForbidden",
    "liveInFlightUploadCancelAndAccountSwitchAndLogoutPurgeTempAndState",
]
SMOKE_LIVE_METHODS = [
    "smokeClientConfigOldFormatReturns200",
    "smokeUsersMeParsesThroughRustFfi",
    "smokeWebSocketHeaderAuthReceivesHello",
]
IOS_METHODS = [
    "test01PasswordLoginRestoreLogoutAllWrongPasswordAndOfflineRecovery",
    "test02PkceNegativeAndRealOidcFormExchangeOnSimulator",
    "test03FullMessagingJourneyBidirectionalPaginationInterruptionRestartAndRestore",
    "test04RemoteRevocationDuringActiveUseReturnsToLoginAndClearsData",
    "test05PasswordChangeExpirationAndSessionIsolationOnLiveBackend",
]
IOS_ADVANCED_METHODS = [
    "test01AdvancedMessagingFullJourneyOnLiveBackend",
    "test02UnauthorizedIsolationAndTeamScopeOnLiveBackend",
]
IOS_JOURNEY_TARGETS = [
    "RustChatLiteTests/LiveBackendJourneyTests",
    "RustChatLiteTests/LiveAdvancedJourneyTests",
]
IOS_XCUITEST_TARGET = "RustChatLiteUITests"


def cls_name(short: str) -> str:
    return short if "." in short else f"{APP_PKG}.{short}"


def method_filter(short_class: str, methods: list[str]) -> str:
    name = cls_name(short_class)
    return ",".join(f"{name}#{m}" for m in methods)


def android_expected_batches(include_smoke: bool = False) -> list[tuple[str, list[tuple[str, str]]]]:
    """Ordered batches (id, expected (class, method) pairs). Offline phase is expanded by run_android."""
    batches: list[tuple[str, list[tuple[str, str]]]] = [
        ("auth-online", [(cls_name("LiveAuthBackendTest"), m) for m in AUTH_ONLINE_METHODS]),
        ("auth-phase1", [(cls_name("LiveAuthBackendTest"), AUTH_PHASE1)]),
        ("auth-phase2-offline", [(cls_name("LiveAuthBackendTest"), AUTH_PHASE2)]),
        ("auth-phase3-recovery", [(cls_name("LiveAuthBackendTest"), AUTH_PHASE3)]),
        ("messaging", [(cls_name("LiveMessagingBackendTest"), m) for m in MESSAGING_METHODS]),
        ("ws-core", [(cls_name("LiveWsSyncBackendTest"), m) for m in WS_METHODS]),
        ("ws-restart", [(cls_name("LiveWsSyncBackendTest"), WS_RESTART_METHOD)]),
        ("app-state-live", [(cls_name("LiteAppStateTest"), m) for m in APP_STATE_LIVE_METHODS]),
        ("advanced", [(cls_name("LiveAdvancedSessionReplayBackendTest"), m) for m in ADVANCED_METHODS]),
        ("advanced-579", [(cls_name("LiveAdvancedMessagingBackendTest"), m) for m in ADV_579_METHODS]),
    ]
    if include_smoke:
        batches.append(("smoke", [(cls_name("BackendTransportSmokeTest"), m) for m in SMOKE_LIVE_METHODS]))
    return batches


def map_emulator_url(url: str) -> str:
    return re.sub(r"^(https?://)(127\.0\.0\.1|localhost)(:\d+)?", lambda m: f"{m.group(1)}10.0.2.2{m.group(3) or ''}", url, count=1)


def build_android_env_map(fixtures: dict, android_base_url: str, android_control_url: str, control_cap: str,
                          smoke_token: str | None = None, include_smoke: bool = False) -> dict[str, str]:
    ua, ub = fixtures["user_a"], fixtures["user_b"]
    env = {
        "LITE_LIVE_BASE_URL": android_base_url,
        "LITE_LIVE_USER_A": ua["username"],
        "LITE_LIVE_PASS_A": ua["password"],
        "LITE_LIVE_USER_B": ub["username"],
        "LITE_LIVE_PASS_B": ub["password"],
        "LITE_LIVE_CHANNEL_ID": fixtures["public_channel_id"],
        "LITE_PUBLIC_CHANNEL_ID": fixtures["public_channel_id"],
        "LITE_PRIVATE_CHANNEL_ID": fixtures["private_channel_id"],
        "LITE_DM_CHANNEL_ID": fixtures["dm_channel_id"],
        "LITE_TEAM_ID": fixtures["team_id"],
        "LITE_LIVE_USER_A_ID": ua["id"],
        "LITE_LIVE_USER_B_ID": ub["id"],
        "LITE_LIVE_CONTROL_URL": android_control_url,
        "LITE_LIVE_CONTROL_CAP": control_cap,
    }
    if include_smoke and smoke_token:
        env["LITE_SMOKE_BASE_URL"] = android_base_url
        env["LITE_SMOKE_TOKEN"] = smoke_token
    return env


def build_am_instrument_args(class_filter: str, env_map: dict[str, str]) -> list[str]:
    args = ["shell", "am", "instrument", "-w", "-r"]
    for k, v in sorted(env_map.items()):
        args.extend(["-e", k, str(v)])
    args.extend(["-e", "class", class_filter, f"{TEST_PKG}/{ANDROID_RUNNER}"])
    return args


def build_adb_argv(adb: str, shell_args: list[str]) -> list[str]:
    if not shell_args or shell_args[0] != "shell":
        return [adb] + [str(a) for a in shell_args]
    return [adb, "shell"] + [shlex.quote(str(a)) for a in shell_args[1:]]


def format_redacted_command(argv: list[str], secrets: list[str] | None = None, extra_patterns: list | None = None) -> str:
    from live_acceptance import scrub
    sensitive = re.compile(r"PASS|TOKEN|CAP|SECRET|PASSWORD", re.I)
    out: list[str] = []
    i = 0
    while i < len(argv):
        a = argv[i]
        out.append(a)
        if a == "-e" and i + 2 < len(argv):
            key = argv[i + 1]
            out.append(key)
            out.append("<redacted>" if sensitive.search(key) else argv[i + 2])
            i += 3
            continue
        i += 1
    text = " ".join(shlex.quote(x) for x in out)
    return scrub(text, secrets or [], extra_patterns or [])


_STATUS_LINE = re.compile(r"^INSTRUMENTATION_STATUS:\s*([^=\s:]+)\s*(?:=|:)\s?(.*)$")
_CODE_LINE = re.compile(r"^INSTRUMENTATION_STATUS_CODE:\s*(-?\d+)\s*$")


def parse_instrumentation_raw(text: str) -> dict:
    """Parse `am instrument -r` per-test records into {(class, method): {status, detail}}."""
    tests: dict[tuple[str, str], dict] = {}
    cur: dict[str, str] = {}
    inst_code = None
    started: set[tuple[str, str]] = set()
    for raw_line in text.splitlines():
        line = raw_line.rstrip("\r")
        m = _STATUS_LINE.match(line)
        if m:
            k, v = m.group(1), m.group(2)
            cur[k] = v
            continue
        c = _CODE_LINE.match(line)
        if c:
            code = int(c.group(1))
            cls, meth = cur.get("class"), cur.get("test")
            if cls and meth:
                key = (cls, meth)
                detail = (cur.get("stack") or cur.get("stream") or "")[:600]
                if code == 1:
                    started.add(key)
                elif code == -3:
                    if tests.get(key, {}).get("status") != "fail":
                        tests[key] = {"status": "skip", "detail": "assumption failure / skipped"}
                elif code in (-1, -2):
                    tests[key] = {"status": "fail", "detail": detail}
                elif code == 0:
                    if tests.get(key, {}).get("status") not in ("fail", "skip"):
                        tests[key] = {"status": "pass", "detail": ""}
            cur = {}
            continue
        if line.startswith("INSTRUMENTATION_CODE:"):
            try:
                inst_code = int(line.split(":", 1)[1].strip())
            except ValueError:
                pass
    return {"tests": tests, "started_count": len(started), "instrumentation_code": inst_code}


def summarize_tests(found: dict[tuple[str, str], dict], expected: list[tuple[str, str]], secrets: list[str] | None = None,
                    extra_patterns: list | None = None) -> dict:
    from live_acceptance import scrub
    items = []
    seen: set[tuple[str, str]] = set()
    counts = {"pass": 0, "fail": 0, "skip": 0}
    for cls, meth in expected:
        key = (cls, meth)
        seen.add(key)
        rec = found.get(key)
        if rec is None:
            status, detail = "fail", "unrun or missing instrumentation result"
        else:
            status, detail = rec["status"], rec.get("detail", "")
        counts[status] += 1
        items.append({"class": cls, "method": meth, "status": status,
                      "detail": scrub(detail, secrets or [], extra_patterns or [])[:600] if status != "pass" else ""})
    for key, rec in sorted(found.items()):
        if key not in seen:
            status = rec["status"]
            counts[status] += 1
            items.append({"class": key[0], "method": key[1], "status": status,
                          "detail": scrub(rec.get("detail", ""), secrets or [], extra_patterns or [])[:600]})
    ok = counts["fail"] == 0 and counts["skip"] == 0
    return {**counts, "status": "pass" if ok else ("skip" if counts["fail"] == 0 and counts["skip"] > 0 else "fail"),
            "tests": items, "ok": ok}


def collect_android_secrets(fixtures: dict, control_cap: str, smoke_token: str | None = None) -> list[str]:
    vals = [control_cap, fixtures["user_a"]["password"], fixtures["user_b"]["password"],
            fixtures.get("admin_password", "")]
    if smoke_token:
        vals.append(smoke_token)
    for u in (fixtures["user_a"], fixtures["user_b"]):
        if u.get("token"):
            vals.append(u["token"])
    return [v for v in vals if v]


def _run_adb(adb: str, shell_args: list[str], timeout: float, secrets: list[str], patterns: list) -> tuple[int, str]:
    from live_acceptance import scrub
    argv = build_adb_argv(adb, shell_args)
    try:
        p = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
        text = (p.stdout or "") + "\n" + (p.stderr or "")
        return p.returncode, scrub(text, secrets, patterns)
    except subprocess.TimeoutExpired as e:
        raw = (e.stdout or b"").decode("utf-8", "replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        return -9, scrub(raw + "\n<timeout expired>", secrets, patterns)


def run_android(fixtures: dict, backend_base_url: str, control_url: str, control_cap: str, manager,
               adb: str = "adb", android_base_url: str | None = None, android_control_url: str | None = None,
               include_smoke: bool = False, output_dir: str | None = None, install_apks: bool = True,
               apk_dir: str | None = None, extra_secrets: list[str] | None = None, patterns: list | None = None) -> dict:
    from live_acceptance import JWT_RE, login_token
    patterns = list(patterns or []) + [JWT_RE]
    android_base = (android_base_url or map_emulator_url(backend_base_url)).rstrip("/")
    android_ctrl = android_control_url or map_emulator_url(control_url)
    if install_apks:
        root = Path(apk_dir) if apk_dir else Path(__file__).resolve().parents[1] / "android" / "app" / "build" / "outputs" / "apk"
        candidates = [root / "debug" / "app-debug.apk", root / "androidTest" / "debug" / "app-debug-androidTest.apk"]
        for apk in candidates:
            if not apk.is_file():
                return {"status": "fail", "ok": False, "pass": 0, "fail": 1, "skip": 0,
                        "tests": [{"class": "runner", "method": "installApks", "status": "fail",
                                   "detail": f"missing APK {apk.name}; build assembleDebug assembleDebugAndroidTest or pass --no-install-apks"}]}
        for apk in candidates:
            p = subprocess.run([adb, "install", "-r", str(apk)], capture_output=True, text=True, timeout=180)
            if p.returncode != 0:
                return {"status": "fail", "ok": False, "pass": 0, "fail": 1, "skip": 0,
                        "tests": [{"class": "runner", "method": f"install:{apk.name}", "status": "fail", "detail": "adb install failed"}]}

    # Smoke token is minted lazily right before the smoke batch: earlier live suites
    # (e.g. password change) revoke all user A sessions.
    env_map = build_android_env_map(fixtures, android_base, android_ctrl, control_cap, None, False)
    secrets = collect_android_secrets(fixtures, control_cap, None) + list(extra_secrets or [])
    found: dict[tuple[str, str], dict] = {}
    start_failed = False
    expected_all: list[tuple[str, str]] = [pair for _, pairs in android_expected_batches(include_smoke) for pair in pairs]
    logs: list[str] = []
    out_path = Path(output_dir) if output_dir else None
    if out_path:
        out_path.mkdir(parents=True, exist_ok=True)

    def run_batch(batch_id: str, cls_short: str, methods: list[str], timeout_s: float = 300.0,
                  env_override: dict[str, str] | None = None) -> None:
        filt = method_filter(cls_short, methods)
        args = build_am_instrument_args(filt, env_override if env_override is not None else env_map)
        code, text = _run_adb(adb, args, timeout_s, secrets, patterns)
        parsed = parse_instrumentation_raw(text)
        for k, v in parsed["tests"].items():
            prev = found.get(k)
            if prev and prev["status"] == "fail" and v["status"] == "pass":
                continue
            found[k] = v
        logs.append(f"=== batch {batch_id} rc={code} ===\n{text}")

    for batch_id, _ in android_expected_batches(include_smoke):
        if batch_id == "auth-online":
            run_batch(batch_id, "LiveAuthBackendTest", AUTH_ONLINE_METHODS)
        elif batch_id == "auth-phase1":
            run_batch(batch_id, "LiveAuthBackendTest", [AUTH_PHASE1])
        elif batch_id == "auth-phase2-offline":
            from live_acceptance import scrub
            offline_key = (cls_name("LiveAuthBackendTest"), AUTH_PHASE2)
            stop_unavailable = False
            try:
                manager.stop()
            except Exception as e:
                stop_unavailable = True
                logs.append(f"=== batch {batch_id} offline stop unavailable ({type(e).__name__}); tests skipped ===")
                found[offline_key] = {
                    "status": "fail",
                    "detail": scrub("backend_stop_unavailable: backend stop failed; offline test not run", secrets, patterns),
                }
            try:
                if not stop_unavailable:
                    run_batch(batch_id, "LiveAuthBackendTest", [AUTH_PHASE2], timeout_s=180)
            finally:
                try:
                    manager.start()
                    expected_ok = manager.wait_healthy(90)
                except Exception as e:
                    expected_ok = False
                    start_failed = True
                    logs.append(f"=== backend start after offline phase failed: {type(e).__name__} ===")
                else:
                    start_failed = not expected_ok
                logs.append(f"=== backend restarted after offline phase: healthy={expected_ok} start_failed={start_failed} ===")
        elif batch_id == "auth-phase3-recovery":
            run_batch(batch_id, "LiveAuthBackendTest", [AUTH_PHASE3])
        elif batch_id == "messaging":
            run_batch(batch_id, "LiveMessagingBackendTest", MESSAGING_METHODS)
        elif batch_id == "ws-core":
            run_batch(batch_id, "LiveWsSyncBackendTest", WS_METHODS, timeout_s=300)
        elif batch_id == "ws-restart":
            filt = method_filter("LiveWsSyncBackendTest", [WS_RESTART_METHOD])
            args = build_adb_argv(adb, build_am_instrument_args(filt, env_map))
            try:
                subprocess.run([adb, "logcat", "-c"], capture_output=True, timeout=15)
            except Exception:
                pass
            proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            restarted = False
            restart_deadline = time.monotonic() + 25
            while time.monotonic() < restart_deadline and proc.poll() is None:
                try:
                    lp = subprocess.run([adb, "logcat", "-d", "-s", "LiteWsE2E:I", "*:S"], capture_output=True, text=True, timeout=10)
                    if "ready_for_restart" in lp.stdout:
                        break
                except Exception:
                    pass
                time.sleep(1.0)
            try:
                manager.restart()
                manager.wait_healthy(90)
                restarted = True
            except Exception as e:
                logs.append(f"=== ws-restart backend restart error: {type(e).__name__} ===")
            try:
                out, err = proc.communicate(timeout=150)
            except subprocess.TimeoutExpired:
                proc.kill()
                out, err = proc.communicate()
            text = (out or "") + "\n" + (err or "") + f"\n[orchestrator restarted={restarted}]"
            from live_acceptance import scrub
            text = scrub(text, secrets, patterns)
            logs.append(f"=== batch ws-restart restarted={restarted} ===\n{text}")
            parsed = parse_instrumentation_raw(text)
            found.update(parsed["tests"])
        elif batch_id == "app-state-live":
            run_batch(batch_id, "LiteAppStateTest", APP_STATE_LIVE_METHODS)
        elif batch_id == "advanced":
            run_batch(batch_id, "LiveAdvancedSessionReplayBackendTest", ADVANCED_METHODS, timeout_s=360)
        elif batch_id == "advanced-579":
            run_batch(batch_id, "LiveAdvancedMessagingBackendTest", ADV_579_METHODS, timeout_s=360)
        elif batch_id == "smoke":
            fresh_smoke_token = login_token(backend_base_url, fixtures["user_a"]["username"], fixtures["user_a"]["password"])
            secrets.append(fresh_smoke_token)
            smoke_env = build_android_env_map(fixtures, android_base, android_ctrl, control_cap, fresh_smoke_token, True)
            run_batch(batch_id, "BackendTransportSmokeTest", SMOKE_LIVE_METHODS, timeout_s=180, env_override=smoke_env)

    summary = summarize_tests(found, expected_all, secrets, patterns)
    summary["start_failed"] = bool(start_failed)
    if start_failed:
        summary["status"] = "fail"
        summary["ok"] = False
    if out_path:
        from live_acceptance import scrub, write_private_text
        log_path = out_path / "android-instrumentation.log"
        write_private_text(log_path, scrub("\n".join(logs), secrets, patterns))
        summary["log_file"] = log_path.name
    return summary


def build_ios_env_map(fixtures: dict, base_url: str, control_url: str, control_cap: str) -> dict[str, str]:
    ua, ub = fixtures["user_a"], fixtures["user_b"]
    env = {
        "LITE_LIVE_BASE_URL": base_url,
        "LITE_LIVE_USER_A": ua["username"],
        "LITE_LIVE_PASS_A": ua["password"],
        "LITE_LIVE_USER_B": ub["username"],
        "LITE_LIVE_PASS_B": ub["password"],
        "LITE_LIVE_USER_A_ID": ua["id"],
        "LITE_LIVE_USER_B_ID": ub["id"],
        "LITE_TEAM_ID": fixtures["team_id"],
        "LITE_PUBLIC_CHANNEL_ID": fixtures["public_channel_id"],
        "LITE_PRIVATE_CHANNEL_ID": fixtures["private_channel_id"],
        "LITE_DM_CHANNEL_ID": fixtures["dm_channel_id"],
        "LITE_LIVE_CONTROL_URL": control_url,
        "LITE_LIVE_CONTROL_CAP": control_cap,
    }
    oidc = fixtures.get("oidc")
    if oidc:
        env.update({
            "LITE_OIDC_ISSUER": oidc.get("issuer", ""),
            "LITE_OIDC_USER": oidc.get("email", ""),
            "LITE_OIDC_PASS": oidc.get("password", ""),
            "LITE_OIDC_USERNAME": oidc.get("username", oidc.get("email", "")),
        })
    return {k: v for k, v in env.items() if v}


LIVE_IOS_SCHEME_NAME = "RustChatLiveAcceptance"


def write_live_ios_scheme(project_path: str | Path, env_values: dict[str, str]) -> Path:
    import xml.etree.ElementTree as ET
    for k in env_values:
        if not re.fullmatch(r"LITE_[A-Z0-9_]+", k):
            raise ValueError(f"unexpected iOS live env key {k}")
    schemes_dir = Path(project_path) / "xcshareddata" / "xcschemes"
    base = schemes_dir / "RustChatLite.xcscheme"
    dst = schemes_dir / f"{LIVE_IOS_SCHEME_NAME}.xcscheme"
    tree = ET.parse(base)
    root = tree.getroot()
    ta = root.find("TestAction")
    if ta is None:
        raise ValueError("RustChatLite.xcscheme missing TestAction")
    old_env = ta.find("EnvironmentVariables")
    if old_env is not None:
        ta.remove(old_env)
    env_el = ET.Element("EnvironmentVariables")
    for k in sorted(env_values):
        ET.SubElement(env_el, "EnvironmentVariable", {"key": k, "value": str(env_values[k]), "isEnabled": "YES"})
    ta.insert(0, env_el)
    ta.set("shouldUseLaunchSchemeArgsEnv", "NO")
    ET.indent(root, space="   ")
    tree.write(dst, encoding="utf-8", xml_declaration=True)
    dst.chmod(0o600)
    return dst


def build_xcodebuild_cmd(project_path: str, simulator_id: str, derived_data: str, result_bundle: str,
                         only_testing: str | list[str] | None = None, scheme: str = "RustChatLite") -> list[str]:
    targets = list(only_testing) if isinstance(only_testing, (list, tuple)) else (
        [only_testing] if only_testing else list(IOS_JOURNEY_TARGETS))
    cmd = [
        "xcodebuild",
        "-project", str(project_path),
        "-scheme", scheme,
        "-destination", f"platform=iOS Simulator,id={simulator_id}",
        "-derivedDataPath", str(derived_data),
        "-resultBundlePath", str(result_bundle),
        "CODE_SIGNING_ALLOWED=NO",
        "test",
    ]
    cmd.extend(f"-only-testing:{t}" for t in targets)
    return cmd


def build_simctl_child_env(base_env: dict[str, str], ios_env: dict[str, str]) -> dict[str, str]:
    out = dict(base_env)
    for k, v in ios_env.items():
        if not k.startswith("LITE_"):
            raise ValueError(f"unexpected iOS live env key {k}")
        out[f"SIMCTL_CHILD_{k}"] = v
    return out


def pick_simulator_id(simctl_json: dict) -> str:
    for runtime, devices in (simctl_json.get("devices") or {}).items():
        if "iOS" not in runtime:
            continue
        for d in devices:
            if d.get("isAvailable") and "iPhone" in d.get("name", ""):
                return d["udid"]
    raise RuntimeError("no available iPhone simulator found")


_TEST_CASE_RE = re.compile(r"Test Case '([^']+)' (passed|failed|skipped)", re.I)


def parse_xcodebuild_output(text: str) -> dict[tuple[str, str], str]:
    results: dict[tuple[str, str], str] = {}
    for raw_name, outcome in _TEST_CASE_RE.findall(text):
        name = raw_name.strip()
        outcome = outcome.lower()
        if name.startswith("-[") and name.endswith("]"):
            cls, method = name[2:-1].rsplit(" ", 1)
        elif " " in name:
            cls, method = name.rsplit(" ", 1)
            cls = cls.rstrip("]")
        elif "." in name:
            cls, method = name.rsplit(".", 1)
        else:
            continue
        method = method[:-2] if method.endswith("()") else method
        key = (cls.strip(), method)
        if results.get(key) == "failed":
            continue
        results[key] = outcome
    return results


def _class_short(cls: str) -> str:
    return cls.rsplit(".", 1)[-1]


def _is_xcui_result_class(cls: str) -> bool:
    return IOS_XCUITEST_TARGET in cls


_FAIL_DETAIL_RE = re.compile(r"error:\s+-\[([^\s\]]+)\s+([^\]]+)\]\s*:\s*(.+)$")


def parse_xcodebuild_failure_details(text: str) -> dict[tuple[str, str], str]:
    out: dict[tuple[str, str], str] = {}
    for line in text.splitlines():
        m = _FAIL_DETAIL_RE.search(line)
        if not m:
            continue
        cls, raw_meth, msg = m.group(1), m.group(2).strip(), m.group(3).strip()
        meth = raw_meth.split(" ", 1)[0]
        meth = meth[:-2] if meth.endswith("()") else meth
        key = (cls.strip(), meth)
        prev = out.get(key, "")
        out[key] = (prev + " | " if prev else "") + msg[:240]
    return out


def _lookup_detail(details: dict[tuple[str, str], str] | None, cls: str, meth: str) -> str:
    if not details:
        return ""
    if (cls, meth) in details:
        return details[(cls, meth)]
    short = _class_short(cls)
    vals = [v for (c, m), v in details.items() if m == meth and _class_short(c) == short]
    return vals[0] if vals else ""


def summarize_ios(found: dict[tuple[str, str], str], returncode: int, secrets: list[str], patterns: list,
                  include_live_xcuitest: bool = False, failure_details: dict[tuple[str, str], str] | None = None) -> dict:
    from live_acceptance import scrub
    items, counts = [], {"pass": 0, "fail": 0, "skip": 0}
    mapping = {"passed": "pass", "failed": "fail", "skipped": "skip"}
    journey_classes = {
        "LiveBackendJourneyTests": IOS_METHODS,
        "LiveAdvancedJourneyTests": IOS_ADVANCED_METHODS,
    }
    class_stats: dict[str, dict[str, int]] = {}
    used_keys: set[tuple[str, str]] = set()

    for label, expected_methods in journey_classes.items():
        c_counts = {"pass": 0, "fail": 0, "skip": 0}
        expected_keys = set()
        for meth in expected_methods:
            matches = [k for k in found if k[1] == meth and _class_short(k[0]) == label]
            key = matches[0] if matches else (label, meth)
            expected_keys.add(key)
            used_keys.add(key)
            raw = found.get(key) if matches else None
            status = mapping.get(raw, "fail")
            detail = "" if raw else "test method result missing from xcodebuild output"
            if status == "fail" and not detail:
                detail = _lookup_detail(failure_details, key[0], meth)
            counts[status] += 1
            c_counts[status] += 1
            items.append({"class": label, "method": meth, "status": status,
                          "detail": scrub(detail, secrets, patterns) if detail else ""})
        class_stats[label] = c_counts

    for (cls, meth), raw in sorted(found.items()):
        if (cls, meth) in used_keys:
            continue
        status = mapping[raw]
        label = cls if _class_short(cls) not in journey_classes else _class_short(cls)
        counts[status] += 1
        class_stats.setdefault(label, {"pass": 0, "fail": 0, "skip": 0})[status] += 1
        detail = _lookup_detail(failure_details, cls, meth) if status == "fail" else ""
        items.append({"class": cls, "method": meth, "status": status,
                      "detail": scrub(detail, secrets, patterns) if detail else ""})

    ok = (returncode == 0 and counts["fail"] == 0 and counts["skip"] == 0)
    for label, expected_methods in journey_classes.items():
        st = class_stats.get(label, {"pass": 0, "fail": 0, "skip": 0})
        if st["pass"] != len(expected_methods) or st["fail"] != 0 or st["skip"] != 0:
            ok = False

    if include_live_xcuitest:
        ui_stats = {"pass": 0, "fail": 0, "skip": 0}
        for (cls, _meth), raw in found.items():
            if _is_xcui_result_class(cls):
                ui_stats[mapping[raw]] += 1
        ui_executed = sum(ui_stats.values())
        class_stats["RustChatLiteUITests"] = {**ui_stats, "executed": ui_executed}
        if ui_executed < 4 or ui_stats["fail"] != 0 or ui_stats["skip"] != 0 or ui_stats["pass"] != ui_executed:
            ok = False

    return {**counts, "status": "pass" if ok else ("skip" if counts["fail"] == 0 and counts["skip"] > 0 else "fail"),
            "classes": class_stats, "tests": items, "ok": ok}


def run_ios(fixtures: dict, backend_base_url: str, control_url: str, control_cap: str, simulator_id: str | None = None,
            skip_xcodebuild: bool = False, output_dir: str | None = None, project_path: str | None = None,
            xcodebuild_timeout: float = 900.0, extra_secrets: list[str] | None = None, patterns: list | None = None,
            include_live_xcuitest: bool = False) -> dict:
    from live_acceptance import JWT_RE
    patterns = list(patterns or []) + [JWT_RE]
    project = Path(project_path) if project_path else Path(__file__).resolve().parents[1] / "ios" / "RustChatLite.xcodeproj"
    ios_env = build_ios_env_map(fixtures, backend_base_url, control_url, control_cap)
    if include_live_xcuitest:
        ios_env["LITE_UI_TEST_LIVE"] = "1"
    secrets = collect_android_secrets(fixtures, control_cap) + list(extra_secrets or [])
    for k in ("LITE_OIDC_PASS", "LITE_OIDC_ISSUER"):
        if ios_env.get(k):
            secrets.append(ios_env[k])

    sim_id = simulator_id
    if not skip_xcodebuild and not sim_id:
        p = subprocess.run(["xcrun", "simctl", "list", "devices", "available", "--json"],
                           capture_output=True, text=True, timeout=60, check=True)
        sim_id = pick_simulator_id(json.loads(p.stdout))

    work = Path(tempfile.mkdtemp(prefix="lite-acc-xcode-"))
    try:
        dd = work / "DerivedData"
        rb = work / "LiveTests.xcresult"
        targets = list(IOS_JOURNEY_TARGETS) + ([IOS_XCUITEST_TARGET] if include_live_xcuitest else [])
        if skip_xcodebuild:
            preview_items = ([{"class": "LiveBackendJourneyTests", "method": m, "status": "skip",
                               "detail": "--skip-xcodebuild requested"} for m in IOS_METHODS]
                             + [{"class": "LiveAdvancedJourneyTests", "method": m, "status": "skip",
                                 "detail": "--skip-xcodebuild requested"} for m in IOS_ADVANCED_METHODS])
            return {"status": "skip", "ok": False, "pass": 0, "fail": 0, "skip": len(preview_items),
                    "command_preview": f"python3 xcodebuild ... (env via runtime-only {LIVE_IOS_SCHEME_NAME}.xcscheme)",
                    "tests": preview_items}
        cmd = build_xcodebuild_cmd(str(project), sim_id or "SIMULATOR-ID", str(dd), str(rb), only_testing=targets,
                                   scheme=LIVE_IOS_SCHEME_NAME)
        env = build_simctl_child_env(os.environ.copy(), ios_env)
        scheme_path = write_live_ios_scheme(project, ios_env)
        try:
            proc = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=xcodebuild_timeout)
        finally:
            scheme_path.unlink(missing_ok=True)
        raw = (proc.stdout or "") + "\n" + (proc.stderr or "")
        from live_acceptance import scrub, write_private_text
        clean_log = scrub(raw, secrets, patterns)
        found = parse_xcodebuild_output(clean_log)
        details = parse_xcodebuild_failure_details(clean_log)
        summary = summarize_ios(found, proc.returncode, secrets, patterns,
                                include_live_xcuitest=include_live_xcuitest, failure_details=details)
        if output_dir:
            out = Path(output_dir)
            out.mkdir(parents=True, exist_ok=True)
            write_private_text(out / "ios-xcodebuild.log", clean_log)
            summary["log_file"] = "ios-xcodebuild.log"
        return summary
    finally:
        shutil.rmtree(work, ignore_errors=True)
