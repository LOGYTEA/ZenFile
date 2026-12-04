//! 任务栏悬停预览：DWM 实时缩略图，失败时逐级降级。
//!
//! DWM 缩略图不是「截一张图」，而是让合成器把源窗口的内容**持续**画进目标
//! 窗口的客户区。因此：
//!
//! - 目标矩形是**目标窗口客户区坐标**，不是屏幕坐标；
//! - 目标窗口必须可见，否则合成器不会画；
//! - 源窗口是分层窗口（`WS_EX_LAYERED`）、受保护窗口或跨会话时注册会失败。
//!
//! 失败不是错误，是常态：很多应用（UWP 挂起窗口、DRM 播放器、以管理员身份
//! 运行的程序）都会让 `DwmRegisterThumbnail` 返回非 S_OK。所以这里有一条
//! 三级降级链：
//!
//! ```text
//! Thumbnail  →  IconAndTitle  →  TitleOnly
//! ```
//!
//! DWM 调用一律走在单帧预算内（`FRAME_BUDGET_US`）：目标进程卡住时本帧立即
//! 停手，注册失败降级成纯色卡片 + 标题，浮层照常出现，任务栏不跟着挂。
//!
//! 每一级都不弹错、不写日志（降级是预期行为，写日志只会把 shell.log 刷满）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 预览浮层尺寸上限（逻辑点）。
pub const PREVIEW_MAX_W: f32 = 320.0;
pub const PREVIEW_MAX_H: f32 = 200.0;
/// 同时注册的缩略图上限。超出按最近最少使用淘汰并注销。
pub const MAX_THUMBS: usize = 16;
/// 悬停多久后才显示预览。太短会在扫过任务栏时闪成一片。
pub const HOVER_DELAY_MS: u64 = 250;

/// 单帧合成器调用预算（微秒）。目标进程卡住时超出即停手，本帧改用降级卡片。
pub const FRAME_BUDGET_US: u64 = 8_000;
/// 帧桶宽度（微秒，按 60Hz 一帧算）：桶编号一变就当作新的一帧清零。
const FRAME_BUCKET_US: u64 = 16_000;
/// 注册失败后隔多少帧再试一次。卡住的进程失败不会自愈，不必每帧撞它。
const RETRY_FRAMES: u64 = 120;

/// 单帧预算账本：帧内累计耗时超过 `FRAME_BUDGET_US` 就拒绝后续调用。
#[derive(Default)]
struct DwmBudget {
    bucket: u64,
    spent_us: u64,
}

impl DwmBudget {
    /// 本帧是否还能再发一次调用；能发就把起始时刻交给 `record` 计费。
    fn admit(&mut self, now_us: u64) -> bool {
        let bucket = now_us / FRAME_BUCKET_US;
        if bucket != self.bucket {
            self.bucket = bucket;
            self.spent_us = 0;
        }
        self.spent_us < FRAME_BUDGET_US
    }

    fn record(&mut self, began_us: u64, now_us: u64) {
        self.spent_us = self.spent_us.saturating_add(now_us.saturating_sub(began_us));
    }
}

fn now_us() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn budget() -> &'static Mutex<DwmBudget> {
    static BUDGET: OnceLock<Mutex<DwmBudget>> = OnceLock::new();
    BUDGET.get_or_init(|| Mutex::new(DwmBudget::default()))
}

/// 在单帧预算内跑一次合成器调用。预算耗尽返回 `None`，调用方直接走降级。
///
/// 调用期间**不持锁**：真的卡在 DWM 上时，锁留在手里会把别的调用一起拖住。
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    let began = {
        let mut b = budget().lock().unwrap_or_else(|e| e.into_inner());
        let now = now_us();
        if !b.admit(now) {
            return None;
        }
        now
    };
    let out = f();
    budget().lock().unwrap_or_else(|e| e.into_inner()).record(began, now_us());
    Some(out)
}

/// 预览能用到哪一级能力。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMode {
    /// DWM 实时缩略图。
    Thumbnail,
    /// 缩略图注册失败：显示进程图标 + 标题。
    #[cfg_attr(not(test), allow(dead_code))]
    IconAndTitle,
    /// 连图标都拿不到：只显示标题。
    TitleOnly,
}

impl PreviewMode {
    /// 注册失败后应该降到哪一级。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn degrade(self) -> Self {
        match self {
            PreviewMode::Thumbnail => PreviewMode::IconAndTitle,
            PreviewMode::IconAndTitle | PreviewMode::TitleOnly => PreviewMode::TitleOnly,
        }
    }
}

/// 等比缩放：把 `src` 装进 `max` 框，返回实际绘制尺寸。
///
/// 源尺寸非法（0 或负数）时返回 `None`，调用方据此降级——绝不能返回 0×0
/// 的目标矩形，那会让 DWM 注册一个看不见的缩略图并一直占着资源。
pub fn fit_into(src: (f32, f32), max: (f32, f32)) -> Option<(f32, f32)> {
    let (sw, sh) = src;
    let (mw, mh) = max;
    if !(sw > 0.0 && sh > 0.0 && mw > 0.0 && mh > 0.0) {
        return None;
    }
    let scale = (mw / sw).min(mh / sh);
    let (w, h) = (sw * scale, sh * scale);
    // 夹到 1px 以上：极小窗口缩到亚像素会让 DWM 什么都不画。
    Some((w.max(1.0), h.max(1.0)))
}

/// 预览浮层相对任务栏按钮的落点：居中于按钮、整体位于任务栏上方。
///
/// `button` 与 `bar` 都是屏幕坐标；返回浮层的左上角屏幕坐标。
/// 结果会被夹进显示器工作区，避免贴边按钮的预览跑到屏幕外。
pub fn preview_origin(
    button: (f32, f32, f32, f32),
    bar: (f32, f32, f32, f32),
    size: (f32, f32),
    work: Option<(f32, f32, f32, f32)>,
) -> (f32, f32) {
    let (bx, _, bw, _) = button;
    let (bar_x, bar_y, bar_w, _) = bar;
    let (pw, ph) = size;
    // 水平：居中对齐按钮。
    let mut x = bx + bw * 0.5 - pw * 0.5;
    // 垂直：贴在任务栏上边缘之上，留 6px 间隙。
    let mut y = bar_y - ph - 6.0;
    if let Some((l, t, r, b)) = work {
        let max_x = (r - pw).max(l);
        let max_y = (b - ph).max(t);
        x = x.clamp(l, max_x);
        y = y.clamp(t, max_y);
    } else {
        // 没有工作区信息时至少别越出任务栏所在的显示器横向范围。
        let max_x = (bar_x + bar_w - pw).max(bar_x);
        x = x.clamp(bar_x, max_x);
        y = y.max(0.0);
    }
    (x, y)
}

/// 已注册的缩略图：`source hwnd → (thumbnail id, last used tick)`。
///
/// 注册/注销都是跨进程的合成器调用，不能每帧做。这里维护一份有上限的缓存，
/// 悬停同一个按钮时不重复注册，超过 `MAX_THUMBS` 才淘汰最久没用的那个。
#[derive(Default)]
pub struct ThumbCache {
    entries: HashMap<isize, Entry>,
    /// 注册失败的源窗口与可再试的帧号。避免每帧重撞一个卡住的进程。
    failed: HashMap<isize, u64>,
    /// 单调递增的使用计数，代替时间戳（避免系统时间跳变）。
    tick: u64,
}

struct Entry {
    id: isize,
    last_used: u64,
    /// 注册时目标窗口的 hwnd。任务栏窗口重建后旧 id 全部失效。
    dest: isize,
}

impl ThumbCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 取一个可用的缩略图 id；没有则注册。
    ///
    /// `dest` 变了（任务栏窗口被重建）时先清空整张表：旧 id 属于已销毁的
    /// 目标窗口，继续用会让 DWM 画到不存在的窗口上。
    #[cfg(windows)]
    pub fn ensure(&mut self, dest: isize, source: isize) -> Option<isize> {
        self.ensure_with(dest, source, register)
    }

    /// `ensure` 的实现体：注册器可替换，淘汰与重试逻辑不必碰 DWM 就能测。
    fn ensure_with(&mut self, dest: isize, source: isize,
                   reg: impl Fn(isize, isize) -> Attempt) -> Option<isize> {
        if dest == 0 || source == 0 {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        if self.entries.values().any(|e| e.dest != dest) {
            self.clear();
        }
        if let Some(e) = self.entries.get_mut(&source) {
            e.last_used = self.tick;
            return Some(e.id);
        }
        if matches!(self.failed.get(&source), Some(&retry) if self.tick < retry) {
            return None;
        }
        // 到上限先淘汰最久未用的。
        while self.entries.len() >= MAX_THUMBS {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)?;
            self.remove(victim);
        }
        match reg(dest, source) {
            Attempt::Id(id) => {
                self.failed.remove(&source);
                self.entries.insert(source, Entry { id, last_used: self.tick, dest });
                Some(id)
            }
            // 失败也是结果：记下冷却帧号，本帧起直接用降级卡片。
            Attempt::Failed => {
                self.failed.insert(source, self.tick.wrapping_add(RETRY_FRAMES));
                None
            }
            // 预算跳过不是目标窗口的错，下一帧照常再试。
            Attempt::Skipped => None,
        }
    }

    /// 注销某个源窗口的缩略图（源窗口已关闭时调用）。
    pub fn remove(&mut self, source: isize) {
        self.failed.remove(&source);
        if let Some(e) = self.entries.remove(&source) {
            unregister(e.id);
        }
    }

    /// 只保留仍然存在的源窗口，其余注销。返回被移除的数量。
    pub fn retain_alive(&mut self, alive: &[isize]) -> usize {
        self.failed.retain(|s, _| alive.contains(s));
        let stale: Vec<isize> = self
            .entries
            .keys()
            .copied()
            .filter(|s| !alive.contains(s))
            .collect();
        let n = stale.len();
        for s in stale {
            self.remove(s);
        }
        n
    }

    /// 清空并注销全部。
    pub fn clear(&mut self) {
        self.failed.clear();
        for (_, e) in self.entries.drain() {
            unregister(e.id);
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn contains(&self, source: isize) -> bool {
        self.entries.contains_key(&source)
    }
}

impl Drop for ThumbCache {
    fn drop(&mut self) {
        self.clear();
    }
}

/// 一次注册尝试的结果。预算跳过不是目标窗口的失败，不能进冷却。
enum Attempt {
    Id(isize),
    Failed,
    Skipped,
}

#[cfg(windows)]
fn register(dest: isize, source: isize) -> Attempt {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmRegisterThumbnail;
    let mut id: isize = 0;
    // 跨进程注册：目标进程卡住时 DWM 会把调用方一起挂住，必须过预算。
    let Some(hr) = guarded(|| unsafe { DwmRegisterThumbnail(dest as HWND, source as HWND, &mut id) })
    else {
        return Attempt::Skipped;
    };
    if hr == 0 && id != 0 { Attempt::Id(id) } else { Attempt::Failed }
}

#[cfg(not(windows))]
fn register(_dest: isize, _source: isize) -> Attempt {
    Attempt::Failed
}

#[cfg(windows)]
fn unregister(id: isize) {
    use windows_sys::Win32::Graphics::Dwm::DwmUnregisterThumbnail;
    // shortcut: 注销不等目标进程（只清合成器侧关系），故不设预算；若实测也会挂，改成入队延后注销。
    unsafe { DwmUnregisterThumbnail(id) };
}

#[cfg(not(windows))]
fn unregister(_id: isize) {}

/// 把一个已注册的缩略图画进目标窗口的指定矩形。
///
/// `rect` 是**目标窗口客户区坐标**。`visible = false` 时只隐藏、不注销：
/// 鼠标在任务栏上来回移动时反复注册/注销的代价远高于翻一个可见标志。
#[cfg(windows)]
pub fn paint(id: isize, rect: (i32, i32, i32, i32), visible: bool) {
    use windows_sys::Win32::Foundation::{BOOL, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
        DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
    };
    let (l, t, r, b) = rect;
    // `DWM_THUMBNAIL_PROPERTIES` 是 packed(1) 结构，不能逐个字段赋值
    // （Rust 不允许对 packed 字段取引用），必须整体构造。
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: RECT { left: l, top: t, right: r, bottom: b },
        rcSource: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        opacity: 255,
        fVisible: if visible { 1 } else { 0 },
        fSourceClientAreaOnly: 1,
    };
    let _: BOOL = props.fVisible;
    // 预算耗尽就跳过这一帧的落点更新：缩略图停在上一位置，下一帧再跟。
    guarded(|| unsafe { DwmUpdateThumbnailProperties(id, &props) });
}

#[cfg(not(windows))]
pub fn paint(_id: isize, _rect: (i32, i32, i32, i32), _visible: bool) {}

/// 边框矩形换算成可用于等比缩放的尺寸：退化矩形（含最小化后的 0×0）返回 None。
pub fn rect_size(l: i32, t: i32, r: i32, b: i32) -> Option<(f32, f32)> {
    let (w, h) = ((r - l) as f32, (b - t) as f32);
    (w > 0.0 && h > 0.0).then_some((w, h))
}

/// 源窗口的客户区尺寸，用来算等比缩放。
#[cfg(windows)]
pub fn source_size(hwnd: isize) -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowPlacement, IsIconic, WINDOWPLACEMENT,
    };
    if hwnd == 0 {
        return None;
    }
    // 最小化窗口的客户区与扩展边框都是 0×0，只能用还原位置反推比例。
    if unsafe { IsIconic(hwnd as HWND) } != 0 {
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if unsafe { GetWindowPlacement(hwnd as HWND, &mut wp) } == 0 {
            return None;
        }
        let r = wp.rcNormalPosition;
        return rect_size(r.left, r.top, r.right, r.bottom);
    }
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // 优先用 DWM 的扩展边框（不含不可见的投影边距），失败回退 GetClientRect。
    // 预算耗尽时不再碰 DWM，直接走 GetClientRect：它只读窗口结构，不等目标线程。
    let dwm = guarded(|| unsafe {
        DwmGetWindowAttribute(
            hwnd as HWND,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    });
    let framed = dwm.is_some_and(|hr| hr == 0 && r.right > r.left && r.bottom > r.top)
        || unsafe { GetClientRect(hwnd as HWND, &mut r) } != 0;
    if !framed {
        return None;
    }
    rect_size(r.left, r.top, r.right, r.bottom)
}

#[cfg(not(windows))]
pub fn source_size(_hwnd: isize) -> Option<(f32, f32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_preserves_aspect_and_fits_box() {
        // 宽屏源装进 320×200：受宽度约束。
        let (w, h) = fit_into((1920.0, 1080.0), (PREVIEW_MAX_W, PREVIEW_MAX_H)).unwrap();
        assert!((w - 320.0).abs() < 0.5, "{w}");
        assert!((h - 180.0).abs() < 0.5, "{h}");
        // 竖屏源：受高度约束。
        let (w, h) = fit_into((1080.0, 1920.0), (PREVIEW_MAX_W, PREVIEW_MAX_H)).unwrap();
        assert!((h - 200.0).abs() < 0.5, "{h}");
        assert!(w <= PREVIEW_MAX_W && h <= PREVIEW_MAX_H);
    }

    #[test]
    fn fit_rejects_degenerate_sources() {
        // 0 尺寸源必须返回 None：注册 0×0 缩略图会一直占着合成器资源。
        assert_eq!(fit_into((0.0, 100.0), (320.0, 200.0)), None);
        assert_eq!(fit_into((100.0, 0.0), (320.0, 200.0)), None);
        assert_eq!(fit_into((100.0, 100.0), (0.0, 200.0)), None);
        assert_eq!(fit_into((-5.0, 100.0), (320.0, 200.0)), None);
    }

    #[test]
    fn fit_never_returns_subpixel() {
        // 极小窗口缩到亚像素时 DWM 什么都不画，必须夹到 1px。
        let (w, h) = fit_into((4.0, 3.0), (320.0, 200.0)).unwrap();
        assert!(w >= 1.0 && h >= 1.0);
    }

    /// 边框矩形换算：最小化窗口的 0×0 与反向矩形都必须被拒，否则会注册空缩略图。
    #[test]
    fn rect_size_rejects_degenerate_bounds() {
        assert_eq!(rect_size(0, 0, 0, 0), None);
        assert_eq!(rect_size(100, 100, 100, 200), None);
        assert_eq!(rect_size(200, 100, 100, 200), None);
        assert_eq!(rect_size(0, 0, 1280, 720), Some((1280.0, 720.0)));
        assert_eq!(rect_size(-32000, -32000, -32000 + 800, -32000 + 600), Some((800.0, 600.0)));
    }

    #[test]
    fn preview_sits_above_the_bar_centered_on_button() {
        let bar = (0.0, 1050.0, 1920.0, 30.0);
        let button = (100.0, 1050.0, 120.0, 30.0);
        let (x, y) = preview_origin(button, bar, (320.0, 200.0), None);
        // 居中于按钮：100 + 60 - 160 = 0。
        assert!((x - 0.0).abs() < 0.5, "x={x}");
        // 在任务栏上边缘之上并留间隙：1050 - 200 - 6 = 844。
        assert!((y - 844.0).abs() < 0.5, "y={y}");
    }

    #[test]
    fn preview_is_clamped_into_work_area() {
        // 贴左边缘的按钮：预览不能被推到负坐标。
        let bar = (0.0, 1050.0, 1920.0, 30.0);
        let work = Some((0.0, 0.0, 1920.0, 1080.0));
        let (x, _) = preview_origin((0.0, 1050.0, 40.0, 30.0), bar, (320.0, 200.0), work);
        assert!(x >= 0.0, "x={x}");
        // 贴右边缘的按钮：预览不能被推出右边界。
        let (x, _) = preview_origin((1880.0, 1050.0, 40.0, 30.0), bar, (320.0, 200.0), work);
        assert!(x + 320.0 <= 1920.0 + 0.5, "x={x}");
    }

    #[test]
    fn degradation_chain_ends_at_title_only() {
        assert_eq!(PreviewMode::Thumbnail.degrade(), PreviewMode::IconAndTitle);
        assert_eq!(PreviewMode::IconAndTitle.degrade(), PreviewMode::TitleOnly);
        // 已经是最后一级时保持不动，不会无限降级。
        assert_eq!(PreviewMode::TitleOnly.degrade(), PreviewMode::TitleOnly);
    }

    #[test]
    fn cache_starts_empty_and_caps_at_limit() {
        let mut c = ThumbCache::new();
        assert_eq!(c.len(), 0);
        let ok = |_: isize, src: isize| Attempt::Id(src);
        for i in 0..(MAX_THUMBS as isize * 3) {
            c.ensure_with(1, i + 1, ok);
        }
        assert_eq!(c.len(), MAX_THUMBS, "len={}", c.len());
        // 前段最久未用的已经被淘汰，尾部必须还在。
        assert!(!c.contains(1));
        assert!(c.contains(MAX_THUMBS as isize * 3));
    }

    /// 单帧预算：累计超 8ms 后本帧拒发调用，帧号一变重新放行。
    #[test]
    fn budget_stops_dwm_calls_inside_one_frame() {
        let mut b = DwmBudget::default();
        let frame = FRAME_BUCKET_US * 4;
        assert!(b.admit(frame), "空账本必须放行");
        b.record(frame, frame + 3_000);
        assert!(b.admit(frame + 1), "3ms 还在预算内");
        b.record(frame + 1, frame + 1 + FRAME_BUDGET_US);
        assert!(!b.admit(frame + 2), "超预算本帧必须停手");
        assert!(b.admit(frame + FRAME_BUCKET_US), "下一帧预算清零");
    }

    /// 注册失败进冷却：不能在每帧都撞同一个卡住的进程。
    #[test]
    fn failed_registration_cools_down_before_retry() {
        let calls = std::cell::Cell::new(0usize);
        let fail = |_: isize, _: isize| {
            calls.set(calls.get() + 1);
            Attempt::Failed
        };
        let mut c = ThumbCache::new();
        assert_eq!(c.ensure_with(1, 7, fail), None);
        assert_eq!(c.ensure_with(1, 7, fail), None);
        assert_eq!(calls.get(), 1, "冷却期内不得重试");
        for _ in 0..RETRY_FRAMES {
            c.ensure_with(1, 9, fail);
        }
        assert_eq!(c.ensure_with(1, 7, fail), None);
        assert_eq!(calls.get(), 3, "冷却结束必须再试一次");
    }

    /// 预算跳过不留冷却：下一帧必须立刻再试，否则缩略图会被误判成不可用。
    #[test]
    fn budget_skip_does_not_cool_down_the_source() {
        let mut c = ThumbCache::new();
        assert_eq!(c.ensure_with(1, 7, |_, _| Attempt::Skipped), None);
        assert_eq!(c.ensure_with(1, 7, |_, src| Attempt::Id(src)), Some(7), "跳过不冷却");
    }

    /// 任务栏窗口重建：旧 id 全属于已销毁的窗口，整表换新。
    #[test]
    fn rebuilt_destination_window_drops_every_entry() {
        let mut c = ThumbCache::new();
        let ok = |_: isize, src: isize| Attempt::Id(src);
        assert!(c.ensure_with(1, 5, ok).is_some());
        assert!(c.ensure_with(1, 6, ok).is_some());
        assert!(c.ensure_with(2, 5, ok).is_some());
        assert_eq!(c.len(), 1, "换目标窗口只保留新目标下的注册");
        assert!(c.contains(5) && !c.contains(6));
    }

    #[test]
    fn cache_evicts_dead_sources() {
        let mut c = ThumbCache::new();
        let ok = |_: isize, src: isize| Attempt::Id(src);
        for i in 0..5isize {
            c.ensure_with(1, i + 1, ok);
        }
        // 只保留 1 和 3：其余源窗口视为已关闭。
        c.retain_alive(&[1, 3]);
        assert_eq!(c.len(), 2);
        assert!(c.contains(1) && c.contains(3));
    }
}
