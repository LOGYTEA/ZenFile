//! 开始菜单磁贴：读 CloudStore 里的真实磁贴布局，读不到就返回空表。

use std::sync::OnceLock;

/// 磁贴布局键的后缀；键名前缀 `$de${GUID}` 每台机器不同。
const TILE_SUFFIX: &str = "$start.tilegrid$windows.data.curatedtilecollection.tilecollection";
const STORE_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\Cache\\DefaultAccount";
/// blob 头部 20 字节：版本 + FILETIME + 保留 + 标记。
const BLOB_HEADER: usize = 20;
const MAX_BLOB: usize = 1 << 20;
/// UWP 磁贴通过 AppsFolder 命名空间启动，Win32 目标直接可执行。
const APPS_FOLDER: &str = "shell:AppsFolder\\";

/// 系统磁贴 (显示名, 启动目标)，顺序与磁贴栏一致。
// shortcut: 首次调用在 UI 线程同步读注册表并反查显示名，磁贴改动需重开任务栏才刷新。
pub fn system_tiles() -> Vec<(String, String)> {
    static CACHE: OnceLock<Vec<(String, String)>> = OnceLock::new();
    CACHE.get_or_init(load).clone()
}

/// 保存的用户顺序：一个启动目标一行，路径按小写比对。
fn order_path() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("shell").join("tile_order.json")
}

/// 保存的顺序表；文件缺失或格式损坏一律按空表处理。
pub fn load_order() -> Vec<String> {
    std::fs::read_to_string(order_path()).ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

/// 写回顺序表：目录缺失先建；写入失败只丢弃，本次拖动结果仍然生效。
pub fn save_order(order: &[String]) {
    let path = order_path();
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() { return; }
    let _ = std::fs::write(path, serde_json::to_string_pretty(order).unwrap_or_default());
}

/// 顺序键：启动目标小写。用目标而不是序号定位——系统磁贴列表随时会变。
fn order_key(target: &str) -> String { target.to_ascii_lowercase() }

/// 已保存顺序优先，系统新增的磁贴按系统顺序追加到尾部，失效键直接忽略。
pub fn apply_order(saved: &[String], system: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut slot: Vec<Option<(String, String)>> = system.into_iter().map(Some).collect();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, item) in slot.iter().enumerate() {
        if let Some((_, target)) = item {
            index.entry(order_key(target)).or_insert(i);
        }
    }
    let mut out = Vec::with_capacity(slot.len());
    for key in saved {
        if let Some(&i) = index.get(&order_key(key)) {
            if let Some(item) = slot[i].take() { out.push(item); }
        }
    }
    out.extend(slot.into_iter().flatten());
    out
}

fn load() -> Vec<(String, String)> {
    let Some(blob) = read_blob() else { return Vec::new() };
    parse_tilegrid(&blob)
        .into_iter()
        .map(|target| (label_for(&target), target))
        .collect()
}

/// 解析磁贴布局 blob，按出现顺序返回启动目标。帧与 protobuf 控制字段交错，
/// 只能靠 `W~` / `P~` 前缀定位帧首：前缀前一字节就是该帧长度，长度对不上即非磁贴帧。
fn parse_tilegrid(blob: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = BLOB_HEADER;
    while at + 3 < blob.len() {
        let prefix = matches!(blob[at], b'W' | b'P')
            && blob[at + 1] == 0 && blob[at + 2] == b'~' && blob[at + 3] == 0;
        match prefix.then(|| frame(blob, at - 1)).flatten() {
            Some((text, next)) => {
                if let Some(t) = text.strip_prefix("W~") {
                    out.push(win_target(t));
                } else if let Some(t) = text.strip_prefix("P~") {
                    out.push(format!("{APPS_FOLDER}{t}"));
                }
                at = next;
            }
            None => at += 1,
        }
    }
    out
}

/// 一个长度前缀帧；`None` 说明这里不是帧起点（控制字节或越界），调用方前移一字节。
fn frame(blob: &[u8], at: usize) -> Option<(String, usize)> {
    let len = *blob.get(at)? as usize;
    if len < 2 { return None; }
    let end = at.checked_add(1 + len * 2)?;
    let body = blob.get(at + 1..end)?;
    let mut units = Vec::with_capacity(len);
    for c in body.chunks_exact(2) {
        let u = u16::from_le_bytes([c[0], c[1]]);
        if !is_text(u) { return None; }
        units.push(u);
    }
    Some((String::from_utf16(&units).ok()?, end))
}

/// 帧内字符必须可打印：控制字符与代理位说明这里不是帧起点。
fn is_text(u: u16) -> bool {
    !(u < 0x20 || (0x7F..0xA0).contains(&u) || (0xD800..0xE000).contains(&u))
}

/// Win32 目标：已知文件夹相对路径先还原成绝对路径，其余路径与 CLSID 原样使用，
/// 裸 AppID 走 AppsFolder。
fn win_target(t: &str) -> String {
    if let Some(full) = known_relative(t) { return full; }
    if t.contains(['\\', ':']) { t.to_owned() } else { format!("{APPS_FOLDER}{t}") }
}

/// `{已知文件夹 GUID}\相对路径`：磁贴布局用这种写法指向 System32 里的工具，
/// 原样交给 Shell 既启动不了也取不到图标。
fn known_relative(t: &str) -> Option<String> {
    let (guid, rel) = t.strip_prefix('{')?.split_once("}\\")?;
    Some(known_folder(guid)?.join(rel).to_string_lossy().into_owned())
}

/// 已知文件夹 GUID → 目录；GUID 非法或路径不存在都返回 `None`。
#[cfg(windows)]
fn known_folder(guid: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let id = parse_guid(guid)?;
    unsafe {
        let raw = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
        let path = raw.to_string().ok().map(std::path::PathBuf::from);
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        path
    }
}

#[cfg(not(windows))]
fn known_folder(_guid: &str) -> Option<std::path::PathBuf> { None }

/// `8-4-4-4-12` 十六进制文本 → GUID；位数或字符不符返回 `None`。
#[cfg(windows)]
fn parse_guid(s: &str) -> Option<windows::core::GUID> {
    let h: String = s.chars().filter(|c| *c != '-').collect();
    if h.len() != 32 || !h.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    let mut data4 = [0u8; 8];
    for (i, b) in data4.iter_mut().enumerate() {
        *b = u8::from_str_radix(&h[16 + i * 2..18 + i * 2], 16).ok()?;
    }
    Some(windows::core::GUID {
        data1: u32::from_str_radix(&h[0..8], 16).ok()?,
        data2: u16::from_str_radix(&h[8..12], 16).ok()?,
        data3: u16::from_str_radix(&h[12..16], 16).ok()?,
        data4,
    })
}

/// 显示名：路径取词干，其余问 Shell，最后退回目标尾段。
fn label_for(target: &str) -> String {
    if !target.starts_with(APPS_FOLDER) && !target.starts_with("::{") {
        let p = std::path::Path::new(target);
        if let Some(stem) = p.file_stem().filter(|s| !s.is_empty()) {
            return stem.to_string_lossy().into_owned();
        }
    }
    shell_name(target).unwrap_or_else(|| {
        let tail = target.rsplit('\\').next().unwrap_or(target);
        tail.trim_end_matches('!').to_owned()
    })
}

/// 磁贴布局 blob；键缺失、类型不符、长度异常一律返回 `None`。
#[cfg(windows)]
fn read_blob() -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, REG_BINARY,
    };

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

    unsafe {
        let mut store: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(STORE_KEY).as_ptr(), 0, KEY_READ, &mut store)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut picked: Option<String> = None;
        for i in 0..1024u32 {
            let mut name = vec![0u16; 512];
            let mut len = name.len() as u32;
            let rc = RegEnumKeyExW(store, i, name.as_mut_ptr(), &mut len, std::ptr::null_mut(),
                                   std::ptr::null_mut(), std::ptr::null_mut(),
                                   std::ptr::null_mut());
            if rc != ERROR_SUCCESS { break; }
            let key = String::from_utf16_lossy(&name[..len as usize]);
            if key.ends_with(TILE_SUFFIX) { picked = Some(key); break; }
        }
        RegCloseKey(store);
        let path = format!("{STORE_KEY}\\{}\\Current", picked?);
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(&path).as_ptr(), 0, KEY_READ, &mut h)
            != ERROR_SUCCESS
        {
            return None;
        }
        let value = wide("Data");
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let mut rc = RegQueryValueExW(h, value.as_ptr(), std::ptr::null(), &mut ty,
                                      std::ptr::null_mut(), &mut len);
        if rc != ERROR_SUCCESS || ty != REG_BINARY || (len as usize) <= BLOB_HEADER
            || len as usize > MAX_BLOB
        {
            RegCloseKey(h);
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        rc = RegQueryValueExW(h, value.as_ptr(), std::ptr::null(), &mut ty,
                              buf.as_mut_ptr(), &mut len);
        RegCloseKey(h);
        if rc != ERROR_SUCCESS { return None; }
        buf.truncate(len as usize);
        Some(buf)
    }
}

#[cfg(not(windows))]
fn read_blob() -> Option<Vec<u8>> { None }

/// Shell 显示名：AppsFolder 条目与 CLSID 都靠它取名。
#[cfg(windows)]
fn shell_name(target: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    init_com();
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let raw = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        name.filter(|s| !s.trim().is_empty())
    }
}

#[cfg(not(windows))]
fn shell_name(_target: &str) -> Option<String> { None }

/// COM 是每线程语义：解析线程各自初始化一次。
#[cfg(windows)]
fn init_com() {
    thread_local! {
        static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    READY.with(|ready| {
        if ready.get() { return; }
        unsafe {
            // S_FALSE 已初始化同样可用；RPC_E_CHANGED_MODE 时后续解析失败退回目标串。
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED
                    | windows::Win32::System::Com::COINIT_DISABLE_OLE1DDE,
            );
        }
        ready.set(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合成布局 blob：头部 + 逐帧字串 + 帧间控制字节。
    fn blob(frames: &[&str]) -> Vec<u8> {
        let mut out = vec![0u8; BLOB_HEADER];
        out[0] = 0x02;
        out[16..20].copy_from_slice(&[0x43, 0x42, 0x01, 0x00]);
        for f in frames {
            let units: Vec<u16> = f.encode_utf16().collect();
            out.push(units.len() as u8);
            for u in units { out.extend_from_slice(&u.to_le_bytes()); }
            out.push(0xD2);
        }
        out
    }

    #[test]
    fn parses_frames_in_order() {
        let b = blob(&[
            "{82459F55-9443-4AB8-A1C5-37C0873A6A83}",
            "W~C:\\Windows\\System32\\notepad.exe",
            "{AE64DE94-98EA-4381-A580-F43846369906}",
            "P~Microsoft.WindowsStore_8wekyb3d8bbwe!App",
            "W~MSEdge",
        ]);
        assert_eq!(
            parse_tilegrid(&b),
            vec![
                "C:\\Windows\\System32\\notepad.exe",
                "shell:AppsFolder\\Microsoft.WindowsStore_8wekyb3d8bbwe!App",
                "shell:AppsFolder\\MSEdge",
            ]
        );
    }

    #[test]
    fn empty_blob_yields_nothing() {
        assert!(parse_tilegrid(&[]).is_empty());
    }

    #[test]
    fn short_blob_yields_nothing() {
        let b = blob(&["W~C:\\a.exe"]);
        assert!(parse_tilegrid(&b[..BLOB_HEADER - 1]).is_empty());
        assert!(parse_tilegrid(&b[..BLOB_HEADER]).is_empty());
    }

    #[test]
    fn frames_without_target_prefix_are_skipped() {
        let b = blob(&["{82459F55-9443-4AB8-A1C5-37C0873A6A83}", "not a tile target"]);
        assert!(parse_tilegrid(&b).is_empty());
    }

    #[test]
    fn truncated_string_does_not_panic() {
        let mut b = blob(&["W~C:\\a.exe"]);
        b.truncate(BLOB_HEADER + 4);
        assert!(parse_tilegrid(&b).is_empty());
    }

    #[test]
    fn path_labels_use_the_file_stem() {
        assert_eq!(label_for("C:\\Windows\\notepad.exe"), "notepad");
        assert_eq!(label_for("E:\\other"), "other");
    }

    /// 已知文件夹相对目标还原成绝对路径，Windows 与图标提取才认。
    #[test]
    #[cfg(windows)]
    fn known_folder_targets_become_absolute_paths() {
        let t = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\SystemPropertiesAdvanced.exe";
        let full = win_target(t);
        assert!(full.to_ascii_lowercase().ends_with("\\system32\\systempropertiesadvanced.exe"),
                "{full}");
        assert!(std::path::Path::new(&full).is_file(), "还原后的路径必须真实存在：{full}");
    }

    /// 非法 GUID 与普通路径不进还原分支，行为保持原样。
    #[test]
    fn plain_targets_keep_their_form() {
        assert!(known_relative("C:\\Windows\\notepad.exe").is_none());
        assert!(known_relative("{not-a-guid}\\x.exe").is_none());
        assert_eq!(win_target("C:\\Windows\\notepad.exe"), "C:\\Windows\\notepad.exe");
        assert_eq!(win_target("MSEdge"), "shell:AppsFolder\\MSEdge");
        assert_eq!(win_target("::{645FF040-5081-101B-9F08-00AA002F954E}"),
                   "::{645FF040-5081-101B-9F08-00AA002F954E}");
    }

    /// GUID 文本解析：字段按 8-4-4-4-12 落位，残缺或非十六进制一律拒绝。
    #[test]
    #[cfg(windows)]
    fn guid_text_parses_and_rejects_garbage() {
        let g = parse_guid("1AC14E77-02E7-4E5D-B744-2EB1AE5198B7").expect("合法 GUID");
        assert_eq!((g.data1, g.data2, g.data3), (0x1AC1_4E77, 0x02E7, 0x4E5D));
        assert_eq!(g.data4[0], 0xB7);
        assert!(parse_guid("1AC14E77").is_none());
        assert!(parse_guid("ZZZZZZZZ-0000-0000-0000-000000000000").is_none());
    }

    fn system(list: &[&str]) -> Vec<(String, String)> {
        list.iter().map(|t| (label_for(t), (*t).to_owned())).collect()
    }

    fn targets(list: Vec<(String, String)>) -> Vec<String> {
        list.into_iter().map(|(_, t)| t).collect()
    }

    /// 没有保存顺序时磁贴保持系统顺序，一个都不丢。
    #[test]
    fn empty_saved_order_keeps_the_system_order() {
        let sys = system(&["C:\\a.exe", "C:\\b.exe", "C:\\c.exe"]);
        assert_eq!(apply_order(&[], sys.clone()), sys);
    }

    /// 保存的顺序按启动目标生效：大小写无关，失效目标忽略，新磁贴追加到尾部。
    #[test]
    fn saved_order_wins_and_unknown_entries_are_ignored() {
        let sys = system(&["C:\\a.exe", "C:\\b.exe", "C:\\c.exe", "C:\\d.exe"]);
        let saved = vec!["c:\\c.exe".to_owned(), "C:\\gone.exe".to_owned(), "C:\\A.EXE".to_owned()];
        assert_eq!(targets(apply_order(&saved, sys)),
                   vec!["C:\\c.exe", "C:\\a.exe", "C:\\b.exe", "C:\\d.exe"]);
    }

    /// 保存表里重复的目标只保留一份，不会把同一个磁贴画两次。
    #[test]
    fn duplicated_saved_targets_appear_once() {
        let sys = system(&["C:\\a.exe", "C:\\b.exe"]);
        let saved = vec!["c:\\b.exe".to_owned(), "c:\\b.exe".to_owned()];
        assert_eq!(targets(apply_order(&saved, sys)), vec!["C:\\b.exe", "C:\\a.exe"]);
    }
}
