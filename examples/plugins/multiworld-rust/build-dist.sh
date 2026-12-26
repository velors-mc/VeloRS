#!/usr/bin/env bash
# Build the single-file MultiWorld plugin (wasm + Linux + Windows)
# and refresh dist/ (base64 in repo, hashes of decoded files).
#
#   ./build-dist.sh            # both platforms
#   ./build-dist.sh linux      # only multiworld.so
#   ./build-dist.sh windows    # only multiworld.dll
#   ./build-dist.sh wasm       # only multiworld.wasm
#
# CI equivalent: ubuntu runner `cargo build --release`,
# windows runner (or cross) `cargo build --release
# --target x86_64-pc-windows-gnu`, rename outputs to
# multiworld.so / multiworld.dll. The download served to
# users is that single file, never a zip.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p dist
what="${1:-all}"

if [ "$what" = "all" ] || [ "$what" = "linux" ]; then
  cargo build --release
  cp target/release/libmultiworld.so dist/multiworld.so
  base64 -w 76 dist/multiworld.so > dist/multiworld.so.b64
fi

if [ "$what" = "all" ] || [ "$what" = "windows" ]; then
  cargo build --release --target x86_64-pc-windows-gnu
  cp target/x86_64-pc-windows-gnu/release/multiworld.dll \
     dist/multiworld.dll
  base64 -w 76 dist/multiworld.dll > dist/multiworld.dll.b64
fi

if [ "$what" = "all" ] || [ "$what" = "wasm" ]; then
  RUSTFLAGS="-C panic=abort ${RUSTFLAGS:-}" \
    cargo build --release --target wasm32-unknown-unknown
  cp target/wasm32-unknown-unknown/release/multiworld.wasm \
     dist/multiworld.wasm
  base64 -w 76 dist/multiworld.wasm > dist/multiworld.wasm.b64
fi

# Hashes are of the decoded single files users install.
(cd dist && sha256sum multiworld.wasm multiworld.so \
  multiworld.dll > SHA256SUMS.txt 2>/dev/null || true)
ls -la dist/
cat dist/SHA256SUMS.txt 2>/dev/null || true
