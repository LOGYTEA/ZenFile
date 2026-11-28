// Build-time regression probe: proves the injected DLL really replaces
// GetOpenFileNameW (returns TRUE with a rewritten buffer, no OS dialog).
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::time::Duration;

type BOOL = i32;
type DWORD = u32;
type HWND = *mut c_void;
type HMODULE = *mut c_void;

#[repr(C)]
struct OPENFILENAMEW {
    l_struct_size: DWORD, hwnd_owner: HWND, h_instance: HMODULE,
    lpstr_filter: *const u16, lpstr_custom_filter: *mut u16,
    n_max_cust_filter: DWORD, n_filter_index: DWORD,
    lpstr_file: *mut u16, n_max_file: DWORD,
    lpstr_file_title: *mut u16, n_max_file_title: DWORD,
    lpstr_initial_dir: *const u16, lpstr_title: *const u16,
    flags: DWORD, n_file_offset: u16, n_file_extension: u16,
    lpstr_def_ext: *const u16, l_cust_data: isize,
    lpfn_hook: *mut c_void, lp_template_name: *const u16,
    pv_reserved: *mut c_void, dw_reserved: DWORD, flags_ex: DWORD,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(n: *const u16) -> HMODULE;
    fn GetProcAddress(h: HMODULE, n: *const i8) -> usize;
}
#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(p: *mut OPENFILENAMEW) -> BOOL;
}
// Force a real IAT import for GetOpenFileNameW.
static KEEP: unsafe extern "system" fn(*mut OPENFILENAMEW) -> BOOL = GetOpenFileNameW;

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn main() {
    let dll = std::env::args().nth(1).expect("usage: probe <hook dll>");
    let expect = std::env::var("ZENFILE_HOOK_SELFTEST_RESULT")
        .expect("ZENFILE_HOOK_SELFTEST_RESULT required");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(6));
        eprintln!("TIMEOUT: the OS dialog appeared - hook did not intercept");
        std::process::exit(2);
    });

    let w = wide(&dll);
    let h = unsafe { LoadLibraryW(w.as_ptr()) };
    assert!(!h.is_null(), "LoadLibraryW failed for {dll}");
    unsafe {
        let init: extern "system" fn() = std::mem::transmute(
            GetProcAddress(h, b"ZenFileHookInitLocal\0".as_ptr() as _));
        init();
        let inst: unsafe extern "system" fn() -> i32 = std::mem::transmute(
            GetProcAddress(h, b"InstallZenFileHook\0".as_ptr() as _));
        println!("global hook InstallZenFileHook() = {}", inst());
        let un: unsafe extern "system" fn() = std::mem::transmute(
            GetProcAddress(h, b"UninstallZenFileHook\0".as_ptr() as _));
        un();
    }
    let _ = KEEP as usize;

    let mut buf = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.l_struct_size = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstr_file = buf.as_mut_ptr();
    ofn.n_max_file = buf.len() as u32;
    ofn.flags = 0x0008_0000; // OFN_EXPLORER

    let ret = unsafe { GetOpenFileNameW(&mut ofn) };
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    let got = String::from_utf16_lossy(&buf[..n]);
    println!("GetOpenFileNameW -> {ret}, buffer = {got:?}");
    if ret == 1 && got.eq_ignore_ascii_case(&expect) {
        println!("PASS: intercepted, no OS dialog, buffer rewritten");
        std::process::exit(0);
    }
    eprintln!("FAIL: expected {expect:?}");
    std::process::exit(1);
}
