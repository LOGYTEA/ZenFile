# 性能与资源预算

## 0. 先说边界：设计预算不是实测

**§1–§5 是代码中的设计常量、阈值与预算，不是性能实测；§6 是 2026-11-24 的真机测量记录。** 两组数字不能混用。测量基础设施建立前的核查结果：

- 无 `benches/` 目录、无 `*bench*` 文件、无 `criterion` 依赖、无 `#[bench]`、无归档的基准报告（JSON/CSV/Markdown 均无）。
- `Cargo.lock` 中没有 `criterion`。
- 源码中带「实测」字样的内容均为**定性描述**或**历史缺陷观察**，例如 `zf-shell/src/anim.rs` 注释记录了修复前「菜单打开时单核约 90%」的自持重绘问题，`sysbackdrop.rs` 注释记录「DWM 每帧采样导致拖动掉帧」，`portable.rs` 记录 MTP 属性键的兼容性事实。这些既不是产品性能基准，也没有附带硬件、负载与测量方法。
- 运行时字段 `built_ms` / `elapsed_ms`（索引重建耗时）、安装器完成页「耗时 X.X 秒」是**动态遥测值**，仓库中没有它们的实测记录。

因此 §1–§5 的数字只用于说明「系统被约束在什么范围内」，**不得转述为「实测达到 X」**；§6 的读数必须连同介质、缓存状态和测量路径一起引用。发布物的体积数字来自 `manifest.json`，属于可复核的构建产物事实。

> 另一处需要澄清的差异：`dist/ZenFile/config/defaults.json` 中 `enumeration_batch_ms = 16`（约 60 fps 的帧预算口径），而 `zf-core/src/fs_stream.rs` 的实际常量 `BATCH_FLUSH_MS = 4`。宿主代码**不读取** `defaults.json`（全仓检索无引用），该文件是发版脚本写入的说明性默认配置副本。**实际枚举 flush 以源码的 4 ms 为准**，其余项（20,000 / 100 / 1.5 MiB / 8 MiB / 64 MiB / 4 路 / 45 s）与源码一致。

---

## 1. 三条设计红线

| 红线 | 具体做法 | 反例（代码里明确禁止） |
| --- | --- | --- |
| 内存有上界 | 每个缓存按字节 LRU 淘汰；单目录 20,000 条上限；`sync_channel(6)` 限制在途批次 | `fs_stream.rs` 模块头明确写「不 `collect::<Vec<_>>()`」，避免一次性把整个 `read_dir` 装进内存 |
| UI 线程不做 I/O | 枚举、复制、回收站、哈希、空间扫描、索引、光栅化、视频解码均在后台线程或独立 DLL | `archive.rs` 注释记录旧实现 `std::fs::read` 整包读入会「吃掉同等内存并卡死」，已改为只读中央目录 |
| 只画看得见的 | `show_rows` 虚拟列表；排序只重排 `Vec<usize>` 索引 | 不克隆 `Entry`、不为不可见行构建 widget |

---

## 2. 设计常量总表

### 2.1 目录枚举与列表（`zf-core`）

| 常量 | 值 | 位置 | 含义 |
| --- | --- | --- | --- |
| `MAX_ENTRIES` | 20,000 | `model.rs` | 单目录硬上限，超出标 `truncated` |
| `CHANNEL_CAP` | 6 | `fs_stream.rs` | `sync_channel` 容量，即最多 6 个在途批次 |
| `BATCH_ITEMS` | 100 | `fs_stream.rs` | 每批条目数 |
| `BATCH_FLUSH_MS` | 4 | `fs_stream.rs` | 批未满时的强制 flush 时间窗 |
| worker 栈 | 256 KiB | `fs_stream.rs` | 每个枚举线程，一次一个线程 |
| metadata 系统调用 | 1 次/条目 | `fs_stream.rs` | 旧路径为 2 次，注释说明大目录会「几秒空白」 |
| `MAX_DIRS` / `MAX_RESULTS` / `MAX_DEPTH` | 300 / 4,000 / 8 | `model.rs::recursive_search` | BFS 递归搜索上限 |
| `HISTORY_CAP` | 64 | `model.rs` | 每标签前进/后退历史 |
| 路径参数上限 | 64 KiB | `lib.rs` | C ABI 拒绝超长路径 |
| 排序 | `sort_unstable_by` 于 `Vec<usize>` | `model.rs::reindex` | 不克隆条目；文件夹恒优先 |

取消机制：`AtomicBool`（`Ordering::Relaxed`）+ generation 双重失效，stale 批次在 `pump()` 中直接丢弃。**没有枚举超时、没有重试与退避**；`dir_stamp()` 只取目录 `len + mtime` 秒级戳，不启用递归 watcher。

### 2.2 缓存与字节预算（`zf-shell` / `zf-media`）

| 缓存 / 预算 | 值 | 淘汰策略 | 位置 |
| --- | --- | --- | --- |
| 缩略图缓存 | 6 MiB | 按字节 LRU | `thumbs.rs` |
| 缩略图队列 / 在途 | 8 / 2 | 有界 `sync_channel`，单 worker | `thumbs.rs` |
| 单张图片解码上限 | 64 MiB | 超限拒绝 | `thumbs.rs` |
| 彩色图标纹理 | 1.5 MiB（1,536 KiB） | 按 (图标, 尺寸, 颜色) 字节 LRU | `coloricons.rs` |
| 单色图标纹理 | 固定小预算 | 同上 | `monoicons.rs` |
| 预览缓存 | 8 MiB | 仅物化选中项，切换选择即驱逐 | `preview.rs` |
| 卷标缓存 | 最多 26 个盘符 | 整体 5 s TTL 清空（**非 LRU**） | `model.rs::label_cache` |
| 哈希缓存 | 2,000 条 | 按 (size, mtime) 失效 | `app.rs` |
| 插件内存配额 | 64 MiB | **仅登记，未强制核算** | `plugins.rs` / `zf-plugins/src/lib.rs` |
| 自定义背景纹理 | 单张 ≤1 MiB | 3 档分辨率降级 | `backdrop.rs` |
| 动画状态 | 每类 320 条，最大 8 s | 每 1 s prune | `anim.rs` |

`zf-media` 自身的硬护栏：ABI 入参 ≤16 MiB、图标渲染 `px.clamp(12,256)`、图片预览最大边 1,024 px、HBITMAP 像素数 ≤4,194,304、文本 mmap 窗口 64 KiB / 输出截断 8 KiB。图片预览在返回前 `drop(full)` 掉全分辨率缓冲。

### 2.3 并发与后台线程

| 组件 | 并发模型 |
| --- | --- |
| 目录枚举 | 每次 `start()` 新起一个线程 `zenfile-enum-{tab_id}`，栈 256 KiB |
| 文件操作 | 每任务一个 worker，队列最大并发 2 / 4 / 8 路（默认 4），`AtomicU64` 进度 |
| 缩略图 | 单后台线程 `zenfile-thumbs`，栈 256 KiB，最多 2 个在途请求 |
| 媒体 DLL | `video_preview` / `file_icon` 私有句柄；视频背景线程约 15 Hz |
| 回收站 / 空间分析 / 压缩 / 属性 / 占用检测 | 后台线程 + `Arc<Mutex<...>>` 结果槽 |
| 托盘 | 独立 Win32 消息循环线程 |
| pick agent | 无窗口消息循环，`SetTimer(1500ms)` 轮询开关 |
| 跨窗口标签 | 文件 IPC（`%TEMP%\zenfile-ipc\<pid>\*.tab`），不用钩子 |

**不存在的东西**：无 `tokio` / `async fn` / `.await`、无线程池、无 `RwLock` / `Condvar` / `Semaphore`。`zf-core` 全库只用 `Mutex` + `OnceLock`，`fs_stream` 用 `AtomicBool` / `AtomicU64` + `sync_channel`。文件操作的 6 个 C ABI 原语是同步阻塞的，异步化由宿主完成。

### 2.4 重绘、动画与节流（`zf-shell/src/app.rs` / `anim.rs`）

| 场景 | 心跳间隔 |
| --- | --- |
| 托盘菜单 | 16 ms |
| 弹层 | 90 ms |
| 挂起到托盘 | 200 ms |
| 热备用就绪（隐藏预热窗口） | 300 ms（未就绪 16 ms） |
| busy（含后台任务） | 90 ms（后台窗口 120 ms） |
| 普通空闲 | 90 ms |
| 窗口失焦 | 200 ms |

其它节流：状态保存 1,500 ms、目录监视 1,200 ms、搜索防抖 400 ms、编辑器实时保存 400 ms、IPC 350 ms、回收站 1,500 ms、索引状态 500 ms、watch_pending 320 ms、材质环境探测 30 s、系统背板前提检测缓存 1 s、缩略图目录 mtime 检查 1,500 ms。

动画时长：FAST 0.10 / HOVER 0.13 / NORMAL 0.20 / SLOW 0.30 s；`AnimStore::with()` 只在 busy 时请求 `request_repaint_after(16ms)`；菜单关闭动画 150 ms、4 帧后清理；弹层预热 2 帧隐藏绘制。

**另一个已修复的自持重绘问题**：隐藏的热备用窗口曾按 `hot_mode => 16 ms` 满帧空转，实测静置 5 秒消耗 4.77 秒 CPU（约单核 96%）；切换命令本来就由 `hotwindow::CommandWatcher` 命中时主动 `request_repaint()`，因此就绪后把心跳放宽到 300 ms，实测降为 0.00 秒。

**一个已修复的自持重绘问题**：`enter` / `since_change` 的 stagger 入场动画原本会让 `busy` 永不收敛，形成「请求重绘 → 下一帧又 busy」的 60 fps 自持循环（源码注释记录的历史观察值为单核约 90%）。现在两者都有 **0.9 s 硬收敛上限**，正常入场在 0.3 s 内结束。这是代码层的结构性修复，不是性能基准。

### 2.5 ABI 缓冲区与批处理

| 项 | 值 |
| --- | --- |
| 通用变长 JSON 缓冲 | 4 MiB |
| 阅读器 | 32 MiB；解码上限 4 MiB |
| 压缩包列表 | 起始 1 MiB，上限 64 MiB |
| 打开方式 `ow_sized_bytes` | 起始 4,096 B |
| 变长返回契约 | 缓冲不足返回 `-(所需字节数)`，宿主扩容重试 |
| 哈希单遍读块 | 64 KiB（三种摘要共用） |
| 空间扫描 | 60,000 节点 / 深度 12 / 42 个 tile，缓存 TTL 600 s |
| 索引 | 500,000 条目（可配上限 4,000,000）、深度 8、结果 200、倒排上限 12,000,000 |
| Toast | 最多 4 条，存活 5 s，淡出 4 s |

### 2.6 空闲资源回收

- `zenfile_media.dll` 空闲 **45 s** 后 `FreeLibrary`。
- 工作集裁剪 `EmptyWorkingSet(-1)`：空闲 ≥12 s 且距上次 ≥45 s，或窗口无前台时执行。
- 设置页显示「45 s / 12 s」即这两个阈值。
- 状态栏显示 `内存 X · 缓存 Y`：`GetProcessMemoryInfo` 的真实 `WorkingSetSize` + 图标/预览缓存 `used_bytes`。

---

## 3. 关键路径上的行为

| 场景 | 约束链路 |
| --- | --- |
| 打开 10 万文件的目录 | 后台线程每 100 项/4 ms 回传 → 最多 6 批在途 → 20,000 条截断并提示 → UI 只画可见行；切换目录时旧 generation 批次立刻丢弃 |
| 滚动列表 | `show_rows` 只构建可见 range 的 widget；缩略图请求尺寸 `px.clamp(16,256)`，UI 每帧最多取 2 个结果 |
| 排序 / 筛选 | 只重排 `Vec<usize>`，不克隆 `Entry`；搜索不重新枚举目录 |
| 切换主题 / 材质 | `app.rs` 仅在 `(want, dark, blocked)` 签名变化时调用一次 `sysbackdrop::apply`，不每帧调用 |
| 打开右键菜单 | 独立弹层预热 2 帧；动画 0.9 s 硬上限；菜单不贴材质纹理、不使用系统背板 |
| 复制大文件 | `ops.rs` 分块流式 + 每块检查暂停/取消；进度 `AtomicU64`；关闭进度窗口不中断任务 |

---

## 4. 已知的性能权衡

1. **系统材质降级**：Acrylic / Mica / MicaAlt 原本走 `apply_acrylic` / `apply_mica` / `apply_tabbed`，DWM 每帧采样窗口背后的合成结果，拖动窗口时明显掉帧。`sysbackdrop::apply` 已把三种材质**统一降级为 `apply_blur(Some(acrylic_tint(...)))`**（与「高斯模糊」同一条轻量路径），深浅仅由 tint 区分。代价是三种材质区分度变弱。**这是代码层调整，未做拖动帧率实测，不宣称「已解决」**。
2. **framebuffer grab-pass 已整体删除**：曾尝试回读主窗口内容给菜单做模糊，带来「回读矩形随入场动画变化、动画结束换纹理导致菜单抖动」以及 `read_pixels` + CPU 模糊 + 纹理上传的高 CPU 开销。相关模块（`menu_blur.rs`、`egui_glow` / `glow`、`menu_grab*`）已全部清理，现行菜单为纯主题色不透明圆角渐变。
3. **菜单 CPU 问题与 grab-pass 无关**：真因是入场动画 busy 不收敛造成的自持 60 fps 重绘，已用 0.9 s 上限约束。
4. **字体子集**：`ZenSans-CJK.ttf` 约 1.7 MiB，是本机微软字体的 GB2312 子集（原 TTC 约 19 MiB）。缺失时程序回退加载系统授权字体，行为一致但常驻内存更大；该子集不可再分发，见 [limitations.md](limitations.md)。
5. **插件内存配额未强制**：`memory_quota` / `memory_limit_bytes` 只有定义与登记，没有读取点或核算逻辑，不能视为已生效的隔离机制。
6. **无枚举超时**：慢网络盘 / MTP 上的 `read_dir` 没有超时常量，只有取消标志与 generation 失效；虚拟路径已在枚举层拦截，避免 MTP 回退到 `read_dir` 报错。

---

## 5. 如何自行测量（建议，不含结果）

如果要为项目补充可引用的基准，建议固定以下变量并归档原始数据：

| 变量 | 建议固定方式 |
| --- | --- |
| 硬件 / 磁盘 | 记录 CPU 型号、内存、磁盘类型（NVMe / SATA / 网络盘） |
| 目录规模 | 用脚本生成 1k / 10k / 50k 文件的目录，记录实际条目数 |
| 冷/热状态 | 每次测量前清空系统文件缓存或明确标注「热缓存」 |
| 指标 | 首屏可见时间、滚动帧时间 p50/p95、进程工作集峰值、缓存 `used_bytes` |
| 工具 | Windows 性能计数器 / ETW、任务管理器、程序状态栏、`--diagnose` 输出 |

程序本身已提供两个可观测入口：状态栏的 `内存 X · 缓存 Y`，以及 `manifest.json` 的逐文件 SHA-256（用于确认组件没有被混用）。§6 只覆盖已记录的场景；未归档原始数据的场景请勿在 README 或宣传材料中写入具体耗时数字。

---

## 6. 实测基线（2026-11-24）

> 本节数字均来自真机运行输出；未执行的场景明确标注「跳过」或「未测」，不得用估算值、外推值或设计常量顶替。

### 6.1 传输吞吐（`ZenFile.exe --bench-transfer <src> <dst>`）

测量工具使用 `std::fs::copy`（Windows 底层仍是 `CopyFileExW`，但没有产品进度回调、自动策略和分片并行），结果落盘到 `%TEMP%\zenfile-bench-transfer.json`。这些数字是传输介质基线，不是产品完整复制路径的成绩。

| 场景 | 字节 | 耗时 ms | 文件数 | 吞吐 MB/s |
| --- | --- | --- | --- | --- |
| 同盘（SSD → SSD 不同目录） | 跳过 | 跳过 | 跳过 | 跳过 |
| 跨盘（E: → D:） | 7,411,269,632 | 7,144 | 1 | **1037** |
| 跨盘（D: → E:） | 7,411,269,632 | 3,829 | 1 | **1935** |
| U 盘（E: → F: exFAT） | 7,411,269,632 | 776,891 | 1 | **9.3** |

> 源文件：`E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso`（6.9 GiB）。
> 每次复制后校验字节数与源一致，测完删除副本、源文件未动。
> 吞吐 = bytes / ms / 1000（MB/s，十进制）。
> **同盘测量按用户指示跳过**（「同盘不用测了吧，直接测跨盘」）。

**三条读数解读：**

- **E→D 1037 MB/s 与 D→E 1935 MB/s 相差近一倍**，而两块盘都是 NVMe。
  差异来自**读**那一侧：E 盘读 6.9 GiB 的持续速度低于 D 盘。这也说明
  当前测量把「读源盘」与「写目标盘」算在了一起，单看一个方向会误判某块盘。
- **U 盘 9.3 MB/s** 是 USB 2.0 量级（理论 60 MB/s，实测受闪存颗粒与写入策略限制）。
  写入 6.9 GiB 耗时 13 分钟，其中包含 U 盘在 close 时的大量元数据刷盘
  （文件 100% 后进程还等了约 3 分钟才返回）——`std::fs::copy` 返回前不等
  `FlushFileBuffers` 之外的延迟，但这段时间对用户是真实等待。
- 三个读数都来自 `std::fs::copy`（Windows 下底层 `CopyFileExW`），**不是**产品
  `ops.rs` 的进度回调、自动策略与分片并行路径。产品完整路径尚未做前后吞吐对照，
  测量边界见 §6.5。

### 6.1.1 基线揭示的优化点

U 盘 9.3 MB/s 与内盘 1037~1935 MB/s 之间是 100~200 倍差距。在本机这条
USB 2.0 链路上，介质与链路是主要限制；这修正了一个原本的假设：不能指望
跨盘并行分片普遍提速。由于基线走 `std::fs::copy`，而 U 盘又没有做产品路径的
单流/并行 A/B，本节**不能证明**产品并行一定更慢，只能作为「默认保持保守单流」
的依据。

### 6.1.2 U 盘只有 9.3 MB/s 的原因（已定位，非软件问题）

实测机插的 U 盘链路里**有两段是 USB 2.0**，这是 9.3 MB/s 的唯一原因：

| 环节 | 设备属性证据 | 结论 |
| --- | --- | --- |
| AMD 根集线器 | `USB Root Hub (USB 3.0)` / `ROOT_HUB30` | 3.0 |
| **外接 hub**（U 盘的直接父设备） | `DEVPKEY_Device_BusReportedDeviceDesc = "USB2.0 HUB"`，`CompatibleIds = USB\USB20_HUB` | **2.0** |
| **U 盘本体** | `HardwareID = USB\VID_346D&PID_5678&REV_0200` | **2.0** |

设备树：`U 盘 → 外接 USB2.0 HUB → USB 3.0 根集线器 → AMD 3.10 控制器`。

**接口是蓝色 ≠ 实际跑 3.0。** 蓝色只表示该口物理上支持 3.0；只要链路里串了
一个 2.0 hub，协商速率就被压到 480 Mbps 上限，实测 9.3 MB/s 与之吻合。
要验证只需把 U 盘直插机箱蓝色口（绕过该 hub）复测。

> ⚠ 本节的判断依据是 **PnP 设备属性**（`BusReportedDeviceDesc` /
> `CompatibleIds` / `HardwareId`），不是 IOCTL 读到的实时协商速率。
> 尝试用 `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX` 读端口 Speed 的
> 探针**未调通**（结构体偏移多次读错，两次误判），**不可作为证据**；
> 设备属性这条路才是可靠的，子项目 2 应以此为准。

### 6.2 启动打点（`ZF_BENCH=1`，单位 µs，相对进程起点）

> 实测于 2026-11-24，release 构建，`ZF_BENCH=1 --bench --detached C:/Windows`，
> 首帧后自动落盘 `%TEMP%\zenfile-bench-startup.json`。下表取两次独立运行中
> 带 `gl_ready` 拆解打点的一次（三次运行 `gl_ready` 稳定在 140~148ms）。

| 阶段 | µs | 与上一打点的差 | 含义 |
| --- | --- | --- | --- |
| process_start | 0 | — | 进入 `run()` |
| single_instance | 77 | 0.08 ms | 单实例互斥 |
| dll_loaded | 585 | 0.51 ms | 急切加载 core + plugins DLL |
| state_loaded | 1915 | 1.33 ms | 读 state.json + 启动状态 |
| **gl_ready** | **140486** | **138.6 ms** | **`eframe::run_native` 创建窗口 + GL 上下文 + winit 事件循环启动** |
| fonts_loaded | 141875 | **1.39 ms** | **真正的 `configure_fonts` 字体加载** |
| app_constructed | 147476 | 5.60 ms | `App::new` 构造 |
| first_frame | 187150 | 39.67 ms | 首帧绘制到 present |

**关键结论：启动瓶颈不是字体。** 字体加载只占 1.39 ms（0.7%）；
真正的大头是 `state_loaded → gl_ready` 的 **138.6 ms（74.1%）**，即
eframe/winit 的窗口创建与 GL 上下文初始化。这一项在本次优化前无人预料，
`gl_ready` 打点就是为把这两段分开而加的，长期保留。

### 6.3 Win+E 唤起

`hook_to_process`（µs）：**28066**（28.1 ms）

口径说明：这是「代理取时间戳 → 子进程 `run()` 入口」的墙钟差，含
`CreateProcess` 与进程初始化。与 6.2 的 `process_start` **不是同一基准点**，
不能把两者直接相减当「按键 → 首帧」。端到端 = 28.1 ms（hook→process）
+ 187.2 ms（process_start→first_frame）≈ **215 ms**。

> ⚠ 本次未驱动真实 Win+E 按键（需 `--agent` 常驻进程 + 桌面操作技能），
> `hook_to_process` 由注入 `ZENFILE_HOOK_FIRED_NS` 测得，测的是 spawn→run
> 这一段，不含钩子回调本身的耗时。

### 6.4 测量条件（填数时必须同时补齐）

| 项 | 值 |
| --- | --- |
| 测量日期 | 2026-11-24 |
| CPU | AMD Ryzen 7 7435H |
| 内存 | 15.7 GB |
| 系统盘型号 / 介质 | NVMe（Great Wall GW3300 1TB = D: 盘；Acer SSD N7000 1TB = E: 盘，均固定盘） |
| 目标盘型号 / 介质 | D:/E: 均为 NVMe 固定盘；U 盘 F: 为 `VendorC ProductCode USB Device`，29.3 GB，exFAT |
| 冷 / 热缓存 | 热（同一会话内连续多次运行） |
| 源文件规格（大小 / 数量） | `zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso` 7,411,269,632 B（6.9 GiB），单文件 |

### 6.5 阶段二实现与测量边界（2026-11-25）

| 要求 | 实现 | 未实现 | 改进方案 |
| --- | --- | --- | --- |
| 提交操作不阻塞 UI | `submit()` 不再读取 metadata；字节总量由 worker 枚举累加，`Progress.counting` 显式区分「统计中」和真实 0 字节 | 未量 UI 提交前后耗时 | 后续用 20,000 项真实选择做 UI 线程耗时对照 |
| 进度语义正确 | Copy/Move 统计期间显示「正在统计」；Delete/NewFolder 按条目推进；新建成功同时累计 `done` 与 `files_done`，失败/取消不强制补成 100% | 未做桌面视觉验收 | 发布包重建后按真实新建/复制流程验收 |
| 减少进度共享写 | `CopyFileExW` 回调按 16 ms 窗口批量发布；成功补尾部，失败只回滚真正发布的字节 | 真实回调原子写次数与产品吞吐未测 | 对产品复制路径做前后墙钟与共享写计数 |
| 介质感知自动策略 | 源/目的共同决定 `small` / `remote_large` / `removable_large` / `same_aligned` / `other`；网络优先于可移动介质；新介质桶无历史默认单流 | U 盘/网络盘产品路径 A/B 未测 | 有真实历史后再评估是否允许并行，不预设收益 |
| 自动候选隔离 | 候选绑定产生它的桶；跨桶不复用；可移动/网络桶取得历史前不盲探 | 无 | 无 |
| 启动优化 | 打点拆分证明字体约 1.4 ms，窗口/GL 初始化约 138.6 ms | 窗口/GL 初始化尚未优化 | 后续单独评估 eframe/winit/GL 初始化，不再误优化字体 |

最终代码验证：`cargo test -p zf-shell -- --test-threads=8` 为 **467 passed / 0 failed / 7 ignored**，
`cargo check -p zf-shell` 通过。仅有既存的 `theme.rs:447 unused import: super::*` 警告。

发布验证（2026-11-25）：`cargo build --workspace --release` 通过，`tools/build_dist.py release`
已重建唯一允许的 `dist/ZenFile`（206 个文件，13.33 MiB）。逐文件核对 `manifest.json`
的大小与 SHA-256：**206 / 206 一致，0 个不一致**；发布目录中的 `zenfile_shell.dll` 与
`cargo-target/release` 产物 SHA-256 一致。打包时 `vcruntime140.dll` 因目录占用采用原地覆盖，
其余文件正常更新。

真实 UI 验收（2026-11-25，用户明确允许测试后）：使用 `--detached` 独立实例，未写用户配置。
新建文件夹通过 `Ctrl+Shift+N` 真实创建成功；跨盘复制 6.90 GiB ISO 时进度窗口显示真实总量、
已处理字节、速度与 ETA（采样到 61%）；在独立进度窗口点击「取消」后显示「已取消」与
「已处理的部分不会回滚」，目标副本消失，源 ISO 仍为 7,411,269,632 B。测试目录已清理。
**未通过 UI 触发失败终态**（新建入口会主动避让同名项，复制失败条件未构造）；失败展示由
`failed_operations_never_claim_completion` 与 `failed_new_folder_is_not_finalized_as_complete`
回归测试覆盖，不把未触发场景写成视觉已验收。

**不能从 §6.1 推导 Task 8/9 的提速。** `--bench-transfer` 不经过 Task 8 的进度回调，
也不经过 Task 9 的 autopilot；本轮只证明状态机、回滚和保守分桶正确，没有端到端吞吐提升数字。

---

## 7. 云盘基础层验收与发布边界（2026-11-25）

### 7.1 已实现与未实现

- 已在 `zf-shell` 宿主模块实现十家云盘注册表、DPAPI 凭据保险库、有界 `ureq` HTTP 客户端、Provider 契约、异步目录列表、登录/账号 UI、流式下载、暂停/取消、`.part` + `.zenfile-resume.json` 断点续传和操作窗口接入。
- 目录列表使用 Provider + 远端路径键、64 条容量、30 秒 TTL 缓存；登录状态变化会清空缓存并拒绝旧 worker 回填。
- 退出账号必须经过独立确认弹窗；请求或取消不会删除会话、清空内存或导航。下载 body 使用 30 秒不活动超时、30 分钟总期限、有界生产者通道和可响应取消的控制点。
- 调试构建包含本地 mock Provider；发布构建不注册 mock，也不暴露 mock 登录入口。
- **真实十家 Provider 尚未实现**。P1–P10 协议审计已全部完成独立复审并通过，汇总见 `.superpowers/sdd/2026-11-25-cloud-foundation/provider-audit-summary.md`；各 Provider 的独立实施计划与真实验收属于后续工作。
- 本地 Range 服务器与 mock 证据只证明字节流、200/206/416、ETag、Content-Range、取消和续传状态机，**不是真实云服务吞吐或兼容性证据**。
- 本轮没有输入任何真实云账号、密码、Cookie 或令牌。

### 7.2 自动化验证与历史发布产物

| 要求 | 实现 | 未实现 | 改进方案 |
| --- | --- | --- | --- |
| 核心回归 | `cargo test -p zf-core -- --test-threads=8`：73 passed / 0 failed | 无 | 无 |
| Shell 回归 | `cargo test -p zf-shell -- --test-threads=8`：626 passed / 0 failed / 7 ignored | 无 | 无 |
| 下载/续传 | 本地服务器覆盖正常字节、Range、ETag、Content-Range、暂停/取消、停滞超时、生产者期限和续传状态机 | 无真实 Provider 证据 | P1–P10 逐家审计后再做真账号兼容验收 |
| 工作区检查 | `cargo check --workspace` 通过 | 无 | 无 |
| 构建目录纪律 | 本轮未构建 dist；工作区 `target` 不存在，Cargo 仅使用配置的外部 target | 无 | 无 |
| 历史发布产物 | Task 8 曾记录 207 / 207 manifest 一致、release DLL 与外部产物一致、dist 总计 15,088,714 B | **本轮未重建 dist，以上不是本轮新鲜证据** | 代码修复完成并通过阻塞的 UI 验收后，再重建唯一允许的 `dist/ZenFile` 并重跑 manifest/哈希核对 |

最终独立闭环复审：SPEC COMPLIANCE PASS、CODE QUALITY PASS、0 findings；RELEASE GATE 仍为 BLOCKED。

### 7.3 UI 实际观察与未观察（发布门禁仍阻塞）

**已观察（历史 Task 8）：**

- 完整调试运行目录包含 shell/media/core/plugins/hook DLL 后，桌面窗口的彩色与单色图标正常显示。
- 通过 `--detached ::{ZENFILE-CLOUD}` 直接打开云盘根，十个 Provider 行正常显示。
- 通过 `--detached ::{ZENFILE-CLOUD}:mock` 直接打开 mock，登录弹窗正常显示账号密码、短信验证码和浏览器 Cookie 三个入口。

**未观察：**

- mock 登录提交、根目录/子目录往返、下载进度窗口、暂停/继续、取消、`.part`/续传记录、二次续传完成、退出登录二次确认弹窗、取消/Outside/Esc 保留账号、确认退出后重新要求登录。
- 原因是本机 Windows-MCP 能向 egui 自绘控件发送鼠标点击和截图，但无法向自绘文本框注入键盘输入；系统屏幕键盘又要求提升权限，本轮没有绕过该边界。上述流程只由自动化状态机和本地 Range 测试覆盖，不能写成 UI 已通过。
- **Task 8 UI 验收与云盘基础层发布门禁保持 BLOCKED**，直到真实键盘流程被观察并记录。测试期间启动的调试实例已全部关闭，`state.json` 已按测试前 MD5 原样恢复，没有留下 mock 凭据或下载测试文件。

### 7.4 已知限制

- 真实 Provider 的登录风控、Range、ETag、重定向、限速和下载 URL 生命周期均未验证。
- 父目录 rename 后不保证 fsync；取消通过最长 40 ms 的控制轮询返回，已阻塞的 ureq socket read 由独立 30 分钟全局期限兜底退出。
- 已存在的最终目标文件采用失败保护，不覆盖；提交阶段按约束不做文件系统 metadata 探测。
