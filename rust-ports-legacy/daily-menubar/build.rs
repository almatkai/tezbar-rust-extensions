use std::{env, path::PathBuf, process::Command};

fn run(command: &mut Command) {
    assert!(command.status().expect("start Apple build tool").success());
}

fn main() {
    println!("cargo:rerun-if-changed=native");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let object = out.join("services.o");
    let archive = out.join("libdaily_services.a");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    run(Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-arch",
            arch,
            "-fobjc-arc",
            "-fblocks",
            "-O2",
            "-mmacosx-version-min=12.0",
            "-c",
            "native/services.m",
            "-o",
        ])
        .arg(&object));
    run(Command::new("xcrun")
        .arg("ar")
        .arg("crs")
        .arg(&archive)
        .arg(&object));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=daily_services");
    for framework in ["Foundation", "EventKit", "CoreLocation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    let plist = root.join("native/Info.plist");
    for bin in ["flow", "menubar-calendar"] {
        println!(
            "cargo:rustc-link-arg-bin={bin}=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist.display()
        );
    }
}
