//! Thin Win32 layer: shortcuts, uninstall registration and shell takeover. All registry writes target HKCU - no UAC required.

#![cfg(windows)]

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW, SetDllDirectoryW};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey,
    RegCreateKeyW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::Shell::{
    BFFM_SETSELECTIONW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

pub use crate::identity::UNINSTALL_KEY;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// 系统原生「浏览文件夹」对话框（`SHBrowseForFolderW`）。返回用户选中的
/// 目录；取消或失败返回 `None`。`initial` 不为空时把对话框定位到该目录。
pub fn browse_for_folder(title: &str, initial: &str) -> Option<PathBuf> {
    let title_w = wide(title);
    let mut display = [0u16; 260];
    let owner = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let mut bi = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title_w.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    // 让对话框一开始就落在当前安装目录：通过消息回调把初始路径塞进去。
    if !initial.is_empty() {
        let init_w = wide(initial);
        let init_ptr = init_w.as_ptr() as isize;
        unsafe extern "system" fn cb(hwnd: *mut c_void, umsg: u32,
                                     _lp: isize, lpdata: isize) -> i32 {
            if umsg == 1 /* BFFM_INITIALIZED */ {
                SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, lpdata);
            }
            0
        }
        bi.lpfn = Some(cb);
        bi.lParam = init_ptr;
    }
    let pidl = unsafe { SHBrowseForFolderW(&bi) };
    if pidl.is_null() { return None; }
    let mut buf = [0u16; 260];
    let ok = unsafe { SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) };
    // 对话框返回的 PIDL 由 Shell 的 IMalloc 分配，必须用 CoTaskMemFree 释放。
    unsafe { windows_sys::Win32::System::Com::CoTaskMemFree(pidl as *const c_void); }
    if ok == 0 { return None; }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 { None } else { Some(PathBuf::from(String::from_utf16_lossy(&buf[..end]))) }
}

pub fn disk_space(dir: &Path) -> Option<(u64, u64)> {
    let w = wide(&dir.to_string_lossy());
    let (mut free, mut total, mut caller) = (0u64, 0u64, 0u64);
    let ok = unsafe {
        GetDiskFreeSpaceExW(w.as_ptr(), &mut caller, &mut total, &mut free)
    };
    if ok == 0 { None } else { Some((caller, total)) }
}

fn ps_quote(s: &str) -> String { s.replace('\'', "''") }

/// WScript.Shell is the most reliable way to build a real .lnk without pulling
/// in the full `windows` COM crate. Runs hidden and without a console flash.
pub fn make_shortcut(lnk: &Path, exe: &Path, workdir: &Path, icon: &Path) -> bool {
    let l = ps_quote(&lnk.to_string_lossy());
    let e = ps_quote(&exe.to_string_lossy());
    let w = ps_quote(&workdir.to_string_lossy());
    let i = ps_quote(&icon.to_string_lossy());
    let script = format!(
        "$ErrorActionPreference='Stop';$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{l}');\
         $s.TargetPath='{e}';$s.WorkingDirectory='{w}';$s.IconLocation='{i},0';\
         $s.Description='ZenFile';$s.Save()");
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden",
               "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn set_sz(h: *mut c_void, name: &str, value: &str) -> bool {
    let n = wide(name);
    let v = wide(value);
    unsafe {
        RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8,
                       (v.len() * 2) as u32) == 0
    }
}

fn set_dword(h: *mut c_void, name: &str, value: u32) -> bool {
    let n = wide(name);
    unsafe {
        RegSetValueExW(h, n.as_ptr(), 0, REG_DWORD,
                       &value as *const u32 as *const u8, 4) == 0
    }
}

/// Ship the setup binary alongside the product so "Apps & features" always
/// has a working uninstaller even after the downloaded copy is deleted.
pub fn register_uninstall(dir: &Path, bytes: u64) -> Result<(), String> {
    let uninstaller = dir.join(crate::identity::UNINSTALLER);
    if let Ok(me) = std::env::current_exe() {
        if me != uninstaller { let _ = std::fs::copy(&me, &uninstaller); }
    }
    let key = wide(UNINSTALL_KEY);
    let mut h: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, key.as_ptr(), &mut h) };
    if rc != 0 || h.is_null() { return Err(format!("RegCreateKeyW = {rc}")); }
    let exe = dir.join("ZenFile.exe");
    let icon = dir.join("zenfile.ico");
    let cmd = format!("\"{}\" --uninstall", uninstaller.to_string_lossy());
    let ok = set_sz(h, "DisplayName", crate::identity::PRODUCT)
        & set_sz(h, "DisplayVersion", crate::VERSION)
        & set_sz(h, "Publisher", "ZenFile")
        & set_sz(h, "InstallLocation", &dir.to_string_lossy())
        & set_sz(h, "DisplayIcon", &icon.to_string_lossy())
        & set_sz(h, "UninstallString", &cmd)
        & set_sz(h, "HelpLink", "https://zenfile.local")
        & set_dword(h, "EstimatedSize", (bytes / 1024) as u32)
        & set_dword(h, "NoModify", 1)
        & set_dword(h, "NoRepair", 1);
    let _ = set_sz(h, "UninstallerExe", &uninstaller.to_string_lossy());
    let _ = exe;
    unsafe { RegCloseKey(h); }
    if ok { Ok(()) } else { Err("部分卸载信息写入失败".into()) }
}

pub fn unregister_uninstall() {
    let key = wide(UNINSTALL_KEY);
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()); }
}

/// 系统应用深/浅色偏好（设置 → 个性化 → 颜色）。
/// `AppsUseLightTheme == 0` 即深色；键缺失按浅色处理（与 Explorer 一致）。
pub fn apps_use_light_theme() -> bool {
    let sub = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut h: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut h) };
    if rc != 0 || h.is_null() { return true; }
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let mut ty = REG_DWORD;
    let rc = unsafe {
        RegQueryValueExW(h, name.as_ptr(), std::ptr::null(), &mut ty,
                         &mut value as *mut u32 as *mut u8, &mut size)
    };
    unsafe { RegCloseKey(h); }
    if rc != 0 { true } else { value != 0 }
}

pub fn installed_location() -> Option<PathBuf> {    let key = wide(UNINSTALL_KEY);
    let mut h: *mut c_void = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut h)
    };
    if rc != 0 || h.is_null() { return None; }
    let name = wide("InstallLocation");
    let mut buf = [0u8; 2048];
    let mut len = buf.len() as u32;
    let mut ty = 0u32;
    let rc = unsafe {
        RegQueryValueExW(h, name.as_ptr(), std::ptr::null(), &mut ty,
                         buf.as_mut_ptr(), &mut len)
    };
    unsafe { RegCloseKey(h); }
    if rc != 0 { return None; }
    let w: Vec<u16> = buf[..(len as usize).min(buf.len())]
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let s = from_wide(&w);
    if s.is_empty() { None } else { Some(PathBuf::from(s)) }
}

type ApplyFn = unsafe extern "C" fn(
    u32, u32, *const u8, usize, *const u8, usize, *const u8, usize,
    *mut u8, usize,
) -> i32;
type RestoreFn = unsafe extern "C" fn(*mut u8, usize) -> i32;

fn with_plugin_dll<T>(dir: &Path, f: impl FnOnce(*mut c_void) -> T) -> Option<T> {
    unsafe {
        let d = wide(&dir.to_string_lossy());
        SetDllDirectoryW(d.as_ptr());
        let dll = wide(&dir.join("zenfile_plugins.dll").to_string_lossy());
        let h = LoadLibraryW(dll.as_ptr());
        let out = if h.is_null() { None } else { Some(f(h)) };
        SetDllDirectoryW(std::ptr::null());
        out
    }
}

/// Reuse ZenFile's own shell_integration implementation (backup + restore
/// aware) instead of duplicating registry verbs inside the installer.
pub fn apply_shell_takeover(dir: &Path, mask: u32, assoc_groups: u32)
    -> Result<u32, String>
{
    if mask == 0 && assoc_groups == 0 { return Ok(0); }
    let exts = crate::payload::extensions_csv(assoc_groups);
    let icon_scope: u32 = if exts.is_empty() { 0 } else { 1 };
    let exe = dir.join("ZenFile.exe").to_string_lossy().into_owned();
    let icon = dir.join("zenfile.ico").to_string_lossy().into_owned();
    with_plugin_dll(dir, |h| unsafe {
        let p = GetProcAddress(h, c"zf_shellint_apply".as_ptr().cast::<u8>());
        let Some(raw) = p else { return Err("zenfile_plugins.dll 缺少系统集成接口".into()); };
        let f: ApplyFn = std::mem::transmute(raw);
        let mut err = [0u8; 512];
        let n = f(mask, icon_scope,
                  exts.as_ptr(), exts.len(),
                  exe.as_ptr(), exe.len(),
                  icon.as_ptr(), icon.len(),
                  err.as_mut_ptr(), err.len());
        if n < 0 {
            let k = err.iter().position(|&c| c == 0).unwrap_or(err.len());
            Err(String::from_utf8_lossy(&err[..k]).into_owned())
        } else { Ok(n as u32) }
    }).unwrap_or_else(|| Err("无法加载 zenfile_plugins.dll".into()))
}

pub fn restore_shell_takeover(dir: &Path) {
    let _ = with_plugin_dll(dir, |h| unsafe {
        let p = GetProcAddress(h, c"zf_shellint_restore".as_ptr().cast::<u8>());
        if let Some(raw) = p {
            let f: RestoreFn = std::mem::transmute(raw);
            let mut err = [0u8; 512];
            let _ = f(err.as_mut_ptr(), err.len());
        }
    });
}
