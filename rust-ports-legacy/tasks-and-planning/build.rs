fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // MSVC can emit a PDB even with Rust debug info disabled.
        println!("cargo:rustc-link-arg=/DEBUG:NONE");
    }
}
