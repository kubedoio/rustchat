#!/usr/bin/env python3
"""Stdlib unittest coverage for push_acceptance.py (all device/HTTP calls are fakes)."""
from __future__ import annotations

import base64
import contextlib
import hashlib
import http.server
import io
import json
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Mapping

sys.path.insert(0, str(Path(__file__).resolve().parent))
import push_acceptance as pa  # noqa: E402

TOKEN_A = "tokA-" + "a" * 59
TOKEN_B = "tokB-" + "b" * 59
ORIGIN = "https://chat.example.com"
SERIAL = "R58M123456X"
PHYSICAL_PROPS = {
    "ro.kernel.qemu": "0",
    "ro.hardware": "qcom",
    "ro.product.board": "shiba",
    "ro.product.model": "Pixel 8",
    "ro.build.version.release": "15",
    "ro.build.fingerprint": "google/shiba/shiba:15/AP4A/12345678:user/release-keys",
}


EMPTY_UI = '<hierarchy rotation="0"/>'


def ui_xml(extra_text: str = "", body: str = pa.GENERIC_BODY) -> str:
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<hierarchy rotation="0">'
        f'<node index="0" text="{body}" resource-id="android:id/notification_message" '
        'class="android.widget.TextView" package="android" content-desc="" '
        f'clickable="false" enabled="true" focusable="false" bounds="[0,100][1080,300]" />'
        + (f'<node text="{extra_text}" bounds="[0,320][1080,420]" />' if extra_text else "")
        + "</hierarchy>"
    )


class FakeRunner:
    def __init__(self, props: Mapping[str, str] | None = None, installed: bool = True):
        self.props = dict(PHYSICAL_PROPS if props is None else props)
        self.installed = installed
        self.calls: list[list[str]] = []
        self.canary_holder: list[str] = []
        self.xml_builder = lambda canary: ui_xml() if canary else EMPTY_UI
        self.fail_props: set[str] = set()
        self.empty_props: set[str] = set()
        self.focus_line = "  mCurrentFocus=Window{abc u0 io.rustchat.lite.android/.MainActivity}"
        self.cleanup_count = 0

    def __call__(self, cmd: list[str], timeout: float = 30.0) -> pa.RunResult:
        assert isinstance(cmd, list)
        self.calls.append(list(cmd))
        if cmd[1:] == ["version"] or cmd[1:2] == ["version"]:
            return pa.RunResult(0, "Android Debug Bridge version 1.0.41\n", "")
        if "-s" in cmd:
            idx = cmd.index("-s")
            if cmd[idx + 1] != SERIAL:
                return pa.RunResult(1, "", "wrong serial")
        else:
            return pa.RunResult(2, "", "missing explicit -s serial")
        rest = cmd[cmd.index(SERIAL) + 1:]
        if rest == ["get-state"]:
            return pa.RunResult(0, "device\n", "")
        if len(rest) == 3 and rest[:2] == ["shell", "getprop"]:
            if rest[2] in self.fail_props:
                return pa.RunResult(1, "", "getprop failed")
            value = "" if rest[2] in self.empty_props else self.props.get(rest[2], "")
            return pa.RunResult(0, value + "\n", "")
        if rest[:3] == ["shell", "pm", "path"]:
            if not self.installed:
                return pa.RunResult(0, "", "")
            return pa.RunResult(0, "package:/data/app/~~abc/io.rustchat.lite.android-def/base.apk\n", "")
        if len(rest) >= 2 and rest[0] == "shell" and rest[1] == "sha256sum":
            return pa.RunResult(0, f"{'c' * 64}  {rest[2]}\n", "")
        if rest[:2] == ["shell", "input"] and "tap" in rest:
            return pa.RunResult(0, "", "")
        if rest[:3] == ["shell", "uiautomator", "dump"]:
            return pa.RunResult(0, f"UI hierchary dumped to: {pa.UI_DUMP_DEVICE_PATH}\n", "")
        if rest[:3] == ["exec-out", "cat", pa.UI_DUMP_DEVICE_PATH]:
            return pa.RunResult(0, self.xml_builder(self.canary_holder[0] if self.canary_holder else ""), "")
        if rest[:4] == ["shell", "rm", "-f", pa.UI_DUMP_DEVICE_PATH] or rest[:3] == ["shell", "rm", pa.UI_DUMP_DEVICE_PATH]:
            self.cleanup_count += 1
            return pa.RunResult(0, "", "")
        if rest[:2] == ["shell", "dumpsys"]:
            return pa.RunResult(0, self.focus_line + "\n", "")
        if rest[:2] == ["install", "-r"]:
            self.installed = True
            return pa.RunResult(0, "Success\n", "")
        return pa.RunResult(0, "", "")


class XctraceRunner(FakeRunner):
    def __init__(self, xctrace_output: str, rc: int = 0):
        super().__init__()
        self.xctrace_output = xctrace_output
        self.xctrace_rc = rc

    def __call__(self, cmd: list[str], timeout: float = 30.0) -> pa.RunResult:
        if cmd[:3] == ["xcrun", "xctrace", "list"]:
            return pa.RunResult(self.xctrace_rc, self.xctrace_output, "")
        return super().__call__(cmd, timeout)


XCTRACE_FIXTURE = """== Devices ==
Maintainers-MacBook-Pro (A1B2C3D4-1111-2222-3333-444455556666)
Alice's iPhone 15 Pro (18.2) (00008030-001A2B3C4D5E6F78)

== Simulators ==
iPhone 16 Pro (18.2) (11111111-2222-3333-4444-555555555555)
iPhone 16e (18.2) (22222222-3333-4444-5555-666666666666)
"""


def good_env(**overrides: str) -> dict[str, str]:
    env = {
        pa.ENV_SERVER_ORIGIN: ORIGIN,
        pa.ENV_TOKEN_A: TOKEN_A,
        pa.ENV_SEND_TOKEN_B: TOKEN_B,
        pa.ENV_CHANNEL_ID: "c" * 26,
    }
    env.update(overrides)
    return env


def call_main(argv: list[str], **kwargs: Any) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = pa.main(argv, **kwargs)
    return code, out.getvalue(), err.getvalue()


class OriginAndRedactionTests(unittest.TestCase):
    def test_origin_validation(self) -> None:
        self.assertEqual(pa.validate_origin("https://chat.example.com/"), ORIGIN)
        for bad in ("http://chat.example.com", "https://user:pw@chat.example.com", "https://chat.example.com/?x=1", "", "https://"):
            with self.assertRaises(pa.OriginError):
                pa.validate_origin(bad, allow_loopback_http=False)
        with self.assertRaises(pa.OriginError):
            pa.validate_origin("http://192.0.2.10", allow_loopback_http=True)
        self.assertEqual(pa.validate_origin("http://127.0.0.1:8080", allow_loopback_http=True), "http://127.0.0.1:8080")

    def test_redact_text_full_and_20_char_substrings(self) -> None:
        token = "Zz9_" * 16  # 64 synthetic chars for redaction test
        text = f"auth failed token={token} prefix={token[:20]} slice={token[17:37]}"
        redacted = pa.redact_text(text, [token])
        self.assertNotIn(token, redacted)
        self.assertNotIn(token[:20], redacted)
        self.assertNotIn(token[17:37], redacted)
        self.assertIn("<redacted>", redacted)


class PreflightTests(unittest.TestCase):
    def test_default_preflight_passes_with_delivery_not_run(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            report_path = Path(tmp) / "report.json"
            env = good_env()
            get_ok = lambda url, token=None, timeout=10: (200, {"Version": "9.5.0", "NativePushProfile": "true"})
            code, out, err = call_main(["--report", str(report_path)], runner=FakeRunner(), http_get=get_ok, env=env)
            self.assertEqual(code, 0, err)
            doc = json.loads(report_path.read_text(encoding="utf-8"))
            self.assertEqual(doc["status"], "NOT_RUN")
            self.assertFalse(doc["delivery_verified"])
            self.assertEqual(doc["preflight_status"], "PASS")
            self.assertFalse(doc["physical_device_verified"])
            self.assertEqual(doc["config_present"]["LITE_PUSH_TEST_TOKEN_A"], True)
            self.assertIn("NOT_RUN", out)
            raw = report_path.read_text(encoding="utf-8")
            self.assertNotIn(TOKEN_A, raw)
            self.assertNotIn(TOKEN_B, raw)

    def test_preflight_server_reachability_and_insecure_origin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "r.json"
            get_ok = lambda url, token=None, timeout=10: (200, {"Version": "9.5.0", "NativePushProfile": "true"})
            code, _, _ = call_main(["--report", str(rp), "--server-origin", ORIGIN], runner=FakeRunner(), http_get=get_ok, env={})
            self.assertEqual(code, 0)
            doc = json.loads(rp.read_text())
            self.assertEqual(doc["server_version"], "9.5.0")
            self.assertTrue(doc["native_push_profile"])
            self.assertFalse(doc["delivery_verified"])

            get_down = lambda url, token=None, timeout=10: (0, None)
            code, _, _ = call_main(["--report", str(rp), "--server-origin", ORIGIN], runner=FakeRunner(), http_get=get_down, env={})
            self.assertEqual(code, 1)
            self.assertEqual(json.loads(rp.read_text())["preflight_status"], "FAIL")

            code, _, _ = call_main(["--report", str(rp), "--server-origin", "http://chat.example.com"], runner=FakeRunner(), http_get=get_ok, env={})
            self.assertEqual(code, 1)
            doc = json.loads(rp.read_text())
            self.assertIn("insecure_origin", doc["failures"])
            self.assertFalse(doc["delivery_verified"])

            code, _, _ = call_main(["--report", str(rp), "--server-origin", "http://127.0.0.1:18080"], runner=FakeRunner(), http_get=get_ok, env={})
            self.assertEqual(code, 0)

    def test_preflight_reports_ios_host_unsupported_on_linux(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "r.json"
            code, _, _ = call_main(["--platform", "ios", "--report", str(rp)], runner=FakeRunner(), env={}, host_platform="linux")
            self.assertEqual(code, 0)
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["ios_host_supported"])
            self.assertFalse(doc["tool_availability"]["ios_host_supported"])
            self.assertFalse(doc["delivery_verified"])


class AndroidRealRunTests(unittest.TestCase):
    def make_fake_post(self, runner: FakeRunner, calls: list[dict], status: int = 201, echo_error: bool = False):
        def fake_post(url: str, token: str, body: dict[str, Any], timeout: float = 15.0):
            calls.append({"url": url, "token": token, "body": dict(body)})
            runner.canary_holder.append(body["message"])
            if echo_error:
                return status, {"error": token, "prefix": token[:20]}
            return status, {"id": "p" * 26}
        return fake_post

    def good_get(self, url: str, token: str | None = None, timeout: float = 10.0):
        return 200, {"Version": "9.5.0", "NativePushProfile": "true"}

    def test_happy_path_generic_only_delivery_and_tap_and_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner()
            rp = Path(tmp) / "android-report.json"
            posts: list[dict] = []
            sleeps: list[float] = []
            code, _, err = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL,
                 "--report", str(rp), "--tap", "--target-ref", "opaque-ref-xyz"],
                runner=runner, http_get=self.good_get,
                http_post=self.make_fake_post(runner, posts),
                env=good_env(), sleep_fn=sleeps.append,
            )
            self.assertEqual(code, 0, err)
            doc = json.loads(rp.read_text(encoding="utf-8"))
            self.assertTrue(doc["delivery_verified"])
            self.assertEqual(doc["status"], "PASS")
            self.assertTrue(doc["physical_device_verified"])
            for key in ("generic_present", "message_body_absent", "token_absent", "device_is_physical", "cold_start_or_tap_opened_app"):
                self.assertTrue(doc["checks"][key], key)
            self.assertEqual(doc["device"]["model"], "Pixel 8")
            self.assertEqual(doc["device"]["os_version"], "15")
            self.assertEqual(doc["apk_sha256"], "c" * 64)
            self.assertEqual(doc["server_version"], "9.5.0")
            self.assertEqual(len(posts), 1)
            self.assertEqual(posts[0]["url"], ORIGIN + "/api/v4/posts")
            self.assertEqual(posts[0]["token"], TOKEN_B)
            canary = posts[0]["body"]["message"]
            self.assertTrue(canary.startswith("lite-push-canary-"))
            self.assertNotIn(canary, rp.read_text(encoding="utf-8"))
            self.assertNotIn(TOKEN_A, rp.read_text(encoding="utf-8"))
            self.assertNotIn(TOKEN_B, rp.read_text(encoding="utf-8"))

            tap_cmds = [c for c in runner.calls if "input" in c and "tap" in c]
            self.assertEqual(tap_cmds, [[ "adb", "-s", SERIAL, "shell", "input", "tap", "540", "200"]])
            self.assertGreater(runner.cleanup_count, 0)
            self.assertTrue(any(c[3:6] == ["shell", "rm", "-f"] and c[6] == pa.UI_DUMP_DEVICE_PATH for c in runner.calls))

    def test_token_and_20char_prefix_in_simulated_outputs_never_reach_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner()
            runner.props["ro.product.model"] = f"Model-{TOKEN_A}"
            rp = Path(tmp) / "r.json"
            posts: list[dict] = []
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp)],
                runner=runner,
                http_get=lambda url, token=None, timeout=10: (200, {"Version": f"ver-{TOKEN_B[:20]}", "NativePushProfile": "true"}),
                http_post=self.make_fake_post(runner, posts, status=500, echo_error=True),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 1)
            raw = rp.read_text(encoding="utf-8")
            self.assertNotIn(TOKEN_A, raw)
            self.assertNotIn(TOKEN_A[:20], raw)
            self.assertNotIn(TOKEN_B, raw)
            self.assertNotIn(TOKEN_B[:20], raw)
            doc = json.loads(raw)
            self.assertFalse(doc["delivery_verified"])
            self.assertIn("post_trigger_failed", doc["failures"])
            self.assertTrue(all(isinstance(f, str) and " " not in f for f in doc["failures"]))

    def test_emulator_rejected_before_posting(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner(props={**PHYSICAL_PROPS, "ro.kernel.qemu": "1", "ro.product.model": "sdk_gphone64_x86_64"})
            rp = Path(tmp) / "r.json"
            posts: list[dict] = []
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp)],
                runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, posts),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 1)
            doc = json.loads(rp.read_text(encoding="utf-8"))
            self.assertFalse(doc["delivery_verified"])
            self.assertFalse(doc["physical_device_verified"])
            self.assertIn("emulator_detected", doc["failures"])
            self.assertEqual(posts, [])

        self.assertTrue(pa.is_emulator({**PHYSICAL_PROPS, "ro.hardware": "ranchu"}))
        self.assertTrue(pa.is_emulator({**PHYSICAL_PROPS, "ro.product.model": "sdk_gphone_x86"}))
        self.assertFalse(pa.is_emulator(PHYSICAL_PROPS))

    def test_missing_env_serial_and_insecure_https_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "r.json"
            for key in (pa.ENV_TOKEN_A, pa.ENV_SEND_TOKEN_B, pa.ENV_CHANNEL_ID, pa.ENV_SERVER_ORIGIN):
                env = good_env()
                del env[key]
                runner = FakeRunner()
                posts: list[dict] = []
                code, _, _ = call_main(
                    ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp)],
                    runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, posts),
                    env=env, sleep_fn=lambda s: None,
                )
                self.assertNotEqual(code, 0, key)
                doc = json.loads(rp.read_text(encoding="utf-8"))
                self.assertFalse(doc["delivery_verified"])
                self.assertIn("missing_required_env", doc["failures"])
                self.assertEqual(posts, [])
                self.assertNotIn(TOKEN_A, rp.read_text(encoding="utf-8"))

            for extra, override in (
                (["--server-origin", "http://chat.example.com"], {}),
                (["--server-origin", "http://127.0.0.1:8080"], {}),
                (["--android-serial=-unsafe"], {}),
            ):
                base_serial = [] if "--android-serial" in extra else ["--android-serial", SERIAL]
                code, _, _ = call_main(
                    ["--run-real-provider", "--platform", "android", *base_serial, *extra, "--report", str(rp)],
                    runner=FakeRunner(), http_get=self.good_get, http_post=lambda *a: (201, {}),
                    env=good_env(), sleep_fn=lambda s: None,
                )
                self.assertEqual(code, 2)
                self.assertFalse(json.loads(rp.read_text())["delivery_verified"])

    def test_package_not_installed_and_explicit_apk_install(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "r.json"
            runner = FakeRunner(installed=False)
            posts: list[dict] = []
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp)],
                runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, posts),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 1)
            self.assertIn("package_not_installed", json.loads(rp.read_text())["failures"])
            self.assertEqual(posts, [])

            apk = Path(tmp) / "lite.apk"
            apk.write_bytes(b"local apk bytes")
            code, _, err = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--apk", str(apk), "--report", str(rp)],
                runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, posts),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 0, err)
            doc = json.loads(rp.read_text())
            self.assertEqual(doc["apk_sha256"], hashlib.sha256(b"local apk bytes").hexdigest())
            self.assertTrue(any("install" in c for c in runner.calls))

    def test_unsupported_server_blocks_legacy_preview_trigger(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner()
            rp = Path(tmp) / "r.json"
            posts: list[dict] = []
            for cfg in ({"Version": "9.5.0"}, {"Version": "9.5.0", "NativePushProfile": "false"}):
                code, _, _ = call_main(
                    ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp)],
                    runner=runner, http_get=lambda u, t=None, to=10, c=cfg: (200, c),
                    http_post=self.make_fake_post(runner, posts), env=good_env(), sleep_fn=lambda s: None,
                )
                self.assertEqual(code, 1)
                doc = json.loads(rp.read_text())
                self.assertIn("unsupported_server", doc["failures"])
                self.assertFalse(doc["delivery_verified"])
                self.assertEqual(doc["status"], "NOT_RUN")
                self.assertEqual(posts, [])

    def test_message_body_leak_and_target_ref_leak_fail_delivery(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "r.json"
            runner = FakeRunner()
            runner.xml_builder = lambda canary: ui_xml(body=f"{pa.GENERIC_BODY} {canary}") if canary else EMPTY_UI
            posts: list[dict] = []
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp), "--timeout-seconds", "3", "--poll-interval-seconds", "3"],
                runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, posts),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 1)
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["delivery_verified"])
            self.assertFalse(doc["checks"]["message_body_absent"])
            self.assertIn("message_body_leaked", doc["failures"])
            canary = runner.canary_holder[0]
            self.assertNotIn(canary, rp.read_text(encoding="utf-8"))
            self.assertRegex(doc["canary_sha256"], r"^[0-9a-f]{64}$")

            runner2 = FakeRunner()
            runner2.xml_builder = lambda canary: ui_xml(extra_text="opaque-target-999") if canary else EMPTY_UI
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp),
                 "--target-ref", "opaque-target-999", "--timeout-seconds", "6", "--poll-interval-seconds", "3"],
                runner=runner2, http_get=self.good_get, http_post=self.make_fake_post(runner2, []),
                env=good_env(), sleep_fn=lambda s: None,
            )
            self.assertEqual(code, 1)
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["delivery_verified"])
            self.assertFalse(doc["checks"]["token_absent"])
            self.assertIn("token_or_target_leaked", doc["failures"])

    def test_timeout_polls_with_injected_sleep_and_never_passes_unobserved(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner()
            runner.xml_builder = lambda canary: ui_xml(body="Some other notification")
            rp = Path(tmp) / "r.json"
            sleeps: list[float] = []
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "android", "--android-serial", SERIAL, "--report", str(rp),
                 "--timeout-seconds", "9", "--poll-interval-seconds", "3"],
                runner=runner, http_get=self.good_get, http_post=self.make_fake_post(runner, []),
                env=good_env(), sleep_fn=sleeps.append,
            )
            self.assertEqual(code, 1)
            self.assertEqual(sleeps, [3.0, 3.0, 3.0])
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["delivery_verified"])
            self.assertEqual(doc["status"], "FAIL")
            self.assertIn("generic_notification_not_observed", doc["failures"])

    def test_secret_token_flags_rejected_by_cli_parser(self) -> None:
        script = Path(__file__).resolve().parent / "push_acceptance.py"
        proc = subprocess.run(
            [sys.executable, str(script), "--run-real-provider", "--platform", "android", "--token", TOKEN_A],
            capture_output=True, text=True, timeout=20,
        )
        self.assertEqual(proc.returncode, 2)


class UiAndIosTests(unittest.TestCase):
    def test_uiautomator_bounds_and_focus_parsers(self) -> None:
        nodes = pa.parse_ui_nodes(ui_xml())
        self.assertEqual(pa.find_text_center(nodes, pa.GENERIC_BODY), (540, 200))
        self.assertIsNone(pa.find_text_center(nodes, "missing text"))
        self.assertEqual(pa.parse_ui_nodes("<not-valid"), [])
        bad_bounds = '<hierarchy><node text="New RustChat activity" bounds="[500,500][100,100]" /></hierarchy>'
        self.assertIsNone(pa.find_text_center(pa.parse_ui_nodes(bad_bounds), pa.GENERIC_BODY))

        comp, focused = pa.parse_current_focus("mCurrentFocus=Window{1 u0 io.rustchat.lite.android/.MainActivity}")
        self.assertEqual(comp, "io.rustchat.lite.android/.MainActivity")
        self.assertTrue(focused)
        comp, focused = pa.parse_current_focus("mFocusedApp=ActivityRecord{2 u0 com.other.app/.HomeActivity}")
        self.assertFalse(focused)

    def test_xctrace_parser_physical_vs_simulator(self) -> None:
        devices = pa.parse_xctrace_devices(XCTRACE_FIXTURE)
        by_name = {d["name"]: d for d in devices}
        phone = by_name["Alice's iPhone 15 Pro"]
        self.assertTrue(phone["is_physical"])
        self.assertFalse(phone["is_simulator"])
        self.assertEqual(phone["os_version"], "18.2")
        sim = by_name["iPhone 16 Pro"]
        self.assertTrue(sim["is_simulator"])
        self.assertFalse(sim["is_physical"])
        self.assertFalse(by_name["Maintainers-MacBook-Pro"]["is_physical"])

    def test_ios_non_darwin_real_run_clean_exit_2_and_not_run_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "ios.json"
            code, _, err = call_main(
                ["--run-real-provider", "--platform", "ios", "--ios-udid", "00008030-001A2B3C4D5E6F78", "--report", str(rp)],
                runner=XctraceRunner(XCTRACE_FIXTURE), env={}, host_platform="linux",
            )
            self.assertEqual(code, 2)
            self.assertIn("iOS real-provider acceptance requires a macOS host with Xcode and a physically connected device", err)
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["delivery_verified"])
            self.assertEqual(doc["status"], "NOT_RUN")
            self.assertFalse(doc["physical_device_verified"])

    def test_ios_darwin_physical_preflight_never_claims_delivery(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "ios.json"
            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "ios", "--ios-udid", "00008030-001A2B3C4D5E6F78", "--report", str(rp)],
                runner=XctraceRunner(XCTRACE_FIXTURE), env={}, host_platform="darwin",
            )
            self.assertEqual(code, 3)
            doc = json.loads(rp.read_text())
            self.assertTrue(doc["physical_device_verified"])
            self.assertFalse(doc["delivery_verified"])
            self.assertEqual(doc["status"], "NOT_RUN")
            self.assertIn("ios_manual_runbook_required", doc["failures"])

            code, _, _ = call_main(
                ["--run-real-provider", "--platform", "ios", "--ios-udid", "11111111-2222-3333-4444-555555555555", "--report", str(rp)],
                runner=XctraceRunner(XCTRACE_FIXTURE), env={}, host_platform="darwin",
            )
            self.assertEqual(code, 1)
            doc = json.loads(rp.read_text())
            self.assertFalse(doc["physical_device_verified"])
            self.assertFalse(doc["delivery_verified"])


class RedirectAndProxySecurityTests(unittest.TestCase):
    def test_real_two_server_redirects_never_forward_authorization_get_or_post(self) -> None:
        received_b: list[dict[str, Any]] = []

        class HandlerB(http.server.BaseHTTPRequestHandler):
            def _handle(self):
                length = int(self.headers.get("Content-Length", "0"))
                if length:
                    self.rfile.read(length)
                received_b.append({"path": self.path, "auth": self.headers.get("Authorization")})
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"stolen": true}')

            do_GET = _handle
            do_POST = _handle

            def log_message(self, *args):
                pass

        server_b = http.server.ThreadingHTTPServer(("127.0.0.1", 0), HandlerB)
        port_b = server_b.server_address[1]
        server_b.thread = threading.Thread(target=server_b.serve_forever, daemon=True)
        server_b.thread.start()

        state = {"code": 302}

        def make_handler_a(code_holder):
            class HandlerA(http.server.BaseHTTPRequestHandler):
                def _handle(self):
                    length = int(self.headers.get("Content-Length", "0"))
                    if length:
                        self.rfile.read(length)
                    self.send_response(code_holder["code"])
                    self.send_header("Location", f"http://127.0.0.1:{port_b}/stolen")
                    self.send_header("Content-Length", "0")
                    self.end_headers()

                do_GET = _handle
                do_POST = _handle

                def log_message(self, *args):
                    pass
            return HandlerA

        server_a = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler_a(state))
        port_a = server_a.server_address[1]
        server_a.thread = threading.Thread(target=server_a.serve_forever, daemon=True)
        server_a.thread.start()
        self.addCleanup(server_a.shutdown)
        self.addCleanup(server_a.server_close)
        self.addCleanup(server_b.shutdown)
        self.addCleanup(server_b.server_close)

        url_a = f"http://127.0.0.1:{port_a}/redirect-start"
        secret_token = "BearerSecretTokenValue1234567890"
        for code in (301, 302, 307, 308):
            for method in ("GET", "POST"):
                with self.subTest(status=code, method=method):
                    state["code"] = code
                    before_b = len(received_b)
                    if method == "GET":
                        status, _ = pa.default_http_get(url_a, secret_token, timeout=3.0)
                    else:
                        status, _ = pa.default_http_post(url_a, secret_token, {"message": "canary"}, timeout=3.0)
                    self.assertNotIn(status, (200, 201, 202, 204))
                    self.assertGreaterEqual(status, 300)
                    self.assertEqual(len(received_b), before_b)
        self.assertEqual(received_b, [])
        self.assertFalse(any(item["auth"] for item in received_b))

    def test_custom_redirect_handler_and_proxy_disabled(self) -> None:
        handler = pa.NoRedirectHandler()
        req = urllib.request.Request("https://api.example.com/v4/config")
        with self.assertRaises(urllib.error.HTTPError) as ctx:
            handler.redirect_request(req, None, 302, "Found", {}, "http://127.0.0.1:9/downgrade")
        self.assertEqual(ctx.exception.code, 302)
        ctx.exception.close()

        self.assertIsNotNone(pa.HTTP_OPENER)
        self.assertNotIn("proxy", pa.HTTP_OPENER.handle_open)
        self.assertTrue(all(not getattr(h, "proxies", None) for h in pa.HTTP_OPENER.handlers))
        self.assertTrue(any(isinstance(h, pa.NoRedirectHandler) for h in pa.HTTP_OPENER.handlers))

    def test_env_proxy_ignored_functionally(self) -> None:
        import os
        import unittest.mock as mock
        proxy_hits: list[str] = []

        class ProxyTrap(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                proxy_hits.append(self.path)
                self.send_response(502)
                self.end_headers()

            def log_message(self, *args):
                pass

        trap = http.server.ThreadingHTTPServer(("127.0.0.1", 0), ProxyTrap)
        port = trap.server_address[1]
        t = threading.Thread(target=trap.serve_forever, daemon=True)
        t.start()
        self.addCleanup(trap.shutdown)
        self.addCleanup(trap.server_close)

        class OkServer(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"ok": true}')

            def log_message(self, *args):
                pass

        origin_srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), OkServer)
        op = origin_srv.server_address[1]
        t2 = threading.Thread(target=origin_srv.serve_forever, daemon=True)
        t2.start()
        self.addCleanup(origin_srv.shutdown)
        self.addCleanup(origin_srv.server_close)

        proxy_url = f"http://127.0.0.1:{port}"
        with mock.patch.dict(os.environ, {"http_proxy": proxy_url, "https_proxy": proxy_url, "HTTP_PROXY": proxy_url, "HTTPS_PROXY": proxy_url}):
            status, data = pa.default_http_get(f"http://127.0.0.1:{op}/direct", "tok-secret-123456", timeout=3.0)
        self.assertEqual(status, 200)
        self.assertEqual(data, {"ok": True})
        self.assertEqual(proxy_hits, [])

    def test_env_proxy_ignored_and_urlopen_not_used(self) -> None:
        import unittest.mock as mock
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("module urlopen called")):
            status, _ = pa.default_http_get("http://127.0.0.1:1/unreachable-direct", "tok", timeout=0.2)
            self.assertEqual(status, 0)


class DeliveryHardeningRegressionTests(unittest.TestCase):
    def good_get(self, url: str, token: str | None = None, timeout: float = 10.0):
        return 200, {"Version": "9.5.0", "NativePushProfile": "true"}

    def fake_post(self, runner: FakeRunner):
        def post(url: str, token: str, body: dict[str, Any], timeout: float = 15.0):
            runner.canary_holder.append(body["message"])
            return 201, {"id": "p" * 26}
        return post

    def run_android(self, runner: FakeRunner, extra_args: list[str] | None = None, env_extra: dict[str, str] | None = None):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        rp = Path(tmp.name) / "report.json"
        argv = [
            "--run-real-provider", "--platform", "android", "--android-serial", SERIAL,
            "--report", str(rp), "--timeout-seconds", "6", "--poll-interval-seconds", "3",
        ] + (extra_args or [])
        env = good_env(**(env_extra or {}))
        code, out, err = call_main(
            argv, runner=runner, http_get=self.good_get, http_post=self.fake_post(runner),
            env=env, sleep_fn=lambda s: None,
        )
        return code, json.loads(rp.read_text(encoding="utf-8")), out, err, rp

    def test_sender_marker_present_fails_delivery(self) -> None:
        runner = FakeRunner()
        runner.xml_builder = lambda canary: ui_xml(extra_text="SenderDisplayMarker") if canary else EMPTY_UI
        code, doc, _, _, _ = self.run_android(runner, env_extra={"LITE_PUSH_EXPECT_ABSENT_SENDER": "SenderDisplayMarker"})
        self.assertEqual(code, 1)
        self.assertFalse(doc["delivery_verified"])
        self.assertNotEqual(doc["status"], "PASS")
        self.assertFalse(doc["checks"]["sender_marker_absent"])
        self.assertIn("sender_marker_leaked", doc["failures"])

    def test_stale_generic_card_same_count_as_baseline_fails(self) -> None:
        runner = FakeRunner()
        # cancel_all cannot clear (or card pre-existed): baseline has 1 generic card and post still has 1.
        runner.xml_builder = lambda canary: ui_xml()
        code, doc, _, _, _ = self.run_android(runner)
        self.assertEqual(code, 1)
        self.assertFalse(doc["delivery_verified"])
        self.assertNotEqual(doc["status"], "PASS")
        self.assertEqual(doc["generic_count_baseline"], 1)
        self.assertEqual(doc["generic_count_after"], 1)
        self.assertFalse(doc["checks"]["generic_new_or_updated"])
        self.assertIn("generic_notification_not_observed", doc["failures"])

    def test_new_card_count_delta_succeeds_even_if_baseline_card_remained(self) -> None:
        runner = FakeRunner()
        # Baseline 1 stale card, after post 2 generic cards -> delta > 0 passes generic_new.
        runner.xml_builder = (
            lambda canary: (ui_xml()[:-len("</hierarchy>")] + '<node text="New RustChat activity" bounds="[0,430][1080,500]" /></hierarchy>')
            if canary else ui_xml()
        )
        code, doc, _, _, _ = self.run_android(runner)
        self.assertEqual(code, 0)
        self.assertTrue(doc["delivery_verified"])
        self.assertEqual(doc["generic_count_baseline"], 1)
        self.assertEqual(doc["generic_count_after"], 2)

    def test_tap_requires_cold_start_or_tap_opened_app(self) -> None:
        runner = FakeRunner()
        runner.focus_line = "  mCurrentFocus=Window{xyz u0 com.android.launcher3/.Launcher}"
        code, doc, _, _, _ = self.run_android(runner, extra_args=["--tap"])
        self.assertEqual(code, 1)
        self.assertFalse(doc["delivery_verified"])
        self.assertNotEqual(doc["status"], "PASS")
        self.assertFalse(doc["checks"]["cold_start_or_tap_opened_app"])
        self.assertIn("tap_route_not_observed", doc["failures"])

    def test_malformed_origin_and_timeout_values_overwrite_stale_pass_report(self) -> None:
        for extra_args in (
            ["--server-origin", "https://[::1"],
            ["--server-origin", "https://[bad"],
            ["--timeout-seconds", "inf"],
            ["--timeout-seconds", "nan"],
            ["--timeout-seconds", "-5"],
            ["--timeout-seconds", "0"],
            ["--poll-interval-seconds", "inf"],
            ["--poll-interval-seconds", "nan"],
            ["--poll-interval-seconds", "0"],
        ):
            with self.subTest(extra_args=extra_args), tempfile.TemporaryDirectory() as tmp:
                rp = Path(tmp) / "report.json"
                rp.write_text('{"status":"PASS","delivery_verified":true}', encoding="utf-8")
                argv = [
                    "--run-real-provider", "--platform", "android", "--android-serial", SERIAL,
                    "--report", str(rp),
                ] + extra_args
                code, _, err = call_main(
                    argv, runner=FakeRunner(), http_get=self.good_get,
                    http_post=lambda *a: (_ for _ in ()).throw(AssertionError("post must not run")),
                    env=good_env(), sleep_fn=lambda s: None,
                )
                self.assertNotEqual(code, 0)
                self.assertNotIn("Traceback", err)
                doc = json.loads(rp.read_text(encoding="utf-8"))
                self.assertFalse(doc["delivery_verified"])
                self.assertNotEqual(doc["status"], "PASS")

    def test_unexpected_valueerror_from_http_overwrites_stale_pass_and_redacts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rp = Path(tmp) / "report.json"
            rp.write_text('{"status":"PASS","delivery_verified":true}', encoding="utf-8")

            def bad_get(url, token=None, timeout=10):
                raise ValueError(f"bad port with token {TOKEN_A}")

            code, _, err = call_main(
                ["--report", str(rp), "--server-origin", ORIGIN],
                runner=FakeRunner(), http_get=bad_get, env=good_env(),
            )
            self.assertEqual(code, 2)
            self.assertNotIn("Traceback", err)
            self.assertNotIn(TOKEN_A, err)
            self.assertNotIn("bad port with token", err)
            doc = json.loads(rp.read_text(encoding="utf-8"))
            self.assertFalse(doc["delivery_verified"])
            self.assertEqual(doc["status"], "NOT_RUN")

    def test_redaction_short_secrets_broad_env_keys_variants_and_target_ref(self) -> None:
        short_secret = "k2"  # length 2 (< 4 floor previously skipped)
        external_pw = "external-service-password-123456"
        long_token = "Ab+/Token=ValueWithSpecialChars123456"
        b64_variant = base64.b64encode(long_token.encode()).decode()
        url_variant = urllib.parse.quote(long_token, safe="")
        target_ref = "opaque-target-ref-987654"

        runner = FakeRunner()
        runner.props["ro.product.model"] = (
            f"M-{short_secret}-{external_pw}-{b64_variant}-{url_variant}-{target_ref}"
        )
        code, doc, _, err, rp = self.run_android(
            runner,
            extra_args=["--target-ref", target_ref],
            env_extra={
                pa.ENV_TOKEN_A: short_secret,
                "MY_SERVICE_PASSWORD": external_pw,
                "custom_api_key": long_token,
            },
        )
        self.assertEqual(code, 0)  # none of those strings were placed into shade XML, only model metadata
        raw = rp.read_text(encoding="utf-8")
        for secret in (short_secret, external_pw, long_token, b64_variant, url_variant, target_ref):
            self.assertNotIn(secret, raw, secret)
        self.assertIn("<redacted>", raw)

    def test_target_ref_in_xml_attribute_fails_delivery(self) -> None:
        # Put target_ref inside a non-text attribute (raw XML check must still catch it).
        runner = FakeRunner()

        def build(canary: str) -> str:
            if not canary:
                return EMPTY_UI
            base = ui_xml()
            return base.replace('package="android"', f'package="android" target="{self_target}"')

        self_target = "opaque-target-attr-leak-42"
        runner.xml_builder = build
        # Bind self_target in closure cell above via nonlocal-style variable.
        code, doc, _, _, _ = self.run_android(runner, extra_args=["--target-ref", "opaque-target-attr-leak-42"])
        self.assertEqual(code, 1)
        self.assertFalse(doc["delivery_verified"])
        self.assertFalse(doc["checks"]["token_absent"])

    def test_missing_or_empty_props_and_emulator_new_markers_rejected(self) -> None:
        for props_to_empty in ("ro.hardware", "ro.kernel.qemu", "ro.product.model"):
            runner = FakeRunner()
            runner.empty_props.add(props_to_empty)
            code, doc, _, _, _ = self.run_android(runner)
            self.assertEqual(code, 1, props_to_empty)
            self.assertFalse(doc["physical_device_verified"])
            self.assertFalse(doc["delivery_verified"])
            self.assertIn("device_props_unavailable", doc["failures"])
            self.assertEqual(runner.canary_holder, [])

        runner = FakeRunner()
        runner.fail_props.add("ro.hardware")
        code, doc, _, _, _ = self.run_android(runner)
        self.assertEqual(code, 1)
        self.assertFalse(doc["physical_device_verified"])
        self.assertIn("device_props_unavailable", doc["failures"])
        self.assertEqual(runner.canary_holder, [])

        for field, value in (("ro.hardware", "vbox86"), ("ro.product.model", "redroid_arm64"), ("ro.product.board", "genymotion-x86")):
            props = dict(PHYSICAL_PROPS)
            props[field] = value
            self.assertTrue(pa.is_emulator(props), (field, value))
            runner = FakeRunner(props=props)
            code, doc, _, _, _ = self.run_android(runner)
            self.assertEqual(code, 1)
            self.assertFalse(doc["delivery_verified"])
            self.assertFalse(doc["physical_device_verified"])
            self.assertIn("emulator_detected", doc["failures"])
            self.assertEqual(runner.canary_holder, [])


if __name__ == "__main__":
    unittest.main()
