#!/bin/sh
# Build hello-wasm into ONE file: ./hello.wasm
# Install: copy hello.wasm into the server's plugins/ folder.
set -eu
cd "$(dirname "$0")"
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/hello_wasm.wasm hello.wasm
ls -l hello.wasm
echo "install: cp hello.wasm <server>/plugins/  (then restart or /plugins reload)"
