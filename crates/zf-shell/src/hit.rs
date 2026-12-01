//! 非客户区命中：把窗口拖动、边缘缩放、双击最大化、Aero Snap、系统菜单
//! 交回 Windows。
//!
//! 本模块只做一件事：在 `WM_NCHITTEST` 里按**当前帧的界面布局**返回系统
//! 命中码，其余消息一律原样转交给 winit 的窗口过程。命中码一旦返回，
//! `DefWindowProc` 自己跑 `SC_MOVE` / `SC_SIZE` 模态循环，贴边预览、摇动
//! 贴边、`Alt+Space`、`Win+方向键`、系统缩放光标全部由系统提供，不再需要
//! 自建手势。
//!
//! 布局由 UI 线程每帧登记（`publish_caption`）：空白标题栏的可拖动范围在
//! egui 逻辑点上浮动，命中测试发生在消息泵里，两边只能通过这份快照对齐。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetWindowLongPtrW, GetWindowRect, IsZoomed,
    SetWindowLongPtrW, GWL_WNDPROC, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
    HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
    SM_CYSIZEFRAME, WM_NCHITTEST, WM_NCLBUTTONDOWN,
};

/// 空白标题栏的可拖动区域，单位：客户区物理像素。
#[derive(Clone, Copy)]
struct Caption {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// 一帧最多登记的拖动区数量。拆分标题栏时上下两行各有一块，留余量。
const MAX_CAPTION: usize = 4;

#[derive(Clone, Copy)]
struct Layout {
    rects: [Caption; MAX_CAPTION],
    count: usize,
}

const EMPTY_CAPTION: Caption = Caption { left: 0, top: 0, right: 0, bottom: 0 };

const EMPTY_LAYOUT: Layout = Layout { rects: [EMPTY_CAPTION; MAX_CAPTION], count: 0 };

static LAYOUT: Mutex<Layout> = Mutex::new(EMPTY_LAYOUT);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicIsize = AtomicIsize::new(0);

/// 每帧开头清空上一帧的登记。命中测试在消息泵线程读取，早于本帧的
/// 排版完成，因此必须由 UI 线程显式分帧，不能让旧矩形一直生效。
pub fn begin_frame() {
    if let Ok(mut slot) = LAYOUT.lock() {
        slot.count = 0;
    }
}

/// 登记一块标题栏拖动区。`rect` 与 `screen` 都是 egui 逻辑点，`ppp` 为
/// 当前像素/点比例。拆分布局会调用多次，按登记顺序累加。
pub fn publish_caption(rect: egui::Rect, screen: egui::Rect, ppp: f32) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ppp = ppp.max(0.01);
    let entry = Caption {
        left: ((rect.min.x - screen.min.x) * ppp).round() as i32,
        top: ((rect.min.y - screen.min.y) * ppp).round() as i32,
        right: ((rect.max.x - screen.min.x) * ppp).round() as i32,
        bottom: ((rect.max.y - screen.min.y) * ppp).round() as i32,
    };
    if let Ok(mut slot) = LAYOUT.lock() {
        if slot.count < MAX_CAPTION {
            let i = slot.count;
            slot.rects[i] = entry;
            slot.count = i + 1;
        }
    }
}

/// 挂上命中过程。重复调用无副作用。
///
/// 不能换成 `SetWindowSubclass`：那要额外链接 comctl32 并额外申请一个引用位，
/// 这里只需要单次截获，`GWL_WNDPROC` 足够。
pub fn install(hwnd: isize) {
    if hwnd == 0 || INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let prev = GetWindowLongPtrW(hwnd as HWND, GWL_WNDPROC);
        if prev == 0 {
            INSTALLED.store(false, Ordering::SeqCst);
            return;
        }
        ORIGINAL.store(prev, Ordering::SeqCst);
        SetWindowLongPtrW(hwnd as HWND, GWL_WNDPROC, wndproc as *const () as usize as isize);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // 另一个 ZenFile 进程请求把窗口显示出来（再次双击 exe 时由新进程发出）：
    // 本进程负责取消隐藏状态并把自己带回前台。窗口在 SW_HIDE 状态下 winit
    // 不会发 RedrawRequested，所以先在这里把窗口显示出来，后续帧才有得跑。
    if msg != 0 && msg == crate::tray::show_all_msg() {
        crate::tray::activate_hwnd(hwnd as isize);
        crate::tray::request_show_all();
        return 0;
    }
    if msg == WM_NCHITTEST {
        if let Some(code) = hit_test(hwnd, lparam) {
            return code as LRESULT;
        }
    }
    // winit 在 `WM_NCLBUTTONDOWN`+`HTCAPTION` 时会补投一条假的鼠标移动消息，
    // 用来提前掐断系统的模态移动循环（它嫌那 500ms 的停顿碍事）。这里直接
    // 交给 `DefWindowProc`，让它自己进 `SC_MOVE`，拖动才真的跟手。
    if msg == WM_NCLBUTTONDOWN && wparam as u32 == HTCAPTION as u32 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let prev = ORIGINAL.load(Ordering::SeqCst);
    if prev == 0 {
        return 0;
    }
    CallWindowProcW(std::mem::transmute(prev), hwnd, msg, wparam, lparam)
}

/// 返回命中码；`None` 表示不表态，交回原过程。
fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<u32> {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
    }
    // lParam 是屏幕坐标，低 16 位 x、高 16 位 y，都按有符号 16 位解释。
    let x = (lparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;

    // 边缘缩放带：宽度取系统真实边框尺寸，DPI 感知，最大化时不存在。
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let border_x = unsafe {
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    };
    let border_y = unsafe {
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    };
    let maximized = unsafe { IsZoomed(hwnd) } != 0;
    if !maximized {
        let left = x - rect.left;
        let right = rect.right - x;
        let top = y - rect.top;
        let bottom = rect.bottom - y;
        let horizontal = border_x.max(1);
        let vertical = border_y.max(1);
        let corner_x = horizontal * 2;
        let corner_y = vertical * 2;
        // 边角优先于单边，否则对角拖动会退化成单轴缩放。
        let on_left = left >= 0 && left <= corner_x;
        let on_right = right >= 0 && right <= corner_x;
        let on_top = top >= 0 && top <= corner_y;
        let on_bottom = bottom >= 0 && bottom <= corner_y;
        if on_top && on_left {
            return Some(HTTOPLEFT);
        }
        if on_top && on_right {
            return Some(HTTOPRIGHT);
        }
        if on_bottom && on_left {
            return Some(HTBOTTOMLEFT);
        }
        if on_bottom && on_right {
            return Some(HTBOTTOMRIGHT);
        }
        if on_left && left <= horizontal {
            return Some(HTLEFT);
        }
        if on_right && right <= horizontal {
            return Some(HTRIGHT);
        }
        if on_top && top <= vertical {
            return Some(HTTOP);
        }
        if on_bottom && bottom <= vertical {
            return Some(HTBOTTOM);
        }
    }

    // 空白标题栏：命中即为标题栏，系统的移动 / 双击最大化 / 贴边全部接管。
    // 登记坐标是**客户区**物理像素，所以屏幕点必须先转到客户区，不能拿窗口
    // 矩形直接相减——无边框窗口的窗口矩形仍含一圈不可见的可缩放边框。
    let mut pt = POINT { x, y };
    unsafe {
        if ScreenToClient(hwnd, &mut pt) == 0 {
            return None;
        }
    }
    let layout = *LAYOUT.lock().ok()?;
    for c in layout.rects.iter().take(layout.count) {
        if pt.x >= c.left && pt.x < c.right && pt.y >= c.top && pt.y < c.bottom {
            return Some(HTCAPTION as u32);
        }
    }
    Some(HTCLIENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: f32, t: f32, r: f32, b: f32) -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(l, t), egui::pos2(r, b))
    }

    #[test]
    fn empty_rect_is_not_published() {
        begin_frame();
        publish_caption(rect(0.0, 0.0, 0.0, 40.0), rect(0.0, 0.0, 800.0, 600.0), 1.0);
        assert_eq!(LAYOUT.lock().unwrap().count, 0);
    }

    #[test]
    fn published_rect_is_in_client_pixels_and_survives_until_next_frame() {
        begin_frame();
        publish_caption(
            rect(100.0, 0.0, 200.0, 20.0),
            rect(0.0, 0.0, 1000.0, 800.0),
            1.25,
        );
        let slot = *LAYOUT.lock().unwrap();
        assert_eq!(slot.count, 1);
        assert_eq!(
            (slot.rects[0].left, slot.rects[0].top, slot.rects[0].right, slot.rects[0].bottom),
            (125, 0, 250, 25)
        );
        begin_frame();
        assert_eq!(LAYOUT.lock().unwrap().count, 0);
    }

    #[test]
    fn registers_are_capped_and_keep_first_entries() {
        begin_frame();
        for i in 0..MAX_CAPTION + 2 {
            let x = i as f32 * 10.0;
            publish_caption(
                rect(x, 0.0, x + 5.0, 20.0),
                rect(0.0, 0.0, 1000.0, 800.0),
                1.0,
            );
        }
        let slot = *LAYOUT.lock().unwrap();
        assert_eq!(slot.count, MAX_CAPTION);
        assert_eq!(slot.rects[0].left, 0);
        assert_eq!(slot.rects[MAX_CAPTION - 1].left, (MAX_CAPTION - 1) as i32 * 10);
    }
}