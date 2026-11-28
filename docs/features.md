# 功能详解：能力、实现与性能设计

本文按功能域组织。每节给出：**用户可见能力 → 实现位置 → 性能设计 → 对应截图**。所有数值均为源码或 `dist/ZenFile/config/defaults.json` 中的设计常量，不是基准测试结果。

> 全局背景：ZenFile 由 `ZenFile.exe`（极薄启动器）加载 `zenfile_shell.dll`（全部 UI 与状态机），后者再按需加载 `zenfile_core.dll` / `zenfile_media.dll` / `zenfile_plugins.dll`。见 [architecture.md](architecture.md)。

---

## 1. 目录浏览与虚拟列表

![主窗口详细信息视图](screenshots/01-main-window.png)

**能力**

- 三种视图：详细信息、列表、大图标（状态栏按钮 / 右键「查看」/ 设置 / `Alt+1`、`Alt+2`、`Alt+3`）。
- 四种排序：名称、修改日期、类型、大小；文件夹恒优先；名称使用自然排序（`file2` 排在 `file10` 前）；列头点击反转方向。
- 面包屑地址栏（可逐级跳转 + 下拉目录搜索）、前进/后退/上一级、导航窗格「快速访问 / 已固定 / 盘中转站」。
- 缩放 0.7–2.0；显示隐藏项（`Ctrl+H`）与系统文件；「此电脑」显示盘符容量条与设备发现。
- 状态栏显示项目数、选中数、截断提示、**真实进程工作集**（`GetProcessMemoryInfo`）与图标/预览缓存实际字节数。

![此电脑：设备与驱动器](screenshots/13-this-pc.png)

**实现**

- `../crates/zf-core/src/model.rs`：`DirView` 持有 `entries: Vec<Entry>` 与 `visible: Vec<usize>`；`Entry` 只有 6 个字段（名称、路径、是否目录、大小、修改时间、分类）。`reindex()` 用 `sort_unstable_by` **只重排索引**，不克隆条目。
- `../crates/zf-shell/src/ui.rs`：`draw_leaf()` 使用 `egui::ScrollArea::show_rows` 虚拟列表，只绘制当前可见 `range`；大图标视图按每行可容纳的格子数换算出逻辑行数。
- `../crates/zf-core/src/fs_stream.rs`：`Enumerator` 在后台线程 `zenfile-enum-{tab_id}` 枚举，`EnumEvent` 经 `sync_channel` 回传；`generation` + `AtomicBool` 双重失效，切换目录时旧批次直接丢弃。
- 虚拟路径（`::{ZENFILE-PC}`、`::{ZENFILE-RECYCLE}`、`::{ZENFILE-SETTINGS}` 等）在枚举层就被拦截，不会落到 `std::fs::read_dir`，避免 MTP 设备回退报错。

**性能设计**

| 常量 | 值 | 作用 |
| --- | --- | --- |
| `MAX_ENTRIES` | 20,000 | 单目录硬上限，超出标 `truncated` 并在状态栏提示 |
| `CHANNEL_CAP` | 6 | `sync_channel` 容量，枚举侧内存天花板 |
| `BATCH_ITEMS` | 100 | 每批条目数 |
| `BATCH_FLUSH_MS` | 4 | 批未满时的强制 flush 时间窗 |
| worker 栈 | 256 KiB | 每个枚举线程 |
| metadata 调用 | 1 次/条目 | 旧实现为 2 次，大目录会长时间空白 |

`dir_stamp()` 只取当前目录的 `metadata().len()` + `modified()` 秒级时间戳作为廉价变更信号，**不启用递归 watcher、不遍历目录大小、不订阅逐文件事件**；目录监视轮询间隔 1,200 ms。

---

## 2. 搜索、筛选与全盘索引

**能力**

- 地址栏右侧搜索框（`Ctrl+F` 聚焦），对当前目录做实时过滤；高级搜索面板提供类型（7 档）、最小大小（不限 / >1 MB / >10 MB / >100 MB）、区分大小写、递归子文件夹。
- 「全盘」按钮切换到**全盘文件名索引**：状态栏显示 `已索引 N 项` / `正在建立索引 · 已收录 N 项` / `索引为空 · 到插件设置点「立即重建」`。
- 索引可在「设置 → 插件」中重建，排除目录默认包含 `Windows`、`Program Files`、`target` 等。

**实现**

- 当前目录过滤在 `DirView.visible` 上做有界索引筛选，**不重新枚举目录**（`../crates/zf-shell/src/app.rs`）。
- 递归搜索在 `../crates/zf-core/src/model.rs::recursive_search()` 中用 `VecDeque` 做 BFS，结果经 `search_tx/search_rx` channel 回传，只应用最新 `search_gen`。
- 全盘索引在 `../crates/zf-plugins/src/index.rs`：快照文件 `%APPDATA%\ZenFile\index\zenfile-index.bin`，magic `ZFIDX01\0`，bigram 倒排 + CSR 结构；C ABI 为 `zf_index_set/load/clear/release/rebuild/cancel/status/query`。

**性能设计**

| 常量 | 值 | 作用 |
| --- | --- | --- |
| `MAX_DIRS` / `MAX_RESULTS` / `MAX_DEPTH` | 300 / 4,000 / 8 | 递归搜索 BFS 上限 |
| 索引 `max_entries` | 500,000（可配，硬上限 4,000,000） | 索引规模上限 |
| 索引 `max_depth` | 8 | 遍历深度 |
| 索引 `max_results` | 200（可配 1–5,000） | 单次查询上限 |
| `MAX_PATH_POSTINGS` | 12,000,000 | 倒排表上限 |
| 搜索防抖 | 400 ms | 避免逐字符重算 |
| 索引状态轮询 | 500 ms | UI 侧状态刷新 |

索引的 `built_ms` / `elapsed_ms` 是运行时遥测字段，不是可引用的基准数据。

---

## 3. 选择、右键菜单、快捷键与拖拽

![文件上下文右键菜单](screenshots/02-context-menu.png)

**能力**

- 单击 / Ctrl 单击 / Shift 范围选择 / 框选（空白处或日期、类型、大小列按住 0.12 s 起）/ `Ctrl+A`；慢速二次单击名称进入内联重命名。
- 右键菜单：2×4 快捷图标网格（打开、刷新、重命名、属性 / 复制、剪切、删除、粘贴）、打开方式、文件安全检验、在阅读器中打开、压缩包相关操作、解除占用、删除到回收站、复制路径、新建 ▸、查看 ▸、排序方式 ▸、显示/隐藏预览窗格、在此处新建标签页。
- 「新建」一级 14 项（文件夹、快捷方式、文本文档、Markdown、富文本、CSV、JSON、HTML、Python、批处理、PowerShell、位图、ZIP 等），「其他类型」子菜单另有 20 余项并自动发现注册表 `HKCR\.ext\ShellNew` 中的系统类型。
- 拖拽：名称列按下移动 >4 px 起拖；默认跨目录移动，Ctrl/Shift/右键为复制；可拖到导航窗格、文件夹行、列表空白处与「文件中转站」；OLE `IDataObject`/`CF_HDROP`/`DoDragDrop` 支持拖出到外部程序。
- 36 条快捷键可在「设置 → 快捷键」录制 / 清除 / 恢复默认，并检测冲突。

![快捷键设置页](screenshots/08-shortcuts.png)

**默认快捷键（节选）**

| 分类 | 组合 |
| --- | --- |
| 标签 | `Ctrl+T` 新建、`Ctrl+W` 关闭、`Ctrl+Shift+D` 复制标签、`Ctrl+Tab` 下一个、`Ctrl+Shift+W` 关闭其他 |
| 导航 | `Alt+←` / `Alt+→` / `Alt+↑`、`Ctrl+L` 地址栏、`Ctrl+F` 搜索、`F5` 刷新 |
| 文件 | `Ctrl+C/X/V`、`Delete` 到回收站、`F2` 重命名、`Ctrl+Shift+N` 新建文件夹、`Ctrl+Shift+C` 复制路径、`Ctrl+Shift+O` 打开方式 |
| 视图 | `Alt+1/2/3` 三视图、`Alt+P` 预览窗格、`Ctrl+H` 隐藏项、`Ctrl+,` 设置、`Ctrl+Q` 退出 |

**实现**：`../crates/zf-shell/src/shortcuts.rs` 定义 `Cmd`/`Binding`/`Shortcuts`，判定在**按键释放**时触发；`../crates/zf-shell/src/ui.rs::menu_body()` 绘制全部菜单；`../crates/zf-shell/src/native_drag.rs` 实现 OLE 拖出与跟随光标的 layered 窗口；`../crates/zf-shell/src/newitem.rs` 负责新建与 `ShellNew` 发现。

**性能设计**：菜单是独立弹层，预热 2 帧隐藏绘制后才显示（`popup.rs`），关闭动画 150 ms 并在 4 帧后清理（`menu_exit.rs`）；菜单材质当前固定走不透明纯色，不贴材质纹理。快捷键列表在设置页同样做可见行裁剪。

---

## 4. 文件操作与进度窗口

**能力**：复制 / 移动 / 删除到回收站 / 新建 / 重命名 / 粘贴；每个任务一个独立进度视窗，显示即时速度、剩余时间、进度/速度切换，支持暂停 / 继续 / 取消，「关闭窗口不会中断后台任务」；设置页可调队列并发（2 / 4 / 8 路）。

**实现**

- `../crates/zf-shell/src/ops.rs`：有界操作队列，每个任务一个 `std::thread::Builder` worker，分块流式复制，每块检查暂停/取消标志，进度用 `AtomicU64` 发布。
- `../crates/zf-core/src/lib.rs`：提供 6 个同步文件原语（`zf_core_copy_file` / `create_dir` / `rename` / `remove_file` / `remove_tree` / `trash`），删除走 `trash::delete`，**从不硬删除**。
- `../crates/zf-shell/src/filelock.rs`：用 Restart Manager（`rstrtmgr.dll`）定位占用进程，重命名失败时提供「解除占用并重试」。
- `../crates/zf-shell/src/native_drag.rs` 与 `ui.rs` 的命中测试共同完成拖放意图（`CopyTo` / `MoveTo` / `StageAdd`）。

**性能设计**

| 常量 | 值 | 作用 |
| --- | --- | --- |
| 队列最大并发 | 2 / 4 / 8（默认 4） | 设置页可调 |
| 取消宽限期 `GRACE` | 1,400 ms | 等待 worker 退出 |
| worker 轮询间隔 | 30–40 ms | 暂停/取消检查 |
| 哈希 `CHUNK` | 64 KiB | MD5/SHA-1/SHA-256 单遍共用一个读缓冲（`hash.rs`） |
| 哈希缓存 | 2,000 条，按 (size, mtime) 失效 | `hash_cache.json` |

> 边界：`zf-core` 的 6 个 C ABI 原语本身**同步、无进度回调、无断点续传**；异步化、分块、暂停/取消与进度窗口全部由 `zf-shell` 的 `ops.rs` 实现，不要误以为 core 内置了异步复制引擎。

---

## 5. 标签页、分栏与布局编辑器

![WYSIWYG 布局编辑器](screenshots/06-layout-editor.png)

**能力**：多标签（新建 / 复制 / 关闭 / 关闭其他 / 关闭右侧 / 重新加载 / 溢出菜单）、标签拖出为独立 OS 窗口、跨窗口标签 IPC 投送、上下左右拆分；「设置 → 布局」提供拖拽式蓝图编辑器，可重排 5 个 dock 的工具条按钮。

**实现**：`../crates/zf-core/src/model.rs` 定义 `Tab` / `Pane` / 二叉分栏树 `Node::{Leaf, Split}` 与 `LayoutConfig`（蓝图版本 2）；`../crates/zf-shell/src/ui/layout_editor.rs` 是 WYSIWYG 编辑器；跨窗口投送用 `%TEMP%\zenfile-ipc\<pid>\*.tab` 文件 IPC（350 ms 轮询），避免额外钩子。

**性能设计**

| 常量 | 值 |
| --- | --- |
| `HISTORY_CAP` | 每标签前进/后退历史 64 条 |
| `LAYOUT_DOCKS` / `LAYOUT_DOCK_CAP` | 5 个 dock / 每个最多 6 块砖 |
| `LAYOUT_BAR_BUTTON_CAP` | 单栏最多 16 个按钮 |
| 标签动画 `TAB_ANIM` | 0.20 s |
| 标签宽度 | 108–212 px |

---

## 6. 图标、缩略图与预览

**能力**：Fluent UI Color 通用 glyph（窗口 chrome、导航、磁盘）+ 产品专用分格式彩色图标（`assets/filetypes/ft-*.svg`，24×24）；图片 / 视频 / 文本预览；文件夹「照片堆叠」缩略图；`.exe/.lnk/.scr` 的真实 Shell 图标；自定义图片 / 视频背景与暗化调节。

> 图标规则为项目硬约定：所有音频扩展名统一 `ft-wav`，所有压缩包扩展名统一 `ft-zip`；图库未覆盖的类型（图片、纯文本、链接、光盘镜像、文件夹）使用通用 glyph，不硬套。

**实现**

- `../crates/zf-media/src/lib.rs`：SVG → `usvg::Tree` → `tiny-skia::Pixmap` → `resvg::render` → 非预乘 RGBA8；图片预览先 `image_dimensions` 读头再 `thumbnail`，并**在返回前 drop 掉全分辨率缓冲**。
- 视频海报帧与 exe 图标走 Windows Shell `IShellItemImageFactory`（`SHCreateItemFromParsingName` + `GetImage` → `HBITMAP` → `GetDIBits`），用 Triangle 滤波缩到显示尺寸后才跨 ABI；慢 Shell provider 使用私有 DLL 句柄，避免阻塞 UI 线程的图标光栅化。
- 视频背景另有 Media Foundation `IMFSourceReader` 逐帧解码（约 15 Hz），支持 Rgb32/Rgb24/Nv12/I420/Yuy2，EOS 时重开实现无缝循环。
- SVG 光栅化统一由 `zenfile_media.dll::zf_media_icon_render` 完成；新增图标必须用它验证，而非只看浏览器预览。

**性能设计**

| 常量 | 值 | 所属 |
| --- | --- | --- |
| 图标渲染尺寸 | `px.clamp(12, 256)` | zf-media |
| 图片预览最大边 | 1,024 px | zf-media |
| ABI 入参上限 | 16 MiB | zf-media |
| HBITMAP 像素护栏 | 4,194,304（2048²） | zf-media |
| 文本预览窗口 | mmap 前 64 KiB，输出截断 8 KiB | zf-media |
| 缩略图缓存 | 6 MiB，按字节 LRU | `zf-shell/src/thumbs.rs` |
| 缩略图队列 / 在途 | 8 / 最多 2，单后台线程 | `zf-shell/src/thumbs.rs` |
| 图标纹理缓存 | 1.5 MiB（1,536 KiB），按 (图标,尺寸,颜色) LRU | `zf-shell/src/coloricons.rs` |
| 预览缓存 | 8 MiB，仅物化选中项，切换选择即驱逐 | `zf-shell/src/preview.rs` |
| 图片解码上限 | 64 MiB | `zf-shell/src/thumbs.rs` |
| 目录 mtime 检查节流 | 1,500 ms | `zf-shell/src/thumbs.rs` |
| 媒体 DLL 空闲卸载 | 45 s | `zf-shell/src/loader.rs` |

`invalidate()` 会连带清除所有祖先目录的缩略图缓存；`bump_generation()` 全局失效。工作集裁剪（`EmptyWorkingSet`）在空闲 ≥12 s 且距上次 ≥45 s 时执行。

---

## 7. 属性、校验、压缩、空间分析与回收站

![属性对话框 · NTFS/WOF 透明压缩](screenshots/11-properties-compression.png)

**能力**

- 4 页签属性对话框（常规 / 共享 / 安全 / 个性化，固定 560×800 真实视窗）：占用空间、三种时间戳、只读/隐藏、文件安全检验（输入官方校验值比对）、共享与 NTFS 权限、文件夹图标（写 `desktop.ini`）。
- MD5 / SHA-1 / SHA-256 单 worker 一次遍历得出，结果缓存 2,000 条。
- NTFS/WOF 透明压缩：XPRESS4K / 8K / 16K / LZX 四种算法，显示压缩前后占用与节省预估。
- 空间占用分析：TreeMap 扫描树、占用排行与清理参考；磁盘格式化向导（NTFS/FAT32/exFAT/ReFS）。
- 回收站：枚举、原路径、还原、永久删除、清空（需确认）、刷新，全部在后台线程。

**实现**：`../crates/zf-shell/src/ui/dialogs.rs`（属性/进度/格式化/空间/重命名失败等视窗）、`hash.rs`、`compact.rs`（调用 `compact.exe`）、`space.rs`、`sysinfo.rs`（`NetShareEnum` / `icacls`）、`recycle.rs`（`trash` crate `os_limited`）、`devices.rs` / `portable.rs`（MTP/PTP `IShellFolder`）。

**性能设计**

| 常量 | 值 |
| --- | --- |
| `space.rs MAX_NODES / MAX_DEPTH / MAX_TILES` | 60,000 / 12 / 42 |
| 空间扫描缓存 TTL | 600 s |
| 哈希单遍读块 | 64 KiB |
| 回收站轮询 | 1,500 ms |
| 属性对话框尺寸 | 560×800 |

---

## 8. 内置阅读器 / 编辑器

![内置阅读器打开 Markdown 文档](screenshots/10-reader.png)

**能力**：功能区「开始 / 插入 / 视图 / 文件」；排版视图与源码视图双向切换（`Ctrl+E`）、字号调节、自动保存、立即保存（`Ctrl+S`）；插入标题、粗体（`Ctrl+B`）、斜体、代码块、链接、表格、公式、本地图片；视图侧编码下拉、自动换行、语法高亮、符号配对、关键词补全（`Ctrl+Space`）、公式渲染开关；导出 PDF / HTML / Markdown / TXT 与「用系统程序打开」。

> 截图为项目内 `AGENTS.md` 的真实阅读效果，状态栏显示「N 行 · N 字符 · 编码」。

**实现**：数据面在 `../crates/zf-plugins/src/reader.rs` 与 `export.rs`（C ABI `zf_reader_decode/save/export/markdown/encodings`），绘制面在 `../crates/zf-shell/src/ui/reader_page.rs` 及 `reader_highlight.rs` / `reader_completion.rs` / `reader_latex.rs`。DLL 不依赖 egui，只输出结构化 JSON，宿主负责绘制。

- 编码探测顺序：BOM → UTF-8 合法性 → 前 256 字节 NUL 分布 → UTF-16 → 兜底 GBK；共 11 种编码值。
- Markdown 解析为带源码行号 `ln` 的块列表，支持标题、段落、围栏代码、引用、列表、表格、`$$…$$` 与 `$…$` 公式、行内粗斜体/代码/链接/图片，因此排版视图可原地编辑并回写源码。
- 保存按打开时的实际编码写回；目标编码无法表达新字符时整体改存带 BOM 的 UTF-8。
- PDF 导出为纯标准库实现的 PDF 1.4 无压缩流（Helvetica/Courier + `STSong-Light` CJK 双字体），HTML 为内联 base64 图片的单文件。

**性能设计**

| 常量 | 值 |
| --- | --- |
| `READER_MAX_BYTES` | 4 MiB，超限在开头插入「仅显示前 4 MiB」提示 |
| 阅读器 ABI 缓冲上限 | 32 MiB（通用 ABI 为 4 MiB） |
| 实时保存防抖 | 停输入 400 ms |
| 源码/排版视图状态 | 由插件设置 `zenfile.reader` 持久化 |

---

## 9. 压缩包与阅读器插件

**能力**：压缩包浏览、解压到当前位置 / 同名文件夹、压缩为 zip/7z/tar.gz 等；分卷识别（`.001`、`.z01`、`.partN.rar`、`.7z.001`）；打开方式候选发现与「始终使用」；全盘文件名索引。这些能力以「内置插件」形式出现在设置页，但都是编译进 `zenfile_plugins.dll` 的原生 Rust。

![插件页：已安装 / 插件市场](screenshots/07-plugins.png)

**实现**：`../crates/zf-plugins/src/archive.rs`、`openwith.rs`、`shell_integration.rs`、`index.rs`、`reader.rs`。

- 后端分级链：`sevenzip` → `bandizip` → `bsdtar` → `builtin`。7-Zip 探测路径为自定义路径 / `ZENFILE_7Z` 环境变量 / exe 同目录 / 硬编码 Program Files / `PATH`，**不是注册表**；注册表只读用在「打开方式」候选发现（`HKCR\Applications\...`、OpenWithList）。
- 内置回退是纯 Rust ZIP（store + deflate）与 GZip；`zip_central_dir()` 只读文件尾部 `(22+65535)` 字节与中央目录，不整包读入内存。
- 格式表实际 **56 条**（`capabilities_json()` 报告 `formats:56`）；插件描述文案写「60+ 种」，以代码为准。
- 外部命令统一 `CREATE_NO_WINDOW`，避免控制台闪烁。

**性能设计**

| 常量 | 值 |
| --- | --- |
| `MAX_ZIP_ENTRIES` | 50,000 |
| `MAX_CENTRAL_DIR` | 64 MiB |
| `MAX_ZIP_MEMBER` | 512 MiB |
| `archive_list` ABI 缓冲 | 起始 1 MiB，上限 64 MiB |
| 打开方式候选 | 最多 14 个 |
| 插件内存配额 | 64 MiB（**当前只登记、未强制核算**，见 [limitations.md](limitations.md)） |

---

## 10. 主题、材质与外观

![个性化设置：菜单材质与主窗口材质卡片](screenshots/03-personalization.png)

**能力**：明/暗双主题（交叉淡入）、从 `assets/themes/*.json` 覆盖 22 个语义色；菜单材质与主窗口材质各 5 档（无 / 高斯模糊 / 亚克力 / 云母 / 云母 Alt）；自定义图片或视频背景与暗化（0.15–0.9）；导航窗格、预览窗格开关；默认视图与排序。

**实现**：`../crates/zf-shell/src/theme.rs`（调色板与尺寸常量）、`backdrop.rs`（自研模糊/渐变/自定义背景，`box_blur` + 程序化渐变，纹理分级 3 档）、`sysbackdrop.rs`（`window-vibrancy` 系统 DWM 背板）、`app.rs::update()`（按 `(want, dark, blocked)` 签名变化时才调用一次 `apply`）。

**当前实际路径（重要）**：`sysbackdrop::apply` 对 Acrylic / Mica / MicaAlt 三种材质**统一降级为 `apply_blur(Some(acrylic_tint(...)))`**，因为 DWM 每帧采样窗口背后内容会在拖动时明显掉帧；`Kind::Blur` 走 `apply_blur(None)`。菜单的系统背板被硬编码关闭（`app.rs` 中 `menu_system_backdrop = false`），菜单绘制为纯主题色不透明圆角渐变。系统背板不可用时回退到自研不透明底。详见 [limitations.md · 材质降级](limitations.md#2-材质降级)。

**性能设计**

| 常量 | 值 |
| --- | --- |
| 动画时长 | FAST 0.10 / HOVER 0.13 / NORMAL 0.20 / SLOW 0.30 s |
| 动画存储上限 | 每类 320 条，最大存活 8 s，每 1 s 清理 |
| `enter` / `since_change` | 0.9 s 硬收敛上限（防止 busy 自持 60 fps 重绘） |
| 背景纹理 | 单张 ≤1 MiB；分级 640×360 / 480×270 / 256×144 |
| 视频背景 | 约 15 Hz（66 ms）独立线程 |
| 环境探测 | 30 s 一次 |

---

## 11. 系统集成与文件选择接管

![系统集成设置页](screenshots/05-system-integration.png)

**能力**：6 个 HKCU 接管开关（文件夹 / 此电脑 / 库 / 压缩包 / 文件选择接管 / 回收站打开）、全局热键 `Ctrl+Alt+O`、旧式系统文件框接管、回填后自动确认、5 组文件打开方式注册、文件图标接管；「应用与还原」显示运行状态与最近操作。

**实现**：全部注册表写入集中在 `../crates/zf-plugins/src/shell_integration.rs`，写 `HKCU\Software\Classes`，备份到 `HKCU\Software\ZenFile\ShellIntegration\Backup`，并 `SHChangeNotify` 刷新 Explorer；UI 在 `../crates/zf-shell/src/ui.rs`，转发封装在 `loader.rs`。安装器复用同一套 C ABI。

**两套机制与硬边界**见 [takeover.md](takeover.md)：IAT Hook 只能替换旧式 `comdlg32` 对话框，`IFileDialog`（COM）、自绘/沙盒选择器必须由热键覆盖；UI 文案不宣称「接管所有软件的文件选择框」。

**性能设计**：`all_registered_exts(4000)` 有枚举上限；`PROTECTED_EXTS`（exe/dll/lnk/msi/bat/ps1…）永不接管图标；`restore_all` 只删除 HKCU Run 中 `ZenFilePickAgent` 这一个值，**绝不删除 Run 键本身**。

---

## 12. 托盘、会话与状态持久化

**能力**：系统托盘（显示所有窗口 / 隐藏到托盘 / 打开设置 / 退出）、开机自启、静默后台启动、退出挂起到托盘、标签页恢复（全新标签 / 上次位置 / 询问恢复）、全局 Toast 提示。

**实现**：`../crates/zf-shell/src/tray.rs` 在独立 Win32 消息循环线程管理托盘，事件经非阻塞队列交回 UI；`../crates/zf-shell/src/app.rs` 的 `Persisted` / `StartupState` 负责状态读写，`state.json` 用 `serde_json` 保存。

**性能设计**

| 常量 | 值 |
| --- | --- |
| `state.json` 保存节流 | dirty 且距上次 ≥1,500 ms |
| 空闲重绘心跳 | 普通 90 ms / 失焦 200 ms / 托盘菜单 16 ms / 挂起 64 ms / 弹层 20 ms / busy 90 ms（后台 120 ms） |
| Toast | 最多 4 条，存活 5 s，淡出 4 s |
| IPC 轮询 | 350 ms |
| 索引状态轮询 | 500 ms |
| 窗口几何 | 恢复需 >500×350，否则默认 1320×840 |

**状态文件位置**

| 文件 | 用途 |
| --- | --- |
| `%APPDATA%\ZenFile\state.json` | 主状态（主题、视图、标签、快捷键、布局、材质、插件设置…） |
| `%APPDATA%\ZenFile\hash_cache.json` | 文件校验缓存 |
| `%APPDATA%\ZenFile\pick_agent.json` | 接管常驻进程配置 |
| `%APPDATA%\ZenFile\picker_favorites.json` | 独立选择器收藏（上限 12 条） |
| `%APPDATA%\ZenFile\index\zenfile-index.bin` | 全盘索引快照 |

> 主程序**没有收藏/书签**，侧栏「快速访问」是静态条目；「固定到快速访问」是禁用占位。收藏只存在于独立文件选择器中。

---

## 13. 设置页 7 个分区

![常规设置](screenshots/09-general-settings.png) ![系统设置：资源预算](screenshots/12-settings-system.png)

| 分区 | 内容 |
| --- | --- |
| 常规 | 显示隐藏/系统项目、开机自启、静默启动、退出挂起到托盘、启动恢复模式 |
| 个性化 | 主题、导航/预览窗格、默认视图与排序、缩放、两套材质卡片、材质引擎状态、自定义背景 |
| 插件 | 已安装 / 插件市场两子页、插件设置、生命周期、索引立即重建 |
| 布局 | WYSIWYG 拖拽蓝图编辑器 |
| 快捷键 | 36 条命令两列，可录制 / 清除 / 恢复默认 |
| 系统 | 资源预算（条目上限、图标/预览缓存用量、清理缓存、卸载空闲插件）、并发 2/4/8、空闲回收、关于与组件清单 |
| 系统集成 | 6 个接管开关、热键与回填选项、5 组打开方式、文件图标接管、应用与还原 |
