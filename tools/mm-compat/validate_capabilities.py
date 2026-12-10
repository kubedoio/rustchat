#!/usr/bin/env python3
"""Validate the capability manifest against the v4 route inventory.

Contract: docs/plans/production-safe-2026-12/contracts/capability-manifest.md
ADR: docs/adr/ADR-010-capability-advertisement-and-compatibility-honesty.md

The route scanner is heuristic, not a proof of completeness. It detects
structural stubs (``stub_not_implemented``/``unsupported`` helpers, empty
results, ``status_ok`` no-ops, 501 literals), small status-only success
literals such as ``json!({"status": "OK"})``, placeholder-only success
objects such as ``json!({"invite_token": ""})`` or
``json!({"policies": [], "total_count": 0})``, and bare boolean/numeric
payloads such as ``Ok(Json(json!(true)))`` or ``Json(json!(1))``. It follows
local helper calls up to three levels. It cannot prove that a handler
implements the full Mattermost semantics, nor does it execute handlers: a
route absent from
``route_overrides`` and not matched by a heuristic marker is treated as
supported.

Runtime ``GET /api/v4/config/client`` output is covered by Rust tests in
``backend/src/mattermost_compat``; this validator only checks that the manifest
and the route inventory agree and that the documented client mapping is
internally consistent. Routes registered inside ``#[cfg(test)]`` modules are
ignored because they are test fixtures, not production endpoints.

``--strict`` resolves a route override when ``enforced`` is true, or when it is
``partial`` and names a non-empty route-level ``contract_test`` (the test covers
its status-only success envelope). It reports remaining ``unsupported``
success-shaped stubs and untested ``partial`` overrides as two distinct errors.
The summary line keeps counting pending overrides as ``enforced is false``,
independently of strict resolution.

Standard library only; exits non-zero on schema, route, stub or version drift.
"""
from __future__ import annotations
import argparse, ast, datetime as dt, json, re, sys
from pathlib import Path
ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "backend" / "compat" / "capabilities.json"
SRC = ROOT / "backend" / "src" / "api" / "v4"
STATUSES = {"supported", "partial", "unsupported"}
MUTATIONS = {"POST", "PUT", "DELETE", "PATCH"}
SEMVER = re.compile(r"^\d+\.\d+\.\d+$")
ISO_DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
OVERRIDE_KEY = re.compile(r"^(GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS) (/.+)$")
METHOD = re.compile(r"(?<![A-Za-z0-9_])(get|post|put|delete|patch|head|options)\s*\(")
LITERAL = re.compile(r'r(#*)"(?:.|\n)*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'', re.S)
TOKEN = re.compile(LITERAL.pattern + r"|//[^\n]*|/\*.*?\*/", re.S)
# contract §3: feature key -> client config field(s)
CONFIG_MAPPING = {
    "saml": ("SAML",), "ldap": ("LDAP", "LDAPGroups"), "mfa": ("MFA",),
    "compliance": ("Compliance",), "elasticsearch": ("Elasticsearch",),
    "data_retention": ("DataRetention",), "plugins": ("Plugins",),
    "oauth_apps": ("OAuthApps",), "shared_channels": ("SharedChannels",),
    "remote_cluster": ("RemoteCluster",), "oidc": ("OpenId",),
    "google_oauth": ("GoogleOAuth",), "office365_oauth": ("Office365OAuth",),
    "calls": ("CallsPlugin",),
}
EMPTY_RESULT = re.compile(
    r"(?:Ok\s*\(\s*)?Json\s*\(\s*(?:vec!\s*\[\s*\]|"
    r"(?:serde_json::)?json!\s*(?:\(\s*\{\s*\}\s*\)|\{\s*\}))\s*\)"
)
# A bare `Json(json!(...))` payload whose argument is a boolean or number
# fabricates a success value just like a placeholder object (e.g.
# `Ok(Json(json!(true)))` for "can this user DM?"). The match is gated on
# statement position in ``bare_success_literal``; this pattern only finds the
# returned ``Json`` payload, never a literal passed to another call.
NUMERIC_LITERAL = (
    r"(?:-?\d[\d_]*(?:\.\d*)?(?:[eE][+-]?\d+)?"
    r"(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64)?"
    r"|0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+)"
)
BARE_LITERAL = re.compile(
    r"(?<![A-Za-z0-9_])Json\s*\(\s*(?:serde_json::)?json!\s*\(\s*"
    r"(?:true|false|" + NUMERIC_LITERAL + r")\s*,?\s*\)\s*\)"
)
RETURN_TAIL = re.compile(r"\s*(?:return\s+)?(?:Ok\(\s*)?")
RETURN_OPERAND = re.compile(r"\breturn\s+(?:Ok\(\s*)?$")
RETURN_REST = re.compile(r"(?:\.into_response\(\)|\s|\)|,|\?)*")
ASSIGNMENT = re.compile(r"(?<![=!<>])=(?![=>])")
NON_VALUE_KEYWORD = re.compile(
    r"(?<![A-Za-z0-9_])(?:unsafe|loop|while|for)(?![A-Za-z0-9_])"
)
FROM_U16_501 = re.compile(r"from_u16\s*\(\s*501\s*\)")
RESPONSE_SEPARATORS = (";", "{", "}", "(", ",")
JSON_OBJECT_CALL = re.compile(r"(?:serde_json::)?json!\s*([\(\{])")
SUCCESS_LITERAL_KEYS = {"status", "success", "message", "msg", "detail", "detailed_error"}
LITERAL_VALUE = re.compile(
    r'^(?:"(?:\\.|[^"\\])*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null)$',
    re.S,
)
# A JSON object made only of placeholder scalars (`""`, `0`, `false`, `null`)
# or empty collections is a fabricated success payload when returned by a
# handler that does no real work (e.g. `{"invite_token": ""}`,
# `{"total_count": 0}`, `{"policies": [], "total_count": 0}`).
PLACEHOLDER_VALUE = re.compile(r'^(?:"\s*"|\[\s*\]|\{\s*\}|0|false|null)$', re.S)
STRING_VALUE = re.compile(r'^"((?:\\.|[^"\\])*)"$', re.S)
# Only loopback/unspecified/empty addresses are fabricated sentinels; a real
# configured address such as `8.8.8.8` is data, not a placeholder.
IP_SENTINELS = {"127.0.0.1", "0.0.0.0", "::1", ""}
# Values that read as a fabricated stub id. Matching is anchored so `stubborn`
# is not treated as a stub; id-like keys additionally accept any `stub` value.
STUB_VALUE = re.compile(r"^stub(?:$|[-_])", re.I)
# Keys whose empty/false value is an honest, complete answer rather than a stub
# (e.g. `{"allowed": false}` for a build that cannot upgrade, or
# `{"enabled": false}` for a disabled feature).
HONEST_PLACEHOLDER_KEYS = {
    "allowed",
    "auth_service",
    "bytes",
    "count",
    "enabled",
    "mfa_required",
}
STATUS_501 = re.compile(r"StatusCode::from_u16\s*\(\s*501\s*\)|\(\s*501\s*,")
# Test-only modules register throwaway routers; they are not production routes.
CFG_TEST_MOD = re.compile(
    r"#\[cfg\s*\(\s*test\s*\)\]\s*(?:pub\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{"
)
WORK = re.compile(
    r"sqlx::|Repository|repo\.|state\.|\.fetch_|\.execute\("
    r"|\.query\(|WsBroadcast|services::|service\."
)
REAL_WORK = re.compile(r"\.await|" + WORK.pattern)
CALL = re.compile(
    r"(?<![A-Za-z0-9_.])(?:[A-Za-z_][A-Za-z0-9_]*::)*([a-z_][A-Za-z0-9_]*)\s*\("
)
STATUS_OK = re.compile(r"(?<![A-Za-z0-9_])status_ok\s*\(\s*\)")
UNSUPPORTED = re.compile(r"(?<![A-Za-z0-9_])unsupported\s*\(")
REAL_501_MARKERS = {"stub_not_implemented", "unimplemented", "unsupported", "not_implemented"}
class ValidationError(Exception):
    pass
def clean(source: str) -> str:
    """Blank out Rust comments, preserving string literals."""
    return TOKEN.sub(
        lambda m: " " * len(m.group(0))
        if m.group(0).startswith(("//", "/*")) else m.group(0), source)
def mask_literals(text: str) -> str:
    return LITERAL.sub(lambda m: " " * len(m.group(0)), text)
def test_module_ranges(code_text: str) -> list[tuple[int, int]]:
    """Byte ranges of `#[cfg(test)]` modules, which contain no production routes."""
    ranges: list[tuple[int, int]] = []
    for match in CFG_TEST_MOD.finditer(code_text):
        brace = code_text.find("{", match.start())
        end = match_pair(code_text, brace, "{", "}")
        if end >= 0:
            ranges.append((match.start(), end))
    return ranges


def in_ranges(position: int, ranges: list[tuple[int, int]]) -> bool:
    return any(start <= position <= end for start, end in ranges)


def match_pair(code_text: str, start: int, opening: str, closing: str) -> int:
    depth = 0
    for i in range(start, len(code_text)):
        if code_text[i] == opening: depth += 1
        elif code_text[i] == closing:
            depth -= 1
            if depth == 0: return i
    return -1
def match_json_object(text: str, start: int) -> int:
    """Match braces from `start`, ignoring braces inside string literals."""
    depth = 0
    in_string = escaped = False
    for index in range(start, len(text)):
        char = text[index]
        if in_string:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
        elif char == '"':
            in_string = True
        elif char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return index
    return -1
def split_args(clean_text: str, code_text: str) -> list[str]:
    args: list[str] = []
    depth = start = 0
    for i, char in enumerate(code_text):
        if char in "([{<": depth += 1
        elif char in ")]}>": depth -= 1
        elif char == "," and depth == 0:
            args.append(clean_text[start:i])
            start = i + 1
    args.append(clean_text[start:])
    return args
def string_literal(value: str) -> str:
    try:
        parsed = ast.literal_eval(value.strip())
    except (ValueError, SyntaxError) as exc:
        raise ValidationError(f"expected a string literal, got {value!r}") from exc
    if not isinstance(parsed, str):
        raise ValidationError(f"expected a string literal, got {value!r}")
    return parsed
def json_entries(content: str) -> list[tuple[str, str]] | None:
    """Split the top-level entries of a JSON-ish object body, or return None.

    This is not a full JSON parser: it understands quoted keys, string values,
    numbers, booleans and null. Nested values are kept as their raw text.
    """
    entries: list[tuple[str, str]] = []
    index = 0
    length = len(content)
    while index < length:
        while index < length and content[index] in " \t\r\n,":
            index += 1
        if index >= length:
            break
        match = re.match(r'"((?:\\.|[^"\\])*)"', content[index:])
        if not match:
            return None
        key = match.group(1)
        index += match.end()
        while index < length and content[index].isspace():
            index += 1
        if index >= length or content[index] != ":":
            return None
        index += 1
        start = index
        depth = 0
        in_string = escaped = False
        while index < length:
            char = content[index]
            if in_string:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == '"':
                    in_string = False
            elif char == '"':
                in_string = True
            elif char in "[{":
                depth += 1
            elif char in "]}":
                depth -= 1
            elif char == "," and depth == 0:
                break
            index += 1
        value = content[start:index].strip()
        if not value:
            return None
        entries.append((key, value))
    return entries
def iter_json_objects(body: str):
    """Yield the inner text of ``json!({...})`` and ``json!{...}`` literals."""
    for match in JSON_OBJECT_CALL.finditer(body):
        if match.group(1) == "{":
            brace = match.start(1)
        else:
            brace = body.find("{", match.end())
            if brace < 0 or body[match.end():brace].strip():
                continue
        end = match_json_object(body, brace)
        if end >= 0:
            yield body[brace + 1:end]


def success_literal(body: str) -> bool:
    """Detect a direct status-only success literal, independent of real work."""
    for content in iter_json_objects(body):
        entries = json_entries(content)
        if not entries:
            continue
        keys = {key.lower() for key, _ in entries}
        if keys <= SUCCESS_LITERAL_KEYS and all(
            LITERAL_VALUE.match(value) for _, value in entries
        ):
            return True
    return False


def top_level_spans(masked_body: str) -> list[tuple[int, int]]:
    """Split a masked body into inclusive spans at depth-zero semicolons.

    A handler body is normally a braced block; its outer braces are treated as
    transparent so statements are split at depth zero inside the block. The
    trailing span after the last semicolon is always returned (possibly blank),
    so callers can identify the tail expression.
    """
    first = len(masked_body) - len(masked_body.lstrip())
    last = len(masked_body.rstrip()) - 1
    if (
        first < len(masked_body)
        and masked_body[first] == "{"
        and match_pair(masked_body, first, "{", "}") == last
    ):
        start = first + 1
        limit = last
    else:
        start = 0
        limit = len(masked_body)
    depth = 0
    spans: list[tuple[int, int]] = []
    for index in range(start, limit):
        char = masked_body[index]
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth = max(0, depth - 1)
        elif char == ";" and depth == 0:
            spans.append((start, index))
            start = index + 1
    spans.append((start, limit - 1))
    return spans


def bare_success_literal(masked_body: str) -> bool:
    """Detect a bare boolean/numeric ``Json(json!(...))`` success payload.

    A handler that returns ``Ok(Json(json!(true)))`` or ``Json(json!(1))``
    fabricates a success value exactly like a placeholder object does. Only two
    positions can expose such a literal: the handler's tail expression or a
    top-level ``return`` statement. Statements are split at depth-zero ``;``
    (see ``top_level_spans``); a match outside those spans is ignored.

    Within an accepted span, the text before the literal (cut at the last
    ``;``/``{``/``}``/``=>``) must be empty, ``return``, or ``Ok(``, the text
    after it up to the next ``;``/``}`` must be trailing punctuation or
    ``.into_response()``, and the immediate outer context must not be an
    assignment, an unclosed call, or a non-value construct such as
    ``unsafe``/``loop``. A tail literal followed by ``;`` belongs to a
    discarded statement, not the tail expression, and is ignored unless it is
    the operand of ``return``. A literal
    whose own tuple contains ``NOT_IMPLEMENTED``, ``from_u16(501)``, or
    ``501,`` is exempt, but an early 501 branch in the same tail span does not
    hide a later success literal. A mixed handler with an early
    ``unsupported(...)``/501 branch and a later success tail is still reported
    as success-shaped.

    Literals inside non-tail, non-return statements are out of scope, as are
    computed/tuple-wrapped success forms such as
    ``Ok((StatusCode::OK, Json(json!(true))))``.
    """
    spans = top_level_spans(masked_body)
    nonblank = [
        span for span in spans if masked_body[span[0]:span[1] + 1].strip()
    ]
    if not nonblank:
        return False
    tail_span = nonblank[-1]
    for match in BARE_LITERAL.finditer(masked_body):
        span = next(
            (item for item in spans if item[0] <= match.start() <= item[1]),
            None,
        )
        if span is None:
            continue
        span_text = masked_body[span[0]:span[1] + 1]
        before = masked_body[span[0]:match.start()]
        literal_start = match.start() - span[0]
        literal_end = match.end() - span[0]
        cut = max(before.rfind(";"), before.rfind("{"), before.rfind("}"))
        arrow = before.rfind("=>")
        if arrow > cut:
            cut = arrow
            tail = before[arrow + 2:]
        else:
            tail = before[cut + 1:]
        if span == tail_span:
            # A ``;`` after the literal means the literal belongs to a
            # discarded statement, not to the tail expression. A literal that
            # is the operand of ``return`` is the exception: the ``;``
            # terminates that return statement.
            span_end = len(span_text.rstrip()) - 1
            if not RETURN_OPERAND.search(tail) and any(
                literal_end + offset != span_end
                for offset, char in enumerate(span_text[literal_end:])
                if char == ";"
            ):
                continue
        elif not span_text.strip().startswith("return"):
            continue
        # Only exempt the 501 tuple this literal itself belongs to; an early
        # 501 branch in the same tail span must not hide a later success.
        boundary = max(
            span_text.rfind(char, 0, literal_start)
            for char in RESPONSE_SEPARATORS
        )
        preceding = span_text[boundary + 1:literal_start]
        if (
            "NOT_IMPLEMENTED" in preceding
            or FROM_U16_501.search(preceding)
            or "501," in preceding
        ):
            continue
        if not RETURN_TAIL.fullmatch(tail):
            continue
        outer = before[:cut] if cut >= 0 else ""
        if (
            outer.count("(") > outer.count(")")
            or ASSIGNMENT.search(outer)
            or NON_VALUE_KEYWORD.search(outer)
        ):
            continue
        ends = [
            index
            for index in (
                masked_body.find(";", match.end()),
                masked_body.find("}", match.end()),
            )
            if index >= 0
        ]
        rest = masked_body[match.end():min(ends)] if ends else masked_body[match.end():]
        if RETURN_REST.fullmatch(rest):
            return True
    return False


def fabricated_payload(body: str) -> bool:
    """Detect a small placeholder-only JSON object returned as a success.

    Unlike ``success_literal`` this covers payloads whose keys are not status
    words, e.g. ``{"invite_token": ""}`` or ``{"policies": [], "total_count": 0}``.
    It also flags hardcoded loopback/unspecified addresses such as
    ``{"ip": "127.0.0.1"}`` and fabricated ids such as ``{"id": "stub-123"}``.
    Objects whose every placeholder key is an honest complete flag (see
    ``HONEST_PLACEHOLDER_KEYS``) are ignored.

    The heuristic is deliberately conservative: only literal placeholder
    payloads are flagged, and real-work handlers are scanned for direct markers
    only (see ``markers_for``).
    """
    for content in iter_json_objects(body):
        entries = json_entries(content)
        if not entries:
            continue
        keys = [key for key, _ in entries]
        values = [value.strip() for _, value in entries]
        if any(
            key == "ip"
            and (string := STRING_VALUE.match(value))
            and string.group(1) in IP_SENTINELS
            for key, value in entries
        ):
            return True
        if any(
            (string := STRING_VALUE.match(value))
            and (
                STUB_VALUE.match(string.group(1))
                or (
                    (key == "id" or key.endswith("_id"))
                    and "stub" in string.group(1).lower()
                )
            )
            for key, value in entries
        ):
            return True
        if all(PLACEHOLDER_VALUE.match(value) for value in values) and not (
            set(keys) <= HONEST_PLACEHOLDER_KEYS
        ):
            return True
    return False
def scan_source(
    src: Path,
) -> tuple[
    dict[str, tuple[str, Path]],
    dict[str, list[tuple[Path, str, str]]],
]:
    files = sorted(src.rglob("*.rs"))
    if not files: raise ValidationError(f"no .rs files under {src}")
    routes: dict[str, tuple[str, Path]] = {}
    functions: dict[str, list[tuple[Path, str, str]]] = {}
    for path in files:
        clean_text = clean(path.read_text(encoding="utf-8"))
        code_text = mask_literals(clean_text)
        if re.search(r"\.nest\s*\(", code_text):
            raise ValidationError(f"{path}: .nest() is not supported by this validator")
        test_ranges = test_module_ranges(code_text)
        for call in re.finditer(r"\.route\s*\(", code_text):
            if in_ranges(call.start(), test_ranges):
                continue
            open_paren = code_text.find("(", call.start())
            close_paren = match_pair(code_text, open_paren, "(", ")")
            if close_paren < 0: raise ValidationError(f"{path}: unterminated .route() call")
            args = split_args(clean_text[open_paren + 1:close_paren],
                              code_text[open_paren + 1:close_paren])
            if len(args) < 2:
                raise ValidationError(f"{path}: .route() needs a path and method router")
            route_path = string_literal(args[0])
            method_code = mask_literals(args[1])
            found = False
            for method in METHOD.finditer(method_code):
                meth_open = args[1].find("(", method.start())
                meth_close = match_pair(method_code, meth_open, "(", ")")
                if meth_close < 0: raise ValidationError(f"{path}: unterminated method router")
                handler = args[1][meth_open + 1:meth_close].strip()
                if not handler: raise ValidationError(f"{path}: empty handler")
                key = f"{method.group(1).upper()} {route_path}"
                if key in routes:
                    raise ValidationError(f"{path}: duplicate route registration {key}")
                routes[key] = (handler.split("::")[-1].strip(), path)
                found = True
            if not found:
                raise ValidationError(f"{path}: no method router for {route_path!r}")
        for match in re.finditer(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)", code_text):
            if in_ranges(match.start(), test_ranges):
                continue
            brace = code_text.find("{", match.end())
            if brace < 0 or ";" in code_text[match.end():brace]: continue
            end = match_pair(code_text, brace, "{", "}")
            if end < 0: raise ValidationError(f"{path}: unterminated fn {match.group(1)}")
            functions.setdefault(match.group(1), []).append(
                (path, clean_text[brace:end + 1], code_text[brace:end + 1])
            )
    return routes, functions
def module_parts(path: Path, src: Path) -> list[str]:
    parts = list(path.relative_to(src).with_suffix("").parts)
    return parts[:-1] if parts and parts[-1] == "mod" else parts
def resolve_handler(handler: str, route_file: Path, src: Path,
                    functions: dict[str, list[tuple[Path, str, str]]]
                    ) -> tuple[Path, str, str]:
    name = handler.split("::")[-1].strip()
    candidates = functions.get(name, [])
    if not candidates:
        raise ValidationError(f"{route_file}: handler `{handler}` not found under {src}")
    if len(candidates) == 1: return candidates[0]
    own = [item for item in candidates if item[0] == route_file]
    if own: return own[0]
    prefix = [part for part in handler.split("::")[:-1]
              if part not in {"crate", "api", "v4", "super", "self"}]
    matches = [item for item in candidates
               if prefix and module_parts(item[0], src)[-len(prefix):] == prefix]
    local = [item for item in matches if item[0].parent == route_file.parent]
    if len(local) == 1: return local[0]
    if len(matches) == 1: return matches[0]
    local = [item for item in candidates if item[0].parent == route_file.parent]
    if len(local) == 1: return local[0]
    raise ValidationError(
        f"{route_file}: handler `{handler}` is ambiguous ({len(candidates)} definitions)")
def resolve_callee(name: str, from_file: Path,
                   functions: dict[str, list[tuple[Path, str, str]]]
                   ) -> tuple[Path, str, str] | None:
    """Resolve a local function call; return None when missing or ambiguous."""
    candidates = functions.get(name, [])
    if len(candidates) == 1: return candidates[0]
    own = [item for item in candidates if item[0] == from_file]
    if len(own) == 1: return own[0]
    siblings = [item for item in candidates if item[0].parent == from_file.parent]
    return siblings[0] if len(siblings) == 1 else None
def direct_markers(clean_body: str, masked_body: str, method: str) -> list[str]:
    markers: list[str] = []
    if "stub_not_implemented(" in masked_body: markers.append("stub_not_implemented")
    if "unimplemented(" in masked_body: markers.append("unimplemented")
    if "stubs::unsupported(" in masked_body or UNSUPPORTED.search(masked_body):
        markers.append("unsupported")
    if "StatusCode::NOT_IMPLEMENTED" in masked_body or STATUS_501.search(masked_body):
        markers.append("not_implemented")
    if EMPTY_RESULT.search(masked_body): markers.append("empty_result")
    if method in MUTATIONS and STATUS_OK.search(masked_body): markers.append("status_ok_noop")
    if success_literal(clean_body) or bare_success_literal(masked_body):
        markers.append("success_literal")
    if fabricated_payload(clean_body): markers.append("fabricated_payload")
    return markers
def markers_for(clean_body: str, masked_body: str, method: str, from_file: Path,
                functions: dict[str, list[tuple[Path, str, str]]],
                depth: int = 3, seen: frozenset = frozenset()) -> set[str]:
    """Union stub markers, following local helper calls up to three levels.

    Direct markers are always collected, even when the body performs real work:
    a handler that does I/O and then returns a hardcoded success object is
    still a stub candidate. Helper traversal is only done when the body has no
    repository/query/broadcast work, so real implementations that call internal
    helpers are not misclassified. The heuristic is conservative: real-work
    handlers are scanned for direct markers only, never for markers hidden in
    their local helpers. The scan is heuristic; see the module docstring for its
    limits.
    """
    markers = set(direct_markers(clean_body, masked_body, method))
    if (WORK if depth == 3 else REAL_WORK).search(masked_body):
        # Real work suppresses ordinary stub markers, but a hardcoded success
        # literal or a placeholder-only payload is still reported. Keep a
        # directly present 501 marker too so a mixed 501/success handler can be
        # rejected in `--check`.
        direct = markers & {"success_literal", "fabricated_payload"}
        if not direct:
            return set()
        return direct | (markers & REAL_501_MARKERS)
    if depth <= 0: return markers
    for match in CALL.finditer(masked_body):
        callee = resolve_callee(match.group(1), from_file, functions)
        key = (callee[0], match.group(1)) if callee else None
        if callee is None or key in seen: continue
        markers |= markers_for(callee[1], callee[2], method, callee[0], functions,
                               depth - 1, seen | {key})
    return markers
def check_schema(manifest: object, errors: list[str]) -> None:
    def bad(message: str) -> None:
        errors.append(message)
    if not isinstance(manifest, dict):
        bad("manifest must be a JSON object"); return
    if manifest.get("schema_version") != 1: bad("schema_version must be 1")
    version = manifest.get("mm_compat_version")
    if not isinstance(version, str) or not version.strip():
        bad("mm_compat_version must be a non-empty string")
    elif not SEMVER.match(version):
        bad(f"mm_compat_version {version!r} must be plain X.Y.Z")
    updated = manifest.get("updated_at")
    if not isinstance(updated, str) or not ISO_DATE.match(updated):
        bad("updated_at must be an ISO date (YYYY-MM-DD)")
    else:
        try:
            dt.date.fromisoformat(updated)
        except ValueError:
            bad(f"updated_at {updated!r} is not a valid date")
    features = manifest.get("features")
    if not isinstance(features, dict) or not features:
        bad("features must be a non-empty object"); return
    text = lambda value: isinstance(value, str) and bool(value.strip())
    feature_fields = {"status", "since", "client_visible", "note", "reason", "contract_test"}
    for key, feature in features.items():
        if not isinstance(feature, dict):
            bad(f"feature `{key}` must be an object"); continue
        for field in sorted(set(feature) - feature_fields):
            bad(f"feature `{key}` has unknown field {field!r}")
        status = feature.get("status")
        if status not in STATUSES:
            bad(f"feature `{key}` has invalid status {status!r}"); continue
        if not isinstance(feature.get("note"), str):
            bad(f"feature `{key}` must have a string note")
        if "client_visible" in feature and not isinstance(feature["client_visible"], bool):
            bad(f"feature `{key}` client_visible must be a boolean")
        for field in ("since", "contract_test", "reason"):
            if feature.get(field) is not None and not isinstance(feature[field], str):
                bad(f"feature `{key}` {field} must be a string when present")
        if status == "supported":
            if not text(feature.get("since")):
                bad(f"feature `{key}` (supported) requires since")
            if not text(feature.get("contract_test")):
                bad(f"feature `{key}` (supported) requires contract_test")
        elif status == "partial":
            if not text(feature.get("since")):
                bad(f"feature `{key}` (partial) requires since")
            if not text(feature.get("reason")):
                bad(f"feature `{key}` (partial) requires reason")
        else:
            if feature.get("since") is not None:
                bad(f"feature `{key}` (unsupported) forbids since")
            if feature.get("contract_test") is not None:
                bad(f"feature `{key}` (unsupported) forbids contract_test")
            if not text(feature.get("reason")):
                bad(f"feature `{key}` (unsupported) requires reason")
    overrides = manifest.get("route_overrides", {})
    if not isinstance(overrides, dict):
        bad("route_overrides must be an object"); return
    override_fields = {"status", "reason", "replaces", "enforced", "contract_test"}
    for key, override in overrides.items():
        if not isinstance(key, str) or not OVERRIDE_KEY.match(key):
            bad(f"route_overrides key {key!r} must be 'METHOD /path'")
        elif not isinstance(override, dict):
            bad(f"route_overrides[{key!r}] must be an object")
            continue
        for field in sorted(set(override) - override_fields):
            bad(f"route_overrides[{key!r}] has unknown field {field!r}")
        status = override.get("status")
        status_known = status in STATUSES
        if not status_known or status == "supported":
            bad(f"route_overrides[{key!r}] has invalid status {status!r}")
        if not text(override.get("reason")):
            bad(f"route_overrides[{key!r}] requires a reason")
        if "replaces" in override and not isinstance(override["replaces"], str):
            bad(f"route_overrides[{key!r}] replaces must be a string")
        if not isinstance(override.get("enforced"), bool):
            bad(f"route_overrides[{key!r}] requires boolean enforced")
        # Presence, not truthiness: an explicit JSON `null` is a value and must
        # be rejected like any other non-string. Only `partial` may name one.
        if "contract_test" in override:
            if status_known and status != "partial":
                bad(
                    f"route_overrides[{key!r}] ({status}) forbids "
                    "contract_test"
                )
            contract_test = override["contract_test"]
            if not isinstance(contract_test, str):
                bad(
                    f"route_overrides[{key!r}] contract_test must be a string "
                    "when present"
                )
            elif not contract_test.strip():
                bad(
                    f"route_overrides[{key!r}] contract_test must be a "
                    "non-empty string"
                )
            elif contract_test != contract_test.strip():
                bad(
                    f"route_overrides[{key!r}] contract_test must not have "
                    "surrounding whitespace"
                )
def check_config(manifest: dict, errors: list[str]) -> None:
    features = manifest.get("features", {})
    for key in CONFIG_MAPPING:
        feature = features.get(key)
        if not isinstance(feature, dict):
            errors.append(f"/config/client feature `{key}` is missing from manifest")
        elif feature.get("status") == "unsupported" and feature.get("client_visible"):
            errors.append(f"/config/client feature `{key}` is unsupported but visible")
        elif feature.get("status") == "supported" and feature.get("client_visible") is False:
            errors.append(f"/config/client feature `{key}` is supported but hidden")
def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="validate (default)")
    parser.add_argument("--strict", action="store_true",
                        help="fail while any override is unresolved: an "
                             "unsupported success-shaped stub (enforced=false) "
                             "or a partial override without a contract_test")
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--src", type=Path, default=SRC)
    args = parser.parse_args(argv)
    try:
        manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"error: cannot read manifest {args.manifest}: {exc}", file=sys.stderr)
        return 1
    errors: list[str] = []
    check_schema(manifest, errors)
    try:
        routes, functions = scan_source(args.src)
    except ValidationError as exc:
        print(f"error: {exc}", file=sys.stderr); return 1
    overrides = manifest.get("route_overrides", {}) if isinstance(manifest, dict) else {}
    if isinstance(overrides, dict):
        for key in sorted(set(overrides) - set(routes)):
            errors.append(f"unknown route_overrides key: {key}")
    markers: dict[str, set[str]] = {}
    for key, (handler, route_file) in routes.items():
        try:
            source_file, clean_body, masked_body = resolve_handler(
                handler, route_file, args.src, functions
            )
        except ValidationError as exc:
            errors.append(str(exc)); continue
        markers[key] = markers_for(
            clean_body, masked_body, key.split(" ", 1)[0], source_file, functions
        )
    stubs = [key for key, found in markers.items() if found]
    if isinstance(manifest, dict) and isinstance(manifest.get("features"), dict):
        if isinstance(overrides, dict):
            for key in sorted(set(stubs) - set(overrides)):
                errors.append(f"missing route_overrides entry: {key}")
        check_config(manifest, errors)
    enforced_count = pending_count = 0
    if isinstance(overrides, dict):
        for key, override in overrides.items():
            if key not in routes or not isinstance(override, dict):
                continue
            enforced = override.get("enforced")
            if not isinstance(enforced, bool):
                continue
            found = markers.get(key, set())
            returns_501 = bool(found & REAL_501_MARKERS)
            success_shaped = bool(
                found
                & {"success_literal", "empty_result", "status_ok_noop", "fabricated_payload"}
            )
            if enforced and returns_501 and success_shaped:
                errors.append(
                    f"route override `{key}` is enforced but its handler is mixed "
                    "501/success; enforced must be false"
                )
            elif enforced and not returns_501:
                errors.append(
                    f"route override `{key}` is enforced but its handler is success-shaped"
                )
            elif not enforced and returns_501 and not success_shaped:
                errors.append(
                    f"route override `{key}` is pending but its handler already returns 501"
                )
        enforced_count = sum(1 for o in overrides.values() if isinstance(o, dict) and o.get("enforced") is True)
        pending_count = sum(1 for o in overrides.values() if isinstance(o, dict) and o.get("enforced") is False)
        unsupported_pending = partial_untested = 0
        for override in overrides.values():
            if not isinstance(override, dict) or override.get("enforced") is not False:
                continue
            status = override.get("status")
            contract_test = override.get("contract_test")
            tested = isinstance(contract_test, str) and bool(contract_test.strip())
            if status == "partial":
                if not tested:
                    partial_untested += 1
            elif status == "unsupported":
                unsupported_pending += 1
        if args.strict:
            if unsupported_pending:
                errors.append(
                    f"strict mode: {unsupported_pending} unsupported route overrides "
                    "are still success-shaped stubs"
                )
            if partial_untested:
                errors.append(
                    f"strict mode: {partial_untested} partial route overrides have "
                    "no contract test"
                )
    if errors:
        for message in sorted(set(errors)):
            print(f"error: {message}", file=sys.stderr)
    print(f"manifest OK: {len(routes)} routes, {len(overrides)} overrides "
          f"({enforced_count} enforced, {pending_count} pending E1-T2)")
    return 1 if errors else 0
if __name__ == "__main__":
    raise SystemExit(main())
