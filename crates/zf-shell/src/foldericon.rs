//! Real Windows per-folder icon customization via `desktop.ini`.
//!
//! Explorer reads `[.ShellClassInfo] IconResource=<file>,<index>` from a
//! folder's `desktop.ini`, but only when both the ini and the folder carry
//! the SYSTEM attribute. `apply` writes such a file in UTF-16LE (with BOM),
//! sets the attributes and pokes Explorer with `SHChangeNotify`. `reset`
//! removes only files we created (identified by the `;ZenFileIcon=1` marker)
//! and leaves any user-owned `desktop.ini` untouched.
//!
//! Win32 calls live behind `#[cfg(windows)]`; non-Windows targets get stubs.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct IconInfo {
    pub file: String,
    pub index: i32,
    pub custom: bool,
}

impl Default for IconInfo {
    fn default() -> Self {
        IconInfo {
            file: DEFAULT_FILE.to_string(),
            index: 3,
            custom: false,
        }
    }
}

const DEFAULT_FILE: &str = r"%SystemRoot%\System32\shell32.dll";
const MARKER: &str = ";ZenFileIcon=1";
const MARKER_LC: &str = ";zenfileicon=1";

/// ~8 ready-made system icons plus one from imageres.dll.
pub fn presets() -> Vec<(&'static str, String, i32)> {
    let dll = DEFAULT_FILE.to_string();
    let ir = r"%SystemRoot%\System32\imageres.dll".to_string();
    vec![
        ("默认", dll.clone(), 3),
        ("打开", dll.clone(), 4),
        ("硬盘", dll.clone(), 8),
        ("网络", dll.clone(), 15),
        ("文档", dll.clone(), 16),
        ("图片", dll.clone(), 27),
        ("音乐", dll.clone(), 42),
        ("收藏", dll.clone(), 137),
        ("系统", ir, 3),
    ]
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn read(path: &Path) -> IconInfo {
    // A regular file can never own a per-folder icon. desktop.ini is only
    // meaningful inside a directory, so never report a custom icon for one.
    if !path.is_dir() {
        return IconInfo::default();
    }
    let Ok(bytes) = std::fs::read(path.join("desktop.ini")) else {
        return IconInfo::default();
    };
    let text = decode_ini(&bytes);
    let lc = text.to_ascii_lowercase();
    let marker = lc.contains(MARKER_LC);
    let has_resource = lc.lines().any(|l| l.trim_start().starts_with("iconresource="));
    if let Some((file, index)) = parse_ini(&text) {
        // A custom icon is one we own (marker) or an explicit IconResource set
        // by any other tool. Legacy-only entries without a marker fall back to
        // the default so we never claim a plain desktop.ini as our own.
        if marker || has_resource {
            return IconInfo { file, index, custom: true };
        }
    }
    IconInfo::default()
}

#[cfg(not(windows))]
pub fn read(_path: &Path) -> IconInfo {
    IconInfo::default()
}

/// Cheap check used by the thumbnail layer: does this directory currently
/// carry a custom `desktop.ini` icon? Files and non-Windows targets are always
/// `false`. Kept as a short-circuit so the (disk-touching) `read` only runs
/// for real directories on Windows.
pub fn is_custom(path: &Path) -> bool {
    cfg!(windows) && path.is_dir() && read(path).custom
}

/// Cheap, allocation-light fingerprint of a folder's `desktop.ini`.
///
/// The Shell caches per-folder icons per process, so after `apply`/`reset`
/// rewrites a `desktop.ini` the thumbnail layer must be forced to re-render
/// even when the directory's own mtime did not move. Folding this hash into
/// `ThumbCache`'s stamp guarantees that: any change to the ini's bytes or
/// modified time changes the stamp and invalidates the cached texture.
///
/// Returns 0 when the path is not a directory or has no `desktop.ini`, which
/// keeps the common case (a plain folder) a single cheap `stat`. Uses only
/// `std`, so it compiles on every target (no Win32 behind `#[cfg(windows)]`).
pub fn icon_stamp(path: &Path) -> u64 {
    if !path.is_dir() { return 0; }
    let ini = path.join("desktop.ini");
    let Ok(meta) = std::fs::metadata(&ini) else { return 0; };
    let modified = meta.modified().ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let content = std::fs::read(&ini).unwrap_or_default();
    // FNV-1a over the modified time then the file bytes.
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = (OFFSET ^ modified).wrapping_mul(PRIME);
    for b in content {
        h = (h ^ b as u64).wrapping_mul(PRIME);
    }
    h
}

#[cfg(windows)]
pub fn apply(path: &Path, file: &str, index: i32) -> Result<(), String> {
    if !path.is_dir() {
        return Err("目标不是文件夹，无法设置文件夹图标".into());
    }
    let content = format!(
        "[.ShellClassInfo]\r\nIconResource={},{}\r\n{}\r\n[ViewState]\r\nMode=\r\nVid=\r\nFolderType=Generic\r\n",
        expand_env(file),
        index,
        MARKER,
    );
    let ini = path.join("desktop.ini");
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE]; // UTF-16LE BOM
    for unit in content.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }

    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_SYSTEM,
    };
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    };
    let w_ini = wide(&ini);
    let w_dir = wide(path);
    unsafe {
        // A previous run left desktop.ini Hidden+System (and a user may have
        // made it read-only). Clear it first or the overwrite silently fails
        // while the UI still reports success.
        if ini.exists() { SetFileAttributesW(w_ini.as_ptr(), FILE_ATTRIBUTE_NORMAL); }
    }
    std::fs::write(&ini, &bytes).map_err(|e| format!("写入 desktop.ini 失败：{e}"))?;

    unsafe {
        // desktop.ini must be Hidden + System for Explorer to honour it.
        if SetFileAttributesW(w_ini.as_ptr(), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) == 0 {
            return Err("设置 desktop.ini 属性失败（需要权限）".into());
        }
        // The folder itself must be System; preserve every other attribute.
        let cur = GetFileAttributesW(w_dir.as_ptr());
        let mut next = if cur == u32::MAX { FILE_ATTRIBUTE_SYSTEM } else { cur | FILE_ATTRIBUTE_SYSTEM };
        if next == 0 { next = FILE_ATTRIBUTE_NORMAL; }
        if SetFileAttributesW(w_dir.as_ptr(), next) == 0 {
            return Err("设置文件夹系统属性失败（需要权限）".into());
        }
        notify(path);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply(_path: &Path, _file: &str, _index: i32) -> Result<(), String> {
    Err("仅 Windows 支持文件夹图标设置".into())
}

#[cfg(windows)]
pub fn reset(path: &Path) -> Result<(), String> {
    let ini = path.join("desktop.ini");
    let Ok(bytes) = std::fs::read(&ini) else {
        return Ok(()); // no desktop.ini -> nothing of ours to remove
    };
    let text = decode_ini(&bytes);
    if !text.to_ascii_lowercase().contains(MARKER_LC) {
        return Ok(()); // belongs to the user / another tool: never delete
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_SYSTEM,
    };
    // Hidden+System files can be undeletable on some volumes; clear first.
    let w_ini: Vec<u16> = ini.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe { SetFileAttributesW(w_ini.as_ptr(), FILE_ATTRIBUTE_NORMAL); }
    std::fs::remove_file(&ini).map_err(|e| format!("删除 desktop.ini 失败：{e}"))?;


    let w_dir: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let cur = GetFileAttributesW(w_dir.as_ptr());
        if cur != u32::MAX {
            let mut next = cur & !FILE_ATTRIBUTE_SYSTEM; // clear ONLY the system bit
            if next == 0 { next = FILE_ATTRIBUTE_NORMAL; }
            SetFileAttributesW(w_dir.as_ptr(), next);
        }
        notify(path);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn reset(_path: &Path) -> Result<(), String> {
    Err("仅 Windows 支持文件夹图标重置".into())
}

/// Poke Explorer to re-read a folder's `desktop.ini` immediately.
///
/// The old bare `SHCNE_ASSOCCHANGED / SHCNF_IDLIST` call only flushed file
/// associations; Explorer kept showing its cached generic folder icon until
/// the process was restarted. Path-level `SHCNE_UPDATEDIR` / `SHCNE_UPDATEITEM`
/// notifications with `SHCNF_FLUSH` force the shell to drop the cached icon
/// for this exact folder (and its parent, which draws the list entry) and
/// re-read the ini right away. Both the folder and its parent are signalled;
/// the ini itself is signalled too so an edited `IconResource` is picked up.
#[cfg(windows)]
fn notify(path: &Path) {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM,
        SHCNF_FLUSH, SHCNF_IDLIST, SHCNF_PATHW,
    };
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    };
    // Keep every wide buffer alive for the duration of its SHChangeNotify call.
    let w_dir = wide(path);
    let w_parent = path.parent().map(wide);
    let ini = path.join("desktop.ini");
    let w_ini = wide(&ini);
    let null: *const c_void = std::ptr::null();
    let flags = SHCNF_PATHW | SHCNF_FLUSH;
    unsafe {
        // The folder itself: both "directory changed" and "item changed".
        SHChangeNotify(SHCNE_UPDATEDIR as i32, flags, w_dir.as_ptr() as *const c_void, null);
        SHChangeNotify(SHCNE_UPDATEITEM as i32, flags, w_dir.as_ptr() as *const c_void, null);
        // The parent, so the folder's own list entry is repainted.
        if let Some(ref p) = w_parent {
            SHChangeNotify(SHCNE_UPDATEDIR as i32, flags, p.as_ptr() as *const c_void, null);
            SHChangeNotify(SHCNE_UPDATEITEM as i32, flags, p.as_ptr() as *const c_void, null);
        }
        // The desktop.ini itself, so a changed IconResource line is re-read.
        SHChangeNotify(SHCNE_UPDATEITEM as i32, flags, w_ini.as_ptr() as *const c_void, null);
        // Global association flush (SHCNF_IDLIST == 0; both items must be NULL).
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST | SHCNF_FLUSH, null, null);
    }
}

/// Decode a desktop.ini: UTF-16LE (with BOM) or UTF-8 / ANSI fallback.
#[cfg(windows)]
fn decode_ini(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let start = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

/// Prefer `IconResource=<file>,<index>`; fall back to `IconFile=` + `IconIndex=`.
#[cfg(windows)]
fn parse_ini(text: &str) -> Option<(String, i32)> {
    let mut legacy_file: Option<String> = None;
    let mut legacy_index = 0i32;
    for raw in text.lines() {
        let line = raw.trim().trim_end_matches('\r');
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim().to_ascii_lowercase().as_str() {
            "iconresource" => {
                if let Some((f, i)) = value.rsplit_once(',') {
                    if let Ok(idx) = i.trim().parse::<i32>() {
                        return Some((f.trim().to_string(), idx));
                    }
                }
            }
            "iconfile" => legacy_file = Some(value.trim().to_string()),
            "iconindex" => {
                if let Ok(idx) = value.trim().parse::<i32>() { legacy_index = idx; }
            }
            _ => {}
        }
    }
    legacy_file.map(|f| (f, legacy_index))
}

/// Expand `%SystemRoot%` / `%WINDIR%` (case-insensitive) using the environment.
#[cfg(windows)]
fn expand_env(file: &str) -> String {
    let mut out = file.to_string();
    for (token, var) in [("%systemroot%", "SystemRoot"), ("%windir%", "WINDIR")] {
        let Ok(val) = std::env::var(var) else { continue };
        let lower = out.to_ascii_lowercase(); // byte length preserved
        let mut rebuilt = String::new();
        let mut last = 0usize;
        while let Some(rel) = lower[last..].find(token) {
            let start = last + rel;
            rebuilt.push_str(&out[last..start]);
            rebuilt.push_str(&val);
            last = start + token.len();
        }
        rebuilt.push_str(&out[last..]);
        out = rebuilt;
    }
    out
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Exercises the real desktop.ini write/read/reset round-trip on a temp
    /// folder, and asserts that a FILE inside it is never mistaken for a
    /// customizable folder (the reported "判定异常").
    #[test]
    fn icon_roundtrip_and_file_discrimination() {
        let dir = std::env::temp_dir()
            .join(format!("zf_icon_roundtrip_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp folder");
        assert!(!is_custom(&dir), "a plain folder must not report a custom icon");

        let (file, index) = {
            let p = presets();
            (p[0].1.clone(), p[0].2)
        };
        apply(&dir, &file, index).expect("apply folder icon");
        let info = read(&dir);
        assert!(info.custom, "written desktop.ini must be detected as custom");
        assert_eq!(info.index, index);
        assert!(info.file.to_ascii_lowercase().contains("shell32.dll"));
        assert!(is_custom(&dir));

        let f = dir.join("sample.txt");
        std::fs::write(&f, b"x").expect("write sample file");
        assert!(!is_custom(&f), "a file must never be treated as a folder");
        assert!(!read(&f).custom);

        reset(&dir).expect("reset folder icon");
        assert!(!is_custom(&dir), "reset must restore the default");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
