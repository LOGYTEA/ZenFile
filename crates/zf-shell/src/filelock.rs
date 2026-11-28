//! Windows file-lock ("占用") detection and release.
//!
//! Detection uses the Restart Manager (`rstrtmgr.dll`), which is the same API
//! Explorer uses for "this file is open in another program". A cheap,
//! non-invasive `CreateFileW` probe handles the common "not locked" case
//! without paying for an RM session on every hover.
//!
//! Release is deliberately conservative: protected system processes are never
//! killed, `explorer.exe` is terminated AND relaunched, and every remaining
//! holder is only terminated when no critical process is involved.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    /// Protected / critical system process: must never be terminated.
    pub critical: bool,
    /// Restart Manager says the application can be restarted.
    pub restartable: bool,
    /// A single "终止" action is allowed: either an ordinary process, or a
    /// shell component Windows respawns automatically. Hard-protected
    /// processes (csrss/lsass/...) are false and their button is disabled.
    pub safe_to_end: bool,
}

/// Processes that keep Windows itself alive. Terminating any of these can
/// bugcheck the machine or kill the shell irreversibly.
const PROTECTED: &[&str] = &[
    "system", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe",
    "services.exe", "lsass.exe", "lsm.exe", "svchost.exe", "fontdrvhost.exe",
    "dwm.exe", "sihost.exe", "ctfmon.exe", "audiodg.exe", "ntoskrnl.exe",
    "registry", "memory compression", "secure system",
];

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION,
        ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GENERIC_READ,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::RestartManager::{
        RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO,
    };
    use windows_sys::Win32::System::Threading::{
        IsProcessCritical, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    pub(super) fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_owned()
    }

    /// Full exe path of a PID, or an empty string when the process cannot be
    /// opened (already exited, protected, or running as another user).
    fn exe_path(pid: u32) -> String {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() { return String::new(); }
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            if ok == 0 { return String::new(); }
            from_wide(&buf[..(len as usize).min(buf.len())])
        }
    }

    fn exe_name(pid: u32) -> String {
        let p = exe_path(pid);
        if p.is_empty() { return String::new(); }
        Path::new(&p).file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn is_critical(pid: u32, exe: &str, app_type: i32) -> bool {
        if pid == 0 || pid == 4 { return true; }
        let low = exe.to_ascii_lowercase();
        if PROTECTED.iter().any(|p| low == *p) { return true; }
        // RmCritical is the Restart Manager's own classification.
        const RM_CRITICAL: i32 = 1000;
        if app_type == RM_CRITICAL { return true; }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() { return false; }
            let mut flag = 0i32;
            let ok = IsProcessCritical(h, &mut flag);
            CloseHandle(h);
            ok != 0 && flag != 0
        }
    }

    /// Cheap probe for rename feasibility. Requesting DELETE access is the
    /// important part: a process holding a handle without FILE_SHARE_DELETE
    /// blocks a rename even though a plain read handle still opens fine, so
    /// probing with GENERIC_READ alone produced false "not locked" results.
    const DELETE_ACCESS: u32 = 0x0001_0000;

    fn open_shared(path: &Path) -> bool {
        let w = wide(path.as_os_str());
        unsafe {
            let h = CreateFileW(
                w.as_ptr(), GENERIC_READ | DELETE_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut(),
            );
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                let e = GetLastError();
                return !(e == ERROR_SHARING_VIOLATION
                    || e == ERROR_LOCK_VIOLATION
                    || e == ERROR_ACCESS_DENIED);
            }
            CloseHandle(h);
            true
        }
    }

    pub(super) fn rm_holders(path: &Path) -> Vec<Holder> {
        if !path.exists() { return Vec::new(); }
        let w = wide(path.as_os_str());
        let me = std::process::id();
        unsafe {
            let mut session = 0u32;
            let mut key = vec![0u16; CCH_RM_SESSION_KEY as usize + 1];
            if RmStartSession(&mut session, 0, key.as_mut_ptr()) != ERROR_SUCCESS {
                return Vec::new();
            }
            let out = (|| -> Vec<Holder> {
                let filename = w.as_ptr();
                if RmRegisterResources(session, 1, &filename, 0,
                                       std::ptr::null(), 0, std::ptr::null()) != ERROR_SUCCESS {
                    return Vec::new();
                }
                let mut needed = 0u32;
                let mut have = 0u32;
                let mut reasons = 0u32;
                let first = RmGetList(session, &mut needed, &mut have,
                                      std::ptr::null_mut(), &mut reasons);
                if first != ERROR_SUCCESS && first != ERROR_MORE_DATA { return Vec::new(); }
                if needed == 0 { return Vec::new(); }
                // Bound the allocation: RM never needs millions of entries.
                let cap = (needed as usize).min(4096);
                let mut infos: Vec<RM_PROCESS_INFO> =
                    (0..cap).map(|_| std::mem::zeroed::<RM_PROCESS_INFO>()).collect();
                have = cap as u32;
                if RmGetList(session, &mut needed, &mut have,
                             infos.as_mut_ptr(), &mut reasons) != ERROR_SUCCESS {
                    return Vec::new();
                }
                let count = (have as usize).min(infos.len());
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::new();
                for info in infos.iter().take(count) {
                    let pid = info.Process.dwProcessId;
                    if pid == 0 || pid == me || !seen.insert(pid) { continue; }
                    let exe = exe_name(pid);
                    let friendly = from_wide(&info.strAppName);
                    let name = if friendly.is_empty() {
                        if exe.is_empty() { format!("PID {pid}") } else { exe.clone() }
                    } else { friendly };
                    let critical = is_critical(pid, &exe, info.ApplicationType);
                    out.push(Holder {
                        pid, name, critical,
                        restartable: info.bRestartable != 0,
                        safe_to_end: !critical || restartable_system(pid),
                    });
                }
                out
            })();
            RmEndSession(session);
            out
        }
    }

    /// ONE Restart Manager session that returns both the boolean and the
    /// holder list. The UI needs both (menu gating + process table), and a
    /// separate `is_locked` + `holders` pair used to pay for the session
    /// twice on every right-click.
    pub(super) fn probe(path: &Path) -> (bool, Vec<Holder>) {
        if !path.exists() { return (false, Vec::new()); }
        if path.is_dir() {
            let hs = rm_holders(path);
            return (!hs.is_empty(), hs);
        }
        if open_shared(path) { return (false, Vec::new()); }
        let hs = rm_holders(path);
        (!hs.is_empty(), hs)
    }

    pub(super) fn locked(path: &Path) -> bool { probe(path).0 }

    fn terminate(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if h.is_null() { return false; }
            let ok = TerminateProcess(h, 1);
            CloseHandle(h);
            ok != 0
        }
    }

    /// Terminate ONE occupying process from the Properties dialog. Hard-
    /// protected processes are refused, and killing explorer.exe relaunches
    /// the shell so the desktop does not stay blank.
    pub(super) fn terminate_one(pid: u32) -> Result<String, String> {
        if pid == 0 || pid == 4 || pid == std::process::id() {
            return Err("系统进程或 ZenFile 自身不能被终止".into());
        }
        let exe = exe_name(pid);
        let name = if exe.is_empty() { format!("PID {pid}") } else { exe.clone() };
        let critical = is_critical(pid, &exe, 0);
        if critical && !restartable_system(pid) {
            return Err(format!("{name} (PID {pid}) 是系统关键进程，终止会导致系统不稳定，已阻止"));
        }
        let is_explorer = exe.eq_ignore_ascii_case("explorer.exe");
        if !terminate(pid) {
            return Err(format!("无法终止 {name} (PID {pid})：权限不足或进程已退出"));
        }
        if is_explorer { relaunch_explorer(); }
        std::thread::sleep(std::time::Duration::from_millis(120));
        Ok(format!("已终止 {name} (PID {pid}){}",
                   if is_explorer { "，资源管理器已重启" } else { "" }))
    }

    /// Shell components Windows respawns automatically when they exit. For
    /// these a "restart" (terminate, let the OS bring it back) is safe; for
    /// truly protected processes (csrss / lsass / smss / ...) it is not.
    const AUTO_RESTART: &[&str] = &[
        "explorer.exe", "dwm.exe", "sihost.exe", "ctfmon.exe",
        "fontdrvhost.exe", "audiodg.exe", "shellexperiencehost.exe",
        "startmenuexperiencehost.exe", "searchapp.exe", "runtimebroker.exe",
    ];

    fn restartable_system(pid: u32) -> bool {
        let low = exe_name(pid).to_ascii_lowercase();
        AUTO_RESTART.iter().any(|n| low == *n)
    }

    fn relaunch_explorer() {
        let windir = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
        let _ = std::process::Command::new(windir.join("explorer.exe")).spawn();
    }

    pub(super) fn release(path: &Path) -> Result<String, String> {
        let hs = rm_holders(path);
        if hs.is_empty() {
            return Ok("未检测到占用进程，可直接重试".into());
        }
        // All-or-nothing: if a HARD-protected process is among the holders we
        // touch nothing. Restartable shell components are terminated and
        // respawned by Windows (explorer.exe is relaunched explicitly).
        if let Some(c) = hs.iter().find(|h| h.critical && !restartable_system(h.pid)) {
            return Err(format!(
                "无法安全解除：系统关键进程 {} (PID {}) 正在占用。该进程不支持重启，强行结束会导致系统不稳定，建议重启计算机后重试。",
                c.name, c.pid));
        }
        let mut done = Vec::new();
        let mut restarted = false;
        for h in &hs {
            let exe = exe_name(h.pid);
            let is_explorer = exe.eq_ignore_ascii_case("explorer.exe")
                || h.name.eq_ignore_ascii_case("explorer.exe");
            let system_restart = h.critical && restartable_system(h.pid);
            if is_explorer || system_restart {
                if terminate(h.pid) {
                    if is_explorer { relaunch_explorer(); }
                    restarted = true;
                    done.push(format!("{} (PID {})，已重启", h.name, h.pid));
                }
            } else if terminate(h.pid) {
                done.push(format!("{} (PID {})", h.name, h.pid));
            }
        }
        // Give the kernel a moment to tear down the handles before re-checking.
        std::thread::sleep(std::time::Duration::from_millis(160));
        let still = !rm_holders(path).is_empty();
        let mut msg = if done.is_empty() {
            "未能结束任何占用进程（可能权限不足）".to_string()
        } else {
            format!("已处理 {} 个占用进程：{}", done.len(), done.join("、"))
        };
        if restarted { msg.push_str("；相关系统组件已重启"); }
        if still { msg.push_str("；文件似乎仍被占用，请稍后重试"); }
        Ok(msg)
    }
}

pub fn is_locked(path: &Path) -> bool {
    #[cfg(windows)] { win::locked(path) }
    #[cfg(not(windows))] { let _ = path; false }
}

pub fn holders(path: &Path) -> Vec<Holder> {
    #[cfg(windows)] { win::rm_holders(path) }
    #[cfg(not(windows))] { let _ = path; Vec::new() }
}

pub fn describe(path: &Path) -> String {
    let hs = holders(path);
    if hs.is_empty() { return "未检测到占用进程".into(); }
    let list = hs.iter().take(4)
        .map(|h| format!("{}{} (PID {})", h.name,
                         if h.critical { " [系统关键]" } else { "" }, h.pid))
        .collect::<Vec<_>>().join("、");
    let more = if hs.len() > 4 { format!(" 等 {} 个进程", hs.len()) } else { String::new() };
    format!("被 {list}{more} 占用")
}

pub fn unlock(path: &Path) -> Result<String, String> {
    #[cfg(windows)] { win::release(path) }
    #[cfg(not(windows))] { let _ = path; Err("仅 Windows 支持解除占用".into()) }
}

/// One-shot lock probe for a context menu or a properties refresh.
pub fn probe(path: &Path) -> (bool, Vec<Holder>) {
    #[cfg(windows)] { win::probe(path) }
    #[cfg(not(windows))] { let _ = path; (false, Vec::new()) }
}

/// Terminate a single holder from the Properties "终止" button.
pub fn terminate_holder(pid: u32) -> Result<String, String> {
    #[cfg(windows)] { win::terminate_one(pid) }
    #[cfg(not(windows))] { let _ = pid; Err("仅 Windows 支持终止占用进程".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_path_is_never_locked() {
        let p = std::env::temp_dir().join("zf_no_such_lock_target_9f3a.bin");
        let _ = std::fs::remove_file(&p);
        assert!(!is_locked(&p));
        assert!(holders(&p).is_empty());
        assert_eq!(describe(&p), "未检测到占用进程");
    }

    #[test]
    fn plain_temp_file_has_no_holders() {
        let p = std::env::temp_dir().join(format!("zf_lock_probe_{}.txt", std::process::id()));
        std::fs::write(&p, b"probe").expect("write probe");
        assert!(!is_locked(&p));
        assert!(holders(&p).is_empty());
        let (locked, hs) = probe(&p);
        assert!(!locked && hs.is_empty());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn terminating_system_pids_is_always_refused() {
        assert!(terminate_holder(0).is_err());
        assert!(terminate_holder(4).is_err());
        assert!(terminate_holder(std::process::id()).is_err());
    }
}
