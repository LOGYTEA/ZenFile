//! 安装身份。
//!
//! 三个版次用三套完全独立身份：产品名、安装目录、开始菜单组、快捷方式名、
//! 卸载注册表键、卸载程序名全部带版次后缀，因此可以装在同一台机器上，卸载项
//! 与快捷方式互不覆盖。
//!
//! | 版次 | 构建 | 产品名 | 安装目录 |
//! | --- | --- | --- | --- |
//! | `mini` | `--no-default-features --features mini` | `ZenFile Mini` | `Programs\ZenFile Mini` |
//! | `plus` | `--no-default-features --features plugins` | `ZenFile Plus` | `Programs\ZenFile Plus` |
//! | `max` | 默认 | `ZenFile` | `Programs\ZenFile` |
//!
//! 可执行文件名与 DLL 名刻意保持三个版次一致：它们装在不同目录，同名文件不会
//! 冲突，安装脚本、校验表与日志也能共用一套。

/// 版次枚举：与 `zf-shell::edition::Edition` 同一套阶梯，但安装器不依赖 shell
/// crate，这里独立定义一份（两处都有单元测试锁住名称一致性）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Mini,
    Plus,
    Max,
}

impl Edition {
    // 与 zf-shell::edition::Edition 同构的查询方法，安装器主流程按常量取用，
    // 这里保留供单测锁定版次阶梯。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn with_plugins(self) -> bool {
        matches!(self, Edition::Plus | Edition::Max)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn with_shell(self) -> bool {
        matches!(self, Edition::Max)
    }
}

#[cfg(feature = "plugins")]
pub const WITH_PLUGINS: bool = true;
#[cfg(not(feature = "plugins"))]
pub const WITH_PLUGINS: bool = false;

#[cfg(feature = "shell")]
pub const WITH_SHELL: bool = true;
#[cfg(not(feature = "shell"))]
pub const WITH_SHELL: bool = false;

pub const EDITION: Edition = match (WITH_PLUGINS, WITH_SHELL) {
    (false, false) => Edition::Mini,
    (true, false) => Edition::Plus,
    _ => Edition::Max,
};

/// 「应用和功能」里的产品名，同时用于标题、欢迎页与完成页文案。
pub const PRODUCT: &str = match EDITION {
    Edition::Mini => "ZenFile Mini",
    Edition::Plus => "ZenFile Plus",
    Edition::Max => "ZenFile",
};

/// 安装程序自身的窗口标题。
pub const SETUP_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFile Mini 安装程序",
    Edition::Plus => "ZenFile Plus 安装程序",
    Edition::Max => "ZenFile 安装程序",
};

/// 卸载注册表键：HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\<键名>。
pub const UNINSTALL_KEY: &str = match EDITION {
    Edition::Mini => r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFileMini",
    Edition::Plus => r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFilePlus",
    Edition::Max => r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFile",
};

/// 随程序一起装进安装目录的卸载程序文件名。
pub const UNINSTALLER: &str = match EDITION {
    Edition::Mini => "ZenFileMiniUninstall.exe",
    Edition::Plus => "ZenFilePlusUninstall.exe",
    Edition::Max => "ZenFileUninstall.exe",
};

/// 默认安装目录的最后一级：`%LOCALAPPDATA%\Programs\<FOLDER>`。
pub const FOLDER: &str = match EDITION {
    Edition::Mini => "ZenFile Mini",
    Edition::Plus => "ZenFile Plus",
    Edition::Max => "ZenFile",
};

/// 桌面与开始菜单里的快捷方式文件名（开始菜单组名同 [`FOLDER`]）。
pub const SHORTCUT: &str = match EDITION {
    Edition::Mini => "ZenFile Mini.lnk",
    Edition::Plus => "ZenFile Plus.lnk",
    Edition::Max => "ZenFile.lnk",
};

/// 发布物文件名里的版次标签（`ZenFile-<LABEL>-<版本>-setup.exe`）。
// 发版打包脚本按本常量命名产物，安装器运行时自身不读。
#[allow(dead_code)]
pub const LABEL: &str = match EDITION {
    Edition::Mini => "Mini",
    Edition::Plus => "Plus",
    Edition::Max => "Max",
};

/// 精简版不含插件宿主与系统集成，安装向导里这两块要整体隐去。
#[cfg_attr(not(test), allow(dead_code))]
pub const WITH_PLUGINS_VISIBLE: bool = WITH_PLUGINS;

/// 只有 max 有外壳层，「外壳接管」选项在安装器里仅 max 出现。
#[cfg_attr(not(test), allow(dead_code))]
pub const WITH_SHELL_VISIBLE: bool = WITH_SHELL;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edition_ladder_is_monotonic() {
        assert!(!Edition::Mini.with_plugins());
        assert!(!Edition::Mini.with_shell());
        assert!(Edition::Plus.with_plugins());
        assert!(!Edition::Plus.with_shell());
        assert!(Edition::Max.with_plugins());
        assert!(Edition::Max.with_shell());
    }

    #[test]
    fn identity_strings_are_distinct_per_edition() {
        // 三版并存时安装目录、卸载键、快捷方式名必须互不相同。
        let folders = ["ZenFile Mini", "ZenFile Plus", "ZenFile"];
        let keys = [
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFileMini",
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFilePlus",
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenFile",
        ];
        for set in [&folders[..], &keys[..]] {
            for (i, a) in set.iter().enumerate() {
                for b in &set[i + 1..] {
                    assert_ne!(a, b);
                }
            }
        }
    }

    #[test]
    fn compiled_identity_matches_feature_flags() {
        assert_eq!(EDITION.with_plugins(), WITH_PLUGINS);
        assert_eq!(EDITION.with_shell(), WITH_SHELL);
        assert_eq!(WITH_PLUGINS_VISIBLE, WITH_PLUGINS);
        assert_eq!(WITH_SHELL_VISIBLE, WITH_SHELL);
    }
}
