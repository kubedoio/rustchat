"""Tests for tools/mm-compat/rust_scan.py (lexer used by compat checks)."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "rust_scan.py"
SPEC = importlib.util.spec_from_file_location("rust_scan", SCRIPT)
rust_scan = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(rust_scan)

blank = rust_scan.blank_noncode


class RustScanTest(unittest.TestCase):
    def assert_preserves_shape(self, text: str) -> str:
        result = blank(text)
        self.assertEqual(len(result), len(text))
        self.assertEqual(result.count("\n"), text.count("\n"))
        return result

    def test_nested_block_comment_is_fully_blanked(self) -> None:
        text = '/* outer /* inner */ #[test] fn fake() {} */\nfn real() {}'
        result = self.assert_preserves_shape(text)
        self.assertNotIn("fn fake", result)
        self.assertNotIn("#[test]", result)
        self.assertIn("fn real", result)

    def test_line_comment_is_blanked(self) -> None:
        result = self.assert_preserves_shape("// #[test] fn fake() {}\nfn real() {}")
        self.assertNotIn("fake", result)
        self.assertIn("fn real", result)

    def test_normal_string_with_escapes_is_blanked(self) -> None:
        text = 'let s = "a \\" #[test] fn fake() {}"; fn real() {}'
        result = self.assert_preserves_shape(text)
        self.assertNotIn("fake", result)
        self.assertIn("fn real", result)

    def test_raw_strings_with_hashes_are_blanked(self) -> None:
        for text in (
            'const A: &str = r#"#[test] fn fake() {}"#; fn real() {}',
            'const A: &str = r##"nested "# still raw"##; fn real() {}',
        ):
            result = self.assert_preserves_shape(text)
            self.assertNotIn("fake", result)
            self.assertNotIn("still raw", result)
            self.assertIn("fn real", result)

    def test_byte_and_c_strings_are_blanked(self) -> None:
        text = (
            'let a = b"#[test] fn fake() {}";'
            'let b = c"#[test]";'
            'let r = br##"#[test]"##;'
            'fn real() {}'
        )
        result = self.assert_preserves_shape(text)
        self.assertNotIn("#[test]", result)
        self.assertIn("fn real", result)

    def test_byte_char_is_blanked(self) -> None:
        result = self.assert_preserves_shape("let b = b'x'; fn real() {}")
        self.assertNotIn("b'x'", result)
        self.assertIn("fn real", result)

    def test_char_literals_are_blanked(self) -> None:
        text = (
            "let a = 'x'; let b = '\\n'; let c = '\\'';"
            " let d = '\\\\'; let e = '\\u{1F600}'; fn real() {}"
        )
        result = self.assert_preserves_shape(text)
        for literal in ("'x'", "'\\n'", "'\\''", "'\\\\'", "'\\u{1F600}'"):
            self.assertNotIn(literal, result)
        self.assertIn("fn real", result)

    def test_lifetimes_are_preserved(self) -> None:
        text = "fn f<'a, 'b>(x: &'a str, y: &'b str) -> &'static str { x }"
        self.assertEqual(blank(text), text)

    def test_lifetime_before_quote_is_not_overconsumed(self) -> None:
        text = "fn f<'a>(x: &'a str) -> &'a str { \"'a\" }"
        result = self.assert_preserves_shape(text)
        self.assertIn("fn f<'a>", result)
        self.assertIn("&'a str", result)

    def test_raw_identifier_is_not_a_raw_string(self) -> None:
        text = "let r#type = 1; fn real() {}"
        self.assertEqual(blank(text), text)

    def test_line_numbers_and_offsets_are_preserved(self) -> None:
        text = "/* one\ntwo */\nfn real() {}\n"
        result = self.assert_preserves_shape(text)
        self.assertEqual(result.splitlines()[2], "fn real() {}")


if __name__ == "__main__":
    unittest.main()
