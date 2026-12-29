# Build (Linux x86_64)

Paths are absolute examples. Replace `/opt` and `/tmp` if you install elsewhere. Do not point `sdk.dir` at a Windows or macOS SDK.

## 0. Toolchain

| What | Path or pin |
|---|---|
| JDK | 17 (`java -version`) |
| Android SDK | `/opt/android-sdk` |
| Platform | `/opt/android-sdk/platforms/android-34` |
| Build-tools | `/opt/android-sdk/build-tools/34.0.0` |
| NDK | `/opt/android-sdk/ndk/26.1.10909125` (clang 17) |
| CMake | `/usr/bin/cmake` 3.22+ or `/tmp/tools/cmake-3.31.6-linux-x86_64/bin/cmake` |
| Rust | 1.88 or newer (`rustc --version`), target `aarch64-linux-android` |
| OpenSSL | 3.5.4 static, prefix `/opt/openssl-android-arm64` |
| Rove sources | `/tmp/rove` (git `https://github.com/alexkkork/rove`) |
| This project | directory that contains `settings.gradle.kts`, `App/`, `Tools/` |
| Worker binary after the cross build | `/tmp/rove/terminal/target/aarch64-linux-android/release/rove-terminal` |
| Worker inside the APK tree | `App/src/main/jniLibs/arm64-v8a/libandroveworker.so` |
| Debug APK | `App/build/outputs/apk/debug/App-debug.apk` |
| Gradle | 8.7 (`build.gradle.kts` plugin 8.5.2, Kotlin 2.0.21) |

Packages (Debian/Ubuntu):

```sh
sudo apt-get update
sudo apt-get install -y openjdk-17-jdk git curl unzip python3 make perl clang pkg-config build-essential
```

Rust:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
. "$HOME/.cargo/env"
rustup target add aarch64-linux-android
```

Command-line SDK (if `/opt/android-sdk` is empty):

```sh
sudo mkdir -p /opt/android-sdk/cmdline-tools
cd /tmp
curl -fsSL -o cmdtools.zip https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip
sudo unzip -q cmdtools.zip -d /opt/android-sdk/cmdline-tools
sudo mv /opt/android-sdk/cmdline-tools/cmdline-tools /opt/android-sdk/cmdline-tools/latest
yes | sudo /opt/android-sdk/cmdline-tools/latest/bin/sdkmanager --sdk_root=/opt/android-sdk --licenses
sudo /opt/android-sdk/cmdline-tools/latest/bin/sdkmanager --sdk_root=/opt/android-sdk \
  "platforms;android-34" "build-tools;34.0.0" "ndk;26.1.10909125" "cmake;3.22.1"
```

CMake must be on `PATH` before `cargo`. The SDK cmake is under `/opt/android-sdk/cmake/3.22.1/bin`.

## 1. OpenSSL 3.5.4 for arm64 Android

`rbx-rtcio` (the worker's game transport) links OpenSSL 3.5 statically. A system OpenSSL will not do.

```sh
cd /tmp
curl -fsSL -o openssl-3.5.4.tar.gz https://github.com/openssl/openssl/releases/download/openssl-3.5.4/openssl-3.5.4.tar.gz
tar -xzf openssl-3.5.4.tar.gz
cd openssl-3.5.4
export ANDROID_NDK_HOME=/opt/android-sdk/ndk/26.1.10909125
export PATH="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin:$PATH"
./Configure android-arm64 no-shared no-tests no-comp no-module -D__ANDROID_API__=21 --prefix=/opt/openssl-android-arm64
make -j1
sudo make install_sw
```

Required outputs:

- `/opt/openssl-android-arm64/lib/libssl.a`
- `/opt/openssl-android-arm64/lib/libcrypto.a`
- `/opt/openssl-android-arm64/include/openssl/ssl.h`

Or run `sh Tools/BuildOpenSsl.sh` from this project (same paths).

## 2. Rove worker

```sh
git clone --depth 1 https://github.com/alexkkork/rove.git /tmp/rove
cd /PATH/TO/THIS/PROJECT
export ROVE_SRC=/tmp/rove
export ANDROID_NDK_HOME=/opt/android-sdk/ndk/26.1.10909125
export ANDROID_NDK="$ANDROID_NDK_HOME"
export RBX_OPENSSL_DIR=/opt/openssl-android-arm64
export OPENSSL_DIR=/opt/openssl-android-arm64
export OPENSSL_STATIC=1
export PATH="/opt/android-sdk/cmake/3.22.1/bin:$PATH"
sh Tools/BuildWorker.sh
```

`Tools/BuildWorker.sh` does, in order:

1. `python3 Tools/PatchWorker.py "$ROVE_SRC"` — upstream `rust-runtime-sys/build.rs` panics on Android, and `rust-client/src/host_io.rs` does not return a clipboard command on Android. The patch adds those two arms only. A tree that already has `Ok("android")` and the non-linux clipboard arm is left alone.
2. Writes `$ROVE_SRC/.cargo/config.toml` with the NDK clang linker for `aarch64-linux-android`.
3. `cargo build --release --locked --manifest-path terminal/Cargo.toml --features embedded-worker --target aarch64-linux-android` inside `$ROVE_SRC`.
4. Copies `vendor/roblox-player-scripts-751` into `App/src/main/assets/RoveData/vendor/roblox-player-scripts-751` (`Tools/CopyData.sh`). Without that tree the worker exits before it reads the cookie: `data_folder_missing`. The app extracts it on launch and sets `ROVE_DATA_ROOT` to the folder that contains `vendor/`.

`Tools/PatchWorker.py` also reads `ROVE_USER_AGENT`, `ROVE_UA_PREFIX`, `ROVE_VERSION_CHANNEL`, `ROVE_OS_PLATFORM` and `ROVE_OS_NAME` into the User-Agent and the login packet's existing `UserAgentStr`, `OsPlatform` and `OsPlatformName` fields (and the ticket packet's platform string). The packet shape does not change. Rebuild `libandroveworker.so` after pulling this or the profile's device fields are ignored. `ROVE_FINGERPRINT` was already read by the worker.

Low RAM: the script already sets `CARGO_BUILD_JOBS=1`, `CARGO_PROFILE_RELEASE_OPT_LEVEL=0`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`, `CARGO_PROFILE_RELEASE_LTO=off`, `MALLOC_ARENA_MAX=1`. Do not raise jobs.

The `.so` name is required. Android only extracts and executes `lib*.so` from `nativeLibraryDir`. `App/build.gradle.kts` sets `packaging.jniLibs.useLegacyPackaging = true` and `abiFilters` to `arm64-v8a` only.

## 3. APK

From this project directory (the one with `settings.gradle.kts`):

```sh
printf 'sdk.dir=/opt/android-sdk\n' > local.properties
# Gradle 8.7. If ./gradlew is absent:
# curl -fsSL -o /tmp/gradle-8.7-bin.zip https://services.gradle.org/distributions/gradle-8.7-bin.zip
# unzip -q /tmp/gradle-8.7-bin.zip -d /tmp && export PATH="/tmp/gradle-8.7/bin:$PATH"
gradle :App:assembleDebug --no-daemon
```

`local.properties` is machine-local. Do not commit it.

The app module depends on `:Frozen` (`FrozenEngine/Android/Engine`, engine 1.1.0). That library builds `libFrozenEngine.so` from `FrozenEngine/CMakeLists.txt` (NDK, arm64-v8a, c++_static, no `ndkVersion` pin so NDK 26.1.10909125 is used). The first native configure downloads Luau (FetchContent in `FrozenEngine/CMakeLists.txt`) unless you pass `-DFrozenLuauPath`. Each joined profile with Physics on gets its own `Engine(Mode.Offline, true)` (headless). The preview tab draws only one: Start and Stop set `Engine.Headless` on that same object, they do not create a second engine.

Install:

```sh
adb install -r App/build/outputs/apk/debug/App-debug.apk
```

## 4. Files the app reads at runtime

These are not build inputs. They are created on the device under the app's files directory.

| File | Written by |
|---|---|
| `Accounts/Index.json` | `AccountVault` (labels, proxy host, last place; no cookie) |
| `Accounts/<id>.secret` | `AccountVault` (Keystore AES-GCM cookie and proxy password) |
| `Scripts/Index.json` | `ScriptStore` |
| `Scripts/<id>.luau` | `ScriptStore` |
| `Scripts/draft.luau` | session editor draft |
| `Handoff/<id>.cookie` and `Handoff/<id>.proxy` | `SessionProcess`, mode 0600, wiped when the worker exits |

Worker argv (see `SessionProcess.kt`, same flags as `terminal/src/main.rs`): `--worker --seconds --lua-memory-mib` then one of `--offline`, `--private-link`, `--place-id` plus optional `--job-id`, then optional `--credential-file`, `--proxy-file`, `--no-physics`, `--lightweight`, `--afk`, `--afk-fps`, `--join-only`, `--save-game`, `--purchases`. Stdin is one JSON object per line: `{"op":"execute","source":...}`, `{"op":"live","id":N,"action":"world.snapshot","args":{}}`, `{"op":"leave"}`.

