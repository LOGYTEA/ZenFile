# ZenFile Max 外壳接管设计（任务栏 / 桌面 / 托盘 / Shell）

日期：2026-12-01
状态：待用户评审（未写任何代码）
方案：`zf-shell` 新增 `shellmode` 模块组 + 现有 `ZenFile.exe` 的多模式分流
参考实现：Lemxy/WinRust（`rs-shell` 宿主 + `topbar` 任务栏 + `rust-explorer --desktop` 桌面 + 托盘钩子）

## 0. 结论先说

- **max 与 mini 的分界从「有没有插件 DLL」改为「有没有外壳层」。** mini 保持今天的行为（纯文件管理器，一行不改）；max 增加「自绘任务栏 + 自绘桌面 + 托盘接管 + 可选登录 Shell 接管」。
- **渲染接管的边界**：自绘桌面、自绘任务栏、DWM 实时缩略图、壁纸合成、统一主题材质。**不替换 DWM 合成器、不接管 GPU 合成、不注入 DWM**。这类改动一旦出错是黑屏级故障，收益为零。
- **进程隔离优先于单进程省内存**：宿主、任务栏、桌面是三个独立进程，互为看护。任务栏崩了桌面还在，宿主崩了任务栏能把它拉回来。
- **Shell 接管写 `HKCU`，不写 `HKLM`**，必须带备份、一键还原、崩溃回落 `explorer.exe`、以及写进文档的手工救援步骤（Ctrl+Alt+Del → 任务管理器 → `explorer.exe`）。

## 1. 版次规划（重新定义）

> **2026-12-01 修订（用户决定）**：版次从两档改为三档阶梯 `mini ⊂ plus ⊂ max`，
> 插件从 max 拆到独立的 `plus`。下表是最终定义，原「两版次」表述作废。

| 维度 | `ZenFile Mini`（`--no-default-features --features mini`） | `ZenFile Plus`（`--features plugins`） | `ZenFile Max`（默认，`plugins + shell`） |
| --- | --- | --- | --- |
| 定位 | 纯文件管理器 | 文件管理器 + 插件 | 文件管理器 + 插件 + **外壳层** |
| 组件 | exe + shell / core / media | 再加 plugins + hook64/32 | 同 plus |
| 插件能力 | 无 | 压缩包 / 阅读器 / 索引 / 任务管理器 / AI / 系统集成 | 同 plus |
| 外壳层 | 无 | 无 | 任务栏 / 桌面 / 托盘 / 登录 Shell 接管 |
| 设置分区 | 8 个 | 11 个 | 12 个（多「外壳」） |
| 产品名 / 安装目录 | `ZenFile Mini` | `ZenFile Plus` | `ZenFile` |

两个能力 feature 组合推导版次（`edition::EDITION`）：
`plugins` = 带 `zenfile_plugins.dll`；`shell` = 带 `shellmode` 外壳层，且蕴含 `plugins`
（没有插件的纯外壳不构成合法版次）。`mini` 保留为命令行兼容别名，配合
`--no-default-features` 使用；误与 `plugins` 同时启用时编译期 `compile_error!` 拦下。

> 现状核对：`ui.rs` 的 `SETTINGS_SECTION_COUNT` 在改造前完整版实为 **11**（README 与
> `limitations.md` 写的 9 是更早的旧值，漏了「曲线」「索引」），mini 实为 **8**。
> 本次已按真实值修正为 12 / 11 / 8，并同步文档。

## 2. 目标与非目标

**做**

1. 任务栏：开始菜单、运行中窗口列表（按进程合并）、DWM 实时缩略图、时钟、托盘区、自动隐藏、多显示器。
2. 桌面：壁纸、桌面图标（本机 + 公共桌面）、双击启动、右键菜单、重命名、拖放。
3. 托盘接管：第三方 `Shell_NotifyIconW/A` 的图标、提示、气泡、右键菜单落到自绘任务栏。
4. Shell 宿主：拉起/看护任务栏与桌面，崩溃计数与回落，`--shell-enable` / `--shell-disable` 注册表接管与还原。
5. 全部交互带动效（`anim.rs` 现有曲线），不新增持续重绘。

**不做（明确写进 limitations）**

- 不替换 DWM、不接管窗口合成、不做窗口动画（最小化/最大化的系统动画保持系统行为）。
- 不实现虚拟桌面、窗口贴靠布局（Snap Layouts）、Alt+Tab 替换、UWP 应用完整启动语义。
- 不改 `HKLM`，不注册系统级 AppInit、不做远程线程注入。
- 不接管输入法、通知中心（Action Center）、锁屏。
- 不接管 Windows 搜索（`SearchHost.exe` 保持原样）。

## 3. 架构

```
ZenFile.exe --shell        宿主：单实例，拉起并看护下面两个进程，写/还原 Winlogon\Shell
ZenFile.exe --taskbar      每显示器一个视口：开始菜单 / 窗口列表 / 缩略图 / 时钟 / 托盘区
ZenFile.exe --desktop      每显示器一个视口：壁纸 / 图标 / 桌面右键菜单
ZenFile.exe                文件管理器（现状不变，继续做 explorer 接管）
ZenFile.exe --agent        文件选择接管常驻（现状不变）
```

### 3.1 模块布局

```
crates/zf-shell/src/shellmode/
  mod.rs        模式分流入口、参数解析（--shell/--taskbar/--desktop/--shell-*）
  guard.rs      单实例、看护、崩溃计数、回落 explorer.exe
  registry.rs   HKCU Winlogon\Shell 备份 / 写入 / 还原 / 状态查询
  winlist.rs    顶层窗口枚举与过滤、按进程分组、激活 / 最小化（纯函数部分可测）
  thumb.rs      DwmRegisterThumbnail / DwmUpdateThumbnailProperties 封装 + 失败降级
  taskbar/
    mod.rs      布局、命中测试、动效
    start.rs    开始菜单（.lnk 扫描 + 搜索 + 最近使用）
    tray.rs     托盘区（来自 hook 的转发）
    clock.rs    时钟 / 日期
  desktop/
    mod.rs      布局、命中测试、动效
    icons.rs    桌面图标模型（本机 + 公共桌面，上限）
    wallpaper.rs 壁纸读取与绘制
```

全部 `#[cfg(all(windows, feature = "shell"))]`。不带 `shell` 的版次（mini / plus）下
`shellmode` 不参与编译，`lib.rs` 的参数分流里对应分支也不存在，二进制里查不到
`--taskbar` 字样。

### 3.2 为什么仍放在 `zf-shell` 而不是新 crate

复用面太大：`theme` / `anim` / `coloricons` / `monoicons` / `shellmenu` / `ops` / `thumbs` / `tray`（几何与单实例工具）/ `edition`。拆 crate 要么把这些再抽一层，要么跨 crate 重复实现，与「一个 exe + 模式分流」的现有架构冲突。

代价是 `zenfile_shell.dll` 变大。预算：**新增 ≤ 900 KiB**（release、`opt-level="z"`）。`build_dist.py` 已有体积汇总，每阶段结束记录增量。

### 3.3 模式分流位置

`lib.rs::run()` 现有顺序：`--elevated-create` → `--agent` → `--bench-transfer` → `--thumbhost` → `--pick` → `--diagnose` → `--detached/--select` → 单实例。

新增模式插在 `--thumbhost` 之后、`--pick` 之前（三者都是「不抢文件管理器单实例锁」的独立进程）：

```rust
// 外壳三模式必须在文件管理器单实例检查之前分流，否则会和主窗口抢锁。
if let Some(mode) = shellmode::parse(&args) { return shellmode::run(mode, &args); }
```

`--shell-enable` / `--shell-disable` 是无窗口的一次性操作，返回码即结果，并在 `%TEMP%\zenfile-shell-registry.txt` 留一行结果（GUI 子系统没有控制台）。

## 4. 窗口与几何

### 4.1 窗口身份（沿用 `edition.rs` 的按版次派生约定）

| 窗口 | 标题 | 单实例槽位 |
| --- | --- | --- |
| 宿主 | `ZenFile 外壳` | `ZenFileShellHost_SingleInstance` |
| 任务栏 | `ZenFile 任务栏`（每显示器带 `#<n>` 后缀） | `ZenFileTaskbar_SingleInstance` |
| 桌面 | `ZenFile 桌面`（同上） | `ZenFileDesktop_SingleInstance` |

标题只用于 `FindWindowW` 与进程间唤醒，必须可前缀匹配（`edition::owns_title` 的同款规则），不得被 `owns_title` 误判为文件管理器主窗口。

### 4.2 任务栏窗口

- 无边框、`with_decorations(false)`、`with_taskbar(false)`、`with_resizable(false)`、`WindowLevel::AlwaysOnTop`。
- **非分层窗口**（不加 `WS_EX_LAYERED`）：DWM 缩略图对分层窗口不可靠。需要圆角/阴影时走 DWM 属性（`DWMWA_WINDOW_CORNER_PREFERENCE`）而不是色键。
- 位置：默认吸底，高度 `TASKBAR_H = 48px`（DPI 缩放后取整），宽度 = 显示器宽度。
- 工作区：用 `SHAppBarMessage`（`ABM_NEW` → `ABM_SETPOS` → `ABM_QUERYPOS`）向系统申请 AppBar 边缘，使最大化窗口不覆盖任务栏。**AppBar 注册失败时降级**为「置顶浮层 + 不占工作区」，并在设置页标注当前模式。
- 退出/崩溃时 `ABM_REMOVE`；宿主看护负责在任务栏重启后重新注册。

### 4.3 桌面窗口

- `WindowLevel::AlwaysOnBottom`、全屏、无边框、`with_taskbar(false)`。
- **不隐藏 `Progman` / `WorkerW`，只覆盖**。理由：隐藏 shell 桌面窗口是黑屏故障的主要来源，而覆盖式方案在任何时候退出都能立刻恢复原状。代价是 explorer 桌面窗口仍在后台（不绘制、不响应），内存代价约 3–6 MB，可接受。
- 只在「桌面模式已启用」时创建；未启用时完全不建窗口，行为与今天一致。

### 4.4 多显示器

- 枚举 `EnumDisplayMonitors`，每显示器一组「任务栏 + 桌面」视口，同一进程内用 `ViewportId::from_hash_of("zf-taskbar-<i>")` 区分（与菜单层现有多视口写法一致）。
- 首期（P2/P4）只做主显示器，副显示器在 P6 补齐；副显示器存在时系统任务栏的 `Shell_SecondaryTrayWnd` 也必须隐藏，否则会出现双任务栏（WinRust 记录过 5 Hz 闪烁的坑：必须一次性隐藏全部，并在 1 Hz 巡检里只隐藏不显示）。

## 5. 任务栏

### 5.1 窗口列表

- 数据源：`EnumWindows` → 过滤（`IsWindowVisible`、有标题、`WS_EX_TOOLWINDOW` 排除、`DWMWA_CLOAKED` 排除、排除自有进程与 `Progman`/`WorkerW`/`Shell_TrayWnd`）。
- 分组：按 PID 合并为单按钮；同进程多窗口时按钮右键列窗口。
- 交互：左键激活（`ShowWindow(SW_RESTORE)` + `SetForegroundWindow`，必要时 `AllowSetForegroundWindow`），再次点击最小化（`SW_MINIMIZE`），中键新实例（能拿到 exe 路径时），右键菜单（还原/最小化/最大化/关闭/固定）。
- 采样：500 ms 一次 `EnumWindows`，只在摘要签名变化时重建按钮模型，避免每帧系统调用。上限 `MAX_BUTTONS = 64`。

### 5.2 DWM 实时缩略图

- `DwmRegisterThumbnail(taskbar_hwnd, source_hwnd)`，`DwmUpdateThumbnailProperties` 设置 `rcDestination`（任务栏客户区坐标）、`fVisible`、`opacity`、`fSourceClientAreaOnly`。
- 悬停 250 ms 后显示预览浮层（尺寸上限 320×200，等比），鼠标移出立即 `fVisible = FALSE` 并保留注册（避免反复注册开销）。
- **降级链**：注册失败（HRESULT ≠ S_OK，常见于源窗口为分层/受保护窗口、跨会话）→ 显示进程图标 + 标题；再失败 → 只显示标题。降级必须静默，不弹错。
- 注册表上限 `MAX_THUMBS = 16`，超出时按最近使用淘汰并 `DwmUnregisterThumbnail`。

### 5.3 开始菜单

- 数据源：`%APPDATA%\Microsoft\Windows\Start Menu\Programs` + `%PROGRAMDATA%\...\Programs` 递归 `.lnk`，上限 `MAX_START_ITEMS = 2,000`；解析目标复用 `shortcut.rs` 的 `IShellLinkW` 逻辑；图标复用 `coloricons` / `media` 的 Shell 图标通道。
- 结构：固定区（首期读 `Start\Programs` 顶层目录分组）+ 全部应用（按字母分组，虚拟列表）+ 搜索框 + 电源区（关机/重启/注销，走 `ExitWindowsEx` 并二次确认）。
- 搜索：首期用内存模糊匹配（子序列 + 前缀加权），max 版可切到全盘索引 `zf_index_query` 取文件名命中；不依赖 Windows 搜索服务。
- 打开方式：`ShellExecuteW`（与现有 `open` crate 用法一致），失败时提示并记录，不静默吞掉。
- 动效：面板自底部滑入 + 淡入 0.15 s（`anim::NORMAL`），分组切换 0.10 s 交叉淡入。

### 5.4 时钟 / 托盘区

- 时钟：本地时间，30 s 一次（跨分钟再刷新一次），点击打开系统日期时间设置页（`ms-settings:dateandtime`）。
- 托盘区：见第 7 节；未启用托盘接管时不画托盘区，任务栏右侧只保留时钟。

### 5.5 隐藏系统任务栏

- `FindWindowW("Shell_TrayWnd")` + `FindWindowExW` 枚举 `Shell_SecondaryTrayWnd`，`ShowWindow(SW_HIDE)`。
- 1 Hz 巡检：只**隐藏**，绝不主动 `SW_SHOW`；进程退出（含 panic）时 `SW_SHOW` 全部恢复。恢复逻辑挂在 `Drop` 与 panic hook 两处，双保险。
- 系统任务栏被隐藏后，第三方程序仍会 `Shell_NotifyIcon` 到一个隐藏窗口——这正是第 7 节要解决的问题；未启用托盘接管时这些图标不可见，属于已知限制，必须在设置页写明。

## 6. 桌面

- 壁纸：`SystemParametersInfoW(SPI_GETDESKWALLPAPER)` 取当前壁纸路径，`image` 解码为纹理，按「填充/适应/平铺」三档绘制（默认填充）；解码失败或纯色桌面时用主题底色。`WM_SETTINGCHANGE`/`SPI_SETDESKWALLPAPER` 通知后重读，节流 500 ms。
- 图标：`%USERPROFILE%\Desktop` + `%PUBLIC%\Desktop`，上限 `MAX_DESKTOP_ICONS = 500`；网格布局（`ICON_W = 96`、`ICON_H = 96`、间距按 DPI），位置按名称稳定排序，首期不支持自由拖拽定位（P6 再做，需持久化坐标）。
- 交互：单击选中、双击 `ShellExecuteW`、`F2` 重命名（复用 `ops` 的重命名与失败对话框）、`Delete` 到回收站（复用 `recycle`）、拖放（复用 `native_drag` 的 OLE 拖出）、右键菜单（复用 `shellmenu` 的系统动词枚举 + 新建 ▸ 复用 `newitem`）。
- 桌面右键：刷新 / 查看 / 排序 / 新建 / 显示设置 / 个性化；「显示桌面图标」开关写本模块自己的配置，不写系统设置。
- `Win+D`：由 `--agent` 已有的低级键盘钩子扩展（现状只拦 Win+E），对所有普通顶层窗口做最小化 / 还原；不处理虚拟桌面。

## 7. 托盘接管（依赖 hook）

现状：`zf-hook` 只重写 5 个名字（`GetOpenFileNameW/A`、`GetSaveFileNameW/A`、`GetProcAddress`）。

扩展（P3）：

1. 追加重写 `Shell_NotifyIconW` / `Shell_NotifyIconA`（`shell32.dll`）。
2. 拦截后按 `NIM_ADD/MODIFY/DELETE/SETVERSION` 维护一份每进程图标表，再把 `NOTIFYICONDATA` 序列化成自定义结构，`WM_COPYDATA`（`dwData = ZF_TRAY_MAGIC`）发给任务栏窗口。
3. 任务栏收到后画图标、`NIN_*` 回调（点击/右键/气泡）通过 `PostMessageW` 回投给原窗口的 `uCallbackMessage`。
4. `TaskbarCreated` 广播：任务栏启动时 `PostMessageW(HWND_BROADCAST, RegisterWindowMessageW("TaskbarCreated"))`，让应用重新注册图标。
5. 失败降级：钩子未装 / 版本过旧 → 任务栏不画托盘区，设置页显示「托盘接管不可用（缺少 hook 组件）」。

风险：`Shell_NotifyIcon` 是高频、跨进程、参数为结构体的 API，比 `GetOpenFileName` 难得多。**必须**：只读不改 `NOTIFYICONDATA` 原结构、转发失败一律透传给原函数、绝不让第三方进程因钩子崩溃。开关独立于「文件选择接管」，默认关。

## 8. Shell 接管与还原

### 8.1 注册表

| 项 | 值 |
| --- | --- |
| 位置 | `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon` |
| 值名 | `Shell` |
| 写入内容 | `"<安装目录>\ZenFile.exe" --shell` |
| 备份 | `HKCU\Software\ZenFile\ShellHost`：`Previous`（原值，缺失记 `<ABSENT>`）、`Applied`（写入的完整命令行）、`At`（时间戳） |
| 还原 | 有 `Previous` 且非 `<ABSENT>` → 写回原值；`<ABSENT>` → 删除 `Shell` 值 |
| 生效 | 下次登录；不强制注销，UI 明确提示「重启后生效」 |

只写 `HKCU`：`HKLM` 的 `Shell` 是全局的，改错会锁死所有用户，且需要管理员权限，收益为零。

### 8.2 宿主看护

```
--shell 启动
  ├─ 单实例（ZenFileShellHost_SingleInstance）
  ├─ 拉起 --taskbar / --desktop（CREATE_NO_WINDOW，Job 对象绑定，随宿主退出）
  ├─ 循环：WaitForMultipleObjects(子进程, 1s 超时)
  │    ├─ 子进程退出 → 记录退出码与时间
  │    ├─ 60 s 内 ≤ 3 次 → 退避重启（0.5 s / 1 s / 2 s）
  │    └─ 60 s 内 > 3 次 → 判定为不可用：恢复系统任务栏 + 拉起 explorer.exe + 写日志 + 停止重试
  └─ 自身退出 → 恢复系统任务栏，恢复 explorer.exe
```

- 反向看护：任务栏每 2 s 检查宿主是否存活，不存活则重启宿主（上限 2 次/分钟，避免无限互拉）。
- 日志：`%APPDATA%\ZenFile\shell.log`，单文件上限 256 KiB，滚动一次。记录启动、崩溃、回落、注册表操作，不记录窗口标题内容。

### 8.3 手动救援（必须写进文档与设置页）

1. `Ctrl+Alt+Del` → 任务管理器 → 文件 → 运行新任务 → `explorer.exe`；
2. 或运行 `"<安装目录>\ZenFile.exe" --shell-disable`；
3. 或 `reg delete "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f`。

设置页「外壳」分区必须原样展示这三条。

## 9. 设置页「外壳」分区

新增分区（max 下标 11，排在「索引」之后；plus / mini 无此分区）。**P1 已落地的是
只读状态卡 + 登录外壳接管按钮**，其余卡片随 P2–P4 逐个开放：

| 卡片 | 状态 | 内容 |
| --- | --- | --- |
| 外壳进程 | **P1 已实现** | 宿主 / 任务栏 / 桌面运行状态、系统任务栏是否可见 |
| Shell 接管 | **P1 已实现** | 接管 / 还原按钮、当前状态、三条手动救援步骤 |
| 任务栏 | P2 | 位置（底/上/左/右）、高度、自动隐藏、图标大小、合并同进程按钮、显示器范围 |
| 桌面 | P4 | 启用、壁纸来源、图标大小、显示公共桌面图标 |
| 开始菜单 | P2 | 扫描范围、是否包含 Windows 工具、搜索来源（内存 / 全盘索引） |
| 托盘 | P3 | 接管开关（独立于文件选择接管）、当前已接管的图标数 |
| 诊断 | P6 | 打开 `shell.log`、导出诊断 JSON（不含窗口标题） |

所有开关立即生效（进程间用 `WM_COPYDATA` / 命名事件通知），不需要重启。关闭「任务栏」开关时：先恢复系统任务栏，再隐藏自绘任务栏，顺序不可颠倒。

## 10. 动效（AGENTS.md 硬要求）

| 交互 | 动效 | 时长 |
| --- | --- | --- |
| 任务栏按钮 hover | 背景淡入 + 抬升 1 px | 0.12 s（`anim::HOVER`） |
| 点击激活 / 最小化 | 按下缩放 0.97 → 回弹 | 0.10 s（`anim::FAST`） |
| 悬停缩略图 | 淡入 + 上移 6 px | 0.10 s |
| 开始菜单展开 / 收起 | 滑入 12 px + 淡入 / 反向 | 0.15 s（`anim::NORMAL`） |
| 开始菜单分组切换 | 交叉淡入 | 0.10 s |
| 自动隐藏滑出 / 滑入 | 位移 0 → 高度，cubic-out | 0.14 s |
| 托盘气泡 | 缩放入 0.94 → 1.0 + 淡入，5 s 后淡出 | 0.10 s / 0.20 s |
| 桌面图标双击 | 涟漪扩散 | 0.20 s |
| 桌面图标选中 | 背景淡入 | 0.12 s |
| 桌面右键菜单 | 复用现有菜单弹层动效 | 现状 |

全部走 `anim.rs` 的 `AnimStore`（每类上限 320 条、最长 8 s），**禁止**新建独立动画存储或常驻 60 fps 重绘。

## 11. 测试与验收

### 11.1 自动化（纯函数，`cargo test -p zf-shell`）

- `winlist`：过滤规则（tool window / cloaked / 空标题 / 自有进程）、按 PID 分组、按钮上限淘汰。
- `thumb`：目标矩形等比缩放与夹取、降级状态机。
- `taskbar` 布局：DPI 缩放、自动隐藏触发边界、显示器切换。
- `desktop` 网格：图标数上限、排序稳定性、DPI。
- `registry`：备份字符串解析（`<ABSENT>` / 原值）、还原分支、不含 `HKLM` 路径的断言。
- `guard`：崩溃计数窗口（60 s / 3 次）、退避序列、回落触发条件。
- `shellmode::parse`：参数互斥（`--shell --taskbar` 同时出现时取第一个并记警告）。

### 11.2 手工验收（ComputerUse，按 AGENTS.md 用电脑操作技能，不写脚本模拟）

每个阶段必须实机点一遍，并记录结论：

1. overlay 模式：任务栏出现、系统任务栏隐藏、点按钮能切窗口、退出后系统任务栏恢复。
2. 缩略图：悬停出预览，关闭源窗口后按钮消失，缩略图不残留。
3. 开始菜单：扫描出应用、搜索能命中、启动成功。
4. 桌面：壁纸正确、图标双击启动、右键菜单可用、`Win+D` 有效。
5. 托盘：至少一个第三方程序（如输入法或同步盘）图标出现、气泡可弹。
6. Shell 接管：`--shell-enable` → 注销重登 → 直接进 ZenFile 外壳 → `--shell-disable` → 注销重登 → 回到 explorer。
7. 故障演练：手动结束任务栏进程 → 宿主自动重启它；连续杀 4 次 → 回落 explorer 且系统任务栏恢复。

### 11.3 构建约束（项目硬性约定）

- 唯一可发布目录 `C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile`；工作区内**不允许**出现 `target/`（Cargo 中间产物走 `.cargo/config.toml` 里写死的 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`）。
- 每阶段自检：`test ! -d target`（显式检查该目录不存在，不用「根目录无散落 exe/dll」代替）。
- max / mini 交错构建时，`build_dist.py` 的版次自检（扫 `zenfile_shell.dll` 里是否含 `zenfile_plugins.dll` 字样）继续有效；`shellmode` 全部在 `not(feature="mini")` 下，不会污染 mini 判定。

## 12. 实施顺序

| 阶段 | 内容 | 交付判据 |
| --- | --- | --- |
| **P1** 骨架 + 安全阀 ✅ **已完成** | `shellmode/{mod,guard,registry,winlist,taskbar,desktop}`；`--shell/--taskbar/--desktop/--shell-enable/--shell-disable`；单实例、看护、崩溃计数、回落；注册表备份/还原；设置页「外壳」状态卡与接管按钮 | 见 §11.4 实测记录 |
| **P2** 任务栏 | 窗口列表、DWM 缩略图、时钟、AppBar 工作区、隐藏系统任务栏、单显示器 | 系统任务栏隐藏、自绘任务栏可切窗口、退出后系统任务栏恢复 |
| **P3** 托盘 | hook 增加 `Shell_NotifyIconW/A`、转发与回投、`TaskbarCreated`、降级 | 第三方图标出现在自绘任务栏，气泡可弹，钩子关闭后一切照旧 |
| **P4** 桌面 | 壁纸、桌面图标、右键菜单、`Win+D` | 桌面可用，退出后 explorer 桌面立刻回来 |
| **P5** Shell 接管 | 安装器选项与卸载顺序、`explorer_watch` 抑制 explorer 再起（注册表部分已在 P1 完成） | 登录直接进外壳；一键还原可用；故障演练通过 |
| **P6** 打磨 | 开始菜单完整化、多显示器、桌面图标拖拽、`docs/shell.md`、README / features / limitations 更新、发版 | `dist/ZenFile` 体积增量在预算内，`target/` 不存在，三版次安装器可并存 |

### 11.4 P1 实测记录（2026-12-01）

在本机（Windows / RTX 4060 / 1920×1080）用 `--shell` 实机验证：

| 项 | 结果 |
| --- | --- |
| 宿主拉起两个子进程 | ✅ `host: spawned taskbar (pid …)` / `desktop (pid …)` |
| 任务栏窗口 | ✅ 1920×39 无边框窗口，标题 `ZenFile 任务栏`，可见 |
| 系统任务栏 | ✅ 全程可见（P1 不隐藏，`TAKE_OVER_TASKBAR = false` 有单测锁定） |
| 子进程崩溃自动重启 | ✅ 杀任务栏 → 500 ms 退避 → 新 pid 起来 |
| 崩溃超限回落 | ✅ 连杀 4 次 → `crash limit reached` → 恢复系统任务栏 + 拉起 explorer.exe + 停止重试 |
| 注册表接管（原值缺失） | ✅ 写入 → `Previous=<ABSENT>` → 还原后删除值 |
| 注册表接管（原值为 explorer.exe） | ✅ 写入 → `Previous=explorer.exe` → 还原写回 |
| 重复接管不污染备份 | ✅ `apply → restore → apply → restore` 四轮后仍是 `explorer.exe`（此路径发现并修复了一个真 bug，见下） |
| 设置页「外壳」分区 | ✅ 12 个分区，`SEC_SHELL` 在最后，单测锁定 |

**P1 期间发现并修复的 bug**：`registry::apply` 原用「备份键存在」判断是否首次接管，
而 `restore()` 会保留 `Previous` 便于反复还原，于是
`apply → restore → apply` 的第二轮把上一轮的 `Previous`（`<ABSENT>`）当成真正原值，
用户原本的 `explorer.exe` 被覆盖、还原时被删除。改为要求「`Applied` 存在且与注册表
当前值一致」才算仍在接管，并补了回归测试 `stale_previous_is_not_reused_after_restore`。

**未能在本机验证的项**：ComputerUse 的 WGC 捕获对 1920×39 的任务栏窗口返回
`0x80070057`，无法截图确认像素内容；已用窗口枚举（标题 / 尺寸 / 可见性）替代确认。
这是本机捕获路径限制（装有 magpie 覆盖层与虚拟显示适配器），不是窗口本身的问题。

## 13. 风险与回滚

| 风险 | 影响 | 对策 |
| --- | --- | --- |
| 隐藏系统任务栏后自绘任务栏崩溃 | 无任务栏 | 宿主看护 + 3 次回落 explorer + 恢复 `SW_SHOW` 挂在 `Drop` 与 panic hook |
| Shell 接管后宿主起不来 | 登录黑屏 | 不写 `HKLM`；`--shell-disable`；三条手动救援；P5 前不做 |
| 钩子拦截 `Shell_NotifyIcon` 崩溃第三方进程 | 应用闪退 | 只读不改、转发失败透传、默认关、独立开关 |
| DWM 缩略图拖慢帧率 | 掉帧 | 悬停才显示、上限 16、失败即降级为图标 |
| `zenfile_shell.dll` 体积失控 | 发版体积 | 预算 900 KiB，每阶段记录增量，超预算先砍开始菜单扫描范围 |
| 桌面覆盖式方案与第三方桌面工具冲突 | 双壁纸 | 设置页可关闭桌面；不与 `Progman` 抢窗口 |
| 多显示器隐藏不全 | 双任务栏闪烁 | 一次性隐藏全部 `Shell_TrayWnd`/`Shell_SecondaryTrayWnd`，1 Hz 巡检只隐藏不显示 |
| 与现有 `explorer_watch` 抢窗口 | 打开目录被关掉 | Shell 接管启用时 `explorer_watch` 暂停；两者互斥写在 `registry::status()` |

## 14. 文档改动清单

P1 已完成的：`docs/superpowers/specs/2026-12-01-max-shell-takeover-design.md`（本文件）。

| 文件 | 改动 | 状态 |
| --- | --- | --- |
| `README.md` | 两版次对比表改为三版次阶梯；分区数 8 / 11 / 12；新增「外壳」功能域 | P6 |
| `docs/features.md` | 新增第 14 节「外壳：任务栏 / 桌面 / 托盘 / Shell 接管」 | P6 |
| `docs/limitations.md` | 第 0 节版次差异补外壳行；新增「外壳层边界」 | P6 |
| `docs/architecture.md` | 组件拓扑加三个模式进程；模块表加 `shellmode` | P6 |
| `docs/shell.md`（新） | 使用者向：开关、快捷键、救援步骤、日志位置 | P6 |
| `docs/build.md` | 发版自检增加「shellmode 不得进入 plus / mini」的断言说明 | P6 |
