//! Pack `dist/ZenFile` into one opaque blob inside OUT_DIR.
//!
//! The setup binary is a true single-file installer: no external payload, no
//! side-by-side directory. `dist/ZenFile` stays the ONE permitted build tree;
//! this script only reads it and writes intermediates into Cargo's OUT_DIR,
//! which lives outside the workspace (see .cargo/config.toml).

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return; };
    let mut items: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| e.file_name());
    for e in items {
        let p = e.path();
        if p.is_dir() {
            collect(root, &p, out);
        } else {
            let rel = p.strip_prefix(root).unwrap_or(&p)
                .to_string_lossy().replace('\\', "/");
            // Never pack a previous installer into itself.
            if rel.eq_ignore_ascii_case("ZenFileSetup.exe") { continue; }
            out.push((rel, p));
        }
    }
}

fn main() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dist = manifest.join("../../dist/ZenFile");
    println!("cargo:rerun-if-changed={}", dist.display());
    println!("cargo:rerun-if-changed={}", manifest.join("build.rs").display());

    let mut files = Vec::new();
    collect(&dist, &dist, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!files.is_empty(), "dist/ZenFile is empty - run tools/build_dist.py release first");

    // Every file is stored deflated. The tree is mostly machine code, which
    // shrinks to ~34%, so the installer binary drops from ~16 MB to ~7 MB.
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    let mut buf = Vec::with_capacity(7 * 1024 * 1024);
    buf.extend_from_slice(b"ZFSETUP2");
    buf.extend_from_slice(&(files.len() as u32).to_le_bytes());
    let mut raw_total = 0usize;
    for (rel, abs) in &files {
        let data = fs::read(abs).unwrap_or_else(|e| panic!("read {}: {e}", abs.display()));
        assert!(rel.len() < u16::MAX as usize);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&data).expect("deflate payload");
        let packed = enc.finish().expect("finish deflate");
        raw_total += data.len();
        buf.extend_from_slice(&(rel.len() as u16).to_le_bytes());
        buf.extend_from_slice(rel.as_bytes());
        buf.extend_from_slice(&(data.len() as u64).to_le_bytes());
        buf.extend_from_slice(&(packed.len() as u64).to_le_bytes());
        buf.extend_from_slice(&packed);
    }

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("zf_payload.bin");
    let mut f = fs::File::create(&out).expect("create payload");
    f.write_all(&buf).expect("write payload");
    println!("cargo:rustc-env=ZF_PAYLOAD_FILES={}", files.len());
    println!("cargo:rustc-env=ZF_PAYLOAD_BYTES={}", buf.len());
    println!("cargo:warning=setup payload: {} files / {:.2} MiB -> {:.2} MiB packed",
             files.len(), raw_total as f64 / 1048576.0,
             buf.len() as f64 / 1048576.0);

    embed_exe_icon();
}

/// Embed assets/zenfile_setup.ico as the PE icon so Explorer, the taskbar and
/// Alt+Tab show the installer's own mark (yellow folder + blue badge) instead
/// of the generic application glyph. `with_icon()` alone only sets the
/// runtime window icon; it does not change the .exe resource.
fn embed_exe_icon() {
    if !cfg!(windows) { return; }
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../..").canonicalize().unwrap_or_else(|_| PathBuf::from("."));
    let ico = root.join("assets").join("zenfile_setup.ico");
    let rc = root.join("assets").join("zenfile_setup.rc");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed={}", rc.display());
    if !ico.exists() || !rc.exists() { return; }

    let mut candidates: Vec<String> = vec!["rc.exe".to_string()];
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(&kits) {
        let mut found: Vec<PathBuf> = entries.flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        found.sort();
        for p in found.into_iter().rev() {
            candidates.insert(0, p.to_string_lossy().into_owned());
        }
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("zenfile_setup_icon.res");
    for exe in &candidates {
        if let Ok(o) = Command::new(exe)
            .arg("/nologo")
            .arg(format!("/fo{}", out.display()))
            .arg(&rc)
            .current_dir(&root)
            .output()
        {
            if o.status.success() && out.exists() {
                println!("cargo:rustc-link-arg={}", out.display());
                return;
            }
        }
    }
    println!("cargo:warning=Windows resource compiler unavailable; setup exe icon not embedded");
}
