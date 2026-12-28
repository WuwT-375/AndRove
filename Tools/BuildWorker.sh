#!/bin/sh
# Cross-build the desktop Rove session worker (terminal --worker, embedded
# headless-luau) for arm64 Android and install it as libandroveworker.so.
# The worker is the same binary the desktop app copies to rove-session-worker.
set -e
ROOT="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
ROVE="${ROVE_SRC:-/tmp/rove}"
python3 "$ROOT/Tools/PatchWorker.py" "$ROVE"
sh "$ROOT/Tools/CopyData.sh"
NDK="${ANDROID_NDK_HOME:-/opt/android-sdk/ndk/26.1.10909125}"
export RBX_OPENSSL_DIR="${RBX_OPENSSL_DIR:-/opt/openssl-android-arm64}"
export OPENSSL_DIR="$RBX_OPENSSL_DIR"
export OPENSSL_STATIC=1
export OPENSSL_LIB_DIR="$RBX_OPENSSL_DIR/lib"
export OPENSSL_INCLUDE_DIR="$RBX_OPENSSL_DIR/include"
export PKG_CONFIG_ALLOW_CROSS=1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"
export CARGO_PROFILE_RELEASE_LTO=off
export CARGO_PROFILE_RELEASE_OPT_LEVEL="${CARGO_PROFILE_RELEASE_OPT_LEVEL:-2}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-16}"
# Keep symbols so a crash offset can be resolved; the APK build strips its copy.
export CARGO_PROFILE_RELEASE_STRIP=none
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_INCREMENTAL=0
export MALLOC_ARENA_MAX=1
export GLIBC_TUNABLES=glibc.malloc.arena_max=1
rustup target add aarch64-linux-android
mkdir -p "$ROOT/App/src/main/jniLibs/arm64-v8a" "$ROOT/.cargo"
cat > "$ROVE/.cargo/config.toml" <<EOF
[target.aarch64-linux-android]
linker = "$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android24-clang"
ar = "$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar"
rustflags = ["-C", "link-arg=-L$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android/24", "-C", "link-arg=-Wl,-z,max-page-size=16384", "-C", "link-arg=-landroid", "-C", "link-arg=-llog", "-C", "llvm-args=-threads=1"]
EOF
export CC_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android21-clang"
export CXX_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android21-clang++"
export AR_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar"
export ANDROID_NDK="$NDK"
export ANDROID_NDK_ROOT="$NDK"
export ANDROID_NDK_HOME="$NDK"
export PATH="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin:/usr/bin:/tmp/tools/cmake-3.31.6-linux-x86_64/bin:$PATH"
cd "$ROVE"
cargo build --release --locked --manifest-path terminal/Cargo.toml --features embedded-worker --target aarch64-linux-android
cp -f "$ROVE/terminal/target/aarch64-linux-android/release/rove-terminal" "$ROOT/App/src/main/jniLibs/arm64-v8a/libandroveworker.so"
echo "worker -> $ROOT/App/src/main/jniLibs/arm64-v8a/libandroveworker.so"
