#!/usr/bin/env python3
"""Stdlib unittest coverage for live_acceptance and live_acceptance_runners (no Docker or device needed)."""
from __future__ import annotations

import base64
import contextlib
import io
import json
import os
import socket
import stat
import sys
import tempfile
import unittest
import urllib.error
import urllib.request
import uuid
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import live_acceptance as la  # noqa: E402
import live_acceptance_runners as runners  # noqa: E402


def make_jwt(sub: str, sid: str) -> str:
    def b64(obj) -> str:
        return base64.urlsafe_b64encode(json.dumps(obj).encode()).rstrip(b"=").decode()
    return f"{b64({'alg': 'HS256', 'typ': 'JWT'})}.{b64({'sub': sub, 'sid': sid, 'exp': 9999999999})}.sigpart"


def sample_fixtures() -> dict:
    return {
        "user_a": {"username": "user_a", "email": "a@example.invalid", "password": "PwA-Secret-123!",
                   "id": "a" * 26, "uuid": "11111111-1111-4111-8111-111111111111", "token": "tok-user-a-secret"},
        "user_b": {"username": "user_b", "email": "b@example.invalid", "password": "PwB-Secret-456!",
                   "id": "b" * 26, "uuid": "22222222-2222-4222-8222-222222222222", "token": "tok-user-b-secret"},
        "team_id": "t" * 26, "public_channel_id": "p" * 26, "private_channel_id": "q" * 26, "dm_channel_id": "d" * 26,
        "admin_token": "tok-admin-secret", "admin_user": "admin@example.invalid", "admin_password": "Admin-Pw-789!",
        "oidc": {"issuer": "http://127.0.0.1:5556/dex", "email": "oidc@example.invalid", "username": "oidcuser",
                 "password": "Oidc-Pw-Secret-1"},
    }


class FakeManager:
    def __init__(self):
        self.base_url = "http://127.0.0.1:18099"
        self.calls = []
        self.psql_result = None
        self.paused = False

    def is_healthy(self):
        return True

    def psql(self, sql, timeout=20.0):
        self.calls.append(("psql", sql))
        if self.psql_result is not None:
            return self.psql_result
        return ""

    def redis_cli(self, *args, timeout=15.0):
        self.calls.append(("redis", args))
        return "1\n"

    def stop(self):
        self.calls.append(("stop",))

    def start(self):
        self.calls.append(("start",))

    def restart(self):
        self.calls.append(("restart",))

    def pause(self):
        self.paused = True
        self.calls.append(("pause",))

    def unpause(self):
        self.paused = False
        self.calls.append(("unpause",))


class PortAndSecretTests(unittest.TestCase):
    def test_allocate_ports_distinct_and_bindable(self):
        ports = la.allocate_ports(5)
        self.assertEqual(len(ports), 5)
        self.assertEqual(len(set(ports)), 5)
        for p in ports:
            self.assertTrue(1024 <= p <= 65535)
            s = socket.socket()
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.bind(("127.0.0.1", p))
            s.close()

    def test_password_policy_charset(self):
        for _ in range(5):
            pw = la.gen_password()
            self.assertTrue(pw.startswith("LiteAcc-"))
            self.assertTrue(any(c.islower() for c in pw) and any(c.isupper() for c in pw))
            self.assertTrue(any(c.isdigit() for c in pw) and "!" in pw)
            self.assertGreater(len(pw), 24)

    def test_scrub_overlapping_secrets_and_bearer_and_jwt(self):
        t1, t2 = "tok-short-abc", "tok-short-abc-EXTENDED-999"
        cap = "cap_SECRET_value_12345"
        pw = "LiteAcc-pw-7788!aA1"
        jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1dWlkIn0.signaturepart123"
        text = f"{t1} and {t2} and {cap} and {pw} Authorization: Bearer {t2} jwt={jwt} end"
        out = la.scrub(text, [t1, t2, cap, pw])
        for s in (t1, t2, cap, pw, jwt, "signaturepart123"):
            self.assertNotIn(s, out)
        self.assertNotIn("tok-short-abc", out)
        self.assertGreaterEqual(out.count("<redacted>"), 5)

    def test_save_report_writes_mode_0600_and_no_secrets(self):
        with tempfile.TemporaryDirectory() as td:
            report = {"pass": 1, "fail": 0, "skip": 0,
                      "notes": f"token=tok-user-a-secret pw=PwA-Secret-123! cap=cap-secret-xyz"}
            p = la.save_report(td, report, ["tok-user-a-secret", "PwA-Secret-123!", "cap-secret-xyz"])
            raw = Path(p).read_text()
            for s in ("tok-user-a-secret", "PwA-Secret-123!", "cap-secret-xyz"):
                self.assertNotIn(s, raw)
            self.assertEqual(stat.S_IMODE(os.stat(p).st_mode), 0o600)

    def test_write_private_text_mode_0600(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "secret.txt"
            la.write_private_text(p, "hello")
            self.assertEqual(stat.S_IMODE(os.stat(p).st_mode), 0o600)


class ComposeTests(unittest.TestCase):
    def setUp(self):
        self.sec = la.make_runtime_secrets()
        self.ports = {"backend": 19101, "postgres": 19102, "redis": 19103, "s3": 19104, "dex": 19105}

    def test_compose_unique_project_loopback_ports_and_defaults(self):
        y1 = la.build_compose_yaml("lite-acc-aaa11111", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        y2 = la.build_compose_yaml("lite-acc-bbb22222", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        self.assertIn('REALTIME_REPLAY_ENABLED: "false"', y1)
        self.assertNotIn("name: lite-", y1)
        self.assertNotIn("container_name:", y1)
        for line in y1.splitlines():
            if line.strip().startswith("- ") and "127.0.0.1:" in line:
                self.assertTrue(line.strip().startswith('- "127.0.0.1:'), line)
            self.assertNotIn('"0.0.0.0:', line)
        self.assertEqual(y1, y2)  # same YAML body is safe: Compose scopes names via -p and never uses fixed network/volume names
        with tempfile.TemporaryDirectory() as tda, tempfile.TemporaryDirectory() as tdb:
            ma = la.DockerBackendManager("lite-acc-aaa11111", Path(tda), la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec, enable_dex=False)
            mb = la.DockerBackendManager("lite-acc-bbb22222", Path(tdb), la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec, enable_dex=False)
            self.assertNotEqual(ma._compose_argv("ps"), mb._compose_argv("ps"))
        y_replay = la.build_compose_yaml("lite-acc-aaa11111", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec, replay_enabled=True)
        self.assertIn('REALTIME_REPLAY_ENABLED: "true"', y_replay)

    def test_compose_docker_compose_config_validates(self):
        y = la.build_compose_yaml("lite-acc-val12345", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        import subprocess
        p = subprocess.run(["docker", "compose", "-f", "/dev/stdin", "config", "--quiet"], input=y, text=True, capture_output=True)
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_invalid_project_names_rejected(self):
        for bad in ("lite-e2e", "lite-e2e-1", "lite-acc-", "lite-acc-abc", "../lite-acc-aaa", 'lite-acc-abc"injection', "rustchat"):
            with self.assertRaises(ValueError):
                la.build_compose_yaml(bad, la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        with self.assertRaises(ValueError):
            la.build_compose_yaml("lite-acc-valid123", "img\n  malicious: true", self.ports, self.sec)

    def test_docker_manager_cleanup_only_own_project_down_v(self):
        with tempfile.TemporaryDirectory() as td:
            mgr = la.DockerBackendManager("lite-acc-own12345", Path(td), la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec, enable_dex=False)
            captured = []
            def fake_run(argv, **kwargs):
                captured.append(argv)
                return type("CP", (), {"returncode": 0, "stdout": "", "stderr": ""})()
            with mock.patch.object(la.subprocess, "run", side_effect=fake_run):
                mgr.cleanup()
            self.assertTrue(captured)
            argv = captured[0]
            self.assertEqual(argv[:2], ["docker", "compose"])
            self.assertIn("lite-acc-own12345", argv)
            self.assertIn("down", argv)
            self.assertIn("-v", argv)
            self.assertIn("--remove-orphans", argv)
            self.assertNotIn("lite-e2e", argv)

    def test_runtime_dir_and_files_permissions(self):
        with tempfile.TemporaryDirectory() as td:
            os.chmod(td, 0o700)
            d = la.make_dex_settings("http://127.0.0.1:19101", 19105)
            mgr = la.DockerBackendManager("lite-acc-perm1234", Path(td), la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec,
                                          enable_dex=True, dex_settings=d)
            self.assertEqual(stat.S_IMODE(os.stat(mgr.compose_path).st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(os.stat(Path(td) / "dex.yaml").st_mode), 0o600)


class ControlServerTests(unittest.TestCase):
    def setUp(self):
        self.mgr = FakeManager()
        self.fixtures = sample_fixtures()
        self.srv = la.ControlServer(self.mgr, self.fixtures, cap="test-cap-secret-abcdef")

    def tearDown(self):
        self.srv.stop()

    def test_unknown_actions_rejected_without_side_effects(self):
        for payload in ({"action": "rm_rf"}, {"action": "docker_stop_project", "project": "lite-e2e"}, {}, {"action": 123}):
            status, body = self.srv.execute(payload)
            self.assertEqual(status, 400)
            self.assertFalse(body["ok"])
        self.assertEqual(self.mgr.calls, [])

    def test_expire_session_sql_uuid_validation_and_injection_rejected(self):
        sid_a = "aaaaaaaa-1111-4111-8111-111111111111"
        for bad_sid in ("' OR '1'='1", "aaaaaaaa-1111-4111-8111-111111111111'; DROP TABLE user_sessions;--",
                        "not-a-uuid", "", "11111111_1111_4111_8111_111111111111"):
            status, body = self.srv.execute({"action": "expire_session", "session_id": bad_sid, "user": "a"})
            self.assertEqual(status, 400, bad_sid)
            self.assertFalse(body["ok"])
        self.assertEqual(self.mgr.calls, [])
        self.assertFalse(la.UUID_RE.match("aaaaaaaa-1111-4111-8111-111111111111';--"))

    def test_expire_session_outsider_and_forged_jwt_rejected(self):
        sid = str(uuid.uuid4())
        outsider_uuid = str(uuid.uuid4())
        self.mgr.psql_result = outsider_uuid + "\n"
        s1, _ = self.srv.execute({"action": "expire_session", "session_id": sid, "user": "admin"})
        s2, _ = self.srv.execute({"action": "expire_session", "session_id": sid, "user_id": outsider_uuid})
        forged = make_jwt(outsider_uuid, sid)
        s3, b3 = self.srv.execute({"action": "expire_session", "token": forged})
        self.assertEqual((s1, s2, s3), (403, 403, 403))
        self.assertEqual(b3["error"], "user_not_allowed")
        self.assertEqual(self.mgr.calls, [])

    def test_expire_session_success_parameterized_uuid_sql_and_redis_del(self):
        sid = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa"
        self.mgr.psql_result = sid + "\n"
        status, body = self.srv.execute({"action": "expire_session", "token": make_jwt(self.fixtures["user_a"]["uuid"], sid)})
        self.assertEqual((status, body), (200, {"ok": True}))
        kinds = [c[0] for c in self.mgr.calls]
        self.assertEqual(kinds, ["psql", "redis"])
        sql = self.mgr.calls[0][1]
        self.assertIn(f"WHERE id = '{sid}' AND user_id = '{self.fixtures['user_a']['uuid']}'", sql)
        self.assertEqual(self.mgr.calls[1][1], ("DEL", f"sess:{sid}"))
        self.assertNotIn("token", body)
        self.assertNotIn(self.fixtures["user_a"]["uuid"], json.dumps(body))

    def test_expire_session_mismatch_user_and_sid_owner_rejected(self):
        sid = str(uuid.uuid4())
        status, _ = self.srv.execute({"action": "expire_session", "session_id": sid, "user": "a"})
        # SQL WHERE includes A's uuid so B's row is never matched; 0 rows returned -> 404 session_not_found.
        self.assertEqual(status, 404)
        self.assertIn(self.fixtures["user_a"]["uuid"], self.mgr.calls[0][1])
        st2, b2 = self.srv.execute({"action": "expire_session", "session_id": sid, "user": "b", "token": make_jwt(self.fixtures["user_a"]["uuid"], sid)})
        self.assertEqual((st2, b2["error"]), (403, "user_not_allowed"))

    def test_revoke_all_sessions_only_fixture_users(self):
        with mock.patch.object(la, "http_api", return_value=(200, {}, {"status": "OK"})) as m_http:
            s1, _ = self.srv.execute({"action": "revoke_all_sessions", "user": "a"})
            s2, _ = self.srv.execute({"action": "revoke_all_sessions", "user": "b"})
            s3, _ = self.srv.execute({"action": "revoke_all_sessions", "user": "admin"})
            s4, _ = self.srv.execute({"action": "revoke_all_sessions", "user_id": str(uuid.uuid4())})
        self.assertEqual((s1, s2, s3, s4), (200, 200, 403, 403))
        urls = [c.args[2] for c in m_http.call_args_list if len(c.args) > 2 and str(c.args[2]).endswith("/sessions/revoke/all")]
        self.assertEqual(len(urls), 2)
        self.assertIn(f"/api/v4/users/{'a' * 26}/sessions/revoke/all", urls)
        self.assertIn(f"/api/v4/users/{'b' * 26}/sessions/revoke/all", urls)

    def test_http_server_auth_body_cap_and_constant_time_cap_check(self):
        self.srv.start()
        url = self.srv.url

        def raw_post(data: bytes, cap: str | None, header_override: str | None = None):
            headers = {"Content-Type": "application/json"}
            if cap is not None:
                headers["Authorization"] = "Bearer " + cap
            if header_override is not None:
                headers["Content-Length"] = header_override
            req = urllib.request.Request(url, data=data, headers=headers, method="POST")
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    return r.status, json.loads(r.read().decode())
            except urllib.error.HTTPError as e:
                return e.code, json.loads(e.read().decode() or "{}")

        code_no, _ = raw_post(b'{"action":"health"}', None)
        code_bad, _ = raw_post(b'{"action":"health"}', "test-cap-secret-abcdeFX")
        code_ok, body_ok = raw_post(b'{"action":"health"}', "test-cap-secret-abcdef")
        code_big, _ = raw_post(b'{"action":"health"}', "test-cap-secret-abcdef", header_override="17000")
        code_json, _ = raw_post(b'not json{', "test-cap-secret-abcdef")
        self.assertEqual(code_no, 401)
        self.assertEqual(code_bad, 401)
        self.assertEqual((code_ok, body_ok["ok"]), (200, True))
        self.assertEqual(code_big, 413)
        self.assertEqual(code_json, 400)
        self.assertNotIn("test-cap-secret-abcdef", json.dumps(body_ok))


class CommandAndParserTests(unittest.TestCase):
    def setUp(self):
        self.fixtures = sample_fixtures()
        self.cap = "control-cap-SECRET-99999"

    def test_am_instrument_args_and_redacted_dry_run(self):
        env_map = runners.build_android_env_map(self.fixtures, "http://10.0.2.2:18080", "http://10.0.2.2:19000/control",
                                                self.cap, smoke_token="smoke-jwt-secret-xyz", include_smoke=True)
        args = runners.build_am_instrument_args(runners.method_filter("LiveAdvancedSessionReplayBackendTest", runners.ADVANCED_METHODS), env_map)
        self.assertIn("-r", args)
        self.assertEqual(args[-1], f"{runners.TEST_PKG}/{runners.ANDROID_RUNNER}")
        adb_argv = runners.build_adb_argv("adb", args)
        self.assertEqual(adb_argv[0:2], ["adb", "shell"])
        joined_argv = " ".join(adb_argv)
        # argv itself contains secrets for instrumentation (necessary); formatted dry-run/log output must not.
        redacted = runners.format_redacted_command(adb_argv, list(env_map.values()) + [self.cap])
        for secret in (self.cap, "PwA-Secret-123!", "PwB-Secret-456!", "smoke-jwt-secret-xyz"):
            self.assertIn(secret, joined_argv)
            self.assertNotIn(secret, redacted)
        # Also test redaction of token/cap strings even without passing secret list:
        redacted2 = runners.format_redacted_command(adb_argv)
        for secret in (self.cap, "PwA-Secret-123!", "PwB-Secret-456!", "smoke-jwt-secret-xyz"):
            self.assertNotIn(secret, redacted2)

    def test_adb_argv_quotes_shell_metachars(self):
        argv = runners.build_adb_argv("adb", ["shell", "am", "instrument", "-e", "LITE_LIVE_PASS_A", "pa'ss $(touch /tmp/x)!"])
        self.assertEqual(argv[:2], ["adb", "shell"])
        self.assertTrue(any("'\"'\"'" in a for a in argv), argv)

    def test_map_emulator_url(self):
        self.assertEqual(runners.map_emulator_url("http://127.0.0.1:18065"), "http://10.0.2.2:18065")
        self.assertEqual(runners.map_emulator_url("http://localhost:3000"), "http://10.0.2.2:3000")
        self.assertEqual(runners.map_emulator_url("https://example.com"), "https://example.com")

    def test_parse_instrumentation_raw_and_unrun_not_counted_pass(self):
        cls = runners.cls_name("LiveAuthBackendTest")
        m_pass, m_fail, m_skip, m_missing = "passM", "failM", "skipM", "missingM"
        raw = "\n".join([
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_pass}",
            "INSTRUMENTATION_STATUS_CODE: 1",
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_pass}",
            "INSTRUMENTATION_STATUS_CODE: 0",
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_fail}",
            "INSTRUMENTATION_STATUS_CODE: 1",
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_fail}",
            "INSTRUMENTATION_STATUS: stack=java.lang.AssertionError at tok-user-a-secret line",
            "INSTRUMENTATION_STATUS_CODE: -2",
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_skip}",
            "INSTRUMENTATION_STATUS_CODE: 1",
            f"INSTRUMENTATION_STATUS: class={cls}",
            f"INSTRUMENTATION_STATUS: test={m_skip}",
            "INSTRUMENTATION_STATUS_CODE: -3",
            "INSTRUMENTATION_CODE: 0",
        ])
        parsed = runners.parse_instrumentation_raw(raw)
        summary = runners.summarize_tests(parsed["tests"], [(cls, m) for m in (m_pass, m_fail, m_skip, m_missing)],
                                          ["tok-user-a-secret"])
        self.assertEqual((summary["pass"], summary["fail"], summary["skip"]), (1, 2, 1))
        self.assertFalse(summary["ok"])
        statuses = {t["method"]: t["status"] for t in summary["tests"]}
        self.assertEqual(statuses[m_missing], "fail")
        self.assertEqual(statuses[m_skip], "skip")
        blob = json.dumps(summary)
        self.assertNotIn("tok-user-a-secret", blob)

        only_skip = runners.summarize_tests({(cls, m_skip): {"status": "skip", "detail": ""}}, [(cls, m_skip)])
        self.assertEqual((only_skip["pass"], only_skip["fail"], only_skip["skip"]), (0, 0, 1))
        self.assertFalse(only_skip["ok"])

    def test_android_expected_batches_method_lists_match_test_sources(self):
        # Guard against drift between hardcoded runner method lists and actual @Test declarations on main.
        src_root = Path(__file__).resolve().parents[1] / "android" / "app" / "src" / "androidTest" / "java" / "io" / "rustchat" / "lite" / "android"
        import re
        def methods_of(fname):
            text = (src_root / fname).read_text()
            return set(re.findall(r"@Test\s+fun\s+([A-Za-z0-9_]+)", text))
        self.assertEqual(set(runners.AUTH_ONLINE_METHODS + [runners.AUTH_PHASE1, runners.AUTH_PHASE2, runners.AUTH_PHASE3]),
                         methods_of("LiveAuthBackendTest.kt"))
        self.assertEqual(set(runners.MESSAGING_METHODS), methods_of("LiveMessagingBackendTest.kt"))
        self.assertEqual(set(runners.WS_METHODS + [runners.WS_RESTART_METHOD]), methods_of("LiveWsSyncBackendTest.kt"))
        self.assertEqual(set(runners.ADVANCED_METHODS), methods_of("LiveAdvancedSessionReplayBackendTest.kt"))
        self.assertTrue(set(runners.APP_STATE_LIVE_METHODS).issubset(methods_of("LiteAppStateTest.kt")))
        self.assertTrue(set(runners.SMOKE_LIVE_METHODS).issubset(methods_of("BackendTransportSmokeTest.kt")))

    def test_xcodebuild_args_env_and_no_scheme_secret_leak(self):
        ios_env = runners.build_ios_env_map(self.fixtures, "http://127.0.0.1:18065", "http://127.0.0.1:19000/control", self.cap)
        cmd = runners.build_xcodebuild_cmd("/repo/mobile/ios/RustChatLite.xcodeproj", "SIM-UUID-123",
                                           "/tmp/dd", "/tmp/res.xcresult")
        cmd_str = " ".join(cmd)
        for secret in (self.cap, "PwA-Secret-123!", "PwB-Secret-456!", "Oidc-Pw-Secret-1"):
            self.assertNotIn(secret, cmd_str)
        self.assertIn("-only-testing:RustChatLiteTests/LiveBackendJourneyTests", cmd)
        self.assertIn("CODE_SIGNING_ALLOWED=NO", cmd)
        self.assertIn("-resultBundlePath", cmd)
        env = runners.build_simctl_child_env({"PATH": "/usr/bin"}, ios_env)
        self.assertEqual(env["PATH"], "/usr/bin")
        self.assertEqual(env["SIMCTL_CHILD_LITE_LIVE_CONTROL_CAP"], self.cap)
        self.assertEqual(env["SIMCTL_CHILD_LITE_LIVE_PASS_A"], "PwA-Secret-123!")
        self.assertEqual(env["SIMCTL_CHILD_LITE_OIDC_PASS"], "Oidc-Pw-Secret-1")
        with self.assertRaises(ValueError):
            runners.build_simctl_child_env({}, {"NON_LITE_KEY": "x"})

    def test_parse_and_summarize_xcodebuild_skips_failures_and_missing(self):
        names = [f"-[RustChatLiteTests.LiveBackendJourneyTests {m}]" for m in runners.IOS_METHODS]
        lines = [f"Test Case '{n}' passed (1.234 seconds)." for n in names]
        found = runners.parse_xcodebuild_output("\n".join(lines))
        ok_sum = runners.summarize_ios(found, 0, [], [])
        self.assertEqual((ok_sum["pass"], ok_sum["fail"], ok_sum["skip"]), (5, 0, 0))
        self.assertTrue(ok_sum["ok"])

        skip_lines = lines[:-1] + [f"Test Case '{names[-1]}' skipped (0.1 seconds)."]
        sk = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(skip_lines)), 0, [], [])
        self.assertEqual((sk["pass"], sk["fail"], sk["skip"]), (4, 0, 1))
        self.assertFalse(sk["ok"])

        missing = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(lines[:4])), 0, [], [])
        self.assertEqual((missing["pass"], missing["fail"]), (4, 1))
        self.assertFalse(missing["ok"])

        nonzero = runners.summarize_ios(found, 1, [], [])
        self.assertFalse(nonzero["ok"])

    def test_pick_simulator_id(self):
        data = {"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-17-0": [
            {"udid": "IPAD", "name": "iPad Pro", "isAvailable": True},
            {"udid": "OLD", "name": "iPhone 15", "isAvailable": False},
            {"udid": "GOOD", "name": "iPhone 16", "isAvailable": True},
        ]}}
        self.assertEqual(runners.pick_simulator_id(data), "GOOD")



    def test_external_sso_registration_and_fixture_allowlist(self):
        args = la.build_parser().parse_args(["android", "--backend-url", "http://127.0.0.1:1"])
        with mock.patch.object(la, "http_api", return_value=(200, {}, {"id": "sso-1"})) as m_http:
            fixtures = {"admin_token": "admin-tok"}
            out = la.apply_external_oidc_args(args, fixtures, "http://127.0.0.1:18065")
            self.assertIsNone(out.get("oidc"))
            args2 = la.build_parser().parse_args([
                "android", "--backend-url", "http://127.0.0.1:18065",
                "--oidc-issuer", "https://issuer.example.com/dex", "--oidc-user", "oidc@example.invalid",
                "--oidc-password", "Oidc-Secret-Pw1!", "--oidc-client-id", "client-1", "--oidc-client-secret", "csecret-123",
            ])
            fixtures2 = {"admin_token": "admin-tok"}
            out2 = la.apply_external_oidc_args(args2, fixtures2, "http://127.0.0.1:18065")
            self.assertEqual(out2["oidc"]["username"], "oidc@example.invalid")
            post_calls = [c for c in m_http.call_args_list if c.args[1] == "POST" and c.args[2] == "/api/v1/admin/sso"]
            self.assertEqual(len(post_calls), 1)
            body = post_calls[0].args[4]
            self.assertEqual(body["provider_key"], "oidc")
            self.assertEqual(body["issuer_url"], "https://issuer.example.com/dex")


class LocalProcessAndDryRunTests(unittest.TestCase):
    def test_process_manager_lifecycle_uses_process_group_and_own_cmd(self):
        with tempfile.TemporaryDirectory() as td:
            mgr = la.ProcessBackendManager("http://127.0.0.1:19999", "sleep 1000", Path(td))
            fake_proc = mock.Mock()
            fake_proc.pid = 424242
            fake_proc.poll.return_value = None
            fake_proc.wait.return_value = 0
            with mock.patch.object(la.subprocess, "Popen", return_value=fake_proc) as popen, \
                 mock.patch.object(la.ProcessBackendManager, "wait_healthy", return_value=True), \
                 mock.patch.object(la.os, "getpgid", return_value=424242), \
                 mock.patch.object(la.os, "killpg") as killpg:
                mgr.start()
                self.assertTrue(popen.called)
                self.assertTrue(popen.call_args.kwargs.get("start_new_session"))
                mgr.stop()
                self.assertTrue(killpg.called)
                self.assertEqual(killpg.call_args[0][0], 424242)

    def test_dry_run_never_calls_docker_or_subprocess_and_redacts_yaml(self):
        buf = io.StringIO()
        with mock.patch.object(la.subprocess, "run", side_effect=AssertionError("subprocess must not run in dry-run")), \
             contextlib.redirect_stdout(buf):
            rc = la.main(["run", "--suites", "none", "--project-name", "lite-acc-dry12345", "--dry-run"])
        self.assertEqual(rc, 0)
        plan = json.loads(buf.getvalue())
        self.assertTrue(plan["dry_run"])
        self.assertEqual(plan["project"], "lite-acc-dry12345")
        y = plan["compose_yaml_redacted"]
        self.assertNotRegex(y, r"[0-9a-f]{48}")
        self.assertIn("<redacted>", y)
        self.assertIn('REALTIME_REPLAY_ENABLED: "false"', y)


if __name__ == "__main__":
    unittest.main()
