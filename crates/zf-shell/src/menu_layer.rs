//! 右键菜单「独立窗口」渲染的几何换算（纯函数，便于单测）。
//! 渲染入口在 ui.rs::draw_menus_windowed；本模块只放可单测的坐标/尺寸逻辑。
//! 详见 docs/superpowers/specs/2026-11-23-menu-independent-window-design.md

use egui::{Align, Align2, Pos2, Rect, Vec2};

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

/// 卡片「贴住锚点的那个角」（pivot）→ OS 窗口左上角。
///
/// `menu_place_in` 返回的 `place` 是**卡片上与锚点对齐的那个点**，配 `pivot`
/// 才知道卡片朝哪边长；egui 的 `Area` 认 pivot，但
/// `ViewportBuilder::with_position` 只认窗口左上角。独立窗口若把 `place` 直接
/// 当左上角，向上/向左翻的菜单仍朝右下生长——屏幕底部右键时整张菜单被推出
/// 屏幕（用户实测「菜单消失到屏幕外」）。
///
/// 折算出左上角后再整体夹进 `area`（显示器工作区）：高度估计（`hint`）与实际
/// 内容高总要差几帧，夹一下才能保证四条边永远在屏幕内。
pub fn window_topleft(place: Pos2, pivot: Align2, size: [f32; 2], area: Rect) -> [f32; 2] {
    let mut left = place.x;
    let mut top = place.y;
    if pivot.x() == Align::RIGHT { left -= size[0]; }
    if pivot.y() == Align::BOTTOM { top -= size[1]; }
    // 窗口比工作区还大时（超小屏 / 超长菜单）先贴住上/左缘，交给菜单内部滚动。
    let max_x = (area.right() - size[0]).max(area.left());
    let max_y = (area.bottom() - size[1]).max(area.top());
    [left.clamp(area.left(), max_x), top.clamp(area.top(), max_y)]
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

    /// 向下展开（LEFT_TOP）：窗口左上角就在锚点。
    #[test]
    fn window_topleft_keeps_anchor_for_top_left_pivot() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1050.0));
        assert_eq!(
            window_topleft(pos2(700.0, 300.0), Align2::LEFT_TOP, [210.0, 340.0], area),
            [700.0, 300.0]);
    }

    /// 屏幕底部右键（向上翻）：窗口底边贴锚点，左上角要减去窗口高。
    #[test]
    fn window_topleft_lifts_window_when_flipped_up() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1050.0));
        assert_eq!(
            window_topleft(pos2(700.0, 998.0), Align2::LEFT_BOTTOM, [210.0, 340.0], area),
            [700.0, 658.0]);
    }

    /// 屏幕右缘右键（向左翻）：窗口右边缘贴锚点，左上角要减去窗口宽。
    #[test]
    fn window_topleft_shifts_left_when_flipped_sideways() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1050.0));
        assert_eq!(
            window_topleft(pos2(1868.0, 400.0), Align2::RIGHT_TOP, [210.0, 340.0], area),
            [1658.0, 400.0]);
    }

    /// 高度估计偏小而实际越界时，夹进工作区（底边不得露到屏幕外）。
    #[test]
    fn window_topleft_clamps_inside_work_area() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1050.0));
        assert_eq!(
            window_topleft(pos2(700.0, 1000.0), Align2::LEFT_TOP, [210.0, 340.0], area),
            [700.0, 710.0]);
        assert_eq!(
            window_topleft(pos2(1900.0, 400.0), Align2::LEFT_TOP, [210.0, 340.0], area),
            [1710.0, 400.0]);
    }
}
