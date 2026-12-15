fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("-windows-msvc") {
        // The protected audio engine refuses DLLs with an embedded manifest,
        // so make sure the linker writes none.
        println!("cargo:rustc-cdylib-link-arg=/MANIFEST:NO");
        // "DllCanUnloadNow should be PRIVATE": only matters to programs that
        // link against the DLL, which nothing does.
        println!("cargo:rustc-cdylib-link-arg=/IGNORE:4104");
    }
    version_resource();
}

/// The name and version Explorer shows for the DLL, and that code signing
/// checks. Built on Windows only, where the resource compiler is.
fn version_resource() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") || !cfg!(windows) {
        return;
    }
    let mut resources = winresource::WindowsResource::new();
    resources
        .set("ProductName", "Sounds Good")
        .set("FileDescription", "Sounds Good audio processing object")
        .set("OriginalFilename", "sounds_good_apo.dll")
        .set("LegalCopyright", "MIT licence");
    // Without the Windows SDK the DLL still builds, only plainer.
    if let Err(e) = resources.compile() {
        println!("cargo:warning=no version information in the DLL: {e}");
    }
}
