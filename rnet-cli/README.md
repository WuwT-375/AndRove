# rnet

`rnet` is a standalone command-line network tool. This directory builds it by
linking a tiny C wrapper against a prebuilt, self-contained static library; there
is no other source to build.

## Layout

```
rnet-cli/
  main.c               # command-line parsing + output only
  rbxnet.h             # the 2-function C ABI
  CMakeLists.txt       # links main.c against the prebuilt archive
  prebuilt/
    <target-triple>/
      librbxnet.a      # Unix: self-contained static library
      rbxnet.lib       # Windows (MSVC)
```

## Build

```
cmake -S rnet-cli -B rnet-cli/build -DRBXNET_TRIPLE=x86_64-unknown-linux-gnu -DCMAKE_BUILD_TYPE=Release
cmake --build rnet-cli/build --config Release
strip rnet-cli/build/rnet
```

Supported triples are whichever `prebuilt/<triple>/` directories are present
(x86_64-unknown-linux-gnu, aarch64-apple-darwin, x86_64-apple-darwin,
x86_64-pc-windows-msvc, aarch64-linux-android). CI builds all of them in
`.github/workflows/rnet.yml`.

For **Android ARM64** cross-compile with the NDK CMake toolchain:

```
cmake -S rnet-cli -B rnet-cli/build -DRBXNET_TRIPLE=aarch64-linux-android \
  -DCMAKE_TOOLCHAIN_FILE=$ANDROID_NDK_ROOT/build/cmake/android.toolchain.cmake \
  -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-24 -DCMAKE_BUILD_TYPE=Release
cmake --build rnet-cli/build --config Release
```

## Usage

```
rnet --place-id <id> --credential-file <path> [--seconds N] [--login] [--job-id <id>]
```

Output is a single line of JSON. Exit status is non-zero on error.

## Note

The prebuilt library is distributed as a compiled, stripped binary artifact, not
as source. It is self-contained and links with only the platform's system
libraries.
