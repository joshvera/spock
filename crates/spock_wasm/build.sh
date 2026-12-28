#!/bin/sh
# Builds spock's wasm module and its JavaScript bindings into crates/spock_wasm/pkg (RFD0011).
# Needs the wasm32-unknown-unknown target and the wasm-bindgen CLI at the version Cargo.lock
# has: `rustup target add wasm32-unknown-unknown` and
# `cargo install wasm-bindgen-cli --version <it> --locked`.
set -eu
cd "$(dirname "$0")/../.."
want=$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')
have=$(wasm-bindgen --version 2>/dev/null | cut -d' ' -f2 || true)
if [ "$have" != "$want" ]; then
  echo "build.sh: wasm-bindgen ${have:-is missing}, and Cargo.lock wants $want:" >&2
  echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
  exit 1
fi
cargo gc build -p spock_wasm --target wasm32-unknown-unknown --profile wasm-release
# The reset function lets js/spock.js replace an instance a call didn't return from.
wasm-bindgen --target web --experimental-reset-state-function --out-dir crates/spock_wasm/pkg \
  target/wasm32-unknown-unknown/wasm-release/spock_wasm.wasm
cp crates/spock_wasm/js/spock.js crates/spock_wasm/js/spock.d.ts crates/spock_wasm/pkg/
printf '{ "private": true, "type": "module" }\n' > crates/spock_wasm/pkg/package.json
