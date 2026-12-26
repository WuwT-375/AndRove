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
    if Dep in CargoText:
        Cargo.write_text(CargoText.replace(
            Dep,
            '[target.\'cfg(not(target_os = "android"))\'.dependencies]\nmimalloc = { version = "=0.1.52", default-features = false, features = ["override", "v2"] }\n',
            1,
        ))
        print(f"patched {Cargo}")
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
