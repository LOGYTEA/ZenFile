//! Hardware snapshot for the Task Manager details tab.
//!
//! Every Win32 call happens on the single background sampler; the UI only
//! reads an immutable published snapshot. Fields Windows does not expose
//! without WMI / DXGI (memory speed, VRAM, SMART, NPU utilisation) are
//! reported as explicit "不可用" rows instead of invented numbers.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    pub logical: u32,
    pub physical: u32,
    pub freq_mhz: u32,
    pub usage: f32,
}

#[derive(Clone, Debug, Default)]
pub struct MemInfo {
    pub total: u64,
    pub available: u64,
    pub installed: u64,
    pub commit_total: u64,
    pub commit_used: u64,
    pub load_pct: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub name: String,
    pub kind: String,
    pub volume: String,
    pub total: u64,
    pub free: u64,
    pub read_bps: u64,
    pub write_bps: u64,
}

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub device_id: String,
    pub resolution: String,
    pub refresh: u32,
}

#[derive(Clone, Debug, Default)]
pub struct NicInfo {
    pub name: String,
    pub description: String,
    pub mac: String,
    pub link_bps: u64,
    pub recv_bps: u64,
    pub send_bps: u64,
    pub status: String,
    pub packets_in: u64,
    pub packets_out: u64,
}

#[derive(Clone, Debug, Default)]
pub struct NpuInfo {
    pub name: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cpu: CpuInfo,
    pub mem: MemInfo,
    pub disks: Vec<DiskInfo>,
    pub gpus: Vec<GpuInfo>,
    pub nics: Vec<NicInfo>,
    pub npus: Vec<NpuInfo>,
    pub cpu_hist: Vec<f32>,
    /// Bytes-per-second ring buffers for the task-manager header sparklines.
    pub disk_r_hist: Vec<u64>,
    pub disk_w_hist: Vec<u64>,
    pub net_in_hist: Vec<u64>,
    pub net_out_hist: Vec<u64>,
    pub error: Option<String>,
    pub sampled_at: Option<Instant>,
}

const MIN_INTERVAL: Duration = Duration::from_millis(800);
const HIST: usize = 64;

fn push_ring<T>(h: &mut Vec<T>, v: T) {
    if h.len() >= HIST { h.remove(0); }
    h.push(v);
}

#[derive(Default)]
struct State {
    busy: bool,
    last: Option<Instant>,
    snap: Option<Snapshot>,
    prev_disk: HashMap<u32, (u64, u64, i64)>,
    prev_nic: HashMap<u32, (u64, u64)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

pub fn snapshot() -> Option<Snapshot> {
    state().lock().ok().and_then(|s| s.snap.clone())
}

/// 只读磁盘吞吐合计 (读, 写) 字节/秒。理由同 `procman::total_cpu`：整张
/// 快照含 GPU / 网卡 / 五条直方图，文件操作窗每帧只需要这两个 u64。
pub fn disk_throughput() -> (u64, u64) {
    state().lock().ok()
        .and_then(|s| s.snap.as_ref().map(|x| {
            (x.disks.iter().map(|d| d.read_bps).sum::<u64>(),
             x.disks.iter().map(|d| d.write_bps).sum::<u64>())
        }))
        .unwrap_or((0, 0))
}

pub fn refresh(force: bool) {
    let (prev_disk, prev_nic, old_hist) = {
        let Ok(mut s) = state().lock() else { return; };
        if s.busy { return; }
        if !force && s.last.map(|t| t.elapsed() < MIN_INTERVAL).unwrap_or(false) {
            return;
        }
        s.busy = true;
        s.last = Some(Instant::now());
        let h = s.snap.as_ref().map(|x| (
            x.cpu_hist.clone(), x.disk_r_hist.clone(), x.disk_w_hist.clone(),
            x.net_in_hist.clone(), x.net_out_hist.clone(),
        )).unwrap_or_default();
        (s.prev_disk.clone(), s.prev_nic.clone(), h)
    };
    let built = std::thread::Builder::new()
        .name("zenfile-sysmon".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut prev_disk = prev_disk;
            let mut prev_nic = prev_nic;
            let mut snap = collect(&mut prev_disk, &mut prev_nic);
            let (mut cpu_h, mut dr_h, mut dw_h, mut ni_h, mut no_h) = old_hist;
            push_ring(&mut cpu_h, snap.cpu.usage);
            push_ring(&mut dr_h, snap.disks.iter().map(|d| d.read_bps).sum());
            push_ring(&mut dw_h, snap.disks.iter().map(|d| d.write_bps).sum());
            push_ring(&mut ni_h, snap.nics.iter().map(|n| n.recv_bps).sum());
            push_ring(&mut no_h, snap.nics.iter().map(|n| n.send_bps).sum());
            snap.cpu_hist = cpu_h;
            snap.disk_r_hist = dr_h;
            snap.disk_w_hist = dw_h;
            snap.net_in_hist = ni_h;
            snap.net_out_hist = no_h;
            snap.sampled_at = Some(Instant::now());
            if let Ok(mut s) = state().lock() {
                s.prev_disk = prev_disk;
                s.prev_nic = prev_nic;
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

fn rate(now: u64, before: u64, seconds: f64) -> u64 {
    if seconds <= 0.0 { return 0; }
    (now.saturating_sub(before) as f64 / seconds) as u64
}

#[cfg(windows)]
fn collect(
    prev_disk: &mut HashMap<u32, (u64, u64, i64)>,
    prev_nic: &mut HashMap<u32, (u64, u64)>,
) -> Snapshot {
    use std::ffi::c_void;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT,
        SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplaySettingsExW, DEVMODEW, DISPLAY_DEVICEW,
        ENUM_CURRENT_SETTINGS,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_TABLE2,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
        GetVolumeInformationW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::Foundation::GENERIC_READ;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE,
        IOCTL_STORAGE_QUERY_PROPERTY, IOCTL_STORAGE_READ_CAPACITY,
        STORAGE_PROPERTY_QUERY, STORAGE_READ_CAPACITY,
        StorageDeviceSeekPenaltyProperty,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, GetPhysicallyInstalledSystemMemory,
        GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
        RelationProcessorCore,
    };

    let mut out = Snapshot::default();
    const DRIVE_FIXED: u32 = 3; // Win32_System_WindowsProgramming::DRIVE_FIXED

    // ---- CPU --------------------------------------------------------------
    let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    out.cpu.logical = si.dwNumberOfProcessors.max(1);
    let mut len = 0u32;
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
    }
    if len > 0 {
        let mut buf = vec![0u8; len as usize];
        if unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                buf.as_mut_ptr() as *mut windows_sys::Win32::System::SystemInformation::SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
                &mut len,
            )
        } != 0
        {
            let mut off = 0usize;
            while off + 8 <= buf.len() {
                let size = u32::from_ne_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
                if size < 8 { break; }
                out.cpu.physical += 1;
                off += size;
            }
        }
    }
    if out.cpu.physical == 0 { out.cpu.physical = out.cpu.logical; }
    out.cpu.name = unsafe {
        reg_string(HKEY_LOCAL_MACHINE,
            "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
            "ProcessorNameString").unwrap_or_default()
    };
    if let Some(mhz) = unsafe {
        reg_u32(HKEY_LOCAL_MACHINE,
            "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "~MHz")
    } {
        out.cpu.freq_mhz = mhz;
    }
    out.cpu.usage = crate::procman::snapshot()
        .map(|s| s.total_cpu).unwrap_or(0.0);

    // ---- Memory -----------------------------------------------------------
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
        out.mem.total = mem.ullTotalPhys as u64;
        out.mem.available = mem.ullAvailPhys as u64;
        out.mem.commit_total = mem.ullTotalPageFile as u64;
        out.mem.commit_used = (mem.ullTotalPageFile - mem.ullAvailPageFile) as u64;
        out.mem.load_pct = mem.dwMemoryLoad;
    }
    let mut installed = 0u64;
    if unsafe { GetPhysicallyInstalledSystemMemory(&mut installed) } != 0 {
        out.mem.installed = installed.saturating_mul(1024);
    }

    // ---- Logical volumes --------------------------------------------------
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 { continue; }
        let letter = (b'A' + i as u8) as char;
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(Some(0)).collect();
        let dtype = unsafe { GetDriveTypeW(root.as_ptr()) };
        if dtype != DRIVE_FIXED { continue; }
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut free_total = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(root.as_ptr(), &mut free_avail, &mut total, &mut free_total)
        };
        if ok == 0 { continue; }
        let mut fs = [0u16; 32];
        unsafe {
            GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                fs.as_mut_ptr(), fs.len() as u32);
        }
        out.disks.push(DiskInfo {
            name: format!("{letter}:"),
            kind: from_wide(&fs),
            volume: format!("{letter}:\\"),
            total,
            free: free_total,
            ..Default::default()
        });
    }

    // ---- Physical drives --------------------------------------------------
    for n in 0..16u32 {
        let path: Vec<u16> = format!("\\\\.\\PhysicalDrive{n}")
            .encode_utf16().chain(Some(0)).collect();
        let h = unsafe {
            CreateFileW(path.as_ptr(), GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(),
                OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        if h == INVALID_HANDLE_VALUE { continue; }
        let mut perf: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
        let mut ret = 0u32;
        let perf_ok = unsafe {
            DeviceIoControl(h, IOCTL_DISK_PERFORMANCE, std::ptr::null(), 0,
                &mut perf as *mut _ as *mut c_void,
                std::mem::size_of::<DISK_PERFORMANCE>() as u32,
                &mut ret, std::ptr::null_mut())
        } != 0;
        let key = if perf_ok { perf.StorageDeviceNumber } else { n };
        let (mut rbps, mut wbps) = (0u64, 0u64);
        if perf_ok {
            if let Some(&(rb, wb, qt)) = prev_disk.get(&key) {
                let secs = (perf.QueryTime.saturating_sub(qt)) as f64 / 10_000_000.0;
                rbps = rate(perf.BytesRead.max(0) as u64, rb, secs);
                wbps = rate(perf.BytesWritten.max(0) as u64, wb, secs);
            }
            prev_disk.insert(key, (perf.BytesRead.max(0) as u64,
                                   perf.BytesWritten.max(0) as u64, perf.QueryTime));
        }

        let mut seek: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let mut query: STORAGE_PROPERTY_QUERY = unsafe { std::mem::zeroed() };
        query.PropertyId = StorageDeviceSeekPenaltyProperty;
        let mut is_ssd = false;
        if unsafe {
            DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY,
                &mut query as *mut _ as *mut c_void,
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                &mut seek as *mut _ as *mut c_void,
                std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
                &mut ret, std::ptr::null_mut())
        } != 0
        {
            is_ssd = seek.IncursSeekPenalty == 0;
        }
        let mut cap: STORAGE_READ_CAPACITY = unsafe { std::mem::zeroed() };
        let mut cap_bytes = 0u64;
        if unsafe {
            DeviceIoControl(h, IOCTL_STORAGE_READ_CAPACITY, std::ptr::null(), 0,
                &mut cap as *mut _ as *mut c_void,
                std::mem::size_of::<STORAGE_READ_CAPACITY>() as u32,
                &mut ret, std::ptr::null_mut())
        } != 0
        {
            cap_bytes = cap.DiskLength.max(0) as u64;
        }
        unsafe { CloseHandle(h) };

        // 把物理盘信息挂到同编号的逻辑盘上；没有对应卷时单独列一行。
        let label = format!("磁盘 {n}");
        let letter = ((b'A' + n as u8) as char).to_string();
        let existing = out.disks.iter_mut().find(|d| d.name.trim_end_matches(':') == letter);
        if let Some(d) = existing {
            d.kind = if is_ssd { "SSD" } else { "HDD" }.into();
            d.read_bps = rbps;
            d.write_bps = wbps;
            if d.total == 0 { d.total = cap_bytes; }
        } else {
            out.disks.push(DiskInfo {
                name: label,
                kind: if is_ssd { "SSD" } else { "HDD" }.into(),
                volume: format!("\\\\.\\PhysicalDrive{n}"),
                total: cap_bytes,
                free: 0,
                read_bps: rbps,
                write_bps: wbps,
            });
        }
    }

    // ---- GPUs -------------------------------------------------------------
    for i in 0..8u32 {
        let mut dd: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) } == 0 { break; }
        let name = from_wide(&dd.DeviceString);
        if name.is_empty() { continue; }
        let id = from_wide(&dd.DeviceID);
        let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        let mut resolution = String::from("不可用");
        let mut refresh = 0u32;
        if unsafe {
            EnumDisplaySettingsExW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS,
                &mut dm, 0)
        } != 0
        {
            resolution = format!("{}×{}", dm.dmPelsWidth, dm.dmPelsHeight);
            refresh = dm.dmDisplayFrequency;
        }
        out.gpus.push(GpuInfo { name, device_id: id, resolution, refresh });
    }

    // ---- NICs -------------------------------------------------------------
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } == 0 && !table.is_null() {
        let rows = unsafe { std::slice::from_raw_parts(
            &(*table).Table as *const _ as *const windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2,
            (*table).NumEntries as usize) };
        let now = Instant::now();
        let _ = now;
        for row in rows {
            let name = from_wide(&row.Alias);
            if name.is_empty() || row.Type == 24 /* IF_TYPE_SOFTWARE_LOOPBACK */ { continue; }
            let key = row.InterfaceIndex;
            let (mut rbps, mut sbps) = (0u64, 0u64);
            if let Some(&(ri, si)) = prev_nic.get(&key) {
                // 采样间隔约 1 秒；用固定 1 秒口径避免依赖跨线程时钟基准。
                rbps = rate(row.InOctets, ri, 1.0);
                sbps = rate(row.OutOctets, si, 1.0);
            }
            prev_nic.insert(key, (row.InOctets, row.OutOctets));
            let mac = row.PhysicalAddress[..(row.PhysicalAddressLength as usize).min(6)]
                .iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
            let link = row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed);
            let status = if row.OperStatus == 1 { "已连接" } else { "已断开" }.to_string();
            out.nics.push(NicInfo {
                name,
                description: from_wide(&row.Description),
                mac,
                link_bps: link,
                recv_bps: rbps,
                send_bps: sbps,
                status,
                packets_in: row.InUcastPkts + row.InNUcastPkts,
                packets_out: row.OutUcastPkts + row.OutNUcastPkts,
            });
        }
        unsafe { FreeMibTable(table as *mut c_void) };
    }

    // ---- NPU (best-effort PnP name only) ---------------------------------
    let set = unsafe {
        SetupDiGetClassDevsW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(),
            DIGCF_ALLCLASSES | DIGCF_PRESENT)
    };
    if set != -1 && set != 0 {
        let mut i = 0u32;
        while i < 512 {
            let mut dev: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
            dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if unsafe { SetupDiEnumDeviceInfo(set, i, &mut dev) } == 0 { break; }
            i += 1;
            let mut buf = [0u8; 512];
            let got = unsafe {
                SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_FRIENDLYNAME,
                    std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32,
                    std::ptr::null_mut())
            };
            if got == 0 {
                unsafe {
                    SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_DEVICEDESC,
                        std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32,
                        std::ptr::null_mut());
                };
            }
            let words = unsafe {
                std::slice::from_raw_parts(buf.as_ptr() as *const u16, buf.len() / 2)
            };
            let name = from_wide(words);
            let low = name.to_ascii_lowercase();
            if low.contains("npu") || low.contains("neural") || low.contains("ai accelerator") {
                out.npus.push(NpuInfo {
                    name,
                    detail: "PnP 名称匹配；利用率/算力无公开 Win32 API".into(),
                });
                if out.npus.len() >= 8 { break; }
            }
        }
        unsafe { SetupDiDestroyDeviceInfoList(set) };
    }
    if out.npus.is_empty() {
        out.npus.push(NpuInfo {
            name: "未检测到 NPU".into(),
            detail: "Windows 未提供稳定的 NPU 利用率 / 算力公开接口".into(),
        });
    }

    out.error = None;
    out
}

#[cfg(windows)]
unsafe fn reg_string(root: *mut std::ffi::c_void, sub: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, KEY_READ};
    let path: Vec<u16> = sub.encode_utf16().chain(Some(0)).collect();
    let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
    if RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut h) != 0 { return None; }
    let name: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let ok = RegQueryValueExW(h, name.as_ptr(), std::ptr::null_mut(),
        std::ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut len);
    RegCloseKey(h);
    if ok != 0 { return None; }
    Some(from_wide(&buf[..(len as usize / 2).min(buf.len())]))
}

#[cfg(windows)]
unsafe fn reg_u32(root: *mut std::ffi::c_void, sub: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, KEY_READ};
    let path: Vec<u16> = sub.encode_utf16().chain(Some(0)).collect();
    let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
    if RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut h) != 0 { return None; }
    let name: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let mut v = 0u32;
    let mut len = 4u32;
    let ok = RegQueryValueExW(h, name.as_ptr(), std::ptr::null_mut(),
        std::ptr::null_mut(), &mut v as *mut _ as *mut u8, &mut len);
    RegCloseKey(h);
    if ok != 0 { None } else { Some(v) }
}

#[cfg(not(windows))]
fn collect(
    _prev_disk: &HashMap<u32, (u64, u64, i64)>,
    _prev_nic: &HashMap<u32, (u64, u64)>,
) -> Snapshot {
    let mut s = Snapshot::default();
    s.error = Some("仅 Windows 支持硬件详情".into());
    s
}
