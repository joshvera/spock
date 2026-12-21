#!/usr/bin/env bash
# Compiles the DstLease example and `Spock.Dst` to BEAM bytecode for AtomVM WASI
# and stages `atomvm-wasi.wasm` + `atomvmlib.avm` under `./build/`.
#
# Usage:
#   ATOMVM_WASI_DIR=/path/to/atomvm-wasi ./scripts/build_wasi.sh
# or:
#   ATOMVM_WASI_WASM=/path/to/atomvm-wasi.wasm \
#   ATOMVM_LIB_AVM=/path/to/atomvmlib.avm \
#   ./scripts/build_wasi.sh

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SDK_DST_EX="$(cd "$ROOT_DIR/../.." && pwd)/lib/spock/dst.ex"
BUILD_DIR="$ROOT_DIR/build"
EBIN_DIR="$BUILD_DIR/ebin"

mkdir -p "$EBIN_DIR"

echo "==> Compiling Spock.Dst + DstLease BEAM modules into $EBIN_DIR"
elixirc -o "$EBIN_DIR" "$SDK_DST_EX" "$ROOT_DIR/lib/dst_lease.ex"

WASM_SRC="${ATOMVM_WASI_WASM:-${ATOMVM_WASI_DIR:+$ATOMVM_WASI_DIR/atomvm-wasi.wasm}}"
AVM_SRC="${ATOMVM_LIB_AVM:-${ATOMVM_WASI_DIR:+$ATOMVM_WASI_DIR/atomvmlib.avm}}"

if [ -n "${WASM_SRC:-}" ] && [ -f "$WASM_SRC" ]; then
  ln -sf "$WASM_SRC" "$BUILD_DIR/atomvm-wasi.wasm"
elif [ ! -e "$BUILD_DIR/atomvm-wasi.wasm" ]; then
  echo "error: atomvm-wasi.wasm not found." >&2
  echo "Set ATOMVM_WASI_DIR (containing atomvm-wasi.wasm and atomvmlib.avm)" >&2
  echo "or ATOMVM_WASI_WASM and ATOMVM_LIB_AVM. See README.md for build instructions." >&2
  exit 1
fi

if [ -n "${AVM_SRC:-}" ] && [ -f "$AVM_SRC" ]; then
  ln -sf "$AVM_SRC" "$EBIN_DIR/atomvmlib.avm"
elif [ ! -e "$EBIN_DIR/atomvmlib.avm" ]; then
  echo "error: atomvmlib.avm not found." >&2
  echo "Set ATOMVM_WASI_DIR or ATOMVM_LIB_AVM. See README.md for build instructions." >&2
  exit 1
fi

echo "==> Ready! Run:"
echo "    cd $ROOT_DIR && spock test"
