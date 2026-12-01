//! 启动入口：固定项与开始菜单应用统一走 ShellExecuteW。

use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn open(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = crate::shellmode::wide("open");
    let path = crate::shellmode::wide(target);
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), path.as_ptr(),
                      std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) as isize > 32
    }
}

#[cfg(not(windows))]
pub fn open(_target: &str) -> bool { false }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub label: String,
    pub target: String,
}

pub const MAX_APPS: usize = 2000;

fn start_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(a) = std::env::var_os("APPDATA") {
        out.push(PathBuf::from(a).join("Microsoft").join("Windows")
            .join("Start Menu").join("Programs"));
    }
    if let Some(p) = std::env::var_os("ProgramData") {
        out.push(PathBuf::from(p).join("Microsoft").join("Windows")
            .join("Start Menu").join("Programs"));
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<AppEntry>, depth: u8) {
    if depth > 4 || out.len() >= MAX_APPS { return; }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= MAX_APPS { break; }
        let p = e.path();
        if p.is_dir() { walk(&p, out, depth + 1); continue; }
        if !crate::shortcut::is_shortcut(&p) { continue; }
        let target = crate::shortcut::target(&p).unwrap_or_else(|| p.clone());
        let label = p.file_stem().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.to_string_lossy().into_owned());
        out.push(AppEntry { label, target: target.to_string_lossy().into_owned() });
    }
}

/// 扫描开始菜单程序目录，按名称稳定排序。
pub fn scan_apps() -> Vec<AppEntry> {
    let mut out = Vec::new();
    for dir in start_dirs() { walk(&dir, &mut out, 0); }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out.dedup_by(|a, b| a.target == b.target);
    out.truncate(MAX_APPS);
    out
}

/// 子序列模糊匹配；空查询返回全部。
pub fn matches(apps: &[AppEntry], query: &str) -> Vec<AppEntry> {
    if query.trim().is_empty() { return apps.to_vec(); }
    let q: Vec<char> = query.trim().to_ascii_lowercase().chars().collect();
    apps.iter().filter(|a| {
        let label: Vec<char> = a.label.to_ascii_lowercase().chars().collect();
        let mut it = label.iter();
        q.iter().all(|c| it.any(|x| x == c))
    }).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(s: &str) -> AppEntry { AppEntry { label: s.into(), target: s.into() } }

    #[test]
    fn empty_query_returns_all() {
        let v = vec![app("abc")];
        assert_eq!(matches(&v, ""), v);
    }

    #[test]
    fn subsequence_match() {
        let v = vec![app("Notepad"), app("Calculator")];
        let r = matches(&v, "ntd");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].label, "Notepad");
    }

    #[test]
    fn match_is_case_insensitive() {
        let v = vec![app("Firefox")];
        assert_eq!(matches(&v, "FIRE").len(), 1);
    }
}
