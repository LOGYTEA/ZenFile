//! Real installation work, always executed on a worker thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::payload;

pub struct Progress {
    pub files_total: usize,
    pub bytes_total: u64,
    pub files_done: AtomicUsize,
    pub bytes_done: AtomicU64,
    pub current: Mutex<String>,
    pub phase: Mutex<String>,
    pub stages: Mutex<Vec<(String, bool)>>,
    pub error: Mutex<Option<String>>,
    pub warnings: Mutex<Vec<String>>,
    pub finished: AtomicBool,
    pub cancelled: AtomicBool,
}

impl Progress {
    pub fn new(files: usize, bytes: u64) -> Self {
        Self {
            files_total: files,
            bytes_total: bytes,
            files_done: AtomicUsize::new(0),
            bytes_done: AtomicU64::new(0),
            current: Mutex::new(String::new()),
            phase: Mutex::new("准备中".into()),
            stages: Mutex::new(vec![
                ("复制程序文件".into(), false),
                ("创建快捷方式".into(), false),
                ("登记卸载信息".into(), false),
                (if crate::identity::WITH_PLUGINS { "应用系统集成" } else { "完成注册" }.into(), false),
            ]),
            error: Mutex::new(None),
            warnings: Mutex::new(Vec::new()),
            finished: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }
    fn stage(&self, i: usize, phase: &str) {
        if let Ok(mut g) = self.stages.lock() {
            if i > 0 && i <= g.len() { g[i - 1].1 = true; }
        }
        if let Ok(mut g) = self.phase.lock() { *g = phase.to_owned(); }
    }
    pub fn warn(&self, s: String) {
        if let Ok(mut g) = self.warnings.lock() { g.push(s); }
    }
}

pub struct Options {
    pub target: PathBuf,
    pub components: Vec<String>,
    pub mask: u32,
    pub desktop_shortcut: bool,
    pub start_shortcut: bool,
    pub assoc_groups: u32,
}

fn enabled(o: &Options, key: &str) -> bool { o.components.iter().any(|s| s == key) }

/// Which payload entries this configuration actually writes.
pub fn selected_files(o: &Options) -> Vec<&'static payload::File> {
    payload::files().iter().filter(|f| {
        for c in payload::COMPONENTS {
            if c.required || enabled(o, c.key) { continue; }
            if payload::excluded(c.key).contains(&f.path) { return false; }
        }
        true
    }).collect()
}

pub fn total_bytes(o: &Options) -> u64 {
    selected_files(o).iter().map(|f| f.raw_len).sum()
}

pub(crate) type InstallResult = Result<(usize, u64), String>;
pub(crate) type SharedInstallResult = Arc<Mutex<Option<InstallResult>>>;

pub fn spawn(p: Arc<Progress>, o: Options, done: SharedInstallResult) {
    std::thread::Builder::new()
        .name("zenfile-setup-worker".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let r = run(&p, &o);
            if let Ok(mut g) = done.lock() { *g = Some(r); }
            p.finished.store(true, Ordering::Relaxed);
        })
        .ok();
}

fn write_shortcut(
    dir: Option<PathBuf>, exe: &std::path::Path, target: &std::path::Path,
    p: &Progress, warning: &str, ensure_dir: bool,
) {
    let Some(dir) = dir else { return };
    if ensure_dir { let _ = std::fs::create_dir_all(&dir); }
    if !crate::win::make_shortcut(
        &dir.join(crate::identity::SHORTCUT), exe, target, &target.join("zenfile.ico")) {
        p.warn(warning.into());
    }
}

fn run(p: &Arc<Progress>, o: &Options) -> InstallResult {
    let files = selected_files(o);
    let total: u64 = files.iter().map(|f| f.raw_len).sum();

    // 运行中的 ZenFile 会锁定 DLL，先给出明确错误。
    let exe = o.target.join("ZenFile.exe");
    if exe.exists()
        && std::fs::OpenOptions::new().write(true).open(&exe).is_err() {
            return Err(format!("{} 正在运行，请先退出后重试安装。", crate::identity::PRODUCT).into());
        }

    p.stage(0, "复制程序文件");
    std::fs::create_dir_all(&o.target)
        .map_err(|e| format!("无法创建安装目录：{e}"))?;
    let mut written = 0u64;
    for f in &files {
        if p.cancelled.load(Ordering::Relaxed) { return Err("安装已取消".into()); }
        let dst = o.target.join(f.path.replace('/', "\\"));
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建 {}: {e}", parent.display()))?;
        }
        if let Ok(mut g) = p.current.lock() { *g = f.path.to_owned(); }
        std::fs::write(&dst, f.data())
            .map_err(|e| format!("写入 {} 失败：{e}", f.path))?;
        written += f.raw_len;
        p.files_done.fetch_add(1, Ordering::Relaxed);
        p.bytes_done.store(written, Ordering::Relaxed);
        // Keep the UI responsive and the motion visible for tiny trees.
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    p.bytes_done.store(total, Ordering::Relaxed);

    p.stage(1, "创建快捷方式");
    if enabled(o, "shortcuts") {
        if o.start_shortcut {
            write_shortcut(start_menu_dir(), &exe, &o.target, p,
                           "开始菜单快捷方式创建失败", true);
        }
        if o.desktop_shortcut {
            write_shortcut(desktop_dir(), &exe, &o.target, p,
                           "桌面快捷方式创建失败", false);
        }
    }

    p.stage(2, "登记卸载信息");
    if let Err(e) = crate::win::register_uninstall(&o.target, total) {
        p.warn(format!("卸载登记失败：{e}"));
    }

    p.stage(3, if crate::identity::WITH_PLUGINS { "应用系统集成" } else { "完成注册" });
    if crate::identity::WITH_PLUGINS && (o.mask != 0 || o.assoc_groups != 0) {
        match crate::win::apply_shell_takeover(&o.target, o.mask, o.assoc_groups) {
            Ok(n) => if n == 0 { p.warn("系统集成未写入任何项".into()); },
            Err(e) => p.warn(format!("系统集成未完全生效：{e}")),
        }
    }

    if let Ok(mut g) = p.stages.lock() {
        for s in g.iter_mut() { s.1 = true; }
    }
    if let Ok(mut g) = p.phase.lock() { *g = "安装完成".into(); }
    Ok((files.len(), total))
}

fn start_menu_dir() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|s| {
        PathBuf::from(s).join("Microsoft/Windows/Start Menu/Programs")
            .join(crate::identity::FOLDER)
    })
}

fn desktop_dir() -> Option<PathBuf> {
    // USERPROFILE\Desktop covers both the local and OneDrive-redirected cases
    // less reliably than the shell API, but avoids a COM dependency here.
    std::env::var("USERPROFILE").ok()
        .map(|s| PathBuf::from(s).join("Desktop"))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::var("APPDATA").ok()
            .and_then(|s| PathBuf::from(s).parent().map(|p| p.to_path_buf()))
            .map(|p| p.join("Desktop")))
}

/// 默认安装到 `%LOCALAPPDATA%\Programs\ZenFile`，无需管理员权限。
/// 不要上移到 `%LOCALAPPDATA%\ZenFile`：那是 cargo 缓存目录的父目录。
pub fn default_target() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(|s| PathBuf::from(s).join("Programs").join(crate::identity::FOLDER))
        .unwrap_or_else(|_| PathBuf::from(format!("C:/Users/Public/{}", crate::identity::FOLDER)))
}

/// 语言无关的「其他磁盘」候选：除系统盘外第一个存在且可写的数据盘根目录。
pub fn alt_target() -> Option<PathBuf> {
    for c in b'D'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", c as char));
        if root.is_dir() {
            return Some(root.join(crate::identity::FOLDER));
        }
    }
    None
}

/// Silent uninstall entry point: `<setup> --uninstall`.
pub fn uninstall_silent() -> i32 {
    let Some(dir) = crate::win::installed_location() else { return 0; };
    // Restore shell integration before deleting the DLL that implements it.
    crate::win::restore_shell_takeover(&dir);
    if let Some(d) = start_menu_dir() { let _ = std::fs::remove_dir_all(d); }
    if let Some(d) = desktop_dir() {
        let _ = std::fs::remove_file(d.join(crate::identity::SHORTCUT));
    }
    crate::win::unregister_uninstall();
    let _ = std::fs::remove_dir_all(&dir);
    0
}
