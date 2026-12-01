//! 硬盘信息采集：介质 / 通道·协议 / 形态 / 连接方式 / 实测顺序读 / 容量。
//!
//! 全部结果都来自系统 API 且必须缓存：WMI 首次查询实测 159 ms，
//! 绝不能出现在每帧绘制路径上。
//!
//! Task 2 的采集**不走 WMI / COM**，全部是 IOCTL + cfgmgr32：
//!
//! - 总线：`IOCTL_STORAGE_QUERY_PROPERTY` → `STORAGE_DEVICE_DESCRIPTOR.BusType`
//!   （与 `devices.rs::storage_bus` 同一套结构，这里只取完整 BusType）。
//! - 介质：同接口的 `StorageDeviceSeekPenaltyProperty` →
//!   `DEVICE_SEEK_PENALTY_DESCRIPTOR.IncursSeekPenalty`（true=HDD、false=SSD）。
//! - PCIe 链路：盘符 → 物理磁盘号 → 该磁盘的 devnode → 最近的 `PCI\` 祖先
//!   → `CM_Get_DevNode_PropertyW` 读 `DEVPKEY_PciDevice_CurrentLinkSpeed/Width`。
//! - 父设备链：`CM_Get_Parent` + `CM_Get_Device_IDW` 逐级上溯。
//!
//! `CM_Get_DevNode_PropertyW` 在 windows-sys 0.59 里挂在
//! `Win32_Devices_Properties` feature 后面，而本工作区没有开这个 feature，
//! 所以这里按 `zf-hook` 的既有做法手工声明这一个符号（零新增依赖）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone)]
pub struct DiskInfo {
    pub media: &'static str,
    pub channel: String,
    pub form: Option<String>,
    pub link: String,
    pub seq_read_mbps: Option<u32>,
    pub capacity: u64,
    pub evidence: Vec<(&'static str, String)>,
}

// `Clone` 是 Task 4 缓存所需：`cached()` 返回 `Option<DiskInfo>` 的克隆。

/// PCIe 代际枚举（来自 DEVPKEY_PciDevice_CurrentLinkSpeed）转显示名。
pub fn pcie_gen_name(gen: u8) -> &'static str {
    match gen {
        1 => "PCIe 1.0",
        2 => "PCIe 2.0",
        3 => "PCIe 3.0",
        4 => "PCIe 4.0",
        5 => "PCIe 5.0",
        _ => "PCIe ?",
    }
}

/// 「PCIe 4.0 ×4 · NVMe」这种通道串。
pub fn channel_text(gen_name: &str, lanes: u8, proto: &str) -> String {
    format!("{gen_name} ×{lanes} · {proto}")
}

/// 介质枚举 → 显示名。
///
/// 数值沿用 `MSFT_PhysicalDisk.MediaType` 的约定（3=HDD、4=SSD、0=Unspecified），
/// 这样 Task 2 从 `DEVICE_SEEK_PENALTY_DESCRIPTOR` 推出的 3/4 仍然走同一张表。
pub fn media_label(mt: u32) -> &'static str {
    match mt {
        3 => "HDD",
        4 => "SSD",
        0 => "未知介质",
        _ => "其他介质",
    }
}

/// 总线枚举 → 显示名。
///
/// 数值沿用 `STORAGE_BUS_TYPE` / `MSFT_PhysicalDisk.BusType`
/// （7=USB、11=SATA、17=NVMe、8=RAID，两者取值一致）。
pub fn bus_label(bt: u32) -> &'static str {
    match bt {
        7 => "USB",
        11 => "SATA",
        17 => "NVMe",
        8 => "RAID",
        _ => "未知总线",
    }
}

/// 中位数（偶数样本取偏下那一个）。空样本返回 0。
///
/// 取偏下而不是平均：单次读数会被缓存命中/碎片抬高，偏下的值更接近
/// 稳态顺序读（spec §3.1 实测出现过单次 1521 → 1650 的 8% 抖动）。
pub fn median(mut v: Vec<u32>) -> u32 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

/// 字节 / 毫秒 → MB/s（十进制，1 MB = 1,000,000 B）。
///
/// 硬盘厂商标称用的是十进制 GB，所以这里不能用 1024²，否则读数比标称偏低 5%。
pub fn mbps(bytes: u64, ms: u64) -> u32 {
    if ms == 0 {
        return 0;
    }
    ((bytes as f64 / 1_000_000.0) / (ms as f64 / 1000.0)) as u32
}

/// 单次采样读取的字节数：512 MiB。不读整个大文件，避免长时间占用磁盘。
pub const SPEED_SAMPLE_BYTES: u64 = 512 * 1024 * 1024;

/// 顺序读结果缓存：键 = 「盘符 + 卷序列号」。
///
/// 换 U 盘后序列号变，键自然失效，不会把上一个盘的读数贴到新盘上。
#[derive(Default)]
pub struct SpeedCache {
    entries: HashMap<String, u32>,
}

impl SpeedCache {
    pub fn get(&self, key: &str) -> Option<u32> {
        self.entries.get(key).copied()
    }

    pub fn insert(&mut self, key: String, value: u32) {
        self.entries.insert(key, value);
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// 全局顺序读缓存。UI 线程只读（`get` 不阻塞、不测速）。
pub fn speed_cache() -> &'static Mutex<SpeedCache> {
    static CACHE: OnceLock<Mutex<SpeedCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SpeedCache::default()))
}

/// 缓存键：`D:1234567890`（盘符 + 卷序列号，十进制）。
///
/// 卷序列号取 `GetVolumeInformationW` 的第 4 个出参 `VolumeSerialNumber`；
/// 取不到时返回 `None`（不缓存，宁可多测一次也不串盘）。
#[cfg(windows)]
pub fn speed_cache_key(root: &Path) -> Option<String> {
    let letter = drive_letter(root)?;
    let serial = volume_serial(letter)?;
    Some(format!("{letter}:{serial}"))
}

#[cfg(not(windows))]
pub fn speed_cache_key(_root: &Path) -> Option<String> {
    None
}

/// 采集除速度外的全部字段。供后台线程调用：允许几百 ms，绝不 panic，
/// 任何一项取不到就降级（字段留空 / `None` / evidence 里写明）。
pub fn probe_drive(root: &Path) -> Option<DiskInfo> {
    let bus = bus_and_removable(root);
    let (capacity, cap_src) = drive_capacity(root);
    if bus.is_none() && capacity.is_none() {
        return None; // 既问不到总线也问不到容量：不是可识别的本地卷
    }
    let capacity = capacity.unwrap_or(0);

    let mut evidence: Vec<(&'static str, String)> = Vec::new();

    // ---- 总线 ----
    let bus_type = bus.map(|(b, _)| b);
    let removable = bus.map(|(_, r)| r).unwrap_or(false);
    let channel = match bus_type {
        Some(17) => match pcie_link_for_drive(root) {
            Some((gen, lanes)) => {
                evidence.push((
                    "通道·协议",
                    format!(
                        "STORAGE_DEVICE_DESCRIPTOR.BusType=17 → NVMe；\
                         DEVPKEY_PciDevice_CurrentLinkSpeed={gen}、CurrentLinkWidth={lanes}"
                    ),
                ));
                channel_text(pcie_gen_name(gen), lanes, bus_label(17))
            }
            None => {
                evidence.push((
                    "通道·协议",
                    "STORAGE_DEVICE_DESCRIPTOR.BusType=17 → NVMe；PCIe 链路属性取不到".to_owned(),
                ));
                bus_label(17).to_owned()
            }
        },
        Some(bt) => {
            evidence.push((
                "通道·协议",
                format!(
                    "STORAGE_DEVICE_DESCRIPTOR.BusType={bt} → {}",
                    bus_label(bt)
                ),
            ));
            bus_label(bt).to_owned()
        }
        None => {
            evidence.push((
                "通道·协议",
                "IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceProperty) 失败，总线未知".to_owned(),
            ));
            "未知总线".to_owned()
        }
    };

    // ---- 介质 ----
    // seek penalty 是「该设备是否有寻道代价」：机械盘 true，闪存盘 false。
    // USB 可移动设备（U 盘）不是 SSD 也不是 HDD，按 spec §4 单列「U 盘」。
    let media = match (bus_type, incurs_seek_penalty(root)) {
        (Some(7), _) if removable => {
            evidence.push((
                "介质",
                "BusType=USB 且 RemovableMedia=true → U 盘（闪存介质，非 SSD/HDD）".to_owned(),
            ));
            "U 盘"
        }
        (_, Some(true)) => {
            evidence.push((
                "介质",
                "DEVICE_SEEK_PENALTY_DESCRIPTOR.IncursSeekPenalty=true → HDD".to_owned(),
            ));
            media_label(3)
        }
        (_, Some(false)) => {
            evidence.push((
                "介质",
                "DEVICE_SEEK_PENALTY_DESCRIPTOR.IncursSeekPenalty=false → SSD".to_owned(),
            ));
            media_label(4)
        }
        (_, None) => {
            evidence.push((
                "介质",
                "DEVICE_SEEK_PENALTY_DESCRIPTOR 查询失败，介质无法判定".to_owned(),
            ));
            media_label(0)
        }
    };

    // ---- 连接方式 ----
    let link = if bus_type == Some(7) {
        if usb_has_intermediate_hub(root) {
            let hub = usb_chain_has_usb2(root)
                .map(|d| format!("（父链设备：{d}）"))
                .unwrap_or_default();
            evidence.push((
                "连接方式",
                format!("BusType=USB，父链含中间 USB HUB{hub} → 经 USB HUB"),
            ));
            "经 USB HUB".to_owned()
        } else {
            evidence.push((
                "连接方式",
                "BusType=USB，父链直达 USB 根控制器，无中间 HUB → 直连".to_owned(),
            ));
            "直连".to_owned()
        }
    } else {
        evidence.push((
            "连接方式",
            "非 USB 总线，控制器即直连通道 → 直连".to_owned(),
        ));
        "直连".to_owned()
    };

    // ---- 形态 ----
    evidence.push((
        "形态",
        "Windows 不向应用暴露硬盘物理形态（M.2/2.5″/3.5″），无法自动识别".to_owned(),
    ));

    // ---- 容量 ----
    evidence.push((
        "容量",
        if capacity > 0 {
            format!("{cap_src} = {capacity} B")
        } else {
            format!("{cap_src}（取不到）")
        },
    ));

    // ---- 顺序读（Task 3 填）----
    // `probe_drive` 本身不测速：测速要读 2 GiB，必须由调用方决定什么时候付这笔
    // 开销（`fill_seq_read` / `probe_drive_full`）。
    evidence.push((
        "顺序读取",
        "未测（需调用 fill_seq_read 才会实测顺序读）".to_owned(),
    ));

    Some(DiskInfo {
        media,
        channel,
        form: None,
        link,
        seq_read_mbps: None,
        capacity,
        evidence,
    })
}

/// 一次实测顺序读的完整记录（供报告 / 诊断打印）。
pub struct SeqReadSample {
    /// 多轮中位数（MB/s）
    pub mbps: u32,
    /// 每轮读数（MB/s），顺序即采集顺序
    pub samples: Vec<u32>,
    /// 用哪个文件测的
    pub file: PathBuf,
    /// 是否退化成带系统缓存的普通读（正常应恒为 false）
    pub buffered: bool,
}

/// 实测顺序读（MB/s），结果同时写入 `speed_cache()`。
///
/// **只读**：只在 `root` 下找已有的 ≥512 MiB 文件，找不到就返回 `None`，
/// 绝不创建临时文件（用户明确要求不写盘、别搞崩 U 盘）。
pub fn measure_seq_read(root: &Path) -> Option<u32> {
    measure_seq_read_detail(root).map(|s| s.mbps)
}

/// 同 `measure_seq_read`，额外返回每轮读数与所用文件。
pub fn measure_seq_read_detail(root: &Path) -> Option<SeqReadSample> {
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
    #[cfg(windows)]
    {
        // 按大小降序试若干候选：最大的文件可能被别的进程独占（虚拟机盘、
        // 正在下载的 ISO），一次打不开就换下一个，不要整盘报「未测」。
        let mut last: Option<SeqReadSample> = None;
        for (file, len) in largest_files(root, SPEED_SAMPLE_BYTES) {
            let Some((mbps, samples, buffered)) = time_sequential_read(&file, len) else {
                continue;
            };
            if let Some(key) = speed_cache_key(root) {
                if let Ok(mut c) = speed_cache().lock() {
                    c.insert(key, mbps);
                }
            }
            last = Some(SeqReadSample {
                mbps,
                samples,
                file,
                buffered,
            });
            break;
        }
        last
    }
}

/// 把实测速度补进 `DiskInfo`（供后台采集线程在 `probe_drive` 之后调用）。
pub fn fill_seq_read(info: &mut DiskInfo, root: &Path) {
    let text = match measure_seq_read_detail(root) {
        Some(s) => {
            info.seq_read_mbps = Some(s.mbps);
            format!(
                "{} + FILE_FLAG_SEQUENTIAL_SCAN 读 512 MiB ×3 轮取中位数 = {} MB/s\
                 （每轮 {:?}；实测值，非厂商标称；文件：{}）",
                if s.buffered {
                    "普通读（带系统缓存，读数偏高）"
                } else {
                    "FILE_FLAG_NO_BUFFERING"
                },
                s.mbps,
                s.samples,
                s.file.display()
            )
        }
        None => {
            info.seq_read_mbps = None;
            "该盘无 ≥512 MiB 的可读文件，且不写临时文件 → 未测".to_owned()
        }
    };
    if let Some(entry) = info.evidence.iter_mut().find(|(k, _)| *k == "顺序读取") {
        entry.1 = text;
    } else {
        info.evidence.push(("顺序读取", text));
    }
}

/// `probe_drive` + `fill_seq_read`。后台线程用这个；会多花几秒读 2 GiB。
pub fn probe_drive_full(root: &Path) -> Option<DiskInfo> {
    let mut info = probe_drive(root)?;
    fill_seq_read(&mut info, root);
    Some(info)
}

// ---------------------------------------------------------------------------
// 缓存 + 后台采集（Task 4）
// ---------------------------------------------------------------------------

/// 已采集完成的结果。键 = `cache_key()`。
///
/// 只存「采集成功」的结果：采集失败（不可识别的卷）不落缓存，
/// 否则 UI 会永远停在「正在读取」上，分不清「没采过」和「采不到」。
fn cache() -> &'static Mutex<HashMap<String, DiskInfo>> {
    static CACHE: OnceLock<Mutex<HashMap<String, DiskInfo>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 正在后台采集的键。`request()` 靠它做幂等：同一个盘只跑一条线程。
fn inflight() -> &'static Mutex<HashSet<String>> {
    static INFLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// UI 根 `egui::Context`，由 UI 线程注册一次（同 `tray::bind_ui_context` 的做法）。
///
/// `egui::Context` 是 `Send + Sync`，`request_repaint()` 官方支持从任意线程调用
/// （内部走 eframe 的重绘代理），所以后台线程写完缓存可以安全地唤醒事件循环，
/// 不需要任何裸指针。未注册时（例如单测）只是不唤醒，功能不受影响。
static UI_CONTEXT: OnceLock<egui::Context> = OnceLock::new();

/// 注册 UI 上下文，供后台采集线程在缓存更新后请求重绘。
pub fn bind_ui_context(ctx: &egui::Context) {
    let _ = UI_CONTEXT.set(ctx.clone());
}

fn wake_ui() {
    if let Some(ctx) = UI_CONTEXT.get() {
        ctx.request_repaint();
    }
}

/// 锁中毒时取回内部数据继续用：后台线程不得因为别人 panic 而跟着失败。
fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 缓存键：路径原样转字符串。调用方（`app.rs` / `dialogs.rs`）拿到的都是
/// 同一个 `PropertiesState.path`，因此不需要再做盘符大小写归一化。
fn cache_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

/// UI 线程只读：缓存未命中**立刻**返回 `None`，绝不发起任何采集。
///
/// 命中时返回克隆，调用方可以在绘制期间随意读取，不会持有锁。
pub fn cached(root: &Path) -> Option<DiskInfo> {
    let key = cache_key(root);
    lock(cache()).get(&key).cloned()
}

/// 触发后台采集（幂等：同一个盘已在采集中则忽略）。
///
/// 分两步写入缓存，让属性页尽快有内容：
/// 1. `probe_drive`（毫秒级）→ 介质 / 通道 / 容量 立刻可见；
/// 2. `fill_seq_read`（读 512 MiB ×3 轮，数秒）→ 速度补上后覆盖。
///
/// 重绘由 `wake_ui()` 负责：注册过 UI 上下文时后台线程写完缓存就
/// `request_repaint()`，属性页/状态栏在下一帧自动出现新内容。
pub fn request(root: &Path) {
    let key = cache_key(root);
    {
        // 已有完整结果就不再采：重新打开属性页不该把 512 MiB ×3 轮再读一遍。
        if lock(cache()).contains_key(&key) {
            return;
        }
        if !lock(inflight()).insert(key.clone()) {
            return; // 已经在跑
        }
    }
    let path = root.to_path_buf();
    // 线程起不来时要释放 in-flight，但 `key` 会被 move 进闭包，留一份副本。
    let fail_key = key.clone();
    let spawned = std::thread::Builder::new()
        .name("zf-diskinfo".into())
        .spawn(move || {
            let Some(base) = probe_drive(&path) else {
                // 采集失败：不写缓存，也不留 in-flight（下次打开可以重试）。
                lock(inflight()).remove(&key);
                return;
            };
            lock(cache()).insert(key.clone(), base.clone());
            wake_ui(); // 基础信息已可显示（介质/通道/容量）
            let mut full = base;
            fill_seq_read(&mut full, &path);
            lock(cache()).insert(key.clone(), full);
            lock(inflight()).remove(&key);
            wake_ui(); // 速度已补上
        });
    if spawned.is_err() {
        // 线程建不出来（资源耗尽）：必须立刻释放，否则这个盘再也不会被采集。
        lock(inflight()).remove(&fail_key);
    }
}

/// PCIe 链路 `(generation, lanes)`：盘符 → 物理磁盘 → 其**直接** PCIe 控制器。
///
/// 关键约束：只有「磁盘的直接父设备就是 PCI\ 设备」时才认为链路有意义。
/// 本机实测踩过的坑：U 盘 F: 的父链是 `USBSTOR → USB 设备 → USB2.0 HUB →
/// USB 根集线器 → PCI\VEN_1022&DEV_161E（xHCI 控制器）→ PCI 桥`，若只做
/// 「父链里找第一个 PCI\ 节点」就会把 **xHCI 控制器**的 Gen4 ×16 当成 U 盘
/// 的链路报出来（错误值）。所以先校验直接父设备是 PCI 设备。
pub fn pcie_link_for_drive(root: &Path) -> Option<(u8, u8)> {
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
    #[cfg(windows)]
    {
        let devinst = devnode_for_drive(root)?;
        // 直接父设备必须是 PCI 设备（NVMe 的 `SCSI\DISK…` 父是 `PCI\…`；
        // SATA 盘父是 `PCI\…` IDE/AHCI 控制器）。USB 盘的直接父是 `USB\…`。
        let parent = *parent_chain(devinst).first()?;
        if !is_pci_node(parent) {
            return None;
        }
        let speed = devnode_u32_prop(parent, &DEVPKEY_PCI_LINK_SPEED)?;
        let width = devnode_u32_prop(parent, &DEVPKEY_PCI_LINK_WIDTH)?;
        // 1..5 = Gen1..Gen5；0 表示「未知/未协商」，不当成 Gen0 显示。
        if !(1..=5).contains(&speed) {
            return None;
        }
        Some((speed as u8, width as u8))
    }
}

/// 若父设备链里含 USB 2.0 环节，返回该设备的描述（如 "USB2.0 HUB"）。
///
/// 判定依据：`DEVPKEY_Device_BusReportedDeviceDesc` 含 "USB2.0"/"USB 2.0"，
/// 或 `CompatibleIds` 含 `USB20`（如 `USB\USB20_HUB`）。根集线器不算环节。
pub fn usb_chain_has_usb2(root: &Path) -> Option<String> {
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
    #[cfg(windows)]
    {
        for (node, instance) in usb_parent_devices(root) {
            if is_root_hub(&instance) {
                continue;
            }
            let bus = devnode_string_prop(node, &DEVPKEY_DEVICE_BUSREPORTEDDESC).unwrap_or_default();
            let desc = devnode_string_prop(node, &DEVPKEY_DEVICE_DEVICEDESC).unwrap_or_default();
            let upper_bus = bus.to_ascii_uppercase();
            let upper_desc = desc.to_ascii_uppercase();
            let compat = devnode_reg_strings(node, CM_DRP_COMPATIBLEIDS);
            let compat_20 = compat
                .iter()
                .any(|c| c.to_ascii_uppercase().replace('.', "").contains("USB20"));
            let is_usb2 = upper_bus.contains("USB2.0")
                || upper_bus.contains("USB 2.0")
                || upper_desc.contains("USB2.0")
                || compat_20;
            if is_usb2 {
                let label = if bus.is_empty() { desc } else { bus };
                return Some(if label.is_empty() {
                    "USB 2.0 设备".to_owned()
                } else {
                    label
                });
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Windows 采集实现
// ---------------------------------------------------------------------------

#[cfg(windows)]
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_IDW, CM_Get_DevNode_Registry_PropertyW, CM_Get_Parent, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    CM_DRP_COMPATIBLEIDS, CM_DRP_HARDWAREID, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetVolumeInformationW, ReadFile, SetFilePointerEx,
    FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
#[cfg(windows)]
use windows_sys::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
    StorageDeviceSeekPenaltyProperty,
};
#[cfg(windows)]
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `DEVPROPKEY`（windows-sys 把它挂在未启用的 `Win32_Devices_Properties` 后面，
/// 这里按同布局自建，避免为一个结构体去改 Cargo.toml）。
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct DevPropKey {
    fmtid: windows_sys::core::GUID,
    pid: u32,
}

#[cfg(windows)]
const FMTID_DEVICE: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0);
#[cfg(windows)]
const FMTID_BUS_REPORTED: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2);
#[cfg(windows)]
const FMTID_PCI_DEVICE: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);

#[cfg(windows)]
const DEVPKEY_DEVICE_DEVICEDESC: DevPropKey = DevPropKey {
    fmtid: FMTID_DEVICE,
    pid: 2,
};
#[cfg(windows)]
const DEVPKEY_DEVICE_BUSREPORTEDDESC: DevPropKey = DevPropKey {
    fmtid: FMTID_BUS_REPORTED,
    pid: 4,
};
#[cfg(windows)]
const DEVPKEY_PCI_LINK_SPEED: DevPropKey = DevPropKey {
    fmtid: FMTID_PCI_DEVICE,
    pid: 9,
};
#[cfg(windows)]
const DEVPKEY_PCI_LINK_WIDTH: DevPropKey = DevPropKey {
    fmtid: FMTID_PCI_DEVICE,
    pid: 10,
};

// 手工声明的唯一一个符号：windows-sys 0.59 里它被
// `Win32_Devices_Properties` feature 挡着，本工作区没开该 feature。
// 签名与 `cfgmgr32.dll` 的 `CM_Get_DevNode_PropertyW` 一致。
#[cfg(windows)]
#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_DevNode_PropertyW(
        dndevinst: u32,
        propertykey: *const DevPropKey,
        propertytype: *mut u32,
        propertybuffer: *mut u8,
        propertybuffersize: *mut u32,
        ulflags: u32,
    ) -> u32;
}

#[cfg(windows)]
struct OwnedHandle(HANDLE);

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn utf16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(windows)]
unsafe fn utf16_from_ptr(p: *const u16, max: usize) -> String {
    let mut v: Vec<u16> = Vec::new();
    for i in 0..max {
        let c = *p.add(i);
        if c == 0 {
            break;
        }
        v.push(c);
    }
    String::from_utf16_lossy(&v)
}

/// REG_MULTI_SZ（NUL 分隔、双 NUL 结束）→ 字符串数组。
#[cfg(windows)]
fn split_multi(buf: &[u16]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    for &c in buf {
        if c == 0 {
            if cur.is_empty() {
                if out.is_empty() {
                    continue;
                }
                break; // 双 NUL：列表结束
            }
            out.push(String::from_utf16_lossy(&cur));
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(String::from_utf16_lossy(&cur));
    }
    out
}

/// 盘符提取：只认 "X:" 形式；UNC / 相对路径一律 `None`。
#[cfg(windows)]
fn drive_letter(root: &Path) -> Option<char> {
    let s = root.to_string_lossy();
    let mut it = s.chars();
    let c = it.next()?;
    if !c.is_ascii_alphabetic() {
        return None;
    }
    if it.next()? != ':' {
        return None;
    }
    Some(c)
}

#[cfg(windows)]
fn open_device(path: &str, access: u32) -> Option<OwnedHandle> {
    let w = wide(path);
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        None
    } else {
        Some(OwnedHandle(h))
    }
}

/// 卷/物理盘句柄。
///
/// **必须先试 `access = 0`**：对已挂载的系统卷（C:/D:/E:）用 `GENERIC_READ`
/// 打开会直接 `ERROR_ACCESS_DENIED`（实测 err=5，非管理员），而 0 权限句柄
/// 足够跑 `IOCTL_STORAGE_QUERY_PROPERTY` / `IOCTL_STORAGE_GET_DEVICE_NUMBER`。
/// `ops.rs::has_seek_penalty` 也是用 0 权限，所以它一直能用。
#[cfg(windows)]
fn open_device_any(path: &str) -> Option<OwnedHandle> {
    open_device(path, 0).or_else(|| open_device(path, GENERIC_READ))
}

#[cfg(not(windows))]
fn bus_and_removable(_root: &Path) -> Option<(u32, bool)> { None }

#[cfg(not(windows))]
fn drive_capacity(_root: &Path) -> (Option<u64>, &'static str) { (None, "容量取不到") }

/// `STORAGE_DEVICE_DESCRIPTOR.BusType` + `RemovableMedia`。
#[cfg(windows)]
fn bus_and_removable(root: &Path) -> Option<(u32, bool)> {
    use std::ffi::c_void;
    use std::mem::size_of;

    let letter = drive_letter(root)?;
    let h = open_device_any(&format!("\\\\.\\{letter}:"))?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut buf = [0u8; 1024];
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as *const c_void,
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // BusType 位于固定头部的末尾：返回长度必须覆盖整个固定结构。
    if ok == 0 || (returned as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    Some((d.BusType as u32, d.RemovableMedia != 0))
}

/// 寻道代价：`true` = 机械盘（HDD），`false` = 闪存盘（SSD），
/// `None` = 查询失败（不要当成 SSD）。
///
/// 与 `ops.rs::has_seek_penalty` 同一套调用，这里额外区分「查询失败」。
#[cfg(windows)]
fn incurs_seek_penalty(root: &Path) -> Option<bool> {
    use std::ffi::c_void;
    use std::mem::size_of;

    let letter = drive_letter(root)?;
    let h = open_device_any(&format!("\\\\.\\{letter}:"))?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut info: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as *const c_void,
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            &mut info as *mut _ as *mut c_void,
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || (returned as usize) < size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() {
        return None;
    }
    Some(info.IncursSeekPenalty != 0)
}

/// 卷总容量（`GetDiskFreeSpaceExW`）。仅作为物理盘容量取不到时的兜底。
#[cfg(windows)]
fn volume_capacity(root: &Path) -> Option<u64> {
    let w = wide(&root.to_string_lossy());
    let mut free_to_caller: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(w.as_ptr(), &mut free_to_caller, &mut total, &mut total_free)
    };
    if ok == 0 || total == 0 {
        None
    } else {
        Some(total)
    }
}

/// 物理磁盘总容量（`IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` on `\\.\PhysicalDriveN`）。
///
/// 信息卡描述的是**这块盘**，不是某个分区：本机 E: 只有 560 GiB 卷，但盘是
/// 1 TB（932 GiB）；U 盘 F: 卷 27.3 GiB、盘 29.3 GiB。取卷容量会与「盘」不符。
///
/// 为什么不用 `IOCTL_DISK_GET_LENGTH_INFO`：它对物理盘要管理员权限，非管理员
/// 直接 `ERROR_ACCESS_DENIED`(5)（实测）；`GET_DRIVE_GEOMETRY_EX` 用 0 权限
/// 句柄就能拿到同一个 `DiskSize`（实测三盘全对）。
#[cfg(windows)]
fn physical_disk_length(disk_number: u32) -> Option<u64> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::System::Ioctl::{DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX};

    let h = open_device_any(&format!("\\\\.\\PhysicalDrive{disk_number}"))?;
    // 输出缓冲 8 字节对齐，并留出 DISK_GEOMETRY_EX 尾部可变长数据。
    let mut raw = [0u64; 64];
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
            std::ptr::null(),
            0,
            raw.as_mut_ptr() as *mut c_void,
            (raw.len() * size_of::<u64>()) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || (returned as usize) < size_of::<DISK_GEOMETRY_EX>() {
        return None;
    }
    let geo = unsafe { &*(raw.as_ptr() as *const DISK_GEOMETRY_EX) };
    if geo.DiskSize <= 0 {
        None
    } else {
        Some(geo.DiskSize as u64)
    }
}

/// 盘符 → 该盘容量：优先物理盘总容量，取不到退回卷容量。
#[cfg(windows)]
fn drive_capacity(root: &Path) -> (Option<u64>, &'static str) {
    if let Some(letter) = drive_letter(root) {
        if let Some(disk) = disk_number_of_letter(letter) {
            if let Some(len) = physical_disk_length(disk) {
                return (
                    Some(len),
                    "IOCTL_DISK_GET_DRIVE_GEOMETRY_EX(PhysicalDrive) 物理盘总容量",
                );
            }
        }
    }
    match volume_capacity(root) {
        Some(v) => (Some(v), "GetDiskFreeSpaceExW 卷总容量（物理盘容量取不到）"),
        None => (None, "容量取不到"),
    }
}

/// 卷句柄 → 底层物理磁盘号（`IOCTL_STORAGE_GET_DEVICE_NUMBER`）。
#[cfg(windows)]
fn disk_number_of_letter(letter: char) -> Option<u32> {
    use std::ffi::c_void;
    use std::mem::size_of;

    let h = open_device_any(&format!("\\\\.\\{letter}:"))?;
    let mut num: STORAGE_DEVICE_NUMBER = unsafe { std::mem::zeroed() };
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            std::ptr::null(),
            0,
            &mut num as *mut _ as *mut c_void,
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some(num.DeviceNumber)
    }
}

/// 设备接口路径（`\\?\scsi#disk...#{guid}`）→ 物理磁盘号。
#[cfg(windows)]
fn disk_number_of_path(path: &str) -> Option<u32> {
    use std::ffi::c_void;
    use std::mem::size_of;

    // 0 访问权限就够 IOCTL 用了，避免和已挂载卷抢共享；失败再要读权限。
    let h = open_device_any(path)?;
    let mut num: STORAGE_DEVICE_NUMBER = unsafe { std::mem::zeroed() };
    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            std::ptr::null(),
            0,
            &mut num as *mut _ as *mut c_void,
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some(num.DeviceNumber)
    }
}

/// 物理磁盘号 → 该磁盘的 devnode（`SP_DEVINFO_DATA.DevInst`）。
///
/// 枚举 `GUID_DEVINTERFACE_DISK` 接口，逐个开接口路径读设备号比对。
#[cfg(windows)]
fn disk_devnode(disk_number: u32) -> Option<u32> {
    unsafe {
        let set = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_DISK,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == 0 || set == -1isize {
            return None;
        }
        let mut found: Option<u32> = None;
        for index in 0..64u32 {
            let mut ifd: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(
                set,
                std::ptr::null(),
                &GUID_DEVINTERFACE_DISK,
                index,
                &mut ifd,
            ) == 0
            {
                break; // ERROR_NO_MORE_ITEMS
            }
            // u64 数组保证 8 字节对齐，否则把 &[u8] 转结构体指针是 UB。
            let mut raw = [0u64; 256]; // 2048 字节
            let detail = raw.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut devinfo: SP_DEVINFO_DATA = std::mem::zeroed();
            devinfo.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            let ok = SetupDiGetDeviceInterfaceDetailW(
                set,
                &ifd,
                detail,
                (raw.len() * 8) as u32,
                std::ptr::null_mut(),
                &mut devinfo,
            );
            if ok == 0 {
                continue;
            }
            let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let path = utf16_from_ptr(path_ptr, 1024);
            if path.is_empty() {
                continue;
            }
            if disk_number_of_path(&path) == Some(disk_number) {
                found = Some(devinfo.DevInst);
                break;
            }
        }
        SetupDiDestroyDeviceInfoList(set);
        found
    }
}

/// 盘符 → 磁盘 devnode。
#[cfg(windows)]
fn devnode_for_drive(root: &Path) -> Option<u32> {
    let letter = drive_letter(root)?;
    let number = disk_number_of_letter(letter)?;
    disk_devnode(number)
}

/// 逐级上溯父设备（最多 8 级），不包含自身。
#[cfg(windows)]
fn parent_chain(devinst: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut cur = devinst;
    for _ in 0..8 {
        let mut parent: u32 = 0;
        if unsafe { CM_Get_Parent(&mut parent, cur, 0) } != 0 {
            break; // CR_SUCCESS == 0；到根就是 CR_NO_SUCH_DEVNODE
        }
        if parent == 0 || parent == cur {
            break;
        }
        out.push(parent);
        cur = parent;
    }
    out
}

#[cfg(windows)]
fn devnode_instance_id(devinst: u32) -> Option<String> {
    let mut buf = [0u16; 512];
    let cr = unsafe { CM_Get_Device_IDW(devinst, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if cr != 0 {
        return None;
    }
    let s = utf16_to_string(&buf);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 读 devnode 的注册表属性（REG_SZ / REG_MULTI_SZ）。
#[cfg(windows)]
fn devnode_reg_strings(devinst: u32, property: u32) -> Vec<String> {
    let mut buf = [0u16; 1024];
    let mut len: u32 = (buf.len() * 2) as u32;
    let mut ty: u32 = 0;
    let cr = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            devinst,
            property,
            &mut ty,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut len,
            0,
        )
    };
    if cr != 0 {
        return Vec::new();
    }
    split_multi(&buf)
}

/// 读 devnode 的 DEVPKEY 字符串属性（UTF-16）。
#[cfg(windows)]
fn devnode_string_prop(devinst: u32, key: &DevPropKey) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut size: u32 = (buf.len() * 2) as u32;
    let mut ty: u32 = 0;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            key,
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
            0,
        )
    };
    if cr != 0 {
        return None;
    }
    let s = utf16_to_string(&buf);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 读 devnode 的 DEVPKEY 无符号整数属性。
/// 按返回长度取值，不依赖 DEVPROP_TYPE（UINT32 / UINT16 / BYTE 都能读）。
#[cfg(windows)]
fn devnode_u32_prop(devinst: u32, key: &DevPropKey) -> Option<u32> {
    let mut buf = [0u8; 8];
    let mut size: u32 = buf.len() as u32;
    let mut ty: u32 = 0;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(devinst, key, &mut ty, buf.as_mut_ptr(), &mut size, 0)
    };
    if cr != 0 || size == 0 || size as usize > buf.len() {
        return None;
    }
    Some(match size {
        1 => buf[0] as u32,
        2 => u16::from_le_bytes([buf[0], buf[1]]) as u32,
        _ => u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
    })
}

/// 该 devnode 是否是 PCI 设备（HardwareID 以 `PCI\` 开头）。
#[cfg(windows)]
fn is_pci_node(devinst: u32) -> bool {
    devnode_reg_strings(devinst, CM_DRP_HARDWAREID)
        .iter()
        .any(|id| id.to_ascii_uppercase().starts_with("PCI\\"))
}

#[cfg(windows)]
fn is_root_hub(instance_id: &str) -> bool {
    instance_id.to_ascii_uppercase().starts_with("USB\\ROOT_HUB")
}

/// 父链里的 USB 设备（不含磁盘自身），按由近到远排列。
#[cfg(windows)]
fn usb_parent_devices(root: &Path) -> Vec<(u32, String)> {
    let Some(devinst) = devnode_for_drive(root) else {
        return Vec::new();
    };
    parent_chain(devinst)
        .into_iter()
        .filter_map(|node| devnode_instance_id(node).map(|id| (node, id)))
        .filter(|(_, id)| id.to_ascii_uppercase().starts_with("USB\\"))
        .collect()
}

/// 父链是否有「根集线器之外」的 USB HUB（外接 hub / 硬盘盒里的 hub）。
#[cfg(windows)]
fn usb_has_intermediate_hub(root: &Path) -> bool {
    usb_parent_devices(root).into_iter().any(|(node, id)| {
        if is_root_hub(&id) {
            return false;
        }
        let desc = devnode_string_prop(node, &DEVPKEY_DEVICE_DEVICEDESC).unwrap_or_default();
        let reported =
            devnode_string_prop(node, &DEVPKEY_DEVICE_BUSREPORTEDDESC).unwrap_or_default();
        let compat = devnode_reg_strings(node, CM_DRP_COMPATIBLEIDS);
        desc.to_ascii_lowercase().contains("hub")
            || reported.to_ascii_lowercase().contains("hub")
            || compat
                .iter()
                .any(|c| c.to_ascii_uppercase().contains("HUB"))
    })
}

// ---------------------------------------------------------------------------
// 顺序读实测（无缓冲 + 多轮中位数）
// ---------------------------------------------------------------------------

/// 无缓冲 I/O 的对齐粒度。`FILE_FLAG_NO_BUFFERING` 要求读缓冲的起始地址、
/// 读取长度、文件偏移三者都按卷扇区对齐；4096 是 NTFS / exFAT 的实际扇区大小，
/// 也是这块盘物理扇区的公倍数，比 512 更保险。
#[cfg(windows)]
const ALIGN: usize = 4096;

/// 单次 `ReadFile` 的缓冲大小。1 MiB 足够摊薄系统调用开销，又不会大到
/// 让单次读的延迟被 UI 侧感知。
#[cfg(windows)]
const CHUNK: usize = 1024 * 1024;

/// 按 `ALIGN` 对齐的 1 MiB 读缓冲，`Drop` 时归还。
///
/// `Vec<u8>` 只保证 1 字节对齐，拿它做无缓冲 I/O 会 `ERROR_INVALID_PARAMETER`
/// （实测 err=87），所以必须自己 `std::alloc::alloc` 一份对齐内存。
#[cfg(windows)]
struct AlignedBuf {
    ptr: *mut u8,
    layout: std::alloc::Layout,
}

#[cfg(windows)]
impl AlignedBuf {
    fn new() -> Option<Self> {
        let layout = std::alloc::Layout::from_size_align(CHUNK, ALIGN).ok()?;
        // SAFETY: layout 的 size 非零，符合 alloc 的前置条件。
        let ptr = unsafe { std::alloc::alloc(layout) };
        if ptr.is_null() {
            return None;
        }
        Some(Self { ptr, layout })
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr
    }
}

#[cfg(windows)]
impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: 指针与 layout 都来自本结构体的 new()，且只在这里归还一次。
        unsafe { std::alloc::dealloc(self.ptr, self.layout) };
    }
}

/// 卷序列号（`GetVolumeInformationW` 第 4 个出参）。
#[cfg(windows)]
fn volume_serial(letter: char) -> Option<u32> {
    let root = wide(&format!("{letter}:\\"));
    let mut serial: u32 = 0;
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        None
    } else {
        Some(serial)
    }
}

/// 递归深度上限。测速只需要一个够大的文件，不必把整棵树都走完；
/// 目录层数过深（例如 node_modules 嵌套）时限制深度能显著缩短搜索时间。
#[cfg(windows)]
const MAX_SCAN_DEPTH: usize = 6;

/// 单次搜索最多看多少个目录项，防止在海量小文件的盘上卡住。
#[cfg(windows)]
const MAX_SCAN_ENTRIES: usize = 20_000;

/// 候选文件个数。最大那个可能正被独占（虚拟机磁盘、未下完的 ISO），
/// 一个打不开就换下一个，而不是把整块盘报成「未测」。
#[cfg(windows)]
const CANDIDATES: usize = 3;

/// 在 `root` 下递归找**最大**的、≥ `min_len` 字节的文件（只读，不创建任何文件）。
///
/// 返回按大小降序的候选列表，最多 `CANDIDATES` 个；找不到返回空 `Vec`。
#[cfg(windows)]
fn largest_files(root: &Path, min_len: u64) -> Vec<(PathBuf, u64)> {
    let mut found: Vec<(PathBuf, u64)> = Vec::new();
    let mut budget = MAX_SCAN_ENTRIES;
    // 显式栈而不是递归：目录很深时不会爆栈。
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if budget == 0 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                if depth + 1 < MAX_SCAN_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            // 不跟随符号链接/junction，避免走到别的盘上。
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let len = meta.len();
            if len < min_len {
                continue;
            }
            // 分页文件、休眠文件、系统卷信息这类文件打不开，白测一次。
            if !is_measurable(&path) {
                continue;
            }
            found.push((path, len));
            // 只保留最大的 CANDIDATES 个，避免把整盘文件列表都留在内存里。
            if found.len() >= CANDIDATES * 4 {
                found.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
                found.truncate(CANDIDATES);
            }
        }
    }
    found.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
    found.truncate(CANDIDATES);
    found
}

/// 排除不适合做测速目标的文件（系统占用 / 稀疏 / 无读权限的常见嫌疑）。
#[cfg(windows)]
fn is_measurable(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    const SKIP: [&str; 6] = [
        "pagefile.sys",
        "hiberfil.sys",
        "swapfile.sys",
        "dumpstack.log",
        "memory.dmp",
        "bootmgr",
    ];
    if SKIP.contains(&name.as_str()) {
        return false;
    }
    // 系统还原点/卷影副本：名字对不上但确实读不了，靠 CreateFile 失败兜底。
    true
}

/// 打开文件并按 `FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN` 读。
///
/// 返回 `(中位数 MB/s, 每轮读数, 是否退化成带缓存读)`。
///
/// 无缓冲打开失败时（例如 FAT32 U 盘对齐粒度不同、或文件被独占），退化为
/// 普通读并在返回值里标 `buffered = true`，让上层能在 evidence 里注明
/// 「带系统缓存，读数偏高」，而不是给出一个假的无缓冲数字。
#[cfg(windows)]
fn time_sequential_read(file: &Path, file_len: u64) -> Option<(u32, Vec<u32>, bool)> {
    let to_read = SPEED_SAMPLE_BYTES.min(file_len);
    // 无缓冲读要求长度按扇区对齐，向下取整到 ALIGN 的倍数。
    let span = ((to_read as usize) / ALIGN) * ALIGN;
    if span == 0 {
        return None;
    }

    if let Some(r) = run_rounds(file, span, true) {
        return Some((r.0, r.1, false));
    }
    // 退化路径：带系统缓存。读数会偏高，由调用方在 evidence 里写明。
    let r = run_rounds(file, span, false)?;
    Some((r.0, r.1, true))
}

/// 跑预热 1 轮 + 正式 3 轮，返回 `(中位数, 每轮读数)`。
#[cfg(windows)]
fn run_rounds(file: &Path, span: usize, no_buffering: bool) -> Option<(u32, Vec<u32>)> {
    let h = open_for_read(file, no_buffering)?;
    // 预热：把该文件占用的缓存/映射都跑一遍，读数丢弃。
    read_span(h.0, span, no_buffering)?;

    let mut samples: Vec<u32> = Vec::with_capacity(3);
    for _ in 0..3 {
        let start = std::time::Instant::now();
        read_span(h.0, span, no_buffering)?;
        let ms = start.elapsed().as_millis() as u64;
        // 极快（<1ms）说明命中了缓存或盘极快，按 1ms 计避免除零后取到 0。
        samples.push(mbps(span as u64, ms.max(1)));
    }
    Some((median(samples.clone()), samples))
}

/// 打开文件句柄。`no_buffering` 为真时加无缓冲 + 顺序扫描标志。
#[cfg(windows)]
fn open_for_read(file: &Path, no_buffering: bool) -> Option<OwnedHandle> {
    let w = wide(&file.to_string_lossy());
    let flags = if no_buffering {
        FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN
    } else {
        FILE_FLAG_SEQUENTIAL_SCAN
    };
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags | FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        None
    } else {
        Some(OwnedHandle(h))
    }
}

/// 从文件头开始读 `span` 字节，丢弃数据。
#[cfg(windows)]
fn read_span(h: HANDLE, span: usize, no_buffering: bool) -> Option<()> {
    // 每次调用都从文件头开始，保证三轮读的是同一段数据（可比较）。
    let mut new_pos: i64 = 0;
    if unsafe { SetFilePointerEx(h, 0, &mut new_pos, FILE_BEGIN) } == 0 {
        return None;
    }

    let mut aligned = if no_buffering { Some(AlignedBuf::new()?) } else { None };
    // 退化路径用普通 Vec：带缓存读没有对齐要求。
    let mut plain: Vec<u8> = if no_buffering {
        Vec::new()
    } else {
        vec![0u8; CHUNK]
    };

    let mut left = span;
    while left > 0 {
        let want = left.min(CHUNK);
        let buf_ptr = match aligned.as_mut() {
            Some(a) => a.as_mut_ptr(),
            None => plain.as_mut_ptr(),
        };
        let mut got: u32 = 0;
        let ok = unsafe {
            ReadFile(
                h,
                buf_ptr,
                want as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || got == 0 {
            return None;
        }
        left -= got as usize;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcie_gen_names_are_correct() {
        assert_eq!(pcie_gen_name(1), "PCIe 1.0");
        assert_eq!(pcie_gen_name(3), "PCIe 3.0");
        assert_eq!(pcie_gen_name(4), "PCIe 4.0");
        assert_eq!(pcie_gen_name(5), "PCIe 5.0");
    }

    #[test]
    fn unknown_gen_falls_back() {
        assert_eq!(pcie_gen_name(0), "PCIe ?");
        assert_eq!(pcie_gen_name(9), "PCIe ?");
    }

    #[test]
    fn channel_string_has_no_double_space() {
        let s = channel_text("PCIe 4.0", 4, "NVMe");
        assert_eq!(s, "PCIe 4.0 ×4 · NVMe");
        assert!(!s.contains("  "));
    }

    #[test]
    fn media_label_maps_msft_enum() {
        assert_eq!(media_label(4), "SSD");
        assert_eq!(media_label(3), "HDD");
        assert_eq!(media_label(0), "未知介质");
    }

    #[test]
    fn bus_label_maps_msft_enum() {
        assert_eq!(bus_label(17), "NVMe");
        assert_eq!(bus_label(11), "SATA");
        assert_eq!(bus_label(7), "USB");
        assert_eq!(bus_label(99), "未知总线");
    }

    #[test]
    fn median_of_odd_sample() {
        assert_eq!(median(vec![100, 300, 200]), 200);
    }

    #[test]
    fn median_of_even_sample_takes_lower_middle() {
        assert_eq!(median(vec![100, 200, 300, 400]), 200);
    }

    #[test]
    fn median_of_empty_and_single() {
        assert_eq!(median(Vec::new()), 0);
        assert_eq!(median(vec![42]), 42);
    }

    #[test]
    fn mbps_is_zero_for_zero_time() {
        assert_eq!(mbps(1024 * 1024, 0), 0);
    }

    #[test]
    fn mbps_matches_expected() {
        // 计划原文写「512 MiB in 512 ms = 1000 MB/s」，但 512 MiB = 536,870,912 B，
        // 十进制下是 1048 MB/s。这里按十进制定义（1 MB = 1,000,000 B）校准：
        assert_eq!(mbps(512_000_000, 512), 1000);
        assert_eq!(mbps(512 * 1024 * 1024, 512), 1048);
    }

    #[test]
    fn mbps_uses_decimal_megabytes() {
        // 1,000,000 字节 / 1 秒 = 1 MB/s（不是 0，也不是 1048576 才算 1）
        assert_eq!(mbps(1_000_000, 1000), 1);
        assert_eq!(mbps(2_000_000, 1000), 2);
    }

    #[test]
    fn speed_cache_roundtrip() {
        let mut c = SpeedCache::default();
        assert!(c.get("D:1").is_none());
        c.insert("D:1".to_owned(), 1650);
        assert_eq!(c.get("D:1"), Some(1650));
        // 换盘（序列号变）后旧读数不串到新键上
        assert!(c.get("D:2").is_none());
    }

    #[test]
    fn cache_miss_returns_none_without_blocking() {
        // 一个从未请求过的路径：cached 必须立刻返回 None。
        let p = Path::new("Q:\\never-probed");
        let t = std::time::Instant::now();
        let r = cached(p);
        assert!(r.is_none());
        assert!(t.elapsed().as_millis() < 50, "cached() must not block");
    }

    #[test]
    fn request_twice_is_idempotent_and_never_panics() {
        // 不存在的卷：后台线程 probe_drive 返回 None，不写缓存、不 panic。
        // 连续两次 request 走的是同一条 in-flight 去重路径。
        let p = Path::new("Q:\\never-probed");
        request(p);
        request(p);
        assert!(cached(p).is_none());
    }

    #[test]
    fn cache_key_is_stable_for_same_path() {
        let a = cache_key(Path::new("D:\\"));
        let b = cache_key(Path::new("D:\\"));
        assert_eq!(a, b);
        assert_ne!(a, cache_key(Path::new("E:\\")));
    }

    /// 真机诊断（默认不跑）：
    /// `cargo test -p zf-shell probe_local_drives_smoke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_local_drives_smoke() {
        for letter in ['D', 'E', 'F'] {
            let root_str = format!("{letter}:\\");
            let root = Path::new(&root_str);
            if !root.exists() {
                println!("{letter}: 不存在，跳过");
                continue;
            }
            match probe_drive(root) {
                Some(info) => {
                    println!(
                        "{letter}: media={} channel={} form={:?} link={} capacity={} B ({} GiB / {} GB) seq={:?}",
                        info.media,
                        info.channel,
                        info.form,
                        info.link,
                        info.capacity,
                        info.capacity as f64 / 1024.0 / 1024.0 / 1024.0,
                        info.capacity as f64 / 1e9,
                        info.seq_read_mbps
                    );
                    println!(
                        "    pcie_link={:?} usb2={:?}",
                        pcie_link_for_drive(root),
                        usb_chain_has_usb2(root)
                    );
                    for (k, v) in &info.evidence {
                        println!("    {k} | {v}");
                    }
                }
                None => println!("{letter}: probe_drive 返回 None"),
            }
        }
    }

    /// 真机顺序读实测（默认不跑，会读 2 GiB）：
    /// `cargo test -p zf-shell measure_local_drives_smoke -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn measure_local_drives_smoke() {
        for letter in ['D', 'E', 'F'] {
            let root_str = format!("{letter}:\\");
            let root = Path::new(&root_str);
            if !root.exists() {
                println!("{letter}: 不存在，跳过");
                continue;
            }
            println!("--- {letter}: ---");
            println!("  cache_key = {:?}", speed_cache_key(root));
            match measure_seq_read_detail(root) {
                Some(s) => println!(
                    "  {} MB/s  samples={:?}  buffered={}  file={}",
                    s.mbps,
                    s.samples,
                    s.buffered,
                    s.file.display()
                ),
                None => println!("  measure_seq_read 返回 None（找不到 ≥512 MiB 可读文件）"),
            }
        }
    }
}
