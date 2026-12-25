use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/audio_macos.m");
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86_64") => "x86_64",
            other => panic!("unsupported macOS target arch: {other:?}"),
        };
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR missing"));
        let obj = out_dir.join("audio_macos.o");
        let lib = out_dir.join("libuncoil_audio_macos.a");

        let status = Command::new("clang")
            .args([
                "-arch",
                arch,
                "-mmacosx-version-min=11.0",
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
        println!("cargo:rustc-link-lib=framework=CoreAudio");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
    }
}
