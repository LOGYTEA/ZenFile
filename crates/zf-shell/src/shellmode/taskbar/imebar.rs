//! 键盘布局表：系统真实布局、本地化名字与读不到名字时的可读兜底。
//!
//! 语言栏的绘制与下拉归属判定都在 `trayfly`；本模块负责布局表与中英状态判定。

use std::sync::OnceLock;

use super::trayfly;

/// 一个已装键盘布局：`GetKeyboardLayoutList` 的真实表项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub hkl: isize,
    pub langid: u16,
    /// 本地化语言名，例如「中文(简体)」；读不到时为空。
    pub locale: String,
    /// 输入法 / 布局描述，例如「微软拼音」；普通键盘布局常为空。
    pub ime: String,
}

impl Layout {
    /// 下拉行文字：语言名 + 输入法描述，任何一个读不到都不会留下空白行。
    pub fn label(&self) -> String {
        let locale = if self.locale.trim().is_empty() {
            fallback_locale(self.langid)
        } else {
            self.locale.trim().to_owned()
        };
        let ime = self.ime.trim();
        if ime.is_empty() || locale.contains(ime) || ime.eq_ignore_ascii_case(&locale) {
            locale
        } else {
            format!("{locale} {ime}")
        }
    }
}

/// 读不到 locale 名时的可读兜底：按主语言给中文名，未知语言落到语言 ID。
pub fn fallback_locale(langid: u16) -> String {
    match langid & 0xff {
        0x01 => "阿拉伯语",
        0x02 => "保加利亚语",
        0x04 => "中文",
        0x05 => "捷克语",
        0x06 => "丹麦语",
        0x07 => "德语",
        0x08 => "希腊语",
        0x09 => "英语",
        0x0a => "西班牙语",
        0x0b => "芬兰语",
        0x0c => "法语",
        0x0d => "希伯来语",
        0x0e => "匈牙利语",
        0x0f => "冰岛语",
        0x10 => "意大利语",
        0x11 => "日语",
        0x12 => "韩语",
        0x13 => "荷兰语",
        0x14 => "挪威语",
        0x15 => "波兰语",
        0x16 => "葡萄牙语",
        0x19 => "俄语",
        0x1d => "瑞典语",
        0x1f => "土耳其语",
        0x22 => "乌克兰语",
        _ => return format!("键盘 {langid:04X}"),
    }
    .to_owned()
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLocaleInfoW(locale: u32, kind: u32, buf: *mut u16, len: i32) -> i32;
}

/// LOCALE_SLOCALIZEDDISPLAYNAME：本地化的语言名，例如「中文(简体)」。
#[cfg(windows)]
const LOCALE_SLOCALIZEDDISPLAYNAME: u32 = 0x0000_0002;

#[cfg(windows)]
fn locale_name(langid: u16) -> String {
    let mut buf = [0u16; 128];
    // LCID 的低字就是语言 ID（排序 ID 为 SORT_DEFAULT = 0）。
    let n = unsafe {
        GetLocaleInfoW(langid as u32, LOCALE_SLOCALIZEDDISPLAYNAME, buf.as_mut_ptr(),
                       buf.len() as i32)
    };
    if n <= 1 || n as usize > buf.len() { return String::new(); }
    String::from_utf16_lossy(&buf[..n as usize - 1]).trim().to_owned()
}

#[cfg(windows)]
type ImmDescriptionFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, u32) -> u32;

/// `ImmGetDescriptionW` 从 imm32 动态取：Cargo 的 feature 清单里没有 IME 绑定，
/// 运行期解析既不动依赖清单，也不给不装输入法的机器加加载负担。
#[cfg(windows)]
fn imm_description_fn() -> Option<ImmDescriptionFn> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static F: OnceLock<Option<ImmDescriptionFn>> = OnceLock::new();
    *F.get_or_init(|| unsafe {
        let name = crate::shellmode::wide("imm32.dll");
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() { return None; }
        let addr = GetProcAddress(lib, c"ImmGetDescriptionW".as_ptr().cast::<u8>())? as usize;
        (addr != 0).then(|| std::mem::transmute::<usize, ImmDescriptionFn>(addr))
    })
}

#[cfg(windows)]
fn ime_description(hkl: isize) -> String {
    let name = imm_description(hkl);
    if !name.is_empty() { return name; }
    tip_description((hkl as usize & 0xffff) as u16)
}

/// `ImmGetDescriptionW` 只认 IMM32 输入法；TSF 输入法（微信输入法等）在这里恒为空。
#[cfg(windows)]
fn imm_description(hkl: isize) -> String {
    let Some(f) = imm_description_fn() else { return String::new() };
    let mut buf = [0u16; 128];
    let n = unsafe { f(hkl as *mut core::ffi::c_void, buf.as_mut_ptr(), buf.len() as u32) };
    let n = n as usize;
    if n == 0 || n > buf.len() { return String::new(); }
    String::from_utf16_lossy(&buf[..n]).trim().to_owned()
}

/// 语言 → 默认键盘 TIP 描述的缓存：布局表刷新频繁，COM 每语言只走一次。
#[cfg(windows)]
fn tip_description(langid: u16) -> String {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<u16, String>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache.lock().ok().and_then(|g| g.get(&langid).cloned()) { return hit; }
    let name = tip_profile_name(langid);
    if let Ok(mut g) = cache.lock() { g.insert(langid, name.clone()); }
    name
}

/// 该语言的默认键盘输入法名：全局注册的 TSF 对象，无需焦点即可取描述。
/// 同一语言装了多个 TSF 输入法时这里只给默认那个，任务栏按 HKL 也分不出来。
#[cfg(windows)]
fn tip_profile_name(langid: u16) -> String {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::TextServices::{
        CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfiles,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let uninit = hr.is_ok();
        let name = (|| -> windows::core::Result<String> {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            let (mut clsid, mut guid) = (windows::core::GUID::zeroed(), windows::core::GUID::zeroed());
            profiles.GetDefaultLanguageProfile(langid, &GUID_TFCAT_TIP_KEYBOARD, &mut clsid, &mut guid)?;
            Ok(profiles.GetLanguageProfileDescription(&clsid, langid, &guid)?.to_string()
                .trim().to_owned())
        })().unwrap_or_default();
        if uninit { CoUninitialize(); }
        name
    }
}

/// 中文 TIP 的语言：简中、繁中、港、新四地，任一存在就说明装了中文输入法。
pub const CJK_TIP_LANGIDS: [u16; 4] = [0x0804, 0x0404, 0x0C04, 0x1004];

/// 已装中文 TIP 的描述：外层 None 是还没探测，内层 None 是确实没有。
static CJK_TIP: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);

/// 探测结论的廉价副本：0 未探测，1 有中文输入法，2 没有。
static CJK_TIP_FLAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 一个 profile 的本地化描述；读不到返回空串。
#[cfg(windows)]
unsafe fn profile_description(
    profiles: &windows::Win32::UI::TextServices::ITfInputProcessorProfiles,
    clsid: &windows::core::GUID, langid: u16, guid: &windows::core::GUID,
) -> String {
    profiles.GetLanguageProfileDescription(clsid, langid, guid)
        .map(|b| b.to_string()).unwrap_or_default().trim().to_owned()
}

/// 该语言的默认键盘输入法名：系统默认的那个才是用户正在用的名字。
#[cfg(windows)]
unsafe fn default_cjk_tip(
    profiles: &windows::Win32::UI::TextServices::ITfInputProcessorProfiles, langid: u16,
) -> Option<String> {
    use windows::Win32::UI::TextServices::GUID_TFCAT_TIP_KEYBOARD;
    let (mut clsid, mut guid) = (windows::core::GUID::zeroed(), windows::core::GUID::zeroed());
    profiles.GetDefaultLanguageProfile(langid, &GUID_TFCAT_TIP_KEYBOARD, &mut clsid, &mut guid)
        .ok()?;
    let name = profile_description(profiles, &clsid, langid, &guid);
    (!name.is_empty()).then_some(name)
}

/// 枚举某个语言 id 下的 profile，取第一个非空的键盘 TIP 描述；0 表示所有语言。
#[cfg(windows)]
unsafe fn first_cjk_tip(profiles: &windows::Win32::UI::TextServices::ITfInputProcessorProfiles,
                        langid: u16) -> Option<String> {
    use windows::Win32::UI::TextServices::{
        GUID_TFCAT_TIP_KEYBOARD, TF_LANGUAGEPROFILE,
    };
    let walk = profiles.EnumLanguageProfiles(langid).ok()?;
    loop {
        let mut slot = [TF_LANGUAGEPROFILE::default()];
        let mut got = 0u32;
        if walk.Next(&mut slot, &mut got).is_err() || got == 0 { return None; }
        let profile = &slot[0];
        if !CJK_TIP_LANGIDS.contains(&profile.langid)
            || profile.catid != GUID_TFCAT_TIP_KEYBOARD { continue; }
        let name = profile_description(profiles, &profile.clsid, profile.langid,
                                      &profile.guidProfile);
        if !name.is_empty() { return Some(name); }
    }
}

/// 枚举已装输入法 profile 找中文键盘 TIP：进程内 COM，不跨进程，无需超时。
/// `Err` 是 COM 失败，与「确实没有中文输入法」的 `Ok(None)` 必须分开。
#[cfg(windows)]
fn cjk_tip_probe() -> Result<Option<String>, i32> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::TextServices::{
        CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfiles,
    };
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let uninit = hr.is_ok();
        let probed = (|| -> windows::core::Result<Option<String>> {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            // 默认键盘输入法名优先；读不到再扫全部 profile，langid 0 是新系统的「全部语言」。
            Ok(CJK_TIP_LANGIDS.iter().find_map(|l| default_cjk_tip(&profiles, *l))
                .or_else(|| first_cjk_tip(&profiles, 0))
                .or_else(|| CJK_TIP_LANGIDS.iter().find_map(|l| first_cjk_tip(&profiles, *l))))
        })();
        if uninit { CoUninitialize(); }
        probed.map_err(|e| e.code().0)
    }
}

#[cfg(not(windows))]
fn cjk_tip_probe() -> Result<Option<String>, i32> { Ok(None) }

/// 探测一次并缓存：COM 失败不写缓存，下一轮重试。
/// 语言槽右键：按系统布局表切到下一个。
/// 先投给前台焦点窗口；应用没理就投它的顶层窗口；还不理且 explorer 在跑，
/// 就合成一次 Win+空格交给系统切换器（与 winrust 的 next_lang 同一套回退）。
#[cfg(windows)]
pub fn cycle_layout() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayout, GetKeyboardLayoutList,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW,
        GUITHREADINFO, WM_INPUTLANGCHANGEREQUEST,
    };
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() { return; }
        let tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        if tid == 0 { return; }
        let cur = GetKeyboardLayout(tid);
        let mut list = [std::ptr::null_mut(); 32];
        let n = GetKeyboardLayoutList(list.len() as i32, list.as_mut_ptr());
        if n <= 0 { return; }
        let Some(next) = list[..n as usize].iter().copied().find(|h| *h != cur && !h.is_null())
        else { return };
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let focus = if GetGUIThreadInfo(tid, &mut info) != 0 && !info.hwndFocus.is_null() {
            info.hwndFocus
        } else { fg };
        PostMessageW(focus, WM_INPUTLANGCHANGEREQUEST, 0, next as isize);
        std::thread::sleep(std::time::Duration::from_millis(200));
        if GetKeyboardLayout(tid) != cur {
            crate::shellmode::guard::log("taskbar: lang cycle ok (focus)");
            return;
        }
        // 只在焦点子窗口上没生效：再投顶层窗口（有的程序只监听它）。
        PostMessageW(fg, WM_INPUTLANGCHANGEREQUEST, 0, next as isize);
        std::thread::sleep(std::time::Duration::from_millis(200));
        if GetKeyboardLayout(tid) != cur {
            crate::shellmode::guard::log("taskbar: lang cycle ok (top-level)");
            return;
        }
    }
}


#[cfg(not(windows))]
pub fn cycle_layout() {}

pub fn probe_cjk_tip() {
    use std::sync::atomic::Ordering::Relaxed;
    if CJK_TIP_FLAG.load(Relaxed) != 0 { return; }
    if CJK_TIP.lock().map(|g| g.is_some()).unwrap_or(true) { return; }
    let Ok(found) = cjk_tip_probe() else { return };
    CJK_TIP_FLAG.store(if found.is_some() { 1 } else { 2 }, Relaxed);
    if let Ok(mut g) = CJK_TIP.lock() { *g = Some(found); }
}

/// 中文环境：系统装了中文键盘输入法。微信输入法等 TSF 输入法挂在 en-US 布局下，
/// 只看 HKL 永远判成英语，所以必须查已装 profile。
pub fn has_cjk_tip() -> bool {
    CJK_TIP_FLAG.load(std::sync::atomic::Ordering::Relaxed) == 1
}

/// 已装中文输入法的名字（「微信输入法」「微软拼音」）；未探测或没有时为 None。
/// 只用于取名与取图标，不参与语言栏单双图标判定。
pub fn cjk_tip_name() -> Option<String> {
    if !has_cjk_tip() { return None; }
    CJK_TIP.lock().ok().and_then(|g| (*g).clone()).flatten()
}

/// imm32 的输入上下文入口：取上下文、读转换状态、释放、取 IME 窗口。
#[cfg(windows)]
#[derive(Clone, Copy)]
struct ImmCtxApi {
    context: unsafe extern "system" fn(*mut core::ffi::c_void) -> *mut core::ffi::c_void,
    status: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32, *mut u32) -> i32,
    release: unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void) -> i32,
    ime_wnd: unsafe extern "system" fn(*mut core::ffi::c_void) -> *mut core::ffi::c_void,
    is_ime: unsafe extern "system" fn(*mut core::ffi::c_void) -> i32,
}

/// `IME_CMODE_NATIVE`：置位是中文（原生）模式，清零是英文（字母）模式。
const IME_CMODE_NATIVE: u32 = 0x0001;

/// 跨进程查询转换模式的超时：宿主卡死时也不能拖住采样线程。
#[cfg(windows)]
const IME_QUERY_MS: u32 = 80;

/// `WM_IME_CONTROL` / `IMC_GETCONVERSIONMODE`：IMM32 兼容层在目标进程内应答。
#[cfg(windows)]
const WM_IME_CONTROL: u32 = 0x0283;
#[cfg(windows)]
const IMC_GETCONVERSIONMODE: usize = 0x0001;

/// 这些入口同样从 imm32 动态取：Cargo 的 feature 清单里没有 IME 绑定。
#[cfg(windows)]
fn imm_ctx_api() -> Option<ImmCtxApi> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static F: OnceLock<Option<ImmCtxApi>> = OnceLock::new();
    *F.get_or_init(|| unsafe {
        let name = crate::shellmode::wide("imm32.dll");
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() { return None; }
        let addr = |n: &std::ffi::CStr| -> Option<usize> {
            let p = GetProcAddress(lib, n.as_ptr().cast::<u8>())? as usize;
            (p != 0).then_some(p)
        };
        let get = addr(c"ImmGetContext")?;
        let status = addr(c"ImmGetConversionStatus")?;
        let release = addr(c"ImmReleaseContext")?;
        let ime_wnd = addr(c"ImmGetDefaultIMEWnd")?;
        let is_ime = addr(c"ImmIsIME")?;
        Some(ImmCtxApi {
            context: std::mem::transmute::<usize, _>(get),
            status: std::mem::transmute::<usize, _>(status),
            release: std::mem::transmute::<usize, _>(release),
            ime_wnd: std::mem::transmute::<usize, _>(ime_wnd),
            is_ime: std::mem::transmute::<usize, _>(is_ime),
        })
    })
}

/// 向目标窗口要转换模式：IMM32 兼容层在对方进程内应答，跨进程也有效。
/// 只有 `SendMessageTimeoutW` 返回非 0 才算有答案，超时与卡死都算读不到。
#[cfg(windows)]
fn query_conversion(hwnd: *mut core::ffi::c_void) -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };
    let mut out = 0usize;
    let ret = unsafe {
        SendMessageTimeoutW(hwnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0,
                            SMTO_ABORTIFHUNG | SMTO_BLOCK, IME_QUERY_MS, &mut out)
    };
    (ret != 0).then_some(out as u32)
}

/// `ImmIsIME`：前台输入线程的布局上到底有没有 IMM 输入法。
/// TSF 输入法（微信输入法等）没有 IMM 上下文，转换模式恒为 0，
/// 那是「没有输入法」而不是「英文模式」，不能当成英文上报。
#[cfg(windows)]
fn thread_has_ime(api: &ImmCtxApi, tid: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    unsafe { (api.is_ime)(GetKeyboardLayout(tid) as *mut core::ffi::c_void) != 0 }
}

/// 中英位取值：默认 IME 窗口的应答才是 IME 自己的状态，
/// 窗口自身应答只在前者读不到时兜底——WebView2 的宿主窗口对 WM_IME_CONTROL 只回 0。
#[cfg(windows)]
fn native_from(window: Option<u32>, ime_window: Option<u32>) -> Option<bool> {
    let conv = ime_window.or(window)?;
    Some(conv & IME_CMODE_NATIVE != 0)
}

/// 前台中英位：IMM32 兼容层在目标进程内应答，全部读法只走这一条链。
/// 只有前台输入线程的布局真有 IMM 输入法时转换模式才有意义；TSF 输入法没有 IMM 上下文，
/// 那种窗口读不到就是读不到，不许拿 0 当英文上报。
/// 查询一律打到真正收键盘的窗口与线程上，WebView2 宿主是它的渲染子窗口。
#[cfg(windows)]
fn imm_native_mode(hwnd: *mut core::ffi::c_void, tid: u32) -> Option<bool> {
    let api = imm_ctx_api()?;
    if hwnd.is_null() || tid == 0 { return None; }
    if !thread_has_ime(&api, tid) { return None; }
    unsafe {
        // 本进程窗口的输入上下文能直接读。
        let himc = (api.context)(hwnd);
        if !himc.is_null() {
            let (mut conv, mut sentence) = (0u32, 0u32);
            let ok = (api.status)(himc, &mut conv, &mut sentence) != 0;
            (api.release)(hwnd, himc);
            if ok { return Some(conv & IME_CMODE_NATIVE != 0); }
        }
        // 跨进程的输入上下文取不到：先问默认 IME 窗口，它没有应答才问窗口本身。
        let ime = (api.ime_wnd)(hwnd);
        let ime_conv = if ime.is_null() || ime == hwnd { None } else { query_conversion(ime) };
        // 两次 query 各带 `IME_QUERY_MS` 上限，默认 IME 窗口答上来就不再花第二次。
        if ime_conv.is_some() { return native_from(None, ime_conv); }
        native_from(query_conversion(hwnd), None)
    }
}

#[cfg(not(windows))]
fn imm_native_mode(_hwnd: *mut core::ffi::c_void, _tid: u32) -> Option<bool> { None }

/// TSF 链路的失败定位：步骤名 + 该步的 HRESULT / 变体类型，只用于报告与测试。
#[cfg(windows)]
type TsfFail = (&'static str, i32);

/// 语言栏链路的分步记录：步骤 / HRESULT / 文本，只用于报告与测试。
#[cfg(windows)]
static LANGBAR_TRACE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 语言栏跨进程调用的等待上限：msctf 卡住时也不能拖住采样线程。
#[cfg(windows)]
const LANGBAR_MS: u64 = 250;

/// `[u16; N]` 描述字段截到第一个 NUL，去掉尾部空白。
#[cfg(windows)]
fn utf16_sz(field: &[u16]) -> String {
    let end = field.iter().position(|c| *c == 0).unwrap_or(field.len());
    String::from_utf16_lossy(&field[..end]).trim().to_owned()
}

/// 文本判定中英：先认英文标记，再认中文标记与汉字，都没有就不猜。
pub fn mode_from_text(text: &str) -> Option<bool> {
    let lower = text.to_lowercase();
    if lower.contains("english") || text.contains('英') || lower.split_whitespace().any(|w| w == "eng")
    {
        return Some(false);
    }
    if lower.contains("chinese") || text.contains('中')
        || text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    {
        return Some(true);
    }
    None
}

/// 语言栏链路的失败步骤与 HRESULT，形状与 TSF 链路一致。
#[cfg(windows)]
fn lang_fail(trace: &mut String, step: &'static str, hr: i32) -> TsfFail {
    use std::fmt::Write as _;
    let _ = write!(trace, "{step} hr={hr:#010x}; ");
    (step, hr)
}

/// 语言栏输入模式项：explorer 的托盘语言指示器读的就是这一项。
/// 管理器 → 前台线程的项管理器 → 枚举 `GUID_LBI_INPUTMODE` → 取文本。
/// 实测：`GetThreadLangBarItemMgr` 只接受本线程，别的进程的线程一律 E_FAIL，
/// 所以这条链在本机恒为 None，保留它只为读得到值时优先采用。
#[cfg(windows)]
unsafe fn langbar_read_inner(tid: u32, trace: &mut String) -> Result<Option<bool>, TsfFail> {
    use std::fmt::Write as _;
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::TextServices::{
        CLSID_TF_LangBarMgr, GUID_LBI_INPUTMODE, ITfLangBarItem, ITfLangBarItemButton,
        ITfLangBarItemMgr, ITfLangBarMgr, TF_LANGBARITEMINFO,
    };

    let mgr: ITfLangBarMgr = CoCreateInstance(&CLSID_TF_LangBarMgr, None, CLSCTX_INPROC_SERVER)
        .map_err(|e| lang_fail(trace, "CoCreateInstance(CLSID_TF_LangBarMgr)", e.code().0))?;
    let _ = write!(trace, "fg_tid={tid}; ");
    let mut items: Option<ITfLangBarItemMgr> = None;
    let mut got_tid = 0u32;
    mgr.GetThreadLangBarItemMgr(tid, &mut items, &mut got_tid)
        .map_err(|e| lang_fail(trace, "GetThreadLangBarItemMgr", e.code().0))?;
    let Some(items) = items else { return Err(lang_fail(trace, "GetThreadLangBarItemMgr(空)", 0)) };
    let walk = items.EnumItems().map_err(|e| lang_fail(trace, "EnumItems", e.code().0))?;

    let (mut target, mut description, mut count) = (None, String::new(), 0usize);
    for index in 0..64 {
        let mut slot: [Option<ITfLangBarItem>; 1] = [None];
        let mut fetched = 0u32;
        if walk.Next(&mut slot, &mut fetched).is_err() || fetched == 0 { break; }
        let Some(cur) = slot[0].take() else { break };
        count = index + 1;
        let mut info = TF_LANGBARITEMINFO::default();
        let hr = cur.GetInfo(&mut info).err().map_or(0, |e| e.code().0);
        let desc = utf16_sz(&info.szDescription);
        let _ = write!(trace, "#{index} hr={hr:#x} desc={desc}; ");
        if hr == 0 && info.guidItem == GUID_LBI_INPUTMODE {
            target = Some(cur);
            description = desc;
            break;
        }
    }
    let _ = write!(trace, "items={count}; ");
    let Some(item) = target else { return Err(lang_fail(trace, "EnumItems(GUID_LBI_INPUTMODE 未枚举到)", 0)) };

    let tooltip = item.GetTooltipString().map_err(|e| lang_fail(trace, "GetTooltipString", e.code().0))
        .unwrap_or_default().to_string();
    let _ = write!(trace, "tooltip=[{tooltip}]; ");
    let text = match item.cast::<ITfLangBarItemButton>() {
        Ok(button) => button.GetText().map_err(|e| lang_fail(trace, "GetText", e.code().0))
            .unwrap_or_default().to_string(),
        Err(e) => {
            lang_fail(trace, "QueryInterface(ITfLangBarItemButton)", e.code().0);
            String::new()
        }
    };
    let _ = write!(trace, "text=[{text}]; ");
    let mode = mode_from_text(&tooltip).or_else(|| mode_from_text(&text))
        .or_else(|| mode_from_text(&description));
    let _ = write!(trace, "mode={mode:?};");
    Ok(mode)
}

/// 语言栏读取：逐线程 STA 初始化，读完配对释放，分步记录留在 `LANGBAR_TRACE`。
#[cfg(windows)]
fn langbar_read(tid: u32) -> Result<Option<bool>, TsfFail> {
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    let mut trace = String::new();
    let value = unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let uninit = hr.is_ok();
        let value = langbar_read_inner(tid, &mut trace);
        if uninit { CoUninitialize(); }
        value
    };
    if let Ok(mut g) = LANGBAR_TRACE.lock() { *g = Some(trace); }
    value
}

/// 语言栏没有自带超时：探测放进独立线程，最迟 `LANGBAR_MS` 放弃等结果；
/// 上一轮线程还活着就不再发起，卡死也不会堆线程。
#[cfg(windows)]
fn langbar_native_mode(tid: u32) -> Option<bool> {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    if cooling(&LANGBAR_BACKOFF) { return None; }
    let stamp = langbar_claim()?;
    let (tx, rx) = mpsc::channel();
    LANGBAR_LIVE.fetch_add(1, Ordering::SeqCst);
    let spawned = std::thread::Builder::new().name("zf-langbar".into())
        .spawn(move || {
            let value = langbar_read(tid).ok().flatten();
            langbar_release(stamp);
            LANGBAR_LIVE.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(value);
        }).is_ok();
    if !spawned {
        LANGBAR_LIVE.fetch_sub(1, Ordering::SeqCst);
        langbar_release(stamp);
        return None;
    }
    let value = rx.recv_timeout(std::time::Duration::from_millis(LANGBAR_MS)).ok().flatten();
    mark(&LANGBAR_BACKOFF, value.is_none());
    value
}

/// 采样线程发布、绘制线程只读的中英位，连同读到它的那条前台输入线程：
/// 只对这条线程有效，换窗口后旧值一律作废，语言栏才不会钉在上一个窗口的状态上。
static NATIVE: std::sync::Mutex<Option<(u32, bool)>> = std::sync::Mutex::new(None);

/// 某条读法失败的静默截止时刻。
#[cfg(windows)]
static LANGBAR_BACKOFF: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// 语言栏探测线程的发起时刻（毫秒刻度，0 表示空闲）：卡死的线程不许永久占住这条路。
#[cfg(windows)]
static LANGBAR_BUSY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 还活着的语言栏探测线程数：真正卡死的线程收不回来，靠它挡住新一轮发起。
#[cfg(windows)]
static LANGBAR_LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 探测线程最长的占用时长：超过就当它卡死，放行下一轮，刷新不会被锁死。
#[cfg(windows)]
const LANGBAR_BUSY_MS: u64 = 2 * LANGBAR_MS;

/// 单调毫秒刻度，1 起步：0 留给「空闲」。
#[cfg(windows)]
fn stamp_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// 抢语言栏探测权：上一轮超时未回就放行本轮；线程还活着则一律不发。
#[cfg(windows)]
fn langbar_claim() -> Option<u64> {
    use std::sync::atomic::Ordering;
    if !claim_allowed_with_live(LANGBAR_LIVE.load(Ordering::SeqCst)) { return None; }
    let prev = LANGBAR_BUSY.load(Ordering::SeqCst);
    let now = stamp_ms();
    if !claim_allowed(prev, now) { return None; }
    LANGBAR_BUSY.compare_exchange(prev, now, Ordering::SeqCst, Ordering::SeqCst).ok().map(|_| now)
}

/// 探测权判定：空闲（0）或上一轮已超过占用上限才放行，卡死不许锁住后续刷新。
#[cfg(windows)]
fn claim_allowed(prev: u64, now: u64) -> bool {
    prev == 0 || now.saturating_sub(prev) >= LANGBAR_BUSY_MS
}

/// 存活的探测线程数：还有线程没回来就不再认领新一轮，越积越多的是线程不是刷新。
#[cfg(windows)]
fn claim_allowed_with_live(live: usize) -> bool {
    live == 0
}

/// 交还探测权：只清自己那一轮，别人的新一轮不受影响。
#[cfg(windows)]
fn langbar_release(stamp: u64) {
    use std::sync::atomic::Ordering;
    let _ = LANGBAR_BUSY.compare_exchange(stamp, 0, Ordering::SeqCst, Ordering::SeqCst);
}

/// 失败静默期：每 120ms 采样一次，失败路径不压住重试就会打空调用。
#[cfg(windows)]
const READ_BACKOFF_MS: u128 = 1000;

/// 该路径是否还在静默期内。
#[cfg(windows)]
fn cooling(slot: &'static std::sync::Mutex<Option<std::time::Instant>>) -> bool {
    slot.lock().ok().and_then(|g| *g)
        .is_some_and(|t| t.elapsed().as_millis() < READ_BACKOFF_MS)
}

/// 记录本次读取是否失败，失败从此刻起静默。
#[cfg(windows)]
fn mark(slot: &'static std::sync::Mutex<Option<std::time::Instant>>, failed: bool) {
    if let Ok(mut g) = slot.lock() { *g = failed.then(std::time::Instant::now); }
}

/// 取第一个读得到的中英位：语言栏 → 前台输入归属窗口的 IMM 输入上下文。
/// 全部读法都绑定在前台那条输入线程上；读不到就是读不到，不拿本进程的状态充数。
#[cfg(windows)]
fn read_system(hwnd: *mut core::ffi::c_void, tid: u32) -> Option<bool> {
    langbar_native_mode(tid).or_else(|| imm_native_mode(hwnd, tid))
}

#[cfg(not(windows))]
fn read_system(_hwnd: *mut core::ffi::c_void, _tid: u32) -> Option<bool> { None }

/// 前台中英位：按优先级读系统值，读到就按线程发布并返回，读不到发布 None。
/// 含跨进程调用，只在后台采样线程调用，结果同时发布给绘制线程。
pub fn native_mode() -> Option<bool> {
    probe_cjk_tip();
    // 任务栏自己在前台：没有别人的状态可读，也不许动上一次真实窗口的值。
    let (hwnd, pid, tid) = trayfly::input_window()?;
    // 注入进程内读到的 TSF 真值优先；读不到才退回进程外可读的 IMM 转换模式。
    let value = super::imestate::native(pid, tid).or_else(|| read_system(hwnd, tid));
    publish_native(tid, value);
    value
}

/// 发布中英位：采样线程写，绘制线程与下拉都只读这一份。
/// 同一条输入线程读不到时保留上次读到的值——几条读法的命中率逐次不同，显示不能跟着抖；
/// 换到别的线程就整条作废，宁可显示未知，也不把上一个窗口的状态挂在新窗口上。
fn publish_native(tid: u32, value: Option<bool>) {
    let Ok(mut g) = NATIVE.lock() else { return };
    if value.is_none() && g.is_some_and(|(owner, _)| owner == tid) { return; }
    *g = value.map(|v| (tid, v));
}

/// 绘制线程读已发布的中英位：只有读到它的那条前台输入线程才算数。
pub fn cached_native(tid: u32) -> Option<bool> {
    NATIVE.lock().ok().and_then(|g| *g)
        .filter(|(owner, _)| *owner == tid && tid != 0)
        .map(|(_, value)| value)
}

/// 测试专用：按当前前台线程发布中英位，绕开真实系统读法。
#[cfg(test)]
pub fn set_cached_native(value: Option<bool>) {
    publish_native(trayfly::input_tid(), value);
}

#[cfg(not(windows))]
fn langbar_native_mode() -> Option<bool> { None }

/// 系统真实布局表：当前布局排最前，HKL 去重，名字读不到也不留空。
#[cfg(windows)]
pub fn read_layouts() -> Vec<Layout> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;
    let mut out: Vec<Layout> = Vec::new();
    unsafe {
        let n = GetKeyboardLayoutList(0, std::ptr::null_mut());
        if n <= 0 { return out; }
        let mut raw = vec![std::ptr::null_mut(); n as usize];
        let got = GetKeyboardLayoutList(raw.len() as i32, raw.as_mut_ptr());
        if got <= 0 { return out; }
        for h in raw.into_iter().take(got as usize) {
            if h.is_null() { continue; }
            let hkl = h as isize;
            if out.iter().any(|l: &Layout| l.hkl == hkl) { continue; }
            let langid = (hkl as usize & 0xffff) as u16;
            out.push(Layout { hkl, langid, locale: locale_name(langid), ime: ime_description(hkl) });
        }
    }
    let now = trayfly::ime_hkl_now();
    if let Some(pos) = out.iter().position(|l| l.hkl == now) { out.rotate_left(pos); }
    out
}

#[cfg(not(windows))]
pub fn read_layouts() -> Vec<Layout> { Vec::new() }

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机（需 `ZF_IME_LIVE=1`）：切换函数必须真的把前台布局切到下一个。
    /// 用记事本当靶子：控制台窗口不处理输入语言消息，拿它测会假失败。
    #[cfg(windows)]
    #[test]
    fn cycle_layout_switches_the_foreground_thread() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        };
        if std::env::var_os("ZF_IME_LIVE").is_none() { return; }
        let mut child = match std::process::Command::new("notepad.exe").spawn() {
            Ok(c) => c, Err(_) => return,
        };
        let class = crate::shellmode::wide("Notepad");
        let mut hwnd = std::ptr::null_mut();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
            if !hwnd.is_null() { break; }
        }
        if hwnd.is_null() { let _ = child.kill(); return; }
        unsafe { SetForegroundWindow(hwnd); }
        std::thread::sleep(std::time::Duration::from_millis(600));
        unsafe {
            let fg = GetForegroundWindow();
            let tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
            let mut list = [std::ptr::null_mut(); 32];
            if GetKeyboardLayoutList(list.len() as i32, list.as_mut_ptr()) >= 2 {
                let before = GetKeyboardLayout(tid);
                super::cycle_layout();
                std::thread::sleep(std::time::Duration::from_millis(400));
                let after = GetKeyboardLayout(tid);
                super::cycle_layout();
                let _ = child.kill();
                assert_ne!(before, after, "语言槽右键没有切到下一个布局");
                return;
            }
        }
        let _ = child.kill();
    }

    /// 本地化名回落：按主语言 ID 给中文名，未知也不许空。
    #[test]
    fn fallback_locale_names_the_primary_language() {
        assert!(fallback_locale(0x0409).contains("英语"));
        assert!(fallback_locale(0x0804).contains("中文"));
        assert!(!fallback_locale(0x7f7f).is_empty(), "未知语言也要有可读名");
    }

    /// 语言栏文本 → 中英位：先认英文，再认中文，都不像就交回未知。
    #[test]
    fn mode_from_text_reads_both_languages() {
        assert_eq!(mode_from_text("中文(简体) - 微软拼音"), Some(true));
        assert_eq!(mode_from_text("Chinese (Simplified)"), Some(true));
        assert_eq!(mode_from_text("English (United States)"), Some(false));
        assert_eq!(mode_from_text("ENG"), Some(false));
        assert_eq!(mode_from_text("default"), None);
    }

    /// 中英位来源优先级：默认 IME 窗口的应答优先，其次才是窗口本身，全无就是未知。
    #[test]
    fn native_mode_prefers_the_default_ime_window() {
        assert_eq!(native_from(Some(0), Some(1)), Some(true), "IME 窗口说中文就以它为准");
        assert_eq!(native_from(Some(1), Some(0)), Some(false), "窗口说英文也压不过 IME 窗口");
        assert_eq!(native_from(Some(1), None), Some(true), "没有 IME 窗口才退回窗口");
        assert_eq!(native_from(None, None), None, "两处都没有就是未知");
    }

    /// 语言栏探测的占用窗口：首轮放行，占用期内不认领，超时后放行。
    #[test]
    fn langbar_claim_respects_the_busy_window() {
        assert!(claim_allowed(0, 1_000));
        assert!(!claim_allowed(1_000, 1_050), "占用期内不许再认领");
        assert!(claim_allowed(1_000, 1_000 + LANGBAR_BUSY_MS), "超时后必须放行");
    }

    /// 还有探测线程没回来时不再认领新一轮，避免线程越堆越多。
    #[test]
    fn live_probe_thread_blocks_a_new_round() {
        assert!(claim_allowed_with_live(0));
        assert!(!claim_allowed_with_live(1));
    }

    /// 中英位按线程发布与读取：别人的线程号读不到。
    #[test]
    fn cached_native_is_per_thread() {
        let tid = 0x5A46u32;
        publish_native(tid, Some(true));
        assert_eq!(cached_native(tid), Some(true));
        assert_eq!(cached_native(tid + 1), None, "线程号不对不许读到别人的值");
        publish_native(tid, None);
    }
}
