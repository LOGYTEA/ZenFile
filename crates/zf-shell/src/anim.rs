//! Shared, bounded animation layer.
//!
//! egui's `Context::data_mut` temporary slots are NOT purged between frames:
//! keeping one entry per hovered row / visited path would grow without bound
//! and break the "memory never grows with content" rule. Instead ALL animation
//! state lives in ONE `AnimStore` slot with hard, age-based caps. The store is
//! independent of the number of files, tabs or menus ever shown.
//!
//! Only animations that are actually in progress request repaints, so an idle
//! window still sleeps. All easing is cubic-out (fast to react, gentle to
//! settle), matching Win11's motion language.

use egui::{Color32, Context, Id, Rect, Vec2};
use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;

/// Motion durations in seconds.
pub const FAST: f32 = 0.10;
/// Hover feedback must react on the very first frames; a long symmetric curve
/// reads as input lag. 0.16s is short enough to feel direct, long enough for the
/// fade-out to remain visible at 60Hz.
pub const HOVER: f32 = 0.16;
/// A widget that was not painted for this long (scrolled out, popup closed,
/// window asleep) must not inherit a stale hover value on its next appearance.
const STALE_GAP: f64 = 0.25;
pub const NORMAL: f32 = 0.14;
pub const SLOW: f32 = 0.15;

const STORE_KEY: &str = "zenfile-anim-store";
/// Hard per-kind entry cap; total state can never exceed ~4 x 320 entries.
const CAP: usize = 320;
const MAX_AGE: f64 = 8.0;

pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t.clamp(0.0, 1.0) }

#[derive(Clone, Default)]
struct BoolAnim { v: f32, used: f64 }
#[derive(Clone, Default)]
struct ValAnim { cur: f32, from: f32, to: f32, start: f64, used: f64 }
#[derive(Clone, Default)]
struct TimeAnim { start: f64, used: f64 }
#[derive(Clone, Default)]
struct ChangeAnim { token: u64, start: f64, used: f64 }

#[derive(Clone, Default)]
struct AnimStore {
    bools: HashMap<u64, BoolAnim>,
    values: HashMap<u64, ValAnim>,
    times: HashMap<u64, TimeAnim>,
    changes: HashMap<u64, ChangeAnim>,
    dwells: HashMap<u64, TimeAnim>,
    last_prune: f64,
}

fn cap<T>(m: &mut HashMap<u64, T>, used: impl Fn(&T) -> f64) {
    if m.len() <= CAP { return; }
    let mut v: Vec<(f64, u64)> = m.iter().map(|(k, x)| (used(x), *k)).collect();
    v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, k) in v.iter().take(m.len() - CAP + CAP / 4) { m.remove(k); }
}

impl AnimStore {
    fn prune(&mut self, now: f64) {
        if now - self.last_prune < 1.0 { return; }
        self.last_prune = now;
        self.bools.retain(|_, v| now - v.used < MAX_AGE);
        self.values.retain(|_, v| now - v.used < MAX_AGE);
        self.times.retain(|_, v| now - v.used < MAX_AGE);
        self.changes.retain(|_, v| now - v.used < MAX_AGE);
        self.dwells.retain(|_, v| now - v.used < MAX_AGE);
        cap(&mut self.bools, |v| v.used);
        cap(&mut self.values, |v| v.used);
        cap(&mut self.times, |v| v.used);
        cap(&mut self.changes, |v| v.used);
        cap(&mut self.dwells, |v| v.used);
    }
}

/// Runs `f` against the single shared store. Context methods must NOT be
/// called from inside `f` (that would re-enter the context write lock), so the
/// closure reports whether a follow-up repaint is needed.
fn with<R>(ctx: &Context, f: impl FnOnce(&mut AnimStore, f64) -> (R, bool)) -> R {
    let now = ctx.input(|i| i.time);
    let (out, busy) = ctx.data_mut(|d| {
        let s = d.get_temp_mut_or_insert_with(Id::new(STORE_KEY), AnimStore::default);
        s.prune(now);
        f(s, now)
    });
    if busy { ctx.request_repaint_after(Duration::from_millis(16)); }
    out
}

fn h(k: impl Hash) -> u64 { egui::util::hash(k) }

/// Eased 0..1 transition towards a boolean target (hover, selected, visible).
///
/// Both directions are animated. State starts at 0 so the first hover fades in
/// instead of appearing fully lit; a long gap means the widget disappeared, so
/// the state is cleared rather than resurrecting an old highlight.
#[inline]
pub fn fade(ctx: &Context, key: impl Hash, on: bool, secs: f32) -> f32 {
    let k = h(key);
    with(ctx, |s, now| {
        let e = s.bools.entry(k).or_insert(BoolAnim { v: 0.0, used: now });
        let gap = now - e.used;
        let mut dt = gap.clamp(0.0, 0.1) as f32;
        if gap > STALE_GAP { e.v = 0.0; dt = 0.0; }
        e.used = now;
        let target = if on { 1.0 } else { 0.0 };
        let step = dt / secs.max(0.001);
        e.v = if on { (e.v + step).min(1.0) } else { (e.v - step).max(0.0) };
        let busy = (e.v - target).abs() > 0.0005;
        // Asymmetric by design: entering uses cubic-out so the highlight is
        // already ~60% visible on the second frame (no "slow to react" feel),
        // while leaving keeps the smooth in-out ramp so the fade is visible.
        (if on { ease(e.v) } else { ease_in_out(e.v) }, busy)
    })
}

/// Eased number interpolation (zoom, pane width, indicator position).
#[inline]
pub fn number(ctx: &Context, key: impl Hash, target: f32, secs: f32) -> f32 {
    let k = h(key);
    with(ctx, |s, now| {
        let e = s.values.entry(k).or_insert(ValAnim {
            cur: target, from: target, to: target, start: now, used: now,
        });
        if (e.to - target).abs() > 0.00001 {
            e.from = e.cur;
            e.to = target;
            e.start = now;
        }
        let p = ((now - e.start) as f32 / secs.max(0.001)).clamp(0.0, 1.0);
        e.cur = e.from + (e.to - e.from) * ease(p);
        e.used = now;
        (e.cur, p < 1.0 && (e.cur - target).abs() > 0.0001)
    })
}

/// 矩形插值：`from` 与 `target` 之间按缓动过渡。
///
/// `from` 只在**目标发生变化的那一帧**注入一次（新窗格首次出现、分栏比例
/// 刚被拖动），之后逐帧从当前值逼近 `target`。`number` 本身只会从"当前值"
/// 重新缓动，新窗格首帧的当前值恰好等于目标值，因此必须显式写入起点，
/// 否则永远看不到"从窄缝长开"。
#[inline]
pub fn number_rect(ctx: &Context, key: impl Hash, from: egui::Rect,
                   target: egui::Rect, secs: f32) -> (egui::Rect, bool) {
    let base = h(key);
    let (x, bx) = rect_component(ctx, base ^ 0x11, from.min.x, target.min.x, secs);
    let (y, by) = rect_component(ctx, base ^ 0x22, from.min.y, target.min.y, secs);
    let (w, bw) = rect_component(ctx, base ^ 0x33, from.width(), target.width(), secs);
    let (hh, bh) = rect_component(ctx, base ^ 0x44, from.height(), target.height(), secs);
    let r = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w.max(1.0), hh.max(1.0)));
    (r, bx || by || bw || bh)
}

/// `number` 的变体：**首次**创建时从 `from` 出发（新窗格从窄缝长开），
/// 之后目标变化只重新计时、从当前值继续（拖分栏线不滞后）。
#[inline]
fn rect_component(ctx: &Context, key: impl Hash, from: f32, target: f32,
                  secs: f32) -> (f32, bool) {
    let k = h(key);
    with(ctx, |s, now| {
        let fresh = !s.values.contains_key(&k);
        let e = s.values.entry(k).or_insert(ValAnim {
            cur: from, from, to: target, start: now, used: now,
        });
        if fresh {
            e.cur = from;
            e.from = from;
            e.to = target;
            e.start = now;
        } else if (e.to - target).abs() > 0.01 {
            e.from = e.cur;
            e.to = target;
            e.start = now;
        }
        let p = ((now - e.start) as f32 / secs.max(0.001)).clamp(0.0, 1.0);
        e.cur = e.from + (e.to - e.from) * ease(p);
        e.used = now;
        let busy = p < 1.0 && (e.cur - target).abs() > 0.05;
        ((e.cur, busy), busy)
    })
}

/// Exponential follower for a CONTINUOUSLY moving target (pointer-driven/// ghosts). Unlike `number`, a changed target does not restart the easing
/// from zero every frame, so the value keeps gliding instead of freezing.
#[inline]
pub fn follow(ctx: &Context, key: impl Hash, target: f32, secs: f32) -> f32 {
    let k = h(key);
    with(ctx, |s, now| {
        let e = s.values.entry(k).or_insert(ValAnim {
            cur: target, from: target, to: target, start: now, used: now,
        });
        let dt = (now - e.used).clamp(0.0, 0.1) as f32;
        e.used = now;
        e.to = target;
        e.cur += (target - e.cur) * (dt / secs.max(0.001)).min(1.0);
        (e.cur, (e.cur - target).abs() > 0.05)
    })
}

/// Teleport a follower. Called when a NEW gesture begins so the ghost does
/// not glide in from the previous drag's last position.
#[inline]
pub fn snap(ctx: &Context, key: impl Hash, value: f32) {
    let k = h(key);
    with(ctx, |s, now| {
        let e = s.values.entry(k).or_insert(ValAnim {
            cur: value, from: value, to: value, start: now, used: now,
        });
        e.cur = value;
        e.from = value;
        e.to = value;
        e.start = now;
        e.used = now;
        ((), false)
    })
}

/// One-shot entrance with an optional stagger delay. Keys should include the
/// directory generation so a navigation restarts the stagger.
#[inline]
pub fn enter(ctx: &Context, key: impl Hash, delay: f32, secs: f32) -> f32 {
    let k = h(key);
    with(ctx, |s, now| {
        let e = s.times.entry(k).or_insert(TimeAnim { start: now, used: now });
        e.used = now;
        let p = ((now - e.start - delay as f64) / secs as f64).clamp(0.0, 1.0) as f32;
        // 入场动画是一次性的。条目被 CAP 淘汰后重建、或 stagger delay
        // 异常偏大时，p 会长期 < 1，busy 就自持成「请求重绘 -> 下一帧又
        // busy」的 60fps 死循环（实测菜单打开时单核 ~90%）。硬上限 0.9s：
        // 正常入场 0.3s 内结束，视觉零影响；异常条目到点强制收敛。
        (ease(p), p < 1.0 && (now - e.start) < 0.9)
    })
}

/// Entrance progress that RESTARTS whenever `token` changes. Ideal for content
/// re-created on navigation, selection, section or view-mode changes.
pub fn since_change(ctx: &Context, key: impl Hash, token: impl Hash, secs: f32) -> f32 {
    let (k, tk) = (h(key), h(token));
    with(ctx, |s, now| {
        let e = s.changes.entry(k).or_insert(ChangeAnim { token: tk, start: now, used: now });
        e.used = now;
        if e.token != tk {
            e.token = tk;
            e.start = now;
            return (0.0, true);
        }
        let p = ((now - e.start) / secs as f64).clamp(0.0, 1.0) as f32;
        // 同样的自持循环保险：token 反复变化时也必须在 0.9s 内收敛。
        (ease(p), p < 1.0 && (now - e.start) < 0.9)
    })
}

/// Hover dwell: true only after the pointer has stayed on the same target for
/// `secs` without interruption. Leaving resets the clock, so re-entering a
/// cell always costs the full delay again.
///
/// Used by menus that expand on hover: opening instantly makes a flyout pop
/// up on every casual pass of the pointer, which also blocks the neighbouring
/// cells. A short dwell keeps the flyout deliberate.
#[inline]
pub fn dwell(ctx: &Context, key: impl Hash, on: bool, secs: f32) -> bool {
    let k = h(key);
    let mut wait: Option<f32> = None;
    let hit = with(ctx, |s, now| {
        if !on {
            s.dwells.remove(&k);
            return (false, false);
        }
        let e = s.dwells.entry(k).or_insert(TimeAnim { start: now, used: now });
        e.used = now;
        let elapsed = (now - e.start) as f32;
        if elapsed >= secs {
            (true, false)
        } else {
            wait = Some(secs - elapsed);
            (false, false)
        }
    });
    // The dwell has to finish on its own: while the pointer sits still egui
    // stops repainting, so without this the flyout would only appear after
    // the next mouse move.
    if let Some(w) = wait {
        ctx.request_repaint_after(Duration::from_secs_f32(w.clamp(0.001, 1.0)));
    }
    hit
}

/// Decaying highlight used when a value changes (percent, counters).
pub fn pulse(ctx: &Context, key: impl Hash, token: impl Hash, secs: f32) -> f32 {
    1.0 - since_change(ctx, key, token, secs)
}

// ---------------------------------------------------------------------------
// colour / geometry helpers
// ---------------------------------------------------------------------------

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| lerp(x as f32, y as f32, t).round() as u8;
    Color32::from_rgba_unmultiplied(
        ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()), ch(a.a(), b.a()),
    )
}

/// Fade a colour towards fully transparent (used for popups and entrances).
pub fn dim(c: Color32, t: f32) -> Color32 {
    let a = (c.a() as f32 * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn over(under: Color32, above: Color32, t: f32) -> Color32 { mix(under, above, t) }

pub fn shift(r: Rect, dx: f32, dy: f32) -> Rect { r.translate(Vec2::new(dx, dy)) }

/// Scale a rect around its centre.
pub fn scale(r: Rect, s: f32) -> Rect {
    Rect::from_center_size(r.center(), r.size() * s)
}

pub fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_size(
        egui::pos2(lerp(a.min.x, b.min.x, t), lerp(a.min.y, b.min.y, t)),
        Vec2::new(lerp(a.width(), b.width(), t), lerp(a.height(), b.height(), t)),
    )
}

/// Entrance transform: slide up a few pixels while fading in.
pub fn rise(r: Rect, t: f32, px: f32) -> Rect { shift(r, 0.0, (1.0 - t) * px) }

pub fn pressed_scale(ctx: &Context, key: impl Hash, down: bool) -> f32 {
    1.0 - 0.06 * fade(ctx, key, down, FAST)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用受控时间驱动一帧，返回该帧里 `dwell` 的判定。
    fn frame(ctx: &Context, t: f64, on: bool, key: &str, secs: f32) -> bool {
        let mut out = false;
        let input = egui::RawInput { time: Some(t), ..Default::default() };
        let _ = ctx.run(input, |c| {
            out = dwell(c, key, on, secs);
        });
        out
    }

    fn fade_frame(ctx: &Context, t: f64, on: bool, key: &str, secs: f32) -> f32 {
        let mut out = 0.0;
        let input = egui::RawInput { time: Some(t), ..Default::default() };
        let _ = ctx.run(input, |c| { out = fade(c, key, on, secs); });
        out
    }

    fn rect_frame(ctx: &Context, t: f64, key: &str, from: egui::Rect,
                  target: egui::Rect, secs: f32) -> (egui::Rect, bool) {
        let mut out = (target, false);
        let input = egui::RawInput { time: Some(t), ..Default::default() };
        let _ = ctx.run(input, |c| { out = number_rect(c, key, from, target, secs); });
        out
    }

    /// 新窗格必须从窄缝长开，而不是第一帧就整个出现；结束后必须收敛。
    #[test]
    fn pane_rect_grows_from_a_slit_and_settles() {
        let ctx = Context::default();
        let target = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 600.0));
        let slit = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(1.0, 600.0));
        let (r0, busy0) = rect_frame(&ctx, 0.0, "pane", slit, target, 0.20);
        assert!(r0.width() < target.width() * 0.2, "首帧应是窄缝: {}", r0.width());
        assert!(busy0);
        let (mid, _) = rect_frame(&ctx, 0.10, "pane", slit, target, 0.20);
        assert!(mid.width() > r0.width() && mid.width() < target.width(),
                "中间帧必须在长开过程中: {}", mid.width());
        let (end, busy_end) = rect_frame(&ctx, 0.30, "pane", slit, target, 0.20);
        assert!((end.width() - target.width()).abs() < 0.5);
        assert!(!busy_end, "过渡结束后不应继续请求重绘");
    }

    /// 拖分栏线这类「目标持续变化」的情况不能从头重播，必须从当前值接着走。
    #[test]
    fn pane_rect_continues_when_target_changes() {        let ctx = Context::default();
        let a = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 500.0));
        let b = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 500.0));
        let _ = rect_frame(&ctx, 0.0, "drag", a, a, 0.20);
        let (mid, _) = rect_frame(&ctx, 0.20, "drag", a, a, 0.20);
        // 目标改成 b：应从 mid 继续，而不是跳回 a 或直接到 b。
        let (next, busy) = rect_frame(&ctx, 0.21, "drag", a, b, 0.20);
        assert!(next.width() >= mid.width() - 0.5 && next.width() <= b.width() + 0.5);
        assert!(busy);
    }

    /// 悬停必须有真正的中间帧，进出都不能从 0 直接跳到 1（或反过来）。
    #[test]
    fn fade_ramps_both_enter_and_leave() {
        let ctx = Context::default();
        // 采样点按时长比例取，改 `HOVER` 不会让断言失效。
        let duration = HOVER as f64;
        let step = duration / 4.0;
        let a = fade_frame(&ctx, 0.0, true, "hover-ramp", HOVER);
        let b = fade_frame(&ctx, step, true, "hover-ramp", HOVER);
        let c = fade_frame(&ctx, step * 2.0, true, "hover-ramp", HOVER);
        let settled = fade_frame(&ctx, duration + 0.02, true, "hover-ramp", HOVER);
        assert!(a < 0.02, "第一帧不能已经全亮: {a}");
        assert!(b > 0.4 && b < 0.85, "四分之一时长内必须已有明显反馈，否则像卡顿: {b}");
        assert!(c > b && c < 1.0, "进入仍在推进: {c}");
        assert!(settled > 0.99, "到时长后必须全亮: {settled}");
        let base = duration + 0.02;
        // 翻转那一帧只记录起点，仍是全亮；下一帧（一个 60Hz 帧间隔）才开淡。
        let flip = fade_frame(&ctx, base, false, "hover-ramp", HOVER);
        let d = fade_frame(&ctx, base + 0.048, false, "hover-ramp", HOVER);
        let e = fade_frame(&ctx, base + 0.09, false, "hover-ramp", HOVER);
        let f = fade_frame(&ctx, base + duration + 0.02, false, "hover-ramp", HOVER);
        assert!(flip > 0.99, "翻转帧仍在原位: {flip}");
        assert!(d < 0.99 && d > 0.5, "移开第一帧不能瞬间熄灭: {d}");
        assert!(e < d && e > 0.05, "淡出要有中间帧: {e}");
        assert!(f < 0.05, "淡出最终归零: {f}");
    }

    /// 控件滚动出视口 / 弹层关闭期间不会被调用；再次出现不能带着旧高亮。
    #[test]
    fn fade_drops_stale_state_when_widget_was_absent() {
        let ctx = Context::default();
        assert!(fade_frame(&ctx, 0.0, true, "stale-hover", HOVER) < 0.02);
        assert!(fade_frame(&ctx, 0.08, true, "stale-hover", HOVER) < 0.99);
        assert!(fade_frame(&ctx, 0.20, true, "stale-hover", HOVER) > 0.99);
        let again = fade_frame(&ctx, 3.0, true, "stale-hover", HOVER);
        assert!(again < 0.02, "隔了很久再出现必须从暗开始: {again}");
    }

    /// 悬停要计满时长才成立，中途离开立刻清零、重新进入要重新计时。
    #[test]
    fn dwell_counts_only_uninterrupted_hover() {
        let ctx = Context::default();
        assert!(!frame(&ctx, 0.0, true, "open-cell", 0.5), "第一帧不能立刻展开");
        assert!(!frame(&ctx, 0.30, true, "open-cell", 0.5));
        assert!(!frame(&ctx, 0.49, true, "open-cell", 0.5), "不满 0.5s 不能展开");
        assert!(frame(&ctx, 0.50, true, "open-cell", 0.5), "满 0.5s 才展开");
        assert!(frame(&ctx, 0.90, true, "open-cell", 0.5), "停留期间保持展开");

        // 离开：立刻回到未展开，并且时钟归零。
        assert!(!frame(&ctx, 1.00, false, "open-cell", 0.5));
        assert!(!frame(&ctx, 1.10, true, "open-cell", 0.5), "重新进入要重新计时");
        assert!(frame(&ctx, 1.60, true, "open-cell", 0.5));
    }

    /// 不同格子（不同 key）各自独立计时，互相不能顶掉对方的进度。
    #[test]
    fn dwell_keys_are_independent() {
        let ctx = Context::default();
        assert!(!frame(&ctx, 0.0, true, "cell-a", 0.5));
        assert!(!frame(&ctx, 0.30, true, "cell-b", 0.5));
        assert!(frame(&ctx, 0.50, true, "cell-a", 0.5));
        assert!(!frame(&ctx, 0.60, true, "cell-b", 0.5), "b 才 0.3s");
        assert!(frame(&ctx, 0.80, true, "cell-b", 0.5));
    }
}


