#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
wasm-pack build crates/dx-wasm --target web --out-dir ../../web/pkg --release
echo "Build complete. Run: python3 -m http.server 8080 --directory web"
