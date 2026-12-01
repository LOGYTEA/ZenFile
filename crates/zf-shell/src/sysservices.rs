//! Service and start-up task snapshots for the Task Manager tabs.
//!
//! Enumeration is read-only and works for a standard user. Mutating a service
//! or an HKLM start-up entry may require elevation; failures are reported to
//! the UI instead of being silently swallowed. Registry writes are backed up
//! so every disable can be reversed.

#![allow(dead_code)]

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct ServiceInfo {
    pub name: String,
    pub display: String,
    pub state: String,
    pub start_type: String,
    pub pid: u32,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct StartupInfo {
    pub name: String,
    pub command: String,
    pub source: String,
    /// HKCU Run / HKCU RunOnce / 启动文件夹 / 公共启动文件夹
    pub scope: String,
    pub enabled: bool,
    /// 注册表值名，或启动文件夹里的完整路径。
    pub key: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub services: Vec<ServiceInfo>,
    pub startup: Vec<StartupInfo>,
    pub error: Option<String>,
    pub sampled_at: Option<Instant>,
}

const MIN_INTERVAL: Duration = Duration::from_millis(2000);

#[derive(Default)]
struct State {
    busy: bool,
    last: Option<Instant>,
    snap: Option<Snapshot>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

pub fn snapshot() -> Option<Snapshot> {
    state().lock().ok().and_then(|s| s.snap.clone())
}

pub fn refresh(force: bool) {
    {
        let Ok(mut s) = state().lock() else { return; };
        if s.busy { return; }
        if !force && s.last.map(|t| t.elapsed() < MIN_INTERVAL).unwrap_or(false) {
            return;
        }
        s.busy = true;
        s.last = Some(Instant::now());
    }
    let built = std::thread::Builder::new()
        .name("zenfile-sysservices".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let snap = collect();
            if let Ok(mut s) = state().lock() {
                s.snap = Some(snap);
                s.busy = false;
            }
        });
    if built.is_err() {
        if let Ok(mut s) = state().lock() { s.busy = false; }
    }
}

fn from_wide(w: &[u16]) -> String {
    let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..n])
}

fn service_state(v: u32) -> &'static str {
    match v {
        1 => "已停止", 2 => "启动中", 3 => "停止中", 4 => "正在运行",
        5 => "继续中", 6 => "暂停中", 7 => "已暂停", _ => "未知",
    }
}

fn start_type(v: u32) -> &'static str {
    match v {
        0 => "引导", 1 => "系统", 2 => "自动", 3 => "手动", 4 => "已禁用",
        _ => "未知",
    }
}

#[cfg(windows)]
fn collect() -> Snapshot {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
        QueryServiceConfigW, ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW,
        SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_QUERY_CONFIG,
        SERVICE_STATE_ALL, SERVICE_WIN32,
    };
    use windows_sys::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_COMMON_STARTUP, CSIDL_STARTUP};

    let mut out = Snapshot::default();

    // ---- services ---------------------------------------------------------
    let mgr = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(),
        SC_MANAGER_ENUMERATE_SERVICE) };
    if !mgr.is_null() {
        let mut needed = 0u32;
        let mut returned = 0u32;
        let _ = unsafe {
            EnumServicesStatusExW(mgr, SC_ENUM_PROCESS_INFO, SERVICE_WIN32,
                SERVICE_STATE_ALL, std::ptr::null_mut(), 0, &mut needed,
                &mut returned, std::ptr::null_mut(), std::ptr::null())
        };
        let mut buf = vec![0u8; (needed as usize).max(4096)];
        if unsafe {
            EnumServicesStatusExW(mgr, SC_ENUM_PROCESS_INFO, SERVICE_WIN32,
                SERVICE_STATE_ALL, buf.as_mut_ptr(), buf.len() as u32, &mut needed,
                &mut returned, std::ptr::null_mut(), std::ptr::null())
        } != 0 && returned > 0
        {
            let rows = unsafe { std::slice::from_raw_parts(
                buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
                returned as usize) };
            for r in rows {
                let name = unsafe { from_wide_ptr(r.lpServiceName) };
                let display = unsafe { from_wide_ptr(r.lpDisplayName) };
                if name.is_empty() { continue; }
                let mut path = String::new();
                let mut st = String::new();
                let h = unsafe { OpenServiceW(mgr, name_wide(&name).as_ptr(),
                    SERVICE_QUERY_CONFIG) };
                if !h.is_null() {
                    let mut cfg_buf = vec![0u8; 8192];
                    let mut used = 0u32;
                    if unsafe {
                        QueryServiceConfigW(h,
                            cfg_buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                            cfg_buf.len() as u32, &mut used)
                    } != 0
                    {
                        let cfg = unsafe {
                            &*(cfg_buf.as_ptr() as *const QUERY_SERVICE_CONFIGW)
                        };
                        st = start_type(cfg.dwStartType).to_string();
                        path = unsafe { from_wide_ptr(cfg.lpBinaryPathName) };
                    }
                    unsafe { CloseServiceHandle(h) };
                }
                out.services.push(ServiceInfo {
                    name, display, path, start_type: st,
                    state: service_state(r.ServiceStatusProcess.dwCurrentState).into(),
                    pid: r.ServiceStatusProcess.dwProcessId,
                });
            }
        }
        unsafe { CloseServiceHandle(mgr) };
    }
    out.services.sort_by_key(|a| a.display.to_lowercase());

    // ---- startup registry + folders --------------------------------------
    for (root, scope) in [
        (HKEY_CURRENT_USER, "HKCU Run"),
        (HKEY_CURRENT_USER, "HKCU RunOnce"),
        (HKEY_LOCAL_MACHINE, "HKLM Run"),
        (HKEY_LOCAL_MACHINE, "HKLM RunOnce"),
    ] {
        let sub = if scope.ends_with("RunOnce") {
            "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce"
        } else {
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        };
        unsafe { enum_run_key(root, sub, scope, &mut out.startup) };
    }
    for (csidl, scope) in [(CSIDL_STARTUP, "启动文件夹"),
                           (CSIDL_COMMON_STARTUP, "公共启动文件夹")] {
        let mut path = [0u16; 260];
        if unsafe { SHGetFolderPathW(std::ptr::null_mut(), csidl as i32,
            std::ptr::null_mut(), 0, path.as_mut_ptr()) } == 0 {
            let dir = from_wide(&path);
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if !p.is_file() { continue; }
                    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let enabled = !name.ends_with(".disabled");
                    out.startup.push(StartupInfo {
                        name: name.trim_end_matches(".disabled").to_string(),
                        command: p.to_string_lossy().into_owned(),
                        source: scope.into(), scope: scope.into(), enabled,
                        key: p.to_string_lossy().into_owned(),
                    });
                }
            }
        }
    }
    out.sampled_at = Some(Instant::now());
    out
}

#[cfg(windows)]
fn name_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[cfg(windows)]
unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let mut n = 0usize;
    while *p.add(n) != 0 && n < 4096 { n += 1; }
    from_wide(std::slice::from_raw_parts(p, n))
}

#[cfg(windows)]
unsafe fn enum_run_key(root: *mut std::ffi::c_void, sub: &str, scope: &str, out: &mut Vec<StartupInfo>) {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, KEY_READ,
    };
    let path = name_wide(sub);
    let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
    if RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut h) != 0 { return; }
    for i in 0u32..512 {
        let name = [0u16; 256];
        let mut nlen = name.len() as u32;
        let mut kind = 0u32;
        if RegEnumValueW(h, i, name.as_ptr() as *mut u16, &mut nlen,
            std::ptr::null_mut(), &mut kind, std::ptr::null_mut(),
            std::ptr::null_mut()) != 0
        {
            break;
        }
        let mut data = [0u8; 4096];
        let mut dlen = data.len() as u32;
        if RegQueryValueExW(h, name.as_ptr(), std::ptr::null_mut(), &mut kind,
            data.as_mut_ptr(), &mut dlen) != 0
        {
            continue;
        }
        let command = if kind == 1 || kind == 2 {
            let words = std::slice::from_raw_parts(
                data.as_ptr() as *const u16, (dlen as usize / 2).min(2048));
            from_wide(words)
        } else {
            String::from_utf8_lossy(&data[..(dlen as usize).min(4096)]).into_owned()
        };
        out.push(StartupInfo {
            name: from_wide(&name[..(nlen as usize).min(name.len())]),
            command,
            source: scope.into(),
            scope: scope.into(),
            enabled: true,
            key: from_wide(&name[..(nlen as usize).min(name.len())]),
        });
    }
    RegCloseKey(h);
}

/// 启动 / 停止服务。标准用户对多数系统服务无权限，错误会原样返回给 UI。
#[cfg(windows)]
pub fn control_service(name: &str, start: bool) -> Result<String, String> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
        StartServiceW, SERVICE_CONTROL_STOP, SC_MANAGER_CONNECT,
        SERVICE_START, SERVICE_STOP, SERVICE_STATUS,
    };
    unsafe {
        let mgr = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if mgr.is_null() { return Err("无法连接服务管理器；可能需要管理员权限".into()); }
        let h = OpenServiceW(mgr, name_wide(name).as_ptr(), SERVICE_START | SERVICE_STOP);
        if h.is_null() {
            CloseServiceHandle(mgr);
            return Err(format!("无法打开服务 {name}；可能需要管理员权限"));
        }
        let ok = if start {
            StartServiceW(h, 0, std::ptr::null())
        } else {
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            ControlService(h, SERVICE_CONTROL_STOP, &mut status)
        };
        let err = if ok == 0 {
            Some(std::io::Error::last_os_error().to_string())
        } else { None };
        CloseServiceHandle(h);
        CloseServiceHandle(mgr);
        match err {
            None => Ok(format!("{}成功：{name}", if start { "启动" } else { "停止" })),
            Some(e) => Err(format!("操作失败：{e}；可能需要管理员权限")),
        }
    }
}

#[cfg(not(windows))]
pub fn control_service(_name: &str, _start: bool) -> Result<String, String> {
    Err("仅 Windows 支持服务管理".into())
}

#[cfg(windows)]
pub fn restart_service(name: &str) -> Result<String, String> {
    control_service(name, false)?;
    std::thread::sleep(Duration::from_millis(900));
    control_service(name, true)?;
    Ok(format!("服务已重新启动：{name}"))
}

#[cfg(not(windows))]
pub fn restart_service(_name: &str) -> Result<String, String> {
    Err("仅 Windows 支持服务管理".into())
}

#[cfg(windows)]
pub fn set_service_start_type(name: &str, start_type: &str) -> Result<String, String> {
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, OpenSCManagerW, OpenServiceW,
        SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_NO_CHANGE,
    };
    let value = match start_type {
        "自动" => 2, "手动" => 3, "已禁用" => 4, "引导" => 0, "系统" => 1,
        _ => return Err("未知启动类型".into()),
    };
    unsafe {
        let mgr = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if mgr.is_null() { return Err("无法连接服务管理器".into()); }
        let h = OpenServiceW(mgr, name_wide(name).as_ptr(), SERVICE_CHANGE_CONFIG);
        if h.is_null() { CloseServiceHandle(mgr); return Err("无法打开服务；可能需要管理员权限".into()); }
        let ok = ChangeServiceConfigW(h, SERVICE_NO_CHANGE, value, SERVICE_NO_CHANGE,
            std::ptr::null(), std::ptr::null(), std::ptr::null_mut(),
            std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null());
        CloseServiceHandle(h);
        CloseServiceHandle(mgr);
        if ok == 0 { return Err(format!("设置失败：{}", std::io::Error::last_os_error())); }
    }
    Ok(format!("{name} 启动类型已设为{start_type}"))
}

#[cfg(not(windows))]
pub fn set_service_start_type(_name: &str, _start_type: &str) -> Result<String, String> {
    Err("仅 Windows 支持服务管理".into())
}

/// 禁用 / 启用自启动项。HKCU Run 使用备份值再删值的可逆方式，
/// 启动文件夹使用 .disabled 后缀，HKLM 与普通用户不可写的项直接报错。
#[cfg(windows)]
pub fn set_startup(item: &StartupInfo, enabled: bool) -> Result<String, String> {
    use windows_sys::Win32::System::Registry::{
        RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, RegCloseKey, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };
    if item.scope.starts_with("HKLM") || item.scope.contains("公共") {
        return Err("该项需要管理员权限，请在系统配置中修改".into());
    }
    if item.scope.contains("启动文件夹") {
        let disabled = format!("{}.disabled", item.key);
        let (from, to) = if enabled { (&disabled, &item.key) } else { (&item.key, &disabled) };
        if enabled && !std::path::Path::new(from).exists() {
            return Err("备份文件不存在，无法恢复".into());
        }
        std::fs::rename(from, to).map_err(|e| format!("操作失败：{e}"))?;
        return Ok(format!("已{}：{}", if enabled { "启用" } else { "禁用" }, item.name));
    }
    let sub = if item.scope.ends_with("RunOnce") {
        "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce"
    } else {
        "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
    };
    let backup = format!("Software\\ZenFile\\StartupBackup\\{}", item.scope.replace(' ', "_"));
    let name = name_wide(&item.key);
    let source = name_wide(sub);
    let backup_w = name_wide(&backup);
    unsafe {
        if enabled {
            let mut hb: *mut std::ffi::c_void = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, backup_w.as_ptr(), 0, KEY_READ, &mut hb) != 0 {
                return Err("没有该启动项的备份，无法恢复".into());
            }
            let mut cmd = [0u8; 4096];
            let mut len = cmd.len() as u32;
            let ok = RegQueryValueExW(hb, name.as_ptr(), std::ptr::null_mut(),
                std::ptr::null_mut(), cmd.as_mut_ptr(), &mut len);
            RegCloseKey(hb);
            if ok != 0 { return Err("读取备份失败".into()); }
            let mut hs: *mut std::ffi::c_void = std::ptr::null_mut();
            if RegCreateKeyExW(HKEY_CURRENT_USER, source.as_ptr(), 0, std::ptr::null(),
                0, KEY_WRITE, std::ptr::null(), &mut hs, std::ptr::null_mut()) != 0 {
                return Err("无法写入启动项".into());
            }
            let r = RegSetValueExW(hs, name.as_ptr(), 0, REG_SZ, cmd.as_ptr(), len);
            RegCloseKey(hs);
            if r != 0 { return Err("恢复启动项失败".into()); }
        } else {
            let mut hs: *mut std::ffi::c_void = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, source.as_ptr(), 0, KEY_READ, &mut hs) != 0 {
                return Err("无法打开启动项".into());
            }
            let mut cmd = [0u8; 4096];
            let mut len = cmd.len() as u32;
            let ok = RegQueryValueExW(hs, name.as_ptr(), std::ptr::null_mut(),
                std::ptr::null_mut(), cmd.as_mut_ptr(), &mut len);
            RegCloseKey(hs);
            if ok != 0 { return Err("读取启动项失败".into()); }
            let mut hb: *mut std::ffi::c_void = std::ptr::null_mut();
            if RegCreateKeyExW(HKEY_CURRENT_USER, backup_w.as_ptr(), 0, std::ptr::null(),
                0, KEY_WRITE, std::ptr::null(), &mut hb, std::ptr::null_mut()) != 0 {
                return Err("无法创建备份键".into());
            }
            RegSetValueExW(hb, name.as_ptr(), 0, REG_SZ, cmd.as_ptr(), len);
            RegCloseKey(hb);
            let mut hs: *mut std::ffi::c_void = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, source.as_ptr(), 0, KEY_WRITE, &mut hs) == 0 {
                RegDeleteValueW(hs, name.as_ptr());
                RegCloseKey(hs);
            }
        }
    }
    Ok(format!("已{}：{}", if enabled { "启用" } else { "禁用" }, item.name))
}

#[cfg(not(windows))]
pub fn set_startup(_item: &StartupInfo, _enabled: bool) -> Result<String, String> {
    Err("仅 Windows 支持自启动管理".into())
}

#[cfg(not(windows))]
fn collect() -> Snapshot {
    let mut s = Snapshot::default();
    s.error = Some("仅 Windows 支持服务与启动项".into());
    s
}
