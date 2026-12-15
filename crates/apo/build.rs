fn main() {
    // The protected audio engine refuses DLLs with an embedded manifest, so
    // make sure the linker writes none.
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("-windows-msvc") {
        println!("cargo:rustc-cdylib-link-arg=/MANIFEST:NO");
        // "DllCanUnloadNow should be PRIVATE": only matters to programs that
        // link against the DLL, which nothing does.
        println!("cargo:rustc-cdylib-link-arg=/IGNORE:4104");
    }
}
