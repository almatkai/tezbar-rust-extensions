use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=native/confetti.m");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || env::var_os("CARGO_FEATURE_PROTOCOL_FIXTURES").is_some()
    {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let object = out.join("confetti.o");
    let archive = out.join("libcompanion_confetti.a");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let compiled = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-arch",
            arch,
            "-fobjc-arc",
            "-O2",
            "-mmacosx-version-min=12.0",
            "-c",
            "native/confetti.m",
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("run Apple compiler");
    assert!(compiled.success(), "compile native confetti renderer");
    let archived = Command::new("xcrun")
        .args(["ar", "rcs"])
        .arg(&archive)
        .arg(&object)
        .status()
        .expect("run Apple archiver");
    assert!(archived.success(), "archive native confetti renderer");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=companion_confetti");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=QuartzCore");
}
