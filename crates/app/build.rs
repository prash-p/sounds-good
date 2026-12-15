//! On macOS, embeds `Info.plist` in the executable itself; on Windows, the
//! program's icon, name and version.
//!
//! macOS only asks for permission to capture system audio if the program
//! says why it wants it (`NSAudioCaptureUsageDescription`). An app bundle
//! carries that in its `Info.plist`; embedding the same file in the binary
//! lets the bare executable carry it too.

use std::path::PathBuf;

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

fn main() {
    windows_resources();
    let plist = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/macos/Info.plist");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed={}", plist.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let text = std::fs::read_to_string(&plist)
        .expect("packaging/macos/Info.plist")
        .replace("@VERSION@", &std::env::var("CARGO_PKG_VERSION").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("Info.plist");
    std::fs::write(&out, text).expect("writing Info.plist");
    println!(
        "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        out.display()
    );
}

/// The icon Explorer shows for the program, and the name and version that
/// Task Manager and the list of startup apps show (and that code signing
/// checks). Built on Windows only, where the resource compiler is.
fn windows_resources() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") || !cfg!(windows) {
        return;
    }
    let ico = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("sounds-good.ico");
    std::fs::write(&ico, icon::ico(&[16, 20, 24, 32, 40, 48, 64, 256], icon::ON_COLOR)).expect("writing the icon");
    let mut resources = winresource::WindowsResource::new();
    resources
        .set_icon(&ico.to_string_lossy())
        .set("ProductName", "Sounds Good")
        .set("FileDescription", "Sounds Good")
        .set("OriginalFilename", "sounds-good.exe")
        .set("LegalCopyright", "MIT licence");
    // Without the Windows SDK the program still builds, only plainer.
    if let Err(e) = resources.compile() {
        println!("cargo:warning=no icon or version information in the program: {e}");
    }
}
