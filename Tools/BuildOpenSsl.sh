#!/bin/sh
# Static OpenSSL 3.5.4 for aarch64-linux-android (API 21) into /opt/openssl-android-arm64.
set -e
NDK="${ANDROID_NDK_HOME:-/opt/android-sdk/ndk/26.1.10909125}"
PREFIX="${RBX_OPENSSL_DIR:-/opt/openssl-android-arm64}"
WORKDIR="${OPENSSL_SRC_DIR:-/tmp/openssl-3.5.4}"
if [ ! -d "$WORKDIR" ]; then
  curl -fsSL -o /tmp/openssl-3.5.4.tar.gz https://github.com/openssl/openssl/releases/download/openssl-3.5.4/openssl-3.5.4.tar.gz
  tar -xzf /tmp/openssl-3.5.4.tar.gz -C /tmp
fi
export PATH="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin:$PATH"
cd "$WORKDIR"
./Configure android-arm64 no-shared no-tests no-comp no-module -D__ANDROID_API__=21 --prefix="$PREFIX"
make -j1
make install_sw
test -f "$PREFIX/lib/libssl.a"
test -f "$PREFIX/lib/libcrypto.a"
echo "openssl -> $PREFIX"
