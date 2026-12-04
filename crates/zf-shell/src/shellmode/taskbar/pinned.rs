//! 任务栏固定项：模型、持久化、系统任务栏固定项迁移。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    /// 目标路径；目录与文件均可，lnk 直接执行。
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PinStore {
    pins: Vec<Pin>,
    /// 只在右键「从任务栏取消固定」时写入，其他保存不动它。
    #[serde(default)]
    removed: Vec<String>,
    /// 未固定窗口按钮的顺序（exe 键），拖动排序后写回。
    #[serde(default)]
    window_order: Vec<String>,
    /// 用户是否拖动过固定项：为真才让保存顺序压过系统顺序。
    #[serde(default)]
    user_order: bool,
    /// 新增固定项排在系统项之前。
    #[serde(default = "default_true")]
    new_pin_first: bool,
    /// 移除表语义版本：0 是旧版脏数据，读到即迁移。
    #[serde(default)]
    removed_version: u32,
}

/// 移除表语义版本：旧版把系统项缺失当作用户取消固定。
const REMOVED_VERSION: u32 = 1;

fn default_true() -> bool { true }

impl Default for PinStore {
    fn default() -> Self {
        PinStore {
            pins: Vec::new(), removed: Vec::new(), window_order: Vec::new(),
            user_order: false, new_pin_first: true, removed_version: REMOVED_VERSION,
        }
    }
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

/// 固定项顺序在注册表中的键与值。
#[cfg(windows)]
const TASKBAND: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband";
#[cfg(windows)]
const FAVORITES: &str = "Favorites";

/// 可出现在固定项名称里的 UTF-16 码元。
fn printable_unit(u: u16) -> bool {
    u >= 0x20 && u != 0x7f && !(0xd800..=0xdfff).contains(&u) && u != 0xfffe && u != 0xffff
}

/// 注册表条目名去掉扩展名，供标签后缀匹配。
fn order_stem(key: &str) -> &str {
    key.strip_suffix(".lnk").or_else(|| key.strip_suffix(".url")).unwrap_or(key)
}

/// 纯函数：从 `Favorites` 原始字节按出现顺序提取小写文件名，去重。
fn order_from_favorites(bytes: &[u8]) -> Vec<String> {
    const TAILS: [&[u8; 8]; 2] = [b".\0l\0n\0k\0", b".\0u\0r\0l\0"];
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        if !TAILS.iter().any(|t| t.as_slice() == &bytes[i..i + 8]) {
            i += 1;
            continue;
        }
        // 名称在流中的偏移不保证两字节对齐，从终止符按码元回溯起点。
        let mut start = i;
        while start >= 2
            && printable_unit(u16::from_le_bytes([bytes[start - 2], bytes[start - 1]]))
        {
            start -= 2;
        }
        let units = (i + 8 - start) / 2;
        let mut text = String::with_capacity(units);
        for c in bytes[start..i + 8].chunks_exact(2) {
            let u = u16::from_le_bytes([c[0], c[1]]);
            text.push(char::from_u32(u as u32).unwrap_or('\u{fffd}'));
        }
        i += 8;
        // 序列化前缀带不定长噪声，按最后一个路径分隔符截取文件名。
        let name = text.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
        // 短名如 QQ.lnk 只有七个码元，下限取六以免漏项。
        if units >= 6 && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// 读 `Favorites` 原始字节：键或值缺失、类型不符时返回 `None`。
#[cfg(windows)]
fn favorites_bytes() -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let sub = wide(TASKBAND);
    let val = wide(FAVORITES);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS
            || key.is_null()
        {
            return None;
        }
        let mut ty = 0u32;
        let mut len = 0u32;
        let mut buf: Vec<u8> = Vec::new();
        let mut ok = RegQueryValueExW(
            key, val.as_ptr(), std::ptr::null_mut(), &mut ty,
            std::ptr::null_mut(), &mut len,
        ) == ERROR_SUCCESS && len > 0;
        if ok {
            buf = vec![0u8; len as usize];
            ok = RegQueryValueExW(
                key, val.as_ptr(), std::ptr::null_mut(), &mut ty,
                buf.as_mut_ptr(), &mut len,
            ) == ERROR_SUCCESS;
            buf.truncate(len as usize);
        }
        RegCloseKey(key);
        ok.then_some(buf)
    }
}

/// 系统真实固定顺序；读不到时返回空。
fn pinned_order_from_registry() -> Vec<String> {
    #[cfg(windows)]
    {
        favorites_bytes().map(|b| order_from_favorites(&b)).unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 纯函数：按注册表顺序排列条目，未列出的追加到末尾。
fn merge_registry_order(entries: Vec<Pin>, order: &[String]) -> Vec<Pin> {
    if order.is_empty() {
        // 兜底：注册表不可用时只保证顺序稳定。
        let mut out = entries;
        out.sort_by_key(|p| p.label.to_lowercase());
        return out;
    }
    let mut pool: Vec<Option<Pin>> = entries.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(pool.len());
    for key in order {
        let stem = order_stem(key);
        // 标签互为后缀时取最长匹配，避免短标签抢先占位。
        let hit = pool.iter().enumerate()
            .filter(|(_, slot)| slot.as_ref().is_some_and(|p| {
                let label = p.label.to_lowercase();
                !label.is_empty() && stem.ends_with(&label)
            }))
            .max_by_key(|(_, slot)| slot.as_ref().map(|p| p.label.chars().count()).unwrap_or(0))
            .map(|(idx, _)| idx);
        if let Some(idx) = hit {
            out.extend(pool[idx].take());
        }
    }
    out.extend(pool.into_iter().flatten());
    out
}

/// 从系统固定项目录读取 .lnk / .url，按注册表顺序排列后生成条目。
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
    normalize(merge_registry_order(out, &pinned_order_from_registry()))
}

/// 无锁原语：迁移会在此函数内回调 write_store_at，加锁必然自锁。
fn load_store_at(path: &std::path::Path) -> PinStore {
    let Ok(text) = std::fs::read_to_string(path) else {
        return PinStore::default();
    };
    // 外部编辑器与 PowerShell 会带 BOM，serde 遇 BOM 直接失败，先剥掉再解析。
    let text = text.trim_start_matches('\u{feff}');
    if let Ok(mut store) = serde_json::from_str::<PinStore>(text) {
        // 旧版自动写入的移除项无法分辨来源，一次性清空后交给 remove_pin 维护。
        if store.removed_version < REMOVED_VERSION {
            store.removed.clear();
            store.removed_version = REMOVED_VERSION;
            write_store_at(path, &store);
        }
        return store;
    }
    let pins = serde_json::from_str::<Vec<Pin>>(text).unwrap_or_default();
    PinStore { pins, ..PinStore::default() }
}

fn load_store() -> PinStore { load_store_at(&store_path()) }

/// 无锁原语：调用方已持 store_lock 或处于迁移回调中，自身不得加锁。
/// 先写同目录临时文件再改名，进程中途退出也不会留下半份 JSON。
fn write_store_at(path: &std::path::Path, store: &PinStore) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() { return; }
    use std::io::Write;
    let text = serde_json::to_string_pretty(store).unwrap_or_default();
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    // 写完整临时文件再改名：进程中途退出只会留下临时文件，旧文件不受影响。
    // shortcut: 不调用 sync_all，断电仍可能丢最近一次写入，需要时再加。
    let wrote = std::fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .is_ok();
    if !wrote {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // 目标被别的进程短暂占用时重试：改名失败不留临时文件。
    for _ in 0..5 {
        if std::fs::rename(&tmp, path).is_ok() { return; }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = std::fs::remove_file(&tmp);
}

/// 读改写的唯一互斥点，四个落盘入口共用，避免整份覆盖丢掉另一半字段。
fn store_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(path: &str) -> String { path.to_ascii_lowercase() }

/// 用户拖过序则保存顺序优先；否则以系统顺序为基准，自加项按 `new_first` 定位。
fn merge(kept: Vec<Pin>, removed: &[String], system: Vec<Pin>, user_order: bool,
         new_first: bool) -> Vec<Pin> {
    let gone: std::collections::HashSet<String> = removed.iter().map(|p| key(p)).collect();
    if user_order {
        let mut out = kept;
        for pin in system {
            let k = key(&pin.path);
            if gone.contains(&k) || out.iter().any(|x| key(&x.path) == k) { continue; }
            out.push(pin);
        }
        return normalize(out);
    }
    let known: std::collections::HashSet<String> =
        system.iter().map(|p| key(&p.path)).collect();
    let mut out: Vec<Pin> = system.into_iter()
        .filter(|p| !gone.contains(&key(&p.path)))
        .collect();
    let mut mine: Vec<Pin> = kept.into_iter().filter(|p| {
        let k = key(&p.path);
        !gone.contains(&k) && !known.contains(&k)
    }).collect();
    if new_first {
        mine.append(&mut out);
        normalize(mine)
    } else {
        out.append(&mut mine);
        normalize(out)
    }
}

/// 只读，不参与竞争写：读到最后一致的文件即可，不加锁以免与迁移写回互等。
pub fn load() -> Vec<Pin> {
    let store = load_store();
    merge(store.pins, &store.removed, system_pins(), store.user_order, store.new_pin_first)
}

/// 新增固定项是否排在最前。
fn new_pin_first_at(file: &std::path::Path) -> bool { load_store_at(file).new_pin_first }

pub fn new_pin_first() -> bool { new_pin_first_at(&store_path()) }

/// 只改排序策略：固定项、移除表与窗口顺序原样保留。
fn set_new_pin_first_at(file: &std::path::Path, on: bool) -> Result<(), String> {
    let _g = store_lock();
    let mut store = load_store_at(file);
    store.new_pin_first = on;
    write_store_at(file, &store);
    if new_pin_first_at(file) == on { Ok(()) } else { Err("新固定项位置写入失败".into()) }
}

pub fn set_new_pin_first(on: bool) -> Result<(), String> {
    set_new_pin_first_at(&store_path(), on)
}

/// 取消固定的唯一入口：从固定项里删掉，并记进移除表。
fn remove_pin_at(file: &std::path::Path, pins: &[Pin], path: &str) {
    let _g = store_lock();
    let mut store = load_store_at(file);
    store.pins = pins.iter().filter(|p| key(&p.path) != key(path)).cloned().collect();
    if !store.removed.iter().any(|r| key(r) == key(path)) {
        store.removed.push(path.to_string());
    }
    write_store_at(file, &store);
}

pub fn remove_pin(pins: &[Pin], path: &str) {
    remove_pin_at(&store_path(), pins, path);
}

/// 落盘：固定项整份替换，移除表与排序标记沿用文件里的原值。
fn save_at(path: &std::path::Path, pins: &[Pin], user_order: bool) {
    let _g = store_lock();
    let mut store = load_store_at(path);
    store.pins = pins.to_vec();
    if user_order { store.user_order = true; }
    write_store_at(path, &store);
}

pub fn save(pins: &[Pin]) {
    save_at(&store_path(), pins, false);
}

/// 用户拖动排序后的落盘：置排序标记，此后保存顺序优先于系统顺序。
pub fn save_user_order(pins: &[Pin]) {
    save_at(&store_path(), pins, true);
}

/// 未固定窗口按钮的持久化顺序。
pub fn window_order() -> Vec<String> { load_store().window_order }

/// 只改窗口顺序：固定项与移除表原样保留。
fn save_window_order_at(file: &std::path::Path, order: &[String]) {
    let _g = store_lock();
    let mut store = load_store_at(file);
    store.window_order = order.to_vec();
    write_store_at(file, &store);
}

pub fn save_window_order(order: &[String]) {
    save_window_order_at(&store_path(), order);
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

    fn paths(v: &[Pin]) -> Vec<&str> {
        v.iter().map(|x| x.path.as_str()).collect()
    }

    #[test]
    fn saved_order_wins_over_system_pins() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let out = merge(vec![p("C:\\B"), p("C:\\A")], &[], system, true, false);
        assert_eq!(paths(&out), ["C:\\B", "C:\\A", "C:\\S1", "C:\\S2"]);
    }

    /// 未拖过序：系统顺序为基准，保存里的字母序脏数据不得压制它。
    #[test]
    fn system_order_wins_without_user_order() {
        let system = vec![p("C:\\S3"), p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\S1"), p("C:\\S2"), p("C:\\S3")];
        let out = merge(saved, &[], system, false, false);
        assert_eq!(paths(&out), ["C:\\S3", "C:\\S1", "C:\\S2"]);
    }

    /// 未拖过序时用户自加项追加到尾部，且保持原有相对顺序。
    #[test]
    fn user_added_pins_appended_in_saved_relative_order() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\M2"), p("C:\\S1"), p("C:\\M1"), p("C:\\S2")];
        let out = merge(saved, &[], system, false, false);
        assert_eq!(paths(&out), ["C:\\S1", "C:\\S2", "C:\\M2", "C:\\M1"]);
    }

    /// 置前开关打开：自加项在最前且相对顺序不变，系统项仍在后。
    #[test]
    fn user_added_pins_lead_when_flagged_first() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\M2"), p("C:\\S1"), p("C:\\M1"), p("C:\\S2")];
        let out = merge(saved, &[], system, false, true);
        assert_eq!(paths(&out), ["C:\\M2", "C:\\M1", "C:\\S1", "C:\\S2"]);
    }

    /// 置前开关关闭：自加项追加到尾部。
    #[test]
    fn user_added_pins_trail_when_not_flagged_first() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\M1"), p("C:\\M2")];
        let out = merge(saved, &[], system, false, false);
        assert_eq!(paths(&out), ["C:\\S1", "C:\\S2", "C:\\M1", "C:\\M2"]);
    }

    /// 未拖过序时移除表照样生效，且移除记录本身不被当成自加项复活。
    #[test]
    fn removed_system_pin_stays_gone_without_user_order() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\S1"), p("C:\\S2")];
        let out = merge(saved, &[String::from("C:\\S1")], system, false, false);
        assert_eq!(paths(&out), ["C:\\S2"]);
    }

    #[test]
    fn repeated_load_keeps_the_same_order() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let saved = vec![p("C:\\B"), p("C:\\A")];
        let first = merge(saved.clone(), &[], system.clone(), true, false);
        for _ in 0..3 {
            assert_eq!(merge(saved.clone(), &[], system.clone(), true, false), first);
        }
    }

    /// 拖过序：新增固定项插到首位，重启后仍在首位。
    #[test]
    fn new_pin_stays_first_after_reload() {
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        let mut pins = merge(Vec::new(), &[], system.clone(), true, false);
        pins.insert(0, p("C:\\New"));
        let reloaded = merge(pins, &[], system, true, false);
        assert_eq!(reloaded[0].path, "C:\\New");
        assert_eq!(paths(&reloaded), ["C:\\New", "C:\\S1", "C:\\S2"]);
    }

    #[test]
    fn removed_system_pin_never_returns() {
        let removed = vec![String::from("C:\\S1")];
        let out = merge(vec![p("C:\\A")], &removed, vec![p("C:\\S1"), p("C:\\S2")], true, false);
        assert_eq!(paths(&out), ["C:\\A", "C:\\S2"]);
    }

    fn u16bytes(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    /// 注册表字节流：顺序、去重、非 .lnk/.url 串忽略、空输入为空。
    #[test]
    fn favorites_bytes_yield_stream_order() {
        let mut raw: Vec<u8> = vec![0x00, 0x01, 0x02];
        for name in ["Chrome.lnk", "Calc.lnk", "notes.txt", "Chrome.lnk", "Bing.url"] {
            raw.extend(u16bytes(&format!("C:\\TaskBar\\{name}")));
            raw.extend([0xff, 0xfe, 0x00]);
        }
        assert_eq!(
            order_from_favorites(&raw),
            ["chrome.lnk", "calc.lnk", "bing.url"],
            "按出现顺序、去重、忽略非快捷方式"
        );
        assert!(order_from_favorites(&[]).is_empty());
        assert!(order_from_favorites(&[0x2e, 0x00, 0x6c]).is_empty(), "截断的终止符不得命中");
    }

    #[test]
    fn registry_order_places_pins_and_appends_rest() {
        let entries = vec![
            Pin { path: "C:\\B".into(), label: "Bravo".into() },
            Pin { path: "C:\\A".into(), label: "Alpha".into() },
            Pin { path: "C:\\N".into(), label: "Newcomer".into() },
        ];
        // 前缀噪声来自序列化长度字段，匹配只看后缀。
        let order = vec!["junkzeta-alpha.lnk".to_owned(), "zeta-bravo.lnk".to_owned()];
        let out = merge_registry_order(entries, &order);
        assert_eq!(paths(&out), ["C:\\A", "C:\\B", "C:\\N"], "注册表顺序生效、未列出的追加");
    }

    #[test]
    fn empty_registry_order_falls_back_to_stable_order() {
        let entries = vec![
            Pin { path: "C:\\C".into(), label: "charlie".into() },
            Pin { path: "C:\\A".into(), label: "Alpha".into() },
        ];
        let out = merge_registry_order(entries, &[]);
        assert_eq!(paths(&out), ["C:\\A", "C:\\C"], "兜底只保证顺序稳定");
    }

    /// 保存→加载：固定项顺序与窗口顺序都必须原样回来。
    #[test]
    fn saved_order_survives_a_reload() {
        let path = std::env::temp_dir().join(format!("zf-pinned-order-{}.json",
                                                     std::process::id()));
        let store = PinStore {
            pins: vec![p("C:\\B"), p("C:\\A")],
            window_order: vec!["c:\\a\\calc.exe".to_owned()],
            ..PinStore::default()
        };
        write_store_at(&path, &store);
        let back = load_store_at(&path);
        assert_eq!(paths(&back.pins), ["C:\\B", "C:\\A"], "固定项顺序不得重排");
        assert_eq!(back.window_order, vec!["c:\\a\\calc.exe".to_owned()], "窗口顺序随文件回来");
        // 旧版只存数组的文件仍要能读，顺序照旧。
        std::fs::write(&path, r#"[{"path":"C:\\Z","label":"z"}]"#).expect("write legacy");
        let legacy = load_store_at(&path);
        assert_eq!(paths(&legacy.pins), ["C:\\Z"]);
        assert!(!legacy.user_order, "旧格式必须视为未拖动排序");
        let _ = std::fs::remove_file(&path);
    }

    /// 不带 user_order 字段的旧 store 反序列化为 false，借以自动迁移脏顺序。
    #[test]
    fn legacy_store_without_user_order_reads_false() {
        let path = std::env::temp_dir().join(format!("zf-pinned-legacy-{}.json",
                                                     std::process::id()));
        std::fs::write(&path, r#"{"pins":[{"path":"C:\\A","label":"a"}],
                                  "removed":[],"window_order":[]}"#).expect("write legacy");
        let store = load_store_at(&path);
        assert!(!store.user_order);
        assert_eq!(paths(&store.pins), ["C:\\A"]);
        let _ = std::fs::remove_file(&path);
    }

    /// 带 BOM 的文件（外部编辑器与 PowerShell 常见）必须照常读出，不能当成空配置。
    #[test]
    fn a_utf8_bom_does_not_blank_the_store() {
        let path = std::env::temp_dir().join(format!("zf-pinned-bom-{}.json",
                                                     std::process::id()));
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend_from_slice(br#"{"pins":[{"path":"C:\\A","label":"a"}],
                                   "removed":[],"window_order":[]}"#);
        std::fs::write(&path, &bytes).expect("write bom");
        let store = load_store_at(&path);
        assert_eq!(paths(&store.pins), ["C:\\A"], "带 BOM 也必须读出固定项");
        let _ = std::fs::remove_file(&path);
    }

    /// 普通保存保留原有标记，拖动保存置真，窗口顺序不被牵连。
    #[test]
    fn save_keeps_flag_and_save_user_order_sets_it() {        let path = std::env::temp_dir().join(format!("zf-pinned-flag-{}.json",
                                                     std::process::id()));
        save_at(&path, &[p("C:\\S2")], false);
        assert!(!load_store_at(&path).user_order, "普通保存不得置标记");
        save_at(&path, &[p("C:\\S2")], true);
        assert!(load_store_at(&path).user_order, "拖动排序必须置标记");
        save_at(&path, &[p("C:\\S1")], false);
        assert!(load_store_at(&path).user_order, "后续普通保存不得清标记");
        let _ = std::fs::remove_file(&path);
    }

    /// 旧版把「系统项不在保存里」当作用户取消固定，这份脏移除表必须一次性作废。
    #[test]
    fn legacy_removed_list_is_migrated_once() {
        let path = std::env::temp_dir().join(format!("zf-pinned-removed-{}.json",
                                                     std::process::id()));
        std::fs::write(&path, r#"{"pins":[{"path":"C:\\A","label":"a"}],
                                  "removed":["C:\\S1","C:\\S2"],"window_order":[]}"#)
            .expect("write legacy");
        let store = load_store_at(&path);
        assert!(store.removed.is_empty(), "旧版脏移除表必须清空");
        assert_eq!(store.removed_version, REMOVED_VERSION);
        assert_eq!(paths(&store.pins), ["C:\\A"], "迁移不得动固定项");
        // 迁移结果落盘：第二次读到的仍是已迁移状态。
        assert!(load_store_at(&path).removed.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    /// 保存只写固定项：用户显式取消固定的记录不得被顺手抹掉。
    #[test]
    fn save_leaves_the_removed_list_alone() {
        let path = std::env::temp_dir().join(format!("zf-pinned-keep-removed-{}.json",
                                                     std::process::id()));
        let store = PinStore { removed: vec!["C:\\S1".into()], ..PinStore::default() };
        write_store_at(&path, &store);
        save_at(&path, &[p("C:\\S2")], false);
        let back = load_store_at(&path);
        assert_eq!(back.removed, vec!["C:\\S1".to_owned()], "保存不得自动生成或清空移除表");
        assert_eq!(paths(&back.pins), ["C:\\S2"]);
        let _ = std::fs::remove_file(&path);
    }

    /// 置前开关往返：写入即生效，重新读文件仍是新值。
    #[test]
    fn new_pin_first_survives_a_reload() {
        let path = std::env::temp_dir().join(format!("zf-pinned-first-{}.json",
                                                     std::process::id()));
        let store = PinStore { new_pin_first: true, ..PinStore::default() };
        write_store_at(&path, &store);
        set_new_pin_first_at(&path, false).expect("写入置前开关");
        assert!(!new_pin_first_at(&path), "写入后立刻读回必须是关");
        assert!(!load_store_at(&path).new_pin_first, "重新加载后仍是关");
        set_new_pin_first_at(&path, true).expect("还原置前开关");
        assert!(load_store_at(&path).new_pin_first);
        let _ = std::fs::remove_file(&path);
    }

    /// 取消固定：该项从固定项消失，同时被记进移除表，重启后不再回来。
    #[test]
    fn remove_pin_drops_it_and_records_the_removal() {
        let path = std::env::temp_dir().join(format!("zf-pinned-remove-{}.json",
                                                     std::process::id()));
        let system = vec![p("C:\\S1"), p("C:\\S2")];
        save_at(&path, &system, false);
        remove_pin_at(&path, &system, "C:\\S1");
        let store = load_store_at(&path);
        assert_eq!(paths(&store.pins), ["C:\\S2"], "取消固定的项不得留在固定项里");
        assert_eq!(store.removed, vec!["C:\\S1".to_owned()], "取消固定必须写进移除表");
        let out = merge(store.pins, &store.removed, system, store.user_order,
                        store.new_pin_first);
        assert_eq!(paths(&out), ["C:\\S2"], "重启后该项不得复活");
        let _ = std::fs::remove_file(&path);
    }

    /// 并发落盘：文件始终可解析，各字段必须来自某一次完整写入而非撕裂混合。
    #[test]
    fn concurrent_saves_keep_every_field() {
        const THREADS: usize = 8;
        let path = std::env::temp_dir()
            .join(format!("zf-pinned-concurrent-{}.json", std::process::id()));
        write_store_at(&path, &PinStore {
            removed: vec!["C:\\Gone".into()], ..PinStore::default()
        });
        let mut handles = Vec::new();
        for t in 0..THREADS {
            let file = path.clone();
            handles.push(std::thread::spawn(move || {
                let pins: Vec<Pin> = (0..3).map(|i| p(&format!("C:\\T{t}\\P{i}"))).collect();
                let order: Vec<String> = (0..200).map(|i| format!("c:\\t{t}\\w{i}.exe")).collect();
                for round in 0..50 {
                    save_at(&file, &pins, false);
                    set_new_pin_first_at(&file, (t + round) % 2 == 0).expect("置前开关写入并读回");
                    save_window_order_at(&file, &order);
                }
            }));
        }
        for h in handles { h.join().expect("落盘线程不得 panic"); }
        let text = std::fs::read_to_string(&path).expect("读回保存文件");
        let store: PinStore = serde_json::from_str(&text).expect("文件必须是合法 JSON");
        assert_eq!(store.pins.len(), 3, "固定项不得被截断或叠加");
        let owner = store.pins[0].path.split('\\').nth(1).unwrap_or("").to_owned();
        assert!(!owner.is_empty(), "固定项路径必须完整");
        for (i, pin) in store.pins.iter().enumerate() {
            assert_eq!(pin.path, format!("C:\\{owner}\\P{i}"), "固定项必须整份来自同一个线程");
        }
        assert_eq!(store.window_order.len(), 200, "窗口顺序不得被截断");
        let head = store.window_order.first().cloned().unwrap_or_default();
        let prefix = head[..head.rfind('\\').map(|i| i + 1).unwrap_or(0)].to_owned();
        assert!(store.window_order.iter().all(|w| w.starts_with(&prefix)),
                "窗口顺序不得混入其他线程的写入");
        assert!(store.removed.iter().any(|r| key(r) == key("C:\\Gone")), "移除表不得被覆盖丢失");
        let _ = std::fs::remove_file(&path);
    }

    /// 取消固定与普通保存并发：移除记录与已删项都不得被整份覆盖抹回。
    #[test]
    fn concurrent_remove_and_save_do_not_lose_the_removal() {
        let label = "x".repeat(2000);
        let pins: Vec<Pin> = (0..20)
            .map(|i| Pin { path: format!("C:\\S{i}"), label: label.clone() })
            .collect();
        let kept: Vec<Pin> = pins.iter().filter(|x| key(&x.path) != key("C:\\S1")).cloned().collect();
        // 多轮独立复现：单轮撞窗口有概率，重复起来才能稳定暴露无锁丢失。
        for trial in 0..6 {
            let path = std::env::temp_dir().join(
                format!("zf-pinned-concurrent-remove-{}-{trial}.json", std::process::id()));
            save_at(&path, &pins, false);
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let remover = {
                let file = path.clone();
                let pins = pins.clone();
                let gate = barrier.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    remove_pin_at(&file, &pins, "C:\\S1");
                })
            };
            let writer = {
                let file = path.clone();
                let kept = kept.clone();
                let gate = barrier.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    for _ in 0..200 { save_at(&file, &kept, false); }
                })
            };
            remover.join().expect("取消固定线程不得 panic");
            writer.join().expect("保存线程不得 panic");
            let store = load_store_at(&path);
            assert!(store.removed.iter().any(|r| key(r) == key("C:\\S1")),
                    "移除记录不得丢失：第 {trial} 轮");
            assert!(store.pins.iter().all(|x| key(&x.path) != key("C:\\S1")),
                    "已取消的固定项不得复现：第 {trial} 轮");
            let _ = std::fs::remove_file(&path);
        }
    }

    /// 半途留下的临时文件既不能顶替正式文件，也不能让下次写入失败。
    #[test]
    fn a_leftover_temp_file_never_replaces_the_real_store() {
        let path = std::env::temp_dir()
            .join(format!("zf-pinned-atomic-{}.json", std::process::id()));
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        save_at(&path, &[p("C:\\A")], false);
        // 模拟上次进程写到一半留下的残片。
        std::fs::write(&tmp, b"{\"pins\":[{\"path\":\"C:\\\\HALF").expect("seed temp");
        assert_eq!(paths(&load_store_at(&path).pins), ["C:\\A"], "残片不得影响正式文件");
        save_at(&path, &[p("C:\\B")], false);
        assert_eq!(paths(&load_store_at(&path).pins), ["C:\\B"], "残片不得让写入失败");
        assert!(!tmp.exists(), "写入完成后不得留下临时文件");
        let _ = std::fs::remove_file(&path);
    }
}
