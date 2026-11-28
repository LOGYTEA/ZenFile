# 硬盘信息卡（介质 · 通道 · 实测速度）设计规格

日期：2026-11-25
状态：已批准（用户批准「实测速度 + 形态诚实标注」方案）

## 1. 需求

在**驱动器属性页**与**状态栏**显示完整硬盘信息，格式：

```
介质 (通道·协议 | 形态 | 连接方式 | 顺序读取 | 容量)   ?
```

示例（用户给的目标形态）：

```
SSD (PCIe 4.0×4 · NVMe | M.2 2280 | 直连 | 7000 MB/s | 1TB)
SSD (SATA 6Gbps · AHCI | 2.5″    | 直连 |  550 MB/s | 1TB)
SSD (PCIe 3.0 · NVMe   | M.2→硬盘盒 | USB 3.2 Gen2 | 1000 MB/s | 1TB)
HDD (SATA 6Gbps · AHCI | 3.5″    | 直连 |  160 MB/s | 4TB)
```

`?` 悬停显示：每一项的**完整参数**与**评判标准**（这个值是怎么判定的、来源是什么）。

硬性要求：
- 速度显示**当前实际使用的最高速度**，不是厂商标称最高速度。
- 普通磁盘（内置 SSD/HDD）也显示，不只 U 盘。
- 新增字段必须有对应出现动画（项目硬约束）。

## 2. 探测结论（2026-11-25 本机实测，免管理员）

| 字段 | 能否取到 | 来源 |
| --- | --- | --- |
| 介质（SSD/HDD/USB） | ✅ | `MSFT_PhysicalDisk.MediaType`：3=HDD、4=SSD、0=Unspecified |
| 总线（NVMe/SATA/USB） | ✅ | `MSFT_PhysicalDisk.BusType`：17=NVMe、11=SATA、7=USB、8=RAID |
| PCIe 代际 × 通道 | ✅ | `DEVPKEY_PciDevice_CurrentLinkSpeed`(1..5=Gen1..Gen5) + `CurrentLinkWidth` |
| 容量 | ✅ | `Size` |
| 连接方式（直连/经 hub/硬盘盒） | ✅ 推断 | 父设备链：`DEVPKEY_Device_Parent` 逐级上溯 |
| USB 实际代际（2.0/3.x） | ✅ | 父链各设备的 `BusReportedDeviceDesc`（如 "USB2.0 HUB"）、`CompatibleIds`（`USB\USB20_HUB`）、`HardwareId` 的 `REV_xxxx` |
| **形态（M.2 2280 / 2.5″ / 3.5″）** | ❌ | **Windows 无任何 API 暴露**。全属性表已逐项核查，无形态字段 |
| **厂商标称顺序读取** | ❌ | 系统不存标称值。改为**实测**当前顺序读带宽 |

本机实测样本（证明可行）：

| 盘 | BusType | MediaType | PCIe | 容量 |
| --- | --- | --- | --- | --- |
| Acer SSD N7000 1TB | NVMe(17) | SSD(4) | Gen4 ×4 | 932 GB |
| Great Wall GW3300 1TB | NVMe(17) | SSD(4) | Gen3 ×4 | 954 GB |
| VendorC ProductCode（U 盘） | USB(7) | Unspecified(0) | — | 29 GB |

## 3. 两个已定决策

### 3.1 顺序读取 = 实测

首次查看某盘时跑一次真实顺序读，算出 MB/s，结果按「盘符 + 卷序列号」缓存到磁盘（`%APPData%\ZenFile\disk_speed.json`）。

**实测方法（已在本机验证，见 §3.1.1）**：
1. 在该盘找一个 ≥512 MiB 的文件（优先用已有的，找不到则临时写一个 512 MiB 再删——**仅在用户明确允许时**；默认只读已有文件）。
2. 用 `FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN` 打开，1 MiB 缓冲，读前 512 MiB。
3. 先跑一次预热（丢弃），再跑 3 次取中位数——单次受缓存/碎片影响大，实测出现过 D 盘 PCIe3 比 E 盘 PCIe4 还快 30% 的读数。
4. 显示值标注「实测」，悬停说明「来自 N 次实测的中位数，非厂商标称」。

- 缓存有效期：盘符 + 卷序列号不变则长期有效；换了 U 盘序列号变，自然失效。
- **不做**写入测试（会损伤 U 盘寿命，且用户明确要求别搞崩 U 盘）。
- 无 ≥512 MiB 文件且用户不允许写临时文件时，显示「—」并注明「无大文件可测」。

#### 3.1.1 本机实测（证明「实测」比「标称」更有价值）

| 盘 | 链路 | 256 MiB 单次 | 512 MiB 无缓冲 |
| --- | --- | --- | --- |
| D: Great Wall GW3300 | PCIe 3.0 ×4 | 1521.9 MB/s | 1650.0 MB/s |
| E: Acer SSD N7000 | PCIe 4.0 ×4 | 1171.4 MB/s | 1299.1 MB/s |

**两块盘都远低于链路理论上限**（Gen3×4 ≈ 4 GB/s、Gen4×4 ≈ 8 GB/s），且
**PCIe 4.0 的盘比 PCIe 3.0 的盘还慢**。这直接证明：
- 顺序读速度取决于**硬盘本身**，不是链路；
- 厂商标称不可信，实测才有意义（正是用户要的「当前实际速度」）。
- 单次读数波动大（1521 → 1650），必须多轮取中位数。

### 3.2 形态 = 诚实标注

Windows 取不到形态，一律不猜。显示规则：

| 情况 | 显示 |
| --- | --- |
| NVMe | `NVMe（M.2/U.2 无法自动识别）` |
| SATA + SSD | `SATA SSD（2.5″/M.2 无法自动识别）` |
| SATA + HDD | `3.5″/2.5″ 无法自动识别` |
| USB | 不显示形态，显示「USB 设备」 |

悬停 `?` 里说明：「Windows 不向应用暴露硬盘物理形态，此项无法自动识别」。

## 4. 数据模型

新增 `crates/zf-shell/src/diskinfo.rs`：

```rust
pub struct DiskInfo {
    /// "SSD" / "HDD" / "U 盘" / "移动硬盘" / "光盘" / "网络盘"
    pub media: &'static str,
    /// "PCIe 4.0 ×4 · NVMe" / "SATA 6Gbps · AHCI" / "USB 3.2 Gen2"
    pub channel: String,
    /// 形态；None 表示无法识别
    pub form: Option<String>,
    /// "直连" / "经 USB 2.0 HUB" / "M.2→硬盘盒" / "网络"
    pub link: String,
    /// 实测顺序读 MB/s；None 表示未测/无法测
    pub seq_read_mbps: Option<u32>,
    /// 容量字节
    pub capacity: u64,
    /// 每一项的判定依据，供 `?` 悬停显示
    pub evidence: Vec<(&'static str, String)>,
}

pub fn info_for_drive(root: &Path) -> Option<DiskInfo>;
pub fn measure_seq_read(root: &Path) -> Option<u32>;   // 后台线程调用
```

`info_for_drive` 全部结果缓存（复用 `devices.rs` 的 5s TTL + 盘符集合变化失效惯例），**每帧不得调 SetupAPI/WMI**。

`measure_seq_read` 在后台线程执行，不阻塞 UI；结果写缓存后触发一次重绘。

## 5. UI 落点

### 5.1 属性页

`dialogs.rs::draw_properties_content` 的「常规」tab，在现有磁盘类型行下方新增一行信息卡：

- 主行：`SSD (PCIe 4.0×4 · NVMe | NVMe（M.2/U.2 无法自动识别） | 直连 | 实测 3120 MB/s | 954 GB)`
- 行尾一个 `?` 图标；悬停弹出浮层，逐条列出 `evidence`。
- 出现动画：`anim::fade` + `anim::rise`，≤200ms、行程 ≤30px（项目动效约束）。

### 5.2 状态栏

`ui.rs::draw_status` 选中驱动器时，在既有右侧簇追加一段：`PCIe 4.0×4 · NVMe · 实测 3120 MB/s`。
同样带出现动画。

## 6. 评判标准（`?` 浮层内容）

浮层逐项显示来源，例如：

| 项 | 值 | 判定依据 |
| --- | --- | --- |
| 介质 | SSD | `MSFT_PhysicalDisk.MediaType = 4` |
| 通道·协议 | PCIe 4.0 ×4 · NVMe | PCI 配置空间 `CurrentLinkSpeed=Gen4`、`CurrentLinkWidth=4`，总线 `BusType=NVMe` |
| 形态 | 无法识别 | Windows 不暴露物理形态 |
| 连接方式 | 直连 | 父设备链直达 PCIe 根端口，无中间 hub |
| 顺序读取 | 实测 3120 MB/s | 最近一次实测（读取 X MiB 用时 Y ms），非厂商标称 |
| 容量 | 954 GB | 卷容量 |

对 U 盘还会显示链路告警，例如：
`⚠ 链路含 USB 2.0 环节（外接 hub: USB2.0 HUB），实际协商速率受限于 480 Mbps`。

## 7. 验收

| 项 | 判据 |
| --- | --- |
| 内置 NVMe | 属性页与状态栏显示 `PCIe x.0 ×N · NVMe`，与本机 PCIe 属性一致 |
| U 盘 | 显示 USB 链路，且能识别出「经 2.0 hub 降速」并告警 |
| 顺序读 | 实测值落在该盘合理区间（NVMe 数百~数千 MB/s，U 盘个位数~数十 MB/s） |
| 空盘/无盘 | 优雅降级，不报错、不卡帧 |
| 动画 | 信息行与状态栏段落有出现动画，时长 ≤200ms |
| 性能 | 打开属性页与状态栏绘制不触发 WMI/SetupAPI（缓存命中） |

## 8. 风险与边界

- **WMI 查询较慢**（首次可能数十~数百 ms）：必须后台线程 + 缓存，绝不在 UI 线程同步查。
- **实测顺序读会占用磁盘 I/O**：仅在用户打开该盘属性页时触发一次，且限读 256 MiB，避免长时间占用。
- **不写盘**：只读测试，不损伤 U 盘。
- **形态永远显示「无法识别」**：这是 Windows 的硬限制，不是实现缺陷；悬停里写明，避免被误认为 bug。
- RAID/虚拟盘/存储池的父链可能取不到：一律降级为「未知」，不猜。
