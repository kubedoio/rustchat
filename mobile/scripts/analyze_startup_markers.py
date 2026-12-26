#!/usr/bin/env python3
"""Validate Lite startup marker logs and report per-launch duration and p95.

Each marker line must contain one payload of the form
`LITE_* launch_id=<lowercase UUID> monotonic_ns=<decimal integer>`. Logcat and
Apple unified-log prefixes are allowed. Analyze one device/platform run at a
time; monotonic clocks from different devices cannot be compared. Android ends
at render-pipeline submission, while iOS uses the last displayed frame time;
report each platform's p95 separately and do not compare the values directly.
"""

import argparse
import math
import re
import subprocess
import sys
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

COLD = "LITE_COLD_START_BEGIN"
INTERACTIVE = "LITE_FIRST_INTERACTIVE"
KINDS = (COLD, INTERACTIVE)
MAX_U64 = (1 << 64) - 1
MARKER_TOKEN = re.compile(r"\b(?:LITE_COLD_START_BEGIN|LITE_FIRST_INTERACTIVE)\b")
PAYLOAD = re.compile(
    r"\A(?P<kind>LITE_COLD_START_BEGIN|LITE_FIRST_INTERACTIVE)"
    r"\s+launch_id=(?P<launch_id>[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-"
    r"[0-9a-f]{4}-[0-9a-f]{12})\s+monotonic_ns=(?P<ticks>[0-9]+)\s*\Z"
)


@dataclass(frozen=True)
class Event:
    kind: str
    launch_id: str
    ticks: int
    source: Path
    line: int


def positive_int(value: str) -> int:
    try:
        number = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("must be a positive integer") from error
    if number <= 0:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return number


def parse_lines(lines: Iterable[str], source: Path) -> list[Event]:
    events: list[Event] = []
    for line_number, line in enumerate(lines, 1):
        matches = list(MARKER_TOKEN.finditer(line))
        if not matches:
            continue
        if len(matches) != 1:
            raise ValueError(f"{source}:{line_number}: expected one marker per log line")
        payload = line[matches[0].start():].rstrip("\r\n")
        match = PAYLOAD.fullmatch(payload)
        if match is None:
            raise ValueError(f"{source}:{line_number}: malformed startup marker payload")
        launch_id = match["launch_id"]
        if str(uuid.UUID(launch_id)) != launch_id:
            raise ValueError(f"{source}:{line_number}: launch_id is not a canonical UUID")
        ticks = int(match["ticks"])
        if ticks > MAX_U64:
            raise ValueError(f"{source}:{line_number}: monotonic_ns exceeds UInt64 max ({MAX_U64})")
        events.append(Event(match["kind"], launch_id, ticks, source, line_number))
    return events


def analyze(paths: Iterable[Path], expected_launches: int) -> list[tuple[str, int]]:
    if expected_launches <= 0:
        raise ValueError("expected launch count must be positive")

    launches: dict[str, dict[str, Event]] = {}
    for path in paths:
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeError) as error:
            raise ValueError(f"cannot read {path}: {error}") from error
        for event in parse_lines(lines, path):
            kind, launch_id = event.kind, event.launch_id
            markers = launches.setdefault(launch_id, {})
            if kind in markers:
                previous = markers[kind]
                raise ValueError(
                    f"launch {launch_id} has duplicate {kind} markers at "
                    f"{previous.source}:{previous.line} and {event.source}:{event.line}"
                )
            markers[kind] = event

    durations: list[tuple[str, int]] = []
    for launch_id, markers in launches.items():
        missing = [kind for kind in KINDS if kind not in markers]
        if missing:
            raise ValueError(f"launch {launch_id} is missing {', '.join(missing)}")
        elapsed = markers[INTERACTIVE].ticks - markers[COLD].ticks
        if elapsed <= 0:
            raise ValueError(f"launch {launch_id} has non-positive monotonic duration")
        durations.append((launch_id, elapsed))

    if len(durations) != expected_launches:
        raise ValueError(f"expected {expected_launches} complete launches, found {len(durations)}")
    return durations


def nearest_rank_p95(values: Iterable[int]) -> int:
    ordered = sorted(values)
    if not ordered:
        raise ValueError("p95 requires at least one duration")
    return ordered[math.ceil(0.95 * len(ordered)) - 1]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="*", type=Path, help="raw marker log files from one device")
    parser.add_argument("--expected-launches", type=positive_int, default=20)
    parser.add_argument("--self-test", action="store_true", help="run the analyzer's unit tests")
    args = parser.parse_args(argv)
    if args.self_test:
        test_file = Path(__file__).resolve().with_name("test_analyze_startup_markers.py")
        return subprocess.run([sys.executable, str(test_file), "-v"], check=False).returncode
    if not args.logs:
        parser.error("provide one or more raw marker log files, or use --self-test")
    try:
        durations = analyze(args.logs, args.expected_launches)
    except ValueError as error:
        print(f"startup marker analysis failed: {error}", file=sys.stderr)
        return 2

    for launch_id, ticks in durations:
        print(f"{launch_id} duration_ms={ticks / 1_000_000:.6f}")
    print(f"p95_nearest_rank_ms={nearest_rank_p95(ticks for _, ticks in durations) / 1_000_000:.6f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
