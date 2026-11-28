// Regression probe for the "open folder / show in folder" takeover.
//
// Loads the hook DLL, initialises it in this process, then asks the DLL's
// self-test whether a directory open (verb "open", target = a real directory)
// would be intercepted while a plain file open would pass through. Needs no
// agent, no GUI and starts no process, so it is safe in CI.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

type HMODULE = *mut c_void;
type BOOL = i32;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(n: *const u16) -> HMODULE;
    fn GetProcAddress(h: HMODULE, n: *const i8) -> usize;
    fn SetEnvironmentVariableW(k: *const u16, v: *const u16) -> BOOL;
}
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(h: *mut c_void, op: *const u16, file: *const u16,
                     params: *const u16, dir: *const u16, show: i32) -> isize;
}
// Force a real IAT entry for ShellExecuteW so the hook can rewrite it.
static KEEP: unsafe extern "system" fn(*mut c_void, *const u16, *const u16,
                                       *const u16, *const u16, i32) -> isize = ShellExecuteW;

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn main() {
    let dll = std::env::args().nth(1).expect("usage: folder <hook dll>");
    let dir = std::env::args().nth(2).expect("usage: folder <hook dll> <dir>");
    let file = std::env::args().nth(3).expect("usage: folder <hook dll> <dir> <file>");

    let w = wide(&dll);
    // 让钩子的接管逻辑只报告、不真起窗口。
    let k = wide("ZENFILE_FOLDER_SELFTEST");
    let v = wide("1");
    let h = unsafe { LoadLibraryW(w.as_ptr()) };
    assert!(!h.is_null(), "LoadLibraryW failed for {dll}");
    unsafe {
        SetEnvironmentVariableW(k.as_ptr(), v.as_ptr());
        let init: extern "system" fn() = std::mem::transmute(
            GetProcAddress(h, b"ZenFileHookInitLocal\0".as_ptr() as _));
        init();
        let selftest: unsafe extern "system" fn(*const u16, *const u16) -> BOOL =
            std::mem::transmute(GetProcAddress(
                h, b"ZenFileFolderSelftest\0".as_ptr() as _));

        let open = wide("open");
        let explore = wide("explore");
        let openas = wide("openas");

        let dir_w = wide(&dir);
        let file_w = wide(&file);

        let dir_open = selftest(dir_w.as_ptr(), open.as_ptr());
        let dir_explore = selftest(dir_w.as_ptr(), explore.as_ptr());
        let file_open = selftest(file_w.as_ptr(), open.as_ptr());
        let dir_openas = selftest(dir_w.as_ptr(), openas.as_ptr());

        // 真实穿一次被改写过的 IAT：ShellExecuteW(open, <目录>) 应被接管，
        // 返回成功标记（>=32），且因为自检模式不会真的启动任何窗口。
        let _ = KEEP;
        let ret = ShellExecuteW(std::ptr::null_mut(), open.as_ptr(),
                                dir_w.as_ptr(), std::ptr::null(),
                                std::ptr::null(), 1);

        println!("dir+open={dir_open} dir+explore={dir_explore} \
                  file+open={file_open} dir+openas={dir_openas} ShellExecuteW={ret}");

        // 目录 + open/explore 必须接管；文件 + open 放行（那是打开文件）；
        // 「打开方式」之类的动词放行；真实 ShellExecuteW 调用被拦截成功。
        if dir_open == 1 && dir_explore == 1 && file_open == 0
            && dir_openas == 0 && ret >= 32 {
            println!("PASS: folder-open interception matches the intended filter");
            std::process::exit(0);
        }
        eprintln!("FAIL: unexpected interception set");
        std::process::exit(1);
    }
}
