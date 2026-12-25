#!/usr/bin/env bash
# Usage: mobile/scripts/generate-bindings.sh <out_dir>
set -euo pipefail
if [ "$#" -ne 1 ] || [ -z "$1" ]; then
    echo "usage: $0 <out_dir>" >&2
    exit 2
fi
OUT_DIR="$1"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
cargo build --locked -p rustchat-lite-ffi
cargo run --locked -q -p rustchat-lite-ffi --example generate_bindings -- "$OUT_DIR" >&2
(
    cd "$OUT_DIR"
    find . -type f \( -name '*.swift' -o -name '*.kt' \) -print0 | sort -z | xargs -0 sha256sum
)
