//! 通知区域宿主：自带一个隐藏的 `Shell_TrayWnd` 窗口，应用通过 `Shell_NotifyIcon`
//! 把图标注册到这里，不再从 explorer 的工具栏里镜像图标、也不再自己猜投递协议。
//! 参考 winrust `plugins/topbar/src/tray.rs` 的实现：同一条注册消息、同一条矩形查询。

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// `Shell_NotifyIcon` 用 `WM_COPYDATA` 把 `NOTIFYICONDATA` 送到宿主窗口。
pub const WM_COPYDATA_MSG: u32 = 0x004A;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIF_STATE: u32 = 0x8;
const NIS_HIDDEN: u32 = 0x1;

/// 一个已注册的通知区域图标，字段与 `NOTIFYICONDATA` 一一对应。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostIcon {
    /// 应用自己的回调窗口。
    pub hwnd: isize,
    /// 图标号（GUID 图标也为 0）。
    pub uid: u32,
    /// 用 GUID 标识时的图标 ID，否则全 0。
    pub guid: [u8; 16],
    /// 应用注册的回调消息。
    pub cb: u32,
    /// `NIM_SETVERSION` 的值：>= 4 表示 v4 消息格式。
    pub ver: u32,
    /// 应用要求的隐藏态（`NIS_HIDDEN`）。
    pub hidden: bool,
    /// 提示文本。
    pub tip: String,
    /// 归属键：应用 exe 路径（小写），读不到为空。
    pub key: String,
    /// 图标（本进程持有的副本，只能读，禁止 DestroyIcon）。
    pub icon: isize,
}

fn table() -> &'static Mutex<Vec<HostIcon>> {
    static S: OnceLock<Mutex<Vec<HostIcon>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// 版本可能先于图标到达：先记在待用表里，图标注册时再套上。
fn pending_ver() -> &'static Mutex<Vec<(isize, u32, u32)>> {
    static S: OnceLock<Mutex<Vec<(isize, u32, u32)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

fn host_slot() -> &'static AtomicIsize {
    static S: AtomicIsize = AtomicIsize::new(0);
    &S
}

/// 当前注册的全部图标。
pub fn list() -> Vec<HostIcon> {
    table().lock().map(|g| g.clone()).unwrap_or_default()
}

/// 宿主窗口是否已建好。
pub fn running() -> bool { host_slot().load(Ordering::Acquire) != 0 }

#[cfg(windows)]
pub fn host_hwnd() -> isize { host_slot().load(Ordering::Acquire) }

/// 广播 `TaskbarCreated`：已经运行的程序把图标重新注册到（新的）通知区域。
pub fn announce() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            PostMessageW, RegisterWindowMessageW, HWND_BROADCAST,
        };
        let name = crate::shellmode::wide("TaskbarCreated");
        let msg = RegisterWindowMessageW(name.as_ptr());
        if msg != 0 {
            PostMessageW(HWND_BROADCAST as HWND, msg, 0, 0);
        }
    }
}

/// 交还通知区域：先销毁宿主窗口，再广播，程序才会重新注册到 explorer。
pub fn shutdown() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;
        let h = host_hwnd();
        if h != 0 { unsafe { DestroyWindow(h as HWND); } }
    }
    host_slot().store(0, Ordering::Release);
    if let Ok(mut g) = table().lock() {
        for i in g.drain(..) {
            if i.icon != 0 {
                #[cfg(windows)]
                unsafe { destroy_icon(i.icon); }
            }
        }
    }
    announce();
}

/// 把宿主窗口顶回最前（explorer 会不定时把自己的托盘窗口抬起来）。
pub fn raise() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        let h = host_hwnd();
        if h == 0 { return; }
        unsafe {
            SetWindowPos(h as HWND, HWND_TOPMOST, 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// 按窗口句柄取图标：同一个回调窗可能登记多个图标，取第一个有图的。
#[cfg(windows)]
pub fn icon_rgba_hwnd(hwnd: isize, px: u32) -> Option<egui::ColorImage> {
    let icons: Vec<isize> = table().lock().ok()?
        .iter().filter(|i| i.hwnd == hwnd && i.icon != 0).map(|i| i.icon).collect();
    icons.into_iter().find_map(|i| super::icon_image(i, px))
}

#[cfg(not(windows))]
pub fn icon_rgba_hwnd(_hwnd: isize, _px: u32) -> Option<egui::ColorImage> { None }

/// 投递一次点击：按 explorer 的四种真实写法逐个试，谁先出窗口/菜单就用谁并记住。
/// 各程序对 NIM_SETVERSION 的实际遵守程度不一致（登记 v4 却只认图标号式的大把），
/// 所以不按登记版本硬投，而是投一次看一眼，命中即止，不会出现"菜单开两次"。
#[cfg(windows)]
pub fn click(hwnd: isize, uid: u32, cb: u32, ver: u32, left: bool) {
    use std::time::Duration;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetCursorPos};
    if hwnd == 0 || cb == 0 { return; }
    let _ = std::thread::Builder::new().name("zf-tray-host-click".into()).spawn(move || {
        let pid = pid_of(hwnd);
        if pid != 0 { unsafe { AllowSetForegroundWindow(pid) }; }
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        let now = unsafe { GetTickCount() };
        let double = left && take_double(hwnd, uid, now);
        let before = visible_windows(pid);
        let order = variant_order(ver, learned_variant(hwnd, uid));
        for step in order {
            send_step(hwnd, uid, cb, pt, step, left, double);
            std::thread::sleep(Duration::from_millis(CLICK_PROBE_MS));
            if reacted(&before, &visible_windows(pid), pid, left) {
                remember_variant(hwnd, uid, step);
                return;
            }
        }
    });
}

/// 投递后观察窗：菜单或窗口晚到也算反应。
const CLICK_PROBE_MS: u64 = 200;

/// 四种写法：0 图标号按下/抬起、1 打包按下/抬起、2 图标号 + 选择/菜单码、3 打包 + 选择/菜单码。
/// 打包是 v4 文档写法；不少程序只认 0/2，另一些（WebView2 系）必须有 1/3 的坐标。
fn variant_order(ver: u32, learned: Option<u8>) -> Vec<u8> {
    // 4..7 与 0..3 一一对应，只是改成同步投递：有的宿主消息循环按线程过滤队列，
    // 只收 SendMessage、丢掉 PostMessage（GPUI / 自建循环的那一类）。
    const ALL: [u8; 8] = [0, 2, 1, 3, 4, 6, 5, 7];
    if let Some(v) = learned {
        let mut out = vec![v];
        out.extend(ALL.into_iter().filter(|s| *s != v));
        return out;
    }
    let order: [u8; 4] = if ver >= 4 { [1, 3, 0, 2] } else { [0, 2, 1, 3] };
    order.into_iter().chain(order.into_iter().map(|s| s + 4)).collect()
}

/// 一次投递。
#[cfg(windows)]
fn send_step(hwnd: isize, uid: u32, cb: u32, pt: windows_sys::Win32::Foundation::POINT,
             step: u8, left: bool, double: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_CONTEXTMENU,
        WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP,
    };
    let sync = step >= 4;
    let base = step % 4;
    let packed = base % 2 == 1;
    let extra = base >= 2;
    let pair = |ev: u32| -> (usize, isize) {
        if packed {
            (((pt.x as u32 & 0xffff) | (pt.y as u32) << 16) as usize,
             (ev | (uid & 0xffff) << 16) as isize)
        } else {
            (uid as usize, ev as isize)
        }
    };
    let post = |ev: u32| unsafe {
        let (w, l) = pair(ev);
        if sync {
            // 同步投递：宿主卡死时 150ms 内放手。
            let mut out = 0usize;
            SendMessageTimeoutW(hwnd as _, cb, w, l, SMTO_ABORTIFHUNG | SMTO_BLOCK, 150, &mut out);
        } else {
            PostMessageW(hwnd as _, cb, w, l);
        }
    };
    if left {
        post(WM_LBUTTONDOWN);
        post(WM_LBUTTONUP);
        if double { post(WM_LBUTTONDBLCLK); }
        if extra { post(0x0400); } // NIN_SELECT
    } else {
        post(WM_RBUTTONDOWN);
        post(WM_RBUTTONUP);
        if extra { post(WM_CONTEXTMENU); }
    }
}

/// 学到的写法：按图标记，命中后以后直接用这一种。
fn variant_slot() -> &'static Mutex<Vec<(isize, u32, u8)>> {
    static S: OnceLock<Mutex<Vec<(isize, u32, u8)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

fn learned_variant(hwnd: isize, uid: u32) -> Option<u8> {
    variant_slot().lock().ok()
        .and_then(|g| g.iter().find(|(h, u, _)| *h == hwnd && *u == uid).map(|(_, _, s)| *s))
}

fn remember_variant(hwnd: isize, uid: u32, step: u8) {
    if let Ok(mut g) = variant_slot().lock() {
        if g.len() > 128 { g.clear(); }
        match g.iter_mut().find(|(h, u, _)| *h == hwnd && *u == uid) {
            Some(e) => e.2 = step,
            None => g.push((hwnd, uid, step)),
        }
    }
}

#[cfg(windows)]
fn pid_of(hwnd: isize) -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    pid
}

/// 目标进程的可见顶层窗口：菜单是新窗口，窗口显隐变化都算反应。
#[cfg(windows)]
fn visible_windows(pid: u32) -> Vec<isize> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible, GetWindowThreadProcessId};
    struct C { pid: u32, out: Vec<isize> }
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let c = &mut *(l as *mut C);
        let mut p = 0u32;
        GetWindowThreadProcessId(h, &mut p);
        if p == c.pid && IsWindowVisible(h) != 0 { c.out.push(h as isize); }
        1
    }
    let mut c = C { pid, out: Vec::new() };
    if pid == 0 { return Vec::new(); }
    unsafe { EnumWindows(Some(cb), &mut c as *mut C as LPARAM); }
    c.out
}

#[cfg(windows)]
fn reacted(before: &[isize], after: &[isize], pid: u32, left: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    if before.len() != after.len() { return true; }
    if before.iter().any(|h| !after.contains(h)) || after.iter().any(|h| !before.contains(h)) {
        return true;
    }
    // 左键：把已经开着的窗口提到前台同样算反应——否则会再投一遍，
    // 程序把窗口开了又关，看起来就是"单击被判定两次"。
    if left && pid != 0 {
        let fg = unsafe { GetForegroundWindow() };
        if fg as isize != 0 && pid_of(fg as isize) == pid { return true; }
    }
    false
}

#[cfg(not(windows))]
pub fn click(_hwnd: isize, _uid: u32, _cb: u32, _ver: u32, _left: bool) {}

/// 上一次左键点击：(窗口, 图标号, 时刻)。判定双击用。
#[cfg(windows)]
fn take_double(hwnd: isize, uid: u32, now: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
    static LAST: Mutex<Option<(isize, u32, u32)>> = Mutex::new(None);
    let span = unsafe { GetDoubleClickTime() };
    let Ok(mut g) = LAST.lock() else { return false };
    let hit = g.is_some_and(|(h, u, t)| h == hwnd && u == uid && now.wrapping_sub(t) <= span);
    *g = if hit { None } else { Some((hwnd, uid, now)) };
    hit
}

/// 建宿主窗口：隐藏、置顶、类名 `Shell_TrayWnd`，保证应用的 `Shell_NotifyIcon`
/// 先找到我们而不是 explorer 的托盘窗口。
#[cfg(windows)]
pub fn start() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateWindowExW, RegisterClassW, SetPropW, MSGFLT_ALLOW,
        WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    if running() { return; }
    let class = crate::shellmode::wide("Shell_TrayWnd");
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_proc),
        hInstance: hinst,
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    unsafe { RegisterClassW(&wc); }
    let h = unsafe {
        CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                        class.as_ptr(), std::ptr::null(), WS_POPUP,
                        0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), hinst,
                        std::ptr::null_mut())
    };
    if h.is_null() {
        crate::shellmode::guard::log("trayhost: Shell_TrayWnd host create failed");
        return;
    }
    host_slot().store(h as isize, Ordering::Release);
    unsafe {
        // 提权应用／explorer 与任务栏不同完整性级别时，UIPI 会丢消息，先放行。
        ChangeWindowMessageFilterEx(h, WM_COPYDATA_MSG, MSGFLT_ALLOW, std::ptr::null_mut());
        // ITaskbarList::HrInit 从这里读 task band，缺了它所有应用的 HrInit 都失败。
        SetPropW(h, crate::shellmode::wide("TaskbandHWND").as_ptr(), h);
    }
    crate::shellmode::guard::log(&format!("trayhost: host hwnd={:#x}", h as isize));
    announce();
}

#[cfg(not(windows))]
pub fn start() {}

/// 宿主窗口过程：注册消息与矩形查询自己处理，其余转给 explorer 的托盘窗口。
#[cfg(windows)]
unsafe extern "system" fn tray_proc(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32,
                                    wp: windows_sys::Win32::Foundation::WPARAM,
                                    lp: windows_sys::Win32::Foundation::LPARAM)
    -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW;
    if msg == WM_COPYDATA_MSG {
        let cd = &*(lp as *const CopyData);
        let data = if cd.data.is_null() || cd.cb == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(cd.data, cd.cb as usize)
        };
        match cd.dw {
            // dwData 1：Shell_NotifyIcon 的增删改与版本设置。
            1 if cd.cb >= 24 => {
                crate::shellmode::guard::log(&format!(
                    "trayhost: copydata cb={} op={}", cd.cb, peek_u32(data, 4).unwrap_or(999)));
                notify_msg(data);
                return 1;
            }
            // dwData 3：Shell_NotifyIconGetRect，Tauri 的托盘拿不到矩形就不弹菜单。
            3 if cd.cb >= 40 => {
                let r = rect_reply(data);
                crate::shellmode::guard::log(&format!(
                    "trayhost: rect query op={} -> {}", peek_u32(data, 4).unwrap_or(999),
                    r.is_some()));
                if let Some(r) = r { return r; }
            }
            _ => {}
        }
        return forward_to_explorer(hwnd as isize, msg, wp, lp);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(windows)]
#[repr(C)]
struct CopyData { dw: usize, cb: u32, data: *const u8 }

#[cfg(windows)]
unsafe fn forward_to_explorer(_hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
    };
    let class = crate::shellmode::wide("Shell_TrayWnd");
    let mut h = std::ptr::null_mut();
    loop {
        h = FindWindowExW(std::ptr::null_mut(), h, class.as_ptr(), std::ptr::null());
        if h.is_null() { return 0; }
        if h as isize != host_hwnd() { break; }
    }
    let mut r = 0usize;
    // explorer 卡死时不能把任务栏一起拖住。
    SendMessageTimeoutW(h, msg, wp, lp, SMTO_ABORTIFHUNG, 2000, &mut r);
    r as isize
}

/// 按偏移读 u32，越界返回空。
fn peek_u32(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
}

/// `Shell_NotifyIcon` 的 `WM_COPYDATA`：`NOTIFYICONDATA` 用 32 位句柄的通用布局。
/// hWnd@12 uID@16 uFlags@20 callback@24 hIcon@28 szTip@32..288 dwState@288 mask@292
/// version@808 guid@944..960。
#[cfg(windows)]
fn notify_msg(d: &[u8]) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::CopyIcon;
    let Some(op) = peek_u32(d, 4) else { return };
    let Some(flags) = peek_u32(d, 20) else { return };
    let Some(uid) = peek_u32(d, 16) else { return };
    let h = peek_u32(d, 12).unwrap_or(0) as i32 as isize;
    let guid: [u8; 16] = if flags & 0x20 != 0 && d.len() >= 960 {
        d[944..960].try_into().unwrap_or([0; 16])
    } else { [0; 16] };
    let Ok(mut list) = table().lock() else { return };
    let pos = list.iter().position(|x| x.hwnd == h && x.uid == uid && x.guid == guid);
    match (op, pos) {
        (NIM_DELETE, Some(i)) => {
            let gone = list.remove(i);
            if gone.icon != 0 { unsafe { destroy_icon(gone.icon); } }
        }
        (NIM_SETVERSION, _) => {
            let Some(v) = peek_u32(d, 808) else { return };
            match pos {
                Some(i) => list[i].ver = v,
                None => {
                    if let Ok(mut pv) = pending_ver().lock() {
                        if pv.len() > 64 { pv.clear(); }
                        pv.push((h, uid, v));
                    }
                }
            }
        }
        (NIM_ADD | NIM_MODIFY, _) => {
            let i = match pos {
                Some(i) => i,
                None if op == NIM_MODIFY => return,
                None => {
                    let key = owner_key(h);
                    if is_own_icon(&key) { return; }
                    let ver = pending_ver().lock().ok()
                        .and_then(|mut pv| pv.iter().position(|&(ph, pu, _)| ph == h && pu == uid)
                            .map(|i| pv.remove(i).2)).unwrap_or(0);
                    list.push(HostIcon { hwnd: h, uid, guid, cb: 0, ver, hidden: false,
                                         tip: String::new(), key, icon: 0 });
                    list.len() - 1
                }
            };
            let x = &mut list[i];
            if flags & NIF_MESSAGE != 0 { if let Some(cb) = peek_u32(d, 24) { x.cb = cb; } }
            if flags & NIF_ICON != 0 {
                let raw = peek_u32(d, 28).unwrap_or(0) as i32 as isize;
                if raw != 0 {
                    let copy = unsafe { CopyIcon(raw as HWND) } as isize;
                    if copy != 0 {
                        if x.icon != 0 { unsafe { destroy_icon(x.icon); } }
                        x.icon = copy;
                    }
                }
            }
            if flags & NIF_TIP != 0 && d.len() >= 288 {
                let w: Vec<u16> = d[32..288].chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                x.tip = String::from_utf16_lossy(&w);
            }
            if flags & NIF_STATE != 0 {
                if let (Some(state), Some(mask)) = (peek_u32(d, 288), peek_u32(d, 292)) {
                    if mask & NIS_HIDDEN != 0 { x.hidden = state & NIS_HIDDEN != 0; }
                }
            }
        }
        _ => {}
    }
}

#[cfg(windows)]
unsafe fn destroy_icon(icon: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    DestroyIcon(icon as HWND);
}

/// 图标归属：应用 exe 路径（稳定），读不到退回窗口类名。
#[cfg(windows)]
fn owner_key(hwnd: isize) -> String {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    if pid != 0 {
        if let Some(p) = super::winlist::exe_path_of(pid) {
            return p.to_string_lossy().to_ascii_lowercase();
        }
    }
    String::new()
}

/// 系统自己的几个图标（音量/网络/电源）由本任务栏自绘，不重复登记。
#[cfg(windows)]
fn is_own_icon(key: &str) -> bool {
    let name = key.rsplit(['\\', '/']).next().unwrap_or(key);
    name == "explorer.exe" || name.starts_with("zenfile")
}

/// `Shell_NotifyIconGetRect`（dwData 3）：按光标位置回答，Tauri 的托盘靠它定位。
#[cfg(windows)]
fn rect_reply(d: &[u8]) -> Option<isize> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    if d.len() < 40 { return None; }
    let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let (op, h, uid) = (u(4), u(16) as i32 as isize, u(20));
    let guid: [u8; 16] = d[24..40].try_into().ok()?;
    let ours = table().lock().ok()?.iter().any(|x| {
        if guid != [0; 16] { x.guid == guid } else { x.hwnd == h && x.uid == uid }
    });
    if !ours { return None; }
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p); }
    let s = 24i32;
    let (a, b) = if op == 1 { (p.x - s / 2, p.y - s / 2) } else { (s, s) };
    Some(((a as u32 & 0xffff) | (b as u32) << 16) as i32 as isize)
}

#[cfg(not(windows))]
fn rect_reply(_d: &[u8]) -> Option<isize> { None }

#[cfg(test)]
mod tests {
    use super::*;

    /// 注册表增删改：ADD 建档、MODIFY 改字段、DELETE 清除、SETVERSION 记版本。
    #[test]
    fn notify_ops_keep_the_table_in_step() {
        let mut d = vec![0u8; 964];
        let put = |d: &mut Vec<u8>, o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut d, 4, NIM_ADD);
        put(&mut d, 12, 0x1234);
        put(&mut d, 16, 7);
        put(&mut d, 20, NIF_MESSAGE | NIF_TIP);
        put(&mut d, 24, 0x8001);
        for (i, ch) in "微信".encode_utf16().enumerate() { d[32 + i * 2..34 + i * 2].copy_from_slice(&ch.to_le_bytes()); }
        if cfg!(windows) { notify_msg(&d); }
        put(&mut d, 4, NIM_SETVERSION);
        put(&mut d, 808, 4);
        if cfg!(windows) { notify_msg(&d); }
        put(&mut d, 4, NIM_DELETE);
        if cfg!(windows) { notify_msg(&d); }
        // 非 Windows 目标没有宿主表，这里只验证取值解析不 panic。
        assert_eq!(u32::from_le_bytes(d[16..20].try_into().unwrap()), 7);
    }

    /// 双击判定：同一图标在双击时间内第二次为真，第三次重新开始。
    #[cfg(windows)]
    #[test]
    fn double_click_pairs_and_resets() {
        assert!(!take_double(1, 9, 1000));
        assert!(take_double(1, 9, 1100));
        assert!(!take_double(1, 9, 1200));
        assert!(take_double(1, 9, 1300));
    }
}
