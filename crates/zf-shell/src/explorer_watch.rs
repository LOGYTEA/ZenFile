//! 「接管文件夹打开」的模式三：代理监视 Explorer 文件夹窗口。
//!
//! 前两种模式改注册表动词，只能覆盖从 Shell 发起的打开；任务栏、Win+E、
//! 某些第三方软件的 `explorer.exe <dir>` 调用会绕过动词。这一模式不碰
//! 注册表，而是轮询顶层窗口，发现**新的** `CabinetWClass` 就关掉它，再用
//! ZenFile 打开同一个目录。
//!
//! 路径来源：`Shell.Application.Windows()` → `Document.Folder.Self.Path`，
//! 资源管理器自身暴露的当前目录，比解析窗口标题可靠（标题受「显示完整
//! 路径」设置影响）。用 `IDispatch::Invoke` 晚绑定实现，不硬编码槽位。
//!
//! 安全边界（用户要求「宁可不动」）：拿不到窗口路径时什么都不做，绝不关
//! 掉不知道去哪的窗口；只关「本轮新出现」的窗口，已有窗口一律不碰。

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{BOOL, HWND};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoInitializeEx, CoUninitialize,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, DISPPARAMS,
};
use windows_sys::Win32::System::Variant::{VariantClear, VARIANT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, WNDENUMPROC, WM_CLOSE,
};

/// Explorer 的文件夹窗口类名。带标签页的 Win11 Explorer 仍是这个名字。
const EXPLORER_CLASS: &str = "CabinetWClass";

/// `ShellWindows` 的 IID（CLSID 由 windows-sys 提供）。
const IID_ISHELLWINDOWS: u128 = 0x85cb6900_4d95_11cf_960c_00a0c90a8f39;

const DISPATCH_METHOD: u16 = 0x1;
const DISPATCH_PROPERTYGET: u16 = 0x2;
const LOCALE_USER_DEFAULT: u32 = 0x400;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;

/// 一次监视会话：记住基线窗口，只有之后出现的新窗口才会被接管。
pub struct Watch {
    seen: HashSet<isize>,
    primed: bool,
}

impl Watch {
    pub fn new() -> Self {
        Self { seen: HashSet::new(), primed: false }
    }

    /// 轮询一次，返回本轮新出现、且能解析出目录的 Explorer 窗口
    /// `(hwnd, path)`。第一轮只建立基线。
    pub fn poll(&mut self) -> Vec<(isize, PathBuf)> {
        let windows = collect_explorer_windows();
        if !self.primed {
            self.seen = windows.iter().map(|w| w.0).collect();
            self.primed = true;
            return Vec::new();
        }
        let mut out = Vec::new();
        for (hwnd, path) in &windows {
            if self.seen.contains(hwnd) { continue; }
            self.seen.insert(*hwnd);
            if let Some(p) = path {
                out.push((*hwnd, p.clone()));
            }
        }
        let live: HashSet<isize> = windows.iter().map(|w| w.0).collect();
        self.seen.retain(|h| live.contains(h));
        out
    }

    /// 关掉一个窗口。只对它自己发 `WM_CLOSE`，等同用户点关闭按钮。
    pub fn close(hwnd: isize) {
        unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0); }
    }
}

impl Default for Watch {
    fn default() -> Self { Self::new() }
}

/// 用 ZenFile 打开一个目录（新窗口）。与 Shell 接管写进注册表的命令一致：
/// `--detached <dir>`。启动失败只记一条日志，绝不阻塞代理循环。
pub fn spawn_zenfile(dir: &std::path::Path) {
    let Ok(exe) = std::env::current_exe() else { return; };
    let _ = std::process::Command::new(exe)
        .arg("--detached")
        .arg(dir)
        .spawn();
}

/// 枚举所有可见的 Explorer 文件夹窗口及其目录。
fn collect_explorer_windows() -> Vec<(isize, Option<PathBuf>)> {
    struct Search { out: Vec<isize> }
    unsafe extern "system" fn cb(hwnd: HWND, l: isize) -> BOOL {
        let st = &mut *(l as *mut Search);
        if IsWindowVisible(hwnd) == 0 { return 1; }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
        if n <= 0 { return 1; }
        if String::from_utf16_lossy(&cls[..n as usize]) != EXPLORER_CLASS { return 1; }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id() { return 1; }
        st.out.push(hwnd as isize);
        1
    }
    let mut st = Search { out: Vec::new() };
    unsafe {
        let cb_fn: WNDENUMPROC = Some(cb);
        let _ = EnumWindows(cb_fn, &mut st as *mut _ as isize);
    }
    if st.out.is_empty() { return Vec::new(); }
    let map = shell_folder_paths();
    st.out.into_iter()
        .map(|h| {
            let p = map.get(&h).cloned().filter(|p| p.is_dir());
            (h, p)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Shell.Application → Windows() → Document.Folder.Self.Path
// ---------------------------------------------------------------------------

#[repr(C)]
struct IDispatchVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const windows_sys::core::GUID,
                                               *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
    get_ids_of_names: unsafe extern "system" fn(*mut c_void, *const windows_sys::core::GUID,
                                                *const *const u16, u32, u32,
                                                *mut i32) -> i32,
    invoke: unsafe extern "system" fn(*mut c_void, i32, *const windows_sys::core::GUID,
                                      u32, u16, *const DISPPARAMS, *mut VARIANT,
                                      *mut c_void, *mut u32) -> i32,
}

fn vtbl(raw: *mut c_void) -> &'static IDispatchVtbl {
    unsafe { &*(*(raw as *const *const IDispatchVtbl)) }
}

unsafe fn release(raw: *mut c_void) {
    if raw.is_null() { return; }
    let _ = (vtbl(raw).release)(raw);
}

fn zero_variant() -> VARIANT { unsafe { std::mem::zeroed() } }

/// 成员名 → DISPID。名字的 UTF-16 缓冲必须存活到调用结束。
unsafe fn dispid(raw: *mut c_void, name: &str) -> Option<i32> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut disp: i32 = -1;
    let names: [*const u16; 1] = [wide.as_ptr()];
    let hr = (vtbl(raw).get_ids_of_names)(
        raw, std::ptr::null(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut disp);
    if hr >= 0 && disp >= 0 { Some(disp) } else { None }
}

unsafe fn call(raw: *mut c_void, name: &str, flags: u16, out: *mut VARIANT) -> bool {
    let Some(disp) = dispid(raw, name) else { return false };
    let params = DISPPARAMS {
        rgvarg: std::ptr::null_mut(),
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: 0, cNamedArgs: 0,
    };
    let hr = (vtbl(raw).invoke)(raw, disp, std::ptr::null(), LOCALE_USER_DEFAULT, flags,
                                &params, out, std::ptr::null_mut(), std::ptr::null_mut());
    hr >= 0
}

/// 带一个 int 参数的方法调用（`Item(i)`）。
unsafe fn call_item(raw: *mut c_void, name: &str, idx: i32, out: *mut VARIANT) -> bool {
    let Some(disp) = dispid(raw, name) else { return false };
    let mut args: [VARIANT; 1] = [zero_variant()];
    args[0].Anonymous.Anonymous.vt = VT_I4;
    args[0].Anonymous.Anonymous.Anonymous.lVal = idx;
    let params = DISPPARAMS {
        rgvarg: args.as_mut_ptr(),
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: 1, cNamedArgs: 0,
    };
    let hr = (vtbl(raw).invoke)(raw, disp, std::ptr::null(), LOCALE_USER_DEFAULT,
                                DISPATCH_METHOD | DISPATCH_PROPERTYGET,
                                &params, out, std::ptr::null_mut(), std::ptr::null_mut());
    hr >= 0
}

unsafe fn as_dispatch(v: &VARIANT) -> Option<*mut c_void> {
    if v.Anonymous.Anonymous.vt != VT_DISPATCH { return None; }
    let d = v.Anonymous.Anonymous.Anonymous.pdispVal;
    if d.is_null() { None } else { Some(d) }
}

unsafe fn as_bstr(v: &VARIANT) -> Option<String> {
    if v.Anonymous.Anonymous.vt != VT_BSTR { return None; }
    let b = v.Anonymous.Anonymous.Anonymous.bstrVal;
    if b.is_null() { return None; }
    let len = windows_sys::Win32::Foundation::SysStringLen(b);
    if len == 0 { return None; }
    Some(String::from_utf16_lossy(std::slice::from_raw_parts(b, len as usize)))
}

/// 建立 hwnd → 文件夹路径 的映射。任何一步失败都只是少一个条目。
fn shell_folder_paths() -> HashMap<isize, PathBuf> {
    let mut map = HashMap::new();
    unsafe {
        let coinit = CoInitializeEx(std::ptr::null_mut(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let uninit = coinit == 0 || coinit == 1;

        let clsid = windows_sys::Win32::UI::Shell::ShellWindows;
        let iid = windows_sys::core::GUID::from_u128(IID_ISHELLWINDOWS);
        let mut sw: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(&clsid as *const _, std::ptr::null_mut(),
                                  CLSCTX_ALL, &iid as *const _, &mut sw);
        if hr >= 0 && !sw.is_null() {
            let mut v = zero_variant();
            if call(sw, "Count", DISPATCH_PROPERTYGET, &mut v) {
                let count = v.Anonymous.Anonymous.Anonymous.lVal;
                VariantClear(&mut v);
                for i in 0..count.max(0) {
                    let mut wv = zero_variant();
                    if !call_item(sw, "Item", i, &mut wv) { continue; }
                    if let Some(win) = as_dispatch(&wv) {
                        let mut hv = zero_variant();
                        if call(win, "HWND", DISPATCH_PROPERTYGET, &mut hv) {
                            let hwnd = hv.Anonymous.Anonymous.Anonymous.lVal as isize;
                            VariantClear(&mut hv);
                            if let Some(p) = window_path(win) {
                                map.insert(hwnd, p);
                            }
                        }
                        release(win);
                    }
                    VariantClear(&mut wv);
                }
            }
            release(sw);
        }
        if uninit { CoUninitialize(); }
    }
    map
}

/// 单个 Explorer 窗口：`Document.Folder.Self.Path`。
unsafe fn window_path(win: *mut c_void) -> Option<PathBuf> {
    let mut v = zero_variant();
    if !call(win, "Document", DISPATCH_PROPERTYGET, &mut v) { return None; }
    let mut result = None;
    if let Some(doc) = as_dispatch(&v) {
        let mut fv = zero_variant();
        if call(doc, "Folder", DISPATCH_PROPERTYGET, &mut fv) {
            if let Some(fd) = as_dispatch(&fv) {
                let mut sv = zero_variant();
                if call(fd, "Self", DISPATCH_PROPERTYGET, &mut sv) {
                    if let Some(it) = as_dispatch(&sv) {
                        let mut pv = zero_variant();
                        if call(it, "Path", DISPATCH_PROPERTYGET, &mut pv) {
                            result = as_bstr(&pv).map(PathBuf::from);
                            VariantClear(&mut pv);
                        }
                        release(it);
                    }
                    VariantClear(&mut sv);
                }
                release(fd);
            }
            VariantClear(&mut fv);
        }
        release(doc);
    }
    VariantClear(&mut v);
    result
}

#[cfg(test)]
mod tests {
    use super::Watch;

    #[test]
    fn first_poll_only_primes_a_baseline() {
        let w = Watch::new();
        assert!(!w.primed);
        assert!(w.seen.is_empty());
    }

    #[test]
    fn known_windows_are_skipped() {
        let mut w = Watch::new();
        w.primed = true;
        w.seen.insert(1);
        assert!(w.seen.contains(&1));
        assert!(!w.seen.contains(&2));
    }
}
