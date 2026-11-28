# 硬盘信息卡 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在驱动器属性页与状态栏显示「介质(通道·协议 | 形态 | 连接方式 | 实测顺序读 | 容量)」，行尾 `?` 悬停展示每项判定依据。

**Architecture:** 新增 `diskinfo.rs` 负责采集（WMI 介质/总线、PCIe 链路、父设备链、卷序列号）与缓存，全部在后台线程执行并缓存；`measure_seq_read` 单独做无缓冲顺序读多轮中位数。UI 侧只读缓存，绝不在绘制路径调 WMI/SetupAPI。

**Tech Stack:** Rust 2021 / windows-sys 0.59 / PowerShell 仅用于探测验证（不进入产品）

**Spec:** `docs/superpowers/specs/2026-11-25-disk-info-card-design.md`

## Global Constraints

- 构建目录只认 `C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile`，其他一律禁止。
- `<workspace>/target` 绝对不许存在；cargo 产物固定 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`；禁止 `CARGO_TARGET_DIR` / `--target-dir` 覆盖。
- 无 git：每个任务开始前把要改的文件备份到 `_backup/diskinfo-20261125/`，记录 md5。
- **UI 线程禁止同步调 WMI/SetupAPI**（实测 WMI 首次 159ms）。
- **只读测速，绝不写盘**（用户明确要求别搞崩 U 盘）。
- 新增 UI 元素必须有出现动画，时长 ≤200ms、行程 ≤30px（项目硬约束）。
- 每个任务结束 `cargo check` 绿、`cargo test` 绿。

---

## 文件结构

| 文件 | 职责 |
| --- | --- |
| `crates/zf-shell/src/diskinfo.rs`（新建） | 采集 + 缓存 + 实测顺序读。唯一接触 WMI/SetupAPI 的地方。 |
| `crates/zf-shell/src/lib.rs`（修改） | 注册 `mod diskinfo;` |
| `crates/zf-shell/src/ui/dialogs.rs`（修改） | 属性页「常规」tab 新增硬盘信息行 + `?` 浮层 |
| `crates/zf-shell/src/ui.rs`（修改） | 状态栏选中驱动器时显示精简信息 |
| `crates/zf-shell/src/app.rs`（修改） | 打开驱动器属性时触发后台采集/测速 |

---

### Task 1: `diskinfo.rs` 数据模型与 PCIe 链路采集

**Files:**
- Create: `crates/zf-shell/src/diskinfo.rs`
- Modify: `crates/zf-shell/src/lib.rs`（加 `mod diskinfo;`）

**Interfaces:**
- Produces:
  - `pub struct DiskInfo { media: &'static str, channel: String, form: Option<String>, link: String, seq_read_mbps: Option<u32>, capacity: u64, evidence: Vec<(&'static str, String)> }`
  - `pub fn pcie_link_for_drive(root: &Path) -> Option<(u8, u8)>` — 返回 `(generation, lanes)`
  - `pub fn pcie_gen_name(gen: u8) -> &'static str` — 1→"PCIe 1.0"…5→"PCIe 5.0"

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
mkdir -p _backup/diskinfo-20261125
cp crates/zf-shell/src/lib.rs _backup/diskinfo-20261125/lib.rs.before
md5sum crates/zf-shell/src/lib.rs
```

- [ ] **Step 2: 写失败的测试**

在 `diskinfo.rs` 底部：

```rust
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
}
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 编译失败，`pcie_gen_name`/`channel_text` 未定义。

- [ ] **Step 4: 实现**

```rust
//! 硬盘信息采集：介质 / 通道·协议 / 形态 / 连接方式 / 实测顺序读 / 容量。
//!
//! 全部结果都来自系统 API 且必须缓存：WMI 首次查询实测 159 ms，
//! 绝不能出现在每帧绘制路径上。

use std::path::Path;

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

#[cfg(test)]
mod tests { /* 上面三个测试 */ }
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 3 passed

- [ ] **Step 6: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
ls -d target 2>&1
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.after-task1
```

---

### Task 2: WMI 介质/总线 + 父设备链采集

**Files:**
- Modify: `crates/zf-shell/src/diskinfo.rs`

**Interfaces:**
- Produces:
  - `pub fn probe_drive(root: &Path) -> Option<DiskInfo>` — 采集除速度外的全部字段（后台线程调用）
  - `pub fn usb_chain_has_usb2(root: &Path) -> Option<String>` — 若父链含 2.0 环节，返回该设备描述

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.before-task2
```

- [ ] **Step 2: 写失败的测试（纯逻辑部分）**

```rust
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
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 编译失败，`media_label`/`bus_label` 未定义。

- [ ] **Step 4: 实现**

```rust
/// MSFT_PhysicalDisk.MediaType：3=HDD、4=SSD、0=Unspecified
pub fn media_label(mt: u32) -> &'static str {
    match mt {
        3 => "HDD",
        4 => "SSD",
        0 => "未知介质",
        _ => "其他介质",
    }
}

/// MSFT_PhysicalDisk.BusType：7=USB、11=SATA、17=NVMe、8=RAID
pub fn bus_label(bt: u32) -> &'static str {
    match bt {
        7 => "USB",
        11 => "SATA",
        17 => "NVMe",
        8 => "RAID",
        _ => "未知总线",
    }
}
```

WMI 采集用 `windows-sys` 的 COM 接口（`IWbemLocator` / `IWbemServices`）查询
`root\microsoft\windows\storage:MSFT_PhysicalDisk`，按 `DeviceId` 对应到盘符所在
物理磁盘。实现要点：

- 盘符 → 物理磁盘号：`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`（打开 `\\.\X:` 卷句柄）。
- 物理磁盘号 → `MSFT_PhysicalDisk.DeviceId`。
- 若 WMI 查询失败，`probe_drive` 返回 `None`，UI 降级显示 `DriveClass` 标签。

`usb_chain_has_usb2` 用 SetupAPI 沿 `DEVPKEY_Device_Parent` 逐级上溯，
检查每级 `BusReportedDeviceDesc` 是否含 "USB2.0"/"USB 2.0" 或
`CompatibleIds` 含 `USB\USB20_HUB`。

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 5 passed

- [ ] **Step 6: 真机验证采集结果**

写一个临时单测或用 `--diagnose` 风格输出，打印本机三个盘（D:/E:/F:）的
`probe_drive` 结果，与 §2 的已知事实比对：

| 期望 | 值 |
| --- | --- |
| D: Great Wall | SSD / NVMe / PCIe 3.0 ×4 / 954 GB |
| E: Acer N7000 | SSD / NVMe / PCIe 4.0 ×4 / 932 GB |
| F: VendorC U 盘 | 未知介质 / USB / 29 GB |

任一项不符即视为失败，回到 Step 4 修正。

- [ ] **Step 7: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.after-task2
```

---

### Task 3: 实测顺序读（无缓冲 + 多轮中位数）

**Files:**
- Modify: `crates/zf-shell/src/diskinfo.rs`

**Interfaces:**
- Produces:
  - `pub fn measure_seq_read(root: &Path) -> Option<u32>` — 返回 MB/s
  - `pub struct SpeedCache` + `pub fn speed_cache() -> &'static Mutex<SpeedCache>` — 按「盘符+卷序列号」缓存

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.before-task3
```

- [ ] **Step 2: 写失败的测试（纯算术部分）**

```rust
    #[test]
    fn median_of_odd_sample() {
        assert_eq!(median(vec![100, 300, 200]), 200);
    }

    #[test]
    fn median_of_even_sample_takes_lower_middle() {
        assert_eq!(median(vec![100, 200, 300, 400]), 200);
    }

    #[test]
    fn mbps_is_zero_for_zero_time() {
        assert_eq!(mbps(1024 * 1024, 0), 0);
    }

    #[test]
    fn mbps_matches_expected() {
        // 512 MiB in 512 ms = 1000 MB/s（十进制）
        assert_eq!(mbps(512 * 1024 * 1024, 512), 1000);
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 编译失败，`median`/`mbps` 未定义。

- [ ] **Step 4: 实现纯函数**

```rust
pub fn median(mut v: Vec<u32>) -> u32 {
    if v.is_empty() { return 0; }
    v.sort_unstable();
    v[(v.len() - 1) / 2]
}

/// 字节 / 毫秒 → MB/s（十进制，1 MB = 1,000,000 B）
pub fn mbps(bytes: u64, ms: u64) -> u32 {
    if ms == 0 { return 0; }
    ((bytes as f64 / 1_000_000.0) / (ms as f64 / 1000.0)) as u32
}
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell diskinfo:: 2>&1 | tail -15`
Expected: 9 passed

- [ ] **Step 6: 实现 measure_seq_read**

要点（对应 spec §3.1）：
1. 在 `root` 下找最大的 ≥512 MiB 文件；找不到返回 `None`（**不写临时文件**）。
2. 用 `CreateFileW` + `FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN` 打开。
3. 预热读一次（丢弃结果）。
4. 再跑 3 次，每次读 512 MiB，取 `median`。
5. 结果写入 `speed_cache()`，键 = `(盘符, 卷序列号)`。
6. 卷序列号用 `GetVolumeInformationW` 的第 4 个出参。

⚠ **缓冲区必须按扇区对齐**（无缓冲 I/O 要求）：分配 1 MiB 且按 4096 对齐；
若对齐实现困难，退化用 `FILE_FLAG_SEQUENTIAL_SCAN` 带缓冲读，并在 evidence 里注明
「带系统缓存，读数偏高」。

- [ ] **Step 7: 真机验证**

对 D: 和 E: 各跑一次，与 spec §3.1.1 的量级比对（D: ~1500-1700 MB/s，E: ~1200-1300 MB/s）。
偏差 >50% 视为失败。

- [ ] **Step 8: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.after-task3
```

---

### Task 4: 缓存 + 后台采集接入

**Files:**
- Modify: `crates/zf-shell/src/diskinfo.rs`
- Modify: `crates/zf-shell/src/app.rs`（打开驱动器属性时触发后台采集）

**Interfaces:**
- Produces:
  - `pub fn cached(root: &Path) -> Option<DiskInfo>` — UI 线程只读，缓存未命中返回 `None` 并**不阻塞**
  - `pub fn request(root: &Path)` — 触发后台采集（幂等，已在跑则忽略）

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.before-task4
cp crates/zf-shell/src/app.rs _backup/diskinfo-20261125/app.rs.before-task4
```

- [ ] **Step 2: 写失败的测试**

```rust
    #[test]
    fn cache_miss_returns_none_without_blocking() {
        // 一个从未请求过的路径：cached 必须立刻返回 None。
        let p = Path::new("Q:\\never-probed");
        let t = std::time::Instant::now();
        let r = cached(p);
        assert!(r.is_none());
        assert!(t.elapsed().as_millis() < 50, "cached() must not block");
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell cache_miss 2>&1 | tail -15`
Expected: 编译失败，`cached` 未定义。

- [ ] **Step 4: 实现缓存与后台线程**

```rust
static CACHE: Mutex<HashMap<String, Option<DiskInfo>>> = Mutex::new(HashMap::new());
static INFLIGHT: Mutex<HashSet<String>> = Mutex::new(HashSet::new());

pub fn cached(root: &Path) -> Option<DiskInfo> {
    let key = root.to_string_lossy().into_owned();
    CACHE.lock().ok()?.get(&key).cloned().flatten()
}

pub fn request(root: &Path) {
    let key = root.to_string_lossy().into_owned();
    {
        let mut g = match INFLIGHT.lock() { Ok(g) => g, Err(_) => return };
        if !g.insert(key.clone()) { return; }   // 已在跑
    }
    let p = root.to_path_buf();
    std::thread::Builder::new().name("zf-diskinfo".into()).spawn(move || {
        let info = probe_drive(&p);
        if let Ok(mut c) = CACHE.lock() { c.insert(key.clone(), info); }
        if let Ok(mut g) = INFLIGHT.lock() { g.remove(&key); }
    }).ok();
}
```

`DiskInfo` 需要 `#[derive(Clone)]`。

- [ ] **Step 5: 在打开属性页时触发**

在 `app.rs` 打开驱动器属性的分支（`is_drive_root` 判定处）调用
`crate::diskinfo::request(&view.path)`。

- [ ] **Step 6: 跑测试 + 全量**

Run: `cargo test -p zf-shell cache_miss 2>&1 | tail -10`
Expected: PASS

Run: `cargo test -p zf-shell 2>&1 | tail -10`
Expected: 全绿

- [ ] **Step 7: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/diskinfo.rs _backup/diskinfo-20261125/diskinfo.rs.after-task4
cp crates/zf-shell/src/app.rs _backup/diskinfo-20261125/app.rs.after-task4
```

---

### Task 5: 属性页信息行 + `?` 悬停浮层

**Files:**
- Modify: `crates/zf-shell/src/ui/dialogs.rs`（`draw_properties_content` 的「常规」tab）

**Interfaces:**
- Consumes: `diskinfo::cached`、`DiskInfo` 全部字段

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/ui/dialogs.rs _backup/diskinfo-20261125/dialogs.rs.before-task5
```

- [ ] **Step 2: 写格式化纯函数 + 测试**

```rust
    #[test]
    fn disk_line_formats_all_fields() {
        let info = crate::diskinfo::DiskInfo {
            media: "SSD",
            channel: "PCIe 4.0 ×4 · NVMe".into(),
            form: None,
            link: "直连".into(),
            seq_read_mbps: Some(3120),
            capacity: 954 * 1024 * 1024 * 1024,
            evidence: vec![],
        };
        let s = disk_line(&info);
        assert!(s.starts_with("SSD ("));
        assert!(s.contains("PCIe 4.0 ×4 · NVMe"));
        assert!(s.contains("无法自动识别"));
        assert!(s.contains("实测 3120 MB/s"));
        assert!(s.ends_with(")"));
    }

    #[test]
    fn disk_line_shows_dash_when_speed_unknown() {
        let info = crate::diskinfo::DiskInfo {
            media: "U 盘", channel: "USB".into(), form: None,
            link: "直连".into(), seq_read_mbps: None,
            capacity: 29 * 1024 * 1024 * 1024, evidence: vec![],
        };
        assert!(disk_line(&info).contains("—"));
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell disk_line 2>&1 | tail -15`
Expected: 编译失败，`disk_line` 未定义。

- [ ] **Step 4: 实现 disk_line**

```rust
fn disk_line(info: &crate::diskinfo::DiskInfo) -> String {
    let form = info.form.as_deref().unwrap_or("形态无法自动识别");
    let speed = match info.seq_read_mbps {
        Some(v) => format!("实测 {v} MB/s"),
        None => "—".to_owned(),
    };
    format!("{} ({} | {} | {} | {} | {})",
        info.media, info.channel, form, info.link, speed,
        crate::loader::format_size(info.capacity))
}
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell disk_line 2>&1 | tail -10`
Expected: 2 passed

- [ ] **Step 6: 在常规 tab 绘制该行 + `?` 按钮**

在 `draw_properties_content` 的驱动器分支（`view.is_drive` 为真处）：
- 用 `diskinfo::cached(&view.path)` 取信息；`None` 时显示「正在读取硬盘信息…」。
- 画主行文字 + 行尾 `?` 图标。
- `?` hovered 时用 `egui::Area` 画浮层，逐条列 `evidence`（每行「项 | 值 | 依据」）。
- 出现动画：`anim::fade` + `anim::rise`，`anim::NORMAL`（≤200ms）。

- [ ] **Step 7: 真机验证（需用户配合打开属性页）**

- D:/E: 显示 `PCIe x.0 ×4 · NVMe`、`形态无法自动识别`、实测速度、容量。
- U 盘 F: 显示 USB 链路；若经 2.0 hub 需出现告警。
- `?` 悬停浮层列出全部依据。

- [ ] **Step 8: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/ui/dialogs.rs _backup/diskinfo-20261125/dialogs.rs.after-task5
```

---

### Task 6: 状态栏显示

**Files:**
- Modify: `crates/zf-shell/src/ui.rs`（`draw_status`）

**设计决策（重要）**：状态栏右侧簇已经很满（滑块 + 百分比 + 视图按钮 + 键位提示 + 内存）。
硬盘信息**不塞进右侧簇**，而是放在**左侧计数区之后**，仅当「当前路径是驱动器根」
且 `diskinfo::cached` 命中时显示精简版：

```
954 GB · PCIe 3.0 ×4 · NVMe · 实测 1650 MB/s
```

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/ui.rs _backup/diskinfo-20261125/ui.rs.before-task6
```

- [ ] **Step 2: 写格式化纯函数 + 测试**

```rust
    #[test]
    fn status_disk_text_is_compact() {
        let info = crate::diskinfo::DiskInfo {
            media: "SSD", channel: "PCIe 3.0 ×4 · NVMe".into(), form: None,
            link: "直连".into(), seq_read_mbps: Some(1650),
            capacity: 954 * 1024 * 1024 * 1024, evidence: vec![],
        };
        let s = status_disk_text(&info);
        assert!(s.contains("PCIe 3.0 ×4 · NVMe"));
        assert!(s.contains("实测 1650 MB/s"));
        assert!(!s.contains("无法自动识别"), "status bar must stay compact");
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell status_disk_text 2>&1 | tail -10`
Expected: 编译失败，`status_disk_text` 未定义。

- [ ] **Step 4: 实现**

```rust
fn status_disk_text(info: &crate::diskinfo::DiskInfo) -> String {
    let speed = match info.seq_read_mbps {
        Some(v) => format!(" · 实测 {v} MB/s"),
        None => String::new(),
    };
    format!("{} · {}{}", crate::loader::format_size(info.capacity), info.channel, speed)
}
```

在 `draw_status` 左侧计数之后、右侧簇计算之前插入（仅驱动器根 + 缓存命中）：

```rust
    // 仅当当前标签位于驱动器根且硬盘信息已缓存时显示；不阻塞、不查询。
    let disk_info = tab.map(|x| x.path.clone())
        .filter(|p| zenfile_core::model::is_drive_root(p))
        .and_then(|p| crate::diskinfo::cached(&p));
    if let Some(info) = &disk_info {
        let dt = status_disk_text(info);
        let x = rect.left() + 14.0 + width(p, &s, 11.5) + 18.0;
        let a = anim::fade(d.ctx, "status-disk", true, anim::NORMAL);
        text(p, egui::pos2(x, rect.center().y), Align2::LEFT_CENTER, &dt, 10.5,
             anim::mix(t.text_faint, t.text_sub, a));
        // 右侧簇起点需相应左移 dt 宽度 + 间隔
    }
```

⚠ 插入后必须同步调整 `right_start` 的计算（见 `ui.rs:13194` 附近的注释串），
否则会与内存/键位提示重叠。

- [ ] **Step 5: 跑测试 + 全量**

Run: `cargo test -p zf-shell status_disk_text 2>&1 | tail -10`
Expected: PASS

Run: `cargo test -p zf-shell 2>&1 | tail -10`
Expected: 全绿

- [ ] **Step 6: 真机验证（需用户配合）**

进入 `D:\` 或 `E:\` 根目录，状态栏应出现硬盘信息，且不与右侧元素重叠。

- [ ] **Step 7: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/ui.rs _backup/diskinfo-20261125/ui.rs.after-task6
```

---

### Task 7: 收口 —— 全量验证与文档

**Files:**
- Modify: `docs/performance.md`（若测速读数需归档）或新建 `docs/disk-info.md`

- [ ] **Step 1: 全量测试**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cargo test -p zf-shell 2>&1 | tail -10
ls -d target 2>&1   # 必须不存在
```

- [ ] **Step 2: 重建 dist**

```bash
cargo build --release -p zf-shell 2>&1 | tail -3
python tools/build_dist.py 2>&1 | tail -5
```

- [ ] **Step 3: 真机逐盘验收（需用户配合）**

| 盘 | 期望 |
| --- | --- |
| D: | SSD · PCIe 3.0 ×4 · NVMe · 实测 ~1650 MB/s · 954 GB |
| E: | SSD · PCIe 4.0 ×4 · NVMe · 实测 ~1300 MB/s · 932 GB |
| F: U 盘 | USB · 29 GB · 若经 2.0 hub 显示告警 |

- [ ] **Step 4: 记录结果**

把实测结果写入 `docs/disk-info.md`（新建），含日期、机器、每盘读数、以及
「形态无法识别」「速度是实测非标称」两条说明。

---

## 验收总表

| 要求 | 实现 | 判据 |
| --- | --- | --- |
| 介质 + 通道·协议 + 容量 | Task 1/2 | 三盘与 §2 已知事实一致 |
| 实测顺序读（当前实际速度） | Task 3 | D:~1650、E:~1300 MB/s 量级 |
| 形态诚实标注 | Task 5 | 显示「无法自动识别」，不猜 |
| `?` 悬停判定依据 | Task 5 | 浮层逐条列 evidence |
| 状态栏也显示 | Task 6 | 驱动器根目录出现，不重叠 |
| 普通磁盘也显示 | Task 5/6 | D:/E: 内置盘有信息 |
| 出现动画 | Task 5/6 | ≤200ms |
| UI 线程不查 WMI | Task 4 | `cached()` 单测 <50ms |
| 不写盘 | Task 3 | 只读已有文件，不写临时文件 |
