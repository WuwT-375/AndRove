#!/usr/bin/env python3
"""Make an upstream alexkkork/rove tree link and compile for Android.

Only rust-runtime-sys/build.rs and rust-client/src/host_io.rs. Skips a tree
that already has the arms.
"""
import pathlib
import sys

ANDROID_MATCH = '''match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("android") => {
            if let Ok(ndk) = env::var("ANDROID_NDK").or_else(|_| env::var("ANDROID_NDK_HOME")) {
                let root = std::path::PathBuf::from(&ndk);
                let lib = root.join("toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android");
                if lib.is_dir() {
                    println!("cargo:rustc-link-search=native={}", lib.display());
                }
                let clang = root.join("toolchains/llvm/prebuilt/linux-x86_64/lib/clang");
                if let Ok(entries) = std::fs::read_dir(&clang) {
                    for entry in entries.flatten() {
                        let unwind = entry.path().join("lib/linux/aarch64");
                        if unwind.is_dir() {
                            println!("cargo:rustc-link-search=native={}", unwind.display());
                        }
                    }
                }
            }
            println!("cargo:rustc-link-lib=static=c++_static");
            println!("cargo:rustc-link-lib=static=c++abi");
            println!("cargo:rustc-link-lib=static=unwind");
        }
        Ok("macos") | Ok("ios") => println!("cargo:rustc-link-lib=c++"),
        Ok("linux") => println!("cargo:rustc-link-lib=stdc++"),
        Ok("windows") => {}
        other => panic!("unsupported target OS: {other:?}"),
    }'''

UPSTREAM_MATCH = '''match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-lib=c++"),
        Ok("linux") => println!("cargo:rustc-link-lib=stdc++"),
        Ok("windows") => {}
        other => panic!("unsupported target OS: {other:?}"),
    }'''

CLIP_NEEDLE = 'Err("clipboard needs a graphical session (wl-copy on Wayland or xclip on X11)".into())\n    }\n}'
CLIP_INSERT = '''Err("clipboard needs a graphical session (wl-copy on Wayland or xclip on X11)".into())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("clipboard needs a graphical session".into())
    }
}'''


def Main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: PatchWorker.py ROVE_SRC")
    Root = pathlib.Path(sys.argv[1])
    Build = Root / "rust-runtime-sys" / "build.rs"
    Host = Root / "rust-client" / "src" / "host_io.rs"
    if not Build.is_file() or not Host.is_file():
        raise SystemExit(f"not a Rove checkout: {Root}")
    BuildText = Build.read_text()
    if 'Ok("android")' not in BuildText:
        if UPSTREAM_MATCH not in BuildText:
            raise SystemExit(f"unexpected match in {Build}")
        Build.write_text(BuildText.replace(UPSTREAM_MATCH, ANDROID_MATCH, 1))
        print(f"patched {Build}")
    else:
        print(f"android link already in {Build}")
    HostText = Host.read_text()
    if 'not(any(target_os = "macos"' not in HostText:
        if CLIP_NEEDLE not in HostText:
            raise SystemExit(f"unexpected clipboard_command in {Host}")
        Host.write_text(HostText.replace(CLIP_NEEDLE, CLIP_INSERT, 1))
        print(f"patched {Host}")
    else:
        print(f"clipboard arm already in {Host}")
    StripMimalloc(Root)
    PatchDevice(Root)


def PatchDevice(Root: pathlib.Path) -> None:
    """Let ROVE_USER_AGENT / ROVE_UA_PREFIX / ROVE_OS_PLATFORM / ROVE_OS_NAME
    fill the strings Roblox already receives. Packet layout stays the same.
    Unset env keeps the macOS client, so upstream tests still pass.
    """
    Agent = Root / "rust-client" / "src" / "roblox_user_agent.rs"
    Text = Agent.read_text()
    if "ROVE_USER_AGENT" not in Text:
        Old = '''pub fn app_user_agent(version: &str) -> String {
    format!("{PLATFORM_PREFIX}RobloxApp/{version} (GlobalDist; RobloxDirectDownload)")
}'''
        New = '''fn identity_env(name: &str, limit: usize) -> Option<String> {
    let value = std::env::var(name).ok()?;
    let value = value.trim();
    if value.is_empty() || value.len() > limit || !value.is_ascii() {
        return None;
    }
    Some(value.to_owned())
}

/// Channel name for clientsettings (`MacPlayer`, `WindowsPlayer`, `Android`).
pub fn version_url() -> String {
    let channel = identity_env("ROVE_VERSION_CHANNEL", 32)
        .filter(|value| value.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "MacPlayer".to_owned());
    format!("https://clientsettings.roblox.com/v2/client-version/{channel}")
}

pub fn app_user_agent(version: &str) -> String {
    if let Some(full) = identity_env("ROVE_USER_AGENT", 240) {
        return full;
    }
    let prefix = identity_env("ROVE_UA_PREFIX", 64).unwrap_or_else(|| PLATFORM_PREFIX.to_owned());
    format!("{prefix}RobloxApp/{version} (GlobalDist; RobloxDirectDownload)")
}'''
        if Old not in Text:
            raise SystemExit(f"unexpected app_user_agent in {Agent}")
        Agent.write_text(Text.replace(Old, New, 1))
        print(f"patched {Agent}")
    Version = Root / "rust-client" / "src" / "client_version.rs"
    VersionText = Version.read_text()
    OldFetch = "fetch_from(roblox_user_agent::VERSION_URL)"
    NewFetch = "fetch_from(&roblox_user_agent::version_url())"
    if OldFetch in VersionText:
        Version.write_text(VersionText.replace(OldFetch, NewFetch, 1))
        print(f"patched {Version}")
    Login = Root / "rust-client" / "src" / "login.rs"
    LoginText = Login.read_text()
    if "ROVE_OS_PLATFORM" not in LoginText:
        LoginText = LoginText.replace(
            '("OsPlatform", Value::String("OSX".to_owned())),\n        ("OsPlatformName", Value::String("MacOS".to_owned())),',
            '("OsPlatform", Value::String(claimed_os_platform())),\n        ("OsPlatformName", Value::String(claimed_os_name())),',
            1,
        )
        LoginText = LoginText.replace(
            'packet.extend_from_slice(&encode_string("OSX")?);',
            'packet.extend_from_slice(&encode_string(&claimed_os_platform())?);',
            1,
        )
        Helper = '''
fn claimed_identity(name: &str, fallback: &str, limit: usize) -> String {
    match std::env::var(name) {
        Ok(value) => {
            let value = value.trim();
            if !value.is_empty() && value.len() <= limit && value.is_ascii() {
                return value.to_owned();
            }
        }
        Err(_) => {}
    }
    fallback.to_owned()
}

fn claimed_os_platform() -> String {
    claimed_identity("ROVE_OS_PLATFORM", "OSX", 32)
}

fn claimed_os_name() -> String {
    claimed_identity("ROVE_OS_NAME", "MacOS", 64)
}

'''
        Marker = "fn insert_or_replace("
        if Marker not in LoginText:
            raise SystemExit(f"unexpected login.rs in {Login}")
        LoginText = LoginText.replace(Marker, Helper + Marker, 1)
        Login.write_text(LoginText)
        print(f"patched {Login}")
    else:
        print("device identity already patched")

    PreferDynamicLibc(Root)
    AddCrashReport(Root)


def AddCrashReport(Root: pathlib.Path) -> None:
    """Android worker: print a start line and the fault address of a crash."""
    Source = pathlib.Path(__file__).resolve().with_name("android_crash.rs")
    (Root / "terminal" / "src" / "android_crash.rs").write_text(Source.read_text())
    MainRs = Root / "terminal" / "src" / "main.rs"
    Text = MainRs.read_text()
    if "mod android_crash;" in Text:
        print("crash report already in main.rs")
        return
    Import = "use backend::{Options, Target};"
    Start = "fn main() {\n"
    if Import not in Text or Start not in Text:
        raise SystemExit(f"unexpected layout in {MainRs}")
    Text = Text.replace(Import, '#[cfg(target_os = "android")]\nmod android_crash;\n' + Import, 1)
    Text = Text.replace(Start, Start + '    #[cfg(target_os = "android")]\n    android_crash::install();\n', 1)
    MainRs.write_text(Text)
    print(f"patched {MainRs}")


def PreferDynamicLibc(Root: pathlib.Path) -> None:
    """rust-runtime-sys adds the sysroot top dir (libc.a) before the API-level dir (libc.so),
    so bionic gets linked statically, which crashes the worker before main."""
    BuildRs = Root / "rust-runtime-sys" / "build.rs"
    Text = BuildRs.read_text()
    Old = '                if lib.is_dir() {\n                    println!("cargo:rustc-link-search=native={}", lib.display());'
    New = ('                let api = lib.join("24");\n'
           '                if api.is_dir() {\n'
           '                    println!("cargo:rustc-link-search=native={}", api.display());\n'
           '                }\n'
           + Old)
    if 'lib.join("24")' in Text:
        print("dynamic libc search already first")
        return
    if Old not in Text:
        raise SystemExit(f"unexpected link-search block in {BuildRs}")
    BuildRs.write_text(Text.replace(Old, New, 1))
    print(f"patched {BuildRs}")


def StripMimalloc(Root: pathlib.Path) -> None:
    """mimalloc's malloc override SIGSEGVs on bionic before main (exit 139)."""
    MainRs = Root / "terminal" / "src" / "main.rs"
    Text = MainRs.read_text()
    Old = '#[cfg(not(feature = "heap-profile"))]\n#[global_allocator]\nstatic ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;'
    New = '#[cfg(all(not(feature = "heap-profile"), not(target_os = "android")))]\n#[global_allocator]\nstatic ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;'
    if 'not(target_os = "android")' not in Text.split("ALLOCATOR", 1)[0][-180:]:
        if Old not in Text:
            raise SystemExit(f"unexpected allocator in {MainRs}")
        MainRs.write_text(Text.replace(Old, New, 1))
        print(f"patched {MainRs}")
    Cargo = Root / "terminal" / "Cargo.toml"
    CargoText = Cargo.read_text()
    Dep = 'mimalloc = { version = "=0.1.52", default-features = false, features = ["override", "v2"] }\n'
    Wrapped = '[target.\'cfg(not(target_os = "android"))\'.dependencies]\n' + Dep
    if Dep in CargoText and Wrapped not in CargoText:
        Cargo.write_text(CargoText.replace(Dep, Wrapped, 1))
        print(f"patched {Cargo}")
    # The build runs with --locked, so the lock file has to drop the same edge.
    Lock = Root / "terminal" / "Cargo.lock"
    Blocks = Lock.read_text().split("[[package]]")
    for At, Block in enumerate(Blocks):
        if '\nname = "headless-luau"\n' in Block and ' "mimalloc",\n' in Block:
            Blocks[At] = Block.replace(' "mimalloc",\n', "", 1)
            Lock.write_text("[[package]]".join(Blocks))
            print(f"patched {Lock}")
    HostCargo = Root / "rust-client" / "Cargo.toml"
    HostText = HostCargo.read_text()
    Needle = '"allocator-mimalloc-native", '
    if Needle in HostText:
        HostCargo.write_text(HostText.replace(Needle, "", 1))
        print(f"patched {HostCargo}")
    else:
        print("mimalloc override already off")


if __name__ == "__main__":
    Main()
