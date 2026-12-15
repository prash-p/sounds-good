fn main() {
    // The protected audio engine refuses DLLs with an embedded manifest, so
    // make sure the linker writes none.
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("-windows-msvc") {
        println!("cargo:rustc-cdylib-link-arg=/MANIFEST:NO");
    }
}
