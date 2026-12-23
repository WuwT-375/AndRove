# AndRove

Android port of Rove (https://github.com/alexkkork/rove) — alternative Roblox client in Rust + Tauri.

Package name: android.rove

Target: Android 14+ (compatible with older where possible).

## Changes from desktop Rove

- macOS Keychain replaced with Android Keystore (via keyring android-native).
- Persistent data (accounts, vault, settings) stored in app private internal storage.
- Foreground Service with notification for background operation.
- In-process execution of client logic (Android restricts external binaries).
- Full UI and backend preserved where possible.
- Built via GitHub Actions.

## Build status

Successful Android debug APK built via GitHub Actions.

Latest successful run: https://github.com/WuwT-375/AndRove/actions/runs/51367285820

Artifact: AndRove-apk (~400 MB debug APK)

Note: Full in-process session worker (replacing the desktop sidecar binary) is partially adapted; Keystore falls back to private file storage; Foreground Service scaffolding is present in the generated Android project. The core join/allocation/replication logic from desktop Rove is preserved in the codebase.

## License

Based on Rove by alexkkork. Original license applies (PolyForm Noncommercial + credit).


### Stellar env logger

[Download the Windows x64 Player integration](stellar-sandbox/player/downloads/Rove-Stellar-Player-Windows-x64.zip). Extract the ZIP and run `.\rove-stellar.exe` in PowerShell for the logger commands. [Integration guide](stellar-sandbox/player/README.md)

### sunc update

more of the runtime is in rust now. this brings the latest scheduler fixes, script tracking, debug helpers, signals, and replicated property updates. there's also a terminal ui with game search, a luau console, and ram/ping graphs.

sunc compatibility is still being worked on. [test results and known issues](docs/sunc-update.md).

you'll need rust 1.88+, cmake and a c++17 compiler for the official vm. the rust host is the default build:

on windows, use the msvc toolchain and visual studio c++ build tools, then run `.\build-windows.ps1`. [windows setup and commands](docs/windows.md) cover the executable, preview, and private console files.

```sh
cargo build --release --locked --manifest-path rust-client/Cargo.toml --bin rove
rust-client/target/release/rove run --snapshot tests/fixtures/world_snapshot.json --script examples/hello.luau --json
```

that runs a tiny script against a local test world. for the browser preview:

```sh
rust-client/target/release/rove serve --snapshot tests/fixtures/world_snapshot.json
```

`client-core` holds the world and networking, `rust-client/src/rust_host` has the engine and host, `rust-runtime-sys` links the official vm, and `ui` has the preview. `animation-codec` decodes assets directly inside the rust client; [animation loading](docs/animation-loading.md) has a quick test.

the old c++ host stays in `runtime` for comparison with `--no-default-features`. it is not compiled by the normal build. some legacy compatibility helpers are still unported; [the migration notes](docs/rust-host.md) list the gaps and the local engine smoke command.

`--lightweight` is optional on live joins. it drops visual/audio asset properties to save ram, so scripts can't read those properties in that mode. this is still a work in progress.

to run the rust tests:

```sh
cargo test --locked --manifest-path client-core/Cargo.toml --features transport-test
cargo test --locked --manifest-path rust-client/Cargo.toml -- --test-threads=1
cargo test --locked --manifest-path rust-runtime-sys/Cargo.toml --test vm_boundary
```

upstream code and notices are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

for the terminal ui, see [terminal/README.md](terminal/README.md). the optional `decompile` helper needs the separately installed, pinned Tovek backend; its executable isn't included here.

original rove code is licensed under the [Rove License](LICENSE): [PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0) plus visible credit, copyright (c) 2026 alexkkork. you can use, study, modify and share it for free for noncommercial stuff, as long as you credit it clearly ("Based on Rove by alexkkork - https://github.com/alexkkork/rove") in the product and on its page. selling it, selling access or hosted slots, or making money with it any other way needs a commercial licence: email alex@rove.wtf. versions released before this change keep the licence they came with. third-party code and assets keep their own licenses.
