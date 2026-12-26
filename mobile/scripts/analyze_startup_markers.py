#!/usr/bin/env python3
"""Pair UUID/monotonic startup markers; reject bad pairs and report nearest-rank p95.
Android (second terminal): `adb logcat -c; adb logcat -v brief -s RustChatLite:I > android.log`.
iPhone: `sudo log collect --device-udid "$UDID" --last 1h --output ios.logarchive`.
Export: `log show --archive ios.logarchive --style compact --info --predicate 'process == "RustChatLite" and eventMessage CONTAINS "LITE_"' > ios.log`.
"""

import argparse
import math
import re
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

MARKER = re.compile(
    r"(?P<marker>LITE_COLD_START_BEGIN|LITE_FIRST_INTERACTIVE)"
    r"\s+launch_id=(?P<launch_id>[0-9a-fA-F-]+)"
    r"\s+uptime_s=(?P<uptime_s>[0-9]+(?:\.[0-9]+)?)"
)


def load_durations(paths: list[Path], expected_launches: int) -> list[tuple[str, float]]:
    events: dict[str, dict[str, list[float]]] = defaultdict(lambda: defaultdict(list))
    for path in paths:
        for line_number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            match = MARKER.search(line)
            if match:
                events[match["launch_id"]][match["marker"]].append(float(match["uptime_s"]))

    durations: list[tuple[str, float]] = []
    for launch_id, markers in events.items():
        cold = markers.get("LITE_COLD_START_BEGIN", [])
        first = markers.get("LITE_FIRST_INTERACTIVE", [])
        if len(cold) != 1 or len(first) != 1:
            raise ValueError(
                f"launch {launch_id} must have exactly one marker of each kind; "
                f"found cold={len(cold)} first={len(first)}"
            )
        duration = first[0] - cold[0]
        if duration <= 0:
            raise ValueError(f"launch {launch_id} has non-positive duration {duration:.9f}s")
        durations.append((launch_id, duration))

    if len(durations) != expected_launches:
        raise ValueError(f"expected {expected_launches} complete launches, found {len(durations)}")
    return sorted(durations, key=lambda item: item[1])


def nearest_rank_p95(durations: list[float]) -> float:
    return sorted(durations)[math.ceil(0.95 * len(durations)) - 1]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="*", type=Path, help="raw Android or iOS marker logs")
    parser.add_argument("--expected-launches", type=int, default=20)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        with tempfile.TemporaryDirectory() as temp_dir:
            sample = Path(temp_dir) / "markers.log"
            sample.write_text("".join(
                f"LITE_COLD_START_BEGIN launch_id={i:02x} uptime_s={i * 2:.9f}\n"
                f"LITE_FIRST_INTERACTIVE launch_id={i:02x} uptime_s={i * 2 + i / 100:.9f}\n"
                for i in range(1, 21)), encoding="utf-8")
            durations = [duration for _, duration in load_durations([sample], 20)]
            if len(durations) != 20 or abs(nearest_rank_p95(durations) - 0.19) >= 1e-8:
                return 1
            sample.write_text(sample.read_text(encoding="utf-8") +
                              "LITE_FIRST_INTERACTIVE launch_id=01 uptime_s=2.010000000\n",
                              encoding="utf-8")
            try:
                load_durations([sample], 20)
            except ValueError:
                pass
            else:
                return 1
        print("startup marker analyzer self-test passed")
        return 0

    if not args.logs:
        parser.error("provide one or more raw marker logs")
    try:
        durations = load_durations(args.logs, args.expected_launches)
    except (OSError, UnicodeError, ValueError) as error:
        print(f"startup marker analysis failed: {error}", file=sys.stderr)
        return 2

    for launch_id, seconds in durations:
        print(f"{launch_id} {seconds:.9f}s")
    print(f"p95_nearest_rank={nearest_rank_p95([seconds for _, seconds in durations]):.9f}s")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
