#!/usr/bin/env python3
"""Stdlib unittest coverage for live_acceptance and live_acceptance_runners (no Docker or device needed)."""
from __future__ import annotations

import base64
import contextlib
import io
import json
import os
import signal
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
                 "password": "Oidc-Pw" + "-Secret-1"},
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
        jwt = "eyJhbGciOiJIUzI1NiJ9" + ".eyJzdWIiOiJ1dWlkIn0" + ".signaturepart123"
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
        import yaml
        y1 = la.build_compose_yaml("lite-acc-aaa11111", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        y2 = la.build_compose_yaml("lite-acc-bbb22222", la.DEFAULT_BACKEND_IMAGE, self.ports, self.sec)
        self.assertIn('REALTIME_REPLAY_ENABLED: "false"', y1)
        self.assertNotIn("name: lite-", y1)
        parsed = yaml.safe_load(y1)
        self.assertGreaterEqual(len(parsed["services"]), 5)
        for name, svc in parsed["services"].items():
            self.assertEqual(svc.get("labels", {}).get("com.rustchat.live-acceptance"), "true", name)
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
            self.assertEqual((Path(td) / "project_name").read_text().strip(), "lite-acc-perm1234")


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
                                                self.cap, smoke_token="smoke-jwt-" + "secret-xyz", include_smoke=True)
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

    def test_smoke_token_minted_fresh_only_for_smoke_batch_after_revoking_suites(self):
        la = sys.modules["live_acceptance"]
        all_pairs = [pair for _, pairs in runners.android_expected_batches(True) for pair in pairs]
        events = []

        class FakeManager:
            def stop(self):
                return True

            def start(self):
                return True

            def restart(self):
                return True

            def wait_healthy(self, _timeout=90):
                return True

        def fake_login(*args, **kwargs):
            events.append(("login", None, None))
            return "eyJhbGciOiJIUzI1NiJ9.fresh-smoke-token.signature"

        def fake_adb(_adb, shell_args, _timeout, _secrets, _patterns):
            joined = " ".join(shell_args)
            cls_idx = shell_args.index("-e") + 1
            batch_classes = [shell_args[i + 1] for i, a in enumerate(shell_args[:-1]) if a == "-e" and shell_args[i + 1] == "class"]
            batch_cls = shell_args[shell_args.index("class") + 1] if "class" in shell_args else ""
            events.append(("adb", batch_cls, "LITE_SMOKE_TOKEN" in shell_args))
            return 0, ""

        fake_proc = mock.Mock()
        fake_proc.poll.return_value = 0
        fake_proc.communicate.return_value = ("", "")
        fake_cp = mock.Mock(returncode=0, stdout="", stderr="")
        with mock.patch.object(la, "login_token", side_effect=fake_login), \
             mock.patch.object(runners, "_run_adb", side_effect=fake_adb), \
             mock.patch.object(runners.subprocess, "Popen", return_value=fake_proc), \
             mock.patch.object(runners.subprocess, "run", return_value=fake_cp), \
             mock.patch.object(runners, "parse_instrumentation_raw",
                               return_value={"tests": {k: {"status": "pass", "detail": ""} for k in all_pairs}}), \
             mock.patch.object(runners, "collect_android_secrets", return_value=[]):
            res = runners.run_android(self.fixtures, "http://127.0.0.1:18080", "http://127.0.0.1:19000/control",
                                      self.cap, FakeManager(), include_smoke=True, install_apks=False)
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["fail"], 0)
        self.assertEqual(res["skip"], 0)
        adb_events = [(cls, has_smoke) for kind, cls, has_smoke in events if kind == "adb"]
        login_indices = [i for i, e in enumerate(events) if e[0] == "login"]
        smoke_adb_indices = [i for i, (kind, cls, _) in enumerate(events) if kind == "adb" and "BackendTransportSmokeTest" in cls]
        self.assertEqual(len(login_indices), 1)
        self.assertEqual(len(smoke_adb_indices), 1)
        self.assertLess(login_indices[0], smoke_adb_indices[0])
        adv_indices = [i for i, (kind, cls, _) in enumerate(events) if kind == "adb" and "LiveAdvancedSessionReplayBackendTest" in cls]
        self.assertTrue(adv_indices and login_indices[0] > max(adv_indices))
        self.assertTrue(all(not has_smoke for _, has_smoke in adb_events[:len(adb_events) - 1]))
        self.assertTrue(adb_events[-1][1])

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
        self.assertEqual(set(runners.ADV_579_METHODS), methods_of("LiveAdvancedMessagingBackendTest.kt"))
        self.assertTrue(set(runners.APP_STATE_LIVE_METHODS).issubset(methods_of("LiteAppStateTest.kt")))
        self.assertTrue(set(runners.SMOKE_LIVE_METHODS).issubset(methods_of("BackendTransportSmokeTest.kt")))

    def test_xcodebuild_args_env_and_no_scheme_secret_leak(self):
        ios_env = runners.build_ios_env_map(self.fixtures, "http://127.0.0.1:18065", "http://127.0.0.1:19000/control", self.cap)
        cmd = runners.build_xcodebuild_cmd("/repo/mobile/ios/RustChatLite.xcodeproj", "SIM-UUID-123",
                                           "/tmp/dd", "/tmp/res.xcresult")
        cmd_str = " ".join(cmd)
        for secret in (self.cap, "PwA-Secret-123!", "PwB-Secret-456!", "Oidc-Pw" + "-Secret-1"):
            self.assertNotIn(secret, cmd_str)
        self.assertIn("-only-testing:RustChatLiteTests/LiveBackendJourneyTests", cmd)
        self.assertIn("CODE_SIGNING_ALLOWED=NO", cmd)
        self.assertIn("-resultBundlePath", cmd)
        env = runners.build_simctl_child_env({"PATH": "/usr/bin"}, ios_env)
        self.assertEqual(env["PATH"], "/usr/bin")
        self.assertEqual(env["SIMCTL_CHILD_LITE_LIVE_CONTROL_CAP"], self.cap)
        self.assertEqual(env["SIMCTL_CHILD_LITE_LIVE_PASS_A"], "PwA-Secret-123!")
        self.assertEqual(env["SIMCTL_CHILD_LITE_OIDC_PASS"], "Oidc-Pw" + "-Secret-1")
        with self.assertRaises(ValueError):
            runners.build_simctl_child_env({}, {"NON_LITE_KEY": "x"})

    def test_parse_and_summarize_xcodebuild_skips_failures_and_missing(self):
        def lines_for():
            out = []
            for cls, methods in (("RustChatLiteTests.LiveBackendJourneyTests", runners.IOS_METHODS),
                                 ("RustChatLiteTests.LiveAdvancedJourneyTests", runners.IOS_ADVANCED_METHODS)):
                out.extend(f"Test Case '-[{cls} {m}]' passed (1.234 seconds)." for m in methods)
            return out

        lines = lines_for()
        found = runners.parse_xcodebuild_output("\n".join(lines))
        self.assertEqual(len(found), 7)
        self.assertIn(("RustChatLiteTests.LiveAdvancedJourneyTests", runners.IOS_ADVANCED_METHODS[0]), found)
        ok_sum = runners.summarize_ios(found, 0, [], [])
        self.assertEqual((ok_sum["pass"], ok_sum["fail"], ok_sum["skip"]), (7, 0, 0))
        self.assertTrue(ok_sum["ok"])

        # New-style Swift test case names without ObjC -[...] wrapper are also attributed to classes.
        dot_style = [f"Test Case '{c}.{m}()' passed (0.1 seconds)."
                     for c in ("LiveBackendJourneyTests", "LiveAdvancedJourneyTests")
                     for m in (runners.IOS_METHODS if c == "LiveBackendJourneyTests" else runners.IOS_ADVANCED_METHODS)]
        self.assertTrue(runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(dot_style)), 0, [], [])["ok"])

        adv_skip = lines[:5] + [f"Test Case '-[RustChatLiteTests.LiveAdvancedJourneyTests {runners.IOS_ADVANCED_METHODS[0]}]' skipped (0.1 seconds)."] + lines[6:]
        sk = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(adv_skip)), 0, [], [])
        self.assertEqual((sk["pass"], sk["fail"], sk["skip"]), (6, 0, 1))
        self.assertFalse(sk["ok"])

        adv_fail = lines[:6] + [lines[6].replace("passed", "failed")]
        fl = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(adv_fail)), 1, [], [])
        self.assertFalse(fl["ok"])

        missing = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(lines[:4])), 0, [], [])
        self.assertEqual((missing["pass"], missing["fail"]), (4, 3))
        self.assertFalse(missing["ok"])

        nonzero = runners.summarize_ios(found, 1, [], [])
        self.assertFalse(nonzero["ok"])

        ui_names = [f"RustChatLiteUITests.UiJourneyTests.uiTest0{i}" for i in range(4)]
        ui_ok_lines = lines + [f"Test Case '{n}' passed (0.2 seconds)." for n in ui_names]
        ui_ok = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(ui_ok_lines)), 0, [], [], include_live_xcuitest=True)
        self.assertTrue(ui_ok["ok"])
        self.assertEqual(ui_ok["pass"], 11)

        ui_skip_lines = lines + ui_ok_lines[-4:-1] + [ui_ok_lines[-1].replace("passed", "skipped")]
        ui_sk = runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(ui_skip_lines)), 0, [], [], include_live_xcuitest=True)
        self.assertFalse(ui_sk["ok"])

        ui_short = ui_ok_lines[:-1]
        self.assertFalse(runners.summarize_ios(runners.parse_xcodebuild_output("\n".join(ui_short)), 0, [], [], include_live_xcuitest=True)["ok"])

    def test_run_ios_invokes_both_classes_and_optional_xcuitest_with_simctl_env(self):
        expected_methods = [(cls, m) for cls, ms in (
            ("RustChatLiteTests.LiveBackendJourneyTests", runners.IOS_METHODS),
            ("RustChatLiteTests.LiveAdvancedJourneyTests", runners.IOS_ADVANCED_METHODS),
        ) for m in ms] + [(f"{runners.IOS_XCUITEST_TARGET}.JourneyUITests", f"testUi{i}") for i in range(4)]
        out = "\n".join(f"Test Case '-[{c} {m}]' passed (0.1 seconds)." for c, m in expected_methods)
        captured = {}

        def fake_run(cmd, **kwargs):
            captured["cmd"] = cmd
            captured["env"] = kwargs["env"]
            return type("CP", (), {"returncode": 0, "stdout": out, "stderr": ""})()

        def fake_run_capture(cmd, **kwargs):
            proj = Path(cmd[cmd.index("-project") + 1])
            scheme_file = proj / "xcshareddata" / "xcschemes" / f"{runners.LIVE_IOS_SCHEME_NAME}.xcscheme"
            captured["scheme_path"] = scheme_file
            captured["scheme_text"] = scheme_file.read_text(encoding="utf-8")
            captured["scheme_mode"] = stat.S_IMODE(os.stat(scheme_file).st_mode)
            return fake_run(cmd, **kwargs)

        real_scheme = (Path(__file__).resolve().parents[1] / "ios" / "RustChatLite.xcodeproj" /
                       "xcshareddata" / "xcschemes" / "RustChatLite.xcscheme")
        base_before = real_scheme.read_bytes()
        scheme_dst = real_scheme.parent / f"{runners.LIVE_IOS_SCHEME_NAME}.xcscheme"
        with tempfile.TemporaryDirectory() as td, mock.patch.object(runners.subprocess, "run", side_effect=fake_run_capture):
            summary = runners.run_ios(self.fixtures, "http://127.0.0.1:18065", "http://127.0.0.1:19000/control",
                                      self.cap, simulator_id="SIM-1", output_dir=td, include_live_xcuitest=True)
            self.assertTrue(summary["ok"], summary)
            cmd = captured["cmd"]
            for t in ("-only-testing:RustChatLiteTests/LiveBackendJourneyTests",
                      "-only-testing:RustChatLiteTests/LiveAdvancedJourneyTests",
                      "-only-testing:RustChatLiteUITests"):
                self.assertIn(t, cmd)
            self.assertIn("CODE_SIGNING_ALLOWED=NO", cmd)
            env = captured["env"]
            self.assertEqual(env["SIMCTL_CHILD_LITE_UI_TEST_LIVE"], "1")
            for k in ("LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_BASE_URL", "LITE_LIVE_CONTROL_CAP"):
                self.assertIn(f"SIMCTL_CHILD_{k}", env)
            self.assertEqual(stat.S_IMODE(os.stat(Path(td) / "ios-xcodebuild.log").st_mode), 0o600)
            self.assertEqual(cmd[cmd.index("-scheme") + 1], runners.LIVE_IOS_SCHEME_NAME)
            self.assertEqual(captured["scheme_mode"], 0o600)
            self.assertIn('key="LITE_LIVE_BASE_URL"', captured["scheme_text"])
            self.assertIn(self.cap, captured["scheme_text"])
            self.assertNotIn(self.cap, " ".join(cmd))
            self.assertFalse(scheme_dst.exists())
            self.assertEqual(real_scheme.read_bytes(), base_before)

        def boom(cmd, **kwargs):
            proj = Path(cmd[cmd.index("-project") + 1])
            self.assertTrue((proj / "xcshareddata" / "xcschemes" / f"{runners.LIVE_IOS_SCHEME_NAME}.xcscheme").exists())
            raise RuntimeError("simulated xcodebuild exception")

        with mock.patch.object(runners.subprocess, "run", side_effect=boom):
            with self.assertRaises(RuntimeError):
                runners.run_ios(self.fixtures, "http://127.0.0.1:18065", "http://127.0.0.1:19000/control",
                                self.cap, simulator_id="SIM-1", include_live_xcuitest=False)
        self.assertFalse(scheme_dst.exists())
        self.assertEqual(real_scheme.read_bytes(), base_before)

    def test_summarize_ios_keeps_per_test_pass_and_attaches_scrubbed_failure_detail(self):
        cls_a = "LiveBackendJourneyTests"
        meths = runners.IOS_METHODS
        found = {}
        for i, m in enumerate(meths):
            found[(f"RustChatLiteTests.{cls_a}", m)] = "failed" if i == 2 else "passed"
        for m in runners.IOS_ADVANCED_METHODS:
            found[(f"RustChatLiteTests.LiveAdvancedJourneyTests", m)] = "passed"
        log = (f"/Users/x/File.swift:123: error: -[RustChatLiteTests.{cls_a} {meths[2]}] : "
               f"XCTAssertEqual failed: password=SuperSecretPass99 leaked")
        details = runners.parse_xcodebuild_failure_details(log)
        res = runners.summarize_ios(found, 1, ["SuperSecretPass99"], [], failure_details=details)
        self.assertFalse(res["ok"])
        self.assertEqual(res["status"], "fail")
        passes = [t for t in res["tests"] if t["status"] == "pass"]
        fails = [t for t in res["tests"] if t["status"] == "fail"]
        self.assertEqual(len(passes), len(meths) + len(runners.IOS_ADVANCED_METHODS) - 1)
        self.assertEqual(len(fails), 1)
        self.assertIn("XCTAssertEqual failed", fails[0]["detail"])
        self.assertNotIn("SuperSecretPass99", fails[0]["detail"])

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
                "--oidc-password", "Oidc-Secret-" + "Pw1!", "--oidc-client-id", "client-1", "--oidc-client-secret", "csecret-123",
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


class LocalProcessAndCleanupTests(unittest.TestCase):
    def test_scrub_userinfo_dsn_and_secret_values(self):
        out = la.scrub("dsn=postgres://user:SuperSecret123@127.0.0.1:5432/db other=redis://:r3disPass99@127.0.0.1:6379", [])
        self.assertNotIn("SuperSecret123", out)
        self.assertNotIn("r3disPass99", out)
        self.assertIn("postgres://user:<redacted>@127.0.0.1:5432/db", out)
        vals = la.dsn_secret_values("postgres://u:SuperSecret123@127.0.0.1:5432/db", "redis://:r3disPass99@127.0.0.1:6379")
        self.assertIn("SuperSecret123", vals)
        self.assertIn("r3disPass99", vals)
        with tempfile.TemporaryDirectory() as td:
            p = la.save_report(td, {"dsn": "postgres://other:NonListedPw123@127.0.0.1:5432/x"}, vals)
            raw = Path(p).read_text()
            self.assertNotIn("NonListedPw123", raw)
            self.assertEqual((Path(td) / "project_name").exists(), False)

    def test_psql_and_redis_cli_never_put_password_in_argv(self):
        calls = []

        def fake_run(argv, **kwargs):
            calls.append((argv, kwargs["env"]))
            return type("CP", (), {"returncode": 0, "stdout": "", "stderr": ""})()

        with mock.patch.object(la.subprocess, "run", side_effect=fake_run):
            la.run_psql_dsn("postgres://alice:pgSecret999@127.0.0.1:5432/mydb", "SELECT 1")
            la.run_redis_dsn("redis://:redisSecret888@127.0.0.1:6379", ["DEL", "sess:x"])
            la.run_psql_dsn("postgres://alice:pgSecret999@127.0.0.1:5432/mydb", "SELECT 1",
                            psql_prefix=["docker", "exec", "-i", "pgcid", "psql"])
        self.assertNotIn("pgSecret999", " ".join(calls[0][0]))
        self.assertEqual(calls[0][1]["PGPASSWORD"], "pgSecret999")
        self.assertNotIn("redisSecret888", " ".join(calls[1][0]))
        self.assertEqual(calls[1][1]["REDISCLI_AUTH"], "redisSecret888")
        self.assertIn("-e", calls[2][0])
        self.assertIn("PGPASSWORD", calls[2][0])
        self.assertNotIn("pgSecret999", " ".join(calls[2][0]))

    def test_sigterm_handler_raises_143_and_main_cleans_up(self):
        with self.assertRaises(SystemExit) as cm:
            la._handle_sigterm(signal.SIGTERM, None)
        self.assertEqual(cm.exception.code, 143)

        cleaned = []
        original = signal.getsignal(signal.SIGTERM)

        class SigtermManager:
            base_url = "http://127.0.0.1:1"
            dex_settings = None

            def __init__(self, *args, **kwargs):
                pass

            def up(self):
                os.kill(os.getpid(), signal.SIGTERM)

            def cleanup(self):
                cleaned.append(True)

        with mock.patch.object(la, "DockerBackendManager", SigtermManager):
            with self.assertRaises(SystemExit) as cm2:
                la.main(["run", "--suites", "none"])
        self.assertEqual(cm2.exception.code, 143)
        self.assertEqual(cleaned, [True])
        self.assertEqual(signal.getsignal(signal.SIGTERM), original)

    def test_build_local_process_plan_env_and_database_validation(self):
        with tempfile.TemporaryDirectory() as td:
            bin_path = Path(td) / "rustchat"
            bin_path.write_bytes(b"#!/bin/sh\n")
            bin_path.chmod(0o755)
            env_overrides = {
                "TEST_PG_PW": "PgSecret-Env-123",
                "TEST_S3_AK": "LKTESTAK123",
                "TEST_S3_SK": "s3-secret-xyz",
            }
            argv = ["run", "--mode", "local-process", "--backend-bin", str(bin_path),
                    "--postgres-host", "127.0.0.1", "--postgres-port", "55432", "--postgres-user", "pgadmin",
                    "--postgres-password-env", "TEST_PG_PW", "--pg-database", "lite_acc_unit1",
                    "--redis-url", "redis://127.0.0.1:56379", "--s3-endpoint", "http://127.0.0.1:59000",
                    "--s3-access-key-env", "TEST_S3_AK", "--s3-secret-key-env", "TEST_S3_SK",
                    "--dex-bin", str(bin_path), "--include-live-xcuitest"]
            with mock.patch.dict(os.environ, env_overrides, clear=False):
                args = la.build_parser().parse_args(argv)
                plan = la.build_local_process_plan(args)
                self.assertEqual(plan["pg_password"], "PgSecret-Env-123")
                self.assertNotIn("PgSecret-Env-123", plan["pg_url"])
                self.assertNotIn("PgSecret-Env-123", plan["pg_admin_url"])
                self.assertIn("PgSecret-Env-123", plan["backend_pg_url"])
                self.assertEqual(plan["backend_env"]["RUSTCHAT_DATABASE_URL"], plan["backend_pg_url"])
                self.assertEqual(plan["backend_env"]["AUTH_SESSION_ENFORCEMENT"], "true")
                self.assertEqual(plan["backend_env"]["REALTIME_REPLAY_ENABLED"], "false")
                self.assertEqual(plan["backend_env"]["RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE"], "true")
                self.assertEqual(plan["backend_env"]["RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED"], "false")
                self.assertEqual(plan["backend_env"]["RUSTCHAT_S3_ACCESS_KEY"], "LKTESTAK123")

                import yaml
                cy = la.build_compose_yaml("lite-acc-envtest1", la.DEFAULT_BACKEND_IMAGE,
                                           {"backend": 1, "postgres": 2, "redis": 3, "s3": 4, "dex": 5}, plan["sec"])
                docker_env = yaml.safe_load(cy)["services"]["backend"]["environment"]
                for k in docker_env:
                    if k not in ("RUSTCHAT_SERVER_HOST", "RUSTCHAT_SERVER_PORT", "RUSTCHAT_SITE_URL",
                                 "RUSTCHAT_DATABASE_URL", "RUSTCHAT_REDIS_URL", "RUSTCHAT_S3_ENDPOINT",
                                 "RUSTCHAT_S3_PUBLIC_ENDPOINT"):
                        self.assertEqual(plan["backend_env"][k], docker_env[k], k)

                bad_args = la.build_parser().parse_args(argv + ["--pg-database", 'lite_acc_bad"; DROP'])
                with self.assertRaises(SystemExit):
                    la.build_local_process_plan(bad_args)

    def test_native_process_manager_database_signals_and_no_shell(self):
        with tempfile.TemporaryDirectory() as td:
            env = la.backend_environment_dict(la.make_runtime_secrets(), site_url="http://127.0.0.1:19991")
            mgr = la.NativeProcessBackendManager(
                "/bin/true", env, Path(td), pg_url="postgres://u@127.0.0.1:5432/lite_acc_x1",
                pg_admin_url="postgres://u@127.0.0.1:5432/postgres", pg_password=None, pg_admin_password=None,
                pg_database="lite_acc_x1", redis_url="redis://127.0.0.1:6379")
            sqls = []

            def fake_cli(argv, extra_env=None, timeout=20.0):
                sqls.append((argv, extra_env))
                out = "" if len(sqls) > 1 else ""
                return type("CP", (), {"returncode": 0, "stdout": out, "stderr": ""})()

            with mock.patch.object(la, "_run_cli", side_effect=fake_cli):
                mgr.prepare_database()
            self.assertIn('CREATE DATABASE "lite_acc_x1"', sqls[1][0][-1])
            self.assertTrue(mgr.created_database)

            fake_proc = mock.Mock()
            fake_proc.pid = 424243
            fake_proc.poll.return_value = None
            fake_proc.wait.return_value = 0
            with mock.patch.object(la.subprocess, "Popen", return_value=fake_proc) as popen, \
                 mock.patch.object(la.ProcessBackendManager, "wait_healthy", return_value=True), \
                 mock.patch.object(la.os, "getpgid", return_value=424243), \
                 mock.patch.object(la.os, "killpg") as killpg:
                mgr.start()
                self.assertFalse(popen.call_args.kwargs["shell"])
                self.assertEqual(popen.call_args.args[0], [str(Path("/bin/true").resolve())])
                mgr.pause()
                self.assertEqual(killpg.call_args[0], (424243, signal.SIGSTOP))
                mgr.unpause()
                self.assertEqual(killpg.call_args[0], (424243, signal.SIGCONT))
                mgr.stop()

    def test_android_offline_stop_and_start_failures_still_run_later_suites(self):
        def inst_ok(filt: str) -> str:
            lines = []
            for pair in filt.split(","):
                cls, m = pair.split("#", 1)
                lines += [
                    f"INSTRUMENTATION_STATUS: class={cls}", f"INSTRUMENTATION_STATUS: test={m}",
                    "INSTRUMENTATION_STATUS_CODE: 1",
                    f"INSTRUMENTATION_STATUS: class={cls}", f"INSTRUMENTATION_STATUS: test={m}",
                    "INSTRUMENTATION_STATUS_CODE: 0",
                ]
            lines.append("INSTRUMENTATION_CODE: 0")
            return "\n".join(lines)

        class FailingManager(FakeManager):
            def __init__(self, fail_stop=True, fail_start=True):
                super().__init__()
                self.fail_stop = fail_stop
                self.fail_start = fail_start

            def stop(self):
                super().stop()
                if self.fail_stop:
                    raise la.ControlActionError(501, "external backend stop unavailable")

            def start(self):
                super().start()
                if self.fail_start:
                    raise RuntimeError("start failed boom")

            def wait_healthy(self, timeout_s=90.0):
                return not self.fail_start

        def fake_adb(adb, shell_args, timeout, secrets, patterns):
            idx = shell_args.index("class")
            return 0, inst_ok(shell_args[idx + 1])

        ws_restart_filter = runners.method_filter("LiveWsSyncBackendTest", [runners.WS_RESTART_METHOD])
        fake_proc = mock.Mock()
        fake_proc.poll.return_value = 0
        fake_proc.communicate.return_value = (inst_ok(ws_restart_filter), "")

        mgr = FailingManager(fail_stop=True, fail_start=True)
        with mock.patch.object(runners, "_run_adb", side_effect=fake_adb), \
             mock.patch.object(runners.subprocess, "Popen", return_value=fake_proc), \
             mock.patch.object(runners.subprocess, "run", return_value=type("CP", (), {"returncode": 0, "stdout": "", "stderr": ""})()):
            summary = runners.run_android(sample_fixtures(), "http://127.0.0.1:18099",
                                          "http://127.0.0.1:19000/control", "cap-secret-value-123", mgr,
                                          install_apks=False)

        statuses = {t["method"]: t for t in summary["tests"]}
        self.assertEqual(statuses[runners.AUTH_PHASE2]["status"], "fail")
        self.assertIn("backend_stop_unavailable", statuses[runners.AUTH_PHASE2]["detail"])
        for m in runners.MESSAGING_METHODS + runners.WS_METHODS + runners.APP_STATE_LIVE_METHODS + runners.ADVANCED_METHODS:
            self.assertEqual(statuses[m]["status"], "pass", m)
        self.assertTrue(summary["start_failed"])
        self.assertFalse(summary["ok"])
        self.assertEqual(summary["status"], "fail")
        self.assertIn(("start",), mgr.calls)

        with mock.patch.object(runners, "_run_adb", side_effect=fake_adb), \
             mock.patch.object(runners.subprocess, "Popen", return_value=fake_proc), \
             mock.patch.object(runners.subprocess, "run", return_value=type("CP", (), {"returncode": 0, "stdout": "", "stderr": ""})()):
            summary2 = runners.run_android(sample_fixtures(), "http://127.0.0.1:18099",
                                           "http://127.0.0.1:19000/control", "cap-secret-value-123",
                                           FailingManager(fail_stop=True, fail_start=False), install_apks=False)
        self.assertFalse(summary2["start_failed"])
        self.assertFalse(summary2["ok"])
        s2 = {t["method"]: t for t in summary2["tests"]}
        self.assertEqual(s2[runners.AUTH_PHASE2]["status"], "fail")
        self.assertEqual(s2[runners.ADVANCED_METHODS[0]]["status"], "pass")

        # main() maps runner summary with ok=False to exit code 1 without raising.
        with mock.patch.object(la, "ExternalBackendManager") as m_ext, \
             mock.patch.object(la, "prepare_fixtures_from_args", return_value=(sample_fixtures(), None)), \
             mock.patch.object(la, "ControlServer") as m_srv, \
             mock.patch.object(la.runners, "run_android", return_value=summary):
            m_ext.return_value.base_url = "http://127.0.0.1:18099"
            m_ext.return_value.wait_healthy.return_value = True
            m_srv.return_value.start.return_value = "http://127.0.0.1:19000/control"
            m_srv.return_value.url = "http://127.0.0.1:19000/control"
            rc = la.main(["run", "--mode", "external", "--backend-url", "http://127.0.0.1:18099",
                          "--suites", "android", "--skip-control-self-check"])
        self.assertEqual(rc, 1)

    def test_workflow_pins_and_structure(self):
        import re
        import yaml
        wf = Path(la.__file__).resolve().parents[2] / ".github" / "workflows" / "mobile-live-acceptance.yml"
        text = wf.read_text(encoding="utf-8")
        self.assertNotIn("secrets.", text)
        uses = re.findall(r"^\s*uses:\s*(\S+)", text, flags=re.M)
        self.assertGreaterEqual(len(uses), 8)
        for u in uses:
            self.assertRegex(u, r"^[^@\s]+@[0-9a-f]{40}$")
        self.assertIn("actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4.4.0", text)
        self.assertIn("actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02 # v4.6.2", text)

        data = yaml.safe_load(text)
        trig = data.get("on") if "on" in data else data.get(True)
        self.assertEqual(trig["pull_request"]["branches"], ["main"])
        self.assertEqual(set(trig["pull_request"]["paths"]), {
            "mobile/**", "backend/**", "backend/Cargo.lock", "deny.toml", ".github/workflows/mobile-live-acceptance.yml"})
        self.assertIn("workflow_dispatch", trig)
        self.assertEqual(data["permissions"], {"contents": "read"})
        self.assertTrue(data["concurrency"]["cancel-in-progress"])
        self.assertIn("mobile-live-acceptance-${{ github.workflow }}-${{ github.ref }}", data["concurrency"]["group"])
        self.assertEqual(data["jobs"]["ios-live"]["runs-on"], "macos-latest")
        self.assertEqual(data["jobs"]["ios-live"]["timeout-minutes"], 90)
        self.assertEqual(data["jobs"]["android-live"]["runs-on"], "ubuntu-latest")
        self.assertEqual(data["jobs"]["android-live"]["timeout-minutes"], 75)
        for job in data["jobs"].values():
            for step in job["steps"]:
                if "upload-artifact" in step.get("uses", ""):
                    self.assertEqual(step["if"], "always()")
                    self.assertTrue(step["with"]["path"].endswith("report.json"))
                    self.assertIn(step["with"]["retention-days"], (7,))


if __name__ == "__main__":
    unittest.main()
