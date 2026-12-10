#!/usr/bin/env python3
"""Check capability contract tests and docs against the manifest.

Contract §6 checks 4 and 6 / §7 (docs/plans/production-safe-2026-12/contracts/
capability-manifest.md); ADR-010. Reads only, standard library only.

Two contract-test modes:

- default: fast source pre-check. Every feature with ``contract_test`` and
  every ``partial``/non-unsupported route override with ``contract_test`` must
  name an existing ``#[test]``/``#[tokio::test]`` function under
  ``backend/tests`` or ``backend/src`` (comments and literals are blanked by
  ``rust_scan``). Functions carrying ``#[ignore]`` are rejected. Route-level
  entries on ``unsupported`` overrides are skipped: the validator already
  forbids that field there.
- ``--cargo-test-list PATH``: authoritative built-by-Cargo check against
  ``cargo test -- --list`` output, run in the ``Integration Tests`` workflow
  (not a separate required check). It covers feature and route-level entries
  with the same final-segment lookup. A test that is cfg-disabled or lives in a
  target Cargo never builds is absent from that list and fails, which the
  source scan cannot detect.

Both modes also require a ``supported`` feature to declare ``contract_test``.
``docs/reference/compatibility-matrix.md`` must list every manifest feature
with its status, and ``docs/compatibility-scope.md`` must list exactly the
unsupported features; the docs are checked, never rewritten.

Exits non-zero with a diff-style message on drift.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from rust_scan import blank_noncode  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "backend" / "compat" / "capabilities.json"
BACKEND = ROOT / "backend"
MATRIX = ROOT / "docs" / "reference" / "compatibility-matrix.md"
SCOPE = ROOT / "docs" / "compatibility-scope.md"

STATUSES = ("supported", "partial", "unsupported")
UNSUPPORTED_START = "<!-- capabilities:unsupported:start -->"
UNSUPPORTED_END = "<!-- capabilities:unsupported:end -->"
TEST_ATTR = re.compile(r"#\[\s*(?:[A-Za-z_][A-Za-z0-9_]*::)*test\b")
IGNORE_ATTR = re.compile(
    r"#\[\s*ignore\b|#\[\s*cfg_attr\b[^\]]*\bignore\b", re.S
)
FN = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>{;]*>)?\s*\(")
QUALIFIER = re.compile(
    r"(?:async|const|unsafe|default|extern|pub\s*\([^)]*\)|pub)\s*$"
)
FEATURE_HEADERS = {"feature", "feature key", "capability", "feature family"}
SCOPE_HEADERS = {"feature", "feature key", "capability", "capability key", "name"}
LINK = re.compile(r"!?\[([^\]]*)\]\([^)]*\)")
CARGO_LISTING = re.compile(r"^(\S+): (test|bench|benchmark)$")


def rel(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def read_text(path: Path, errors: list[str]) -> str | None:
    try:
        return path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        errors.append(f"cannot read {rel(path)}: {exc}")
        return None


# --------------------------------------------------------------------------
# Contract tests
# --------------------------------------------------------------------------
def rust_files(backend: Path, errors: list[str]) -> list[Path]:
    bases = [backend / "src", backend / "tests"]
    if not any(base.is_dir() for base in bases):
        errors.append(f"no backend/src or backend/tests directory under {rel(backend)}")
        return []
    files = [
        path
        for base in bases
        if base.is_dir()
        for path in base.rglob("*.rs")
        if "target" not in path.parts
    ]
    if not files:
        errors.append(f"no .rs files found under {rel(backend)}/src or {rel(backend)}/tests")
    return sorted(files)


def skip_qualifiers(code: str, position: int) -> int:
    """Move `position` back over fn qualifiers such as `async` or `pub`."""
    while True:
        index = position
        while index > 0 and code[index - 1].isspace():
            index -= 1
        head = code[:index]
        match = QUALIFIER.search(head)
        if not match:
            return position
        if match.start() > 0 and (head[match.start() - 1].isalnum() or head[match.start() - 1] == "_"):
            return position
        position = match.start()


def attributes_before(code: str, position: int) -> str:
    """Return the contiguous `#[...]` attributes directly above `position`."""
    parts: list[str] = []
    end = skip_qualifiers(code, position)
    while True:
        index = end - 1
        while index >= 0 and code[index].isspace():
            index -= 1
        if index < 1 or code[index] != "]":
            break
        depth = 0
        start = index
        while start >= 0:
            if code[start] == "]":
                depth += 1
            elif code[start] == "[":
                depth -= 1
                if depth == 0:
                    break
            start -= 1
        if start < 1 or code[start - 1] != "#":
            break
        parts.append(code[start - 1:index + 1])
        end = start - 1
    return " ".join(reversed(parts))


def test_functions(
    files: list[Path], errors: list[str]
) -> dict[str, list[tuple[Path, bool]]]:
    found: dict[str, list[tuple[Path, bool]]] = {}
    for path in files:
        try:
            code = blank_noncode(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError) as exc:
            errors.append(f"cannot read {rel(path)}: {exc}")
            continue
        for match in FN.finditer(code):
            attributes = attributes_before(code, match.start())
            if not TEST_ATTR.search(attributes):
                continue
            ignored = bool(IGNORE_ATTR.search(attributes))
            found.setdefault(match.group(1), []).append((path, ignored))
    return found


def contract_test_entries(
    features: dict, errors: list[str]
) -> list[tuple[str, str, str]]:
    """Validate feature entries and return `(label, contract_test, segment)`."""
    entries: list[tuple[str, str, str]] = []
    for key in sorted(features):
        feature = features[key]
        if not isinstance(feature, dict):
            continue
        name = feature.get("contract_test")
        if feature.get("status") == "supported" and not name:
            errors.append(f"feature `{key}` is supported but has no contract_test")
            continue
        if name is None:
            continue
        if not isinstance(name, str) or not name.strip():
            errors.append(f"feature `{key}` contract_test must be a non-empty string")
            continue
        entries.append(
            (f"feature `{key}`", name, name.rsplit("::", 1)[-1].strip())
        )
    return entries


def route_contract_test_entries(
    overrides: dict, errors: list[str]
) -> list[tuple[str, str, str]]:
    """Validate route-level entries and return `(label, contract_test, segment)`.

    ``unsupported`` overrides cannot carry ``contract_test`` (the validator
    rejects it); this checker reports that independently so it stays safe when
    run alone. ``partial`` overrides may name the test that covers their
    status-only success envelope.
    """
    entries: list[tuple[str, str, str]] = []
    for key in sorted(overrides):
        override = overrides[key]
        if not isinstance(override, dict):
            continue
        if override.get("status") == "unsupported":
            if "contract_test" in override:
                errors.append(
                    f"route override `{key}` is unsupported and must not define "
                    "contract_test"
                )
            continue
        if "contract_test" not in override:
            continue
        name = override["contract_test"]
        if not isinstance(name, str) or not name.strip():
            errors.append(
                f"route override `{key}` contract_test must be a non-empty string"
            )
            continue
        entries.append(
            (f"route override `{key}`", name, name.rsplit("::", 1)[-1].strip())
        )
    return entries


def check_source_scan(
    entries: list[tuple[str, str, str]],
    functions: dict[str, list[tuple[Path, bool]]],
    errors: list[str],
) -> None:
    for label, name, segment in entries:
        candidates = functions.get(segment, [])
        if not candidates:
            errors.append(
                f"{label} names contract_test `{name}`, but no "
                f"#[test]/#[tokio::test] function `fn {segment}(` exists under backend/tests or backend/src"
            )
        elif all(ignored for _, ignored in candidates):
            paths = ", ".join(sorted({rel(path) for path, _ in candidates}))
            errors.append(
                f"{label} names contract_test `{name}`, but it is "
                f"marked #[ignore] ({paths}); ignored tests never run in CI"
            )


def cargo_test_names(text: str) -> set[str]:
    """Collect `: test` names from one or more concatenated listings.

    Bench harness lines (`: bench` / `: benchmark`) and any non-harness line
    (cargo's `Running ...` banners, summary counts) are ignored. Duplicate
    names from different targets collapse into the set.
    """
    names: set[str] = set()
    for line in text.splitlines():
        match = CARGO_LISTING.match(line.strip())
        if match and match.group(2) == "test":
            names.add(match.group(1).rsplit("::", 1)[-1])
    return names


def check_cargo_list(
    entries: list[tuple[str, str, str]], names: set[str], errors: list[str]
) -> None:
    for label, name, segment in entries:
        if segment not in names:
            errors.append(
                f"{label} names contract_test `{name}`, but `cargo test "
                f"-- --list` does not list `{segment}: test`; the test is not "
                "built by Cargo (cfg-disabled or outside a compiled target)"
            )


# --------------------------------------------------------------------------
# Documentation
# --------------------------------------------------------------------------
def normalize_markdown(value: str) -> str:
    """Strip links/images to their label, then backticks and emphasis.

    Underscores inside identifiers (``data_retention``) are preserved; only
    emphasis delimiters at word boundaries are removed.
    """
    value = LINK.sub(r"\1", value)
    value = value.replace("`", "")
    value = re.sub(r"(?<!\w)[*_]+|[*_]+(?!\w)", "", value)
    return " ".join(value.split())


def status_in(cell: str) -> str | None:
    """Return the status only when the whole cell is exactly that word."""
    words = re.sub(r"[^\w\s]", " ", normalize_markdown(cell).lower()).split()
    return words[0] if len(words) == 1 and words[0] in STATUSES else None


def split_row(line: str) -> list[str] | None:
    """Split a Markdown table row with or without outer pipes."""
    stripped = line.strip()
    if "|" not in stripped:
        return None
    if stripped.startswith("|"):
        stripped = stripped[1:]
    if stripped.endswith("|"):
        stripped = stripped[:-1]
    return [cell.strip() for cell in stripped.split("|")]


def table_blocks(text: str) -> list[list[list[str]]]:
    blocks: list[list[list[str]]] = []
    current: list[list[str]] = []
    for line in text.splitlines():
        row = split_row(line)
        if row is None:
            if current:
                blocks.append(current)
                current = []
        else:
            current.append(row)
    if current:
        blocks.append(current)
    return blocks


def is_separator(row: list[str]) -> bool:
    return all(cell and set(cell) <= set("-: ") for cell in row)


def clean_key(value: str) -> str:
    return normalize_markdown(value).strip().strip("[](){}.,;:").strip()


def check_matrix(features: dict, text: str, path: Path, errors: list[str]) -> None:
    seen: dict[str, str | None] = {}
    counts: dict[str, int] = {}
    for block in table_blocks(text):
        header = [clean_key(cell).lower() for cell in block[0]]
        if "status" not in header:
            continue
        columns = [index for index, cell in enumerate(header) if cell in FEATURE_HEADERS]
        if not columns:
            continue
        key_column = columns[0]
        status_column = header.index("status")
        for row in block[1:]:
            if is_separator(row) or len(row) <= max(key_column, status_column):
                continue
            key = clean_key(row[key_column])
            if not key:
                continue
            counts[key] = counts.get(key, 0) + 1
            if counts[key] == 2:
                errors.append(
                    f"{rel(path)}: feature `{key}` appears more than once in the status table"
                )
            status = status_in(row[status_column])
            if status is None:
                errors.append(
                    f"{rel(path)}: row `{key}` status {row[status_column]!r} is not "
                    "exactly one of supported/partial/unsupported"
                )
                seen.setdefault(key, None)
                continue
            if key in seen and seen[key] is not None and seen[key] != status:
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
        elif seen[key] is not None and seen[key] != status:
            errors.append(
                f"{rel(path)}: feature `{key}` is `{seen[key]}` in the docs but "
                f"`{status}` in the manifest"
            )
    for key in sorted(set(seen) - set(features)):
        errors.append(f"{rel(path)}: status table lists unknown feature `{key}`")


def marked_block(text: str, path: Path, errors: list[str]) -> str | None:
    starts, ends = text.count(UNSUPPORTED_START), text.count(UNSUPPORTED_END)
    if starts != 1 or ends != 1:
        errors.append(
            f"{rel(path)}: expected exactly one `{UNSUPPORTED_START}` / "
            f"`{UNSUPPORTED_END}` marker pair, found {starts} start and {ends} end markers"
        )
        return None
    start = text.index(UNSUPPORTED_START)
    end = text.index(UNSUPPORTED_END)
    if end < start:
        errors.append(f"{rel(path)}: capability markers are reversed (end before start)")
        return None
    return text[start + len(UNSUPPORTED_START):end]


def listed_keys(block: str) -> list[str]:
    keys: list[str] = []
    for line in block.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("<!--"):
            continue
        row = split_row(stripped)
        if row is not None:
            if is_separator(row) or clean_key(row[0]).lower() in SCOPE_HEADERS:
                continue
            candidate = row[0]
        elif stripped.startswith(("- ", "* ")):
            candidate = stripped[2:]
        else:
            continue
        label = normalize_markdown(candidate).strip()
        if not label or label.endswith(":"):
            continue
        key = label.split()[0].strip("[](){}.,;:")
        if key:
            keys.append(key)
    return keys


def check_scope(features: dict, text: str, path: Path, errors: list[str]) -> int:
    block = marked_block(text, path, errors)
    if block is None:
        return 0
    listed = set(listed_keys(block))
    unsupported = {
        key
        for key, feature in features.items()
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


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------
def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--backend", type=Path, default=BACKEND)
    parser.add_argument("--matrix", type=Path, default=MATRIX)
    parser.add_argument("--scope", type=Path, default=SCOPE)
    parser.add_argument(
        "--cargo-test-list",
        type=Path,
        help="authoritative `cargo test -- --list` output; disables the source pre-check",
    )
    args = parser.parse_args(argv)

    errors: list[str] = []
    try:
        manifest_text = args.manifest.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        print(f"error: cannot read {args.manifest}: {exc}", file=sys.stderr)
        return 1
    try:
        manifest = json.loads(manifest_text)
    except json.JSONDecodeError as exc:
        print(f"error: cannot parse {args.manifest}: {exc}", file=sys.stderr)
        return 1
    features = manifest.get("features") if isinstance(manifest, dict) else None
    if not isinstance(features, dict) or not features:
        print("error: manifest has no features object", file=sys.stderr)
        return 1
    overrides = manifest.get("route_overrides", {})
    if not isinstance(overrides, dict):
        overrides = {}

    entries = contract_test_entries(features, errors)
    entries += route_contract_test_entries(overrides, errors)
    if args.cargo_test_list is not None:
        names: set[str] = set()
        listing = read_text(args.cargo_test_list, errors)
        if listing is not None:
            names = cargo_test_names(listing)
            if not names:
                errors.append(
                    f"{rel(args.cargo_test_list)}: no `<name>: test` lines found; "
                    "expected `cargo test -- --list` output"
                )
        check_cargo_list(entries, names, errors)
        scanned = f"{len(names)} tests listed by cargo"
    else:
        files = rust_files(args.backend, errors)
        functions = test_functions(files, errors)
        check_source_scan(entries, functions, errors)
        scanned = f"{len(functions)} test functions scanned"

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
        f"contract tests OK: {len(entries)} named contract_test entries, "
        f"{scanned}; docs OK: {len(features)} features in the matrix, "
        f"{unsupported} unsupported features in scope"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
