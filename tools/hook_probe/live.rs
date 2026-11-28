// Live probe: does NOT load the hook DLL itself. Only the resident agent's
// global WH_GETMESSAGE hook can get the DLL into this process.
use std::ffi::c_void;
use std::time::Duration;

type BOOL = i32; type DWORD = u32; type HWND = *mut c_void; type HMODULE = *mut c_void;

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
#[repr(C)]
struct MSG {
    hwnd: HWND, message: u32, w_param: usize, l_param: isize,
    time: u32, x: i32, y: i32, l_private: u32,
}

#[link(name = "kernel32")]
extern "system" { fn GetCurrentThreadId() -> u32; }
#[link(name = "user32")]
extern "system" {
    fn PostThreadMessageW(tid: u32, msg: u32, w: usize, l: isize) -> BOOL;
    fn PeekMessageW(m: *mut MSG, h: HWND, min: u32, max: u32, remove: u32) -> BOOL;
}
#[link(name = "comdlg32")]
extern "system" { fn GetOpenFileNameW(p: *mut OPENFILENAMEW) -> BOOL; }
static KEEP: unsafe extern "system" fn(*mut OPENFILENAMEW) -> BOOL = GetOpenFileNameW;

fn main() {
    let expect = std::env::var("ZENFILE_HOOK_SELFTEST_RESULT")
        .expect("ZENFILE_HOOK_SELFTEST_RESULT required");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(8));
        eprintln!("TIMEOUT: OS dialog shown - agent did not inject this process");
        std::process::exit(2);
    });
    let _ = KEEP as usize;
    let tid = unsafe { GetCurrentThreadId() };
    // Pump real messages so a global WH_GETMESSAGE hook fires in this process.
    for i in 0..30u32 {
        unsafe { PostThreadMessageW(tid, 0x0400 + i, 0, 0); }
        let mut m: MSG = unsafe { std::mem::zeroed() };
        unsafe { PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, 1); }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut buf = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.l_struct_size = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstr_file = buf.as_mut_ptr();
    ofn.n_max_file = buf.len() as u32;
    ofn.flags = 0x0008_0000;
    let ret = unsafe { GetOpenFileNameW(&mut ofn) };
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    let got = String::from_utf16_lossy(&buf[..n]);
    println!("GetOpenFileNameW -> {ret}, buffer = {got:?}");
    if ret == 1 && got.eq_ignore_ascii_case(&expect) {
        println!("PASS: agent injected this process and replaced the OS dialog");
        std::process::exit(0);
    }
    eprintln!("FAIL: expected {expect:?}");
    std::process::exit(1);
}
