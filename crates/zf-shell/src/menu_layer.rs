//! 右键菜单「独立窗口」渲染的几何换算（纯函数，便于单测）。
//! 渲染入口在 ui.rs::draw_menus_windowed；本模块只放可单测的坐标/尺寸逻辑。
//! 详见 docs/superpowers/specs/2026-11-23-menu-independent-window-design.md

use egui::{Pos2, Vec2};

/// 根菜单 / 子菜单独立窗口标题（`sysbackdrop::find_hwnd_by_title` 靠它定位）。
pub const ROOT_TITLE: &str = crate::edition::POPUP_ROOT_TITLE;
pub const SUB_TITLE: &str = crate::edition::POPUP_SUB_TITLE;

/// 菜单窗口屏幕位置（逻辑点）= 主窗口客户区原点 + 菜单锚点。
pub fn window_pos(client_origin: Pos2, place: Pos2) -> [f32; 2] {
    [client_origin.x + place.x, client_origin.y + place.y]
}

/// 菜单窗口尺寸，夹在显示器范围内且不小于 40pt。
pub fn window_size(w: f32, h: f32, mon: Vec2) -> [f32; 2] {
    [w.clamp(40.0, mon.x.max(40.0)), h.clamp(40.0, mon.y.max(40.0))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn window_pos_adds_client_origin_and_anchor() {
        assert_eq!(
            window_pos(pos2(100.0, 50.0), pos2(320.0, 210.0)),
            [420.0, 260.0]);
    }

    #[test]
    fn window_size_clamps_to_monitor_and_floor() {
        let mon = egui::vec2(1920.0, 1080.0);
        assert_eq!(window_size(280.0, 460.0, mon), [280.0, 460.0]);
        assert_eq!(window_size(3000.0, 460.0, mon), [1920.0, 460.0]);
        assert_eq!(window_size(10.0, 5.0, mon), [40.0, 40.0]);
    }
}
