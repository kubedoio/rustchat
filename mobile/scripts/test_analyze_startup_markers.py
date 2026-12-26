#!/usr/bin/env python3
"""Self-tests for the stdlib-only startup marker analyzer."""

import tempfile
import unittest
import uuid
from pathlib import Path

from analyze_startup_markers import analyze, nearest_rank_p95, parse_lines


def marker(kind: str, launch: int, ticks: int) -> str:
    launch_id = str(uuid.UUID(int=launch))
    return f"I/RustChatLite: {kind} launch_id={launch_id} monotonic_ns={ticks}\n"


class AnalyzerTests(unittest.TestCase):
    def write(self, root: Path, name: str, content: str) -> Path:
        path = root / name
        path.write_text(content, encoding="utf-8")
        return path

    def test_reversed_file_order_pairs_twenty_launches_and_computes_p95(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_half = "".join(marker("LITE_COLD_START_BEGIN", i, i * 1_000_000_000) for i in range(1, 21))
            second_half = "".join(marker("LITE_FIRST_INTERACTIVE", i, i * 1_000_000_000 + i * 1_000_000) for i in range(1, 21))
            pairs = analyze(
                [self.write(root, "interactive.log", second_half), self.write(root, "cold-start.log", first_half)],
                20,
            )
            self.assertEqual(len(pairs), 20)
            self.assertEqual([duration for _, duration in pairs], [i * 1_000_000 for i in range(1, 21)])
            self.assertEqual(nearest_rank_p95(duration for _, duration in pairs), 19_000_000)

    def test_log_prefixes_are_accepted_but_marker_payload_is_strict(self) -> None:
        event = parse_lines(
            ["2026-01-01 10:00:00.000 RustChatLite: LITE_COLD_START_BEGIN "
             "launch_id=123e4567-e89b-12d3-a456-426614174000 monotonic_ns=7\n"],
            Path("ios.log"),
        )[0]
        self.assertEqual(event.kind, "LITE_COLD_START_BEGIN")
        self.assertEqual(event.ticks, 7)

    def test_missing_marker_kinds_are_rejected(self) -> None:
        cases = (
            ("LITE_COLD_START_BEGIN", "LITE_FIRST_INTERACTIVE"),
            ("LITE_FIRST_INTERACTIVE", "LITE_COLD_START_BEGIN"),
        )
        for present, missing in cases:
            with tempfile.TemporaryDirectory() as directory, self.subTest(missing=missing):
                path = self.write(Path(directory), "one.log", marker(present, 1, 10))
                with self.assertRaisesRegex(ValueError, f"missing {missing}"):
                    analyze([path], 1)

    def test_duplicate_marker_is_rejected_even_across_files(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cold = marker("LITE_COLD_START_BEGIN", 1, 10)
            paths = [self.write(root, "a.log", cold), self.write(root, "b.log", cold)]
            with self.assertRaisesRegex(ValueError, "duplicate LITE_COLD_START_BEGIN"):
                analyze(paths, 1)

    def test_duplicate_interactive_marker_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            interactive = marker("LITE_FIRST_INTERACTIVE", 1, 20)
            paths = [
                self.write(root, "a.log", marker("LITE_COLD_START_BEGIN", 1, 10) + interactive),
                self.write(root, "b.log", interactive),
            ]
            with self.assertRaisesRegex(ValueError, "duplicate LITE_FIRST_INTERACTIVE"):
                analyze(paths, 1)

    def test_non_monotonic_timestamp_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            content = marker("LITE_COLD_START_BEGIN", 1, 20) + marker("LITE_FIRST_INTERACTIVE", 1, 19)
            with self.assertRaisesRegex(ValueError, "non-positive monotonic duration"):
                analyze([self.write(root, "bad.log", content)], 1)

    def test_wrong_sample_count_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            content = marker("LITE_COLD_START_BEGIN", 1, 10) + marker("LITE_FIRST_INTERACTIVE", 1, 20)
            with self.assertRaisesRegex(ValueError, "expected 20 complete launches, found 1"):
                analyze([self.write(root, "one.log", content)], 20)

    def test_malformed_payloads_are_not_silently_ignored(self) -> None:
        bad_lines = [
            "LITE_COLD_START_BEGIN launch_id=not-a-uuid monotonic_ns=1\n",
            "LITE_FIRST_INTERACTIVE launch_id=123e4567-e89b-12d3-a456-426614174000 monotonic_ns=-1\n",
            "LITE_COLD_START_BEGIN launch_id=123e4567-e89b-12d3-a456-426614174000\n",
            "LITE_COLD_START_BEGIN launch_id=123e4567-e89b-12d3-a456-426614174000 monotonic_ns=1 extra\n",
        ]
        for line in bad_lines:
            with self.subTest(line=line), self.assertRaisesRegex(ValueError, "malformed startup marker payload"):
                parse_lines([line], Path("bad.log"))

    def test_monotonic_ticks_must_fit_uint64(self) -> None:
        launch_id = str(uuid.UUID(int=1))
        maximum = (1 << 64) - 1
        accepted = parse_lines(
            [f"LITE_COLD_START_BEGIN launch_id={launch_id} monotonic_ns={maximum}\n"],
            Path("max.log"),
        )
        self.assertEqual(accepted[0].ticks, maximum)
        overflow = f"LITE_COLD_START_BEGIN launch_id={launch_id} monotonic_ns={maximum + 1}\n"
        with self.assertRaisesRegex(ValueError, "monotonic_ns exceeds UInt64 max"):
            parse_lines([overflow], Path("overflow.log"))

    def test_multiple_markers_on_one_line_are_rejected(self) -> None:
        line = marker("LITE_COLD_START_BEGIN", 1, 10).strip() + " " + marker("LITE_FIRST_INTERACTIVE", 1, 20)
        with self.assertRaisesRegex(ValueError, "one marker per log line"):
            parse_lines([line], Path("bad.log"))

    def test_p95_requires_non_empty_input(self) -> None:
        with self.assertRaisesRegex(ValueError, "at least one duration"):
            nearest_rank_p95([])


if __name__ == "__main__":
    unittest.main()
