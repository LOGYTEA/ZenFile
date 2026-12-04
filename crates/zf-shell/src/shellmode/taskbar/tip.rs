//! 托盘图标悬停提示：任务栏上方的一行程序名。
//! 任务栏窗口只有一条高，提示画在条内会被裁掉，必须走独立视口。

use egui::{Align2, Color32, FontId, Rect};
use std::time::Instant;

/// 悬停到出提示的延迟：扫过图标不闪。
const DWELL_MS: u64 = 300;
/// 提示条高度、左右内边距与宽度上下限（逻辑点）。
const TIP_H: f32 = 24.0;
const TIP_PAD: f32 = 10.0;
const TIP_MIN_W: f32 = 56.0;
const TIP_MAX_W: f32 = 320.0;
/// 提示与任务栏之间的空隙。
const TIP_GAP: f32 = 6.0;
/// 独立视口标题：只用来在日志里认出自己的窗口。
const TIP_TITLE: &str = "ZenFile 提示";

pub struct Tip {
    /// 本帧悬停目标：程序名与任务栏内槽位矩形。
    want: Option<(String, Rect)>,
    started: Instant,
    /// 提示矩形（逻辑点，屏幕坐标）；None 表示还没到出表时刻。
    pub rect: Option<(f32, f32, f32, f32)>,
}

impl Default for Tip {
    fn default() -> Self {
        Self { want: None, started: Instant::now(), rect: None }
    }
}

impl Tip {
    /// 每帧喂一次悬停目标：换图标才重新计时，同一图标上停住不刷新。
    pub fn set(&mut self, target: Option<(String, Rect)>) {
        let changed = match (&self.want, &target) {
            (Some((a, ra)), Some((b, rb))) => a != b || ra != rb,
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.started = Instant::now();
            self.rect = None;
        }
        self.want = target;
    }
}

/// 悬停满 `DWELL_MS` 后算出提示矩形；返回 true 表示还需要重绘。
pub fn update(tip: &mut Tip, ctx: &egui::Context, bar: (f32, f32, f32, f32)) -> bool {
    let Some((text, slot)) = tip.want.as_ref() else {
        tip.rect = None;
        return false;
    };
    if tip.rect.is_some() { return false; }
    let left = DWELL_MS.saturating_sub(tip.started.elapsed().as_millis() as u64);
    if left > 0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(left + 1));
        return true;
    }
    let ppp = ctx.pixels_per_point().max(0.01);
    let font = FontId::proportional(12.0);
    let text_w = ctx.fonts(|f| f.layout_no_wrap(text.clone(), font, Color32::WHITE).size().x);
    tip.rect = Some(place(*slot, bar, ppp, text_w + TIP_PAD * 2.0));
    ctx.request_repaint();
    true
}

/// 提示落点：槽位上方居中，横向夹在任务栏之内。
fn place(slot: Rect, bar: (f32, f32, f32, f32), ppp: f32, want_w: f32)
    -> (f32, f32, f32, f32) {
    let ppp = ppp.max(0.01);
    let w = want_w.clamp(TIP_MIN_W, TIP_MAX_W);
    let (bx, by, bw) = (bar.0 / ppp, bar.1 / ppp, bar.2 / ppp);
    let x = (bx + slot.center().x - w * 0.5).clamp(bx, (bx + bw - w).max(bx));
    let y = (by + slot.top() - TIP_H - TIP_GAP).max(0.0);
    (x, y, w, TIP_H)
}

/// 在独立视口里画提示；不悬停时不建视口，交给 egui 摘掉窗口。
pub fn show(ctx: &egui::Context, tip: &Tip, bg: Color32, fg: Color32) {
    let spec = tip.rect.zip(tip.want.as_ref()).map(|(r, (t, _))| (r, t.clone()));
    let gate = crate::popup::frame(ctx, "zf-taskbar-tip", spec.is_some());
    let Some((rect, text)) = spec else { return; };
    // 预热帧必须连发：任务栏空闲时 500ms 才出一帧，提示会晚一整拍。
    if !gate.visible { ctx.request_repaint(); }
    let (x, y, w, h) = rect;
    let builder = egui::ViewportBuilder::default()
        .with_title(TIP_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([w, h])
        .with_min_inner_size([w, h])
        .with_max_inner_size([w, h])
        .with_position([x, y])
        .with_always_on_top()
        .with_taskbar(false)
        .with_visible(gate.visible);
    // 淡入 + 上浮：视口本身不透明，动画只作用在文字上。
    let alpha = gate.shown_at
        .map_or(0.0, |at| (at.elapsed().as_secs_f32() / crate::anim::HOVER).clamp(0.0, 1.0));
    if alpha < 1.0 { ctx.request_repaint_after(std::time::Duration::from_millis(16)); }
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-taskbar-tip"),
        builder,
        move |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(bg))
                .show(vctx, |ui| {
                    let r = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w, h));
                    let p = ui.painter();
                    // 整窗铺满：视口没有底层窗口，没画到的像素就是黑的。
                    p.rect_filled(r, egui::CornerRadius::ZERO, bg);
                    p.rect_stroke(r, egui::CornerRadius::ZERO,
                                  egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.30)),
                                  egui::StrokeKind::Inside);
                    let font = FontId::proportional(12.0);
                    let text_rect = r.shrink2(egui::vec2(TIP_PAD - 4.0, 0.0));
                    let label = super::preview::elide_px(ui.ctx(), &text, &font, text_rect.width());
                    p.with_clip_rect(text_rect).text(
                        egui::pos2(text_rect.center().x, text_rect.center().y + 3.0 * (1.0 - alpha)),
                        Align2::CENTER_CENTER, label, font, crate::anim::dim(fg, alpha));
                });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAR: (f32, f32, f32, f32) = (0.0, 1040.0, 1920.0, 40.0);

    fn slot(cx: f32) -> Rect {
        Rect::from_min_size(egui::pos2(cx - 12.0, 4.0), egui::vec2(24.0, 32.0))
    }

    #[test]
    fn tip_sits_above_the_bar_centred_on_its_slot() {
        let (x, y, w, _) = place(slot(600.0), BAR, 1.0, 120.0);
        assert!((x + w * 0.5 - 600.0).abs() < 0.01, "提示必须对中槽位");
        assert!(y + TIP_H <= BAR.1, "提示不得压在任务栏上");
    }

    #[test]
    fn tip_stays_inside_the_bar_width() {
        let (x, _, _, _) = place(slot(6.0), BAR, 1.0, 200.0);
        assert_eq!(x, 0.0, "左缘槽位的提示夹到任务栏左边界");
        let (x, _, w2, _) = place(slot(1918.0), BAR, 1.0, 200.0);
        assert!((x + w2 - 1920.0).abs() < 0.01, "右缘槽位的提示夹到右边界");
    }

    #[test]
    fn tip_width_is_clamped() {
        assert_eq!(place(slot(600.0), BAR, 1.0, 10.0).2, TIP_MIN_W);
        assert_eq!(place(slot(600.0), BAR, 1.0, 9999.0).2, TIP_MAX_W);
    }

    #[test]
    fn changing_the_target_restarts_the_dwell() {
        let mut tip = Tip::default();
        tip.set(Some(("微信".into(), slot(600.0))));
        let first = tip.started;
        tip.set(Some(("微信".into(), slot(600.0))));
        assert_eq!(tip.started, first, "同一图标不重新计时");
        std::thread::sleep(std::time::Duration::from_millis(2));
        tip.set(Some(("QQ".into(), slot(660.0))));
        assert!(tip.started > first, "换图标必须重新计时");
        assert!(tip.rect.is_none());
    }
}