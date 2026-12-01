//! Runtime component loader: the executable is only a shell.
//!
//! Filesystem side-effects, media decoding and the plugin host are separate
//! DLLs loaded from the install directory. The media DLL is loaded on first use
//! and released after an idle timeout (the image/SVG decoder stacks are the
//! heaviest optional resident cost).

use libloading::{Library, Symbol};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MEDIA_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

// ---------------------------------------------------------------------------
// Install layout discovery
// ---------------------------------------------------------------------------

pub struct Paths {
    pub root: PathBuf,
    pub assets: PathBuf,
    pub dlls: PathBuf,
}

fn find_assets(dir: &Path) -> Option<PathBuf> {
    if dir.join("assets").join("fluent-color").is_dir()
        || dir.join("assets").join("fonts").is_dir()
    {
        Some(dir.to_path_buf())
    } else {
        None
    }
}

fn workspace_dist() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/ZenFile")
}

fn resolve_paths(
    exe_assets: Option<&Path>,
    cwd_assets: Option<&Path>,
    exe_dir: &Path,
    dist: &Path,
    exe_has_core_dll: bool,
) -> Paths {
    let root = exe_assets
        .or(cwd_assets)
        .unwrap_or(dist)
        .to_path_buf();
    let dlls = if exe_has_core_dll {
        exe_dir.to_path_buf()
    } else {
        dist.to_path_buf()
    };
    Paths { assets: root.join("assets"), dlls, root }
}

pub fn paths() -> &'static Paths {
    static P: OnceLock<Paths> = OnceLock::new();
    P.get_or_init(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let cwd = std::env::current_dir().unwrap_or_else(|_| exe_dir.clone());
        let exe_assets = find_assets(&exe_dir);
        let cwd_assets = if exe_assets.is_some() {
            None
        } else {
            find_assets(&cwd)
        };
        // exe_dir 同时含核心 DLL 与资产时，就是安装后的唯一 dist 运行时根，不是工作区 target 构建目录。
        resolve_paths(
            exe_assets.as_deref(),
            cwd_assets.as_deref(),
            &exe_dir,
            &workspace_dist(),
            exe_dir.join("zenfile_core.dll").exists(),
        )
    })
}

pub fn asset(path: &str) -> PathBuf { paths().assets.join(path) }

pub fn dll_path_pub(name: &str) -> PathBuf { dll_path(name) }

fn dll_path_in(dlls: &Path, name: &str) -> PathBuf {
    // Treat both separator styles as path syntax so a malformed component name
    // can never escape the selected dist directory on Windows.
    let normalized = name.replace('\\', "/");
    let file_name = Path::new(&normalized)
        .file_name()
        .unwrap_or_else(|| OsStr::new("__invalid_dll_name__"));
    dlls.join(file_name)
}

fn dll_path(name: &str) -> PathBuf {
    dll_path_in(&paths().dlls, name)
}

#[cfg(test)]
mod build_path_tests {
    use super::*;

    #[test]
    fn executable_assets_and_dlls_take_priority() {
        let paths = resolve_paths(
            Some(Path::new("C:/install")),
            Some(Path::new("C:/cwd")),
            Path::new("C:/install"),
            Path::new("C:/workspace/dist/ZenFile"),
            true,
        );
        assert_eq!(paths.root, PathBuf::from("C:/install"));
        assert_eq!(paths.assets, PathBuf::from("C:/install/assets"));
        assert_eq!(paths.dlls, PathBuf::from("C:/install"));
    }

    #[test]
    fn cwd_assets_are_second_but_never_supply_dlls() {
        let paths = resolve_paths(
            None,
            Some(Path::new("C:/cwd")),
            Path::new("C:/install"),
            Path::new("C:/workspace/dist/ZenFile"),
            false,
        );
        assert_eq!(paths.root, PathBuf::from("C:/cwd"));
        assert_eq!(paths.assets, PathBuf::from("C:/cwd/assets"));
        assert_eq!(paths.dlls, PathBuf::from("C:/workspace/dist/ZenFile"));
    }

    #[test]
    fn missing_exe_and_cwd_assets_fall_back_to_workspace_dist() {
        let paths = resolve_paths(
            None,
            None,
            Path::new("C:/install"),
            Path::new("C:/workspace/dist/ZenFile"),
            false,
        );
        assert_eq!(paths.root, PathBuf::from("C:/workspace/dist/ZenFile"));
        assert_eq!(paths.assets, PathBuf::from("C:/workspace/dist/ZenFile/assets"));
        assert_eq!(paths.dlls, PathBuf::from("C:/workspace/dist/ZenFile"));
    }

    #[test]
    fn assets_are_not_inherited_from_an_ancestor_directory() {
        let nested = workspace_dist().join("nested/bin");
        assert!(find_assets(&nested).is_none());
    }

    #[test]
    fn dll_path_is_confined_to_the_supplied_dist_directory() {
        let dist = Path::new("C:/workspace/dist/ZenFile");
        for (name, file_name) in [
            ("zenfile_core.dll", "zenfile_core.dll"),
            ("zenfile_media.dll", "zenfile_media.dll"),
            ("missing.dll", "missing.dll"),
            ("../target/debug/zenfile_core.dll", "zenfile_core.dll"),
            (r"..\target\debug\zenfile_core.dll", "zenfile_core.dll"),
            (r"C:\target\zenfile_core.dll", "zenfile_core.dll"),
        ] {
            let path = dll_path_in(dist, name);
            assert_eq!(path.parent(), Some(dist));
            assert_eq!(path.file_name().and_then(|n| n.to_str()), Some(file_name));
            assert!(!path.components().any(|part| part.as_os_str() == "target"));
        }
    }
}

// ---------------------------------------------------------------------------
// C ABI signatures
// ---------------------------------------------------------------------------

type FnU32 = unsafe extern "C" fn() -> u32;
type FnFree = unsafe extern "C" fn(*mut u8, usize);
type FnPath = unsafe extern "C" fn(*const u8, usize) -> i32;
type FnPath2 = unsafe extern "C" fn(*const u8, usize, *const u8, usize) -> i32;
type FnStamp = unsafe extern "C" fn(*const u8, usize, *mut u64, *mut u64) -> i32;
type FnFmt = unsafe extern "C" fn(u64, *mut u8, usize) -> i32;
type FnFmtTime = unsafe extern "C" fn(i64, *mut u8, usize) -> i32;
type FnClassify = unsafe extern "C" fn(*const u8, usize, i32) -> i32;
type FnProbe = unsafe extern "C" fn(*mut u8, usize) -> i32;
type FnDriveSpace = unsafe extern "C" fn(*const u8, usize, *mut u64, *mut u64) -> i32;

type FnShellStatus = unsafe extern "C" fn() -> u32;
type FnShellApply = unsafe extern "C" fn(
    u32, u32, *const u8, usize, *const u8, usize, *const u8, usize,
    *mut u8, usize) -> i32;
type FnShellRestore = unsafe extern "C" fn(*mut u8, usize) -> i32;

type FnOwChoices = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;
type FnOwIcon = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;
type FnReaderBuf = unsafe extern "C" fn(*mut u8, usize) -> i32;
type FnReaderStr = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;
type FnReaderDecode = unsafe extern "C" fn(
    *const u8, usize, *const u8, usize, *mut u8, usize) -> i32;
type FnReaderSave = unsafe extern "C" fn(
    *const u8, usize, *const u8, usize, *const u8, usize, *mut u8, usize) -> i32;
type FnReaderExport = unsafe extern "C" fn(
    *const u8, usize, *const u8, usize, *const u8, usize,
    *const u8, usize, *mut u8, usize) -> i32;
type FnOwBuf = unsafe extern "C" fn(*mut u8, usize) -> i32;
type FnOwDescribe = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;
type FnOwLaunch = unsafe extern "C" fn(
    *const u8, usize, *const u8, usize, *mut u8, usize) -> i32;

type FnIcon = unsafe extern "C" fn(
    *const u8, usize, u32, *mut *mut u8, *mut usize, *mut u32, *mut u32,
) -> i32;
type FnImage = unsafe extern "C" fn(
    *const u8, usize, u32, u32, *mut *mut u8, *mut usize, *mut u32, *mut u32,
    *mut u32, *mut u32,
) -> i32;
type FnText = unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize) -> i32;
type FnVideo = unsafe extern "C" fn(
    *const u8, usize, u32, *mut *mut u8, *mut usize, *mut u32, *mut u32,
) -> i32;

unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    let s: Symbol<T> = lib.get(name).map_err(|e| format!("{e}"))?;
    Ok(*s)
}

// ---------------------------------------------------------------------------
// zenfile_core.dll - always resident, small
// ---------------------------------------------------------------------------

pub struct CoreApi {
    _lib: Library,
    pub copy_file: FnPath2,
    pub create_dir: FnPath,
    pub rename: FnPath2,
    pub remove_file: FnPath,
    pub remove_tree: FnPath,
    pub trash: FnPath,
    pub dir_stamp: FnStamp,
    pub format_size: FnFmt,
    pub format_time: FnFmtTime,
    pub classify: FnClassify,
    pub probe: FnProbe,
    pub drive_space: FnDriveSpace,
    pub version: FnU32,
}

static CORE: OnceLock<Option<CoreApi>> = OnceLock::new();

pub fn core() -> Option<&'static CoreApi> {
    CORE.get_or_init(|| unsafe { load_core().ok() }).as_ref()
}

unsafe fn load_core() -> Result<CoreApi, String> {
    let lib = Library::new(dll_path("zenfile_core.dll")).map_err(|e| format!("{e}"))?;
    let api = CoreApi {
        copy_file: sym(&lib, b"zf_core_copy_file")?,
        create_dir: sym(&lib, b"zf_core_create_dir")?,
        rename: sym(&lib, b"zf_core_rename")?,
        remove_file: sym(&lib, b"zf_core_remove_file")?,
        remove_tree: sym(&lib, b"zf_core_remove_tree")?,
        trash: sym(&lib, b"zf_core_trash")?,
        dir_stamp: sym(&lib, b"zf_core_dir_stamp")?,
        format_size: sym(&lib, b"zf_core_format_size")?,
        format_time: sym(&lib, b"zf_core_format_time")?,
        classify: sym(&lib, b"zf_core_classify")?,
        probe: sym(&lib, b"zf_core_probe")?,
        drive_space: sym(&lib, b"zf_core_drive_space")?,
        version: sym(&lib, b"zf_core_api_version")?,
        _lib: lib,
    };
    Ok(api)
}

pub fn component_versions() -> Vec<(String, String)> {
    let mut v = Vec::new();
    if let Some(c) = core() {
        let mut buf = [0u8; 128];
        let n = unsafe { (c.probe)(buf.as_mut_ptr(), buf.len()) };
        if n > 0 {
            v.push(("核心组件".into(), String::from_utf8_lossy(&buf[..n as usize]).into_owned()));
        }
        v.push(("core ABI".into(), unsafe { (c.version)() }.to_string()));
    }
    if let Some(p) = plugins() {
        v.push(("插件宿主".into(), unsafe { (p.version)() }.to_string()));
    }
    let mut b = [0u8; 128];
    if let Some(p) = plugins() {
        let n = unsafe { (p.probe)(b.as_mut_ptr(), b.len()) };
        if n > 0 {
            v.push(("插件状态".into(), String::from_utf8_lossy(&b[..n as usize]).into_owned()));
        }
    }
    v
}

pub fn format_size(bytes: u64) -> String {
    if let Some(c) = core() {
        let mut buf = [0u8; 64];
        let n = unsafe { (c.format_size)(bytes, buf.as_mut_ptr(), buf.len()) };
        if n >= 0 { return String::from_utf8_lossy(&buf[..n as usize]).into_owned(); }
    }
    zenfile_core::model::format_size(bytes)
}

pub fn format_time(secs: i64) -> String {
    if let Some(c) = core() {
        let mut buf = [0u8; 64];
        let n = unsafe { (c.format_time)(secs, buf.as_mut_ptr(), buf.len()) };
        if n >= 0 { return String::from_utf8_lossy(&buf[..n as usize]).into_owned(); }
    }
    zenfile_core::model::format_time(secs)
}

pub fn dir_stamp(path: &Path) -> Option<(u64, u64)> {
    let bytes = path.to_string_lossy().into_owned();
    let mut a = 0u64;
    let mut b = 0u64;
    let r = unsafe {
        (core()?.dir_stamp)(bytes.as_ptr(), bytes.len(), &mut a, &mut b)
    };
    if r == 0 { Some((a, b)) } else { zenfile_core::fs_stream::dir_stamp(path) }
}

fn io_result(r: i32, what: &str) -> Result<(), String> {
    if r == 0 { Ok(()) } else { Err(format!("{what} 失败 (code {r})")) }
}

fn path_bytes(p: &Path) -> String { p.to_string_lossy().into_owned() }

/// (total, free) bytes of a volume; delegated to zenfile_core.dll.
pub fn drive_space(path: &Path) -> Option<(u64, u64)> {
    let s = path_bytes(path);
    let mut total = 0u64;
    let mut free = 0u64;
    let r = unsafe {
        (core()?.drive_space)(s.as_ptr(), s.len(), &mut total, &mut free)
    };
    if r == 0 && total > 0 { Some((total, free)) } else { None }
}

pub fn core_copy(src: &Path, dst: &Path) -> Result<(), String> {
    let (s, d) = (path_bytes(src), path_bytes(dst));
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.copy_file)(s.as_ptr(), s.len(), d.as_ptr(), d.len()) };
    io_result(r, "复制")
}

pub fn core_rename(src: &Path, dst: &Path) -> Result<(), String> {
    let (s, d) = (path_bytes(src), path_bytes(dst));
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.rename)(s.as_ptr(), s.len(), d.as_ptr(), d.len()) };
    io_result(r, "重命名")
}

pub fn core_create_dir(p: &Path) -> Result<(), String> {
    let s = path_bytes(p);
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.create_dir)(s.as_ptr(), s.len()) };
    io_result(r, "创建目录")
}

pub fn core_remove_file(p: &Path) -> Result<(), String> {
    let s = path_bytes(p);
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.remove_file)(s.as_ptr(), s.len()) };
    io_result(r, "删除文件")
}

pub fn core_remove_tree(p: &Path) -> Result<(), String> {
    let s = path_bytes(p);
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.remove_tree)(s.as_ptr(), s.len()) };
    io_result(r, "删除目录")
}

pub fn core_trash(p: &Path) -> Result<(), String> {
    let s = path_bytes(p);
    let r = unsafe { (core().ok_or("zenfile_core.dll 未加载")?.trash)(s.as_ptr(), s.len()) };
    io_result(r, "移入回收站")
}

// ---------------------------------------------------------------------------
// zenfile_media.dll - loaded on demand, unloaded when idle
// ---------------------------------------------------------------------------

struct MediaApi {
    _lib: Library,
    icon: FnIcon,
    text: FnText,
    free: FnFree,
    version: FnU32,
}

static MEDIA: Mutex<Option<(MediaApi, Instant)>> = Mutex::new(None);

unsafe fn load_media() -> Result<MediaApi, String> {
    let lib = Library::new(dll_path("zenfile_media.dll")).map_err(|e| format!("{e}"))?;
    Ok(MediaApi {
        icon: sym(&lib, b"zf_media_icon_render")?,
        text: sym(&lib, b"zf_media_text_preview")?,
        free: sym(&lib, b"zf_media_free")?,
        version: sym(&lib, b"zf_media_api_version")?,
        _lib: lib,
    })
}

unsafe fn take_buffer(api: &MediaApi, ptr: *mut u8, len: usize) -> Vec<u8> {
    if ptr.is_null() || len == 0 { return Vec::new(); }
    let data = std::slice::from_raw_parts(ptr, len).to_vec();
    (api.free)(ptr, len);
    data
}

/// Returns unpremultiplied RGBA8 plus width/height.
pub fn icon_render(svg: &[u8], px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let mut guard = MEDIA.lock().ok()?;
    if guard.is_none() {
        let api = unsafe { load_media().ok()? };
        *guard = Some((api, Instant::now()));
    }
    let (api, last) = guard.as_mut()?;
    *last = Instant::now();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let r = unsafe { (api.icon)(svg.as_ptr(), svg.len(), px, &mut ptr, &mut len, &mut w, &mut h) };
    if r != 0 { return None; }
    Some((unsafe { take_buffer(api, ptr, len) }, w, h))
}

/// Decode an image and downsample it to the requested rectangle. Opens a
/// PRIVATE DLL handle instead of taking the global `MEDIA` mutex: decoding a
/// 20-60 MP photo holds that lock for hundreds of milliseconds to seconds,
/// which froze the UI thread on its per-frame `media_tick()`. Modelled on
/// `video_preview` / `file_icon`, which already isolate slow Shell calls.
pub fn image_preview(path: &Path, max_w: u32, max_h: u32) -> Option<(Vec<u8>, u32, u32, u32, u32)> {
    let lib = unsafe { Library::new(dll_path("zenfile_media.dll")).ok()? };
    let (f, free): (FnImage, FnFree) = unsafe {
        (sym(&lib, b"zf_media_image_preview").ok()?, sym(&lib, b"zf_media_free").ok()?)
    };
    let bytes = path.to_string_lossy().into_owned();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut ow = 0u32;
    let mut oh = 0u32;
    let r = unsafe {
        f(bytes.as_ptr(), bytes.len(), max_w, max_h,
          &mut ptr, &mut len, &mut w, &mut h, &mut ow, &mut oh)
    };
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        unsafe { free(ptr, len) };
        copy
    };
    drop(lib);
    if let Ok(mut g) = MEDIA.lock() {
        if let Some((_, t)) = g.as_mut() { *t = Instant::now(); }
    }
    if r != 0 || w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((data, w, h, ow, oh))
}

/// Display-sized thumbnail for ANY file type via the Windows Shell provider.
/// Private DLL handle, so a slow Shell codec never blocks UI icon rasterising.
/// `SIIGBF_THUMBNAILONLY` inside the DLL returns a miss for formats Windows
/// cannot thumbnail, letting the caller fall back to its own decoder.
pub fn shell_thumb(path: &Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let lib = unsafe { Library::new(dll_path("zenfile_media.dll")).ok()? };
    let (f, free): (FnVideo, FnFree) = unsafe {
        (sym(&lib, b"zf_media_shell_thumb").ok()?, sym(&lib, b"zf_media_free").ok()?)
    };
    let bytes = path.to_string_lossy().into_owned();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let r = unsafe { f(bytes.as_ptr(), bytes.len(), px, &mut ptr, &mut len, &mut w, &mut h) };
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        unsafe { free(ptr, len) };
        copy
    };
    drop(lib);
    if let Ok(mut g) = MEDIA.lock() {
        if let Some((_, t)) = g.as_mut() { *t = Instant::now(); }
    }
    if r != 0 || w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((data, w, h))
}

/// 插件提供的预览文本（Office 预览插件）。
///
/// 宿主自己的解压/解码链只覆盖图片、文本、视频海报，pptx/xlsx/docx 在没有
/// Office 的机器上拿不到画面；这类由 `zenfile.ooxml` 插件在插件 DLL 里解
/// OOXML 抽出文字，宿主只负责排版。
pub fn plugin_preview_text(path: &Path) -> Option<String> {
    // mini 版没有插件宿主，Office 预览整块不存在，连 DLL 名都不必出现在
    // 二进制里。
    #[cfg(not(feature = "plugins"))]
    {
        let _ = path;
        None
    }
    #[cfg(feature = "plugins")]
    {
    let lib = unsafe { Library::new(dll_path("zenfile_plugins.dll")).ok()? };
    type FnPreview = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;
    let f: FnPreview = unsafe { sym(&lib, b"zf_plugins_preview_text").ok()? };
    let s = path.to_string_lossy().into_owned();
    // 先按 64 KB 试一次，不够（-1）就放大再试；插件侧另有 12k 字符上限。
    for cap in [64 * 1024usize, 256 * 1024] {
        let mut buf = vec![0u8; cap];
        let n = unsafe { f(s.as_ptr(), s.len(), buf.as_mut_ptr(), buf.len()) };
        if n > 0 {
            buf.truncate(n as usize);
            return String::from_utf8(buf).ok();
        }
        if n == -2 { return None; }
    }
    None
    }
}

/// Shell 缩略图，但**保留 alpha**（`.ico` 这类「图在透明底上」的资源用）。
///
/// `shell_thumb` 走的是海报帧那条路，会把 alpha 强制成不透明，透明留白就
/// 变成一圈黑底——`.url` 的封面图必须用这一个。
pub fn alpha_thumb(path: &Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let lib = unsafe { Library::new(dll_path("zenfile_media.dll")).ok()? };
    let (f, free): (FnVideo, FnFree) = unsafe {
        (sym(&lib, b"zf_media_alpha_thumb").ok()?, sym(&lib, b"zf_media_free").ok()?)
    };
    let bytes = path.to_string_lossy().into_owned();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let r = unsafe { f(bytes.as_ptr(), bytes.len(), px, &mut ptr, &mut len, &mut w, &mut h) };
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        unsafe { free(ptr, len) };
        copy
    };
    drop(lib);
    if let Ok(mut g) = MEDIA.lock() {
        if let Some((_, t)) = g.as_mut() { *t = Instant::now(); }
    }
    if r != 0 || w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((data, w, h))
}

/// Video poster frame. Opens a private DLL handle instead of taking the
/// global `MEDIA` mutex: a Shell thumbnail provider can take hundreds of
/// milliseconds, and the UI thread must stay free to rasterise icons.
/// Windows ref-counts the module, so an idle `media_tick()` unload cannot pull
/// the code out from under this call.
pub fn video_preview(path: &Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let lib = unsafe { Library::new(dll_path("zenfile_media.dll")).ok()? };
    let (f, free): (FnVideo, FnFree) = unsafe {
        (sym(&lib, b"zf_media_video_thumb").ok()?, sym(&lib, b"zf_media_free").ok()?)
    };
    let bytes = path.to_string_lossy().into_owned();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let r = unsafe {
        f(bytes.as_ptr(), bytes.len(), px, &mut ptr, &mut len, &mut w, &mut h)
    };
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        unsafe { free(ptr, len) };
        copy
    };
    drop(lib);
    if let Ok(mut g) = MEDIA.lock() {
        if let Some((_, t)) = g.as_mut() { *t = Instant::now(); }
    }
    if r != 0 || w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((data, w, h))
}

/// Real Windows application icon for `.exe` / `.lnk` / `.scr`. Modelled on
/// `video_preview`: opens a PRIVATE DLL handle, resolves `zf_media_file_icon`
/// + `zf_media_free`, copies the returned buffer, frees it, drops the lib, and
///   touches the `MEDIA` idle timestamp. Runs on the single thumbnail worker, so
///   the slow Shell call never blocks the UI thread's icon rasterisation.
pub fn file_icon(path: &Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let lib = unsafe { Library::new(dll_path("zenfile_media.dll")).ok()? };
    let (f, free): (FnVideo, FnFree) = unsafe {
        (sym(&lib, b"zf_media_file_icon").ok()?, sym(&lib, b"zf_media_free").ok()?)
    };
    let bytes = path.to_string_lossy().into_owned();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let r = unsafe {
        f(bytes.as_ptr(), bytes.len(), px, &mut ptr, &mut len, &mut w, &mut h)
    };
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        unsafe { free(ptr, len) };
        copy
    };
    drop(lib);
    if let Ok(mut g) = MEDIA.lock() {
        if let Some((_, t)) = g.as_mut() { *t = Instant::now(); }
    }
    if r != 0 || w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((data, w, h))
}

// ---------------------------------------------------------------------------
// Sequential video frames for a live window background. The DLL keeps the
// Media Foundation reader alive between calls, so this module holds its own
// private Library handle instead of going through the idle-unloading MEDIA
// singleton. Windows ref-counts the same HMODULE, so there is no second copy.
// ---------------------------------------------------------------------------

type FnVideoOpen = unsafe extern "C" fn(*const u8, usize, u32, u32) -> i32;
type FnVideoNext = unsafe extern "C" fn(*mut *mut u8, *mut usize, *mut u32, *mut u32) -> i32;
type FnVideoClose = unsafe extern "C" fn();

struct VideoApi {
    _lib: Library,
    open: FnVideoOpen,
    next: FnVideoNext,
    free: FnFree,
    close: FnVideoClose,
}

fn video_api() -> Option<&'static VideoApi> {
    // A permanently cached handle is intentional: the background thread polls
    // at ~15 Hz, and unloading/reloading the DLL would reset the decoder every
    // frame. Windows keeps one HMODULE for the process.
    static ONCE: OnceLock<Option<VideoApi>> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let lib = Library::new(dll_path("zenfile_media.dll")).ok()?;
        let open: FnVideoOpen = sym(&lib, b"zf_media_video_open").ok()?;
        let next: FnVideoNext = sym(&lib, b"zf_media_video_next").ok()?;
        let free: FnFree = sym(&lib, b"zf_media_free").ok()?;
        let close: FnVideoClose = sym(&lib, b"zf_media_video_close").ok()?;
        Some(VideoApi { _lib: lib, open, next, free, close })
    }).as_ref()
}

/// Open (or switch) the video reader. Returns false when Media Foundation
/// cannot decode the file - the caller then falls back to a still poster.
pub fn video_open(path: &Path, max_w: u32, max_h: u32) -> bool {
    let Some(api) = video_api() else { return false };
    let s = path.to_string_lossy().into_owned();
    unsafe { (api.open)(s.as_bytes().as_ptr(), s.len(), max_w, max_h) == 0 }
}

/// Pull the next RGBA frame. `None` means "no new frame / decode failed".
pub fn video_next() -> Option<(Vec<u8>, u32, u32)> {
    let api = video_api()?;
    unsafe {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0usize;
        let mut w = 0u32;
        let mut h = 0u32;
        if (api.next)(&mut ptr, &mut len, &mut w, &mut h) != 0 { return None; }
        let data = if ptr.is_null() || len == 0 { Vec::new() }
                   else { std::slice::from_raw_parts(ptr, len).to_vec() };
        if !ptr.is_null() { (api.free)(ptr, len); }
        if w == 0 || h == 0 || data.len() < w as usize * h as usize * 4 { return None; }
        Some((data, w, h))
    }
}

pub fn video_close() {
    if let Some(api) = video_api() { unsafe { (api.close)(); } }
}

pub fn text_preview(path: &Path) -> Option<String> {
    let bytes = path.to_string_lossy().into_owned();
    let mut guard = MEDIA.lock().ok()?;
    if guard.is_none() {
        let api = unsafe { load_media().ok()? };
        *guard = Some((api, Instant::now()));
    }
    let (api, last) = guard.as_mut()?;
    *last = Instant::now();
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    let r = unsafe { (api.text)(bytes.as_ptr(), bytes.len(), &mut ptr, &mut len) };
    if r != 0 { return None; }
    let data = unsafe { take_buffer(api, ptr, len) };
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// Drop the media DLL after the idle timeout (FreeLibrary).
pub fn media_tick() -> bool {
    let Ok(mut guard) = MEDIA.lock() else { return false; };
    let idle = guard.as_ref().map(|(_, t)| t.elapsed() >= MEDIA_IDLE_TIMEOUT).unwrap_or(false);
    if idle {
        *guard = None;
        return true;
    }
    false
}

pub fn media_loaded() -> bool {
    MEDIA.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Trim the process working set after the shell has been idle. Committed bytes
/// are unchanged, but idle pages are returned to the OS, which is what the
/// Task Manager "Memory" column reports for a long-running desktop app.
pub fn trim_working_set() -> bool {
    type EmptyWorkingSet = unsafe extern "system" fn(isize) -> i32;
    let lib = match unsafe { Library::new("psapi.dll") } { Ok(l) => l, Err(_) => return false };
    let f: EmptyWorkingSet = match unsafe { lib.get(b"EmptyWorkingSet") } {
        Ok(s) => *s,
        Err(_) => return false,
    };
    // GetCurrentProcess() is the pseudo-handle (HANDLE)-1.
    let ok = unsafe { f(-1) != 0 };
    drop(lib);
    ok
}

pub fn media_version() -> Option<u32> {
    let guard = MEDIA.lock().ok()?;
    Some(unsafe { (guard.as_ref()?.0.version)() })
}

// ---------------------------------------------------------------------------
// zenfile_plugins.dll - tiny, resident, descriptors only
// ---------------------------------------------------------------------------

pub struct PluginsApi {
    _lib: Library,
    pub register: unsafe extern "C" fn(*const u8, usize, i32, usize) -> i32,
    pub count: unsafe extern "C" fn() -> u32,
    pub quota: unsafe extern "C" fn() -> usize,
    pub unload_idle: unsafe extern "C" fn(u64) -> u32,
    pub probe: FnProbe,
    pub version: FnU32,
    // v3 扩展符号。可选解析：旧版 DLL 缺少这些符号时基础插件 ABI 仍可用。
    pub manifests: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub contributions: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub arc_set_sevenzip: Option<unsafe extern "C" fn(*const u8, usize) -> i32>,
    pub arc_caps: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub arc_formats: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub arc_classify: Option<unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32>,
    pub arc_extract: Option<unsafe extern "C" fn(
        *const u8, usize, *const u8, usize, *const u8, usize, *mut u8, usize) -> i32>,
    pub arc_compress: Option<unsafe extern "C" fn(
        *const u8, usize, *const u8, usize, *const u8, usize,
        *const u8, usize, *mut u8, usize) -> i32>,
    pub arc_list: Option<unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32>,
    /// v4：「打开方式」下沉到 DLL 后的可选符号。
    pub ow_choices: Option<FnOwChoices>,
    pub ow_browse: Option<FnOwBuf>,
    pub ow_describe: Option<FnOwDescribe>,
    pub ow_launch: Option<FnOwLaunch>,
    /// v6：exe 真实图标（可选符号，旧组件缺失时回退内置彩色图标）。
    pub ow_icon: Option<FnOwIcon>,
    /// v5：HKCU Shell 接管（可选符号，旧组件缺失时功能关闭）。
    pub shell_status: Option<FnShellStatus>,
    pub shell_apply: Option<FnShellApply>,
    pub shell_restore: Option<FnShellRestore>,
    /// v7：内置文档阅读器插件（可选符号，卸载或旧组件时功能关闭）。
    pub reader_encodings: Option<FnReaderBuf>,
    pub reader_kind: Option<FnReaderStr>,
    pub reader_decode: Option<FnReaderDecode>,
    pub reader_markdown: Option<FnReaderStr>,
    /// v8：实时保存（可选符号）。
    pub reader_save: Option<FnReaderSave>,
    /// v9：导出 PDF / HTML / MD / TXT（可选符号）。
    pub reader_export: Option<FnReaderExport>,
    /// v10：全盘文件名索引插件（可选符号，旧组件缺失时功能关闭）。
    pub idx_set: Option<unsafe extern "C" fn(*const u8, usize, *const u8, usize) -> i32>,
    pub idx_status: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub idx_query: Option<unsafe extern "C" fn(*const u8, usize, i32, *mut u8, usize) -> i32>,
    pub idx_load: Option<unsafe extern "C" fn() -> i32>,
    pub idx_clear: Option<unsafe extern "C" fn() -> i32>,
    /// v10.1：停用插件时释放内存索引（可选符号）。
    pub idx_release: Option<unsafe extern "C" fn() -> i32>,
    pub idx_rebuild: Option<unsafe extern "C" fn() -> i32>,
    pub idx_cancel: Option<unsafe extern "C" fn() -> i32>,
    /// v10.2：某目录子项「状态 + 子树大小」，画列表占用条用（可选符号）。
    pub idx_dir_stats: Option<unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32>,
    /// v11：NTFS 已删除文件恢复插件（可选符号，旧组件缺失时功能关闭）。
    pub recovery_probe: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
    pub recovery_set: Option<unsafe extern "C" fn(*const u8, usize, *const u8, usize) -> i32>,
    pub recovery_scan: Option<unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32>,
    pub recovery_restore:
        Option<unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut u8, usize) -> i32>,
}

#[cfg(feature = "plugins")]
static PLUGINS: OnceLock<Option<PluginsApi>> = OnceLock::new();

pub fn plugins() -> Option<&'static PluginsApi> {
    // mini 版不随包发 zenfile_plugins.dll：连载入尝试都不做，插件宿主
    // 在这个发行版里根本不存在（`dll_path` 也永远不会被查到）。
    #[cfg(not(feature = "plugins"))]
    {
        None
    }
    #[cfg(feature = "plugins")]
    {
        PLUGINS.get_or_init(|| unsafe { load_plugins().ok() }).as_ref()
    }
}

#[cfg(feature = "plugins")]
unsafe fn load_plugins() -> Result<PluginsApi, String> {
    let lib = Library::new(dll_path("zenfile_plugins.dll")).map_err(|e| format!("{e}"))?;
    let api = PluginsApi {
        register: sym(&lib, b"zf_plugins_register")?,
        count: sym(&lib, b"zf_plugins_count")?,
        quota: sym(&lib, b"zf_plugins_memory_quota")?,
        unload_idle: sym(&lib, b"zf_plugins_unload_idle")?,
        probe: sym(&lib, b"zf_plugins_probe")?,
        version: sym(&lib, b"zf_plugins_api_version")?,
        manifests: sym(&lib, b"zf_plugins_manifests_json").ok(),
        contributions: sym(&lib, b"zf_plugins_contributions_json").ok(),
        arc_set_sevenzip: sym(&lib, b"zf_archive_set_sevenzip").ok(),
        arc_caps: sym(&lib, b"zf_archive_capabilities_json").ok(),
        arc_formats: sym(&lib, b"zf_archive_formats_json").ok(),
        arc_classify: sym(&lib, b"zf_archive_classify").ok(),
        arc_extract: sym(&lib, b"zf_archive_extract").ok(),
        arc_compress: sym(&lib, b"zf_archive_compress").ok(),
        arc_list: sym(&lib, b"zf_archive_list").ok(),
        ow_choices: sym(&lib, b"zf_openwith_choices").ok(),
        ow_browse: sym(&lib, b"zf_openwith_browse").ok(),
        ow_describe: sym(&lib, b"zf_openwith_describe").ok(),
        ow_launch: sym(&lib, b"zf_openwith_launch").ok(),
        ow_icon: sym(&lib, b"zf_openwith_icon").ok(),
        shell_status: sym(&lib, b"zf_shellint_status").ok(),
        shell_apply: sym(&lib, b"zf_shellint_apply").ok(),
        shell_restore: sym(&lib, b"zf_shellint_restore").ok(),
        reader_encodings: sym(&lib, b"zf_reader_encodings").ok(),
        reader_kind: sym(&lib, b"zf_reader_kind").ok(),
        reader_decode: sym(&lib, b"zf_reader_decode").ok(),
        reader_markdown: sym(&lib, b"zf_reader_markdown").ok(),
        reader_save: sym(&lib, b"zf_reader_save").ok(),
        reader_export: sym(&lib, b"zf_reader_export").ok(),
        idx_set: sym(&lib, b"zf_index_set").ok(),
        idx_status: sym(&lib, b"zf_index_status").ok(),
        idx_query: sym(&lib, b"zf_index_query").ok(),
        idx_load: sym(&lib, b"zf_index_load").ok(),
        idx_clear: sym(&lib, b"zf_index_clear").ok(),
        idx_release: sym(&lib, b"zf_index_release").ok(),
        idx_rebuild: sym(&lib, b"zf_index_rebuild").ok(),
        idx_cancel: sym(&lib, b"zf_index_cancel").ok(),
        idx_dir_stats: sym(&lib, b"zf_index_dir_stats").ok(),
        recovery_probe: sym(&lib, b"zf_recovery_probe").ok(),
        recovery_set: sym(&lib, b"zf_recovery_set").ok(),
        recovery_scan: sym(&lib, b"zf_recovery_scan").ok(),
        recovery_restore: sym(&lib, b"zf_recovery_restore").ok(),
        _lib: lib,
    };
    for (i, id) in ["builtin.preview", "builtin.context_menu", "builtin.command"].iter().enumerate() {
        (api.register)(id.as_ptr(), id.len(), i as i32, 64 * 1024 * 1024);
    }
    Ok(api)
}

pub fn plugin_count() -> usize {
    plugins().map(|p| unsafe { (p.count)() } as usize).unwrap_or(0)
}

pub fn plugin_quota() -> usize {
    plugins().map(|p| unsafe { (p.quota)() }).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 扩展点 / 压缩包：Rust 侧对 v3 C ABI 的安全封装
// ---------------------------------------------------------------------------

fn call_buf(f: Option<unsafe extern "C" fn(*mut u8, usize) -> i32>,
            cap: usize) -> Option<String> {
    let f = f?;
    let mut buf = vec![0u8; cap];
    let n = unsafe { f(buf.as_mut_ptr(), buf.len()) };
    if n <= 0 || n as usize > buf.len() { return None; }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

fn cstr(buf: &[u8]) -> String {
    let n = buf.iter().position(|&x| x == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

pub fn plugin_manifests_json() -> Option<String> {
    call_buf(plugins().and_then(|p| p.manifests), 1 << 16)
}

pub fn plugin_contributions_json() -> Option<String> {
    call_buf(plugins().and_then(|p| p.contributions), 1 << 16)
}

// ---------------------------------------------------------------------------
// zenfile.index：全盘文件名索引
//
// 变长 JSON 一律走 ow_sized 的「-(所需字节数) 后扩容重试」契约。
// ---------------------------------------------------------------------------

/// 逐项下发一个索引插件设置；返回是否已被 DLL 接受。
pub fn index_set(key: &str, value: &str) -> bool {
    let Some(p) = plugins() else { return false };
    let Some(f) = p.idx_set else { return false };
    let k = key.as_bytes();
    let v = value.as_bytes();
    unsafe { f(k.as_ptr(), k.len(), v.as_ptr(), v.len()) == 0 }
}

/// 把整份插件设置（manifest.settings）下发给 DLL。
pub fn index_push_settings(pairs: &[(String, String)]) {
    for (k, v) in pairs { index_set(k, v); }
}

pub fn index_status() -> Option<String> {
    let f = plugins()?.idx_status?;
    ow_sized(|p, c| unsafe { f(p, c) })
}

/// 某目录的「子项状态 + 子树大小」JSON（`zf_index_dir_stats`，真实契约）。
///
/// ```json
/// {"state":"ready","complete":true,"truncated":false,
///  "items":{"报告.docx":{"s":12345,"k":0,"d":0},
///           "照片":{"s":99887766,"k":0,"d":1}}}
/// ```
///
/// 键序固定（`state`、`complete`、`truncated`、`items`），但解析方**不得依赖
/// 顺序**：宿主按名取字段，未知的顶层 / 子项字段一律忽略（插件以后加字段不该
/// 把整列打成「未收录」）。
///
/// * `state`：`ready|scanning|idle|error`，与 `zf_index_status` 的 `state`
///   同源；
/// * `complete`：当前内存索引是否已完整（= `state == "ready"`）。重建期间内存
///   里仍是上一次已提交的快照，所以 `scanning` 时 `items` 里的 `s` 是「马上
///   要变的值」，但条目本身确实在索引里，`k` 依旧报 0；
/// * `truncated`：`items` 是否被插件侧的上界截断（`DIR_STATS_MAX_ITEMS` =
///   20,000 条，或 `DIR_STATS_MAX_BYTES` = 3 MiB 的字节兜底）。它**只**说明
///   「这张表是前缀」：宿主照画已有条目，被砍掉的尾巴按「缺失」处理，
///   绝不能因此把整个目录降级成「未收录 / 出错」；当前可见目录被截断时，
///   状态栏会多一句非阻塞说明（`App::poll_index_trunc_note`）；
/// * `items`：**只包含索引里真实存在的子项**，key 是子项名（不是路径）。
///   * `s`：文件 = 文件本身字节数；目录 = 整棵子树的文件字节和；
///   * `d`：1 = 目录，0 = 文件（宿主目前不依赖它，用自己的枚举判断）；
///   * `k`：**插件只输出 `0`** —— 出现在 `items` 里就表示「这一条在索引里」，
///     与 `state` 无关（`scanning` 时返回的是上一次已提交的快照）。`1`
///     （索引中）/ `2`（未收录）**不由插件输出**，由宿主推导：`items` 里没有
///     这个名字时，`complete == false && state == "scanning"` → 1（画扫光），
///     其余（`ready|idle|error`）→ 2（只留极淡的轨道）。解析器仍然接受插件
///     未来可能输出的 0/1/2 并原样保留（超出范围夹到 2）。
///
/// 缓冲约定：本接口走 `ow_sized` 的「负长度重试」——
/// 先用 4096 B 缓冲调一次；DLL 写不下时返回 `-(实际需要的字节数)`，宿主按该
/// 值把缓冲扩到**恰好**那么大再调一次（只重试一次，上限 4 MiB，挡住损坏 /
/// 恶意长度）；返回 `>= 0` 即已写入的字节数（按 UTF-8 解码，非法 UTF-8 视为
/// 失败）。`-1` 是插件的通用失败码，不重试。
///
/// 返回 `None` 的情形只有四种：符号缺失（旧版 DLL）、插件返回 `-1`（通用
/// 失败码）、所需缓冲超过 4 MiB 上限、以及内容不是合法 UTF-8。注意「目录不在
/// 索引里 / 索引为空 / 路径非法」**不是** `None` —— 那种情况插件返回的是
/// `{"state":…,"complete":…,"truncated":false,"items":{}}`。调用方拿到 `None`
/// 时整体退回旧画法（文件画纯蓝条、文件夹不画条），不会 panic，也不会把列表
/// 当成错误。
pub fn index_dir_stats(dir: &str) -> Option<String> {
    let f = plugins()?.idx_dir_stats?;
    let b = dir.as_bytes();
    ow_sized(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) })
}

/// `zf_index_dir_stats` 符号是否存在。旧版 DLL 缺这个符号时列表必须整体
/// 退回旧画法（文件夹不画条、文件画纯蓝条），调用方用它避免无谓的调用。
pub fn index_dir_stats_available() -> bool {
    plugins().and_then(|p| p.idx_dir_stats).is_some()
}

/// limit <= 0 表示使用插件设置里的 max_results。
pub fn index_query(q: &str, limit: i32) -> Option<String> {
    let f = plugins()?.idx_query?;
    let b = q.as_bytes();
    ow_sized(|p, c| unsafe { f(b.as_ptr(), b.len(), limit, p, c) })
}

pub fn index_load() -> i32 {
    plugins().and_then(|p| p.idx_load).map(|f| unsafe { f() }).unwrap_or(-1)
}

pub fn index_clear() {
    if let Some(f) = plugins().and_then(|p| p.idx_clear) { unsafe { f(); } }
}

/// 释放索引插件常驻内存，但不删除磁盘快照。
pub fn index_release() {
    if let Some(f) = plugins().and_then(|p| p.idx_release) { unsafe { f(); } }
}

pub fn index_rebuild() -> i32 {
    plugins().and_then(|p| p.idx_rebuild).map(|f| unsafe { f() }).unwrap_or(-1)
}

pub fn index_cancel() {
    if let Some(f) = plugins().and_then(|p| p.idx_cancel) { unsafe { f(); } }
}

pub fn index_available() -> bool {
    plugins().map(|p| p.idx_query.is_some() && p.idx_status.is_some()).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// zenfile.recovery：NTFS 已删除文件恢复插件
// ---------------------------------------------------------------------------

pub fn recovery_available() -> bool {
    plugins().map(|p| p.recovery_scan.is_some() && p.recovery_restore.is_some())
        .unwrap_or(false)
}

pub fn recovery_probe() -> Option<String> {
    call_buf(plugins().and_then(|p| p.recovery_probe), 1 << 12)
}

pub fn recovery_set(key: &str, value: &str) -> bool {
    let Some(p) = plugins() else { return false };
    let Some(f) = p.recovery_set else { return false };
    let k = key.as_bytes();
    let v = value.as_bytes();
    unsafe { f(k.as_ptr(), k.len(), v.as_ptr(), v.len()) == 0 }
}

pub fn recovery_push_settings(pairs: &[(String, String)]) {
    for (k, v) in pairs { recovery_set(k, v); }
}

pub fn recovery_scan(drive: char) -> Option<String> {
    let f = plugins()?.recovery_scan?;
    let b = [drive as u8];
    ow_sized(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) })
}

pub fn recovery_restore(id: &str, dest: &str) -> Option<String> {
    let f = plugins()?.recovery_restore?;
    let a = id.as_bytes();
    let b = dest.as_bytes();
    ow_sized(|p, c| unsafe { f(a.as_ptr(), a.len(), b.as_ptr(), b.len(), p, c) })
}


/// 把设置页里的自定义 7z.exe 路径下发给 DLL；空串恢复自动探测。
pub fn archive_set_sevenzip(path: &str) {
    if let Some(p) = plugins() {
        if let Some(f) = p.arc_set_sevenzip {
            let b = path.as_bytes();
            unsafe { f(b.as_ptr(), b.len()) };
        }
    }
}

pub fn archive_capabilities_json() -> Option<String> {
    call_buf(plugins().and_then(|p| p.arc_caps), 1 << 14)
}

pub fn archive_formats_json() -> Option<String> {
    call_buf(plugins().and_then(|p| p.arc_formats), 1 << 18)
}

/// (0=非压缩包, 1=单卷, 2=分卷首卷, 3=分卷非首卷), 格式名
pub fn archive_classify(path: &Path) -> (i32, String) {
    let Some(p) = plugins() else { return (0, String::new()) };
    let Some(f) = p.arc_classify else { return (0, String::new()) };
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    let mut out = [0u8; 128];
    let code = unsafe { f(b.as_ptr(), b.len(), out.as_mut_ptr(), out.len()) };
    (code, if code > 0 { cstr(&out) } else { String::new() })
}

pub fn archive_extract(src: &Path, dst: &Path, opts: &str) -> Result<usize, String> {
    let p = plugins().ok_or_else(|| "插件组件未加载".to_owned())?;
    let f = p.arc_extract.ok_or_else(|| "压缩包组件不可用".to_owned())?;
    let s = src.to_string_lossy();
    let d = dst.to_string_lossy();
    let mut err = [0u8; 2048];
    let n = unsafe {
        f(s.as_bytes().as_ptr(), s.len(), d.as_bytes().as_ptr(), d.len(),
          opts.as_ptr(), opts.len(), err.as_mut_ptr(), err.len())
    };
    if n < 0 { Err(cstr(&err)) } else { Ok(n as usize) }
}

/// `items` 会以 UTF-8 JSON 字符串数组跨 ABI 传递。
pub fn archive_compress(items: &[PathBuf], dst: &Path, format: &str,
                        opts: &str) -> Result<usize, String> {
    let p = plugins().ok_or_else(|| "插件组件未加载".to_owned())?;
    let f = p.arc_compress.ok_or_else(|| "压缩包组件不可用".to_owned())?;
    let parts: Vec<String> = items.iter().map(|x| {
        format!("\"{}\"", x.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
    }).collect();
    let json = format!("[{}]", parts.join(","));
    let d = dst.to_string_lossy();
    let mut err = [0u8; 2048];
    let n = unsafe {
        f(json.as_ptr(), json.len(), d.as_bytes().as_ptr(), d.len(),
          format.as_ptr(), format.len(), opts.as_ptr(), opts.len(),
          err.as_mut_ptr(), err.len())
    };
    if n < 0 { Err(cstr(&err)) } else { Ok(n as usize) }
}

pub fn archive_list(src: &Path) -> Option<String> {
    let p = plugins()?;
    let f = p.arc_list?;
    let s = src.to_string_lossy();
    // 条目数不固定：先用 1 MiB，DLL 返回负的「所需字节数」时按需扩容。
    // 上限 64 MiB 用于挡住损坏包里的伪造长度。
    let mut cap = 1usize << 20;
    for _ in 0..3 {
        let mut buf = vec![0u8; cap];
        let n = unsafe { f(s.as_bytes().as_ptr(), s.len(), buf.as_mut_ptr(), buf.len()) };
        if n >= 0 && n as usize <= buf.len() {
            return Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned());
        }
        if n < -1 {
            let need = (-n) as usize;
            if need <= 64 << 20 { cap = need + 1024; continue; }
        }
        return None;
    }
    None
}


// ---------------------------------------------------------------------------
// 「打开方式」动态调用层。逻辑与 Win32 代码都在 zenfile_plugins.dll 里，
// 主程序只保留 JSON 解析和数据结构。
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct OpenWithChoice {
    pub name: String,
    pub exe: PathBuf,
    /// 图标语义键，由 UI 层映射成 ColorIcon。
    pub icon: String,
    pub recommended: bool,
}

/// 空间不足时 DLL 返回 -(所需字节数)，这里按大小重试一次。
fn ow_sized_bytes_capped(f: impl Fn(*mut u8, usize) -> i32, cap: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    let mut n = f(buf.as_mut_ptr(), buf.len());
    if n < -1 {
        let need = (-n) as usize;
        if need > cap { return None; }
        buf.resize(need, 0);
        n = f(buf.as_mut_ptr(), buf.len());
    }
    if n < 0 || n as usize > buf.len() { return None; }
    buf.truncate(n as usize);
    Some(buf)
}

fn ow_sized_bytes(f: impl Fn(*mut u8, usize) -> i32) -> Option<Vec<u8>> {
    ow_sized_bytes_capped(f, 4 * 1024 * 1024)
}

fn ow_sized(f: impl Fn(*mut u8, usize) -> i32) -> Option<String> {
    ow_sized_bytes(f).and_then(|b| String::from_utf8(b).ok())
}

fn ow_parse_one(v: &serde_json::Value) -> Option<OpenWithChoice> {
    Some(OpenWithChoice {
        name: v.get("n")?.as_str()?.to_owned(),
        exe: PathBuf::from(v.get("e")?.as_str()?),
        icon: v.get("i").and_then(|x| x.as_str()).unwrap_or("app").to_owned(),
        recommended: v.get("r").and_then(|x| x.as_i64()).unwrap_or(0) != 0,
    })
}

fn ow_parse_list(json: &str) -> Vec<OpenWithChoice> {
    serde_json::from_str::<serde_json::Value>(json).ok()
        .and_then(|v| v.as_array().cloned()).unwrap_or_default()
        .iter().filter_map(ow_parse_one).collect()
}

pub fn openwith_choices(path: &Path) -> Vec<OpenWithChoice> {
    let Some(api) = plugins() else { return Vec::new() };
    let Some(f) = api.ow_choices else { return Vec::new() };
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    match ow_sized(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) }) {
        Some(json) => ow_parse_list(&json),
        None => Vec::new(),
    }
}

pub fn openwith_browse() -> Option<OpenWithChoice> {
    let f = plugins()?.ow_browse?;
    let json = ow_sized(|p, c| unsafe { f(p, c) })?;
    let v: serde_json::Value = serde_json::from_str(&json).ok()?;
    ow_parse_one(&v)
}

pub fn openwith_describe(exe: &Path) -> Option<OpenWithChoice> {
    let f = plugins()?.ow_describe?;
    let s = exe.to_string_lossy();
    let b = s.as_bytes();
    let json = ow_sized(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) })?;
    let v: serde_json::Value = serde_json::from_str(&json).ok()?;
    ow_parse_one(&v)
}

/// exe 的真实应用图标，返回 (宽, 高, RGBA)。DLL 缺符号或提取失败时返回 None，
/// UI 会退回内置的语义彩色图标。
pub fn openwith_icon(exe: &Path) -> Option<(usize, usize, Vec<u8>)> {
    let f = plugins()?.ow_icon?;
    let s = exe.to_string_lossy();
    let b = s.as_bytes();
    let data = ow_sized_bytes(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) })?;
    parse_icon_payload(&data)
}

/// 纯函数：解析 DLL 的「宽 + 高 + RGBA」载荷，坏数据一律拒绝。
fn parse_icon_payload(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    if data.len() < 8 { return None; }
    let w = u32::from_le_bytes(data[0..4].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    // 防御异常载荷：不让一个坏 DLL 把 UI 线程拖进 OOM。
    if w == 0 || h == 0 || w > 256 || h > 256 || data.len() < 8 + w * h * 4 {
        return None;
    }
    Some((w, h, data[8..8 + w * h * 4].to_vec()))
}

pub fn openwith_launch(exe: &Path, file: &Path) -> Result<(), String> {
    let Some(api) = plugins() else { return Err("插件组件未加载".to_owned()) };
    let Some(f) = api.ow_launch else { return Err("组件版本过旧（缺少打开方式）".to_owned()) };
    let e = exe.to_string_lossy();
    let p = file.to_string_lossy();
    let eb = e.as_bytes();
    let pb = p.as_bytes();
    let mut err = vec![0u8; 256];
    let rc = unsafe {
        f(eb.as_ptr(), eb.len(), pb.as_ptr(), pb.len(),
          err.as_mut_ptr(), err.len())
    };
    if rc == 0 { return Ok(()); }
    let n = err.iter().position(|&c| c == 0).unwrap_or(err.len());
    let msg = String::from_utf8_lossy(&err[..n]).into_owned();
    Err(if msg.is_empty() { "无法启动所选应用".to_owned() } else { msg })
}

#[cfg(test)]
mod openwith_abi_tests {
    use super::*;

    #[test]
    fn sized_call_grows_the_buffer() {
        let payload = b"{\"n\":\"x\"}";
        let out = ow_sized(|p, c| {
            if payload.len() > c { return -(payload.len() as i32); }
            unsafe { std::ptr::copy_nonoverlapping(payload.as_ptr(), p, payload.len()); }
            payload.len() as i32
        });
        assert_eq!(out.as_deref(), Some("{\"n\":\"x\"}"));
    }

    #[test]
    fn choice_json_is_parsed() {
        let v = serde_json::json!({
            "n": "记事本", "e": "C:/Windows/notepad.exe",
            "i": "text", "r": 1
        });
        let c = ow_parse_one(&v).unwrap();
        assert_eq!(c.name, "记事本");
        assert_eq!(c.icon, "text");
        assert!(c.recommended);
        assert_eq!(ow_parse_list("[]").len(), 0);
    }

    #[test]
    fn icon_payload_is_parsed_and_validated() {
        let mut b = Vec::new();
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 255, 4, 5, 6, 128]);
        let (w, h, rgba) = parse_icon_payload(&b).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![1, 2, 3, 255, 4, 5, 6, 128]);
        // 截断、零尺寸、超大尺寸都必须拒绝，不能让坏 DLL 把 UI 拖崩。
        assert!(parse_icon_payload(&b[..7]).is_none());
        assert!(parse_icon_payload(&b[..9]).is_none());
        let mut zero = b.clone();
        zero[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_icon_payload(&zero).is_none());
        let mut huge = b.clone();
        huge[0..4].copy_from_slice(&4096u32.to_le_bytes());
        assert!(parse_icon_payload(&huge).is_none());
    }
}


// ---------------------------------------------------------------------------
// HKCU Shell 接管：开关状态、扩展名与图标范围都经 DLL 落到注册表。
// ---------------------------------------------------------------------------

pub const SHELL_FOLDER: u32 = 1 << 0;
pub const SHELL_THISPC: u32 = 1 << 1;
pub const SHELL_LIBRARY: u32 = 1 << 2;
pub const SHELL_ARCHIVE: u32 = 1 << 3;
pub const SHELL_PICKER: u32 = 1 << 4;

/// 「接管文件夹打开」的三条实现路径，与设置页下拉一一对应。
/// 编码进 mask 的第 8-9 位，插件侧用 `folder_mode()` 解出。
pub const FOLDER_MODE_SHIFT: u32 = 8;
pub const FOLDER_MODE_MASK: u32 = 0b11 << FOLDER_MODE_SHIFT;

/// 从 mask 解出文件夹接管方式。bit0 未开 = 关闭。
pub fn folder_mode(mask: u32) -> u8 {
    if mask & SHELL_FOLDER == 0 { return 0; }
    match (mask & FOLDER_MODE_MASK) >> FOLDER_MODE_SHIFT {
        2 => 2,
        3 => 3,
        _ => 1,
    }
}

/// 把文件夹接管方式写回 mask（同时维护 bit0）。
pub fn with_folder_mode(mask: u32, mode: u8) -> u32 {
    let cleared = mask & !(SHELL_FOLDER | FOLDER_MODE_MASK);
    if mode == 0 { return cleared; }
    let m: u32 = match mode { 2 => 2, 3 => 3, _ => 1 };
    cleared | SHELL_FOLDER | (m << FOLDER_MODE_SHIFT)
}

/// 扩展名分组：位 0..4，与设置页的五个开关一一对应。
pub const ASSOC_GROUPS: [(&str, &str); 5] = [
    ("压缩包", "zip,7z,rar,tar,gz,bz2,xz,cab,iso,jar,apk,tgz,zst"),
    ("文档", "txt,md,pdf,doc,docx,xls,xlsx,ppt,pptx,csv,json,xml,log,rtf"),
    ("图片", "png,jpg,jpeg,gif,bmp,webp,svg,tif,tiff,ico,psd"),
    ("音视频", "mp3,mp4,mkv,avi,mov,wav,flac,aac,wmv,webm,m4a"),
    ("代码与其它", "rs,py,js,ts,html,css,c,cpp,h,java,go,sh,ps1,toml,yaml,yml"),
];

pub fn shell_extensions(assoc: u32) -> Vec<String> {
    let mut out = Vec::new();
    for (i, (_, list)) in ASSOC_GROUPS.iter().enumerate() {
        if assoc & (1 << i) != 0 {
            for e in list.split(',') { out.push(e.trim().to_owned()); }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn shellint_status() -> u32 {
    plugins().and_then(|a| a.shell_status)
        .map(|f| unsafe { f() }).unwrap_or(0)
}

pub fn shellint_apply(mask: u32, icon_scope: u8, assoc: u32) -> Result<u32, String> {
    let Some(api) = plugins() else { return Err("组件未加载".to_owned()) };
    let Some(f) = api.shell_apply else {
        return Err("组件版本过旧（缺少系统集成）".to_owned())
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let icon = crate::loader::paths().root.join("zenfile.ico");
    let exts = shell_extensions(assoc).join(",");
    let e = exe.to_string_lossy();
    let i = icon.to_string_lossy();
    let eb = e.as_bytes();
    let ib = i.as_bytes();
    let xb = exts.as_bytes();
    let mut err = vec![0u8; 256];
    let n = unsafe {
        f(mask, icon_scope as u32, xb.as_ptr(), xb.len(),
          eb.as_ptr(), eb.len(), ib.as_ptr(), ib.len(),
          err.as_mut_ptr(), err.len())
    };
    if n < 0 {
        let k = err.iter().position(|&c| c == 0).unwrap_or(err.len());
        return Err(String::from_utf8_lossy(&err[..k]).into_owned());
    }
    Ok(n as u32)
}

pub fn shellint_restore() -> Result<(), String> {
    let Some(api) = plugins() else { return Err("组件未加载".to_owned()) };
    let Some(f) = api.shell_restore else {
        return Err("组件版本过旧（缺少系统集成）".to_owned())
    };
    let mut err = vec![0u8; 256];
    let n = unsafe { f(err.as_mut_ptr(), err.len()) };
    if n < 0 {
        let k = err.iter().position(|&c| c == 0).unwrap_or(err.len());
        return Err(String::from_utf8_lossy(&err[..k]).into_owned());
    }
    Ok(())
}

#[cfg(test)]
mod shell_abi_tests {
    use super::*;

    #[test]
    fn folder_mode_matches_the_plugin_encoding() {
        // 宿主与插件必须对 mask 的 bit8-9 用同一套编码，否则设置页显示的
        // 模式与实际写进注册表的不一致。
        assert_eq!(folder_mode(0), 0);
        for mode in [1u8, 2, 3] {
            let m = with_folder_mode(0, mode);
            assert_ne!(m & SHELL_FOLDER, 0);
            assert_eq!(folder_mode(m), mode);
        }
        // 只有 bit0（老配置）→ 默认动词。
        assert_eq!(folder_mode(SHELL_FOLDER), 1);
        // 关闭要清掉 bit0 与模式位，别的位不动。
        let m = with_folder_mode(SHELL_THISPC, 0);
        assert_eq!(m & SHELL_FOLDER, 0);
        assert_ne!(m & SHELL_THISPC, 0);
    }

    #[test]
    fn assoc_groups_are_partitioned() {
        assert_eq!(shell_extensions(0).len(), 0);
        let all = (1u32 << ASSOC_GROUPS.len()) - 1;
        let exts = shell_extensions(all);
        assert!(exts.contains(&"zip".to_owned()));
        assert!(exts.contains(&"png".to_owned()));
        assert!(exts.contains(&"rs".to_owned()));
        assert_eq!(exts.iter().collect::<std::collections::HashSet<_>>().len(), exts.len());
    }

    #[test]
    fn shell_mask_bits_do_not_overlap() {
        let bits = [SHELL_FOLDER, SHELL_THISPC, SHELL_LIBRARY,
                    SHELL_ARCHIVE, SHELL_PICKER];
        for i in 0..bits.len() {
            for j in i + 1..bits.len() { assert_eq!(bits[i] & bits[j], 0); }
        }
    }
}


// ---------------------------------------------------------------------------
// 内置文档阅读器：编码与 Markdown 结构都由 zenfile_plugins.dll 提供。
// 这些符号全是可选的 —— 插件被禁用/卸载或组件版本旧时，返回空值，
// 宿主会自动回退到「用系统默认程序打开」。
// ---------------------------------------------------------------------------

fn reader_buf(f: impl Fn(*mut u8, usize) -> i32) -> Option<String> {
    // 阅读器上限 4 MiB，但 JSON 转义最多可把内容放大约 6 倍（换行/引号/
    // 控制字符）。通用 ABI 的 4 MiB 上限会把合法的 4 MiB 文档误判成读取
    // 失败，页面只显示「无法读取该文件」；阅读器单独放宽到 32 MiB。
    const READER_ABI_CAP: usize = 32 * 1024 * 1024;
    ow_sized_bytes_capped(f, READER_ABI_CAP).and_then(|b| String::from_utf8(b).ok())
}

#[derive(Clone, Debug)]
pub struct ReaderEncoding {
    pub key: String,
    pub name: String,
}

pub fn reader_encodings() -> Vec<ReaderEncoding> {
    let Some(f) = plugins().and_then(|a| a.reader_encodings) else {
        return Vec::new()
    };
    let Some(json) = reader_buf(|p, c| unsafe { f(p, c) }) else {
        return Vec::new()
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else {
        return Vec::new()
    };
    let Some(arr) = v.as_array() else { return Vec::new() };
    arr.iter().filter_map(|o| Some(ReaderEncoding {
        key: o.get("k")?.as_str()?.to_owned(),
        name: o.get("n")?.as_str()?.to_owned(),
    })).collect()
}

/// "markdown" / "text" / 空串（不由阅读器接管）。
pub fn reader_kind(path: &Path) -> String {
    let Some(f) = plugins().and_then(|a| a.reader_kind) else { return String::new() };
    let b = path.to_string_lossy();
    let s = b.as_bytes();
    reader_buf(|p, c| unsafe { f(s.as_ptr(), s.len(), p, c) }).unwrap_or_default()
}

/// 返回 (解码后的 UTF-8 文本, 实际使用的编码 key)。
pub fn reader_decode(path: &Path, enc: &str) -> Option<(String, String)> {
    let f = plugins()?.reader_decode?;
    let ps = path.to_string_lossy();
    let pb = ps.as_bytes();
    let eb = enc.as_bytes();
    let json = reader_buf(|p, c| unsafe {
        f(pb.as_ptr(), pb.len(), eb.as_ptr(), eb.len(), p, c)
    })?;
    let v: serde_json::Value = serde_json::from_str(&json).ok()?;
    if v.get("error").is_some() { return None; }
    Some((v.get("text")?.as_str()?.to_owned(),
          v.get("enc")?.as_str()?.to_owned()))
}

/// 把编辑缓冲写回原文件，返回实际落盘编码。
pub fn reader_save(path: &Path, text: &str, enc: &str) -> Result<String, String> {
    let Some(f) = plugins().and_then(|a| a.reader_save) else {
        return Err("阅读器组件不支持保存".into());
    };
    let pb = path.to_string_lossy();
    let p = pb.as_bytes();
    let t = text.as_bytes();
    let e = enc.as_bytes();
    let Some(json) = reader_buf(|out, cap| unsafe {
        f(p.as_ptr(), p.len(), t.as_ptr(), t.len(), e.as_ptr(), e.len(), out, cap)
    }) else { return Err("保存接口返回无效数据".into()) };
    let v: serde_json::Value = serde_json::from_str(&json)
        .map_err(|_| "保存接口返回无效 JSON".to_string())?;
    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
        return Err(err.to_owned());
    }
    if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return Err("保存失败".into());
    }
    Ok(v.get("enc").and_then(|x| x.as_str()).unwrap_or(enc).to_owned())
}

/// 导出阅读器文档；返回写入字节数。
pub fn reader_export(text: &str, fmt: &str, out: &Path, doc_dir: &Path)
    -> Result<usize, String> {
    let Some(f) = plugins().and_then(|a| a.reader_export) else {
        return Err("阅读器组件不支持导出".into());
    };
    let t = text.as_bytes();
    let fm = fmt.as_bytes();
    let o = out.to_string_lossy();
    let ob = o.as_bytes();
    let d = doc_dir.to_string_lossy();
    let db = d.as_bytes();
    let Some(json) = reader_buf(|p, c| unsafe {
        f(t.as_ptr(), t.len(), fm.as_ptr(), fm.len(), ob.as_ptr(), ob.len(),
          db.as_ptr(), db.len(), p, c)
    }) else { return Err("导出接口返回无效数据".into()) };
    let v: serde_json::Value = serde_json::from_str(&json)
        .map_err(|_| "导出接口返回无效 JSON".to_string())?;
    if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
        return Err(err.to_owned());
    }
    if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        return Err("导出失败".into());
    }
    Ok(v.get("bytes").and_then(|x| x.as_u64()).unwrap_or(0) as usize)
}

/// Markdown 块结构，供 UI 直接绘制。
pub fn reader_blocks(text: &str) -> Vec<serde_json::Value> {
    let Some(f) = plugins().and_then(|a| a.reader_markdown) else {
        return Vec::new()
    };
    let b = text.as_bytes();
    let Some(json) = reader_buf(|p, c| unsafe { f(b.as_ptr(), b.len(), p, c) }) else {
        return Vec::new()
    };
    serde_json::from_str::<serde_json::Value>(&json).ok()
        .and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

#[cfg(test)]
mod reader_abi_tests {
    use super::*;

    #[test]
    fn reader_block_json_shape_is_understood() {
        let v: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"k":"h","n":2,"s":[{"t":"t","v":"标题"}]},
                {"k":"math","v":"\\frac{a}{b}"}]"#).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["k"], "h");
        assert_eq!(v[1]["v"], "\\frac{a}{b}");
    }

    #[test]
    fn encoding_list_shape_is_understood() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"k":"utf-8","n":"UTF-8"}]"#).unwrap();
        assert_eq!(v[0]["n"], "UTF-8");
    }

    #[test]
    fn reader_buffer_accepts_payloads_larger_than_the_generic_cap() {
        let need = 5 * 1024 * 1024;
        let got = reader_buf(|p, c| {
            if c < need { return -(need as i32); }
            unsafe { std::ptr::write_bytes(p, b'a', need - 1); }
            (need - 1) as i32
        });
        assert_eq!(got.as_deref().map(|s| s.len()), Some(need - 1));
    }

    #[test]
    fn generic_abi_buffer_keeps_its_four_mib_cap() {
        let need = 5 * 1024 * 1024;
        let got = ow_sized_bytes(|_, c| if c < need { -(need as i32) } else { -1 });
        assert!(got.is_none());
    }
}
