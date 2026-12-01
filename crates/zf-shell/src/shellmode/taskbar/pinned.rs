//! 任务栏固定项：模型、持久化、系统任务栏固定项迁移。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    /// 目标路径；目录与文件均可，lnk 直接执行。
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PinStore {
    pins: Vec<Pin>,
    removed: Vec<String>,
}

pub const MAX_PINS: usize = 32;

fn store_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("shell").join("pinned.json")
}

/// 纯函数：把一批候选归并去重、截断到上限。
pub fn normalize(mut pins: Vec<Pin>) -> Vec<Pin> {
    let mut seen = std::collections::HashSet::new();
    pins.retain(|p| {
        let key = p.path.to_ascii_lowercase();
        seen.insert(key)
    });
    pins.truncate(MAX_PINS);
    pins
}

/// 系统任务栏固定项的落地目录（Win10/11）。
fn taskbar_links() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    appdata.join("Microsoft").join("Internet Explorer").join("Quick Launch")
        .join("User Pinned").join("TaskBar")
}

/// 从系统固定项目录读取 .lnk / .url，解析目标后生成条目。
pub fn system_pins() -> Vec<Pin> {
    let dir = taskbar_links();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for entry in rd.flatten() {
        let p = entry.path();
        if !crate::shortcut::is_shortcut(&p) { continue; }
        let target = crate::shortcut::target(&p)
            .or_else(|| crate::shortcut::url_icon(&p));
        let path = target.as_ref().unwrap_or(&p).to_string_lossy().into_owned();
        let label = p.file_stem().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        out.push(Pin { path, label });
    }
    normalize(out)
}

fn load_store() -> PinStore {
    let Ok(text) = std::fs::read_to_string(store_path()) else {
        return PinStore::default();
    };
    if let Ok(store) = serde_json::from_str::<PinStore>(&text) {
        return store;
    }
    let pins = serde_json::from_str::<Vec<Pin>>(&text).unwrap_or_default();
    PinStore { pins, removed: Vec::new() }
}

fn key(path: &str) -> String { path.to_ascii_lowercase() }

/// 系统固定项作为底座，用户固定项追加在前；用户移除的系统项不再复活。
pub fn load() -> Vec<Pin> {
    let store = load_store();
    let removed: std::collections::HashSet<String> =
        store.removed.iter().map(|p| key(p)).collect();
    let mut out: Vec<Pin> = system_pins().into_iter()
        .filter(|p| !removed.contains(&key(&p.path)))
        .collect();
    out.extend(store.pins);
    normalize(out)
}

pub fn save(pins: &[Pin]) {
    let kept: std::collections::HashSet<String> =
        pins.iter().map(|p| key(&p.path)).collect();
    let removed = system_pins().into_iter()
        .map(|p| p.path)
        .filter(|p| !kept.contains(&key(p)))
        .collect();
    let store = PinStore { pins: pins.to_vec(), removed };
    let path = store_path();
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() { return; }
    let _ = std::fs::write(path, serde_json::to_string_pretty(&store).unwrap_or_default());
}

/// 注册表 Taskband\Favorites 的有序路径恢复：仅补充目录里缺失的项。
#[cfg(windows)]
pub fn favorites_order() -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let sub = crate::shellmode::wide(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Taskband");
    let name = crate::shellmode::wide("Favorites");
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return Vec::new();
        }
        let mut kind = 0u32;
        let mut size = 0u32;
        RegQueryValueExW(key, name.as_ptr(), std::ptr::null_mut(), &mut kind,
                         std::ptr::null_mut(), &mut size);
        if kind != 2 || size == 0 {
            RegCloseKey(key);
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let ok = RegQueryValueExW(key, name.as_ptr(), std::ptr::null_mut(),
                                  std::ptr::null_mut(), buf.as_mut_ptr(), &mut size);
        RegCloseKey(key);
        if ok != 0 { return Vec::new(); }
        parse_favorites(&buf)
    }
}

#[cfg(not(windows))]
pub fn favorites_order() -> Vec<String> { Vec::new() }

/// Favorites 二进制是 Shell IDList 序列，内含 UTF-16LE 的路径片段。
pub fn parse_favorites(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    for pair in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            if cur.len() >= 4 {
                let s: String = cur.iter().filter(|c| **c != 0)
                    .map(|c| char::from_u32(*c as u32).unwrap_or('?')).collect();
                if s.ends_with(".lnk") || s.ends_with(".url") { out.push(s); }
            }
            cur.clear();
        } else if (0x20..0xFFFD).contains(&u) {
            cur.push(u);
        } else {
            cur.clear();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Pin { Pin { path: s.into(), label: s.into() } }

    #[test]
    fn dedupes_case_insensitively() {
        let v = normalize(vec![p("C:\\A"), p("c:\\a"), p("C:\\B")]);
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn caps_at_limit() {
        let v: Vec<Pin> = (0..MAX_PINS + 10)
            .map(|i| p(&format!("C:\\p{i}"))).collect();
        assert_eq!(normalize(v).len(), MAX_PINS);
    }

    #[test]
    fn parses_favorite_paths() {
        let s = "C:\\Users\\u\\x.lnk";
        let mut bytes = Vec::new();
        for c in s.encode_utf16() { bytes.extend_from_slice(&c.to_le_bytes()); }
        bytes.extend_from_slice(&[0, 0]);
        assert_eq!(parse_favorites(&bytes), vec![s]);
    }
}
