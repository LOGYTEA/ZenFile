//! 「完全接管」用到的注入侧：全局钩子 + 目标文件夹的组件探测。
//!
//! 这里**不做远程线程注入**。ZenFile 的钩子 DLL 本身用
//! `SetWindowsHookEx(WH_GETMESSAGE)` 注入，凡是带消息泵的进程都会在下次
//! 取消息时被加载并改写 `GetOpenFileName*` 的 IAT —— 这正是「完全接管」的
//! 实现方式，也是唯一不破坏签名/不崩目标进程的做法。
//!
//! 本模块负责两件事：
//! 1. 装/卸这个全局钩子（按需，绝不常驻）；
//! 2. 扫一个文件夹，找出**真的会打开文件对话框**的组件（读 PE 导入表，看
//!    有没有 comdlg32 的 GetOpenFileName / GetSaveFileName 之类）。

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 全局钩子
// ---------------------------------------------------------------------------

/// 装上 / 卸下全局钩子。返回是否处于「已装」状态。
pub fn ensure_hook(on: bool) -> bool {
    #[cfg(windows)]
    unsafe {
        use libloading::Library;
        let name = if cfg!(target_pointer_width = "64") {
            "zenfile_hook64.dll"
        } else {
            "zenfile_hook32.dll"
        };
        let Ok(lib) = Library::new(crate::loader::dll_path_pub(name)) else { return false; };
        if on {
            type F = unsafe extern "system" fn() -> i32;
            match lib.get::<F>(b"InstallZenFileHook") {
                Ok(f) => f() != 0,
                Err(_) => false,
            }
        } else {
            type F = unsafe extern "system" fn();
            if let Ok(f) = lib.get::<F>(b"UninstallZenFileHook") { f(); }
            // 库句柄故意不卸：钩子还在别的进程里跑，卸库会让回调变成野指针。
            std::mem::forget(lib);
            false
        }
    }
    #[cfg(not(windows))]
    { let _ = on; false }
}

/// 钩子当前是否已装（本进程视角的近似判断）。
pub fn hook_active() -> bool {
    static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    FLAG.load(std::sync::atomic::Ordering::Relaxed)
}

/// 记下钩子状态（`ensure_hook` 的结果由调用方写回）。
pub fn set_hook_active(v: bool) {
    static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    FLAG.store(v, std::sync::atomic::Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// 组件探测：读 PE 导入表
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Component {
    pub path: PathBuf,
    /// 命中的导入（例如 `comdlg32.dll!GetOpenFileNameW`）。
    pub hooks: Vec<String>,
}

/// 扫一个文件夹（只看这一层），返回真正会弹文件对话框的组件。
/// 大文件不读全：只读 PE 头 + 导入表所在的段。
pub fn scan(dir: &Path) -> Vec<Component> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new(); };
    let mut out = Vec::new();
    for e in rd.flatten().take(2000) {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "exe" && ext != "dll" && ext != "ocx" && ext != "cpl" { continue; }
        let hooks = dialog_imports(&p);
        if !hooks.is_empty() {
            out.push(Component { path: p, hooks });
        }
    }
    out.sort_by(|a, b| a.path.file_name().cmp(&b.path.file_name()));
    out
}

/// 这个文件导入了哪些「打开/保存文件框」的 API。
pub fn dialog_imports(path: &Path) -> Vec<String> {
    let Ok(data) = read_head(path, 4 * 1024 * 1024) else { return Vec::new(); };
    let mut hits = Vec::new();
    for (dll, func) in imports(&data) {
        let d = dll.to_lowercase();
        let file_dlg = func.contains("GetOpenFileName")
            || func.contains("GetSaveFileName")
            || func.contains("OpenFileDlg")
            || func.contains("SHBrowseForFolder");
        if !file_dlg { continue; }
        if d.starts_with("comdlg32") || d.starts_with("shell32") {
            hits.push(format!("{dll}!{func}"));
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

fn read_head(path: &Path, cap: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(cap.min(1 << 20));
    f.by_ref().take(cap as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn u16at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn u32at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn u64at(d: &[u8], o: usize) -> Option<u64> {
    d.get(o..o + 8).map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn cstr(d: &[u8], o: usize) -> String {
    let mut s = String::new();
    let mut i = o;
    while let Some(&b) = d.get(i) {
        if b == 0 { break; }
        s.push(b as char);
        i += 1;
        if i - o > 200 { break; }
    }
    s
}

/// 遍历 PE 导入表，返回 `(dll 名, 函数名)`。PE32 / PE32+ 都支持。
pub fn imports(data: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if data.len() < 0x40 || &data[0..2] != b"MZ" { return out; }
    let Some(e_lfanew) = u32at(data, 0x3c) else { return out; };
    let pe = e_lfanew as usize;
    if data.get(pe..pe + 4) != Some(b"PE\0\0") { return out; }
    let coff = pe + 4;
    let (Some(nsec), Some(opt_size)) = (u16at(data, coff + 2), u16at(data, coff + 16)) else {
        return out;
    };
    let opt = coff + 20;
    let magic = u16at(data, opt).unwrap_or(0);
    let wide = magic == 0x20b;
    // 数据目录表偏移：PE32 = opt+96，PE32+ = opt+112
    let dir_off = if wide { opt + 112 } else { opt + 96 };
    let Some(import_rva) = u32at(data, dir_off + 8) else { return out; };
    if import_rva == 0 { return out; }

    let sec = opt + opt_size as usize;
    let sections: Vec<(u32, u32, u32)> = (0..nsec as usize).filter_map(|i| {
        let s = sec + i * 40;
        let vsize = u32at(data, s + 8)?;
        let va = u32at(data, s + 12)?;
        let raw = u32at(data, s + 20)?;
        Some((va, vsize, raw))
    }).collect();
    let rva2off = |rva: u32| -> Option<usize> {
        for (va, vsize, raw) in &sections {
            if rva >= *va && rva < va + vsize.max(&0x200) {
                return Some((raw + (rva - va)) as usize);
            }
        }
        None
    };

    let step = if wide { 8 } else { 4 };
    let ord_bit: u64 = if wide { 1 << 63 } else { 1 << 31 };
    let Some(mut desc) = rva2off(import_rva) else { return out; };
    for _ in 0..256 {
        let Some(name_rva) = u32at(data, desc + 12) else { break; };
        let Some(first_thunk) = u32at(data, desc + 16) else { break; };
        if first_thunk == 0 { break; }
        let dll = match rva2off(name_rva) { Some(o) => cstr(data, o), None => break };
        let mut thunk = match rva2off(first_thunk) { Some(o) => o, None => break };
        for _ in 0..4096 {
            let val = if wide { u64at(data, thunk) } else { u32at(data, thunk).map(|v| v as u64) };
            let Some(val) = val else { break; };
            if val == 0 { break; }
            if val & ord_bit == 0 {
                if let Some(n) = rva2off((val as u32) & 0x7fff_ffff) {
                    out.push((dll.clone(), cstr(data, n + 2)));
                }
            }
            thunk += step;
        }
        desc += 20;
    }

    // 延时导入（Delay-Load Import Directory，数据目录第 13 项）。现代程序把
    // 打开/保存文件框的 comdlg32 放在这里，只看常规导入表会漏掉。
    if let Some(delay_rva) = u32at(data, dir_off + 13 * 8) {
        if delay_rva != 0 {
            if let Some(mut d) = rva2off(delay_rva) {
                for _ in 0..64 {
                    let attrs = u32at(data, d).unwrap_or(0);
                    let name_rva = u32at(data, d + 4).unwrap_or(0);
                    let int_rva = u32at(data, d + 16).unwrap_or(0);
                    if name_rva == 0 && int_rva == 0 { break; }
                    // 老格式存的是 VA；这里只处理 RVA 格式（Attributes 位 0）。
                    let (name_off, int_off) = if attrs & 1 == 1 {
                        (rva2off(name_rva), rva2off(int_rva))
                    } else {
                        (None, None)
                    };
                    if let (Some(no), Some(io)) = (name_off, int_off) {
                        let dll = cstr(data, no);
                        let mut thunk = io;
                        for _ in 0..4096 {
                            let val = if wide { u64at(data, thunk) }
                                      else { u32at(data, thunk).map(|v| v as u64) };
                            let Some(val) = val else { break; };
                            if val == 0 { break; }
                            if val & ord_bit == 0 {
                                if let Some(n) = rva2off((val as u32) & 0x7fff_ffff) {
                                    out.push((dll.clone(), cstr(data, n + 2)));
                                }
                            }
                            thunk += step;
                        }
                    }
                    d += 32;
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 选文件夹（系统原生）
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn choose_folder() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW, BIF_NEWDIALOGSTYLE,
        BIF_RETURNONLYFSDIRS,
    };
    unsafe {
        let title: Vec<u16> = "选择要注入的软件文件夹\0".encode_utf16().collect();
        let bi = BROWSEINFOW {
            pszDisplayName: windows::core::PWSTR::null(),
            lpszTitle: windows::core::PCWSTR(title.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() { return None; }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl as *const _));
        if !ok { return None; }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(OsString::from_wide(&buf[..len])))
    }
}

#[cfg(not(windows))]
pub fn choose_folder() -> Option<PathBuf> { None }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_parser_walks_a_real_pe() {
        // 用系统自带的 notepad.exe：只要解出若干导入项就说明表结构走对了。
        let p = Path::new(r"C:\Windows\System32\notepad.exe");
        if !p.is_file() { return; }
        let data = std::fs::read(p).unwrap();
        let imp = imports(&data);
        assert!(!imp.is_empty(), "应该能读出导入表");
        assert!(imp.iter().any(|(d, _)| !d.is_empty()));
    }

    #[test]
    fn rejects_non_pe() {
        assert!(imports(b"not a pe file at all").is_empty());
        assert!(dialog_imports(Path::new(r"C:\Windows\notepad.txt")).is_empty());
    }
}

#[cfg(test)]
mod real_scan_tests {
    #[test]
    fn detects_notepad_as_a_dialog_user() {
        // 记事本确实导入 comdlg32（打开/保存都用它），应被识别为「会弹文件框」。
        let p = std::path::Path::new(r"C:\Windows\System32\notepad.exe");
        if !p.is_file() { return; }
        let hits = super::dialog_imports(p);
        assert!(!hits.is_empty(), "notepad.exe 应被识别：{hits:?}");
        println!("notepad hits: {hits:?}");
        // charmap 不弹文件框，不应被误判
        let cm = std::path::Path::new(r"C:\Windows\System32\charmap.exe");
        if cm.is_file() {
            assert!(super::dialog_imports(cm).is_empty(), "charmap 不该被识别");
        }
    }
}
