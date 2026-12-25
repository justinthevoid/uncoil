use std::path::PathBuf;
use std::process::Command;

fn clang_rt_dir() -> PathBuf {
    let from_flag = |flag: &str| {
        Command::new("clang")
            .arg(flag)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = from_flag("--print-runtime-dir") {
        if dir.join("libclang_rt.osx.a").is_file() {
            return dir;
        }
    }
    if let Some(res) = from_flag("--print-resource-dir") {
        let dir = res.join("lib").join("darwin");
        if dir.join("libclang_rt.osx.a").is_file() {
            return dir;
        }
    }
    panic!("could not locate libclang_rt.osx.a via clang --print-runtime-dir or --print-resource-dir");
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/audio_macos.m");
        println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86_64") => "x86_64",
            other => panic!("unsupported macOS target arch: {other:?}"),
        };
        let min_ver = std::env::var("MACOSX_DEPLOYMENT_TARGET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "11.0".to_string());
        let min_flag = format!("-mmacosx-version-min={min_ver}");
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR missing"));
        let obj = out_dir.join("audio_macos.o");
        let lib = out_dir.join("libuncoil_audio_macos.a");

        let status = Command::new("clang")
            .args([
                "-arch",
                arch,
                &min_flag,
                "-fobjc-arc",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                "src/audio_macos.m",
                "-o",
            ])
            .arg(&obj)
            .status()
            .expect("failed to invoke clang for audio_macos.m");
        assert!(status.success(), "clang failed compiling src/audio_macos.m");

        let status = Command::new("ar")
            .args(["rcs"])
            .arg(&lib)
            .arg(&obj)
            .status()
            .expect("failed to invoke ar for libuncoil_audio_macos.a");
        assert!(status.success(), "ar failed archiving libuncoil_audio_macos.a");

        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=uncoil_audio_macos");
        // `@available(macOS 14.2, *)` in audio_macos.m emits `___isPlatformVersionAtLeast` from
        // libclang_rt.osx.a, which rustc's `-nodefaultlibs` link omits.
        let rt_dir = clang_rt_dir();
        println!("cargo:rustc-link-search=native={}", rt_dir.display());
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
        println!("cargo:rustc-link-lib=framework=CoreAudio");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
    }
}
