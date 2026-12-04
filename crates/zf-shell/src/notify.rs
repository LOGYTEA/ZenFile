//! 全局浮层提示。
//!
//! `OpQueue::messages` 之前只入队、从没有 UI 消费，导致新建失败、重命名
//! 失败、提权被取消等全部「静默无反应」。这里提供一条不经过 Draw/App 结构
//! 的独立通道：任何线程都能 push，绘制层每帧读取并按时间自动淡出。
//!
//! 队列是一台显式推进的状态机（全部时间点由调用方传入），因此 5 秒寿命、
//! 悬停暂停、关闭动画都能脱离 egui 单测；`draw` 只负责把状态画出来。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// 单条显示文本上限：标题一行、正文三行，超出的按字符截断。
const TITLE_MAX: usize = 80;
const BODY_MAX: usize = 240;
/// 系统通知快照上限：Win10 自己只保留最近若干条，这里再兜一层。
const SYS_MAX: usize = 32;
/// Win32 FILETIME 纪元（1601-01-01）到 Unix 纪元的秒差。
#[cfg(windows)]
const FILETIME_UNIX: i64 = 11_644_473_600;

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
    #[cfg_attr(not(test), allow(dead_code))]
    pub leaving: bool,
}

/// 通知中心读取的一条（新→旧）。目前只有单测读取，面板仍用 `history_items`。
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Notice {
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
    /// 写入历史并返回待展示的副本；同一帧重复上报返回 None。
    fn record(&mut self, text: String, error: bool, now: Instant) -> Option<Toast> {
        // 同一帧里多个控件可能重复上报同一条失败，1 秒内去重。
        let dup = self.visible.iter().chain(self.pending.iter()).any(|t| {
            t.text == text && now.saturating_duration_since(t.at).as_secs_f64() < 1.0
        });
        if dup { return None; }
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
        Some(toast)
    }

    fn push(&mut self, text: String, error: bool, now: Instant) {
        let Some(toast) = self.record(text, error, now) else { return; };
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

    #[cfg_attr(not(test), allow(dead_code))]
    fn recent(&self, n: usize) -> Vec<Notice> {
        self.history.iter().rev().take(n).map(|t| Notice {
            text: t.text.clone(),
            source: t.source.clone(),
            stamp: t.stamp.clone(),
            error: t.error,
        }).collect()
    }
}

fn quiet_flag() -> &'static AtomicBool {
    static Q: OnceLock<AtomicBool> = OnceLock::new();
    Q.get_or_init(|| AtomicBool::new(false))
}

/// 勿扰开关：由控制中心同步过来，开启后新提示只进历史，不弹浮层。
pub fn set_quiet(on: bool) { quiet_flag().store(on, Ordering::Relaxed); }

/// 原始入口：勿扰时只记账不弹窗，历史里仍然查得到。
pub fn push(text: String, error: bool) {
    let quiet = quiet_flag().load(Ordering::Relaxed);
    if let Ok(mut e) = engine().lock() {
        let now = Instant::now();
        if quiet { e.record(text, error, now); } else { e.push(text, error, now); }
    }
}

/// 通知中心读取的历史项：（文本、是否错误、时间）。
pub fn history_items() -> Vec<(String, bool, String)> {
    let Ok(e) = engine().lock() else { return Vec::new(); };
    e.history.iter().rev().map(|t| (t.text.clone(), t.error, t.stamp.clone())).collect()
}

pub fn clear_history() {
    if let Ok(mut e) = engine().lock() { e.history.clear(); }
}

// ---- 系统通知接管：UserNotificationListener（Win10 1809+）----

/// 系统通知快照：来源应用 / 标题 / 正文 / 显示时间 / 系统 id。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemToast {
    pub app: String,
    pub title: String,
    pub body: String,
    pub created: String,
    pub id: u32,
    /// Unix 秒，与自有通知同一把时间标尺排序。
    pub unix: i64,
}

/// 读取系统通知的授权状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Unknown, Granted, Denied }

impl Default for Access {
    fn default() -> Self { Access::Unknown }
}

#[derive(Default)]
struct SysState {
    access: Access,
    toasts: Vec<SystemToast>,
    /// 待移除的系统通知 id，由后台线程逐条下发。
    remove: Vec<u32>,
    /// 后台线程是否已启动：只启一次，之后靠状态轮询。
    started: bool,
    /// 召唤后台线程弹一次系统授权对话框。
    want_prompt: bool,
}

impl SysState {
    /// 未授权一律空列表：读不到的系统通知不猜、不补。
    fn visible(&self) -> &[SystemToast] {
        if self.access == Access::Granted { &self.toasts } else { &[] }
    }
}

fn sys_state() -> &'static Mutex<SysState> {
    static S: OnceLock<Mutex<SysState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(SysState::default()))
}

/// 启动状态轮询线程；不主动弹授权框。重复调用只启动一次。
fn ensure_worker() {
    let Ok(mut s) = sys_state().lock() else { return };
    if s.started { return; }
    s.started = true;
    drop(s);
    #[cfg(windows)]
    std::thread::spawn(winrt_worker);
}

/// 当前系统通知快照（新→旧）；未授权或读取失败时为空。
pub fn system_toasts() -> Vec<SystemToast> {
    ensure_worker();
    sys_state().lock().map(|s| s.visible().to_vec()).unwrap_or_default()
}

pub fn access_granted() -> bool {
    ensure_worker();
    sys_state().lock().map(|s| s.access == Access::Granted).unwrap_or(false)
}

/// 已被明确拒绝：界面改为引导去系统设置，不再反复请求。
pub fn access_denied() -> bool {
    ensure_worker();
    sys_state().lock().map(|s| s.access == Access::Denied).unwrap_or(false)
}

/// 请求读取授权；首次调用会弹系统对话框。
pub fn request_access() {
    if let Ok(mut s) = sys_state().lock() { s.want_prompt = true; }
    ensure_worker();
}

/// 逐条移除系统通知：本地快照立刻生效，系统侧由后台线程下发。
pub fn dismiss(id: u32) {
    if let Ok(mut s) = sys_state().lock() {
        s.toasts.retain(|t| t.id != id);
        s.remove.push(id);
        while s.remove.len() > SYS_MAX { s.remove.remove(0); }
    }
}

/// 一条 toast 的文本元素 →（应用, 标题, 正文）：空值兜底，超长截断。
fn split_texts(app: &str, texts: &[String]) -> (String, String, String) {
    let app = nonempty(app).unwrap_or_else(|| "系统通知".to_owned());
    let title = texts.iter().find_map(|t| nonempty(t)).unwrap_or_else(|| app.clone());
    let body = texts.iter().filter_map(|t| nonempty(t)).skip(1)
        .collect::<Vec<_>>().join(" ");
    (app, truncate(&title, TITLE_MAX), truncate(&body, BODY_MAX))
}

fn nonempty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() { None } else { Some(t.to_owned()) }
}

/// 按字符截断，尾部补省略号。
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(windows)]
fn stamp_of(unix: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(unix, 0).single()
        .map(|t| t.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
fn set_access(
    status: Option<windows::UI::Notifications::Management::UserNotificationListenerAccessStatus>,
) -> bool {
    use windows::UI::Notifications::Management::UserNotificationListenerAccessStatus as St;
    let access = match status {
        Some(s) if s == St::Allowed => Access::Granted,
        Some(_) => Access::Denied,
        None => Access::Unknown,
    };
    if let Ok(mut s) = sys_state().lock() {
        s.access = access;
        if access != Access::Granted { s.toasts.clear(); }
    }
    access == Access::Granted
}

/// 后台线程：初始化 MTA、按请求拿授权、按秒刷新快照并下发移除请求。
#[cfg(windows)]
fn winrt_worker() {
    use windows::UI::Notifications::Management::UserNotificationListener;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    // WinRT 要在已初始化的 apartment 上调用；MTA 线程可以直接阻塞等异步结果。
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let Ok(listener) = UserNotificationListener::Current() else { return };
    loop {
        let prompt = match sys_state().lock() {
            Ok(mut s) if s.want_prompt => { s.want_prompt = false; true }
            _ => false,
        };
        if prompt {
            // 授权结果由系统对话框决定，阻塞只发生在这个后台线程。
            if let Ok(op) = listener.RequestAccessAsync() { let _ = op.get(); }
        }
        let allowed = set_access(listener.GetAccessStatus().ok());
        if allowed {
            refresh(&listener);
            drain_remove(&listener);
        }
        std::thread::sleep(Duration::from_millis(if allowed { 1000 } else { 400 }));
    }
}

#[cfg(windows)]
fn refresh(listener: &windows::UI::Notifications::Management::UserNotificationListener) {
    use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds};
    let Ok(op) = listener.GetNotificationsAsync(NotificationKinds::Toast) else { return };
    let Ok(list) = op.get() else { return };
    let mut out = Vec::with_capacity(list.Size().unwrap_or(0) as usize);
    for i in 0..list.Size().unwrap_or(0) {
        let Ok(n) = list.GetAt(i) else { continue };
        let app = n.AppInfo().ok()
            .and_then(|a| a.DisplayInfo().ok())
            .and_then(|d| d.DisplayName().ok())
            .map(|h| h.to_string_lossy())
            .unwrap_or_default();
        let mut texts = Vec::new();
        let binding = KnownNotificationBindings::ToastGeneric()
            .and_then(|name| n.Notification()?.Visual()?.GetBinding(&name));
        if let Ok(binding) = binding {
            if let Ok(elems) = binding.GetTextElements() {
                for k in 0..elems.Size().unwrap_or(0) {
                    if let Ok(t) = elems.GetAt(k).and_then(|t| t.Text()) {
                        texts.push(t.to_string_lossy());
                    }
                }
            }
        }
        let (app, title, body) = split_texts(&app, &texts);
        let unix = n.CreationTime().map(|d| d.UniversalTime / 10_000_000 - FILETIME_UNIX)
            .unwrap_or_else(|_| chrono::Local::now().timestamp());
        out.push(SystemToast {
            app, title, body, created: stamp_of(unix),
            id: n.Id().unwrap_or(0), unix,
        });
    }
    out.sort_by(|a, b| b.unix.cmp(&a.unix));
    out.truncate(SYS_MAX);
    if let Ok(mut s) = sys_state().lock() {
        // 本地刚移除的条目在下一次系统刷新前不能复活。
        out.retain(|t| !s.remove.contains(&t.id));
        s.toasts = out;
    }
}

#[cfg(windows)]
fn drain_remove(listener: &windows::UI::Notifications::Management::UserNotificationListener) {
    let Ok(mut s) = sys_state().lock() else { return };
    let ids = std::mem::take(&mut s.remove);
    drop(s);
    for id in ids { let _ = listener.RemoveNotification(id); }
}

/// 通知中心的一行：系统通知与自有通知合并后的显示数据。
#[derive(Clone, Debug)]
pub struct Row {
    pub app: String,
    pub title: String,
    pub body: String,
    pub stamp: String,
    pub error: bool,
    /// 系统通知 id；自有通知为 None（清空走历史清理）。
    pub sys_id: Option<u32>,
    /// 距今秒数，越小越新。
    pub age: f64,
}

/// 系统通知与自有通知合并，按时间倒序取前 `limit` 条。
pub fn rows(limit: usize) -> Vec<Row> {
    let now = Instant::now();
    let wall = chrono::Local::now().timestamp();
    let mut out = Vec::new();
    if let Ok(e) = engine().lock() {
        out.extend(e.history.iter().map(|t| Row {
            app: t.source.clone(),
            title: truncate(&t.text, TITLE_MAX),
            body: String::new(),
            stamp: t.stamp.clone(),
            error: t.error,
            sys_id: None,
            age: now.saturating_duration_since(t.at).as_secs_f64(),
        }));
    }
    out.extend(system_toasts().into_iter().map(|t| Row {
        app: t.app,
        title: t.title,
        body: t.body,
        stamp: t.created,
        error: false,
        sys_id: Some(t.id),
        age: (wall - t.unix).max(0) as f64,
    }));
    sort_rows(out).into_iter().take(limit).collect()
}

/// 合并排序：时间倒序，即 `age` 升序；同一时刻保持插入顺序。
fn sort_rows(mut v: Vec<Row>) -> Vec<Row> {
    v.sort_by(|a, b| a.age.partial_cmp(&b.age).unwrap_or(std::cmp::Ordering::Equal));
    v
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
    /// 发布时间；常驻提示不按它过期，测试用来确认「刚发布」。
    #[cfg_attr(not(test), allow(dead_code))]
    at: Instant,
}

fn update_slot() -> &'static Mutex<Option<UpdateNotice>> {
    static SLOT: OnceLock<Mutex<Option<UpdateNotice>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 发布 / 替换状态栏更新提示。任意工作线程都可以调用；绘制层每帧读取。
#[cfg_attr(not(test), allow(dead_code))]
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

    fn toast(id: u32, app: &str, unix: i64) -> SystemToast {
        SystemToast {
            app: app.to_owned(),
            title: format!("{app}的标题"),
            body: format!("{app}的正文"),
            created: "01-01 00:00".to_owned(),
            id,
            unix,
        }
    }

    /// 未授权时快照必须为空：读不到的系统通知不许出现在列表里。
    #[test]
    fn system_toasts_stay_empty_until_access_granted() {
        let mut st = SysState::default();
        assert_eq!(st.access, Access::Unknown);
        st.toasts.push(toast(7, "微信", 0));
        assert!(st.visible().is_empty(), "未授权不能返回任何系统通知");
        st.access = Access::Denied;
        assert!(st.visible().is_empty(), "被拒绝后同样为空");
        st.access = Access::Granted;
        assert_eq!(st.visible().len(), 1);
    }

    /// 文本元素 → 应用 / 标题 / 正文：空值兜底、跳过空元素、超长截断。
    #[test]
    fn split_texts_falls_back_and_truncates() {
        let (app, title, body) = split_texts("", &[]);
        assert_eq!(app, "系统通知");
        assert_eq!(title, "系统通知", "没有文本时标题回落到应用名");
        assert!(body.is_empty());

        let texts = [" 张三 ".to_owned(), " ".to_owned(), "在吗".to_owned(), "图片".to_owned()];
        let (app, title, body) = split_texts("  微信 ", &texts);
        assert_eq!(app, "微信");
        assert_eq!(title, "张三");
        assert_eq!(body, "在吗 图片", "正文跳过空元素并拼接");

        let long = "通".repeat(TITLE_MAX * 2);
        let (_, title, _) = split_texts("a", &[long]);
        assert_eq!(title.chars().count(), TITLE_MAX, "超长标题按字符截断");
        assert!(title.ends_with('…'));
    }

    fn row(app: &str, age: f64, sys_id: Option<u32>) -> Row {
        Row {
            app: app.to_owned(),
            title: app.to_owned(),
            body: String::new(),
            stamp: String::new(),
            error: false,
            sys_id,
            age,
        }
    }

    /// 系统通知与自有通知合并后按时间倒序，系统通知保留可移除的 id。
    #[test]
    fn rows_merge_system_and_own_newest_first() {
        let merged = sort_rows(vec![
            row("旧提示", 30.0, None),
            row("微信", 2.0, Some(9)),
            row("中提示", 12.0, None),
        ]);
        let order: Vec<&str> = merged.iter().map(|r| r.app.as_str()).collect();
        assert_eq!(order, vec!["微信", "中提示", "旧提示"]);
        assert_eq!(merged[0].sys_id, Some(9), "系统通知必须带 id 才能逐条移除");
        assert!(merged[1].sys_id.is_none(), "自有通知走历史清理，没有系统 id");
        assert_eq!(sort_rows(vec![row("a", 1.0, None)]).len(), 1);
    }

    /// 勿扰只压浮层：历史照记，通知中心仍能列出。
    #[test]
    fn quiet_keeps_history_but_drops_the_popup() {
        let t0 = base();
        let mut e = Engine::default();
        e.record("次要提示".into(), false, t0);
        assert!(e.visible.is_empty() && e.pending.is_empty(), "勿扰时不能弹浮层");
        assert_eq!(e.recent(1).len(), 1, "勿扰时历史仍可查看");
        e.push("正常提示".into(), false, at(t0, 1.0));
        assert_eq!(e.visible.len(), 1, "非勿扰时照旧弹出");
    }
}
