#!/usr/bin/env bash
# Builds the Android session worker (rove-terminal with the embedded Luau
# session) and places it where the Android APK packages it:
#   desktop/src-tauri/gen/android/app/src/main/jniLibs/arm64-v8a/librove_session_worker.so
# Requires the Android NDK (NDK_HOME or ANDROID_NDK_HOME), cmake and the
# aarch64-linux-android Rust target. Run before `tauri android build`.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NDK="${NDK_HOME:-${ANDROID_NDK_HOME:?set NDK_HOME}}"
BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$BIN/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$BIN/aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="$BIN/aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="$BIN/llvm-ar"
export ROVE_CMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_FILE"
cd "$ROOT/terminal"
cargo build --release --target aarch64-linux-android --bin rove-terminal --features embedded-worker
DEST="$ROOT/desktop/src-tauri/gen/android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$DEST"
cp target/aarch64-linux-android/release/rove-terminal "$DEST/librove_session_worker.so"
echo "worker -> $DEST/librove_session_worker.so"
