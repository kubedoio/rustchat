#!/usr/bin/env python3
"""Blank Rust comments and literals while preserving line/column structure.

Small stateful lexer shared by compat tooling (ADR-010 manifest checks). It is
not a full Rust parser: it understands line comments, **nested** block comments,
normal/raw/byte/C strings, byte chars, char literals and lifetimes. Blanked
spans are replaced character-for-character with spaces, keeping newlines and
offsets so callers can report accurate line numbers.

``'static`` and ``'a`` are lifetimes (code); ``'x'``, ``'\\n'`` and ``'\\u{1F600}'``
are char literals (blanked). No other syntax is interpreted.
"""
from __future__ import annotations

OPENERS = ("/*",)
CLOSERS = ("*/",)


def blank_noncode(text: str) -> str:
    """Return ``text`` with comments and string/char literals blanked out."""
    out = list(text)
    length = len(text)
    index = 0
    while index < length:
        char = text[index]
        if text.startswith("//", index):
            end = text.find("\n", index)
            end = length if end < 0 else end
            blank(out, index, end)
            index = end
        elif text.startswith("/*", index):
            index = blank_block_comment(text, out, index)
        elif char == '"':
            index = blank_string(text, out, index, 0)
        elif char == "'":
            consumed = blank_char(text, out, index, 0)
            if consumed <= index:
                index += 1  # a lifetime such as 'a, not a char literal
            else:
                index = consumed
        else:
            literal = prefixed_literal(text, index)
            if literal is None:
                index += 1
                continue
            kind, prefix = literal
            if kind == "raw":
                consumed = blank_raw(text, out, index, prefix)
            elif kind == "char":
                consumed = blank_char(text, out, index, prefix)
            else:
                consumed = blank_string(text, out, index, prefix)
            # Helpers return `index` when the candidate was not a literal
            # after all; never spin on the same character.
            index = consumed if consumed > index else index + 1
    return "".join(out)


def blank(out: list[str], start: int, end: int) -> None:
    """Replace a span with spaces, keeping CR/LF so line numbers are stable."""
    for position in range(start, min(end, len(out))):
        if out[position] not in "\r\n":
            out[position] = " "


def blank_block_comment(text: str, out: list[str], start: int) -> int:
    depth = 0
    index = start
    length = len(text)
    while index < length:
        if text.startswith("/*", index):
            depth += 1
            index += 2
        elif text.startswith("*/", index):
            depth -= 1
            index += 2
            if depth == 0:
                break
        else:
            index += 1
    blank(out, start, index)
    return index


def blank_string(text: str, out: list[str], start: int, prefix: int) -> int:
    """Blank a `"`-delimited string whose quote sits at `start + prefix`."""
    index = start + prefix + 1
    length = len(text)
    while index < length:
        char = text[index]
        if char == "\\":
            index += 2
        elif char == '"':
            blank(out, start, index + 1)
            return index + 1
        else:
            index += 1
    blank(out, start, length)
    return length


def blank_raw(text: str, out: list[str], start: int, prefix: int) -> int:
    """Blank a raw string such as `r#"..."#` or `br##"..."##`."""
    index = start + prefix  # first char after the leading `r`
    length = len(text)
    hashes = 0
    while index < length and text[index] == "#":
        hashes += 1
        index += 1
    if index >= length or text[index] != '"':
        return start  # not a raw string after all
    closing = '"' + "#" * hashes
    end = text.find(closing, index + 1)
    if end < 0:
        blank(out, start, length)
        return length
    end += len(closing)
    blank(out, start, end)
    return end


def blank_char(text: str, out: list[str], start: int, prefix: int) -> int:
    """Blank a char/byte-char literal; leave lifetimes such as `'a` as code."""
    quote = start + prefix
    index = quote + 1
    length = len(text)
    if index >= length or text[index] == "\n":
        return start
    if text[index] == "\\":
        index += 1
        if index >= length:
            return start
        if text[index] == "u" and index + 1 < length and text[index + 1] == "{":
            close = text.find("}", index + 2)
            if close < 0:
                return start
            index = close + 1
        elif text[index] == "x":
            index += 3
        else:
            index += 1
        if index < length and text[index] == "'":
            blank(out, start, index + 1)
            return index + 1
        return start
    if text[index] != "'" and index + 1 < length and text[index + 1] == "'":
        blank(out, start, index + 2)
        return index + 2
    return start


def prefixed_literal(text: str, index: int) -> tuple[str, int] | None:
    """Classify a string/char literal at `index`, including b/c/r prefixes."""
    if index > 0 and (text[index - 1].isalnum() or text[index - 1] == "_"):
        return None  # part of an identifier, not a prefix
    if text[index] in "bc":
        if text.startswith("br", index) or text.startswith("cr", index):
            return ("raw", 2) if raw_quote_at(text, index + 2) else None
        if text.startswith('b"', index) or text.startswith('c"', index):
            return "string", 1
        if text.startswith("b'", index):
            return "char", 1
        return None
    if text[index] == "r" and raw_quote_at(text, index + 1):
        return "raw", 1
    return None


def raw_quote_at(text: str, index: int) -> bool:
    """True when `index` is a `#*"` raw-string opener."""
    while index < len(text) and text[index] == "#":
        index += 1
    return index < len(text) and text[index] == '"'
