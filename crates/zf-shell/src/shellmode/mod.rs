//! 外壳层（仅 `max` 版次）：任务栏、桌面、托盘接管与登录 Shell 接管。
//!
//! 版次边界：整个模块只在 `feature = "shell"` 下参与编译。`mini` / `plus`
//! 的二进制里不出现任何模式名（`--taskbar` 之类），也没有这些窗口。
//!
//! 进程模型（P1 骨架）：
//!
//! ```text
//! --shell     宿主：单实例，拉起并看护 --taskbar / --desktop，崩溃计数与回落
//! --taskbar   任务栏进程：本阶段是顶部骨架条，P2 换成真正的底部任务栏
//! --desktop   桌面进程：本阶段无窗口，只做心跳；P4 接管壁纸与桌面图标
//! ```
//!
//! 为什么 P1 的桌面进程没有窗口：overlay 模式下 explorer 桌面仍在运行，
//! 一个全屏置底窗口会盖住桌面图标，看起来就是「桌面坏了」。桌面层要等到
//! P4 连同壁纸一起接管，届时才建窗口。P1 只需要它作为被看护的子进程存在，
//! 用来验证看护、崩溃计数与回落链路。

#[cfg(windows)]
pub mod guard;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
pub mod winlist;

mod desktop;
pub(crate) mod taskbar;
pub mod thumb;
#[cfg(windows)]
pub mod appbar;

use std::path::PathBuf;

#[cfg(windows)]
use crate::edition;

/// 一次启动请求对应的外壳模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMode {
    /// 宿主：看护任务栏与桌面进程。
    Host,
    /// 任务栏进程。
    Taskbar,
    /// 桌面进程。
    Desktop,
    /// 一次性操作：写入 `HKCU\...\Winlogon\Shell`（不常驻）。
    RegistryApply,
    /// 一次性操作：还原登录 Shell（不常驻）。
    RegistryRestore,
}

impl ShellMode {
    /// 日志与状态展示用的名字。
    pub const fn name(self) -> &'static str {
        match self {
            ShellMode::Host => "shell",
            ShellMode::Taskbar => "taskbar",
            ShellMode::Desktop => "desktop",
            ShellMode::RegistryApply => "shell-enable",
            ShellMode::RegistryRestore => "shell-disable",
        }
    }
}

/// 从命令行解析外壳模式。
///
/// 只认精确匹配的开关；`--shell-enable` / `--shell-disable` 必须先于
/// `--shell` 判定，否则 `--shell` 会把 `--shell-enable` 吞掉。
pub fn parse(args: &[String]) -> Option<ShellMode> {
    let mut found: Option<ShellMode> = None;
    for arg in args {
        let mode = match arg.as_str() {
            "--shell-enable" => ShellMode::RegistryApply,
            "--shell-disable" => ShellMode::RegistryRestore,
            "--shell" => ShellMode::Host,
            "--taskbar" => ShellMode::Taskbar,
            "--desktop" => ShellMode::Desktop,
            _ => continue,
        };
        // 多个模式同时出现时取第一个并记一条警告：静默取最后一个会让
        // 「顺手多打一个参数」变成难以定位的行为变化。
        if found.is_some() {
            guard::log(&format!(
                "ignoring extra mode switch {arg} (already running as {})",
                found.map(ShellMode::name).unwrap_or("?")
            ));
            break;
        }
        found = Some(mode);
    }
    found
}

/// 入口：按模式分发。
pub fn run(mode: ShellMode) -> eframe::Result<()> {
    match mode {
        // 注册表操作没有窗口，返回码即结果。GUI 子系统没有控制台，结果同时
        // 写进 %TEMP%，供安装器与自动化读取。
        ShellMode::RegistryApply => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ZenFile.exe"));
            let (code, msg) = match registry::apply(&exe) {
                Ok(()) => (0, format!("已接管登录外壳：{} --shell", exe.display())),
                Err(e) => (1, format!("接管失败：{e}")),
            };
            write_result(&msg);
            std::process::exit(code);
        }
        ShellMode::RegistryRestore => {
            let (code, msg) = match registry::restore() {
                Ok(()) => (0, "已还原登录外壳".to_owned()),
                Err(e) => (1, format!("还原失败：{e}")),
            };
            write_result(&msg);
            std::process::exit(code);
        }
        ShellMode::Host => guard::run_host(),
        ShellMode::Taskbar => taskbar::run(),
        ShellMode::Desktop => desktop::run(),
    }
}

/// 普通双击启动时自动拉起外壳宿主。
/// 宿主自带单实例，重复调用只会退出，不会拉出第二套任务栏。
#[cfg(all(windows, feature = "shell"))]
pub fn autostart() {
    // 已有宿主或任务栏时不重复拉起：两个 taskbar 抢同一 AppBar/系统任务栏
    // 会把其中一个卡成「未响应」。
    if process_alive(edition::SHELL_HOST_MUTEX) || process_alive(edition::TASKBAR_MUTEX) {
        guard::log("autostart: shell already running; skip");
        return;
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ZenFile.exe"));
    match std::process::Command::new(exe)
        .arg("--shell")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => guard::log(&format!("autostart: shell host pid {}", child.id())),
        Err(e) => guard::log(&format!("autostart: shell host failed: {e}")),
    }
}

#[cfg(not(all(windows, feature = "shell")))]
pub fn autostart() {}

/// 任务栏密度的持久路径：宿主进程与设置页读同一份事实。
fn density_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(edition::PRODUCT).join("shell").join("taskbar_density.json")
}

/// 自绘任务栏是否使用紧凑密度；历史配置缺失时按紧凑处理。
pub fn density_compact() -> bool {
    std::fs::read_to_string(density_path())
        .ok()
        .and_then(|s| serde_json::from_str::<bool>(&s).ok())
        .unwrap_or(true)
}

/// 写入密度并回读一次，设置页显示的值始终等于任务栏下次启动读取的值。
pub fn set_density_compact(compact: bool) -> Result<(), String> {
    let path = density_path();
    let parent = path.parent().ok_or_else(|| "密度配置路径无效".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    std::fs::write(&path, serde_json::to_string(&compact).unwrap_or_else(|_| "true".into()))
        .map_err(|e| format!("写入密度配置失败：{e}"))?;
    if density_compact() != compact {
        return Err("密度配置回读不一致".into());
    }
    Ok(())
}

/// 任务栏图标间距的持久路径：与密度配置同目录，宿主与设置页读同一份事实。
fn icon_gap_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(edition::PRODUCT).join("shell").join("taskbar_icon_gap.json")
}

/// 自绘任务栏是否使用紧档图标间距；配置缺失时按紧档处理。
pub fn icon_spacing_tight() -> bool {
    std::fs::read_to_string(icon_gap_path())
        .ok()
        .and_then(|s| serde_json::from_str::<bool>(&s).ok())
        .unwrap_or(true)
}

/// 写入间距并回读一次，设置页显示的值始终等于任务栏下次启动读取的值。
pub fn set_icon_spacing_tight(tight: bool) -> Result<(), String> {
    let path = icon_gap_path();
    let parent = path.parent().ok_or_else(|| "图标间距配置路径无效".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    std::fs::write(&path, serde_json::to_string(&tight).unwrap_or_else(|_| "true".into()))
        .map_err(|e| format!("写入图标间距配置失败：{e}"))?;
    if icon_spacing_tight() != tight {
        return Err("图标间距配置回读不一致".into());
    }
    Ok(())
}

/// 一次性操作的输出文件（`%TEMP%\zenfile-shell-registry.txt`）。
fn write_result(msg: &str) {
    guard::log(msg);
    let path = std::env::temp_dir().join("zenfile-shell-registry.txt");
    let _ = std::fs::write(path, msg);
}

/// Win32 宽字符缓冲（含结尾 0）。
#[cfg(windows)]
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}


/// 外壳运行时状态。
///
/// 全部字段都是**探测得到的当前事实**，不是配置项：设置页据此告诉用户
/// 「现在到底接管了没有」，而不是让用户从开关状态反推。
#[derive(Clone, Debug)]
pub struct StatusReport {
    /// 宿主进程是否在跑（`(bool, 文本)`）。
    pub host: (bool, String),
    /// 任务栏进程是否在跑。
    pub taskbar: (bool, String),
    /// 桌面进程是否在跑。
    pub desktop: (bool, String),
    /// 系统任务栏当前是否可见。
    pub system_taskbar_visible: bool,
    /// 登录外壳是否已被本程序接管。
    pub registry_applied: bool,
    /// 登录外壳状态文案。
    pub registry_label: String,
}

/// 采集当前状态。所有探测都是「按窗口标题找窗口 / 读一个注册表值」，
/// 成本恒定，可以在设置页每帧调用（内部另有 500 ms 节流缓存）。
#[cfg(windows)]
pub fn status_report() -> StatusReport {
    let host = process_alive(edition::SHELL_HOST_MUTEX);
    let taskbar = process_alive(edition::TASKBAR_MUTEX);
    let desktop = process_alive(edition::DESKTOP_MUTEX);
    let (registry_applied, registry_label) = registry_state();
    StatusReport {
        host: (host, if host { "运行中".into() } else { "未运行".into() }),
        taskbar: (taskbar, if taskbar { "运行中".into() } else { "未运行".into() }),
        desktop: (desktop, if desktop { "运行中".into() } else { "未运行".into() }),
        system_taskbar_visible: guard::system_taskbar_visible(),
        registry_applied,
        registry_label,
    }
}

#[cfg(not(windows))]
pub fn status_report() -> StatusReport {
    StatusReport {
        host: (false, "仅 Windows".into()),
        taskbar: (false, "仅 Windows".into()),
        desktop: (false, "仅 Windows".into()),
        system_taskbar_visible: false,
        registry_applied: false,
        registry_label: "仅 Windows".into(),
    }
}

/// 探测「某个命名互斥量是否已被别的进程持有」。
///
/// 不能直接 `OpenMutexW` 判断存在性后关掉——那会把别人的句柄引用计数改掉。
/// 这里用「尝试创建同名互斥量」：`ERROR_ALREADY_EXISTS` 说明有人在跑，
/// 然后立刻关闭自己的临时句柄。
#[cfg(windows)]
fn process_alive(mutex: &str) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let h = CreateMutexW(std::ptr::null(), 0, wide(mutex).as_ptr());
        if h.is_null() {
            return false;
        }
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        CloseHandle(h);
        existed
    }
}

#[cfg(windows)]
fn registry_state() -> (bool, String) {
    match registry::status() {
        registry::Status::NotApplied => (false, "未接管".into()),
        registry::Status::Applied { .. } => (true, "已接管（重启后生效）".into()),
        registry::Status::Drifted { applied, .. } => (
            false,
            match applied {
                Some(v) => format!("值已被外部改为 {}", short(&v)),
                None => "值已被外部删除".into(),
            },
        ),
    }
}

#[cfg(windows)]
fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= 40 {
        return s.to_owned();
    }
    s.chars().take(39).collect::<String>() + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_each_mode() {
        assert_eq!(parse(&args(&["--shell"])), Some(ShellMode::Host));
        assert_eq!(parse(&args(&["--taskbar"])), Some(ShellMode::Taskbar));
        assert_eq!(parse(&args(&["--desktop"])), Some(ShellMode::Desktop));
        assert_eq!(parse(&args(&["--shell-enable"])), Some(ShellMode::RegistryApply));
        assert_eq!(parse(&args(&["--shell-disable"])), Some(ShellMode::RegistryRestore));
    }

    #[test]
    fn registry_switches_win_over_host_switch() {
        // `--shell` 是 `--shell-enable` 的前缀，判定必须精确匹配，
        // 否则「启用接管」会被当成「启动宿主」而永远不写注册表。
        assert_eq!(
            parse(&args(&["--shell-enable"])),
            Some(ShellMode::RegistryApply)
        );
    }

    #[test]
    fn ignores_unrelated_arguments() {
        assert_eq!(parse(&args(&["--detached", r"C:\Temp"])), None);
        assert_eq!(parse(&args(&[])), None);
    }

    #[test]
    fn first_mode_wins() {
        // 多打一个模式开关时取第一个，不静默改成最后一个。
        assert_eq!(
            parse(&args(&["--taskbar", "--shell"])),
            Some(ShellMode::Taskbar)
        );
    }
}
