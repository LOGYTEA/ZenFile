//! Embeds `assets/zenfile.ico` as the Windows executable icon.
//!
//! Without a compiled resource the .exe shows the generic application glyph in
//! Explorer, on the taskbar and in Alt+Tab, even though the tray loads the same
//! artwork from disk. `rustc-link-arg` hands the MSVC linker a .res produced by
//! the Windows SDK's `rc.exe`; on machines without the SDK we degrade quietly.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| manifest.clone());
    let ico = root.join("assets").join("zenfile.ico");
    let rc = root.join("assets").join("zenfile.rc");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed={}", rc.display());
    if !cfg!(windows) || !ico.exists() || !rc.exists() {
        return;
    }

    let mut candidates: Vec<String> = vec!["rc.exe".to_string()];
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(&kits) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        found.sort();
        // Newest SDK version sorts last; prefer it over a bare PATH lookup.
        for p in found.into_iter().rev() {
            candidates.insert(0, p.to_string_lossy().into_owned());
        }
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("zenfile_icon.res");
    for exe in &candidates {
        let result = Command::new(exe)
            .arg("/nologo")
            .arg(format!("/fo{}", out.display()))
            .arg(&rc)
            .current_dir(&root)
            .output();
        if let Ok(o) = result {
            if o.status.success() && out.exists() {
                println!("cargo:rustc-link-arg={}", out.display());
                return;
            }
        }
    }
    println!("cargo:warning=Windows resource compiler unavailable; exe icon not embedded");
}
