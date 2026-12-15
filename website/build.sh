#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --locked -p website --profile web --target wasm32-unknown-unknown
wasm-bindgen --target web --out-name website --out-dir dist/ktfm ../target/wasm32-unknown-unknown/web/website.wasm
cp index.html OFL.txt dist/ktfm/
