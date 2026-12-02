#!/usr/bin/env bash
# Builds web/lazswap.wasm from taker/. Needs clang and the wasm32-unknown-unknown Rust target
# (the bitcoin crate carries C code).
set -euo pipefail
cd "$(dirname "$0")/../taker"
cargo build --locked --lib --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/lazswap_taker.wasm ../web/lazswap.wasm
ls -l ../web/lazswap.wasm
