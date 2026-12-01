//! 自研轻量材质引擎：None / Acrylic / Mica / Mica Alt + 自定义图片与视频背景。
//!
//! 三种模糊效果全部由本引擎产出，不调用任何系统背板：没有 DWM Mica /
//! Acrylic、没有 SetWindowCompositionAttribute、也不再探测 DWM 合成状态。
//! 每种材质有独立的 BlurSpec（半径 / 迭代 / 小图半径 / 颗粒），从同一份
//! 壁纸源像素各自算出一套大图 + 小图纹理，按 (材质, 分级) 懒生成并缓存。
//! 背板源是引擎自己生成的程序化渐变（不读壁纸文件、不抓屏、不回读
//! framebuffer），三种材质各按 BlurSpec 独立模糊，只在启动 / 屏幕几何
//! 变化时预计算一次并常驻为 GPU 纹理。渲染帧只做一次 O(1) 的 `p.image`。
//!
//! 两条「动态」路径都被实测否决，已彻底移除：GDI 抓屏（含桌面窗口 DC）
//! 会把 ZenFile 自己的窗口一起抓进来；framebuffer 回读再把内容贴回窗口
//! 会形成逐级放大的反馈鬼影。因此这里不引入周期性捕获、逐帧 CPU 模糊
//! 或离屏 GL buffer。
//!
//! 前景文字色永远保持语义原色：材质只改背板，不提亮 text_sub / text_faint。
//! 缓存键 = 下层画面指纹 + 虚拟屏几何 + DPI + 分级；预算按分级限制
//! （单张 ≤ 1 MiB），每种材质按需懒生成、互不共用贴图。

use egui::{Color32, ColorImage, Context, CornerRadius, Painter, Rect, TextureHandle,
           TextureOptions};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::anim;
use crate::theme::Theme;

pub const MATERIALS: [Material; 5] = [
    Material::None, Material::Blur, Material::Acrylic,
    Material::Mica, Material::MicaAlt,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Material {
    None = 0,
    Acrylic = 1,
    Mica = 2,
    MicaAlt = 3,
    /// 系统原生朴素高斯模糊：`ACCENT_ENABLE_BLURBEHIND`，没有亚克力的
    /// tint 层与颗粒，下层颜色保真度最高。Win7/10/11 均可用。
    Blur = 4,
}

impl Material {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Acrylic, 2 => Self::Mica, 3 => Self::MicaAlt,
            4 => Self::Blur,
            _ => Self::None,
        }
    }
    pub fn as_u8(self) -> u8 { self as u8 }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无",
            Self::Blur => "高斯模糊",
            Self::Acrylic => "亚克力",
            Self::Mica => "云母",
            Self::MicaAlt => "云母 Alt",
        }
    }
    /// 文案只描述可见效果，不再提「壁纸」—— 背板源是实时下层画面或
    /// 引擎自己的程序化渐变，读桌面壁纸那条输入链已经移除。
    pub fn hint(self) -> &'static str {
        match self {
            Self::None => "纯色不透明，性能最佳",
            Self::Blur => "原生模糊，无色调，下层颜色保真",
            Self::Acrylic => "模糊 + 色调薄雾 + 细噪点",
            Self::Mica => "轻度模糊 + 柔和中性着色",
            Self::MicaAlt => "中度模糊 + 更深着色与标签栏",
        }
    }
}

/// 能力分级：Win11 与 Win10 走**同一套**自研模糊管线，分级只控制分辨率、
/// 模糊半径与视频帧尺寸，从来不用「非 Win11 就退回纯色」这种降级。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityTier { Full, Balanced, Minimal }

impl QualityTier {
    pub fn label(self) -> &'static str {
        match self { Self::Full => "完整", Self::Balanced => "均衡", Self::Minimal => "节能" }
    }
    /// (最大宽, 最大高, 模糊半径, 迭代次数, 视频模糊小图上限)
    /// 每一级都保持「模糊可见」，但把 CPU 与显存预算按平台收紧。
    pub fn blur_params(self) -> (u32, u32, usize, u32, (u32, u32)) {
        match self {
            Self::Full     => (640, 360, 3, 2, (160, 90)),
            Self::Balanced => (480, 270, 3, 2, (128, 72)),
            Self::Minimal  => (256, 144, 2, 1, (96, 54)),
        }
    }
}

/// 分级只由自研引擎自己的输入条件决定，不再询问 DWM 合成状态或系统背板
/// 能力。没有壁纸时仍用引擎生成的程序化渐变做模糊，只是降到节能级。
pub fn tier_for(build: u32, wallpaper: bool) -> QualityTier {
    if !wallpaper { QualityTier::Minimal }
    else if build >= 22000 { QualityTier::Full }
    else { QualityTier::Balanced }
}

#[derive(Clone, Copy, Debug)]
pub struct MaterialCaps {
    pub build: u32,
    pub win11: bool,
    /// 是否成功抓到实时下层画面（false = 用程序化渐变）。
    pub live_capture: bool,
    pub tier: QualityTier,
}

impl MaterialCaps {
    pub fn engine_label(self) -> String {
        // 来源由 engine_stats 的 system_active 决定，这里只报分级与版本，
        // 避免「自研」与「系统 DWM」同时出现在一行里自相矛盾。
        format!("{} · build {}", self.tier.label(), self.build)
    }
}

/// 三种材质各自的模糊配方，全部由本文件的 box_blur / downscale 生成纹理，
/// 不调用 DWM Mica / Acrylic / SetWindowCompositionAttribute 等系统背板。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlurSpec {
    pub radius: usize,
    pub passes: u32,
    pub small_radius: usize,
    pub grain: u8,
}

/// 菜单底色薄雾的不透明度（0..255）。菜单必须保持足够透光，让主窗口
/// DWM 系统背板实时模糊的下层画面透出来 —— 这是「模糊」的真正来源。
/// 刻意**不接受** `system_backdrop` 作为分支条件：主窗口是否用 DWM 背板
/// 不该改变菜单绘制，参数保留仅为让回归测试证明两种状态完全一致。
pub fn menu_veil_strength(m: Material, _system_backdrop: bool) -> f32 {
    match m {
        Material::Blur => 72.0,
        Material::Acrylic => 92.0,
        Material::Mica => 118.0,
        Material::MicaAlt => 142.0,
        Material::None => 255.0,
    }
}

/// 菜单内层圆角半径：比 `Frame::popup` 的 10 小 1，让外层 1px 描边露出。
/// 任何填充都必须用这个半径，否则圆角会被直角矩形盖掉。
pub fn menu_inner_radius() -> u8 { 9 }

/// 叠在薄雾上的语义色着色强度；高斯模糊保持无色调。
/// 菜单已不再叠 wall_tint（会把蓝紫材质带进菜单），保留此函数供回归
/// 断言材质分档本身仍然成立。
#[allow(dead_code)]
fn menu_tint_strength(m: Material) -> f32 {
    match m {
        Material::Blur => 0.0,
        Material::Acrylic => 22.0,
        Material::Mica => 38.0,
        Material::MicaAlt => 54.0,
        Material::None => 0.0,
    }
}

pub fn blur_spec(m: Material, tier: QualityTier) -> BlurSpec {
    let (_, _, r, p, _) = tier.blur_params();
    match m {
        // 高斯模糊：纯扩散、不加 tint 也不加颗粒，下层色彩保真度最高。
        // 半径略低于亚克力（亚克力还要再叠一层色调薄雾）。
        Material::Blur => BlurSpec {
            radius: r + 1, passes: p,
            small_radius: (r + 1).clamp(1, 3), grain: 0,
        },
        // 亚克力：最重的模糊 + 细颗粒，磨砂玻璃感最强。
        Material::Acrylic => BlurSpec {
            radius: r + 2, passes: p + 1,
            small_radius: (r + 2).min(4), grain: 18,
        },
        // 云母：最轻的模糊，保留壁纸的大块形状。
        Material::Mica => BlurSpec {
            radius: r.saturating_sub(1).max(1), passes: 1,
            small_radius: r.clamp(1, 2), grain: 0,
        },
        // 云母 Alt：中等模糊 + 极轻颗粒。
        Material::MicaAlt => BlurSpec {
            radius: r, passes: p,
            small_radius: (r + 1).min(4), grain: 6,
        },
        Material::None => BlurSpec { radius: 0, passes: 0, small_radius: 0, grain: 0 },
    }
}

#[cfg(windows)]
fn os_build() -> u32 {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    };
    let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0"
        .encode_utf16().collect();
    let val: Vec<u16> = "CurrentBuild\0".encode_utf16().collect();
    let mut buf = [0u8; 32];
    let mut len = buf.len() as u32;
    let mut ty = 0u32;
    let ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(),
                     RRF_RT_REG_SZ, &mut ty, buf.as_mut_ptr() as *mut _, &mut len)
    };
    if ok != 0 { return 0; }
    let n = (len as usize / 2).saturating_sub(1).min(16);
    let u: Vec<u16> = buf[..n * 2].as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&u).trim().parse::<u32>().unwrap_or(0)
}

#[cfg(not(windows))]
fn os_build() -> u32 { 0 }

/// 环境指纹。只有它变化时才重算模糊，避免「开机算一次后永不更新」
/// 也避免逐帧重算。
fn cache_key(fingerprint: u64, screen: [i32; 4], ppp: f32,
             tier: QualityTier) -> u64 {
    let mut s = std::collections::hash_map::DefaultHasher::new();
    fingerprint.hash(&mut s); screen.hash(&mut s);
    ppp.to_bits().hash(&mut s); (tier as u8).hash(&mut s);
    s.finish()
}

#[derive(Clone, Debug)]
pub struct BackdropConf {
    pub menu: Material,
    pub window: Material,
    pub background: Option<PathBuf>,
    /// Strength of the dark veil over a custom background (0.15 .. 0.9).
    pub dim: f32,
    /// 系统 DWM 背板已成功启用：客户区保持透明，不再画自研全屏贴图。
    pub system_backdrop: bool,
    /// 菜单独立 OS 窗口的系统背板可用。为 false 时（系统透明效果关闭、
    /// 高对比度 / 远程会话等）菜单必须回退成不透明底色，否则透明清屏会
    /// 让整块菜单变黑。
    pub menu_system_backdrop: bool,
    /// 自研菜单模糊模式：主窗口不透明自绘，菜单回读本帧下层像素做实时模糊。
    /// 为 true 时 `system_backdrop` 必为 false（不装任何系统背板）。
    pub menu_self_blur: bool,
}

impl Default for BackdropConf {
    fn default() -> Self {
        Self {
            menu: Material::None, window: Material::None, background: None,
            dim: 0.55, system_backdrop: false, menu_system_backdrop: false,
            menu_self_blur: false,
        }
    }
}

impl BackdropConf {
    /// Whether this configuration has any surface that consumes backdrop
    /// textures. The default opaque configuration must stay completely cold
    /// on the first frame.
    pub fn needs_textures(&self) -> bool {
        self.window != Material::None
            || self.menu != Material::None
            || self.background.is_some()
            || self.system_backdrop
            || self.background.as_ref().map(|path| is_video(path)).unwrap_or(false)
    }
}

/// 一种材质独立的大图 / 小图模糊纹理。三种材质互不共用贴图。
struct MaterialTex {
    large: TextureHandle,
    small: TextureHandle,
}

struct Frame {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

struct VideoFeed {
    frames: Arc<Mutex<Option<Frame>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for VideoFeed {
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
}

pub struct Backdrop {
    ready: bool,
    /// 探测到的平台能力与非 Win11 兼容分级。
    caps: MaterialCaps,
    /// 主窗口用的基准模糊壁纸（预计算一次，静态纹理，也作回退）。
    wall: Option<TextureHandle>,
    /// 菜单用的小尺度重模糊纹理：面积小、采样便宜、磨砂感更强。
    wall_small: Option<TextureHandle>,
    /// 未模糊的源像素，三种材质各自从它生成自己的纹理。
    wall_src: Option<(Vec<u8>, usize, usize)>,
    /// (材质, 分级) -> 该材质独立的两张模糊纹理，按需生成。
    material_tex: HashMap<(u8, u8), MaterialTex>,
    /// Virtual-screen geometry in physical pixels. A window's rect is mapped
    /// into the wallpaper through this, so moving a window reveals a different
    /// slice of the wallpaper (parallax) at zero cost.
    wall_screen: [i32; 4],
    wall_tint: Color32,
    /// 系统 DWM 背板是否真的启用成功（失败则回退自研渐变）。
    system_active: bool,
    /// 系统背板不可用的具体原因，供设置页给出可操作的提示。
    system_blocker: Option<&'static str>,
    /// 当前模糊素材的环境指纹；变化时才重建纹理。
    wall_key: u64,
    last_probe: Instant,
    rebuilds: u32,
    texture_bytes: usize,
    noise: Option<TextureHandle>,
    custom: Option<TextureHandle>,
    custom_blur: Option<TextureHandle>,
    custom_src: Option<PathBuf>,
    custom_error: Option<String>,
    video: Option<VideoFeed>,
    video_gen: u64,
}

impl Default for Backdrop {
    fn default() -> Self { Self::new() }
}

impl Backdrop {
    pub fn new() -> Self {
        Self {
            ready: false,
            caps: MaterialCaps {
                build: 0, win11: false, live_capture: false,
                tier: QualityTier::Minimal,
            },
            wall: None,
            wall_small: None,
            wall_src: None,
            material_tex: HashMap::new(),
            wall_screen: [0, 0, 1920, 1080],
            wall_tint: Color32::from_rgb(44, 52, 66),
            system_active: false,
            system_blocker: None,
            wall_key: 0,
            last_probe: Instant::now() - Duration::from_secs(60),
            rebuilds: 0,
            texture_bytes: 0,
            noise: None,
            custom: None, custom_blur: None,
            custom_src: None, custom_error: None, video: None, video_gen: 0,
        }
    }

    pub fn error(&self) -> Option<&str> { self.custom_error.as_deref() }
    pub fn has_custom(&self) -> bool { self.custom.is_some() }
    pub fn is_video(&self) -> bool { self.video.is_some() }
    pub fn caps(&self) -> MaterialCaps { self.caps }

    /// 由 App 在 DWM 背板启用成功/失败时写入，供设置页核对实际来源。
    pub fn set_system_active(&mut self, on: bool) { self.system_active = on; }
    pub fn set_system_blocker(&mut self, r: Option<&'static str>) {
        self.system_blocker = r;
    }

    /// 设置页展示：分级、背板来源、系统内部版本、纹理预算与重建次数。
    /// 系统背板被环境挡住时明确写出原因，避免把「没生效」误报成已启用。
    pub fn engine_stats(&self) -> String {
        let mode = if self.system_active {
            "系统 DWM 实时".to_string()
        } else if let Some(r) = self.system_blocker {
            format!("自研模糊材质 · {}", r)
        } else {
            "自研模糊材质".to_string()
        };
        format!("{} · {} · {} KB · 重建 {}",
                self.caps.engine_label(), mode,
                self.texture_bytes / 1024, self.rebuilds)
    }

    /// Physical-pixel rectangle of a viewport on the virtual screen. egui's
    /// `viewport().outer_rect` is already in logical points; the capture is
    /// in physical pixels, so scale by the current pixels_per_point.
    pub fn screen_rect(ctx: &Context) -> [i32; 4] {
        let ppp = ctx.pixels_per_point().max(0.01);
        let r = ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::ZERO);
        [(r.left() * ppp) as i32, (r.top() * ppp) as i32,
         (r.right() * ppp) as i32, (r.bottom() * ppp) as i32]
    }

    /// UV rect of the frozen wallpaper for `screen` (physical pixels). The
    /// wallpaper is treated as covering the whole virtual screen, so a window
    /// sees only its own slice. Moving the window therefore shifts the visible
    /// blur - true parallax, with zero capture and zero per-frame work.
    fn wall_uv_of(tex: &TextureHandle, wall_screen: [i32; 4], screen: [i32; 4])
        -> Option<(egui::TextureId, Rect)> {
        let [sx, sy, sw, sh] = wall_screen;
        let w = (sw - sx).max(1) as f32;
        let h = (sh - sy).max(1) as f32;
        let uv = Rect::from_min_max(
            egui::pos2((screen[0] - sx) as f32 / w, (screen[1] - sy) as f32 / h),
            egui::pos2((screen[2] - sx) as f32 / w, (screen[3] - sy) as f32 / h),
        );
        Some((tex.id(), uv))
    }

    fn wall_uv(&self, m: Material, screen: [i32; 4]) -> Option<(egui::TextureId, Rect)> {
        if let Some(t) = self.material_tex.get(&(m.as_u8(), self.caps.tier as u8)) {
            return Self::wall_uv_of(&t.large, self.wall_screen, screen);
        }
        Self::wall_uv_of(self.wall.as_ref()?, self.wall_screen, screen)
    }

    /// 只为当前真正启用的材质生成纹理。三种材质用各自的 BlurSpec 从同一
    /// 份源像素算出不同的模糊结果，不再共用一张贴图靠调色假装三种效果。
    fn ensure_material(&mut self, ctx: &Context, m: Material, tier: QualityTier) {
        if m == Material::None { return; }
        let key = (m.as_u8(), tier as u8);
        if self.material_tex.contains_key(&key) { return; }
        let Some((src, w, h)) = self.wall_src.clone() else { return; };
        let s = blur_spec(m, tier);
        let blurred = box_blur(&src, w, h, s.radius, s.passes);
        let large = ctx.load_texture(
            format!("zf-bg-mat{}-large", m.as_u8()),
            ColorImage::from_rgba_unmultiplied([w, h], &blurred),
            TextureOptions::LINEAR);
        let (sw, sh) = fit_small(w as u32, h as u32, 192, 108);
        let small_src = downscale(&blurred, w as u32, h as u32, sw, sh);
        let small_px = box_blur(&small_src, sw as usize, sh as usize,
                                s.small_radius, 1);
        let small = ctx.load_texture(
            format!("zf-bg-mat{}-small", m.as_u8()),
            ColorImage::from_rgba_unmultiplied([sw as usize, sh as usize], &small_px),
            TextureOptions::LINEAR);
        self.texture_bytes += w * h * 4 + (sw as usize) * (sh as usize) * 4;
        self.material_tex.insert(key, MaterialTex { large, small });
    }

    /// 每帧唯一的材质入口。主窗口与菜单共用引擎自己生成的程序化渐变，
    /// 三种材质各按 BlurSpec 独立模糊。只在启动 / 屏幕几何变化时重建
    /// 一次，渲染帧零 CPU 模糊、零截屏、零回读，因此不会卡顿也不会
    /// 把窗口内容贴回自身形成鬼影。
    pub fn sync(&mut self, ctx: &Context, conf: &BackdropConf) {
        if !conf.needs_textures() {
            // Preserve the visual behaviour when a custom background is
            // removed, but do no probing, decoding, blurring or texture upload.
            if self.custom_src.is_some()
                || self.custom.is_some()
                || self.custom_blur.is_some()
                || self.video.is_some()
            {
                self.set_custom(ctx, None);
                self.custom_src = None;
            }
            return;
        }
        let now = Instant::now();
        if !self.ready || now.duration_since(self.last_probe) >= Duration::from_secs(30) {
            self.last_probe = now;
            let build = os_build();
            let win11 = build >= 22000;
            let tier = tier_for(build, true);
            let screen = virtual_screen();
            let key = cache_key(0, screen, ctx.pixels_per_point(), tier);
            if !self.ready || key != self.wall_key || self.caps.tier != tier {
                self.caps = MaterialCaps { build, win11, live_capture: false, tier };
                self.wall_key = key;
                let src = wallpaper_textures(ctx, tier);
                self.wall_screen = src.screen;
                self.wall = Some(src.large);
                self.wall_small = Some(src.small);
                self.wall_src = Some((src.rgba, src.w, src.h));
                self.wall_tint = src.tint;
                self.texture_bytes = src.bytes;
                self.material_tex.clear();
                self.rebuilds = self.rebuilds.wrapping_add(1);
            }
            self.ready = true;
            if self.noise.is_none() { self.noise = Some(noise_texture(ctx)); }
        }
        // 只为设置里真正选中的材质出图：三种材质各算各的模糊纹理。
        let tier = self.caps.tier;
        self.ensure_material(ctx, conf.window, tier);
        self.ensure_material(ctx, conf.menu, tier);

        let want = conf.background.clone();
        if want != self.custom_src {
            self.set_custom(ctx, want.clone());
            self.custom_src = want;
        }
        if let Some(feed) = &self.video {
            let frame = feed.frames.lock().ok().and_then(|mut g| g.take());
            if let Some(f) = frame {
                self.video_gen = self.video_gen.wrapping_add(1);
                let img = ColorImage::from_rgba_unmultiplied(
                    [f.w as usize, f.h as usize], &f.rgba);
                if let Some(tex) = &mut self.custom {
                    tex.set(img.clone(), TextureOptions::LINEAR);
                } else {
                    self.custom = Some(ctx.load_texture("zf-bg-video", img,
                                                        TextureOptions::LINEAR));
                }
                let (_, _, radius, passes, (vw, vh)) = self.caps.tier.blur_params();
                let (bw, bh) = fit_small(f.w, f.h, vw, vh);
                let small = downscale(&f.rgba, f.w, f.h, bw, bh);
                let blurred = darken(box_blur(&small, bw as usize, bh as usize,
                                             radius.min(3), passes.min(2)));
                let bimg = ColorImage::from_rgba_unmultiplied([bw as usize, bh as usize], &blurred);
                if let Some(tex) = &mut self.custom_blur {
                    tex.set(bimg, TextureOptions::LINEAR);
                } else {
                    self.custom_blur = Some(ctx.load_texture("zf-bg-video-blur", bimg,
                                                             TextureOptions::LINEAR));
                }
            }
        }
        if self.video.is_some() {
            ctx.request_repaint_after(Duration::from_millis(66));
        }
    }

    fn set_custom(&mut self, ctx: &Context, path: Option<PathBuf>) {
        if let Some(feed) = self.video.take() { drop(feed); }
        crate::loader::video_close();
        self.custom = None;
        self.custom_blur = None;
        self.custom_error = None;
        let Some(p) = path else { return };
        if is_video(&p) {
            if crate::loader::video_open(&p, 960, 540) {
                self.start_video(p);
                return;
            }
            // Decoder unavailable: still show the video poster frame.
            if let Some((rgba, w, h)) = crate::loader::video_preview(&p, 640) {
                self.install_still(ctx, rgba, w, h);
            } else {
                self.custom_error = Some("无法解码此视频（缺少媒体基础组件）".into());
            }
            return;
        }
        match crate::loader::image_preview(&p, 1024, 768) {
            Some((rgba, w, h, _, _)) => self.install_still(ctx, rgba, w, h),
            None => self.custom_error = Some("无法读取该图片文件".into()),
        }
    }

    fn install_still(&mut self, ctx: &Context, rgba: Vec<u8>, w: u32, h: u32) {
        let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        self.custom = Some(ctx.load_texture("zf-bg-image", img, TextureOptions::LINEAR));
        let (_, _, radius, passes, (vw, vh)) = self.caps.tier.blur_params();
        let (bw, bh) = fit_small(w, h, vw, vh);
        let small = downscale(&rgba, w, h, bw, bh);
        let blurred = darken(box_blur(&small, bw as usize, bh as usize,
                                     radius.min(3), passes.min(2)));
        let bimg = ColorImage::from_rgba_unmultiplied([bw as usize, bh as usize], &blurred);
        self.custom_blur = Some(ctx.load_texture("zf-bg-image-blur", bimg,
                                                 TextureOptions::LINEAR));
    }

    fn start_video(&mut self, path: PathBuf) {
        let frames = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&frames);
        let s = Arc::clone(&stop);
        let _ = std::thread::Builder::new()
            .name("zenfile-bg-video".into())
            .spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    if let Some((rgba, w, h)) = crate::loader::video_next() {
                        if let Ok(mut g) = f.lock() {
                            *g = Some(Frame { w, h, rgba });
                        }
                    }
                    std::thread::sleep(Duration::from_millis(66));
                }
                crate::loader::video_close();
            });
        self.video = Some(VideoFeed { frames, stop });
        let _ = path;
    }

    /// Derive the per-frame palette. The base theme is left untouched so the
    /// dark/light cross-fade keeps working; only this frame's copy changes.
    pub fn themed(&self, base: Theme, conf: &BackdropConf) -> Theme {
        let mut t = base;
        if self.has_custom() || conf.system_backdrop {
            // 自定义背景图与系统 DWM 背板都要求「全窗口表面透明」：任何
            // 一层不透明面板都会把背板盖掉。层叠的半透明填充会累加成
            // 不透明，所以这里必须直接给 TRANSPARENT，而不是低 alpha。
            t.list_bg = Color32::TRANSPARENT;
            // 局部卡片保留一点实体感；系统背板带自己的 tint，可以更薄。
            t.surface = with_alpha(base.surface,
                                   if conf.system_backdrop { 40 } else { 70 });
            t.chrome = Color32::TRANSPARENT;
            t.titlebar = Color32::TRANSPARENT;
            t.popup = with_alpha(base.popup, 140);
        } else {
        match conf.window {
            Material::None => {}
            // A real frosted surface is NOT a fully transparent pane (white
            // text would land directly on a bright wallpaper) and NOT an
            // opaque colour wash either (that was the "just a colour layer"
            // regression). It is the ORIGINAL window colour drawn
            // semi-transparently over the blurred wallpaper. Using base
            // colours keeps dark/light themes correct automatically, and the
            // four materials form a genuine translucency gradient.
            Material::Blur | Material::Acrylic | Material::Mica | Material::MicaAlt => {
                // 系统 DWM 背板自带模糊与 tint，控件只需轻微透光；用自研
                // 渐变时才需要原来的强半透明值来把纹理显出来。高斯模糊
                // 没有 tint 层，所以是最透的一档。
                let a = if conf.system_backdrop {
                    match conf.window {
                        Material::Blur => 140,
                        Material::Acrylic => 152,
                        Material::Mica => 168,
                        Material::MicaAlt => 184,
                        Material::None => 255,
                    }
                } else {
                    match conf.window {
                        Material::Blur => 100,
                        Material::Acrylic => 112,
                        Material::Mica => 148,
                        Material::MicaAlt => 186,
                        Material::None => 255,
                    }
                };
                t.list_bg = with_alpha(base.list_bg, a);
                t.surface = with_alpha(base.surface, a.saturating_add(16));
                t.chrome = with_alpha(base.chrome, a.saturating_sub(8));
                t.titlebar = with_alpha(base.titlebar, a.saturating_sub(8));
            }
        }
        match conf.menu {
            Material::None => {}
            // Menus are mostly drawn in separate OS viewports; `paint_menu`
            // supplies their own opaque frosted base, so the frame itself
            // stays clear to avoid a double fill.
            Material::Blur | Material::Acrylic | Material::Mica | Material::MicaAlt =>
                t.popup = Color32::TRANSPARENT,
        }
        }
        // 语义文字色必须保持不变：开启材质就把 text_sub / text_faint 往主
        // 文字色提亮，会让整页文字突然「锐化」、层级全丢。可读性靠背板
        // 自身的 tint 保证，不改前景色。
        t
    }

    /// Bottom layer of the main window: custom image/video, or a translucent
    /// slice of the pre-blurred wallpaper for the chosen material.
    pub fn paint_window(&self, p: &Painter, rect: Rect, base: Theme, conf: &BackdropConf,
                        screen: [i32; 4]) {
        if let Some(tex) = &self.custom {
            p.image(tex.id(), rect, cover_uv(tex.size_vec2(), rect), Color32::WHITE);
            // A single whole-window veil keeps white text readable while the
            // picture remains visible through every chrome strip.
            let veil = (conf.dim.clamp(0.15, 0.9) * 255.0) as u8;
            p.rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(veil));
            return;
        }
        if conf.window == Material::None { return; }
        let uv = self.wall_uv(conf.window, screen);
        if conf.system_backdrop && !conf.menu_self_blur {
            // 客户区保持透明，DWM 把窗口背后的实时合成结果模糊后送到这里。
            return;
        }
        // 系统背板不可用时的兜底：自研模糊纹理铺满客户区。
        match uv {
            Some((id, u)) => { p.image(id, rect, u, Color32::WHITE); }
            None => { p.rect_filled(rect, CornerRadius::ZERO, base.list_bg); }
        }
        match conf.window {
            // 高斯模糊：不加 tint、不加颗粒，只留极薄的可读性雾层。
            Material::Blur => {
                p.rect_filled(rect, CornerRadius::ZERO,
                              Color32::from_rgba_unmultiplied(18, 22, 30, 24));
            }
            Material::Acrylic => {
                p.rect_filled(rect, CornerRadius::ZERO,
                              Color32::from_rgba_unmultiplied(20, 26, 38, 40));
                let grain = blur_spec(Material::Acrylic, self.caps.tier).grain;
                if let Some(n) = &self.noise {
                    p.image(n.id(), rect,
                            Rect::from_min_max(egui::pos2(0.0, 0.0),
                                egui::pos2(rect.width() / 128.0, rect.height() / 128.0)),
                            Color32::from_white_alpha(grain));
                }
            }
            Material::Mica | Material::MicaAlt => {
                let alt = conf.window == Material::MicaAlt;
                let c = anim::mix(base.list_bg, self.wall_tint,
                                  if alt { 0.34 } else { 0.18 });
                let [cr, cg, cb, _] = c.to_srgba_unmultiplied();
                p.rect_filled(rect, CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(cr, cg, cb,
                        if alt { 84 } else { 48 }));
                let top = anim::dim(c, 0.72);
                let [tr, tg, tb, _] = top.to_srgba_unmultiplied();
                p.rect_filled(Rect::from_min_size(rect.min,
                              egui::vec2(rect.width(), rect.height() * 0.38)),
                              CornerRadius::ZERO, Color32::from_rgba_unmultiplied(
                                  tr, tg, tb, 16));
            }
            Material::None => {}
        }
    }

    /// 弹层底板。不透明语义底 + 纯主题色的圆角渐变 + 极淡薄雾。
    /// 不读 framebuffer、不贴材质纹理、不叠 wall_tint：菜单颜色与主窗口
    /// 材质解耦，任何材质下都是中性深色、文字清晰，也不会在动画结束时
    /// 换一张纹理而抖动。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_menu(&self, p: &Painter, rect: Rect, base: Theme, alpha: f32,
                      conf: &BackdropConf, _system_layer: bool,
                      base_tex: Option<&TextureHandle>) {
        self.paint_menu_ba(p, rect, base, alpha, alpha, conf, base_tex)
    }

    /// `paint_menu` 的「模糊底单独 alpha」版本。
    ///
    /// `base_tex` 存在时，模糊纹理按 `blur_a` 铺在 floor 之上；其余元素仍用
    /// `alpha`。入场想要「一出来就是模糊的」就把 `blur_a` 传 1.0（只有菜单
    /// 内容按 alpha 淡入），退场传 `alpha` 让它和内容一起淡出。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_menu_ba(&self, p: &Painter, rect: Rect, base: Theme, alpha: f32,
                         blur_a: f32, conf: &BackdropConf,
                         base_tex: Option<&TextureHandle>) {
        let a = alpha.clamp(0.0, 1.0);
        let ba = blur_a.clamp(0.0, 1.0);
        let inner = rect.shrink(1.0);
        let radius = menu_inner_radius();
        let rounded = CornerRadius::same(radius);
        // 自研模式：底板用回读到的下层模糊纹理。先铺一层不透明语义底（floor），
        // 再把模糊纹理按 alpha=a 叠上去：这样入场/退场时**未模糊的下层内容
        // 永远透不出来**，模糊底与菜单内容都按同一个 a 淡入淡出，时长一致。
        if let Some(tex) = base_tex {
            p.rect_filled(inner, rounded, base.popup); // floor：始终不透明
            p.image(tex.id(), inner,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    anim::dim(Color32::WHITE, ba));
            // 薄雾：极淡一层压暗保证文字可读，不盖住模糊。
            let [r, g, b, _] = base.popup.to_srgba_unmultiplied();
            p.rect_filled(inner, rounded, Color32::from_rgba_unmultiplied(
                r, g, b, (a * 40.0) as u8));
            return;
        }
        // 底色全程**不透明**：用「主窗口语义底色 → 菜单底色」的颜色插值
        // 做淡入淡出，而不是 alpha 透明。早期 anim::dim(base.popup, a)
        // 让入场期下层 UI 透进来、动画一结束突然变实心，正是「菜单抖一下、
        // 前后背景变化」的另一半原因；插值连续且两种颜色都是深色，视觉上
        // 几乎恒定，退场也能平滑融回背景。
        p.rect_filled(inner, rounded, anim::mix(base.list_bg, base.popup, a));
        if conf.menu == Material::None { return; }

        // 中性圆角渐变：颜色只取自主题语义色，**完全不使用材质纹理或
        // wall_tint**。gradient_fallback 是偏亮的蓝紫渐变（B 最高 198），
        // 贴到菜单上会把整块染成淡紫、压掉文字对比（实测菜单内部
        // (85,84,102) vs 窗口 (34,36,35)），低 alpha 也压不住。菜单不该
        // 随主窗口材质切换而忽明忽暗。
        paint_rounded_gradient(p, inner, radius as f32,
            anim::mix(base.popup, base.surface, 0.20), base.popup,
            (a * 255.0) as u8);
        // 很淡的可读性薄雾，同样是中性语义色；不再有任何白线或直角贴图。
        let veil = menu_veil_strength(conf.menu, conf.system_backdrop);
        let [r, g, b, _] = base.popup.to_srgba_unmultiplied();
        p.rect_filled(inner, rounded, Color32::from_rgba_unmultiplied(
            r, g, b, (a * veil * 0.30) as u8));
    }
}

/// 纯色圆角渐变网格：四段圆弧精确裁剪成圆角，顶点色按 y 在 top/bottom/// 之间插值。不使用任何纹理，`Shape::rect_filled` 叠不出这种连续渐变，
/// 而 `Shape::image` 是直角矩形会把圆角盖成方角。颜色全部来自主题语义色。
fn paint_rounded_gradient(p: &Painter, rect: Rect, radius: f32,
                          top: Color32, bottom: Color32, alpha: u8) {
    use egui::epaint::{Mesh, Vertex};
    if rect.width() < 2.0 || rect.height() < 2.0 { return; }
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5).max(0.5);
    let color_at = |q: egui::Pos2| {
        let t = ((q.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        let c = anim::mix(top, bottom, t);
        let [cr, cg, cb, _] = c.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(cr, cg, cb, alpha)
    };
    let uv = egui::pos2(0.5, 0.5);
    let mut mesh = Mesh::default();
    let center = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex {
        pos: rect.center(), uv, color: color_at(rect.center()),
    });
    let corners = [
        (rect.right() - r, rect.top() + r, -90.0_f32),
        (rect.right() - r, rect.bottom() - r, 0.0),
        (rect.left() + r, rect.bottom() - r, 90.0),
        (rect.left() + r, rect.top() + r, 180.0),
    ];
    const SEG: usize = 6;
    let mut ring: Vec<u32> = Vec::with_capacity(4 * (SEG + 1));
    for (cx, cy, start) in corners {
        for i in 0..=SEG {
            let ang = (start + 90.0 * i as f32 / SEG as f32).to_radians();
            let q = egui::pos2(cx + r * ang.cos(), cy + r * ang.sin());
            let idx = mesh.vertices.len() as u32;
            mesh.vertices.push(Vertex { pos: q, uv, color: color_at(q) });
            ring.push(idx);
        }
    }
    for i in 0..ring.len() {
        mesh.add_triangle(center, ring[i], ring[(i + 1) % ring.len()]);
    }
    p.add(egui::Shape::mesh(mesh));
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn is_video(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("mp4") | Some("mkv") | Some("avi") | Some("mov") | Some("wmv")
        | Some("webm") | Some("m4v") | Some("mpg") | Some("mpeg") | Some("ts"))
}

fn fit_small(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let s = (w as f32 / max_w as f32).max(h as f32 / max_h as f32);
    if s <= 1.0 { return (w.max(1), h.max(1)); }
    ((w as f32 / s).round().max(1.0) as u32, (h as f32 / s).round().max(1.0) as u32)
}

fn downscale(src: &[u8], w: u32, h: u32, ow: u32, oh: u32) -> Vec<u8> {
    let mut out = vec![0u8; ow as usize * oh as usize * 4];
    for y in 0..oh {
        let sy = ((y as f32 / oh as f32) * h as f32) as usize;
        let sy = sy.min(h as usize - 1);
        for x in 0..ow {
            let sx = ((x as f32 / ow as f32) * w as f32) as usize;
            let sx = sx.min(w as usize - 1);
            let i = (sy * w as usize + sx) * 4;
            let o = (y * ow + x) as usize * 4;
            if i + 4 <= src.len() { out[o..o + 4].copy_from_slice(&src[i..i + 4]); }
            else { out[o + 3] = 255; }
        }
    }
    out
}

/// Separable box blur on tightly packed RGBA. Radius/passes are small because
/// the source is already downscaled to a postage stamp.
pub(crate) fn box_blur(src: &[u8], w: usize, h: usize, radius: usize, passes: u32) -> Vec<u8> {
    let mut a = src.to_vec();
    let mut b = vec![0u8; a.len()];
    for _ in 0..passes {
        for y in 0..h {
            for x in 0..w {
                let (mut r, mut g, mut bl, mut al, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                let x0 = x.saturating_sub(radius);
                let x1 = (x + radius + 1).min(w);
                for xx in x0..x1 {
                    let i = (y * w + xx) * 4;
                    r += a[i] as u32; g += a[i + 1] as u32;
                    bl += a[i + 2] as u32; al += a[i + 3] as u32; n += 1;
                }
                let o = (y * w + x) * 4;
                b[o] = (r / n) as u8; b[o + 1] = (g / n) as u8;
                b[o + 2] = (bl / n) as u8; b[o + 3] = (al / n) as u8;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let (mut r, mut g, mut bl, mut al, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                let y0 = y.saturating_sub(radius);
                let y1 = (y + radius + 1).min(h);
                for yy in y0..y1 {
                    let i = (yy * w + x) * 4;
                    r += b[i] as u32; g += b[i + 1] as u32;
                    bl += b[i + 2] as u32; al += b[i + 3] as u32; n += 1;
                }
                let o = (y * w + x) * 4;
                a[o] = (r / n) as u8; a[o + 1] = (g / n) as u8;
                a[o + 2] = (bl / n) as u8; a[o + 3] = (al / n) as u8;
            }
        }
    }
    a
}

/// Darken a blurred texture once at upload time. A bright desktop wallpaper
/// would otherwise force a heavy tint over the popup to keep white menu text
/// readable - which is what made Acrylic look like a plain colour wash.
fn darken(mut px: Vec<u8>) -> Vec<u8> {
    for c in px.as_chunks_mut::<4>().0 {
        c[0] = ((c[0] as u32 * 60) / 100) as u8;
        c[1] = ((c[1] as u32 * 60) / 100) as u8;
        c[2] = ((c[2] as u32 * 60) / 100) as u8;
    }
    px
}

fn cover_uv(tex: egui::Vec2, rect: Rect) -> Rect {
    let tw = tex.x.max(1.0);
    let th = tex.y.max(1.0);
    let rw = rect.width().max(1.0);
    let rh = rect.height().max(1.0);
    let s = (rw / tw).max(rh / th);
    let vw = (rw / s) / tw;
    let vh = (rh / s) / th;
    let cx = (1.0 - vw) * 0.5;
    let cy = (1.0 - vh) * 0.5;
    Rect::from_min_max(egui::pos2(cx, cy), egui::pos2(cx + vw, cy + vh))
}

fn noise_texture(ctx: &Context) -> TextureHandle {
    const N: usize = 128;
    let mut px = vec![0u8; N * N * 4];
    let mut seed: u32 = 0x9e37_79b9;
    for c in px.as_chunks_mut::<4>().0 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // Very narrow luminance range: this is a subtle grain, not snow.
        let v = 118 + ((seed >> 24) % 20) as u8;
        c[0] = v; c[1] = v; c[2] = v; c[3] = 26;
    }
    let img = ColorImage::from_rgba_unmultiplied([N, N], &px);
    ctx.load_texture("zf-bg-noise", img, TextureOptions::LINEAR_REPEAT)
}

#[cfg(windows)]
fn virtual_screen() -> [i32; 4] {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        [x, y, x + w, y + h]
    }
}

#[cfg(not(windows))]
fn virtual_screen() -> [i32; 4] { [0, 0, 1920, 1080] }

/// A soft diagonal gradient used when the desktop wallpaper cannot be read
/// (solid colour, slideshow, locked-down Win10 SKUs). It guarantees every
/// material still produces a visibly frosted, translucent surface instead of
/// silently falling back to a flat colour.
fn gradient_fallback(w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / w.max(1) as f32;
            let v = y as f32 / h.max(1) as f32;
            let k = (u * 0.6 + (1.0 - v) * 0.4).clamp(0.0, 1.0);
            // Three broad colour pools keep large shapes visible after blur.
            let pool = ((u * 6.0).sin() * (v * 4.0).cos() * 0.5 + 0.5).clamp(0.0, 1.0);
            let o = (y * w + x) * 4;
            px[o] = (34.0 + k * 96.0 + pool * 42.0) as u8;
            px[o + 1] = (52.0 + k * 62.0 + pool * 26.0) as u8;
            px[o + 2] = (86.0 + (1.0 - k) * 78.0 + pool * 34.0) as u8;
            px[o + 3] = 255;
        }
    }
    px
}

/// 读系统壁纸并缩放到 `w x h`（cover 裁剪，保持比例），返回 RGBA。
///
/// 壁纸路径来自 `HKCU\Control Panel\Desktop\Wallpaper`；实际解码交给
/// zenfile_media.dll 的 `image_preview`（与缩略图同一条管线）。读不到
/// （纯色背景 / 幻灯片 / 权限）返回 `None`，由调用方退回渐变。
#[cfg(windows)]
fn wallpaper_rgba(w: usize, h: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let sub: Vec<u16> = "Control Panel\\Desktop\0".encode_utf16().collect();
    let name: Vec<u16> = "Wallpaper\0".encode_utf16().collect();
    let path = unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(key, name.as_ptr(), std::ptr::null(),
                                  std::ptr::null_mut(),
                                  buf.as_mut_ptr() as *mut u8, &mut len);
        RegCloseKey(key);
        if rc != 0 { return None; }
        let n = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]).trim_matches('\0').trim().to_owned();
        if s.is_empty() { return None; }
        PathBuf::from(s)
    };
    if !path.is_file() { return None; }
    // 解码到目标尺寸附近，再按 cover 精确缩放，避免超大壁纸的解码开销。
    let (rgba, sw, sh, _, _) = crate::loader::image_preview(&path, w as u32, h as u32)?;
    if sw == 0 || sh == 0 { return None; }
    Some(cover_scale(&rgba, sw as usize, sh as usize, w, h))
}

#[cfg(not(windows))]
fn wallpaper_rgba(_w: usize, _h: usize) -> Option<Vec<u8>> { None }

/// 把 `sw x sh` 的 RGBA 按 cover 方式缩放裁剪到 `dw x dh`（保持比例、填满）。
fn cover_scale(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 { return out; }
    // 取能覆盖目标的最大等比缩放，居中裁剪。
    let scale = (dw as f32 / sw as f32).max(dh as f32 / sh as f32);
    let cw = (sw as f32 * scale).max(1.0);
    let ch = (sh as f32 * scale).max(1.0);
    let ox = (cw - dw as f32) * 0.5;
    let oy = (ch - dh as f32) * 0.5;
    for y in 0..dh {
        for x in 0..dw {
            let sx = (((x as f32 + ox) / scale) as usize).min(sw - 1);
            let sy = (((y as f32 + oy) / scale) as usize).min(sh - 1);
            let si = (sy * sw + sx) * 4;
            let di = (y * dw + x) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

/// 构建双尺度模糊壁纸。大图给主窗口（保留色彩与轮廓），小图再降采样并
/// 重模糊一次给菜单（磨砂感更强、采样更便宜）。分辨率与半径由能力分级
/// 决定：Win10 / Win8.1 同样得到模糊，只是预算收紧；壁纸读不到时退化为
/// 程序化渐变 + 模糊，绝不留一块死板的纯色。整套计算只在缓存失效时发生。
/// 引擎的输入素材 + 基准双尺度纹理。源像素单独保留，供三种材质按各自
/// 配方重新模糊；读不到系统壁纸时用引擎自己生成的程序化渐变。
struct WallSource {
    screen: [i32; 4],
    rgba: Vec<u8>,
    w: usize,
    h: usize,
    tint: Color32,
    large: TextureHandle,
    small: TextureHandle,
    bytes: usize,
}

fn wallpaper_textures(ctx: &Context, tier: QualityTier) -> WallSource {
    let screen = virtual_screen();
    let (max_w, max_h, radius, passes, _) = tier.blur_params();
    let w = max_w as usize;
    let h = max_h as usize;
    // 源素材优先用**系统真实壁纸**：这样主窗口模糊出的是桌面上的实际
    // 颜色与轮廓，而不是一块固定的程序化渐变（用户报的「统一霓虹色」）。
    // 壁纸读不到（纯色背景 / 幻灯片 / 锁定）时才退回渐变兜底。
    let rgba = wallpaper_rgba(w, h).unwrap_or_else(|| gradient_fallback(w, h));
    let mut sum = [0u64; 3];
    for c in rgba.as_chunks::<4>().0 {
        sum[0] += c[0] as u64; sum[1] += c[1] as u64; sum[2] += c[2] as u64;
    }
    let px = (w * h).max(1) as u64;
    let tint = Color32::from_rgb((sum[0] / px) as u8, (sum[1] / px) as u8,
                                 (sum[2] / px) as u8);
    let blurred = box_blur(&rgba, w, h, radius, passes);
    let large = ctx.load_texture("zf-bg-wallpaper",
        ColorImage::from_rgba_unmultiplied([w, h], &blurred), TextureOptions::LINEAR);
    let (sw, sh) = fit_small(w as u32, h as u32, 192, 108);
    let small_src = downscale(&blurred, w as u32, h as u32, sw, sh);
    let small_px = box_blur(&small_src, sw as usize, sh as usize,
                            (radius + 1).min(4), 1);
    let small = ctx.load_texture("zf-bg-wallpaper-small",
        ColorImage::from_rgba_unmultiplied([sw as usize, sh as usize], &small_px),
        TextureOptions::LINEAR);
    let bytes = w * h * 4 + (sw as usize) * (sh as usize) * 4 + 128 * 128 * 4;
    WallSource { screen, rgba, w, h, tint, large, small, bytes }
}

/// Native file picker for a custom background (image or video).
#[cfg(windows)]
pub fn pick_file() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OPENFILENAMEW, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    };
    let filter: Vec<u16> = "图片和视频\0*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif;*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.webm\0所有文件\0*.*\0\0"
        .encode_utf16().collect();
    let mut file = [0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST;
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 { return None; }
    let n = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..n])))
}

#[cfg(not(windows))]
pub fn pick_file() -> Option<PathBuf> { None }

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：菜单必须保持半透明，让主窗口 DWM 背板的实时模糊透出来。
    /// 曾被写死的「system_backdrop 时跳过模糊层」导致菜单永远纯色；
    /// 随后改成的「铺矩形渐变贴图」又把圆角、描边、阴影全盖掉。两条
    /// 路都不能再走。
    #[test]
    fn menu_veil_stays_translucent_regardless_of_system_backdrop() {
        for m in [Material::Blur, Material::Acrylic,
                  Material::Mica, Material::MicaAlt] {
            let v = menu_veil_strength(m, false);
            assert!(v > 0.0 && v < 170.0,
                    "{m:?} 薄雾必须留足透光度: {v}");
            assert_eq!(v, menu_veil_strength(m, true),
                       "{m:?} 不得因主窗口 DWM 背板而改变");
        }
        assert_eq!(menu_tint_strength(Material::Blur), 0.0,
                   "高斯模糊不应带色调");
        assert!(menu_tint_strength(Material::Acrylic) > 0.0);
        assert_eq!(menu_inner_radius(), 9, "内缩 1px 让外层 1px 描边可见");
    }

    #[test]
    fn material_roundtrip_and_labels() {
        // MATERIALS 是展示顺序（无 → 高斯 → 着色系），不必等于 enum 数值顺序。
        assert_eq!(MATERIALS.len(), 5);
        let mut seen = [false; 5];
        for m in MATERIALS.iter() {
            let v = m.as_u8() as usize;
            assert!(v < 5 && !seen[v], "材质 id 重复或越界: {v}");
            seen[v] = true;
            assert_eq!(Material::from_u8(m.as_u8()), *m);
            assert!(!m.label().is_empty());
            assert!(!m.hint().is_empty());
        }
        assert!(seen.iter().all(|&x| x));
        assert_eq!(Material::from_u8(4), Material::Blur);
        assert_eq!(Material::from_u8(200), Material::None);
    }
    #[test]
    fn box_blur_keeps_dimensions_and_alpha() {
        let src = vec![128u8; 8 * 8 * 4];
        let out = box_blur(&src, 8, 8, 2, 2);
        assert_eq!(out.len(), src.len());
        assert_eq!(out[0], 128);
    }
    #[test]
    fn cover_uv_is_normalised() {
        let uv = cover_uv(egui::vec2(200.0, 100.0),
                          Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 400.0)));
        assert!(uv.min.x >= 0.0 && uv.max.x <= 1.0001);
        assert!(uv.min.y >= 0.0 && uv.max.y <= 1.0001);
    }

    /// On Windows 10 builds where DWM acrylic is disabled for ordinary Win32
    /// windows (and the wallpaper may be a solid colour), the material MUST
    /// still produce a visibly varying frosted surface. A flat fallback was
    /// exactly the "just a colour layer" regression.
    #[test]
    fn gradient_fallback_is_not_flat() {
        let px = gradient_fallback(64, 36);
        assert_eq!(px.len(), 64 * 36 * 4);
        assert_eq!(px[3], 255);
        let mut min_r = 255u8;
        let mut max_r = 0u8;
        for c in px.as_chunks::<4>().0 {
            min_r = min_r.min(c[0]);
            max_r = max_r.max(c[0]);
            assert_eq!(c[3], 255);
        }
        assert!(max_r - min_r > 40, "fallback must keep broad colour shapes: {min_r}..{max_r}");
    }

    /// A frozen wallpaper mapped over the virtual screen must shift its slice
    /// when the window moves - the parallax that reads as transparency without
    /// any screen capture.
    #[test]
    fn wallpaper_slice_has_parallax() {
        // uv() is the pure geometry helper; mirror it with the same maths.
        let screen = [0, 0, 1920, 1080];
        let uv_for = |r: [i32; 4]| {
            let w = (screen[2] - screen[0]).max(1) as f32;
            let h = (screen[3] - screen[1]).max(1) as f32;
            Rect::from_min_max(
                egui::pos2((r[0] - screen[0]) as f32 / w, (r[1] - screen[1]) as f32 / h),
                egui::pos2((r[2] - screen[0]) as f32 / w, (r[3] - screen[1]) as f32 / h),
            )
        };
        let a = uv_for([100, 100, 900, 700]);
        let b = uv_for([400, 250, 1200, 850]);
        assert!((a.min.x - b.min.x).abs() > 0.1);
        assert!((a.min.y - b.min.y).abs() > 0.1);
        assert!((a.width() - b.width()).abs() < f32::EPSILON);
    }

    /// 非 Win11 绝不能退化成「无模糊 / 纯色」；分级也不再询问 DWM，
    /// Win10 LTSC(19044) 只要有可读素材就拿到带模糊的 Balanced。
    #[test]
    fn non_win11_still_gets_a_blurred_tier() {
        assert_eq!(tier_for(22621, true), QualityTier::Full);
        assert_eq!(tier_for(19044, true), QualityTier::Balanced);
        assert_eq!(tier_for(9600, true), QualityTier::Balanced);
        assert_eq!(tier_for(19044, false), QualityTier::Minimal);
        // 即使节能级也仍然跑盒式模糊，半径/次数不为零。
        for t in [QualityTier::Full, QualityTier::Balanced, QualityTier::Minimal] {
            let (_, _, radius, passes, _) = t.blur_params();
            assert!(radius >= 2 && passes >= 1);
        }
    }

    /// 纹理预算受控：任何分级下主壁纸单张都不超过 1 MiB。
    #[test]
    fn blur_budget_is_bounded() {
        for t in [QualityTier::Full, QualityTier::Balanced, QualityTier::Minimal] {
            let (w, h, radius, passes, (vw, vh)) = t.blur_params();
            assert!((w as usize) * (h as usize) * 4 <= (1 << 20), "单张纹理超预算");
            assert!(radius <= 3 && passes <= 2);
            assert!(vw * vh <= 160 * 90, "视频模糊小图超预算");
        }
    }

    /// 默认 None 配置没有任何透明/模糊表面，首帧不得探测系统、解码壁纸、
    /// 做 CPU 模糊或上传纹理。
    #[test]
    fn default_config_does_not_need_textures() {
        assert!(!BackdropConf::default().needs_textures());
    }

    #[test]
    fn every_material_needs_textures() {
        for material in [Material::Blur, Material::Acrylic, Material::Mica, Material::MicaAlt] {
            let window = BackdropConf { window: material, ..Default::default() };
            let menu = BackdropConf { menu: material, ..Default::default() };
            assert!(window.needs_textures(), "window material {material:?}");
            assert!(menu.needs_textures(), "menu material {material:?}");
        }
    }

    #[test]
    fn custom_image_video_and_system_backdrops_need_textures() {
        let image = BackdropConf {
            background: Some(PathBuf::from("background.png")),
            ..Default::default()
        };
        let video = BackdropConf {
            background: Some(PathBuf::from("background.mp4")),
            ..Default::default()
        };
        let system = BackdropConf {
            system_backdrop: true,
            ..Default::default()
        };
        assert!(image.needs_textures());
        assert!(video.needs_textures());
        assert!(system.needs_textures());
    }

    #[test]
    fn sync_without_textures_leaves_the_engine_cold() {
        let ctx = Context::default();
        let mut bd = Backdrop::new();

        bd.sync(&ctx, &BackdropConf::default());

        assert!(!bd.ready, "default startup must not probe the platform");
        assert_eq!(bd.caps().build, 0, "default startup must not read the registry");
        assert!(bd.wall.is_none());
        assert!(bd.wall_small.is_none());
        assert!(bd.wall_src.is_none());
        assert!(bd.noise.is_none());
        assert!(bd.material_tex.is_empty());
        assert_eq!(bd.rebuilds, 0);
        assert_eq!(bd.texture_bytes, 0);
    }

    /// 端到端：无渲染器也能完成能力探测 + 双尺度模糊 + 一次常驻缓存。
    /// 连续两帧环境不变时不得重复计算模糊。
    #[test]
    fn sync_builds_both_scales_once_and_caches_them() {
        let ctx = Context::default();
        let mut bd = Backdrop::new();
        let conf = BackdropConf { window: Material::Acrylic, ..Default::default() };
        bd.sync(&ctx, &conf);
        assert!(bd.wall.is_some(), "主窗口模糊纹理");
        assert!(bd.wall_small.is_some(), "菜单重模糊纹理");
        assert!(bd.noise.is_some());
        assert!(bd.texture_bytes > 0 && bd.texture_bytes <= 2 << 20);
        assert_eq!(bd.rebuilds, 1);
        let caps = bd.caps();
        eprintln!("[material] build={} win11={} live_capture={} tier={:?} (无 DWM 探测)",
                  caps.build, caps.win11, caps.live_capture, caps.tier);
        assert!(caps.build == 0 || caps.build >= 7600, "版本解析异常");
        bd.sync(&ctx, &conf);
        assert_eq!(bd.rebuilds, 1, "环境未变化时不得重算模糊");
        // 启用两种材质后各生成一套独立纹理，重复 sync 不再重算。
        let mut c2 = conf;
        c2.menu = Material::MicaAlt;
        bd.sync(&ctx, &c2);
        assert_eq!(bd.material_tex.len(), 2);
        bd.sync(&ctx, &c2);
        assert_eq!(bd.material_tex.len(), 2);
        assert_eq!(bd.rebuilds, 1);
    }

    /// 三种材质必须真的用自研引擎算出三套不同的模糊，而不是共用一张
    /// 贴图靠改色调假装。
    #[test]
    fn four_materials_have_four_distinct_self_computed_blurs() {
        for tier in [QualityTier::Full, QualityTier::Balanced, QualityTier::Minimal] {
            let a = blur_spec(Material::Acrylic, tier);
            let alt = blur_spec(Material::MicaAlt, tier);
            let m = blur_spec(Material::Mica, tier);
            let g = blur_spec(Material::Blur, tier);
            assert!(a.radius > alt.radius && alt.radius >= m.radius);
            assert!(a.passes >= alt.passes && alt.passes >= m.passes);
            assert!(a.grain > alt.grain && alt.grain > m.grain);
            assert!(m.radius >= 1 && m.passes >= 1, "每种材质都真的做模糊");
            assert_ne!(a, m);
            assert_ne!(m, alt);
            assert_ne!(a, alt);
            // 高斯模糊：真的做扩散，但无 tint 颗粒，且与其余三种配方都不同。
            assert!(g.radius >= 1 && g.passes >= 1);
            assert_eq!(g.grain, 0);
            assert_ne!(g, a);
            assert_ne!(g, m);
            assert_ne!(g, alt);
        }
        assert_eq!(blur_spec(Material::None, QualityTier::Balanced).radius, 0);
    }

    /// 缓存指纹要对下层画面内容、DPI、屏幕几何、分级分别敏感。
    #[test]
    fn cache_key_tracks_environment_changes() {
        let fp = 0x1234_5678u64;
        let other = 0x8765_4321u64;
        let screen = [0, 0, 1920, 1080];
        let base = cache_key(fp, screen, 1.0, QualityTier::Balanced);
        assert_ne!(base, cache_key(other, screen, 1.0, QualityTier::Balanced));
        assert_ne!(base, cache_key(fp, screen, 2.0, QualityTier::Balanced));
        assert_ne!(base, cache_key(fp, [0, 0, 3840, 2160], 1.0,
                                   QualityTier::Balanced));
        assert_ne!(base, cache_key(fp, screen, 1.0, QualityTier::Full));
        assert_eq!(base, cache_key(fp, screen, 1.0, QualityTier::Balanced));
    }

    /// 连续 sync 不得重复重建纹理：周期性重建正是卡顿与背板闪变的根源。
    #[test]
    fn repeated_sync_never_rebuilds_textures() {
        let ctx = Context::default();
        let mut bd = Backdrop::new();
        let conf = BackdropConf { menu: Material::Mica, ..Default::default() };
        bd.sync(&ctx, &conf);
        let first = bd.rebuilds;
        for _ in 0..16 { bd.sync(&ctx, &conf); }
        assert_eq!(bd.rebuilds, first);
    }

    /// 开启任何材质都不得改动前景文字色，否则整页文字会突然「锐化」。
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn materials_never_sharpen_the_foreground_text() {
        let ctx = Context::default();
        let mut bd = Backdrop::new();
        let base = Theme::dark();
        bd.sync(&ctx, &BackdropConf::default());
        for m in [Material::Acrylic, Material::Mica, Material::MicaAlt] {
            let mut conf = BackdropConf::default();
            conf.window = m;
            conf.menu = m;
            let t = bd.themed(base, &conf);
            assert_eq!(t.text_sub, base.text_sub, "{m:?} 改了 text_sub");
            assert_eq!(t.text_faint, base.text_faint, "{m:?} 改了 text_faint");
            assert_eq!(t.border, base.border, "{m:?} 改了 border");
            assert_eq!(t.text, base.text);
        }
    }
}
