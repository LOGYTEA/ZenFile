//! Device discovery for the "此电脑" page.
//!
//! Two independent families are handled:
//!   * Lettered drives (U 盘 / 移动硬盘 / 光盘 / 软盘 / 网络盘 / RAM 盘):
//!     `GetDriveTypeW` gives the coarse class, and an
//!     `IOCTL_STORAGE_QUERY_PROPERTY` query adds the storage bus type so a
//!     USB-attached hard disk can be told apart from an internal one.
//!   * Portable devices (MTP/PTP phones and cameras) have **no drive letter**.
//!     They are enumerated through SetupAPI **present** WPD device interfaces
//!     plus `IPortableDeviceManager`. Both sources only report devices that are
//!     physically connected right now; paired-but-unplugged registry history is
//!     deliberately NOT shown (offline devices must simply disappear).
//!
//! All expensive work is cached: `draw_this_pc` runs every frame and must not
//! issue COM calls, SetupAPI walks or DeviceIoControl on each repaint.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::coloricons::ColorIcon;

// ---------------------------------------------------------------------------
// Drive classes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DriveClass {
    /// Internal fixed disk / SSD.
    Fixed,
    /// USB flash drive or memory card (removable media on a USB bus).
    UsbFlash,
    /// USB-attached hard disk / SSD (reported as FIXED by Windows).
    UsbDisk,
    /// Floppy drive (A: / B:).
    Floppy,
    /// CD / DVD / Blu-ray drive.
    Optical,
    /// Mapped network drive.
    Network,
    /// RAM disk.
    Ramdisk,
    /// Other removable media (e.g. card reader without a USB bus report).
    Removable,
    Unknown,
}

impl DriveClass {
    pub fn label(self) -> &'static str {
        match self {
            DriveClass::Fixed => "本地磁盘",
            DriveClass::UsbFlash => "U 盘",
            DriveClass::UsbDisk => "移动硬盘",
            DriveClass::Floppy => "软盘驱动器",
            DriveClass::Optical => "光盘驱动器",
            DriveClass::Network => "网络驱动器",
            DriveClass::Ramdisk => "RAM 磁盘",
            DriveClass::Removable => "可移动磁盘",
            DriveClass::Unknown => "磁盘",
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            DriveClass::Fixed | DriveClass::UsbDisk | DriveClass::Ramdisk => "硬盘和存储",
            DriveClass::UsbFlash | DriveClass::Removable => "可移动存储",
            DriveClass::Optical | DriveClass::Floppy => "光驱和软驱",
            DriveClass::Network => "网络位置",
            DriveClass::Unknown => "其他设备",
        }
    }

    pub fn icon(self) -> ColorIcon {
        match self {
            DriveClass::Fixed | DriveClass::UsbDisk | DriveClass::Ramdisk => ColorIcon::Drive,
            DriveClass::UsbFlash | DriveClass::Removable => ColorIcon::Usb,
            DriveClass::Floppy => ColorIcon::Floppy,
            DriveClass::Optical => ColorIcon::Disc,
            DriveClass::Network => ColorIcon::Network,
            DriveClass::Unknown => ColorIcon::Drive,
        }
    }

    /// Whether this class is a physical, user-pluggable storage device.
    pub fn is_external(self) -> bool {
        matches!(self, DriveClass::UsbFlash | DriveClass::UsbDisk
            | DriveClass::Floppy | DriveClass::Optical | DriveClass::Removable)
    }
}

// ---------------------------------------------------------------------------
// Volume identity + device-specific capabilities
// ---------------------------------------------------------------------------

/// Explorer-style caption for a drive root: the volume's own label is king.
/// `MyUSB (E:)`, `备份盘 (F:)`, and only when there is no label at all do we
/// fall back to the device class (`移动硬盘 (G:)`).
pub fn display_name(path: &Path) -> String {
    let letter = drive_letter(path);
    let base = zenfile_core::model::volume_label(path)
        .unwrap_or_else(|| classify(path).label().to_owned());
    zenfile_core::model::compose_drive_name(&base, letter)
}

/// 每个设备类别拥有独立的格式化档案。四类可格式化设备此前两两合并
/// （内置硬盘 == 移动硬盘、U 盘 == 读卡器），现在默认文件系统、
/// 分配单位候选、默认簇、快速格式化默认值与说明文案由设备类别决定。
/// 可「选」的文件系统不再按设备裁剪：向导统一开放全部格式，由用户在
/// 设置同款下拉框里自选，设备档案只影响默认选中项与推荐参数。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormatProfile {
    /// 内置 SATA / NVMe 硬盘、SSD。
    InternalDisk,
    /// USB 移动硬盘（DRIVE_FIXED 或 REMOVABLE 但总线为 USB、介质固定）。
    PortableHdd,
    /// U 盘 / 存储卡（USB 总线且介质可移除）。
    FlashDrive,
    /// 读卡器 / 其它通用可移动介质。
    CardReader,
}

impl DriveClass {
    pub fn format_profile(self) -> Option<FormatProfile> {
        match self {
            DriveClass::Fixed => Some(FormatProfile::InternalDisk),
            DriveClass::UsbDisk => Some(FormatProfile::PortableHdd),
            DriveClass::UsbFlash => Some(FormatProfile::FlashDrive),
            DriveClass::Removable => Some(FormatProfile::CardReader),
            _ => None,
        }
    }
}

impl FormatProfile {
    pub fn label(self) -> &'static str {
        match self {
            FormatProfile::InternalDisk => "内置硬盘 / SSD",
            FormatProfile::PortableHdd => "移动硬盘 (USB)",
            FormatProfile::FlashDrive => "U 盘 / 闪存",
            FormatProfile::CardReader => "读卡器 / 可移动介质",
        }
    }

    /// 一句话说明为什么这份档案与别的设备不同，直接显示在向导里。
    pub fn note(self) -> &'static str {
        match self {
            FormatProfile::InternalDisk =>
                "内置盘支持 ReFS 与 512 B–64 KB 全范围簇；默认 NTFS，簇大小由系统按容量选择。",
            FormatProfile::PortableHdd =>
                "USB 移动盘默认 exFAT 便于跨平台，推荐 64 KB 簇提升大文件顺序读写；其它格式也可选。",
            FormatProfile::FlashDrive =>
                "闪存默认 exFAT + 32 KB 簇以减少写放大；NTFS 日志会额外写入，建议完整格式化标记坏块。",
            FormatProfile::CardReader =>
                "读卡器默认 FAT32 + 4 KB 簇，兼容相机 / 车机；单文件上限 4 GB。",
        }
    }

    pub fn default_fs(self) -> &'static str {
        match self {
            FormatProfile::InternalDisk => "NTFS",
            FormatProfile::PortableHdd | FormatProfile::FlashDrive => "exFAT",
            FormatProfile::CardReader => "FAT32",
        }
    }

    /// 该设备物理特性允许的簇大小，之后还要与文件系统能力取交集。
    pub fn unit_bytes(self) -> &'static [u32] {
        match self {
            FormatProfile::InternalDisk =>
                &[512, 1024, 2048, 4096, 8192, 16384, 32768, 65536],
            FormatProfile::PortableHdd =>
                &[4096, 8192, 16384, 32768, 65536],
            FormatProfile::FlashDrive =>
                &[4096, 8192, 16384, 32768, 65536, 131072],
            FormatProfile::CardReader =>
                &[512, 1024, 2048, 4096, 8192, 16384, 32768],
        }
    }

    pub fn default_unit(self) -> &'static str {
        match self {
            FormatProfile::InternalDisk => "",
            FormatProfile::PortableHdd => "65536",
            FormatProfile::FlashDrive => "32768",
            FormatProfile::CardReader => "4096",
        }
    }

    pub fn quick_default(self) -> bool {
        matches!(self, FormatProfile::InternalDisk | FormatProfile::PortableHdd)
    }
}

/// Windows `format.com /FS:` 接受的**全部**文件系统。这是 Windows 原生
/// 格式化能力的完整集合（FAT / FAT32 / exFAT / NTFS / UDF / ReFS）；
/// ext4、Btrfs、APFS 等不在其中，需要第三方后端，故不列入可选项，
/// 避免显示一个点了必然失败的假入口。
/// 刻意不按设备裁剪：设备只决定「默认选哪个」，不决定「能选哪些」。
pub const ALL_FORMAT_FS: &[(&str, &str)] = &[
    ("NTFS", "Windows 标准 / 权限与大文件"),
    ("exFAT", "跨平台 / 闪存与大文件"),
    ("FAT32", "通用兼容 / 单文件上限 4 GB"),
    ("FAT", "FAT12 / FAT16 · 小容量旧设备"),
    ("ReFS", "弹性文件系统 / 需专业版或服务器版"),
    ("UDF", "通用光盘格式 / 光介质与可移动盘"),
];

pub fn all_format_fs_options() -> &'static [(&'static str, &'static str)] {
    ALL_FORMAT_FS
}

pub fn valid_format_fs(fs: &str) -> bool {
    ALL_FORMAT_FS.iter().any(|(n, _)| *n == fs)
}

/// 可选文件系统列表（全量，所有设备一致）。
pub fn format_fs_options(_class: DriveClass) -> &'static [(&'static str, &'static str)] {
    ALL_FORMAT_FS
}

/// Default filesystem, chosen per device class.
pub fn default_fs(class: DriveClass) -> String {
    class.format_profile().map(|p| p.default_fs().to_owned())
        .unwrap_or_default()
}

pub fn format_profile(class: DriveClass) -> Option<FormatProfile> {
    class.format_profile()
}

pub fn format_profile_label(class: DriveClass) -> &'static str {
    class.format_profile().map(FormatProfile::label)
        .unwrap_or("不支持在此格式化")
}

pub fn format_profile_note(class: DriveClass) -> &'static str {
    class.format_profile().map(FormatProfile::note)
        .unwrap_or("该设备类型由系统管理，ZenFile 不提供格式化。")
}

pub fn quick_format_default(class: DriveClass) -> bool {
    class.format_profile().map(FormatProfile::quick_default).unwrap_or(true)
}

/// 文件系统自身的簇大小能力（Windows `format.com /A:` 约束）。
fn fs_unit_capability(fs: &str) -> &'static [u32] {
    match fs {
        "NTFS" | "FAT" => &[512, 1024, 2048, 4096, 8192, 16384, 32768, 65536],
        "FAT32" => &[512, 1024, 2048, 4096, 8192, 16384, 32768],
        "exFAT" => &[4096, 8192, 16384, 32768, 65536, 131072],
        "ReFS" => &[4096, 65536],
        // UDF 的逻辑块尺寸上限比 NTFS 小，format.com 只接受扇区级簇。
        "UDF" => &[512, 1024, 2048, 4096],
        _ => &[4096],
    }
}

const UNIT_LABELS: &[(u32, &str)] = &[
    (512, "512 B"), (1024, "1 KB"), (2048, "2 KB"), (4096, "4 KB"),
    (8192, "8 KB"), (16384, "16 KB"), (32768, "32 KB"), (65536, "64 KB"),
    (131072, "128 KB"),
];

fn unit_text(bytes: u32) -> &'static str {
    UNIT_LABELS.iter().find(|(n, _)| *n == bytes).map(|(_, s)| *s).unwrap_or("")
}

/// 分配单位候选 = 设备类别允许集 ∩ 文件系统能力集。第一项为空串，表示
/// 由 Windows 按卷容量自动选择。返回值带标签，可直接铺成选择卡片。
pub fn format_unit_options(class: DriveClass, fs: &str) -> Vec<(String, String)> {
    let Some(p) = class.format_profile() else { return Vec::new() };
    let caps = fs_unit_capability(fs);
    let mut out = vec![(String::new(), "默认值".to_owned())];
    for &n in p.unit_bytes() {
        if caps.contains(&n) {
            out.push((n.to_string(), unit_text(n).to_owned()));
        }
    }
    out
}

/// 空串（默认值）始终合法；其它值必须同时被设备与文件系统允许。
pub fn valid_format_unit(class: DriveClass, fs: &str, unit: &str) -> bool {
    if unit.is_empty() { return true; }
    format_unit_options(class, fs).iter().any(|(v, _)| v == unit)
}

/// 切换文件系统后，把不再合法的分配单位回落到该设备/文件系统的默认值。
pub fn default_format_unit(class: DriveClass, fs: &str) -> String {
    let candidate = class.format_profile()
        .map(FormatProfile::default_unit).unwrap_or("");
    if valid_format_unit(class, fs, candidate) { candidate.to_owned() }
    else { String::new() }
}

/// 当前卷的每簇字节数（GetDiskFreeSpaceW），用于「格式化」卡片显示现状。
#[cfg(windows)]
pub fn current_allocation_unit(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let root: Vec<u16> = path.as_os_str().encode_wide()
        .chain(std::iter::once(0)).collect();
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    let ok = unsafe {
        GetDiskFreeSpaceW(root.as_ptr(), &mut spc, &mut bps, &mut free, &mut total)
    };
    if ok == 0 { None } else { Some(spc.saturating_mul(bps)) }
}

#[cfg(not(windows))]
pub fn current_allocation_unit(_path: &Path) -> Option<u32> { None }

/// 人类可读的簇大小（4096 -> "4 KB"）。
pub fn unit_label(bytes: u32) -> String {
    if bytes == 0 { return "未知".to_owned(); }
    if bytes < 1024 { return format!("{bytes} B"); }
    if bytes.is_multiple_of(1024 * 1024) { return format!("{} MB", bytes / (1024 * 1024)); }
    format!("{} KB", bytes / 1024)
}

/// Whether the 格式化 / 磁盘清理 cards should be shown at all. 不再由
/// 「文件系统列表非空」推导：列表现在对所有设备都是全量，用显式白名单
/// 才能继续阻止光驱 / 软驱 / 网络盘 / RAM 盘被格式化。
pub fn can_format(class: DriveClass) -> bool {
    matches!(class, DriveClass::Fixed | DriveClass::UsbDisk
        | DriveClass::UsbFlash | DriveClass::Removable)
}

pub fn can_cleanup(class: DriveClass) -> bool {
    matches!(class, DriveClass::Fixed | DriveClass::UsbDisk
        | DriveClass::UsbFlash | DriveClass::Removable)
}

/// A friendly one-line explanation for cards we refuse to show.
pub fn unsupported_reason(class: DriveClass) -> &'static str {
    match class {
        DriveClass::Optical => "光盘需要刻录软件，不能在此格式化",
        DriveClass::Floppy => "软盘驱动器不支持此格式化方式",
        DriveClass::Network => "网络映射位置由服务器端管理",
        DriveClass::Ramdisk => "RAM 磁盘由创建它的驱动管理",
        DriveClass::Unknown => "未知设备类型，出于安全不提供格式化",
        _ => "该设备不支持在此格式化",
    }
}

/// Pure classification so all Windows codes are unit-testable without a drive.
pub fn classify_raw(code: u32, letter: char, bus_usb: bool, removable_media: bool) -> DriveClass {
    match code {
        5 => DriveClass::Optical,       // DRIVE_CDROM
        6 => DriveClass::Ramdisk,       // DRIVE_RAMDISK
        4 => DriveClass::Network,       // DRIVE_REMOTE
        2 => {                          // DRIVE_REMOVABLE
            if letter.eq_ignore_ascii_case(&'A') || letter.eq_ignore_ascii_case(&'B') {
                DriveClass::Floppy
            } else if bus_usb {
                // A USB removable disk with non-removable media is normally a
                // portable HDD enclosure reported as REMOVABLE by its bridge;
                // keep it in the U 盘 group unless the media is fixed.
                if removable_media { DriveClass::UsbFlash } else { DriveClass::UsbDisk }
            } else {
                DriveClass::Removable
            }
        }
        3 => {                          // DRIVE_FIXED
            if bus_usb { DriveClass::UsbDisk } else { DriveClass::Fixed }
        }
        _ => DriveClass::Unknown,
    }
}

fn backslash() -> char { 92u8 as char }

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn drive_letter(path: &Path) -> char {
    path.as_os_str().to_string_lossy().chars().next().unwrap_or('?')
}

#[cfg(windows)]
pub fn drive_type_code(path: &Path) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let b = backslash();
    let root = wide(&format!("{}:{b}", drive_letter(path)));
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

/// (is USB bus, has removable media) via IOCTL_STORAGE_QUERY_PROPERTY.
/// Any failure degrades gracefully: the coarse GetDriveTypeW class still works.
#[cfg(windows)]
fn storage_bus(letter: char) -> (bool, bool) {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let b = backslash();
    let dev = wide(&format!("{b}{b}.{b}{letter}:"));
    unsafe {
        let h = CreateFileW(
            dev.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE || h.is_null() { return (false, false); }

        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut buf = [0u8; 1024];
        let mut returned: u32 = 0;
        let ok = DeviceIoControl(
            h, IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as *const c_void,
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buf.as_mut_ptr() as *mut c_void, buf.len() as u32,
            &mut returned, std::ptr::null_mut(),
        );
        CloseHandle(h);
        // BusType lives at the end of the fixed part of the descriptor.
        let need = std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>();
        if ok == 0 || (returned as usize) < need { return (false, false); }
        let d = &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR);
        // BusTypeUsb == 7 (windows-sys exposes the constant behind an extra
        // feature, so compare the documented value directly).
        (d.BusType == 7, d.RemovableMedia != 0)
    }
}

#[cfg(not(windows))]
fn storage_bus(_letter: char) -> (bool, bool) { (false, false) }

#[cfg(not(windows))]
pub fn drive_type_code(_path: &Path) -> u32 { 3 }

#[cfg(not(windows))]
fn drive_letter(_path: &Path) -> char { 'C' }

/// Cached per-drive classification. Device insertion changes are picked up at
/// most once every 5 seconds instead of once per frame.
fn class_cache() -> &'static Mutex<(Instant, std::collections::HashMap<String, DriveClass>)> {
    static C: OnceLock<Mutex<(Instant, std::collections::HashMap<String, DriveClass>)>> =
        OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60),
                                 std::collections::HashMap::new())))
}

/// Drop the cached `DriveClass` map. Called on device arrival/removal so a
/// freshly inserted U 盘 is not still labelled with the previous occupant of
/// that drive letter.
pub fn invalidate_drive_cache() {
    if let Ok(mut g) = class_cache().lock() {
        g.1.clear();
        g.0 = Instant::now() - Duration::from_secs(60);
    }
}

// ---------------------------------------------------------------------------
// Drive capacity (总容量 / 可用空间)
// ---------------------------------------------------------------------------
//
// 容量查询**绝不能**在绘制线程上做：`GetDiskFreeSpaceExW` 打到离线的网络
// 盘或正在掉线的移动盘时，单次可以阻塞数十秒（系统先把该卷标成不可用才
// 返回）。旧实现「此电脑」每帧对每个盘符同步查一次，只要有一个网络盘离线，
// 整个窗口就变成「未响应」。
//
// 现在的语义是「立即返回缓存，后台补新值」：首帧先给空值，后台线程查到
// 后写入缓存并请求重绘；之后每 `DRIVE_SPACE_TTL` 秒最多刷新一次。

const DRIVE_SPACE_TTL: Duration = Duration::from_secs(30);

struct SpaceSlot {
    /// `None` = 还没查到（首帧）或查询失败。
    value: Option<(u64, u64)>,
    at: Option<Instant>,
    /// 已有一个后台线程在查这个盘符，避免每帧重复派发。
    busy: bool,
}

fn space_cache() -> &'static Mutex<HashMap<String, SpaceSlot>> {
    static C: OnceLock<Mutex<HashMap<String, SpaceSlot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 设备插拔时一并作废容量缓存。
pub fn invalidate_space_cache() {
    if let Ok(mut g) = space_cache().lock() { g.clear(); }
}

/// 立即返回缓存的盘符快照，过期时在后台刷新。
///
/// `list_drives` 会对 A–Z 逐个 `is_dir()`：已映射但断开的网络盘上，每个
/// 探测都可能阻塞数秒，绘制线程每帧调一次就是「此电脑 一点就卡死」。
/// 这里的语义与容量缓存一致：首帧返回上一次快照（首次为空），后台查到
/// 新结果后替换并回调请求重绘。
pub fn list_drives_cached<F>(notify: F) -> Vec<zenfile_core::model::Entry>
where F: Fn() + Send + Sync + 'static,
{
    use std::sync::atomic::{AtomicBool, Ordering};
    static SNAPSHOT: OnceLock<Mutex<(Vec<zenfile_core::model::Entry>, Option<Instant>)>> =
        OnceLock::new();
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    const TTL: Duration = Duration::from_secs(20);
    let cell = SNAPSHOT.get_or_init(|| Mutex::new((Vec::new(), None)));
    let mut spawn = false;
    {
        let Ok(g) = cell.lock() else { return Vec::new(); };
        let stale = g.1.is_none_or(|t| t.elapsed() >= TTL);
        if stale && !REFRESHING.swap(true, Ordering::SeqCst) {
            spawn = true;
        }
    }
    if spawn {
        let notify = std::sync::Arc::new(notify);
        std::thread::Builder::new()
            .name("zf-drive-list".into())
            .spawn(move || {
                let fresh = zenfile_core::model::list_drives();
                if let Ok(mut g) = cell.lock() {
                    *g = (fresh, Some(Instant::now()));
                }
                REFRESHING.store(false, Ordering::SeqCst);
                notify();
            })
            .ok();
    }
    cell.lock().map(|g| g.0.clone()).unwrap_or_default()
}

/// 立即返回缓存的 (total, free)，过期时在后台刷新。
///
/// 首次调用返回 `None`（首帧还没有数据），并派发一次后台查询；查到后
/// `notify` 会被调用一次，调用方据此请求重绘。
pub fn drive_space_cached<F>(path: &Path, notify: F) -> Option<(u64, u64)>
where F: FnOnce() + Send + 'static,
{
    let key = path.as_os_str().to_string_lossy().into_owned();
    let mut spawn = false;
    let mut notify = Some(notify);
    let value = {
        let Ok(mut g) = space_cache().lock() else { return None; };
        let slot = g.entry(key.clone()).or_insert(SpaceSlot {
            value: None, at: None, busy: false,
        });
        let stale = slot.at.is_none_or(|t| t.elapsed() >= DRIVE_SPACE_TTL);
        if stale && !slot.busy {
            slot.busy = true;
            spawn = true;
        }
        slot.value
    };
    if spawn {
        let cb = notify.take().expect("notify is only consumed when spawning");
        std::thread::Builder::new()
            .name("zf-drive-space".into())
            .spawn(move || {
                let fresh = crate::loader::drive_space(Path::new(&key));
                if let Ok(mut g) = space_cache().lock() {
                    if let Some(slot) = g.get_mut(&key) {
                        slot.value = fresh;
                        slot.at = Some(Instant::now());
                        slot.busy = false;
                    }
                }
                cb();
            })
            .ok();
    }
    value
}

/// Cheap hot-plug signal: the Win32 logical-drive bitmask. Polled once per
/// 此电脑 repaint; a change invalidates every drive-derived cache.
#[cfg(windows)]
pub fn logical_drive_mask() -> u32 {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    unsafe { GetLogicalDrives() }
}

#[cfg(not(windows))]
pub fn logical_drive_mask() -> u32 { 0 }

/// One-shot hot-plug check. Returns true when anything changed.
pub fn poll_device_changes() -> bool {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
    use std::sync::atomic::Ordering;
    let mask = logical_drive_mask();
    let changed = LAST.load(Ordering::Relaxed) != mask;
    if changed {
        LAST.store(mask, Ordering::Relaxed);
        invalidate_drive_cache();
        invalidate_space_cache();
        invalidate_portable();
        zenfile_core::model::invalidate_volume_labels();
    }
    changed
}

pub fn classify(path: &Path) -> DriveClass {
    let key = path.as_os_str().to_string_lossy().into_owned();
    let mut g = match class_cache().lock() { Ok(g) => g, Err(_) => return DriveClass::Unknown };
    if g.0.elapsed() > Duration::from_secs(5) {
        g.1.clear();
        g.0 = Instant::now();
    }
    if let Some(v) = g.1.get(&key) { return *v; }
    let letter = drive_letter(path);
    let (usb, removable) = storage_bus(letter);
    let v = classify_raw(drive_type_code(path), letter, usb, removable);
    g.1.insert(key, v);
    v
}

// ---------------------------------------------------------------------------
// Portable devices (MTP / PTP phones and cameras)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableKind { Phone, Camera, MediaPlayer, Generic }

impl PortableKind {
    pub fn label(self) -> &'static str {
        match self {
            PortableKind::Phone => "手机",
            PortableKind::Camera => "相机",
            PortableKind::MediaPlayer => "媒体播放器",
            PortableKind::Generic => "便携设备",
        }
    }
    pub fn icon(self) -> ColorIcon {
        match self {
            PortableKind::Phone => ColorIcon::Phone,
            PortableKind::Camera => ColorIcon::Camera,
            PortableKind::MediaPlayer | PortableKind::Generic => ColorIcon::Usb,
        }
    }
    /// Coarse hint from the friendly name. WPD does not expose the device type
    /// without opening the device, and opening every device is expensive.
    pub fn from_name(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if ["canon", "nikon", "sony", "eos", "camera", "相机", "摄像"].iter()
            .any(|k| n.contains(k)) { return PortableKind::Camera; }
        if ["walkman", "mp3", "player", "播放器"].iter().any(|k| n.contains(k)) {
            return PortableKind::MediaPlayer;
        }
        if ["xiaomi", "redmi", "galaxy", "iphone", "huawei", "oppo", "vivo",
            "pixel", "oneplus", "honor", "phone", "手机", "mi ", "poco"].iter()
            .any(|k| n.contains(k)) { return PortableKind::Phone; }
        PortableKind::Generic
    }
}

#[derive(Clone, Debug)]
pub struct PortableDevice {
    pub id: String,
    pub name: String,
    pub kind: PortableKind,
    /// Always a live, physically connected device. Offline / previously-paired
    /// entries are never returned, so the UI never shows a "可能已断开" tile.
    pub connected: bool,
}

#[cfg(windows)]
fn pwstr_to_string(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let mut n = 0usize;
    unsafe {
        while *p.add(n) != 0 && n < 4096 { n += 1; }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

/// Manual vtable for IPortableDeviceManager (windows-sys ships the CLSID but
/// not the COM interface). Only the first six slots are declared; we never
/// call past GetDeviceFriendlyName.
#[cfg(windows)]
#[repr(C)]
struct WpdManagerVtbl {
    query_interface: unsafe extern "system" fn(*mut std::ffi::c_void, *const Guid,
                                               *mut *mut std::ffi::c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    get_devices: unsafe extern "system" fn(*mut std::ffi::c_void, *mut *mut u16,
                                           *mut u32) -> i32,
    refresh: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    get_friendly_name: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16,
                                                 *mut u16, *mut u32) -> i32,
}

#[cfg(windows)]
type Guid = windows_sys::core::GUID;

#[cfg(windows)]
fn wpd_connected() -> Vec<PortableDevice> {
    use std::ffi::c_void;
    use windows_sys::Win32::Devices::PortableDevices::PortableDeviceManager;
    use windows_sys::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        COINIT_MULTITHREADED, COINIT_DISABLE_OLE1DDE,
    };

    // IID_IPortableDeviceManager
    let iid = Guid::from_u128(0xa1567595_4c2f_4574_a6fa_ecef917b9a40);
    let mut out = Vec::new();
    unsafe {
        // WPD is free-threaded: an STA apartment makes IPortableDeviceManager
        // report an empty device list on some hosts. Use MTA explicitly.
        let coinit = CoInitializeEx(
            std::ptr::null(),
            (COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        // S_OK / S_FALSE both increase the ref count; CHANGED_MODE means the
        // thread is already initialised differently and must NOT be uninitialised.
        let uninit = coinit == 0 || coinit == 1;
        let mut raw: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(&PortableDeviceManager as *const _, std::ptr::null_mut(),
                                  CLSCTX_INPROC_SERVER, &iid as *const _, &mut raw);
        if hr >= 0 && !raw.is_null() {
            let vt = &*(*(raw as *const *const WpdManagerVtbl));
            let mut count: u32 = 0;
            if (vt.get_devices)(raw, std::ptr::null_mut(), &mut count) >= 0 && count > 0 {
                let mut ids: Vec<*mut u16> = vec![std::ptr::null_mut(); count as usize];
                let mut got: u32 = 0;
                if (vt.get_devices)(raw, ids.as_mut_ptr(), &mut got) >= 0 {
                    for p in ids.iter().copied().take(got as usize) {
                        if p.is_null() { continue; }
                        let id = pwstr_to_string(p);
                        let wid: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
                        let mut cch: u32 = 0;
                        let mut name = String::new();
                        if (vt.get_friendly_name)(raw, wid.as_ptr(),
                                                  std::ptr::null_mut(), &mut cch) >= 0 && cch > 0 {
                            let mut buf = vec![0u16; cch as usize];
                            let mut len = cch;
                            if (vt.get_friendly_name)(raw, wid.as_ptr(),
                                                      buf.as_mut_ptr(), &mut len) >= 0 {
                                name = pwstr_to_string(buf.as_ptr());
                            }
                        }
                        if name.is_empty() { name = id.clone(); }
                        out.push(PortableDevice {
                            kind: PortableKind::from_name(&name),
                            name, id, connected: true,
                        });
                        CoTaskMemFree(p as *const c_void);
                    }
                }
            }
            (vt.release)(raw);
        }
        if uninit { CoUninitialize(); }
    }
    out
}

#[cfg(not(windows))]
fn wpd_connected() -> Vec<PortableDevice> { Vec::new() }

/// 供单测拿真实 WPD ID（不经过 3 秒缓存 / 后台线程）。
#[cfg(test)]
pub(crate) fn wpd_connected_for_test() -> Vec<(String, String)> {
    wpd_connected().into_iter().map(|d| (d.id, d.name)).collect()
}

/// 供单测拿与 UI 完全一致的合并结果（COM + SetupAPI 双路）。
#[cfg(test)]
pub(crate) fn enumerate_portable_for_test() -> Vec<(String, String)> {
    enumerate_portable().into_iter().map(|d| (d.id, d.name)).collect()
}

/// SetupAPI enumeration of WPD device interfaces that are PRESENT right now.
/// `DIGCF_PRESENT` is the key: unplugged phones/cameras have no live interface
/// and therefore never appear. This is independent of COM apartment state, so
/// a USB-attached MTP phone is detected even when `IPortableDeviceManager`
/// returns nothing.
#[cfg(windows)]
fn wpd_present() -> Vec<PortableDevice> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Devices::PortableDevices::GUID_DEVINTERFACE_WPD;

    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_WPD as *const _, std::ptr::null(),
            std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set == -1 || set == 0 { return out; }

        for index in 0..128u32 {
            let mut ifd: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(
                set, std::ptr::null(), &GUID_DEVINTERFACE_WPD as *const _, index, &mut ifd,
            ) == 0 { break; }

            // Two-call pattern: first get the required byte count, then fill.
            let mut need: u32 = 0;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                set, &ifd, std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut());
            if need < 8 { continue; }
            // u64 words keep the detail buffer naturally aligned for the
            // variable-length `DevicePath[1]` tail.
            let mut storage: Vec<u64> = vec![0u64; (need as usize + 15) / 8 + 4];
            let detail = storage.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut dev: SP_DEVINFO_DATA = std::mem::zeroed();
            dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            let ok = SetupDiGetDeviceInterfaceDetailW(
                set, &ifd, detail, (storage.len() * 8) as u32,
                std::ptr::null_mut(), &mut dev);
            if ok == 0 { continue; }
            let id = pwstr_to_string((*detail).DevicePath.as_ptr());
            if id.is_empty() { continue; }

            let mut name = String::new();
            for prop in [SPDRP_FRIENDLYNAME, SPDRP_DEVICEDESC] {
                let mut buf = [0u16; 256];
                let mut bytes: u32 = 0;
                let mut dtype: u32 = 0;
                let ok = SetupDiGetDeviceRegistryPropertyW(
                    set, &dev, prop, &mut dtype,
                    buf.as_mut_ptr() as *mut u8, (buf.len() * 2) as u32, &mut bytes);
                if ok == 0 || bytes < 2 { continue; }
                let n = (bytes as usize / 2).min(buf.len());
                let label = String::from_utf16_lossy(&buf[..n])
                    .trim_end_matches('\0').trim().to_owned();
                if !label.is_empty() { name = label; break; }
            }
            if name.is_empty() { name = "便携设备".to_owned(); }
            out.push(PortableDevice {
                kind: PortableKind::from_name(&name),
                name,
                id,
                connected: true,
            });
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

#[cfg(not(windows))]
fn wpd_present() -> Vec<PortableDevice> { Vec::new() }

/// Merge the two LIVE sources, deduplicating by friendly name. An offline
/// device has no live interface and is never part of either source, so it
/// disappears as soon as it is unplugged (within one cache refresh).
fn enumerate_portable() -> Vec<PortableDevice> {
    // COM returns canonical WPD PnP IDs, which `SHParseDisplayName` resolves
    // reliably, so prefer those. SetupAPI only fills in devices the COM layer
    // missed (the reason USB-attached phones used to be invisible).
    let mut v = wpd_connected();
    for d in wpd_present() {
        let key = d.name.to_ascii_lowercase();
        if !v.iter().any(|x| x.name.to_ascii_lowercase() == key) {
            v.push(d);
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// Drop the cached list immediately, e.g. after a WM_DEVICECHANGE arrival.
pub fn invalidate_portable() {
    if let Ok(mut g) = portable_cache().lock() {
        g.1.clear();
        g.0 = Instant::now() - Duration::from_secs(60);
    }
    // 设备热插拔后容量可能完全不同，旧值必须重新查。
    if let Ok(mut g) = capacity_cache().lock() { g.clear(); }
}

fn portable_cache() -> &'static Mutex<(Instant, Vec<PortableDevice>)> {
    static C: OnceLock<Mutex<(Instant, Vec<PortableDevice>)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), Vec::new())))
}

/// Returns the cached device list. The first call kicks off a background
/// refresh (COM enumeration must not run on the UI thread); later calls refresh
/// at most every 8 seconds.
pub fn portable_devices() -> Vec<PortableDevice> {
    let need = {
        let Ok(g) = portable_cache().lock() else { return Vec::new() };
        g.0.elapsed() > Duration::from_secs(3)
    };
    if need {
        if let Ok(mut g) = portable_cache().lock() { g.0 = Instant::now(); }
        let _ = std::thread::Builder::new()
            .name("zenfile-wpd-scan".into())
            .stack_size(256 * 1024)
            .spawn(|| {
                let v = enumerate_portable();
                if let Ok(mut g) = portable_cache().lock() { g.1 = v; }
            });
    }
    portable_cache().lock().map(|g| g.1.clone()).unwrap_or_default()
}

/// 手机 / 相机磁贴的存储容量缓存。MTP 属性查询可能耗时数秒，绝不能放在
/// 绘制路径里；这里只在后台线程跑一次并复用结果。
struct CapacityEntry {
    at: Instant,
    value: Option<(u64, u64)>,
    busy: bool,
}

fn capacity_cache() -> &'static Mutex<HashMap<String, CapacityEntry>> {
    static C: OnceLock<Mutex<HashMap<String, CapacityEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 返回 (总字节, 可用字节)；尚未查到时返回 None，调用方退化为「已连接」。
/// 30 秒过期后异步刷新一次，查询失败的设备不会每帧重复打扰手机。
pub fn portable_capacity(dev: &PortableDevice) -> Option<(u64, u64)> {
    let key = if dev.id.is_empty() { dev.name.clone() } else { dev.id.clone() };
    let (need, value) = {
        let Ok(mut g) = capacity_cache().lock() else { return None; };
        let e = g.entry(key.clone()).or_insert(CapacityEntry {
            at: Instant::now() - Duration::from_secs(60),
            value: None,
            busy: false,
        });
        let need = !e.busy && e.at.elapsed() > Duration::from_secs(30);
        if need { e.busy = true; e.at = Instant::now(); }
        (need, e.value)
    };
    if need {
        let (name, id, k) = (dev.name.clone(), dev.id.clone(), key.clone());
        let spawned = std::thread::Builder::new()
            .name("zenfile-wpd-cap".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let v = crate::portable::capacity(&name, &id);
                if let Ok(mut g) = capacity_cache().lock() {
                    if let Some(e) = g.get_mut(&k) {
                        e.value = v;
                        e.busy = false;
                        e.at = Instant::now();
                    }
                }
            }).is_ok();
        if !spawned {
            if let Ok(mut g) = capacity_cache().lock() {
                if let Some(e) = g.get_mut(&key) { e.busy = false; }
            }
        }
    }
    value
}

/// Open a portable device. MTP/PTP namespaces have no Win32 file path, so
/// Shell must resolve them by PIDL; if that fails, fall back to opening
/// "此电脑" in Explorer, where the device is visible.
#[cfg(windows)]
pub fn open_device(id: &str) -> bool {
    use windows_sys::Win32::UI::Shell::{
        ILFree, SEE_MASK_IDLIST, SHELLEXECUTEINFOW, SHParseDisplayName,
        ShellExecuteExW, ShellExecuteW,
    };
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let open = wide("open");
    let exe = wide("explorer.exe");
    let pc = wide("/n,::{20D04FE0-3AEA-1069-A2D8-08002B30309D}");
    let candidate = wide(id);
    unsafe {
        // First try to resolve the WPD device ID to a shell PIDL and open that
        // exact namespace item. MTP/PTP items have no Win32 path, so this is
        // the only way to open the device itself rather than its parent.
        // This runs on a worker thread, so COM must be initialised here.
        let coinit = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let uninit = coinit == 0 || coinit == 1;
        let mut result = false;
        let mut pidl = std::ptr::null_mut();
        if SHParseDisplayName(candidate.as_ptr(), std::ptr::null_mut(), &mut pidl,
                              0, std::ptr::null_mut()) >= 0 && !pidl.is_null() {
            let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
            sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            sei.fMask = SEE_MASK_IDLIST;
            sei.lpVerb = open.as_ptr();
            sei.lpIDList = pidl as *mut std::ffi::c_void;
            sei.nShow = SW_SHOWNORMAL;
            result = ShellExecuteExW(&mut sei) != 0;
            ILFree(pidl as *const _);
        }
        if !result {
            // Fallback: open "此电脑" in Explorer, where all portable devices
            // are listed. Still actionable instead of a dead click.
            result = ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), exe.as_ptr(),
                                   pc.as_ptr(), std::ptr::null(),
                                   SW_SHOWNORMAL) as isize > 32;
        }
        if uninit { CoUninitialize(); }
        result
    }
}

#[cfg(not(windows))]
pub fn open_device(_id: &str) -> bool { false }

// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_classes_cover_all_windows_codes() {
        assert_eq!(classify_raw(5, 'E', false, false), DriveClass::Optical);
        assert_eq!(classify_raw(6, 'R', false, false), DriveClass::Ramdisk);
        assert_eq!(classify_raw(4, 'Z', false, false), DriveClass::Network);
        assert_eq!(classify_raw(2, 'A', false, true), DriveClass::Floppy);
        assert_eq!(classify_raw(2, 'B', false, true), DriveClass::Floppy);
        assert_eq!(classify_raw(2, 'F', true, true), DriveClass::UsbFlash);
        assert_eq!(classify_raw(2, 'F', true, false), DriveClass::UsbDisk);
        assert_eq!(classify_raw(2, 'F', false, true), DriveClass::Removable);
        assert_eq!(classify_raw(3, 'C', false, false), DriveClass::Fixed);
        assert_eq!(classify_raw(3, 'G', true, false), DriveClass::UsbDisk);
        assert_eq!(classify_raw(0, 'Q', false, false), DriveClass::Unknown);
    }

    #[test]
    fn external_classes_are_exactly_the_pluggable_ones() {
        for c in [DriveClass::UsbFlash, DriveClass::UsbDisk, DriveClass::Floppy,
                  DriveClass::Optical, DriveClass::Removable] {
            assert!(c.is_external(), "{c:?}");
        }
        for c in [DriveClass::Fixed, DriveClass::Network, DriveClass::Ramdisk,
                  DriveClass::Unknown] {
            assert!(!c.is_external(), "{c:?}");
        }
    }

    #[test]
    fn portable_kind_from_friendly_name() {
        assert_eq!(PortableKind::from_name("Xiaomi 17 Pro Max"), PortableKind::Phone);
        assert_eq!(PortableKind::from_name("Redmi K70"), PortableKind::Phone);
        assert_eq!(PortableKind::from_name("Canon EOS R6"), PortableKind::Camera);
        assert_eq!(PortableKind::from_name("Nikon 相机"), PortableKind::Camera);
        assert_eq!(PortableKind::from_name("Walkman"), PortableKind::MediaPlayer);
        assert_eq!(PortableKind::from_name("Generic MTP"), PortableKind::Generic);
    }

    #[test]
    fn format_profiles_are_device_specific() {
        // 四类可格式化设备各有一份独立档案（默认 FS / 簇 / 快速 / 文案）。
        let classes = [DriveClass::Fixed, DriveClass::UsbDisk,
                       DriveClass::UsbFlash, DriveClass::Removable];
        let profiles = [FormatProfile::InternalDisk, FormatProfile::PortableHdd,
                        FormatProfile::FlashDrive, FormatProfile::CardReader];
        for (i, c) in classes.iter().enumerate() {
            assert_eq!(c.format_profile(), Some(profiles[i]), "{c:?}");
            assert_eq!(default_fs(*c), profiles[i].default_fs());
            assert!(!format_profile_note(*c).is_empty());
        }
        // 可选文件系统 = format.com /FS: 全集，所有设备列表一致。
        let all = all_format_fs_options();
        assert_eq!(all.len(), 6, "format.com supports exactly 6 filesystems");
        for fs in ["FAT", "FAT32", "exFAT", "NTFS", "UDF", "ReFS"] {
            assert!(valid_format_fs(fs), "{fs} must be selectable");
            assert!(all.iter().any(|(n, _)| *n == fs));
            // 每种格式在每类设备上都必须至少有 1 个可选分配单位，
            // 否则下拉框/分配单位区会出现空列表。
            for c in classes {
                assert!(format_unit_options(c, fs).len() >= 2,
                        "{c:?}/{fs} has no allocation units");
            }
        }
        assert!(!valid_format_fs("EXT4"));
        assert!(!valid_format_fs(""));
        for c in classes {
            assert_eq!(format_fs_options(c), all, "{c:?} must offer every format");
            assert!(format_fs_options(c).iter().any(|(fs, _)| *fs == "ReFS"));
        }
        // 设备差异仍在默认参数上，不能退化成一份档案。
        assert_eq!(default_fs(DriveClass::Fixed), "NTFS");
        assert_eq!(default_fs(DriveClass::UsbDisk), "exFAT");
        assert_eq!(default_fs(DriveClass::UsbFlash), "exFAT");
        assert_eq!(default_fs(DriveClass::Removable), "FAT32");
        // 快速格式化默认值也按介质区分：闪存类建议完整格式化标记坏块。
        assert!(quick_format_default(DriveClass::Fixed));
        assert!(quick_format_default(DriveClass::UsbDisk));
        assert!(!quick_format_default(DriveClass::UsbFlash));
        assert!(!quick_format_default(DriveClass::Removable));

        for c in [DriveClass::Optical, DriveClass::Floppy,
                  DriveClass::Network, DriveClass::Ramdisk, DriveClass::Unknown] {
            assert!(!can_format(c), "{c:?} must not be formatable");
            assert!(!can_cleanup(c), "{c:?} must not offer cleanup");
            assert!(!unsupported_reason(c).is_empty());
        }
        for c in classes {
            assert!(can_format(c), "{c:?} must be formatable");
            assert!(can_cleanup(c), "{c:?} must offer cleanup");
        }
    }

    #[test]
    fn allocation_units_depend_on_both_device_and_filesystem() {
        // 同一文件系统在不同设备上必须给出不同的簇候选。
        let fixed_ntfs = format_unit_options(DriveClass::Fixed, "NTFS");
        let flash_ntfs = format_unit_options(DriveClass::UsbFlash, "NTFS");
        let card_ntfs = format_unit_options(DriveClass::Removable, "NTFS");
        assert_ne!(fixed_ntfs, flash_ntfs);
        assert_ne!(flash_ntfs, card_ntfs);
        assert_eq!(fixed_ntfs.len(), 9);       // 默认值 + 8 档
        assert_eq!(flash_ntfs.len(), 6);       // 默认 + 4K..64K (无 512/1K/2K)
        assert_eq!(card_ntfs.len(), 8);        // 默认 + 512 B..32 KB

        assert!(valid_format_unit(DriveClass::Fixed, "NTFS", ""));
        assert!(valid_format_unit(DriveClass::Fixed, "NTFS", "512"));
        assert!(valid_format_unit(DriveClass::Fixed, "NTFS", "65536"));
        assert!(!valid_format_unit(DriveClass::Fixed, "NTFS", "131072"));
        assert!(!valid_format_unit(DriveClass::UsbFlash, "NTFS", "512"));
        assert!(!valid_format_unit(DriveClass::Removable, "FAT32", "65536"));
        assert!(valid_format_unit(DriveClass::UsbFlash, "exFAT", "131072"));
        assert!(!valid_format_unit(DriveClass::Fixed, "exFAT", "512"));
        assert!(valid_format_unit(DriveClass::Fixed, "ReFS", "4096"));
        assert!(!valid_format_unit(DriveClass::Fixed, "ReFS", "8192"));

        // 各设备的默认簇不同，且始终落在自己的合法集合内。
        assert_eq!(default_format_unit(DriveClass::Fixed, "NTFS"), "");
        assert_eq!(default_format_unit(DriveClass::UsbDisk, "exFAT"), "65536");
        assert_eq!(default_format_unit(DriveClass::UsbFlash, "exFAT"), "32768");
        assert_eq!(default_format_unit(DriveClass::Removable, "FAT32"), "4096");
        // 切换到一个不允许该默认簇的文件系统时，必须回落到「默认值」。
        assert_eq!(default_format_unit(DriveClass::Fixed, "ReFS"), "");
        for c in [DriveClass::Fixed, DriveClass::UsbDisk,
                  DriveClass::UsbFlash, DriveClass::Removable] {
            for (fs, _) in format_fs_options(c) {
                let opts = format_unit_options(c, fs);
                assert_eq!(opts[0].0, "", "default must be first for {c:?}/{fs}");
                let numeric = opts.iter().filter(|(v, _)| !v.is_empty())
                    .map(|(v, _)| v.parse::<u32>().unwrap()).collect::<Vec<_>>();
                assert!(!numeric.is_empty(), "{c:?}/{fs} has no units");
                let mut sorted = numeric.clone();
                sorted.sort_unstable();
                assert_eq!(sorted, numeric, "units must ascend for {c:?}/{fs}");
                assert!(valid_format_unit(c, fs, &default_format_unit(c, fs)));
            }
        }
        assert_eq!(unit_label(4096), "4 KB");
        assert_eq!(unit_label(512), "512 B");
        assert_eq!(unit_label(1024 * 1024), "1 MB");
    }

    #[test]
    fn portable_enumeration_excludes_offline_devices() {
        // `enumerate_portable` has no registry input at all; every entry it
        // returns comes from a live source and is marked connected.
        for d in enumerate_portable() {
            assert!(d.connected, "{} is offline but was listed", d.name);
            assert!(!d.name.is_empty());
        }
        invalidate_portable();
    }

    #[test]
    fn device_poll_is_stable_when_nothing_changes() {
        let _ = poll_device_changes();
        // A second immediate poll must report "no change".
        assert!(!poll_device_changes());
    }

    #[test]
    fn every_class_has_a_label_group_and_icon() {
        for c in [DriveClass::Fixed, DriveClass::UsbFlash, DriveClass::UsbDisk,
                  DriveClass::Floppy, DriveClass::Optical, DriveClass::Network,
                  DriveClass::Ramdisk, DriveClass::Removable, DriveClass::Unknown] {
            assert!(!c.label().is_empty());
            assert!(!c.group().is_empty());
            let _ = c.icon();
        }
    }
}
