#!/usr/bin/env bash
# Builds the browser viewer (ADR 0203) into apps/desktop/dist-web: the guest
# core as WebAssembly, then the page around it. Needs clang and llvm-ar, which
# `ring` compiles its C with, and the wasm32-unknown-unknown target.
set -euo pipefail
cd "$(dirname "$0")/.."

export CC_wasm32_unknown_unknown=clang AR_wasm32_unknown_unknown=llvm-ar
export RUSTFLAGS="${RUSTFLAGS:-} --cfg getrandom_backend=\"wasm_js\""
target="${CARGO_TARGET_DIR:-target}"

# Not `--locked`: a release raises the version in Cargo.toml and leaves the
# workspace's own entries in Cargo.lock behind.
cargo build -p lumepeer-web-guest --target wasm32-unknown-unknown --profile web

# The tool reads only modules of its own version, so it follows Cargo.lock.
version="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')"
if [ "$(wasm-bindgen --version 2>/dev/null)" != "wasm-bindgen ${version}" ]; then
  # For this machine, so without the flags above.
  RUSTFLAGS='' cargo install wasm-bindgen-cli --version "${version}" --locked
fi
wasm-bindgen --target web --no-typescript --out-dir apps/desktop/web-guest \
  "${target}/wasm32-unknown-unknown/web/lumepeer_web_guest.wasm"

cd apps/desktop
npm install
npm run build:web

module="$(echo dist-web/assets/*.wasm)"
size="the wasm module: $(stat -c %s "${module}") bytes, $(gzip -9 -c "${module}" | wc -c) in gzip"
echo "${size}"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "${size}" >> "${GITHUB_STEP_SUMMARY}"
fi
