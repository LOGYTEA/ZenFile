//! 全局热键：Win 键接管与任务栏快捷键，全部走低层键盘钩子。
//! 回调只写一个动作槽，判定在钩子里、执行在 UI 帧里，任何一步都不阻塞。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 裸按时长上限：按住超过这个时间算长按，不弹开始菜单。
const NAKED_MS: u32 = 700;

// Win32 虚拟键码：钩子里只有数值，非 Windows 目标也要能编译。
const KEY_SHIFT: u32 = 0x10;
const KEY_CONTROL: u32 = 0x11;
const KEY_ALT: u32 = 0x12;
const KEY_1: u32 = 0x31;
const KEY_9: u32 = 0x39;
const KEY_B: u32 = 0x42;
const KEY_D: u32 = 0x44;
const KEY_T: u32 = 0x54;
const KEY_LWIN: u32 = 0x5B;
const KEY_RWIN: u32 = 0x5C;
/// 未分配的虚拟键：顶一次轻敲，系统才认为 Win 按下期间还有别的键。
const TAP_VK: u16 = 0xE8;
/// 本钩子合成事件的 dwExtraInfo 标记：回灌时针脚一定认得自己。
const SYNTH_TAG: usize = 0x5A46_4B42;

/// 待执行动作：钩子线程只置位，任务栏每帧取走一次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// 打开开始菜单，已打开时保持打开。
    OpenStart,
    /// 第 N 个固定项（0 基）；`force` 为真时强制新实例。
    ActivatePin { index: usize, force: bool },
    /// 焦点给第一个窗口按钮。
    FocusWindow,
    /// 焦点给托盘最左按钮。
    FocusTray,
    /// 显示桌面：最小化全部与还原全部之间的切换。
    ShowDesktop,
}

// 动作槽编码：0 表示空，固定项占 2..=10 与 11..=19 两段。
const NONE: u8 = 0;
const OPEN_START: u8 = 1;
const PIN_BASE: u8 = 2;
const PIN_FORCE_BASE: u8 = 11;
const FOCUS_WINDOW: u8 = 20;
const FOCUS_TRAY: u8 = 21;
const SHOW_DESKTOP: u8 = 22;

static STARTED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicU8 = AtomicU8::new(NONE);
/// Win 裸按状态：钩子线程独占读写，只在钩子里 try_lock，绝不阻塞。
static WIN: Mutex<WinPress> = Mutex::new(WinPress::new());
static COMBO_KEY: AtomicU32 = AtomicU32::new(0);
static CTX: OnceLock<egui::Context> = OnceLock::new();

/// 一次性启动：装钩子线程并记住 UI 上下文，重复调用是空操作。
/// 钩子装不上只记一行日志，任务栏照常运行。
pub fn start(ctx: &egui::Context) {
    if STARTED.swap(true, Ordering::AcqRel) { return; }
    let _ = CTX.set(ctx.clone());
    spawn_hook_thread();
}

/// 取走待执行动作：一帧最多一个，取走后槽为空。
pub fn take() -> Option<Action> {
    match PENDING.swap(NONE, Ordering::AcqRel) {
        NONE => None,
        code => decode(code),
    }
}

/// 动作 → 单字节：钩子回调只做一次原子写。
fn encode(action: Action) -> u8 {
    match action {
        Action::OpenStart => OPEN_START,
        Action::ActivatePin { index, force } if index < 9 => {
            if force { PIN_FORCE_BASE + index as u8 } else { PIN_BASE + index as u8 }
        }
        Action::ActivatePin { .. } => NONE,
        Action::FocusWindow => FOCUS_WINDOW,
        Action::FocusTray => FOCUS_TRAY,
        Action::ShowDesktop => SHOW_DESKTOP,
    }
}

fn decode(code: u8) -> Option<Action> {
    match code {
        NONE => None,
        OPEN_START => Some(Action::OpenStart),
        PIN_BASE..=10 => Some(Action::ActivatePin { index: (code - PIN_BASE) as usize,
                                                    force: false }),
        PIN_FORCE_BASE..=19 => Some(Action::ActivatePin { index: (code - PIN_FORCE_BASE) as usize,
                                                         force: true }),
        FOCUS_WINDOW => Some(Action::FocusWindow),
        FOCUS_TRAY => Some(Action::FocusTray),
        SHOW_DESKTOP => Some(Action::ShowDesktop),
        _ => None,
    }
}

/// Win 组合键映射：Shift 只决定固定项是否强制新实例。
fn combo(vk: u32, shift: bool) -> Option<Action> {
    match vk {
        KEY_1..=KEY_9 => Some(Action::ActivatePin { index: (vk - KEY_1) as usize, force: shift }),
        KEY_T => Some(Action::FocusWindow),
        KEY_B => Some(Action::FocusTray),
        KEY_D => Some(Action::ShowDesktop),
        _ => None,
    }
}

/// 裸按：按下到抬起之间没碰别的键，且没超过时长上限。
fn is_naked_press(clean: bool, held_ms: u32) -> bool { clean && held_ms < NAKED_MS }

/// 吞键：只吞裸按的 Win 抬起；修饰键按住或别家钩子吞掉的组合键一律放行。
fn swallow_win_up(clean: bool, held_ms: u32, mods_down: bool, other_down: bool) -> bool {
    is_naked_press(clean, held_ms) && !mods_down && !other_down
}

fn win_key(vk: u32) -> bool { vk == KEY_LWIN || vk == KEY_RWIN }

/// 合成事件识别：只认自标记；注入标记不算，远程桌面与屏幕键盘的按键要照常接管。
fn own_event(_injected: bool, extra: usize) -> bool { extra == SYNTH_TAG }

/// 吞掉真实抬起的前提：抬起必须先补发到系统，否则 Win 会永久停在按下。
fn keep_swallow(naked: bool, resent: bool) -> bool { naked && resent }

/// 合成抬起的键序：先轻敲未分配键，Win 的抬起才不会再拉起系统开始菜单。
fn release_sequence(vk: u32) -> [(u16, bool); 3] {
    [(TAP_VK, false), (TAP_VK, true), (vk as u16, true)]
}

/// 一次 SendInput 补发抬起：系统收到真正的 KEYUP 才会清掉按键状态。
/// 返回是否全部交给系统；交不出去由调用方放行真实抬起。
#[cfg(windows)]
fn resend_win_release(vk: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    };
    let seq = release_sequence(vk);
    let keys: [INPUT; 3] = std::array::from_fn(|i| {
        let (key, up) = seq[i];
        INPUT { r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key,
                                                     wScan: 0,
                                                     dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                                                     time: 0,
                                                     dwExtraInfo: SYNTH_TAG } } }
    });
    let sent = unsafe {
        SendInput(keys.len() as u32, keys.as_ptr(), std::mem::size_of::<INPUT>() as i32)
    };
    sent == keys.len() as u32
}

#[cfg(not(windows))]
fn resend_win_release(_vk: u32) -> bool { false }

/// Ctrl / Alt 按住时不认任务栏热键，Shift 单独参与强制新实例判定。
fn combo_blocked() -> bool { key_held(KEY_CONTROL) || key_held(KEY_ALT) }

fn modifier_held() -> bool { combo_blocked() || key_held(KEY_SHIFT) }

#[cfg(windows)]
fn key_held(vk: u32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

#[cfg(not(windows))]
fn key_held(_vk: u32) -> bool { false }

/// 实物键盘上是否还有非 Win 键按着：别家钩子吞掉的组合键靠这里兜住。
#[cfg(windows)]
fn other_key_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    (0x08u32..0xFF).any(|vk| {
        !win_key(vk) && unsafe { GetAsyncKeyState(vk as i32) } < 0
    })
}

#[cfg(not(windows))]
fn other_key_down() -> bool { false }

/// 起点到现在的毫秒数：起点缺失按超时处理，长按与裸按靠同一档上限区分。
fn held_ms(from: Instant, now: Instant) -> u32 {
    u32::try_from(now.saturating_duration_since(from).as_millis()).unwrap_or(u32::MAX)
}

/// Win 裸按状态机：按下沿记账、抬起沿判定吞键，全局只做存取。
#[derive(Clone, Copy, Debug)]
struct WinPress {
    /// 本次按下的键码：左右 Win 不共用一次按下。
    vk: u32,
    down: bool,
    clean: bool,
    /// 本次按下已越过裸按上限：长按与残留状态都不可信。
    long: bool,
    at: Option<Instant>,
}

impl WinPress {
    const fn new() -> Self {
        Self { vk: 0, down: false, clean: false, long: false, at: None }
    }

    /// 按下沿：自动重复不重置起点；越过上限的重复沿按新按下重记并取消裸按资格。
    fn on_down(&mut self, vk: u32, now: Instant, mods_down: bool) {
        let repeat = self.down && self.vk == vk;
        if repeat && self.at.is_some_and(|t| held_ms(t, now) < NAKED_MS) { return; }
        // 残留按下（抬起被外部钩子吞掉）与长按无法区分，一律重记起点且不作裸按。
        self.long = repeat;
        self.vk = vk;
        self.down = true;
        self.clean = !mods_down;
        self.at = Some(now);
    }

    /// 抬起沿：只认同一 vk 的抬起，其余 vk 原样放行且不动状态。
    fn on_up(&mut self, vk: u32, now: Instant, mods_down: bool, other_down: bool) -> bool {
        if !self.down || self.vk != vk { return false; }
        let held = self.at.map_or(u32::MAX, |t| held_ms(t, now));
        let swallow = self.swallow(held, mods_down, other_down);
        *self = Self { vk, down: false, clean: false, long: false, at: None };
        swallow
    }

    fn swallow(&self, held: u32, mods_down: bool, other_down: bool) -> bool {
        swallow_win_up(self.clean && !self.long, held, mods_down, other_down)
    }

    /// Win 按住期间按下别的键，这次就不是裸按了。
    fn mark_dirty(&mut self) {
        if self.down { self.clean = false; }
    }
}

fn on_down(vk: u32) -> bool {
    if win_key(vk) {
        if let Ok(mut w) = WIN.try_lock() {
            w.on_down(vk, Instant::now(), modifier_held());
        }
        return false;
    }
    let held = match WIN.try_lock() {
        Ok(mut w) => {
            let held = w.down;
            w.mark_dirty();
            held
        }
        Err(_) => false,
    };
    if !held { return false; }
    if combo_blocked() { return false; }
    let Some(action) = combo(vk, key_held(KEY_SHIFT)) else { return false };
    // 长按同一个组合键只触发一次，抬起后才允许再触发。
    if COMBO_KEY.swap(vk, Ordering::Relaxed) != vk { post(action); }
    false
}

fn on_up(vk: u32) -> bool {
    if win_key(vk) {
        // 实测量键盘：别家钩子吞掉的按下边看不见，只有别的键都松着才敢吞。
        let other = other_key_down();
        let naked = match WIN.try_lock() {
            Ok(mut w) => w.on_up(vk, Instant::now(), modifier_held(), other),
            Err(_) => false,
        };
        // 先算补发：UIPI 挡住补发时物理抬起要放行，系统菜单与本菜单不能各弹一次
        let resent = naked && resend_win_release(vk);
        if resent { post(Action::OpenStart); }
        keep_swallow(naked, resent)
    } else {
        if COMBO_KEY.load(Ordering::Relaxed) == vk { COMBO_KEY.store(0, Ordering::Relaxed); }
        false
    }
}

/// 置位动作并唤醒 UI：钩子线程里只碰原子与本进程上下文。
fn post(action: Action) {
    PENDING.store(encode(action), Ordering::Release);
    if let Some(ctx) = CTX.get() { ctx.request_repaint(); }
}

#[cfg(windows)]
fn spawn_hook_thread() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL,
        WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    // 只吞裸按后的 Win 抬起：系统开始菜单不弹，其余事件原样交给系统。
    unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == HC_ACTION as i32 && lparam != 0 {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            // 自标记事件一律放行：补发的抬起不能回头进状态机，递归就此断掉
            if own_event(kb.flags & LLKHF_INJECTED != 0, kb.dwExtraInfo) {
                return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
            }
            let msg = wparam as u32;
            let swallowed = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                on_down(kb.vkCode)
            } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                on_up(kb.vkCode)
            } else { false };
            if swallowed { return 1; }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    let spawned = std::thread::Builder::new().name("zf-taskbar-hotkeys".into()).spawn(|| unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc),
                                     GetModuleHandleW(std::ptr::null()), 0);
        if hook.is_null() {
            crate::shellmode::guard::log("taskbar: hotkey hook install failed");
            return;
        }
        crate::shellmode::guard::log("taskbar: hotkey hook installed");
        // 低层键盘钩子要求安装线程跑消息循环，否则一次回调都收不到。
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnhookWindowsHookEx(hook);
    });
    if spawned.is_err() {
        crate::shellmode::guard::log("taskbar: hotkey thread spawn failed");
    }
}

#[cfg(not(windows))]
fn spawn_hook_thread() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 组合键映射：数字槽、字母热键、Shift 强制新实例，其余键不认。
    #[test]
    fn win_combo_map_covers_the_documented_shortcuts() {
        assert_eq!(combo(KEY_1, false), Some(Action::ActivatePin { index: 0, force: false }));
        assert_eq!(combo(KEY_9, true), Some(Action::ActivatePin { index: 8, force: true }));
        assert_eq!(combo(KEY_T, false), Some(Action::FocusWindow));
        assert_eq!(combo(KEY_B, false), Some(Action::FocusTray));
        assert_eq!(combo(KEY_D, false), Some(Action::ShowDesktop));
        assert_eq!(combo(0x30, false), None, "Win+0 不是固定项");
        assert_eq!(combo(0x41, false), None, "Win+A 不是任务栏热键");
        assert_eq!(combo(0x20, false), None, "Win+空格归系统，本栏不接管");
    }

    /// 裸按判定：按住期间碰过别的键或超时都不算。
    #[test]
    fn naked_win_needs_a_clean_short_press() {
        assert!(is_naked_press(true, 0));
        assert!(is_naked_press(true, NAKED_MS - 1));
        assert!(!is_naked_press(true, NAKED_MS), "长按不弹开始菜单");
        assert!(!is_naked_press(false, 100), "期间按过别的键就不算裸按");
    }

    /// 吞键判定：只有裸按的 Win 抬起被吞，组合键、长按、修饰键与别的键按住一律放行。
    #[test]
    fn only_the_naked_win_up_is_swallowed() {
        assert!(swallow_win_up(true, 0, false, false), "裸按要吞 Win 抬起");
        assert!(swallow_win_up(true, NAKED_MS - 1, false, false), "上限内仍算裸按");
        assert!(!swallow_win_up(false, 100, false, false), "期间按过别的键不吞");
        assert!(!swallow_win_up(true, NAKED_MS, false, false), "超时不吞");
        assert!(!swallow_win_up(true, 100, true, false), "按住修饰键不吞");
        assert!(!swallow_win_up(true, 100, false, true), "还有别的键按着不吞");
    }

    /// 补发序列：先轻敲未分配键，Win 的抬起才不会再拉起系统开始菜单。
    #[test]
    fn the_fake_release_taps_an_unused_key_before_releasing_win() {
        assert_eq!(release_sequence(KEY_LWIN),
                   [(TAP_VK, false), (TAP_VK, true), (KEY_LWIN as u16, true)]);
        assert_eq!(release_sequence(KEY_RWIN)[2], (KEY_RWIN as u16, true), "左右 Win 各补各的");
        assert!(!win_key(TAP_VK as u32), "轻敲键不能是 Win，否则等于又按一次");
        assert_eq!(combo(TAP_VK as u32, false), None, "轻敲键不能抢任务栏热键");
    }

    /// 递归防护：只认自标记，外来注入（远程桌面、屏幕键盘、宏工具）照常接管。
    #[test]
    fn only_self_tagged_events_bypass_the_state_machine() {
        assert!(own_event(false, SYNTH_TAG), "自标记必须认出来");
        assert!(own_event(true, SYNTH_TAG));
        assert!(!own_event(true, 0), "外来注入的按键要照常处理");
        assert!(!own_event(false, 0), "物理按键要处理");
    }

    /// 吞抬起必须已经补发：没补发就放行，宁可弹系统菜单也不留按下状态。
    #[test]
    fn swallowing_requires_a_resend_that_reached_the_system() {
        assert!(keep_swallow(true, true), "补发成功才吞");
        assert!(!keep_swallow(true, false), "补发失败一律放行真实抬起");
        assert!(!keep_swallow(false, true), "不吞就不补发");
        assert!(!keep_swallow(false, false));
    }

    /// 慢性粘滞回归：连续裸按每次都吞、每次都清零，不靠系统状态自愈。
    #[test]
    fn every_naked_press_swallows_without_staying_down() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        for round in 0..3u64 {
            let down = t0 + std::time::Duration::from_millis(round * 1_000);
            w.on_down(KEY_LWIN, down, false);
            assert!(w.on_up(KEY_LWIN, down + std::time::Duration::from_millis(60),
                            false, false),
                    "第 {round} 次裸按仍要吞");
            assert!(!w.down, "吞掉后状态清零");
        }
    }

    /// 组合键一路放行：不吞 Win 抬起也就不补发，系统自己收回 Win。
    #[test]
    fn a_win_chord_is_neither_swallowed_nor_resent() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        w.mark_dirty();
        let naked = w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(60), false, false);
        assert!(!naked, "Win+键的抬起放行");
        assert!(!keep_swallow(naked, true), "放行即不补发");
    }

    /// 自动重复按下不重置起点：首按到抬起仍是裸按，越过上限后按长按处理。
    #[test]
    fn auto_repeat_presses_do_not_restart_the_start() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        w.on_down(KEY_LWIN, t0 + std::time::Duration::from_millis(300), false);
        assert!(w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(500), false, false),
                "重复沿不得重置起点");
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        w.on_down(KEY_LWIN, t0 + std::time::Duration::from_millis(800), false);
        assert!(w.long, "越过上限的重复沿按长按记账");
        assert!(!w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(850), false, false),
                "长按抬起不得被吞");
    }

    /// Win 按住期间按过别的键：抬起不吞，ZenFile 开始菜单也不弹。
    #[test]
    fn a_key_pressed_during_the_hold_blocks_the_swallow() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        w.mark_dirty();
        assert!(!w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(80), false, false));
    }

    /// 超过裸按上限：抬起不吞。
    #[test]
    fn overlong_press_is_not_swallowed() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        assert!(!w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(NAKED_MS as u64),
                         false, false));
    }

    /// 左右 Win 各记各的按下：先放另一个 Win 的抬起不得吞，也不清状态。
    #[test]
    fn left_and_right_win_do_not_share_one_press() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        w.on_down(KEY_RWIN, t0 + std::time::Duration::from_millis(20), false);
        assert!(!w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(60), false, false),
                "不同 vk 的抬起原样放行");
        assert!(w.down, "放行的抬起不得清掉进行中的按下");
        assert!(w.on_up(KEY_RWIN, t0 + std::time::Duration::from_millis(100), false, false),
                "同一 vk 的裸按抬起仍要吞");
        assert!(!w.down, "吞掉后状态清零");
    }

    /// 抬起被别家钩子吞掉：下一次按下重记起点，裸按路径随即恢复。
    #[test]
    fn a_swallowed_release_does_not_wedge_the_next_press() {
        let t0 = Instant::now();
        let mut w = WinPress::new();
        w.on_down(KEY_LWIN, t0, false);
        // 抬起丢失：状态停在按下，下一次按下必须重记起点而不是沿用旧起点。
        w.on_down(KEY_LWIN, t0 + std::time::Duration::from_millis(5_000), false);
        assert!(!w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(5_050), false, false),
                "残留状态那一次不作裸按");
        w.on_down(KEY_LWIN, t0 + std::time::Duration::from_millis(5_200), false);
        assert!(w.on_up(KEY_LWIN, t0 + std::time::Duration::from_millis(5_280), false, false),
                "自愈后裸按恢复正常");
    }

    /// 动作槽编码：九个固定项两档、其余动作一一对应，取走后清空。
    #[test]
    fn action_slot_round_trips_every_variant() {
        for index in 0..9 {
            for force in [false, true] {
                let a = Action::ActivatePin { index, force };
                PENDING.store(encode(a), Ordering::Release);
                assert_eq!(take(), Some(a), "index={index} force={force}");
            }
        }
        for a in [Action::OpenStart, Action::FocusWindow, Action::FocusTray,
                  Action::ShowDesktop] {
            PENDING.store(encode(a), Ordering::Release);
            assert_eq!(take(), Some(a));
        }
        assert_eq!(take(), None, "取走后必须清空");
    }
}
