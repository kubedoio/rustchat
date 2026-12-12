#!/usr/bin/env python3
"""Fail the compat analyze job on route-inventory and OpenAPI drift.

Part of the E4-T3 compatibility gate. Standard library only, deterministic.

The check is deliberately bounded: it compares the generated OpenAPI baseline
and the tracked mobile static scan with the reviewed inventory/manifest, and
keeps every known pre-existing mismatch in
``tools/mm-compat/route_drift_allowlist.json``. New drift fails; an allowlist
entry that is no longer needed also fails, so the allowlist cannot silently
grow into a blanket pass.

Checks:

1. every ``implemented=yes`` row in ``backend/compat/inventory_endpoints.csv``
   resolves to a v4 router route;
2. every such route agrees with ``backend/compat/capabilities.json`` (a route
   the manifest declares ``unsupported`` cannot be advertised as implemented);
3. every mobile static path that is a real RustChat route exists in the
   generated Mattermost OpenAPI baseline;
4. every mobile static path that is documented in the generated Mattermost
   OpenAPI baseline but missing from the v4 router is reported, so a mobile
   call to a documented-but-unimplemented endpoint cannot stay invisible.

Checks 3 and 4 are restricted to paths that appear in *at least one* of the
router or the OpenAPI baseline. A static path absent from both is outside this
gate: ``endpoints_static.json`` also contains Vite/plugin assets and other
scan noise that are not API routes at all. Every allowlist entry is exact and
carries a reviewed reason; there are no prefix or wildcard exemptions.

Run after ``openapi/extract_paths.py`` and ``report/merge_and_diff.py`` (the
``analyze`` job does this). It consumes the same extracted baseline and the
tracked mobile static scan that the merge/diff report combines, but compares
canonical paths directly so a new mobile call cannot hide behind the report's
priority heuristics.
"""
from __future__ import annotations

import argparse
import csv
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from validate_capabilities import ValidationError, scan_source  # noqa: E402

BACKEND = ROOT / "backend" / "src" / "api" / "v4"
MANIFEST = ROOT / "backend" / "compat" / "capabilities.json"
INVENTORY = ROOT / "backend" / "compat" / "inventory_endpoints.csv"
STATIC = ROOT / "tools" / "mm-compat" / "output" / "endpoints_static.json"
OPENAPI = ROOT / "tools" / "mm-compat" / "output" / "endpoints_baseline.json"
ALLOWLIST = ROOT / "tools" / "mm-compat" / "route_drift_allowlist.json"

MAX_ERRORS = 20
MAX_ITEMS = 15
METHODS = {"GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"}
CATEGORIES = (
    "inventory_implemented_not_in_router",
    "inventory_manifest_conflict",
    "mobile_paths_not_in_openapi",
    "mobile_paths_not_in_router",
)
PARAM = re.compile(r"\{[^}]+\}|:[A-Za-z_][A-Za-z0-9_]*")


def rel(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def bounded(items: list[str]) -> list[str]:
    if len(items) <= MAX_ITEMS:
        return items
    return items[:MAX_ITEMS] + [f"... ({len(items) - MAX_ITEMS} more)"]


def canonical_path(path: str) -> str:
    """Normalize a route path for comparison, ignoring parameter names."""
    path = path.strip().split("?", 1)[0]
    if path.startswith("/api/v4"):
        path = path[len("/api/v4"):] or "/"
    path = PARAM.sub("{}", path)
    path = re.sub(r"/+", "/", path)
    if len(path) > 1:
        path = path.rstrip("/")
    return path or "/"


def canonical_key(raw: str) -> str:
    """Canonicalize ``METHOD path`` or a bare path from an allowlist entry."""
    raw = raw.strip()
    if " " in raw:
        method, path = raw.split(" ", 1)
        return f"{method.upper()} {canonical_path(path)}"
    return canonical_path(raw)


def load_json(path: Path, errors: list[str]) -> object | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        errors.append(f"cannot read {rel(path)}: {exc}")
        return None


def load_routes(backend: Path, errors: list[str]) -> dict[str, str]:
    try:
        routes, _ = scan_source(backend)
    except (OSError, ValidationError) as exc:
        errors.append(f"cannot scan v4 routes under {rel(backend)}: {exc}")
        return {}
    if not routes:
        errors.append(f"no v4 routes found under {rel(backend)}")
        return {}
    return routes


def route_index(routes: dict[str, str]) -> dict[tuple[str, str], str]:
    index: dict[tuple[str, str], str] = {}
    for key in routes:
        method, path = key.split(" ", 1)
        index[(method, canonical_path(path))] = key
    return index


def load_inventory(
    path: Path, errors: list[str]
) -> list[tuple[str, str, str, str]]:
    """Return ``(method, path, implemented, note)`` for every inventory row."""
    try:
        rows = list(csv.DictReader(path.read_text(encoding="utf-8").splitlines()))
    except (OSError, UnicodeDecodeError, csv.Error) as exc:
        errors.append(f"cannot read {rel(path)}: {exc}")
        return []
    required = {"method", "path_template", "implemented"}
    if not rows:
        errors.append(f"{rel(path)}: inventory has no rows")
        return []
    missing_columns = required - set(rows[0])
    if missing_columns:
        errors.append(
            f"{rel(path)}: inventory is missing column(s): "
            f"{', '.join(sorted(missing_columns))}"
        )
        return []
    entries: list[tuple[str, str, str, str]] = []
    for index, row in enumerate(rows, start=2):
        methods = [part.strip().upper() for part in row["method"].split("/")]
        bad = [method for method in methods if method not in METHODS]
        if not methods or bad:
            errors.append(
                f"{rel(path)}:{index}: invalid method {row['method']!r}"
            )
            continue
        path_template = row["path_template"].strip()
        if not path_template.startswith("/"):
            errors.append(
                f"{rel(path)}:{index}: path_template must start with '/'"
            )
            continue
        implemented = row["implemented"].strip().lower()
        if implemented not in {"yes", "no"}:
            errors.append(
                f"{rel(path)}:{index}: implemented must be yes or no"
            )
            continue
        note = (row.get("notes") or "").strip()
        for method in methods:
            entries.append((method, path_template, implemented, note))
    return entries


def load_openapi_paths(path: Path, errors: list[str]) -> set[str]:
    data = load_json(path, errors)
    if data is None:
        return set()
    if not isinstance(data, list) or not data:
        errors.append(
            f"{rel(path)}: expected a non-empty endpoint list; "
            "run openapi/extract_paths.py first"
        )
        return set()
    paths: set[str] = set()
    for index, item in enumerate(data, start=1):
        if (
            not isinstance(item, dict)
            or not isinstance(item.get("method"), str)
            or not isinstance(item.get("path"), str)
        ):
            errors.append(f"{rel(path)}:{index}: expected method/path strings")
            continue
        paths.add(canonical_path(item["path"]))
    if not paths:
        errors.append(f"{rel(path)}: no usable endpoints found")
    return paths


def load_static_paths(path: Path, errors: list[str]) -> list[str]:
    data = load_json(path, errors)
    if data is None:
        return []
    if not isinstance(data, list) or not data:
        errors.append(f"{rel(path)}: expected a non-empty static path list")
        return []
    paths: list[str] = []
    for index, item in enumerate(data, start=1):
        if not isinstance(item, dict) or not isinstance(item.get("path"), str):
            errors.append(f"{rel(path)}:{index}: expected a path string")
            continue
        paths.append(item["path"])
    return paths


def load_allowlist(path: Path, errors: list[str]) -> dict[str, dict[str, str]]:
    data = load_json(path, errors)
    if data is None:
        return {}
    if not isinstance(data, dict) or data.get("schema_version") != 1:
        errors.append(f"{rel(path)}: allowlist must be an object with schema_version 1")
        return {}
    unknown = set(data) - {"schema_version", "description", *CATEGORIES}
    for key in sorted(unknown):
        errors.append(f"{rel(path)}: unknown allowlist category {key!r}")
    allowlist: dict[str, dict[str, str]] = {}
    for category in CATEGORIES:
        block = data.get(category, {})
        if not isinstance(block, dict):
            errors.append(f"{rel(path)}: {category} must be an object")
            continue
        normalized: dict[str, str] = {}
        for raw, reason in block.items():
            if not isinstance(raw, str) or not raw.strip():
                errors.append(f"{rel(path)}: {category} has an empty key")
                continue
            if not isinstance(reason, str) or not reason.strip():
                errors.append(
                    f"{rel(path)}: {category}[{raw!r}] needs a non-empty reason"
                )
                continue
            key = canonical_key(raw)
            if key in normalized:
                errors.append(
                    f"{rel(path)}: {category} has duplicate key {key!r}"
                )
                continue
            normalized[key] = reason.strip()
        allowlist[category] = normalized
    return allowlist


def collect_drift(
    inventory: list[tuple[str, str, str, str]],
    routes: dict[str, str],
    manifest: object,
    static_paths: list[str],
    openapi_paths: set[str],
) -> dict[str, dict[str, str]]:
    index = route_index(routes)
    overrides = {}
    if isinstance(manifest, dict) and isinstance(
        manifest.get("route_overrides"), dict
    ):
        overrides = manifest["route_overrides"]
    route_paths = {path for _, path in index}

    drift: dict[str, dict[str, str]] = {category: {} for category in CATEGORIES}
    seen_static: set[str] = set()
    for method, path, implemented, _note in inventory:
        if implemented != "yes":
            continue
        key = (method, canonical_path(path))
        label = f"{method} {path}"
        route_key = index.get(key)
        if route_key is None:
            drift["inventory_implemented_not_in_router"][
                f"{method} {canonical_path(path)}"
            ] = label
            continue
        override = overrides.get(route_key)
        if isinstance(override, dict) and override.get("status") == "unsupported":
            drift["inventory_manifest_conflict"][
                f"{method} {canonical_path(path)}"
            ] = label

    for raw in static_paths:
        path = canonical_path(raw)
        if path in seen_static:
            continue
        seen_static.add(path)
        if path in route_paths and path not in openapi_paths:
            drift["mobile_paths_not_in_openapi"][path] = raw.split("?", 1)[0]
        elif path not in route_paths and path in openapi_paths:
            drift["mobile_paths_not_in_router"][path] = raw.split("?", 1)[0]
        # Present in both is healthy; present in neither is static-scan noise
        # (Vite/plugin assets, non-API URLs) and is outside this gate.
    return drift


def report_drift(
    category: str,
    missing: dict[str, str],
    allowlist_path: Path,
    errors: list[str],
) -> None:
    if not missing:
        return
    labels = [missing[key] for key in sorted(missing)]
    hint = (
        "add the route/inventory entry, or record an explicit reviewed reason "
        f"in {rel(allowlist_path)}"
    )
    if category == "inventory_manifest_conflict":
        hint = (
            "reconcile the inventory row with capabilities.json, or record an "
            f"explicit reviewed reason in {rel(allowlist_path)}"
        )
    elif category == "mobile_paths_not_in_openapi":
        hint = (
            "refresh the OpenAPI baseline or record a reviewed RustChat/API "
            f"extension in {rel(allowlist_path)}"
        )
    elif category == "mobile_paths_not_in_router":
        hint = (
            "add the v4 router route (or an explicit 501 manifest override), "
            f"or record a reviewed reason in {rel(allowlist_path)}"
        )
    lines = [f"{category}: {len(labels)} non-allowlisted drift item(s)"]
    lines += [f"  - {label}" for label in bounded(labels)]
    lines.append(f"  {hint}")
    errors.append("\n".join(lines))


def check_route_drift(
    backend: Path = BACKEND,
    manifest_path: Path = MANIFEST,
    inventory_path: Path = INVENTORY,
    static_path: Path = STATIC,
    openapi_path: Path = OPENAPI,
    allowlist_path: Path = ALLOWLIST,
) -> list[str]:
    errors: list[str] = []
    routes = load_routes(backend, errors)
    manifest = load_json(manifest_path, errors)
    inventory = load_inventory(inventory_path, errors)
    static_paths = load_static_paths(static_path, errors)
    openapi_paths = load_openapi_paths(openapi_path, errors)
    allowlist = load_allowlist(allowlist_path, errors)

    drift = collect_drift(inventory, routes, manifest, static_paths, openapi_paths)
    for category in CATEGORIES:
        current = drift[category]
        reviewed = allowlist.get(category, {})
        missing = {
            key: label for key, label in current.items() if key not in reviewed
        }
        stale = sorted(set(reviewed) - set(current))
        report_drift(category, missing, allowlist_path, errors)
        if stale:
            lines = [
                f"{rel(allowlist_path)}: {len(stale)} stale "
                f"{category} allowlist entry/entries; remove them"
            ]
            lines += [f"  - {key}" for key in bounded(stale)]
            errors.append("\n".join(lines))
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", type=Path, default=BACKEND)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--inventory", type=Path, default=INVENTORY)
    parser.add_argument("--static", type=Path, default=STATIC)
    parser.add_argument("--openapi", type=Path, default=OPENAPI)
    parser.add_argument("--allowlist", type=Path, default=ALLOWLIST)
    args = parser.parse_args(argv)

    errors = check_route_drift(
        args.backend,
        args.manifest,
        args.inventory,
        args.static,
        args.openapi,
        args.allowlist,
    )
    if errors:
        for index, message in enumerate(sorted(set(errors))):
            if index >= MAX_ERRORS:
                print(
                    f"error: ... ({len(set(errors)) - MAX_ERRORS} more errors)",
                    file=sys.stderr,
                )
                break
            print(f"error: {message}", file=sys.stderr)
        return 1
    print(
        "route drift OK: inventory/manifest agree with the v4 router; mobile "
        "static API paths are present in both the router and the OpenAPI "
        f"baseline, or explicitly allowlisted ({rel(args.allowlist)})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
