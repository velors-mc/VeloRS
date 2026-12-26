#!/bin/sh
# Build a Rust plugin crate into ONE .wasm file for plugins/.
#
#   scripts/build-wasm-plugin.sh <plugin-crate-dir> [output.wasm]
#
# The crate uses velors-plugin-sdk + export_plugin!(T,
# descriptor = "...") exactly like a native plugin; only the
# target changes. The descriptor (manifest + default config +
# default files) is embedded in the module, so the output file
# alone dropped into plugins/ is the whole plugin — the server
# creates plugins/<id>/ (config.toml + data/) on first load.
set -eu
DIR="${1:?usage: build-wasm-plugin.sh <plugin-crate-dir> [output.wasm]}"
cd "$DIR"
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
# panic=abort: a guest panic must trap the handler, never
# unwind into the host (native builds keep panic="unwind" so
# the SDK can catch at the C ABI boundary).
RUSTFLAGS="-C panic=abort ${RUSTFLAGS:-}" \
  cargo build --release --target wasm32-unknown-unknown
# cdylib artifact name: lib name with '-' -> '_', .wasm suffix.
WASM="$(ls -t target/wasm32-unknown-unknown/release/*.wasm | head -1)"
OUT="${2:-$(basename "$WASM")}"
cp "$WASM" "$OUT"
ls -l "$OUT"
echo "install: cp $OUT <server>/plugins/  (then restart or /plugins reload)"
