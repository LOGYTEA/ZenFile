#![allow(dead_code)]

//! ZenFile media component (zenfile_media.dll).
//!
//! Colour-icon rasterisation, image downsampling and text-window decoding live
//! here, behind a stable C ABI. The shell loads this DLL on demand and unloads
//! it after an idle timeout, so the image/SVG decoder stacks are not resident
//! while the explorer is idle.

use std::io::Read;

pub const MEDIA_API_VERSION: u32 = 5;
const TEXT_WINDOW: usize = 64 * 1024;
const MAX_EDGE: u32 = 1024;

#[no_mangle]
pub extern "C" fn zf_media_api_version() -> u32 { MEDIA_API_VERSION }

unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || len == 0 || len > 16 * 1024 * 1024 { return None; }
    Some(std::slice::from_raw_parts(ptr, len))
}

unsafe fn path_from(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    let s = std::str::from_utf8(bytes(ptr, len)?).ok()?;
    Some(std::path::PathBuf::from(s))
}

fn alloc(data: Vec<u8>) -> (*mut u8, usize) {
    let len = data.len();
    let ptr = Box::into_raw(data.into_boxed_slice()) as *mut u8;
    (ptr, len)
}

#[no_mangle]
/// Frees a byte buffer returned by this module.
///
/// # Safety
/// If `ptr` is non-null, `ptr` and `len` must exactly describe a live allocation
/// returned by this module, with no outstanding references or other aliases to
/// the allocation. The allocation must remain valid until this call returns.
/// A null `ptr` is a no-op and makes `len` irrelevant.
pub unsafe extern "C" fn zf_media_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() { return; }
    let s = std::slice::from_raw_parts_mut(ptr, len);
    drop(Box::from_raw(s as *mut [u8]));
}

/// Rasterise one Fluent colour SVG to unpremultiplied RGBA8 at `px` x `px`.
///
/// # Safety
/// `svg` must point to at least `svg_len` initialized, readable bytes and remain
/// valid for the duration of the call. `out`, `out_len`, `out_w`, and `out_h`
/// must each be non-null, properly aligned, writable, and non-overlapping. On
/// success, the returned byte allocation must be released with
/// `zf_media_free` using the returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_icon_render(
    svg: *const u8, svg_len: usize, px: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(data) = bytes(svg, svg_len) else { return -1; };
    let Ok(text) = std::str::from_utf8(data) else { return -1; };
    // 256 px: the shell requests 2x supersampled thumbnails, which can reach
    // 192 px in a 200% big-icon view. Clamping to 128 used to break folder
    // compositing (back/front plate size mismatch) and forced a blurry fallback.
    let px = px.clamp(12, 256);
    let opt = usvg::Options::default();
    let Ok(tree) = usvg::Tree::from_str(text, &opt) else { return -2; };
    let src = tree.size();
    let scale = px as f32 / src.width().max(src.height()).max(1.0);
    let Some(mut pixmap) = tiny_skia::Pixmap::new(px, px) else { return -2; };
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let mut rgba = pixmap.data().to_vec();
    unpremultiply(&mut rgba);
    let (ptr, len) = alloc(rgba);
    *out = ptr;
    *out_len = len;
    *out_w = px;
    *out_h = px;
    0
}

/// Decode an image header first, then downsample to the display rectangle.
/// The full-resolution buffer is dropped before this call returns.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out`, `out_len`, `out_w`, and
/// `out_h` must each be non-null, properly aligned, writable, and
/// non-overlapping. `orig_w` and `orig_h` may be null; when non-null, each must
/// be properly aligned, writable, and non-overlapping with the other output
/// pointers. On success, the returned byte allocation must be released with
/// `zf_media_free` using the returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_image_preview(
    path: *const u8, path_len: usize, max_w: u32, max_h: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
    orig_w: *mut u32, orig_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let Ok((ow, oh)) = image::image_dimensions(&p) else { return -2; };
    let max_w = max_w.clamp(16, MAX_EDGE);
    let max_h = max_h.clamp(16, MAX_EDGE);
    let Ok(reader) = image::ImageReader::open(&p) else { return -2; };
    let Ok(reader) = reader.with_guessed_format() else { return -2; };
    let Ok(full) = reader.decode() else { return -2; };
    let small = full.thumbnail(max_w, max_h);
    drop(full);
    let rgba_img = small.to_rgba8();
    let (w, h) = (rgba_img.width(), rgba_img.height());
    let (ptr, len) = alloc(rgba_img.into_raw());
    *out = ptr;
    *out_len = len;
    *out_w = w;
    *out_h = h;
    if !orig_w.is_null() { *orig_w = ow; }
    if !orig_h.is_null() { *orig_h = oh; }
    0
}

/// Video poster frame via the Windows Shell thumbnail provider.
///
/// Returns unpremultiplied RGBA8. This deliberately does NOT reuse the
/// `MEDIA` mutex in the shell: the caller opens a private DLL handle so a
/// slow Shell provider never blocks the UI thread's icon rasterisation.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out`, `out_len`, `out_w`, and
/// `out_h` must each be non-null, properly aligned, writable, and
/// non-overlapping. On Windows, Shell calls using COM must run on the same
/// single-threaded-apartment worker thread; this function initializes COM on
/// that thread on first use. On success, the returned byte allocation must be
/// released with `zf_media_free` using the returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_video_thumb(
    path: *const u8, path_len: usize, px: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let px = px.clamp(16, 256);
    let Some((rgba, w, h)) = shell_video_thumb(&p, px) else { return -2; };
    // Shell providers may hand back the full source frame (e.g. 320x180).
    // Downsample inside this DLL so only a display-sized buffer crosses the
    // ABI, and use a real filter instead of the shell's nearest-neighbour.
    let (rgba, w, h) = downsample(rgba, w, h, px);
    let (ptr, len) = alloc(rgba);
    *out = ptr;
    *out_len = len;
    *out_w = w;
    *out_h = h;
    0
}

/// Real Windows application/icon for `.exe` / `.lnk` / `.scr` files.
///
/// Uses `IShellItemImageFactory` with `SIIGBF_ICONONLY` so the Shell returns the
/// file's own embedded/associated icon (and the shortcut target for `.lnk`)
/// instead of the generic Fluent "App" glyph. Returns unpremultiplied RGBA8
/// with transparency preserved. Like `zf_media_video_thumb`, the caller opens a
/// private DLL handle so a slow Shell provider never blocks the UI thread.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out`, `out_len`, `out_w`, and
/// `out_h` must each be non-null, properly aligned, writable, and
/// non-overlapping. On Windows, Shell calls using COM must run on the same
/// single-threaded-apartment worker thread; this function initializes COM on
/// that thread on first use. On success, the returned byte allocation must be
/// released with `zf_media_free` using the returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_file_icon(
    path: *const u8, path_len: usize, px: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let px = px.clamp(16, 256);
    let Some((rgba, w, h)) = shell_file_icon(&p, px) else { return -2; };
    // The Shell may hand back an icon larger than requested (BIGGERSIZEOK);
    // downsample inside the DLL so only a display-sized buffer crosses the ABI.
    let (rgba, w, h) = downsample(rgba, w, h, px);
    let (ptr, len) = alloc(rgba);
    *out = ptr;
    *out_len = len;
    *out_w = w;
    *out_h = h;
    0
}

fn downsample(rgba: Vec<u8>, w: u32, h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || (w <= max && h <= max) { return (rgba, w, h); }
    let Some(src) = image::RgbaImage::from_raw(w, h, rgba) else { return (Vec::new(), 0, 0); };
    let scale = (max as f32 / w as f32).min(max as f32 / h as f32);
    let nw = (w as f32 * scale).round().max(1.0) as u32;
    let nh = (h as f32 * scale).round().max(1.0) as u32;
    let small = image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle);
    (small.into_raw(), nw, nh)
}

/// Shell COM needs an apartment on the calling thread. Both the video-poster
/// and the app-icon providers run on the same single background thumbnail
/// worker, so one shared initialisation suffices for the whole process.
#[cfg(windows)]
fn ensure_com() {
    use windows::Win32::System::Com::*;
    static COM_INIT: std::sync::Once = std::sync::Once::new();
    COM_INIT.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    });
}

/// Convert a Shell-provided HBITMAP to RGBA8.
///
/// `icon_mode == false`: video poster frames, where GDI did not preserve an
/// alpha channel -> force opaque (the original behaviour).
/// `icon_mode == true`: Shell icons arrive PREMULTIPLIED. Recover the
/// unpremultiplied colours, but if no pixel has a non-zero alpha then GDI
/// dropped the channel entirely and the icon is actually opaque.
#[cfg(windows)]
unsafe fn hbitmap_rgba(
    hbmp: windows::Win32::Graphics::Gdi::HBITMAP,
    icon_mode: bool,
) -> Option<(Vec<u8>, u32, u32)> {
    use std::ffi::c_void;
    use windows::Win32::Graphics::Gdi::*;

    let handle = HGDIOBJ(hbmp.0);

    let mut bm = BITMAP::default();
    let got = GetObjectW(
        handle,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut c_void),
    );
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        let _ = DeleteObject(handle);
        return None;
    }
    let w = bm.bmWidth as u32;
    let h = bm.bmHeight.unsigned_abs();
    if w == 0 || h == 0 || w.saturating_mul(h) > 4_194_304 {
        let _ = DeleteObject(handle);
        return None;
    }

    let hdc = GetDC(None);
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down DIB
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    let lines = GetDIBits(
        hdc, hbmp, 0, h,
        Some(buf.as_mut_ptr() as *mut c_void),
        &mut bmi, DIB_RGB_COLORS,
    );
    let _ = ReleaseDC(None, hdc);
    let _ = DeleteObject(handle);
    if lines == 0 { return None; }

    // GDI gives us BGRA; swap to RGBA.
    for p in buf.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }

    if icon_mode {
        // Shell icons are PREMULTIPLIED. If every alpha byte is zero, GDI did
        // not preserve the channel at all, so the icon is opaque.
        let any_alpha = buf.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
        if !any_alpha {
            for p in buf.as_chunks_mut::<4>().0 { p[3] = 255; }
        } else {
            unpremultiply(&mut buf);
        }
    } else {
        // GDI does not preserve an alpha channel for poster frames.
        for p in buf.as_chunks_mut::<4>().0 { p[3] = 255; }
    }
    Some((buf, w, h))
}

#[cfg(windows)]
fn shell_video_thumb(path: &std::path::Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::*;

    ensure_com();

    unsafe {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let size = SIZE { cx: px as i32, cy: px as i32 };
        // THUMBNAILONLY refuses to silently hand back a generic file icon:
        // when no video decoder/thumbnail provider exists we return a miss and
        // the shell falls back to its normal coloured type icon.
        let flags = SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
        let hbmp = factory.GetImage(size, flags).ok()?;
        hbitmap_rgba(hbmp, false)
    }
}

/// Generic thumbnail for ANY file type at the requested display edge, via the
/// Windows Shell thumbnail provider. `SIIGBF_THUMBNAILONLY` makes unsupported
/// formats return a miss instead of a generic icon. Unlike the in-process
/// image path this asks for a display-sized bitmap, so a 60 MP photo is never
/// fully materialised here; Photoshop / RAW / vector formats work whenever a
/// matching Shell thumbnail handler is installed.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out`, `out_len`, `out_w`, and
/// `out_h` must each be non-null, properly aligned, writable, and
/// non-overlapping. On Windows, Shell calls using COM must run on the same
/// single-threaded-apartment worker thread; this function initializes COM on
/// that thread on first use. On success, the returned byte allocation must be
/// released with `zf_media_free` using the returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_shell_thumb(
    path: *const u8, path_len: usize, px: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let Some((rgba, w, h)) = shell_video_thumb(&p, px.clamp(16, MAX_EDGE)) else { return -2; };
    let (ptr, len) = alloc(rgba);
    *out = ptr;
    *out_len = len;
    *out_w = w;
    *out_h = h;
    0
}

/// Real application icon for `.exe` / `.lnk` / `.scr` via the Shell.
#[cfg(windows)]
fn shell_file_icon(path: &std::path::Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::*;

    ensure_com();

    unsafe {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let size = SIZE { cx: px as i32, cy: px as i32 };
        // ICONONLY forces the file's own embedded/associated icon (and the
        // shortcut target for .lnk) rather than a thumbnail or generic glyph.
        // RESIZETOFIT + BIGGERSIZEOK let the Shell hand back its best larger
        // raster; downsample() trims it to px afterwards.
        let flags = SIIGBF_RESIZETOFIT | SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK;
        let hbmp = factory.GetImage(size, flags).ok()?;
        hbitmap_rgba(hbmp, true)
    }
}

/// Same Shell thumbnail provider, but the alpha channel is PRESERVED.
///
/// `zf_media_shell_thumb` forces every pixel opaque because video poster
/// frames have no alpha; for `.ico` artwork that turns the transparent margin
/// into a solid black frame. Anything that is artwork-on-transparency must use
/// this one instead.
#[cfg(windows)]
fn shell_alpha_thumb(path: &std::path::Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::*;

    ensure_com();

    unsafe {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let size = SIZE { cx: px as i32, cy: px as i32 };
        let flags = SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
        let hbmp = factory.GetImage(size, flags).ok()?;
        hbitmap_rgba(hbmp, true)
    }
}

#[no_mangle]
/// Shell thumbnail for artwork whose transparency must be preserved.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out`, `out_len`, `out_w`, and
/// `out_h` must each be non-null, properly aligned, writable, and
/// non-overlapping. On Windows, Shell calls using COM must run on the same
/// single-threaded-apartment worker thread; this function initializes COM on
/// that thread on first use. On success, the returned byte allocation must be
/// released with `zf_media_free` using the returned length.
pub unsafe extern "C" fn zf_media_alpha_thumb(
    path: *const u8, path_len: usize, px: u32,
    out: *mut *mut u8, out_len: *mut usize, out_w: *mut u32, out_h: *mut u32,
) -> i32 {
    if out.is_null() || out_len.is_null() || out_w.is_null() || out_h.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let Some((rgba, w, h)) = shell_alpha_thumb(&p, px.clamp(16, MAX_EDGE)) else { return -2; };
    let (ptr, len) = alloc(rgba);
    *out = ptr;
    *out_len = len;
    *out_w = w;
    *out_h = h;
    0
}

#[cfg(not(windows))]
fn shell_video_thumb(_path: &std::path::Path, _px: u32) -> Option<(Vec<u8>, u32, u32)> { None }

#[cfg(not(windows))]
fn shell_alpha_thumb(_path: &std::path::Path, _px: u32) -> Option<(Vec<u8>, u32, u32)> { None }

#[cfg(not(windows))]
fn shell_file_icon(_path: &std::path::Path, _px: u32) -> Option<(Vec<u8>, u32, u32)> { None }

/// Bounded text window via a read-only mmap (fallback: chunked read).
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. `out` and `out_len` must each be
/// non-null, properly aligned, writable, and non-overlapping. On success, the
/// returned byte allocation must be released with `zf_media_free` using the
/// returned length.
#[no_mangle]
pub unsafe extern "C" fn zf_media_text_preview(
    path: *const u8, path_len: usize,
    out: *mut *mut u8, out_len: *mut usize,
) -> i32 {
    if out.is_null() || out_len.is_null() { return -1; }
    let Some(p) = path_from(path, path_len) else { return -1; };
    let Ok(file) = std::fs::File::open(&p) else { return -2; };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        let (ptr, n) = alloc(Vec::new());
        *out = ptr; *out_len = n; return 0;
    }
    let take = (len as usize).min(TEXT_WINDOW);
    let mut buf = vec![0u8; take];
    let mapped = memmap2::MmapOptions::new().len(take).map(&file);
    match mapped {
        Ok(m) => { buf.copy_from_slice(&m[..take]); drop(m); }
        Err(_) => {
            let mut f = match std::fs::File::open(&p) { Ok(f) => f, Err(_) => return -2 };
            let n = f.read(&mut buf).unwrap_or(0);
            buf.truncate(n);
        }
    }
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if s.len() > 8 * 1024 { s.truncate(8 * 1024); }
    let (ptr, n) = alloc(s.into_bytes());
    *out = ptr;
    *out_len = n;
    0
}

fn unpremultiply(rgba: &mut [u8]) {
    for c in rgba.as_chunks_mut::<4>().0 {
        let a = c[3] as u32;
        if a == 0 { c[0] = 0; c[1] = 0; c[2] = 0; continue; }
        if a != 255 {
            c[0] = (c[0] as u32 * 255 / a).min(255) as u8;
            c[1] = (c[1] as u32 * 255 / a).min(255) as u8;
            c[2] = (c[2] as u32 * 255 / a).min(255) as u8;
        }
    }
}

// ---------------------------------------------------------------------------
// Video background: sequential RGB32 frames via Media Foundation SourceReader.
// The shell pulls frames from its own worker thread; no offscreen GL buffer and
// no ffmpeg dependency. Reopening on end-of-stream gives a seamless loop.
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod video_bg {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Media::MediaFoundation::*;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fmt { Rgb32, Rgb24, Nv12, I420, Yuy2 }

    struct Reader {
        path: PathBuf,
        reader: IMFSourceReader,
        w: u32,
        h: u32,
        stride: i32,
        fmt: Fmt,
        max_w: u32,
        max_h: u32,
    }
    // COM interfaces are apartment-agnostic here: every call stays on the one
    // worker thread that owns this state.
    unsafe impl Send for Reader {}

    // MFStartup is reference-counted and process-wide. Starting it once and
    // never shutting it down keeps COM alive for the lifetime of the DLL; the
    // earlier paired MFShutdown ran BEFORE the reader's COM Release and caused
    // an access violation when switching / looping a video.
    static MF_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();

    static STATE: Mutex<Option<Reader>> = Mutex::new(None);
    static LAST_ERROR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static LAST_SUBTYPE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    use std::sync::atomic::Ordering;
    fn fail(code: i32) -> Option<Reader> {
        LAST_ERROR.store(code, Ordering::Relaxed);
        None
    }
    pub fn last_error() -> i32 { LAST_ERROR.load(Ordering::Relaxed) }
    pub fn last_subtype() -> u32 { LAST_SUBTYPE.load(Ordering::Relaxed) }

    fn fmt_of(sub: windows::core::GUID) -> Option<Fmt> {
        if sub == MFVideoFormat_RGB32 || sub == MFVideoFormat_ARGB32 { Some(Fmt::Rgb32) }
        else if sub == MFVideoFormat_RGB24 { Some(Fmt::Rgb24) }
        else if sub == MFVideoFormat_NV12 { Some(Fmt::Nv12) }
        else if sub == MFVideoFormat_I420 || sub == MFVideoFormat_IYUV { Some(Fmt::I420) }
        else if sub == MFVideoFormat_YUY2 { Some(Fmt::Yuy2) }
        else { None }
    }

    unsafe fn open(path: &str, max_w: u32, max_h: u32) -> Option<Reader> {
        LAST_ERROR.store(0, Ordering::Relaxed);
        MF_ONCE.get_or_init(|| unsafe { let _ = MFStartup(MF_VERSION, 0); });
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let reader = match MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) {
            Ok(r) => r,
            Err(_) => return fail(-11),
        };
        if reader.SetStreamSelection(STREAM, true).is_err() { return fail(-12); }
        // `GetCurrentMediaType` reports the COMPRESSED source subtype (H264).
        // First look for an uncompressed native output type; if the decoder
        // exposes none, build a COMPLETE RGB32 output type (frame size, rate,
        // PAR and interlace mode) so the Source Reader inserts a decoder.
        let native = reader.GetNativeMediaType(STREAM, 0).ok();
        let mut fmt = None;
        let mut chosen: Option<IMFMediaType> = None;
        for idx in 0..24u32 {
            let Ok(nt) = reader.GetNativeMediaType(STREAM, idx) else { break };
            let Ok(major) = nt.GetGUID(&MF_MT_MAJOR_TYPE) else { continue };
            if major != MFMediaType_Video { continue; }
            let Ok(sub) = nt.GetGUID(&MF_MT_SUBTYPE) else { continue };
            LAST_SUBTYPE.store(sub.data1, Ordering::Relaxed);
            if let Some(f) = fmt_of(sub) { fmt = Some(f); chosen = Some(nt); break; }
        }
        if fmt.is_none() {
            let src = match &native { Some(v) => v, None => return fail(-20) };
            let size = src.GetUINT64(&MF_MT_FRAME_SIZE).ok();
            let rate = src.GetUINT64(&MF_MT_FRAME_RATE).ok();
            let par = src.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).ok();
            for (sub, f) in [(MFVideoFormat_RGB32, Fmt::Rgb32),
                             (MFVideoFormat_NV12, Fmt::Nv12),
                             (MFVideoFormat_YUY2, Fmt::Yuy2)] {
                let Ok(mt) = MFCreateMediaType() else { continue };
                if mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_err() { continue; }
                if mt.SetGUID(&MF_MT_SUBTYPE, &sub).is_err() { continue; }
                let _ = mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
                if let Some(v) = size { let _ = mt.SetUINT64(&MF_MT_FRAME_SIZE, v); }
                if let Some(v) = rate { let _ = mt.SetUINT64(&MF_MT_FRAME_RATE, v); }
                if let Some(v) = par { let _ = mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, v); }
                if reader.SetCurrentMediaType(STREAM, None, &mt).is_ok() {
                    LAST_SUBTYPE.store(sub.data1, Ordering::Relaxed);
                    fmt = Some(f);
                    break;
                }
            }
        }
        let fmt = match fmt { Some(f) => f, None => return fail(-20) };
        if let Some(nt) = &chosen {
            if reader.SetCurrentMediaType(STREAM, None, nt).is_err() { return fail(-16); }
        }
        let cur = match reader.GetCurrentMediaType(STREAM) { Ok(v) => v, Err(_) => return fail(-17) };
        let sub = cur.GetGUID(&MF_MT_SUBTYPE).unwrap_or(MFVideoFormat_RGB32);
        // The negotiated type may differ from what we requested; keep the
        // converter in sync with the ACTUAL output subtype.
        let fmt = fmt_of(sub).unwrap_or(fmt);
        LAST_SUBTYPE.store(sub.data1, Ordering::Relaxed);
        let size = match cur.GetUINT64(&MF_MT_FRAME_SIZE) { Ok(v) => v, Err(_) => return fail(-18) };
        let w = (size >> 32) as u32;
        let h = (size & 0xffff_ffff) as u32;
        let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w * 4) as i32;
        if w == 0 || h == 0 { return fail(-19); }
        Some(Reader {
            path: PathBuf::from(path), reader, w, h, stride, fmt,
            max_w: max_w.clamp(64, 1024), max_h: max_h.clamp(64, 1024),
        })
    }

    fn clamp8(v: i32) -> u8 { v.clamp(0, 255) as u8 }

    /// BT.601 YUV -> RGB, used by the YUV subtypes.
    fn yuv(y: i32, u: i32, v: i32) -> (u8, u8, u8) {
        let c = y - 16;
        let d = u - 128;
        let e = v - 128;
        (clamp8((298 * c + 409 * e + 128) >> 8),
         clamp8((298 * c - 100 * d - 208 * e + 128) >> 8),
         clamp8((298 * c + 516 * d + 128) >> 8))
    }

    /// One source pixel, in RGB, for the reader's native subtype.
    fn pixel(r: &Reader, data: &[u8], sx: usize, sy: usize, row: usize,
             bottom_up: bool) -> (u8, u8, u8) {
        let h = r.h as usize;
        let y = if bottom_up { h - 1 - sy } else { sy };
        match r.fmt {
            Fmt::Rgb32 => {
                let i = y * row + sx * 4;
                if i + 3 > data.len() { return (0, 0, 0); }
                (data[i + 2], data[i + 1], data[i])
            }
            Fmt::Rgb24 => {
                let i = y * row + sx * 3;
                if i + 2 > data.len() { return (0, 0, 0); }
                (data[i + 2], data[i + 1], data[i])
            }
            Fmt::Yuy2 => {
                let i = y * row + (sx / 2) * 4;
                if i + 3 > data.len() { return (0, 0, 0); }
                yuv(data[i + (sx % 2) * 2] as i32, data[i + 1] as i32, data[i + 3] as i32)
            }
            Fmt::Nv12 => {
                let yy = y * row + sx;
                let uv_base = row * h;
                let ui = uv_base + (sy / 2) * row + (sx / 2) * 2;
                if yy >= data.len() || ui + 1 >= data.len() { return (0, 0, 0); }
                yuv(data[yy] as i32, data[ui] as i32, data[ui + 1] as i32)
            }
            Fmt::I420 => {
                let yy = y * row + sx;
                let uv_base = row * h;
                let half_row = row / 2;
                let uv = (sy / 2) * half_row + sx / 2;
                let ui = uv_base + uv;
                let vi = ui + half_row * (h / 2);
                if yy >= data.len() || ui >= data.len() || vi >= data.len() { return (0, 0, 0); }
                yuv(data[yy] as i32, data[ui] as i32, data[vi] as i32)
            }
        }
    }

    /// Bytes per Y row for the negotiated subtype. `MF_MT_DEFAULT_STRIDE`
    /// can still describe the source's compressed/RGB layout even after we
    /// negotiate NV12, so planar formats use their own geometry instead.
    fn row_bytes(r: &Reader, data_len: usize) -> Option<(usize, bool)> {
        let w = r.w as usize;
        let h = r.h as usize;
        let (row, bottom_up) = match r.fmt {
            Fmt::Rgb32 => {
                let s = r.stride.unsigned_abs() as usize;
                ((if s >= w * 4 { s } else { w * 4 }), r.stride < 0)
            }
            Fmt::Rgb24 => (w * 3, r.stride < 0),
            Fmt::Yuy2 => (w * 2, false),
            Fmt::Nv12 | Fmt::I420 => (w, false),
        };
        let need = match r.fmt {
            Fmt::Nv12 | Fmt::I420 => row * h * 3 / 2,
            _ => row * h,
        };
        if row == 0 || data_len < need { return None; }
        Some((row, bottom_up))
    }

    /// Nearest-neighbour downscale + colour conversion into packed RGBA.
    fn frame(r: &Reader, data: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
        let (row, bottom_up) = row_bytes(r, data.len())?;
        let scale = (r.w as f32 / r.max_w as f32)
            .max(r.h as f32 / r.max_h as f32)
            .max(1.0);
        let ow = ((r.w as f32 / scale).round() as u32).max(1);
        let oh = ((r.h as f32 / scale).round() as u32).max(1);
        let mut out = vec![0u8; (ow as usize) * (oh as usize) * 4];
        for oy in 0..oh as usize {
            let sy = ((oy as f32 * scale) as usize).min(r.h as usize - 1);
            for ox in 0..ow as usize {
                let sx = ((ox as f32 * scale) as usize).min(r.w as usize - 1);
                let (cr, cg, cb) = pixel(r, data, sx, sy, row, bottom_up);
                let o = (oy * ow as usize + ox) * 4;
                out[o] = cr; out[o + 1] = cg; out[o + 2] = cb; out[o + 3] = 255;
            }
        }
        Some((out, ow, oh))
    }

    fn read(r: &Reader) -> Option<(Vec<u8>, u32, u32)> {
        unsafe {
            let mut idx = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample: Option<IMFSample> = None;
            r.reader.ReadSample(STREAM, 0, Some(&mut idx), Some(&mut flags),
                                Some(&mut ts), Some(&mut sample)).ok()?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { return None; }
            let sample = sample?;
            let buf = sample.ConvertToContiguousBuffer().ok()?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut cur = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut cur)).ok()?;
            let len = cur as usize;
            let data = if ptr.is_null() { Vec::new() }
                       else { std::slice::from_raw_parts(ptr, len).to_vec() };
            let _ = buf.Unlock();
            frame(r, &data)
        }
    }

    /// Returns unpremultiplied RGBA8 plus width/height for the next frame.
    pub fn next() -> Option<(Vec<u8>, u32, u32)> {
        let mut g = STATE.lock().ok()?;
        if g.is_none() { return None; }
        if let Some(r) = g.as_ref() {
            if let Some(f) = read(r) { return Some(f); }
        }
        // End of stream (or a transient decode error): restart the loop from
        // the beginning without leaking the old COM reader.
        let (path, mw, mh) = {
            let r = g.as_ref()?;
            (r.path.clone(), r.max_w, r.max_h)
        };
        *g = None;
        drop(g);
        let mut g2 = STATE.lock().ok()?;
        let reopened = unsafe { open(&path.to_string_lossy(), mw, mh) };
        if let Some(r) = reopened {
            let f = read(&r);
            *g2 = Some(r);
            f
        } else { None }
    }

    pub fn start(path: &str, max_w: u32, max_h: u32) -> bool {
        let mut g = match STATE.lock() { Ok(g) => g, Err(_) => return false };
        if let Some(r) = g.as_ref() {
            if r.path == *path { return true; }
        }
        *g = None;
        *g = unsafe { open(path, max_w, max_h) };
        g.is_some()
    }

    pub fn stop() {
        if let Ok(mut g) = STATE.lock() { *g = None; }
    }
}

#[no_mangle]
/// Opens the background video reader and starts Media Foundation on first use.
///
/// # Safety
/// `path` must point to at least `path_len` initialized, readable bytes and
/// remain valid for the duration of the call. On Windows,
/// `zf_media_video_open`, `zf_media_video_next`, and `zf_media_video_close` must
/// be called from the same worker thread because the Media Foundation reader
/// is apartment-bound; this function performs `MFStartup` internally on first
/// use. The reader remains owned by this module until it is closed or replaced.
pub unsafe extern "C" fn zf_media_video_open(
    path: *const u8, path_len: usize, max_w: u32, max_h: u32,
) -> i32 {
    #[cfg(windows)]
    {
        let Some(b) = bytes(path, path_len) else { return -1 };
        let Ok(s) = std::str::from_utf8(b) else { return -1 };
        if video_bg::start(s, max_w, max_h) { 0 } else { -2 }
    }
    #[cfg(not(windows))]
    { let _ = (path, path_len, max_w, max_h); -1 }
}

#[no_mangle]
/// Reads the next packed RGBA8 video frame from the background reader.
///
/// # Safety
/// `out`, `out_len`, `w`, and `h` must each be non-null, properly aligned,
/// writable, and non-overlapping. On Windows, this function must be called from
/// the same worker thread that successfully called `zf_media_video_open`, and
/// that reader must not have been closed or replaced concurrently. On success,
/// the returned byte allocation must be released with `zf_media_free` using the
/// returned length.
pub unsafe extern "C" fn zf_media_video_next(
    out: *mut *mut u8, out_len: *mut usize, w: *mut u32, h: *mut u32,
) -> i32 {
    #[cfg(windows)]
    {
        if out.is_null() || out_len.is_null() || w.is_null() || h.is_null() { return -1; }
        let Some((data, fw, fh)) = video_bg::next() else { return -2 };
        let (ptr, len) = alloc(data);
        *out = ptr;
        *out_len = len;
        *w = fw;
        *h = fh;
        0
    }
    #[cfg(not(windows))]
    { let _ = (out, out_len, w, h); -1 }
}

#[no_mangle]
/// Closes and releases the background video reader.
///
/// # Safety
/// On Windows, this function must be called from the same worker thread that
/// called `zf_media_video_open`, and no frame read may be in progress on that
/// reader when the reader is closed.
pub unsafe extern "C" fn zf_media_video_close() {
    #[cfg(windows)]
    { video_bg::stop(); }
}

/// Last detailed failure code from `zf_media_video_open` (0 = none).
///
/// # Safety
/// This function only reads a process-wide atomic status value and has no
/// pointer, handle, callback, or platform-initialization preconditions.
#[no_mangle]
pub unsafe extern "C" fn zf_media_video_last_error() -> i32 {
    #[cfg(windows)]
    { video_bg::last_error()}
    #[cfg(not(windows))]
    { 0 }
}

/// FOURCC (GUID.data1) of the decoder's native output subtype.
///
/// # Safety
/// This function only reads a process-wide atomic status value and has no
/// pointer, handle, callback, or platform-initialization preconditions.
#[no_mangle]
pub unsafe extern "C" fn zf_media_video_subtype() -> u32 {
    #[cfg(windows)]
    { video_bg::last_subtype()}
    #[cfg(not(windows))]
    { 0 }
}

#[cfg(test)]
mod ico_probe_tests {
    use std::path::Path;

    /// 探针：系统缩略图解码器能不能读出 .ico 里的实际图像。
    /// 本机没有这类文件时直接跳过，不会让 CI 变红。
    #[test]
    fn shell_thumbnail_decodes_a_png_compressed_ico() {
        let p = Path::new(r"D:\Game\steam\steam\games\d5a27e94a9d8c518e0ccecc9e651bcd8c786ad8d.ico");
        if !p.is_file() { return; }
        let got = super::shell_alpha_thumb(p, 64);
        let (b, w, h) = got.expect("Shell 缩略图对 PNG 压缩的 .ico 返回空");
        let clear = b.as_chunks::<4>().0.iter().filter(|p| p[3] < 8).count();
        println!("ico thumb: {} bytes {w}x{h}, 透明像素 {clear}", b.len());
        // 统计可见区域的外接框，判断「黑边」是透明留白还是图本身的黑底
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
        let mut dark = 0usize;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if b[i + 3] > 8 {
                    x0 = x0.min(x); y0 = y0.min(y);
                    x1 = x1.max(x); y1 = y1.max(y);
                    if b[i] < 12 && b[i + 1] < 12 && b[i + 2] < 12 { dark += 1; }
                }
            }
        }
        println!("可见区域 {x0},{y0} - {x1},{y1}（画布 {w}x{h}），深色像素 {dark}");
        // 必须保留透明通道：全不透明说明 alpha 被丢掉，四角会变成一片黑边。
        assert!(clear > 0, "alpha 被丢弃，图标会带黑底");
    }
}
