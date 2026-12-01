// ZenFile.exe — thin launcher. The whole shell lives in zenfile_shell.dll.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use libloading::{Library, Symbol};

fn fail(msg: &str) -> ! {
    let _ = std::fs::write(std::env::temp_dir().join("zenfile-start-error.txt"), msg);
    std::process::exit(1);
}

fn main() {
    let exe = std::env::current_exe().unwrap_or_else(|_| fail("无法定位 ZenFile.exe"));
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = if cfg!(windows) { "zenfile_shell.dll" } else { "libzenfile_shell.so" };
    let dll = dir.join(name);
    let lib = unsafe { Library::new(&dll) }
        .unwrap_or_else(|e| fail(&format!("无法加载 {}: {e}", dll.display())));
    let rc = unsafe {
        let f: Symbol<unsafe extern "C" fn() -> i32> = lib
            .get(b"zenfile_shell_main")
            .unwrap_or_else(|e| fail(&format!("缺少 zenfile_shell_main：{e}")));
        f()
    };
    // run_native 阻塞到窗口关闭；退出时不卸载 DLL，避免静态析构顺序问题。
    std::process::exit(rc);
}
