#!/usr/bin/env python3
"""Check capability contract tests and docs against the manifest.

Contract §6 checks 4 and 6 / §7 (docs/plans/production-safe-2026-12/contracts/
capability-manifest.md); ADR-010. Reads only, standard library only.

- Every feature with ``contract_test`` must name an existing
  ``#[test]``/``#[tokio::test]`` function under backend/tests or backend/src.
  Comments and string literals are blanked before scanning.
- A ``supported`` feature must declare ``contract_test`` (defensive; the JSON
  schema check in validate_capabilities.py already enforces it).
- docs/reference/compatibility-matrix.md must list every manifest feature with
  its status, and docs/compatibility-scope.md must list exactly the unsupported
  features. The docs are checked, never rewritten, and hand-typed coverage
  totals are neither read nor produced.

Exits non-zero with a diff-style message on drift.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "backend" / "compat" / "capabilities.json"
BACKEND = ROOT / "backend"
MATRIX = ROOT / "docs" / "reference" / "compatibility-matrix.md"
SCOPE = ROOT / "docs" / "compatibility-scope.md"

STATUSES = ("supported", "partial", "unsupported")
UNSUPPORTED_START = "<!-- capabilities:unsupported:start -->"
UNSUPPORTED_END = "<!-- capabilities:unsupported:end -->"
TEST_ATTR = re.compile(r"^#\[\s*(?:[A-Za-z_][A-Za-z0-9_]*::)*test\b")
FN = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>{;]*>)?\s*\(")
LITERAL = re.compile(
    r'r(#*)"(?:.|\n)*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'', re.S
)
TOKEN = re.compile(LITERAL.pattern + r"|//[^\n]*|/\*.*?\*/", re.S)
FEATURE_HEADERS = {"feature", "feature key", "capability", "feature family"}


def rel(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def blank(text: str) -> str:
    """Blank comments and string literals, preserving newlines and offsets."""
    return TOKEN.sub(
        lambda match: "".join("\n" if char == "\n" else " " for char in match.group(0)),
        text,
    )


def rust_files(backend: Path) -> list[Path]:
    files: list[Path] = []
    for base in (backend / "src", backend / "tests"):
        if not base.is_dir():
            continue
        files.extend(path for path in base.rglob("*.rs") if "target" not in path.parts)
    return sorted(files)


def has_test_attr(lines: list[str], fn_line: int) -> bool:
    """Walk back over the attribute block directly above a `fn` line."""
    index = fn_line - 1
    while index >= 0:
        stripped = lines[index].strip()
        if stripped.startswith("#["):
            if TEST_ATTR.match(stripped):
                return True
        elif stripped and not stripped.startswith("//"):
            return False
        index -= 1
    return False


def test_functions(files: list[Path]) -> dict[str, list[Path]]:
    found: dict[str, list[Path]] = {}
    for path in files:
        code = blank(path.read_text(encoding="utf-8"))
        lines = code.splitlines()
        for match in FN.finditer(code):
            line = code.count("\n", 0, match.start())
            if has_test_attr(lines, line):
                found.setdefault(match.group(1), []).append(path)
    return found


def check_contract_tests(features: dict, functions: dict[str, list[Path]],
                         errors: list[str]) -> int:
    named = 0
    for key in sorted(features):
        feature = features[key]
        if not isinstance(feature, dict):
            continue
        name = feature.get("contract_test")
        status = feature.get("status")
        if status == "supported" and not name:
            errors.append(f"feature `{key}` is supported but has no contract_test")
            continue
        if name is None:
            continue
        if not isinstance(name, str) or not name.strip():
            errors.append(f"feature `{key}` contract_test must be a non-empty string")
            continue
        named += 1
        if name not in functions:
            errors.append(
                f"feature `{key}` names contract_test `{name}`, but no "
                f"#[test]/#[tokio::test] function `fn {name}(` exists under backend/tests or backend/src"
            )
    return named


def table_blocks(text: str) -> list[list[list[str]]]:
    blocks: list[list[list[str]]] = []
    current: list[list[str]] = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("|") and stripped.endswith("|"):
            current.append([cell.strip() for cell in stripped.strip("|").split("|")])
        elif current:
            blocks.append(current)
            current = []
    if current:
        blocks.append(current)
    return blocks


def clean_cell(cell: str) -> str:
    return cell.replace("`", "").replace("*", "").strip()


def status_in(cell: str) -> str | None:
    words = re.findall(r"[a-z]+", clean_cell(cell).lower())
    hits = [status for status in STATUSES if status in words]
    return hits[0] if len(hits) == 1 else None


def check_matrix(features: dict, text: str, path: Path, errors: list[str]) -> None:
    seen: dict[str, str] = {}
    for block in table_blocks(text):
        header = [clean_cell(cell).lower() for cell in block[0]]
        if "status" not in header:
            continue
        columns = [i for i, cell in enumerate(header) if cell in FEATURE_HEADERS]
        if not columns:
            continue
        key_col = columns[0]
        status_col = header.index("status")
        for row in block[1:]:
            if len(row) <= max(key_col, status_col):
                continue
            key = clean_cell(row[key_col])
            if not key or set(key) <= set("-: "):
                continue
            status = status_in(row[status_col])
            if status is None:
                errors.append(
                    f"{rel(path)}: row `{key}` does not state exactly one of "
                    "supported/partial/unsupported"
                )
                continue
            if key in seen and seen[key] != status:
                errors.append(
                    f"{rel(path)}: feature `{key}` is listed as both "
                    f"`{seen[key]}` and `{status}`"
                )
            seen[key] = status
    for key in sorted(features):
        feature = features[key]
        status = feature.get("status") if isinstance(feature, dict) else None
        if key not in seen:
            errors.append(
                f"{rel(path)}: feature `{key}` ({status}) is missing from the status table"
            )
        elif seen[key] != status:
            errors.append(
                f"{rel(path)}: feature `{key}` is `{seen[key]}` in the docs but "
                f"`{status}` in the manifest"
            )
    for key in sorted(set(seen) - set(features)):
        errors.append(f"{rel(path)}: status table lists unknown feature `{key}`")


def marked_block(text: str, path: Path, errors: list[str]) -> str | None:
    if UNSUPPORTED_START not in text or UNSUPPORTED_END not in text:
        errors.append(
            f"{rel(path)}: missing `{UNSUPPORTED_START}` / `{UNSUPPORTED_END}` "
            "block around the unsupported feature list"
        )
        return None
    return text.split(UNSUPPORTED_START, 1)[1].split(UNSUPPORTED_END, 1)[0]


def listed_keys(block: str) -> list[str]:
    keys: list[str] = []
    for line in block.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("<!--"):
            continue
        if stripped.startswith("|"):
            cells = [cell.strip() for cell in stripped.strip("|").split("|")]
            if all(set(cell) <= set("-: ") for cell in cells):
                continue
            candidate = cells[0]
        elif stripped.startswith(("- ", "* ")):
            candidate = stripped[2:]
        else:
            continue
        match = re.match(r"`([^`]+)`", candidate.strip())
        key = match.group(1) if match else (candidate.split() or [""])[0]
        keys.append(key.strip("`*.,;: "))
    return keys


def check_scope(features: dict, text: str, path: Path, errors: list[str]) -> int:
    block = marked_block(text, path, errors)
    if block is None:
        return 0
    listed = set(listed_keys(block))
    unsupported = {
        key for key, feature in features.items()
        if isinstance(feature, dict) and feature.get("status") == "unsupported"
    }
    for key in sorted(listed - unsupported):
        feature = features.get(key)
        actual = feature.get("status") if isinstance(feature, dict) else None
        errors.append(
            f"{rel(path)}: `{key}` is listed as unsupported but the manifest "
            f"says `{actual}`"
            if actual
            else f"{rel(path)}: `{key}` is listed as unsupported but is not in the manifest"
        )
    for key in sorted(unsupported - listed):
        errors.append(
            f"{rel(path)}: manifest feature `{key}` is unsupported but is missing "
            "from the unsupported feature list"
        )
    return len(unsupported)


def read_text(path: Path, errors: list[str]) -> str | None:
    try:
        return path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        errors.append(f"cannot read {rel(path)}: {exc}")
        return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--backend", type=Path, default=BACKEND)
    parser.add_argument("--matrix", type=Path, default=MATRIX)
    parser.add_argument("--scope", type=Path, default=SCOPE)
    args = parser.parse_args(argv)

    errors: list[str] = []
    try:
        manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"error: cannot read manifest {args.manifest}: {exc}", file=sys.stderr)
        return 1
    features = manifest.get("features") if isinstance(manifest, dict) else None
    if not isinstance(features, dict) or not features:
        print("error: manifest has no features object", file=sys.stderr)
        return 1

    functions = test_functions(rust_files(args.backend))
    named = check_contract_tests(features, functions, errors)

    matrix_text = read_text(args.matrix, errors)
    if matrix_text is not None:
        check_matrix(features, matrix_text, args.matrix, errors)
    scope_text = read_text(args.scope, errors)
    unsupported = 0
    if scope_text is not None:
        unsupported = check_scope(features, scope_text, args.scope, errors)

    if errors:
        for message in sorted(set(errors)):
            print(f"error: {message}", file=sys.stderr)
        return 1
    print(
        f"contract tests OK: {named} named contract_test entries, "
        f"{len(functions)} test functions scanned; docs OK: {len(features)} "
        f"features in the matrix, {unsupported} unsupported features in scope"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
