// Regression probe: after the hook is uninstalled and its DLL is freed, the
// IAT redirects that were written into THIS process must still be valid.
//
// Without pinning, UninstallZenFileHook + FreeLibrary unmaps the module while
// our IAT slot still points into it; the next GetProcAddress call jumps to a
// freed page (0xC0000005, execute-non-executable) and kills the process.
//
// With FLAG_PIN the module stays mapped, GetModuleHandleW still succeeds and
// the redirected GetProcAddress keeps forwarding to the real one.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

type BOOL = i32;
type HMODULE = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(n: *const u16) -> HMODULE;
    fn GetProcAddress(h: HMODULE, n: *const i8) -> usize;
    fn GetModuleHandleW(n: *const u16) -> HMODULE;
    fn FreeLibrary(h: HMODULE) -> BOOL;
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn main() {
    let dll = std::env::args().nth(1).expect("usage: survive <hook dll>");
    let w = wide(&dll);

    let h = unsafe { LoadLibraryW(w.as_ptr()) };
    assert!(!h.is_null(), "LoadLibraryW failed for {dll}");

    unsafe {
        let init: extern "system" fn() = std::mem::transmute(
            GetProcAddress(h, b"ZenFileHookInitLocal\0".as_ptr() as _));
        init();
        let inst: unsafe extern "system" fn() -> i32 = std::mem::transmute(
            GetProcAddress(h, b"InstallZenFileHook\0".as_ptr() as _));
        assert_eq!(inst(), 1, "global hook install failed");
        let un: unsafe extern "system" fn() = std::mem::transmute(
            GetProcAddress(h, b"UninstallZenFileHook\0".as_ptr() as _));
        un();
    }

    // This is where the host used to die: FreeLibrary drops the hook's ref,
    // and if the DLL was not pinned it is unmapped right here.
    unsafe { FreeLibrary(h); }

    let still = unsafe { GetModuleHandleW(w.as_ptr()) };
    // The IAT slot for GetProcAddress in this module now points at our detour.
    // Calling it must not fault: it forwards to the real GetProcAddress. Ask
    // for a symbol the hook DLL actually exports so a non-zero result proves
    // the forward worked (not just a miss on a nonexistent name).
    let addr = unsafe { GetProcAddress(h, b"InstallZenFileHook\0".as_ptr() as _) };

    println!("module after free = {:p}, GetProcAddress = {addr:#x}", still);
    if still.is_null() {
        println!("FAIL: hook module was unmapped while IAT still points into it");
        std::process::exit(1);
    }
    if addr == 0 {
        println!("FAIL: redirected GetProcAddress did not resolve a name");
        std::process::exit(1);
    }
    println!("PASS: hook module pinned, IAT redirect survived uninstall + free");
}
