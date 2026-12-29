#!/usr/bin/env python3
"""Capture/verify sanitized v4/WS fixtures from disposable pinned v0.6.2 backend (Python stdlib + docker CLI).
Each capture creates new posts in the shared public channel (accumulates on re-run: tests must tolerate extra posts and sort/order via PostList.order, not fixed indices).
--bootstrap also runs capture and overwrites --out (default anchored to repo root)."""
import argparse, base64, hashlib, json, os, re, secrets, socket, struct, subprocess, time, urllib.error, urllib.parse, urllib.request
from pathlib import Path
IMAGE, DIGEST = "ghcr.io/kubedoio/rustchat-backend:0.6.2", "sha256:65f38f58c8b2aeaa512b0d0badfe5b4dcb6c695ef500307deb215706e75a6ac1"
PIN = "9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc"
MM_RE, JWT_RE = re.compile(r"^[a-z0-9]{26}$"), re.compile(r"eyJ[A-Za-z0-9_-]*\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+")
BEARER_RE = re.compile(r"bearer\s+\S", re.I)
REQUIRED = ("config_client_old", "users_me", "users_me_teams", "users_me_channels", "team_unread", "channel_posts", "post_single",
            "session_list", "api_error_401", "api_error_501", "ws_hello", "ws_posted", "ws_post_edited", "ws_post_deleted",
            "ws_typing", "ws_channel_viewed", "channel_view_me")
DEFAULT_OUT = Path(__file__).resolve().parents[2] / "mobile/core/tests/fixtures/v062_real.json"

def check(cond, msg):
    if not cond: raise SystemExit(f"check failed: {msg}")
def sensitive(k, v):
    if not isinstance(v, str) or not v: return False
    kl, ok_pw = str(k).lower(), (v in ("true", "false") or v.isdigit())
    return bool(BEARER_RE.search(v)) or any(s in kl for s in ("token", "authorization", "cookie")) or ("password" in kl and not ok_pw)
def api(base, method, path, token=None, body=None):
    headers = {"Content-Type": "application/json", **({"Authorization": "Bearer " + token} if token else {})}
    req = urllib.request.Request(base + path, data=json.dumps(body).encode() if body is not None else None, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as r: raw, code, hdrs = r.read(), r.status, r.headers
    except urllib.error.HTTPError as e: raw, code, hdrs = e.read(), e.code, e.headers
    try: return code, hdrs, json.loads(raw)
    except Exception: return code, hdrs, raw.decode("utf-8", "replace")
def must(base, method, path, token=None, body=None, codes=(200, 201)):
    code, hdrs, out = api(base, method, path, token, body)
    if code not in codes: raise SystemExit(f"{method} {path} -> {code}: {str(out)[:200]}")
    return hdrs, out
def login(base, login_id, password):
    hdrs, body = must(base, "POST", "/api/v4/users/login", body={"login_id": login_id, "password": password})
    token = hdrs.get("Token") or hdrs.get("token"); check(token and "token" not in body, "login token must be header-only"); return token
def write_secret(path, text):
    fd = os.open(str(path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f: f.write(text); os.chmod(path, 0o600)
class WsClient:
    """Minimal RFC6455 plain http://-upgraded ws client (FIN=1 only, RSV=0, max 4 MiB frame)."""
    def __init__(self, base, token):
        u = urllib.parse.urlsplit(base)
        if u.scheme != "http": raise SystemExit("plain WS client requires http:// base scheme")
        self.sock, self.buf = socket.create_connection((u.hostname, u.port or 80), timeout=15), bytearray(); key = base64.b64encode(os.urandom(16)).decode()
        netloc = u.hostname if u.port is None else f"{u.hostname}:{u.port}"
        self.sock.sendall((f"GET /api/v4/websocket HTTP/1.1\r\nHost: {netloc}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {token}\r\n\r\n").encode())
        head, deadline = b"", time.monotonic() + 15
        while b"\r\n\r\n" not in head:
            if time.monotonic() > deadline: raise SystemExit("ws handshake deadline exceeded")
            self.sock.settimeout(max(0.05, deadline - time.monotonic()))
            try: chunk = self.sock.recv(4096)
            except TimeoutError: raise SystemExit("ws handshake deadline/timeout")
            if not chunk: raise SystemExit("ws handshake EOF")
            head += chunk
            if len(head) > 16384 and b"\r\n\r\n" not in head: raise SystemExit("ws handshake headers >16 KiB")
        block, rest = head.split(b"\r\n\r\n", 1); self.buf.extend(rest)
        lines = block.decode("latin1").split("\r\n"); st = lines[0].split(" ")
        pairs = [(l.split(":", 1)[0].strip().lower(), l.split(":", 1)[1].strip()) for l in lines[1:] if ":" in l]
        want = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        check(len(st) >= 2 and st[0] == "HTTP/1.1" and st[1] == "101", f"ws status not 101: {lines[0]!r}"); check([v for k, v in pairs if k == "sec-websocket-accept"] == [want], "ws accept mismatch/dup")
        check([v.lower() for k, v in pairs if k == "upgrade"] == ["websocket"], "ws Upgrade header invalid"); check(any("upgrade" in [t.strip().lower() for t in v.split(",")] for k, v in pairs if k == "connection"), "ws Connection header")
    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk: raise SystemExit("ws closed mid-frame")
            self.buf.extend(chunk)
        out, self.buf = bytes(self.buf[:n]), bytearray(self.buf[n:]); return out
    def _send_frame(self, opcode, payload):
        mask, n = os.urandom(4), len(payload); hdr = bytes([0x80 | opcode, 0x80 | (n if n < 126 else 126 if n < 65536 else 127)]) + (struct.pack(">Q", n) if n >= 65536 else struct.pack(">H", n) if n >= 126 else b"")
        self.sock.sendall(hdr + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
    def recv_json(self, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            self.sock.settimeout(max(0.05, deadline - time.monotonic())); b1, b2 = self._read(2)
            if (b1 & 0x70) or not (b1 & 0x80): raise SystemExit("ws RSV!=0 or FIN=0 fragmented frame rejected")
            n = b2 & 0x7F; n = struct.unpack(">H", self._read(2))[0] if n == 126 else struct.unpack(">Q", self._read(8))[0] if n == 127 else n
            if n > 4 * 1024 * 1024: raise SystemExit("ws frame payload exceeds 4 MiB cap")
            mask = self._read(4) if b2 & 0x80 else None; payload = self._read(n)
            if mask: payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
            if (b1 & 0x0F) == 9: self._send_frame(10, payload)
            elif (b1 & 0x0F) == 8: raise SystemExit("ws close frame received")
            elif (b1 & 0x0F) == 1: return json.loads(payload.decode())
    def recv_where(self, pred, timeout=10):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            frame = self.recv_json(timeout=max(0.1, deadline - time.monotonic()))
            if isinstance(frame, dict) and pred(frame): return frame
        raise SystemExit("matching ws frame not received before timeout")
    def close(self): self.sock.close()
def bootstrap(base, rdir):
    env_file, compose = rdir / ".env", rdir / "docker-compose.lite-e2e.yml"
    subprocess.run(["docker", "compose", "-p", "lite-e2e", "--env-file", str(env_file), "-f", str(compose), "up", "-d"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(60):
        try:
            if api(base, "GET", "/api/v1/health/live")[0] == 200: break
        except Exception: pass
        time.sleep(2)
    else: raise SystemExit("backend health check timed out")
    env = dict(line.rstrip("\n").split("=", 1) for line in env_file.read_text().splitlines() if "=" in line); admin_tok = login(base, env["RUSTCHAT_ADMIN_USER"], env["RUSTCHAT_ADMIN_PASSWORD"]); state_path = rdir / "state.json"
    state = json.loads(state_path.read_text()) if state_path.exists() else {}; users, ids = state.setdefault("users", {}), state.setdefault("ids", {})
    for tag, name, email in [("a", "lite_user_a", "lite_user_a@example.invalid"), ("b", "lite_user_b", "lite_user_b@example.invalid")]:
        u = users.setdefault(tag, {"username": name, "email": email, "password": secrets.token_urlsafe(24)}); write_secret(state_path, json.dumps(state)); found = api(base, "GET", f"/api/v4/users/username/{name}", admin_tok)
        if found[0] != 200: found = must(base, "POST", "/api/v1/admin/users", admin_tok, {"username": name, "email": email, "password": u["password"], "role": "member"})
        if api(base, "POST", "/api/v4/users/login", body={"login_id": email, "password": u["password"]})[0] != 200: must(base, "PUT", f"/api/v4/users/{found[2]['id']}/password", admin_tok, {"new_password": u["password"]})
        u["token"] = login(base, email, u["password"]); u["id"] = must(base, "GET", "/api/v4/users/me", u["token"])[1]["id"]
    ids["team_name"] = "lite-e2e-team"; team = api(base, "GET", "/api/v4/teams/name/lite-e2e-team", admin_tok)[2]
    if not (isinstance(team, dict) and team.get("id")): team = must(base, "POST", "/api/v1/teams", admin_tok, {"name": "lite-e2e-team", "display_name": "Lite E2E Team"})[1]
    team_id = team["id"]
    for tag in ("a", "b"): must(base, "POST", f"/api/v4/teams/{team_id}/members", admin_tok, {"user_id": users[tag]["id"]})
    teams = must(base, "GET", "/api/v4/users/me/teams", users["a"]["token"])[1]; ids["team_id"] = next((t["id"] for t in teams if t.get("name") == "lite-e2e-team"), team_id)
    for key, name, ctype in [("public_channel_id", "lite-public", "O"), ("private_channel_id", "lite-private", "P")]:
        ch = api(base, "GET", f"/api/v4/teams/{team_id}/channels/name/{name}", admin_tok)[2]
        if not (isinstance(ch, dict) and ch.get("id")): ch = must(base, "POST", "/api/v4/channels", admin_tok, {"team_id": team_id, "name": name, "display_name": name, "type": ctype})[1]
        ids[key] = ch["id"]
        for tag in ("a", "b"): must(base, "POST", f"/api/v4/channels/{ch['id']}/members", admin_tok, {"user_id": users[tag]["id"]})
    dm_code, _, dm = api(base, "POST", "/api/v4/channels/direct", users["a"]["token"], [users["a"]["id"], users["b"]["id"]]); check(dm_code in (200, 201), "dm status")
    state["dm_create_status"], ids["dm_channel_id"] = dm_code, dm["id"]; pub = ids["public_channel_id"]; plist = must(base, "GET", f"/api/v4/channels/{pub}/posts?per_page=20", users["a"]["token"])[1]
    existing = [pid for pid in plist.get("order", []) if plist["posts"][pid]["delete_at"] == 0]
    for i in range(len(existing), 5):
        p = must(base, "POST", "/api/v4/posts", users["a"]["token"], {"channel_id": pub, "message": f"lite fixture message {i + 1}"})[1]
        if i in (1, 2): must(base, "PUT" if i == 1 else "DELETE", f"/api/v4/posts/{p['id']}", users["a"]["token"], ({"id": p["id"], "message": "lite fixture message 2 (edited)"} if i == 1 else None))
    write_secret(state_path, json.dumps(state)); write_secret(rdir / "tokens.json", json.dumps({"admin": admin_tok, "user_a": users["a"]["token"], "user_b": users["b"]["token"]}))
    cmd = f"docker compose -p lite-e2e --env-file {env_file} -f {compose}"; md = f"""# lite-e2e disposable backend (mode 600 — disposable secrets only)
Base URL `{base}` | project `lite-e2e` | commit `{PIN}` | image `{IMAGE}` | digest `{DIGEST}`
Admin: user `{env['RUSTCHAT_ADMIN_USER']}` (username `admin`) | password `{env['RUSTCHAT_ADMIN_PASSWORD']}` | Login `POST /api/v4/users/login` `{{"login_id","password"}}` -> 200, JWT in `Token` header (body MM user, no token).
- User A: username `lite_user_a` | email `{users['a']['email']}` | password `{users['a']['password']}` | MM ID `{users['a']['id']}`
- User B: username `lite_user_b` | email `{users['b']['email']}` | password `{users['b']['password']}` | MM ID `{users['b']['id']}`
- Team `lite-e2e-team` ID `{ids['team_id']}` | Public `lite-public` ID `{ids['public_channel_id']}` (O, A+B) | Private `lite-private` ID `{ids['private_channel_id']}` (P, A+B) | DM ID `{ids['dm_channel_id']}` (D, `team_id` `""`)
- Loopback ports: Postgres `127.0.0.1:18066`, Redis `127.0.0.1:18067`, S3/rustfs `127.0.0.1:18068`, backend `127.0.0.1:18065` (`RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=false`). Tokens ONLY in `/tmp/lite-e2e/tokens.json` (mode 600; keys `admin`, `user_a`, `user_b`).
Compose (cwd `/tmp/lite-e2e`): status `{cmd} ps` | logs `{cmd} logs --tail=200 backend` | restart backend `{cmd} restart backend` | start `{cmd} up -d` | stop (only if permitted) `{cmd} stop` (never `down`)."""
    write_secret(rdir / "CONNECTION.md", md); print(f"bootstrap OK: team={ids['team_id']} public={pub} private={ids['private_channel_id']} dm={ids['dm_channel_id']}")
def capture(base, rdir):
    state_path = rdir / "state.json"; state = json.loads(state_path.read_text()); users, ids = state["users"], state["ids"]; ta, tb = users["a"]["token"], users["b"]["token"]
    if api(base, "GET", "/api/v4/users/me", ta)[0] != 200:
        ta, tb = login(base, users["a"]["email"], users["a"]["password"]), login(base, users["b"]["email"], users["b"]["password"]); users["a"]["token"], users["b"]["token"] = ta, tb
        toks = json.loads((rdir / "tokens.json").read_text()); write_secret(state_path, json.dumps(state)); write_secret(rdir / "tokens.json", json.dumps(dict(toks, user_a=ta, user_b=tb)))
    pub, team_id = ids["public_channel_id"], ids["team_id"]; endpoints, codes, out = {}, {}, {}
    def record(key, method, path, token=ta, body=None, codes_ok=(200,)):
        status, _, val = api(base, method, path, token, body); check(status in codes_ok, f"{method} {path} -> {status}"); out[key], endpoints[key], codes[key] = val, f"{method} {path}", status
    for key, path in [("config_client_old", "/api/v4/config/client?format=old"), ("users_me", "/api/v4/users/me"), ("users_me_teams", "/api/v4/users/me/teams"), ("users_me_channels", "/api/v4/users/me/channels"), ("team_unread", f"/api/v4/users/me/teams/{team_id}/unread"), ("session_list", "/api/v4/users/me/sessions")]: record(key, "GET", path)
    record("api_error_401", "GET", "/api/v4/users/me", token="invalid-fixture-token", codes_ok=(401,)); record("api_error_501", "GET", "/api/v4/config/client", codes_ok=(501,))
    ws = WsClient(base, tb); out["ws_hello"] = ws.recv_json(timeout=10); endpoints["ws_hello"], codes["ws_hello"] = "WS /api/v4/websocket", 101; post_id = lambda f: json.loads(f["data"]["post"])["id"]
    def on(ev, p): out["ws_" + ev] = ws.recv_where(lambda f: f.get("event") == ev and p(f))
    pid = must(base, "POST", "/api/v4/posts", ta, {"channel_id": pub, "message": "ws fixture post " + secrets.token_hex(4)})[1]["id"]; on("posted", lambda f: post_id(f) == pid)
    must(base, "PUT", f"/api/v4/posts/{pid}", ta, {"id": pid, "message": json.loads(out["ws_posted"]["data"]["post"])["message"] + " edited"}); on("post_edited", lambda f: post_id(f) == pid)
    qid = must(base, "POST", "/api/v4/posts", ta, {"channel_id": pub, "message": "ws fixture to delete"})[1]["id"]; must(base, "DELETE", f"/api/v4/posts/{qid}", ta); on("post_deleted", lambda f: post_id(f) == qid)
    must(base, "POST", f"/api/v4/users/{users['a']['id']}/channels/{pub}/typing", ta, {}); on("typing", lambda f: f.get("data", {}).get("user_id") == users["a"]["id"])
    must(base, "POST", "/api/v4/channels/members/me/view", tb, {"channel_id": pub}); on("channel_viewed", lambda f: f.get("data", {}).get("channel_id") == pub); ws.close()
    for k in ("posted", "post_edited", "post_deleted", "typing", "channel_viewed"): endpoints["ws_" + k], codes["ws_" + k] = "WS /api/v4/websocket", 101
    record("post_single", "GET", f"/api/v4/posts/{pid}"); record("channel_posts", "GET", f"/api/v4/channels/{pub}/posts?per_page=10")
    record("channel_view_me", "POST", "/api/v4/channels/members/me/view", ta, {"channel_id": pub}); codes["dm_channel_create"] = state["dm_create_status"]
    out["meta"] = {"backend_image": IMAGE, "backend_digest": DIGEST, "backend_pin": PIN, "source": "disposable local Docker backend", "captured_endpoints": endpoints, "status_codes": codes,
                   "ids": {"team_id": team_id, "public_channel_id": pub, "private_channel_id": ids["private_channel_id"], "dm_channel_id": ids["dm_channel_id"], "user_a_id": users["a"]["id"], "user_b_id": users["b"]["id"]}}
    blob = json.dumps(out, separators=(",", ":"), sort_keys=True)
    env_pw = dict(l.rstrip("\n").split("=", 1) for l in (rdir / ".env").read_text().splitlines() if "=" in l).get("RUSTCHAT_ADMIN_PASSWORD", ""); admin_tok = json.loads((rdir / "tokens.json").read_text()).get("admin", "")
    for sec in (ta, tb, users["a"]["password"], users["b"]["password"], env_pw, admin_tok): check(sec and sec not in blob, "live token/password leaked into fixtures")
    verify_obj(out); return out
def verify_obj(data):
    def walk(n):
        if isinstance(n, dict):
            for k, v in n.items(): check(not sensitive(k, v), f"sensitive non-empty value at key {k!r}"); walk(v)
        elif isinstance(n, list):
            for x in n: check(not (isinstance(x, str) and BEARER_RE.search(x)), "Bearer string in list"); walk(x)
    try:
        meta = data["meta"]
        check(meta.get("backend_pin") == PIN and meta.get("backend_image") == IMAGE and meta.get("backend_digest") == DIGEST, "meta pin/image/digest"); check(all(k in data for k in REQUIRED), "missing required fixture key")
        blob = json.dumps(data, separators=(",", ":"), ensure_ascii=False)
        check(not JWT_RE.search(blob) and len(blob.encode()) < 512 * 1024, "JWT pattern found or fixture too large"); walk(data)
        cfg = data["config_client_old"]; check(isinstance(cfg, dict) and len(json.dumps(cfg).encode()) < 65536, "config_client_old size/type")
        check(all(cfg[f] in ("true", "false") for f in ("EnablePushNotifications", "EnableUserTypingMessages", "EnableCalls", "SendPushNotifications")), "config string bool flags")
        me, teams, chans = data["users_me"], data["users_me_teams"], data["users_me_channels"]
        check(isinstance(me, dict) and MM_RE.match(me["id"]) and me["username"] == "lite_user_a" and me["email"].endswith("@example.invalid"), "users_me"); check(isinstance(teams, list) and teams and all(MM_RE.match(t["id"]) for t in teams), "teams ids")
        check(isinstance(chans, list) and {c["type"] for c in chans} >= {"O", "P", "D"} and all(MM_RE.match(c["id"]) for c in chans), "channels types/ids")
        check(isinstance(data["team_unread"], dict) and isinstance(data["team_unread"]["msg_count"], int) and MM_RE.match(data["team_unread"]["team_id"]), "team_unread")
        cp = data["channel_posts"]; check(isinstance(cp["order"], list) and isinstance(cp["posts"], dict) and cp["order"] and len(json.dumps(cp).encode()) < 4 * 1024 * 1024, "channel_posts PostList/size")
        edited = [p for p in cp["posts"].values() if p.get("edit_history")]; check(edited and all("timestamp" in e and "message" in e for p in edited for e in p["edit_history"]), "edit_history")
        check(isinstance(data["post_single"].get("edit_history"), list) and data["post_single"]["edit_history"], "post_single edit_history"); check(isinstance(data["session_list"], list) and data["session_list"] and all(s["token"] == "" for s in data["session_list"]), "session_list token")
        sc = meta["status_codes"]; check(sc.get("api_error_401") == 401 and sc.get("api_error_501") == 501 and sc.get("dm_channel_create") == 201, "status codes")
        check(data["api_error_501"].get("status_code") == 501 and data["api_error_401"].get("error", {}).get("code") == "UNAUTHORIZED", "error bodies")
        h = data["ws_hello"]; check(h["event"] == "hello" and isinstance(h["seq"], int) and isinstance(h["data"]["connection_id"], str) and h["data"]["connection_id"], "ws_hello")
        for key, ev in (("ws_posted", "posted"), ("ws_post_edited", "post_edited"), ("ws_post_deleted", "post_deleted")):
            f = data[key]; check(f["event"] == ev and isinstance(f["data"]["post"], str) and isinstance(f.get("broadcast"), dict) and MM_RE.match(json.loads(f["data"]["post"])["id"]), f"{key}")
        check(json.loads(data["ws_post_edited"]["data"]["post"])["edit_history"] and json.loads(data["ws_post_deleted"]["data"]["post"])["delete_at"] > 0, "ws edited/deleted")
        check(data["ws_typing"]["event"] == "typing" and MM_RE.match(data["ws_typing"]["data"]["user_id"]), "ws_typing"); check(data["ws_channel_viewed"]["event"] == "channel_viewed" and MM_RE.match(data["ws_channel_viewed"]["data"]["channel_id"]), "ws_channel_viewed")
        check(data["channel_view_me"].get("status") == "OK", "channel_view_me status OK")
    except (KeyError, IndexError, TypeError, AttributeError, ValueError) as e:
        raise SystemExit(f"verify failed: invalid/missing fixture structure ({type(e).__name__}: {e})")
def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bootstrap", action="store_true"); ap.add_argument("--capture", action="store_true"); ap.add_argument("--verify", action="store_true")
    ap.add_argument("--base-url", default="http://127.0.0.1:18065"); ap.add_argument("--out", default=DEFAULT_OUT); ap.add_argument("--runtime-dir", default="/tmp/lite-e2e")
    args = ap.parse_args(); args.capture = args.capture or not (args.bootstrap or args.verify); rdir, out_path = Path(args.runtime_dir), Path(args.out)
    if args.bootstrap: bootstrap(args.base_url, rdir)
    if args.capture or args.bootstrap:
        data = capture(args.base_url, rdir); out_path.parent.mkdir(parents=True, exist_ok=True); out_path.write_text(json.dumps(data, separators=(",", ":"), ensure_ascii=False, sort_keys=True) + "\n")
        print(f"captured {len(data) - 1} fixtures -> {out_path} ({out_path.stat().st_size} bytes)")
    if args.verify:
        try: verify_obj(json.loads(out_path.read_text()))
        except Exception as e: raise SystemExit(f"verify failed: {type(e).__name__}: {e}")
        print(f"verify OK: {out_path} bytes={out_path.stat().st_size}")
if __name__ == "__main__":
    main()
