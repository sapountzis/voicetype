#!/usr/bin/env bash
# Runs cargo from the pinned toolchain in .toolchain/, with the build headers in .toolchain/sysroot.
# Usage: ./cargo.sh build | test | run ...   Writes nothing outside this folder.
set -euo pipefail
ROOT=$(dirname "$(readlink -f "$0")")
export RUSTUP_HOME=$ROOT/.toolchain/rustup
export CARGO_HOME=$ROOT/.toolchain/cargo
export PATH=$CARGO_HOME/bin:$PATH
TRIPLET=$(uname -m)-linux-gnu
export PKG_CONFIG_PATH=$ROOT/.toolchain/sysroot/usr/lib/$TRIPLET/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}
# ort links nothing at build time and downloads nothing; the app loads vendor/onnxruntime at runtime
export ORT_LIB_LOCATION=$ROOT/vendor/onnxruntime
export TMPDIR=$ROOT/.toolchain/tmp
mkdir -p "$TMPDIR"
cd "$ROOT"
exec cargo "$@"
