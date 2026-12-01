# 已知限制与合规说明

本文如实列出当前 0.1.1 的能力边界。公开说明这些边界，是为了避免把「占位」「降级」「预留」误当成已交付能力。

## 0. 三个版次的差异

同一源码树产出三种版次，能力是严格阶梯 `Mini ⊂ Plus ⊂ Max`。这是**设计上的裁剪**，不是缺陷：

| 项 | Mini | Plus | Max（默认） |
| --- | --- | --- | --- |
| 构建 | `--no-default-features --features mini` | `--features plugins` | 默认（`plugins + shell`） |
| `zenfile_plugins.dll` | **不随包分发**，`loader::plugins()` 编译期直接返回 `None`，二进制里没有该 DLL 名与 `zf_plugins_preview_text` 字样 | 随包分发 | 随包分发 |
| 压缩包 / 文档阅读器 / 全盘索引 / Office 预览 / 任务管理器 / AI 助手 | 全部不可用；对应 UI 入口与「插件」分区一并移除 | 可用 | 可用 |
| 「系统集成」分区与文件选择接管 | 移除（实现全在 `zenfile_plugins.dll`，留着只会是空页） | 可用 | 可用 |
| 菜单材质档位与菜单自绘模糊 | 强制 `Material::None`，`menu_self_blur = false`，模糊引擎整组从设置页摘除 | 可用 | 可用 |
| 自定义背景（图片 / 视频） | 移除，`BackdropConf.background = None` | 可用 | 可用 |
| **外壳层**（任务栏 / 桌面 / 托盘 / 登录 Shell 接管） | 不提供 | 不提供 | 可用（P1 阶段只有看护 + 登录外壳接管） |
| 设置分区数 | 8 | 11 | 12（多「外壳」） |

三个版次都保留：浏览、目录内搜索、文件操作、标签页与布局、预览、属性与哈希、回收站、云盘账号。安装目录、卸载键、快捷方式、窗口标题、单实例槽位、配置目录均按版次派生，三版可同时安装互不干扰（见 [build.md](build.md#2-标准发版顺序)）。

## 0.1 外壳层的能力边界（Max 独有）

外壳层（`shellmode`）当前处于分阶段落地中，已交付与未交付必须分清：

| 项 | 状态 | 说明 |
| --- | --- | --- |
| 宿主看护（拉起 / 崩溃重启 / 超限回落 explorer） | **已实现** | 60 s 内崩 3 次以上即恢复系统任务栏并拉起 `explorer.exe` |
| 登录 Shell 接管（`HKCU\...\Winlogon\Shell`） | **已实现** | 备份 + 一键还原 + 手动救援，仅 HKCU |
| 任务栏窗口（窗口列表 + 点击激活） | **P1 骨架** | 顶部 34px 细条，**不隐藏系统任务栏** |
| DWM 实时缩略图 / 开始菜单 / 时钟 / 托盘区 | **未实现**（P2/P3） | 设计见 [外壳接管设计](superpowers/specs/2026-12-01-max-shell-takeover-design.md) |
| 桌面接管（壁纸 / 图标 / 右键菜单 / Win+D） | **未实现**（P4） | 桌面进程目前只有心跳，无窗口 |
| 不替换 DWM、不接管窗口合成、不做窗口动画 | **永久边界** | 替换合成器是黑屏级风险、零收益 |
| 虚拟桌面 / Snap Layouts / Alt+Tab 替换 / 通知中心 | **不做** | 明确不在范围内 |

## 1. 明确未实现 / 禁用占位

| 项 | 状态 | 依据 |
| --- | --- | --- |
| 撤销 / 重做 | 菜单项存在但 `enabled = false`，动作是「关闭菜单」 | `zf-shell/src/ui.rs` |
| 固定到快速访问 | 导航窗格右键项 `enabled = false` | 同上 |
| 文件列表「分组依据」 | 无 `GroupBy` 状态或 UI | 全库检索 |
| 主程序收藏 / 书签 | 无；侧栏「快速访问」是静态条目 + 「文件中转站」临时列表 | 收藏只存在于独立文件选择器（`picker_favorites.json`，上限 12 条） |
| 插件市场 | 静态目录；点击未安装卡片提示「在线仓库接入后可一键获取」 | `zf-shell/src/ui/plugins_page.rs` |
| 第三方 WASM / Extism 插件 | **不支持**。`zf-plugins` 的 description 字面为 placeholder，`REGISTRY` 只存描述符元数据，无 wasmtime/Store，全仓依赖中无 extism / wasmtime / wasmer | `Cargo.lock` 中的 `wasm-bindgen` / `wasi` 是 eframe/winit 的 web-target 传递依赖，与插件运行时无关 |
| `F8` 热键 | 源码注释标注「TEMP VERIFY HOTKEY … REMOVE AFTER VERIFICATION」，是待删除的验证代码 | `zf-shell/src/ui.rs` |
| 菜单项「清理内存」 | 文案与实际动作不符，实际打开空间占用分析 | 同上 |

## 2. 材质降级

`zf-shell/src/sysbackdrop.rs` 中，Acrylic / Mica / MicaAlt 原本分别走 `apply_acrylic` / `apply_mica` / `apply_tabbed`，DWM 每帧对窗口背后的合成结果采样模糊，拖动窗口时明显掉帧。现行实现把三种材质**统一降级为 `apply_blur(Some(acrylic_tint(...)))`**，与「高斯模糊」共用一条轻量路径，深浅仅由 tint 区分。

- 代价：三种材质的观感区分度变弱，不是完整的 DWM Mica / Acrylic。
- **该调整是代码层修改，未做拖动帧率实测，不宣称「已解决」**。
- `app.rs` 中 `menu_system_backdrop = false` 为硬编码：菜单不使用系统背板，绘制为纯主题色不透明圆角渐变。
- 独立 OS viewport + Win10 `window-vibrancy` 方案，以及 framebuffer grab-pass 方案均已**整体撤销/删除**（相关模块 `menu_blur.rs` / `egui_glow` / `glow` / `menu_grab*` 已清理）。菜单打开时 CPU 偏高的真因是入场动画 busy 不收敛造成的自持 60 fps 重绘，已用 0.9 s 硬上限约束，与回读无关。
- 系统背板生效前提：Windows 10 1809+、开启「透明效果」、非高对比度、非远程桌面会话、DWM 合成可用。任一条件不满足会自动回退为不透明底色。

## 3. 插件运行时与 ABI 版本

- 「插件」目前都是编译进 `zenfile_plugins.dll` 的原生 Rust 能力（压缩包、阅读器、索引、打开方式、系统集成），窄 C ABI 与扩展点数据契约存在，但**不加载第三方插件文件**。
- `memory_quota`（64 MiB）与 `memory_limit_bytes` **只有定义与登记，没有读取点或核算逻辑**，不能视为生效的内存隔离。
- 各 DLL 都导出 `*_api_version`，但宿主**没有硬性版本号比对或拒绝加载**：`component_versions()` 只在 `--diagnose` 时展示；所有扩展符号都是可选解析，缺失时对应功能静默降级（提示「组件版本过旧」）。混用不同版本 DLL 不会导致启动失败，但会让部分功能消失。
- `zf-media` 的 `MEDIA_API_VERSION = 4`、`zf-plugins` 的 `PLUGINS_API_VERSION = 3`、`zf-core` 的 `CORE_API_VERSION = 2`，三者互不相关。

## 4. 文件选择接管的技术边界

IAT Hook 只能替换旧式 `comdlg32` 的 `GetOpenFileName*` / `GetSaveFileName*`；`IFileDialog`（COM）、自绘 / 沙盒选择器必须由全局热键 `Ctrl+Alt+O` 覆盖。UI 文案与文档均不宣称「接管所有软件的文件选择框」。详见 [takeover.md](takeover.md)。

## 5. 性能数据边界

- 仓库内**没有基准测试套件**，没有归档的性能实测数据。所有阈值都是设计常量；详见 [performance.md](performance.md#0-先说边界本项目没有基准测试)。
- `dist/ZenFile/config/defaults.json` 是说明性配置副本，宿主不读取；其中 `enumeration_batch_ms = 16` 与源码 `BATCH_FLUSH_MS = 4` 不一致，以源码为准。
- `zf-core` 的 6 个文件原语是同步阻塞的，**无进度回调、无分块、无断点续传、无超时**；异步化、暂停/取消、进度窗口由 `zf-shell/src/ops.rs` 实现。目录枚举也没有超时常量，只有取消标志与 generation 失效。
- 目录变更检测只取当前目录 `len + mtime` 秒级戳，无递归 watcher、无逐文件事件流。

## 6. 发行与合规

| 项 | 约束 |
| --- | --- |
| 字体 | `assets/fonts/*.ttf` 由 `tools/build_fonts.py` 从**本机微软字体**生成子集，`dist/ZenFile/licenses/FONTS.txt` 明确写明「不可再分发」。公开仓库与安装包不应包含；`.gitignore` 已排除。缺失时程序加载系统授权字体，行为一致但常驻内存更大 |
| 图标 | Fluent UI System Icons（Color / Mono），MIT，Copyright (c) 2020 Microsoft Corporation；许可全文与 `SOURCES.txt` 必须随源码保留 |
| Rust 依赖 | 各 crate 按其声明的 MIT / Apache-2.0 / Zlib / OFL 许可，见 `Cargo.lock` |
| 7-Zip / Bandizip | 可选外部后端，二进制不随本项目分发；7-Zip 为 LGPL / 部分 GPL |
| 发布物 | `dist/ZenFile` 与 `installer/ZenFile-Max-0.1.1-setup.exe` 属于构建产物，建议作为 GitHub Release 附件，不提交进仓库 |
| 安装器 `HelpLink` | 当前是占位地址 `https://zenfile.local`，正式发布前需替换 |

## 7. 其它已知不一致

- 设置页 bit5「接管回收站打开」与 5 组打开方式分组在宿主 `loader.rs` 中没有对应常量，通过 `ToggleShellBit(n)` / `shell_assoc` 传给 DLL 处理。
- 源码部分文件头注释与实现不符（「no blur」「不调用系统背板」「属性 3 页签」「CopyFile2」等），详见 [architecture.md](architecture.md#8-源码注释与实现不一致的地方阅读代码时请注意)。
- `ui/dialogs.rs` 文件头写 3 个属性页签，实际 `PROP_TABS` 为 4 个。
- 插件描述文案写「覆盖 60+ 种格式」，而 `capabilities_json()` 报告的格式表实际为 **56 条**，以代码为准。
- `window-vibrancy` 的 `apply_blur` 在远程桌面 / 高对比度 / 透明效果关闭时可能不产生模糊；此时窗口客户区为不透明回退底，不影响功能。
