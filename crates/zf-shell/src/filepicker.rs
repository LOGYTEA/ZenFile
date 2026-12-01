//! ZenFile 系统文件选择器 — an INDEPENDENT window that IMITATES the main
//! shell's visual language (semantic palette, Fluent icons, flat chrome,
//! nav pane, breadcrumb bar, column list, status bar and the same animation
//! vocabulary) without reusing the main App or copying its layout verbatim.
//!
//! Launch: `ZenFile.exe --pick [options]` or `zenfile-pick://open?...`.
//! Result (UTF-8): `OK\n<path 1>\n...` or `CANCEL\n`.

#![allow(clippy::too_many_arguments)]

use egui::{
    Align2, Color32, ColorImage, Context, CornerRadius, FontId, Id, Painter, Pos2,
    Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
    ViewportCommand,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::anim;
use crate::coloricons::{ColorIcon, ColorIconCache};
use crate::loader;
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::{self, Theme};

pub const PICK_RESULT_FILE: &str = "zenfile-pick.txt";

// Mirrors the main shell's chrome metrics so the two windows feel like one
// product, while the picker adds its own bottom selection band.
const WIN_W: f32 = 1120.0;
const WIN_H: f32 = 760.0;
const FOOT_H: f32 = 56.0;
const MAX_ITEMS: usize = 3000;

pub const KINDS: &[(&str, &[&str])] = &[
    ("所有文件", &[]),
    ("图片", &["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico",
               "tif", "tiff", "avif", "heic"]),
    ("文档", &["txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt",
               "pptx", "rtf", "csv", "json", "xml", "odt"]),
    ("音视频", &["mp3", "wav", "flac", "m4a", "aac", "ogg", "mp4", "mkv",
                 "avi", "mov", "wmv", "webm", "m4v"]),
    ("压缩包", &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst"]),
    ("应用程序", &["exe", "msi", "msix", "appx", "bat", "cmd", "ps1", "lnk"]),
];

pub fn kind_label(kind: usize) -> &'static str {
    KINDS.get(kind).map(|x| x.0).unwrap_or("所有文件")
}

pub fn kind_allows(kind: usize, is_dir: bool, ext: &str) -> bool {
    if is_dir { return true; }
    let Some((_, list)) = KINDS.get(kind) else { return true; };
    list.is_empty() || list.contains(&ext.to_ascii_lowercase().as_str())
}

// ---------------------------------------------------------------------------
// 「文件名 / 路径」输入框里的绝对路径
//
// 真机缺陷：文件夹模式下把 `C:\...\dist` 打进「文件名」框再点「选择」，回传的
// 却是**当前目录**，列表也不动 —— 输入框里的绝对路径被整条忽略。手工逐级下钻
// 才能把深层目录加进索引范围，体验极差。
//
// 规则（与资源管理器一致，且只认**绝对**路径；纯文件名 / 空串走原有分支）：
//   文件夹模式 + 存在的目录 → 采纳该目录
//   文件模式   + 存在的文件 → 采纳该文件
//   文件模式   + 存在的目录 → 进入该目录
//   类别不符 / 不存在 / 读不到 → 页内提示，留在原地
//
// 判定与归一化都是纯函数，真实文件系统只通过 `PathProbe` 注入，便于单测。
// ---------------------------------------------------------------------------

/// 一次路径输入被探测到的真实情况（不碰文件系统，方便单测注入）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PathProbe {
    /// 存在的目录。
    Dir,
    /// 存在的文件。
    File,
    /// 根本不存在。
    Missing,
    /// 存在但读不到（权限、被独占、路径过长…）。
    Denied,
}

/// 「文件名 / 路径」输入框内容在**提交时**该被怎么理解。
#[derive(Clone, Debug, PartialEq, Eq)]
enum PickInput {
    /// 空串或纯文件名（相对形式）：完全交给原有的「cwd 拼接 / 未选中提示」逻辑。
    Plain,
    /// 直接采纳这个路径（已归一化，可直接回传给父进程）。
    Adopt(PathBuf),
    /// 文件模式下输入了存在的目录：进去（与资源管理器一致）。
    Enter(PathBuf),
    /// 看着像绝对路径，但不存在 / 类型不符 / 读不到。
    Reject,
}

/// 拒绝时的页内提示文案（纯函数，方便单测钉死措辞）。
fn pick_reject_tip(folder_mode: bool) -> &'static str {
    if folder_mode { "路径不存在或不是文件夹" } else { "路径不存在或不是文件" }
}

/// 是否形如**绝对**路径（相对名一律不猜，交回原有逻辑）。
///
/// 只在 Windows 上认盘符 / UNC / 盘根三种形式；`C:rel`（驱动器相对）故意不算，
/// 它并不是用户心里的「绝对路径」。
fn is_absolute_like(s: &str) -> bool {
    let b = s.as_bytes();
    if std::path::MAIN_SEPARATOR != '\\' { return s.starts_with('/'); }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return true;
    }
    if b.len() >= 3 && b[0] == b'\\' && b[1] == b'\\' && b[2] != b'?' && b[2] != b'.' {
        return true;
    }
    b.first() == Some(&b'\\')
}

/// 归一化后**不能再被剥掉**的前缀长度：`C:\`、`\\server\share`、`\`、`/`。
///
/// 没有它，`C:\x\y\` 会被一路剥到 `C:`（驱动器相对，父进程 `is_dir()` 直接假）。
fn root_floor(s: &str) -> usize {
    let b = s.as_bytes();
    if std::path::MAIN_SEPARATOR != '\\' {
        return usize::from(s.starts_with('/'));
    }
    if b.len() >= 2 && b[0] == b'\\' && b[1] == b'\\' {
        // UNC 根 = `\\server\share`：第 4 个分隔符（share 之后那个）的位置。
        let mut seps = 0usize;
        for (i, &c) in b.iter().enumerate() {
            if c == b'\\' {
                seps += 1;
                if seps == 4 { return i; }
            }
        }
        s.len()
    } else if b.len() >= 2 && b[1] == b':' {
        if b.len() >= 3 && b[2] == b'\\' { 3 } else { 2 }
    } else if b.first() == Some(&b'\\') {
        1
    } else {
        0
    }
}

/// 把用户在输入框里敲的一段文本归一化成可回传的路径；不是绝对路径就返回 None。
///
/// 归一化三件事：
///  1. 正斜杠统一成平台分隔符（`C:/x/y` → `C:\x\y`，Windows 两种都能跑，
///     统一是为了父进程写进 `roots` 后显示与去重一致）。
///  2. 去掉 Win32 设备前缀 `\\?\` / `\\.\`（`\\?\UNC\s\sh` → `\\s\sh`）。
///     **绝不**用 `canonicalize`：它会在 Windows 上吐 `\\?\C:\...`，父进程里
///     那套按 `;` 拆根的插件字符串会带着诡异前缀，也不好展示。
///  3. 去掉尾分隔符，但保住根（`C:\` / `\\server\share`）。
fn normalize_input_path(text: &str) -> Option<PathBuf> {
    let raw = text.trim();
    if raw.is_empty() { return None; }
    let sep = std::path::MAIN_SEPARATOR;
    let mut s: String = if sep == '\\' { raw.replace('/', "\\") } else { raw.to_owned() };
    if sep == '\\' {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            s = match rest.strip_prefix("UNC\\") {
                Some(unc) => format!(r"\\{unc}"),
                None => rest.to_owned(),
            };
        } else if let Some(rest) = s.strip_prefix(r"\\.\") {
            s = rest.to_owned();
        }
    }
    if !is_absolute_like(&s) { return None; }
    let floor = root_floor(&s);
    while s.len() > floor && s.ends_with(sep) { s.pop(); }
    if s.is_empty() || !is_absolute_like(&s) { return None; }
    Some(PathBuf::from(s))
}

/// 真实文件系统探测：不 panic、不递归、不阻塞（单次 `metadata`）。
fn probe_path(p: &Path) -> PathProbe {
    match std::fs::metadata(p) {
        Ok(md) if md.is_dir() => PathProbe::Dir,
        Ok(_) => PathProbe::File,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => PathProbe::Missing,
        Err(_) => PathProbe::Denied,
    }
}

/// 判定表本体（纯函数）：输入 → 采纳 / 进入 / 拒绝 / 交给原逻辑。
fn classify_pick_input(text: &str, folder_mode: bool,
                       probe: impl Fn(&Path) -> PathProbe) -> PickInput {
    let Some(path) = normalize_input_path(text) else { return PickInput::Plain };
    match (probe(&path), folder_mode) {
        (PathProbe::Dir, true) => PickInput::Adopt(path),
        (PathProbe::Dir, false) => PickInput::Enter(path),
        (PathProbe::File, false) => PickInput::Adopt(path),
        (PathProbe::File, true) => PickInput::Reject,
        (PathProbe::Missing, _) | (PathProbe::Denied, _) => PickInput::Reject,
    }
}

#[derive(Clone, Debug)]
pub struct PickerConfig {
    pub out: PathBuf,
    pub start: PathBuf,
    pub title: String,
    pub multi: bool,
    pub folder_mode: bool,
    pub exts: Vec<String>,
    pub kind: usize,
    /// 保存对话框的预填文件名（--pick-name）。
    pub default_name: String,
}

impl Default for PickerConfig {
    fn default() -> Self {
        Self {
            out: std::env::temp_dir().join(PICK_RESULT_FILE),
            start: dirs::home_dir().unwrap_or_default(),
            title: "选择文件".into(),
            multi: false, folder_mode: false, exts: Vec::new(), kind: 0,
            default_name: String::new(),
        }
    }
}

impl PickerConfig {
    pub fn normalized(mut self) -> Self {
        if !self.start.as_os_str().is_empty() && self.start.is_file() {
            self.start = self.start.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        }
        if !self.start.as_os_str().is_empty() && !self.start.is_dir() {
            self.start = dirs::home_dir().unwrap_or_default();
        }
        if !self.exts.is_empty() {
            for (i, (_, list)) in KINDS.iter().enumerate().skip(1) {
                if !list.is_empty() && self.exts.iter().all(|e| list.contains(&e.as_str())) {
                    self.kind = i;
                    break;
                }
            }
        }
        self
    }

    pub fn write_result(&self, paths: &[PathBuf]) {
        if paths.is_empty() { let _ = std::fs::write(&self.out, "CANCEL\n"); return; }
        let mut s = String::from("OK\n");
        for p in paths { s.push_str(&p.to_string_lossy()); s.push('\n'); }
        let _ = std::fs::write(&self.out, s);
    }
    pub fn write_cancel(&self) { let _ = std::fs::write(&self.out, "CANCEL\n"); }
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(a), Some(c)) = ((b[i + 1] as char).to_digit(16),
                                         (b[i + 2] as char).to_digit(16)) {
                out.push((a * 16 + c) as u8); i += 3; continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_args(args: &[String]) -> PickerConfig {
    let mut cfg = PickerConfig::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = || args.get(i + 1).cloned();
        match a {
            "--pick-out" => if let Some(v) = next() { cfg.out = PathBuf::from(v); i += 1; },
            "--pick-start" => if let Some(v) = next() { cfg.start = PathBuf::from(v); i += 1; },
            "--pick-title" => if let Some(v) = next() { cfg.title = v; i += 1; },
            "--pick-filter" => if let Some(v) = next() {
                cfg.exts = v.split(',').map(|x| x.trim().trim_start_matches('.')
                    .to_ascii_lowercase()).filter(|x| !x.is_empty()).collect();
                i += 1;
            },
            "--pick-name" => if let Some(v) = next() { cfg.default_name = v; i += 1; },
            "--pick-multi" => cfg.multi = true,
            "--pick-folder" => cfg.folder_mode = true,
            _ if a.starts_with("zenfile-pick:") => {
                let q = a.split_once('?').map(|x| x.1).unwrap_or("");
                for pair in q.split('&') {
                    let Some((k, v)) = pair.split_once('=') else { continue; };
                    let v = pct_decode(v);
                    match k {
                        "path" | "start" => cfg.start = PathBuf::from(&v),
                        "filter" => cfg.exts = v.split(',')
                            .map(|x| x.trim().trim_start_matches('.').to_ascii_lowercase())
                            .filter(|x| !x.is_empty()).collect(),
                        "title" => cfg.title = v,
                        "multi" => cfg.multi = v == "1" || v == "true",
                        "folder" => cfg.folder_mode = v == "1" || v == "true",
                        "out" => cfg.out = PathBuf::from(&v),
                        "name" => cfg.default_name = v,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    cfg.normalized()
}

/// **阻塞**版选择器 —— 只有不在 UI 线程上的调用者才可以用它。
///
/// 机制（为什么它绝不能跑在 UI 线程上，见 `pick_async`）：
///   * 起一个**独立进程**（`ZenFile.exe --pick …`）画选择器窗口；
///   * 父进程在这个循环里每 40 ms 轮询一次结果文件 `--pick-out`（子进程在
///     「选择 / 取消」时一次性写入 `OK\n<paths>` 或 `CANCEL\n`）；
///   * 600 s 兜底，超时或子进程自己退出就 kill 掉。
///
/// 也就是说选择器与父进程唯一的数据通道是那个临时文件，**不依赖父窗口的
/// 消息循环**。所以把它挪到工作线程是完全安全的：父窗口照常 pump 消息，
/// 子进程照常读写自己那份文件。
pub fn pick_sync(start: Option<&Path>, exts: &[&str], title: &str,
                 folder_mode: bool) -> Option<Vec<PathBuf>> {
    let exe = std::env::current_exe().ok()?;
    let out = pick_result_path();
    let _ = std::fs::remove_file(&out);
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--pick").arg("--pick-out").arg(&out).arg("--pick-title").arg(title);
    if let Some(p) = start { cmd.arg("--pick-start").arg(p.as_os_str()); }
    if !exts.is_empty() { cmd.arg("--pick-filter").arg(exts.join(",")); }
    if folder_mode { cmd.arg("--pick-folder"); }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + PICK_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(&out) {
            let _ = child.wait();
            let _ = std::fs::remove_file(&out);
            let mut lines = text.lines();
            return match lines.next() {
                Some("OK") => {
                    let v: Vec<PathBuf> = lines.filter(|s| !s.is_empty())
                        .map(PathBuf::from).collect();
                    if v.is_empty() { None } else { Some(v) }
                }
                _ => None,
            };
        }
        if let Ok(Some(_)) = child.try_wait() { break; }
        std::thread::sleep(Duration::from_millis(40));
    }
    let _ = child.kill();
    let _ = std::fs::remove_file(&out);
    None
}

/// 选择器结果文件的唯一化路径（同一毫秒并发两次也不会撞）。
fn pick_result_path() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = std::time::SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis()).unwrap_or(0);
    std::env::temp_dir().join(format!(
        "zenfile-pick-{}-{}-{}.txt", std::process::id(), stamp, n))
}

/// 选择器最长等待时间（与 `pick_sync` 的 600 s 兜底一致）。
const PICK_TIMEOUT: Duration = Duration::from_secs(600);

/// 一次**非阻塞**选择请求：UI 线程只发起、不等待。
///
/// ## 为什么必须这样（缺陷 B 的根因）
///
/// `pick_sync` 是一个 `while … sleep(40ms)` 的轮询循环。以前索引页的
/// 「添加文件夹 / 添加文件」直接在 `App::update` 里调用它，于是 UI 线程
/// 停在 `update` 里最长 600 s：winit 的消息循环不再 pump，主窗口变成
/// 「(未响应)」；而选择器是独立进程、自己 pump，看起来是活的，但它是被
/// 一个**僵死在前台的父窗口**拉起来的，`SetForegroundWindow` 在「前台窗口
/// 属于无响应线程」时会被系统拒绝，点击落不进选择器 —— 于是两个窗口互相
/// 僵住，只能强杀。
///
/// 现在：`pick_async` 立刻返回一个 `PickJob`，轮询循环跑在
/// `zenfile-pick-wait` 工作线程里，结果通过 `std::sync::mpsc` 回投；UI 在
/// 每帧的 `App::poll_index_ops` 里 `try_take()`，**永不阻塞**。
pub fn pick_async(start: Option<&Path>, exts: &[&str], title: &str,
                  folder_mode: bool) -> Option<PickJob> {
    // 参数先拷成 owned：工作线程里再起选择器子进程（`CreateProcess` 在哪个
    // 线程上调用都一样，UI 线程不必参与）。
    let start = start.map(|p| p.to_path_buf());
    let exts: Vec<String> = exts.iter().map(|e| (*e).to_owned()).collect();
    let title = title.to_owned();
    // 结果文件路径在**参数生成时**就定下来（唯一），工作线程与 UI 都不会猜错。
    let out = pick_result_path();
    let _ = std::fs::remove_file(&out);
    let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<PathBuf>>>();
    // 工作线程自己兜底：即使 UI 已经不再取结果（窗口关了 / 用户又点了别的
    // 按钮），600 s 或子进程退出后它也会收尾并退出，不会泄漏进程。
    let out_thread = out.clone();
    let spawned = std::thread::Builder::new()
        .name("zenfile-pick-wait".to_owned())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut result: Option<Vec<PathBuf>> = None;
            let exe = match std::env::current_exe() {
                Ok(e) => e,
                Err(_) => { let _ = tx.send(None); return; }
            };
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--pick").arg("--pick-out").arg(&out_thread)
                .arg("--pick-title").arg(&title);
            if let Some(p) = start.as_ref() { cmd.arg("--pick-start").arg(p.as_os_str()); }
            if !exts.is_empty() { cmd.arg("--pick-filter").arg(exts.join(",")); }
            if folder_mode { cmd.arg("--pick-folder"); }
            let Ok(mut child) = cmd.spawn() else {
                // 选择器起不来：按「取消」回投，UI 只显示一条页内提示。
                let _ = tx.send(None);
                return;
            };
            let deadline = Instant::now() + PICK_TIMEOUT;
            while Instant::now() < deadline {
                if let Ok(text) = std::fs::read_to_string(&out_thread) {
                    let _ = child.wait();
                    let mut lines = text.lines();
                    if lines.next() == Some("OK") {
                        let v: Vec<PathBuf> = lines.filter(|s| !s.is_empty())
                            .map(PathBuf::from).collect();
                        if !v.is_empty() { result = Some(v); }
                    }
                    break;
                }
                if let Ok(Some(_)) = child.try_wait() { break; }
                std::thread::sleep(Duration::from_millis(40));
            }
            if Instant::now() >= deadline {
                // 兜底：超时就杀掉选择器，别让一个看不见的子进程永远挂着。
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_file(&out_thread);
            // UI 侧接收端已经丢弃（窗口关闭）时这里失败，忽略即可。
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        let _ = std::fs::remove_file(&out);
        return None;
    }
    Some(PickJob { rx, done: false })
}

/// `pick_async` 的句柄。结果**最多取出一次**：取到之后句柄进入「已完成」，
/// 后续 `try_take` 一律返回 `None`（否则调用方一旦忘记丢弃句柄，就会把同一份
/// 结果应用两遍，例如同一条根被追加两次）。
pub struct PickJob {
    rx: std::sync::mpsc::Receiver<Option<Vec<PathBuf>>>,
    done: bool,
}

impl PickJob {
    /// 非阻塞取结果：
    ///   * `None` = 还没有结果（继续等下一帧），或本次结果已经被取走；
    ///   * `Some(Some(paths))` = 已选中；
    ///   * `Some(None)` = 取消 / 超时 / 选择器起不来。
    pub fn try_take(&mut self) -> Option<Option<Vec<PathBuf>>> {
        if self.done { return None; }
        match self.rx.try_recv() {
            Ok(v) => { self.done = true; Some(v) }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            // 工作线程没来得及投递就没了：按「取消」处理，绝不卡住界面。
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.done = true;
                Some(None)
            }
        }
    }

    /// 是否已经出过结果（调用方据此把会话状态清回 idle）。
    pub fn finished(&self) -> bool { self.done }
}

/// **仅供单测**构造 `PickJob`：真实句柄要起选择器子进程，单测里起不来，而
/// 「等待中 / 已出结果 / 结果只取一次」这套状态机又必须被验证（打开方式与
/// 自定义背景两处都靠它）。两个构造函数**不创建任何进程、不碰文件系统**。
#[cfg(test)]
impl PickJob {
    /// 工作线程还在轮询（永远不会有结果投递）。
    pub fn test_pending() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        // 发送端必须活到测试结束：一旦 drop，接收端就变成 Disconnected，
        // 会被当成「工作线程没了」而立刻返回 `Some(None)`。
        Box::leak(Box::new(tx));
        Self { rx, done: false }
    }

    /// 结果**已经**投递好（工作线程已退出）。
    pub fn test_ready(result: Option<Vec<PathBuf>>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(result);
        drop(tx);
        Self { rx, done: false }
    }
}

fn load_theme() -> Theme {
    let dark = dirs::config_dir()
        .map(|d| d.join(crate::edition::PRODUCT).join("state.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("dark").and_then(|x| x.as_bool()))
        .unwrap_or(true);
    Theme::load(dark, &loader::paths().assets)
}

pub fn run(args: &[String]) -> eframe::Result<()> {
    let cfg = parse_args(args);
    let title = format!("{} — ZenFile", cfg.title);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title.clone())
        .with_inner_size([WIN_W, WIN_H])
        .with_min_inner_size([940.0, 620.0])
        .with_decorations(false)
        .with_resizable(true);
    if let Some(icon) = crate::window_icon() { viewport = viewport.with_icon(icon); }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(&title, options, Box::new(move |cc| {
        theme::configure_fonts(&cc.egui_ctx);
        let t = load_theme();
        theme::apply_visuals(&cc.egui_ctx, t);
        Ok(Box::new(PickerApp::new(cfg, t)) as Box<dyn eframe::App>)
    }))
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum View { List, Grid }
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort { Name, Date, Type, Size }

#[derive(Clone, Debug)]
struct Item {
    path: PathBuf, name: String, is_dir: bool, size: u64,
    modified: i64, ext: String, icon: ColorIcon, hidden: bool,
}

#[derive(Clone, Copy)]
enum Cmd {
    Navigate(usize), Breadcrumb(usize), Back, Forward, Up, Refresh,
    Select { row: usize, ctrl: bool, shift: bool }, OpenRow(usize),
    Confirm, Cancel, ToggleFav(usize), NewFolder,
    SetView(View), SortBy(Sort), SetKind(usize), ToggleHidden, TogglePreview,
    FocusSearch, FocusAddress,
}

pub struct PickerApp {
    cfg: PickerConfig,
    t: Theme,
    cwd: PathBuf,
    at_root: bool,
    history: Vec<PathBuf>,
    hist_pos: usize,
    items: Vec<Item>,
    shown: Vec<usize>,
    sel: HashSet<PathBuf>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    query: String,
    address: String,
    address_edit: bool,
    pending_nav: Option<PathBuf>,
    name: String,
    view: View,
    sort: Sort,
    desc: bool,
    kind: usize,
    show_hidden: bool,
    preview_open: bool,
    scroll: f32,
    error: Option<String>,
    /// 最后一条错误文案：`error` 被清空后仍要用它把淡出画完，否则提示会「硬消失」。
    error_last: String,
    favorites: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    nav_targets: Vec<PathBuf>,
    crumb_targets: Vec<PathBuf>,
    icons: ColorIconCache,
    mono: MonoIconCache,
    app_icon: Option<TextureHandle>,
    started: Instant,
    path_gen: u64,
    finished: bool,
    new_folder: bool,
    new_name: String,
    preview_tex: Option<(TextureHandle, u32, u32)>,
    preview_key: Option<PathBuf>,
}

fn state_path(name: &str) -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join(crate::edition::PRODUCT).join(name)
}
fn load_paths(name: &str) -> Vec<PathBuf> {
    std::fs::read_to_string(state_path(name)).ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}
fn save_paths(name: &str, v: &[PathBuf]) {
    let p = state_path(name);
    if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
    let list: Vec<String> = v.iter().take(16).map(|x| x.to_string_lossy().into_owned()).collect();
    if let Ok(s) = serde_json::to_string(&list) { let _ = std::fs::write(p, s); }
}

#[cfg(windows)]
fn is_hidden_file(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.file_attributes() & 0x2 != 0).unwrap_or(false)
}
#[cfg(not(windows))]
fn is_hidden_file(_p: &Path) -> bool { false }

impl PickerApp {
    fn new(cfg: PickerConfig, t: Theme) -> Self {
        let default_name = cfg.default_name.clone();
        let mut app = Self {
            cfg, t, cwd: PathBuf::new(), at_root: true,
            history: Vec::new(), hist_pos: 0, items: Vec::new(), shown: Vec::new(),
            sel: HashSet::new(), cursor: None, anchor: None,
            query: String::new(), address: String::new(), address_edit: false,
            pending_nav: None, name: default_name, view: View::List,
            sort: Sort::Name, desc: false, kind: 0, show_hidden: false,
            preview_open: true, scroll: 0.0, error: None, error_last: String::new(),
            favorites: load_paths("picker_favorites.json"),
            recent: load_paths("picker_recent.json"),
            nav_targets: Vec::new(), crumb_targets: Vec::new(),
            icons: ColorIconCache::default(), mono: MonoIconCache::default(),
            app_icon: None, started: Instant::now(), path_gen: 0,
            finished: false, new_folder: false, new_name: String::new(),
            preview_tex: None, preview_key: None,
        };
        app.kind = app.cfg.kind;
        let start = app.cfg.start.clone();
        if start.as_os_str().is_empty() || !start.is_dir() {
            app.cwd = PathBuf::new(); app.at_root = true; app.refresh();
        } else { app.navigate(start, true); }
        app
    }

    fn at_root(&self) -> bool { self.at_root }

    fn navigate(&mut self, path: PathBuf, record: bool) {
        let target = path;
        let is_root = target.as_os_str().is_empty();
        if !is_root && !target.is_dir() {
            self.error = Some("目录不存在或无法访问".into()); return;
        }
        self.cwd = target.clone(); self.at_root = is_root;
        if record {
            self.history.truncate(self.hist_pos + 1);
            self.history.push(target.clone());
            self.hist_pos = self.history.len() - 1;
            if !is_root {
                self.recent.retain(|p| p != &target);
                self.recent.insert(0, target.clone());
                self.recent.truncate(12);
                save_paths("picker_recent.json", &self.recent);
            }
        }
        self.address = if is_root { "此电脑".into() }
                       else { target.to_string_lossy().into_owned() };
        self.query.clear(); self.name.clear(); self.sel.clear();
        self.cursor = None; self.anchor = None; self.scroll = 0.0;
        self.error = None; self.new_folder = false;
        self.path_gen = self.path_gen.wrapping_add(1);
        self.refresh();
    }

    fn refresh(&mut self) {
        self.items.clear(); self.error = None;
        if self.at_root {
            for (label, p) in [("桌面", dirs::desktop_dir()), ("文档", dirs::document_dir()),
                               ("下载", dirs::download_dir()), ("图片", dirs::picture_dir()),
                               ("音乐", dirs::audio_dir()), ("主目录", dirs::home_dir())] {
                if let Some(p) = p.filter(|q| q.is_dir()) {
                    self.items.push(Item { path: p, name: label.into(), is_dir: true,
                        size: 0, modified: 0, ext: String::new(),
                        icon: ColorIcon::Folder, hidden: false });
                }
            }
            for c in b'A'..=b'Z' {
                let p = PathBuf::from(format!("{}:\\", c as char));
                if p.is_dir() {
                    self.items.push(Item { path: p, name: format!("本地磁盘 ({}:)", c as char),
                        is_dir: true, size: 0, modified: 0, ext: String::new(),
                        icon: ColorIcon::Drive, hidden: false });
                }
            }
        } else {
            match std::fs::read_dir(&self.cwd) {
                Ok(rd) => for e in rd.flatten().take(MAX_ITEMS) {
                    let path = e.path();
                    let name = e.file_name().to_string_lossy().into_owned();
                    let meta = match e.metadata() { Ok(m) => m, Err(_) => continue };
                    let is_dir = meta.is_dir();
                    let size = if is_dir { 0 } else { meta.len() };
                    let modified = meta.modified().ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64).unwrap_or(0);
                    let ext = if is_dir { String::new() } else {
                        path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default()
                    };
                    let hidden = name.starts_with('.') || is_hidden_file(&path);
                    let icon = if is_dir { ColorIcon::Folder }
                               else { ColorIcon::for_path(&path) };
                    self.items.push(Item { path, name, is_dir, size, modified,
                                          ext, icon, hidden });
                },
                Err(e) => self.error = Some(format!("无法读取目录：{e}")),
            }
        }
        self.apply_filter();
    }

    fn apply_filter(&mut self) {
        let q = self.query.trim().to_ascii_lowercase();
        let exts = self.cfg.exts.clone();
        let kind = self.kind;
        self.shown = self.items.iter().enumerate().filter(|(_, it)| {
            if !self.show_hidden && it.hidden { return false; }
            if !q.is_empty() && !it.name.to_ascii_lowercase().contains(&q) { return false; }
            if it.is_dir { return true; }
            if !exts.is_empty() { return exts.contains(&it.ext); }
            kind_allows(kind, false, &it.ext)
        }).map(|(i, _)| i).collect();
        self.sort_items(); self.scroll = 0.0;
    }

    fn sort_items(&mut self) {
        let (sort, desc) = (self.sort, self.desc);
        self.shown.sort_by(|&a, &b| {
            let (x, y) = (&self.items[a], &self.items[b]);
            let mut o = y.is_dir.cmp(&x.is_dir);
            if o == std::cmp::Ordering::Equal {
                o = match sort {
                    Sort::Name => x.name.to_ascii_lowercase().cmp(&y.name.to_ascii_lowercase()),
                    Sort::Date => x.modified.cmp(&y.modified),
                    Sort::Type => x.ext.cmp(&y.ext).then(x.name.cmp(&y.name)),
                    Sort::Size => x.size.cmp(&y.size),
                };
            }
            if desc { o.reverse() } else { o }
        });
    }

    fn crumbs(&self) -> Vec<(String, PathBuf)> {
        if self.at_root { return vec![("此电脑".into(), PathBuf::new())]; }
        let mut v = vec![("此电脑".into(), PathBuf::new())];
        let mut chain: Vec<&Path> = self.cwd.ancestors().collect();
        chain.reverse();
        for (i, p) in chain.iter().enumerate() {
            v.push((if i == 0 { p.to_string_lossy().into_owned() }
                    else { p.file_name().map(|x| x.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.to_string_lossy().into_owned()) },
                    p.to_path_buf()));
        }
        v
    }

    fn confirm(&mut self, ctx: &Context) {
        // 输入框里是**绝对路径**时以输入为准（真机缺陷：文件夹模式下这段文本被
        // 整条忽略，点「选择」回传的是当前目录）。空串 / 纯文件名不受影响，
        // 继续走下面的原有分支。
        match classify_pick_input(&self.name, self.cfg.folder_mode, probe_path) {
            PickInput::Adopt(p) => { self.finish_with(vec![p], ctx); return; }
            PickInput::Enter(p) => { self.navigate(p, true); return; }
            PickInput::Reject => {
                self.error = Some(pick_reject_tip(self.cfg.folder_mode).to_owned());
                return;
            }
            PickInput::Plain => {}
        }
        let mut paths: Vec<PathBuf> = self.sel.iter().filter(|&p| if self.cfg.folder_mode { p.is_dir() } else { p.is_file() }).cloned()
            .collect();
        if paths.is_empty() && !self.name.trim().is_empty() && !self.cfg.folder_mode {
            let p = self.cwd.join(self.name.trim());
            if p.exists() { paths.push(p); }
            else { self.error = Some("文件不存在，请重新选择".into()); return; }
        }
        if paths.is_empty() && self.cfg.folder_mode && !self.cwd.as_os_str().is_empty() {
            paths.push(self.cwd.clone());
        }
        if paths.is_empty() { self.error = Some("请先选中一个文件或文件夹".into()); return; }
        self.finish_with(paths, ctx);
    }

    /// 选中结果的统一出口：排序 → 单选截断 → 写结果 → 关窗。
    fn finish_with(&mut self, mut paths: Vec<PathBuf>, ctx: &Context) {
        paths.sort();
        if !self.cfg.multi { paths.truncate(1); }
        self.cfg.write_result(&paths);
        self.finished = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn cancel(&mut self, ctx: &Context) {
        self.cfg.write_cancel();
        self.finished = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn color_icon(&mut self, ctx: &Context, p: &Painter, icon: ColorIcon, r: Rect) {
        let px = r.width().round().clamp(12.0, 64.0) as u32;
        if let Some(tex) = self.icons.get(ctx, icon, px) {
            p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
        }
    }
    fn mono_icon(&mut self, ctx: &Context, p: &Painter, icon: MonoIcon,
                 r: Rect, color: Color32) {
        let px = r.width().round().clamp(10.0, 48.0) as u32;
        if let Some(tex) = self.mono.get(ctx, icon, px, color) {
            p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
        }
    }
}

// ---------------------------------------------------------------------------
// Shared primitives — same flat, hairline-bordered controls as the main shell
// ---------------------------------------------------------------------------
fn text(p: &Painter, at: Pos2, s: &str, size: f32, c: Color32) {
    p.text(at, Align2::LEFT_CENTER, s, FontId::new(size, egui::FontFamily::Proportional), c);
}
fn right(p: &Painter, at: Pos2, s: &str, size: f32, c: Color32) {
    p.text(at, Align2::RIGHT_CENTER, s, FontId::new(size, egui::FontFamily::Proportional), c);
}
fn center(p: &Painter, at: Pos2, s: &str, size: f32, c: Color32) {
    p.text(at, Align2::CENTER_CENTER, s, FontId::new(size, egui::FontFamily::Proportional), c);
}
fn fit(s: &str, max: f32, size: f32) -> String {
    let w = |c: char| if (c as u32) > 0x2E80 { size } else { size * 0.55 };
    if s.chars().map(w).sum::<f32>() <= max { return s.to_owned(); }
    let mut out = String::new(); let mut used = size;
    for c in s.chars() { if used + w(c) > max { break; } out.push(c); used += w(c); }
    out.push('…'); out
}
fn hline(p: &Painter, x0: f32, x1: f32, y: f32, c: Color32) {
    p.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0_f32, c));
}
fn vline(p: &Painter, x: f32, y0: f32, y1: f32, c: Color32) {
    p.line_segment([egui::pos2(x, y0), egui::pos2(x, y1)], Stroke::new(1.0_f32, c));
}
fn chip_w(s: &str, size: f32) -> f32 {
    s.chars().map(|c| if (c as u32) > 0x2E80 { size } else { size * 0.56 })
        .sum::<f32>() + 20.0
}
fn dbl_click(ctx: &Context, key: Id, path: &Path) -> bool {
    let now = ctx.input(|i| i.time);
    let tag = path.to_string_lossy().into_owned();
    let prev: Option<(f64, String)> = ctx.data(|m| m.get_temp(key));
    let dbl = prev.as_ref().is_some_and(|(t, p)| *p == tag && now - *t < 0.42);
    ctx.data_mut(|m| m.insert_temp(key, Some((now, tag))));
    dbl
}

/// Ghost button with the main shell's hover fade + press scale.
fn flat_button(app: &mut PickerApp, ui: &mut Ui, p: &Painter, ctx: &Context,
               r: Rect, icon: MonoIcon, label: Option<&str>, primary: bool,
               enabled: bool, key: &str, a: f32) -> bool {
    let t = app.t;
    let resp = ui.interact(r, Id::new(("zfp-btn", key)), Sense::click());
    let hov = anim::fade(ctx, ("zfp-h", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(ctx, ("zfp-p", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if primary { anim::mix(t.accent, Color32::WHITE, hov * 0.14) }
             else { anim::mix(t.control_bg, t.control_hover, hov) };
    p.rect_filled(rr, CornerRadius::same(4),
                  anim::dim(if enabled { bg } else { anim::dim(bg, 0.45) }, a));
    p.rect_stroke(rr, CornerRadius::same(4),
                  Stroke::new(1.0_f32, anim::dim(if primary { t.accent } else { t.control_border }, a)),
                  StrokeKind::Inside);
    let fg = if primary { t.on_accent } else { t.text };
    let fg = if enabled { fg } else { anim::dim(fg, 0.45) };
    if let Some(l) = label {
        let ir = Rect::from_min_size(egui::pos2(rr.left() + 7.0, rr.center().y - 8.0),
                                     egui::vec2(16.0, 16.0));
        app.mono_icon(ctx, p, icon, ir, fg);
        text(p, egui::pos2(rr.left() + 28.0, rr.center().y), l, 11.5, fg);
    } else {
        let ir = Rect::from_min_size(egui::pos2(rr.center().x - 8.0, rr.center().y - 8.0),
                                     egui::vec2(16.0, 16.0));
        app.mono_icon(ctx, p, icon, ir, fg);
    }
    enabled && resp.clicked()
}

impl eframe::App for PickerApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.finished { return; }
        let now = ctx.input(|i| i.time);
        let a = anim::fade(ctx, "zfp-appear", true, 0.28);
        let sr = ctx.screen_rect();
        let mut cmds: Vec<Cmd> = Vec::new();

        // --- keyboard ------------------------------------------------------
        if !ctx.wants_keyboard_input() {
            let ctrl = ctx.input(|i| i.modifiers.ctrl);
            let shift = ctx.input(|i| i.modifiers.shift);
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                if self.address_edit || self.new_folder {
                    self.address_edit = false; self.new_folder = false;
                } else { cmds.push(Cmd::Cancel); }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                if self.address_edit {
                    self.address_edit = false;
                    self.pending_nav = Some(PathBuf::from(self.address.trim()));
                } else if self.new_folder { cmds.push(Cmd::NewFolder); }
                else { cmds.push(Cmd::Confirm); }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Backspace)) && !self.address_edit {
                cmds.push(Cmd::Up);
            }
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::L)) {
                cmds.push(Cmd::FocusAddress);
            }
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::F)) {
                cmds.push(Cmd::FocusSearch);
            }
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::A)) && !self.address_edit {
                self.sel.clear();
                for &i in &self.shown {
                    let it = &self.items[i];
                    if !it.is_dir || self.cfg.folder_mode { self.sel.insert(it.path.clone()); }
                }
            }
            let (down, up) = (ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)),
                              ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)));
            if down || up {
                let n = self.shown.len();
                if n > 0 {
                    let cur = self.cursor.unwrap_or(0);
                    let next = if down { (cur + 1).min(n - 1) } else { cur.saturating_sub(1) };
                    self.cursor = Some(next);
                    if !ctrl { self.sel.clear(); }
                    let it = &self.items[self.shown[next]];
                    self.sel.insert(it.path.clone());
                    if !it.is_dir { self.name = it.name.clone(); }
                }
            }
            let _ = shift;
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO, self.t.surface);
            let title_r = Rect::from_min_size(sr.min, egui::vec2(sr.width(), theme::TITLE_H));
            let addr_r = Rect::from_min_size(
                egui::pos2(sr.left(), title_r.bottom()),
                egui::vec2(sr.width(), theme::ADDRESS_H));
            let cmd_r = Rect::from_min_size(
                egui::pos2(sr.left(), addr_r.bottom()),
                egui::vec2(sr.width(), theme::COMMAND_H));
            let status_r = Rect::from_min_size(
                egui::pos2(sr.left(), sr.bottom() - theme::STATUS_H),
                egui::vec2(sr.width(), theme::STATUS_H));
            let foot_r = Rect::from_min_size(
                egui::pos2(sr.left(), status_r.top() - FOOT_H),
                egui::vec2(sr.width(), FOOT_H));
            let body_r = Rect::from_min_max(
                egui::pos2(sr.left(), cmd_r.bottom()),
                egui::pos2(sr.right(), foot_r.top()));

            self.draw_titlebar(ui, p, ctx, title_r, &mut cmds, a);
            self.draw_address_bar(ui, p, ctx, addr_r, &mut cmds, a);
            self.draw_command_bar(ui, p, ctx, cmd_r, &mut cmds, a);
            self.draw_body(ui, p, ctx, body_r, &mut cmds, a, now);
            self.draw_footer_band(ui, p, ctx, foot_r, &mut cmds, a);
            self.draw_status(p, status_r, a, now);
            if let Some(e) = self.error.clone() { self.error_last = e; }
            // 页内提示淡入淡出：`error` 被清掉（换目录 / 重新选择）时用它自己的
            // 0→1 过渡把最后一条文案画完，提示不会「硬消失」。
            let err_a = anim::fade(ctx, "zfp-error-fade", self.error.is_some(), anim::SLOW);
            if err_a > 0.004 && !self.error_last.is_empty() {
                let er = Rect::from_min_size(
                    egui::pos2(sr.left() + 12.0, foot_r.top() - 26.0),
                    egui::vec2(sr.width() - 24.0, 24.0));
                p.rect_filled(er, CornerRadius::same(4),
                              anim::dim(self.t.danger, 0.16 * err_a));
                text(p, egui::pos2(er.left() + 10.0, er.center().y),
                     &fit(&self.error_last, er.width() - 20.0, 10.5), 10.5,
                     anim::dim(self.t.danger, err_a));
            }
        });

        if let Some(p) = self.pending_nav.take() { self.navigate(p, true); }
        for c in cmds {
            match c {
                Cmd::Navigate(i) => if let Some(p) = self.nav_targets.get(i).cloned() {
                    self.navigate(p, true);
                },
                Cmd::Breadcrumb(i) => if let Some(p) = self.crumb_targets.get(i).cloned() {
                    self.navigate(p, true);
                },
                Cmd::Back => if self.hist_pos > 0 {
                    self.hist_pos -= 1;
                    let p = self.history[self.hist_pos].clone();
                    self.navigate(p, false);
                },
                Cmd::Forward => if self.hist_pos + 1 < self.history.len() {
                    self.hist_pos += 1;
                    let p = self.history[self.hist_pos].clone();
                    self.navigate(p, false);
                },
                Cmd::Up => if !self.at_root {
                    let p = self.cwd.parent().map(|x| x.to_path_buf()).unwrap_or_default();
                    self.navigate(p, true);
                },
                Cmd::Refresh => { self.refresh(); self.error = None; }
                Cmd::Select { row, ctrl, shift } => {
                    if let Some(&idx) = self.shown.get(row) {
                        let path = self.items[idx].path.clone();
                        if shift {
                            let anchor = self.anchor.unwrap_or(row);
                            let (lo, hi) = if anchor <= row { (anchor, row) } else { (row, anchor) };
                            self.sel.clear();
                            for r in lo..=hi {
                                if let Some(&j) = self.shown.get(r) {
                                    self.sel.insert(self.items[j].path.clone());
                                }
                            }
                        } else if ctrl {
                            if !self.sel.insert(path.clone()) { self.sel.remove(&path); }
                            self.anchor = Some(row);
                        } else {
                            self.sel.clear(); self.sel.insert(path.clone());
                            self.anchor = Some(row);
                        }
                        self.cursor = Some(row);
                        let it = &self.items[idx];
                        if !it.is_dir && !self.cfg.folder_mode { self.name = it.name.clone(); }
                        self.preview_key = Some(path);
                    }
                }
                Cmd::OpenRow(row) => if let Some(&idx) = self.shown.get(row) {
                    let it = self.items[idx].clone();
                    if it.is_dir { self.navigate(it.path, true); }
                    else if !self.cfg.folder_mode {
                        self.sel.clear(); self.sel.insert(it.path.clone());
                        self.name = it.name.clone();
                        self.confirm(ctx);
                    }
                },
                Cmd::ToggleFav(i) => if let Some(p) = self.nav_targets.get(i).cloned() {
                    if let Some(at) = self.favorites.iter().position(|x| x == &p) {
                        self.favorites.remove(at);
                    } else { self.favorites.insert(0, p); }
                    self.favorites.truncate(12);
                    save_paths("picker_favorites.json", &self.favorites);
                },
                Cmd::NewFolder => {
                    let name = self.new_name.trim().to_owned();
                    if name.is_empty() || self.at_root {
                        self.new_folder = false; self.new_name.clear();
                    } else if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
                        self.error = Some("名称包含非法字符".into());
                    } else {
                        match std::fs::create_dir(self.cwd.join(&name)) {
                            Ok(()) => {
                                self.new_folder = false; self.new_name.clear(); self.refresh();
                            }
                            Err(e) => self.error = Some(format!("创建失败：{e}")),
                        }
                    }
                }
                Cmd::SetView(v) => { self.view = v; self.scroll = 0.0; }
                Cmd::SortBy(s) => {
                    if self.sort == s { self.desc = !self.desc; }
                    else { self.sort = s; self.desc = false; }
                    self.sort_items();
                }
                Cmd::SetKind(k) => { self.kind = k; self.apply_filter(); }
                Cmd::ToggleHidden => { self.show_hidden = !self.show_hidden; self.apply_filter(); }
                Cmd::TogglePreview => { self.preview_open = !self.preview_open; }
                Cmd::FocusAddress => {
                    self.address_edit = true;
                    ctx.memory_mut(|m| m.request_focus(Id::new("zfp-address")));
                }
                Cmd::FocusSearch => {
                    ctx.memory_mut(|m| m.request_focus(Id::new("zfp-search")));
                }
                Cmd::Confirm => self.confirm(ctx),
                Cmd::Cancel => self.cancel(ctx),
            }
        }
        if a < 0.999 || now < 1.0 { ctx.request_repaint_after(Duration::from_millis(16)); }
    }
}

impl PickerApp {
    fn draw_titlebar(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                     r: Rect, cmds: &mut Vec<Cmd>, a: f32) {
        let t = self.t;
        p.rect_filled(r, CornerRadius::ZERO, anim::dim(t.titlebar, a));
        hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
        // Brand icon — the main shell uses the same folder glyph as its mark.
        let brand = Rect::from_min_size(egui::pos2(r.left() + 10.0, r.center().y - 10.0),
                                        egui::vec2(20.0, 20.0));
        self.color_icon(ctx, p, ColorIcon::Folder, brand);
        text(p, egui::pos2(brand.right() + 8.0, r.center().y), "ZenFile", 12.0,
             anim::dim(t.text_sub, a));
        // A distinct mode chip — this is a picker, not the browser itself.
        let chip = Rect::from_min_size(egui::pos2(brand.right() + 76.0, r.center().y - 11.0),
                                       egui::vec2(96.0, 22.0));
        p.rect_filled(chip, CornerRadius::same(4), anim::dim(t.accent, 0.18 * a));
        center(p, chip.center(), &self.cfg.title, 11.0, anim::dim(t.accent, a));
        text(p, egui::pos2(chip.right() + 12.0, r.center().y),
             "ZenFile 文件选择器", 10.5, anim::dim(t.text_faint, a));

        let drag_r = Rect::from_min_max(r.min,
            egui::pos2(r.right() - theme::WINBTN_W * 2.0, r.bottom()));
        let drag = ui.interact(drag_r, Id::new("zfp-drag"), Sense::click_and_drag());
        if drag.dragged() { ctx.send_viewport_cmd(ViewportCommand::StartDrag); }
        let min_r = Rect::from_min_size(
            egui::pos2(r.right() - theme::WINBTN_W * 2.0, r.top()),
            egui::vec2(theme::WINBTN_W, r.height()));
        let close_r = Rect::from_min_size(
            egui::pos2(r.right() - theme::WINBTN_W, r.top()),
            egui::vec2(theme::WINBTN_W, r.height()));
        for (rr, icon, key, cmd) in [
            (min_r, MonoIcon::Subtract, "zfp-min", None),
            (close_r, MonoIcon::Dismiss, "zfp-close", Some(Cmd::Cancel)),
        ] {
            let resp = ui.interact(rr, Id::new(key), Sense::click());
            let hov = anim::fade(ctx, (key, "h"), resp.hovered(), anim::HOVER);
            if hov > 0.001 {
                p.rect_filled(rr, CornerRadius::ZERO,
                              anim::dim(t.control_hover, hov * a));
            }
            let ir = Rect::from_center_size(rr.center(), egui::vec2(12.0, 12.0));
            self.mono_icon(ctx, p, icon, ir, anim::dim(t.text_sub, a));
            if resp.clicked() {
                if let Some(c) = cmd { cmds.push(c); }
                else { ctx.send_viewport_cmd(ViewportCommand::Minimized(true)); }
            }
        }
    }

    fn draw_address_bar(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                        r: Rect, cmds: &mut Vec<Cmd>, a: f32) {
        let t = self.t;
        p.rect_filled(r, CornerRadius::ZERO, anim::dim(t.chrome, a));
        hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
        let y = r.top() + 7.0;
        let mut x = r.left() + 8.0;
        let nav: [(MonoIcon, &str, bool, Cmd); 4] = [
            (MonoIcon::ArrowLeft, "zfp-back", self.hist_pos > 0, Cmd::Back),
            (MonoIcon::ArrowRight, "zfp-fwd", self.hist_pos + 1 < self.history.len(), Cmd::Forward),
            (MonoIcon::ArrowUp, "zfp-up", !self.at_root, Cmd::Up),
            (MonoIcon::Refresh, "zfp-refresh", true, Cmd::Refresh),
        ];
        for (icon, key, enabled, cmd) in nav {
            let rr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(30.0, 30.0));
            if flat_button(self, ui, p, ctx, rr, icon, None, false, enabled, key, a) {
                cmds.push(cmd);
            }
            x += 32.0;
        }
        let search_w = 196.0;
        let crumb_end = r.right() - search_w - 20.0;
        self.crumb_targets.clear();
        if self.address_edit {
            let ar = Rect::from_min_size(egui::pos2(x + 6.0, y),
                egui::vec2((crumb_end - x - 12.0).max(120.0), 30.0));
            p.rect_filled(ar, CornerRadius::same(4), anim::dim(t.row_selected, a));
            p.rect_stroke(ar, CornerRadius::same(4),
                          Stroke::new(1.0_f32, t.accent), StrokeKind::Inside);
            let mut av = self.address.clone();
            let _ = ui.put(ar.shrink2(egui::vec2(8.0, 2.0)),
                egui::TextEdit::singleline(&mut av).id(Id::new("zfp-address"))
                    .frame(false).font(FontId::new(11.5, egui::FontFamily::Proportional))
                    .hint_text("输入完整路径后回车 · Esc 取消").text_color(t.text));
            if av != self.address { self.address = av; }
        } else {
            let crumbs = self.crumbs();
            let mut cx = x + 6.0;
            for (i, (label, path)) in crumbs.iter().enumerate() {
                let w = chip_w(label, 11.0).min(140.0);
                if cx + w > crumb_end { break; }
                let cr = Rect::from_min_size(egui::pos2(cx, y), egui::vec2(w, 30.0));
                let resp = ui.interact(cr, Id::new(("zfp-crumb", i)), Sense::click());
                let hov = anim::fade(ctx, ("zfp-crumb-h", i), resp.hovered(), anim::HOVER);
                p.rect_filled(cr, CornerRadius::same(4),
                              anim::mix(t.control_bg, t.control_hover, hov));
                p.rect_stroke(cr, CornerRadius::same(4),
                              Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
                center(p, cr.center(), &fit(label, w - 10.0, 11.0), 11.0,
                       if i + 1 == crumbs.len() { t.accent } else { t.text_sub });
                self.crumb_targets.push(path.clone());
                if resp.clicked() { cmds.push(Cmd::Breadcrumb(self.crumb_targets.len() - 1)); }
                cx += w + 3.0;
                if i + 1 < crumbs.len() {
                    text(p, egui::pos2(cx, y + 15.0), "›", 10.5, t.text_faint);
                    cx += 11.0;
                }
            }
        }
        let sr = Rect::from_min_size(
            egui::pos2(r.right() - search_w - 10.0, y), egui::vec2(search_w, 30.0));
        p.rect_filled(sr, CornerRadius::same(4), t.control_bg);
        p.rect_stroke(sr, CornerRadius::same(4),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        self.mono_icon(ctx, p, MonoIcon::Search,
            Rect::from_min_size(egui::pos2(sr.left() + 7.0, sr.center().y - 7.0),
                                egui::vec2(14.0, 14.0)), t.text_faint);
        let mut q = self.query.clone();
        let _ = ui.put(Rect::from_min_max(
                egui::pos2(sr.left() + 26.0, sr.top() + 2.0),
                egui::pos2(sr.right() - 6.0, sr.bottom() - 2.0)),
            egui::TextEdit::singleline(&mut q).id(Id::new("zfp-search"))
                .frame(false).font(FontId::new(11.0, egui::FontFamily::Proportional))
                .hint_text("搜索").text_color(t.text));
        if q != self.query { self.query = q; self.apply_filter(); }
    }

    fn draw_command_bar(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                        r: Rect, cmds: &mut Vec<Cmd>, a: f32) {
        let t = self.t;
        p.rect_filled(r, CornerRadius::ZERO, anim::dim(t.chrome, a));
        hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
        let h = theme::COMMAND_H - 14.0;
        let y = r.top() + 7.0;
        let mut x = r.left() + 8.0;
        let mk = Rect::from_min_size(egui::pos2(x, y), egui::vec2(112.0, h));
        x += 120.0;
        if flat_button(self, ui, p, ctx, mk, MonoIcon::FolderAdd, Some("新建文件夹"),
                       false, !self.at_root, "zfp-new", a) {
            self.new_folder = !self.new_folder; self.new_name.clear();
        }
        if self.new_folder {
            let fr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(170.0, h));
            p.rect_filled(fr, CornerRadius::same(4), t.control_bg);
            p.rect_stroke(fr, CornerRadius::same(4),
                          Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
            let mut nn = self.new_name.clone();
            let _ = ui.put(fr.shrink2(egui::vec2(6.0, 2.0)),
                egui::TextEdit::singleline(&mut nn).frame(false)
                    .font(FontId::new(10.5, egui::FontFamily::Proportional))
                    .hint_text("名称，回车创建").text_color(t.text));
            self.new_name = nn;
            x += 178.0;
            let ok_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(52.0, h));
            x += 60.0;
            if flat_button(self, ui, p, ctx, ok_r, MonoIcon::Add, None, true,
                           true, "zfp-newok", a) { cmds.push(Cmd::NewFolder); }
        }
        for (icon, label, v, key) in [
            (MonoIcon::AppsListDetail, "列表", View::List, "zfp-list"),
            (MonoIcon::Grid, "网格", View::Grid, "zfp-grid"),
        ] {
            let rr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(66.0, h));
            if flat_button(self, ui, p, ctx, rr, icon, Some(label), self.view == v,
                           true, key, a) { cmds.push(Cmd::SetView(v)); }
            x += 70.0;
        }
        for (i, (label, s)) in [("名称", Sort::Name), ("修改日期", Sort::Date),
                                ("类型", Sort::Type), ("大小", Sort::Size)].iter().enumerate() {
            let w = if *label == "修改日期" { 74.0 } else { 52.0 };
            let rr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let on = self.sort == *s;
            let arrow = if on && self.desc { " ↓" } else if on { " ↑" } else { "" };
            if flat_button(self, ui, p, ctx, rr, MonoIcon::Sort,
                           Some(&format!("{}{}", label, arrow)), on, true,
                           &format!("zfp-sort{i}"), a) { cmds.push(Cmd::SortBy(*s)); }
            x += w + 4.0;
        }
        let kind_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(112.0, h));
        x += 118.0;
        if flat_button(self, ui, p, ctx, kind_r, MonoIcon::Filter,
                       Some(&format!("{} ▾", kind_label(self.kind))), false,
                       true, "zfp-kind", a) {
            cmds.push(Cmd::SetKind((self.kind + 1) % KINDS.len()));
        }
        let hid_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(72.0, h));
        x += 78.0;
        if flat_button(self, ui, p, ctx, hid_r, MonoIcon::Eye,
                       Some("隐藏项"), self.show_hidden, true, "zfp-hidden", a) {
            cmds.push(Cmd::ToggleHidden);
        }
        let prev_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(64.0, h));
        if flat_button(self, ui, p, ctx, prev_r, MonoIcon::PanelRight,
                       Some("预览"), self.preview_open, true, "zfp-preview", a) {
            cmds.push(Cmd::TogglePreview);
        }
        right(p, egui::pos2(r.right() - 12.0, r.center().y),
              &format!("{} 项 · 已选 {}", self.shown.len(), self.sel.len()),
              10.5, t.text_faint);
    }

    fn quick_entries(&self) -> Vec<(PathBuf, String)> {
        let mut v: Vec<(PathBuf, String)> = self.favorites.iter()
            .map(|p| (p.clone(), p.file_name().map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()))).collect();
        for (label, p) in [("桌面", dirs::desktop_dir()), ("文档", dirs::document_dir()),
                           ("下载", dirs::download_dir()), ("图片", dirs::picture_dir()),
                           ("音乐", dirs::audio_dir())] {
            if let Some(p) = p.filter(|q| q.is_dir()) {
                if !v.iter().any(|(x, _)| x == &p) { v.push((p, label.into())); }
            }
        }
        v
    }
    fn drive_entries(&self) -> Vec<(PathBuf, String)> {
        let mut v = Vec::new();
        for c in b'A'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", c as char));
            if p.is_dir() { v.push((p, format!("本地磁盘 ({}:)", c as char))); }
        }
        v
    }

    fn draw_nav_section(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                        nav_r: Rect, y: &mut f32, title: &str,
                        rows: Vec<(PathBuf, String)>, cmds: &mut Vec<Cmd>, a: f32) {
        if rows.is_empty() { return; }
        text(p, egui::pos2(nav_r.left() + 16.0, *y + 10.0), title, 11.0,
             anim::dim(self.t.text_sub, a));
        *y += 24.0;
        for (path, label) in rows {
            if *y > nav_r.bottom() - 28.0 { break; }
            let idx = self.nav_targets.len();
            let rr = Rect::from_min_size(egui::pos2(nav_r.left() + 6.0, *y),
                egui::vec2(nav_r.width() - 12.0, theme::ROW_H));
            let resp = ui.interact(rr, Id::new(("zfp-nav", idx)), Sense::click());
            let active = path == self.cwd && !self.at_root();
            let hov = anim::fade(ctx, ("zfp-nav-h", idx), resp.hovered(), anim::HOVER);
            if active || hov > 0.01 {
                p.rect_filled(rr, CornerRadius::same(4),
                    anim::mix(if active { self.t.row_selected } else { self.t.control_bg },
                              self.t.row_hover, hov * 0.7));
            }
            let ir = Rect::from_min_size(egui::pos2(rr.left() + 10.0, rr.center().y - 8.0),
                                          egui::vec2(16.0, 16.0));
            self.mono_icon(ctx, p, if active { MonoIcon::FolderOpen } else { MonoIcon::Navigation },
                           ir, if active { self.t.accent } else { self.t.text_sub });
            text(p, egui::pos2(rr.left() + 34.0, rr.center().y),
                 &fit(&label, rr.width() - 62.0, 11.0), 11.0,
                 if active { self.t.text } else { self.t.text_sub });
            self.nav_targets.push(path.clone());
            if resp.clicked() { cmds.push(Cmd::Navigate(idx)); }
            let pin_r = Rect::from_min_size(
                egui::pos2(rr.right() - 24.0, rr.center().y - 9.0),
                egui::vec2(18.0, 18.0));
            let pin = ui.interact(pin_r, Id::new(("zfp-pin", idx)), Sense::click());
            let faved = self.favorites.contains(&path);
            let ph = anim::fade(ctx, ("zfp-pin-h", idx), pin.hovered(), anim::HOVER);
            self.mono_icon(ctx, p, MonoIcon::Pin, pin_r.shrink(2.0),
                anim::dim(if faved { self.t.accent } else { self.t.text_faint },
                          if faved { 1.0 } else { 0.45 + 0.55 * ph }));
            if pin.clicked() { cmds.push(Cmd::ToggleFav(idx)); }
            *y += theme::ROW_H + 1.0;
        }
        *y += 10.0;
    }

    fn draw_body(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                 r: Rect, cmds: &mut Vec<Cmd>, a: f32, now: f64) {
        let t = self.t;
        let nav_r = Rect::from_min_size(r.min, egui::vec2(theme::NAV_W, r.height()));
        let prev_r = if self.preview_open {
            Rect::from_min_max(egui::pos2(r.right() - theme::PREVIEW_W, r.top()), r.max)
        } else { Rect::from_min_max(egui::pos2(r.right(), r.top()), r.max) };
        let list_r = Rect::from_min_max(
            egui::pos2(nav_r.right(), r.top()),
            egui::pos2(prev_r.left(), r.bottom()));
        p.rect_filled(nav_r, CornerRadius::ZERO, t.surface);
        p.rect_filled(list_r, CornerRadius::ZERO, t.list_bg);
        vline(p, nav_r.right() - 0.5, nav_r.top(), nav_r.bottom(), t.border);
        if self.preview_open {
            p.rect_filled(prev_r, CornerRadius::ZERO, t.surface);
            vline(p, prev_r.left() + 0.5, prev_r.top(), prev_r.bottom(), t.border);
        }

        self.nav_targets.clear();
        let head = Rect::from_min_size(nav_r.min, egui::vec2(nav_r.width(), 42.0));
        let burger = Rect::from_min_size(
            egui::pos2(head.left() + 8.0, head.top() + 6.0), egui::vec2(30.0, 30.0));
        let bh = anim::fade(ctx, "zfp-burger",
            ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| burger.contains(q))),
            anim::HOVER);
        if bh > 0.001 {
            p.rect_filled(burger, CornerRadius::same(4),
                          anim::dim(t.control_hover, bh));
        }
        self.mono_icon(ctx, p, MonoIcon::Navigation,
            Rect::from_center_size(burger.center(), egui::vec2(16.0, 16.0)), t.text_sub);
        text(p, egui::pos2(head.left() + 46.0, head.center().y), "导航窗格", 12.0, t.text_sub);
        let mut y = head.bottom() + 6.0;
        let na = anim::enter(ctx, "zfp-nav-in", 0.06, 0.30);
        let quick = self.quick_entries();
        self.draw_nav_section(ui, p, ctx, nav_r, &mut y, "快速访问", quick, cmds, na);
        let drives = self.drive_entries();
        self.draw_nav_section(ui, p, ctx, nav_r, &mut y, "此电脑", drives, cmds, na);
        let recent: Vec<(PathBuf, String)> = self.recent.iter().take(6)
            .map(|p| (p.clone(), p.file_name().map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()))).collect();
        self.draw_nav_section(ui, p, ctx, nav_r, &mut y, "最近位置", recent, cmds, na);

        let head_r = Rect::from_min_size(list_r.min,
            egui::vec2(list_r.width(), theme::HEADER_H));
        let content_r = Rect::from_min_max(
            egui::pos2(list_r.left(), head_r.bottom()), list_r.max);
        p.rect_filled(head_r, CornerRadius::ZERO, t.chrome);
        hline(p, head_r.left(), head_r.right(), head_r.bottom() - 0.5, t.border);
        let cw = content_r.width();
        let cols = [("名称", 0.0_f32), ("修改日期", cw * 0.54),
                    ("类型", cw * 0.76), ("大小", cw * 0.89)];
        for (i, (label, off)) in cols.iter().enumerate() {
            let hr = Rect::from_min_size(
                egui::pos2(head_r.left() + 10.0 + *off, head_r.top()),
                egui::vec2(90.0, theme::HEADER_H));
            text(p, egui::pos2(hr.left(), hr.center().y), label, 10.5, t.text_sub);
            let resp = ui.interact(hr, Id::new(("zfp-head", i)), Sense::click());
            if resp.clicked() {
                cmds.push(Cmd::SortBy(match i {
                    0 => Sort::Name, 1 => Sort::Date, 2 => Sort::Type, _ => Sort::Size }));
            }
            if i > 0 { vline(p, head_r.left() + *off - 8.0, head_r.top() + 5.0,
                             head_r.bottom() - 5.0, t.divider); }
        }
        if self.view == View::List {
            self.draw_list(ui, p, ctx, content_r, cmds, a, now);
        } else {
            self.draw_grid(ui, p, ctx, content_r, cmds, a, now);
        }
        if self.preview_open { self.draw_preview(p, ctx, prev_r, a); }
    }

    fn draw_list(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                 r: Rect, cmds: &mut Vec<Cmd>, a: f32, now: f64) {
        let t = self.t;
        let max_off = (self.shown.len() as f32 * theme::ROW_H - r.height()).max(0.0);
        if ui.rect_contains_pointer(r) {
            let delta = ctx.input(|i| i.smooth_scroll_delta.y);
            if delta.abs() > 0.001 { self.scroll -= delta; }
        }
        self.scroll = self.scroll.clamp(0.0, max_off);
        let cp = p.with_clip_rect(r);
        if self.shown.is_empty() {
            center(&cp, r.center(),
                   if self.error.is_some() { "无法读取此目录" } else { "没有匹配的项目" },
                   11.5, t.text_faint);
            return;
        }
        let cw = r.width();
        let ctrl = ctx.input(|i| i.modifiers.ctrl);
        let shift = ctx.input(|i| i.modifiers.shift);
        let shown = self.shown.clone();
        for (row, &idx) in shown.iter().enumerate() {
            let y = r.top() + row as f32 * theme::ROW_H - self.scroll;
            if y + theme::ROW_H < r.top() - 1.0 || y > r.bottom() + 1.0 { continue; }
            let it = self.items[idx].clone();
            let rr = Rect::from_min_max(
                egui::pos2(r.left() + 3.0, y + 1.0),
                egui::pos2(r.right() - 3.0, y + theme::ROW_H - 1.0));
            let resp = ui.interact(rr, Id::new(("zfp-row", row)), Sense::click());
            let selected = self.sel.contains(&it.path);
            let hov = anim::fade(ctx, ("zfp-row-h", row), resp.hovered(), anim::HOVER);
            if selected || hov > 0.01 {
                cp.rect_filled(rr, CornerRadius::same(4),
                    anim::mix(if selected { t.row_selected } else { t.list_bg },
                              t.row_hover, hov * 0.7));
            }
            let enter = anim::enter(ctx, ("zfp-rise", self.path_gen, row.min(24)),
                                    0.02 + row.min(24) as f32 * 0.008, 0.26);
            let rise = (1.0 - enter) * 8.0;
            let ir = Rect::from_min_size(
                egui::pos2(rr.left() + 8.0 + rise * 0.2, rr.center().y - 9.0),
                egui::vec2(18.0, 18.0));
            self.color_icon(ctx, &cp, it.icon, ir);
            text(&cp, egui::pos2(rr.left() + 34.0 + rise, rr.center().y),
                 &fit(&it.name, cw * 0.50, 11.0), 11.0, anim::dim(t.text, enter * a));
            text(&cp, egui::pos2(rr.left() + cw * 0.54, rr.center().y),
                 &fit(&loader::format_time(it.modified), cw * 0.20, 10.0), 10.0,
                 anim::dim(t.text_sub, enter * a));
            let kind = if it.is_dir { "文件夹".to_owned() }
                       else if it.ext.is_empty() { "文件".to_owned() }
                       else { format!("{} 文件", it.ext.to_uppercase()) };
            text(&cp, egui::pos2(rr.left() + cw * 0.76, rr.center().y),
                 &fit(&kind, cw * 0.12, 10.0), 10.0,
                 anim::dim(t.text_sub, enter * a));
            let sz = if it.is_dir { String::new() } else { loader::format_size(it.size) };
            right(&cp, egui::pos2(rr.right() - 24.0, rr.center().y), &sz, 10.0,
                  anim::dim(t.text_sub, enter * a));
            if resp.clicked() {
                let dbl = resp.double_clicked()
                    || dbl_click(ctx, Id::new("zfp-dbl"), &it.path);
                cmds.push(Cmd::Select { row, ctrl, shift });
                if dbl { cmds.push(Cmd::OpenRow(row)); }
            }
        }
        if max_off > 0.0 {
            let track = Rect::from_min_size(
                egui::pos2(r.right() - 20.0, r.top() + 3.0),
                egui::vec2(3.0, r.height() - 6.0));
            p.rect_filled(track, CornerRadius::same(1), t.divider);
            let frac = (r.height() / (self.shown.len() as f32 * theme::ROW_H)).min(1.0);
            let th = (track.height() * frac).max(18.0);
            let ty = track.top() + (track.height() - th) * (self.scroll / max_off);
            p.rect_filled(Rect::from_min_size(egui::pos2(track.left(), ty),
                                              egui::vec2(3.0, th)),
                          CornerRadius::same(1), t.accent);
        }
        let _ = now;
    }

    fn draw_grid(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                 r: Rect, cmds: &mut Vec<Cmd>, a: f32, now: f64) {
        let t = self.t;
        let cols = ((r.width() - 16.0) / 104.0).floor().max(2.0) as usize;
        let cell_w = (r.width() - 16.0) / cols as f32;
        let cell_h = 96.0;
        let rows = self.shown.len().div_ceil(cols);
        let max_off = (rows as f32 * cell_h - r.height()).max(0.0);
        if ui.rect_contains_pointer(r) {
            let delta = ctx.input(|i| i.smooth_scroll_delta.y);
            if delta.abs() > 0.001 { self.scroll -= delta; }
        }
        self.scroll = self.scroll.clamp(0.0, max_off);
        let cp = p.with_clip_rect(r);
        let ctrl = ctx.input(|i| i.modifiers.ctrl);
        let shift = ctx.input(|i| i.modifiers.shift);
        let shown = self.shown.clone();
        for (row, &idx) in shown.iter().enumerate() {
            let (c, rw) = (row % cols, row / cols);
            let tile = Rect::from_min_size(
                egui::pos2(r.left() + 8.0 + c as f32 * cell_w,
                           r.top() + 8.0 + rw as f32 * cell_h - self.scroll),
                egui::vec2(cell_w - 8.0, cell_h - 8.0));
            if tile.bottom() < r.top() || tile.top() > r.bottom() { continue; }
            let it = self.items[idx].clone();
            let resp = ui.interact(tile, Id::new(("zfp-tile", row)), Sense::click());
            let selected = self.sel.contains(&it.path);
            let hov = anim::fade(ctx, ("zfp-tile-h", row), resp.hovered(), anim::HOVER);
            cp.rect_filled(tile, CornerRadius::same(6),
                anim::mix(if selected { t.row_selected } else { t.control_bg },
                          t.row_hover, hov * 0.7));
            let enter = anim::enter(ctx, ("zfp-tile-rise", self.path_gen, row.min(24)),
                                    0.02 + row.min(24) as f32 * 0.01, 0.28);
            let ir = Rect::from_center_size(
                egui::pos2(tile.center().x, tile.top() + 32.0),
                egui::vec2(40.0, 40.0) * (0.86 + enter * 0.14));
            self.color_icon(ctx, &cp, it.icon, ir);
            center(&cp, egui::pos2(tile.center().x, tile.top() + 62.0),
                   &fit(&it.name, tile.width() - 12.0, 10.0), 10.0,
                   anim::dim(t.text, enter * a));
            if resp.clicked() {
                let dbl = resp.double_clicked()
                    || dbl_click(ctx, Id::new("zfp-dbl"), &it.path);
                cmds.push(Cmd::Select { row, ctrl, shift });
                if dbl { cmds.push(Cmd::OpenRow(row)); }
            }
        }
        let _ = now;
    }

    fn draw_preview(&mut self, p: &Painter, ctx: &Context, r: Rect, a: f32) {
        let t = self.t;
        let inner = r.shrink(12.0);
        let chosen = self.sel.iter().next().cloned()
            .or_else(|| self.cursor.and_then(|i| self.shown.get(i)
                .map(|&j| self.items[j].path.clone())));
        text(p, egui::pos2(inner.left(), inner.top() + 12.0), "预览", 11.0,
             anim::dim(t.text_sub, a));
        hline(p, inner.left(), inner.right(), inner.top() + 28.0, t.border);
        let Some(path) = chosen else {
            center(p, egui::pos2(inner.center().x, r.center().y),
                   "选中一个项目查看详情", 10.5, t.text_faint);
            return;
        };
        let it = self.items.iter().find(|x| x.path == path).cloned();
        let is_image = it.as_ref().map(|x| KINDS[1].1.contains(&x.ext.as_str()))
            .unwrap_or(false);
        let art_r = Rect::from_min_size(
            egui::pos2(inner.left(), inner.top() + 38.0),
            egui::vec2(inner.width(), 148.0));
        p.rect_filled(art_r, CornerRadius::same(6), t.control_bg);
        p.rect_stroke(art_r, CornerRadius::same(6),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        if is_image {
            if self.preview_key.as_ref() != Some(&path) || self.preview_tex.is_none() {
                self.preview_tex = loader::image_preview(&path, 400, 280).map(|(rgba, w, h, _, _)| (ctx.load_texture("zfp-preview",
                            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba),
                            TextureOptions::LINEAR), w, h));
                self.preview_key = Some(path.clone());
            }
            if let Some((tex, w, h)) = &self.preview_tex {
                let fr = Rect::from_center_size(art_r.center(),
                    egui::vec2((art_r.width() - 12.0).min(*w as f32),
                               (art_r.height() - 12.0).min(*h as f32)));
                p.image(tex.id(), fr,
                        Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE);
            }
        } else if let Some(it) = &it {
            let ir = Rect::from_center_size(art_r.center(), egui::vec2(64.0, 64.0));
            self.color_icon(ctx, p, it.icon, ir);
        }
        let name = path.file_name().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        text(p, egui::pos2(inner.left(), inner.top() + 200.0),
             &fit(&name, inner.width(), 11.5), 11.5, t.text);
        let rows: Vec<(&str, String)> = vec![
            ("类型", it.as_ref().map(|x| if x.is_dir { "文件夹".into() }
                else if x.ext.is_empty() { "文件".into() }
                else { format!("{} 文件", x.ext.to_uppercase()) }).unwrap_or_default()),
            ("大小", it.as_ref().filter(|x| !x.is_dir)
                .map(|x| loader::format_size(x.size)).unwrap_or_else(|| "—".into())),
            ("修改时间", it.as_ref().map(|x| loader::format_time(x.modified))
                .unwrap_or_default()),
        ];
        for (i, (k, v)) in rows.iter().enumerate() {
            let y = inner.top() + 226.0 + i as f32 * 22.0;
            text(p, egui::pos2(inner.left(), y), k, 10.0, t.text_faint);
            right(p, egui::pos2(inner.right(), y),
                  &fit(v, inner.width() * 0.66, 10.0), 10.0, t.text_sub);
        }
    }

    fn draw_footer_band(&mut self, ui: &mut Ui, p: &Painter, ctx: &Context,
                        r: Rect, cmds: &mut Vec<Cmd>, a: f32) {
        let t = self.t;
        p.rect_filled(r, CornerRadius::ZERO, t.chrome);
        hline(p, r.left(), r.right(), r.top() + 0.5, t.border);
        let y = r.top() + 11.0;
        let h = FOOT_H - 22.0;
        text(p, egui::pos2(r.left() + 14.0, r.center().y), "文件名", 11.0, t.text_sub);
        let name_r = Rect::from_min_size(
            egui::pos2(r.left() + 70.0, y),
            egui::vec2((r.width() - 70.0 - 340.0).max(160.0), h));
        p.rect_filled(name_r, CornerRadius::same(4), t.control_bg);
        p.rect_stroke(name_r, CornerRadius::same(4),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        let mut nm = self.name.clone();
        let _ = ui.put(name_r.shrink2(egui::vec2(8.0, 2.0)),
            egui::TextEdit::singleline(&mut nm).frame(false)
                .font(FontId::new(11.5, egui::FontFamily::Proportional))
                .hint_text(if self.cfg.folder_mode { "选择文件夹" } else { "文件名" })
                .text_color(t.text));
        if nm != self.name { self.name = nm; }
        let kind_r = Rect::from_min_size(
            egui::pos2(name_r.right() + 12.0, y), egui::vec2(150.0, h));
        p.rect_filled(kind_r, CornerRadius::same(4), t.control_bg);
        p.rect_stroke(kind_r, CornerRadius::same(4),
                      Stroke::new(1.0_f32, t.control_border), StrokeKind::Inside);
        text(p, egui::pos2(kind_r.left() + 10.0, kind_r.center().y),
             kind_label(self.kind), 11.0, t.text_sub);
        let cancel_r = Rect::from_min_size(
            egui::pos2(r.right() - 176.0, y), egui::vec2(76.0, h));
        let open_r = Rect::from_min_size(
            egui::pos2(r.right() - 92.0, y), egui::vec2(84.0, h));
        if flat_button(self, ui, p, ctx, cancel_r, MonoIcon::Dismiss, Some("取消"),
                       false, true, "zfp-cancel", a) { cmds.push(Cmd::Cancel); }
        if flat_button(self, ui, p, ctx, open_r, MonoIcon::Open,
                       Some(if self.cfg.folder_mode { "选择" } else { "打开" }),
                       true, true, "zfp-open", a) { cmds.push(Cmd::Confirm); }
    }

    fn draw_status(&self, p: &Painter, r: Rect, a: f32, now: f64) {
        let t = self.t;
        p.rect_filled(r, CornerRadius::ZERO, t.chrome);
        hline(p, r.left(), r.right(), r.top() + 0.5, t.border);
        let s = format!("{} 个项目 · 已选中 {} 项   {}",
            self.shown.len(), self.sel.len(),
            if self.cfg.multi { "· Ctrl / Shift 可多选" } else { "· 双击或点「打开」返回" });
        text(p, egui::pos2(r.left() + 14.0, r.center().y), &s, 10.5,
             anim::dim(t.text_sub, a));
        right(p, egui::pos2(r.right() - 14.0, r.center().y),
              &format!("{}  ·  100%", if self.view == View::List { "详细信息" } else { "大图标" }),
              10.0, anim::dim(t.text_faint, a));
        let _ = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 非阻塞句柄的核心契约：结果**只取出一次**。
    ///
    /// 缺陷 B（索引页「添加文件夹」把主窗口和选择器一起冻死）的修法就是
    /// 「UI 只发起 → 工作线程轮询 → 每帧 `try_take`」。若同一份结果能在两帧里
    /// 被取到两次，用户选一次目录会被追加两条根、白扫两遍盘。
    #[test]
    fn pick_job_yields_its_result_exactly_once() {
        let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<PathBuf>>>();
        let mut job = PickJob { rx, done: false };
        // 还没结果：不能阻塞，也不能被当成「取消」。
        assert!(job.try_take().is_none());
        assert!(!job.finished());
        tx.send(Some(vec![PathBuf::from(r"C:\资料")])).unwrap();
        assert_eq!(job.try_take(), Some(Some(vec![PathBuf::from(r"C:\资料")])));
        assert!(job.finished());
        // 已经出过结果：后面一律 None（调用方即使忘丢弃句柄也不会重复应用）。
        assert!(job.try_take().is_none());
        assert!(job.try_take().is_none());
    }

    /// 工作线程没投递就消失（被杀 / panic）时按「取消」处理 —— 界面必须能
    /// 从「等待选择…」退回可用状态，绝不能再卡住。
    #[test]
    fn dropped_worker_reads_as_cancel() {
        let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<PathBuf>>>();
        let mut job = PickJob { rx, done: false };
        drop(tx);
        assert_eq!(job.try_take(), Some(None));
        assert!(job.finished());
        assert!(job.try_take().is_none(), "取消也只报一次");
    }

    /// 每次请求的结果文件路径互不相同（并发两次选择器也不会互相覆盖）。
    #[test]
    fn result_paths_are_unique_per_request() {
        let a = pick_result_path();
        let b = pick_result_path();
        assert_ne!(a, b);
        assert!(a.to_string_lossy().contains("zenfile-pick-"));
    }

    #[test]
    fn url_protocol_args_are_decoded() {
        let dir = std::env::temp_dir().join("zfp-url-test");
        let _ = std::fs::create_dir_all(&dir);
        let encoded = dir.to_string_lossy()
            .replace(':', "%3A").replace('\\', "%5C").replace(' ', "%20");
        let url = format!(
            "zenfile-pick://open?path={}&filter=png,jpg&multi=1&title=Pick%20an%20image",
            encoded);
        let c = parse_args(&["--pick".into(), url]);
        assert_eq!(c.start, dir);
        assert_eq!(c.exts, vec!["png".to_owned(), "jpg".to_owned()]);
        assert!(c.multi);
        assert_eq!(c.title, "Pick an image");
        assert_eq!(pct_decode("C%3A%5CUsers%5CAdmin%20X"), r"C:\Users\Admin X");
        assert_eq!(c.kind, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_line_options_are_parsed() {
        let args = vec!["--pick".into(), "--pick-folder".into(),
                        "--pick-title".into(), "选择目录".into(),
                        "--pick-filter".into(), ".txt,.MD".into()];
        let c = parse_args(&args);
        assert!(c.folder_mode);
        assert_eq!(c.title, "选择目录");
        assert_eq!(c.exts, vec!["txt".to_owned(), "md".to_owned()]);
    }

    #[test]
    fn kind_filters_keep_folders_and_match_extensions() {
        assert!(kind_allows(1, true, ""));
        assert!(kind_allows(1, false, "PNG"));
        assert!(!kind_allows(1, false, "txt"));
        assert!(kind_allows(0, false, "anything"));
        assert_eq!(kind_label(4), "压缩包");
        assert_eq!(KINDS.len(), 6);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn result_protocol_round_trips() {
        let out = std::env::temp_dir().join("zfp-protocol-test.txt");
        let mut cfg = PickerConfig::default();
        cfg.out = out.clone();
        cfg.write_result(&[PathBuf::from("C:/a.txt"), PathBuf::from("C:/b.png")]);
        let text = std::fs::read_to_string(&out).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("OK"));
        assert_eq!(lines.count(), 2);
        cfg.write_cancel();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "CANCEL\n");
        let _ = std::fs::remove_file(&out);
    }

    /// 「文件名 / 路径」输入框里的绝对路径 → 采纳 / 进入 / 拒绝。
    ///
    /// 真机缺陷：文件夹模式下输入 `C:\...\dist` 点「选择」回传的是当前目录。
    /// 这里把判定表逐格钉死；文件系统不参与（`PathProbe` 注入），所以每个
    /// 分支都可复现、与机器状态无关。
    #[cfg(windows)]
    mod pick_input_paths {
        use super::*;

        fn dir(_p: &Path) -> PathProbe { PathProbe::Dir }
        fn file(_p: &Path) -> PathProbe { PathProbe::File }
        fn missing(_p: &Path) -> PathProbe { PathProbe::Missing }
        fn denied(_p: &Path) -> PathProbe { PathProbe::Denied }

        fn norm(text: &str) -> String {
            normalize_input_path(text)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "<none>".into())
        }

        /// 判定表（输入 × 模式 × 探测 → 结论）。
        ///
        /// ```text
        /// 输入                          模式   探测     结论
        /// C:\x\y                        文件夹 Dir  采纳 C:\x\y
        /// C:/x/y                        文件夹 Dir  采纳 C:\x\y（正斜杠归一）
        /// C:\x\y\                       文件夹 Dir  采纳 C:\x\y（去尾分隔符）
        /// \\server\share\dir            文件夹 Dir  采纳（UNC 保留 \\ 形式）
        /// \\server\share\dir\           文件夹 Dir  采纳 \\server\share\dir
        /// C:\x\y                        文件   Dir  进入 C:\x\y
        /// C:\x\y\a.txt                  文件   File 采纳 C:\x\y\a.txt
        /// C:\x\y                        文件夹 File 拒绝 +「不是文件夹」
        /// C:\x\y                        文件夹 Missing/Denied 拒绝 +「路径不存在」
        /// notes.txt / 相对名             任何   -    维持现状（Plain）
        /// 空串 / 纯空白                  任何   -    维持现状（Plain）
        /// ```
        #[test]
        fn folder_mode_adopts_existing_absolute_dir() {
            assert_eq!(classify_pick_input(r"C:\x\y", true, dir),
                       PickInput::Adopt(PathBuf::from(r"C:\x\y")));
        }

        #[test]
        fn folder_mode_adopts_forward_slash_dir() {
            assert_eq!(classify_pick_input("C:/x/y", true, dir),
                       PickInput::Adopt(PathBuf::from(r"C:\x\y")));
        }

        #[test]
        fn folder_mode_strips_trailing_separator() {
            assert_eq!(norm(r"C:\x\y\"), r"C:\x\y");
            assert_eq!(norm(r"C:\x\y\\"), r"C:\x\y");
            assert_eq!(norm("c:/x/y/"), r"c:\x\y");
            assert_eq!(classify_pick_input(r"C:\x\y\", true, dir),
                       PickInput::Adopt(PathBuf::from(r"C:\x\y")));
        }

        #[test]
        fn folder_mode_adopts_unc_dir() {
            assert_eq!(classify_pick_input(r"\\server\share\dir", true, dir),
                       PickInput::Adopt(PathBuf::from(r"\\server\share\dir")));
            // 尾分隔符只剥到 UNC 根之后，`\\server\share` 自己绝不能被剥成 `\\server`。
            assert_eq!(norm(r"\\server\share\dir\"), r"\\server\share\dir");
            assert_eq!(norm(r"\\server\share\"), r"\\server\share");
            assert_eq!(norm(r"\\server\share"), r"\\server\share");
        }

        #[test]
        fn roots_survive_trailing_trim() {
            // 盘根 / UNC 根是「根」，不是「带尾分隔符的路径」。
            assert_eq!(norm(r"C:\"), r"C:\");
            assert_eq!(norm("C:/"), r"C:\");
            assert_eq!(norm(r"\x\y"), r"\x\y");
        }

        #[test]
        fn file_mode_enters_existing_dir() {
            assert_eq!(classify_pick_input(r"C:\x\y", false, dir),
                       PickInput::Enter(PathBuf::from(r"C:\x\y")));
            assert_eq!(classify_pick_input(r"C:\x\y\", false, dir),
                       PickInput::Enter(PathBuf::from(r"C:\x\y")));
        }

        #[test]
        fn file_mode_adopts_existing_file() {
            assert_eq!(classify_pick_input(r"C:\x\y\a.txt", false, file),
                       PickInput::Adopt(PathBuf::from(r"C:\x\y\a.txt")));
        }

        #[test]
        fn folder_mode_rejects_file() {
            assert_eq!(classify_pick_input(r"C:\x\y\a.txt", true, file),
                       PickInput::Reject);
            assert_eq!(pick_reject_tip(true), "路径不存在或不是文件夹");
        }

        #[test]
        fn missing_and_denied_paths_are_rejected() {
            assert_eq!(classify_pick_input(r"C:\nope\nope", true, missing), PickInput::Reject);
            assert_eq!(classify_pick_input(r"C:\nope\nope", false, missing), PickInput::Reject);
            // 存在但读不到（权限 / 被独占 / 超长）：同样只提示，绝不采纳。
            assert_eq!(classify_pick_input(r"C:\Windows\System32\config", true, denied),
                       PickInput::Reject);
            assert_eq!(classify_pick_input(r"C:\Windows\System32\config", false, denied),
                       PickInput::Reject);
            assert_eq!(pick_reject_tip(false), "路径不存在或不是文件");
        }

        #[test]
        fn relative_names_and_empty_input_keep_legacy_behaviour() {
            for text in ["", "   ", "notes.txt", r"sub\dir", "..", ".", r"C:rel"] {
                assert_eq!(classify_pick_input(text, true, dir), PickInput::Plain, "{text:?}");
                assert_eq!(classify_pick_input(text, false, file), PickInput::Plain, "{text:?}");
            }
            // `C:rel` 是「驱动器相对」，不是绝对路径 —— 不能被当成某盘下的目录。
            assert_eq!(normalize_input_path(r"C:rel"), None);
        }

        /// 回传契约：**不能**出现 `\\?\` 前缀，否则父进程那套「按 `;` 拆根再
        /// `is_dir()`」的判定会把正常目录当成坏路径。
        #[test]
        fn verbatim_prefix_is_stripped() {
            assert_eq!(norm(r"\\?\C:\x\y"), r"C:\x\y");
            assert_eq!(norm(r"\\?\UNC\server\share\dir"), r"\\server\share\dir");
            assert_eq!(norm(r"\\.\C:\x\y"), r"C:\x\y");
            for text in [r"\\?\C:\x\y", r"\\?\UNC\server\share\dir"] {
                let out = norm(text);
                assert!(!out.contains("?\\"), "{out}");
                assert!(!out.starts_with(r"\\?\"), "{out}");
            }
        }

        /// 端到端：真实文件系统探测（`probe_path`）+ 真实目录 → 采纳。
        ///
        /// 这条用临时目录跑真 `metadata`，证明「判定表」在真机上走通，
        /// 且归一化后的路径父进程 `Path::is_dir()` 判定为真。
        #[test]
        fn real_dir_is_adopted_with_live_probe() {
            let dir = std::env::temp_dir().join("zfp-pick-path-test");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let text = dir.to_string_lossy().into_owned();
            // 三种常见写法都要落到同一个目录上。
            for typed in [text.clone(), text.replace('\\', "/"), format!("{text}\\")] {
                match classify_pick_input(&typed, true, probe_path) {
                    PickInput::Adopt(p) => {
                        assert!(p.is_dir(), "{p:?}");
                        assert!(!p.to_string_lossy().contains("?\\"));
                    }
                    other => panic!("{typed:?} → {other:?}"),
                }
            }
            // 文件模式给目录 → 进入同一个目录。
            assert_eq!(classify_pick_input(&text, false, probe_path),
                       PickInput::Enter(dir.clone()));
            // 不存在的绝对路径 → 拒绝（只提示，不动 cwd）。
            let ghost = dir.join("ghost-sub-dir");
            assert_eq!(classify_pick_input(&ghost.to_string_lossy(), true, probe_path),
                       PickInput::Reject);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
