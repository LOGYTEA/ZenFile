#![allow(dead_code)]

//! ZenFile core component.
//!
//! Compiled both as an `rlib` (state model linked into the shell) and as
//! `zenfile_core.dll`. All filesystem **side effects** live behind the C ABI of
//! the DLL - the executable itself only schedules work and holds bounded state.

pub mod fs_stream;
pub mod model;
pub mod plugins;


pub const CORE_API_VERSION: u32 = 2;

#[no_mangle]
pub extern "C" fn zf_core_api_version() -> u32 {
    CORE_API_VERSION
}

/// UTF-8 path helper. Returns None for invalid pointers/lengths.
unsafe fn path_from(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    if ptr.is_null() || len == 0 || len > 64 * 1024 { return None; }
    let slice = std::slice::from_raw_parts(ptr, len);
    let s = std::str::from_utf8(slice).ok()?;
    Some(std::path::PathBuf::from(s))
}

unsafe fn cstr(ptr: *const u8, len: usize) -> Option<String> {
    if ptr.is_null() || len == 0 || len > 64 * 1024 { return None; }
    Some(String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned())
}

/// Copy one file using the kernel fast path (CopyFile2 on Windows).
///
/// # Safety
/// `src` and `dst` must each point to at least their corresponding length in
/// bytes of readable memory. The bytes must be valid, non-empty UTF-8 path
/// strings without embedded NUL characters, and the buffers must remain valid
/// for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_copy_file(
    src: *const u8, src_len: usize, dst: *const u8, dst_len: usize,
) -> i32 {
    let (Some(s), Some(d)) = (path_from(src, src_len), path_from(dst, dst_len)) else { return -1; };
    match std::fs::copy(s, d) { Ok(_) => 0, Err(_) => -2 }
}

/// Create a directory and any missing parent directories.
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. The buffer must remain
/// valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_create_dir(path: *const u8, len: usize) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    match std::fs::create_dir_all(p) { Ok(_) => 0, Err(_) => -2 }
}

/// Rename or move a file or directory.
///
/// # Safety
/// `src` and `dst` must each point to at least their corresponding length in
/// bytes of readable memory. The bytes must be valid, non-empty UTF-8 paths
/// without embedded NUL characters, and both buffers must remain valid for the
/// duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_rename(
    src: *const u8, src_len: usize, dst: *const u8, dst_len: usize,
) -> i32 {
    let (Some(s), Some(d)) = (path_from(src, src_len), path_from(dst, dst_len)) else { return -1; };
    match std::fs::rename(s, d) { Ok(_) => 0, Err(_) => -2 }
}

/// Remove one file.
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. The buffer must remain
/// valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_remove_file(path: *const u8, len: usize) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    match std::fs::remove_file(p) { Ok(_) => 0, Err(_) => -2 }
}

/// Remove a directory and all of its contents.
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. The buffer must remain
/// valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_remove_tree(path: *const u8, len: usize) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    match std::fs::remove_dir_all(p) { Ok(_) => 0, Err(_) => -2 }
}

/// Delete to the OS recycle bin (never a hard unlink).
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. The buffer must remain
/// valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_trash(path: *const u8, len: usize) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    match trash::delete(&p) { Ok(_) => 0, Err(_) => -2 }
}

/// Cheap change signal for one directory. out_a = len, out_b = unix seconds.
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. Each non-null output
/// pointer must reference writable, properly aligned storage for one `u64`.
/// All buffers must remain valid and must not be accessed concurrently for the
/// duration of the call.
#[no_mangle]
pub unsafe extern "C" fn zf_core_dir_stamp(
    path: *const u8, len: usize, out_a: *mut u64, out_b: *mut u64,
) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    if out_a.is_null() || out_b.is_null() { return -1; }
    let Some((a, b)) = fs_stream::dir_stamp(&p) else { return -2; };
    *out_a = a;
    *out_b = b;
    0
}

/// Format helpers exposed so the shell never duplicates locale logic.
///
/// # Safety
/// `out` must point to at least `cap` bytes of writable memory, which must remain
/// valid and not be accessed concurrently for the duration of the call. On
/// success the function writes UTF-8 bytes without appending a NUL terminator.
#[no_mangle]
pub unsafe extern "C" fn zf_core_format_size(bytes: u64, out: *mut u8, cap: usize) -> i32 {
    write_utf8(&model::format_size(bytes), out, cap)
}

/// Format a timestamp as localized text.
///
/// # Safety
/// `out` must point to at least `cap` bytes of writable memory, which must remain
/// valid and not be accessed concurrently for the duration of the call. On
/// success the function writes UTF-8 bytes without appending a NUL terminator.
#[no_mangle]
pub unsafe extern "C" fn zf_core_format_time(secs: i64, out: *mut u8, cap: usize) -> i32 {
    write_utf8(&model::format_time(secs), out, cap)
}

unsafe fn write_utf8(s: &str, out: *mut u8, cap: usize) -> i32 {
    if out.is_null() { return -1; }
    let b = s.as_bytes();
    if b.len() > cap { return -2; }
    std::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len());
    b.len() as i32
}

/// Classify a path into the compact FileKind discriminant used by the model.
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. The buffer must remain
/// valid for the duration of the call. `is_dir` must describe whether that path
/// is a directory.
#[no_mangle]
pub unsafe extern "C" fn zf_core_classify(path: *const u8, len: usize, is_dir: i32) -> i32 {
    let Some(p) = path_from(path, len) else { return -1; };
    model::classify(&p, is_dir != 0) as i32
}

/// Allocate an owned buffer for a DLL -> host transfer.
pub fn alloc_bytes(data: Vec<u8>) -> (*mut u8, usize) {
    let len = data.len();
    let boxed = data.into_boxed_slice();
    let ptr = Box::into_raw(boxed) as *mut u8;
    (ptr, len)
}

/// Free a buffer previously returned by [`alloc_bytes`].
///
/// # Safety
/// If `ptr` is non-null, `ptr` and `len` must exactly match a pointer and length
/// previously returned by [`alloc_bytes`]. The allocation must not have been
/// freed already, and its memory must remain valid until this call returns.
/// A null pointer is accepted and has no effect.
#[no_mangle]
pub unsafe extern "C" fn zf_core_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() { return; }
    let slice = std::slice::from_raw_parts_mut(ptr, len);
    drop(Box::from_raw(slice as *mut [u8]));
}

/// Component self-test used by the installer / diagnostics.
/// Total / free bytes of a volume (Win32 GetDiskFreeSpaceExW).
///
/// # Safety
/// `path` must point to at least `len` bytes of readable memory containing a
/// non-empty UTF-8 path without embedded NUL characters. Each non-null output
/// pointer must reference writable, properly aligned storage for one `u64`.
/// All buffers must remain valid and must not be accessed concurrently for the
/// duration of the call. This entry point must be called on Windows with a
/// matching crate ABI.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn zf_core_drive_space(
    path: *const u8, len: usize, out_total: *mut u64, out_free: *mut u64,
) -> i32 {
    use std::os::windows::ffi::OsStrExt;
    let Some(p) = path_from(path, len) else { return -1; };
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free_available: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
        wide.as_ptr(),
        &mut free_available,
        &mut total,
        &mut total_free,
    );
    if ok == 0 { return -2; }
    if !out_total.is_null() { *out_total = total; }
    if !out_free.is_null() { *out_free = free_available; }
    0
}

/// Non-Windows stub for volume space queries.
///
/// # Safety
/// No pointer requirements apply on non-Windows targets because this stub does
/// not dereference its arguments; it always returns `-1`. Callers must use the
/// ABI of the crate built for their target.
#[cfg(not(windows))]
#[no_mangle]
pub unsafe extern "C" fn zf_core_drive_space(
    _path: *const u8, _len: usize, _out_total: *mut u64, _out_free: *mut u64,
) -> i32 { -1 }

/// Write build information for component diagnostics.
///
/// # Safety
/// `out` must point to at least `cap` bytes of writable memory, which must remain
/// valid and not be accessed concurrently for the duration of the call. On
/// success the function writes UTF-8 bytes without appending a NUL terminator.
#[no_mangle]
pub unsafe extern "C" fn zf_core_probe(out: *mut u8, cap: usize) -> i32 {
    write_utf8(&format!("zenfile-core/{} rlib+cdylib", env!("CARGO_PKG_VERSION")), out, cap)
}
