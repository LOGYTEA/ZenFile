//! 「打开方式」候选应用发现 / 浏览 / 启动。
//!
//! 这部分只依赖 Win32 注册表与通用对话框，与 egui 无关，因此放在
//! `zenfile_plugins.dll` 里由宿主动态调用，不占用主程序体积。
//! 只读取 HKCU / HKCR，不写系统关联，不需要管理员权限。

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Choice {
    pub name: String,
    pub exe: String,
    /// 图标语义键，宿主映射成自己的彩色图标枚举。
    pub icon: &'static str,
    pub recommended: bool,
}

struct Known {
    exe: &'static str,
    name: &'static str,
    icon: &'static str,
}

const KNOWN: &[Known] = &[
    Known { exe: "notepad.exe", name: "记事本", icon: "text" },
    Known { exe: "mspaint.exe", name: "画图", icon: "paint" },
    Known { exe: "wordpad.exe", name: "写字板", icon: "document" },
    Known { exe: "Code.exe", name: "Visual Studio Code", icon: "code" },
    Known { exe: "notepad++.exe", name: "Notepad++", icon: "code" },
    Known { exe: "msedge.exe", name: "Microsoft Edge", icon: "cloud" },
    Known { exe: "chrome.exe", name: "Google Chrome", icon: "cloud" },
    Known { exe: "firefox.exe", name: "Mozilla Firefox", icon: "cloud" },
    Known { exe: "7zFM.exe", name: "7-Zip 文件管理器", icon: "archive" },
    Known { exe: "vlc.exe", name: "VLC 媒体播放器", icon: "video" },
    Known { exe: "explorer.exe", name: "文件资源管理器", icon: "folder" },
    Known { exe: "powershell.exe", name: "Windows PowerShell", icon: "code" },
    Known { exe: "cmd.exe", name: "命令提示符", icon: "code" },
];

fn known(exe_file: &str) -> Option<&'static Known> {
    let low = exe_file.to_ascii_lowercase();
    KNOWN.iter().find(|k| k.exe.to_ascii_lowercase() == low)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn ext_key(path: &Path) -> String {
    path.extension()
        .map(|x| x.to_string_lossy().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default()
}

fn command_path(cmd: &str) -> Option<PathBuf> {
    let s = cmd.trim();
    if s.is_empty() { return None; }
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(PathBuf::from(&rest[..end]));
    }
    let first = s.split_whitespace().next()?;
    let cut = first.to_ascii_lowercase().find(".exe")
        .map(|i| i + 4).unwrap_or(first.len());
    Some(PathBuf::from(&first[..cut]))
}

pub fn make_choice(exe: &Path) -> Choice {
    let fname = file_name(exe);
    let (name, icon) = match known(&fname) {
        Some(k) => (k.name.to_owned(), k.icon),
        None => {
            let stem = Path::new(&fname).file_stem()
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| fname.clone());
            (stem, "app")
        }
    };
    Choice { name, exe: exe.to_string_lossy().into_owned(), icon, recommended: false }
}

#[cfg(windows)]
mod reg {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    pub fn string(root: HKEY, sub: &str, value: Option<&str>) -> Option<String> {
        unsafe {
            let mut h: HKEY = std::ptr::null_mut();
            let sw = wide(sub);
            if RegOpenKeyExW(root, sw.as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
                return None;
            }
            let vw = value.map(wide);
            let vp = vw.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
            let mut len: u32 = 0;
            let mut ty: u32 = 0;
            let q = RegQueryValueExW(h, vp, std::ptr::null(), &mut ty,
                                     std::ptr::null_mut(), &mut len);
            if q != ERROR_SUCCESS || len == 0 || len > 64 * 1024 {
                RegCloseKey(h);
                return None;
            }
            let mut buf = vec![0u16; (len as usize / 2) + 2];
            let r = RegQueryValueExW(h, vp, std::ptr::null(), &mut ty,
                                     buf.as_mut_ptr() as *mut u8, &mut len);
            RegCloseKey(h);
            if r != ERROR_SUCCESS { return None; }
            Some(from_wide(&buf))
        }
    }

    pub fn values(root: HKEY, sub: &str) -> Vec<String> {
        unsafe {
            let mut h: HKEY = std::ptr::null_mut();
            let sw = wide(sub);
            if RegOpenKeyExW(root, sw.as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
                return Vec::new();
            }
            let mut out = Vec::new();
            for i in 0..64u32 {
                let mut name = vec![0u16; 260];
                let mut nlen: u32 = name.len() as u32;
                let mut ty: u32 = 0;
                let mut vbuf = vec![0u16; 1024];
                let mut vlen: u32 = (vbuf.len() * 2) as u32;
                let r = RegEnumValueW(h, i, name.as_mut_ptr(), &mut nlen,
                                      std::ptr::null(), &mut ty,
                                      vbuf.as_mut_ptr() as *mut u8, &mut vlen);
                if r != ERROR_SUCCESS { break; }
                let s = from_wide(&vbuf);
                if !s.is_empty() { out.push(s); }
            }
            RegCloseKey(h);
            out
        }
    }
}

#[cfg(windows)]
fn resolve_exe(name: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::HKEY_CLASSES_ROOT;
    let key = format!("Applications\\{name}\\shell\\open\\command");
    if let Some(cmd) = reg::string(HKEY_CLASSES_ROOT, &key, None) {
        if let Some(p) = command_path(&cmd) { return Some(expand_env(&p)); }
    }
    let sys = std::env::var_os("WINDIR")
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    for sub in ["System32", ""] {
        let p = if sub.is_empty() { sys.join(name) } else { sys.join(sub).join(name) };
        if p.is_file() { return Some(p); }
    }
    None
}

#[cfg(not(windows))]
fn resolve_exe(_name: &str) -> Option<PathBuf> { None }

fn expand_env(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if !s.contains('%') { return p.to_path_buf(); }
    let mut out = s.to_string();
    for (k, fallback) in [
        ("SystemRoot", r"C:\Windows"), ("WINDIR", r"C:\Windows"),
        ("LOCALAPPDATA", ""), ("APPDATA", ""),
        ("ProgramFiles", r"C:\Program Files"),
        ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
    ] {
        let token = format!("%{k}%");
        let low = out.to_ascii_lowercase();
        let tl = token.to_ascii_lowercase();
        let Some(i) = low.find(&tl) else { continue; };
        let v = std::env::var(k).unwrap_or_else(|_| fallback.to_owned());
        out.replace_range(i..i + token.len(), &v);
    }
    PathBuf::from(out)
}

fn push(out: &mut Vec<Choice>, exe: PathBuf, recommended: bool) {
    let key = file_name(&exe).to_ascii_lowercase();
    if key.is_empty() || out.iter().any(|c| {
        Path::new(&c.exe).file_name()
            .map(|x| x.to_string_lossy().to_ascii_lowercase()) == Some(key.clone())
    }) {
        return;
    }
    let mut c = make_choice(&exe);
    c.recommended = recommended;
    out.push(c);
}

#[cfg(windows)]
fn associated(ext: &str, out: &mut Vec<Choice>) {
    use windows_sys::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
    if ext.is_empty() { return; }
    let list = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\OpenWithList");
    for name in reg::values(HKEY_CURRENT_USER, &list) {
        if let Some(exe) = resolve_exe(name.trim()) { push(out, exe, true); }
    }
    if let Some(cmd) = reg::string(HKEY_CLASSES_ROOT,
                                   &format!(r".{ext}\shell\open\command"), None) {
        if let Some(exe) = command_path(&cmd) { push(out, expand_env(&exe), true); }
    }
    if let Some(prog) = reg::string(HKEY_CLASSES_ROOT, &format!(r".{ext}"), None) {
        if !prog.is_empty() {
            if let Some(cmd) = reg::string(HKEY_CLASSES_ROOT,
                                           &format!(r"{prog}\shell\open\command"), None) {
                if let Some(exe) = command_path(&cmd) { push(out, expand_env(&exe), true); }
            }
        }
    }
}

#[cfg(not(windows))]
fn associated(_ext: &str, _out: &mut Vec<Choice>) {}

/// 这些是系统组件而不是「打开这个文件的应用」。误选它们会把文件
/// 交给 Shell（例如 explorer.exe 打开压缩包窗口、cmd.exe 弹控制台）。
fn is_shell_component(exe: &str) -> bool {
    let n = Path::new(exe).file_name()
        .map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(n.as_str(), "explorer.exe" | "cmd.exe" | "powershell.exe"
        | "pwsh.exe" | "rundll32.exe" | "conhost.exe" | "openwith.exe"
        | "dllhost.exe")
}

/// 按扩展名给出确实能打开该类型的内置应用；不再把整份白名单塞进列表。
fn suitable_known(ext: &str) -> &'static [&'static str] {
    let e = ext.to_ascii_lowercase();
    let a = e.as_str();
    if matches!(a, "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz"
        | "cab" | "iso" | "jar" | "apk" | "tgz" | "zst" | "zipx") {
        return &["7zFM.exe", "WinRAR.exe", "Bandizip.exe"];
    }
    if matches!(a, "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"
        | "svg" | "tif" | "tiff" | "ico" | "psd") {
        return &["mspaint.exe"];
    }
    if matches!(a, "mp3" | "mp4" | "mkv" | "avi" | "mov" | "wav"
        | "flac" | "aac" | "wmv" | "webm" | "m4a") {
        return &["vlc.exe"];
    }
    if matches!(a, "pdf" | "doc" | "docx" | "xls" | "xlsx"
        | "ppt" | "pptx" | "rtf") {
        return &["wordpad.exe"];
    }
    &["notepad.exe", "wordpad.exe", "Code.exe", "notepad++.exe"]
}

pub fn candidates(path: &Path) -> Vec<Choice> {
    let ext = ext_key(path);
    let mut out = Vec::new();
    associated(&ext, &mut out);
    // 即使注册表把系统组件列进 OpenWithList，也不作为打开方式候选。
    out.retain(|c| !is_shell_component(&c.exe));
    for name in suitable_known(&ext) {
        if let Some(exe) = resolve_exe(name) { push(&mut out, exe, false); }
    }
    // 关联很少时给一个通用查看器，保证「切换应用」仍有可用项；正常情况
    // 不额外灌入与类型无关的程序。
    if out.len() < 2 {
        if let Some(exe) = resolve_exe("notepad.exe") { push(&mut out, exe, false); }
    }
    out.truncate(14);
    out
}

/// 原生「选择应用」文件对话框（只选 .exe）。
#[cfg(windows)]
pub fn browse() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        let filter: Vec<u16> = "应用程序 (*.exe)\0*.exe\0所有文件\0*.*\0\0"
            .encode_utf16().collect();
        let title: Vec<u16> = "选择要使用的应用\0".encode_utf16().collect();
        let mut file = vec![0u16; 1024];
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = GetForegroundWindow();
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY;
        if GetOpenFileNameW(&mut ofn) == 0 { return None; }
        let n = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        let s = String::from_utf16_lossy(&file[..n]);
        if s.is_empty() { None } else { Some(PathBuf::from(s)) }
    }
}

#[cfg(not(windows))]
pub fn browse() -> Option<PathBuf> { None }

pub fn launch(exe: &str, file: &str) -> Result<(), String> {
    std::process::Command::new(exe)
        .arg(file)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("无法启动 {exe}：{e}"))
}

// ---------------------------------------------------------------------------
// Narrow JSON surface (no serde in this DLL)
// ---------------------------------------------------------------------------

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn choice_json(c: &Choice) -> String {
    format!("{{\"n\":\"{}\",\"e\":\"{}\",\"i\":\"{}\",\"r\":{}}}",
            esc(&c.name), esc(&c.exe), c.icon,
            if c.recommended { 1 } else { 0 })
}

pub fn choices_json(path: &Path) -> String {
    let parts: Vec<String> = candidates(path).iter().map(choice_json).collect();
    format!("[{}]", parts.join(","))
}

pub fn browse_json() -> String {
    match browse() {
        Some(p) => choice_json(&make_choice(&p)),
        None => "{}".to_owned(),
    }
}

pub fn describe_json(exe: &str) -> String {
    choice_json(&make_choice(Path::new(exe)))
}

// ---------------------------------------------------------------------------
// 真实应用图标：SHGetFileInfoW 拿到 exe 内嵌的 HICON，再导出 32bpp RGBA。
// 宿主按 exe 路径缓存成纹理；拿不到图标时才退回内置的语义彩色图标。
// ---------------------------------------------------------------------------

/// GDI 返回 BGRA 且经常不带 alpha；alpha 全零时改用 1bpp AND mask 还原透明。
fn compose_rgba(w: usize, h: usize, bgra: &[u8], mask: Option<(&[u8], usize)>) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            if i + 3 >= bgra.len() { break; }
            out[i] = bgra[i + 2];
            out[i + 1] = bgra[i + 1];
            out[i + 2] = bgra[i];
            out[i + 3] = if has_alpha {
                bgra[i + 3]
            } else if let Some((bits, stride)) = mask {
                let b = bits.get(y * stride + (x >> 3)).copied().unwrap_or(0);
                if (b >> (7 - (x & 7))) & 1 != 0 { 0 } else { 255 }
            } else {
                255
            };
        }
    }
    out
}

#[cfg(windows)]
fn icon_to_bytes(icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON)
    -> Option<Vec<u8>>
{
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    unsafe {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(icon, &mut ii) == 0 { return None; }
        // 单色图标没有彩色位图，直接交回内置图标，避免把 2 倍高的 mask
        // 位图误当成图像数据。
        if ii.hbmColor.is_null() {
            if !ii.hbmMask.is_null() { DeleteObject(ii.hbmMask); }
            return None;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        let got = GetObjectW(ii.hbmColor, std::mem::size_of::<BITMAP>() as i32,
                             &mut bm as *mut _ as *mut c_void);
        if got <= 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0
            || bm.bmWidth > 256 || bm.bmHeight > 256 {
            DeleteObject(ii.hbmColor);
            if !ii.hbmMask.is_null() { DeleteObject(ii.hbmMask); }
            return None;
        }
        let w = bm.bmWidth as usize;
        let h = bm.bmHeight as usize;
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            DeleteObject(ii.hbmColor);
            if !ii.hbmMask.is_null() { DeleteObject(ii.hbmMask); }
            return None;
        }

        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w as i32;
        bi.bmiHeader.biHeight = -(h as i32); // top-down，免去逐行翻转
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut pixels = vec![0u8; w * h * 4];
        let ok = GetDIBits(dc, ii.hbmColor, 0, h as u32,
                           pixels.as_mut_ptr() as *mut c_void,
                           &mut bi, DIB_RGB_COLORS);
        // AND mask 是 1bpp、高为 2h 的位图；只读上半部分即可。
        let stride = w.div_ceil(32) * 4;
        let mut mi: BITMAPINFO = std::mem::zeroed();
        mi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        mi.bmiHeader.biWidth = w as i32;
        mi.bmiHeader.biHeight = -(h as i32);
        mi.bmiHeader.biPlanes = 1;
        mi.bmiHeader.biBitCount = 1;
        mi.bmiHeader.biCompression = BI_RGB;
        let mut mask_buf = vec![0u8; stride * h];
        let mok = if ii.hbmMask.is_null() { 0 } else {
            GetDIBits(dc, ii.hbmMask, 0, h as u32,
                      mask_buf.as_mut_ptr() as *mut c_void,
                      &mut mi, DIB_RGB_COLORS)
        };
        ReleaseDC(std::ptr::null_mut(), dc);

        let result = if ok == h as i32 {
            let m = if mok == h as i32 { Some((mask_buf.as_slice(), stride)) }
                    else { None };
            let rgba = compose_rgba(w, h, &pixels, m);
            let mut out = Vec::with_capacity(8 + rgba.len());
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            out.extend_from_slice(&rgba);
            Some(out)
        } else {
            None
        };
        DeleteObject(ii.hbmColor);
        if !ii.hbmMask.is_null() { DeleteObject(ii.hbmMask); }
        result
    }
}

/// 输出格式：u32 宽 + u32 高（小端）+ w*h*4 字节 RGBA。
#[cfg(windows)]
pub fn icon_bytes(exe: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    unsafe {
        let path: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sfi: SHFILEINFOW = std::mem::zeroed();
        let rc = SHGetFileInfoW(path.as_ptr(), 0, &mut sfi,
                                std::mem::size_of::<SHFILEINFOW>() as u32,
                                SHGFI_ICON | SHGFI_LARGEICON);
        if rc == 0 || sfi.hIcon.is_null() { return None; }
        let out = icon_to_bytes(sfi.hIcon);
        DestroyIcon(sfi.hIcon);
        out
    }
}

#[cfg(not(windows))]
pub fn icon_bytes(_exe: &str) -> Option<Vec<u8>> { None }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_path_handles_quotes_and_arguments() {
        assert_eq!(command_path(r#""C:\Program Files\App\app.exe" "%1""#).unwrap(),
                   PathBuf::from(r"C:\Program Files\App\app.exe"));
        assert_eq!(command_path(r"C:\Windows\System32\notepad.exe %1").unwrap(),
                   PathBuf::from(r"C:\Windows\System32\notepad.exe"));
        assert!(command_path("   ").is_none());
    }

    #[test]
    fn ext_key_is_lowercase_without_dot() {
        assert_eq!(ext_key(Path::new(r"D:\a\Photo.JPG")), "jpg");
        assert_eq!(ext_key(Path::new(r"D:\a\noext")), "");
    }

    #[test]
    fn duplicate_exe_names_are_dropped() {
        let mut out = Vec::new();
        push(&mut out, PathBuf::from(r"C:\a\notepad.exe"), true);
        push(&mut out, PathBuf::from(r"C:\b\notepad.exe"), false);
        assert_eq!(out.len(), 1);
        assert!(out[0].recommended);
    }

    #[test]
    fn json_escapes_backslashes_and_quotes() {
        let c = Choice { name: "A\"B".into(), exe: r"C:\x\a.exe".into(),
                         icon: "app", recommended: false };
        let j = choice_json(&c);
        assert!(j.contains(r"C:\\x\\a.exe"));
        assert!(j.contains("A\\\"B"));
        assert!(choices_json(Path::new("x.txt")).starts_with('['));
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn rgba_conversion_swaps_b_and_r_and_keeps_alpha() {
        let bgra = [10u8, 20, 30, 200];
        let out = compose_rgba(1, 1, &bgra, None);
        assert_eq!(out, vec![30, 20, 10, 200]);
    }

    #[test]
    fn and_mask_restores_transparency_when_alpha_is_zero() {
        // 2x1：第一像素 AND=1（透明），第二像素 AND=0（不透明）。
        let bgra = [1u8, 2, 3, 0, 4, 5, 6, 0];
        let mask = [0b1000_0000u8, 0, 0, 0]; // stride=4，MSB 对应 x=0
        let out = compose_rgba(2, 1, &bgra, Some((&mask, 4)));
        assert_eq!(out[3], 0);
        assert_eq!(out[7], 255);
        assert_eq!(&out[0..3], &[3, 2, 1]);
    }

    #[test]
    fn icon_bytes_never_panics_on_missing_file() {
        // 不存在的路径由 Shell 给通用图标；任何结果都必须是合法格式或 None。
        if let Some(b) = icon_bytes("C:/definitely/missing/app.exe") {
            assert!(b.len() >= 8);
            let w = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
            let h = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
            assert!(w > 0 && h > 0);
            assert_eq!(b.len(), 8 + w * h * 4);
        }
    }
}

#[cfg(test)]
mod candidate_tests {
    use super::*;

    #[test]
    fn shell_components_are_never_candidates() {
        assert!(is_shell_component(r"C:\Windows\explorer.exe"));
        assert!(is_shell_component(r"C:\Windows\System32\cmd.exe"));
        assert!(is_shell_component("powershell.exe"));
        assert!(!is_shell_component(r"C:\Program Files\Bandizip\Bandizip.exe"));
        for e in ["zip", "txt", "png", "mp4", "pdf", "unknown"] {
            for c in candidates(Path::new(&format!("x.{e}"))) {
                assert!(!is_shell_component(&c.exe), "{e}: {:?}", c.exe);
            }
        }
    }

    #[test]
    fn only_apps_suitable_for_the_type_are_suggested() {
        assert_eq!(suitable_known("ZIP"),
                   &["7zFM.exe", "WinRAR.exe", "Bandizip.exe"]);
        assert_eq!(suitable_known("png"), &["mspaint.exe"]);
        assert_eq!(suitable_known("mp4"), &["vlc.exe"]);
        assert!(suitable_known("txt").contains(&"notepad.exe"));
        assert!(!suitable_known("txt").contains(&"mspaint.exe"));
        assert!(!suitable_known("zip").contains(&"notepad.exe"));
    }
}
