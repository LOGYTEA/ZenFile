//! 注入进程广播的中英位：钩子 DLL 在目标进程内读 TSF 并写共享内存。
//!
//! 中英位是 TSF 在目标进程内的 per-document compartment，跨进程读不到；
//! 钩子 DLL 本来就活在这些进程里，读到的结果按线程号落槽，任务栏只认
//! 「前台进程 + 前台焦点线程」那一个槽位，取不到就是取不到。

use std::sync::atomic::{AtomicUsize, Ordering};

/// 槽位表名：必须与 `crates/zf-hook` 里的名字逐字节一致。
const MAP_NAME: &str = "ZenFileImeState";
/// 槽位数：与钩子侧同一常量，按线程号取模。
pub const IME_SLOTS: usize = 2048;

/// 共享内存槽位：进程号 + 线程号 + 中英位（1 中文 / 0 英文 / -1 读不到）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Slot {
    pid: u32,
    tid: u32,
    native: i32,
    stamp: u64,
}

static VIEW: AtomicUsize = AtomicUsize::new(0);
static HOOK_TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// 建立共享内存（只建一次）：钩子 DLL 在别的进程里按名字打开同一块。
#[cfg(windows)]
pub fn ensure_shared() -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, PAGE_READWRITE,
    };
    // 视图只用一次，槽位表本身是页面级对象：两者都不释放，进程退出由系统回收。
    const FILE_MAP_WRITE: u32 = 0x0002;
    if VIEW.load(Ordering::SeqCst) != 0 { return true; }
    let name = wide(MAP_NAME);
    let size = (IME_SLOTS * std::mem::size_of::<Slot>()) as u32;
    unsafe {
        let map = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, size,
                                     name.as_ptr());
        if map.is_null() { return false; }
        let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, 0);
        let base = view.Value as *mut Slot;
        if base.is_null() { return false; }
        VIEW.store(base as usize, Ordering::SeqCst);
    }
    true
}

#[cfg(not(windows))]
pub fn ensure_shared() -> bool { false }

/// 前台进程 + 前台焦点线程的中英位：槽位必须是这条线程刚写的。
#[cfg(windows)]
pub fn native(pid: u32, tid: u32) -> Option<bool> {
    if pid == 0 || tid == 0 { return None; }
    let base = VIEW.load(Ordering::SeqCst) as *const Slot;
    if base.is_null() { return None; }
    let slot = unsafe { &*base.add((tid as usize) % IME_SLOTS) };
    if slot.pid != pid || slot.tid != tid { return None; }
    match slot.native {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn native(_pid: u32, _tid: u32) -> Option<bool> { None }

/// 装上全局钩子：中英位只能由目标进程自己读，钩子就是那条通道。
/// 只在任务栏进程里装一次；钩子本身按 `pick_agent.json` 开关放行文件框接管。
pub fn install_hook() -> bool {
    if HOOK_TRIED.swap(true, Ordering::SeqCst) { return crate::inject::hook_active(); }
    let ok = crate::inject::ensure_hook(true);
    crate::inject::set_hook_active(ok);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 槽位布局与钩子侧逐字节一致：顺序或对齐变了就必须两边一起改。
    #[test]
    fn slot_layout_matches_the_hook() {
        assert_eq!(std::mem::size_of::<Slot>(), 24);
        assert_eq!(std::mem::align_of::<Slot>(), 8);
    }

    /// 槽位必须同时对上进程号与线程号：别的窗口的值一律不采用。
    #[cfg(windows)]
    #[test]
    fn slot_must_match_pid_and_tid() {
        if !ensure_shared() { return; }
        let pid = std::process::id();
        let tid = 4242u32;
        unsafe {
            let base = VIEW.load(Ordering::SeqCst) as *mut Slot;
            let slot = base.add((tid as usize) % IME_SLOTS);
            (*slot).pid = pid;
            (*slot).native = 1;
            (*slot).stamp = 1;
            (*slot).tid = tid;
            assert_eq!(native(pid, tid), Some(true), "匹配的槽位要读得到");
            (*slot).native = 0;
            assert_eq!(native(pid, tid), Some(false), "英文模式要如实返回");
            (*slot).native = -1;
            assert_eq!(native(pid, tid), None, "读不到就是未知");
            (*slot).native = 1;
            assert_eq!(native(pid, tid + 1), None, "线程号不对不许读到别人的值");
            assert_eq!(native(pid + 1, tid), None, "进程号不对不许读到别人的值");
            (*slot).pid = 0;
            (*slot).tid = 0;
        }
    }
}
