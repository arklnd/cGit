fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The release workflow builds with `--target <triple>` and names its archives after that
    // triple, so the running binary knows which archive is its own.
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=CGIT_TARGET={target}");
}
