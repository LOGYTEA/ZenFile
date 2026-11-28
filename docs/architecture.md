# 架构与实现

## 1. 组件拓扑

ZenFile 是**一个可执行文件 + 四个功能 DLL + 两个注入钩子 DLL**，全部由同一个 Cargo workspace 产出。

```mermaid
flowchart TB
  subgraph BUILD["构建产物 · dist/ZenFile"]
    EXE["ZenFile.exe<br/>~154 KiB · 极薄启动器"]
    SHELL["zenfile_shell.dll<br/>UI / 状态机 / 调度"]
    CORE["zenfile_core.dll<br/>文件原语 / 有界模型"]
    MEDIA["zenfile_media.dll<br/>SVG / 图像 / 视频 / 文本"]
    PLUGINS["zenfile_plugins.dll<br/>压缩包 / 阅读器 / 索引 / 系统集成"]
    H64["zenfile_hook64.dll"]
    H32["zenfile_hook32.dll"]
  end
  subgraph SUPPORT["同进程的其他模式"]
    AGENT["ZenFile.exe --agent<br/>常驻热键进程"]
    PICK["ZenFile.exe --pick<br/>独立文件选择器"]
    DETACH["ZenFile.exe --detached<br/>拖出的独立窗口"]
  end
  SETUP["ZenFile-Max / ZenFile-Mini Setup<br/>编译期内嵌整个 dist/ZenFile"]

  EXE -->|libloading, 常驻| SHELL
  SHELL -->|OnceLock, 常驻| CORE
  SHELL -->|按需加载, 空闲 45s FreeLibrary| MEDIA
  SHELL -->|OnceLock, 常驻| PLUGINS
  AGENT -->|LoadLibrary| H64
  AGENT -->|SysWOW64\\rundll32.exe| H32
  AGENT -->|启动| PICK
  SETUP -.->|ZFSETUP1 payload| BUILD
```

`ZenFile.exe` 的 `main.rs` 只有 26 行：用 `libloading` 加载同目录 `zenfile_shell.dll`，取 `zenfile_shell_main() -> i32` 调用，退出码即其返回值。这样 UI/业务逻辑可以整体替换，而安装、图标资源、进程名保持稳定。

## 2. Workspace 与 crate 职责

`Cargo.toml` 声明 6 个成员，统一 `version = 0.1.1`、`edition = 2021`、`rust-version = 1.80`、`license = MIT`。

| crate | 产物 | 类型 | 职责 |
| --- | --- | --- | --- |
| `crates/zf-core` | `zenfile_core.dll` | `rlib + cdylib` | 有界数据模型（`model.rs` 2,690 行）、流式目录枚举（`fs_stream.rs`）、插件契约与扩展点（`plugins.rs`）、6 个同步文件操作原语与格式化 C ABI |
| `crates/zf-media` | `zenfile_media.dll` | `cdylib` | SVG 光栅化（usvg/resvg/tiny-skia）、按字节预算的图片/文本/视频预览、Shell 缩略图与图标、Media Foundation 视频背景 |
| `crates/zf-plugins` | `zenfile_plugins.dll` | `cdylib` | 压缩包、阅读器编解码/导出、全盘索引、打开方式、HKCU 系统集成；C ABI 共 37 个导出 |
| `crates/zf-shell` | `ZenFile.exe` + `zenfile_shell.dll` | `bin + cdylib + rlib` | 全部 egui 绘制、Action reducer、快捷键、动画、材质、托盘、拖放、对话框、pick agent |
| `crates/zf-hook` | `zenfile_hook64/32.dll` | `cdylib` | 零依赖、自包含的全局 `WH_GETMESSAGE` 钩子 + IAT 重定向 |
| `crates/zf-setup` | `ZenFile-Max-0.1.1-setup.exe` | `bin` | 单文件安装器，自绘 Porcelain 风格 UI |

Release profile：`opt-level = "z"`、`lto = true`、`codegen-units = 1`、`strip = true`、`panic = "abort"`，以体积优先。

### 为什么这样拆

1. **UI 线程与 I/O 隔离**：任何可能阻塞的操作都在后台线程或独立 DLL 里，UI 只持有有界状态快照。
2. **按需加载**：`zenfile_media.dll` 体积最大（约 1.4 MiB）且常在预览时才需要，空闲 45 s 后可以 `FreeLibrary` 卸载。
3. **注入安全**：钩子 DLL 会被映射进任意第三方 GUI 进程，因此**零项目依赖**，不加载 `zenfile_shell.dll` / `zenfile_core.dll`，也不在 loader-lock 回调里做实事。
4. **可降级的 ABI**：新增能力以「可选符号」方式解析，旧 DLL 缺失符号时对应功能关闭并提示「组件版本过旧」，而不是启动失败。

## 3. DLL 加载策略（`zf-shell/src/loader.rs`）

| DLL | 策略 | 说明 |
| --- | --- | --- |
| `zenfile_shell.dll` | exe 启动时加载，常驻 | 只检查 `zenfile_shell_main` 符号是否存在，**无版本校验** |
| `zenfile_core.dll` | `OnceLock` 常驻 | 文件副作用、目录 stamp、大小/时间格式化、分类、盘符空间 |
| `zenfile_media.dll` | 按需加载，空闲 45 s 卸载 | `video_preview` / `file_icon` 各开私有句柄，避免慢 Shell provider 阻塞共享互斥量；视频帧用永久句柄 |
| `zenfile_plugins.dll` | `OnceLock` 常驻 | 启动时注册 3 个内置插件描述（`builtin.preview` / `context_menu` / `command`），各登记 64 MiB 配额 |

安装路径发现：从 exe 目录 / cwd 向上最多 6 层找 `assets/fluent-color` 或 `assets/fonts`；DLL 优先 exe 目录，其次 `<root>/target/release`（此处的 `root` 指工作区外 Cargo target 根，不是 `<workspace>/target`）。

### C ABI 边界

所有导出都是 `extern "C"`（钩子 DLL 为 `extern "system"`），边界统一为：

```
输入：const u8* + len（UTF-8，无 NUL 要求）
输出：i32 返回码 或 写入调用方提供的输出缓冲
      0 = 成功，-1 = 无效参数/指针，-2 = 操作失败或缓冲不足
变长 JSON：缓冲不足时返回 -(所需字节数)，宿主扩容后重试
```

**没有 `#[repr(C)]` 结构体**，也没有函数指针回调。跨 DLL 内存由 DLL 分配（`Box::into_raw`），宿主用配对的 `*_free(ptr, len)` 释放。

| ABI | 版本 | 导出数 | 备注 |
| --- | --- | --- | --- |
| core | `CORE_API_VERSION = 2` | 14 个唯一函数 | `zf_core_api_version/copy_file/create_dir/rename/remove_file/remove_tree/trash/dir_stamp/format_size/format_time/classify/free/drive_space/probe` |
| media | `MEDIA_API_VERSION = 4` | 12 个 | `zf_media_icon_render/image_preview/video_thumb/file_icon/text_preview/video_open/next/close/...` |
| plugins | `PLUGINS_API_VERSION = 3` | 37 个 | 清单/贡献点、压缩包、打开方式、阅读器、系统集成、索引 |

**ABI 演进（宿主侧可选符号）**：v3 清单/贡献点/压缩包 → v4 打开方式 → v5 HKCU Shell 接管 → v6 exe 图标 → v7 阅读器编码/Markdown → v8 `reader_save` → v9 `reader_export` → v10 全盘索引 → v10.1 `idx_release`。全部用 `sym(...).ok()` 解析，缺失即 `None`。

**缓冲区上限**：通用 4 MiB，阅读器 32 MiB，`archive_list` 起始 1 MiB / 上限 64 MiB；`parse_icon_payload` 拒绝宽或高 >256 的异常载荷；core 拒绝长度 >64 KiB 的路径参数。

> 保守结论：`component_versions()` 只在 `--diagnose` 时把版本写进 `%TEMP%\zenfile-diagnose.txt`，**没有硬性版本号比对或拒绝加载逻辑**。混用不同版本的 DLL 会让对应功能静默降级。

## 4. 数据流

### 4.1 打开一个目录

```mermaid
sequenceDiagram
  participant U as UI (egui 主线程)
  participant E as Enumerator (后台线程)
  participant C as zf-core
  U->>E: start(tab_id, path)
  Note over E: 旧任务 AtomicBool 置 true<br/>generation += 1<br/>新线程栈 256 KiB
  loop 每 100 项 或 4 ms
    E->>C: read_dir → 每条 1 次 metadata
    E->>U: sync_channel(6) → EnumEvent{batch, generation}
    U->>U: pump() 丢弃 stale generation 批次<br/>追加 entries / 重建 visible 索引
  end
  E->>U: EnumEvent{done, complete, truncated}
  U->>U: show_rows 只绘制可见行
```

切换目录时旧任务的 generation 立刻失效，即使旧线程仍在运行，回传批次也会被丢弃。这是「大目录快速跳转不闪旧内容」的关键。

### 4.2 文件操作

`Action`（`model.rs` 中约 300 行的意图枚举）→ `app.rs` reducer → `ops.rs` 有界队列 → worker 线程分块复制 → `AtomicU64` 进度 → UI 进度视窗。`zf-core` 只提供 6 个同步原语，不参与调度。

### 4.3 图标 / 预览

`ui` 请求 → `coloricons.rs` / `thumbs.rs` 查字节预算 LRU → 未命中则经 `loader.rs` 调 `zenfile_media.dll`（或 Shell provider）→ RGBA 字节跨 C ABI → egui 纹理。慢 Shell provider 用私有 DLL 句柄，避免阻塞其它光栅化请求。

## 5. 状态持久化

| 文件 | 内容 | 写入策略 |
| --- | --- | --- |
| `%APPDATA%\ZenFile\state.json` | `Persisted`：主题、窗格开关、视图/排序/缩放、标签路径、快捷键、布局蓝图、材质、背景、插件设置、系统集成 mask、窗口几何 | `#[serde(default)]` 容错；dirty 且距上次 ≥1,500 ms |
| `%APPDATA%\ZenFile\hash_cache.json` | 文件校验结果，按 (size, mtime) 失效，上限 2,000 条 | 即时 |
| `%APPDATA%\ZenFile\pick_agent.json` | `AgentConfig`：热键、钩子开关、自动确认 | `serde_json::to_string_pretty` |
| `%APPDATA%\ZenFile\picker_favorites.json` | 选择器收藏，上限 12 条 | 即时 |
| `%APPDATA%\ZenFile\index\zenfile-index.bin` | 全盘索引快照 `ZFIDX01\0` | 重建 / 定时 |
| `assets/themes/{dark,light}.json` | 22 个语义色覆盖 | 静态资源 |

`StartupState` 在建窗之前读取（静默启动、窗口几何、最大化），几何需 >500×350 才恢复，否则默认 1320×840。分离窗口 `persist_paths = false`，不覆盖主窗口标签。

## 6. 安装器

`crates/zf-setup/build.rs` 在编译期递归读取 `dist/ZenFile`，写入 `OUT_DIR/zf_payload.bin`：

```
8 字节 magic "ZFSETUP1"
u32 LE 文件数
每条： u16 LE 路径长度 + 路径字节 + u64 LE 数据长度 + 数据
```

`payload.rs` 用 `include_bytes!` 链接进安装器，`OnceLock` 解析并校验 magic。安装时按 4 个固定阶段执行：复制程序文件 → 创建快捷方式 → 登记卸载信息 → 应用系统集成。默认目录 `%LOCALAPPDATA%\Programs\ZenFile`，全部写 HKCU，**无需 UAC**。卸载先还原系统集成（避免删掉实现还原逻辑的 DLL），再删快捷方式、卸载登记与安装目录。

安装器还提供 `--verify`（只解包校验字节长度，不写注册表）、`--demo` / `--demo-auto`（dry run）、`--uninstall`（静默卸载）。UI 为自绘无边框窗口，5 个步骤、动效自绘、文件夹选择器自绘（不用 `SHBrowseForFolderW`）。

## 7. 发布清单与体积

`dist/ZenFile/manifest.json` 记录产品名 / 版本 / profile / 入口 / 组件 + **逐文件相对路径、字节数、SHA-256** 与汇总：

- 完整版：`total_files = 207`，`total_bytes = 14,674,403`（约 13.99 MiB）
- 迷你版：`total_files = 204`，`total_bytes = 10,248,206`（约 9.77 MiB），不含 `zenfile_plugins.dll` 与两个 hook DLL（`edition = "mini"`）
- `components`（完整版 6 项）：`zenfile_shell.dll`、`zenfile_core.dll`、`zenfile_media.dll`、`zenfile_plugins.dll`、`zenfile_hook64.dll`、`zenfile_hook32.dll`；迷你版只剩前 3 项
- 主要二进制：`ZenFile.exe` 157,696 B、`zenfile_shell.dll` 8,606,208 B、`zenfile_media.dll` 1,446,400 B、`zenfile_plugins.dll` 753,152 B、`zenfile_core.dll` 236,032 B

`build_dist.py` 以 1 MiB 分块计算 SHA-256；遇到已被进程映射的钩子 DLL 时先按字节比对，一致则跳过，变化则 `os.replace` 挪成 `.stale.<ms>` 再写入，避免 Windows 拒绝覆写。

## 8. 源码注释与实现不一致的地方（阅读代码时请注意）

以下文件头注释为历史遗留，撰写文档与二次开发时**以可执行代码为准**：

| 位置 | 注释 | 实际 |
| --- | --- | --- |
| `theme.rs` / `ui.rs` 文件头 | "No acrylic, no blur, no offscreen buffers" | `app.rs` 会调用 `sysbackdrop::apply`，存在系统 DWM 背板与自研模糊层 |
| `backdrop.rs` 文件头 | "不调用任何系统背板" | 保留 `system_backdrop` / `menu_system_backdrop` 接口与 `set_system_active` |
| `ui/dialogs.rs` 文件头 | 属性对话框 3 个页签 | `PROP_TABS` 实为 4 个（常规/共享/安全/个性化） |
| `zf-core/src/lib.rs:34` | "CopyFile2 on Windows" | 实际是 `std::fs::copy`，无显式 `CopyFile2` 调用 |
| `ui.rs` 菜单项「清理内存」 | 文案 | 实际动作是 `OpenSpaceAnalysis`（空间占用分析） |
| `ui.rs` | `F8` 临时调试热键 | 注释标注 "REMOVE AFTER VERIFICATION"，不是产品功能 |

另外 `theme.rs` / `ui.rs` 中 `ic::GROUP` 等图标常量、`menu_tint_strength()` 等为遗留保留，不代表存在对应功能。
