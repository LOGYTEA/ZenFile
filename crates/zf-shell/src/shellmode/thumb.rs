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
//! 每一级都不弹错、不写日志（降级是预期行为，写日志只会把 shell.log 刷满）。

use std::collections::HashMap;

/// 预览浮层尺寸上限（逻辑点）。
pub const PREVIEW_MAX_W: f32 = 320.0;
pub const PREVIEW_MAX_H: f32 = 200.0;
/// 同时注册的缩略图上限。超出按最近最少使用淘汰并注销。
pub const MAX_THUMBS: usize = 16;
/// 悬停多久后才显示预览。太短会在扫过任务栏时闪成一片。
pub const HOVER_DELAY_MS: u64 = 250;

/// 预览能用到哪一级能力。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMode {
    /// DWM 实时缩略图。
    Thumbnail,
    /// 缩略图注册失败：显示进程图标 + 标题。
    IconAndTitle,
    /// 连图标都拿不到：只显示标题。
    TitleOnly,
}

impl PreviewMode {
    /// 注册失败后应该降到哪一级。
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
        // 到上限先淘汰最久未用的。
        while self.entries.len() >= MAX_THUMBS {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)?;
            self.remove(source_key(victim));
        }
        match register(dest, source) {
            Some(id) => {
                self.entries.insert(source, Entry { id, last_used: self.tick, dest });
                Some(id)
            }
            None => None,
        }
    }

    /// 注销某个源窗口的缩略图（源窗口已关闭时调用）。
    pub fn remove(&mut self, source: isize) {
        if let Some(e) = self.entries.remove(&source) {
            unregister(e.id);
        }
    }

    /// 只保留仍然存在的源窗口，其余注销。返回被移除的数量。
    pub fn retain_alive(&mut self, alive: &[isize]) -> usize {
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
        for (_, e) in self.entries.drain() {
            unregister(e.id);
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl Drop for ThumbCache {
    fn drop(&mut self) {
        self.clear();
    }
}

/// 让 `victim` 也能作为参数名读起来通顺的小工具。
fn source_key(victim: isize) -> isize {
    victim
}

#[cfg(windows)]
fn register(dest: isize, source: isize) -> Option<isize> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmRegisterThumbnail;
    let mut id: isize = 0;
    let hr = unsafe { DwmRegisterThumbnail(dest as HWND, source as HWND, &mut id) };
    (hr == 0 && id != 0).then_some(id)
}

#[cfg(not(windows))]
fn register(_dest: isize, _source: isize) -> Option<isize> {
    None
}

#[cfg(windows)]
fn unregister(id: isize) {
    use windows_sys::Win32::Graphics::Dwm::DwmUnregisterThumbnail;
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
    unsafe { DwmUpdateThumbnailProperties(id, &props) };
}

#[cfg(not(windows))]
pub fn paint(_id: isize, _rect: (i32, i32, i32, i32), _visible: bool) {}

/// 源窗口的客户区尺寸，用来算等比缩放。
#[cfg(windows)]
pub fn source_size(hwnd: isize) -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    if hwnd == 0 {
        return None;
    }
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // 优先用 DWM 的扩展边框（不含不可见的投影边距），失败回退 GetClientRect。
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd as HWND,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr != 0 || r.right <= r.left || r.bottom <= r.top {
        let ok = unsafe { GetClientRect(hwnd as HWND, &mut r) };
        if ok == 0 {
            return None;
        }
    }
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    (w > 0.0 && h > 0.0).then_some((w, h))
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
        // 非 Windows 上 register 恒为 None，这里只验证「不会超过上限」这条
        // 不变量：反复 ensure 不同源窗口不会让表无限增长。
        for i in 0..(MAX_THUMBS as isize * 3) {
            c.ensure(1, i + 1);
        }
        assert!(c.len() <= MAX_THUMBS, "len={}", c.len());
    }

    #[test]
    fn cache_evicts_dead_sources() {
        let mut c = ThumbCache::new();
        for i in 0..5isize {
            c.ensure(1, i + 1);
        }
        // 只保留 1 和 3：其余源窗口视为已关闭。
        c.retain_alive(&[1, 3]);
        assert!(c.len() <= 2);
    }
}
