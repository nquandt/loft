#!/bin/sh
# Builds web/www/pkg. TOOLS must hold wasi-sdk, wasm-bindgen 0.2.131 and binaryen (see README).
set -eu
cd "$(dirname "$0")"
: "${TOOLS:?set TOOLS to the folder with the wasm tools}"
sdk=$(echo "$TOOLS"/wasi-sdk-*)
# ring has C code, and Apple's clang cannot make wasm.
export CC_wasm32_unknown_unknown="$sdk/bin/clang"
export AR_wasm32_unknown_unknown="$sdk/bin/llvm-ar"
export CFLAGS_wasm32_unknown_unknown="--target=wasm32-unknown-unknown"
export RUSTFLAGS='--cfg getrandom_backend="wasm_js"'
cargo build --profile wasm -p web --target wasm32-unknown-unknown
raw=target/wasm32-unknown-unknown/wasm/web.wasm
"$TOOLS"/wasm-bindgen-*/wasm-bindgen --target web --no-typescript --out-dir web/www/pkg "$raw"
"$TOOLS"/binaryen-*/bin/wasm-opt -Os --enable-bulk-memory --enable-nontrapping-float-to-int \
  --enable-sign-ext --enable-mutable-globals --enable-reference-types --enable-multivalue \
  web/www/pkg/web_bg.wasm -o web/www/pkg/web_bg.wasm
ls -l web/www/pkg/web_bg.wasm
gzip -9 -c web/www/pkg/web_bg.wasm | wc -c
