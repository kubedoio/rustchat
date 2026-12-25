#!/usr/bin/env bash
# Usage: mobile/scripts/generate-bindings.sh <out_dir>
set -euo pipefail
if [ "$#" -ne 1 ] || [ -z "$1" ]; then
    echo "usage: $0 <out_dir>" >&2
    exit 2
fi
case "$1" in
    /*) OUT_DIR="$1" ;;
    *) OUT_DIR="$PWD/$1" ;;
esac
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --locked -p rustchat-lite-ffi
cargo run --locked -q -p rustchat-lite-ffi --example generate_bindings -- "$OUT_DIR" >&2
(
    find "$OUT_DIR" -type f \( -name '*.swift' -o -name '*.kt' \) | LC_ALL=C sort | while IFS= read -r file; do
        shasum -a 256 "$file"
    done
)
