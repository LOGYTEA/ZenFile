//! 版次身份：正式版与精简版允许装在同一台机器上并存，凡是「全机器唯一」
//! 的资源（窗口标题、预热窗口互斥量、热交接目录、用户配置目录、托盘扫描、
//! 跨窗口标签投送）都必须按版次区分。否则会出现两类事故：一次启动被另一个
//! 版次的热进程接走；两版次共写同一份 state.json，互相把对方的外观设置改掉。

/// 产品名：既是窗口标题主干，也是 `%APPDATA%` / `%LOCALAPPDATA%` 下的目录名。
#[cfg(feature = "mini")]
pub const PRODUCT: &str = "ZenFile Mini";
#[cfg(not(feature = "mini"))]
pub const PRODUCT: &str = "ZenFile";

/// 预热（hot）阶段的隐藏窗口标题，主窗口在热模式下靠它定位自己。
#[cfg(feature = "mini")]
pub const HOT_TITLE: &str = "ZenFileMiniHot";
#[cfg(not(feature = "mini"))]
pub const HOT_TITLE: &str = "ZenFileHot";

/// 热窗口单实例槽位名：同一时刻只允许一个预热进程存在。
#[cfg(feature = "mini")]
pub const HOT_INSTANCE_MUTEX: &str = "ZenFileMiniHotWindow_SingleInstance";
#[cfg(not(feature = "mini"))]
pub const HOT_INSTANCE_MUTEX: &str = "ZenFileHotWindow_SingleInstance";

/// 热交接目录名（位于 `%TEMP%` 下），按 `pid.ready` / `pid.cmd` 交换命令。
#[cfg(feature = "mini")]
pub const HOT_DIR: &str = "zenfile-mini-hot";
#[cfg(not(feature = "mini"))]
pub const HOT_DIR: &str = "zenfile-hot";

/// 文件选择器窗口标题。
pub fn picker_title() -> String {
    format!("选择文件 — {PRODUCT}")
}

/// 自启项的注册表值名（`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`）。
#[cfg(feature = "mini")]
pub const RUN_VALUE: &str = "ZenFileMini";
#[cfg(not(feature = "mini"))]
pub const RUN_VALUE: &str = "ZenFile";

/// 托盘 / 单实例槽位名：同一时刻只允许一个进程持有托盘图标与状态写权。
#[cfg(feature = "mini")]
pub const SINGLE_INSTANCE_MUTEX: &str = "ZenFileMini_SingleInstance_v1";
#[cfg(not(feature = "mini"))]
pub const SINGLE_INSTANCE_MUTEX: &str = "ZenFile_SingleInstance_v1";

/// 进程间打开请求的投递目录名（位于 `%TEMP%` 下）。
#[cfg(feature = "mini")]
pub const IPC_DIR: &str = "zenfile-mini-ipc";
#[cfg(not(feature = "mini"))]
pub const IPC_DIR: &str = "zenfile-ipc";

/// 常驻菜单视口窗口标题（隐藏时不进入任何窗口枚举）。
#[cfg(feature = "mini")]
pub const MENU_TITLE: &str = "ZenFile Mini 菜单";
#[cfg(not(feature = "mini"))]
pub const MENU_TITLE: &str = "ZenFile 菜单";

/// 根弹出菜单窗口标题。
#[cfg(feature = "mini")]
pub const POPUP_ROOT_TITLE: &str = "ZenFile Mini 弹出菜单";
#[cfg(not(feature = "mini"))]
pub const POPUP_ROOT_TITLE: &str = "ZenFile 弹出菜单";

/// 子菜单窗口标题。
#[cfg(feature = "mini")]
pub const POPUP_SUB_TITLE: &str = "ZenFile Mini 子菜单";
#[cfg(not(feature = "mini"))]
pub const POPUP_SUB_TITLE: &str = "ZenFile 子菜单";

/// 「新建」对话框窗口标题。
#[cfg(feature = "mini")]
pub const NEW_ITEM_TITLE: &str = "ZenFile Mini 新建";
#[cfg(not(feature = "mini"))]
pub const NEW_ITEM_TITLE: &str = "ZenFile 新建";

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
    }
}