# ZenFile 性能 / USB 设备信息 / 云盘插件 — 设计规格

日期：2026-11-24
状态：待评审

## 0. 背景与拆分

用户提出五项需求，分属三个互相独立的子系统。一次全做会让每项都无法验证，因此拆成三个子项目，各自走「规格 → 计划 → 实现 → 验证」。

| 子项目 | 覆盖需求 | 优先级 |
| --- | --- | --- |
| 1. 性能 | Win+E / 启动响应、文件操作速度、跨盘（SSD/HDD/U 盘）传输速度 | 先做 |
| 2. 设备信息 | U 盘当前协商 USB 等级与理论峰值速率；普通磁盘也显示总线信息 | 次之 |
| 3. 云盘插件 | 10 个网盘登录 + 浏览 + 下载 | 最后（最大件） |

本文档给出三者的整体设计与边界，其中子项目 1 细化到可出实现计划的程度；子项目 2、3 在各自启动时再展开为独立规格。

## 1. 全局约束

- 构建目录只认 `dist/ZenFile`；`<workspace>/target` 绝对不许存在，cargo 中间产物固定落在 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`。
- 界面操作验证只用桌面操作技能（真实鼠标键盘），不用脚本模拟；只读手段（日志、`GetWindowRect` 采样、帧诊断）仅用于取证。
- 新增功能必须有对应动画（子项目 2、3 涉及 UI 时适用）。
- 云盘参考项目 YunX 为 Android/Kotlin、AGPL-3.0：**只借鉴能力清单与接口思路，不复制代码**。不复刻「解析分享链接、绕过限速」那套（其 README 自述百度部分可能导致账号风控）。

## 2. 子项目 1：性能

### 2.1 目标与非目标

目标：
1. 量化「按 Win+E → 窗口可交互」的端到端耗时，并消除其中的同步阻塞点。
2. 提升文件复制/移动吞吐，重点是此前未覆盖的场景（跨盘、U 盘、网络盘、大量小文件）。
3. 消除传输期间 UI 线程的卡顿来源。

非目标：
- 不重写 `fs_stream.rs` 的目录枚举管线（已是有界流式、后台线程、4ms 批刷新，符合既有红线）。
- 不改缩略图/图标缓存预算。
- 不动窗口缩放的帧外轮询方案（另有专门记录，已明确边界）。

### 2.2 现状事实（已取证）

| 事实 | 位置 |
| --- | --- |
| 多文件走生产者/消费者队列，N worker，每 worker 一个 `sync_channel(128)` | `ops.rs:331` `OpQueue`、`ops.rs:1003` `dispatch` |
| 单文件先试 `rename`，失败回退复制任务 | `ops.rs:1087` `copy_or_move`、`ops.rs:1091` |
| 单文件复制走 `CopyFileExW`；≥64 MiB 且同卷时按 4 MiB×最多 8 线程分段并行 | `ops.rs:682-685` `PARALLEL_MIN`/`SEGMENT_TARGET`/`CHUNK`/`MAX_WORKERS` |
| 并行分段对 `DRIVE_REMOTE`(4) / `DRIVE_CDROM`(5) 关闭 | `ops.rs:686-689`、`ops.rs:808` `GetDriveTypeW` |
| 已有实测基准库 `op_bench.json`，按分桶记录策略吞吐，Auto 模式据此选策略 | `ops.rs:65` `mod autopilot`、`ops.rs:117` `best`、`ops.rs:132` `choose` |
| 进度回调每个 chunk 做一次原子累加，**无节流** | `ops.rs:701` `on_progress`、`ops.rs:728-735` |
| `submit()` 在 **UI 线程**同步 `metadata` 前 64 项 | `ops.rs:377-397` `SAMPLE=64` |
| 队列 `pending` 上限 32，`max_active=4` | `ops.rs:379`、`ops.rs:331` |
| 启动：单实例互斥 → 急切加载 core/plugins DLL → 读 state.json → 加载 3 个字体 → `App::new` | `lib.rs:184/196/206/282/283` |
| Win+E 走常驻 `--agent` 进程的 `WH_KEYBOARD_LL` 低级键盘钩子 | `pickagent.rs:407`（回调 `380`）、`pickagent.rs:468` |
| 唤起已有实例：`%TEMP%\zenfile-ipc\<pid>\*.tab` 文件投递 + `FindWindowW("ZenFile")` | `app.rs:618-644`、`tray.rs:284-310` |
| 通用热键 `RegisterHotKey` + `WM_HOTKEY`，默认 Ctrl+Alt+O | `pickagent.rs:479`、`pickagent.rs:490` |
| 帧诊断：`ZF_FRAME_DIAG=1` 写 `%TEMP%\zenfile-frame-diag.txt` | `perf` 模块（既有） |
| 仓库内**无**任何可引用的性能基准数据 | `docs/performance.md` §0 |

### 2.3 设计：先测量，再动刀

这是硬性顺序。`docs/performance.md` §0 已写明仓库内没有基准数据，且此前「只量局部就报修好」已被明确否定。因此阶段一**只加测量、不改行为**。

#### 阶段 1：测量（不改功能）

新增一个独立的测量入口 `zenfile_bench`（`crates/zf-shell` 内的一个 `--bench` 子命令或独立 bin，二选一在计划阶段定），输出结构化结果到 `%TEMP%\zenfile-bench.json`。

测量项：

| 指标 | 方法 | 判据 |
| --- | --- | --- |
| Win+E 端到端 | 代理收到钩子 → 投递 IPC → 主窗口收到 → 首帧可见，各点用 `QueryPerformanceCounter` 打点 | 给出 p50/p90，拆出各段占比 |
| 冷启动到首帧 | 进程创建 → 首帧 present | p50 |
| 单文件复制吞吐 | 1 个 4 GiB 文件：同盘、跨盘（SSD→SSD）、SSD→U 盘 | MB/s |
| 大量小文件吞吐 | 2000 个 4 KiB 文件：同盘、跨盘 | files/s + MB/s |
| 传输期间 UI 帧间隔 | `ZF_FRAME_DIAG` 同时开启 | p50/p99 帧间隔 |

基线记录为「测量日期 + 机器 + 介质」三元组，写入 `docs/performance.md` 的新章节，标明是实测而非设计常量。

#### 阶段 2：按基线结果改（候选，需基线数据确认后才动手）

候选改动按证据强度排序：

1. **`submit()` 的 UI 线程 metadata 采样**（`ops.rs:387`）
   现状：UI 线程对前 64 项逐个 `metadata`，网络盘/休眠盘上单次可达数十毫秒。
   改法：把采样挪进 worker 首帧，`submit` 只登记条目数；进度先显示「正在统计」再切到真实总量。
   风险：首帧总量显示从「近似值」变成「未知」，需 UI 文案配合。

2. **进度回调节流**（`ops.rs:728`）
   现状：每 chunk 一次 `fetch_add` + `load` + `store`；4 MiB chunk 下大文件约每几十毫秒一次，本身不重，但多 worker × 多文件叠加后 UI 每帧读多次。
   改法：回调内只累加本地计数，按时间窗（约 16ms）才写共享原子量。
   风险：进度条更新粒度变粗，需确认不影响观感。

3. **跨盘/U 盘/网络盘的策略分档**（`ops.rs:686-689`、`ops.rs:808`）
   现状：并行分片仅对「单文件 + 非 REMOTE/CDROM」启用；U 盘（`DRIVE_REMOVABLE`）当前走单流。
   改法：把 `GetDriveTypeW` 的结果和 `devices::classify` 的 `DriveClass` 一起纳入 `autopilot` 分桶，U 盘单独分桶；是否开并行由该桶的**实测数据**决定，而不是预设。
   风险：U 盘随机读性能差，盲目并行可能更慢——所以必须先有该桶的实测记录（`autopilot` 已有此机制）。

4. **小文件批量的 worker 上限**（`ops.rs` 启发式 1~8）
   现状：`effective_thread_limit` 启发式。
   改法：让 `autopilot` 的 `batch_scale`（few/mid/many）也参与决定 worker 数，用实测历史而非固定值。

### 2.4 验收方式

- 每个候选改动：改前用阶段 1 同一脚本测，改后再测，给出前后数字对照表。
- 数字必须带「在哪个介质、哪个状态量的」；异常大的读数先怀疑测量方法。
- UI 帧率只在传输期间量，不与空闲态混比。

### 2.5 风险与回滚

- 测量代码本身可能影响被测对象 → 用编译期 feature 或独立 bin 隔离，不进入正常启动路径。
- 每个候选改动独立提交、独立可回滚；不做「一次性大改」。
- 若基线显示某候选无收益，则不做该候选，并在 `docs/performance.md` 记录「实测无收益」。

## 3. 子项目 2：USB 等级与峰值速率

### 3.1 目标

在**驱动器属性页**和**状态栏**显示：
- U 盘 / 移动硬盘：当前协商的 USB 版本与速率（如「USB 3.2 Gen1 · 5 Gbps」），以及理论峰值速率。
- 普通磁盘：总线类型（如「NVMe」「SATA」），不含 USB 速率。

### 3.2 现状事实

- `devices.rs` 已有 `DriveClass`（`Fixed`/`UsbFlash`/`UsbDisk`/`Optical`/`Network`/`Ramdisk`/`Removable`/`Unknown`）与 `classify(path)`，已用 `IOCTL_STORAGE_QUERY_PROPERTY` 取存储总线类型区分 USB 外接硬盘与内置盘。
- `sysinfo.rs:401` `drive_type_label` 已把 `DriveClass` 与卷标拼成显示串。
- 属性页 `ui.rs:13402` → `dialogs.rs:3015 draw_properties_window`。
- 状态栏 `ui.rs:13108 draw_status`。
- 缺：USB **协商速率**。标准路径是 SetupAPI 枚举 USB 根集线器（GUID `f18a0e88-c30c-11d0-8815-00a0c906bed8`），对每个端口发 `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX`（`0x00220490`），读回 `Speed` 枚举（0=Low 1.5M / 1=Full 12M / 2=High 480M / 3=Super 5G / 4=SuperPlus 10G+）。
- 本机已实测：SetupAPI 枚举到 5 个 `USB Root Hub (USB 3.0)`，接口可正常打开；因当前未插 U 盘，端口连接态全为 0，速率值需插盘后验证。

### 3.3 设计

新增 `crates/zf-shell/src/usb.rs`：

- `pub fn port_speed_for_drive(root: &Path) -> Option<UsbLink>`：盘符 → 卷 → 物理磁盘 → 其 USB 父设备 → 所在集线器端口 → `Speed`。
- 结果结构 `UsbLink { generation: &'static str, gbps: f32, source: SpeedSource }`，`generation` 用 USB-IF 现行命名（`USB 3.2 Gen1`/`Gen2`/`USB 2.0 High-Speed` 等），`gbps` 为**理论峰值**，UI 必须标明「理论」，不冒充实测吞吐。
- 全部结果缓存（复用 `devices.rs` 的缓存惯例：盘符集合变化或 TTL 到期才重查），`draw_this_pc` 每帧不得调用 SetupAPI。
- 非 USB 设备返回 `None`，属性页改显示 `DriveClass` 对应的总线类型。

UI 落点：
- 属性页：在「类型」行下方新增「接口」行。
- 状态栏：选中磁盘时在既有右侧簇追加一段（`draw_status` 内），格式「USB 3.2 Gen1 · 5 Gbps 理论」。
- 新增字段要有对应出现动画（按项目硬约束），沿用 `anim::fade`。

### 3.4 验收

- 插一个 USB 3.x U 盘，属性页与状态栏均显示正确档位；插 USB 2.0 设备显示 480 Mbps。
- 普通 NVMe 盘显示总线类型且不出现 USB 字样。
- 无盘/未插时优雅降级，不报错、不卡帧。
- 因需真实硬件，验证前须由用户确认可插拔设备。

### 3.5 风险

- 盘符 → 物理磁盘 → USB 端口的映射在 RAID / 虚拟盘 / 多路径下可能取不到 → 一律 `None` 降级。
- 集线器端口遍历上限需设防（端口数异常时不死循环）。

## 4. 子项目 3：云盘插件

### 4.1 范围与登录方式

10 个网盘，按登录能力分两批：

| 批次 | 网盘 | 登录方式 |
| --- | --- | --- |
| 第一批（账号密码直连） | 123 云盘、蓝奏云、蓝奏云优享版、迅雷网盘、光鸭云盘 | 账号密码（迅雷/光鸭另支持短信验证码） |
| 第二批（浏览器 Cookie） | 夸克、UC、百度、139（和彩云）、115 | 系统默认浏览器打开登录页 → 用户登录 → 复制 Cookie 粘贴回 ZenFile |

说明：夸克/UC/百度/139/115 的登录页有滑块或验证码，逆向其登录接口不可靠且会随改版失效，因此不做「账号密码直连」；统一走浏览器 Cookie，**不依赖 WebView2**（用户环境可能未安装）。

### 4.2 架构决策

**放在 `zf-shell` 做一等模块，不进 `zenfile_plugins.dll`。**

理由（已取证）：
- `zf-plugins` 是 `cdylib`，设计上只做纯本地变换（reader/archive/openwith/shellint），**全无网络 IO**。
- 宿主侧已有可复用的 WinHttp 封装（`ai.rs:602`）与长任务进度框架（`ops.rs:250 Progress`、`ops.rs:331 OpQueue`）。
- 云盘的「网络 + 长耗时 + 进度 + 取消」三要素都落在宿主侧，塞进插件 DLL 反而要新造一套跨 DLL 的进度回调。

模块布局：

```
crates/zf-shell/src/cloud/
  mod.rs        云盘注册表、统一 trait
  provider.rs   trait Provider { login, list, stat, download_url }
  http.rs       基于 WinHttp 的 GET/POST + Range 分片 + Cookie 注入
  creds.rs      凭证存储（DPAPI 加密落盘）
  ui.rs         云盘页、登录对话框、Cookie 粘贴框
```

虚拟路径 `::{ZENFILE-CLOUD}:<provider>/<remote path>`，与现有 `::{ZENFILE-READER}` / `::{ZENFILE-ARCHIVE}` 同构，复用宿主的路由与列表渲染。

### 4.3 依赖约束

`Cargo.lock` 中**没有** `reqwest`/`ureq`/`isahc`。新增 HTTP 客户端有两种选择，计划阶段定：
- A. 扩展现有 WinHttp 封装（零新依赖，但需自己实现 Range 分片、重定向、gzip）。
- B. 引入 `ureq`（纯 Rust、阻塞式、轻量，与本项目同步线程模型契合）。

倾向 B，但需评估体积增量（`opt-level="z"` + LTO 下应可接受）。`base64`、`serde_json` 已在锁内可直接用。

### 4.4 下载与进度

- 下载复用 `OpQueue`/`Progress`，新增 `OpKind::Download`。
- 断点续传：`Range` 分片 + 任务持久化（请求头、分片规划），参考 YunX 的「任务保存请求头与固定分片规划」思路，自行实现。
- 并发上限与分片大小按 `autopilot` 同款实测机制调优，不预设。

### 4.5 凭证安全

- 账号密码**不落盘明文**；Cookie/JWT 用 Windows DPAPI（`CryptProtectData`，当前用户作用域）加密后存 `%APPDATA%\ZenFile\cloud\`。
- 不实现「导出加密备份」这类额外能力（YunX 有，本规格不做，避免扩大攻击面）。

### 4.6 验收

每个网盘逐项过：能登录 → 能列出根目录 → 能进入子目录 → 能下载单文件且字节数一致 → 能取消 → 能断点续传。10 个逐个给结论，不允许「测了一个推断全部」。

### 4.7 风险

- 网盘接口属非公开 API，改版即失效；每个 provider 需独立可禁用，避免一个坏掉拖垮整页。
- 百度有账号风控风险，UI 必须显式提示。
- AGPL 传染：不得复制 YunX 代码，只按能力清单自行实现。

## 5. 交付顺序

1. 子项目 1 阶段 1（测量）→ 产出基线 → 评审基线。
2. 子项目 1 阶段 2（按基线改）→ 每项前后对照。
3. 子项目 2（USB）→ 需用户配合插拔设备验证。
4. 子项目 3（云盘）→ 第一批 4~5 个跑通后再铺第二批。

每个子项目完成时更新 `docs/performance.md` / 新增对应文档，并同步项目记忆。
