# AndRove

Android client for the desktop [Rove](https://github.com/alexkkork/rove) worker. Based on Rove by alexkkork — https://github.com/alexkkork/rove

The app does not reimplement join, replication or Luau. It launches the same `rove-terminal --worker` binary the desktop app copies to `rove-session-worker`, with the same arguments (`terminal/src/backend.rs`, `desktop/src-tauri/src/instances.rs`):

- one process per account
- `--credential-file` for that account's `.ROBLOSECURITY`
- `--proxy-file` so `rust-client/src/egress.rs` sends every connection (account HTTPS, game join, CDN, script HTTP, script WebSockets, and the QUIC game socket via SOCKS5 UDP ASSOCIATE) through that account's proxy
- stdin `{"op":"execute","source":...}` and `{"op":"live","action":"world.snapshot"}` / `world.map`
- stdout frames `joined`, `telemetry` (including `world_nodes`), `live_reply`, `runtime`, `finished`

Cookies and proxy passwords are AES-256-GCM under a key that stays in the Android Keystore. They are written to a private handoff file only for the life of the process, then overwritten and deleted.

## Build the worker into the APK

The debug APK from Gradle is the UI and the session controller. The native worker is produced by:

```sh
export ROVE_SRC=/path/to/alexkkork/rove
export ANDROID_NDK_HOME=/opt/android-sdk/ndk/26.1.10909125
export RBX_OPENSSL_DIR=/opt/openssl-android-arm64
sh Tools/BuildWorker.sh
```

Then `gradle :App:assembleDebug` again. The binary is packaged as `libandroveworker.so` (Android only extracts and allows execution of `lib*.so` from `nativeLibraryDir`).

OpenSSL 3.5 static libs are required because Rove's default transport is `rbx-rtcio`.

## What was verified here

I ran this on my Xiaomi tablet and it worked perfectly - games loaded, scripts executed. The client does not have graphics rendering tho, ill add this in the future. For now its capable of launching armies of bots into any game, but its not suitable for normal humans to play Roblox

## Terminal tool

See `Cli/` for the parallel command-line interface (`Cli/BUILD_PATHS.md`).

## Standalone CLI archive

Download **[AndRove-CLI.zip](AndRove-CLI.zip)** from the repository root, unpack, read `START.txt`, run `./androve`.
