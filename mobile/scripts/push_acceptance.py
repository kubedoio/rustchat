#!/usr/bin/env python3
"""Opt-in real-provider push acceptance harness for RustChat Lite (physical FCM/APNs).

Never claims unverified delivery: preflight always reports status=NOT_RUN and
delivery_verified=false. Secrets are read ONLY from environment variables and redacted
(including 20-char substrings) before any report or log output. Never run on hosted CI
without explicit maintainer opt-in.

Environment variables (never pass secrets on the command line):
  LITE_PUSH_SERVER_ORIGIN          https:// origin of the deployed backend
  LITE_PUSH_TEST_TOKEN_A           Bearer session token of test account A (device owner)
  LITE_PUSH_SEND_TOKEN_B           Bearer session token of peer account B (posts canary)
  LITE_PUSH_CHANNEL_ID            Shared channel ID between accounts A and B
  LITE_PUSH_TARGET_REF            Optional opaque push target_ref expected to stay hidden
  LITE_PUSH_DEVICE_PUSH_TOKEN     Optional raw FCM/APNs device token checked for non-leakage
  LITE_PUSH_EXPECT_ABSENT_SENDER  Optional sender display-name marker checked for absence
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Mapping

PACKAGE_NAME = "io.rustchat.lite.android"
GENERIC_BODY = "New RustChat activity"
CONFIG_CLIENT_PATH = "/api/v4/config/client?format=old"
# Verified in backend/src/api/v4/posts.rs:91 and backend/src/api/mod.rs:219 (.nest("/api/v4", ...)).
CREATE_POST_PATH = "/api/v4/posts"
UI_DUMP_DEVICE_PATH = "/sdcard/lite_push_ui.xml"
DEFAULT_REPORT = "lite-push-acceptance-report.json"
DEFAULT_BUILDER_ORIGIN = "https://github.com/kubedoio/rustchat"

ENV_SERVER_ORIGIN = "LITE_PUSH_SERVER_ORIGIN"
ENV_TOKEN_A = "LITE_PUSH_TEST_TOKEN_A"
ENV_SEND_TOKEN_B = "LITE_PUSH_SEND_TOKEN_B"
ENV_CHANNEL_ID = "LITE_PUSH_CHANNEL_ID"
ENV_TARGET_REF = "LITE_PUSH_TARGET_REF"
ENV_DEVICE_PUSH_TOKEN = "LITE_PUSH_DEVICE_PUSH_TOKEN"
ENV_ABSENT_SENDER = "LITE_PUSH_EXPECT_ABSENT_SENDER"

REQUIRED_ANDROID_ENV = (ENV_SERVER_ORIGIN, ENV_TOKEN_A, ENV_SEND_TOKEN_B, ENV_CHANNEL_ID)
SERIAL_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$")
BOUNDS_RE = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")
FOCUS_RE = re.compile(r"(?:mCurrentFocus|mFocusedApp)=.*?([A-Za-z0-9_.]+/[A-Za-z0-9_.$]+)")
SHA256_RE = re.compile(r"\b[0-9a-fA-F]{64}\b")
XCTRACE_WITH_VERSION_RE = re.compile(r"^(.+?)\s+\(([^()]+)\)\s+\(([0-9A-Fa-f-]+)\)\s*$")
XCTRACE_SIMPLE_RE = re.compile(r"^(.+?)\s+\(([0-9A-Fa-f-]{8,})\)\s*$")
SECRET_KEY_RE = re.compile(r"TOKEN|PASS|SECRET|KEY", re.IGNORECASE)
EMULATOR_MARKERS = (
    "goldfish", "ranchu", "vbox", "genymotion", "bluestacks", "nox",
    "redroid", "virtio", "emulator", "sdk_gphone",
)
DEVICE_PROP_NAMES = (
    "ro.kernel.qemu", "ro.hardware", "ro.product.board", "ro.product.model",
    "ro.build.version.release", "ro.build.fingerprint",
)
REDACTED_PLACEHOLDER = "\x00redacted-placeholder\x00"

Runner = Callable[..., "RunResult"]
HttpGet = Callable[[str, str | None, float], tuple[int, Any]]
HttpPost = Callable[[str, str, dict[str, Any], float], tuple[int, Any]]


@dataclass
class RunResult:
    returncode: int
    stdout: str = ""
    stderr: str = ""


class OriginError(ValueError):
    pass


def default_runner(cmd: list[str], timeout: float = 30.0) -> RunResult:
    try:
        proc = subprocess.run(cmd, shell=False, capture_output=True, text=True, timeout=timeout)
        return RunResult(proc.returncode, proc.stdout or "", proc.stderr or "")
    except FileNotFoundError:
        return RunResult(127, "", "executable not found")
    except subprocess.TimeoutExpired:
        return RunResult(124, "", "command timed out")
    except OSError:
        return RunResult(126, "", "command failed to start")


def _parse_http_json(raw: bytes | str) -> Any:
    try:
        if isinstance(raw, bytes):
            raw = raw.decode("utf-8", errors="replace")
        return json.loads(raw)
    except (json.JSONDecodeError, ValueError):
        return None


class NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(
            req.full_url, code, "redirects are not allowed for API calls", headers, fp
        )


def build_direct_no_redirect_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirectHandler())


HTTP_OPENER = build_direct_no_redirect_opener()


def default_http_get(url: str, token: str | None = None, timeout: float = 10.0) -> tuple[int, Any]:
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers, method="GET")
    try:
        with HTTP_OPENER.open(req, timeout=timeout) as resp:
            return int(resp.status), _parse_http_json(resp.read())
    except urllib.error.HTTPError as exc:
        try:
            exc.close()
        except OSError:
            pass
        return int(exc.code), None
    except (urllib.error.URLError, OSError, ValueError):
        return 0, None


def default_http_post(url: str, token: str, body: dict[str, Any], timeout: float = 15.0) -> tuple[int, Any]:
    payload = json.dumps(body).encode("utf-8")
    headers = {
        "Accept": "application/json",
        "Content-Type": "application/json",
        "Authorization": f"Bearer {token}",
    }
    req = urllib.request.Request(url, data=payload, headers=headers, method="POST")
    try:
        with HTTP_OPENER.open(req, timeout=timeout) as resp:
            return int(resp.status), _parse_http_json(resp.read())
    except urllib.error.HTTPError as exc:
        try:
            exc.close()
        except OSError:
            pass
        return int(exc.code), None
    except (urllib.error.URLError, OSError, ValueError):
        return 0, None


def validate_origin(origin: str, allow_loopback_http: bool = False) -> str:
    if not isinstance(origin, str) or not origin or any(ch.isspace() for ch in origin):
        raise OriginError("server origin must be non-empty and contain no whitespace")
    try:
        parts = urllib.parse.urlsplit(origin)
        scheme = parts.scheme.lower()
        hostname = parts.hostname
        if scheme == "http" and allow_loopback_http:
            if hostname not in {"127.0.0.1", "::1", "localhost"}:
                raise OriginError("plain HTTP origin is only allowed for loopback hosts")
        elif scheme != "https":
            raise OriginError("server origin must use https:// (plain HTTP is not allowed for real devices)")
        if not parts.netloc or not hostname:
            raise OriginError("server origin must include a host")
        if parts.username is not None or parts.password is not None:
            raise OriginError("server origin must not embed userinfo credentials")
        if parts.query or parts.fragment:
            raise OriginError("server origin must not contain a query or fragment")
        return urllib.parse.urlunsplit((scheme, parts.netloc, parts.path.rstrip("/"), "", ""))
    except OriginError:
        raise
    except ValueError:
        raise OriginError("invalid server origin") from None


def collect_secrets(env: Mapping[str, str], extra: tuple[str | None, ...] = ()) -> list[str]:
    base_values: set[str] = set()
    for key, value in env.items():
        if value and isinstance(value, str) and SECRET_KEY_RE.search(key):
            base_values.add(value)
    for value in extra:
        if value and isinstance(value, str):
            base_values.add(value)

    values: set[str] = set(base_values)
    for value in base_values:
        if len(value) >= 16:
            raw = value.encode("utf-8")
            values.add(base64.b64encode(raw).decode("ascii"))
            values.add(base64.urlsafe_b64encode(raw).decode("ascii").rstrip("="))
            values.add(urllib.parse.quote(value, safe=""))
            values.add(urllib.parse.quote_plus(value))
    return sorted(values, key=lambda s: (-len(s), s))


def redact_text(text: str, secrets_list: list[str]) -> str:
    redacted = text
    full_values = sorted({s for s in secrets_list if s}, key=lambda s: (-len(s), s))
    for secret in full_values:
        redacted = redacted.replace(secret, REDACTED_PLACEHOLDER)
    windows: set[str] = set()
    for secret in full_values:
        if len(secret) >= 20:
            for i in range(len(secret) - 19):
                windows.add(secret[i:i + 20])
    for piece in sorted(windows):
        redacted = redacted.replace(piece, REDACTED_PLACEHOLDER)
    return redacted.replace(REDACTED_PLACEHOLDER, "<redacted>")


def redact_data(value: Any, secrets_list: list[str]) -> Any:
    if isinstance(value, str):
        return redact_text(value, secrets_list)
    if isinstance(value, dict):
        return {k: redact_data(v, secrets_list) for k, v in value.items()}
    if isinstance(value, list):
        return [redact_data(v, secrets_list) for v in value]
    return value


def write_report(path: Path, report: dict[str, Any], secrets_list: list[str]) -> None:
    clean = redact_data(report, secrets_list)
    payload = json.dumps(clean, sort_keys=True, indent=2) + "\n"
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(payload)
        os.chmod(tmp_name, 0o600)
        os.replace(tmp_name, path)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def is_emulator(props: Mapping[str, str]) -> bool:
    if props.get("ro.kernel.qemu", "").strip() == "1":
        return True
    fields = (
        props.get("ro.hardware", "").lower(),
        props.get("ro.product.model", "").lower(),
        props.get("ro.product.board", "").lower(),
    )
    return any(tag in field for tag in EMULATOR_MARKERS for field in fields)


def parse_ui_nodes(xml_text: str) -> list[dict[str, str]]:
    try:
        root = ET.fromstring(xml_text)
    except ET.ParseError:
        return []
    return [dict(elem.attrib) for elem in root.iter("node")]


def visible_strings(nodes: list[dict[str, str]]) -> list[str]:
    values: list[str] = []
    for node in nodes:
        for key in ("text", "content-desc"):
            val = node.get(key, "")
            if val:
                values.append(val)
    return values


def count_generic_cards(xml_text: str) -> int:
    nodes = parse_ui_nodes(xml_text)
    if not nodes:
        return xml_text.count(GENERIC_BODY) if GENERIC_BODY in xml_text else 0
    return sum(
        1 for node in nodes
        if GENERIC_BODY in node.get("text", "") or GENERIC_BODY in node.get("content-desc", "")
    )


def find_text_center(nodes: list[dict[str, str]], needle: str) -> tuple[int, int] | None:
    for node in nodes:
        combined = f"{node.get('text', '')} {node.get('content-desc', '')}"
        if needle not in combined:
            continue
        match = BOUNDS_RE.search(node.get("bounds", ""))
        if not match:
            continue
        x1, y1, x2, y2 = (int(g) for g in match.groups())
        if x2 > x1 and y2 > y1:
            return (x1 + x2) // 2, (y1 + y2) // 2
    return None


def parse_current_focus(dumpsys_text: str, package: str = PACKAGE_NAME) -> tuple[str | None, bool]:
    for line in dumpsys_text.splitlines():
        if "mCurrentFocus" not in line and "mFocusedApp" not in line:
            continue
        match = FOCUS_RE.search(line)
        if match:
            component = match.group(1)
            if component.startswith(package + "/") or component.startswith(package):
                return component, True
            return component, False
    return None, False


def parse_xctrace_devices(output: str) -> list[dict[str, Any]]:
    devices: list[dict[str, Any]] = []
    section = "other"
    for raw_line in output.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if line.startswith("==") and line.endswith("=="):
            if "Simulator" in line:
                section = "simulators"
            elif line == "== Devices ==":
                section = "devices"
            else:
                section = "other"
            continue
        with_ver = XCTRACE_WITH_VERSION_RE.match(line)
        simple = XCTRACE_SIMPLE_RE.match(line)
        if with_ver:
            name, version, udid = with_ver.groups()
        elif simple:
            name, udid = simple.groups()
            version = ""
        else:
            continue
        is_simulator = section == "simulators"
        hex_udid_len = len(udid.replace("-", ""))
        is_physical = section == "devices" and with_ver is not None and not is_simulator and hex_udid_len in (24, 40)
        devices.append({
            "name": name,
            "os_version": version,
            "udid": udid,
            "is_simulator": is_simulator,
            "is_physical": is_physical,
        })
    return devices


def config_present(env: Mapping[str, str], server_origin: str | None) -> dict[str, bool]:
    return {
        "LITE_PUSH_SERVER_ORIGIN": bool(server_origin or env.get(ENV_SERVER_ORIGIN, "").strip()),
        "LITE_PUSH_TEST_TOKEN_A": bool(env.get(ENV_TOKEN_A, "")),
        "LITE_PUSH_SEND_TOKEN_B": bool(env.get(ENV_SEND_TOKEN_B, "")),
        "LITE_PUSH_CHANNEL_ID": bool(env.get(ENV_CHANNEL_ID, "")),
    }


def base_report(platform: str, mode: str) -> dict[str, Any]:
    return {
        "schema_version": 1,
        "generated_at": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "mode": mode,
        "platform": platform,
        "status": "NOT_RUN",
        "delivery_verified": False,
        "physical_device_verified": False,
        "device": {
            "model": None,
            "os_version": None,
            "build_fingerprint": None,
            "package_name": PACKAGE_NAME if platform == "android" else "io.rustchat.lite",
        },
        "apk_sha256": None,
        "server_origin": None,
        "server_version": None,
        "checks": {
            "generic_present": False,
            "generic_new_or_updated": False,
            "message_body_absent": False,
            "token_absent": False,
            "sender_marker_absent": True,
            "device_is_physical": False,
            "cold_start_or_tap_opened_app": False,
        },
        "failures": [],
    }


def resolve_adb_bin(args: argparse.Namespace, env: Mapping[str, str]) -> str:
    if args.adb_bin:
        return args.adb_bin
    found = shutil.which("adb", path=env.get("PATH"))
    if found:
        return found
    for var in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        sdk_root = env.get(var)
        if sdk_root:
            candidate = Path(sdk_root) / "platform-tools" / "adb"
            if candidate.is_file():
                return str(candidate)
    return "adb"


def adb_cmd(adb_bin: str, serial: str, *rest: str) -> list[str]:
    return [adb_bin, "-s", serial, *rest]


def run_preflight(
    args: argparse.Namespace,
    env: Mapping[str, str],
    runner: Runner,
    http_get: HttpGet,
    host_platform: str,
) -> tuple[int, dict[str, Any]]:
    report = base_report(args.platform, "preflight")
    report["preflight_status"] = "FAIL"
    failures: list[str] = report["failures"]
    secrets_list = collect_secrets(env)

    adb_bin = resolve_adb_bin(args, env)
    tools: dict[str, Any] = {}
    if args.platform == "android":
        adb_proc = runner([adb_bin, "version"], timeout=10)
        tools["adb_available"] = adb_proc.returncode == 0
        if not tools["adb_available"]:
            failures.append("tool_unavailable")
    else:
        tools["ios_host_supported"] = host_platform == "darwin"
        tools["xcrun_available"] = bool(shutil.which("xcrun")) if host_platform == "darwin" else False
        if host_platform == "darwin" and not tools["xcrun_available"]:
            failures.append("tool_unavailable")
    report["tool_availability"] = tools
    report["config_present"] = config_present(env, args.server_origin)
    report["ios_host_supported"] = host_platform == "darwin" if args.platform == "ios" else None

    origin_raw = args.server_origin or env.get(ENV_SERVER_ORIGIN, "")
    if origin_raw:
        try:
            origin = validate_origin(origin_raw, allow_loopback_http=True)
            report["server_origin"] = origin
        except OriginError:
            origin = None
            failures.append("insecure_origin")
        if origin:
            status, cfg = http_get(origin + CONFIG_CLIENT_PATH, env.get(ENV_TOKEN_A) or None, 10.0)
            reachable = status == 200 and isinstance(cfg, dict)
            report["checks"]["server_reachable"] = reachable
            if reachable:
                report["server_version"] = cfg.get("Version") if isinstance(cfg.get("Version"), str) else None
                report["native_push_profile"] = cfg.get("NativePushProfile") == "true"
            else:
                failures.append("server_unreachable")
    else:
        report["checks"]["server_reachable"] = False

    report["status"] = "NOT_RUN"
    report["delivery_verified"] = False
    report["preflight_status"] = "PASS" if not failures else "FAIL"
    return (0 if not failures else 1), report


def inspect_android_device(
    serial: str, adb_bin: str, runner: Runner
) -> tuple[RunResult, dict[str, str], dict[str, str], bool]:
    state = runner(adb_cmd(adb_bin, serial, "get-state"), timeout=15)
    props: dict[str, str] = {}
    device_meta: dict[str, str] = {}
    all_rc_ok = True
    if state.returncode == 0 and state.stdout.strip() == "device":
        for prop in DEVICE_PROP_NAMES:
            res = runner(adb_cmd(adb_bin, serial, "shell", "getprop", prop), timeout=15)
            if res.returncode == 0:
                props[prop] = res.stdout.strip()
            else:
                all_rc_ok = False
        device_meta = {
            "model": props.get("ro.product.model", ""),
            "os_version": props.get("ro.build.version.release", ""),
            "build_fingerprint": props.get("ro.build.fingerprint", ""),
            "package_name": PACKAGE_NAME,
        }
    props_ok = bool(
        state.returncode == 0
        and state.stdout.strip() == "device"
        and all_rc_ok
        and all(props.get(key) for key in ("ro.kernel.qemu", "ro.hardware", "ro.product.model"))
    )
    return state, props, device_meta, props_ok


def read_device_apk_sha256(adb_bin: str, serial: str, runner: Runner) -> tuple[str | None, str | None]:
    pm = runner(adb_cmd(adb_bin, serial, "shell", "pm", "path", PACKAGE_NAME), timeout=20)
    apk_paths = [
        line.strip().removeprefix("package:").strip()
        for line in pm.stdout.splitlines()
        if line.strip().startswith("package:") and line.strip().endswith(".apk")
    ]
    if pm.returncode != 0 or not apk_paths:
        return None, None
    chosen = next((p for p in apk_paths if p.endswith("/base.apk")), apk_paths[0])
    if "\n" in chosen or " " in chosen:
        return None, None
    sha = runner(adb_cmd(adb_bin, serial, "shell", "sha256sum", chosen), timeout=30)
    if sha.returncode == 0:
        match = SHA256_RE.search(sha.stdout)
        if match:
            return chosen, match.group(0).lower()
    return chosen, None


def dump_notification_shade(adb_bin: str, serial: str, runner: Runner) -> str:
    runner(adb_cmd(adb_bin, serial, "shell", "input", "keyevent", "KEYCODE_WAKEUP"), timeout=15)
    runner(adb_cmd(adb_bin, serial, "shell", "cmd", "statusbar", "expand-notifications"), timeout=15)
    runner(adb_cmd(adb_bin, serial, "shell", "uiautomator", "dump", UI_DUMP_DEVICE_PATH), timeout=30)
    try:
        cat = runner(adb_cmd(adb_bin, serial, "exec-out", "cat", UI_DUMP_DEVICE_PATH), timeout=20)
        return cat.stdout if cat.returncode == 0 else ""
    finally:
        runner(adb_cmd(adb_bin, serial, "shell", "rm", "-f", UI_DUMP_DEVICE_PATH), timeout=15)


def run_real_android(
    args: argparse.Namespace,
    env: Mapping[str, str],
    runner: Runner,
    http_get: HttpGet,
    http_post: HttpPost,
    sleep_fn: Callable[[float], None],
) -> tuple[int, dict[str, Any]]:
    report = base_report("android", "real_provider")
    failures: list[str] = report["failures"]
    token_a = env.get(ENV_TOKEN_A, "")
    token_b = env.get(ENV_SEND_TOKEN_B, "")

    try:
        timeout_s = float(args.timeout_seconds)
        interval_s = float(args.poll_interval_seconds)
    except (TypeError, ValueError, OverflowError):
        timeout_s = interval_s = 0.0
    if not (math.isfinite(timeout_s) and timeout_s > 0 and math.isfinite(interval_s) and interval_s > 0):
        failures.append("invalid_timeout")
        return 2, report

    origin_raw = args.server_origin or env.get(ENV_SERVER_ORIGIN, "")
    channel_id = args.channel_id or env.get(ENV_CHANNEL_ID, "")
    missing = [
        name for name, present in (
            (ENV_SERVER_ORIGIN, bool(origin_raw)),
            (ENV_TOKEN_A, bool(token_a)),
            (ENV_SEND_TOKEN_B, bool(token_b)),
            (ENV_CHANNEL_ID, bool(channel_id)),
        ) if not present
    ]
    if missing:
        failures.append("missing_required_env")
        report["missing_config_keys"] = missing  # key names only, never values
        return 2, report

    try:
        origin = validate_origin(origin_raw, allow_loopback_http=False)
    except OriginError:
        failures.append("insecure_origin")
        return 2, report
    report["server_origin"] = origin

    serial = args.android_serial or ""
    if not SERIAL_RE.fullmatch(serial):
        failures.append("invalid_android_serial")
        return 2, report

    adb_bin = resolve_adb_bin(args, env)
    state, props, device_meta, props_ok = inspect_android_device(serial, adb_bin, runner)
    if state.returncode != 0 or state.stdout.strip() != "device":
        failures.append("device_unreachable")
        return 1, report
    if not props_ok:
        report["device"] = device_meta
        failures.append("device_props_unavailable")
        return 1, report
    report["device"] = device_meta
    report["ro_hardware"] = props.get("ro.hardware", "")

    if is_emulator(props):
        failures.append("emulator_detected")
        return 1, report
    report["physical_device_verified"] = True
    report["checks"]["device_is_physical"] = True

    if args.apk:
        try:
            apk_local = check_local_apk(args.apk)
        except ValueError:
            failures.append("invalid_apk_path")
            return 2, report
        report["apk_sha256"] = hashlib.sha256(apk_local.read_bytes()).hexdigest()
        install = runner(adb_cmd(adb_bin, serial, "install", "-r", str(apk_local)), timeout=120)
        if install.returncode != 0:
            failures.append("apk_install_failed")
            return 1, report
        # Re-read package path after install to verify package is present on device.
        chosen_path, _ = read_device_apk_sha256(adb_bin, serial, runner)
        if chosen_path is None:
            failures.append("package_not_installed")
            return 1, report
    else:
        chosen_path, device_sha = read_device_apk_sha256(adb_bin, serial, runner)
        if chosen_path is None:
            failures.append("package_not_installed")
            return 1, report
        report["apk_sha256"] = device_sha

    cfg_status, cfg = http_get(origin + CONFIG_CLIENT_PATH, token_a, 15.0)
    if cfg_status != 200 or not isinstance(cfg, dict):
        failures.append("server_unreachable")
        return 1, report
    report["server_version"] = cfg.get("Version") if isinstance(cfg.get("Version"), str) else None
    report["native_push_profile"] = cfg.get("NativePushProfile") == "true"
    if not report["native_push_profile"]:
        # Fail closed BEFORE posting: never trigger a legacy preview payload in a generic-only test.
        failures.append("unsupported_server")
        return 1, report

    # Best-effort clear stale notifications, then record baseline generic card count BEFORE trigger.
    runner(adb_cmd(adb_bin, serial, "shell", "cmd", "notification", "cancel_all"), timeout=15)
    baseline_xml = dump_notification_shade(adb_bin, serial, runner)
    baseline_generic_count = count_generic_cards(baseline_xml)
    report["generic_count_baseline"] = baseline_generic_count
    report["generic_count_after"] = baseline_generic_count
    report["notifications_clear_attempted"] = True

    target_ref = args.target_ref or env.get(ENV_TARGET_REF, "")
    device_push_token = env.get(ENV_DEVICE_PUSH_TOKEN, "")
    sender_marker = env.get(ENV_ABSENT_SENDER, "")

    canary = f"lite-push-canary-{secrets.token_hex(8)}"
    report["canary_sha256"] = hashlib.sha256(canary.encode("utf-8")).hexdigest()
    post_status, _ = http_post(
        origin + CREATE_POST_PATH,
        token_b,
        {"channel_id": channel_id, "message": canary, "client_msg_id": canary},
        20.0,
    )
    report["trigger_http_status"] = post_status
    if not (200 <= post_status < 300):
        report["status"] = "FAIL"
        failures.append("post_trigger_failed")
        return 1, report

    attempts = max(1, min(int(timeout_s // interval_s) + 1, 10000))
    tap_center: tuple[int, int] | None = None
    generic_new_or_updated = False
    msg_absent = True
    tok_absent = True
    sender_absent = True

    for attempt in range(attempts):
        if attempt > 0:
            sleep_fn(interval_s)
        xml_text = dump_notification_shade(adb_bin, serial, runner)
        nodes = parse_ui_nodes(xml_text)
        joined_text = "\n".join(visible_strings(nodes))

        after_count = count_generic_cards(xml_text)
        report["generic_count_after"] = after_count
        generic_new_or_updated = generic_new_or_updated or (after_count > baseline_generic_count)
        msg_absent = msg_absent and (canary not in xml_text)
        tok_absent = tok_absent and (
            (not target_ref or (target_ref not in xml_text and target_ref not in joined_text))
            and (not device_push_token or device_push_token not in xml_text)
            and token_a not in xml_text
            and token_b not in xml_text
        )
        if sender_marker:
            sender_absent = sender_absent and (sender_marker not in xml_text)

        report["checks"]["generic_present"] = generic_new_or_updated
        report["checks"]["generic_new_or_updated"] = generic_new_or_updated
        report["checks"]["message_body_absent"] = msg_absent
        report["checks"]["token_absent"] = tok_absent
        report["checks"]["sender_marker_absent"] = sender_absent
        center = find_text_center(nodes, GENERIC_BODY)
        if center is not None:
            tap_center = center
        if not (msg_absent and tok_absent and sender_absent) or generic_new_or_updated:
            break

    if args.tap:
        report["tap_attempted"] = True
        if tap_center is not None:
            runner(adb_cmd(adb_bin, serial, "shell", "input", "tap", str(tap_center[0]), str(tap_center[1])), timeout=15)
            sleep_fn(1.0)
            xml_after = dump_notification_shade(adb_bin, serial, runner)
            report["target_activity_visible_after_tap"] = canary not in xml_after and (
                args.target_marker_after_tap in xml_after if args.target_marker_after_tap else False
            )
    focus = runner(adb_cmd(adb_bin, serial, "shell", "dumpsys", "window"), timeout=20)
    component, focused_pkg = parse_current_focus(focus.stdout if focus.returncode == 0 else "")
    report["observed_focus"] = component
    report["checks"]["cold_start_or_tap_opened_app"] = focused_pkg

    tap_ok = bool(focused_pkg) if args.tap else True
    delivery_verified = bool(
        generic_new_or_updated
        and msg_absent
        and tok_absent
        and report["checks"]["device_is_physical"]
        and sender_absent
        and tap_ok
    )
    if not generic_new_or_updated:
        failures.append("generic_notification_not_observed")
    if not msg_absent:
        failures.append("message_body_leaked")
    if not tok_absent:
        failures.append("token_or_target_leaked")
    if not sender_absent:
        failures.append("sender_marker_leaked")
    if args.tap and not focused_pkg:
        failures.append("tap_route_not_observed")

    report["delivery_verified"] = delivery_verified
    report["status"] = "PASS" if delivery_verified else "FAIL"
    return (0 if delivery_verified else 1), report


def check_local_apk(raw_path: str) -> Path:
    path = Path(raw_path)
    if path.is_symlink() or not path.is_file() or path.suffix.lower() != ".apk":
        raise ValueError("APK path must be a regular .apk file (not a symlink)")
    return path


def run_real_ios(
    args: argparse.Namespace,
    env: Mapping[str, str],
    runner: Runner,
    http_get: HttpGet,
    host_platform: str,
) -> tuple[int, dict[str, Any], str | None]:
    report = base_report("ios", "real_provider")
    report["manual_runbook_required"] = True
    if host_platform != "darwin":
        report["failures"].append("ios_host_unsupported")
        report["ios_host_supported"] = False
        return 2, report, "iOS real-provider acceptance requires a macOS host with Xcode and a physically connected device"

    report["ios_host_supported"] = True
    proc = runner(["xcrun", "xctrace", "list", "devices"], timeout=30)
    if proc.returncode != 0:
        report["failures"].append("ios_device_list_failed")
        return 1, report, None
    devices = parse_xctrace_devices(proc.stdout)
    udid = args.ios_udid or env.get("LITE_PUSH_IOS_UDID", "")
    match = next((d for d in devices if d["udid"] == udid and d["is_physical"] and not d["is_simulator"]), None)
    if not udid or match is None:
        report["failures"].append("ios_physical_device_not_found")
        return 1, report, None

    report["physical_device_verified"] = True
    report["checks"]["device_is_physical"] = True
    report["device"]["model"] = match["name"]
    report["device"]["os_version"] = match["os_version"]

    origin_raw = args.server_origin or env.get(ENV_SERVER_ORIGIN, "")
    if origin_raw:
        try:
            origin = validate_origin(origin_raw, allow_loopback_http=False)
            report["server_origin"] = origin
        except OriginError:
            report["failures"].append("insecure_origin")
            return 2, report, None
        status, cfg = http_get(origin + CONFIG_CLIENT_PATH, env.get(ENV_TOKEN_A) or None, 15.0)
        if status != 200 or not isinstance(cfg, dict):
            report["failures"].append("server_unreachable")
            return 1, report, None
        report["server_version"] = cfg.get("Version") if isinstance(cfg.get("Version"), str) else None
        if cfg.get("NativePushProfile") != "true":
            report["failures"].append("unsupported_server")
            return 1, report, None

    # Honest stop: iOS physical APNs UI automation requires the maintainer macOS runbook.
    # Never fabricate delivery checks for steps this CLI did not execute.
    report["status"] = "NOT_RUN"
    report["delivery_verified"] = False
    report["failures"].append("ios_manual_runbook_required")
    return 3, report, "iOS device preflight verified; run the physical APNs runbook in mobile/docs/real-push-acceptance.md (delivery NOT_RUN)"


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--preflight-only", action="store_true", help="Tool/config/server preflight only (default). Delivery stays NOT_RUN.")
    mode.add_argument("--run-real-provider", action="store_true", help="Execute real-provider acceptance (requires explicit platform and HTTPS origin).")
    parser.add_argument("--platform", choices=("android", "ios"), default="android")
    parser.add_argument("--report", default=DEFAULT_REPORT, help=f"Report JSON output path (default: ./{DEFAULT_REPORT})")
    parser.add_argument("--server-origin", help="Server https:// origin (otherwise LITE_PUSH_SERVER_ORIGIN)")
    parser.add_argument("--android-serial", help="Explicit physical Android serial (no implicit first device)")
    parser.add_argument("--adb-bin", help="adb binary path (default: PATH or ANDROID_HOME/platform-tools/adb)")
    parser.add_argument("--channel-id", help="Shared channel ID (otherwise LITE_PUSH_CHANNEL_ID)")
    parser.add_argument("--apk", help="Optional APK file to install with 'adb install -r' (SHA-256 recorded)")
    parser.add_argument("--timeout-seconds", type=float, default=90.0)
    parser.add_argument("--poll-interval-seconds", type=float, default=3.0)
    parser.add_argument("--tap", action="store_true", help="Tap notification bounds with 'New RustChat activity' after observing it")
    parser.add_argument("--target-ref", help="Opaque target_ref value that must never appear in visible notification text")
    parser.add_argument("--target-marker-after-tap", default="", help="Optional expected route marker checked in post-tap UI dump (non-secret boolean result only)")
    parser.add_argument("--ios-udid", help="Explicit physical iOS device UDID (macOS only)")
    return parser


def main(
    argv: list[str] | None = None,
    *,
    runner: Runner = default_runner,
    http_get: HttpGet = default_http_get,
    http_post: HttpPost = default_http_post,
    env: Mapping[str, str] | None = None,
    host_platform: str = sys.platform,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> int:
    args = build_parser().parse_args(argv)
    environ = os.environ if env is None else env
    report_path = Path(args.report)
    secrets_list = collect_secrets(environ, (args.target_ref, environ.get(ENV_TARGET_REF)))

    initial_report = {
        "schema_version": 1,
        "status": "NOT_RUN",
        "delivery_verified": False,
        "preflight_status": "NOT_RUN",
        "platform": args.platform,
        "mode": "real_provider" if args.run_real_provider else "preflight",
    }
    try:
        write_report(report_path, initial_report, secrets_list)
    except OSError:
        print("error: could not write acceptance report", file=sys.stderr)
        return 2

    notice = ""
    try:
        if args.run_real_provider and args.platform == "ios":
            code, report, notice = run_real_ios(args, environ, runner, http_get, host_platform)
        elif args.run_real_provider:
            code, report = run_real_android(args, environ, runner, http_get, http_post, sleep_fn)
            notice = f"Real-provider Android result: status={report['status']} delivery_verified={str(report['delivery_verified']).lower()}"
        else:
            code, report = run_preflight(args, environ, runner, http_get, host_platform)
            notice = f"Preflight result: {report['preflight_status']}; delivery NOT_RUN (delivery_verified=false)."

        write_report(report_path, report, secrets_list)
    except ValueError:
        safe_fail = dict(initial_report)
        safe_fail["failures"] = ["invalid_input"]
        try:
            write_report(report_path, safe_fail, secrets_list)
        except OSError:
            pass
        print("error: invalid input value; report set to NOT_RUN", file=sys.stderr)
        return 2
    except OSError:
        print("error: could not write acceptance report", file=sys.stderr)
        return 2

    safe_notice = redact_text(notice or "", secrets_list)
    if code != 0:
        print(f"error: {safe_notice} (see {redact_text(str(report_path), secrets_list)})", file=sys.stderr)
    else:
        print(safe_notice)
    return code


if __name__ == "__main__":
    sys.exit(main())
