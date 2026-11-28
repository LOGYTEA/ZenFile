// 探针：用 zf-media 的图标光栅化入口渲染指定 SVG，返回 0 = 解析成功。
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

type HMODULE = *mut c_void;
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(n: *const u16) -> HMODULE;
    fn GetProcAddress(h: HMODULE, n: *const i8) -> usize;
    fn FreeLibrary(h: HMODULE) -> i32;
}
type RenderFn = unsafe extern "C" fn(*const u8, usize, u32, *mut *mut u8, *mut usize, *mut u32, *mut u32) -> i32;
type FreeFn = unsafe extern "C" fn(*mut u8, usize);

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn main() {
    let dll = std::env::args().nth(1).expect("usage: svgprobe <media dll> <svg...>");
    let files: Vec<String> = std::env::args().skip(2).collect();
    let w = wide(&dll);
    let h = unsafe { LoadLibraryW(w.as_ptr()) };
    if h.is_null() { eprintln!("LoadLibraryW failed: {dll}"); std::process::exit(2); }
    unsafe {
        let render: RenderFn = std::mem::transmute(
            GetProcAddress(h, b"zf_media_icon_render\0".as_ptr() as _));
        let free: FreeFn = std::mem::transmute(
            GetProcAddress(h, b"zf_media_free\0".as_ptr() as _));
        let mut bad = 0;
        for f in &files {
            let svg = match std::fs::read(f) {
                Ok(v) => v, Err(_) => { println!("MISSING {f}"); bad += 1; continue; }
            };
            let (mut p, mut len, mut ow, mut oh) = (std::ptr::null_mut(), 0usize, 0u32, 0u32);
            let rc = render(svg.as_ptr(), svg.len(), 32,
                            &mut p, &mut len, &mut ow, &mut oh);
            if rc == 0 && !p.is_null() && len >= 32 * 32 * 4 {
                // 统计非透明像素，确认真的画出了东西（不是空白）。
                let px = std::slice::from_raw_parts(p as *const u8, len);
                let nonzero = px.chunks_exact(4).filter(|c| c[3] != 0).count();
                println!("OK   {} rc=0 size={}x{} opaque_px={}", f, ow, oh, nonzero);
                free(p, len);
            } else {
                println!("FAIL {} rc={} size={}x{}", f, rc, ow, oh);
                bad += 1;
            }
        }
        FreeLibrary(h);
        std::process::exit(if bad == 0 { 0 } else { 1 });
    }
}
