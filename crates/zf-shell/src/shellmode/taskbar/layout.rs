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

    pub fn slot_w(self) -> f32 {
        match self { Density::Compact => 40.0, Density::Full => 160.0 }
    }
}

pub const START_W: f32 = 44.0;
pub const CLOCK_W: f32 = 92.0;
pub const TRAY_W: f32 = 48.0;
pub const PANEL_TRAY_W: f32 = 22.0;
pub const GAP: f32 = 2.0;
pub const EDGE: f32 = 4.0;

pub fn start_rect(full: Rect, d: Density) -> Rect {
    Rect::from_min_size(
        pos2(full.left() + EDGE, full.top() + EDGE),
        vec2(START_W - 2.0 * EDGE, d.bar_h() - 2.0 * EDGE),
    )
}

pub fn slot_rect(full: Rect, d: Density, x: f32) -> Rect {
    Rect::from_min_size(pos2(x, full.top() + EDGE), vec2(d.slot_w(), d.bar_h() - 2.0 * EDGE))
}

pub fn clock_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - CLOCK_W - TRAY_W, full.top()),
        pos2(full.right() - TRAY_W, full.bottom()),
    )
}

pub fn tray_rect(full: Rect) -> Rect {
    Rect::from_min_max(pos2(full.right() - TRAY_W, full.top()), full.max)
}

/// 固定项与窗口按钮的横坐标序列；右边界已扣掉时钟与托盘。
pub fn slot_xs(full: Rect, d: Density, count: usize) -> Vec<f32> {
    let left = full.left() + START_W;
    let right = full.right() - CLOCK_W - TRAY_W;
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
            let limit = full().right() - CLOCK_W - TRAY_W;
            for x in xs {
                assert!(x + d.slot_w() <= limit + 0.01, "{d:?} {x}");
            }
        }
    }

    #[test]
    fn regions_do_not_overlap() {
        let f = full();
        assert!(start_rect(f, Density::Compact).right() <= f.left() + START_W);
        assert!(clock_rect(f).right() <= tray_rect(f).left());
    }

    #[test]
    fn zero_count_yields_no_slots() {
        assert!(slot_xs(full(), Density::Compact, 0).is_empty());
    }
}
