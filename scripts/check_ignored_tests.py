#!/usr/bin/env python3
"""Fail when an ignored Rust test is not explicitly allowlisted.

Scans ``backend/src/**/*.rs`` and ``backend/tests/**/*.rs`` using the shared
``tools/mm-compat/rust_scan.py`` lexer, which blanks comments and all Rust
string/char literal forms (including nested block comments, raw strings and
byte/C strings) before attributes are matched.

Every outer ``#[ignore]``/``#[cfg_attr(..., ignore)]`` must be associated with
a function and covered by an allowlist entry. Raw spellings such as
``#[r#ignore]`` are treated the same. Inner attributes (``#![ignore]`` and
``#![cfg_attr(..., ignore)]``) cannot be expressed by this file/test allowlist,
so they fail closed with an explicit error. Use this format::

    path|module::test_name|reason

or ``path|test_name|reason`` for a top-level function. Nested modules keep
their full path (``outer::inner::test_name``); two functions with the same name
in different modules therefore get different keys. A key that resolves to more
than one function is an explicit ambiguity error rather than being conflated.

The allowlist can be replaced for self-tests by setting
``IGNORED_TESTS_ALLOWLIST_FILE`` to a file in the same format. Blank lines and
``#`` comments are ignored in that file.
"""
from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
TOOLS_DIR = REPO_ROOT / "tools" / "mm-compat"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from rust_scan import blank_noncode  # noqa: E402

DEFAULT_ALLOWLIST = """\
backend/tests/test_api_key_auth.rs|test_api_key_auth_performance_with_entities|Performance benchmark: creates 100 entities; run manually from backend/ with `cargo test --test test_api_key_auth test_api_key_auth_performance_with_entities -- --ignored`
"""

FN = re.compile(
    r"\bfn\s+(?:r#)?([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>{;]*>)?\s*\("
)
MOD = re.compile(r"\bmod\s+(?:r#)?([A-Za-z_][A-Za-z0-9_]*)\s*\{")
QUALIFIER = re.compile(
    r"(?:async|const|unsafe|default|extern|pub\s*\([^)]*\)|pub)\s*$"
)
IGNORE_NAME = r"(?:r#)?ignore\b"
CFG_ATTR_NAME = r"(?:r#)?cfg_attr\b"
DIRECT_IGNORE = re.compile(rf"#\[\s*{IGNORE_NAME}")
CFG_ATTR_IGNORE = re.compile(rf"#\[\s*{CFG_ATTR_NAME}.*\b{IGNORE_NAME}", re.S)
INNER_DIRECT_IGNORE = re.compile(rf"#!\[\s*{IGNORE_NAME}")
INNER_CFG_ATTR_IGNORE = re.compile(
    rf"#!\[\s*{CFG_ATTR_NAME}.*\b{IGNORE_NAME}", re.S
)


def trim(value: str) -> str:
    return value.strip()


def attribute_spans(
    code: str, opener: str
) -> list[tuple[int, int, str]]:
    """Return ``(start, end, text)`` for every ``opener`` attribute."""
    spans: list[tuple[int, int, str]] = []
    index = 0
    length = len(code)
    offset = opener.index("[")
    while index < length:
        if not code.startswith(opener, index):
            index += 1
            continue
        depth = 0
        cursor = index + offset
        while cursor < length:
            char = code[cursor]
            if char == "[":
                depth += 1
            elif char == "]":
                depth -= 1
                if depth == 0:
                    spans.append((index, cursor + 1, code[index : cursor + 1]))
                    index = cursor + 1
                    break
            cursor += 1
        else:
            # Fail closed on an unterminated attribute instead of silently
            # ignoring it.
            spans.append((index, length, code[index:]))
            break
    return spans


def skip_qualifiers(code: str, position: int) -> int:
    """Move ``position`` back over fn qualifiers such as ``pub async``."""
    while True:
        index = position
        while index > 0 and code[index - 1].isspace():
            index -= 1
        head = code[:index]
        match = QUALIFIER.search(head)
        if not match:
            return position
        if match.start() > 0 and (
            head[match.start() - 1].isalnum() or head[match.start() - 1] == "_"
        ):
            return position
        position = match.start()


def attributes_before(
    code: str,
    position: int,
    by_end: dict[int, tuple[int, int, str]],
) -> list[tuple[int, int, str]]:
    """Return the contiguous attribute stack directly before ``position``."""
    found: list[tuple[int, int, str]] = []
    end = skip_qualifiers(code, position)
    while True:
        index = end - 1
        while index >= 0 and code[index].isspace():
            index -= 1
        if index < 0:
            break
        span = by_end.get(index + 1)
        if span is None:
            break
        found.append(span)
        end = span[0]
    found.reverse()
    return found


def is_ignore_attribute(text: str) -> bool:
    """True for outer ``#[ignore]`` and ``cfg_attr(..., ignore)``."""
    return bool(DIRECT_IGNORE.search(text) or CFG_ATTR_IGNORE.search(text))


def is_inner_ignore_attribute(text: str) -> bool:
    """True for inner ``#![ignore]`` and ``#![cfg_attr(..., ignore)]``."""
    return bool(
        INNER_DIRECT_IGNORE.search(text) or INNER_CFG_ATTR_IGNORE.search(text)
    )


def module_ranges(code: str) -> list[tuple[int, int, str]]:
    """Return ``(open_brace, close_brace, name)`` for inline ``mod`` blocks."""
    ranges: list[tuple[int, int, str]] = []
    for match in MOD.finditer(code):
        brace = code.find("{", match.start(), match.end())
        if brace < 0:
            continue
        depth = 0
        index = brace
        while index < len(code):
            char = code[index]
            if char == "{":
                depth += 1
            elif char == "}":
                depth -= 1
                if depth == 0:
                    ranges.append((brace, index, match.group(1)))
                    break
            index += 1
        else:
            # An unterminated module still gives its inner functions a
            # qualified key; the compiler will reject the file separately.
            ranges.append((brace, len(code), match.group(1)))
    return ranges


def module_path(position: int, ranges: list[tuple[int, int, str]]) -> list[str]:
    enclosing = [item for item in ranges if item[0] < position < item[1]]
    enclosing.sort(key=lambda item: item[0])
    return [item[2] for item in enclosing]


def qualified_name(
    name: str, position: int, ranges: list[tuple[int, int, str]]
) -> str:
    path = module_path(position, ranges)
    return "::".join([*path, name])


def line_number(code: str, position: int) -> int:
    return code.count("\n", 0, position) + 1


def scan_file(path: Path, rel: str) -> tuple[list[str], list[str], int]:
    """Return ``(keys, errors, count)`` for one Rust file."""
    errors: list[str] = []
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [f"cannot read {rel}: {exc}"], 0

    code = blank_noncode(text)
    spans = attribute_spans(code, "#[")
    inner_spans = attribute_spans(code, "#![")
    by_end = {span[1]: span for span in spans}
    ranges = module_ranges(code)

    keys: list[str] = []
    key_lines: dict[str, list[int]] = {}
    used_spans: set[int] = set()

    for match in FN.finditer(code):
        attributes = attributes_before(code, match.start(), by_end)
        used_spans.update(span[0] for span in attributes)
        if not any(is_ignore_attribute(span[2]) for span in attributes):
            continue
        key = qualified_name(match.group(1), match.start(), ranges)
        keys.append(key)
        key_lines.setdefault(key, []).append(line_number(code, match.start()))

    for key, lines in sorted(key_lines.items()):
        if len(lines) > 1:
            rendered = ", ".join(str(line) for line in lines)
            errors.append(
                f"ambiguous ignored test key in {rel}: {key} resolves to "
                f"multiple functions (lines {rendered})"
            )

    for span in spans:
        if is_ignore_attribute(span[2]) and span[0] not in used_spans:
            errors.append(
                "cannot associate ignored attribute with a function: "
                f"{rel}:{line_number(code, span[0])}"
            )

    for span in inner_spans:
        if is_inner_ignore_attribute(span[2]):
            errors.append(
                "inner ignore attribute is not allowlisted; use an outer "
                "attribute or remove it: "
                f"{rel}:{line_number(code, span[0])}"
            )

    return keys, errors, len(keys)


def parse_allowlist(
    text: str,
) -> tuple[list[tuple[str, str, str]], list[str]]:
    entries: list[tuple[str, str, str]] = []
    errors: list[str] = []
    seen: set[tuple[str, str]] = set()
    for number, raw in enumerate(text.splitlines(), start=1):
        line = trim(raw)
        if not line or line.startswith("#"):
            continue
        parts = line.split("|", 2)
        if len(parts) < 3:
            errors.append(
                "malformed allowlist entry (expected file|test|reason) "
                f"at line {number}: {line}"
            )
            continue
        path, name, reason = (trim(part) for part in parts)
        path = path.removeprefix("./")
        if not path or not name:
            errors.append(
                f"malformed allowlist entry (expected file|test|reason) "
                f"at line {number}: {line}"
            )
            continue
        if (path, name) in seen:
            errors.append(f"duplicate allowlist entry: {path}::{name}")
            continue
        seen.add((path, name))
        if not reason:
            errors.append(f"allowlist entry has an empty reason: {path}::{name}")
        entries.append((path, name, reason))
    return entries, errors


def rust_files(root: Path) -> list[Path]:
    files: list[Path] = []
    for base in (root / "backend" / "src", root / "backend" / "tests"):
        if base.is_dir():
            files.extend(base.rglob("*.rs"))
    return sorted(set(files))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "repo_root",
        nargs="?",
        type=Path,
        help="repository root to scan (default: the repository containing this script)",
    )
    args = parser.parse_args(argv)

    root = (args.repo_root or REPO_ROOT).resolve()
    if not root.is_dir():
        print(f"FAIL: repository root does not exist: {root}", file=sys.stderr)
        return 1

    override = os.environ.get("IGNORED_TESTS_ALLOWLIST_FILE")
    if override:
        allowlist_path = Path(override)
        if not allowlist_path.is_file():
            print(
                f"FAIL: allowlist file does not exist: {allowlist_path}",
                file=sys.stderr,
            )
            return 1
        try:
            allowlist_text = allowlist_path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as exc:
            print(
                f"FAIL: cannot read allowlist {allowlist_path}: {exc}",
                file=sys.stderr,
            )
            return 1
    else:
        allowlist_text = DEFAULT_ALLOWLIST

    errors: list[str] = []
    discovered: set[tuple[str, str]] = set()
    discovered_count = 0

    for path in rust_files(root):
        rel = path.relative_to(root).as_posix()
        keys, file_errors, file_count = scan_file(path, rel)
        errors.extend(file_errors)
        discovered_count += file_count
        for key in keys:
            discovered.add((rel, key))

    entries, allowlist_errors = parse_allowlist(allowlist_text)
    errors.extend(allowlist_errors)
    allowed = {(path, name) for path, name, _reason in entries}

    for rel, key in sorted(discovered):
        if (rel, key) not in allowed:
            errors.append(f"ignored test is not allowlisted: {rel}::{key}")

    for path, name, _reason in entries:
        if (path, name) not in discovered:
            errors.append(
                "stale allowlist entry (no matching ignored test): "
                f"{path}::{name}"
            )

    if errors:
        for message in sorted(set(errors)):
            print(f"FAIL: {message}", file=sys.stderr)
        return 1

    if discovered_count:
        print(f"ok: all {discovered_count} ignored test(s) are allowlisted")
    else:
        print("ok: no ignored tests in backend/src or backend/tests")
    print(
        f"ok: ignored-test allowlist is consistent "
        f"({len(entries)} allowlist entry/entries)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
