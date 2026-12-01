//! 任务栏几何：纯计算，不依赖 Win32 或 egui 上下文。

use egui::{pos2, vec2, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Compact,
    Full,
}

impl Density {
    pub fn bar_h(self) -> f32 {
        match self { Density::Compact => 36.0, Density::Full => 48.0 }
    }

    pub fn icon_px(self) -> u32 {
        match self { Density::Compact => 20, Density::Full => 24 }
    }

    /// 纹理分辨率：绘制尺寸的 2 倍，缩小时按 2x 采样，图标不出锯齿。
    pub fn icon_tex_px(self) -> u32 {
        self.icon_px().saturating_mul(2)
    }

    pub fn slot_w(self) -> f32 {
        match self { Density::Compact => 40.0, Density::Full => 160.0 }
    }
}

pub const START_W: f32 = 44.0;
pub const SEARCH_W: f32 = 150.0;
pub const CLOCK_W: f32 = 112.0;
pub const TRAY_W: f32 = 48.0;
pub const DESKTOP_W: f32 = 12.0;
pub const PANEL_TRAY_W: f32 = 24.0;
pub const GAP: f32 = 2.0;
pub const EDGE: f32 = 4.0;

pub fn start_rect(full: Rect, d: Density) -> Rect {
    Rect::from_min_size(
        pos2(full.left() + EDGE, full.top() + EDGE),
        vec2(START_W - 2.0 * EDGE, d.bar_h() - 2.0 * EDGE),
    )
}

pub fn search_rect(full: Rect, d: Density) -> Rect {
    let start = start_rect(full, d);
    Rect::from_min_size(
        pos2(start.right() + GAP, full.top() + EDGE),
        vec2(SEARCH_W - GAP, d.bar_h() - 2.0 * EDGE),
    )
}

pub fn slot_rect(full: Rect, d: Density, x: f32) -> Rect {
    Rect::from_min_size(pos2(x, full.top() + EDGE), vec2(d.slot_w(), d.bar_h() - 2.0 * EDGE))
}

/// 按钮内图标中心：紧凑档居中，标准档上移给标签让位。
pub fn slot_icon_center(slot: Rect, d: Density) -> egui::Pos2 {
    let dy = match d { Density::Compact => 0.0, Density::Full => -8.0 };
    pos2(slot.center().x, slot.center().y + dy)
}

/// 按钮内标签区：底部一行，左右各留 4px；文字必须画在这个矩形里。
pub fn slot_label_rect(slot: Rect) -> Rect {
    Rect::from_min_max(
        pos2(slot.left() + 4.0, slot.bottom() - 13.0),
        pos2(slot.right() - 4.0, slot.bottom() - 2.0),
    )
}

pub fn show_desktop_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - DESKTOP_W, full.top()),
        pos2(full.right(), full.bottom()),
    )
}

pub fn clock_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - CLOCK_W - TRAY_W - DESKTOP_W, full.top()),
        pos2(full.right() - TRAY_W - DESKTOP_W, full.bottom()),
    )
}

pub fn tray_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - TRAY_W - DESKTOP_W, full.top()),
        pos2(full.right() - DESKTOP_W, full.bottom()),
    )
}

/// 固定项与窗口按钮的横坐标序列；右边界已扣掉搜索、时钟、托盘与显示桌面。
pub fn slot_xs(full: Rect, d: Density, count: usize) -> Vec<f32> {
    let left = full.left() + START_W + SEARCH_W + GAP;
    let right = clock_rect(full).left();
    let step = d.slot_w() + GAP;
    (0..count)
        .map(|i| left + i as f32 * step)
        .take_while(|x| x + d.slot_w() <= right)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 36.0))
    }

    #[test]
    fn compact_is_thinner_than_full() {
        assert!(Density::Compact.bar_h() < Density::Full.bar_h());
        assert!(Density::Compact.icon_px() < Density::Full.icon_px());
    }

    #[test]
    fn slots_never_overlap_clock() {
        for d in [Density::Compact, Density::Full] {
            let xs = slot_xs(full(), d, 64);
            let limit = clock_rect(full()).left();
            for x in xs {
                assert!(x + d.slot_w() <= limit + 0.01, "{d:?} {x}");
            }
        }
    }

    #[test]
    fn regions_do_not_overlap() {
        let f = full();
        assert!(start_rect(f, Density::Compact).right() <= search_rect(f, Density::Compact).left());
        assert!(search_rect(f, Density::Compact).right() <= clock_rect(f).left());
        assert!(clock_rect(f).right() <= tray_rect(f).left());
        assert!(tray_rect(f).right() <= show_desktop_rect(f).left());    }

    #[test]
    fn zero_count_yields_no_slots() {
        assert!(slot_xs(full(), Density::Compact, 0).is_empty());
    }

    #[test]
    fn icon_texture_is_sampled_at_twice_the_draw_size() {
        for d in [Density::Compact, Density::Full] {
            assert_eq!(d.icon_tex_px(), d.icon_px() * 2);
        }
    }

    #[test]
    fn labels_stay_inside_the_slot() {
        let f = full();
        for d in [Density::Compact, Density::Full] {
            for x in slot_xs(f, d, 4) {
                let slot = slot_rect(f, d, x);
                let label = slot_label_rect(slot);
                assert!(slot.contains_rect(label), "{d:?} label 溢出按钮");
                assert!(slot.contains(slot_icon_center(slot, d)), "{d:?} 图标中心出界");
            }
        }
    }

    #[test]
    fn compact_bar_sits_on_the_monitor_bottom() {
        // 显示器 0,0,1920,1080、紧凑档 36px ⇒ 任务栏窗口 0,1044,1920,1080。
        let bar = Rect::from_min_size(pos2(0.0, 1080.0 - Density::Compact.bar_h()),
                                      vec2(1920.0, Density::Compact.bar_h()));
        assert_eq!(bar.top(), 1044.0);
        assert_eq!(bar.bottom(), 1080.0);
    }
}
