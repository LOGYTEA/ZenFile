# ZenFile

**一个以「有界资源」为设计红线的 Windows 文件管理器。** Rust + egui/eframe 实现，Win11 风格界面，业务逻辑拆分为运行时加载的 DLL，目录枚举、缩略图、文件操作、索引、插件能力各走独立的后台通道。

| 项目 | 值 |
| --- | --- |
| 平台 | Windows 10 1809 (build 17763) 及以上，x64；32 位钩子另需 i686 目标 |
| 版本 | 0.1.1 |
| 工具链 | Rust 1.80+，Cargo，Python 3（发版脚本） |
| 许可 | MIT（第三方资源与字体另有约定，见 [许可与合规](#许可与合规)） |
| 发布物 | 三个单文件安装器：`ZenFile-Max-0.1.1-setup.exe`（完整版，默认）、`ZenFile-Plus-0.1.1-setup.exe`（标准版）、`ZenFile-Mini-0.1.1-setup.exe`（迷你版）；绿色目录 `dist/ZenFile` |

> [English (summary)](README.en.md) · [完整文档索引](docs/README.md)

---

## 三个发行版

同一套源码编译出三种版次，能力是严格阶梯 `Mini ⊂ Plus ⊂ Max`，装在同一台机器上可以并存：目录、注册表卸载项、快捷方式、窗口标题、单实例槽位、配置目录、热启动交接目录全部按版次区分。

| 对比项 | 迷你版 `ZenFile Mini` | 标准版 `ZenFile Plus` | 完整版 `ZenFile Max`（默认） |
| --- | --- | --- | --- |
| 构建 | `--no-default-features --features mini` | `--no-default-features --features plugins` | 默认（`plugins + shell`） |
| 定位 | 纯文件管理器 | 文件管理器 + 插件 | 文件管理器 + 插件 + **Windows 外壳** |
| 组件 | exe + shell / core / media | 再加 `zenfile_plugins.dll` + 64/32 位钩子 | 同 Plus |
| 插件能力（压缩包 / 阅读器 / 全盘索引 / Office 预览 / 任务管理器 / AI / 系统集成） | 全部不提供 | 可用 | 可用 |
| 外壳层（任务栏 / 桌面 / 托盘 / 登录 Shell 接管） | 无 | 无 | 可用（P1 阶段：看护 + 登录外壳接管） |
| 设置分区 | 8 个 | 11 个 | 12 个（多「外壳」） |
| 默认安装目录 | `%LOCALAPPDATA%\Programs\ZenFile Mini` | `...\ZenFile Plus` | `...\ZenFile` |
| 安装器 | `ZenFile-Mini-0.1.1-setup.exe` | `ZenFile-Plus-0.1.1-setup.exe` | `ZenFile-Max-0.1.1-setup.exe` |

三个版次的取舍很直接：**Mini** 去掉一切依赖 `zenfile_plugins.dll` 的能力换来最小包体；**Plus** 补齐插件但仍是「一个文件管理器」；**Max** 在此之上接管任务栏、桌面与登录外壳。浏览、搜索当前目录、文件操作、标签与布局、预览与图形、属性与校验、回收站、云盘账号这些宿主内建能力三版都完整保留。

> 外壳层的设计与分阶段落地计划见 [Max 外壳接管设计](docs/superpowers/specs/2026-12-01-max-shell-takeover-design.md)。

---

## 界面一览

![ZenFile 主窗口：详细信息视图、彩色文件类型图标、导航窗格、面包屑地址栏与状态栏](docs/screenshots/01-main-window.png)

主窗口由标签条、命令栏、面包屑地址栏、导航窗格、内容区、可选预览窗格与状态栏组成。状态栏直接显示**进程工作集**与**图标/预览缓存实际占用**，而不是估算值。

<details>
<summary>更多界面截图（点击展开）</summary>

| 页面 | 截图 | 版次 |
| --- | --- | --- |
| 此电脑 · 设备与驱动器容量 | [13-this-pc.png](docs/screenshots/13-this-pc.png) | 两版 |
| 右键菜单（文件上下文） | [02-context-menu.png](docs/screenshots/02-context-menu.png) | 两版 |
| 设置 · 个性化（材质卡片） | [03-personalization.png](docs/screenshots/03-personalization.png) | 完整版（迷你版无模糊与背景） |
| 设置 · 系统（资源预算特写） | [04-system-resources.png](docs/screenshots/04-system-resources.png) | 两版 |
| 设置 · 系统集成（文件选择接管） | [05-system-integration.png](docs/screenshots/05-system-integration.png) | 仅完整版 |
| 设置 · 布局编辑器 | [06-layout-editor.png](docs/screenshots/06-layout-editor.png) | 两版 |
| 设置 · 插件 | [07-plugins.png](docs/screenshots/07-plugins.png) | 仅完整版 |
| 设置 · 快捷键 | [08-shortcuts.png](docs/screenshots/08-shortcuts.png) | 两版 |
| 设置 · 常规 | [09-general-settings.png](docs/screenshots/09-general-settings.png) | 两版 |
| 内置阅读器（Markdown） | [10-reader.png](docs/screenshots/10-reader.png) | 仅完整版 |
| 属性 · NTFS/WOF 透明压缩 | [11-properties-compression.png](docs/screenshots/11-properties-compression.png) | 两版 |
| 设置 · 系统（资源预算） | [12-settings-system.png](docs/screenshots/12-settings-system.png) | 两版 |

</details>

---

## 设计原则

ZenFile 的目标不是「功能最多」，而是**在大目录、慢磁盘、低内存条件下保持响应**。三条硬性约束贯穿全部模块：

1. **内存有上界。** 每个缓存都有字节预算并按 LRU 淘汰；单目录条目数硬上限 20,000；目录枚举走 `sync_channel(6)`，绝不把 `read_dir` 一次性 `collect` 成 `Vec`。
2. **UI 线程不做 I/O。** 目录枚举、复制/移动、回收站、哈希、空间扫描、索引重建、图标光栅化、视频解码全部在后台线程或独立 DLL 中完成，结果经有界 channel 回到 UI。
3. **只画看得见的部分。** 文件列表是 `egui::ScrollArea::show_rows` 虚拟列表，排序只重排 `Vec<usize>` 索引，不克隆条目。

详细的常量、阈值与实现依据见 [性能与资源预算](docs/performance.md)。

---

## 功能概览

「版次」列中 **两版** 表示两种发行版都具备，**完整版** 表示仅完整版具备。

| 域 | 主要能力 | 版次 |
| --- | --- | --- |
| 浏览 | 详细信息 / 列表 / 大图标三视图；名称 / 日期 / 类型 / 大小排序（自然排序，数字段按数值比较）；面包屑导航；显示隐藏项与系统文件；缩放 0.7–2.0；导航窗格「快速访问」「已固定」「文件中转站」 | 两版 |
| 搜索 | 当前目录实时过滤；高级搜索（类型、最小大小、区分大小写、递归子文件夹） | 两版 |
| 全盘索引 | bigram 倒排索引，默认 500,000 条目上限，可选全局建库 | 完整版 |
| 选择 | Ctrl / Shift 多选、框选、Ctrl+A、内联重命名、右键菜单、可重映射的 36 条快捷键 | 两版 |
| 文件操作 | 复制 / 移动 / 删除到回收站 / 新建 / 重命名 / 粘贴；分块流式复制、进度窗口、暂停 / 继续 / 取消、2/4/8 路并发上限；OLE 拖出与跨窗口拖放 | 两版 |
| 标签与布局 | 多标签、标签拖出为独立窗口、上下左右分栏、跨窗口标签 IPC 投送、WYSIWYG 布局蓝图编辑器 | 两版 |
| 预览与图形 | Fluent Color 通用图标 + 分格式彩色图标；图片 / 视频 / 文本预览；文件夹照片堆叠缩略图；exe 真实 Shell 图标 | 两版 |
| 压缩包与文档 | ZIP / GZip 内建，其余格式经 7-Zip / Bandizip / bsdtar；Markdown 阅读器（LaTeX、表格、着色、11 种编码回写、导出 PDF/HTML） | 完整版 |
| Office 预览 | 无 Office 环境下抽取 pptx / xlsx / docx 文本 | 完整版 |
| 任务管理器 | 进程列表与结束进程 | 完整版 |
| AI 助手 | 通过 OpenAI 兼容端点对话，可带操作块 | 完整版 |
| 属性与系统 | 4 页签属性对话框（常规 / 共享 / 安全 / 个性化）；MD5 / SHA-1 / SHA-256 单遍流式校验；NTFS/WOF 透明压缩；空间占用 TreeMap；文件占用检测（Restart Manager）；格式化向导；回收站枚举 / 还原 / 清空 | 两版 |
| 云盘账号 | 账号保管（DPAPI 加密）、列表 / 下载 / 上传 | 两版 |
| 系统集成 | 文件夹 / 此电脑 / 库 / 压缩包 / 回收站打开接管；文件选择接管（全局热键 + 32/64 位钩子）；注册文件打开方式；文件图标接管；HKCU 写入并备份，可一键还原 | 完整版 |
| 外观 | 明 / 暗双主题与交叉淡入；菜单材质与主窗口材质各 5 档；系统 DWM 背板（可用时）与自研回退；系统托盘、静默启动、会话恢复 | 两版 |
| 自定义背景 | 图片 / 视频背景（完整版专属）与菜单自绘模糊 | 完整版 |

每项功能的**实现位置、关键路径与性能设计**见 [功能详解](docs/features.md)；**已知占位项与能力边界**见 [已知限制](docs/limitations.md)。

---

## 性能速览

以下均为**代码中的设计阈值**，不是实测基准。仓库内没有基准测试套件，也没有归档的性能实测数据。

| 维度 | 设计值 | 实现位置 |
| --- | --- | --- |
| 单目录条目上限 | 20,000，超出标记「截断」 | `zf-core/src/model.rs` |
| 目录枚举 | 每批 100 项或 4 ms flush；`sync_channel(6)`；worker 栈 256 KiB；每条仅 1 次 metadata 系统调用 | `zf-core/src/fs_stream.rs` |
| 递归搜索 | BFS 上限 300 目录 / 4,000 结果 / 8 层 | `zf-core/src/model.rs` |
| 缩略图缓存 | 6 MiB，单后台线程，队列 8，最多 2 个在途请求 | `zf-shell/src/thumbs.rs` |
| 彩色图标纹理缓存 | 1.5 MiB，按 (图标, 尺寸, 颜色) LRU | `zf-shell/src/coloricons.rs` |
| 预览缓存 | 8 MiB，仅物化当前选中项 | `zf-shell/src/preview.rs` |
| 动画与重绘 | 入场动画 0.9 s 硬收敛；空闲重绘 90 ms、失焦 200 ms、托盘菜单 16 ms；托盘停泊 200 ms、热备用就绪后 300 ms | `zf-shell/src/anim.rs`、`app.rs` |
| 空闲资源回收 | 媒体 DLL 空闲 45 s 卸载；工作集裁剪间隔 ≥ 45 s、空闲 ≥ 12 s | `zf-shell/src/loader.rs` |
| 关闭延迟 | 点击关闭先隐藏窗口与自有弹出层，再排队状态落盘并发送关闭命令；实测隐藏 26 ms、进程退出 29–40 ms，另有 1.5 s 看门狗兜底 | `zf-shell/src/tray.rs`、`app.rs` |

> 为什么不给「启动 X ms、打开目录 Y ms」：这些数字必须在指定硬件、目录规模与磁盘类型下测量才有意义，凭空写进 README 属于误导。[性能文档](docs/performance.md) 说明了每项设计的动机与验证方法，并明确区分设计常量与实测数据。

---

## 快速开始

### 方式一：安装器（推荐）

从 [Releases](../../releases/latest) 下载安装器，双击运行：

- `ZenFile-Max-0.1.1-setup.exe` — 完整版（外壳 + 插件），装到 `%LOCALAPPDATA%\Programs\ZenFile`；
- `ZenFile-Plus-0.1.1-setup.exe` — 标准版（仅插件），装到 `%LOCALAPPDATA%\Programs\ZenFile Plus`；
- `ZenFile-Mini-0.1.1-setup.exe` — 迷你版（仅资源管理器），装到 `%LOCALAPPDATA%\Programs\ZenFile Mini`。

发布物命名固定为 `ZenFile-<版次>-<版本>-setup.exe`（版次为 `Max` / `Plus` / `Mini`），本地 `installer/` 与 Release 附件同名。

安装器为**单文件**：整个产品树在链接期以 `ZFSETUP2` 格式内嵌（逐文件 deflate），无需解压到临时目录、无需 UAC。完整版流程固定 4 步：复制程序文件 → 创建快捷方式 → 登记卸载信息 → 应用系统集成；迷你版没有系统集成这一步，末步为「完成注册」。卸载时先还原系统集成，再删除文件，避免「先删 DLL 导致无法还原」。

### 方式二：从源码构建

前置条件：Rust 1.80+（完整版还需 `i686-pc-windows-msvc` 目标）、Windows SDK 的 `rc.exe`（缺失时仅图标资源降级）、Python 3。

```bash
# 完整版
cargo build --workspace --release
python tools/build_dist.py release
python tools/build_setup.py

# 迷你版
cargo build -p zf-shell --release --no-default-features --features mini
python tools/build_dist.py release mini
python tools/build_setup.py mini
```

顺序不可颠倒：`build_dist.py` 组装唯一发布目录 `dist/ZenFile`（完整版缺钩子 DLL 时自动调用 `build_hooks.py`；迷你版跳过钩子），`build_setup.py` 的构建脚本会把整个 `dist/ZenFile` 内嵌进安装器。两个脚本都以 `max` / `plus` / `mini` 为版次参数，`build_dist.py` 用 `zenfile_plugins.dll` 与 `--taskbar` 两个字面量判定 target 目录里的产物属于哪个版次，`build_setup.py` 再校验 `dist/ZenFile/manifest.json` 的 `edition` 与请求一致，两道闸门共同防止把错版次的 payload 打进安装器。

> **目录约束（项目硬性约定）**：唯一可发布构建目录是 `dist/ZenFile`；工作区内**不允许存在 `target/`**。Cargo 中间产物由 `.cargo/config.toml` 写死到工作区外的 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`。发版脚本在检测到 `<workspace>/target` 时直接报错退出。详见 [构建与发版](docs/build.md)。

构建完成后直接运行 `dist/ZenFile/ZenFile.exe`（绿色目录，无需安装）。

### 系统要求细节

- 系统背板（模糊 / 亚克力 / 云母）需要 Windows 10 1809+、开启「透明效果」、非高对比度、非远程桌面会话、DWM 合成可用；任一条件不满足时自动回退为不透明底色。迷你版不启用背板。
- 压缩包完整格式支持依赖外部后端（7-Zip / Bandizip / bsdtar），缺失时回退到内置 ZIP (store/deflate) 与 GZip。迷你版不提供压缩包浏览。
- 32 位程序的文件选择接管需要 `i686-pc-windows-msvc` 编译的 `zenfile_hook32.dll` 与 `SysWOW64\rundll32.exe`，仅完整版随包。

---

## 架构速览

```mermaid
flowchart LR
  EXE["ZenFile.exe<br/>极薄启动器"] -->|libloading| SHELL["zenfile_shell.dll<br/>UI / 状态机 / 调度"]
  SHELL --> CORE["zenfile_core.dll<br/>文件原语 / 有界模型 / 流式枚举"]
  SHELL --> MEDIA["zenfile_media.dll<br/>SVG 光栅化 / 预览解码<br/>按需加载 · 空闲 45s 卸载"]
  SHELL -.完整版.-> PLUGINS["zenfile_plugins.dll<br/>压缩包 / 阅读器 / 索引 / 打开方式 / 系统集成"]
  SHELL -->|全局热键| PICK["ZenFile.exe --pick<br/>独立文件选择器"]
  AGENT["ZenFile.exe --agent<br/>常驻热键进程"] -.完整版.-> HOOK["zenfile_hook64/32.dll<br/>WH_GETMESSAGE + IAT Hook"]
  AGENT --> PICK
  SETUP["ZenFile-Max / Plus / Mini 安装器<br/>编译期内嵌 dist/ZenFile"] -.-> EXE
```

边界清晰：`zf-hook` 是零依赖、自包含的 32/64 位 cdylib，被注入第三方进程时**不加载任何项目组件**；所有 DLL 边界都是「裸指针 + 长度 + i32 返回码」的 C ABI，不含 `#[repr(C)]` 结构体。不带插件的版次（Mini）通过关闭 `plugins` feature 在编译期摘掉插件宿主：`loader::plugins()` 恒为 `None`、插件分区与系统集成分区连下标都不进分区表、`zenfile_plugins.dll` 的名字不出现在二进制里。详见 [架构与实现](docs/architecture.md)。

---

## 文档

| 文档 | 内容 |
| --- | --- |
| [功能详解](docs/features.md) | 按功能域逐项说明能力、实现路径、性能设计与对应截图 |
| [架构与实现](docs/architecture.md) | 6 个 crate、DLL 加载策略、C ABI、状态持久化、数据流 |
| [性能与资源预算](docs/performance.md) | 全部设计常量、并发模型、缓存淘汰、重绘节流；以及「无基准数据」的明确边界 |
| [构建与发版](docs/build.md) | 命令顺序、版次参数、目录红线、脚本职责、外部依赖、发版自检清单 |
| [文件选择接管](docs/takeover.md) | 两套机制、覆盖范围与技术边界、配置与注册表、回归验证 |
| [已知限制](docs/limitations.md) | 占位功能、材质降级、插件运行时现状、字体与第三方合规 |
| [English summary](README.en.md) | 英文概要 |

---

## 文件选择接管的边界（重要，仅完整版）

ZenFile 提供**两套并存**的机制，缺一不可：

- **真替换**：32/64 位全局 `WH_GETMESSAGE` 钩子 + IAT 重定向，接管旧式 `GetOpenFileName*` / `GetSaveFileName*` 对话框。
- **全覆盖**：常驻热键 **Ctrl+Alt+O** 唤起独立选择器，把路径回填到当前前台对话框。

`IFileDialog`（COM 现代文件框）、自绘文件框与沙箱进程**无法被注册表或 IAT Hook 静默替换**，只能由热键覆盖。这是技术边界，不是待补的开关。UI 文案与本文档均不宣称「接管所有软件的文件选择框」。迷你版不提供此能力。详见 [文件选择接管](docs/takeover.md)。

---

## 许可与合规

- **ZenFile 自身**：MIT（见 [LICENSE](LICENSE)）。
- **图标**：Fluent UI System Icons（Color / Mono 变体），MIT，Copyright (c) 2020 Microsoft Corporation。许可全文在 `assets/fluent-color/LICENSE.txt`，来源说明在 `assets/fluent-color/SOURCES.txt` 与 `assets/filetypes/SOURCES.txt`。
- **字体（重要）**：`assets/fonts/*.ttf` 由 `tools/build_fonts.py` 从**本机微软字体**生成子集（GB2312 + UI 字形），**不可再分发**。公开仓库与安装包不应包含这些文件；`.gitignore` 已排除。缺失时程序直接加载系统授权字体，行为一致但常驻内存更大。
- **Rust 依赖**：各 crate 按其声明的 MIT / Apache-2.0 / Zlib / OFL 许可，见 `Cargo.lock` 与 `dist/ZenFile/licenses/THIRD-PARTY.txt`。
- **7-Zip / Bandizip**：可选外部后端，二进制不随本项目分发，其许可由各自上游规定。

发布前请确认仓库中不含字体子集与编译产物；建议把两个安装器作为 GitHub Release 附件，而非提交进仓库。

---

## 当前状态与边界

0.1.1 是可用的日常文件管理器，但仍有以下明确边界，公开说明以免误用：

- 「撤销 / 重做」「固定到快速访问」「文件列表分组」为禁用占位；主程序暂无收藏/书签；「插件市场」是静态目录，在线仓库未接入。
- 插件宿主提供窄 C ABI 与扩展点数据契约，但**不加载第三方 WASM/Extism 插件**；现有「插件」均为编译进 `zenfile_plugins.dll` 的原生 Rust 能力。迷你版连该 DLL 都不随包。
- 设置里的「亚克力 / 云母 / 云母 Alt」为降低拖动掉帧，已统一走轻量 `apply_blur` 路径并叠加 tint，不是完整的 DWM Mica/Acrylic 效果；菜单不使用系统背板。
- DLL 只做 ABI 版本读取与可选符号探测，**没有强制版本校验**：旧组件会使对应功能降级关闭，而不是启动失败。
- 无基准测试套件，无归档性能实测数据。

完整清单见 [已知限制](docs/limitations.md)。