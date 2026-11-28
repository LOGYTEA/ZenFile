//! 安装身份。
//!
//! mini 版（`--features mini`）用一套完全独立身份：产品名、安装目录、
//! 开始菜单组、快捷方式名、卸载注册表键、卸载程序名全部带 `Mini` 后缀，
//! 因此可以和完整版装在同一台机器上，卸载项与快捷方式互不覆盖。
//!
//! 可执行文件名与 DLL 名刻意保持两种版次一致：两个版次装在不同目录，
//! 同名文件不会冲突，安装脚本、校验表与日志也能共用一套。

/// 「应用和功能」里的产品名，同时用于标题、欢迎页与完成页文案。
#[cfg(not(feature = "mini"))]
pub const PRODUCT: &str = "ZenFile";
#[cfg(feature = "mini")]
pub const PRODUCT: &str = "ZenFile Mini";

/// 安装程序自身的窗口标题。
#[cfg(not(feature = "mini"))]
pub const SETUP_TITLE: &str = "ZenFile 安装程序";
#[cfg(feature = "mini")]
pub const SETUP_TITLE: &str = "ZenFile Mini 安装程序";

/// 卸载注册表键：HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\<键名>。
#[cfg(not(feature = "mini"))]
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFile";
#[cfg(feature = "mini")]
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFileMini";

/// 随程序一起装进安装目录的卸载程序文件名。
#[cfg(not(feature = "mini"))]
pub const UNINSTALLER: &str = "ZenFileUninstall.exe";
#[cfg(feature = "mini")]
pub const UNINSTALLER: &str = "ZenFileMiniUninstall.exe";

/// 默认安装目录的最后一级：完整版 `%LOCALAPPDATA%\Programs\ZenFile`，
/// 精简版 `%LOCALAPPDATA%\Programs\ZenFile Mini`。
#[cfg(not(feature = "mini"))]
pub const FOLDER: &str = "ZenFile";
#[cfg(feature = "mini")]
pub const FOLDER: &str = "ZenFile Mini";

/// 桌面与开始菜单里的快捷方式文件名（开始菜单组名同 [`FOLDER`]）。
#[cfg(not(feature = "mini"))]
pub const SHORTCUT: &str = "ZenFile.lnk";
#[cfg(feature = "mini")]
pub const SHORTCUT: &str = "ZenFile Mini.lnk";

/// 精简版不含插件宿主与系统集成，安装向导里这两块要整体隐去。
#[cfg(not(feature = "mini"))]
pub const WITH_PLUGINS: bool = true;
#[cfg(feature = "mini")]
pub const WITH_PLUGINS: bool = false;

/// 位置页的说明句。
pub fn location_hint() -> String {
    format!("{PRODUCT} 将安装到此文件夹，可直接使用默认值，或指定任意目录。")
}

/// 完成页的说明句。
pub fn done_hint() -> String {
    if WITH_PLUGINS {
        format!("{PRODUCT} 已就绪。所有接管项都能在「设置 → 系统集成」里随时还原。")
    } else {
        format!("{PRODUCT} 已就绪，可直接从开始菜单或桌面快捷方式启动。")
    }
}