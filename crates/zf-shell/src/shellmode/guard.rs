//! 外壳宿主的看护与安全阀。
//!
//! 设计目标只有一条：**任何时刻用户都能拿回可用桌面**。因此这里的每一条
//! 规则都是「宁可少接管，不可把桌面留在坏状态」：
//!
//! - 子进程崩溃后按 0.5 s / 1 s / 2 s 退避重启；
//! - 60 s 内崩 3 次以上判定为不可用，**立即恢复系统任务栏 + 拉起
//!   `explorer.exe`** 并停止重试，而不是继续和崩溃循环对抗；
//! - 宿主自身退出（含 panic）时无条件恢复系统任务栏；
//! - 单实例：第二个宿主直接退出，不抢子进程。
//!
//! 日志写 `%APPDATA%\<PRODUCT>\shell.log`，单文件上限 256 KiB、滚动一次。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::ShellMode;

/// 崩溃判定窗口。
pub const CRASH_WINDOW: Duration = Duration::from_secs(60);
/// 窗口内允许的崩溃次数；超过即回落。
pub const CRASH_LIMIT: u32 = 3;
/// 退避序列（第 n 次重启等待 `BACKOFF[n.min(len-1)]`）。
pub const BACKOFF: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// 日志上限。
const LOG_MAX: u64 = 256 * 1024;

/// 停止事件名按版次隔离，三版并存时互不误停。
pub fn stop_event_name(product: &str) -> String {
    format!("{}_ShellStop", product.replace(' ', ""))
}

/// 收到停止请求且尚未回落时才退出；回落后由宿主自己的停止逻辑接管。
pub fn stop_decision(requested: bool, fallen_back: bool) -> bool {
    !fallen_back && requested
}

/// 是否已经回落到系统外壳（回落之后不再尝试重启子进程）。
static FALLEN_BACK: AtomicBool = AtomicBool::new(false);
/// 本窗口内的崩溃计数。
static CRASHES: AtomicU32 = AtomicU32::new(0);
/// 窗口起点。
static WINDOW_START: Mutex<Option<Instant>> = Mutex::new(None);

fn log_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(std::env::temp_dir);
    base.join(crate::edition::PRODUCT).join("shell.log")
}

/// 追加一行日志。失败静默：日志不能成为新的故障源。
pub fn log(msg: &str) {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 超过上限时滚一次（只保留一份 .1），避免无限增长。
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > LOG_MAX {
            let _ = std::fs::rename(&path, path.with_extension("log.1"));
        }
    }
    let line = format!("[{:?}] {msg}\n", std::time::SystemTime::now());
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 崩溃计数：返回 true 表示**超过上限，必须回落**。
///
/// 纯逻辑（窗口滚动 + 计数）与时间源分开，便于单测。
pub fn note_crash_at(now: Instant, window_start: &mut Option<Instant>, crashes: &mut u32) -> bool {
    match *window_start {
        Some(start) if now.duration_since(start) <= CRASH_WINDOW => {}
        _ => {
            *window_start = Some(now);
            *crashes = 0;
        }
    }
    *crashes += 1;
    *crashes > CRASH_LIMIT
}

/// 记一次子进程崩溃，返回「是否应停止重试并回落」。
fn note_crash() -> bool {
    let mut start = WINDOW_START.lock().unwrap_or_else(|e| e.into_inner());
    let mut n = CRASHES.load(Ordering::Relaxed);
    let fell = note_crash_at(Instant::now(), &mut start, &mut n);
    CRASHES.store(n, Ordering::Relaxed);
    fell
}

/// 第 n 次重启前的等待时长。
pub fn backoff_for(attempt: u32) -> Duration {
    BACKOFF[(attempt as usize).min(BACKOFF.len() - 1)]
}

/// 是否已回落。
pub fn has_fallen_back() -> bool {
    FALLEN_BACK.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Win32：单实例、子进程、系统任务栏显隐、拉起 explorer.exe
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shellmode::wide;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
        HWND,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenProcess, ResetEvent, SetEvent, WaitForSingleObject,
        PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOW,
    };

    /// 占住一个命名互斥量。返回 `Some(handle)` 表示本进程持有；`None` 表示
    /// 已有别的实例在跑（调用方应直接退出）。句柄故意不关闭：进程结束时由
    /// 系统释放。
    pub fn claim_mutex(name: &str) -> Option<HANDLE> {
        unsafe {
            SetLastError(ERROR_SUCCESS);
            let h = CreateMutexW(std::ptr::null(), 1, wide(name).as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(h)
        }
    }

    /// 设置页与宿主共用的停止事件。手动重置：宿主启动时清一次，之后一次
    /// 请求保持有效，宿主在下一次 1 s 巡检里退出。
    pub struct StopEvent(HANDLE);

    impl StopEvent {
        pub fn attach() -> Option<Self> {
            let name = wide(&super::stop_event_name(crate::edition::PRODUCT));
            let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
            (!h.is_null()).then(|| Self(h))
        }

        pub fn clear(&self) {
            unsafe { ResetEvent(self.0); }
        }

        pub fn requested(&self) -> bool {
            unsafe { WaitForSingleObject(self.0, 0) == 0 }
        }
    }

    impl Drop for StopEvent {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0); }
        }
    }

    /// 设置页请求停止外壳。没有宿主在跑时事件随句柄关闭而消失，不留残信号。
    pub fn request_stop() -> Result<(), String> {
        let Some(stop) = StopEvent::attach() else {
            return Err("无法创建停止事件".into());
        };
        if unsafe { SetEvent(stop.0) } == 0 {
            return Err("SetEvent 失败".into());
        }
        Ok(())
    }

    /// 设置页拉起宿主：overlay 模式，不写注册表。
    pub fn spawn_host() -> Result<u32, String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let child = std::process::Command::new(exe)
            .arg("--shell")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("spawn --shell: {e}"))?;
        Ok(child.id())
    }

    /// 系统任务栏的全部窗口：主任务栏 + 每台显示器的副任务栏。
    ///
    /// 必须一次性全拿到：只隐藏 `Shell_TrayWnd` 会让副显示器的任务栏留着，
    /// 而 1 Hz 巡检若「看到就显示」会造成两套任务栏互相闪烁。
    pub fn system_taskbars() -> Vec<HWND> {
        unsafe {
            let cls = wide("Shell_TrayWnd");
            let mut out = Vec::new();
            let main = FindWindowW(cls.as_ptr(), std::ptr::null());
            if !main.is_null() {
                out.push(main);
            }
            let sub = wide("Shell_SecondaryTrayWnd");
            let mut h: HWND = std::ptr::null_mut();
            loop {
                h = FindWindowExW(std::ptr::null_mut(), h, sub.as_ptr(), std::ptr::null());
                if h.is_null() {
                    break;
                }
                out.push(h);
            }
            out
        }
    }

    /// 隐藏系统任务栏。返回被隐藏的窗口数。
    pub fn hide_system_taskbars() -> usize {
        let bars = system_taskbars();
        for &h in &bars {
            unsafe { ShowWindow(h, SW_HIDE); }
        }
        bars.len()
    }

    /// 恢复系统任务栏（**只显示，不隐藏**）。
    pub fn show_system_taskbars() {
        for h in system_taskbars() {
            unsafe { ShowWindow(h, SW_SHOW); }
        }
    }

    /// 系统任务栏当前是否可见（用于诊断卡展示）。
    pub fn system_taskbar_visible() -> bool {
        system_taskbars()
            .first()
            .map(|&h| unsafe { IsWindowVisible(h) != 0 })
            .unwrap_or(false)
    }

    /// 拉起 `explorer.exe`（回落用）。失败只记日志，不再递归重试。
    pub fn spawn_explorer() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let r = std::process::Command::new("explorer.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        match r {
            Ok(_) => log("fallback: explorer.exe started"),
            Err(e) => log(&format!("fallback: explorer.exe failed: {e}")),
        }
    }

    /// 一个被看护的子进程。
    pub struct Child {
        pub mode: ShellMode,
        pub child: std::process::Child,
        pub handle: HANDLE,
    }

    impl Child {
        /// 拉起子进程并取到可等待的句柄。
        pub fn spawn(mode: ShellMode) -> Option<Child> {
            let exe = std::env::current_exe().ok()?;
            let switch = match mode {
                ShellMode::Taskbar => "--taskbar",
                ShellMode::Desktop => "--desktop",
                _ => return None,
            };
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let child = match std::process::Command::new(exe)
                .arg(switch)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    log(&format!("spawn {} failed: {e}", mode.name()));
                    return None;
                }
            };
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, child.id()) };
            if handle.is_null() {
                log(&format!("OpenProcess({}) failed", mode.name()));
                return None;
            }
            Some(Child { mode, child, handle })
        }

        /// 等它退出；超时返回 false。
        pub fn wait(&self, timeout_ms: u32) -> bool {
            unsafe { WaitForSingleObject(self.handle, timeout_ms) == 0 }
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle); }
            let _ = self.child.kill();
        }
    }
}

#[cfg(windows)]
pub use win::{
    claim_mutex, hide_system_taskbars, request_stop, show_system_taskbars, spawn_explorer,
    spawn_host, system_taskbar_visible, Child, StopEvent,
};

// ---------------------------------------------------------------------------
// 宿主主循环
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn run_host() -> eframe::Result<()> {
    // 单实例：第二个宿主直接退出，绝不和已有宿主抢子进程。
    let Some(_mutex) = claim_mutex(crate::edition::SHELL_HOST_MUTEX) else {
        log("host: another instance is already running; exiting");
        return Ok(());
    };
    log(&format!(
        "host: start (edition {}, pid {})",
        crate::edition::EDITION.label(),
        std::process::id()
    ));

    let stop = match StopEvent::attach() {
        Some(s) => { s.clear(); Some(s) }
        None => {
            log("host: stop event unavailable; settings stop disabled");
            None
        }
    };

    // 宿主退出（含 panic）时必须把系统任务栏还回去。
    struct RestoreOnDrop;
    impl Drop for RestoreOnDrop {
        fn drop(&mut self) {
            show_system_taskbars();
            log("host: system taskbar restored");
        }
    }
    let _restore = RestoreOnDrop;

    let mut children: Vec<Child> = Vec::new();
    for mode in [ShellMode::Taskbar, ShellMode::Desktop] {
        match Child::spawn(mode) {
            Some(c) => {
                log(&format!("host: spawned {} (pid {})", mode.name(), c.child.id()));
                children.push(c);
            }
            None => log(&format!("host: failed to spawn {}", mode.name())),
        }
    }
    if children.is_empty() {
        log("host: no child started; falling back");
        fall_back();
        return Ok(());
    }

    // 宿主自身不建窗口，只做看护：每 1 s 轮询一次子进程状态。
    loop {
        let requested = stop.as_ref().is_some_and(StopEvent::requested);
        if stop_decision(requested, has_fallen_back()) {
            log(if requested { "host: stop requested by settings; exiting" }
               else { "host: already fallen back; stopping watchdog" });
            return Ok(());
        }
        let mut died: Vec<usize> = Vec::new();
        for (i, c) in children.iter().enumerate() {
            if c.wait(0) {
                died.push(i);
            }
        }
        // 逆序移除，避免下标错位。
        for i in died.into_iter().rev() {
            let mut c = children.remove(i);
            let code = c.child.try_wait().ok().flatten().and_then(|s| s.code()).unwrap_or(-1);
            log(&format!("host: {} exited (code {code})", c.mode.name()));
            if note_crash() {
                log("host: crash limit reached; falling back to explorer.exe");
                fall_back();
                return Ok(());
            }
            // 退避重启：崩溃次数即重启次数。
            let n = CRASHES.load(Ordering::Relaxed).saturating_sub(1);
            std::thread::sleep(backoff_for(n));
            match Child::spawn(c.mode) {
                Some(nc) => {
                    log(&format!("host: respawned {} (pid {})", c.mode.name(), nc.child.id()));
                    children.push(nc);
                }
                None => log(&format!("host: respawn {} failed", c.mode.name())),
            }
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

/// 回落：恢复系统任务栏 + 拉起 explorer.exe + 置位「已回落」。
pub fn fall_back() {
    if FALLEN_BACK.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(windows)]
    {
        show_system_taskbars();
        spawn_explorer();
    }
    log("fallback: system shell restored");
}

/// 非 Windows 平台的空实现：外壳层只有 Windows 有，其它平台直接返回。
#[cfg(not(windows))]
pub fn run_host() -> eframe::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_window_rolls_and_trips_at_limit() {
        let t0 = Instant::now();
        let mut start = None;
        let mut n = 0u32;
        // 窗口内前 3 次不回落（计数 1..=3）。
        assert!(!note_crash_at(t0, &mut start, &mut n));
        assert!(!note_crash_at(t0 + Duration::from_secs(1), &mut start, &mut n));
        assert!(!note_crash_at(t0 + Duration::from_secs(2), &mut start, &mut n));
        // 第 4 次超过上限。
        assert!(note_crash_at(t0 + Duration::from_secs(3), &mut start, &mut n));
    }

    #[test]
    fn crash_window_resets_after_quiet_period() {
        let t0 = Instant::now();
        let mut start = None;
        let mut n = 0u32;
        for i in 0..3 {
            note_crash_at(t0 + Duration::from_secs(i), &mut start, &mut n);
        }
        // 安静超过窗口长度后计数重置，不会因为历史崩溃而误回落。
        let late = t0 + CRASH_WINDOW + Duration::from_secs(1);
        assert!(!note_crash_at(late, &mut start, &mut n));
        assert_eq!(n, 1);
    }

    #[test]
    fn backoff_grows_and_is_bounded() {
        assert_eq!(backoff_for(0), Duration::from_millis(500));
        assert_eq!(backoff_for(1), Duration::from_secs(1));
        assert_eq!(backoff_for(2), Duration::from_secs(2));
        // 超出序列长度时停在最后一档，不无限增长。
        assert_eq!(backoff_for(9), Duration::from_secs(2));
    }

    #[test]
    fn stop_event_name_is_edition_scoped() {
        assert_eq!(stop_event_name("ZenFile"), "ZenFile_ShellStop");
        assert_eq!(stop_event_name("ZenFile Mini"), "ZenFileMini_ShellStop");
    }

    #[test]
    fn stop_request_obeys_fallback() {
        assert!(stop_decision(true, false));
        assert!(!stop_decision(true, true));
        assert!(!stop_decision(false, false));
    }

    #[test]
    fn log_path_is_under_product_dir() {
        let p = log_path();
        assert!(p.ends_with("shell.log"));
        assert!(p.to_string_lossy().contains(crate::edition::PRODUCT));
    }
}
