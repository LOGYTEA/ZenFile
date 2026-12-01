# 构建与发版

## 0. 目录红线（项目硬性约定，先看这一节）

| 规则 | 说明 |
| --- | --- |
| 唯一可发布构建目录 | `<workspace>/dist/ZenFile`，任何其他构建目录一律禁止 |
| `<workspace>/target` | **绝对不允许存在，一次都不行** |
| Cargo 中间产物 | `.cargo/config.toml` 写死到工作区外绝对路径 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target` |
| 禁止项 | 改回相对路径、用 `CARGO_TARGET_DIR` / `--target-dir` 覆盖、在工作区内另建编译目录 |
| 脚本行为 | `tools/build_dist.py` 与 `tools/rebuild_dist.ps1` 从同一配置读 target 路径，并在发现工作区 `target/` 时**直接报错退出** |
| 自检 | 任何自检都必须显式检查 `<workspace>/target` 不存在，不得用「根目录无散落 exe/dll」冒充合规 |

发版脚本还检查工作区根目录不得散落 `ZenFile.exe` / `zenfile_core.dll` / `manifest.json` 等产物。

---

## 1. 环境准备

| 依赖 | 用途 | 缺失后果 |
| --- | --- | --- |
| Rust 1.80+（MSVC 工具链） | 编译 workspace | 无法构建 |
| Rust target `i686-pc-windows-msvc` | `zenfile_hook32.dll` 与 32 位探针 | `build_hooks.py` / `verify_takeover.py` 失败 |
| Windows SDK `rc.exe` | 把 `.ico` 编进 PE 资源（`zf-shell/build.rs`、`zf-setup/build.rs`） | **静默降级**：exe 无嵌入图标，其余功能正常 |
| Python 3 | 全部 `tools/*.py` | 无法组装发布目录 |
| PowerShell + `WScript.Shell` COM | 创建快捷方式 / `rebuild_dist.ps1` | 安装器快捷方式不可用 |
| `fontTools`（Python 包） | `build_fonts.py` 生成字体子集 | 需使用系统字体回退 |
| 7-Zip `7za.exe` / `7z.exe`（可选） | 完整压缩包格式支持 | 回退到内置 ZIP / GZip |
| `SysWOW64\rundll32.exe` | 承载 32 位全局钩子 | 32 位程序的文件选择接管不可用 |

> 7-Zip 为 LGPL / 部分 GPL，**二进制不随本仓库分发**；`tools/deploy_7zip.py` 只把它复制到本地 `dist/ZenFile` 并更新 `manifest.json`。

---

## 2. 标准发版顺序

同一棵源码树产出三个版次，两个发版脚本都用**位置参数**选版次（缺省 `max`）：

```bash
# 完整版（默认）
cargo build --workspace --release
python tools/build_dist.py release            # 等价于 release max
python tools/build_setup.py                   # 输出 installer/ZenFile-Max-0.1.1-setup.exe

# 标准版（仅插件，无外壳）
cargo build -p zf-shell --release --no-default-features --features plugins
python tools/build_dist.py release plus
python tools/build_setup.py plus              # 输出 installer/ZenFile-Plus-0.1.1-setup.exe

# 迷你版（仅资源管理器）
cargo build -p zf-shell --release --no-default-features --features mini
python tools/build_dist.py release mini
python tools/build_setup.py mini              # 输出 installer/ZenFile-Mini-0.1.1-setup.exe
```

`zf-shell` / `zf-setup` 各有一对能力 feature（`plugins` / `shell`），三版次由它们组合推导，两边必须用同一组 feature，否则安装器的身份字面量与 payload 版次会错配：

| 版次 | feature 组合 | 构建命令 |
| --- | --- | --- |
| `max`（默认） | `plugins` + `shell` | `cargo build --workspace --release` |
| `plus` | `plugins` | `--no-default-features --features plugins` |
| `mini` | 无 | `--no-default-features --features mini` |

`mini` 只是「不带任何能力」的兼容别名；误与 `plugins` 同时启用会被编译期 `compile_error!` 拦下。

**发布物命名**：本地产物与 GitHub Release 附件同名，固定为 `ZenFile-<版次>-<版本>-setup.exe`，版次为 `Max`（完整版，外壳 + 插件）、`Plus`（标准版，仅插件）、`Mini`（迷你版，仅资源管理器），例如 `ZenFile-Max-0.1.1-setup.exe`。版本号由 `build_setup.py` 从 `dist/ZenFile/manifest.json` 读取，源头是 `Cargo.toml` 的 `[workspace.package] version`；发版前只改这一处，安装器文件名、卸载项的 `DisplayVersion`、程序内「关于」页版本号会一起跟随。

| 版次 | 二进制数量 | 产品树 | 安装器 | 特点 |
| --- | --- | --- | --- | --- |
| `max` | 7（含 `zenfile_plugins.dll` 与两个 hook DLL） | 207 文件 / 14.34 MiB | `ZenFile-Max-0.1.1-setup.exe` ≈ 10.95 MiB | 全功能 + 外壳层 |
| `plus` | 7（同 max） | 207 文件 / 11.46 MiB | `ZenFile-Plus-0.1.1-setup.exe` ≈ 9.77 MiB | 全功能，无外壳层 |
| `mini` | 4（`ZenFile.exe` + shell / core / media） | 204 文件 / 9.96 MiB | `ZenFile-Mini-0.1.1-setup.exe` ≈ 8.94 MiB | 无插件宿主、无系统集成、无菜单模糊与自定义背景、无外壳层 |

顺序不可颠倒：

1. `cargo build …` 编译 6 个 crate，产物落在工作区外的 Cargo target。
2. `python tools/build_dist.py release [max|plus|mini]` 组装**唯一**发布树 `dist/ZenFile`。带插件的版次若 `zenfile_hook64/32.dll` 缺失会自动调用 `tools/build_hooks.py release`；迷你版跳过钩子。组装后 `manifest.json` 的 `edition` 字段即为本次版次。
3. `python tools/build_setup.py [max|plus|mini]` 构建 `zf-setup` 并把安装器复制到 `installer/`。其 `build.rs` 会把整个 `dist/ZenFile` 内嵌进安装器，因此步骤 2 必须先完成。

两道版次闸门：`build_dist.py` 用 `zenfile_plugins.dll`（带插件？）与 `--taskbar`（带外壳？）两个字面量判定 Cargo target 里的 `zenfile_shell.dll` 属于哪个版次，不匹配直接退出并打印正确的构建命令；`build_setup.py` 再校验 `manifest.edition` 与请求一致，避免把错版次的 payload 打进安装器。

三个版次可以**同时安装**：安装目录（`ZenFile` / `ZenFile Plus` / `ZenFile Mini`）、卸载键、快捷方式、窗口标题、托盘单实例槽位、配置目录、热启动交接目录全部按版次区分。

**覆盖 `dist` 前必须关闭正在运行的 ZenFile**，否则 DLL 被进程映射，Windows 会拒绝覆写。`build_dist.py` 会把被占用的同名 `.exe` / `.dll` 先 `os.replace` 挪成 `<BUILD>/<name>.stale.<ms>`（`BUILD` 在工作区外）再写新文件，并在切换版次时清掉上一版次残留的二进制。

可选步骤：

```bash
python tools/deploy_7zip.py [7za.exe 路径]   # 部署压缩包后端，同步 manifest
python tools/verify_takeover.py              # 文件选择接管回归（需要 agent 运行）
python tools/build_fonts.py                 # 重新生成字体子集
python tools/make_shortcut.py               # 生成桌面快捷方式
```

---

## 3. 脚本职责

| 脚本 | 作用 |
| --- | --- |
| `build_dist.py` | 拷贝二进制（max / plus 7 个，mini 4 个）+ 6 个 asset 目录 + ico/rgba；写 `config/defaults.json`、3 个 licenses；逐文件 SHA-256（1 MiB 分块）；生成含 `edition` 的 `manifest.json`；对被占用的同名二进制先比对再 `os.replace` 挪成 `<BUILD>/<name>.stale.<ms>`，并清理上一版次残留的 `.exe` / `.dll` |
| `build_hooks.py` | `cargo build -p zf-hook --release`（host / x86_64）+ `--target i686-pc-windows-msvc`，产物改名为 `zenfile_hook64.dll` / `zenfile_hook32.dll`（仅带插件的 max / plus） |
| `build_setup.py` | 校验 `target/` 不存在、dist 已组装；读 `manifest.json` 校验 `edition` 与请求版次一致；`cargo build -p zf-setup --release [--features mini]`；复制安装器到 `installer/ZenFile-Max-0.1.1-setup.exe` 或 `installer/ZenFile-Mini-0.1.1-setup.exe` |
| `deploy_7zip.py` | 从候选路径 / `ZENFILE_7Z_SRC` / `ZENFILE_7Z` / `PATH` 找 7-Zip，复制为 `dist/ZenFile/7za.exe`，重算 `manifest.json` 的 `total_files` / `total_bytes` |
| `verify_takeover.py` | 为 x86_64 / i686 各构建 `zf-hook-probe`（直接 LoadLibrary + `ZenFileHookInitLocal`，6 s 超时）与 `zf-hook-live`（不加载任何 DLL，只靠 agent 全局钩子注入，8 s 超时），跑两组断言 |
| `build_fonts.py` | 从 `C:/Windows/Fonts/msyh.ttc`(index 0)、`segoeui.ttf`、`segmdl2.ttf` 生成 `ZenSans-CJK.ttf` / `ZenSans-Latin.ttf` / `ZenIcons.ttf`（GB2312 遍历 `0xB0..0xF8` × `0xA1..0xFF`） |
| `make_shortcut.py` | 纯 Python 手写 MS-SHLLINK 流，用 `ctypes` 调 `ILCreateFromPathW` 取 PIDL，不依赖 COM 自动化 |
| `rebuild_dist.ps1` | Python 版 `build_dist.py` 的 PowerShell 等价物 |

> **两个组装脚本并不等价**：`build_dist.py` 的 `BINARIES` 含 7 个（含两个 hook DLL）、`ASSET_DIRS` 含 `filetypes`、`manifest.components` 为 6 项；`rebuild_dist.ps1` 只有 5 个二进制、无 `filetypes`、`defaults.components` 多一个 `shell` 键、`manifest.components` 为 4 项。**当前实际发布的 `dist/ZenFile` 与 Python 版一致**，请以 `build_dist.py` 为准。

`installer/` 下另有历史遗留脚本（`ZenFile.iss` / `.nsi` / `.wxs` / `build_installer.bat` 等），不属于当前流水线。

---

## 4. 产物结构

```
dist/ZenFile/
├── ZenFile.exe                 # 极薄启动器（含 PE 图标资源）
├── zenfile_shell.dll           # 全部 UI 与业务逻辑
├── zenfile_core.dll            # 文件原语 / 有界模型
├── zenfile_media.dll           # 图标光栅化 / 预览解码
├── zenfile_plugins.dll         # 压缩包 / 阅读器 / 索引 / 系统集成
├── zenfile_hook64.dll          # 64 位全局钩子
├── zenfile_hook32.dll          # 32 位全局钩子
├── zenfile.ico
├── manifest.json               # 逐文件路径 / 字节数 / SHA-256
├── config/defaults.json        # 默认配置副本（宿主不读取，见下文）
├── assets/                     # fonts / fluent-color / fluent-mono / filetypes / themes / layout-preview
└── licenses/                   # FLUENT-ICONS-LICENSE.txt / FONTS.txt / THIRD-PARTY.txt
```

`manifest.json` 字段：`product`（`ZenFile` / `ZenFile Plus` / `ZenFile Mini`）、`edition`（`max` / `plus` / `mini`）、`version`、`profile`、`entry`、`components`、`files[{path,size,sha256}]`、`total_files`、`total_bytes`。**无时间戳、无签名、无依赖版本表**。当前值：max 207 文件 / 15,038,435 B（约 14.34 MiB），plus 207 文件 / 约 11.46 MiB，mini 204 文件 / 约 9.96 MiB。注意清单把自身也列进了 `files`。`build_dist.py` 组装前会用两个字面量核对 target 目录里的外壳是不是本次版次：`zenfile_plugins.dll`（带插件？）与 `--taskbar`（带外壳？），三版次交错发版时不会把错版次的外壳发出去。

迷你版的 `dist/ZenFile` 里没有 `zenfile_plugins.dll`、`zenfile_hook64.dll`、`zenfile_hook32.dll`，`components` 只剩 shell / core / media，`config/defaults.json` 的 `components` 也只有 core / media。

`config/defaults.json` 是发版脚本写入的说明性默认配置副本，宿主代码并不读取它；其中 `enumeration_batch_ms = 16` 与源码 `BATCH_FLUSH_MS = 4` 不一致，详见 [performance.md](performance.md#0-先说边界本项目没有基准测试)。

---

## 5. 安装器行为

| 阶段 | 动作 |
| --- | --- |
| 0 | 目标 `ZenFile.exe` 已存在且无法写打开 → 报「<产品名> 正在运行，请先退出后重试安装。」 |
| 1 | 复制所选组件（每文件 3 ms 间隔，保持 UI 响应） |
| 2 | 创建开始菜单 / 桌面 `.lnk`（可选组件） |
| 3 | **始终**登记卸载信息到 `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\<ZenFile \| ZenFileMini>`，并把安装器自身复制为 `ZenFileUninstall.exe` / `ZenFileMiniUninstall.exe` |
| 4 | 应用系统集成（复用 `zenfile_plugins.dll` 的 `zf_shellint_apply`，含备份/还原）——**仅 max / plus**；mini 此步为「完成注册」 |

版次差异集中在 `crates/zf-setup/src/identity.rs`：`PRODUCT`、`SETUP_TITLE`、`UNINSTALL_KEY`、`UNINSTALLER`、`FOLDER`（决定 `%LOCALAPPDATA%\Programs\<FOLDER>`、开始菜单组、`C:/Users/Public/<FOLDER>`）、`SHORTCUT`、`WITH_PLUGINS`。可执行文件名与 DLL 名两版次刻意相同：装在不同目录不冲突，脚本、校验表、日志共用一套。

卸载 `--uninstall`：先还原系统集成 → 删快捷方式 → 删卸载登记 → `remove_dir_all` 安装目录。顺序的原因是「不能先删掉实现还原逻辑的 DLL」。

其它入口：

```bash
ZenFileSetup.exe --verify       # 只解包校验字节长度，写 %TEMP%\zenfile-setup-verify.txt，不碰注册表
ZenFileSetup.exe --demo         # dry run，不写任何字节
ZenFileSetup.exe --demo-auto
ZenFile.exe --diagnose          # 把组件 ABI 版本写到 %TEMP%\zenfile-diagnose.txt
```

> 提示：`HelpLink` 当前写的是占位地址 `https://zenfile.local`，正式发布前应改为实际项目地址。

---

## 6. 发版自检清单

- [ ] `<workspace>/target` 不存在（显式检查，不能只看根目录有无散落文件）。
- [ ] 构建前已关闭正在运行的 `ZenFile.exe`（含托盘常驻进程）。
- [ ] `dist/ZenFile/manifest.json` 的 `total_files` / `total_bytes` 与实际目录一致，SHA-256 可复核。
- [ ] `zenfile_hook64.dll` 与 `zenfile_hook32.dll` 位数正确（分别来自 host 与 `i686-pc-windows-msvc`）。
- [ ] `installer/ZenFile-Max-0.1.1-setup.exe --verify` 通过。
- [ ] **公开仓库 / 安装包中不含 `assets/fonts/*.ttf`**（本机微软字体子集，不可再分发）。
- [ ] `dist/` 二进制产物通过 GitHub Release 附件分发，而非提交进仓库；`.gitignore` 已排除。
- [ ] 图标 MIT 许可文本与 `SOURCES.txt` 随源码保留。
- [ ] `HelpLink` / Releases 链接已替换为实际仓库地址。
- [ ] 需要 32 位接管时，`python tools/verify_takeover.py` 的两组探针均通过（live 探针需 `ZenFile.exe --agent` 正在运行）。
