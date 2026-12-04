//! ZenFile file-dialog compatibility layer (injected DLL).
//!
//! This crate is deliberately **self contained**: it has no crate dependencies
//! and links only system DLLs. It is mapped into arbitrary third-party GUI
//! processes by a global WH_GETMESSAGE hook, so it must never try to load
//! zenfile_shell.dll / zenfile_core.dll or any other project component, and it
//! must not do real work inside a loader-lock callback.
//!
//! What it actually takes over:
//!   * Legacy common-dialog APIs (`GetOpenFileNameW/A`, `GetSaveFileNameW/A`)
//!     are replaced in the importing module's IAT. An intercepted call starts
//!     the standalone `ZenFile.exe --pick` window, waits for the result and
//!     writes the chosen path(s) straight back into the caller's OPENFILENAME
//!     buffer, returning TRUE without ever showing the OS dialog.
//!   * `GetProcAddress` is also redirected so late-bound callers are covered.
//!
//! Modern `IFileDialog` (COM) and self-drawn/sandboxed pickers cannot be
//! replaced by a registry key or an IAT hook; those are covered by the global
//! hotkey in `pickagent.rs`. This is a technical boundary, not a missing flag.

#![cfg(windows)]
// Win32 ABI 镜像类型必须保留系统定义的缩写。
#![allow(clippy::upper_case_acronyms)]
#![allow(non_snake_case, non_camel_case_types)]

use std::ffi::{c_void, CStr, OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type BOOL = i32;
type DWORD = u32;
type HMODULE = *mut c_void;
type HWND = *mut c_void;
type HHOOK = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;
type FARPROC = usize;

const PAGE_READWRITE: DWORD = 0x04;
const WH_GETMESSAGE: i32 = 3;
const HC_ACTION: i32 = 0;
const CP_ACP: u32 = 0;
const OFN_ALLOWMULTISELECT: DWORD = 0x0000_0200;
const OFN_EXPLORER: DWORD = 0x0008_0000;
const FLAG_FROM_ADDRESS: DWORD = 0x0000_0004;
const FLAG_UNCHANGED_REFCOUNT: DWORD = 0x0000_0002;
const FLAG_PIN: DWORD = 0x0000_0001;
// ShellExecute 的成功返回值，高于 SE_ERR 错误码范围。
const SE_SUCCESS_MARK: isize = 32;

/// `SHELLEXECUTEINFOW`（64/32 位布局由字段指针自然对齐，写全两份以保 A/W 准确）。
#[repr(C)]
struct SHELLEXECUTEINFOW {
    cb_size: DWORD,
    f_mask: DWORD,
    hwnd: HWND,
    lp_verb: *const u16,
    lp_file: *const u16,
    lp_parameters: *const u16,
    lp_directory: *const u16,
    n_show: i32,
    h_inst_app: *mut c_void,
    lp_id_list: *mut c_void,
    lp_class: *const u16,
    hkey_class: *mut c_void,
    dw_hot_key: DWORD,
    h_icon_or_monitor: *mut c_void,
    h_process: *mut c_void,
}

#[repr(C)]
struct SHELLEXECUTEINFOA {
    cb_size: DWORD,
    f_mask: DWORD,
    hwnd: HWND,
    lp_verb: *const i8,
    lp_file: *const i8,
    lp_parameters: *const i8,
    lp_directory: *const i8,
    n_show: i32,
    h_inst_app: *mut c_void,
    lp_id_list: *mut c_void,
    lp_class: *const i8,
    hkey_class: *mut c_void,
    dw_hot_key: DWORD,
    h_icon_or_monitor: *mut c_void,
    h_process: *mut c_void,
}
const MAX_PATH_W: usize = 32768;

// Minimal Win32 surface (hand declared: zero crate dependencies).
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> HMODULE;
    fn GetModuleHandleExW(flags: DWORD, addr: *const c_void, out: *mut HMODULE) -> BOOL;
    fn GetModuleFileNameW(h: HMODULE, buf: *mut u16, cap: DWORD) -> DWORD;
    fn VirtualProtect(addr: *const c_void, len: usize, prot: DWORD, old: *mut DWORD) -> BOOL;
    fn GetCurrentProcessId() -> DWORD;
    fn GetCurrentDirectoryW(cap: DWORD, buf: *mut u16) -> DWORD;
    fn lstrlenW(s: *const u16) -> i32;
    fn lstrlenA(s: *const i8) -> i32;
    fn WideCharToMultiByte(cp: u32, flags: DWORD, w: *const u16, n: i32,
                           out: *mut i8, cap: i32, def: *const i8, used: *mut i32) -> i32;
    fn MultiByteToWideChar(cp: u32, flags: DWORD, s: *const i8, n: i32,
                           out: *mut u16, cap: i32) -> i32;
    fn DisableThreadLibraryCalls(h: HMODULE) -> BOOL;
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32,
                         proc: Option<unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT>,
                         hmod: HMODULE, thread: DWORD) -> HHOOK;
    fn UnhookWindowsHookEx(h: HHOOK) -> BOOL;
    fn CallNextHookEx(h: HHOOK, code: i32, w: WPARAM, l: LPARAM) -> LRESULT;
    fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL;
    fn TranslateMessage(msg: *const MSG) -> BOOL;
    fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    fn GetForegroundWindow() -> HWND;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut DWORD) -> DWORD;
    fn SetTimer(hwnd: HWND, id: usize, ms: u32,
                proc: Option<unsafe extern "system" fn(HWND, u32, usize, u32)>) -> usize;
    fn CreateWindowExW(ex: DWORD, class: *const u16, name: *const u16, style: DWORD,
                       x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: *mut c_void,
                       inst: *mut c_void, param: *mut c_void) -> HWND;
    fn DestroyWindow(h: HWND) -> BOOL;
    fn ShowWindow(h: HWND, cmd: i32) -> BOOL;
    fn SetFocus(h: HWND) -> HWND;
    fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> BOOL;
    fn LoadKeyboardLayoutW(id: *const u16, flags: u32) -> *mut c_void;
    fn ActivateKeyboardLayout(hkl: *mut c_void, flags: u32) -> *mut c_void;
}

// Shell APIs used to intercept "open folder" / "show in folder". Declared by
// hand to keep this crate dependency free.
#[link(name = "shell32")]
extern "system" {
    fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> BOOL;
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    w_param: WPARAM,
    l_param: LPARAM,
    time: u32,
    pt_x: i32,
    pt_y: i32,
    l_private: u32,
}

#[repr(C)]
struct OPENFILENAMEW {
    l_struct_size: DWORD,
    hwnd_owner: HWND,
    h_instance: HMODULE,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: DWORD,
    n_filter_index: DWORD,
    lpstr_file: *mut u16,
    n_max_file: DWORD,
    lpstr_file_title: *mut u16,
    n_max_file_title: DWORD,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: DWORD,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: LPARAM,
    lpfn_hook: *mut c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: DWORD,
    flags_ex: DWORD,
}

#[repr(C)]
struct OPENFILENAMEA {
    l_struct_size: DWORD,
    hwnd_owner: HWND,
    h_instance: HMODULE,
    lpstr_filter: *const i8,
    lpstr_custom_filter: *mut i8,
    n_max_cust_filter: DWORD,
    n_filter_index: DWORD,
    lpstr_file: *mut i8,
    n_max_file: DWORD,
    lpstr_file_title: *mut i8,
    n_max_file_title: DWORD,
    lpstr_initial_dir: *const i8,
    lpstr_title: *const i8,
    flags: DWORD,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const i8,
    l_cust_data: LPARAM,
    lpfn_hook: *mut c_void,
    lp_template_name: *const i8,
    pv_reserved: *mut c_void,
    dw_reserved: DWORD,
    flags_ex: DWORD,
}

static HOOK_HANDLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_GPA: AtomicUsize = AtomicUsize::new(0);
static INIT: Once = Once::new();

#[inline]
fn fa(p: *const ()) -> usize { p as usize }


unsafe fn wstr(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let n = lstrlenW(p);
    if n <= 0 { return String::new(); }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n as usize))
}

unsafe fn astr(p: *const i8) -> String {
    if p.is_null() { return String::new(); }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

unsafe fn ansi_to_wide(p: *const i8) -> String {
    if p.is_null() { return String::new(); }
    let n = lstrlenA(p);
    if n <= 0 { return String::new(); }
    let w = MultiByteToWideChar(CP_ACP, 0, p, n, std::ptr::null_mut(), 0);
    if w <= 0 { return astr(p); }
    let mut buf = vec![0u16; w as usize];
    MultiByteToWideChar(CP_ACP, 0, p, n, buf.as_mut_ptr(), w);
    String::from_utf16_lossy(&buf)
}

unsafe fn wide_to_ansi(s: &str) -> Vec<u8> {
    let w: Vec<u16> = OsStr::new(s).encode_wide().collect();
    let n = WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32,
                                std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut());
    if n <= 0 { return s.as_bytes().to_vec(); }
    let mut out = vec![0i8; n as usize];
    WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32,
                        out.as_mut_ptr(), n, std::ptr::null(), std::ptr::null_mut());
    out.into_iter().map(|c| c as u8).collect()
}

unsafe fn self_module() -> HMODULE {
    let mut h: HMODULE = std::ptr::null_mut();
    let addr = InstallZenFileHook as *const c_void;
    if GetModuleHandleExW(FLAG_FROM_ADDRESS | FLAG_UNCHANGED_REFCOUNT, addr, &mut h) == 0 {
        return std::ptr::null_mut();
    }
    h
}

/// The picker lives next to this DLL (dist/ZenFile/ZenFile.exe).
fn zenfile_exe() -> Option<PathBuf> {
    unsafe {
        let h = self_module();
        if h.is_null() { return None; }
        let mut buf = vec![0u16; 1024];
        let n = GetModuleFileNameW(h, buf.as_mut_ptr(), buf.len() as DWORD);
        if n == 0 { return None; }
        buf.truncate(n as usize);
        let dll = PathBuf::from(OsString::from_wide(&buf));
        let exe = dll.parent()?.join("ZenFile.exe");
        exe.is_file().then_some(exe)
    }
}

fn current_exe_name() -> String {
    unsafe {
        let mut buf = vec![0u16; 1024];
        let n = GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as DWORD);
        if n == 0 { return String::new(); }
        buf.truncate(n as usize);
        PathBuf::from(OsString::from_wide(&buf))
            .file_name().map(|x| x.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    }
}

/// Never instrument our own processes, the loader helper, or system-critical
/// hosts. Third-party GUI apps (WeChat/QQ/browsers/IDEs/downloaders) are
/// deliberately NOT skipped any more: they are exactly the targets the
/// "open folder / show in folder" takeover needs. The dangling-IAT crash that
/// used to make injection unsafe is fixed by `pin_self()` below.
fn excluded_process() -> bool {
    let name = current_exe_name();
    const SKIP: &[&str] = &[
        "zenfile.exe", "zenfilesetup.exe", "rundll32.exe", "explorer.exe",
        "csrss.exe", "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe",
        "dwm.exe", "smss.exe", "fontdrvhost.exe", "audiodg.exe", "conhost.exe",
        "msmpeng.exe", "mpdefendercoreservice.exe", "searchapp.exe",
        "shellexperiencehost.exe", "startmenuexperiencehost.exe",
        "applicationframehost.exe", "systemsettings.exe", "taskmgr.exe",
        "regedit.exe", "mmc.exe", "consent.exe", "dllhost.exe", "taskhostw.exe",
        "sihost.exe", "ctfmon.exe", "openwith.exe", "pickerhost.exe",
        "msiexec.exe", "searchindexer.exe",
        // Host / tooling helpers that never show folder links.
        "workbuddy.exe", "powershell.exe", "pwsh.exe", "cmd.exe",
        "python.exe", "pythonw.exe",
    ];
    // 测试二进制（zenfile_shell-<hash>.exe）也绝不能被自己的钩子注入。
    if name.starts_with("zenfile_shell-") { return true; }
    SKIP.iter().any(|s| name == *s)
}

// IAT redirection
#[inline]
unsafe fn rva(base: *mut u8, r: u32) -> *mut u8 { base.add(r as usize) }

unsafe fn patch_iat(slot: *mut usize, new_fn: usize) {
    let mut old = 0u32;
    let sz = std::mem::size_of::<usize>();
    if VirtualProtect(slot as *const c_void, sz, PAGE_READWRITE, &mut old) == 0 { return; }
    *slot = new_fn;
    VirtualProtect(slot as *const c_void, sz, old, &mut old);
}

unsafe fn patch_target(name: &str, slot: *mut usize) -> bool {
    let cur = *slot;
    let new_fn = match name {
        "GetOpenFileNameW" => fa(detour_gofn_w as *const ()),
        "GetOpenFileNameA" => fa(detour_gofn_a as *const ()),
        "GetSaveFileNameW" => fa(detour_gsfn_w as *const ()),
        "GetSaveFileNameA" => fa(detour_gsfn_a as *const ()),
        "GetProcAddress" => {
            if cur != 0 { ORIG_GPA.store(cur, Ordering::SeqCst); }
            fa(detour_gpa as *const ())
        }
        // 「打开文件夹 / 在磁盘中显示」：只拦目录打开与 /select，其余放行。
        "ShellExecuteW" => {
            if cur != 0 { ORIG_SHELLEXEC_W.store(cur, Ordering::SeqCst); }
            fa(detour_shellexec_w as *const ())
        }
        "ShellExecuteA" => {
            if cur != 0 { ORIG_SHELLEXEC_A.store(cur, Ordering::SeqCst); }
            fa(detour_shellexec_a as *const ())
        }
        "ShellExecuteExW" => {
            if cur != 0 { ORIG_SHELLEXECEX_W.store(cur, Ordering::SeqCst); }
            fa(detour_shellexec_info_w as *const ())
        }
        "ShellExecuteExA" => {
            if cur != 0 { ORIG_SHELLEXECEX_A.store(cur, Ordering::SeqCst); }
            fa(detour_shellexec_info_a as *const ())
        }
        "SHOpenFolderAndSelectItems" => {
            if cur != 0 { ORIG_OPEN_SELECT.store(cur, Ordering::SeqCst); }
            fa(detour_open_and_select as *const ())
        }
        _ => return false,
    };
    if cur == 0 || cur == new_fn { return false; }
    patch_iat(slot, new_fn);
    true
}

unsafe fn patch_thunks(
    base: *mut u8, names: *mut u8, iat: *mut u8, step: usize, ord_bit: u64,
) -> usize {
    let mut count = 0usize;
    let mut thunk = names;
    let mut iat = iat;
    loop {
        let val: u64 = if step == 8 { *(thunk as *const u64) }
                       else { *(thunk as *const u32) as u64 };
        if val == 0 { break; }
        if val & ord_bit == 0 {
            let ibn = rva(base, (val as u32) & 0x7fff_ffff);
            let name = astr(ibn.add(2) as *const i8);
            if !name.is_empty() && patch_target(&name, iat as *mut usize) { count += 1; }
        }
        thunk = thunk.add(step);
        iat = iat.add(step);
    }
    count
}

/// Walk the importing module's PE import directory. This only rewrites data
/// in the current process (no code patching, no trampoline, no CFG issues).
unsafe fn install_iat_hooks() -> usize {
    let base = GetModuleHandleW(std::ptr::null()) as *mut u8;
    if base.is_null() { return 0; }
    if *(base.add(0x3c) as *const i32) <= 0 { return 0; }
    let nt = base.add(*(base.add(0x3c) as *const i32) as usize);
    if *(nt as *const u32) != 0x0000_4550 { return 0; } // "PE\0\0"
    let magic = *(nt.add(24) as *const u16);
    let dd = if magic == 0x20b { 24 + 112 } else { 24 + 96 };
    // DataDirectory[0] is EXPORT; IMPORT is entry 1 (dd + 8).
    let import_rva = *(nt.add(dd + 8) as *const u32);
    let import_size = *(nt.add(dd + 12) as *const u32);
    if import_rva == 0 || import_size == 0 { return 0; }
    let wide = magic == 0x20b;
    let step = if wide { 8usize } else { 4usize };
    // A u64 intermediate keeps the PE32+ ordinal bit legal on a 32-bit build.
    let ord_bit: u64 = if wide { 1u64 << 63 } else { 1u64 << 31 };

    let end = (import_rva as usize).saturating_add(import_size as usize);
    let mut desc = rva(base, import_rva);
    let mut count = 0usize;
    let mut guard = 0usize;
    while (desc as usize - base as usize) < end && guard < 256 {
        let orig_ft = *(desc as *const u32);
        let first_ft = *(desc.add(16) as *const u32);
        if first_ft == 0 { break; }
        let names = if orig_ft != 0 { rva(base, orig_ft) } else { rva(base, first_ft) };
        count += patch_thunks(base, names, rva(base, first_ft), step, ord_bit);
        desc = desc.add(20);
        guard += 1;
    }
    count
}

fn ensure_hooks() {
    INIT.call_once(|| {
        unsafe {
            if excluded_process() {
                return;
            }
            pin_self();
            install_iat_hooks();
        }
    });
}

/// Pin this DLL inside the host process for its entire lifetime.
///
/// The IAT redirects below point into *this* module. When the hook is removed
/// the system would normally unmap the hook DLL from the host process, leaving
/// those IAT slots pointing at freed pages — the next `GetProcAddress` call in
/// the host then jumps to an unmapped address (0xC0000005, DEP violation) and
/// the process dies. Pinning makes the module outlive the hook, so the
/// redirects stay valid (they forward to the real `GetProcAddress`).
unsafe fn pin_self() {
    let addr = InstallZenFileHook as *const c_void;
    let mut h: HMODULE = std::ptr::null_mut();
    // FLAG_PIN bumps the reference count permanently (never balanced by a
    // free), so a successful call keeps the image mapped until process exit.
    GetModuleHandleExW(FLAG_FROM_ADDRESS | FLAG_PIN, addr, &mut h);
}

/// Called by the resident agent (LoadLibrary + GetProcAddress).
///
/// # Safety
/// This function must be called on Windows only after this DLL has been loaded
/// with `LoadLibrary`, and its address must have been resolved with
/// `GetProcAddress`. The DLL architecture must match the host process. The
/// caller must arrange for [`UninstallZenFileHook`] to be called when the hook
/// is no longer needed, and the DLL must remain mapped for the full lifetime
/// of every installed hook callback.
#[no_mangle]
pub unsafe extern "system" fn InstallZenFileHook() -> BOOL {
    let h = self_module();
    if h.is_null() { return 0; }
    let hook = SetWindowsHookExW(WH_GETMESSAGE, Some(HookProc), h, 0);
    if hook.is_null() {
        return 0;
    }
    HOOK_HANDLE.store(hook as usize, Ordering::SeqCst);
    1
}

/// 在当前进程立即安装 IAT 重定向，供接管探针调用。
#[no_mangle]
pub extern "system" fn ZenFileHookInitLocal() { ensure_hooks(); }

/// Remove the global message hook installed by [`InstallZenFileHook`].
///
/// # Safety
/// This function must be called on Windows from the process and thread context
/// that owns a hook handle returned by a successful [`InstallZenFileHook`] or
/// [`InstallHook32`] call. The caller must stop dispatching messages to the hook
/// before releasing any resources it uses, and this DLL must remain mapped until
/// all in-flight hook callbacks have returned.
#[no_mangle]
pub unsafe extern "system" fn UninstallZenFileHook() {
    let h = HOOK_HANDLE.swap(0, Ordering::SeqCst) as HHOOK;
    if !h.is_null() { UnhookWindowsHookEx(h); }
}

/// `WH_GETMESSAGE` hook callback forwarded to the next hook in the chain.
///
/// # Safety
/// This function must be invoked by the Windows hook dispatcher with the
/// `unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT` ABI used when it
/// was installed. When `code` is `HC_ACTION`, `l` must contain a valid `LPARAM`
/// for a pointer to a live `MSG` structure, and all message storage must remain
/// valid until the callback returns. `w` and `l` must retain the values supplied
/// by Windows for that call.
#[no_mangle]
pub unsafe extern "system" fn HookProc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION {
        ensure_hooks();
        // 只挂定时器：真正的 TSF 读取放到定时器回调里，失败不会拖住目标进程的消息泵。
        ensure_probe_timer();
    }
    // MSDN: the HHOOK argument is ignored; the value from the installing
    // process is not valid in the injected process.
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

/// rundll32.exe (SysWOW64) entry point for the 32-bit global hook. It keeps
/// its own message loop alive for the lifetime of the rundll32 process.
///
/// # Safety
/// This entry point must be called on Windows by 32-bit `rundll32.exe` using
/// the matching exported name and rundll32 function signature. Any non-null
/// `hwnd` or `hinst` handle must be valid for its Win32 type, and a non-null
/// `cmd` must point to a readable NUL-terminated byte string; all arguments must
/// remain valid until the call returns. Because this function runs a message
/// loop, it must be invoked on the dedicated rundll32 thread rather than a host
/// application's UI or worker thread.
#[no_mangle]
#[allow(unused_variables)]
pub unsafe extern "system" fn InstallHook32(hwnd: HWND, hinst: HMODULE,
                                            cmd: *const i8, show: i32) {
    let h = self_module();
    if h.is_null() { return; }
    DisableThreadLibraryCalls(h);
    let hook = SetWindowsHookExW(WH_GETMESSAGE, Some(HookProc), h, 0);
    if hook.is_null() { return; }
    HOOK_HANDLE.store(hook as usize, Ordering::SeqCst);
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    UnhookWindowsHookEx(hook);
}

// 打开文件夹与资源管理器「在磁盘中显示」的进程内接管。
// 仅拦截明确打开目录的调用，其余调用原样放行。
/// 记录 ShellExecute 原函数地址；未记录时回落到 shell32。
static ORIG_SHELLEXEC_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_SHELLEXEC_A: AtomicUsize = AtomicUsize::new(0);

/// 「打开文件夹」接管开关：读代理的 pick_agent.json 里的 `take_folder_links`。
/// 缺失时默认开启（注入本身就是用户在设置里打开的）。每 2s 缓存一次，
/// 避免每条 ShellExecute 都读盘。
static FOLDER_LINKS: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(-1); // -1 unknown, 0 off, 1 on
static FOLDER_LINKS_AT: AtomicUsize = AtomicUsize::new(0);

fn folder_links_enabled() -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as usize).unwrap_or(0);
    let prev = FOLDER_LINKS_AT.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < 2000 {
        let v = FOLDER_LINKS.load(Ordering::Relaxed);
        if v >= 0 { return v == 1; }
    }
    FOLDER_LINKS_AT.store(now, Ordering::Relaxed);
    let on = read_folder_links_flag().unwrap_or(true);
    FOLDER_LINKS.store(if on { 1 } else { 0 }, Ordering::Relaxed);
    on
}

fn read_folder_links_flag() -> Option<bool> {
    let appdata = std::env::var_os("APPDATA")?;
    let p = PathBuf::from(appdata).join("ZenFile").join("pick_agent.json");
    let s = fs::read_to_string(p).ok()?;
    // 轻量解析，不引 serde：找 "take_folder_links" 后面的 true/false。
    let key = "\"take_folder_links\"";
    let i = s.find(key)?;
    let rest = &s[i + key.len()..];
    let colon = rest.find(':')?;
    let tail = rest[colon + 1..].trim_start();
    if tail.starts_with("true") { Some(true) }
    else if tail.starts_with("false") { Some(false) }
    else { None }
}

fn is_dir(p: &Path) -> bool { p.is_dir() }

/// 打开一个目录（在新 ZenFile 窗口）。启动失败返回 false。
fn open_dir_in_zenfile(dir: &Path) -> bool {
    let Some(exe) = zenfile_exe() else { return false };
    Command::new(exe).arg("--detached").arg(dir).spawn().is_ok()
}

/// 打开目录并选中文件（「在磁盘中显示」）。失败返回 false。
fn reveal_in_zenfile(file: &Path) -> bool {
    let Some(exe) = zenfile_exe() else { return false };
    if file.is_dir() { return open_dir_in_zenfile(file); }
    let Some(dir) = file.parent() else { return false };
    Command::new(exe)
        .arg("--detached").arg(dir)
        .arg("--select").arg(file)
        .spawn().is_ok()
}

/// 这些动词才代表「打开一个目录」，其余（openas/print/edit/openwith…）放行。
fn verb_opens_folder(verb: &str) -> bool {
    matches!(verb, "" | "open" | "explore") || verb.eq_ignore_ascii_case("open")
        || verb.eq_ignore_ascii_case("explore")
}

fn take_folder_link(verb: &str, file: &str) -> bool {
    if !verb.is_empty() && !verb_opens_folder(verb) { return false; }
    if file.is_empty() { return false; }
    let path = PathBuf::from(file);
    is_dir(&path) && open_dir_in_zenfile(&path)
}

unsafe fn idl_path(pidl: *const c_void) -> String {
    let mut buf = vec![0u16; MAX_PATH_W];
    if SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0 { wstr(buf.as_ptr()) }
    else { String::new() }
}

unsafe extern "system" fn detour_shellexec_w(
    hwnd: HWND, verb: *const u16, file: *const u16, params: *const u16,
    dir: *const u16, show: i32) -> isize {
    if !folder_links_enabled() { return real_shell_exec_w(hwnd, verb, file, params, dir, show); }
    if take_folder_link(&wstr(verb), &wstr(file)) { return SE_SUCCESS_MARK; }
    real_shell_exec_w(hwnd, verb, file, params, dir, show)
}

unsafe extern "system" fn detour_shellexec_a(
    hwnd: HWND, verb: *const i8, file: *const i8, params: *const i8,
    dir: *const i8, show: i32) -> isize {
    if !folder_links_enabled() { return real_shell_exec_a(hwnd, verb, file, params, dir, show); }
    if take_folder_link(&astr(verb), &ansi_to_wide(file)) { return SE_SUCCESS_MARK; }
    real_shell_exec_a(hwnd, verb, file, params, dir, show)
}

unsafe fn real_shell_exec_w(hwnd: HWND, verb: *const u16, file: *const u16,
                            params: *const u16, dir: *const u16, show: i32) -> isize {
    let p = ORIG_SHELLEXEC_W.load(Ordering::SeqCst);
    if p == 0 { return 0; }
    let f: unsafe extern "system" fn(HWND, *const u16, *const u16, *const u16, *const u16, i32) -> isize
        = std::mem::transmute(p);
    f(hwnd, verb, file, params, dir, show)
}

unsafe fn real_shell_exec_a(hwnd: HWND, verb: *const i8, file: *const i8,
                            params: *const i8, dir: *const i8, show: i32) -> isize {
    let p = ORIG_SHELLEXEC_A.load(Ordering::SeqCst);
    if p == 0 { return 0; }
    let f: unsafe extern "system" fn(HWND, *const i8, *const i8, *const i8, *const i8, i32) -> isize
        = std::mem::transmute(p);
    f(hwnd, verb, file, params, dir, show)
}

unsafe extern "system" fn detour_shellexec_info_w(info: *mut SHELLEXECUTEINFOW) -> BOOL {
    if info.is_null() { return 0; }
    if !folder_links_enabled() { return real_shell_exec_info_w(info); }
    let s = &mut *info;
    let verb = wstr(s.lp_verb);
    let mut target = wstr(s.lp_file);
    if target.is_empty() && !s.lp_id_list.is_null() { target = idl_path(s.lp_id_list); }
    if take_folder_link(&verb, &target) { return 1; }
    real_shell_exec_info_w(info)
}

unsafe fn real_shell_exec_info_w(info: *mut SHELLEXECUTEINFOW) -> BOOL {
    let p = ORIG_SHELLEXECEX_W.load(Ordering::SeqCst);
    if p == 0 { return 0; }
    let f: unsafe extern "system" fn(*mut SHELLEXECUTEINFOW) -> BOOL
        = std::mem::transmute(p);
    f(info)
}

unsafe extern "system" fn detour_shellexec_info_a(info: *mut SHELLEXECUTEINFOA) -> BOOL {
    if info.is_null() { return 0; }
    if !folder_links_enabled() { return real_shell_exec_info_a(info); }
    let s = &mut *info;
    let verb = astr(s.lp_verb);
    let mut target = ansi_to_wide(s.lp_file);
    if target.is_empty() && !s.lp_id_list.is_null() { target = idl_path(s.lp_id_list); }
    if take_folder_link(&verb, &target) { return 1; }
    real_shell_exec_info_a(info)
}

unsafe fn real_shell_exec_info_a(info: *mut SHELLEXECUTEINFOA) -> BOOL {
    let p = ORIG_SHELLEXECEX_A.load(Ordering::SeqCst);
    if p == 0 { return 0; }
    let f: unsafe extern "system" fn(*mut SHELLEXECUTEINFOA) -> BOOL
        = std::mem::transmute(p);
    f(info)
}

/// `ShellExecute*Ex*` 原函数用哪个槽位记录。
static ORIG_SHELLEXECEX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_SHELLEXECEX_A: AtomicUsize = AtomicUsize::new(0);

/// `SHOpenFolderAndSelectItems` 的替换：参数是父文件夹 PIDL + 被选中的子项
/// PIDL。解析出子项路径 → `--select`；拿不到路径就放行原函数。
unsafe extern "system" fn detour_open_and_select(
    folder: *const c_void, cidl: u32, apidl: *const *const c_void, flags: DWORD) -> i32 {
    if !folder_links_enabled() { return real_open_and_select(folder, cidl, apidl, flags); }
    // 优先使用子项 PIDL 指向的文件系统对象。
    let mut target = String::new();
    if cidl > 0 && !apidl.is_null() {
        let first = *apidl;
        // 子项是相对父的 PIDL，拼起来才能解析；这里优先给 folder 本身兜底。
        if !first.is_null() {
            let mut buf = vec![0u16; MAX_PATH_W];
            if SHGetPathFromIDListW(first, buf.as_mut_ptr()) != 0 {
                target = wstr(buf.as_ptr());
            }
        }
    }
    if target.is_empty() && !folder.is_null() {
        let mut buf = vec![0u16; MAX_PATH_W];
        if SHGetPathFromIDListW(folder, buf.as_mut_ptr()) != 0 {
            target = wstr(buf.as_ptr());
        }
    }
    if !target.is_empty() {
        let path = PathBuf::from(&target);
        let ok = if path.is_dir() { open_dir_in_zenfile(&path) }
                 else { reveal_in_zenfile(&path) };
        if ok { return 0; } // S_OK
    }
    real_open_and_select(folder, cidl, apidl, flags)
}

unsafe fn real_open_and_select(folder: *const c_void, cidl: u32,
                               apidl: *const *const c_void, flags: DWORD) -> i32 {
    let p = ORIG_OPEN_SELECT.load(Ordering::SeqCst);
    if p == 0 { return -2147467259; } // E_FAIL
    let f: unsafe extern "system" fn(*const c_void, u32, *const *const c_void, DWORD) -> i32
        = std::mem::transmute(p);
    f(folder, cidl, apidl, flags)
}

static ORIG_OPEN_SELECT: AtomicUsize = AtomicUsize::new(0);

// Late-bound callers
extern "system" fn detour_gpa(h: HMODULE, name: *const i8) -> FARPROC {
    unsafe {
        let orig = ORIG_GPA.load(Ordering::SeqCst);
        if orig == 0 { return 0; }
        let f: extern "system" fn(HMODULE, *const i8) -> FARPROC =
            std::mem::transmute(orig);
        let real = f(h, name);
        if real == 0 || name.is_null() || (name as usize) <= 0xffff { return real; }
        let n = CStr::from_ptr(name).to_string_lossy();
        match n.as_ref() {
            "GetOpenFileNameW" => fa(detour_gofn_w as *const ()),
            "GetOpenFileNameA" => fa(detour_gofn_a as *const ()),
            "GetSaveFileNameW" => fa(detour_gsfn_w as *const ()),
            "GetSaveFileNameA" => fa(detour_gsfn_a as *const ()),
            "ShellExecuteW" => {
                if real != 0 { ORIG_SHELLEXEC_W.store(real, Ordering::SeqCst); }
                fa(detour_shellexec_w as *const ())
            }
            "ShellExecuteA" => {
                if real != 0 { ORIG_SHELLEXEC_A.store(real, Ordering::SeqCst); }
                fa(detour_shellexec_a as *const ())
            }
            "ShellExecuteExW" => {
                if real != 0 { ORIG_SHELLEXECEX_W.store(real, Ordering::SeqCst); }
                fa(detour_shellexec_info_w as *const ())
            }
            "ShellExecuteExA" => {
                if real != 0 { ORIG_SHELLEXECEX_A.store(real, Ordering::SeqCst); }
                fa(detour_shellexec_info_a as *const ())
            }
            "SHOpenFolderAndSelectItems" => {
                if real != 0 { ORIG_OPEN_SELECT.store(real, Ordering::SeqCst); }
                fa(detour_open_and_select as *const ())
            }
            _ => real,
        }
    }
}

// The replacement dialog
struct PickOpts {
    start: PathBuf,
    filter: String,
    title: String,
    multi: bool,
    default_name: String,
}

impl Default for PickOpts {
    fn default() -> Self {
        Self {
            start: PathBuf::new(),
            filter: String::new(),
            title: String::new(),
            multi: false,
            default_name: String::new(),
        }
    }
}

/// `"文本文件\0*.txt;*.md\0图片\0*.png\0\0"` -> "txt,md,png".
fn parse_filter(raw: &str) -> String {
    let parts: Vec<&str> = raw.split('\0').collect();
    let mut out: Vec<String> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i % 2 == 0 || p.is_empty() { continue; }
        for pat in p.split(';') {
            let e = pat.trim().trim_start_matches("*.").to_ascii_lowercase();
            if e.is_empty() || e == "*" || e.contains('*') || e.contains('?') { continue; }
            if e.len() <= 12 && e.chars().all(|c| c.is_ascii_alphanumeric())
                && !out.contains(&e) { out.push(e); }
        }
    }
    out.join(",")
}

fn run_picker(o: &PickOpts) -> Option<Vec<PathBuf>> {
    // 接管探针通过环境变量短路，避免弹出选择器。
    if let Ok(v) = std::env::var("ZENFILE_HOOK_SELFTEST_RESULT") {
        if !v.is_empty() { return Some(vec![PathBuf::from(v)]); }
    }
    let exe = zenfile_exe()?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    let out = std::env::temp_dir().join(
        format!("zfp-hook-{}-{stamp}.txt", unsafe { GetCurrentProcessId() }));
    let _ = fs::remove_file(&out);

    let mut c = Command::new(&exe);
    c.arg("--pick").arg("--pick-out").arg(&out);
    if !o.title.is_empty() { c.arg("--pick-title").arg(&o.title); }
    if o.start.is_dir() { c.arg("--pick-start").arg(o.start.as_os_str()); }
    if !o.filter.is_empty() { c.arg("--pick-filter").arg(&o.filter); }
    if o.multi { c.arg("--pick-multi"); }
    if !o.default_name.is_empty() { c.arg("--pick-name").arg(&o.default_name); }
    let mut child = c.spawn().ok()?;

    // The picker writes the result before closing its viewport; poll so we do
    // not depend on exactly when eframe tears the process down.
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

fn effective_start(p: &str) -> PathBuf {
    let q = PathBuf::from(p.trim());
    if q.is_dir() { return q; }
    if q.is_file() { return q.parent().map(Path::to_path_buf).unwrap_or(q); }
    unsafe {
        let mut buf = vec![0u16; 1024];
        let n = GetCurrentDirectoryW(buf.len() as DWORD, buf.as_mut_ptr());
        if n > 0 { buf.truncate(n as usize); return PathBuf::from(OsString::from_wide(&buf)); }
    }
    PathBuf::new()
}

/// Build the OPENFILENAME multi-select payload: `<dir>\0<name>\0...\0\0`.
fn multi_payload(paths: &[PathBuf]) -> String {
    let dir = paths[0].parent().map(Path::to_path_buf).unwrap_or_default();
    let mut s = dir.to_string_lossy().into_owned();
    s.push('\0');
    for p in paths {
        s.push_str(&p.file_name().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default());
        s.push('\0');
    }
    s.push('\0');
    s
}

fn result_is_multi(flags: DWORD, count: usize) -> bool {
    flags & OFN_ALLOWMULTISELECT != 0 && flags & OFN_EXPLORER != 0 && count > 1
}

fn result_text(paths: &[PathBuf], multi: bool) -> String {
    if multi { multi_payload(paths) }
    else { paths[0].to_string_lossy().into_owned() }
}

fn result_name(paths: &[PathBuf]) -> String {
    paths[0].file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()
}

unsafe fn write_terminated<T: Copy + Default>(src: &[T], dst: *mut T, cap: usize) {
    let mut buf = src.to_vec();
    buf.push(T::default());
    if buf.len() > cap { buf.truncate(cap); buf[cap - 1] = T::default(); }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), dst, buf.len());
}

unsafe fn write_wide_result(ofn: &mut OPENFILENAMEW, paths: &[PathBuf]) {
    if ofn.lpstr_file.is_null() || ofn.n_max_file == 0 { return; }
    let multi = result_is_multi(ofn.flags, paths.len());
    let text = result_text(paths, multi);
    let wide: Vec<u16> = OsStr::new(&text).encode_wide().collect();
    let cap = (ofn.n_max_file as usize).min(MAX_PATH_W);
    write_terminated(&wide, ofn.lpstr_file, cap);
    if !multi {
        let name = result_name(paths);
        if !ofn.lpstr_file_title.is_null() && ofn.n_max_file_title > 0 {
            let nb: Vec<u16> = OsStr::new(&name).encode_wide().collect();
            write_terminated(&nb, ofn.lpstr_file_title, ofn.n_max_file_title as usize);
        }
        let full = paths[0].to_string_lossy();
        let prefix = full.strip_suffix(&name).unwrap_or(&full);
        let base_chars = prefix.encode_utf16().count();
        ofn.n_file_offset = base_chars.min(u16::MAX as usize) as u16;
        ofn.n_file_extension = name.rfind('.').map(|i| {
            (base_chars + name[..=i].encode_utf16().count())
                .min(u16::MAX as usize) as u16
        }).unwrap_or(0);
    }
}

unsafe fn write_ansi_result(ofn: &mut OPENFILENAMEA, paths: &[PathBuf]) {
    if ofn.lpstr_file.is_null() || ofn.n_max_file == 0 { return; }
    let multi = result_is_multi(ofn.flags, paths.len());
    let text = result_text(paths, multi);
    let ansi = wide_to_ansi(&text);
    let cap = (ofn.n_max_file as usize).min(MAX_PATH_W);
    write_terminated(&ansi, ofn.lpstr_file as *mut u8, cap);
    if !multi {
        let name = result_name(paths);
        if !ofn.lpstr_file_title.is_null() && ofn.n_max_file_title > 0 {
            let nb = wide_to_ansi(&name);
            write_terminated(&nb, ofn.lpstr_file_title as *mut u8, ofn.n_max_file_title as usize);
        }
    }
}

unsafe fn opts_from_wide(ofn: &OPENFILENAMEW) -> PickOpts {
    let mut o = PickOpts {
        start: effective_start(&wstr(ofn.lpstr_initial_dir)),
        filter: parse_filter(&wstr(ofn.lpstr_filter)),
        title: wstr(ofn.lpstr_title),
        multi: ofn.flags & OFN_ALLOWMULTISELECT != 0
            && ofn.flags & OFN_EXPLORER != 0,
        default_name: wstr(ofn.lpstr_file),
    };
    if o.start.as_os_str().is_empty() {
        o.start = effective_start(&o.default_name);
    }
    o
}

unsafe fn opts_from_ansi(ofn: &OPENFILENAMEA) -> PickOpts {
    PickOpts {
        start: effective_start(&ansi_to_wide(ofn.lpstr_initial_dir)),
        filter: parse_filter(&ansi_to_wide(ofn.lpstr_filter)),
        title: ansi_to_wide(ofn.lpstr_title),
        multi: ofn.flags & OFN_ALLOWMULTISELECT != 0
            && ofn.flags & OFN_EXPLORER != 0,
        default_name: ansi_to_wide(ofn.lpstr_file),
    }
}

unsafe extern "system" fn detour_gofn_w(p: *mut OPENFILENAMEW) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    let o = opts_from_wide(ofn);
    match run_picker(&o) {
        Some(paths) => { write_wide_result(ofn, &paths); 1 }
        None => 0,
    }
}

unsafe extern "system" fn detour_gsfn_w(p: *mut OPENFILENAMEW) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    let mut o = opts_from_wide(ofn);
    o.multi = false;
    if o.title.is_empty() { o.title = "保存文件".into(); }
    match run_picker(&o) {
        Some(paths) => { write_wide_result(ofn, &paths); 1 }
        None => 0,
    }
}

unsafe extern "system" fn detour_gofn_a(p: *mut OPENFILENAMEA) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    let o = opts_from_ansi(ofn);
    match run_picker(&o) {
        Some(paths) => { write_ansi_result(ofn, &paths); 1 }
        None => 0,
    }
}

unsafe extern "system" fn detour_gsfn_a(p: *mut OPENFILENAMEA) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    let mut o = opts_from_ansi(ofn);
    o.multi = false;
    match run_picker(&o) {
        Some(paths) => { write_ansi_result(ofn, &paths); 1 }
        None => 0,
    }
}

// ---- 输入法中英位广播：注入进程内读 TSF，写共享内存给任务栏 ----
//
// 中英位是 TSF 在目标进程内的 per-document compartment，跨进程拿不到。
// 钩子 DLL 本来就活在这些进程里，于是就地读、把结果写进任务栏创建的
// 命名共享内存；任务栏按「前台进程 + 前台焦点线程」取对应槽位。

const FILE_MAP_WRITE: DWORD = 0x0002;
const COINIT_APARTMENTTHREADED: DWORD = 0x0002;
const CLSCTX_INPROC_SERVER: DWORD = 0x0001;
/// 槽位写入间隔：TSF 读取要建 COM 对象，不能挂在每条消息上。
const IME_PROBE_MS: usize = 200;
/// 共享内存槽位数：按线程号取模落槽，任务栏再按 pid+tid 校验。
const IME_SLOTS: usize = 2048;
/// 共享内存没就绪时的重试间隔。
const IME_MAP_RETRY_MS: usize = 5000;
/// `VT_I4`：compartment 值是四字节整数。
const VT_I4_TAG: u16 = 3;
/// `TF_CONVERSIONMODE_NATIVE`：置位是中文（原生）模式。
const TF_NATIVE: i32 = 1;

#[repr(C)]
struct GUID {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const CLSID_TF_THREADMGR: GUID = GUID {
    d1: 0x529a_9e6b, d2: 0x6587, d3: 0x4f23,
    d4: [0xab, 0x9e, 0x9c, 0x7d, 0x68, 0x3e, 0x3c, 0x50],
};
const IID_TF_THREADMGR: GUID = GUID {
    d1: 0xaa80_e801, d2: 0x2021, d3: 0x11d2,
    d4: [0x93, 0xe0, 0x00, 0x60, 0xb0, 0x67, 0xb8, 0x6e],
};
const IID_TF_COMPARTMENTMGR: GUID = GUID {
    d1: 0x7dcf_57ac, d2: 0x18ad, d3: 0x438b,
    d4: [0x82, 0x4d, 0x97, 0x9b, 0xff, 0xb7, 0x4b, 0x7c],
};
const GUID_COMPARTMENT_CONVERSION: GUID = GUID {
    d1: 0xccf0_5dd8, d2: 0x4a87, d3: 0x11d7,
    d4: [0xa6, 0xe2, 0x00, 0x06, 0x5b, 0x84, 0x43, 0x5c],
};
const GUID_COMPARTMENT_OPENCLOSE: GUID = GUID {
    d1: 0x5827_3aad, d2: 0x01bb, d3: 0x4164,
    d4: [0x95, 0xc6, 0x75, 0x5b, 0xa0, 0xb5, 0x16, 0x2d],
};
const CLSID_TF_LANGBARMGR: GUID = GUID {
    d1: 0xebb0_8c45, d2: 0x6c4a, d3: 0x4fdc,
    d4: [0xae, 0x53, 0x4e, 0xb8, 0xc4, 0xc7, 0xdb, 0x8e],
};
const IID_TF_LANGBARMGR: GUID = GUID {
    d1: 0x8795_5690, d2: 0xe627, d3: 0x11d2,
    d4: [0x8d, 0xdb, 0x00, 0x10, 0x5a, 0x27, 0x99, 0xb5],
};
const GUID_LBI_INPUTMODE: GUID = GUID {
    d1: 0x2c77_a81e, d2: 0x41cc, d3: 0x4178,
    d4: [0xa3, 0xa7, 0x5f, 0x8a, 0x98, 0x75, 0x68, 0xe6],
};
const IID_TF_LANGBARITEMBUTTON: GUID = GUID {
    d1: 0x28c7_f1d0, d2: 0xde25, d3: 0x11d2,
    d4: [0xaf, 0xdd, 0x00, 0x10, 0x5a, 0x27, 0x99, 0xb5],
};

/// `TF_LANGBARITEMINFO`：两个 GUID + 两个 u32 + 32 个宽字符描述。
#[repr(C)]
struct LANGITEMINFO {
    clsid_service: GUID,
    guid_item: GUID,
    style: u32,
    sort: u32,
    desc: [u16; 32],
}

/// `VARIANT`：vt + 三个保留字 + 8 字节联合，`lVal` 在偏移 8（32/64 位一致）。
#[repr(C)]
struct VARIANT {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    data: [u64; 1],
}

/// 共享内存槽位：进程号 + 线程号 + 中英位（1 中文 / 0 英文 / -1 读不到）。
#[repr(C)]
#[derive(Clone, Copy)]
struct ImeSlot {
    pid: u32,
    tid: u32,
    native: i32,
    stamp: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenFileMappingW(access: DWORD, inherit: BOOL, name: *const u16) -> *mut c_void;
    fn MapViewOfFile(mapping: *mut c_void, access: DWORD, high: u32, low: u32,
                     bytes: usize) -> *mut c_void;
    fn CloseHandle(h: *mut c_void) -> BOOL;
    fn GetCurrentThreadId() -> DWORD;
    fn GetTickCount64() -> u64;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: DWORD) -> i32;
    fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, ctx: DWORD,
                        iid: *const GUID, out: *mut *mut c_void) -> i32;
}

#[link(name = "oleaut32")]
extern "system" {
    fn SysFreeString(s: *const u16);
}

static IME_BASE: AtomicUsize = AtomicUsize::new(0);
static IME_AT: AtomicUsize = AtomicUsize::new(0);

/// 本进程每条线程的 TSF 线程管理器：建一次就一直用，绝不 `CoUninitialize`。
static TSF_MGRS: std::sync::Mutex<Vec<(u32, usize)>> = std::sync::Mutex::new(Vec::new());

unsafe fn vfn(obj: *mut c_void, index: usize) -> usize {    if obj.is_null() { return 0; }
    let vt = *(obj as *const *const usize);
    if vt.is_null() { return 0; }
    *vt.add(index)
}

unsafe fn release(obj: *mut c_void) {
    let f = vfn(obj, 2);
    if f == 0 { return; }
    let r: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(f);
    r(obj);
}

/// 共享内存视图：任务栏没建出来时按 `IME_MAP_RETRY_MS` 重试。
unsafe fn ime_view() -> Option<*mut ImeSlot> {
    let base = IME_BASE.load(Ordering::SeqCst);
    if base != 0 { return Some(base as *mut ImeSlot); }
    let now = GetTickCount64() as usize;
    if now.saturating_sub(IME_AT.load(Ordering::SeqCst)) < IME_MAP_RETRY_MS { return None; }
    IME_AT.store(now, Ordering::SeqCst);
    let name: Vec<u16> = OsStr::new("ZenFileImeState").encode_wide()
        .chain(std::iter::once(0)).collect();
    let h = OpenFileMappingW(FILE_MAP_WRITE, 0, name.as_ptr());
    if h.is_null() { return None; }
    let view = MapViewOfFile(h, FILE_MAP_WRITE, 0, 0, 0);
    if view.is_null() { CloseHandle(h); return None; }
    IME_BASE.store(view as usize, Ordering::SeqCst);
    Some(view as *mut ImeSlot)
}

/// 本线程的 TSF 线程管理器（STA）：首次调用建，之后复用。
unsafe fn thread_mgr(tid: u32) -> Option<*mut c_void> {
    if let Ok(g) = TSF_MGRS.lock() {
        if let Some((_, p)) = g.iter().find(|(t, _)| *t == tid) {
            return Some(*p as *mut c_void);
        }
    }
    // 每条 UI 线程建一次 STA：TSF 线程管理器只在 STA 里可用，且不能释放。
    CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
    let mut mgr: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(&CLSID_TF_THREADMGR, std::ptr::null_mut(),
                              CLSCTX_INPROC_SERVER, &IID_TF_THREADMGR, &mut mgr);
    if hr < 0 || mgr.is_null() { return None; }
    if let Ok(mut g) = TSF_MGRS.lock() { g.push((tid, mgr as usize)); }
    Some(mgr)
}

/// 读一个 compartment 的整数值；没有设置或类型不对返回 None。
unsafe fn compartment_value(mgr: *mut c_void, key: &GUID) -> Option<i32> {
    let f = vfn(mgr, 3);
    if f == 0 { return None; }
    let get: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(f);
    let mut cm: *mut c_void = std::ptr::null_mut();
    if get(mgr, key, &mut cm) < 0 || cm.is_null() { return None; }
    let g = vfn(cm, 4);
    if g == 0 { release(cm); return None; }
    let value: unsafe extern "system" fn(*mut c_void, *mut VARIANT) -> i32 =
        std::mem::transmute(g);
    let mut var: VARIANT = std::mem::zeroed();
    let hr = value(cm, &mut var);
    release(cm);
    if hr < 0 || var.vt != VT_I4_TAG { return None; }
    Some(var.data[0] as i32)
}

/// 一个 compartment 管理器里的中英位：转换模式的 native 位，缺省退到「输入法开 / 关」。
unsafe fn mode_from_mgr(cmgr: *mut c_void) -> Option<bool> {
    match compartment_value(cmgr, &GUID_COMPARTMENT_CONVERSION) {
        Some(conv) => Some(conv & TF_NATIVE != 0),
        None => compartment_value(cmgr, &GUID_COMPARTMENT_OPENCLOSE).map(|open| open != 0),
    }
}

/// 语言栏「输入模式」项的文本转中英位：先认英文标记，再认中文标记，都不认就不猜。
fn mode_from_text(text: &str) -> Option<bool> {
    let lower = text.to_lowercase();
    if lower.contains("english") || text.contains('英') || lower.split_whitespace().any(|w| w == "eng")
    {
        return Some(false);
    }
    if lower.contains("chinese") || text.contains('中') || text.contains('汉') {
        return Some(true);
    }
    None
}

/// BSTR 按 NUL 截断转成 String；长度上限防止把整块内存读完。
unsafe fn bstr_text(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let mut n = 0usize;
    while n < 512 && *p.add(n) != 0 { n += 1; }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// 进程内语言栏的「输入模式」项：`GUID_LBI_INPUTMODE` 的提示串/描述就是中 / 英。
/// 跨进程这条链恒失败（`GetThreadLangBarItemMgr` 只接受本线程），注入进程内才读得到。
unsafe fn langbar_text_mode() -> Option<bool> {
    let tid = GetCurrentThreadId();
    let mut lbm: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(&CLSID_TF_LANGBARMGR, std::ptr::null_mut(), CLSCTX_INPROC_SERVER,
                              &IID_TF_LANGBARMGR, &mut lbm);
    if hr < 0 || lbm.is_null() { return None; }
    let Some(f) = Some(vfn(lbm, 6)).filter(|v| *v != 0) else { release(lbm); return None };
    let get_mgr: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32 =
        std::mem::transmute(f);
    let mut items: *mut c_void = std::ptr::null_mut();
    let mut got = 0u32;
    let hr = get_mgr(lbm, tid, &mut items, &mut got);
    release(lbm);
    if hr < 0 || items.is_null() { return None; }
    let Some(g) = Some(vfn(items, 4)).filter(|v| *v != 0) else { release(items); return None };
    let get_item: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(g);
    let mut item: *mut c_void = std::ptr::null_mut();
    let hr = get_item(items, &GUID_LBI_INPUTMODE, &mut item);
    release(items);
    if hr < 0 || item.is_null() { return None; }
    let mut mode = None;
    // 按钮文本才是「中 / 英」本身：提示串只是输入法名字。
    let qi = vfn(item, 0);
    if qi != 0 {
        let query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            std::mem::transmute(qi);
        let mut button: *mut c_void = std::ptr::null_mut();
        let hr = query(item, &IID_TF_LANGBARITEMBUTTON, &mut button);
        if hr >= 0 && !button.is_null() {
            let get_text = vfn(button, 11);
            if get_text != 0 {
                let text_fn: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                    std::mem::transmute(get_text);
                let mut text: *mut u16 = std::ptr::null_mut();
                let hr = text_fn(button, &mut text);
                if hr >= 0 && !text.is_null() {
                    let s = bstr_text(text);
                    mode = mode_from_text(&s);
                    SysFreeString(text);
                }
            }
            release(button);
        }
    }
    let tip = vfn(item, 6);
    if tip != 0 {
        let get_tip: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            std::mem::transmute(tip);
        let mut text: *mut u16 = std::ptr::null_mut();
        let hr = get_tip(item, &mut text);
        if hr >= 0 && !text.is_null() {
            mode = mode_from_text(&bstr_text(text));
            SysFreeString(text);
        }
    }
    if mode.is_none() {
        let info = vfn(item, 3);
        if info != 0 {
            let get_info: unsafe extern "system" fn(*mut c_void, *mut LANGITEMINFO) -> i32 =
                std::mem::transmute(info);
            let mut it: LANGITEMINFO = std::mem::zeroed();
            if get_info(item, &mut it) >= 0 {
                let end = it.desc.iter().position(|c| *c == 0).unwrap_or(it.desc.len());
                mode = mode_from_text(&String::from_utf16_lossy(&it.desc[..end]));
            }
        }
    }
    release(item);
    mode
}

/// 焦点文档的中英位：线程管理器 → 焦点文档 → 顶层上下文 → 输入模式 compartment；
/// 文档上没设置时读进程内语言栏项，再退到线程管理器的全局 compartment。
unsafe fn native_here() -> Option<bool> {
    let tid = GetCurrentThreadId();
    let mgr = thread_mgr(tid)?;
    let doc = doc_mode(mgr);
    if doc.is_some() { return doc; }
    let bar = langbar_text_mode();
    if bar.is_some() { return bar; }
    global_mode(mgr)
}

/// 焦点文档顶层上下文上的中英位；没有焦点文档或 compartment 未设置都返回 None。
unsafe fn doc_mode(mgr: *mut c_void) -> Option<bool> {
    // ITfThreadMgr 的 vtable：Activate/Deactivate/CreateDocumentMgr/EnumDocumentMgrs
    // 之后才是 GetFocus（第 7 槽），索引写错就是调用别的函数、当场崩目标进程。
    let f = vfn(mgr, 7);
    if f == 0 { return None; }
    let focus: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(f);
    let mut doc: *mut c_void = std::ptr::null_mut();
    let hr_focus = focus(mgr, &mut doc);
    if hr_focus < 0 || doc.is_null() { return None; }
    // ITfDocumentMgr 的 vtable：CreateContext/Push/Pop 之后才是 GetTop（第 6 槽）。
    let g = vfn(doc, 6);
    if g == 0 { release(doc); return None; }
    let top: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(g);
    let mut ctx: *mut c_void = std::ptr::null_mut();
    let hr = top(doc, &mut ctx);
    release(doc);
    if hr < 0 || ctx.is_null() { return None; }
    // ITfContext::QueryInterface(ITfCompartmentMgr)
    let qi = vfn(ctx, 0);
    if qi == 0 { release(ctx); return None; }
    let query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(qi);
    let mut cmgr: *mut c_void = std::ptr::null_mut();
    let hr = query(ctx, &IID_TF_COMPARTMENTMGR, &mut cmgr);
    release(ctx);
    if hr < 0 || cmgr.is_null() { return None; }
    let mode = mode_from_mgr(cmgr);
    release(cmgr);
    mode
}

/// 线程管理器上的全局 compartment（第 13 槽）。
unsafe fn global_mode(mgr: *mut c_void) -> Option<bool> {
    let g = vfn(mgr, 13);
    if g == 0 { return None; }
    let global: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(g);
    let mut gm: *mut c_void = std::ptr::null_mut();
    let hr = global(mgr, &mut gm);
    if hr < 0 || gm.is_null() { return None; }
    let mode = mode_from_mgr(gm);
    release(gm);
    mode
}

/// 装好的定时器所在的线程号：一条线程只装一个。
static PROBE_TIMERS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// 在调用线程上挂一个 200ms 定时器。
/// TSF 读取要建 COM 对象，绝不能放在消息钩子的回调里做（会把目标进程的消息泵卡死），
/// 所以钩子只负责挂定时器，真正的读取在定时器回调里、按普通消息派发执行。
unsafe fn ensure_probe_timer() {
    let tid = GetCurrentThreadId();
    if let Ok(mut g) = PROBE_TIMERS.lock() {
        if g.contains(&tid) { return; }
        if SetTimer(std::ptr::null_mut(), 0, IME_PROBE_MS as u32, Some(probe_timer)) == 0 { return; }
        g.push(tid);
    }
}

/// 定时器回调：本线程消息泵里执行，这里读 TSF 并写共享槽位。
unsafe extern "system" fn probe_timer(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    publish_ime_state();
}

/// 把本线程的中英位写进共享内存：任务栏按 pid+tid 取。
unsafe fn publish_ime_state() {
    if excluded_process() { return; }
    // 只在前台进程里读：后台应用的消息泵不该替它们建 TSF 对象。
    let mut fg_pid = 0u32;
    let fg = GetForegroundWindow();
    if fg.is_null() { return; }
    GetWindowThreadProcessId(fg, &mut fg_pid);
    if fg_pid != GetCurrentProcessId() { return; }
    let Some(view) = ime_view() else { return };
    let tid = GetCurrentThreadId();
    let native = match native_here() {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    };
    let slot = view.add((tid as usize) % IME_SLOTS);
    // 先写内容再写线程号：任务栏只认线程号匹配的槽位。
    (*slot).pid = GetCurrentProcessId();
    (*slot).native = native;
    (*slot).stamp = GetTickCount64();
    (*slot).tid = tid;
}

/// 自检入口：在一条 STA 线程上建带编辑框的窗口、给它焦点，再走一遍与注入进程相同的
/// TSF 读取。返回 1 中文 / 0 英文 / -1 读不到，供接管探针与人工核对。
#[no_mangle]
pub extern "system" fn ZenFileImeProbe() -> i32 {
    std::thread::Builder::new().name("zf-ime-probe".into())
        .spawn(|| unsafe { probe_on_own_window() })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or(-1)
}

unsafe fn probe_on_own_window() -> i32 {
    let parent = CreateWindowExW(0, zwide("STATIC").as_ptr(), std::ptr::null(),
                                 0x8000_0000, 0, 0, 220, 70,
                                 std::ptr::null_mut(), std::ptr::null_mut(),
                                 std::ptr::null_mut(), std::ptr::null_mut());
    if parent.is_null() { return -1; }
    let edit = CreateWindowExW(0, zwide("EDIT").as_ptr(), std::ptr::null(),
                               0x5000_0000, 0, 0, 200, 40, parent,
                               std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    if edit.is_null() { DestroyWindow(parent); return -1; }
    // 自检线程默认是英文键盘，转换模式 compartment 根本不存在：
    // 先把本线程切到中文键盘，输入法才会挂上带中英两态的文档。
    let hkl = LoadKeyboardLayoutW(zwide("00000804").as_ptr(), 0x0000_0001);
    if !hkl.is_null() { ActivateKeyboardLayout(hkl, 0x0000_0100); }
    ShowWindow(parent, 5);
    SetFocus(edit);
    // 让消息泵把 WM_SETFOCUS 派发出去：输入法这时才会把文档挂到线程管理器上。
    let mut msg: MSG = std::mem::zeroed();
    for _ in 0..50 {
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 1) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let value = match native_here() {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    };
    DestroyWindow(parent);
    value
}

/// 窄字符串转 NUL 结尾的宽字符串。
fn zwide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_patterns_become_extensions() {
        assert_eq!(parse_filter("Text\0*.txt;*.md\0Images\0*.png\0\0"), "txt,md,png");
        assert_eq!(parse_filter("All\0*.*\0\0"), "");
        assert_eq!(parse_filter(""), "");
    }

    #[test]
    fn multi_payload_is_double_nul_terminated() {
        let p = vec![PathBuf::from(r"C:\a\one.txt"), PathBuf::from(r"C:\a\two.txt")];
        let s = multi_payload(&p);
        assert!(s.starts_with("C:\\a\0"));
        assert!(s.ends_with("two.txt\0\0"));
    }

    /// 槽位布局与任务栏侧逐字节一致：pid/tid/native/stamp 顺序不能变。
    #[test]
    fn ime_slot_layout_matches_the_shell() {
        assert_eq!(std::mem::size_of::<ImeSlot>(), 24);
        assert_eq!(std::mem::align_of::<ImeSlot>(), 8);
    }
}

