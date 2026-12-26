use std::{env, path::PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let root = manifest.parent().expect("workspace root");
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("CMakeLists.txt").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("build.rs").display()
    );
    println!("cargo:rerun-if-changed={}", manifest.join("src").display());
    let luau = root.join("vendor/luau");
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("vendor/luau-Require").display()
    );
    println!("cargo:rerun-if-changed={}", luau.display());
    println!("cargo:rerun-if-env-changed=CXX");

    let mut config = cmake::Config::new(&manifest);
    config.define("ROVE_LUAU_SOURCE", &luau);
    // Multi-configuration generators (Visual Studio) also need --config Release.
    // Setting only CMAKE_BUILD_TYPE lets their Debug CRT override Rust's CRT.
    config.profile("Release");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let static_crt = env::var("CARGO_CFG_TARGET_FEATURE")
            .unwrap_or_default()
            .split(',')
            .any(|feature| feature == "crt-static");
        config.static_crt(static_crt);
        config.define(
            "CMAKE_MSVC_RUNTIME_LIBRARY",
            if static_crt {
                "MultiThreaded"
            } else {
                "MultiThreadedDLL"
            },
        );
        // cmake-rs otherwise replaces MSVC's Release flags with its CRT flags.
        // Keep the VM optimized even inside an unoptimized Cargo test build.
        config.define("CMAKE_CXX_FLAGS_RELEASE", "/O2 /DNDEBUG /EHsc");
    }
    // Roblox builds Luau with clang. GCC resolves undefined float-to-integer
    // casts and argument evaluation order differently (for example
    // string.format("%x", 2^64) is "0" with GCC, "8000000000000000" on Roblox),
    // so prefer clang on Linux unless the caller picked a compiler.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
        && env::var_os("CXX").is_none()
        && std::process::Command::new("clang++").arg("--version").output().is_ok()
    {
        config.define("CMAKE_CXX_COMPILER", "clang++");
        config.define("CMAKE_C_COMPILER", "clang");
    }
    // Android cross-compile: force NDK toolchain so Luau objects are aarch64-linux-android.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        if let Ok(ndk) = env::var("ANDROID_NDK_HOME").or_else(|_| env::var("NDK_HOME")) {
            let toolchain = format!("{}/build/cmake/android.toolchain.cmake", ndk);
            config.define("CMAKE_TOOLCHAIN_FILE", &toolchain);
            config.define("ANDROID_ABI", "arm64-v8a");
            config.define("ANDROID_PLATFORM", "android-21");
            // Static libc++ linked into a cdylib (.so) is unreliable: exception/RTTI
            // symbols referenced only via vtables end up unresolved at dlopen time
            // (`cannot locate symbol _ZNSt9exceptionD2Ev`). Use the shared runtime.
            config.define("ANDROID_STL", "c++_shared");
            // Prefer the NDK clang.
            let toolchain_bin = format!("{}/toolchains/llvm/prebuilt/linux-x86_64/bin", ndk);
            config.define("CMAKE_C_COMPILER", &format!("{}/aarch64-linux-android21-clang", toolchain_bin));
            config.define("CMAKE_CXX_COMPILER", &format!("{}/aarch64-linux-android21-clang++", toolchain_bin));
        }
    }
    let dst = config.build();
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );

    for lib in [
        "Luau.Compiler",
        "Luau.Require",
        "Luau.VM",
        "Luau.Bytecode",
        "Luau.Config",
        "Luau.Ast",
        "Luau.Common",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-lib=c++"),
        Ok("linux") => println!("cargo:rustc-link-lib=stdc++"),
        Ok("android") => println!("cargo:rustc-link-lib=c++_shared"),
        Ok("windows") => {}
        other => panic!("unsupported target OS: {other:?}"),
    }
}
