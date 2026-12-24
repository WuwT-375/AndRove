# AndRove — Manual Android APK Build Paths

All paths and commands required to produce a debug APK by hand.
No project-functional description is included here.

## Repository root

```
/tmp/AndRove/          (or the cloned directory)
```

Remote: `https://github.com/WuwT-375/AndRove.git`

## Required host tools

- Rust stable + target `aarch64-linux-android` (optional: `armv7-linux-androideabi`, `i686-linux-android`, `x86_64-linux-android`)
- Node.js 20 + npm
- Java 17 (Temurin recommended)
- Android SDK (platforms;android-34, build-tools;34.0.0, cmdline-tools)
- Android NDK 26.1.10909125
- cmake, ninja, pkg-config, libssl-dev
- curl, tar

## Key source and config files

| Purpose | Path |
|---------|------|
| Tauri app config | `desktop/src-tauri/tauri.conf.json` |
| Rust crate manifest | `desktop/src-tauri/Cargo.toml` |
| Frontend package | `desktop/package.json` |
| Vite config | `desktop/vite.config.ts` |
| TypeScript config | `desktop/tsconfig.json` |
| Rust entry / instances | `desktop/src-tauri/src/instances.rs` |
| Vault / key storage | `desktop/src-tauri/src/vault.rs` |
| Android overrides | `desktop/src-tauri/android-overrides/` |
| Client core | `client-core/` |
| Runtime client | `rust-client/` |
| Luau runtime sys | `rust-runtime-sys/` |
| Vendored Luau | `vendor/luau/` |
| Vendored serde_json | `vendor/serde_json/` |
| CI workflow (reference) | `.github/workflows/android.yml` |

## Environment variables (set before cargo/tauri)

```
ANDROID_HOME=/path/to/android/sdk
ANDROID_SDK_ROOT=$ANDROID_HOME
NDK_HOME=$ANDROID_HOME/ndk/26.1.10909125
ANDROID_NDK_HOME=$NDK_HOME
ANDROID_NDK_ROOT=$NDK_HOME

OPENSSL_DIR=/opt/openssl-android-arm64
OPENSSL_STATIC=1
OPENSSL_LIB_DIR=$OPENSSL_DIR/lib
OPENSSL_INCLUDE_DIR=$OPENSSL_DIR/include
RBX_OPENSSL_DIR=$OPENSSL_DIR
PKG_CONFIG_ALLOW_CROSS=1

CMAKE_TOOLCHAIN_FILE=$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake
ANDROID_ABI=arm64-v8a
ANDROID_PLATFORM=android-21
CARGO_BUILD_TARGET=aarch64-linux-android
```

For other ABIs, build separate OpenSSL trees under `/opt/openssl-android-armv7`, `/opt/openssl-android-x86_64`, `/opt/openssl-android-x86` and point the corresponding `OPENSSL_*` variables.

## OpenSSL cross-build (aarch64 example)

```
NDK=$ANDROID_NDK_HOME
TOOLCHAIN=$NDK/toolchains/llvm/prebuilt/linux-x86_64
export PATH=$TOOLCHAIN/bin:$PATH
export CC=$TOOLCHAIN/bin/aarch64-linux-android21-clang
export CXX=$TOOLCHAIN/bin/aarch64-linux-android21-clang++
export AR=$TOOLCHAIN/bin/llvm-ar
export RANLIB=$TOOLCHAIN/bin/llvm-ranlib

curl -sL https://www.openssl.org/source/openssl-3.5.0.tar.gz -o /tmp/openssl.tar.gz
tar -xzf /tmp/openssl.tar.gz -C /tmp
cd /tmp/openssl-3.5.0
./Configure android-arm64 -D__ANDROID_API__=21 --prefix=/opt/openssl-android-arm64 no-shared no-tests
make -j$(nproc)
sudo make install_sw
```

## Frontend build

```
cd desktop
npm install
npm run build
```

## Tauri Android init + build

```
cd desktop
npx tauri android init --ci
# optional: copy android-overrides into generated tree
npx tauri android build --debug
```

## Output APK location

```
desktop/src-tauri/gen/android/app/build/outputs/apk/**/*.apk
desktop/src-tauri/gen/android/**/*.apk
```

## Cargo targets used by the rust plugin

- `aarch64-linux-android` (primary)
- `armv7-linux-androideabi`
- `i686-linux-android`
- `x86_64-linux-android`

The generated Gradle files live under `desktop/src-tauri/gen/android/` after `tauri android init`.

## Notes for a clean manual build

1. Accept Android SDK licenses: `yes | $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses`
2. Ensure NDK clang is on `PATH` before any cmake/OpenSSL step.
3. If the rust plugin builds multiple ABIs, each ABI needs its own OpenSSL static libs or the feature that pulls OpenSSL must be disabled for that target.
4. Debug APK is produced by `--debug`; release requires a signing keystore and `--release`.
5. Package identifier is `android.rove` (from `tauri.conf.json`).
6. Product name is `AndRove`.

All paths above are relative to the repository root unless absolute.
