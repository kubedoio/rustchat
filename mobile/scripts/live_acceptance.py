#!/usr/bin/env python3
"""Disposable, loopback-only orchestrator for RustChat mobile live acceptance (#707, #576, #578).

Pure Python 3 stdlib. Brings up an isolated backend (unique Docker Compose project
`lite-acc-<random>` on 127.0.0.1 ephemeral ports, or an external/local process), creates
synthetic users/team/channels and an optional local Dex OIDC provider, runs an
in-memory-cap loopback control server for test-only actions, drives Android/iOS live
suites, scrubs secrets, writes a JSON report, and tears everything down in `finally`.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import hmac
import html.parser
import http.cookiejar
import http.server
import json
import os
import re
import secrets
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
REPO_ROOT = Path(__file__).resolve().parents[2]

import live_acceptance_runners as runners

DEFAULT_BACKEND_IMAGE = "ghcr.io/kubedoio/rustchat-backend:0.6.2"
DEFAULT_DEX_IMAGE = "ghcr.io/dexidp/dex:v2.41.1"
DEFAULT_SOCAT_IMAGE = "alpine/socat:1.8.0.3"
MAX_CONTROL_BODY = 16 * 1024

PROJECT_RE = re.compile(r"^lite-acc-[a-z0-9]{4,24}$")
PG_DATABASE_RE = re.compile(r"^lite_acc_[a-z0-9_]{1,32}$")
IMAGE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9./:_@-]*$")
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
CID_RE = re.compile(r"^[0-9a-f]{12,64}$")
JWT_RE = re.compile(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
BEARER_RE = re.compile(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]+")
USERINFO_RE = re.compile(r"(://[^:/\s]*:)[^@\s]+(@)")
SERVICE_LABEL = "com.rustchat.live-acceptance"

ALLOWED_ACTIONS = frozenset({
    "restart_backend", "stop_backend", "start_backend", "pause_backend", "unpause_backend",
    "expire_session", "revoke_all_sessions", "health", "close", "shutdown",
})


class ControlActionError(Exception):
    def __init__(self, status: int, code: str):
        super().__init__(code)
        self.status = status
        self.code = code


def yq(value) -> str:
    return json.dumps(str(value))


def gen_password() -> str:
    return f"LiteAcc-{secrets.token_hex(12)}!aA1"


def allocate_ports(count: int) -> list[int]:
    socks = []
    try:
        for _ in range(count):
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            s.bind(("127.0.0.1", 0))
            socks.append(s)
        return [s.getsockname()[1] for s in socks]
    finally:
        for s in socks:
            s.close()


def write_private_text(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(str(path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(content)
    finally:
        os.chmod(path, 0o600)


def scrub(text: str, secrets_list: list | tuple | None = None, patterns: list | None = None) -> str:
    out = str(text or "")
    uniq = sorted({s for s in (secrets_list or []) if isinstance(s, str) and len(s) >= 4}, key=len, reverse=True)
    for s in uniq:
        out = out.replace(s, "<redacted>")
    out = USERINFO_RE.sub(r"\1<redacted>\2", out)
    out = BEARER_RE.sub(r"\1<redacted>", out)
    out = JWT_RE.sub("<redacted-jwt>", out)
    for pat in patterns or []:
        rx = pat if isinstance(pat, str) else pat.pattern
        flags = 0 if isinstance(pat, str) else pat.flags
        out = re.sub(rx, "<redacted>", out, flags=flags)
    return out


def jwt_payload(token: str) -> dict:
    parts = token.split(".")
    if len(parts) != 3 or len(parts[1]) > 8192:
        raise ValueError("malformed JWT")
    seg = parts[1] + "=" * (-len(parts[1]) % 4)
    data = base64.urlsafe_b64decode(seg.encode("ascii"))
    obj = json.loads(data.decode("utf-8"))
    if not isinstance(obj, dict):
        raise ValueError("JWT payload must be object")
    return obj


def http_api(base_url: str, method: str, path: str, token: str | None = None, body=None,
             timeout: float = 20.0, extra_headers: dict | None = None) -> tuple[int, dict, object]:
    headers = {"Accept": "application/json"}
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = "Bearer " + token
    if extra_headers:
        headers.update(extra_headers)
    req = urllib.request.Request(base_url.rstrip("/") + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read(8 * 1024 * 1024)
            code, hdrs = resp.status, {k.lower(): v for k, v in resp.headers.items()}
    except urllib.error.HTTPError as e:
        raw, code, hdrs = e.read(8 * 1024 * 1024), e.code, {k.lower(): v for k, v in e.headers.items()}
    except (urllib.error.URLError, TimeoutError, OSError, ConnectionError) as e:
        return -1, {}, {"transport_error": type(e).__name__}
    try:
        parsed: object = json.loads(raw) if raw else None
    except ValueError:
        parsed = raw.decode("utf-8", "replace")
    return code, hdrs, parsed


def must_api(base_url: str, method: str, path: str, token: str | None = None, body=None,
             codes: tuple[int, ...] = (200,), timeout: float = 20.0) -> tuple[dict, object]:
    code, hdrs, out = http_api(base_url, method, path, token, body, timeout)
    if code not in codes:
        raise RuntimeError(f"{method} {path} failed with HTTP {code}")
    return hdrs, out


def login_token(base_url: str, login_id: str, password: str) -> str:
    hdrs, body = must_api(base_url, "POST", "/api/v4/users/login", body={"login_id": login_id, "password": password})
    token = hdrs.get("token")
    if not token:
        raise RuntimeError("login response missing Token header")
    return token


def wait_http_status(url: str, wanted: int = 200, timeout_s: float = 120.0, interval: float = 0.5) -> bool:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            req = urllib.request.Request(url, method="GET")
            with urllib.request.urlopen(req, timeout=5) as r:
                if r.status == wanted:
                    return True
        except Exception:
            pass
        time.sleep(interval)
    return False


def bcrypt_hash(password: str) -> str:
    try:
        import bcrypt  # type: ignore
        return bcrypt.hashpw(password.encode("utf-8"), bcrypt.gensalt(rounds=10)).decode("ascii")
    except ImportError:
        pass
    import warnings
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", DeprecationWarning)
        import crypt  # type: ignore
    if hasattr(crypt, "METHOD_BLOWFISH"):
        h = crypt.crypt(password, crypt.mksalt(crypt.METHOD_BLOWFISH))
        if h and h.startswith("$2"):
            return h
    raise RuntimeError("bcrypt hashing unavailable; pass --no-oidc or external --oidc-* settings")


def make_dex_settings(backend_site_url: str, dex_port: int) -> dict:
    return {
        "issuer": f"http://127.0.0.1:{dex_port}/dex",
        "client_id": f"liteacc-{secrets.token_hex(6)}",
        "client_secret": secrets.token_urlsafe(32),
        "redirect_uri": f"{backend_site_url.rstrip('/')}/api/v1/oauth2/oidc/callback",
        "email": f"oidc_{secrets.token_hex(5)}@example.invalid",
        "username": f"oidc_user_{secrets.token_hex(4)}",
        "password": gen_password(),
        "user_id": secrets.token_hex(16),
    }


def build_dex_yaml(d: dict, http_bind: str = "0.0.0.0:5556") -> str:
    if not re.fullmatch(r"[A-Za-z0-9.\[\]:-]+:\d{1,5}", http_bind):
        raise ValueError(f"invalid Dex http bind {http_bind!r}")
    h = bcrypt_hash(d["password"])
    lines = [
        f"issuer: {yq(d['issuer'])}",
        "web:",
        f"  http: {yq(http_bind)}",
        "logger:",
        '  level: "warn"',
        '  format: "text"',
        "storage:",
        "  type: memory",
        "enablePasswordDB: true",
        "oauth2:",
        "  responseTypes:",
        "    - code",
        "  skipApprovalScreen: true",
        "staticClients:",
        f"  - id: {yq(d['client_id'])}",
        f"    secret: {yq(d['client_secret'])}",
        '    name: "RustChatLite"',
        "    redirectURIs:",
        f"      - {yq(d['redirect_uri'])}",
        "staticPasswords:",
        f"  - email: {yq(d['email'])}",
        f"    hash: {yq(h)}",
        f"    username: {yq(d['username'])}",
        f"    userID: {yq(d['user_id'])}",
        "",
    ]
    return "\n".join(lines)


def build_compose_yaml(project: str, image: str, ports: dict[str, int], sec: dict[str, str],
                       replay_enabled: bool = False, enable_dex: bool = True,
                       dex_image: str = DEFAULT_DEX_IMAGE, socat_image: str = DEFAULT_SOCAT_IMAGE) -> str:
    if not PROJECT_RE.match(project):
        raise ValueError(f"invalid compose project name {project!r}; must match {PROJECT_RE.pattern}")
    for im in [image] + ([dex_image, socat_image] if enable_dex else []):
        if not IMAGE_RE.match(im):
            raise ValueError(f"invalid image reference {im!r}")
    for k, p in ports.items():
        if not isinstance(p, int) or not (1 <= p <= 65535):
            raise ValueError(f"invalid port for {k}: {p}")

    pg_pwd = sec["pg_password"]
    bind_pg = f"127.0.0.1:{ports['postgres']}:5432"
    bind_redis = f"127.0.0.1:{ports['redis']}:6379"
    bind_s3 = f"127.0.0.1:{ports['s3']}:9000"
    bind_backend = f"127.0.0.1:{ports['backend']}:3000"
    bind_dex = f"127.0.0.1:{ports.get('dex', 1)}:5556"
    backend_env = backend_environment_dict(
        sec, replay_enabled=replay_enabled, site_url=f"http://127.0.0.1:{ports['backend']}")

    labels_lines = ["    labels:", f"      {SERVICE_LABEL}: \"true\""]
    lines = ["services:", "  postgres:"]
    lines += labels_lines + [
        '    image: "pgvector/pgvector:pg16"',
        "    environment:",
        '      POSTGRES_USER: "rustchat"',
        f"      POSTGRES_PASSWORD: {yq(pg_pwd)}",
        '      POSTGRES_DB: "rustchat"',
        "    ports:",
        f"      - {yq(bind_pg)}",
        "    volumes:",
        "      - pgdata:/var/lib/postgresql/data",
        "    healthcheck:",
        '      test: ["CMD-SHELL", "pg_isready -U rustchat -d rustchat"]',
        "      interval: 5s",
        "      timeout: 5s",
        "      retries: 30",
        "    networks: [acc]",
        "  redis:",
    ] + labels_lines + [
        '    image: "redis:7-alpine"',
        "    ports:",
        f"      - {yq(bind_redis)}",
        "    healthcheck:",
        '      test: ["CMD", "redis-cli", "ping"]',
        "      interval: 5s",
        "      timeout: 3s",
        "      retries: 30",
        "    networks: [acc]",
        "  s3:",
    ] + labels_lines + [
        '    image: "rustfs/rustfs:latest"',
        "    environment:",
        f"      RUSTFS_ACCESS_KEY: {yq(sec['s3_access_key'])}",
        f"      RUSTFS_SECRET_KEY: {yq(sec['s3_secret_key'])}",
        "    ports:",
        f"      - {yq(bind_s3)}",
        "    volumes:",
        "      - s3data:/data",
        "    healthcheck:",
        '      test: ["CMD", "curl", "-f", "http://localhost:9000/health"]',
        "      interval: 5s",
        "      timeout: 5s",
        "      retries: 30",
        "    networks: [acc]",
        "  backend:",
    ] + labels_lines + [
        f"    image: {yq(image)}",
        "    environment:",
    ]
    for k, v in backend_env.items():
        lines.append(f"      {k}: {yq(v)}")
    lines += [
        "    ports:",
        f"      - {yq(bind_backend)}",
        "    depends_on:",
        "      postgres:",
        "        condition: service_healthy",
        "      redis:",
        "        condition: service_healthy",
        "      s3:",
        "        condition: service_healthy",
        "    healthcheck:",
        '      test: ["CMD", "wget", "--no-verbose", "--tries=1", "--spider", "http://127.0.0.1:3000/api/v1/health/live"]',
        "      interval: 5s",
        "      timeout: 3s",
        "      retries: 40",
        "      start_period: 10s",
        "    networks: [acc]",
    ]
    if enable_dex:
        lines += ["  dex:"] + labels_lines + [
            f"    image: {yq(dex_image)}",
            '    user: "0:0"',
            '    command: ["dex", "serve", "/etc/dex/config.yaml"]',
            "    volumes:",
            '      - "./dex.yaml:/etc/dex/config.yaml:ro"',
            "    ports:",
            f"      - {yq(bind_dex)}",
            "    networks: [acc]",
            "  dex-relay:",
        ] + labels_lines + [
            f"    image: {yq(socat_image)}",
            '    network_mode: "service:backend"',
            "    depends_on:",
            "      backend:",
            "        condition: service_healthy",
            "      dex:",
            "        condition: service_started",
            "    command: [{}, {}]".format(yq(f"TCP4-LISTEN:{ports['dex']},bind=127.0.0.1,fork,reuseaddr"), yq("TCP4:dex:5556")),
        ]
    lines += [
        "networks:",
        "  acc: {}",
        "volumes:",
        "  pgdata: {}",
        "  s3data: {}",
        "",
    ]
    return "\n".join(lines)


def backend_environment_dict(sec: dict[str, str], *, replay_enabled: bool = False,
                             server_host: str = "0.0.0.0", server_port: int | str = 3000,
                             site_url: str, database_url: str | None = None,
                             redis_url: str | None = None, s3_endpoint: str = "http://s3:9000",
                             s3_public_endpoint: str | None = None) -> dict[str, str]:
    return {
        "RUSTCHAT_SERVER_HOST": server_host,
        "RUSTCHAT_SERVER_PORT": str(server_port),
        "RUSTCHAT_ENVIRONMENT": "development",
        "RUSTCHAT_SITE_URL": site_url,
        "RUSTCHAT_DATABASE_URL": database_url or f"postgres://rustchat:{sec['pg_password']}@postgres:5432/rustchat",
        "RUSTCHAT_REDIS_URL": redis_url or "redis://redis:6379",
        "RUSTCHAT_JWT_SECRET": sec["jwt_secret"],
        "RUSTCHAT_JWT_ISSUER": sec["jwt_issuer"],
        "RUSTCHAT_JWT_AUDIENCE": sec["jwt_audience"],
        "RUSTCHAT_ENCRYPTION_KEY": sec["encryption_key"],
        "RUSTCHAT_S3_ENDPOINT": s3_endpoint,
        "RUSTCHAT_S3_PUBLIC_ENDPOINT": s3_public_endpoint or s3_endpoint,
        "RUSTCHAT_S3_BUCKET": sec["s3_bucket"],
        "RUSTCHAT_S3_ACCESS_KEY": sec["s3_access_key"],
        "RUSTCHAT_S3_SECRET_KEY": sec["s3_secret_key"],
        "RUSTCHAT_S3_REGION": "us-east-1",
        "RUSTCHAT_ADMIN_USER": sec["admin_user"],
        "RUSTCHAT_ADMIN_PASSWORD": sec["admin_password"],
        "AUTH_SESSION_ENFORCEMENT": "true",
        "RUSTCHAT_AUTH_SESSION_ENFORCEMENT": "true",
        "REALTIME_REPLAY_ENABLED": "true" if replay_enabled else "false",
        "RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE": "true",
        "RUSTCHAT_CALLS_ENABLED": "false",
        "RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED": "false",
        "RUSTCHAT_LOG_LEVEL": "info",
        "RUSTCHAT_OIDC_ALLOW_PRIVATE_ENDPOINTS": "true",
    }


def _read_log_tail(path: Path, secret_vals: list[str], max_chars: int = 1500) -> str:
    try:
        raw = path.read_text(encoding="utf-8", errors="replace")[-max_chars * 2:]
    except OSError:
        return ""
    return scrub(raw, [v for v in secret_vals if isinstance(v, str) and len(v) >= 4])[-max_chars:]


def dsn_secret_values(*urls: str | None) -> list[str]:
    vals: list[str] = []
    for url in urls:
        if not url or not isinstance(url, str):
            continue
        vals.append(url)
        try:
            pw = urllib.parse.urlsplit(url).password
        except ValueError:
            pw = None
        if pw:
            vals.append(urllib.parse.unquote(pw))
    return [v for v in vals if len(v) >= 4]


def _strip_dsn_password(url: str) -> tuple[str, str | None]:
    u = urllib.parse.urlsplit(url)
    pw = urllib.parse.unquote(u.password) if u.password else None
    host = u.hostname or "127.0.0.1"
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"
    netloc = host
    if u.port:
        netloc = f"{netloc}:{u.port}"
    if u.username is not None:
        netloc = f"{urllib.parse.quote(u.username, safe='')}@{netloc}"
    return urllib.parse.urlunsplit((u.scheme, netloc, u.path, u.query, u.fragment)), pw


def _run_cli(argv: list[str], extra_env: dict[str, str] | None = None, timeout: float = 20.0) -> subprocess.CompletedProcess:
    full = list(argv)
    merged_env = os.environ.copy()
    if extra_env:
        merged_env.update({k: v for k, v in extra_env.items() if v is not None})
        if len(full) >= 2 and Path(full[0]).name in ("docker", "podman") and full[1] == "exec":
            forward = [item for k in extra_env if extra_env[k] for item in ("-e", k)]
            full = full[:2] + forward + full[2:]
    return subprocess.run(full, capture_output=True, text=True, timeout=timeout, env=merged_env)


def run_psql_dsn(url: str, sql: str, *, password: str | None = None, pg_bin_dir: str | None = None,
                 psql_prefix: list[str] | None = None, timeout: float = 20.0) -> str:
    clean_url, embedded_pw = _strip_dsn_password(url)
    prefix = list(psql_prefix) if psql_prefix else ([str(Path(pg_bin_dir) / "psql")] if pg_bin_dir else ["psql"])
    p = _run_cli(prefix + [clean_url, "-X", "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql],
                 {"PGPASSWORD": password if password is not None else (embedded_pw or "")}, timeout=timeout)
    if p.returncode != 0:
        raise ControlActionError(503, "database expire update failed")
    return p.stdout


def run_redis_dsn(redis_url: str, args: tuple[str, ...] | list[str], *, redis_bin_dir: str | None = None,
                  redis_cli_prefix: list[str] | None = None, timeout: float = 15.0) -> str:
    u = urllib.parse.urlsplit(redis_url)
    prefix = (list(redis_cli_prefix) if redis_cli_prefix
              else ([str(Path(redis_bin_dir) / "redis-cli")] if redis_bin_dir else ["redis-cli"]))
    argv = prefix + ["-h", u.hostname or "127.0.0.1", "-p", str(u.port or 6379)]
    if u.username and urllib.parse.unquote(u.username) != "default":
        argv += ["--user", urllib.parse.unquote(u.username)]
    if u.scheme == "rediss":
        argv.append("--tls")
    p = _run_cli(argv + list(args),
                 {"REDISCLI_AUTH": urllib.parse.unquote(u.password) if u.password else ""}, timeout=timeout)
    if p.returncode != 0:
        raise ControlActionError(503, "redis cache invalidation failed")
    return p.stdout


def make_runtime_secrets() -> dict[str, str]:
    return {
        "pg_password": secrets.token_hex(24),
        "jwt_secret": secrets.token_hex(48),
        "jwt_issuer": f"rustchat-lite-acc-{secrets.token_hex(4)}",
        "jwt_audience": f"rustchat-lite-acc-aud-{secrets.token_hex(4)}",
        "encryption_key": secrets.token_hex(32),
        "admin_user": f"admin_{secrets.token_hex(4)}@example.invalid",
        "admin_password": gen_password(),
        "s3_access_key": f"LK{secrets.token_hex(10).upper()}",
        "s3_secret_key": secrets.token_hex(24),
        "s3_bucket": f"lite-acc-{secrets.token_hex(6)}",
    }


class ExternalBackendManager:
    """Already-running backend (optionally controllable via psql/redis-cli when URLs are given)."""

    def __init__(self, base_url: str, pg_url: str | None = None, redis_url: str | None = None):
        self.base_url = base_url.rstrip("/")
        self.site_url = self.base_url
        self.pg_url = pg_url
        self.redis_url = redis_url

    def is_healthy(self) -> bool:
        code, _, _ = http_api(self.base_url, "GET", "/api/v1/health/live", timeout=5)
        return code == 200

    def wait_healthy(self, timeout_s: float = 90.0) -> bool:
        return wait_http_status(self.base_url + "/api/v1/health/live", 200, timeout_s)

    def stop(self):
        raise ControlActionError(501, "backend lifecycle control unavailable without --backend-cmd or docker mode")

    def start(self):
        raise ControlActionError(501, "backend lifecycle control unavailable without --backend-cmd or docker mode")

    def restart(self):
        raise ControlActionError(501, "backend lifecycle control unavailable without --backend-cmd or docker mode")

    def pause(self):
        raise ControlActionError(501, "pause unavailable in external mode")

    def unpause(self):
        return

    def psql(self, sql: str, timeout: float = 20.0) -> str:
        if not self.pg_url:
            raise ControlActionError(501, "expire_session requires docker mode or --pg-url with psql installed")
        return run_psql_dsn(self.pg_url, sql, timeout=timeout)

    def redis_cli(self, *args: str, timeout: float = 15.0) -> str:
        if not self.redis_url:
            raise ControlActionError(501, "expire_session requires docker mode or --redis-url with redis-cli installed")
        return run_redis_dsn(self.redis_url, list(args), timeout=timeout)

    def cleanup(self):
        pass


class ProcessBackendManager(ExternalBackendManager):
    """Manages a local backend child process launched via argv list or legacy --backend-cmd."""

    def __init__(self, base_url: str, cmd: str | None, runtime_dir: Path, cwd: str | None = None,
                 extra_env: dict[str, str] | None = None, pg_url: str | None = None, redis_url: str | None = None,
                 argv: list[str] | None = None, signal_pause: bool = False):
        super().__init__(base_url, pg_url, redis_url)
        self.cmd = cmd
        self.argv = list(argv) if argv else None
        self.signal_pause = signal_pause
        self.runtime_dir = Path(runtime_dir)
        self.cwd = cwd or str(runtime_dir)
        self.extra_env = dict(extra_env or {})
        self.proc: subprocess.Popen | None = None
        self._log_fh = None

    def _port_in_use_or_healthy(self) -> bool:
        return self.is_healthy()

    def start(self):
        if self.proc is not None and self.proc.poll() is None:
            if not self.wait_healthy(90):
                raise RuntimeError("running local backend process is not healthy")
            return
        log_path = self.runtime_dir / "backend-process.log"
        fd = os.open(str(log_path), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        os.chmod(log_path, 0o600)
        self._log_fh = os.fdopen(fd, "wb")
        env = os.environ.copy()
        env.update(self.extra_env)
        popen_arg = self.argv if self.argv else self.cmd
        use_shell = self.argv is None
        self.proc = subprocess.Popen(popen_arg, shell=use_shell, cwd=self.cwd, env=env,
                                     stdout=self._log_fh, stderr=subprocess.STDOUT, start_new_session=True)
        write_private_text(self.runtime_dir / "backend.pid", str(self.proc.pid) + "\n")
        if not self.wait_healthy(90):
            self.stop()
            tail = _read_log_tail(log_path, list(self.extra_env.values()))
            raise RuntimeError(f"local backend process did not become healthy within 90s; log_tail={tail[-1200:]}")

    def stop(self):
        p = self.proc
        if p is not None and p.poll() is None:
            try:
                os.killpg(os.getpgid(p.pid), signal.SIGCONT)
            except (ProcessLookupError, PermissionError):
                pass
            try:
                os.killpg(os.getpgid(p.pid), signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                pass
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(os.getpgid(p.pid), signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
                try:
                    p.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass
        self.proc = None
        if self._log_fh is not None:
            try:
                self._log_fh.close()
            except Exception:
                pass
            self._log_fh = None

    def restart(self):
        self.stop()
        self.start()

    def pause(self):
        if self.signal_pause and self.proc is not None and self.proc.poll() is None:
            os.killpg(os.getpgid(self.proc.pid), signal.SIGSTOP)
        else:
            self.stop()

    def unpause(self):
        if self.signal_pause:
            if self.proc is not None and self.proc.poll() is None:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGCONT)
            else:
                self.start()
        else:
            self.start()

    def cleanup(self):
        try:
            self.stop()
        except Exception:
            pass


class NativeProcessBackendManager(ProcessBackendManager):
    """Local-process native backend + optional local Dex, with native CLI DB/Redis control."""

    def __init__(self, backend_bin: str, env: dict[str, str], runtime_dir: Path, *,
                 pg_url: str, pg_admin_url: str, pg_password: str | None,
                 pg_admin_password: str | None, pg_database: str, redis_url: str,
                 pg_bin_dir: str | None = None, redis_bin_dir: str | None = None,
                 psql_prefix: list[str] | None = None, redis_cli_prefix: list[str] | None = None,
                 dex_bin: str | None = None, dex_settings: dict | None = None, dex_port: int | None = None):
        if not PG_DATABASE_RE.match(pg_database):
            raise ValueError(f"pg_database must match {PG_DATABASE_RE.pattern}")
        super().__init__(env["RUSTCHAT_SITE_URL"], None, runtime_dir, extra_env=env,
                         pg_url=pg_url, redis_url=redis_url, argv=[str(Path(backend_bin).resolve())],
                         signal_pause=True)
        self.pg_admin_url = pg_admin_url
        self.pg_password = pg_password
        self.pg_admin_password = pg_admin_password
        self.pg_database = pg_database
        self.pg_bin_dir = pg_bin_dir
        self.redis_bin_dir = redis_bin_dir
        self.psql_prefix = psql_prefix
        self.redis_cli_prefix = redis_cli_prefix
        self.dex_bin = str(Path(dex_bin).resolve()) if dex_bin else None
        self.dex_settings = dex_settings
        self.dex_port = dex_port
        self.dex_proc: subprocess.Popen | None = None
        self._dex_log_fh = None
        self.created_database = False

    def _psql_admin(self, sql: str, timeout: float = 30.0) -> str:
        return run_psql_dsn(self.pg_admin_url, sql, password=self.pg_admin_password,
                            pg_bin_dir=self.pg_bin_dir, psql_prefix=self.psql_prefix, timeout=timeout)

    def prepare_database(self):
        row = self._psql_admin(f"SELECT 1 FROM pg_database WHERE datname = '{self.pg_database}'").strip()
        if row != "1":
            self._psql_admin(f'CREATE DATABASE "{self.pg_database}"', timeout=60)
            self.created_database = True

    def start_dex(self):
        if not self.dex_settings or not self.dex_bin:
            return
        if self.dex_proc is not None and self.dex_proc.poll() is None:
            return
        cfg_path = self.runtime_dir / "dex.yaml"
        http_bind = f"127.0.0.1:{self.dex_port}"
        write_private_text(cfg_path, build_dex_yaml(self.dex_settings, http_bind=http_bind))
        fd = os.open(str(self.runtime_dir / "dex-process.log"), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        self._dex_log_fh = os.fdopen(fd, "wb")
        dex_env = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "SSL_CERT_FILE") if k in os.environ}
        self.dex_proc = subprocess.Popen([self.dex_bin, "serve", str(cfg_path)], shell=False,
                                         cwd=str(self.runtime_dir), env=dex_env,
                                         stdout=self._dex_log_fh, stderr=subprocess.STDOUT, start_new_session=True)
        write_private_text(self.runtime_dir / "dex.pid", str(self.dex_proc.pid) + "\n")
        issuer = self.dex_settings["issuer"]
        if not wait_http_status(issuer + "/.well-known/openid-configuration", 200, 60):
            self.stop_dex()
            tail = _read_log_tail(self.runtime_dir / "dex-process.log", [self.dex_settings.get("client_secret", "")])
            raise RuntimeError(f"local Dex process did not become healthy within 60s; log_tail={tail[-600:]}")

    def stop_dex(self):
        p = self.dex_proc
        if p is not None and p.poll() is None:
            try:
                os.killpg(os.getpgid(p.pid), signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                pass
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(os.getpgid(p.pid), signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
                try:
                    p.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass
        self.dex_proc = None
        if self._dex_log_fh is not None:
            try:
                self._dex_log_fh.close()
            except Exception:
                pass
            self._dex_log_fh = None

    def psql(self, sql: str, timeout: float = 20.0) -> str:
        return run_psql_dsn(self.pg_url, sql, password=self.pg_password,
                            pg_bin_dir=self.pg_bin_dir, psql_prefix=self.psql_prefix, timeout=timeout)

    def redis_cli(self, *args: str, timeout: float = 15.0) -> str:
        return run_redis_dsn(self.redis_url, list(args), redis_bin_dir=self.redis_bin_dir,
                             redis_cli_prefix=self.redis_cli_prefix, timeout=timeout)

    def cleanup(self):
        try:
            self.stop()
        except Exception:
            pass
        try:
            self.stop_dex()
        except Exception:
            pass
        if self.created_database:
            try:
                self._psql_admin(f'DROP DATABASE IF EXISTS "{self.pg_database}"', timeout=30)
            except Exception:
                pass


class DockerBackendManager(ExternalBackendManager):
    def __init__(self, project: str, runtime_dir: Path, image: str, ports: dict[str, int], sec: dict[str, str],
                 replay_enabled: bool = False, enable_dex: bool = True, dex_image: str = DEFAULT_DEX_IMAGE,
                 socat_image: str = DEFAULT_SOCAT_IMAGE, dex_settings: dict | None = None):
        if not PROJECT_RE.match(project):
            raise ValueError("project must match ^lite-acc-[a-z0-9]{4,24}$")
        self.project = project
        self.runtime_dir = Path(runtime_dir)
        self.compose_path = self.runtime_dir / "compose.yaml"
        self.image = image
        self.ports = dict(ports)
        self.sec = dict(sec)
        self.replay_enabled = replay_enabled
        self.enable_dex = enable_dex
        self.dex_image = dex_image
        self.socat_image = socat_image
        self.dex_settings = dex_settings
        self.base_url = f"http://127.0.0.1:{self.ports['backend']}"
        self.site_url = self.base_url
        yaml_text = build_compose_yaml(project, image, self.ports, self.sec, replay_enabled, enable_dex, dex_image, socat_image)
        write_private_text(self.compose_path, yaml_text)
        write_private_text(self.runtime_dir / "project_name", project + "\n")
        if enable_dex:
            if dex_settings is None:
                raise ValueError("dex_settings required when enable_dex is True")
            write_private_text(self.runtime_dir / "dex.yaml", build_dex_yaml(dex_settings))

    def _compose_argv(self, *args: str) -> list[str]:
        return ["docker", "compose", "-p", self.project, "--project-directory", str(self.runtime_dir),
                "-f", str(self.compose_path), *args]

    def run_compose(self, *args: str, timeout: float = 120.0, check: bool = True) -> subprocess.CompletedProcess:
        p = subprocess.run(self._compose_argv(*args), capture_output=True, text=True, timeout=timeout)
        if check and p.returncode != 0:
            raise RuntimeError(f"docker compose {' '.join(args[:2])} failed (rc={p.returncode})")
        return p

    def up(self):
        self.run_compose("up", "-d", timeout=300)
        if not self.wait_healthy(240):
            raise RuntimeError("docker backend failed to become healthy within 240s")
        if self.enable_dex:
            self._ensure_dex_relay()

    def is_healthy(self) -> bool:
        return super().is_healthy()

    def _running_backend_cid(self) -> str:
        p = self.run_compose("ps", "-q", "--status", "running", "backend", check=False, timeout=20)
        cid = (p.stdout or "").strip().splitlines()
        return cid[0].strip() if cid and CID_RE.match(cid[0].strip()) else ""

    def stop(self):
        self.run_compose("stop", "-t", "10", "backend", timeout=90)
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline and self._running_backend_cid():
            time.sleep(0.4)

    def _ensure_dex_relay(self):
        if not self.enable_dex:
            return
        issuer = self.dex_settings["issuer"]
        if not wait_http_status(issuer + "/.well-known/openid-configuration", 200, 60):
            raise RuntimeError("local Dex container failed to serve discovery on host loopback")
        self.run_compose("up", "-d", "--force-recreate", "--no-deps", "dex-relay", timeout=90, check=False)
        probe_url = issuer + "/.well-known/openid-configuration"
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            try:
                cid = self._running_backend_cid()
                if cid:
                    p = subprocess.run(["docker", "exec", cid, "wget", "-q", "-O", "/dev/null", probe_url],
                                       capture_output=True, timeout=10)
                    if p.returncode == 0:
                        return
            except Exception:
                pass
            time.sleep(1.0)
        raise RuntimeError("backend network namespace could not reach local Dex discovery via relay")

    def start(self):
        p = self.run_compose("start", "backend", check=False, timeout=90)
        if p.returncode != 0:
            self.run_compose("up", "-d", "backend", timeout=120)
        if not self.wait_healthy(90):
            raise RuntimeError("backend did not become healthy after start")
        self._ensure_dex_relay()

    def restart(self):
        self.run_compose("restart", "-t", "10", "backend", timeout=120)
        if not self.wait_healthy(90):
            raise RuntimeError("backend did not become healthy after restart")
        self._ensure_dex_relay()

    def pause(self):
        self.run_compose("pause", "backend", timeout=30)

    def unpause(self):
        self.run_compose("unpause", "backend", check=False, timeout=30)

    def _service_cid(self, service: str) -> str:
        p = self.run_compose("ps", "-q", service, check=False, timeout=20)
        cid = (p.stdout or "").strip().splitlines()[0].strip() if (p.stdout or "").strip() else ""
        if not CID_RE.match(cid):
            raise ControlActionError(503, f"container for {service} unavailable")
        return cid

    def psql(self, sql: str, timeout: float = 20.0) -> str:
        cid = self._service_cid("postgres")
        p = subprocess.run(["docker", "exec", cid, "psql", "-U", "rustchat", "-d", "rustchat", "-X", "-tA",
                            "-v", "ON_ERROR_STOP=1", "-c", sql], capture_output=True, text=True, timeout=timeout)
        if p.returncode != 0:
            raise ControlActionError(503, "database expire update failed")
        return p.stdout

    def redis_cli(self, *args: str, timeout: float = 15.0) -> str:
        cid = self._service_cid("redis")
        p = subprocess.run(["docker", "exec", cid, "redis-cli", *args], capture_output=True, text=True, timeout=timeout)
        if p.returncode != 0:
            raise ControlActionError(503, "redis cache invalidation failed")
        return p.stdout

    def cleanup(self):
        try:
            self.run_compose("down", "-v", "--remove-orphans", "-t", "10", check=False, timeout=150)
        except Exception:
            pass


def bootstrap_fixtures(base_url: str, admin_user: str, admin_password: str) -> dict:
    base = base_url.rstrip("/")
    if not wait_http_status(base + "/api/v1/health/live", 200, 180):
        raise RuntimeError("backend health check timed out before fixture bootstrap")
    admin_tok = login_token(base, admin_user, admin_password)
    tag = secrets.token_hex(4)
    users = {}
    for ukey, uname in (("a", f"liteacc_a_{tag}"), ("b", f"liteacc_b_{tag}")):
        email = f"{uname}@example.invalid"
        pw = gen_password()
        _, ubody = must_api(base, "POST", "/api/v1/admin/users", admin_tok,
                            {"username": uname, "email": email, "password": pw, "role": "member"}, codes=(200, 201))
        tok = login_token(base, email, pw)
        _, me = must_api(base, "GET", "/api/v4/users/me", tok)
        mm_id = me["id"]
        claims = jwt_payload(tok)
        uuid_id = str(claims["sub"]).lower()
        users[ukey] = {"username": uname, "email": email, "password": pw, "id": mm_id, "uuid": uuid_id,
                       "token": tok, "login_id": email}
    team_name = f"liteacc-team-{tag}"
    _, team = must_api(base, "POST", "/api/v1/teams", admin_tok,
                       {"name": team_name, "display_name": "Lite Acceptance Team"}, codes=(200, 201))
    team_id_raw = team["id"]
    for tag_u in ("a", "b"):
        code, _, _ = http_api(base, "POST", f"/api/v4/teams/{team_id_raw}/members", admin_tok,
                              {"user_id": users[tag_u]["id"]})
        if code not in (200, 201, 409):
            raise RuntimeError(f"team membership add failed HTTP {code}")
    _, teams_a = must_api(base, "GET", "/api/v4/users/me/teams", users["a"]["token"])
    team_id = next((t["id"] for t in teams_a if t.get("name") == team_name), team_id_raw)

    chans = {}
    for key, name, ctype in (("public_channel_id", f"liteacc-pub-{tag}", "O"),
                             ("private_channel_id", f"liteacc-priv-{tag}", "P")):
        _, ch = must_api(base, "POST", "/api/v4/channels", admin_tok,
                         {"team_id": team_id, "name": name, "display_name": name, "type": ctype}, codes=(200, 201))
        cid = ch["id"]
        for tag_u in ("a", "b"):
            code, _, _ = http_api(base, "POST", f"/api/v4/channels/{cid}/members", admin_tok,
                                  {"user_id": users[tag_u]["id"]})
            if code not in (200, 201, 409):
                raise RuntimeError(f"channel membership add failed HTTP {code}")
        chans[key] = cid
    _, dm = must_api(base, "POST", "/api/v4/channels/direct", users["a"]["token"],
                     [users["a"]["id"], users["b"]["id"]], codes=(200, 201))
    chans["dm_channel_id"] = dm["id"]
    for i in range(5):
        must_api(base, "POST", "/api/v4/posts", users["a"]["token"],
                 {"channel_id": chans["public_channel_id"], "message": f"fixture seed {i} {tag}",
                  "client_msg_id": str(uuid.uuid4())}, codes=(200, 201))
    return {
        "user_a": users["a"],
        "user_b": users["b"],
        "team_id": team_id,
        "public_channel_id": chans["public_channel_id"],
        "private_channel_id": chans["private_channel_id"],
        "dm_channel_id": chans["dm_channel_id"],
        "admin_user": admin_user,
        "admin_password": admin_password,
        "admin_token": admin_tok,
        "oidc": None,
    }


def configure_local_dex_sso(fixtures: dict, manager, admin_token: str) -> dict:
    d = manager.dex_settings
    base = manager.base_url
    issuer = d["issuer"]
    body = {
        "provider_key": "oidc",
        "provider_type": "oidc",
        "display_name": "Dex Local Acceptance",
        "issuer_url": issuer,
        "client_id": d["client_id"],
        "client_secret": d["client_secret"],
        "scopes": ["openid", "profile", "email"],
        "is_active": True,
        "auto_provision": True,
        "default_role": "member",
    }
    code, _, out = http_api(base, "POST", "/api/v1/admin/sso", admin_token, body)
    if code not in (200, 201):
        if code in (400, 409, 422):
            _, existing = must_api(base, "GET", "/api/v1/admin/sso", admin_token)
            row = next((r for r in existing if r.get("provider_key") == "oidc"), None)
            if row:
                must_api(base, "PUT", f"/api/v1/admin/sso/{row['id']}", admin_token, body, codes=(200, 201))
            else:
                raise RuntimeError(f"SSO provider creation failed HTTP {code}")
        else:
            raise RuntimeError(f"SSO provider creation failed HTTP {code}")

    verifier = secrets.token_urlsafe(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode("ascii")
    state = secrets.token_urlsafe(32)
    start_url = (f"{base}/api/v1/oauth2/oidc/login?mobile=true&state={state}"
                 f"&code_challenge={challenge}&code_challenge_method=S256&redirect_to=mmauth%3A%2F%2Fcallback")
    opener = urllib.request.build_opener(_NoRedirectHandler())

    deadline = time.monotonic() + 45
    last_status = -1
    while time.monotonic() < deadline:
        try:
            r = opener.open(urllib.request.Request(start_url, method="GET"), timeout=10)
            last_status = r.status
            r.close()
        except urllib.error.HTTPError as e:
            last_status = e.code
            loc = e.headers.get("Location", "")
            e.read()
            if last_status in (302, 307) and loc.startswith(issuer + "/auth"):
                fixtures["oidc"] = {"issuer": issuer, "email": d["email"], "username": d["username"],
                                    "password": d["password"]}
                return fixtures["oidc"]
        except Exception:
            pass
        time.sleep(1.0)
    raise RuntimeError(f"backend OIDC discovery via local Dex did not produce Dex redirect (last status {last_status})")


def configure_external_sso_provider(base_url: str, admin_token: str, issuer: str, client_id: str, client_secret: str) -> None:
    body = {
        "provider_key": "oidc",
        "provider_type": "oidc",
        "display_name": "External Acceptance OIDC",
        "issuer_url": issuer,
        "client_id": client_id,
        "client_secret": client_secret,
        "scopes": ["openid", "profile", "email"],
        "is_active": True,
        "auto_provision": True,
        "default_role": "member",
    }
    code, _, _ = http_api(base_url, "POST", "/api/v1/admin/sso", admin_token, body)
    if code in (200, 201):
        return
    if code in (400, 409, 422):
        _, existing = must_api(base_url, "GET", "/api/v1/admin/sso", admin_token)
        rows = existing if isinstance(existing, list) else (existing or {}).get("providers", [])
        row = next((r for r in rows if r.get("provider_key") == "oidc"), None)
        if row:
            must_api(base_url, "PUT", f"/api/v1/admin/sso/{row['id']}", admin_token, body, codes=(200, 201))
            return
    raise RuntimeError(f"external SSO provider registration failed HTTP {code}")


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class _FormInputParser(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.action = None
        self.fields: dict[str, str] = {}

    def handle_starttag(self, tag, attrs):
        d = dict(attrs)
        if tag == "form" and d.get("action") is not None and self.action is None:
            self.action = d.get("action")
        elif tag == "input" and d.get("name") and d.get("type", "") != "submit":
            self.fields[d["name"]] = d.get("value") or ""


def verify_oidc_form_exchange(base_url: str, oidc: dict, timeout: float = 60.0) -> dict:
    """Host-side smoke of the same Dex form flow iOS test02 performs (in-memory only)."""
    base = base_url.rstrip("/")
    cj = http.cookiejar.CookieJar()
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj), _NoRedirectHandler())
    verifier = secrets.token_urlsafe(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode("ascii")
    state = secrets.token_urlsafe(32)
    start_url = (f"{base}/api/v1/oauth2/oidc/login?mobile=true&state={state}"
                 f"&code_challenge={challenge}&code_challenge_method=S256&redirect_to=mmauth%3A%2F%2Fcallback")

    def get(url: str, data: bytes | None = None, ctype: str | None = None):
        headers = {"User-Agent": "RustChatLite/1.0 CFNetwork/1568 Darwin/24"}
        if ctype:
            headers["Content-Type"] = ctype
        req = urllib.request.Request(url, data=data, headers=headers, method="POST" if data is not None else "GET")
        try:
            r = opener.open(req, timeout=20)
            body = r.read(2 * 1024 * 1024)
            return r.status, r.headers, body
        except urllib.error.HTTPError as e:
            body = e.read(2 * 1024 * 1024)
            return e.code, e.headers, body

    code, hdrs, _ = get(start_url)
    if code not in (302, 303, 307, 308) or not hdrs.get("Location"):
        raise RuntimeError(f"OIDC login start returned {code}, expected redirect")
    url = urllib.parse.urljoin(start_url, hdrs["Location"])
    final_cb = None
    for _ in range(14):
        status, headers, raw = get(url)
        if status in (300, 301, 302, 303, 307, 308) and headers.get("Location"):
            nxt = urllib.parse.urljoin(url, headers["Location"])
            if urllib.parse.urlsplit(nxt).scheme == "mmauth":
                final_cb = nxt
                break
            url = nxt
            continue
        if status == 200:
            text = raw.decode("utf-8", "replace")
            parser = _FormInputParser()
            parser.feed(text)
            if parser.action is None:
                raise RuntimeError("Dex 200 page had no form action")
            fields = dict(parser.fields)
            fields["login"] = oidc["email"]
            fields["password"] = oidc["password"]
            payload = "&".join(f"{urllib.parse.quote_plus(k)}={urllib.parse.quote_plus(v)}" for k, v in sorted(fields.items())).encode("utf-8")
            post_url = urllib.parse.urljoin(url, parser.action)
            pstatus, pheaders, _ = get(post_url, payload, "application/x-www-form-urlencoded")
            if pstatus not in (300, 301, 302, 303, 307, 308) or not pheaders.get("Location"):
                raise RuntimeError(f"Dex form POST returned {pstatus} without redirect")
            url = urllib.parse.urljoin(post_url, pheaders["Location"])
            continue
        raise RuntimeError(f"OIDC form flow unexpected HTTP {status}")

    if not final_cb:
        raise RuntimeError("OIDC form flow did not reach mmauth:// callback")
    qs = urllib.parse.parse_qs(urllib.parse.urlsplit(final_cb).query)
    login_code = (qs.get("login_code") or [None])[0]
    srv = (qs.get("srv") or [None])[0]
    if not login_code or srv != base:
        raise RuntimeError("callback missing login_code or srv mismatch")
    exc_body = {"login_code": login_code, "code_verifier": verifier, "state": state}
    h, body = must_api(base, "POST", "/api/v4/users/login/sso/code-exchange", body=exc_body)
    token = (body.get("token") if isinstance(body, dict) else None) or h.get("token")
    if not token:
        raise RuntimeError("SSO code exchange response missing token")
    _, me = must_api(base, "GET", "/api/v4/users/me", token)
    if me.get("username") != oidc["username"]:
        raise RuntimeError(f"OIDC username mismatch: got {me.get('username')!r}")
    must_api(base, "POST", "/api/v4/users/logout", token, body={}, codes=(200,))
    return {"username": me["username"], "ok": True}


class ControlServer:
    def __init__(self, manager, fixtures: dict, cap: str | None = None, host: str = "127.0.0.1", port: int = 0,
                 admin_creds: tuple[str, str] | None = None):
        self.manager = manager
        self.fixtures = fixtures
        self.cap = cap or secrets.token_urlsafe(32)
        self.fixture_uuids = {fixtures["user_a"]["uuid"].lower(), fixtures["user_b"]["uuid"].lower()}
        self.user_aliases = {
            "a": fixtures["user_a"], "b": fixtures["user_b"],
            fixtures["user_a"]["id"]: fixtures["user_a"], fixtures["user_b"]["id"]: fixtures["user_b"],
            fixtures["user_a"]["uuid"].lower(): fixtures["user_a"], fixtures["user_b"]["uuid"].lower(): fixtures["user_b"],
        }
        self.admin_creds = admin_creds
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                return

            def do_POST(self):
                self.connection.settimeout(10)
                auth = self.headers.get("Authorization", "")
                expected = "Bearer " + outer.cap
                try:
                    ok_auth = hmac.compare_digest(auth.encode("utf-8"), expected.encode("utf-8"))
                except (UnicodeEncodeError, UnicodeDecodeError):
                    ok_auth = False
                if not ok_auth:
                    return self._reply(401, {"ok": False, "error": "unauthorized"})
                try:
                    length_s = self.headers.get("Content-Length", "")
                    length = int(length_s)
                except ValueError:
                    return self._reply(400, {"ok": False, "error": "invalid_content_length"})
                if length < 0 or length > MAX_CONTROL_BODY:
                    self.close_connection = True
                    return self._reply(413, {"ok": False, "error": "body_too_large"})
                raw = self.rfile.read(length)
                try:
                    payload = json.loads(raw.decode("utf-8")) if raw else {}
                except (ValueError, UnicodeDecodeError):
                    return self._reply(400, {"ok": False, "error": "invalid_json"})
                if not isinstance(payload, dict):
                    return self._reply(400, {"ok": False, "error": "invalid_json_object"})
                status, body = outer.execute(payload, on_shutdown=lambda: threading.Timer(0.1, self.server.shutdown).start())
                return self._reply(status, body)

            def _reply(self, status: int, obj: dict):
                data = json.dumps(obj).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(data)

        class Server(http.server.ThreadingHTTPServer):
            daemon_threads = True
            allow_reuse_address = True

            def handle_error(self, request, client_address):
                pass

        self._server = Server((host, port), Handler)
        self._thread: threading.Thread | None = None
        self.url = f"http://{host}:{self._server.server_address[1]}/control"

    def start(self) -> str:
        if self._thread is None or not self._thread.is_alive():
            self._thread = threading.Thread(target=self._server.serve_forever, kwargs={"poll_interval": 0.2}, daemon=True)
            self._thread.start()
        return self.url

    def stop(self):
        if self._thread is not None:
            self._server.shutdown()
            self._server.server_close()
            self._thread.join(timeout=5)
            self._thread = None
        else:
            self._server.server_close()

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *exc):
        self.stop()

    def _admin_token(self) -> str:
        tok = self.fixtures.get("admin_token")
        if tok:
            code, _, _ = http_api(self.manager.base_url, "GET", "/api/v4/users/me", tok, timeout=10)
            if code == 200:
                return tok
        if self.admin_creds:
            tok = login_token(self.manager.base_url, self.admin_creds[0], self.admin_creds[1])
            self.fixtures["admin_token"] = tok
            return tok
        if tok:
            return tok
        raise ControlActionError(503, "admin credentials unavailable")

    def _resolve_target_user(self, payload: dict) -> dict:
        u = payload.get("user")
        if u is None:
            u = payload.get("user_id")
        key = str(u).lower() if u is not None else ""
        target = self.user_aliases.get(u) or self.user_aliases.get(key)
        if target is None:
            raise ControlActionError(403, "user_not_allowed")
        return target

    def _action_expire_session(self, payload: dict) -> dict:
        sid = payload.get("session_id") or payload.get("sid")
        uid = None
        if payload.get("token") is not None:
            tok = payload.get("token")
            if not isinstance(tok, str) or len(tok) > 8192:
                raise ControlActionError(400, "invalid_token_input")
            try:
                claims = jwt_payload(tok)
            except Exception:
                raise ControlActionError(400, "invalid_token_input")
            sid = claims.get("sid") or sid
            sub = str(claims.get("sub", "")).lower()
            if sub:
                uid = sub
        if not isinstance(sid, str) or not UUID_RE.match(sid):
            raise ControlActionError(400, "invalid_session_id")
        sid_l = sid.lower()
        u_key = payload.get("user") if payload.get("user") is not None else payload.get("user_id")
        if uid is None and u_key is not None:
            target = self._resolve_target_user(payload)
            uid = target["uuid"].lower()
        if uid is None:
            out = self.manager.psql(f"SELECT user_id FROM user_sessions WHERE id = '{sid_l}' LIMIT 1").strip()
            uid = out.splitlines()[0].strip().lower() if out else ""
        if not isinstance(uid, str) or not UUID_RE.match(uid):
            raise ControlActionError(404, "session_not_found")
        uid_l = uid.lower()
        if uid_l not in self.fixture_uuids:
            raise ControlActionError(403, "user_not_allowed")
        u_key2 = payload.get("user") if payload.get("user") is not None else payload.get("user_id")
        if u_key2 is not None:
            target = self._resolve_target_user(payload)
            if target["uuid"].lower() != uid_l:
                raise ControlActionError(403, "user_not_allowed")
        sql = (f"UPDATE user_sessions SET expires_at = NOW() - INTERVAL '1 second' "
               f"WHERE id = '{sid_l}' AND user_id = '{uid_l}' RETURNING id")
        out = self.manager.psql(sql)
        returned = [line.strip().lower() for line in (out or "").splitlines() if line.strip()]
        if sid_l not in returned:
            raise ControlActionError(404, "session_not_found")
        self.manager.redis_cli("DEL", f"sess:{sid_l}")
        return {"ok": True}

    def _action_revoke_all(self, payload: dict) -> dict:
        target = self._resolve_target_user(payload)
        admin_tok = self._admin_token()
        path = f"/api/v4/users/{target['id']}/sessions/revoke/all"
        code, _, _ = http_api(self.manager.base_url, "POST", path, admin_tok, body={})
        if code != 200:
            if code == 401 and self.admin_creds:
                admin_tok = login_token(self.manager.base_url, self.admin_creds[0], self.admin_creds[1])
                self.fixtures["admin_token"] = admin_tok
                code, _, _ = http_api(self.manager.base_url, "POST", path, admin_tok, body={})
            if code != 200:
                raise ControlActionError(503, "revoke_all_failed")
        return {"ok": True}

    def execute(self, payload: dict, on_shutdown=None) -> tuple[int, dict]:
        try:
            action = payload.get("action")
            if not isinstance(action, str) or action not in ALLOWED_ACTIONS:
                raise ControlActionError(400, "action_not_allowed")
            if action in ("close", "shutdown"):
                if on_shutdown:
                    on_shutdown()
                return 200, {"ok": True}
            if action == "health":
                ok = self.manager.is_healthy()
                return (200 if ok else 503), {"ok": ok}
            if action == "restart_backend":
                self.manager.restart()
            elif action == "stop_backend":
                self.manager.stop()
            elif action == "start_backend":
                self.manager.start()
            elif action == "pause_backend":
                self.manager.pause()
            elif action == "unpause_backend":
                self.manager.unpause()
            elif action == "expire_session":
                return 200, self._action_expire_session(payload)
            elif action == "revoke_all_sessions":
                return 200, self._action_revoke_all(payload)
            return 200, {"ok": True}
        except ControlActionError as e:
            return e.status, {"ok": False, "error": e.code}
        except subprocess.TimeoutExpired:
            return 504, {"ok": False, "error": "action_timeout"}
        except Exception:
            return 503, {"ok": False, "error": "action_failed"}


def run_control_self_check(server: ControlServer, fixtures: dict, manager, do_restart: bool = False,
                           verify_oidc: bool = False) -> dict:
    base = manager.base_url
    results = []

    def record(name: str, ok: bool, detail: str = ""):
        results.append({"check": name, "status": "pass" if ok else "fail", "detail": "" if ok else detail})

    code, _, body = http_api(base, "GET", "/api/v1/health/live", timeout=10)
    record("health_live", code == 200, f"HTTP {code}")

    # HTTP endpoint checks: wrong cap rejected; valid cap accepted for bounded action.
    bad_req = urllib.request.Request(server.url, data=b'{"action":"health"}',
                                     headers={"Content-Type": "application/json", "Authorization": "Bearer wrong-cap-value-123456"},
                                     method="POST")
    try:
        with urllib.request.urlopen(bad_req, timeout=10) as r:
            bad_code = r.status
    except urllib.error.HTTPError as e:
        bad_code = e.code
    record("wrong_cap_rejected", bad_code == 401, f"got HTTP {bad_code}")

    def ctrl(payload: dict) -> tuple[int, dict]:
        code_c, out = http_api_control(server.url, server.cap, payload)
        return code_c, out if isinstance(out, dict) else {}

    sc, sb = ctrl({"action": "not_a_real_action"})
    record("unknown_action_rejected", sc in (400, 403), f"HTTP {sc}")

    fake_sid = str(uuid.uuid4())

    # Mint a throwaway user A session and expire ONLY that session via control.
    tok_throw = login_token(base, fixtures["user_a"]["email"], fixtures["user_a"]["password"])
    sid_throw = str(jwt_payload(tok_throw).get("sid")).lower()
    c1, b1 = ctrl({"action": "expire_session", "session_id": sid_throw, "user": "a"})
    st_me = http_api(base, "GET", "/api/v4/users/me", tok_throw, timeout=10)[0]
    record("expire_session_http_401", c1 == 200 and st_me == 401, f"control={c1} me={st_me} body_keys={list(b1.keys())}")
    # Original fixture token must still be valid (session-scoped, not user-wide).
    st_me_fixture = http_api(base, "GET", "/api/v4/users/me", fixtures["user_a"]["token"], timeout=10)[0]
    record("expire_session_isolated_to_target_session", st_me_fixture == 200, f"fixture token HTTP {st_me_fixture}")

    # Non-fixture user UUID rejected with 403.
    sc2, _ = ctrl({"action": "expire_session", "session_id": fake_sid, "user_id": str(uuid.uuid4())})
    record("expire_non_fixture_user_rejected", sc2 in (403, 404), f"HTTP {sc2}")

    sc_rv, _ = ctrl({"action": "revoke_all_sessions", "user": "b"})
    tok_b_old = fixtures["user_b"]["token"]
    st_b_after = http_api(base, "GET", "/api/v4/users/me", tok_b_old, timeout=10)[0]
    fixtures["user_b"]["token"] = login_token(base, fixtures["user_b"]["email"], fixtures["user_b"]["password"])
    record("revoke_all_sessions_user_b", sc_rv == 200 and st_b_after == 401, f"control={sc_rv} old_b_me={st_b_after}")

    sc_outsider, _ = ctrl({"action": "revoke_all_sessions", "user": str(uuid.uuid4())})
    record("revoke_non_fixture_user_rejected", sc_outsider == 403, f"HTTP {sc_outsider}")

    if do_restart:
        cr, _ = ctrl({"action": "stop_backend"})
        record("stop_backend", cr == 200, f"HTTP {cr}")
        cs, _ = ctrl({"action": "start_backend"})
        record("start_backend", cs == 200 and wait_http_status(base + "/api/v1/health/live", 200, 60), f"HTTP {cs}")
        crr, _ = ctrl({"action": "restart_backend"})
        record("restart_backend", crr == 200 and wait_http_status(base + "/api/v1/health/live", 200, 60), f"HTTP {crr}")
        cp, _ = ctrl({"action": "pause_backend"})
        cup, _ = ctrl({"action": "unpause_backend"})
        record("pause_unpause_backend", cp == 200 and cup == 200 and wait_http_status(base + "/api/v1/health/live", 200, 60),
               f"pause={cp} unpause={cup}")
        if verify_oidc and fixtures.get("oidc"):
            try:
                verify_oidc_form_exchange(base, fixtures["oidc"])
                record("oidc_form_exchange_after_restart", True)
            except Exception as e:
                record("oidc_form_exchange_after_restart", False, f"{type(e).__name__}: {e}")
    elif verify_oidc and fixtures.get("oidc"):
        try:
            verify_oidc_form_exchange(base, fixtures["oidc"])
            record("oidc_form_exchange", True)
        except Exception as e:
            record("oidc_form_exchange", False, f"{type(e).__name__}: {e}")

    passed = sum(1 for r in results if r["status"] == "pass")
    failed = sum(1 for r in results if r["status"] == "fail")
    return {"pass": passed, "fail": failed, "skip": 0, "checks": results,
            "status": "pass" if failed == 0 else "fail", "ok": failed == 0}


def http_api_control(url: str, cap: str, payload: dict) -> tuple[int, object]:
    req = urllib.request.Request(url, data=json.dumps(payload).encode("utf-8"),
                                 headers={"Content-Type": "application/json", "Authorization": "Bearer " + cap},
                                 method="POST")
    try:
        with urllib.request.urlopen(req, timeout=180) as r:
            raw = r.read(65536)
            code = r.status
    except urllib.error.HTTPError as e:
        raw, code = e.read(65536), e.code
    try:
        obj = json.loads(raw) if raw else {}
    except ValueError:
        obj = {}
    return code, obj


def collect_all_secrets(fixtures: dict | None, sec: dict | None, control_cap: str | None, dex_settings: dict | None) -> list[str]:
    vals = [control_cap or "", os.environ.get("LIVE_ACC_OIDC_CLIENT_SECRET", "")]
    for s in (sec or {}).values():
        vals.append(s)
    for k, v in (fixtures or {}).items():
        if isinstance(v, str) and ("password" in k or "token" in k):
            vals.append(v)
        elif isinstance(v, dict):
            for kk in ("password", "token"):
                if v.get(kk):
                    vals.append(v[kk])
    for k in ("client_secret", "password"):
        if dex_settings and dex_settings.get(k):
            vals.append(dex_settings[k])
    return [v for v in vals if isinstance(v, str) and len(v) >= 4]


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="live_acceptance.py",
        description=(
            "Disposable mobile live acceptance orchestrator (#707/#576/#578). Default `run` mode creates an isolated "
            "Docker stack (project lite-acc-<random>, loopback-only dynamic ports, backend image ghcr.io/kubedoio/rustchat-backend:0.6.2, "
            "REALTIME_REPLAY_ENABLED=false for memory 128-event ring eviction -> replay_window_exceeded, local Dex OIDC so iOS test02 "
            "runs without skips), bootstraps synthetic fixtures, runs selected live suites, and removes containers/volumes/networks "
            "and temp dirs in finally. Pass --backend-image with a locally built image containing #696 client close fix for "
            "BackendTransportSmokeTest (--include-smoke). Pass --mode external --backend-url URL (or --backend-cmd CMD) for CI "
            "macOS runners without Docker. See mobile/docs/live-acceptance.md for exact CI steps."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    sub = ap.add_subparsers(dest="subcommand", required=True)

    def add_common(p):
        p.add_argument("--output-dir", default=None, help="Directory for sanitized report.json and scrubbed logs (secrets never written)")
        p.add_argument("--backend-url", default=None, help="External backend base URL (external mode or fixture bootstrap against existing backend)")
        p.add_argument("--backend-cmd", default=None, help="Legacy shell command to start a local backend process")
        p.add_argument("--backend-bin", default=None, help="Path to built rustchat binary (shell=False argv, local-process mode)")
        p.add_argument("--mode", choices=["docker", "external", "local-process"], default=None, help="Backend provisioning mode (default docker)")
        p.add_argument("--postgres-host", default=None, help="Postgres host for local-process mode (default 127.0.0.1)")
        p.add_argument("--postgres-port", type=int, default=None, help="Postgres port for local-process mode")
        p.add_argument("--postgres-user", default=None, help="Postgres user for local-process mode (default postgres)")
        p.add_argument("--postgres-password-env", default="LIVE_ACC_PG_PASSWORD", help="Env var holding Postgres password (never passed via argv)")
        p.add_argument("--pg-database", default=None, help="Database name matching ^lite_acc_[a-z0-9_]{1,32}$ (default random lite_acc_<hex>)")
        p.add_argument("--pg-admin-url", default=None, help="Maintenance Postgres URL (default postgres DB as --postgres-user); psql admin ops")
        p.add_argument("--pg-bin-dir", default=None, help="Directory containing psql (e.g. Homebrew postgresql@16 bin)")
        p.add_argument("--redis-bin-dir", default=None, help="Directory containing redis-cli")
        p.add_argument("--psql-cmd", default=None, help="Custom psql argv prefix override (default env LIVE_ACC_PSQL_CMD or psql)")
        p.add_argument("--redis-cli-cmd", default=None, help="Custom redis-cli argv prefix override (default env LIVE_ACC_REDIS_CLI_CMD or redis-cli)")
        p.add_argument("--s3-endpoint", default=None, help="S3 endpoint URL reachable by backend (local-process mode)")
        p.add_argument("--s3-access-key-env", default="LIVE_ACC_S3_ACCESS_KEY", help="Env var holding S3 access key")
        p.add_argument("--s3-secret-key-env", default="LIVE_ACC_S3_SECRET_KEY", help="Env var holding S3 secret key")
        p.add_argument("--dex-bin", default=None, help="Path to Dex binary for local-process mode (default dex on PATH)")
        p.add_argument("--pg-url", default=None, help="Postgres DSN for external/local-process expire_session (psql CLI; keep in env via PGPASSWORD)")
        p.add_argument("--redis-url", default=None, help="Redis URL for external/local-process expire_session (redis-cli)")
        p.add_argument("--admin-user", default=None, help="Admin login_id for external backend fixture bootstrap")
        p.add_argument("--admin-password", default=None, help="Admin password for external backend (prefer LIVE_ACC_ADMIN_PASSWORD env)")
        p.add_argument("--fixtures-file", default=None, help="Optional 0600 JSON file with pre-created fixtures (skips fixture bootstrap)")
        p.add_argument("--oidc-issuer", default=None)
        p.add_argument("--oidc-user", default=None, help="OIDC form login (email)")
        p.add_argument("--oidc-password", default=None, help="OIDC password (prefer LIVE_ACC_OIDC_PASSWORD env)")
        p.add_argument("--oidc-username", default=None, help="Expected username claim for OIDC user")
        p.add_argument("--oidc-client-id", default=None, help="Optional OAuth client_id to auto-register provider_key=oidc on backend")
        p.add_argument("--oidc-client-secret", default=None, help="Optional OAuth client_secret (or LIVE_ACC_OIDC_CLIENT_SECRET env)")
        p.add_argument("--no-oidc", action="store_true", help="Disable local Dex container in docker mode (iOS test02 remote step will skip -> non-zero)")
        p.add_argument("--skip-control-self-check", action="store_true")

    p_run = sub.add_parser("run", help="Provision backend + fixtures + control server and run suites", formatter_class=argparse.RawDescriptionHelpFormatter,
                          description="Runs full live acceptance. Suites: --suites none|android|ios|android,ios (default auto by platform: android on Linux, ios on macOS; pass explicitly for CI).")
    add_common(p_run)
    p_run.add_argument("--backend-image", default=DEFAULT_BACKEND_IMAGE, help="Backend image for docker mode; pass locally built #696-fixed image for close handshake checks")
    p_run.add_argument("--project-name", default=None, help="Compose project name matching ^lite-acc-[a-z0-9]{4,24}$ (default random lite-acc-<hex8>)")
    p_run.add_argument("--replay-enabled", action="store_true", help="Enable REALTIME_REPLAY_ENABLED=true (default false so 128 memory ring yields replay_window_exceeded)")
    p_run.add_argument("--suites", default=None, help="Comma-separated subset of android,ios,none (default: android on Linux, ios on macOS)")
    p_run.add_argument("--include-smoke", action="store_true", help="Also run BackendTransportSmokeTest live methods with LITE_SMOKE_BASE_URL/LITE_SMOKE_TOKEN (requires #696-fixed backend image)")
    p_run.add_argument("--include-live-xcuitest", action="store_true", help="Also run RustChatLiteUITests with SIMCTL_CHILD_LITE_UI_TEST_LIVE=1 (expects 4 tests, 0 skips/failures)")
    p_run.add_argument("--android-adb", default=None)
    p_run.add_argument("--android-base-url", default=None, help="Override LITE_LIVE_BASE_URL seen by Android emulator (default maps 127.0.0.1->10.0.2.2)")
    p_run.add_argument("--no-install-apks", action="store_true")
    p_run.add_argument("--skip-xcodebuild", action="store_true")
    p_run.add_argument("--simulator-id", default=None)
    p_run.add_argument("--do-restart-check", action="store_true", help="Include stop/start/restart control self-check when no suite exercises them")
    p_run.add_argument("--verify-oidc", action="store_true", help="Run host-side Dex form flow smoke in control self-check")
    p_run.add_argument("--dry-run", action="store_true", help="Render redacted compose/runner plan without starting containers or tests")

    p_a = sub.add_parser("android", help="Run Android live suites against an external backend (requires --backend-url and --admin-user or --fixtures-file)")
    add_common(p_a)
    p_a.add_argument("--android-adb", default=None)
    p_a.add_argument("--android-base-url", default=None)
    p_a.add_argument("--include-smoke", action="store_true")
    p_a.add_argument("--no-install-apks", action="store_true")

    p_i = sub.add_parser("ios", help="Run iOS live journey classes on macOS simulator against an external backend")
    add_common(p_i)
    p_i.add_argument("--include-live-xcuitest", action="store_true")
    p_i.add_argument("--simulator-id", default=None)
    p_i.add_argument("--skip-xcodebuild", action="store_true")
    return ap


def resolve_suites(arg_suites: str | None) -> list[str]:
    if not arg_suites:
        return ["ios"] if sys.platform == "darwin" else ["android"]
    parts = [x.strip().lower() for x in arg_suites.split(",") if x.strip()]
    if parts == ["none"]:
        return []
    bad = set(parts) - {"android", "ios"}
    if bad:
        raise SystemExit(f"invalid suites: {sorted(bad)}")
    out = []
    for s in parts:
        if s not in out:
            out.append(s)
    return out


def prepare_fixtures_from_args(args, base_url: str, sec: dict | None) -> tuple[dict, dict | None]:
    dex_settings = None
    if args.fixtures_file:
        fixtures = json.loads(Path(args.fixtures_file).read_text(encoding="utf-8"))
        return fixtures, None
    admin_user = (sec or {}).get("admin_user") or args.admin_user
    admin_pw = (sec or {}).get("admin_password") or os.environ.get("LIVE_ACC_ADMIN_PASSWORD") or args.admin_password
    if not admin_user or not admin_pw:
        raise SystemExit("external bootstrap needs --admin-user and --admin-password (or LIVE_ACC_ADMIN_PASSWORD)")
    fixtures = bootstrap_fixtures(base_url, admin_user, admin_pw)
    fixtures = apply_external_oidc_args(args, fixtures, base_url)
    return fixtures, dex_settings


def apply_external_oidc_args(args, fixtures: dict, base_url: str) -> dict:
    if args.oidc_issuer and args.oidc_user and (args.oidc_password or os.environ.get("LIVE_ACC_OIDC_PASSWORD")):
        fixtures["oidc"] = {
            "issuer": args.oidc_issuer, "email": args.oidc_user,
            "username": args.oidc_username or args.oidc_user,
            "password": args.oidc_password or os.environ.get("LIVE_ACC_OIDC_PASSWORD"),
        }
        cid = args.oidc_client_id or os.environ.get("LIVE_ACC_OIDC_CLIENT_ID")
        csec = args.oidc_client_secret or os.environ.get("LIVE_ACC_OIDC_CLIENT_SECRET")
        if cid and csec and fixtures.get("admin_token"):
            configure_external_sso_provider(base_url.rstrip("/"), fixtures["admin_token"], args.oidc_issuer, cid, csec)
    return fixtures




def save_report(output_dir: str | None, report: dict, secrets_list: list[str]) -> str:
    clean = json.loads(scrub(json.dumps(report), secrets_list))
    blob = json.dumps(clean, indent=2, sort_keys=True)
    for s in secrets_list:
        if len(s) >= 4 and s in blob:
            raise RuntimeError("refusing to write report containing a secret")
    if output_dir:
        d = Path(output_dir)
        d.mkdir(parents=True, exist_ok=True, mode=0o700)
        p = d / "report.json"
        write_private_text(p, blob + "\n")
        proj = report.get("project")
        if isinstance(proj, str) and PROJECT_RE.match(proj):
            write_private_text(d / "project_name", proj + "\n")
        return str(p)
    return ""


def _handle_sigterm(signum, frame):
    raise SystemExit(143)


def build_local_process_plan(args) -> dict:
    bin_path = None
    if args.backend_bin:
        bin_path = Path(args.backend_bin).expanduser().resolve()
        if not bin_path.is_file() or not os.access(bin_path, os.X_OK):
            raise SystemExit(f"--backend-bin is not an executable file: {args.backend_bin}")
    u = urllib.parse.urlsplit(args.pg_url) if args.pg_url else None
    pg_host = args.postgres_host or (u.hostname if u else None) or "127.0.0.1"
    if not re.fullmatch(r"[A-Za-z0-9.:-]{1,255}", pg_host):
        raise SystemExit("invalid --postgres-host")
    pg_port = args.postgres_port or (u.port if u else None) or 5432
    if not (1 <= pg_port <= 65535):
        raise SystemExit("invalid --postgres-port")
    pg_user = args.postgres_user or (urllib.parse.unquote(u.username) if u and u.username else None) or "postgres"
    if not re.fullmatch(r"[A-Za-z0-9_.-]{1,63}", pg_user):
        raise SystemExit("invalid --postgres-user")
    pg_password = os.environ.get(args.postgres_password_env or "LIVE_ACC_PG_PASSWORD")
    if pg_password is None and u and u.password:
        pg_password = urllib.parse.unquote(u.password)
    pg_database = args.pg_database or f"lite_acc_{secrets.token_hex(6)}"
    if not PG_DATABASE_RE.match(pg_database):
        raise SystemExit(f"--pg-database must match {PG_DATABASE_RE.pattern}")
    if not args.redis_url:
        raise SystemExit("local-process mode requires --redis-url")
    if not args.s3_endpoint:
        raise SystemExit("local-process mode requires --s3-endpoint")
    s3_ak = os.environ.get(args.s3_access_key_env or "LIVE_ACC_S3_ACCESS_KEY", "")
    s3_sk = os.environ.get(args.s3_secret_key_env or "LIVE_ACC_S3_SECRET_KEY", "")
    if not s3_ak or not s3_sk:
        raise SystemExit(f"local-process mode requires env {args.s3_access_key_env} and {args.s3_secret_key_env}")
    backend_port, dex_port_alloc = allocate_ports(2)
    base_url = args.backend_url.rstrip("/") if args.backend_url else f"http://127.0.0.1:{backend_port}"
    backend_port = urllib.parse.urlsplit(base_url).port or 80
    dex_port = None if args.no_oidc else dex_port_alloc
    fixture_pg_url = f"postgres://{urllib.parse.quote(pg_user, safe='')}@{pg_host}:{pg_port}/{pg_database}"
    backend_pg_url = (f"postgres://{urllib.parse.quote(pg_user, safe='')}:{urllib.parse.quote(pg_password, safe='')}@{pg_host}:{pg_port}/{pg_database}"
                      if pg_password else fixture_pg_url)
    admin_url = args.pg_admin_url or f"postgres://{urllib.parse.quote(pg_user, safe='')}@{pg_host}:{pg_port}/postgres"
    pg_admin_password = None if args.pg_admin_url else pg_password
    if args.pg_admin_url:
        _, embedded_admin_pw = _strip_dsn_password(args.pg_admin_url)
        pg_admin_password = embedded_admin_pw if embedded_admin_pw is not None else pg_password

    sec = make_runtime_secrets()
    sec["s3_access_key"] = s3_ak
    sec["s3_secret_key"] = s3_sk
    backend_env = backend_environment_dict(
        sec, replay_enabled=bool(getattr(args, "replay_enabled", False)),
        server_host="127.0.0.1", server_port=backend_port, site_url=base_url,
        database_url=backend_pg_url, redis_url=args.redis_url, s3_endpoint=args.s3_endpoint,
        s3_public_endpoint=args.s3_endpoint)
    dex_settings = make_dex_settings(base_url, dex_port) if dex_port else None
    if dex_settings and os.environ.get("LIVE_ACC_DEX_PASSWORD"):
        dex_settings["password"] = os.environ["LIVE_ACC_DEX_PASSWORD"]
    dex_bin = None
    if not args.no_oidc:
        dex_bin = args.dex_bin or shutil.which("dex")
        if not dex_bin:
            raise SystemExit("local-process mode requires --dex-bin or dex on PATH (unless --no-oidc)")
        db = Path(dex_bin).expanduser().resolve()
        if not db.is_file() or not os.access(db, os.X_OK):
            raise SystemExit(f"--dex-bin is not an executable file: {dex_bin}")
        dex_bin = str(db)
    psql_prefix = shlex.split(args.psql_cmd or os.environ.get("LIVE_ACC_PSQL_CMD", "")) or None
    redis_prefix = shlex.split(args.redis_cli_cmd or os.environ.get("LIVE_ACC_REDIS_CLI_CMD", "")) or None
    extra_secrets = dsn_secret_values(fixture_pg_url, backend_pg_url, admin_url, args.pg_admin_url, args.redis_url,
                                      args.pg_url) + [pg_password or ""]
    return {
        "backend_bin": str(bin_path) if bin_path else None,
        "base_url": base_url, "pg_url": fixture_pg_url, "backend_pg_url": backend_pg_url, "pg_admin_url": admin_url,
        "pg_password": pg_password, "pg_admin_password": pg_admin_password,
        "pg_database": pg_database, "redis_url": args.redis_url, "backend_env": backend_env,
        "sec": sec, "dex_settings": dex_settings, "dex_bin": dex_bin, "dex_port": dex_port,
        "pg_bin_dir": args.pg_bin_dir, "redis_bin_dir": args.redis_bin_dir,
        "psql_prefix": psql_prefix, "redis_cli_prefix": redis_prefix, "extra_secrets": extra_secrets,
    }


def make_local_process_manager(plan: dict, runtime_dir: Path) -> NativeProcessBackendManager:
    return NativeProcessBackendManager(
        plan["backend_bin"], plan["backend_env"], runtime_dir,
        pg_url=plan["pg_url"], pg_admin_url=plan["pg_admin_url"],
        pg_password=plan["pg_password"], pg_admin_password=plan["pg_admin_password"],
        pg_database=plan["pg_database"], redis_url=plan["redis_url"],
        pg_bin_dir=plan["pg_bin_dir"], redis_bin_dir=plan["redis_bin_dir"],
        psql_prefix=plan["psql_prefix"], redis_cli_prefix=plan["redis_cli_prefix"],
        dex_bin=plan["dex_bin"], dex_settings=plan["dex_settings"], dex_port=plan["dex_port"])


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    sub = args.subcommand

    prev_sigterm = None
    try:
        prev_sigterm = signal.signal(signal.SIGTERM, _handle_sigterm)
    except (ValueError, OSError):
        prev_sigterm = None

    runtime_dir = Path(tempfile.mkdtemp(prefix="lite-acc-run-"))
    os.chmod(runtime_dir, 0o700)
    manager = None
    server = None
    fixtures = None
    sec = None
    dex_settings = None
    control_cap = secrets.token_urlsafe(32)
    secrets_for_scrub: list[str] = [control_cap]
    report: dict = {}
    exit_code = 1

    try:
        if sub == "run":
            mode = args.mode
            if mode is None:
                if args.backend_bin or args.backend_cmd:
                    mode = "local-process"
                elif args.backend_url:
                    mode = "external"
                else:
                    mode = "docker"
            if mode == "docker" and (args.backend_bin or (args.backend_cmd and args.backend_url)):
                mode = "local-process"
            suites = resolve_suites(args.suites)
            project = args.project_name or f"lite-acc-{secrets.token_hex(4)}"
            if not PROJECT_RE.match(project):
                raise SystemExit(f"--project-name must match {PROJECT_RE.pattern}")

            native_lp_plan = None
            if mode == "docker":
                pkeys = ["backend", "postgres", "redis", "s3"] + (["dex"] if not args.no_oidc else [])
                port_vals = allocate_ports(len(pkeys))
                ports = dict(zip(pkeys, port_vals))
                sec = make_runtime_secrets()
                if not args.no_oidc:
                    dex_settings = make_dex_settings(f"http://127.0.0.1:{ports['backend']}", ports["dex"])
                if args.dry_run:
                    yaml_text = build_compose_yaml(project, args.backend_image, ports, sec, args.replay_enabled, not args.no_oidc)
                    all_sec = collect_all_secrets(None, sec, control_cap, dex_settings)
                    scrubbed_yaml = scrub(yaml_text, all_sec)
                    plan = {"mode": mode, "project": project, "dry_run": True, "ports": ports, "suites": suites,
                            "compose_yaml_redacted": scrubbed_yaml}
                    print(json.dumps(plan, indent=2))
                    exit_code = 0
                    return exit_code
                write_private_text(runtime_dir / "project_name", project + "\n")
                manager = DockerBackendManager(project, runtime_dir, args.backend_image, ports, sec, args.replay_enabled,
                                               not args.no_oidc, dex_settings=dex_settings)
                manager.up()
                fixtures, _ = prepare_fixtures_from_args(args, manager.base_url, sec)
                if dex_settings:
                    configure_local_dex_sso(fixtures, manager, fixtures["admin_token"])
            elif mode == "local-process" and args.backend_bin:
                native_lp_plan = build_local_process_plan(args)
                sec = native_lp_plan["sec"]
                dex_settings = native_lp_plan["dex_settings"]
                secrets_for_scrub = collect_all_secrets(None, sec, control_cap, dex_settings) + native_lp_plan["extra_secrets"]
                if args.dry_run:
                    env_json = json.dumps(native_lp_plan["backend_env"], sort_keys=True)
                    plan = {"mode": mode, "project": project, "dry_run": True, "suites": suites,
                            "backend_bin": native_lp_plan["backend_bin"],
                            "pg_database": native_lp_plan["pg_database"],
                            "include_live_xcuitest": bool(args.include_live_xcuitest),
                            "backend_env_redacted": scrub(env_json, secrets_for_scrub)}
                    print(json.dumps(plan, indent=2))
                    exit_code = 0
                    return exit_code
                write_private_text(runtime_dir / "project_name", project + "\n")
                write_private_text(runtime_dir / "backend.env.json", json.dumps(native_lp_plan["backend_env"], indent=2))
                manager = make_local_process_manager(native_lp_plan, runtime_dir)
                manager.prepare_database()
                manager.start_dex()
                manager.start()
                fixtures, _ = prepare_fixtures_from_args(args, manager.base_url, sec)
                if dex_settings:
                    configure_local_dex_sso(fixtures, manager, fixtures["admin_token"])
            else:
                if args.backend_cmd:
                    base_url = args.backend_url or f"http://127.0.0.1:{allocate_ports(1)[0]}"
                    u = urllib.parse.urlsplit(base_url)
                    extra_env = {"RUSTCHAT_SERVER_PORT": str(u.port or 80), "RUSTCHAT_SERVER_HOST": u.hostname or "127.0.0.1"}
                    manager = ProcessBackendManager(base_url, args.backend_cmd, runtime_dir, extra_env=extra_env,
                                                    pg_url=args.pg_url, redis_url=args.redis_url)
                    manager.start()
                else:
                    if not args.backend_url:
                        raise SystemExit("external mode requires --backend-url")
                    manager = ExternalBackendManager(args.backend_url, args.pg_url, args.redis_url)
                    if not manager.wait_healthy(60):
                        raise SystemExit("external backend is not healthy")
                fixtures, _ = prepare_fixtures_from_args(args, manager.base_url, None)
            secrets_for_scrub = collect_all_secrets(fixtures, sec, control_cap, dex_settings) + secrets_for_scrub
            secrets_for_scrub += dsn_secret_values(args.pg_url, args.redis_url, args.pg_admin_url)
            if fixtures.get("oidc"):
                secrets_for_scrub.append(fixtures["oidc"]["password"])
            server = ControlServer(manager, fixtures, control_cap)
            control_url = server.start()

            report = {
                "project": project if mode in ("docker", "local-process") else None,
                "mode": mode,
                "backend_image": args.backend_image if mode == "docker" else None,
                "replay_enabled": bool(args.replay_enabled) if mode in ("docker", "local-process") else None,
                "suites": {},
            }
            do_self = not args.skip_control_self_check
            if do_self:
                report["control_self_check"] = run_control_self_check(
                    server, fixtures, manager, do_restart=args.do_restart_check or not suites,
                    verify_oidc=args.verify_oidc or (bool(dex_settings) and bool(fixtures.get("oidc"))))

            if "android" in suites:
                adb = args.android_adb or shutil.which("adb") or "adb"
                report["suites"]["android"] = runners.run_android(
                    fixtures, manager.base_url, control_url, control_cap, manager, adb=adb,
                    android_base_url=args.android_base_url, include_smoke=args.include_smoke,
                    output_dir=args.output_dir, install_apks=not args.no_install_apks,
                    extra_secrets=secrets_for_scrub, patterns=[JWT_RE])
            if "ios" in suites:
                report["suites"]["ios"] = runners.run_ios(
                    fixtures, manager.base_url, control_url, control_cap, simulator_id=args.simulator_id,
                    skip_xcodebuild=args.skip_xcodebuild, output_dir=args.output_dir,
                    include_live_xcuitest=args.include_live_xcuitest,
                    extra_secrets=secrets_for_scrub, patterns=[JWT_RE])

            required_keys = (["control_self_check"] if "control_self_check" in report else []) + suites
            def _bucket(k: str) -> dict:
                return report["control_self_check"] if k == "control_self_check" else report["suites"][k]
            fail_count = sum(_bucket(k).get("fail", 0) for k in required_keys)
            skip_count = sum(_bucket(k).get("skip", 0) for k in required_keys)
            pass_count = sum(_bucket(k).get("pass", 0) for k in required_keys)
            ok = all(_bucket(k).get("ok", False) for k in required_keys)
            report.update({"pass": pass_count, "fail": fail_count, "skip": skip_count, "ok": ok,
                           "success": ok and fail_count == 0 and skip_count == 0})
            exit_code = 0 if report["success"] else 1

        elif sub in ("android", "ios"):
            if args.fixtures_file:
                fixtures = json.loads(Path(args.fixtures_file).read_text(encoding="utf-8"))
            else:
                if not args.backend_url:
                    raise SystemExit(f"{sub} runner needs --backend-url")
                admin_pw = os.environ.get("LIVE_ACC_ADMIN_PASSWORD") or args.admin_password
                if not args.admin_user or not admin_pw:
                    raise SystemExit(f"{sub} runner needs --admin-user and --admin-password (or --fixtures-file)")
                fixtures = bootstrap_fixtures(args.backend_url, args.admin_user, admin_pw)
                fixtures = apply_external_oidc_args(args, fixtures, args.backend_url)
            base_url = args.backend_url or fixtures.get("backend_url")
            if not base_url:
                raise SystemExit("--backend-url required with --fixtures-file")
            mgr_cls = ExternalBackendManager(base_url, args.pg_url, args.redis_url)
            if args.backend_cmd:
                mgr = ProcessBackendManager(base_url, args.backend_cmd, runtime_dir, pg_url=args.pg_url, redis_url=args.redis_url)
            else:
                mgr = mgr_cls
            server = ControlServer(mgr, fixtures, control_cap)
            control_url = server.start()
            secrets_for_scrub = collect_all_secrets(fixtures, None, control_cap, None) + dsn_secret_values(args.pg_url, args.redis_url)
            if sub == "android":
                adb = args.android_adb or shutil.which("adb") or "adb"
                summary = runners.run_android(
                    fixtures, base_url, control_url, control_cap, mgr, adb=adb,
                    android_base_url=args.android_base_url, include_smoke=args.include_smoke,
                    output_dir=args.output_dir, install_apks=not args.no_install_apks,
                    extra_secrets=secrets_for_scrub, patterns=[JWT_RE])
            else:
                summary = runners.run_ios(
                    fixtures, base_url, control_url, control_cap, simulator_id=args.simulator_id,
                    skip_xcodebuild=args.skip_xcodebuild, output_dir=args.output_dir,
                    include_live_xcuitest=args.include_live_xcuitest,
                    extra_secrets=secrets_for_scrub, patterns=[JWT_RE])
            report = {"suites": {sub: summary}, "pass": summary["pass"], "fail": summary["fail"],
                      "skip": summary["skip"], "success": summary["ok"]}
            exit_code = 0 if summary["ok"] else 1

        report_path = save_report(args.output_dir, report, secrets_for_scrub)
        summary_line = {"ok": report.get("success", False), "pass": report.get("pass", 0), "fail": report.get("fail", 0),
                        "skip": report.get("skip", 0), "report_file": report_path or None}
        print(json.dumps(summary_line, sort_keys=True))
        return exit_code
    except SystemExit as e:
        raise
    except Exception as e:
        report = {"success": False, "pass": 0, "fail": 1, "skip": 0, "error": f"{type(e).__name__}: {scrub(str(e), secrets_for_scrub)[:1200]}"}
        try:
            save_report(args.output_dir, report, secrets_for_scrub)
        except Exception:
            pass
        print(json.dumps({"ok": False, "error": report["error"]}))
        return 2
    finally:
        if server is not None:
            try:
                server.stop()
            except Exception:
                pass
        if manager is not None:
            try:
                manager.cleanup()
            except Exception:
                pass
        shutil.rmtree(runtime_dir, ignore_errors=True)
        if prev_sigterm is not None:
            try:
                signal.signal(signal.SIGTERM, prev_sigterm)
            except (ValueError, OSError):
                pass


if __name__ == "__main__":
    raise SystemExit(main())
