//! Process snapshot for the Task Manager page.
//!
//! One bounded background worker samples Toolhelp32 plus per-process counters
//! about once per second; the UI only reads the published snapshot, so neither
//! enumeration nor `OpenProcess` calls ever block a frame. CPU usage comes from
//! two `GetProcessTimes` samples normalised against system busy time and the
//! logical processor count (a single core fully busy reads as 100%).

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub path: String,
    pub user: String,
    pub threads: u32,
    /// Percent of one logical core, 0..=100*logical_cores.
    pub cpu: f32,
    /// Working set in bytes.
    pub mem: u64,
    /// Private commit in bytes.
    pub private_bytes: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    /// Bytes per second, derived from two IO counter samples. Cumulative
    /// `read_bytes`/`write_bytes` are kept for sorting; this is what the UI shows.
    pub io_rate: u64,
    pub priority: String,
    pub efficiency: bool,
    pub handles: u32,
    pub critical: bool,
    pub safe_to_end: bool,
    /// Real application icon, resolved once per executable path on the worker.
    pub icon: Option<Arc<(Vec<u8>, u32, u32)>>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub procs: Vec<ProcInfo>,
    pub total_cpu: f32,
    pub used_ram: u64,
    pub total_ram: u64,
    /// Ring buffers, oldest first, one sample per refresh.
    pub cpu_hist: Vec<f32>,
    pub mem_hist: Vec<f32>,
    pub error: Option<String>,
    pub sampled_at: Option<Instant>,
}

const HIST: usize = 64;
const MIN_INTERVAL: Duration = Duration::from_millis(800);

/// Processes that keep Windows alive. Mirrors `filelock::PROTECTED` so the
/// Task Manager applies the same safety policy as the "unlock file" action.
const PROTECTED: &[&str] = &[
    "system", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe",
    "services.exe", "lsass.exe", "lsm.exe", "svchost.exe", "fontdrvhost.exe",
    "dwm.exe", "sihost.exe", "ctfmon.exe", "audiodg.exe", "ntoskrnl.exe",
    "registry", "memory compression", "secure system",
];
const AUTO_RESTART: &[&str] = &[
    "explorer.exe", "dwm.exe", "sihost.exe", "ctfmon.exe",
    "fontdrvhost.exe", "audiodg.exe", "shellexperiencehost.exe",
    "startmenuexperiencehost.exe", "searchapp.exe", "runtimebroker.exe",
];

#[derive(Default)]
struct State {
    gen: u64,
    snap: Option<Snapshot>,
    prev_proc: HashMap<u32, (u64, u64)>,
    /// Cumulative (read, write) bytes from the previous sample, for IO rate.
    prev_io: HashMap<u32, (u64, u64)>,
    /// Wall-clock instant of the previous IO sample.
    prev_io_at: Option<Instant>,
    /// idle, kernel, user FILETIME ticks.
    prev_sys: (u64, u64, u64),
    users: HashMap<u32, String>,
    busy: bool,
    last: Option<Instant>,
}

struct Collected {
    procs: Vec<ProcInfo>,
    prev_proc: HashMap<u32, (u64, u64)>,
    prev_io: HashMap<u32, (u64, u64)>,
    sys: (u64, u64, u64),
    total_cpu: f32,
    used_ram: u64,
    total_ram: u64,
    users: HashMap<u32, String>,
    error: Option<String>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

/// Shell icons are expensive (each miss loads a private DLL). Cache by full
/// executable path so the once-per-second process sample never re-resolves the
/// same icon. Kept here, next to the worker that produces the snapshots.
type IconCache = HashMap<String, Option<Arc<(Vec<u8>, u32, u32)>>>;
static ICONS: OnceLock<Mutex<IconCache>> = OnceLock::new();

/// `zf_media_file_icon` goes through Shell. Two threads calling Shell without
/// COM initialised deadlocked the whole process, so every sampling thread
/// that resolves icons owns an STA for its lifetime.
#[cfg(windows)]
struct ComGuard(bool);

#[cfg(windows)]
impl ComGuard {
    fn new() -> Self {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED as u32) };
        Self(hr == 0 || hr == 1)
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows_sys::Win32::System::Com::CoUninitialize(); }
        }
    }
}

fn cached_icon(path: &str) -> Option<Arc<(Vec<u8>, u32, u32)>> {
    let cache = ICONS.get_or_init(|| Mutex::new(HashMap::new()));
    cache.lock().ok()?.get(path).cloned().flatten()
}

fn proc_icon(path: &str) -> Option<Arc<(Vec<u8>, u32, u32)>> {
    if let Some(hit) = cached_icon(path) { return Some(hit); }
    let got = crate::loader::file_icon(Path::new(path), 20).map(Arc::new);
    let cache = ICONS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut g) = cache.lock() {
        g.insert(path.to_owned(), got.clone());
    }
    got
}

pub fn generation() -> u64 {
    state().lock().map(|s| s.gen).unwrap_or(0)
}

pub fn snapshot() -> Option<Snapshot> {
    state().lock().ok().and_then(|s| s.snap.clone())
}

/// 只读整机 CPU 占比。`snapshot()` 会把整张进程表（几百条、每条数个
/// `String`）连同图标 `Arc` 一起克隆，文件操作窗每帧都要这个数，用
/// `snapshot()` 就是每秒 60 次整表克隆——那才是操作期间卡顿的主因。
pub fn total_cpu() -> f32 {
    state().lock().ok()
        .and_then(|s| s.snap.as_ref().map(|x| x.total_cpu))
        .unwrap_or(0.0)
}

/// Schedule one sample. `force` bypasses the short duplicate-request guard;
/// the worker itself is always single-flight.
pub fn refresh(force: bool) {
    let (prev_proc, prev_io, prev_io_at, prev_sys, users, last) = {
        let Ok(mut s) = state().lock() else { return; };
        if s.busy { return; }
        if !force
            && s.last.map(|t| t.elapsed() < MIN_INTERVAL).unwrap_or(false)
        {
            return;
        }
        s.busy = true;
        s.last = Some(Instant::now());
        (s.prev_proc.clone(), s.prev_io.clone(), s.prev_io_at,
         s.prev_sys, s.users.clone(), s.snap.clone())
    };
    let _ = last;
    let built = std::thread::Builder::new()
        .name("zenfile-procs".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            #[cfg(windows)]
            let _com = ComGuard::new();
            let c = collect(&prev_proc, &prev_io, prev_io_at, prev_sys, users);
            if let Ok(mut s) = state().lock() {
                let mut snap = Snapshot {
                    procs: c.procs,
                    total_cpu: c.total_cpu,
                    used_ram: c.used_ram,
                    total_ram: c.total_ram,
                    error: c.error,
                    sampled_at: Some(Instant::now()),
                    ..Default::default()
                };
                if let Some(old) = s.snap.take() {
                    snap.cpu_hist = old.cpu_hist;
                    snap.mem_hist = old.mem_hist;
                }
                push_hist(&mut snap.cpu_hist, c.total_cpu);
                let mem_pct = if snap.total_ram > 0 {
                    snap.used_ram as f32 / snap.total_ram as f32 * 100.0
                } else {
                    0.0
                };
                push_hist(&mut snap.mem_hist, mem_pct);
                s.prev_proc = c.prev_proc;
                s.prev_io = c.prev_io;
                s.prev_io_at = Some(Instant::now());
                s.prev_sys = c.sys;
                s.users = c.users;
                s.snap = Some(snap);
                s.gen = s.gen.wrapping_add(1);
                s.busy = false;
            }
        });
    if built.is_err() {
        if let Ok(mut s) = state().lock() { s.busy = false; }
    }
}

fn push_hist(h: &mut Vec<f32>, v: f32) {
    if h.len() >= HIST { h.remove(0); }
    h.push(v);
}

/// Bytes-per-second from two cumulative IO counter samples. `None` means there
/// is no prior baseline (first sample), which reads as 0 rather than showing
/// the process-lifetime total as if it were a rate. Pure for unit testing.
fn io_rate_between(cur: (u64, u64), prev: Option<(u64, u64)>, secs: f64) -> u64 {
    let Some((pr, pw)) = prev else { return 0; };
    if secs <= 0.0 { return 0; }
    let delta = cur.0.saturating_sub(pr).saturating_add(cur.1.saturating_sub(pw));
    (delta as f64 / secs).round().min(u64::MAX as f64) as u64
}

fn from_wide(w: &[u16]) -> String {
    let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..n])
}

fn safety(pid: u32, name: &str) -> (bool, bool) {
    let me = std::process::id();
    if pid == 0 || pid == 4 || pid == me {
        return (true, false);
    }
    let low = name.to_ascii_lowercase();
    let critical = PROTECTED.iter().any(|p| low == *p);
    let restartable = AUTO_RESTART.iter().any(|p| low == *p);
    (critical, !critical || restartable)
}

/// Ask the file-lock module to end a process. It owns the protected-process
/// policy and the explorer.exe relaunch behaviour; the Task Manager page must
/// not duplicate that logic.
pub fn end_process(pid: u32) -> Result<String, String> {
    crate::filelock::terminate_holder(pid)
}

fn priority_name(v: u32) -> String {
    match v {
        0x0040 => "低".into(),
        0x4000 => "低于正常".into(),
        0x0020 => "正常".into(),
        0x8000 => "高于正常".into(),
        0x0080 => "高".into(),
        0x0100 => "实时".into(),
        _ => "未知".into(),
    }
}

fn priority_value(name: &str) -> Option<u32> {
    match name {
        "低" => Some(0x0040),
        "低于正常" => Some(0x4000),
        "正常" => Some(0x0020),
        "高于正常" => Some(0x8000),
        "高" => Some(0x0080),
        "实时" => Some(0x0100),
        _ => None,
    }
}

#[cfg(windows)]
pub fn set_priority(pid: u32, name: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{OpenProcess, SetPriorityClass, PROCESS_SET_INFORMATION};
    if pid == std::process::id() { return Err("不能修改 ZenFile 自己的优先级".into()); }
    let Some(value) = priority_value(name) else { return Err("未知优先级".into()); };
    let h: HANDLE = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    if h.is_null() { return Err("无法打开进程；可能需要管理员权限".into()); }
    let ok = unsafe { SetPriorityClass(h, value) };
    unsafe { CloseHandle(h) };
    if ok == 0 { return Err(format!("设置失败：{}", std::io::Error::last_os_error())); }
    Ok(format!("PID {pid} 优先级已设为{name}"))
}

#[cfg(not(windows))]
pub fn set_priority(_pid: u32, _name: &str) -> Result<String, String> {
    Err("仅 Windows 支持进程优先级".into())
}

#[cfg(windows)]
pub fn set_efficiency(pid: u32, enabled: bool) -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, SetProcessInformation, ProcessPowerThrottling,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        PROCESS_SET_INFORMATION,
    };
    if pid == std::process::id() { return Err("不能修改 ZenFile 自己的效率模式".into()); }
    let h: HANDLE = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    if h.is_null() { return Err("无法打开进程；可能需要管理员权限".into()); }
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: 1,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    let ok = unsafe {
        SetProcessInformation(h, ProcessPowerThrottling, &mut state as *mut _ as *mut _,
                              std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32)
    };
    unsafe { CloseHandle(h) };
    if ok == 0 { return Err(format!("设置失败：{}", std::io::Error::last_os_error())); }
    Ok(format!("PID {pid} 效率模式已{}", if enabled { "开启" } else { "关闭" }))
}

#[cfg(not(windows))]
pub fn set_efficiency(_pid: u32, _enabled: bool) -> Result<String, String> {
    Err("仅 Windows 支持效率模式".into())
}

#[cfg(windows)]
pub fn set_suspended(pid: u32, suspended: bool) -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    if pid == std::process::id() { return Err("不能暂停 ZenFile 自己".into()); }
    let h: HANDLE = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
    if h.is_null() { return Err("无法打开进程；可能需要管理员权限".into()); }
    let proc_name = if suspended { c"NtSuspendProcess".as_ptr().cast::<u8>() } else { c"NtResumeProcess".as_ptr().cast::<u8>() };
    let ntdll_name: Vec<u16> = "ntdll.dll".encode_utf16().chain(Some(0)).collect();
    let ntdll = unsafe { GetModuleHandleW(ntdll_name.as_ptr()) };
    let proc = if ntdll.is_null() { None } else {
        unsafe { GetProcAddress(ntdll, proc_name) }
    };
    let status = if let Some(proc) = proc {
        type Fn = unsafe extern "system" fn(HANDLE) -> i32;
        let f: Fn = unsafe { std::mem::transmute(proc) };
        unsafe { f(h) }
    } else { -1 };
    unsafe { CloseHandle(h) };
    if status != 0 { return Err(format!("操作失败：NTSTATUS 0x{status:08X}")); }
    Ok(format!("PID {pid} 已{}", if suspended { "暂停" } else { "恢复" }))
}

#[cfg(not(windows))]
pub fn set_suspended(_pid: u32, _suspended: bool) -> Result<String, String> {
    Err("仅 Windows 支持暂停进程".into())
}

#[cfg(windows)]
fn collect(
    prev_proc: &HashMap<u32, (u64, u64)>,
    prev_io: &HashMap<u32, (u64, u64)>,
    prev_io_at: Option<Instant>,
    prev_sys: (u64, u64, u64),
    mut users: HashMap<u32, String>,
) -> Collected {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIoCounters, GetProcessTimes, GetSystemTimes, OpenProcess,
        QueryFullProcessImageNameW, IO_COUNTERS, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let ticks = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;

    // Real elapsed seconds between IO samples; guards against a zero/short gap.
    let io_secs = prev_io_at.map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0).max(0.05);
    let mut out = Collected {
        procs: Vec::new(),
        prev_proc: HashMap::new(),
        prev_io: HashMap::new(),
        sys: prev_sys,
        total_cpu: 0.0,
        used_ram: 0,
        total_ram: 0,
        users: users.clone(),
        error: None,
    };
    // Shell icon extraction is slow; resolve at most 32 new paths per sample.
    // Cached paths are free and every later sample fills the rest.
    let mut icon_budget = 32usize;

    let (mut idle, mut kern, mut usr): (FILETIME, FILETIME, FILETIME) = unsafe {
        (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed())
    };
    let sys_delta = if unsafe { GetSystemTimes(&mut idle, &mut kern, &mut usr) } != 0 {
        let (i, k, u) = (ticks(&idle), ticks(&kern), ticks(&usr));
        out.sys = (i, k, u);
        let d = (k + u).saturating_sub(prev_sys.1 + prev_sys.2);
        let idle_d = i.saturating_sub(prev_sys.0);
        (d, d.saturating_sub(idle_d))
    } else {
        (0, 0)
    };
    let cores = std::thread::available_parallelism().map(|n| n.get() as f32).unwrap_or(1.0).max(1.0);
    if sys_delta.0 > 0 {
        out.total_cpu = (sys_delta.1 as f32 / sys_delta.0 as f32 * 100.0).min(100.0);
    }

    let mut memst: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    memst.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut memst) } != 0 {
        out.total_ram = memst.ullTotalPhys as u64;
        out.used_ram = (memst.ullTotalPhys - memst.ullAvailPhys) as u64;
    }

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        out.error = Some("无法创建进程快照".into());
        return out;
    }
    let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut pe) };
    while ok != 0 {
        let pid = pe.th32ProcessID;
        let name = from_wide(&pe.szExeFile);
        let mut cur = (0u64, 0u64);
        let mut path = String::new();
        let mut mem = 0u64;
        let mut private = 0u64;
        let mut read = 0u64;
        let mut written = 0u64;
        let mut priority = String::from("未知");
        let mut efficiency = false;
        let mut handles = 0u32;
        let h: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !h.is_null() {
            let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) = unsafe {
                (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed())
            };
            if unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0 {
                cur = (ticks(&k), ticks(&u));
            }
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if unsafe {
                GetProcessMemoryInfo(
                    h,
                    &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX
                        as *mut windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS,
                    pmc.cb,
                )
            } != 0
            {
                mem = pmc.WorkingSetSize as u64;
                private = pmc.PrivateUsage as u64;
            }
            let mut io: IO_COUNTERS = unsafe { std::mem::zeroed() };
            if unsafe { GetProcessIoCounters(h, &mut io) } != 0 {
                read = io.ReadTransferCount;
                written = io.WriteTransferCount;
            }
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0 {
                path = from_wide(&buf[..(len as usize).min(buf.len())]);
            }
            if let std::collections::hash_map::Entry::Vacant(e) = users.entry(pid) {
                if let Some(u) = user_name(h) { e.insert(u); }
            }
            unsafe {
                use windows_sys::Win32::System::Threading::GetProcessHandleCount;
                GetProcessHandleCount(h, &mut handles);
            }
            unsafe {
                use windows_sys::Win32::System::Threading::{
                    GetPriorityClass, GetProcessInformation, ProcessPowerThrottling,
                    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
                };
                priority = priority_name(GetPriorityClass(h));
                let mut power = PROCESS_POWER_THROTTLING_STATE {
                    Version: 1,
                    ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                    StateMask: 0,
                };
                efficiency = GetProcessInformation(
                    h, ProcessPowerThrottling, &mut power as *mut _ as *mut _,
                    std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                ) != 0 && power.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0;
            }
            unsafe { CloseHandle(h) };
        }
        let total = cur.0 + cur.1;
        let delta = total.saturating_sub(prev_proc.get(&pid).copied().map(|(k, u)| k + u).unwrap_or(total));
        let cpu = if sys_delta.0 > 0 {
            (delta as f32 / sys_delta.0 as f32 * 100.0 * cores).min(100.0 * cores)
        } else {
            0.0
        };
        // IO counters are cumulative; convert the delta since the previous
        // sample into a real bytes-per-second rate. First sample has no
        // baseline, so it reads 0 rather than a misleading total.
        let io_rate = io_rate_between(
            (read, written), prev_io.get(&pid).copied(), io_secs);
        let (critical, safe) = safety(pid, &name);
        let icon = if path.is_empty() {
            None
        } else if let Some(hit) = cached_icon(&path) {
            Some(hit)
        } else if icon_budget > 0 {
            icon_budget -= 1;
            proc_icon(&path)
        } else {
            None
        };
        out.procs.push(ProcInfo {
            pid,
            ppid: pe.th32ParentProcessID,
            name,
            path,
            user: users.get(&pid).cloned().unwrap_or_default(),
            threads: pe.cntThreads as u32,
            cpu,
            mem,
            private_bytes: private,
            read_bytes: read,
            write_bytes: written,
            io_rate,
            priority,
            efficiency,
            handles,
            critical,
            safe_to_end: safe,
            icon,
        });
        out.prev_proc.insert(pid, cur);
        out.prev_io.insert(pid, (read, written));
        ok = unsafe { Process32NextW(snap, &mut pe) };
    }
    unsafe { CloseHandle(snap) };
    out
}

#[cfg(windows)]
fn user_name(h: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;

    unsafe {
        let mut tok: *mut c_void = std::ptr::null_mut();
        if OpenProcessToken(h, TOKEN_QUERY, &mut tok) == 0 { return None; }
        let mut buf = vec![0u8; 512];
        let mut needed = 0u32;
        let mut ok = GetTokenInformation(
            tok,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut needed,
        );
        if ok == 0 && needed > buf.len() as u32 {
            buf.resize(needed as usize, 0);
            ok = GetTokenInformation(
                tok,
                TokenUser,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut needed,
            );
        }
        CloseHandle(tok);
        if ok == 0 { return None; }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut nlen = 0u32;
        let mut dlen = 0u32;
        let mut use_: SID_NAME_USE = std::mem::zeroed();
        LookupAccountSidW(
            std::ptr::null(),
            tu.User.Sid,
            std::ptr::null_mut(),
            &mut nlen,
            std::ptr::null_mut(),
            &mut dlen,
            &mut use_,
        );
        if nlen == 0 { return None; }
        let mut name = vec![0u16; nlen as usize];
        let mut domain = vec![0u16; dlen as usize];
        if LookupAccountSidW(
            std::ptr::null(),
            tu.User.Sid,
            name.as_mut_ptr(),
            &mut nlen,
            domain.as_mut_ptr(),
            &mut dlen,
            &mut use_,
        ) == 0
        {
            return None;
        }
        Some(format!("{}\\{}", from_wide(&domain), from_wide(&name)))
    }
}

#[cfg(test)]
mod io_rate_tests {
    use super::io_rate_between;

    #[test]
    fn first_sample_has_no_baseline_and_reads_zero() {
        assert_eq!(io_rate_between((10_000, 4_000), None, 1.0), 0);
    }

    #[test]
    fn rate_is_delta_divided_by_elapsed_seconds() {
        // 20 KiB read + 12 KiB written over 2 s => 16 KiB/s.
        assert_eq!(io_rate_between((30_720, 16_384), Some((10_240, 4_096)), 2.0), 16_384);
    }

    #[test]
    fn counters_that_do_not_move_read_zero() {
        assert_eq!(io_rate_between((500, 500), Some((500, 500)), 1.0), 0);
    }

    #[test]
    fn a_counter_reset_never_produces_a_negative_or_wrapped_rate() {
        // Process restarted: counters lower than baseline must saturate to 0,
        // not wrap around to a huge bogus rate.
        assert_eq!(io_rate_between((100, 100), Some((1_000, 1_000)), 0.5), 0);
    }
}

#[cfg(not(windows))]
fn collect(
    _prev_proc: &HashMap<u32, (u64, u64)>,
    prev_sys: (u64, u64, u64),
    users: HashMap<u32, String>,
) -> Collected {
    Collected {
        procs: Vec::new(),
        prev_proc: HashMap::new(),
        sys: prev_sys,
        total_cpu: 0.0,
        used_ram: 0,
        total_ram: 0,
        users,
        error: Some("仅 Windows 支持进程管理".into()),
    }
}
