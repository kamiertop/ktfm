#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --locked -p ktfm-web --profile web --target wasm32-unknown-unknown
wasm-bindgen --target web --out-name ktfm-web --out-dir dist/ktfm ../target/wasm32-unknown-unknown/web/ktfm_web.wasm
cp index.html OFL.txt dist/ktfm/
