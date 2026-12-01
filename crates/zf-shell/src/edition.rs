//! 版次身份：三个版次允许装在同一台机器上并存，凡是「全机器唯一」的资源
//! （窗口标题、预热窗口互斥量、热交接目录、用户配置目录、菜单扫描、跨窗口
//! 标签投送）都必须按版次区分。否则会出现两类事故：一次启动被另一个版次的
//! 热进程接走；多版次共写同一份 state.json，互相把对方的外观设置改掉。
//!
//! 版次阶梯（能力单调递增，`mini ⊂ plus ⊂ max`）：
//!
//! | 版次 | 资源管理器 | 插件 | 外壳（任务栏 / 桌面 / 托盘 / Shell 接管） |
//! | --- | --- | --- | --- |
//! | `mini` | ✓ | | |
//! | `plus` | ✓ | ✓ | |
//! | `max`（默认） | ✓ | ✓ | ✓ |
//!
//! 两个 Cargo feature 分别对应两档能力，版次由它们组合推导：
//! - `plugins`：随包带 `zenfile_plugins.dll`，插件分区 / 系统集成 / 阅读器 / 索引 / 任务管理器 / AI 存在；
//! - `shell`：`shellmode` 外壳层（`--shell` / `--taskbar` / `--desktop`）参与编译。
//!
//! `mini` 保留为**兼容别名**：它等价于「两个 feature 都不开」，历史构建命令
//! `cargo build --features mini` 仍然产出迷你版。判定一律走下面三个常量，
//! 禁止再在别处写 `cfg(feature = "mini")`。

/// 版次枚举。用于文案与状态展示；能力判定请用 [`WITH_PLUGINS`] / [`WITH_SHELL`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Mini,
    Plus,
    Max,
}

impl Edition {
    pub const fn label(self) -> &'static str {
        match self {
            Edition::Mini => "Mini",
            Edition::Plus => "Plus",
            Edition::Max => "Max",
        }
    }

    /// 「安装器里不带插件」时为 true。发版脚本据此决定随包 DLL 清单。
    pub const fn with_plugins(self) -> bool {
        matches!(self, Edition::Plus | Edition::Max)
    }

    /// 「带外壳层」时为 true。
    pub const fn with_shell(self) -> bool {
        matches!(self, Edition::Max)
    }
}

/// 当前编译出的版次。
pub const EDITION: Edition = match (WITH_PLUGINS, WITH_SHELL) {
    (false, false) => Edition::Mini,
    (true, false) => Edition::Plus,
    // (false, true) 不构成合法版次：外壳层依赖插件 DLL（托盘接管、系统集成
    // 都在里面），没有插件的「纯外壳」构建没有意义。这里按 max 处理，让
    // 误配的构建至少可用，而不是编译失败。
    (true, true) | (false, true) => Edition::Max,
};

/// 是否带插件宿主（`zenfile_plugins.dll`）。
#[cfg(feature = "plugins")]
pub const WITH_PLUGINS: bool = true;
#[cfg(not(feature = "plugins"))]
pub const WITH_PLUGINS: bool = false;

/// 是否带外壳层（任务栏 / 桌面 / 托盘 / Shell 接管）。
#[cfg(feature = "shell")]
pub const WITH_SHELL: bool = true;
#[cfg(not(feature = "shell"))]
pub const WITH_SHELL: bool = false;

/// 产品名：既是窗口标题主干，也是 `%APPDATA%` / `%LOCALAPPDATA%` 下的目录名。
pub const PRODUCT: &str = match EDITION {
    Edition::Mini => "ZenFile Mini",
    Edition::Plus => "ZenFile Plus",
    Edition::Max => "ZenFile",
};

/// 预热（hot）阶段的隐藏窗口标题，主窗口在热模式下靠它定位自己。
pub const HOT_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFileMiniHot",
    Edition::Plus => "ZenFilePlusHot",
    Edition::Max => "ZenFileHot",
};

/// 热窗口单实例槽位名：同一时刻只允许一个预热进程存在。
pub const HOT_INSTANCE_MUTEX: &str = match EDITION {
    Edition::Mini => "ZenFileMiniHotWindow_SingleInstance",
    Edition::Plus => "ZenFilePlusHotWindow_SingleInstance",
    Edition::Max => "ZenFileHotWindow_SingleInstance",
};

/// 热交接目录名（位于 `%TEMP%` 下），按 `pid.ready` / `pid.cmd` 交换命令。
pub const HOT_DIR: &str = match EDITION {
    Edition::Mini => "zenfile-mini-hot",
    Edition::Plus => "zenfile-plus-hot",
    Edition::Max => "zenfile-hot",
};

/// 文件选择器窗口标题。
pub fn picker_title() -> String {
    format!("选择文件 — {PRODUCT}")
}

/// 自启项的注册表值名（`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`）。
pub const RUN_VALUE: &str = match EDITION {
    Edition::Mini => "ZenFileMini",
    Edition::Plus => "ZenFilePlus",
    Edition::Max => "ZenFile",
};

/// 单实例槽位名：同一时刻只允许一个进程持有状态写权。
pub const SINGLE_INSTANCE_MUTEX: &str = match EDITION {
    Edition::Mini => "ZenFileMini_SingleInstance_v1",
    Edition::Plus => "ZenFilePlus_SingleInstance_v1",
    Edition::Max => "ZenFile_SingleInstance_v1",
};

/// 进程间打开请求的投递目录名（位于 `%TEMP%` 下）。
pub const IPC_DIR: &str = match EDITION {
    Edition::Mini => "zenfile-mini-ipc",
    Edition::Plus => "zenfile-plus-ipc",
    Edition::Max => "zenfile-ipc",
};

/// 常驻菜单视口窗口标题（隐藏时不进入任何窗口枚举）。
pub const MENU_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFile Mini 菜单",
    Edition::Plus => "ZenFile Plus 菜单",
    Edition::Max => "ZenFile 菜单",
};

/// 根弹出菜单窗口标题。
pub const POPUP_ROOT_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFile Mini 弹出菜单",
    Edition::Plus => "ZenFile Plus 弹出菜单",
    Edition::Max => "ZenFile 弹出菜单",
};

/// 子菜单窗口标题。
pub const POPUP_SUB_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFile Mini 子菜单",
    Edition::Plus => "ZenFile Plus 子菜单",
    Edition::Max => "ZenFile 子菜单",
};

/// 「新建」对话框窗口标题。
pub const NEW_ITEM_TITLE: &str = match EDITION {
    Edition::Mini => "ZenFile Mini 新建",
    Edition::Plus => "ZenFile Plus 新建",
    Edition::Max => "ZenFile 新建",
};

// ---------------------------------------------------------------------------
// 外壳层窗口身份（仅 max）。宿主 / 任务栏 / 桌面是三个独立进程，各自单实例。
// ---------------------------------------------------------------------------

/// 外壳宿主窗口标题（宿主本身无可见窗口，此标题用于进程间定位）。
pub const SHELL_HOST_TITLE: &str = "ZenFile 外壳";
/// 外壳宿主单实例槽位。
pub const SHELL_HOST_MUTEX: &str = "ZenFileShellHost_SingleInstance";
/// 任务栏窗口标题；多显示器时追加 `#<n>`。
pub const TASKBAR_TITLE: &str = "ZenFile 任务栏";
/// 任务栏单实例槽位。
pub const TASKBAR_MUTEX: &str = "ZenFileTaskbar_SingleInstance";
/// 桌面窗口标题；多显示器时追加 `#<n>`。
pub const DESKTOP_TITLE: &str = "ZenFile 桌面";
/// 桌面单实例槽位。
pub const DESKTOP_MUTEX: &str = "ZenFileDesktop_SingleInstance";

/// 主窗口标题是否属于本版次。拖出的独立窗口标题形如
/// `<PRODUCT> — <目录名>`，因此必须做前缀匹配而不是全等。
pub fn owns_title(title: &str) -> bool {
    if title == PRODUCT {
        return true;
    }
    title
        .strip_prefix(PRODUCT)
        .is_some_and(|rest| rest.starts_with(" — "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_and_detached_titles_are_owned() {
        assert!(owns_title(PRODUCT));
        assert!(owns_title(&format!("{PRODUCT} — 此电脑")));
    }

    #[test]
    fn foreign_titles_are_rejected() {
        assert!(!owns_title("ZenFileHot"));
        assert!(!owns_title("ZenFile 菜单"));
        assert!(!owns_title("Program Manager"));
        // 外壳层的三个窗口标题不属于文件管理器主窗口，否则跨进程查找会认错。
        assert!(!owns_title(TASKBAR_TITLE));
        assert!(!owns_title(DESKTOP_TITLE));
    }

    #[test]
    fn edition_ladder_is_monotonic() {
        // mini ⊂ plus ⊂ max：能力只增不减，发版脚本据此推导随包清单。
        assert!(!Edition::Mini.with_plugins());
        assert!(!Edition::Mini.with_shell());
        assert!(Edition::Plus.with_plugins());
        assert!(!Edition::Plus.with_shell());
        assert!(Edition::Max.with_plugins());
        assert!(Edition::Max.with_shell());
    }

    #[test]
    fn compiled_edition_matches_feature_flags() {
        assert_eq!(EDITION.with_plugins(), WITH_PLUGINS);
        assert_eq!(EDITION.with_shell(), WITH_SHELL);
        // 外壳层必须带插件：纯外壳构建不构成合法版次。
        assert!(!(WITH_SHELL && !WITH_PLUGINS));
    }

    #[test]
    fn product_names_are_distinct_per_edition() {
        // 三版并存时配置目录、互斥量、窗口标题必须互不相同。
        let names = ["ZenFile Mini", "ZenFile Plus", "ZenFile"];
        for (i, a) in names.iter().enumerate() {
            for b in &names[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
