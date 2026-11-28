//! `.lnk` / `.url` 目标解析。
//!
//! 行内「跳转」按钮只在悬停快捷方式时出现，但绘制是逐帧的，所以解析结果
//! 必须缓存：同一路径只走一次 COM / 一次读文件，之后都是哈希表查询。
//! 解析失败也缓存 `None`，坏快捷方式不会每帧重试。
//!
//! 解析失败是常态而不是异常：`.url` 可能指向 http 地址（没有本地文件夹），
//! `.lnk` 的目标可能已被删掉。这两种情况都安静地返回 `None`，调用方据此
//! 隐藏按钮，不弹任何错误。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

fn cache() -> &'static Mutex<HashMap<PathBuf, Option<PathBuf>>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Option<PathBuf>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 扩展名是否为快捷方式（大小写不敏感）。
pub fn is_shortcut(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(e) => {
            let e = e.to_ascii_lowercase();
            e == "lnk" || e == "url"
        }
        None => false,
    }
}

/// 快捷方式指向的目标（文件或目录）。缓存，失败返回 `None`。
pub fn target(path: &Path) -> Option<PathBuf> {
    if !is_shortcut(path) { return None; }
    if let Ok(g) = cache().lock() {
        if let Some(v) = g.get(path) { return v.clone(); }
    }
    let resolved = resolve(path);
    if let Ok(mut g) = cache().lock() {
        g.insert(path.to_path_buf(), resolved.clone());
    }
    resolved
}

/// 点击「跳转」后应该导航到的文件夹：目标是目录就进它，是文件进它所在
/// 目录。目标不存在（快捷方式指向已删除的项）时返回 `None`。
pub fn reveal_folder(path: &Path) -> Option<PathBuf> {
    let t = target(path)?;
    if t.is_dir() { return Some(t); }
    let parent = t.parent()?.to_path_buf();
    if parent.is_dir() { Some(parent) } else { None }
}

fn resolve(path: &Path) -> Option<PathBuf> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "url" => resolve_url(path),
        "lnk" => resolve_lnk(path),
        _ => None,
    }
}

/// `.url` 文件里写的原始地址（保留 http / steam / magnet 这类协议），
/// 用来在列表里显示「它到底指向哪儿」。带缓存：行内按钮每帧都会问一次。
pub fn url_raw(path: &Path) -> Option<String> {
    if !path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("url")) { return None; }
    static C: OnceLock<Mutex<HashMap<PathBuf, Option<String>>>> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(v) = g.get(path) { return v.clone(); }
    }
    let v = std::fs::read_to_string(path).ok().and_then(|text| {
        text.lines().find_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            key.trim().eq_ignore_ascii_case("url")
                .then(|| value.trim().to_string())
                .filter(|s| !s.is_empty())
        })
    });
    if let Ok(mut g) = cache.lock() { g.insert(path.to_path_buf(), v.clone()); }
    v
}

/// `.url` 自己登记的图标来源：INI 里的 `IconFile=`（可带 `IconIndex=`）。
///
/// 资源管理器显示的「网址图标」就是这么来的；Shell 对 `.url` 走
/// `IShellItemImageFactory` 时常返回全透明位图，所以我们自己去读这一行。
/// 相对路径按 `.url` 所在目录解析，`%SystemRoot%` 之类会展开。
pub fn url_icon(path: &Path) -> Option<PathBuf> {
    if !path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("url")) { return None; }
    static C: OnceLock<Mutex<HashMap<PathBuf, Option<PathBuf>>>> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(v) = g.get(path) { return v.clone(); }
    }
    let v = std::fs::read_to_string(path).ok().and_then(|text| {
        let mut file = None;
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once('=') else { continue; };
            if key.trim().eq_ignore_ascii_case("iconfile") {
                file = Some(value.trim().trim_matches('"').to_string());
            }
        }
        let raw = expand_env(&file?);
        if raw.is_empty() { return None; }
        let p = PathBuf::from(&raw);
        let candidates = if p.is_absolute() { vec![p] }
            else { vec![path.parent().map(|d| d.join(&p)).unwrap_or(p.clone()), p] };
        candidates.into_iter().find(|c| c.is_file())
    });
    if let Ok(mut g) = cache.lock() { g.insert(path.to_path_buf(), v.clone()); }
    v
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find('%') {
            Some(j) => {
                let name = &tail[..j];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => { out.push('%'); out.push_str(name); out.push('%'); }
                }
                rest = &tail[j + 1..];
            }
            None => { out.push('%'); rest = tail; }
        }
    }
    out.push_str(rest);
    out
}

/// `.url` 是 INI 文本：只认 `URL=`。本地目标常见写法是
/// `file:///C:/dir/page.html`；http/https 之类没有本地目录，直接放弃。
fn resolve_url(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else { continue; };
        if !key.trim().eq_ignore_ascii_case("url") { continue; }
        let raw = value.trim();
        let rest = raw.strip_prefix("file:///")
            .or_else(|| raw.strip_prefix("file://"))
            .or_else(|| raw.strip_prefix("FILE:///"))?;
        let local = percent_decode(rest).replace('/', "\\");
        if local.is_empty() { return None; }
        return Some(PathBuf::from(local));
    }
    None
}

/// 只处理 `%XX`，URL 里的路径分隔符已在上层换成反斜杠。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
fn resolve_lnk(path: &Path) -> Option<PathBuf> {
    use windows::core::{GUID, Interface, HSTRING};
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::UI::Shell::IShellLinkW;

    // {00021401-0000-0000-C000-000000000046}
    const CLSID_SHELL_LINK: GUID =
        GUID::from_u128(0x0002_1401_0000_0000_c000_0000_0000_0046);

    init_com();
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let wide = HSTRING::from(path.as_os_str());
        pf.Load(&wide, STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        if len == 0 { return None; }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

#[cfg(not(windows))]
fn resolve_lnk(_path: &Path) -> Option<PathBuf> { None }

/// COM 初始化是每线程语义，不能做成进程级 OnceLock：别的线程初始化过的
/// apartment 不会被本线程继承。
#[cfg(windows)]
fn init_com() {
    thread_local! {
        static COM_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    COM_READY.with(|ready| {
        if ready.get() { return; }
        unsafe {
            // S_FALSE（已初始化）同样视为成功；RPC_E_CHANGED_MODE 时后续调用
            // 会失败，按「解析不到」处理，界面只是不出现跳转按钮。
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

    #[test]
    fn only_lnk_and_url_are_shortcuts() {
        assert!(is_shortcut(Path::new("C:/a/b.LNK")));
        assert!(is_shortcut(Path::new("C:/a/b.url")));
        assert!(!is_shortcut(Path::new("C:/a/b.txt")));
        assert!(!is_shortcut(Path::new("C:/a/b")));
    }

    #[test]
    fn url_file_targets_are_decoded() {
        let dir = std::env::temp_dir().join("zf-shortcut-test");
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("t.url");
        std::fs::write(&f, "[InternetShortcut]\r\nURL=file:///C:/Program%20Files/x.txt\r\n").unwrap();
        let t = target(&f).unwrap();
        assert_eq!(t, PathBuf::from(r"C:\Program Files\x.txt"));
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn http_urls_have_no_local_folder() {
        let dir = std::env::temp_dir().join("zf-shortcut-test");
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("h.url");
        std::fs::write(&f, "[InternetShortcut]\nURL=https://example.com/\n").unwrap();
        assert!(target(&f).is_none());
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn plain_files_resolve_to_nothing() {
        assert!(target(Path::new("C:/Windows/notepad.exe")).is_none());
        assert!(reveal_folder(Path::new("C:/Windows/notepad.exe")).is_none());
    }
}
