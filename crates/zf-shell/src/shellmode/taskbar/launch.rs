//! 启动入口：固定项与开始菜单应用统一走 ShellExecuteW。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

#[cfg(windows)]
pub fn open(target: &str) -> bool {
    if target == "zenfile:settings" {
        return open_settings("settings");
    }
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

/// 打开设置并把命令投递给主窗口：`cmd` 形如 `settings` 或 `settings:taskbar`。
/// 投递必须在后台线程，不能在任务栏 UI 线程里枚举窗口。
pub fn open_settings(cmd: &str) -> bool {
    let cmd = cmd.to_owned();
    std::thread::spawn(move || deliver_settings(&cmd));
    true
}

#[cfg(not(windows))]
fn deliver_settings(_cmd: &str) {}

/// 广播只在主窗口已有 IPC 目录时才落到它身上，而这份目录是按需创建的：
/// 刚启动的窗口一个都没有。这里先给在世主窗口补目录并放行前台，再广播。
#[cfg(windows)]
fn deliver_settings(cmd: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    let root = std::env::temp_dir().join(crate::edition::IPC_DIR);
    for pid in shell_window_pids() {
        if pid == 0 || pid == std::process::id() { continue; }
        if std::fs::create_dir_all(root.join(pid.to_string())).is_err() { continue; }
        // 本进程此刻是前台，放行之后对方才能把窗口抢到前面。
        unsafe { AllowSetForegroundWindow(pid) };
    }
    crate::app::ipc_broadcast_command(cmd);
}

/// 目标窗口属于别的进程，GetWindowTextW 读的是缓存标题，不会阻塞调用线程。
#[cfg(windows)]
fn shell_window_pids() -> Vec<u32> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    };
    unsafe extern "system" fn pick(hwnd: HWND, lparam: LPARAM) -> i32 {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        // 先排除自己再去读标题：对同进程窗口调用 GetWindowTextW 会把
        // WM_GETTEXT 同步送回本进程的 UI 线程，是另一个自锁入口。
        if pid == 0 || pid == std::process::id() { return 1; }
        let mut buf = [0u16; 300];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 && crate::edition::owns_title(&String::from_utf16_lossy(&buf[..n as usize])) {
            let out = &mut *(lparam as *mut Vec<u32>);
            if !out.contains(&pid) { out.push(pid); }
        }
        1
    }
    let mut pids: Vec<u32> = Vec::new();
    unsafe { EnumWindows(Some(pick), &mut pids as *mut Vec<u32> as LPARAM); }
    pids
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub label: String,
    pub target: String,
    /// 快捷方式所在的 Programs 一级子目录名；直接放在根下的为空串。
    pub group: String,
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

fn walk(dir: &Path, out: &mut Vec<AppEntry>, depth: u8, group: &str) {
    if depth > 4 || out.len() >= MAX_APPS { return; }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= MAX_APPS { break; }
        let p = e.path();
        if p.is_dir() {
            // 只有一级子目录开新分组，更深层沿用同一个分组名。
            let name = if depth == 0 {
                p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                group.to_owned()
            };
            walk(&p, out, depth + 1, &name);
            continue;
        }
        if !crate::shortcut::is_shortcut(&p) { continue; }
        let target = crate::shortcut::target(&p).unwrap_or_else(|| p.clone());
        let label = p.file_stem().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.to_string_lossy().into_owned());
        out.push(AppEntry {
            label,
            target: target.to_string_lossy().into_owned(),
            group: group.to_owned(),
        });
    }
}

struct AppCache {
    apps: Vec<AppEntry>,
    loading: bool,
    scanned: bool,
}

static CACHE: OnceLock<Mutex<AppCache>> = OnceLock::new();

fn cache() -> MutexGuard<'static, AppCache> { lock(&CACHE) }

/// 锁中毒后继续用旧数据：一次 panic 不能让面板永久空表。
fn lock(c: &'static OnceLock<Mutex<AppCache>>) -> MutexGuard<'static, AppCache> {
    c.get_or_init(|| Mutex::new(AppCache { apps: Vec::new(), loading: false, scanned: false }))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 扫描开始菜单程序目录，按名称稳定排序；实际递归与 COM 留在后台线程。
pub fn scan_apps() -> Vec<AppEntry> {
    let apps = trigger_scan(&CACHE, scan_blocking);
    if !cfg!(test) { return apps; }
    // 测试要真实列表，等后台扫描落地，否则图标夹具拿到空表。
    for _ in 0..2000 {
        if !apps_loading() { return cache().apps.clone(); }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    apps
}

/// 后台扫描是否仍在进行，供面板显示骨架。
pub fn apps_loading() -> bool { cache().loading }

/// 首次调用起一个扫描线程，之后一律返回当前缓存；同一进程只扫一次。
fn trigger_scan<F>(c: &'static OnceLock<Mutex<AppCache>>, scan: F) -> Vec<AppEntry>
where
    F: FnOnce() -> Vec<AppEntry> + Send + 'static,
{
    let mut g = lock(c);
    if !g.loading && !g.scanned {
        g.loading = true;
        g.scanned = true;
        let spawned = std::thread::Builder::new()
            .name("zf-start-menu-scan".into())
            .spawn(move || {
                let _done = ScanGuard(c);
                let apps = normalize(scan());
                lock(c).apps = apps;
            })
            .is_ok();
        if !spawned { g.loading = false; }
    }
    g.apps.clone()
}

/// 线程 panic 也要收掉 loading，否则面板永远转圈。
struct ScanGuard(&'static OnceLock<Mutex<AppCache>>);

impl Drop for ScanGuard {
    fn drop(&mut self) { lock(self.0).loading = false; }
}

fn scan_blocking() -> Vec<AppEntry> {
    let mut out = Vec::new();
    for dir in start_dirs() { walk(&dir, &mut out, 0, ""); }
    normalize(out)
}

/// 按名称稳定排序，同名再按目标排，保证每次结果一致。
fn normalize(mut out: Vec<AppEntry>) -> Vec<AppEntry> {
    out.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.target.cmp(&b.target)));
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    fn app(s: &str) -> AppEntry {
        AppEntry { label: s.into(), target: s.into(), group: String::new() }
    }

    /// 每个用例独占一份缓存，避免和真实扫描互相干扰。
    fn isolated() -> &'static OnceLock<Mutex<AppCache>> {
        Box::leak(Box::new(OnceLock::new()))
    }

    fn wait_idle(c: &'static OnceLock<Mutex<AppCache>>) -> bool {
        for _ in 0..400 {
            if !lock(c).loading { return true; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn concurrent_call_starts_one_scan() {
        let c = isolated();
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Barrier::new(8));
        let mut hs = Vec::new();
        for _ in 0..8 {
            let (runs, gate) = (runs.clone(), gate.clone());
            hs.push(std::thread::spawn(move || {
                gate.wait();
                trigger_scan(c, move || {
                    runs.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    vec![app("b"), app("a")]
                })
            }));
        }
        for h in hs { h.join().unwrap(); }
        assert!(wait_idle(c), "扫描结束后 loading 必须清掉");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "并发调用只允许启动一次扫描");
        assert_eq!(lock(c).apps, vec![app("a"), app("b")], "后台结果要按名称排好");
    }

    #[test]
    fn completed_cache_never_rescans() {
        let c = isolated();
        let runs = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let r = runs.clone();
            trigger_scan(c, move || { r.fetch_add(1, Ordering::SeqCst); vec![app("x")] });
        }
        assert!(wait_idle(c));
        trigger_scan(c, || -> Vec<AppEntry> { unreachable!("缓存完成后不得重复扫描") });
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(lock(c).apps, vec![app("x")]);
    }

    #[test]
    fn scan_panic_clears_loading() {
        let c = isolated();
        trigger_scan(c, || panic!("扫描线程失败"));
        assert!(wait_idle(c), "扫描失败也必须结束 loading，不能永久转圈");
        assert!(lock(c).apps.is_empty());
    }

    #[test]
    fn normalize_orders_ties_by_target() {
        let grouped = |label: &str, target: &str| AppEntry {
            label: label.into(), target: target.into(), group: String::new(),
        };
        let v = vec![
            app("b"),
            grouped("a", "t2"),
            app("a"),
            grouped("a", "t2"),
        ];
        let out = normalize(v);
        let got: Vec<&str> = out.iter().map(|a| a.target.as_str()).collect();
        assert_eq!(got, ["a", "t2", "b"]);
    }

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

    /// 一级子目录成为文件夹分组，更深层沿用同一分组名；根下为空串。
    #[test]
    fn walk_takes_the_first_level_folder_as_group() {
        let root = std::env::temp_dir().join(format!("zf-walk-{}", std::process::id()));
        let nested = root.join("Accessories").join("Deep");
        assert!(std::fs::create_dir_all(&nested).is_ok());
        let url = "[InternetShortcut]\nURL=https://example.com/\n";
        for (dir, name) in [(&root, "RootOne.url"), (&nested, "NestedOne.url")] {
            assert!(std::fs::write(dir.join(name), url).is_ok());
        }
        let mut out = Vec::new();
        walk(&root, &mut out, 0, "");
        let _ = std::fs::remove_dir_all(&root);
        let mut got: Vec<(String, String)> = out.into_iter()
            .map(|a| (a.label, a.group)).collect();
        got.sort();
        assert_eq!(
            got,
            vec![("NestedOne".to_owned(), "Accessories".to_owned()),
                 ("RootOne".to_owned(), String::new())],
        );
    }
}
