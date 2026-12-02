#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/bin:$PATH"

trunk build --release

# Pre-compress WASM, JS, and HTML for instant Brotli / Gzip delivery
for f in dist/*.wasm dist/*.js dist/*.html; do
  [[ -f "$f" ]] || continue
  brotli -f -q 6 -o "$f.br" "$f"
  gzip -f -9 -c "$f" > "$f.gz"
done

ls -lh dist/*.wasm dist/*.wasm.br dist/*.wasm.gz
