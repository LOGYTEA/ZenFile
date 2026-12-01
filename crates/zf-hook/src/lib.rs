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
use std::fs::{self, OpenOptions};
use std::io::Write;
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
// ShellExecute 的「成功」阈值：进程内拦截成功时用它冒充 SE_ERR 之上的值。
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

// ---------------------------------------------------------------------------
// Minimal Win32 surface (hand declared: zero crate dependencies).
// ---------------------------------------------------------------------------
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> HMODULE;
    fn GetModuleHandleExW(flags: DWORD, addr: *const c_void, out: *mut HMODULE) -> BOOL;
    fn GetModuleFileNameW(h: HMODULE, buf: *mut u16, cap: DWORD) -> DWORD;
    fn VirtualProtect(addr: *const c_void, len: usize, prot: DWORD, old: *mut DWORD) -> BOOL;
    fn GetCurrentProcessId() -> DWORD;
    fn GetCurrentDirectoryW(cap: DWORD, buf: *mut u16) -> DWORD;
    fn GetTempPathW(cap: DWORD, buf: *mut u16) -> DWORD;
    fn lstrlenW(s: *const u16) -> i32;
    fn lstrlenA(s: *const i8) -> i32;
    fn WideCharToMultiByte(cp: u32, flags: DWORD, w: *const u16, n: i32,
                           out: *mut i8, cap: i32, def: *const i8, used: *mut i32) -> i32;
    fn MultiByteToWideChar(cp: u32, flags: DWORD, s: *const i8, n: i32,
                           out: *mut u16, cap: i32) -> i32;
    fn OutputDebugStringW(s: *const u16);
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

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------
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

fn log(msg: &str) {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis()).unwrap_or(0);
    let pid = unsafe { GetCurrentProcessId() };
    // Ask the OS directly: env TMP/TEMP is not reliable in injected processes
    // (and can be an MSYS-style /tmp when launched from a POSIX shell).
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetTempPathW(buf.len() as DWORD, buf.as_mut_ptr()) };
    if n > 0 && (n as usize) < buf.len() {
        buf.truncate(n as usize);
        let dir = PathBuf::from(OsString::from_wide(&buf));
        if let Ok(mut f) = OpenOptions::new().create(true).append(true)
            .open(dir.join("zenfile-hook.log")) {
            let _ = writeln!(f, "[{stamp}] pid={pid} {msg}");
        }
    }
    let s: Vec<u16> = format!("ZenFileHook: {msg}\n").encode_utf16()
        .chain(std::iter::once(0)).collect();
    unsafe { OutputDebugStringW(s.as_ptr()) };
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

// ---------------------------------------------------------------------------
// IAT redirection
// ---------------------------------------------------------------------------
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
    log(&format!("iat: {name} -> ZenFile"));
    true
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
        let mut thunk = names;
        let mut iat = rva(base, first_ft);
        loop {
            let val: u64 = if wide { *(thunk as *const u64) }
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
        desc = desc.add(20);
        guard += 1;
    }
    count
}

fn ensure_hooks() {
    INIT.call_once(|| {
        unsafe {
            if excluded_process() {
                log("skip: excluded process");
                return;
            }
            pin_self();
            let n = install_iat_hooks();
            log(&format!("installed: {n} IAT redirects in {}", current_exe_name()));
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
        log("SetWindowsHookExW failed");
        return 0;
    }
    HOOK_HANDLE.store(hook as usize, Ordering::SeqCst);
    log(&format!("global hook installed ({} bit)", std::mem::size_of::<usize>() * 8));
    1
}

/// Diagnostic entry point: install the IAT redirects in the CURRENT process
/// immediately (normally this happens on the first hooked message). Lets the
/// build-time probe verify the interception without depending on a message
/// pump or any GUI interaction.
#[no_mangle]
pub extern "system" fn ZenFileHookInitLocal() { ensure_hooks(); }

/// 自检入口（仅探针用）：给定一个路径和动词，返回拦截判定结果——
/// 1 = 会被「打开文件夹」接管，0 = 放行给系统。不启动任何进程。
///
/// # Safety
/// Each non-null string pointer must reference properly aligned, readable
/// storage containing a NUL-terminated UTF-16 string, and that storage must
/// remain valid and unmodified for the duration of the call. Null pointers are
/// treated as empty strings. The function must be called on Windows using the
/// ABI of the crate built for the host architecture.
#[no_mangle]
pub unsafe extern "system" fn ZenFileFolderSelftest(path: *const u16, verb: *const u16) -> BOOL {
    let v = wstr(verb);
    if !v.is_empty() && !verb_opens_folder(&v) { return 0; }
    let f = wstr(path);
    if f.is_empty() { return 0; }
    if PathBuf::from(&f).is_dir() { 1 } else { 0 }
}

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
    if code == HC_ACTION { ensure_hooks(); }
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
    if hook.is_null() { log("32-bit SetWindowsHookExW failed"); return; }
    HOOK_HANDLE.store(hook as usize, Ordering::SeqCst);
    log("32-bit global hook installed");
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    UnhookWindowsHookEx(hook);
}

// ---------------------------------------------------------------------------
// "Open folder" / "show in folder" takeover
// ---------------------------------------------------------------------------
//
// 大量应用（微信/QQ/浏览器/下载器/IDE）的「打开所在文件夹」「在磁盘中显示」
// 都直接调 ShellExecute* 或 SHOpenFolderAndSelectItems，注册表动词管不到，
// 只能在进程内改 IAT。这里只拦「明确是打开一个目录」或「explorer /select」
// 的调用；打开文件、URL、外部程序一律原样放行，避免误伤。

/// 取"真"的 ShellExecute 函数（若尚未记下就回落到 shell32 的原函数地址）。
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
    // 自检模式：只报告「会被接管」，不真启动窗口。
    if std::env::var_os("ZENFILE_FOLDER_SELFTEST").is_some() { return true; }
    let Some(exe) = zenfile_exe() else { return false };
    Command::new(exe).arg("--detached").arg(dir).spawn().is_ok()
}

/// 打开目录并选中文件（「在磁盘中显示」）。失败返回 false。
fn reveal_in_zenfile(file: &Path) -> bool {
    if std::env::var_os("ZENFILE_FOLDER_SELFTEST").is_some() { return true; }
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

unsafe extern "system" fn detour_shellexec_w(
    hwnd: HWND, verb: *const u16, file: *const u16, params: *const u16,
    dir: *const u16, show: i32) -> isize {
    if !folder_links_enabled() { return real_shell_exec_w(hwnd, verb, file, params, dir, show); }
    let v = wstr(verb);
    let f = wstr(file);
    if !v.is_empty() && !verb_opens_folder(&v) {
        return real_shell_exec_w(hwnd, verb, file, params, dir, show);
    }
    if !f.is_empty() {
        let path = PathBuf::from(&f);
        if is_dir(&path) {
            log(&format!("ShellExecuteW open dir -> ZenFile: {f}"));
            if open_dir_in_zenfile(&path) { return SE_SUCCESS_MARK; }
        }
    }
    real_shell_exec_w(hwnd, verb, file, params, dir, show)
}

unsafe extern "system" fn detour_shellexec_a(
    hwnd: HWND, verb: *const i8, file: *const i8, params: *const i8,
    dir: *const i8, show: i32) -> isize {
    if !folder_links_enabled() { return real_shell_exec_a(hwnd, verb, file, params, dir, show); }
    let v = astr(verb);
    let f = ansi_to_wide(file);
    if !v.is_empty() && !verb_opens_folder(&v) {
        return real_shell_exec_a(hwnd, verb, file, params, dir, show);
    }
    if !f.is_empty() {
        let path = PathBuf::from(&f);
        if is_dir(&path) {
            log(&format!("ShellExecuteA open dir -> ZenFile: {f}"));
            if open_dir_in_zenfile(&path) { return SE_SUCCESS_MARK; }
        }
    }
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
    if target.is_empty() && !s.lp_id_list.is_null() {
        // 只给了 PIDL：尝试解析成文件系统路径。
        let mut buf = vec![0u16; MAX_PATH_W];
        if SHGetPathFromIDListW(s.lp_id_list, buf.as_mut_ptr()) != 0 {
            target = wstr(buf.as_ptr());
        }
    }
    if !verb.is_empty() && !verb_opens_folder(&verb) {
        return real_shell_exec_info_w(info);
    }
    if !target.is_empty() {
        let path = PathBuf::from(&target);
        if is_dir(&path) {
            log(&format!("ShellExecuteExW open dir -> ZenFile: {target}"));
            if open_dir_in_zenfile(&path) { return 1; }
        }
    }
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
    if target.is_empty() && !s.lp_id_list.is_null() {
        let mut buf = vec![0u16; MAX_PATH_W];
        if SHGetPathFromIDListW(s.lp_id_list, buf.as_mut_ptr()) != 0 {
            target = wstr(buf.as_ptr());
        }
    }
    if !verb.is_empty() && !verb_opens_folder(&verb) {
        return real_shell_exec_info_a(info);
    }
    if !target.is_empty() {
        let path = PathBuf::from(&target);
        if is_dir(&path) {
            log(&format!("ShellExecuteExA open dir -> ZenFile: {target}"));
            if open_dir_in_zenfile(&path) { return 1; }
        }
    }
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
    // 优先用被选中的子项 PIDL（它是真实的文件/目录）。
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
        log(&format!("SHOpenFolderAndSelectItems -> ZenFile: {target}"));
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

// ---------------------------------------------------------------------------
// Late-bound callers
// ---------------------------------------------------------------------------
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

// ---------------------------------------------------------------------------
// The replacement dialog
// ---------------------------------------------------------------------------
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
    // Post-build regression hook: when this process-local variable is set the
    // picker is short-circuited so an automated probe can assert that an
    // intercepted GetOpenFileNameW returns TRUE with a rewritten buffer and
    // never shows a dialog. Unset in normal use; behaviour is unchanged.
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

unsafe fn write_wide_result(ofn: &mut OPENFILENAMEW, paths: &[PathBuf]) {
    if ofn.lpstr_file.is_null() || ofn.n_max_file == 0 { return; }
    let multi = ofn.flags & OFN_ALLOWMULTISELECT != 0
        && ofn.flags & OFN_EXPLORER != 0 && paths.len() > 1;
    let text = if multi { multi_payload(paths) }
               else { paths[0].to_string_lossy().into_owned() };
    let mut buf: Vec<u16> = OsStr::new(&text).encode_wide().collect();
    buf.push(0);
    let cap = (ofn.n_max_file as usize).min(MAX_PATH_W);
    if buf.len() > cap { buf.truncate(cap); buf[cap - 1] = 0; }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), ofn.lpstr_file, buf.len());
    if !multi {
        let name = paths[0].file_name().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !ofn.lpstr_file_title.is_null() && ofn.n_max_file_title > 0 {
            let mut nb: Vec<u16> = OsStr::new(&name).encode_wide().collect();
            nb.push(0);
            if nb.len() > ofn.n_max_file_title as usize {
                nb.truncate(ofn.n_max_file_title as usize);
                *nb.last_mut().unwrap() = 0;
            }
            std::ptr::copy_nonoverlapping(nb.as_ptr(), ofn.lpstr_file_title, nb.len());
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
    let multi = ofn.flags & OFN_ALLOWMULTISELECT != 0
        && ofn.flags & OFN_EXPLORER != 0 && paths.len() > 1;
    let text = if multi { multi_payload(paths) }
               else { paths[0].to_string_lossy().into_owned() };
    let mut buf = wide_to_ansi(&text);
    buf.push(0);
    let cap = (ofn.n_max_file as usize).min(MAX_PATH_W);
    if buf.len() > cap { buf.truncate(cap); buf[cap - 1] = 0; }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), ofn.lpstr_file as *mut u8, buf.len());
    if !multi {
        let name = paths[0].file_name().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !ofn.lpstr_file_title.is_null() && ofn.n_max_file_title > 0 {
            let mut nb = wide_to_ansi(&name);
            nb.push(0);
            if nb.len() > ofn.n_max_file_title as usize {
                nb.truncate(ofn.n_max_file_title as usize);
                *nb.last_mut().unwrap() = 0;
            }
            std::ptr::copy_nonoverlapping(nb.as_ptr(),
                ofn.lpstr_file_title as *mut u8, nb.len());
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
    log("GetOpenFileNameW -> ZenFile");
    let o = opts_from_wide(ofn);
    match run_picker(&o) {
        Some(paths) => { write_wide_result(ofn, &paths); 1 }
        None => 0,
    }
}

unsafe extern "system" fn detour_gsfn_w(p: *mut OPENFILENAMEW) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    log("GetSaveFileNameW -> ZenFile");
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
    log("GetOpenFileNameA -> ZenFile");
    let o = opts_from_ansi(ofn);
    match run_picker(&o) {
        Some(paths) => { write_ansi_result(ofn, &paths); 1 }
        None => 0,
    }
}

unsafe extern "system" fn detour_gsfn_a(p: *mut OPENFILENAMEA) -> BOOL {
    if p.is_null() { return 0; }
    let ofn = &mut *p;
    log("GetSaveFileNameA -> ZenFile");
    let mut o = opts_from_ansi(ofn);
    o.multi = false;
    match run_picker(&o) {
        Some(paths) => { write_ansi_result(ofn, &paths); 1 }
        None => 0,
    }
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
}
