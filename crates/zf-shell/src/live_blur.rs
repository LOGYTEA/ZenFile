//! 自研「菜单背后实时模糊」：在主窗口自己的 framebuffer 里回读菜单**下层**
//! 像素，box_blur 后作为菜单底板贴回。
//!
//! 关键约束：
//!   * 前提：主窗口**不透明自绘**（menu_backdrop==1 时 clear_color 不透明、
//!     paint_window 铺自研底色），内容才真正进到自己的 framebuffer 里。
//!   * 菜单是主窗口内的 Foreground Area。回读用 `egui_glow::CallbackFn`，
//!     放在菜单**背景**位置：执行时下层已绘制、菜单内容尚未绘制 → 读到的是
//!     干净的下层。
//!   * **快照按菜单实例分槽**（key 由调用方给）。父菜单与子菜单是两块不同
//!     位置的卡片，共用一个槽位会互相判「矩形变了」→ 每帧互相重读重传，
//!     既卡顿又让父菜单拿不到自己的纹理（表现为「一展开子菜单，上一级的
//!     模糊就没了」）。
//!   * 去重键 = (key, 回读矩形)。矩形变了才重读（Area 首帧 sizing pass、
//!     入场滑动、翻转到另一侧）；稳定之后各帧复用同一张纹理。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use egui::{ColorImage, Context, Rect, TextureHandle, TextureOptions};

struct Snapshot {
    /// 回读矩形（egui 点）。矩形变了就说明下层内容对不上了，必须重读。
    rect: Rect,
    /// 每次重读 +1，UI 用它判断纹理要不要重新上传。
    gen: u64,
    size: [usize; 2],
    pixels: Vec<u8>, // RGBA
}

fn rect_close(a: Rect, b: Rect, tol: f32) -> bool {
    (a.min.x - b.min.x).abs() <= tol
        && (a.min.y - b.min.y).abs() <= tol
        && (a.max.x - b.max.x).abs() <= tol
        && (a.max.y - b.max.y).abs() <= tol
}

/// 重读的矩形容差。菜单卡片在「内容高恰好卡在滚动上限」时会每帧在
/// 442/450/464 之间来回一两处修正（实测日志），若按 12pt 判就会逐帧
/// 回读（卡）且每帧都对不上（模糊消失）。模糊本身是糊的，差 24pt 拉伸
/// 无观感问题，所以放宽到 24pt：小抖动一律复用，只有真正换位置/换尺寸
/// （首帧估计框 → 真实框、翻转、滚动换内容）才重读。
const READ_TOL: f32 = 24.0;

/// 要不要为本次 `rect` 重新回读。**只看矩形**，与动画进度无关：
///   * 没有快照 → 读；
///   * 有快照但矩形明显变了 → 读。
///     入场滑动总共 8pt，被容差吃掉，因此不会逐帧回读。
fn should_read(existing: Option<Rect>, rect: Rect) -> bool {
    match existing {
        None => true,
        Some(prev) => !rect_close(prev, rect, READ_TOL),
    }
}

/// 最多保留几份菜单快照（根菜单 / 子菜单 / 退场残影）。超出的按代次淘汰。
const MAX_SLOTS: usize = 4;

/// 自研菜单模糊。全部方法走 `&self`（内部 Mutex/Atomic），这样它能作为
/// 独立引用传进绘制层，不和 `&mut Draw`（菜单 body 需要）冲突。
#[derive(Default)]
pub struct LiveBlur {
    slots: Arc<Mutex<BTreeMap<u64, Snapshot>>>,
    gen: Arc<AtomicU64>,
    /// 每个 key 已上传的纹理及其代次。
    tex: Mutex<BTreeMap<u64, (TextureHandle, u64)>>,
}

impl LiveBlur {
    pub fn new() -> Self {
        Self::default()
    }

    /// 生成一个「回读 rect 区域下层像素」的 paint callback。
    ///
    /// `key` 标识菜单实例（根菜单 / 每一张子菜单各自一个）。是否重读只看
    /// 矩形有没有变（见 `should_read`）：入场动画没结束也要重读，否则首帧
    /// 那个「估计框」会被锁死 —— 之后每帧 `texture()` 都因矩形对不上返回
    /// None，整段入场只剩纯色 floor。
    pub fn request(&self, rect: Rect, key: u64) -> egui::Shape {
        let slots = Arc::clone(&self.slots);
        let gen = Arc::clone(&self.gen);
        let cb = eframe::egui_glow::CallbackFn::new(move |info, painter| {
            let existing = slots.lock().ok().and_then(|g| g.get(&key).map(|s| s.rect));
            if !should_read(existing, rect) { return; }
            let gl = painter.gl();
            let vp = info.viewport_in_pixels();
            let (x, top_px, w, h) = (vp.left_px, vp.top_px, vp.width_px, vp.height_px);
            if w == 0 || h == 0 { return; }
            let screen_h = info.screen_size_px[1] as i32;
            // egui 的 top_px 从顶部算；GL read_pixels 的 y 从底部算。
            let gl_y = screen_h - top_px - h;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            unsafe {
                use eframe::glow::HasContext;
                gl.pixel_store_i32(eframe::glow::PACK_ALIGNMENT, 1);
                gl.read_pixels(
                    x, gl_y, w, h,
                    eframe::glow::RGBA, eframe::glow::UNSIGNED_BYTE,
                    eframe::glow::PixelPackData::Slice(Some(&mut buf)),
                );
                fb_dbg(key, &info, x, gl_y, w, h, &buf);
            }
            flip_rows(&mut buf, w as usize, h as usize);
            let (sw, sh) = ((w / 2).max(1) as usize, (h / 2).max(1) as usize);
            let small = downsample(&buf, w as usize, h as usize, sw, sh);
            let blurred = box_blur(&small, sw, sh, 3, 1);
            let g = gen.fetch_add(1, Ordering::SeqCst) + 1;
            if let Ok(mut slots) = slots.lock() {
                slots.insert(key, Snapshot { rect, gen: g, size: [sw, sh], pixels: blurred });
                while slots.len() > MAX_SLOTS {
                    // 淘汰最旧的一份（代次最小的）。
                    if let Some(k) = slots.iter()
                        .min_by_key(|(_, s)| s.gen).map(|(k, _)| *k) {
                        slots.remove(&k);
                    } else { break; }
                }
            }
        });
        egui::Shape::Callback(egui::PaintCallback {
            rect,
            callback: Arc::new(cb),
        })
    }

    /// 取 `key` 这份快照的纹理。
    ///
    /// **只要有快照就返回**，不再要求快照矩形与本次矩形「完全相等」——
    /// 卡片尺寸在入场阶段（Area 从估计尺寸切到实测尺寸）会抖几 pt，按
    /// 严格相等判会让模糊整块消失、退回纯色 floor。模糊底按当前矩形拉伸
    /// 铺满即可，几十 pt 的差在糊图上看不出来。只有快照根本不存在时才
    /// 返回 None。
    pub fn texture(&self, ctx: &Context, key: u64, _rect: Rect) -> Option<TextureHandle> {
        // 先做一次「缓存命中」检查：命中时不复制像素（否则每帧多拷一份
        // ~100KB 的 RGBA，两个菜单叠加就是肉眼可见的额外开销）。
        let gen = {
            let g = self.slots.lock().ok()?;
            let s = g.get(&key)?;
            s.gen
        };
        if let Ok(cache) = self.tex.lock() {
            if let Some((tex, g)) = cache.get(&key) {
                if *g == gen { return Some(tex.clone()); }
            }
        }
        let (size, pixels) = {
            let g = self.slots.lock().ok()?;
            let s = g.get(&key)?;
            if s.gen != gen { return None; }
            (s.size, s.pixels.clone())
        };
        let img = ColorImage::from_rgba_unmultiplied(size, &pixels);
        let name = format!("zf-live-menu-blur-{key}");
        let tex = ctx.load_texture(name, img, TextureOptions::LINEAR);
        if let Ok(mut cache) = self.tex.lock() {
            cache.insert(key, (tex.clone(), gen));
            while cache.len() > MAX_SLOTS {
                let oldest = cache.iter().min_by_key(|(_, (_, g))| *g).map(|(k, _)| *k);
                if let Some(k) = oldest { cache.remove(&k); } else { break; }
            }
        }
        Some(tex)
    }
}

impl std::fmt::Debug for LiveBlur {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveBlur")
    }
}

fn flip_rows(buf: &mut [u8], w: usize, h: usize) {
    let stride = w * 4;
    for y in 0..h / 2 {
        let (a, b) = (y * stride, (h - 1 - y) * stride);
        for i in 0..stride {
            buf.swap(a + i, b + i);
        }
    }
}

fn downsample(src: &[u8], w: usize, h: usize, sw: usize, sh: usize) -> Vec<u8> {
    let mut out = vec![0u8; sw * sh * 4];
    for y in 0..sh {
        for x in 0..sw {
            let sx = (x * w / sw).min(w - 1);
            let sy = (y * h / sh).min(h - 1);
            let si = (sy * w + sx) * 4;
            let di = (y * sw + x) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

/// 与 backdrop::box_blur 同款的可分离盒式模糊（此处独立实现，避免耦合）。
fn box_blur(src: &[u8], w: usize, h: usize, radius: usize, passes: u32) -> Vec<u8> {
    if w == 0 || h == 0 || radius == 0 { return src.to_vec(); }
    let mut a: Vec<f32> = src.iter().map(|&b| b as f32).collect();
    let mut b = vec![0f32; a.len()];
    let r = radius as i32;
    for _ in 0..passes {
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0f32; 4];
                let mut n = 0f32;
                for dx in -r..=r {
                    let sx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                    let i = (y * w + sx) * 4;
                    for c in 0..4 { acc[c] += a[i + c]; }
                    n += 1.0;
                }
                let di = (y * w + x) * 4;
                for c in 0..4 { b[di + c] = acc[c] / n; }
            }
        }
        for x in 0..w {
            for y in 0..h {
                let mut acc = [0f32; 4];
                let mut n = 0f32;
                for dy in -r..=r {
                    let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                    let i = (sy * w + x) * 4;
                    for c in 0..4 { acc[c] += b[i + c]; }
                    n += 1.0;
                }
                let di = (y * w + x) * 4;
                for c in 0..4 { a[di + c] = acc[c] / n; }
            }
        }
    }
    a.into_iter().map(|v| v.clamp(0.0, 255.0) as u8).collect()
}

/// 诊断：回读是否几乎全透明（历史失败特征）。仅 ZF_LIVE_BLUR_DBG 时输出。
fn fb_dbg(key: u64, info: &egui::PaintCallbackInfo, x: i32, gl_y: i32,
          w: i32, h: i32, buf: &[u8]) {
    if std::env::var_os("ZF_LIVE_BLUR_DBG").is_none() { return; }
    let mut sum = 0u64;
    for px in buf.as_chunks::<4>().0 { sum += px[3] as u64; }
    let mean = sum / (buf.len() / 4).max(1) as u64;
    let n = buf.len() / 4;
    let mut samples = String::new();
    for k in 0..4 {
        let i = (n * (k + 1) / 5).min(n.saturating_sub(1)) * 4;
        samples.push_str(&format!("({},{},{}) ", buf[i], buf[i + 1], buf[i + 2]));
    }
    // GUI 进程没有 stderr，写到临时文件供取证。
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
        .open(std::env::temp_dir().join("zenfile-live-blur.log")) {
        let _ = writeln!(f,
            "key={key} viewport(pt)=({:.1},{:.1})-({:.1},{:.1}) read_px=({},{} {}x{}) \
             screen={}x{} mean_alpha={} rgb={}",
            info.viewport.min.x, info.viewport.min.y, info.viewport.max.x, info.viewport.max.y,
            x, gl_y, w, h, info.screen_size_px[0], info.screen_size_px[1], mean, samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_blur_preserves_size_and_alpha_range() {
        let w = 8; let h = 6;
        let mut src = vec![0u8; w * h * 4];
        for (i, px) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i * 3) as u8; px[3] = 255;
        }
        let out = box_blur(&src, w, h, 2, 2);
        assert_eq!(out.len(), w * h * 4);
        assert!(out.iter().all(|&b| (0..=255).contains(&b)));
    }

    #[test]
    fn flip_rows_reverses_vertical_order() {
        let (w, h) = (1, 3);
        let mut buf = vec![1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0];
        flip_rows(&mut buf, w, h);
        assert_eq!(&buf[0..4], &[7, 8, 9, 0]);
        assert_eq!(&buf[8..12], &[1, 2, 3, 0]);
    }

    #[test]
    fn tolerates_entrance_slide_but_not_sizing_guess() {
        let card = Rect::from_min_max(egui::pos2(560.0, 370.0), egui::pos2(770.0, 760.0));
        // 入场滑动 8pt：同一份底图可复用。
        let slid = card.translate(egui::vec2(0.0, 8.0));
        assert!(rect_close(card, slid, READ_TOL));
        // Area 首帧估计框（一路顶到窗口上沿）：必须重读。
        let guess = Rect::from_min_max(egui::pos2(560.0, 2.0), egui::pos2(770.0, 466.0));
        assert!(!rect_close(card, guess, READ_TOL));
    }

    /// 入场首帧拿的是 `menu_height_hint` 的估计高度（冷启动 260pt），真实
    /// 卡片往往高出一两百 pt。旧实现「动画没结束就不重读」会把这个估计框
    /// 锁死：之后每帧 `texture()` 都因矩形不匹配返回 None，整段入场只剩
    /// 纯色 floor，动画结束才「啪」地出现模糊。重读只看矩形有没有变。
    #[test]
    fn reads_again_when_first_frame_estimate_differs_from_real_card() {
        let estimate = Rect::from_min_size(egui::pos2(560.0, 370.0), egui::vec2(210.0, 260.0));
        let real = Rect::from_min_size(egui::pos2(560.0, 370.0), egui::vec2(210.0, 430.0));
        assert!(!rect_close(estimate, real, READ_TOL));
        assert!(should_read(None, estimate), "无快照必读");
        assert!(should_read(Some(estimate), real), "估计框 → 真实框必须重读");
    }

    #[test]
    fn entrance_slide_does_not_trigger_per_frame_reads() {
        let card = Rect::from_min_max(egui::pos2(560.0, 370.0), egui::pos2(770.0, 760.0));
        for k in 0..=8 {
            let slid = card.translate(egui::vec2(0.0, k as f32));
            assert!(!should_read(Some(card), slid), "入场滑动 {k}pt 不该重读");
        }
    }

    /// 实测日志里同一菜单连续三次回读的卡片高度是 442/450/464（卡在滚动
    /// 上限的逐帧尺寸修正）。这种几到二十几 pt 的抖动不能触发重读，否则
    /// 逐帧回读卡顿；也不能让 `texture()` 拒供（旧实现按 12pt 严格判，
    /// 一抖就返回 None → 模糊整块消失）。
    #[test]
    fn card_size_jitter_does_not_trigger_reads() {
        let base = Rect::from_min_max(egui::pos2(561.0, 371.0), egui::pos2(771.0, 813.0));
        for h in [442.0_f32, 450.0, 464.0, 819.0 - 355.0] {
            let card = Rect::from_min_max(egui::pos2(561.0, 371.0), egui::pos2(771.0, 371.0 + h));
            assert!(!should_read(Some(base), card),
                    "高度 {h} 的抖动不该重读（差 {}pt）", (h - 442.0).abs());
        }
    }
}
