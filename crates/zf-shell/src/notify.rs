//! 全局浮层提示。
//!
//! `OpQueue::messages` 之前只入队、从没有 UI 消费，导致新建失败、重命名
//! 失败、提权被取消等全部「静默无反应」。这里提供一条不经过 Draw/App 结构
//! 的独立通道：任何线程都能 push，绘制层每帧读取并按时间自动淡出。
//!
//! 队列是一台显式推进的状态机（全部时间点由调用方传入），因此 5 秒寿命、
//! 悬停暂停、关闭动画都能脱离 egui 单测；`draw` 只负责把状态画出来。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, Context, CornerRadius, FontId, Painter, Pos2, Rect, Stroke};

use crate::anim;
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::Theme;

/// 同时可见的条数；多出来的进等待队列。
pub const MAX_VISIBLE: usize = 3;
/// 等待队列上限：连续刷屏时丢最旧的排队项，内存不随通知量增长。
pub const MAX_PENDING: usize = 16;
/// 进入：淡入 + 右侧滑入。
pub const ENTER_SECS: f32 = 0.22;
/// 停留。
pub const DWELL_SECS: f32 = 5.0;
/// 离开：淡出 + 右侧滑出。
pub const LEAVE_SECS: f32 = 0.18;
/// 滑入/滑出的水平距离。
pub const SLIDE_PX: f32 = 12.0;
pub const CARD_W: f32 = 340.0;
pub const CARD_H_MIN: f32 = 64.0;
pub const CARD_H_MAX: f32 = 96.0;
/// 贴右下角：右边 12，底边留 12（窗口底边已是任务栏上沿）。
pub const MARGIN_RIGHT: f32 = 12.0;
pub const MARGIN_BOTTOM: f32 = 12.0;

const GAP: f32 = 8.0;
const PAD: f32 = 10.0;
const ICON_PX: f32 = 16.0;
const COL_LEFT: f32 = PAD + ICON_PX + 8.0;
const CLOSE_BTN: f32 = 20.0;
const LINE_H: f32 = 15.0;
const HISTORY_MAX: usize = 64;

/// 排队的通知。`title`/`source`/`stamp` 满足卡片三行信息，`id` 供关闭按钮定位。
#[derive(Clone)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: Instant,
    pub stamp: String,
    title: String,
    source: String,
    id: u64,
    /// 进入动画起点；补位进入时重置，卡片就会重新播一次滑入。
    entered: Instant,
    paused_since: Option<Instant>,
    paused_total: f64,
    leaving: Option<Instant>,
}

/// 一帧的渲染快照：纯数据，测试直接读。
#[derive(Clone, Debug)]
pub struct Visual {
    pub id: u64,
    pub title: String,
    pub text: String,
    pub source: String,
    pub stamp: String,
    pub error: bool,
    /// 0..1 整体不透明度（进入与离开两段相乘，关闭中途不会闪回全亮）。
    pub alpha: f32,
    /// 横向位移：进入从 +12 滑到 0，离开从 0 滑到 +12。
    pub dx: f32,
    pub leaving: bool,
}

/// 通知中心读取的一条（新→旧）。
#[derive(Clone, Debug)]
pub struct Notice {
    pub title: String,
    pub text: String,
    pub source: String,
    pub stamp: String,
    pub error: bool,
}

#[derive(Default)]
struct Engine {
    visible: VecDeque<Toast>,
    pending: VecDeque<Toast>,
    history: VecDeque<Toast>,
    next_id: u64,
}

fn engine() -> &'static Mutex<Engine> {
    static E: OnceLock<Mutex<Engine>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(Engine::default()))
}

impl Toast {
    /// 已累计的停留秒数：进入动画期间不计，悬停期间冻结。
    fn dwell_secs(&self, now: Instant) -> f64 {
        let start = self.entered + Duration::from_secs_f32(ENTER_SECS);
        let mut used = now.saturating_duration_since(start).as_secs_f64() - self.paused_total;
        if let Some(p) = self.paused_since {
            used -= now.saturating_duration_since(p).as_secs_f64();
        }
        used.max(0.0)
    }

    fn alpha_dx(&self, now: Instant) -> (f32, f32) {
        let enter = anim::ease(
            now.saturating_duration_since(self.entered).as_secs_f32() / ENTER_SECS);
        match self.leaving {
            Some(l) => {
                let p = (now.saturating_duration_since(l).as_secs_f32() / LEAVE_SECS)
                    .clamp(0.0, 1.0);
                let out = anim::ease_in_out(p);
                (enter * (1.0 - out), SLIDE_PX * out)
            }
            None => (enter, SLIDE_PX * (1.0 - enter)),
        }
    }
}

impl Engine {
    fn push(&mut self, text: String, error: bool, now: Instant) {
        // 同一帧里多个控件可能重复上报同一条失败，1 秒内去重。
        let dup = self.visible.iter().chain(self.pending.iter()).any(|t| {
            t.text == text && now.saturating_duration_since(t.at).as_secs_f64() < 1.0
        });
        if dup { return; }
        self.next_id += 1;
        let toast = Toast {
            title: if error { "操作未完成".to_owned() } else { "操作完成".to_owned() },
            source: crate::edition::PRODUCT.to_owned(),
            text,
            error,
            at: now,
            stamp: chrono::Local::now().format("%m-%d %H:%M").to_string(),
            id: self.next_id,
            entered: now,
            paused_since: None,
            paused_total: 0.0,
            leaving: None,
        };
        self.history.push_back(toast.clone());
        while self.history.len() > HISTORY_MAX { self.history.pop_front(); }
        if self.visible.len() < MAX_VISIBLE {
            self.visible.push_back(toast);
        } else {
            self.pending.push_back(toast);
            while self.pending.len() > MAX_PENDING { self.pending.pop_front(); }
        }
    }

    /// 推进状态机：悬停冻结、到期转离开、离开结束腾位并让排队项进场。
    fn advance(&mut self, now: Instant, hovered: Option<u64>) {
        for t in self.visible.iter_mut() {
            if t.leaving.is_some() { continue; }
            if hovered == Some(t.id) {
                if t.paused_since.is_none() { t.paused_since = Some(now); }
            } else if let Some(p) = t.paused_since.take() {
                t.paused_total += now.saturating_duration_since(p).as_secs_f64();
            }
            if t.dwell_secs(now) >= DWELL_SECS as f64 { t.leaving = Some(now); }
        }
        let done: Vec<u64> = self.visible.iter()
            .filter(|t| t.leaving.map_or(false, |l| {
                now.saturating_duration_since(l).as_secs_f64() >= LEAVE_SECS as f64
            }))
            .map(|t| t.id)
            .collect();
        if !done.is_empty() { self.visible.retain(|t| !done.contains(&t.id)); }
        while self.visible.len() < MAX_VISIBLE {
            let Some(mut t) = self.pending.pop_front() else { break };
            t.entered = now;
            t.paused_since = None;
            t.paused_total = 0.0;
            t.leaving = None;
            self.visible.push_back(t);
        }
    }

    fn close(&mut self, id: u64, now: Instant) {
        if let Some(t) = self.visible.iter_mut().find(|t| t.id == id) {
            if t.leaving.is_none() { t.leaving = Some(now); }
        }
    }

    fn visuals(&self, now: Instant) -> Vec<Visual> {
        self.visible.iter().map(|t| {
            let (alpha, dx) = t.alpha_dx(now);
            Visual {
                id: t.id,
                title: t.title.clone(),
                text: t.text.clone(),
                source: t.source.clone(),
                stamp: t.stamp.clone(),
                error: t.error,
                alpha,
                dx,
                leaving: t.leaving.is_some(),
            }
        }).collect()
    }

    /// 下一帧的时间点：动画期 16ms，纯停留期精确到到期那一刻，空闲不唤醒。
    fn wake(&self, now: Instant) -> Option<Duration> {
        let mut animating = false;
        let mut soon = f64::MAX;
        for t in self.visible.iter() {
            if t.paused_since.is_some() { animating = true; }
            if t.leaving.is_some() {
                animating = true;
                continue;
            }
            if now.saturating_duration_since(t.entered).as_secs_f64() < ENTER_SECS as f64 {
                animating = true;
            }
            soon = soon.min((DWELL_SECS as f64 - t.dwell_secs(now)).max(0.0));
        }
        if animating { Some(Duration::from_millis(16)) }
        else if self.visible.is_empty() { None }
        else { Some(Duration::from_secs_f64(soon + 0.01)) }
    }

    fn recent(&self, n: usize) -> Vec<Notice> {
        self.history.iter().rev().take(n).map(|t| Notice {
            title: t.title.clone(),
            text: t.text.clone(),
            source: t.source.clone(),
            stamp: t.stamp.clone(),
            error: t.error,
        }).collect()
    }
}

pub fn push(text: String, error: bool) {
    if let Ok(mut e) = engine().lock() { e.push(text, error, Instant::now()); }
}

/// 通知中心读取的历史项：（文本、是否错误、时间）。
pub fn history_items() -> Vec<(String, bool, String)> {
    let Ok(e) = engine().lock() else { return Vec::new(); };
    e.history.iter().rev().map(|t| (t.text.clone(), t.error, t.stamp.clone())).collect()
}

/// 最近 `n` 条（新→旧），带标题 / 来源 / 时间，供通知面板列表使用。
pub fn recent(n: usize) -> Vec<Notice> {
    let Ok(e) = engine().lock() else { return Vec::new(); };
    e.recent(n)
}

pub fn clear_history() {
    if let Ok(mut e) = engine().lock() { e.history.clear(); }
}

/// 返回仍可见的 (文本, 是否错误, 不透明度)，并清掉过期项。
pub fn visible() -> Vec<(String, bool, f32)> {
    let Ok(mut e) = engine().lock() else { return Vec::new(); };
    let now = Instant::now();
    e.advance(now, None);
    e.visuals(now).into_iter().map(|v| (v.text, v.error, v.alpha)).collect()
}

fn body_font(size: f32) -> FontId { FontId::proportional(size) }

fn elide(p: &Painter, s: &str, size: f32, max_w: f32) -> String {
    if max_w <= 8.0 { return String::new(); }
    if p.layout_no_wrap(s.to_owned(), body_font(size), Color32::WHITE).size().x <= max_w {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t = format!("{}…", chars[..mid].iter().collect::<String>());
        if p.layout_no_wrap(t, body_font(size), Color32::WHITE).size().x <= max_w {
            lo = mid;
        } else { hi = mid - 1; }
    }
    format!("{}…", chars[..lo].iter().collect::<String>())
}

/// 用共享图标缓存画一个 MonoIcon；透明度走 tint，避免每个淡入帧生成新纹理。
fn mono_icon(ctx: &Context, icons: &mut MonoIconCache, p: &Painter, icon: MonoIcon,
             rect: Rect, color: Color32, alpha: f32) {
    let q = |v: u8| ((v as f32 / 16.0).round() * 16.0).min(255.0) as u8;
    let solid = Color32::from_rgb(q(color.r()), q(color.g()), q(color.b()));
    let px = rect.width().round().max(10.0) as u32;
    if let Some(tex) = icons.get(ctx, icon, px, solid) {
        let tint = Color32::from_white_alpha((255.0 * alpha.clamp(0.0, 1.0)).round() as u8);
        p.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
    }
}

/// 卡片高度按正文行数（1..3 行）算，落在 64..96。
fn card_height(p: &Painter, text: &str, wrap: f32) -> f32 {
    let rows = p.layout(text.to_owned(), body_font(11.5), Color32::WHITE, wrap)
        .rows.len().clamp(1, 3) as f32;
    (PAD + LINE_H + 2.0 + rows * LINE_H + 2.0 + 12.0 + PAD)
        .clamp(CARD_H_MIN, CARD_H_MAX)
}

/// 右下角 toast 浮层：自下而上堆叠，最新一条贴着底边。
///
/// 返回是否画了东西；动画/停留结束的时刻由本函数自己 `request_repaint_after`，
/// 空闲窗口不会被 60fps 常驻拖住。`icons` 用调用方已有的 MonoIconCache。
pub fn draw(ctx: &Context, theme: &Theme, icons: &mut MonoIconCache) -> bool {
    let Ok(mut eng) = engine().lock() else { return false; };
    if eng.visible.is_empty() { return false; }
    let now = Instant::now();
    let area = ctx.screen_rect();
    let p = ctx.layer_painter(
        egui::LayerId::new(egui::Order::Debug, egui::Id::new("zf-toast-popup")));
    let wrap = CARD_W - COL_LEFT - CLOSE_BTN - PAD - 8.0;

    // 第一趟只量高度做命中测试；advance 之后可能少一条，第二趟重排再画。
    let pre = eng.visuals(now);
    let pre_rects = layout(&p, &pre, area, wrap);
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let hovered = pointer.and_then(|pos| {
        pre_rects.iter().find(|(_, r, _)| r.contains(pos)).map(|(v, _, _)| v.id)
    });
    let close_hot = pointer.and_then(|pos| {
        pre_rects.iter().find(|(_, _, c)| c.contains(pos)).map(|(v, _, _)| v.id)
    });
    if let Some(id) = close_hot {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        if ctx.input(|i| i.pointer.primary_clicked()) { eng.close(id, now); }
    }
    eng.advance(now, hovered);
    let wake = eng.wake(now);
    let items = eng.visuals(now);
    drop(eng);

    let rects = layout(&p, &items, area, wrap);
    for (v, r, close) in rects {
        let a = v.alpha.clamp(0.0, 1.0);
        if a <= 0.001 { continue; }
        let accent = if v.error { theme.danger } else { theme.accent };
        // 阴影单独一层，卡片本体压在上面，圆角边缘不发灰。
        p.rect_filled(r.translate(egui::vec2(0.0, 2.0)).expand(1.0),
                      CornerRadius::same(12), anim::dim(theme.shadow, 0.30 * a));
        p.rect_filled(r, CornerRadius::same(10), anim::dim(theme.popup, 0.97 * a));
        p.rect_stroke(r, CornerRadius::same(10),
                      Stroke::new(1.0_f32, anim::dim(theme.control_border, a)),
                      egui::StrokeKind::Inside);
        let strip = Rect::from_min_max(
            Pos2::new(r.left() + 4.0, r.top() + 8.0),
            Pos2::new(r.left() + 7.0, r.bottom() - 8.0));
        p.rect_filled(strip, CornerRadius::same(2), anim::dim(accent, a));

        let icon = if v.error { MonoIcon::Question } else { MonoIcon::Info };
        mono_icon(ctx, icons, &p, icon,
                  Rect::from_min_size(Pos2::new(r.left() + PAD + 1.0, r.top() + PAD - 1.0),
                                      egui::vec2(ICON_PX, ICON_PX)),
                  accent, a);

        let close_hover = anim::fade(ctx, ("zf-toast-x", v.id),
                                     close_hot == Some(v.id), anim::HOVER);
        if close_hover > 0.001 {
            p.rect_filled(close, CornerRadius::same(6),
                          anim::dim(theme.control_hover, close_hover * a));
        }
        mono_icon(ctx, icons, &p, MonoIcon::Dismiss, close.shrink(5.0),
                  anim::mix(theme.text_sub, theme.text, close_hover), a);

        let title_left = r.left() + COL_LEFT;
        let stamp_right = close.left() - 8.0;
        p.with_clip_rect(Rect::from_min_max(
                Pos2::new(title_left, r.top() + PAD - 4.0),
                Pos2::new(stamp_right - 4.0, r.top() + PAD + LINE_H)))
            .text(Pos2::new(title_left, r.top() + PAD + LINE_H / 2.0), Align2::LEFT_CENTER,
                  elide(&p, &v.title, 12.5, (stamp_right - 4.0 - title_left).max(16.0)),
                  body_font(12.5), anim::dim(theme.text, a));
        p.text(Pos2::new(stamp_right, r.top() + PAD + LINE_H / 2.0), Align2::RIGHT_CENTER,
               elide(&p, &v.stamp, 10.5, 96.0), body_font(10.5),
               anim::dim(theme.text_faint, a));

        let body_top = r.top() + PAD + LINE_H + 2.0;
        let source_top = r.bottom() - PAD - 6.0;
        let body = Rect::from_min_max(
            Pos2::new(title_left, body_top),
            Pos2::new(r.right() - PAD, (source_top - 8.0).max(body_top + LINE_H)));
        let galley = p.layout(v.text.clone(), body_font(11.5),
                              anim::dim(theme.text_sub, a), body.width().max(32.0));
        p.with_clip_rect(body).galley(body.min, galley, anim::dim(theme.text_sub, a));
        p.text(Pos2::new(title_left, source_top), Align2::LEFT_CENTER,
               elide(&p, &v.source, 10.0, body.width().max(16.0)),
               body_font(10.0), anim::dim(theme.text_faint, a));
    }

    if let Some(d) = wake { ctx.request_repaint_after(d); }
    true
}

/// 自下而上排卡片：最新一条贴底边，超出上界的条目不再排（由队列上限兜住）。
fn layout(p: &Painter, items: &[Visual], area: Rect, wrap: f32)
    -> Vec<(Visual, Rect, Rect)> {
    let mut heights = Vec::with_capacity(items.len());
    for v in items { heights.push(card_height(p, &v.text, wrap)); }
    let mut out = Vec::with_capacity(items.len());
    let mut bottom = area.bottom() - MARGIN_BOTTOM;
    for i in (0..items.len()).rev() {
        let h = heights[i];
        let r = Rect::from_min_size(
            Pos2::new(area.right() - MARGIN_RIGHT - CARD_W + items[i].dx, bottom - h),
            egui::vec2(CARD_W, h));
        let close = Rect::from_min_size(
            Pos2::new(r.right() - PAD - CLOSE_BTN, r.top() + PAD - 2.0),
            egui::vec2(CLOSE_BTN, CLOSE_BTN));
        out.push((items[i].clone(), r, close));
        bottom -= h + GAP;
    }
    out.reverse();
    out
}

/// 状态栏中央的常驻通知。更新提示不是会自己消失的操作反馈：用户没有关闭
/// 之前它应当一直可见，所以单独保留一个「最新一条」通道，而不是塞进右下角
/// 5 秒淡出的 toast 队列。
struct UpdateNotice {
    text: String,
    at: Instant,
}

fn update_slot() -> &'static Mutex<Option<UpdateNotice>> {
    static SLOT: OnceLock<Mutex<Option<UpdateNotice>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 发布 / 替换状态栏更新提示。任意工作线程都可以调用；绘制层每帧读取。
pub fn publish_update(text: impl Into<String>) {
    let text = text.into();
    if text.trim().is_empty() { return; }
    if let Ok(mut slot) = update_slot().lock() {
        *slot = Some(UpdateNotice { text, at: Instant::now() });
    }
}

/// 读取当前更新提示文本。提示常驻，不按时间自动消失。
pub fn update_notice() -> Option<String> {
    update_slot().lock().ok()
        .and_then(|slot| slot.as_ref().map(|n| n.text.clone()))
}

pub fn dismiss_update() {
    if let Ok(mut slot) = update_slot().lock() { *slot = None; }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Instant { Instant::now() }

    fn at(base: Instant, secs: f64) -> Instant { base + Duration::from_secs_f64(secs) }

    #[test]
    fn update_notice_persists_until_dismissed() {
        dismiss_update();
        publish_update("发现新版本 0.2.0");
        assert_eq!(update_notice().as_deref(), Some("发现新版本 0.2.0"));
        // 不依赖时间：更新提示是常驻状态，不会随 toast 的 5 秒寿命消失。
        assert!(update_slot().lock().unwrap().as_ref().unwrap().at.elapsed().as_secs() < 2);
        dismiss_update();
        assert!(update_notice().is_none());
    }

    #[test]
    fn empty_update_notice_is_ignored() {
        dismiss_update();
        publish_update("   ");
        assert!(update_notice().is_none());
    }

    /// 最多 3 条同屏，其余按先后排队；空位出来后排队项依次进场。
    #[test]
    fn queue_keeps_three_visible_and_orders_the_rest() {
        let t0 = base();
        let mut e = Engine::default();
        for i in 0..5 { e.push(format!("m{i}"), false, at(t0, i as f64 * 0.01)); }
        assert_eq!(e.visible.len(), MAX_VISIBLE, "同屏最多 3 条");
        assert_eq!(e.pending.len(), 2, "超出的排队");

        // 连续刷屏：等待队列有硬上限，丢最旧的排队项。
        for i in 0..40 { e.push(format!("flood{i}"), false, at(t0, 2.0 + i as f64 * 0.01)); }
        assert_eq!(e.visible.len(), MAX_VISIBLE);
        assert_eq!(e.pending.len(), MAX_PENDING);

        // 走完一轮寿命后，排队项补位，顺序不变。
        let mut e = Engine::default();
        for i in 0..5 { e.push(format!("m{i}"), false, at(t0, i as f64 * 0.01)); }
        e.advance(at(t0, 6.0), None);
        assert!(e.visuals(at(t0, 6.0)).iter().all(|v| v.leaving), "到期全部进入离开");
        let after = at(t0, 6.0 + LEAVE_SECS as f64 + 0.02);
        e.advance(after, None);
        let texts: Vec<String> = e.visuals(after).into_iter().map(|v| v.text).collect();
        assert_eq!(texts, vec!["m3".to_owned(), "m4".to_owned()]);
        assert!(e.pending.is_empty());
    }

    /// 进入 180ms、停留 5s、离开 140ms，三段都必须有中间帧。
    #[test]
    fn toast_lives_enter_dwell_leave() {
        let t0 = base();
        let mut e = Engine::default();
        e.push("已移入回收站".into(), false, at(t0, 0.0));
        let sample = |e: &mut Engine, s: f64| {
            e.advance(at(t0, s), None);
            e.visuals(at(t0, s))
        };
        assert!(sample(&mut e, 0.0)[0].alpha < 0.05, "进入首帧必须是透明的");
        let mid = sample(&mut e, ENTER_SECS as f64 / 2.0);
        assert!(mid[0].alpha > 0.3 && mid[0].alpha < 0.99, "进入要有中间帧: {}", mid[0].alpha);
        assert!(mid[0].dx > 0.0, "进入从右侧滑入");
        let settled = sample(&mut e, ENTER_SECS as f64 + 0.02);
        assert!(settled[0].alpha > 0.99 && settled[0].dx.abs() < 0.5);

        let still = ENTER_SECS as f64 + DWELL_SECS as f64 - 0.05;
        let v = sample(&mut e, still);
        assert!(!v[0].leaving, "不满 5 秒不能消失");

        let expire = ENTER_SECS as f64 + DWELL_SECS as f64 + 0.01;
        assert!(sample(&mut e, expire)[0].leaving, "满 5 秒进入离开");
        let out = sample(&mut e, expire + LEAVE_SECS as f64 / 2.0);
        assert!(out[0].alpha < 0.95 && out[0].alpha > 0.0, "淡出要有中间帧: {}", out[0].alpha);
        assert!(out[0].dx > 0.0, "离开向右滑出");
        let gone = expire + LEAVE_SECS as f64 + 0.02;
        assert!(sample(&mut e, gone).is_empty(), "离开结束必须移除");
    }

    /// 悬停冻结停留计时，移开后重新计时。
    #[test]
    fn hover_pauses_the_dwell_timer() {
        let t0 = base();
        let mut e = Engine::default();
        e.push("暂停".into(), false, at(t0, 0.0));
        let id = e.visible[0].id;
        e.advance(at(t0, 0.5), Some(id));
        e.advance(at(t0, 8.5), Some(id));
        let hovered = e.visuals(at(t0, 8.5));
        assert!(hovered[0].alpha > 0.99, "悬停期间必须还在");
        assert!(!hovered[0].leaving, "悬停期间不能进入离开");

        e.advance(at(t0, 8.6), None);
        e.advance(at(t0, 12.6), None);
        assert!(!e.visuals(at(t0, 12.6))[0].leaving, "移开后不足 5 秒不能离开");
        e.advance(at(t0, 13.9), None);
        assert!(e.visuals(at(t0, 13.9))[0].leaving, "重新计满 5 秒才离开");
    }

    /// 关闭按钮立刻进入离开动画，结束后不留残影。
    #[test]
    fn close_runs_the_leave_animation_without_residue() {
        let t0 = base();
        let mut e = Engine::default();
        e.push("手动关闭".into(), true, at(t0, 0.0));
        let id = e.visible[0].id;
        e.advance(at(t0, 1.0), None);
        e.close(id, at(t0, 1.0));
        assert!(e.visuals(at(t0, 1.0))[0].leaving, "关闭必须立刻进入离开");

        let mid = e.visuals(at(t0, 1.0 + LEAVE_SECS as f64 / 2.0));
        assert!(mid[0].alpha > 0.0 && mid[0].alpha < 0.95, "关闭是淡出不是瞬间消失");
        assert!(mid[0].dx > 0.0, "关闭向右滑出");

        let end = at(t0, 1.0 + LEAVE_SECS as f64 + 0.01);
        e.advance(end, None);
        assert!(e.visuals(end).is_empty(), "关闭动画结束不留残影");
    }

    /// 最近条目新→旧，且带标题 / 来源 / 时间供面板显示。
    #[test]
    fn recent_returns_newest_first_with_meta() {
        let t0 = base();
        let mut e = Engine::default();
        for (i, name) in ["一", "二", "三"].iter().enumerate() {
            e.push((*name).to_owned(), i == 2, at(t0, i as f64 * 1.5));
        }
        let recent = e.recent(2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].text, "三");
        assert_eq!(recent[1].text, "二");
        assert!(recent[0].error);
        assert_eq!(recent[0].source, crate::edition::PRODUCT);
        assert!(!recent[0].stamp.is_empty());
        assert_eq!(e.recent(10).len(), 3);
    }
}
