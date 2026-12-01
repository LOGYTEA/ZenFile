//! AppBar 工作区接管：让最大化窗口不覆盖自绘任务栏。
//!
//! 系统任务栏之所以「占位」，是因为它向 Shell 注册了 AppBar，Shell 据此缩小
//! 每台显示器的工作区。自绘任务栏同样必须注册，否则最大化窗口会盖住它——
//! 这也是很多「自绘任务栏」项目最常被抱怨的问题。
//!
//! 协议是四步握手（顺序不能改）：
//!
//! ```text
//! ABM_NEW     注册一个 AppBar（传 hwnd + 回调消息）
//! ABM_QUERYPOS 问 Shell「这条边允许我用多深」——Shell 会返回被其它 AppBar
//!              占用后的可用矩形，必须采用它的结果
//! ABM_SETPOS   提交最终矩形
//! ABM_REMOVE   退出时注销（不注销会让工作区永久缩水，是脏状态）
//! ```
//!
//! `ABM_QUERYPOS` 之后**必须**采用 Shell 返回的矩形再 `ABM_SETPOS`，否则
//! 会和其它 AppBar 重叠。这是协议要求，不是可选优化。
//!
//! 降级：注册失败（Shell 不可用、远程会话等）时不影响任务栏本身——它仍然
//! 是置顶浮层，只是最大化窗口会盖住它。设置页需要如实标注这一点。

/// AppBar 在屏幕的哪条边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

impl Edge {
    pub const fn abe(self) -> u32 {
        match self {
            Edge::Left => 0,   // ABE_LEFT
            Edge::Top => 1,    // ABE_TOP
            Edge::Right => 2,  // ABE_RIGHT
            Edge::Bottom => 3, // ABE_BOTTOM
        }
    }
}

/// 一条边上的 AppBar 矩形（屏幕物理像素，左闭右开）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl BarRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub const fn is_valid(&self) -> bool {
        self.right > self.left && self.bottom > self.top
    }
}

/// 把任务栏贴在显示器工作区的某条边上。
///
/// `thickness` 是任务栏厚度（高度或宽度）。工作区用 `monitor`（整个显示器
/// 矩形）而不是当前工作区：后者已经被系统任务栏缩过一次，再缩会叠加。
pub fn bar_rect_for(edge: Edge, monitor: BarRect, thickness: i32) -> BarRect {
    let t = thickness.max(1);
    match edge {
        Edge::Top => BarRect::new(monitor.left, monitor.top, monitor.right, monitor.top + t),
        Edge::Bottom => BarRect::new(monitor.left, monitor.bottom - t, monitor.right, monitor.bottom),
        Edge::Left => BarRect::new(monitor.left, monitor.top, monitor.left + t, monitor.bottom),
        Edge::Right => BarRect::new(monitor.right - t, monitor.top, monitor.right, monitor.bottom),
    }
}

/// 把采用后的厚度夹回请求值，避免系统任务栏残留占位把自绘条顶离屏幕边缘。
pub fn cap_thickness(edge: Edge, adopted: BarRect, monitor: BarRect, thickness: i32) -> BarRect {
    let t = thickness.max(1);
    let current = match edge {
        Edge::Top => adopted.bottom - monitor.top,
        Edge::Bottom => monitor.bottom - adopted.top,
        Edge::Left => adopted.right - monitor.left,
        Edge::Right => monitor.right - adopted.left,
    };
    if current <= t { return adopted; }
    bar_rect_for(edge, monitor, t)
}

/// 从 `ABM_QUERYPOS` 的返回矩形里取出「本 AppBar 实际能占的厚度」。
///
/// Shell 会在这条边上为已有 AppBar 预留空间：例如系统任务栏还在底部时，
/// 再在底部注册一个 AppBar 会得到被顶上去的矩形。我们只取厚度（沿边方向
/// 的尺寸），横向/纵向范围仍用显示器全宽/全高。
pub fn adopt_queried(edge: Edge, queried: BarRect, monitor: BarRect) -> BarRect {
    let t = match edge {
        Edge::Top => (queried.bottom - monitor.top).max(1),
        Edge::Bottom => (monitor.bottom - queried.top).max(1),
        Edge::Left => (queried.right - monitor.left).max(1),
        Edge::Right => (monitor.right - queried.left).max(1),
    };
    bar_rect_for(edge, monitor, t)
}

// ---------------------------------------------------------------------------
// Win32
// ---------------------------------------------------------------------------

/// 已注册的 AppBar。`Drop` 时自动 `ABM_REMOVE`——忘记注销会让工作区永久
/// 缩水，属于必须由类型系统兜住的错误。
#[cfg(windows)]
pub struct AppBar {
    hwnd: isize,
    registered: bool,
    edge: Edge,
}

#[cfg(windows)]
impl AppBar {
    /// 注册并提交位置。失败时返回 `None`（调用方降级为「置顶浮层」）。
    pub fn install(hwnd: isize, edge: Edge, thickness: i32, monitor: BarRect) -> Option<Self> {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
        use windows_sys::Win32::UI::Shell::{SHAppBarMessage, APPBARDATA, ABM_NEW};
        if hwnd == 0 {
            return None;
        }
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd as HWND,
            uCallbackMessage: 0,
            uEdge: edge.abe(),
            rc: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            lParam: 0,
        };
        let _: (LPARAM, WPARAM) = (0, 0);
        let ok = unsafe { SHAppBarMessage(ABM_NEW, &mut data) };
        if ok == 0 {
            return None;
        }
        let mut bar = Self { hwnd, registered: true, edge };
        if bar.set_pos(thickness, monitor).is_none() {
            // 注册成功但定位失败：注销后按失败处理，不留半注册状态。
            bar.uninstall();
            return None;
        }
        Some(bar)
    }

    /// `ABM_QUERYPOS` → 采用 Shell 结果 → `ABM_SETPOS`。
    fn set_pos(&mut self, thickness: i32, monitor: BarRect) -> Option<BarRect> {
        use windows_sys::Win32::Foundation::{HWND, RECT};
        use windows_sys::Win32::UI::Shell::{
            SHAppBarMessage, APPBARDATA, ABM_QUERYPOS, ABM_SETPOS,
        };
        let want = bar_rect_for(self.edge, monitor, thickness);
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd as HWND,
            uCallbackMessage: 0,
            uEdge: self.edge.abe(),
            rc: RECT { left: want.left, top: want.top, right: want.right, bottom: want.bottom },
            lParam: 0,
        };
        unsafe {
            SHAppBarMessage(ABM_QUERYPOS, &mut data);
            // 采用 Shell 返回的矩形，但厚度不得超过请求值：系统任务栏刚被隐藏时，
            // QueryPos 仍会返回它占过的空间，直接采用会把任务栏顶到屏幕中间。
            let q = BarRect::new(data.rc.left, data.rc.top, data.rc.right, data.rc.bottom);
            let adopted = adopt_queried(self.edge, q, monitor);
            let final_rect = cap_thickness(self.edge, adopted, monitor, thickness);
            data.rc = RECT {
                left: final_rect.left,
                top: final_rect.top,
                right: final_rect.right,
                bottom: final_rect.bottom,
            };
            let ok = SHAppBarMessage(ABM_SETPOS, &mut data);
            if ok == 0 {
                return None;
            }
            Some(BarRect::new(data.rc.left, data.rc.top, data.rc.right, data.rc.bottom))
        }
    }

    /// 任务栏厚度或显示器变化时重新定位。
    pub fn reposition(&mut self, thickness: i32, monitor: BarRect) -> Option<BarRect> {
        self.set_pos(thickness, monitor)
    }

    /// 当前是否处于已注册状态。
    pub fn is_registered(&self) -> bool {
        self.registered
    }

    fn uninstall(&mut self) {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::Shell::{SHAppBarMessage, APPBARDATA, ABM_REMOVE};
        if !self.registered {
            return;
        }
        self.registered = false;
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd as HWND,
            uCallbackMessage: 0,
            uEdge: self.edge.abe(),
            rc: windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 },
            lParam: 0,
        };
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
    }
}

#[cfg(windows)]
impl Drop for AppBar {
    fn drop(&mut self) {
        self.uninstall();
    }
}

/// 主显示器的完整矩形（**不是**工作区：工作区已被系统任务栏缩过）。
#[cfg(windows)]
pub fn primary_monitor() -> BarRect {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    unsafe {
        let pt = POINT { x: 0, y: 0 };
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        if mon.is_null() {
            return BarRect::new(0, 0, 1920, 1080);
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) == 0 {
            return BarRect::new(0, 0, 1920, 1080);
        }
        let r: RECT = info.rcMonitor;
        BarRect::new(r.left, r.top, r.right, r.bottom)
    }
}

#[cfg(not(windows))]
pub fn primary_monitor() -> BarRect {
    BarRect::new(0, 0, 1920, 1080)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: BarRect = BarRect::new(0, 0, 1920, 1080);

    #[test]
    fn bar_rect_sits_on_each_edge() {
        assert_eq!(bar_rect_for(Edge::Top, MON, 40), BarRect::new(0, 0, 1920, 40));
        assert_eq!(bar_rect_for(Edge::Bottom, MON, 40), BarRect::new(0, 1040, 1920, 1080));
        assert_eq!(bar_rect_for(Edge::Left, MON, 40), BarRect::new(0, 0, 40, 1080));
        assert_eq!(bar_rect_for(Edge::Right, MON, 40), BarRect::new(1880, 0, 1920, 1080));
    }

    #[test]
    fn bar_rect_never_degenerates() {
        // 厚度 0 或负数必须夹到 1，否则 ABM_SETPOS 会提交一个无效矩形。
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let r = bar_rect_for(edge, MON, 0);
            assert!(r.is_valid(), "{edge:?} -> {r:?}");
        }
    }

    #[test]
    fn adopts_queried_thickness_on_bottom_edge() {
        // 系统任务栏仍占着底部 40px 时，Shell 会把我们的矩形顶上去。
        let queried = BarRect::new(0, 1000, 1920, 1040);
        let adopted = adopt_queried(Edge::Bottom, queried, MON);
        // 厚度变成 1080 - 1000 = 80，宽度仍占满显示器。
        assert_eq!(adopted, BarRect::new(0, 1000, 1920, 1080));
    }

    #[test]
    fn adopts_queried_thickness_on_top_edge() {
        let queried = BarRect::new(0, 0, 1920, 48);
        let adopted = adopt_queried(Edge::Top, queried, MON);
        assert_eq!(adopted, BarRect::new(0, 0, 1920, 48));
    }

    #[test]
    fn adopt_clamps_to_at_least_one_pixel() {
        // Shell 返回零厚度（极端情况）时不能算出 0 高的矩形。
        let queried = BarRect::new(0, 1080, 1920, 1080);
        let adopted = adopt_queried(Edge::Bottom, queried, MON);
        assert!(adopted.is_valid());
        assert_eq!(adopted.height(), 1);
    }

    #[test]
    fn caps_stale_system_taskbar_reservation() {
        // 系统任务栏隐藏前占据 1005..1080（75px），请求厚度 36 时必须夹回 36。
        let adopted = BarRect::new(0, 1005, 1920, 1080);
        let r = cap_thickness(Edge::Bottom, adopted, MON, 36);
        assert_eq!(r, BarRect::new(0, 1044, 1920, 1080));
    }

    #[test]
    fn keeps_smaller_adopted_thickness() {
        // QueryPos 给出更小的可用厚度时保留它，不与其它 AppBar 重叠。
        let adopted = BarRect::new(0, 1044, 1920, 1080);
        let r = cap_thickness(Edge::Bottom, adopted, MON, 48);
        assert_eq!(r, adopted);
    }

    #[test]
    fn edge_codes_match_win32() {
        // ABE_LEFT=0 / ABE_TOP=1 / ABE_RIGHT=2 / ABE_BOTTOM=3
        assert_eq!(Edge::Left.abe(), 0);
        assert_eq!(Edge::Top.abe(), 1);
        assert_eq!(Edge::Right.abe(), 2);
        assert_eq!(Edge::Bottom.abe(), 3);
    }

    #[test]
    fn rect_helpers() {
        let r = BarRect::new(10, 20, 110, 60);
        assert_eq!(r.width(), 100);
        assert_eq!(r.height(), 40);
        assert!(r.is_valid());
        assert!(!BarRect::new(10, 20, 10, 60).is_valid());
    }
}
