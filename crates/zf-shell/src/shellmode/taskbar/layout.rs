//! 任务栏几何：纯计算，不依赖 Win32 或 egui 上下文。

use egui::{pos2, vec2, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Compact,
    Full,
}

impl Density {
    /// 紧凑档 40px：36px 放不下图标加一行可读标签，标签会压到指示条上。
    pub fn bar_h(self) -> f32 {
        match self { Density::Compact => 40.0, Density::Full => 48.0 }
    }

    /// 紧凑档 16px：图标加标签要一起装进 32px 槽高，18px 会压到标签行。
    pub fn icon_px(self) -> u32 {
        match self { Density::Compact => 16, Density::Full => 24 }
    }

    /// 纹理分辨率：绘制尺寸的 2 倍，缩小时按 2x 采样，图标不出锯齿。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn icon_tex_px(self) -> u32 {
        self.icon_px().saturating_mul(2)
    }
}

/// 图标间距档：紧档收窄图标中心距，标准档保留旧槽宽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spacing {
    Tight,
    Standard,
}

impl Spacing {
    /// 紧档 44px：40px 放不下 8px 标签，常见应用名会被截成两三个字。
    pub fn slot_w(self, d: Density) -> f32 {
        match (self, d) {
            (Spacing::Tight, Density::Compact) => 44.0,
            (Spacing::Tight, Density::Full) => 92.0,
            (Spacing::Standard, Density::Compact) => 52.0,
            (Spacing::Standard, Density::Full) => 104.0,
        }
    }
}

/// 槽宽过渡：tight 为 1 取紧档、0 取标准档，中间值线性插值；非有限值按标准档。
pub fn slot_w_at(d: Density, tight: f32) -> f32 {
    let t = if tight.is_finite() { tight.clamp(0.0, 1.0) } else { 0.0 };
    let std = Spacing::Standard.slot_w(d);
    std + (Spacing::Tight.slot_w(d) - std) * t
}

pub const START_W: f32 = 44.0;
pub const SEARCH_W: f32 = 150.0;
pub const CLOCK_W: f32 = 112.0;
pub const TRAY_W: f32 = 48.0;
pub const DESKTOP_W: f32 = 12.0;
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

pub fn slot_rect(full: Rect, d: Density, slot_w: f32, x: f32) -> Rect {
    Rect::from_min_size(pos2(x, full.top() + EDGE), vec2(slot_w, d.bar_h() - 2.0 * EDGE))
}

/// 命中矩形：上下扩到整条任务栏，水平沿用绘制矩形，最底一条不再成为死区。
pub fn hit_rect(full: Rect, body: Rect) -> Rect {
    Rect::from_min_max(pos2(body.left(), full.top()), pos2(body.right(), full.bottom()))
}

/// 按钮内图标中心：两档都上移，给底部标签行让位。
pub fn slot_icon_center(slot: Rect, d: Density) -> egui::Pos2 {
    let dy = match d { Density::Compact => -7.0, Density::Full => -8.0 };
    pos2(slot.center().x, slot.center().y + dy)
}

/// 按钮内标签区：底部一行，左右各留 4px；文字必须画在这个矩形里。
/// 底边让出 3px 给指示条，两者不得重叠。
pub fn slot_label_rect(slot: Rect) -> Rect {
    Rect::from_min_max(
        pos2(slot.left() + 4.0, slot.bottom() - 14.0),
        pos2(slot.right() - 4.0, slot.bottom() - 3.0),
    )
}

pub fn show_desktop_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - DESKTOP_W, full.top()),
        pos2(full.right(), full.bottom()),
    )
}

/// 竖条按下态：四边各内缩 1px。12px 宽不允许靠缩放做反馈，缩完会只剩 10px。
pub fn desktop_body(strip: Rect, press: f32) -> Rect {
    let k = if press.is_finite() { press.clamp(0.0, 1.0) } else { 0.0 };
    strip.shrink(k)
}

pub fn clock_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - CLOCK_W - TRAY_W - DESKTOP_W, full.top()),
        pos2(full.right() - TRAY_W - DESKTOP_W, full.bottom()),
    )
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn tray_rect(full: Rect) -> Rect {
    Rect::from_min_max(
        pos2(full.right() - TRAY_W - DESKTOP_W, full.top()),
        pos2(full.right() - DESKTOP_W, full.bottom()),
    )
}

/// 槽宽下限：24px 图标两侧各留 4px，再窄就切图了。
pub const MIN_SLOT_W: f32 = 32.0;

/// 收窄到全部槽位都上屏：可用宽度不够时按槽数均分，新程序不许把已运行图标挤出去。
pub fn fit_slot_w(avail: f32, want: f32, count: usize) -> f32 {
    if count == 0 || !avail.is_finite() { return want; }
    let need = count as f32 * (want + GAP) - GAP;
    if need <= avail { return want; }
    let w = (avail - (count as f32 - 1.0) * GAP) / count as f32;
    w.clamp(MIN_SLOT_W, want)
}

/// 固定项与窗口按钮的横坐标序列；右边界已扣掉搜索、时钟、托盘与显示桌面。
pub fn slot_xs(full: Rect, slot_w: f32, count: usize) -> Vec<f32> {
    let left = full.left() + START_W + SEARCH_W + GAP;
    let right = clock_rect(full).left();
    let step = slot_w + GAP;
    (0..count)
        .map(|i| left + i as f32 * step)
        .take_while(|x| x + slot_w <= right)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, Density::Full.bar_h()))
    }

    fn spacings() -> [Spacing; 2] { [Spacing::Tight, Spacing::Standard] }

    /// 命中矩形：上下边缘落点必命中，x 范围与绘制矩形一致，且不越出整条。
    #[test]
    fn hit_rect_covers_the_whole_bar_height() {
        let f = full();
        for d in [Density::Compact, Density::Full] {
            for body in [start_rect(f, d), search_rect(f, d),
                         slot_rect(f, d, Spacing::Standard.slot_w(d), 52.0)] {
                let hit = hit_rect(f, body);
                let mid = body.center().x;
                assert_eq!((hit.top(), hit.bottom()), (f.top(), f.bottom()), "{d:?} 上下扩满");
                assert!(hit.contains(pos2(mid, f.top() + 0.5)), "{d:?} 顶边落点必须命中");
                assert!(hit.contains(pos2(mid, f.bottom() - 0.5)), "{d:?} 底边落点必须命中");
                assert_eq!((hit.left(), hit.right()), (body.left(), body.right()),
                           "{d:?} x 范围与绘制矩形一致");
                assert!(!hit.contains(pos2(body.left() - 1.0, body.center().y)),
                        "{d:?} 水平方向不得外扩");
                assert!(hit.left() >= f.left() && hit.right() <= f.right(), "{d:?} 不得越出整条");
            }
        }
    }

    #[test]
    fn compact_is_thinner_than_full() {
        assert!(Density::Compact.bar_h() < Density::Full.bar_h());
        assert!(Density::Compact.icon_px() < Density::Full.icon_px());
    }

    /// 两档间距都要放得下：槽位不压时钟左缘，相邻槽位互不重叠。
    #[test]
    fn slots_never_overlap_clock() {
        for d in [Density::Compact, Density::Full] {
            for s in spacings() {
                let slot_w = s.slot_w(d);
                let xs = slot_xs(full(), slot_w, 64);
                let limit = clock_rect(full()).left();
                for x in &xs {
                    assert!(x + slot_w <= limit + 0.01, "{d:?} {s:?} {x} 压到时钟");
                }
                for pair in xs.windows(2) {
                    assert!(pair[0] + slot_w <= pair[1] + 0.01, "{d:?} {s:?} 相邻槽位重叠");
                }
            }
        }
    }

    /// 收窄：可用宽度不够时均分，全部槽位都塞得进，且不小于下限。
    #[test]
    fn fit_slot_w_keeps_every_slot_on_screen() {
        let avail = 900.0;
        let w = fit_slot_w(avail, 52.0, 20);
        assert!(w < 52.0 && w >= MIN_SLOT_W, "必须收窄但不小于下限");
        let total = 20.0 * (w + GAP) - GAP;
        assert!(total <= avail + 0.01, "收窄后必须塞进可用宽度");
        assert_eq!(fit_slot_w(2000.0, 52.0, 20), 52.0, "放得下就不动");
        assert_eq!(fit_slot_w(100.0, 52.0, 20), MIN_SLOT_W, "挤爆也不低于下限");
        assert_eq!(fit_slot_w(0.0, 52.0, 0), 52.0, "没有槽位不改宽");
    }

    /// 紧档必须比标准档窄；过渡值两端取档宽，非法与越界值都被夹回。
    #[test]
    fn tight_spacing_is_narrower_and_lerps() {
        for d in [Density::Compact, Density::Full] {
            let tight = Spacing::Tight.slot_w(d);
            let std = Spacing::Standard.slot_w(d);
            assert!(tight < std, "{d:?} 紧档必须更窄");
            assert_eq!(slot_w_at(d, 1.0), tight, "{d:?} 紧档端点");
            assert_eq!(slot_w_at(d, 0.0), std, "{d:?} 标准档端点");
            assert_eq!(slot_w_at(d, f32::NAN), std, "{d:?} 非法值按标准档");
            assert_eq!(slot_w_at(d, -3.0), std, "{d:?} 下界夹住");
            assert_eq!(slot_w_at(d, 9.0), tight, "{d:?} 上界夹住");
            assert!((slot_w_at(d, 0.5) - (std + tight) * 0.5).abs() < 0.01, "{d:?} 中点线性");
        }
    }

    #[test]
    fn regions_do_not_overlap() {
        let f = full();
        assert!(start_rect(f, Density::Compact).right() <= search_rect(f, Density::Compact).left());
        assert!(search_rect(f, Density::Compact).right() <= clock_rect(f).left());
        assert!(clock_rect(f).right() <= tray_rect(f).left());
        assert!(tray_rect(f).right() <= show_desktop_rect(f).left());    }

    /// 显示桌面条：宽度恒为 12px、右缘贴任务栏右缘、满条高、且不压时钟。
    #[test]
    fn show_desktop_bar_is_twelve_pixels_on_the_right_edge() {
        for w in [1280.0f32, 1920.0, 2560.0] {
            let f = Rect::from_min_size(pos2(0.0, 100.0), vec2(w, Density::Compact.bar_h()));
            let d = show_desktop_rect(f);
            assert!((d.width() - DESKTOP_W).abs() < 0.01, "w={w} 宽度必须保持 12px");
            assert!((d.right() - f.right()).abs() < 0.01, "w={w} 右缘贴任务栏右缘");
            assert_eq!((d.top(), d.bottom()), (f.top(), f.bottom()), "w={w} 满条高");
            let clock = clock_rect(f);
            assert!(d.left() >= clock.right() - 0.01, "w={w} 不得压到时钟");
            assert!(d.left() < d.right(), "w={w} 空矩形点不到");
        }
    }

    /// 按下态四边各内缩 1px，且始终落在静止态竖条之内。
    #[test]
    fn pressed_strip_insets_one_pixel() {
        let f = full();
        let strip = show_desktop_rect(f);
        assert_eq!(desktop_body(strip, 0.0), strip, "静止态不得内缩");
        assert_eq!(desktop_body(strip, f32::NAN), strip, "非法进度按静止态处理");
        let down = desktop_body(strip, 1.0);
        assert!((down.width() - (DESKTOP_W - 2.0)).abs() < 0.01, "按下宽度必须是 10px");
        assert!((down.left() - strip.left() - 1.0).abs() < 0.01, "左缘缩进 1px");
        assert!((strip.right() - down.right() - 1.0).abs() < 0.01, "右缘缩进 1px");
        assert!(strip.contains_rect(down), "按下态不得越出竖条");
    }

    #[test]
    fn zero_count_yields_no_slots() {
        assert!(slot_xs(full(), Spacing::Tight.slot_w(Density::Compact), 0).is_empty());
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
            for s in spacings() {
                let slot_w = s.slot_w(d);
                for x in slot_xs(f, slot_w, 4) {
                    let slot = slot_rect(f, d, slot_w, x);
                    let label = slot_label_rect(slot);
                    assert!(slot.contains_rect(label), "{d:?} {s:?} label 溢出按钮");
                    assert!(slot.contains(slot_icon_center(slot, d)), "{d:?} {s:?} 图标中心出界");
                    // 指示条占 bottom-3..bottom，标签底边必须让开。
                    assert!(label.bottom() <= slot.bottom() - 3.0, "{d:?} {s:?} label 压到指示条");
                }
            }
        }
    }

    /// 图标框与标签行不得重叠：两档密度、两档间距都要留出至少 1px 间隙。
    #[test]
    fn icon_never_overlaps_the_label() {
        let f = full();
        for d in [Density::Compact, Density::Full] {
            for s in spacings() {
                let slot_w = s.slot_w(d);
                for x in slot_xs(f, slot_w, 4) {
                    let slot = slot_rect(f, d, slot_w, x);
                    let c = slot_icon_center(slot, d);
                    let icon = Rect::from_center_size(c, vec2(d.icon_px() as f32, d.icon_px() as f32));
                    let label = slot_label_rect(slot);
                    assert!(slot.contains_rect(icon), "{d:?} {s:?} 图标框溢出按钮");
                    assert!(icon.bottom() <= label.top(), "{d:?} {s:?} 图标压到标签");
                    assert!(label.height() >= 10.0, "{d:?} {s:?} 标签行太矮：{}", label.height());
                }
            }
        }
    }

    /// 两档都保留标签行：文字是任务栏的必备信息，不随密度消失。
    #[test]
    fn both_densities_reserve_a_label_row() {
        for d in [Density::Compact, Density::Full] {
            let slot = slot_rect(full(), d, Spacing::Tight.slot_w(d), 0.0);
            assert!(slot_label_rect(slot).height() >= 10.0, "{d:?}");
        }
        assert!(Density::Compact.icon_px() <= 16, "紧凑档图标须缩小给标签让位");
        assert!(Density::Compact.bar_h() >= 40.0, "紧凑档高度须容纳图标加标签");
        assert!(Spacing::Tight.slot_w(Density::Compact) >= 44.0, "紧档槽宽须放得下可读标签");
    }

    #[test]
    fn compact_bar_sits_on_the_monitor_bottom() {
        // 显示器 0,0,1920,1080、紧凑档 40px ⇒ 任务栏窗口 0,1040,1920,1080。
        let bar = Rect::from_min_size(pos2(0.0, 1080.0 - Density::Compact.bar_h()),
                                      vec2(1920.0, Density::Compact.bar_h()));
        assert_eq!(bar.top(), 1040.0);
        assert_eq!(bar.bottom(), 1080.0);
    }
}
