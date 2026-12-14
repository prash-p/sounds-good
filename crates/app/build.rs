//! On macOS, embeds `Info.plist` in the executable itself.
//!
//! macOS only asks for permission to capture system audio if the program
//! says why it wants it (`NSAudioCaptureUsageDescription`). An app bundle
//! carries that in its `Info.plist`; embedding the same file in the binary
//! lets the bare executable carry it too.

use std::path::PathBuf;

fn main() {
    let plist = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/macos/Info.plist");
    println!("cargo:rerun-if-changed=build.rs");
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
