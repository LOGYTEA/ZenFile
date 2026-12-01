//! Resident file-dialog takeover agent (`ZenFile.exe --agent`).
//!
//! A windowless, single-instance message-loop process. It does two things the
//! registry alone cannot do:
//!
//!  1. Global hotkey (default Ctrl+Alt+O). In ANY application's open/save
//!     dialog - including Electron / self-drawn / sandboxed pickers - pressing
//!     it opens the standalone ZenFile picker, then pushes the chosen path
//!     back into the foreground dialog (WM_SETTEXT on a standard Edit, or
//!     Unicode keystrokes for custom controls).
//!  2. Installs the 32/64-bit compatibility hooks (zf-hook) so legacy
//!     `GetOpenFileName*` callers are replaced outright, with no hotkey.
//!
//! It polls the HKCU takeover mask and its config file, so toggling the
//! Settings switch shuts it down without leaving a process behind.

#![cfg(windows)]

use std::ffi::{c_void, OsStr};
use std::io::Write;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HWND, LPARAM,
    TRUE,
};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, SetEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_KEYBOARD,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    VK_RETURN, VK_LWIN, VK_RWIN, VK_E, GetAsyncKeyState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetMessageW, EnumChildWindows,
    IsWindowVisible, SendMessageW, SetForegroundWindow,
    SetTimer, TranslateMessage, DispatchMessageW, MSG, WM_COMMAND,
    WM_HOTKEY, WM_SETTEXT, WM_TIMER, WNDENUMPROC,
    WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, KBDLLHOOKSTRUCT, HC_ACTION,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

const HOTKEY_ID: i32 = 0x5A46;
const TIMER_ID: usize = 1;
/// 模式三的 Explorer 窗口轮询 timer（250 ms）。
const WATCH_TIMER_ID: usize = 2;
const MASK_PICKER: u32 = 1 << 4;
/// 「打开文件夹 / 在磁盘中显示」接管也走常驻代理（注入钩子），
/// 单独开这一项时代理同样要活。
const MASK_OPEN_FOLDER: u32 = 1 << 7;
const MUTEX_NAME: &str = if cfg!(feature = "mini") { "ZenFileMiniPickAgent_SingleInstance" } else { "ZenFilePickAgent_SingleInstance" };

/// `%APPDATA%\ZenFile\pick_agent.json` - shared with the Settings page.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub enable_hotkey: bool,
    pub enable_hook: bool,
    /// Commit the dialog automatically after filling the path.
    pub auto_enter: bool,
    /// HOT_KEY_MODIFIERS bitmask (MOD_CONTROL | MOD_ALT | MOD_NOREPEAT).
    pub hotkey_mods: u32,
    /// Virtual key, default 'O'.
    pub hotkey_vk: u32,
    /// Human readable label shown in Settings.
    pub hotkey_label: String,
    /// 接管 Win+E：低级键盘钩子拦截并改为打开 / 唤醒 ZenFile。
    pub take_win_e: bool,
    /// 接管应用内「打开所在文件夹 / 在磁盘中显示」：注入钩子把
    /// ShellExecute 打开目录与 SHOpenFolderAndSelectItems 转到 ZenFile。
    /// 缺省 true，与注入本身（用户主动打开）保持一致。
    pub take_folder_links: bool,
    /// 「接管文件夹打开」的实现路径（0 关闭 / 1 默认动词 / 2 open 动词 /
    /// 3 代理监视）。只有 3 时代理才去监视 Explorer 的文件夹窗口。
    pub folder_open_mode: u8,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enable_hotkey: true,
            enable_hook: true,
            auto_enter: false,
            hotkey_mods: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            hotkey_vk: b'O' as u32,
            hotkey_label: "Ctrl+Alt+O".into(),
            take_win_e: false,
            take_folder_links: true,
            folder_open_mode: 0,
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("pick_agent.json")
}

const CONFIG_CACHE_TTL: Duration = Duration::from_millis(500);

struct ConfigCache {
    entry: Option<(AgentConfig, Instant)>,
}

impl ConfigCache {
    const fn new() -> Self {
        Self { entry: None }
    }

    fn get_or_load(&mut self, load: impl FnOnce() -> AgentConfig) -> AgentConfig {
        let now = Instant::now();
        if let Some((config, loaded_at)) = &self.entry {
            if now.saturating_duration_since(*loaded_at) < CONFIG_CACHE_TTL {
                return config.clone();
            }
        }
        let config = load();
        self.entry = Some((config.clone(), Instant::now()));
        config
    }

    fn invalidate(&mut self) {
        self.entry = None;
    }
}

impl Default for ConfigCache {
    fn default() -> Self {
        Self::new()
    }
}

static CONFIG_CACHE: std::sync::Mutex<ConfigCache> = std::sync::Mutex::new(ConfigCache::new());

pub fn load_config() -> AgentConfig {
    fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn load_config_cached() -> AgentConfig {
    let Ok(mut cache) = CONFIG_CACHE.lock() else {
        return load_config();
    };
    cache.get_or_load(load_config)
}

pub fn save_config(c: &AgentConfig) -> std::io::Result<()> {
    // Invalidate before touching disk so even a failed write cannot leave a
    // successful in-memory value masquerading as the saved configuration.
    if let Ok(mut cache) = CONFIG_CACHE.lock() {
        cache.invalidate();
    }
    let p = config_path();
    if let Some(d) = p.parent() { fs::create_dir_all(d)?; }
    fs::write(p, serde_json::to_string_pretty(c).unwrap_or_default())
}

fn agent_log(msg: &str) {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis()).unwrap_or(0);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true)
        .open(std::env::temp_dir().join("zenfile-agent.log")) {
        let _ = writeln!(f, "[{stamp}] pid={} {msg}", std::process::id());
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

/// Start the agent when the takeover switch is turned on (and at logon via
/// the HKCU Run value). No-op if it is already running.
pub fn spawn_agent() {
    if let Ok(exe) = std::env::current_exe() {
        let mut c = Command::new(exe);
        c.arg("--agent");
        if c.spawn().is_ok() { agent_log("agent spawned by settings"); }
    }
}

pub fn takeover_enabled() -> bool {
    let m = crate::loader::shellint_status() & 0xffff;
    // bit0 = 接管文件夹打开（模式三完全靠代理实现，必须让代理活着）；
    // bit4 = 文件选择接管；bit7 = 应用内打开文件夹钩子。
    // 任务栏进程存活期间键盘钩子必须常驻。
    m & (1 | MASK_PICKER | MASK_OPEN_FOLDER) != 0 || taskbar_present()
}

// ---------------------------------------------------------------------------
// Hook installation
// ---------------------------------------------------------------------------
struct Hooks {
    _lib: Option<libloading::Library>,
    uninstall: Option<unsafe extern "system" fn()>,
    rundll: Option<Child>,
}

impl Hooks {
    fn install(root: &Path) -> Self {
        let mut out = Hooks { _lib: None, uninstall: None, rundll: None };
        unsafe {
            let dll = root.join("zenfile_hook64.dll");
            if dll.is_file() {
                match libloading::Library::new(&dll) {
                    Ok(lib) => {
                        let install = lib.get::<unsafe extern "system" fn() -> i32>(
                            b"InstallZenFileHook\0").ok().map(|s| *s);
                        let uninstall = lib.get::<unsafe extern "system" fn()>(
                            b"UninstallZenFileHook\0").ok().map(|s| *s);
                        match install {
                            Some(f) if f() == 1 => {
                                agent_log("64-bit hook active");
                                out.uninstall = uninstall;
                                out._lib = Some(lib);
                            }
                            _ => agent_log("64-bit hook install failed"),
                        }
                    }
                    Err(e) => agent_log(&format!("load hook64 failed: {e}")),
                }
            } else {
                agent_log("zenfile_hook64.dll missing");
            }

            let d32 = root.join("zenfile_hook32.dll");
            if d32.is_file() {
                let windir = std::env::var_os("WINDIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
                let host = windir.join("SysWOW64").join("rundll32.exe");
                if host.is_file() {
                    let arg = format!("{},InstallHook32", d32.display());
                    match Command::new(host).arg(arg).spawn() {
                        Ok(ch) => { out.rundll = Some(ch); agent_log("32-bit hook host started"); }
                        Err(e) => agent_log(&format!("rundll32 failed: {e}")),
                    }
                }
            }
        }
        out
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            if let Some(f) = self.uninstall { f(); }
        }
        if let Some(ch) = self.rundll.as_mut() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        agent_log("hooks uninstalled");
    }
}

// ---------------------------------------------------------------------------
// Filling the foreground dialog
// ---------------------------------------------------------------------------
static FOUND_EDIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

unsafe extern "system" fn enum_edit(hwnd: HWND, _l: LPARAM) -> i32 {
    if IsWindowVisible(hwnd) == 0 { return TRUE; }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n > 0 {
        let cls = String::from_utf16_lossy(&buf[..n as usize]);
        if cls.eq_ignore_ascii_case("Edit") || cls.eq_ignore_ascii_case("ComboBox") {
            FOUND_EDIT.store(hwnd, Ordering::SeqCst);
            return 0; // stop enumeration
        }
    }
    TRUE
}

fn find_edit(root: HWND) -> HWND {
    FOUND_EDIT.store(std::ptr::null_mut(), Ordering::SeqCst);
    unsafe {
        let cb: WNDENUMPROC = Some(enum_edit);
        EnumChildWindows(root, cb, 0);
        FOUND_EDIT.load(Ordering::SeqCst)
    }
}

/// Our own INPUT layout, byte-compatible with the Win32 INPUT on x64.
/// Avoids constructing the windows-sys union by hand.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawKeybd {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra: usize,
    pad: [u8; 8],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct RawInput {
    ty: u32,
    pad: u32,
    key: RawKeybd,
}

fn send_inputs(v: &[RawInput]) {
    debug_assert_eq!(std::mem::size_of::<RawInput>(), std::mem::size_of::<INPUT>());
    unsafe {
        SendInput(v.len() as u32, v.as_ptr() as *const INPUT,
                  std::mem::size_of::<INPUT>() as i32);
    }
}

fn kb(scan: u16, flags: u32) -> RawInput {
    RawInput {
        ty: INPUT_KEYBOARD,
        pad: 0,
        key: RawKeybd { vk: 0, scan, flags, time: 0, extra: 0, pad: [0; 8] },
    }
}

fn type_unicode(text: &str) {
    let units: Vec<u16> = OsStr::new(text).encode_wide().collect();
    let mut v = Vec::with_capacity(units.len() * 2);
    for u in units {
        v.push(kb(u, KEYEVENTF_UNICODE));
        v.push(kb(u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    if !v.is_empty() { send_inputs(&v); }
}

fn press_enter() {
    let down = RawInput {
        ty: INPUT_KEYBOARD, pad: 0,
        key: RawKeybd { vk: VK_RETURN, scan: 0, flags: 0, time: 0, extra: 0, pad: [0; 8] },
    };
    let mut up = down;
    up.key.flags = KEYEVENTF_KEYUP;
    send_inputs(&[down, up]);
}

fn fill_dialog(target: HWND, path: &str, auto_enter: bool) {
    if target.is_null() { return; }
    let edit = find_edit(target);
    let used_edit = if !edit.is_null() {
        let w = wide(OsStr::new(path));
        unsafe { SendMessageW(edit, WM_SETTEXT, 0, w.as_ptr() as isize); }
        true
    } else { false };
    unsafe { SetForegroundWindow(target); }
    if !used_edit {
        // Custom / Electron controls ignore WM_SETTEXT on a child: send the
        // text as real Unicode keystrokes to whatever has keyboard focus.
        type_unicode(path);
    }
    if auto_enter {
        std::thread::sleep(Duration::from_millis(60));
        if used_edit {
            unsafe { SendMessageW(target, WM_COMMAND, 1, 0); }
        } else {
            press_enter();
        }
    }
    agent_log(&format!("filled {} (edit={used_edit}, enter={auto_enter})", path));
}

// ---------------------------------------------------------------------------
// Picker invocation
// ---------------------------------------------------------------------------
fn run_picker() -> Option<Vec<PathBuf>> {
    let exe = std::env::current_exe().ok()?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    let out = std::env::temp_dir().join(
        format!("zfp-agent-{}-{stamp}.txt", std::process::id()));
    let _ = fs::remove_file(&out);
    let mut c = Command::new(exe);
    c.arg("--pick").arg("--pick-out").arg(&out)
        .arg("--pick-title").arg("选择文件 — ZenFile");
    let mut child = c.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut text = None;
    while Instant::now() < deadline {
        if let Ok(t) = fs::read_to_string(&out) { text = Some(t); break; }
        match child.try_wait() {
            Ok(Some(_)) => { text = fs::read_to_string(&out).ok(); break; }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => break,
        }
    }
    let _ = child.wait();
    let _ = fs::remove_file(&out);
    let t = text?;
    let mut lines = t.lines();
    if lines.next() != Some("OK") { return None; }
    let v: Vec<PathBuf> = lines.filter(|s| !s.is_empty()).map(PathBuf::from).collect();
    (!v.is_empty()).then_some(v)
}

// ---------------------------------------------------------------------------
// Win key takeover (low-level keyboard hook)
// ---------------------------------------------------------------------------

/// 代理与任务栏共用的命名事件：单键 Win 的一次按下对应一次置位。
pub(crate) const START_MENU_EVENT: &str = "ZenFile_StartMenuToggle";

/// Win+E 是否处于「按下未松」状态：按住 E 产生的自动重复不应反复触发。
static WIN_E_ARMED: AtomicBool = AtomicBool::new(false);
/// Win 是否按下未松；自动重复的 down 不得重建单键候选。
static WIN_ARMED: AtomicBool = AtomicBool::new(false);
/// 本次 Win 按下尚未与任何组合键配对。
static WIN_SOLO: AtomicBool = AtomicBool::new(false);
static TAKE_WIN_E: AtomicBool = AtomicBool::new(false);
static TASKBAR_PRESENT: AtomicBool = AtomicBool::new(false);
static KEYBOARD_HOOK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static START_EVENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// 打开 ZenFile。和资源管理器的 Win+E 一致：**每次按下都开一个新窗口**，
/// 而不是把已有窗口提到前台。没有实例时这一步会抢到单实例、成为常驻的
/// 主窗口；已有实例时抢锁失败，走 `--detached` 分支另开一个级联错位的
/// 新窗口（不覆盖主窗口会话）。
fn open_zenfile() {
    if crate::hotwindow::try_claim(&crate::hotwindow::OpenCommand::ThisPc) {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        // 代理侧时间戳写进子进程环境变量，主窗口把它作为基准点。
        // 两个进程时钟不同源，只能靠「绝对 Unix 纳秒」对齐。
        let fired_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut c = Command::new(exe);
        c.arg("--detached");
        c.env("ZENFILE_HOOK_FIRED_NS", fired_ns.to_string());
        let _ = c.spawn();
    }
}

/// 依互斥量判断任务栏进程是否在跑；探测只在定时器里做。
fn taskbar_present() -> bool {
    let name = wide(OsStr::new(crate::edition::TASKBAR_MUTEX));
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if h.is_null() { return false; }
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        CloseHandle(h);
        existed
    }
}

/// 钩子回调只置位内核事件，窗口查找与面板切换交给任务栏线程。
fn signal_start_menu() {
    let h = START_EVENT.load(Ordering::SeqCst);
    if !h.is_null() { unsafe { SetEvent(h); } }
}

/// Win 之外的物理键是否有按住的；单键候选据此排除组合起始状态。
fn other_key_down() -> bool {
    for vk in 0x08u32..0xFF {
        if vk == VK_LWIN as u32 || vk == VK_RWIN as u32 { continue; }
        if unsafe { GetAsyncKeyState(vk as i32) } < 0 { return true; }
    }
    false
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize,
                                       lparam: isize) -> isize {
    if code == HC_ACTION as i32 && lparam != 0 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let is_down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
        let is_up = wparam as u32 == WM_KEYUP || wparam as u32 == WM_SYSKEYUP;
        let is_win = vk == VK_LWIN as u32 || vk == VK_RWIN as u32;
        if is_down {
            if is_win {
                if !WIN_ARMED.swap(true, Ordering::SeqCst) {
                    WIN_SOLO.store(!other_key_down(), Ordering::SeqCst);
                }
            } else {
                if WIN_ARMED.load(Ordering::SeqCst) {
                    WIN_SOLO.store(false, Ordering::SeqCst);
                }
                if vk == VK_E as u32 && TAKE_WIN_E.load(Ordering::SeqCst) {
                    let win_down = GetAsyncKeyState(VK_LWIN as i32) < 0
                        || GetAsyncKeyState(VK_RWIN as i32) < 0;
                    if win_down {
                        // 吞掉这次按键：资源管理器不会再打开。长按的自动重复只触发一次。
                        if !WIN_E_ARMED.swap(true, Ordering::SeqCst) {
                            open_zenfile();
                        }
                        return 1;
                    }
                }
            }
        } else if is_up {
            if is_win {
                WIN_ARMED.store(false, Ordering::SeqCst);
                if WIN_SOLO.swap(false, Ordering::SeqCst)
                    && TASKBAR_PRESENT.load(Ordering::SeqCst) {
                    signal_start_menu();
                    return 1;
                }
            } else if vk == VK_E as u32 {
                WIN_E_ARMED.store(false, Ordering::SeqCst);
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// 装上 / 卸下键盘钩子。返回是否处于「已装」状态。
fn set_keyboard_hook(on: bool) -> bool {
    unsafe {
        let cur = KEYBOARD_HOOK.load(Ordering::SeqCst);
        if on && cur.is_null() {
            let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc),
                                      GetModuleHandleW(std::ptr::null()), 0);
            if !h.is_null() {
                KEYBOARD_HOOK.store(h, Ordering::SeqCst);
                agent_log("keyboard hook installed");
                return true;
            }
            agent_log("keyboard hook install FAILED");
            return false;
        }
        if !on && !cur.is_null() {
            UnhookWindowsHookEx(cur);
            KEYBOARD_HOOK.store(std::ptr::null_mut(), Ordering::SeqCst);
            agent_log("keyboard hook removed");
        }
    }
    !KEYBOARD_HOOK.load(Ordering::SeqCst).is_null()
}

fn on_hotkey(cfg: &AgentConfig) {    // Capture the dialog BEFORE our own picker takes the foreground.
    let target = unsafe { GetForegroundWindow() };
    let paths = match run_picker() {
        Some(p) => p,
        None => { agent_log("picker cancelled"); return; }
    };
    let joined = paths.iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\" \"");
    let text = if paths.len() > 1 { format!("\"{joined}\"") } else { joined };
    fill_dialog(target, &text, cfg.auto_enter);
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------
pub fn run() -> eframe::Result<()> {
    if !takeover_enabled() {
        agent_log("takeover disabled at startup - exiting");
        return Ok(());
    }
    unsafe {
        let name = wide(OsStr::new(MUTEX_NAME));
        let m = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if m.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            if !m.is_null() { CloseHandle(m); }
            agent_log("another agent already running - exiting");
            return Ok(());
        }
    }

    let mut cfg = load_config();
    if cfg.take_win_e { crate::hotwindow::ensure_hot(); }
    TAKE_WIN_E.store(cfg.take_win_e, Ordering::SeqCst);
    TASKBAR_PRESENT.store(taskbar_present(), Ordering::SeqCst);
    let start_event = wide(OsStr::new(START_MENU_EVENT));
    unsafe {
        let h = CreateEventW(std::ptr::null(), 1, 0, start_event.as_ptr());
        START_EVENT.store(h, Ordering::SeqCst);
    }
    let mut hooks = if cfg.enable_hook { Some(Hooks::install(&exe_dir())) } else { None };
    let mut hotkey_on = false;
    let hook_on = set_keyboard_hook(true);
    // 模式三：代理监视 Explorer 文件夹窗口。开关关闭时 watcher 为 None，
    // 完全不轮询，也不留任何状态。
    let mut watcher = if cfg.folder_open_mode == 3 {
        Some(crate::explorer_watch::Watch::new())
    } else { None };
    unsafe {
        SetTimer(std::ptr::null_mut(), TIMER_ID, 1500, None);
        // 窗口监视单独一个更快的 timer：1.5s 才轮询的话，Explorer 窗口
        // 已经画出来闪半天了才被关掉。250ms 足够快，开销也可忽略。
        SetTimer(std::ptr::null_mut(), WATCH_TIMER_ID, 250, None);
        if cfg.enable_hotkey && RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID,
            cfg.hotkey_mods, cfg.hotkey_vk) != 0 { hotkey_on = true; }
    }
    agent_log(&format!("agent ready (hotkey={hotkey_on}, hook={}, keyboard={hook_on})",
                       hooks.is_some()));

    loop {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r <= 0 { break; }
        unsafe { TranslateMessage(&msg); DispatchMessageW(&msg); }
        if msg.message == WM_HOTKEY && msg.wParam as i32 == HOTKEY_ID {
            on_hotkey(&cfg);
        } else if msg.message == WM_TIMER && msg.wParam == WATCH_TIMER_ID {
            // 模式三：把新出现的 Explorer 文件夹窗口关掉，转到 ZenFile。
            if let Some(w) = watcher.as_mut() {
                for (hwnd, path) in w.poll() {
                    crate::explorer_watch::Watch::close(hwnd);
                    agent_log(&format!("folder watch: Explorer {hwnd} -> ZenFile {}", path.display()));
                    crate::explorer_watch::spawn_zenfile(&path);
                }
            }
        } else if msg.message == WM_TIMER {
            // The Settings switch is the single source of truth: if it goes
            // off, tear everything down and leave no resident process.
            if !takeover_enabled() {
                agent_log("takeover switched off - shutting down");
                break;
            }
            let next = load_config();
            if next.hotkey_mods != cfg.hotkey_mods || next.hotkey_vk != cfg.hotkey_vk
                || next.enable_hotkey != cfg.enable_hotkey {
                unsafe {
                    if hotkey_on { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID); }
                    hotkey_on = next.enable_hotkey
                        && RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID,
                            next.hotkey_mods, next.hotkey_vk) != 0;
                }
                agent_log(&format!("hotkey re-registered: {hotkey_on}"));
            }
            if next.enable_hook != cfg.enable_hook {
                hooks = if next.enable_hook {
                    Some(Hooks::install(&exe_dir()))
                } else { None };
                agent_log(&format!("hooks enabled: {}", hooks.is_some()));
            }
            if next.take_win_e && !cfg.take_win_e {
                crate::hotwindow::ensure_hot();
            }
            // 模式三开关变化：立即建/撤 watcher，不等重启。
            let want_watch = next.folder_open_mode == 3;
            if want_watch && watcher.is_none() {
                watcher = Some(crate::explorer_watch::Watch::new());
                agent_log("folder watch enabled");
            } else if !want_watch && watcher.is_some() {
                watcher = None;
                agent_log("folder watch disabled");
            }
            cfg = next;
            TAKE_WIN_E.store(cfg.take_win_e, Ordering::SeqCst);
            TASKBAR_PRESENT.store(taskbar_present(), Ordering::SeqCst);
        }
    }

    unsafe {
        if hotkey_on { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID); }
    }
    if hook_on { set_keyboard_hook(false); }
    let ev = START_EVENT.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if !ev.is_null() { unsafe { CloseHandle(ev); } }
    crate::hotwindow::stop_hot();
    drop(hooks);
    agent_log("agent stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_ctrl_alt_o() {
        let c = AgentConfig::default();
        assert_eq!(c.hotkey_mods, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT);
        assert_eq!(c.hotkey_vk, b'O' as u32);
        assert!(c.enable_hook && c.enable_hotkey && !c.auto_enter);
    }

    #[test]
    fn config_round_trips_with_defaults_for_missing_fields() {
        let p = config_path();
        let _ = save_config(&AgentConfig::default());
        let c = load_config();
        assert_eq!(c.hotkey_label, "Ctrl+Alt+O");
        assert!(p.exists());
        let partial: AgentConfig = serde_json::from_str(r#"{"auto_enter":true}"#).unwrap();
        assert!(partial.auto_enter);
        assert!(partial.enable_hook, "serde(default) must fill the rest");
    }

    #[test]
    fn config_cache_timestamp_is_recorded_after_load_completes() {
        let mut cache = ConfigCache::default();
        let mut load_finished = None;
        let loaded = cache.get_or_load(|| {
            load_finished = Some(Instant::now());
            AgentConfig { hotkey_label: "loaded".into(), ..AgentConfig::default() }
        });
        assert_eq!(loaded.hotkey_label, "loaded");
        let (_, loaded_at) = cache.entry.unwrap();
        assert!(
            loaded_at >= load_finished.unwrap(),
            "the TTL must start after load completes, not before it starts",
        );
    }

    #[test]
    fn config_cache_refreshes_at_the_five_hundred_ms_boundary() {
        let now = Instant::now();
        let cached = AgentConfig { hotkey_label: "cached".into(), ..AgentConfig::default() };
        let mut cache = ConfigCache {
            entry: Some((cached.clone(), now - Duration::from_millis(499))),
        };
        let hit = cache.get_or_load(|| panic!("499ms entry must still be cached"));
        assert_eq!(hit.hotkey_label, "cached");

        let mut cache = ConfigCache {
            entry: Some((cached, now - Duration::from_millis(500))),
        };
        let refreshed = cache.get_or_load(|| {
            AgentConfig { hotkey_label: "refreshed".into(), ..AgentConfig::default() }
        });
        assert_eq!(refreshed.hotkey_label, "refreshed");
    }

    #[test]
    fn invalidating_config_cache_forces_an_immediate_reload() {
        let mut cache = ConfigCache::default();
        let mut loads = 0;
        let mut load = || {
            loads += 1;
            AgentConfig { hotkey_label: format!("load-{loads}"), ..AgentConfig::default() }
        };
        assert_eq!(cache.get_or_load(&mut load).hotkey_label, "load-1");
        cache.invalidate();
        assert_eq!(cache.get_or_load(&mut load).hotkey_label, "load-2");
        assert_eq!(loads, 2);
    }
}
