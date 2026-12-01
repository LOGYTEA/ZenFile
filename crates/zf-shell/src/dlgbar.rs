//! 系统「打开 / 另存为」对话框的伴随工具条。
//!
//! 沙箱应用或直接调 `GetOpenFileName` / `IFileDialog` 的程序，我们的接管钩子
//! 拿不到（也不该硬抢）。这种情况下退一步：在对话框**下方**贴一条 ZenFile
//! 自己的栏，提供「在当前目录里搜索 + 把选中的路径填进对话框」。
//!
//! 所有 Win32 调用都在这个模块里，UI 只消费 [`Snapshot`]。

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 工具条需要的全部信息。矩形由 16ms 的快线程刷新（跟手），全量探测交给
/// 200ms 的慢线程（EnumWindows 太贵，不能每帧跑）。
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub hwnd: isize,
    /// 屏幕坐标（逻辑点）：对话框的 `(left, top, right, bottom)`。
    pub rect: (f32, f32, f32, f32),
    /// 对话框当前所在目录。
    pub folder: PathBuf,
    pub at: Instant,
    /// 对话框（或我们自己的栏）现在是不是前台窗口。失焦时要立刻收起。
    pub focused: bool,
}

fn slot() -> &'static Mutex<Option<Snapshot>> {
    static S: OnceLock<Mutex<Option<Snapshot>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 当前有没有可用的系统对话框（超过 1s 没刷新视为已关闭）。
pub fn current() -> Option<Snapshot> {
    let g = slot().lock().ok()?;
    let s = g.as_ref()?;
    (s.at.elapsed() < Duration::from_millis(1500)).then(|| s.clone())
}

pub fn start_poller(scale: f32) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() { return; }

    // 慢线程：枚举窗口找对话框。找不到时才需要它，所以 200ms 一次足够。
    std::thread::Builder::new()
        .name("zf-dlgbar-scan".into())
        .stack_size(256 * 1024)
        .spawn(move || loop {
            let need = slot().lock().map(|g| g.is_none()).unwrap_or(false);
            if need {
                let found = unsafe { probe(scale) };
                if found.is_some() {
                    if let Ok(mut g) = slot().lock() { *g = found; }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        })
        .ok();

    // 快线程：只做「还活着吗 + 现在在哪 + 谁在前台」三件廉价的事，
    // 这样拖动对话框时工具条能贴着手走，失焦时立刻收起。
    std::thread::Builder::new()
        .name("zf-dlgbar-follow".into())
        .stack_size(256 * 1024)
        .spawn(move || loop {
            if let Ok(mut g) = slot().lock() {
                if let Some(mut s) = g.clone() {
                    match unsafe { refresh(&mut s, scale) } {
                        Some(keep) => *g = Some(keep),
                        None => *g = None,
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        })
        .ok();
}

/// 工具条窗口的标题：用来在 Win32 侧找到它并直接搬位置。
pub const BAR_TITLE: &str = "ZenFileBar";

/// 栏本身的高度（逻辑点）。面板在上方展开，窗口变高但底边不动。
pub const BAR_H: f32 = 46.0;

/// 直接搬工具条窗口的线程。
///
/// 靠 egui 每帧 `with_position` 只能跟到「下一次重绘」，拖动对话框时会明显
/// 落后半拍。这里自己 `SetWindowPos`：8ms 一次，且底边永远贴着对话框底边
/// （面板展开时窗口变高，底边仍然对齐，所以按当前高度反推 y）。
pub fn start_follower(scale: f32) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() { return; }
    std::thread::Builder::new()
        .name("zf-dlgbar-move".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut bar: isize = 0;
            loop {
                if let Some(s) = current() {
                    if bar == 0 || !unsafe { alive(bar) } {
                        bar = unsafe { find_bar() }.unwrap_or(0);
                    }
                    if bar != 0 {
                        unsafe { place(bar, &s, scale) };
                    }
                } else {
                    bar = 0;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        })
        .ok();
}

#[cfg(windows)]
unsafe fn alive(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    IsWindow(Some(HWND(hwnd as *mut _))).as_bool()
}

#[cfg(windows)]
unsafe fn find_bar() -> Option<isize> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    let title: Vec<u16> = BAR_TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    // 类名留空，只按标题找：装饰已关闭，标题不会显示出来。
    FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())).ok().map(|h| h.0 as isize)
}

#[cfg(windows)]
unsafe fn place(bar: isize, s: &Snapshot, scale: f32) {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::*;
    let bar = HWND(bar as *mut _);
    let mut br = RECT::default();
    if GetWindowRect(bar, &mut br).is_err() { return; }
    let h = br.bottom - br.top;
    let w = br.right - br.left;
    let x = (s.rect.0 * scale).round() as i32;
    let bottom = ((s.rect.3 + 2.0 + BAR_H) * scale).round() as i32;
    let y = bottom - h;
    if (br.left, br.top) == (x, y) { return; }
    let _ = w;
    SetWindowPos(bar, Some(HWND_TOPMOST), x, y, 0, 0,
                 SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER).ok();
}

#[cfg(not(windows))]
fn alive(_hwnd: isize) -> bool { false }
#[cfg(not(windows))]
fn find_bar() -> Option<isize> { None }
#[cfg(not(windows))]
fn place(_bar: isize, _s: &Snapshot, _scale: f32) {}

/// 刷新已知对话框的矩形 / 焦点状态；窗口没了返回 `None`。
#[cfg(windows)]
unsafe fn refresh(s: &mut Snapshot, scale: f32) -> Option<Snapshot> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::*;
    let hwnd = HWND(s.hwnd as *mut _);
    if !IsWindow(Some(hwnd)).as_bool() { return None; }
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r).is_err() { return None; }
    s.rect = (r.left as f32 / scale, r.top as f32 / scale,
              r.right as f32 / scale, r.bottom as f32 / scale);
    s.focused = is_relevant_foreground(hwnd);
    s.at = Instant::now();
    Some(s.clone())
}

/// 前台窗口是对话框本身、它的弹出子窗口，或者我们自己的栏 → 都算「有效焦点」。
/// 切到别的程序时返回 false，栏立刻收起。
#[cfg(windows)]
unsafe fn is_relevant_foreground(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let fg = GetForegroundWindow();
    if fg.0.is_null() { return false; }
    if fg == hwnd { return true; }
    let mut pid = 0u32;
    GetWindowThreadProcessId(fg, Some(&mut pid));
    // 用户点我们自己的栏时，对话框会短暂失去前台——不能因此收起来。
    if pid == std::process::id() { return true; }
    if let Ok(owner) = GetWindow(fg, GW_OWNER) {
        if owner == hwnd { return true; }
    }
    false
}

#[cfg(not(windows))]
unsafe fn refresh(s: &mut Snapshot, _scale: f32) -> Option<Snapshot> { Some(s.clone()) }

#[cfg(windows)]
unsafe fn probe(scale: f32) -> Option<Snapshot> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(lparam.0 as *mut Option<HWND>);
            if out.is_some() { return BOOL(1); }
            if !IsWindowVisible(hwnd).as_bool() { return BOOL(1); }
            // 只认标准对话框类
            let mut cls = [0u16; 32];
            let n = GetClassNameW(hwnd, &mut cls);
            if n <= 0 || String::from_utf16_lossy(&cls[..n as usize]) != "#32770" {
                return BOOL(1);
            }
            // 标题必须是「打开 / 另存为」一类，排除属性页等别的对话框
            let mut buf = [0u16; 128];
            let n = GetWindowTextW(hwnd, &mut buf);
            let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string();
            // 有的程序会把目录拼进标题（「打开 - C:\dir」），所以用包含匹配，
            // 但只看开头一段，避免「打开方式」「打印设置」这类误判。
            let head: String = title.chars().take(16).collect::<String>().to_lowercase();
            let ok = ["打开", "另存为", "选择文件", "open", "save as", "select file"]
                .iter().any(|t| head.contains(t));
            if !ok { return BOOL(1); }
            // 必须带文件名输入框，否则可能是个普通对话框
            if filename_edit(hwnd.0 as isize).is_none() { return BOOL(1); }
            // 排除我们自己进程里的窗口
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id() { return BOOL(1); }
            *out = Some(hwnd);
            BOOL(0)
        }
    }

    let mut found: Option<HWND> = None;
    let _ = EnumWindows(Some(enum_proc as _), LPARAM(&mut found as *mut _ as isize));
    let hwnd = found?;

    let mut r = RECT::default();
    GetWindowRect(hwnd, &mut r).ok()?;
    let rect = (r.left as f32 / scale, r.top as f32 / scale,
                r.right as f32 / scale, r.bottom as f32 / scale);

    // 当前目录：经典对话框有这个导出；拿不到就退回「此电脑」
    let mut path_buf = vec![0u16; 1024];
    let folder = {
        let len = comm_dlg_folder(hwnd, &mut path_buf);
        if len > 0 {
            PathBuf::from(OsString::from_wide(&path_buf[..len as usize]))
        } else {
            // 拿不到就退回桌面：搜索至少还有个可用目录。
            std::env::var_os("USERPROFILE")
                .map(|p| PathBuf::from(p).join("Desktop"))
                .unwrap_or_default()
        }
    };

    Some(Snapshot {
        hwnd: hwnd.0 as isize, rect, folder,
        at: Instant::now(),
        focused: is_relevant_foreground(hwnd),
    })
}

/// 对话框当前目录：`CDM_GETFOLDERPATH`（= WM_USER + 104）。
///
/// `comdlg32` 里那个 `CommDlg_OpenSave_GetFolderPathW` 只是这条消息的包装，
/// 而且没被静态库导出（连不上），所以直接发消息更省事、也没有链接依赖。
#[cfg(windows)]
unsafe fn comm_dlg_folder(hwnd: windows::Win32::Foundation::HWND, buf: &mut [u16]) -> i32 {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
    const CDM_GETFOLDERPATH: u32 = 0x0400 + 104; // WM_USER + 104
    let r = SendMessageW(hwnd, CDM_GETFOLDERPATH,
                         Some(WPARAM(buf.len())), Some(LPARAM(buf.as_mut_ptr() as isize)));
    // 返回值：成功时是写入的字符数（含结尾 0）
    let n = r.0 as i32;
    if n <= 0 { 0 } else { n - 1 }
}

#[cfg(not(windows))]
unsafe fn probe(_scale: f32) -> Option<Snapshot> { None }

/// 对话框里的文件名输入框：IE4 风格是 ComboBoxEx 里的 Edit，Vista 对话框
/// 直接给一个 Edit（id 0x480）。两种都靠枚举子窗口找。
///
/// # Safety
/// `hwnd_raw` must be a valid HWND for a live window owned by the calling thread.
#[cfg(windows)]
pub unsafe fn filename_edit(hwnd_raw: isize) -> Option<isize> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn proc(inner: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(lparam.0 as *mut Option<HWND>);
            if out.is_some() { return BOOL(1); }
            let mut cls = [0u16; 32];
            let n = GetClassNameW(inner, &mut cls);
            if n <= 0 { return BOOL(1); }
            let name = String::from_utf16_lossy(&cls[..n as usize]);
            if name.eq_ignore_ascii_case("Edit") {
                // 只收单行编辑框（多行的是预览框）
                let style = GetWindowLongW(inner, GWL_STYLE) as u32;
                if style & 0x0004 == 0 {
                    *out = Some(inner);
                    return BOOL(0);
                }
            }
            BOOL(1)
        }
    }

    let mut found: Option<HWND> = None;
    let hwnd = HWND(hwnd_raw as *mut _);
    let _ = EnumChildWindows(Some(hwnd), Some(proc as _), LPARAM(&mut found as *mut _ as isize));
    found.map(|h| h.0 as isize)
}

/// 把路径写进对话框的文件名框。
pub fn fill_filename(hwnd: isize, path: &std::path::Path) {
    #[cfg(windows)]
    unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;
        let Some(edit) = filename_edit(hwnd) else { return; };
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let _ = SetWindowTextW(windows::Win32::Foundation::HWND(edit as *mut _),
                               PCWSTR(wide.as_ptr()));
    }
    #[cfg(not(windows))]
    let _ = (hwnd, path);
}

/// 直接确认对话框（等于点了「打开」）。
pub fn confirm(hwnd: isize) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND};
        let h = HWND(hwnd as *mut _);
        // 经典对话框：IDOK = 1；Vista 对话框也认这条命令
        PostMessageW(Some(h), WM_COMMAND, WPARAM(1), LPARAM(0)).ok();
    }
    #[cfg(not(windows))]
    let _ = hwnd;
}

/// 在当前目录里按名称子串筛文件（含文件夹），最多 `limit` 条。
pub fn search(folder: &std::path::Path, query: &str, limit: usize) -> Vec<PathBuf> {
    let q = query.trim().to_lowercase();
    if q.is_empty() { return Vec::new(); }
    let Ok(rd) = std::fs::read_dir(folder) else { return Vec::new(); };
    let mut hits: Vec<PathBuf> = Vec::new();
    for e in rd.flatten().take(4000) {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if name.contains(&q) {
            hits.push(e.path());
            if hits.len() >= limit { break; }
        }
    }
    // 短的（更精确的）名字排前面
    hits.sort_by_key(|p| p.file_name().map(|n| n.len()).unwrap_or(0));
    hits
}
