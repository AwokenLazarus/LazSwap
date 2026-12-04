#!/usr/bin/env bash
# Puts the swap code beside the page: site/app gets the modules and the wasm build from web/.
# Then prints the SHA-256 of every file a browser will load, to publish with a release.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f web/lazswap.wasm ] || { echo "build web/lazswap.wasm first (scripts/build-wasm.sh)" >&2; exit 1; }
cp web/lazswap.mjs web/chain.mjs web/flow.mjs web/qrcode.mjs web/lazswap.wasm site/app/
(cd site && find index.html app -type f | sort | xargs sha256sum | tee app-hashes.txt)
