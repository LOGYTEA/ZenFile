# 文件选择接管：机制、边界与验证

> **先明确边界**：ZenFile 不宣称「接管所有软件的文件选择框」。`IFileDialog`（COM 现代文件框）、自绘文件框与沙箱进程无法被注册表项或 IAT Hook 静默替换，只能由全局热键覆盖。这是技术边界，不是缺少开关。主开关在设置里叫「文件选择接管」，子开关明确写出覆盖范围。

![设置 → 系统集成](screenshots/05-system-integration.png)

## 1. 两套机制并存，缺一不可

| 机制 | 实现 | 覆盖对象 | 不覆盖 |
| --- | --- | --- | --- |
| **真替换** | `crates/zf-hook` 产出 32/64 位 cdylib，全局 `WH_GETMESSAGE` 钩子 + IAT 重定向 | 旧式 `comdlg32` 对话框：`GetOpenFileNameW/A`、`GetSaveFileNameW/A`，以及经 `GetProcAddress` 晚绑定的调用 | `IFileDialog`（COM）、自绘/沙盒选择器、UWP、部分浏览器 |
| **全覆盖** | `zf-shell/src/pickagent.rs` 的 `--agent` 常驻进程，全局热键 **Ctrl+Alt+O** | 任何前台窗口：唤起独立选择器，把路径回填到当前对话框 | 无（只要能定位到可输入的控件；自绘控件退化为 `SendInput` 键入） |

两者互补：钩子负责「无感替换」，热键负责「钩不到也能用」。

## 2. 真替换：钩子与 IAT 重定向

### 注入方式

- 64 位：`ZenFile.exe --agent` 用 `libloading` 加载 `zenfile_hook64.dll`，调用 `InstallZenFileHook`（返回 1 视为成功）。
- 32 位：全局钩子必须由**与目标进程同位数**的进程安装，因此用 `%WINDIR%\SysWOW64\rundll32.exe zenfile_hook32.dll,InstallHook32` 启动一个持有自身消息循环的 32 位宿主。

`InstallZenFileHook` = `SetWindowsHookExW(WH_GETMESSAGE, HookProc, hmod, thread = 0)`（thread 0 即**全局**）；`self_module()` 用 `GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | UNCHANGED_REFCOUNT)` 取自身模块句柄；`UninstallZenFileHook` = `UnhookWindowsHookEx`。`Hooks` 的 `Drop` 负责卸载并结束 rundll32 进程。

### IAT 重定向（`crates/zf-hook/src/lib.rs`）

- 从主模块 PE 头（`0x3c` → `e_lfanew`）读 `DataDirectory[1]`（IMPORT），按 PE32 / PE32+ 分别用 4 / 8 字节 thunk 步长遍历，ordinal 位为 `1<<31` / `1<<63`。
- 只重写 5 个名字：`GetOpenFileNameW`、`GetOpenFileNameA`、`GetSaveFileNameW`、`GetSaveFileNameA`、`GetProcAddress`。
- `patch_iat()` 用 `VirtualProtect(PAGE_READWRITE)` 改**数据槽**，不改代码、不做 trampoline、不触碰 CFG。
- `detour_gpa` 覆盖晚绑定调用者：只对上述 4 个对话框名返回 detour，其它名称透传给原 `GetProcAddress`。
- `HookProc` 在 `HC_ACTION` 时执行一次 `ensure_hooks()`（`Once`），然后 `CallNextHookEx`（安装进程持有的 HHOOK 在注入进程无效，参数传 null）。

### 替换流程

1. `run_picker()` 启动 `ZenFile.exe --pick --pick-out <temp>\zfp-hook-<pid>-<stamp>.txt`，附 `--pick-title/--pick-start/--pick-filter/--pick-multi/--pick-name`。
2. 每 40 ms 轮询结果文件，超时 600 s；首行必须是 `OK`，其后每行一个路径。
3. 多选时按 `OFN_ALLOWMULTISELECT | OFN_EXPLORER` 规范写 `<dir>\0<name>\0…\0\0`，并回填 `lpstr_file_title`、`n_file_offset`、`n_file_extension`。
4. 过滤器 `文本文件\0*.txt;*.md\0…` 解析成 `txt,md,png`（扩展名 ≤12 字符、仅字母数字）。
5. 日志写到 `GetTempPathW()` 下的 `zenfile-hook.log`（注入进程里 `TMP`/`TEMP` 不可靠）。

### 排除名单

约 50 项进程跳过：自有进程（`zenfile.exe` / `zenfilesetup.exe`）、`rundll32.exe`、`explorer.exe`、系统关键进程（csrss / winlogon / services / lsass / svchost / dwm / smss…）、浏览器（chrome / msedge / firefox）、Defender、Shell Experience Host，以及 `workbuddy.exe` / `powershell.exe` / `pwsh.exe` / `cmd.exe` / `python.exe` 与若干自绘选择器常驻进程。

### 零依赖是自包含要求

`zf-hook` 的 `Cargo.toml` **没有任何 crate 依赖**，只链系统 DLL，且 `#![cfg(windows)]`。它被映射进任意第三方 GUI 进程，因此绝不加载 `zenfile_shell.dll` / `zenfile_core.dll` 或任何项目组件，也不在 loader-lock 回调里做实事。

## 3. 全覆盖：pick agent 与独立选择器

| 项 | 值 |
| --- | --- |
| 启动参数 | `ZenFile.exe --agent`（由设置开关调起，`lib.rs` 在单实例检查与 eframe 初始化之前分流） |
| 单实例互斥体 | `ZenFilePickAgent_SingleInstance` |
| 消息循环 | 无窗口 `GetMessageW` + `SetTimer(TIMER_ID = 1, 1500 ms)` 轮询开关与配置 |
| 全局热键 | `Ctrl+Alt+O`，`HOTKEY_ID = 0x5A46`，`MOD_CONTROL \| MOD_ALT \| MOD_NOREPEAT` |
| 选择器 | `ZenFile.exe --pick --pick-out <temp>\zfp-agent-<pid>-<stamp>.txt`，标题「选择文件 — ZenFile」，超时 600 s |
| 回填 | `EnumChildWindows` 找 `Edit` / `ComboBox` → `WM_SETTEXT`；自绘控件改用 `SendInput` + `KEYEVENTF_UNICODE` |
| 自动确认 | 可选，`WM_COMMAND(1)` 或 `VK_RETURN` |
| 日志 | `%TEMP%\zenfile-agent.log` |
| 配置文件 | `%APPDATA%\ZenFile\pick_agent.json`（回退 `dirs::config_dir()` / temp） |

`AgentConfig` 字段（全部 `#[serde(default)]`）：`enable_hotkey`（true）、`enable_hook`（true）、`auto_enter`（false）、`hotkey_mods`、`hotkey_vk`、`hotkey_label`。`enable_hook = false` 时不安装钩子；主开关关闭后 agent 自行退出且不留进程。

独立选择器还维护自己的收藏 `picker_favorites.json`（上限 12 条）与 `zenfile-pick://open?...` URL 协议。

## 4. 开关、注册表与还原

设置页「系统集成」的开关由 `BIT_PICKER = 1 << 4`（bit4）控制；6 个位定义在 `crates/zf-plugins/src/shell_integration.rs`：

| bit | 值 | 含义 |
| --- | --- | --- |
| 0 | 1 | 接管文件夹打开 |
| 1 | 2 | 接管此电脑 |
| 2 | 4 | 接管库打开 |
| 3 | 8 | 接管压缩包打开 |
| 4 | 16 | **文件选择接管** |
| 5 | 32 | 接管回收站打开 |

- `apply` 时写 `HKCU\Software\Classes`，备份到 `HKCU\Software\ZenFile\ShellIntegration\Backup`（键名中 `\` 换成 `|`，原值缺失记 `<ABSENT>`，新建键记入 `CreatedKeys`），并 `SHChangeNotify(SHCNE_ASSOCCHANGED, …)` 刷新 Explorer。
- 开机自启写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的值名 `ZenFilePickAgent`，命令为 `"<exe>" --agent`。
- **`restore_all` 只删除 Run 里 `ZenFilePickAgent` 这一个值，绝不删除 Run 键本身**。
- `status()`：低 16 位为 mask，高 8 位为图标范围，bit31 表示备份存在。
- `PROTECTED_EXTS`（exe/dll/lnk/msi/bat/ps1…）永不接管图标；`all_registered_exts(4000)` 有枚举上限。

> 宿主 `zf-shell/src/loader.rs` 只定义了前 5 个常量（`SHELL_FOLDER/THISPC/LIBRARY/ARCHIVE/PICKER`），设置页 bit5 与打开方式分组通过 `ToggleShellBit(n)` / `shell_assoc` 传给 DLL 处理，宿主侧没有对应常量。

## 5. 验证

```bash
python tools/build_dist.py release          # 缺钩子 DLL 时自动 build_hooks.py
# 启动常驻进程（或由设置开关启动）
dist/ZenFile/ZenFile.exe --agent
python tools/verify_takeover.py
# 只想跑不依赖 agent 的部分：
python tools/verify_takeover.py --skip-live
```

- `zf-hook-probe`：直接 `LoadLibrary` + `ZenFileHookInitLocal`，断言 IAT 拦截生效，6 s 超时。
- `zf-hook-live`：**不加载任何 DLL**，只有 agent 的全局钩子能注入它，8 s 超时，用来验证「真·全局注入」而非进程内自测。
- 环境变量 `ZENFILE_HOOK_SELFTEST_RESULT` 可短路到探针结果文件 `C:\ZenFileTakeoverProbe\verified.txt`（供自动化）。
- 两个探针都针对 `x86_64-pc-windows-msvc` 与 `i686-pc-windows-msvc` 各构建一份。

**agent 运行时的 4 项回归断言全部 PASS** 才算通过；`--skip-live` 只能验证 IAT 拦截，不能验证全局注入。

## 6. 使用建议与风险

- 钩子是**全局** `WH_GETMESSAGE`，会映射到大量 GUI 进程。遇到兼容性问题时优先关闭子开关「接管旧式系统文件框」，保留热键；不要手动删除注册表项，用设置页「还原」以保证备份回滚。
- 自绘控件没有可写文本框时，回填退化为键盘模拟，可能受输入法、焦点或应用自身校验影响；这类场景建议手动复制路径。
- 「回填后自动确认」默认关闭，开启后会在回填路径后自动提交对话框，不适合需要人工复核的场景。
- 32 位支持必须同时具备 `zenfile_hook32.dll`、`i686-pc-windows-msvc` 目标产物与 `SysWOW64\rundll32.exe`。
- 所有写入均在 HKCU，无需管理员权限；卸载或还原时先由 DLL 完成还原，再删除文件（见 [build.md](build.md#5-安装器行为)）。
