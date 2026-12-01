//! Real Windows per-folder icon customization via `desktop.ini`.
//!
//! Explorer reads `[.ShellClassInfo] IconResource=<file>,<index>` from a
//! folder's `desktop.ini`, but only when both the ini and the folder carry
//! the SYSTEM attribute. `apply` merges only its owned keys, preserving all
//! other bytes, sections, encoding and line endings. Before the first change
//! it stores an exact original snapshot in a hidden ZenFile backup; a failed
//! backup prevents the overwrite. `reset` requires both that snapshot and the
//! `;ZenFileIcon=1` marker, then restores the original bytes (or recycles only
//! a desktop.ini that did not exist before). User-owned files are never deleted.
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
// Lossless INI merging and ZenFile-owned rollback snapshots
// ---------------------------------------------------------------------------

const BACKUP_NAME: &str = "desktop.ini.zenfile-backup";
const BACKUP_MAGIC: &str = "ZFINIBK1";
const SHELL_CLASS_INFO: &str = ".shellclassinfo";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct IniEncoding {
    bom: &'static [u8],
    width: u8,
}

impl IniEncoding {
    fn detect(bytes: &[u8]) -> Self {
        if bytes.starts_with(&[0xFF, 0xFE]) {
            Self {
                bom: &[0xFF, 0xFE],
                width: 2,
            }
        } else if bytes.starts_with(&[0xFE, 0xFF]) {
            Self {
                bom: &[0xFE, 0xFF],
                width: 2,
            }
        } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            Self {
                bom: &[0xEF, 0xBB, 0xBF],
                width: 1,
            }
        } else if bytes.len() >= 16
            && bytes.len() % 2 == 0
            && bytes[..bytes.len().min(256)]
                .chunks_exact(2)
                .filter(|pair| pair[1] == 0)
                .count()
                * 3
                >= bytes.len().min(256) / 2
        {
            Self { bom: &[], width: 2 }
        } else {
            Self { bom: &[], width: 1 }
        }
    }

    fn new_file() -> Self {
        Self {
            bom: &[0xFF, 0xFE],
            width: 2,
        }
    }
}

/// Split without decoding untouched lines: legacy ANSI bytes must survive a
/// merge even when they are not valid UTF-8.
fn ini_lines(bytes: &[u8], encoding: IniEncoding) -> Vec<(&[u8], String, bool)> {
    let mut lines = Vec::new();
    let little_endian = encoding.bom != [0xFE, 0xFF];
    let mut start = encoding.bom.len();
    while start < bytes.len() {
        let mut end = start;
        let mut has_newline = false;
        if encoding.width == 2 {
            while end + 1 < bytes.len() {
                let newline = if little_endian {
                    bytes[end] == b'\n' && bytes[end + 1] == 0
                } else {
                    bytes[end] == 0 && bytes[end + 1] == b'\n'
                };
                if newline {
                    end += 2;
                    has_newline = true;
                    break;
                }
                end += 2;
            }
        } else {
            while end < bytes.len() {
                if bytes[end] == b'\n' {
                    end += 1;
                    has_newline = true;
                    break;
                }
                end += 1;
            }
        }
        let raw = &bytes[start..end];
        let body_len = raw.len().saturating_sub(if has_newline {
            let unit = usize::from(encoding.width);
            let has_cr = raw.len() >= 2 * unit && {
                let previous = &raw[raw.len() - 2 * unit..raw.len() - unit];
                if little_endian {
                    previous == [b'\r', 0]
                } else {
                    previous == [0, b'\r']
                }
            };
            unit * if has_cr { 2 } else { 1 }
        } else {
            0
        });
        let body = &raw[..body_len];
        let syntax = if encoding.width == 2 {
            body.chunks_exact(2)
                .map(|pair| {
                    let unit = if little_endian {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    };
                    char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')
                })
                .collect()
        } else {
            String::from_utf8_lossy(body).into_owned()
        };
        lines.push((raw, syntax, has_newline));
        start = end;
    }
    lines
}

fn section_name(line: &str) -> Option<&str> {
    let line = line.trim();
    line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
}

fn owned_shell_line(line: &str) -> bool {
    let line = line.trim();
    line.eq_ignore_ascii_case(MARKER)
        || line.split_once('=').is_some_and(|(key, _)| {
            key.trim().eq_ignore_ascii_case("IconResource")
                || key.trim().eq_ignore_ascii_case("IconFile")
        })
}

fn has_zenfile_marker(bytes: &[u8]) -> bool {
    let encoding = IniEncoding::detect(bytes);
    let mut in_shell_class = false;
    ini_lines(bytes, encoding).into_iter().any(|(_, line, _)| {
        if let Some(section) = section_name(&line) {
            in_shell_class = section.eq_ignore_ascii_case(SHELL_CLASS_INFO);
        }
        in_shell_class && line.trim().eq_ignore_ascii_case(MARKER)
    })
}

fn has_icon_resource(bytes: &[u8]) -> bool {
    let encoding = IniEncoding::detect(bytes);
    let mut in_shell_class = false;
    ini_lines(bytes, encoding).into_iter().any(|(_, line, _)| {
        if let Some(section) = section_name(&line) {
            in_shell_class = section.eq_ignore_ascii_case(SHELL_CLASS_INFO);
        }
        in_shell_class
            && line
                .split_once('=')
                .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("IconResource"))
    })
}

fn encode_utf8(text: &str) -> Result<Vec<u8>, String> {
    Ok(text.as_bytes().to_vec())
}

fn encode_ini_text(
    encoding: IniEncoding,
    text: &str,
    ansi: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    if encoding.width == 2 {
        if encoding.bom == [0xFE, 0xFF] {
            Ok(text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        } else {
            Ok(text.encode_utf16().flat_map(u16::to_le_bytes).collect())
        }
    } else if encoding.bom == [0xEF, 0xBB, 0xBF] {
        encode_utf8(text)
    } else {
        // A BOM-less byte stream is treated as ANSI on Windows. The caller
        // supplies the code-page encoder; tests use UTF-8 as that encoder.
        ansi(text)
    }
}

fn ini_newline(raw: &[u8], encoding: IniEncoding) -> &'static str {
    if encoding.width == 2 {
        if encoding.bom == [0xFE, 0xFF] {
            if raw.ends_with(&[0, 0x0D, 0, 0x0A]) {
                "\r\n"
            } else if raw.ends_with(&[0, 0x0A]) {
                "\n"
            } else if raw.ends_with(&[0, 0x0D]) {
                "\r"
            } else {
                ""
            }
        } else if raw.ends_with(&[0x0D, 0x00, 0x0A, 0x00]) {
            "\r\n"
        } else if raw.ends_with(&[0x0A, 0x00]) {
            "\n"
        } else if raw.ends_with(&[0x0D, 0x00]) {
            "\r"
        } else {
            ""
        }
    } else if raw.ends_with(b"\r\n") {
        "\r\n"
    } else if raw.ends_with(b"\n") {
        "\n"
    } else if raw.ends_with(b"\r") {
        "\r"
    } else {
        ""
    }
}

fn merge_ini(
    original: &[u8],
    file: &str,
    index: i32,
    ansi: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(Vec<u8>, bool), String> {
    let encoding = if original.is_empty() {
        IniEncoding::new_file()
    } else {
        IniEncoding::detect(original)
    };
    let lines = ini_lines(original, encoding);
    let had_lines = !lines.is_empty();
    let newline = lines
        .iter()
        .find(|(_, _, eol)| *eol)
        .map(|(raw, _, _)| ini_newline(raw, encoding))
        .filter(|newline| !newline.is_empty())
        .unwrap_or("\r\n");
    let generated = format!("IconResource={file},{index}{newline}{MARKER}{newline}");
    let mut out = encoding.bom.to_vec();
    let mut current_section = String::new();
    let mut inserted = false;
    for (raw, line, has_newline) in lines {
        if let Some(section) = section_name(&line) {
            current_section = section.to_ascii_lowercase();
        }
        if current_section == SHELL_CLASS_INFO {
            if owned_shell_line(&line) {
                continue;
            }
            out.extend_from_slice(raw);
            if !inserted {
                if !has_newline {
                    out.extend_from_slice(&encode_ini_text(encoding, newline, ansi)?);
                }
                out.extend_from_slice(&encode_ini_text(encoding, &generated, ansi)?);
                inserted = true;
            }
        } else {
            out.extend_from_slice(raw);
        }
    }
    if !inserted {
        if had_lines && !out.is_empty()
            && !out.ends_with(encode_ini_text(encoding, newline, ansi)?.as_slice())
        {
            out.extend_from_slice(&encode_ini_text(encoding, newline, ansi)?);
        }
        let section = format!("[.ShellClassInfo]{newline}{generated}");
        out.extend_from_slice(&encode_ini_text(encoding, &section, ansi)?);
    }
    let changed = out != original;
    Ok((out, changed))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Backup {
    existed: bool,
    ini_attributes: u32,
    directory_system: bool,
    original: Vec<u8>,
}

impl Backup {
    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = BACKUP_MAGIC.as_bytes().to_vec();
        out.push(u8::from(self.existed));
        out.extend_from_slice(&self.ini_attributes.to_le_bytes());
        out.push(u8::from(self.directory_system));
        out.extend_from_slice(&(self.original.len() as u64).to_le_bytes());
        out.extend_from_slice(&self.original);
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let invalid = || "ZenFile 图标备份无效".to_string();
        // Header is MAGIC(8) + existed(1) + attributes(4) + directory_system(1)
        // + length(8) = 22 bytes; an empty `original` is a valid snapshot.
        if bytes.len() < 22 || &bytes[..8] != BACKUP_MAGIC.as_bytes() {
            return Err(invalid());
        }
        let existed = match bytes[8] {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        };
        let ini_attributes = u32::from_le_bytes(bytes[9..13].try_into().map_err(|_| invalid())?);
        let directory_system = match bytes[13] {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        };
        let len = u64::from_le_bytes(bytes[14..22].try_into().map_err(|_| invalid())?);
        let len = usize::try_from(len).map_err(|_| invalid())?;
        if bytes.len() - 22 != len || (!existed && len != 0) {
            return Err(invalid());
        }
        Ok(Self {
            existed,
            ini_attributes,
            directory_system,
            original: bytes[22..].to_vec(),
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
enum ResetContents {
    Leave,
    Remove,
    Restore(Vec<u8>),
}

fn reset_contents(current: &[u8], backup: &Backup) -> ResetContents {
    if !has_zenfile_marker(current) {
        ResetContents::Leave
    } else if backup.existed {
        ResetContents::Restore(backup.original.clone())
    } else {
        ResetContents::Remove
    }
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
    let marker = has_zenfile_marker(&bytes);
    let has_resource = has_icon_resource(&bytes);
    let text = decode_ini(&bytes);
    if let Some((file, index)) = parse_ini(&text) {
        // A custom icon is one we own (marker) or an explicit IconResource set
        // by any other tool. Legacy-only entries without a marker fall back to
        // the default so we never claim a plain desktop.ini as our own.
        if marker || has_resource {
            return IconInfo {
                file,
                index,
                custom: true,
            };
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
    if !path.is_dir() {
        return 0;
    }
    let ini = path.join("desktop.ini");
    let Ok(meta) = std::fs::metadata(&ini) else {
        return 0;
    };
    let modified = meta
        .modified()
        .ok()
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
fn file_attributes(path: &Path) -> Result<u32, String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let value =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetFileAttributesW(wide.as_ptr()) };
    if value == u32::MAX {
        Err(format!(
            "读取文件属性失败：{}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(value)
    }
}

#[cfg(windows)]
fn set_file_attributes(path: &Path, attributes: u32) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(wide.as_ptr(), attributes)
    };
    if ok == 0 {
        Err(format!(
            "设置文件属性失败：{}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn encode_ansi(text: &str) -> Result<Vec<u8>, String> {
    use std::os::windows::ffi::OsStrExt;
    // WideCharToMultiByte: (CodePage, dwFlags, lpWideCharStr, cchWideChar,
    //                     lpMultiByteStr, cbMultiByte, lpDefaultChar, lpUsedDefaultChar)
    type Convert = unsafe extern "system" fn(
        u32, u32, *const u16, i32, *mut u8, i32, *const u8, *mut i32,
    ) -> i32;
    let wide: Vec<u16> = std::ffi::OsStr::new(text).encode_wide().collect();
    if wide.is_empty() {
        return Ok(Vec::new());
    }
    // windows-sys' Globalization feature is intentionally not enabled by this
    // crate. Resolve the stable kernel32 export without changing dependencies.
    let kernel = unsafe { libloading::Library::new("kernel32.dll") }
        .map_err(|e| format!("加载 desktop.ini 编码支持失败：{e}"))?;
    // `kernel` is declared first so it outlives (and is dropped after) `convert`.
    let convert: libloading::Symbol<Convert> = unsafe { kernel.get(b"WideCharToMultiByte\0") }
        .map_err(|e| format!("加载 desktop.ini 编码支持失败：{e}"))?;
    let len = unsafe {
        convert(
            0,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if len == 0 {
        return Err("转换 desktop.ini 编码失败".into());
    }
    let mut out = vec![0; len as usize];
    let written = unsafe {
        convert(
            0,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            out.as_mut_ptr(),
            len,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if written == 0 {
        return Err("转换 desktop.ini 编码失败".into());
    }
    out.truncate(written as usize);
    Ok(out)
}

#[cfg(windows)]
fn ensure_backup(path: &Path, snapshot: &Backup) -> Result<Backup, String> {
    use std::io::Write;
    let backup_path = path.join(BACKUP_NAME);
    match std::fs::read(&backup_path) {
        Ok(bytes) => Backup::decode(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // create_new is deliberate: never replace another process's or a
            // user's file at the reserved backup path.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&backup_path)
                .map_err(|e| format!("创建 desktop.ini 备份失败：{e}"))?;
            if let Err(e) = file
                .write_all(&snapshot.encode()?)
                .and_then(|_| file.sync_all())
            {
                let _ = trash::delete(&backup_path);
                return Err(format!("写入 desktop.ini 备份失败：{e}"));
            }
            drop(file);
            if let Err(e) = set_file_attributes(
                &backup_path,
                windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN
                    | windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SYSTEM,
            ) {
                return Err(format!("设置 desktop.ini 备份属性失败：{e}"));
            }
            Ok(snapshot.clone())
        }
        Err(e) => Err(format!("读取 desktop.ini 备份失败：{e}")),
    }
}

#[cfg(windows)]
fn atomic_write_ini(ini: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_NORMAL};
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temp = ini.with_file_name(format!(
        ".desktop.ini.zenfile-write-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut previous_attributes = None;
    let result = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| format!("创建 desktop.ini 临时文件失败：{e}"))?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("写入 desktop.ini 失败：{e}"))?;
        drop(file);
        if ini.exists() {
            previous_attributes = Some(file_attributes(&ini)?);
            let wide: Vec<u16> = ini
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            if unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) } == 0 {
                return Err(format!(
                    "清除 desktop.ini 只读属性失败：{}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        std::fs::rename(&temp, &ini).map_err(|e| format!("替换 desktop.ini 失败：{e}"))
    })();
    if result.is_err() {
        let _ = trash::delete(&temp);
        // Attributes were changed only after the complete temporary file was
        // durable. If replacement then failed, put the original bits back.
        if let Some(attributes) = previous_attributes {
            let _ = set_file_attributes(&ini, attributes);
        }
    }
    result
}

#[cfg(windows)]
fn delete_owned_file(path: &Path) -> Result<(), String> {
    let attributes = file_attributes(path)
        .unwrap_or(windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL);
    let _ = set_file_attributes(path, attributes & !0x1);
    trash::delete(path).map_err(|e| format!("删除 ZenFile 文件失败：{e}"))
}

#[cfg(windows)]
fn restore_directory_system(path: &Path, was_system: bool) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_SYSTEM};
    let current = file_attributes(path)?;
    let next = if was_system {
        current | FILE_ATTRIBUTE_SYSTEM
    } else {
        current & !FILE_ATTRIBUTE_SYSTEM
    };
    let next = if next == 0 {
        FILE_ATTRIBUTE_NORMAL
    } else {
        next
    };
    if next != current {
        set_file_attributes(path, next)?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn apply(path: &Path, file: &str, index: i32) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    if !path.is_dir() {
        return Err("目标不是文件夹，无法设置文件夹图标".into());
    }
    let ini = path.join("desktop.ini");
    let original = match std::fs::read(&ini) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("读取 desktop.ini 失败：{e}")),
    };
    let existed = !original.is_empty() || ini.exists();
    let original_attributes = if existed { file_attributes(&ini)? } else { 0 };
    let directory_system = file_attributes(path)? & FILE_ATTRIBUTE_SYSTEM != 0;
    let (bytes, changed) = merge_ini(&original, &expand_env(file), index, &encode_ansi)?;
    let backup_path = ini.with_file_name(BACKUP_NAME);
    if changed && !backup_path.exists() && has_zenfile_marker(&original) {
        return Err("旧版 ZenFile 图标缺少原始备份，已停止写入以保留可还原性".into());
    }
    if changed {
        ensure_backup(
            path,
            &Backup {
                existed,
                ini_attributes: original_attributes,
                directory_system,
                original,
            },
        )?;
        atomic_write_ini(&ini, &bytes)?;
    }
    if existed {
        let active = original_attributes | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
        if file_attributes(&ini)? != active {
            set_file_attributes(&ini, active)?;
        }
    } else if changed {
        set_file_attributes(&ini, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)?;
    }
    restore_directory_system(path, true)?;
    notify(path);
    Ok(())
}

#[cfg(not(windows))]
pub fn apply(_path: &Path, _file: &str, _index: i32) -> Result<(), String> {
    Err("仅 Windows 支持文件夹图标设置".into())
}

#[cfg(windows)]
pub fn reset(path: &Path) -> Result<(), String> {
    if !path.is_dir() {
        return Ok(());
    }
    let ini = path.join("desktop.ini");
    let current = match std::fs::read(&ini) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取 desktop.ini 失败：{e}")),
    };
    // A missing/replaced marker means this is not the file ZenFile wrote.
    if !has_zenfile_marker(&current) {
        return Ok(());
    }
    let backup_path = ini.with_file_name(BACKUP_NAME);
    let backup = Backup::decode(
        &std::fs::read(&backup_path).map_err(|e| format!("读取 desktop.ini 备份失败：{e}"))?,
    )?;
    match reset_contents(&current, &backup) {
        ResetContents::Leave => return Ok(()),
        ResetContents::Restore(original) => {
            atomic_write_ini(&ini, &original)?;
            set_file_attributes(&ini, backup.ini_attributes)?;
        }
        ResetContents::Remove => delete_owned_file(&ini)?,
    }
    restore_directory_system(path, backup.directory_system)?;
    if backup_path.exists() {
        delete_owned_file(&backup_path)?;
    }
    notify(path);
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
        SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM, SHCNF_FLUSH,
        SHCNF_IDLIST, SHCNF_PATHW,
    };
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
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
        SHChangeNotify(
            SHCNE_UPDATEDIR as i32,
            flags,
            w_dir.as_ptr() as *const c_void,
            null,
        );
        SHChangeNotify(
            SHCNE_UPDATEITEM as i32,
            flags,
            w_dir.as_ptr() as *const c_void,
            null,
        );
        // The parent, so the folder's own list entry is repainted.
        if let Some(ref p) = w_parent {
            SHChangeNotify(
                SHCNE_UPDATEDIR as i32,
                flags,
                p.as_ptr() as *const c_void,
                null,
            );
            SHChangeNotify(
                SHCNE_UPDATEITEM as i32,
                flags,
                p.as_ptr() as *const c_void,
                null,
            );
        }
        // The desktop.ini itself, so a changed IconResource line is re-read.
        SHChangeNotify(
            SHCNE_UPDATEITEM as i32,
            flags,
            w_ini.as_ptr() as *const c_void,
            null,
        );
        // Global association flush (SHCNF_IDLIST == 0; both items must be NULL).
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST | SHCNF_FLUSH,
            null,
            null,
        );
    }
}

/// Decode a desktop.ini: UTF-16 (with BOM) or UTF-8 / ANSI fallback.
#[cfg(windows)]
fn decode_ini(bytes: &[u8]) -> String {
    let encoding = IniEncoding::detect(bytes);
    if encoding.width == 2 {
        let little_endian = encoding.bom != [0xFE, 0xFF];
        let units: Vec<u16> = bytes[encoding.bom.len()..]
            .chunks_exact(2)
            .map(|c| {
                if little_endian {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let start = encoding.bom.len();
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

/// Prefer `IconResource=<file>,<index>`; fall back to `IconFile=` + `IconIndex=`.
#[cfg(windows)]
fn parse_ini(text: &str) -> Option<(String, i32)> {
    let mut legacy_file: Option<String> = None;
    let mut legacy_index = 0i32;
    let mut in_shell_class = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_shell_class = line[1..line.len() - 1].eq_ignore_ascii_case(SHELL_CLASS_INFO);
            continue;
        }
        if !in_shell_class {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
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
                if let Ok(idx) = value.trim().parse::<i32>() {
                    legacy_index = idx;
                }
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
        let Ok(val) = std::env::var(var) else {
            continue;
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn utf16le(text: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    fn merge_bytes(original: &[u8]) -> Vec<u8> {
        merge_ini(original, "C:\\icons\\custom.ico", 7, &encode_utf8)
            .unwrap()
            .0
    }

    #[test]
    fn merge_preserves_unowned_sections_keys_comments_and_legacy_bytes() {
        let original = b"[.ShellClassInfo]\r\nInfoTip=Keep this tip\r\nIconFile=C:\\old.dll\r\nIconIndex=2\r\nLocalizedResourceName=@old.dll,-101\r\n[ViewState]\r\nMode=\r\nVid=\r\nFolderType=Generic\r\n[Other]\r\nIconResource=user,9\r\nRaw=\xFF\r\n";
        let merged = merge_bytes(original);
        let text = String::from_utf8_lossy(&merged);
        assert!(text.starts_with(
            "[.ShellClassInfo]\r\nIconResource=C:\\icons\\custom.ico,7\r\n;ZenFileIcon=1\r\n"
        ));
        assert!(text.contains("InfoTip=Keep this tip\r\n"));
        assert!(text.contains("LocalizedResourceName=@old.dll,-101\r\n"));
        assert!(text.contains("[ViewState]\r\nMode=\r\nVid=\r\nFolderType=Generic\r\n"));
        assert!(text.contains("[Other]\r\nIconResource=user,9\r\nRaw=\u{FFFD}\r\n"));
        assert!(merged.ends_with(b"Raw=\xFF\r\n"));
        assert_eq!(text.matches("IconFile=").count(), 0);
        assert_eq!(text.matches("IconResource=").count(), 2);
    }

    #[test]
    fn repeated_merge_is_byte_identical_and_needs_no_write() {
        let original = b"[.ShellClassInfo]\nInfoTip=Keep\n[ViewState]\nMode=\n";
        let once = merge_bytes(original);
        let (twice, changed) = merge_ini(&once, "C:\\icons\\custom.ico", 7, &encode_utf8).unwrap();
        assert!(!changed);
        assert_eq!(once, twice);
    }

    #[test]
    fn merge_preserves_utf8_bom_and_crlf() {
        let mut original = b"\xEF\xBB\xBF[Other]\r\nValue=1\r\n".to_vec();
        original.extend_from_slice(b"[.ShellClassInfo]\r\nInfoTip=tip\r\n");
        let merged = merge_bytes(&original);
        assert!(merged.starts_with(b"\xEF\xBB\xBF[Other]\r\nValue=1\r\n"));
        // 受管块紧跟 `[.ShellClassInfo]` 标题行写入（与 new_file_* 用例、
        // merge_ini 的实现一致）；此处旧断言写成了"追加到段尾"，与实现相反。
        assert!(String::from_utf8(merged)
            .unwrap()
            .contains("[.ShellClassInfo]\r\nIconResource=C:\\icons\\custom.ico,7\r\n;ZenFileIcon=1\r\nInfoTip=tip\r\n"));
    }

    #[test]
    fn new_file_is_utf16le_with_bom_and_no_unrelated_view_state() {
        let merged = merge_bytes(&[]);
        assert!(merged.starts_with(&[0xFF, 0xFE]));
        assert_eq!(
            String::from_utf16_lossy(
                &merged[2..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect::<Vec<_>>()
            ),
            "[.ShellClassInfo]\r\nIconResource=C:\\icons\\custom.ico,7\r\n;ZenFileIcon=1\r\n"
        );
        assert!(!String::from_utf8_lossy(&merged).contains("ViewState"));
    }

    #[test]
    fn merge_preserves_utf16le_bom_and_existing_content() {
        let original =
            utf16le("[ViewState]\r\nMode=\r\nVid=\r\n[.ShellClassInfo]\r\nInfoTip=保留\r\n");
        let merged = merge_bytes(&original);
        assert!(merged.starts_with(&[0xFF, 0xFE]));
        let decoded = String::from_utf16_lossy(
            &merged[2..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        );
        assert!(decoded.starts_with("[ViewState]\r\nMode=\r\nVid=\r\n[.ShellClassInfo]\r\n"));
        assert!(decoded.contains("InfoTip=保留\r\n"));
        assert!(decoded.contains("IconResource=C:\\icons\\custom.ico,7\r\n"));
    }

    #[test]
    fn merge_preserves_bomless_utf16le() {
        let original: Vec<u8> = "[.ShellClassInfo]\r\nInfoTip=No BOM\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let merged = merge_bytes(&original);
        assert!(!merged.starts_with(&[0xFF, 0xFE]));
        assert_eq!(IniEncoding::detect(&merged).width, 2);
        let decoded = String::from_utf16_lossy(
            &merged
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        );
        assert!(decoded.contains("InfoTip=No BOM\r\n"));
        assert!(decoded.contains(";ZenFileIcon=1\r\n"));
    }

    #[test]
    fn backup_roundtrip_keeps_exact_original_bytes_and_attributes() {
        let backup = Backup {
            existed: true,
            ini_attributes: 0x27,
            directory_system: false,
            original: vec![0xFF, 0xFE, 0x41, 0x00, 0xFF],
        };
        let decoded = Backup::decode(&backup.encode().unwrap()).unwrap();
        assert_eq!(decoded, backup);
        assert!(Backup::decode(b"not a ZenFile backup").is_err());
        let mut truncated = backup.encode().unwrap();
        truncated.pop();
        assert!(Backup::decode(&truncated).is_err());
    }

    #[test]
    fn reset_only_restores_owned_file_or_removes_a_file_we_created() {
        let existing = Backup {
            existed: true,
            ini_attributes: 0x20,
            directory_system: true,
            original: b"user configuration".to_vec(),
        };
        let created = Backup {
            existed: false,
            ini_attributes: 0,
            directory_system: false,
            original: Vec::new(),
        };
        let owned = b"[.ShellClassInfo]\nIconResource=x,1\n;ZenFileIcon=1\n";
        let foreign = b"[.ShellClassInfo]\nIconResource=x,1\n;AnotherTool=1\n";
        assert_eq!(
            reset_contents(owned, &existing),
            ResetContents::Restore(existing.original.clone())
        );
        assert_eq!(reset_contents(owned, &created), ResetContents::Remove);
        assert_eq!(reset_contents(foreign, &created), ResetContents::Leave);
        assert_eq!(reset_contents(b"", &existing), ResetContents::Leave);
    }

    #[test]
    fn marker_outside_shell_class_info_is_not_ownership() {
        let foreign = b"[Other]\n;ZenFileIcon=1\n[.ShellClassInfo]\nIconResource=x,1\n";
        assert!(!has_zenfile_marker(foreign));
        let merged = merge_bytes(foreign);
        assert!(has_zenfile_marker(&merged));
        assert!(
            merged
                .windows(b";ZenFileIcon=1".len())
                .filter(|w| *w == b";ZenFileIcon=1")
                .count()
                >= 2
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::tests::utf16le;
    use super::*;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("zf_icon_{label}_{}_{nonce}", std::process::id()))
    }

    #[test]
    fn existing_ini_is_merged_and_exactly_restored() {
        let dir = temp_dir("merge");
        std::fs::create_dir(&dir).unwrap();
        let ini = dir.join("desktop.ini");
        let original = utf16le("[.ShellClassInfo]\r\nInfoTip=保留\r\nLocalizedResourceName=@x,-1\r\n[ViewState]\r\nMode=\r\nVid=\r\nFolderType=Generic\r\n");
        std::fs::write(&ini, &original).unwrap();
        let original_ini_attributes = file_attributes(&ini).unwrap();
        let original_dir_attributes = file_attributes(&dir).unwrap();

        apply(&dir, "C:\\icons\\custom.ico", 7).unwrap();
        let merged = std::fs::read(&ini).unwrap();
        assert!(decode_ini(&merged).contains("InfoTip=保留"));
        assert!(decode_ini(&merged).contains("FolderType=Generic"));
        assert!(decode_ini(&merged).contains("IconResource=C:\\icons\\custom.ico,7"));
        let backup = dir.join(BACKUP_NAME);
        assert_eq!(
            Backup::decode(&std::fs::read(&backup).unwrap())
                .unwrap()
                .original,
            original
        );
        let backup_before = std::fs::read(&backup).unwrap();
        apply(&dir, "C:\\icons\\custom.ico", 7).unwrap();
        assert_eq!(std::fs::read(&ini).unwrap(), merged);
        assert_eq!(std::fs::read(&backup).unwrap(), backup_before);

        reset(&dir).unwrap();
        assert_eq!(std::fs::read(&ini).unwrap(), original);
        assert_eq!(file_attributes(&ini).unwrap(), original_ini_attributes);
        assert_eq!(file_attributes(&dir).unwrap(), original_dir_attributes);
        assert!(!backup.exists());
        let _ = trash::delete(&dir);
    }

    #[test]
    fn foreign_ini_is_never_deleted_or_reset() {
        let dir = temp_dir("foreign");
        std::fs::create_dir(&dir).unwrap();
        let ini = dir.join("desktop.ini");
        let foreign =
            utf16le("[.ShellClassInfo]\r\nIconResource=user.ico,4\r\nInfoTip=User owned\r\n");
        std::fs::write(&ini, &foreign).unwrap();
        let attributes = file_attributes(&ini).unwrap();
        reset(&dir).unwrap();
        assert_eq!(std::fs::read(&ini).unwrap(), foreign);
        assert_eq!(file_attributes(&ini).unwrap(), attributes);
        assert!(!dir.join(BACKUP_NAME).exists());
        let _ = trash::delete(&dir);
    }

    #[test]
    fn icon_roundtrip_and_file_discrimination() {
        let dir = temp_dir("roundtrip");
        std::fs::create_dir(&dir).unwrap();
        let original_dir_attributes = file_attributes(&dir).unwrap();
        assert!(
            !is_custom(&dir),
            "a plain folder must not report a custom icon"
        );
        let (file, index) = {
            let p = presets();
            (p[0].1.clone(), p[0].2)
        };
        apply(&dir, &file, index).expect("apply folder icon");
        let info = read(&dir);
        assert!(
            info.custom,
            "written desktop.ini must be detected as custom"
        );
        assert_eq!(info.index, index);
        assert!(info.file.to_ascii_lowercase().contains("shell32.dll"));
        assert!(is_custom(&dir));

        let f = dir.join("sample.txt");
        std::fs::write(&f, b"x").expect("write sample file");
        assert!(!is_custom(&f), "a file must never be treated as a folder");
        assert!(!read(&f).custom);
        reset(&dir).expect("reset folder icon");
        assert!(!is_custom(&dir), "reset must restore the default");
        assert!(!dir.join("desktop.ini").exists());
        assert!(!dir.join(BACKUP_NAME).exists());
        assert_eq!(file_attributes(&dir).unwrap(), original_dir_attributes);
        let _ = trash::delete(&dir);
    }
}
