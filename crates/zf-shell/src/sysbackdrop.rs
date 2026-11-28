//! Windows 系统背板（DWM Acrylic / Mica）。
//!
//! WinUI 3 的 `AcrylicBrush` / `MicaBrush` 用的就是这层合成器能力，不是应用
//! 层「自研模糊」：DWM 把窗口**背后**的实时合成结果模糊后送进来，天然满足
//! 「不含自己窗口、实时、零 CPU 开销」。
//!
//! 调用直接走 `window-vibrancy`（Tauri 维护、Rust 生态事实标准），不再手搓
//! `SetWindowCompositionAttribute`：上游对 Win10/Win11 的版本分支、ACCENT
//! 结构体布局（AccentFlags、cbData 为 usize）和 GradientColor 的
//! 0xAABBGGRR 打包都是实测过的，手写实现在这三处都容易出错。
//!
//! 生效的四个前提，任一不满足就返回 `false`，调用方回退到自研渐变，避免
//! 客户区退化成一块黑：
//!  1. Win10 1809 (17763) 及以上；
//!  2. 系统「设置 → 个性化 → 颜色 → 透明效果」开启；
//!  3. 非高对比度、非远程桌面会话；
//!  4. DWM 合成开启。
//!
//! 另外客户区本身必须透明（`ViewportBuilder::with_transparent` +
//! `App::clear_color` 全透明 + `paint_window` 不铺全屏贴图）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    Blur,
    Acrylic,
    Mica,
    MicaAlt,
}

impl Kind {
    pub fn from_material(m: crate::backdrop::Material) -> Self {
        use crate::backdrop::Material as M;
        match m {
            M::Blur => Self::Blur,
            M::Acrylic => Self::Acrylic,
            M::Mica => Self::Mica,
            M::MicaAlt => Self::MicaAlt,
            M::None => Self::None,
        }
    }
}

/// 按 PID + 可见面积找出本进程的主窗口。eframe 的 `Frame::window_handle`
/// 在某些启动路径下拿不到 Win32 句柄，这时用枚举兜底。
#[cfg(windows)]
pub fn find_main_hwnd() -> isize {
    use std::sync::atomic::{AtomicI64, AtomicIsize, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
        WNDENUMPROC,
    };
    static BEST_HWND: AtomicIsize = AtomicIsize::new(0);
    static BEST_AREA: AtomicI64 = AtomicI64::new(0);

    unsafe extern "system" fn visit(hwnd: HWND, _: LPARAM) -> i32 {
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != std::process::id() || IsWindowVisible(hwnd) == 0 { return 1; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) == 0 { return 1; }
            if (r.right - r.left) < 200 || (r.bottom - r.top) < 150 { return 1; }
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if area > BEST_AREA.load(Ordering::Relaxed) {
                BEST_AREA.store(area, Ordering::Relaxed);
                BEST_HWND.store(hwnd as isize, Ordering::Relaxed);
            }
        }
        1
    }

    BEST_HWND.store(0, Ordering::Relaxed);
    BEST_AREA.store(0, Ordering::Relaxed);
    let cb: WNDENUMPROC = Some(visit);
    unsafe { EnumWindows(cb, 0); }
    BEST_HWND.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn find_main_hwnd() -> isize { 0 }

/// 按「标题 + 本进程 PID」找一个独立 eframe viewport 的 HWND。
///
/// `show_viewport_immediate` 创建的是真实 OS 窗口，但 egui/eframe 不把这个
/// 子 viewport 的 Win32 句柄交回给应用（只有根 viewport 的 `Frame` 实现了
/// `HasWindowHandle`）。每个弹层窗口都有固定且唯一的标题，所以枚举顶层
/// 窗口、按 PID 过滤再逐字节比对标题是最可靠的定位方式；按面积猜会把主
/// 窗口、属性窗口等混进来。预热帧里窗口是隐藏的，因此这里**不**过滤
/// `IsWindowVisible`。
#[cfg(windows)]
pub fn find_hwnd_by_title(title: &str) -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, WNDENUMPROC,
    };

    struct Search {
        name: Vec<u16>,
        hwnd: isize,
        area: i64,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lp: LPARAM) -> i32 {
        let s = unsafe { &mut *(lp as *mut Search) };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != std::process::id() { return 1; }
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            // GetWindowTextW 返回的长度不含结尾 NUL，与 name 直接比对。
            if n <= 0 || n as usize != s.name.len() { return 1; }
            if buf[..n as usize] != s.name[..] { return 1; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) == 0 { return 1; }
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if area >= s.area {
                s.area = area;
                s.hwnd = hwnd as isize;
            }
        }
        1
    }

    let mut s = Search { name: title.encode_utf16().collect(), hwnd: 0, area: -1 };
    let cb: WNDENUMPROC = Some(visit);
    unsafe { EnumWindows(cb, &mut s as *mut Search as LPARAM); }
    s.hwnd
}

#[cfg(not(windows))]
pub fn find_hwnd_by_title(_title: &str) -> isize { 0 }

/// 系统背板不可用的原因；`None` 表示前提条件全部满足。
/// 设置页直接展示这个原因；运行期改变系统开关时最多 1 秒后重新生效。
pub fn blocker(build: u32) -> Option<&'static str> {
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        static CACHE: Mutex<Option<(Instant, u32, Option<&'static str>)>> =
            Mutex::new(None);
        let now = Instant::now();
        if let Ok(mut g) = CACHE.lock() {
            if let Some((t, b, r)) = *g {
                if b == build && now.duration_since(t) < Duration::from_secs(1) {
                    return r;
                }
            }
            let r = blocker_uncached(build);
            *g = Some((now, build, r));
            return r;
        }
    }
    blocker_uncached(build)
}

fn blocker_uncached(build: u32) -> Option<&'static str> {
    if build < 17763 { return Some("需要 Win10 1809+"); }
    #[cfg(windows)]
    {
        if !transparency_enabled() { return Some("系统透明效果未开启"); }
        if high_contrast() { return Some("高对比度模式"); }
        if remote_session() { return Some("远程桌面会话"); }
        if !dwm_composition() { return Some("DWM 合成未启用"); }
    }
    None
}

#[cfg(windows)]
fn transparency_enabled() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, REG_DWORD,
    };
    let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16().collect();
    let name: Vec<u16> = "EnableTransparency\0".encode_utf16().collect();
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key)
            != ERROR_SUCCESS { return false; }
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut ty = REG_DWORD;
        let ok = RegQueryValueExW(key, name.as_ptr(), std::ptr::null(), &mut ty,
                                  &mut value as *mut u32 as *mut u8, &mut size);
        RegCloseKey(key);
        // 键不存在时保守当作关闭；值为 1 才认为开启。
        ok == ERROR_SUCCESS && value != 0
    }
}

#[cfg(windows)]
#[repr(C)]
struct HighContrast {
    cb_size: u32,
    flags: u32,
    default_scheme: *mut u16,
}

#[cfg(windows)]
fn high_contrast() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETHIGHCONTRAST,
    };
    let mut hc = HighContrast {
        cb_size: std::mem::size_of::<HighContrast>() as u32,
        flags: 0,
        default_scheme: std::ptr::null_mut(),
    };
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cb_size,
                              &mut hc as *mut HighContrast as *mut core::ffi::c_void, 0)
    };
    ok != 0 && (hc.flags & 1) != 0
}

#[cfg(windows)]
fn remote_session() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

#[cfg(windows)]
fn dwm_composition() -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmIsCompositionEnabled;
    let mut on: i32 = 0;
    let hr = unsafe { DwmIsCompositionEnabled(&mut on) };
    hr >= 0 && on != 0
}

/// 把一个裸 HWND 包装成 `HasWindowHandle`，这样 `window-vibrancy` 既能接
/// `Frame::window_handle()` 的结果，也能接 `EnumWindows` 兜底得到的句柄。
struct HwndHandle(isize);

impl raw_window_handle::HasWindowHandle for HwndHandle {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>,
                                      raw_window_handle::HandleError> {
        let nz = std::num::NonZeroIsize::new(self.0)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = raw_window_handle::RawWindowHandle::Win32(
            raw_window_handle::Win32WindowHandle::new(nz));
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

/// 三种着色材质在降级后的轻量 blur 背板上用 tint 深浅区分。
/// RGBA 元组由 window-vibrancy 打包成 0xAABBGGRR；alpha 越小越透。
fn acrylic_tint(kind: Kind, dark: bool) -> (u8, u8, u8, u8) {
    let (rgb, a) = match (kind, dark) {
        (Kind::Acrylic, true) => (18u8, 125u8),
        (Kind::Mica, true) => (30u8, 150u8),
        (Kind::MicaAlt, true) => (16u8, 175u8),
        (Kind::Acrylic, false) => (242u8, 125u8),
        (Kind::Mica, false) => (250u8, 150u8),
        (Kind::MicaAlt, false) => (247u8, 175u8),
        // 高斯模糊与「无」都不走亚克力，不会用到这个 tint。
        (Kind::Blur, _) | (Kind::None, _) => (0u8, 1u8),
    };
    (rgb, rgb, rgb, a)
}

pub fn apply(hwnd: isize, kind: Kind, build: u32, dark: bool) -> bool {
    if hwnd == 0 { return false; }
    #[cfg(windows)]
    {
        let h = HwndHandle(hwnd);
        // 切换材质前必须清掉上一次的 SWCA / DWM 状态，否则几种效果会叠加。
        // 前提在运行时被关掉（例如系统透明效果被关闭）时也在这里一并清除，
        // 避免残留的合成器状态与自研回退层叠加。只在签名变化时调用（App 侧
        // 按 (材质, 主题, 前提) 缓存），不是每帧。
        let clear_all = || {
            let _ = window_vibrancy::clear_blur(&h);
            let _ = window_vibrancy::clear_acrylic(&h);
            let _ = window_vibrancy::clear_mica(&h);
        };
        clear_all();
        if blocker(build).is_some() { return false; }
        if kind == Kind::None { return true; }

        // Acrylic / Mica / MicaAlt 原本分别走 apply_acrylic / apply_mica /
        // apply_tabbed，这些都会让 DWM 每帧对窗口**背后**的合成结果做采样
        // 模糊。拖动窗口时采样区域持续变化，实测明显掉帧、跟随延迟；而
        // apply_blur（ACCENT_ENABLE_BLURBEHIND）不采样，用户实测「高斯模糊」
        // 与「无」都流畅。因此这三种材质统一降级到同一条轻量路径，深浅
        // 差异仍由 acrylic_tint 通过 GradientColor 区分。
        if matches!(kind, Kind::Acrylic | Kind::Mica | Kind::MicaAlt) {
            return window_vibrancy::apply_blur(&h, Some(acrylic_tint(kind, dark))).is_ok();
        }
        window_vibrancy::apply_blur(&h, None).is_ok()
    }
    #[cfg(not(windows))]
    { let _ = (kind, build, dark); false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_maps_to_the_matching_system_backdrop() {
        use crate::backdrop::Material as M;
        assert_eq!(Kind::from_material(M::None), Kind::None);
        assert_eq!(Kind::from_material(M::Acrylic), Kind::Acrylic);
        assert_eq!(Kind::from_material(M::Mica), Kind::Mica);
        assert_eq!(Kind::from_material(M::MicaAlt), Kind::MicaAlt);
        assert_eq!(Kind::from_material(M::Blur), Kind::Blur);
    }

    #[test]
    fn zero_hwnd_is_rejected_without_calling_win32() {
        assert!(!apply(0, Kind::Acrylic, 19044, true));
    }

    #[test]
    fn old_windows_is_rejected_before_any_api_call() {
        assert_eq!(blocker(10240), Some("需要 Win10 1809+"));
        assert_eq!(blocker(7600), Some("需要 Win10 1809+"));
    }

    #[test]
    fn win10_tints_are_translucent_and_distinct() {
        let a = acrylic_tint(Kind::Acrylic, true);
        let m = acrylic_tint(Kind::Mica, true);
        let alt = acrylic_tint(Kind::MicaAlt, true);
        assert!(a.3 < 150 && m.3 > a.3 && alt.3 > m.3);
        assert_eq!(a.3, acrylic_tint(Kind::Acrylic, false).3);
        assert_ne!(a.0, acrylic_tint(Kind::Acrylic, false).0);
        // 高斯模糊走 apply_blur，不使用亚克力 tint。
        let g = acrylic_tint(Kind::Blur, true);
        assert_eq!(g, acrylic_tint(Kind::Blur, false));
        assert_ne!(g, a);
    }
}
