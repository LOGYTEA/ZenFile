//! Settings > Layout: a WYSIWYG, drag-and-drop blueprint editor.
//!
//! The preview is a miniature rendering of the REAL shell: title / address /
//! command bars with their ordered button chips, navigation tree, file list,
//! preview pane and status bar, laid out at the same proportions as the live
//! window. Bars are long strips, buttons are buttons, and panes fill their
//! columns. Every brick and every chip inside a bar can be dragged; chips can
//! be reordered inside a bar or moved between bars. A brick dropped anywhere
//! outside the preview is removed. All motion goes through `anim::number`, so
//! both containers and chips glide into their new slots.

#![allow(clippy::too_many_arguments)]

use super::*;
use crate::anim;
use egui::{ColorImage, TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Real-window reference texture
//
// `assets/layout-preview/window.png` is a literal 1320x840 capture of the
// CURRENT file-manager window (file tab, dark theme, native flat icon+text
// buttons). It is compiled at FULL 1320x840 resolution - the old 660x420
// half-resolution texture was being magnified and looked blurry. Every brick
// crops the rectangle of that capture which corresponds to its own position,
// at ONE uniform scale, so no row is ever stretched.
//
// Measured from the capture (see ui::strip_full_width for the same rule):
//
//   y   0.. 40  tab / title strip   FULL width
//   y  40.. 84  address bar         FULL width
//   y  84..130  command bar         content columns only (x >= 224)
//   y 130..812  content             content columns only
//   y 812..840  status bar          content columns only
//   x   0..224  navigation pane     y 84..840 (owns the bottom corner)
//   x 224..1320 content columns
// ---------------------------------------------------------------------------

const REF_W: f32 = 1320.0;
const REF_H: f32 = 840.0;
const TEX_W: usize = 1320;
const TEX_H: usize = 840;

const Y_TITLE: (f32, f32) = (0.0, 40.0);
const Y_ADDR: (f32, f32) = (40.0, 84.0);
const Y_CMD: (f32, f32) = (84.0, 130.0);
const Y_BODY: (f32, f32) = (130.0, 812.0);
const Y_STATUS: (f32, f32) = (812.0, 840.0);
const X_NAV: (f32, f32) = (0.0, 224.0);
const X_CONTENT: (f32, f32) = (224.0, 1320.0);
const X_PREVIEW: (f32, f32) = (1032.0, 1320.0);
const X_ADDR_TAIL: f32 = 136.0;

/// Flat chrome colour sampled from the capture at (700, 20): (37,37,37).
fn ref_chrome() -> Color32 { Color32::from_rgb(37, 37, 37) }

/// Background sampled from each real region (used only to fill letterbox gaps).
fn ref_bg(kind: LayoutKind) -> Color32 {
    match kind {
        LayoutKind::Content => Color32::from_rgb(28, 28, 28),
        LayoutKind::PreviewPane => Color32::from_rgb(30, 30, 30),
        _ => ref_chrome(),
    }
}

/// The exact pixel rectangle of each native button in the real capture
/// (`window.png`, flat icon+text buttons). Every draggable button in the
/// preview is painted from this crop instead of being drawn from primitives,
/// so even a reordered chip is a piece of the real window.
fn btn_src(btn: LayoutButton) -> Rect {
    let (x0, y0, x1, y1) = match btn {
        // Address bar: four flat icon buttons and the search field.
        LayoutButton::Back    => (8.0, 40.0, 38.0, 84.0),
        LayoutButton::Forward => (40.0, 40.0, 70.0, 84.0),
        LayoutButton::Up      => (72.0, 40.0, 102.0, 84.0),
        LayoutButton::Refresh => (104.0, 40.0, 134.0, 84.0),
        LayoutButton::Search  => (1088.0, 40.0, 1314.0, 84.0),
        // Command bar now starts at x=224: the sidebar owns the left column.
        LayoutButton::NewFolder => (232.0, 84.0, 326.0, 130.0),
        LayoutButton::Cut       => (334.0, 84.0, 408.0, 130.0),
        LayoutButton::Copy      => (410.0, 84.0, 484.0, 130.0),
        LayoutButton::Paste     => (486.0, 84.0, 560.0, 130.0),
        LayoutButton::Rename    => (562.0, 84.0, 636.0, 130.0),
        LayoutButton::Share     => (638.0, 84.0, 712.0, 130.0),
        LayoutButton::Delete    => (714.0, 84.0, 788.0, 130.0),
        LayoutButton::Sort      => (1046.0, 84.0, 1124.0, 130.0),
        LayoutButton::View      => (1126.0, 84.0, 1204.0, 130.0),
        LayoutButton::More      => (1206.0, 84.0, 1240.0, 130.0),
    };
    ref_uv(x0, y0, x1, y1)
}

/// Native button order of each bar in the real window. When a bar still has
/// exactly this order, the whole real row is shown untouched; chips are only
/// re-laid (from real button crops) once the user actually reorders them.
fn stock_buttons(kind: LayoutKind) -> &'static [LayoutButton] {
    match kind {
        LayoutKind::AddressBar | LayoutKind::DirectoryBar => &[
            LayoutButton::Back, LayoutButton::Forward, LayoutButton::Up,
            LayoutButton::Refresh, LayoutButton::Search,
        ],
        LayoutKind::CommandBar => &[
            LayoutButton::NewFolder, LayoutButton::Cut, LayoutButton::Copy,
            LayoutButton::Paste, LayoutButton::Rename, LayoutButton::Share,
            LayoutButton::Delete, LayoutButton::Sort, LayoutButton::View,
            LayoutButton::More,
        ],
        _ => &[],
    }
}

/// x ranges of the native buttons inside each bar, in reference-window
/// pixels. Chip hit-boxes in the miniature are mapped onto these exact
/// rectangles, so grabbing "复制" really grabs the real 复制 button.
const ADDR_SLOTS: &[(f32, f32)] = &[
    (8.0, 38.0), (40.0, 70.0), (72.0, 102.0), (104.0, 134.0), (1088.0, 1314.0),
];
const CMD_SLOTS: &[(f32, f32)] = &[
    (232.0, 326.0), (334.0, 408.0), (410.0, 484.0), (486.0, 560.0),
    (562.0, 636.0), (638.0, 712.0), (714.0, 788.0),
    (1046.0, 1124.0), (1126.0, 1204.0), (1206.0, 1240.0),
];

/// 参考截图，PNG（93 KB）。`window.rgb` 是同一张图的未压缩副本（3.3 MB），
/// 曾经被打进 DLL 又随安装包发一遍：解码成本一次几十毫秒，换 3.2 MB 体积。
static REF_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"), "/../../assets/layout-preview/window.png"));

/// 解码参考截图为 `ColorImage`；尺寸不足或数据损坏时返回 None（预览退化为
/// 结构化绘制）。
fn decode_ref() -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(REF_PNG, image::ImageFormat::Png)
        .ok()?.to_rgb8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < TEX_W || h < TEX_H { return None; }
    Some(ColorImage::from_rgb([w, h], img.as_raw()))
}

fn ref_uv(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    Rect::from_min_max(
        egui::pos2(x0 / REF_W, y0 / REF_H),
        egui::pos2(x1 / REF_W, y1 / REF_H),
    )
}

/// The texture lives in egui's per-context temp store, so it is decoded once
/// per session instead of once per frame.
/// Legacy captured-window texture. The blueprint is now drawn
/// structurally so a live drop can be rendered; kept for the icon atlas path.
#[allow(dead_code)]
fn ref_texture(ctx: &Context) -> Option<TextureHandle> {
    let id = Id::new("zf-layout-window-ref-v3");
    if let Some(t) = ctx.data(|m| m.get_temp::<TextureHandle>(id)) { return Some(t); }
    let image = decode_ref()?;
    // Mipmapped minification keeps the miniature crisp when the card is small;
    // when the card grows we are sampling the full-resolution capture, so
    // there is no upscaling blur any more.
    let opts = TextureOptions {
        magnification: TextureFilter::Linear,
        minification: TextureFilter::Linear,
        wrap_mode: TextureWrapMode::ClampToEdge,
        mipmap_mode: Some(TextureFilter::Linear),
    };
    let tex = ctx.load_texture("zf-layout-window-ref", image, opts);
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    Some(tex)
}

fn ref_image(p: &Painter, tex: &TextureHandle, r: Rect, uv: Rect) {
    p.image(tex.id(), r, uv, Color32::WHITE);
}

/// Letterbox a texture crop into `dst` WITHOUT distorting it. The palette
/// cells are much wider/shorter than a real button, so stretching a button
/// crop into one turned the glyphs into unreadable smears. Keeping the source
/// aspect ratio is what makes the control strip readable.
fn fit_into(sw: f32, sh: f32, dst: Rect) -> Rect {
    if sw <= 0.0 || sh <= 0.0 || dst.width() <= 0.0 || dst.height() <= 0.0 { return dst; }
    let s = (dst.width() / sw).min(dst.height() / sh);
    let w = sw * s;
    let h = sh * s;
    Rect::from_min_size(
        egui::pos2(dst.center().x - w * 0.5, dst.center().y - h * 0.5),
        egui::vec2(w, h),
    )
}

// ---------------------------------------------------------------------------
// Palette icon atlas: fifteen 32x36 tiles cut at FULL resolution straight out
// of `window.png`, one per button in LAYOUT_PALETTE (same order). The window
// texture is half resolution, which is perfect for the miniature but too soft
// for a small toolbox icon; these tiles keep every glyph pixel real and crisp.
// No glyph in this atlas is drawn from primitives.
// ---------------------------------------------------------------------------
const ICON_TILE_W: usize = 32;
const ICON_TILE_H: usize = 36;
const ICON_TILES: usize = 15;
static ICON_RGB: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"), "/../../assets/layout-preview/palette-icons.rgb"));

fn icon_texture(ctx: &Context) -> Option<TextureHandle> {
    let id = Id::new("zf-layout-palette-icons-v1");
    if let Some(t) = ctx.data(|m| m.get_temp::<TextureHandle>(id)) { return Some(t); }
    let need = ICON_TILE_W * ICON_TILES * ICON_TILE_H * 3;
    if ICON_RGB.len() < need { return None; }
    let pixels: Vec<Color32> = ICON_RGB[..need].as_chunks::<3>().0.iter()
        .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
        .collect();
    let image = ColorImage { size: [ICON_TILE_W * ICON_TILES, ICON_TILE_H], pixels };
    let tex = ctx.load_texture("zf-layout-palette-icons", image, TextureOptions::LINEAR);
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    Some(tex)
}

fn icon_uv(btn: LayoutButton) -> Rect {
    let mut i = 0usize;
    for &k in LAYOUT_PALETTE {
        match k {
            LayoutKind::Button(b) if b == btn => break,
            LayoutKind::Button(_) => i += 1,
            _ => {}
        }
    }
    let i = i.min(ICON_TILES - 1) as f32;
    let w = (ICON_TILE_W * ICON_TILES) as f32;
    Rect::from_min_max(
        egui::pos2(i * ICON_TILE_W as f32 / w, 0.0),
        egui::pos2((i + 1.0) * ICON_TILE_W as f32 / w, 1.0),
    )
}

/// Everything that can be dropped into the preview. Bars first, then the
/// individual buttons that can live inside those bars.
const LAYOUT_PALETTE: &[LayoutKind] = &[
    LayoutKind::TitleBar,
    LayoutKind::AddressBar,
    LayoutKind::DirectoryBar,
    LayoutKind::CommandBar,
    LayoutKind::NavPane,
    LayoutKind::PreviewPane,
    LayoutKind::Content,
    LayoutKind::StatusBar,
    LayoutKind::BlankBar,
    LayoutKind::Spacer,
    LayoutKind::Separator,
    LayoutKind::Button(LayoutButton::NewFolder),
    LayoutKind::Button(LayoutButton::Refresh),
    LayoutKind::Button(LayoutButton::Back),
    LayoutKind::Button(LayoutButton::Forward),
    LayoutKind::Button(LayoutButton::Up),
    LayoutKind::Button(LayoutButton::Copy),
    LayoutKind::Button(LayoutButton::Paste),
    LayoutKind::Button(LayoutButton::Delete),
    LayoutKind::Button(LayoutButton::Sort),
    LayoutKind::Button(LayoutButton::View),
    LayoutKind::Button(LayoutButton::More),
    LayoutKind::Button(LayoutButton::Search),
    LayoutKind::Button(LayoutButton::Cut),
    LayoutKind::Button(LayoutButton::Rename),
    LayoutKind::Button(LayoutButton::Share),
];

pub(super) fn kind_icon(k: LayoutKind) -> MonoIcon {
    match k {
        LayoutKind::TitleBar => MonoIcon::AppsList,
        LayoutKind::AddressBar => MonoIcon::Navigation,
        LayoutKind::DirectoryBar => MonoIcon::FolderOpen,
        LayoutKind::CommandBar => MonoIcon::AppsListDetail,
        LayoutKind::NavPane => MonoIcon::PanelLeft,
        LayoutKind::PreviewPane => MonoIcon::PanelRight,
        LayoutKind::Content => MonoIcon::Grid,
        LayoutKind::StatusBar => MonoIcon::NumberRow,
        LayoutKind::BlankBar => MonoIcon::Square,
        LayoutKind::Spacer => MonoIcon::ArrowLeft,
        LayoutKind::Separator => MonoIcon::Subtract,
        LayoutKind::Button(LayoutButton::NewFolder) => MonoIcon::FolderAdd,
        LayoutKind::Button(LayoutButton::Refresh) => MonoIcon::Refresh,
        LayoutKind::Button(LayoutButton::Back) => MonoIcon::ArrowLeft,
        LayoutKind::Button(LayoutButton::Forward) => MonoIcon::ArrowRight,
        LayoutKind::Button(LayoutButton::Up) => MonoIcon::ArrowUp,
        LayoutKind::Button(LayoutButton::Copy) => MonoIcon::Copy,
        LayoutKind::Button(LayoutButton::Paste) => MonoIcon::Paste,
        LayoutKind::Button(LayoutButton::Delete) => MonoIcon::Delete,
        LayoutKind::Button(LayoutButton::Sort) => MonoIcon::Sort,
        LayoutKind::Button(LayoutButton::View) => MonoIcon::View,
        LayoutKind::Button(LayoutButton::More) => MonoIcon::More,
        LayoutKind::Button(LayoutButton::Search) => MonoIcon::Search,
        LayoutKind::Button(LayoutButton::Cut) => MonoIcon::Cut,
        LayoutKind::Button(LayoutButton::Rename) => MonoIcon::Rename,
        LayoutKind::Button(LayoutButton::Share) => MonoIcon::Share,
        LayoutKind::Empty => MonoIcon::Add,
    }
}

// ---------------------------------------------------------------------------
// miniature geometry: a scaled-down copy of the real shell frame
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ChipGeom { id: u8, btn: LayoutButton, rect: Rect }

#[derive(Clone, Debug)]
struct BrickGeom {
    id: u8,
    dock: LayoutDock,
    index: usize,
    kind: LayoutKind,
    rect: Rect,
    chips: Vec<ChipGeom>,
    chip_band: Rect,
    chip_gaps: Vec<f32>,
    chip_cw: f32,
    context_x: f32,
    /// Some((pane brick id, edge)) for a strip parked INSIDE a pane by region
    /// snapping. These are real bricks (draggable / removable) but they do not
    /// occupy a slot in an outer dock, so dock gap maths must ignore them.
    inner: Option<(u8, u8)>,
    /// 0 = only title row, 1 / 2 = upper / lower row of a double title bar.
    title_role: u8,
}

// NOTE: the file rows, column headers, nav tree items (主页 / 图库 / 桌面 ...)
// and preview artwork inside a pane are NOT layout bricks. They are literal
// pixels of the real window capture and must never get a hover outline, a
// selection box or a name tag. Only the bricks themselves and their ordered
// native button chips are selectable / draggable.

#[derive(Clone, Debug)]
struct DockGeom {
    dock: LayoutDock,
    outer: Rect,
    inner: Rect,
    gaps: Vec<f32>,
}

#[derive(Clone, Debug)]
struct Geom {
    /// The miniature window itself. Anything outside it is a removal zone.
    window: Rect,
    /// ONE uniform reference-pixel -> screen scale used by every crop.
    scale: f32,
    docks: Vec<DockGeom>,
    bricks: Vec<BrickGeom>,
    /// y of the boundary between the full-width top rows and the pane area.
    /// Smart snapping uses it as the "one full row / two panes" seam.
    seam: f32,
    /// x where the content column starts (right edge of the nav column).
    content_left: f32,
    content_id: Option<u8>,
    nav_id: Option<u8>,
    /// Gap index in the Top dock just after the last full-width row.
    row_gap: u8,
}

fn mini_h(kind: LayoutKind, sy: f32) -> f32 {
    let base = match kind {
        // Measured from the real 1320x840 window capture.
        LayoutKind::TitleBar => 39.0,
        LayoutKind::AddressBar => 41.0,
        LayoutKind::CommandBar => 44.0,
        LayoutKind::StatusBar => 28.0,
        LayoutKind::DirectoryBar => 34.0,
        LayoutKind::BlankBar => 26.0,
        LayoutKind::Spacer => 12.0,
        LayoutKind::Separator => 3.0,
        LayoutKind::Button(_) => 30.0,
        _ => 30.0,
    };
    (base * sy).max(if kind == LayoutKind::Separator { 2.0 } else { 9.0 })
}

fn side_brick_w(kind: LayoutKind, sx: f32, cfg: &LayoutConfig) -> f32 {
    match kind {
        LayoutKind::NavPane => cfg.nav_width * sx,
        LayoutKind::PreviewPane => cfg.preview_width * sx,
        LayoutKind::Content | LayoutKind::DirectoryBar => 210.0 * sx,
        LayoutKind::Separator => 4.0,
        LayoutKind::Button(_) => 62.0 * sx,
        _ => 78.0 * sx,
    }
}

/// The y row of the real capture that this kind of brick is painted from.
/// 窗格的真实截图像素段：导航 / 内容 / 预览各占一条固定的竖带与正文高度。
/// 用固定段而不是按 rect 反算，缩放时不会串行到相邻区域。
fn pane_uv(kind: LayoutKind) -> Option<Rect> {
    match kind {
        LayoutKind::NavPane => Some(ref_uv(X_NAV.0, Y_BODY.0, X_NAV.1, Y_BODY.1)),
        LayoutKind::Content => Some(ref_uv(X_CONTENT.0, Y_BODY.0, X_CONTENT.1, Y_BODY.1)),
        LayoutKind::PreviewPane => Some(ref_uv(X_PREVIEW.0, Y_BODY.0, X_PREVIEW.1, Y_BODY.1)),
        _ => None,
    }
}

fn kind_row(kind: LayoutKind) -> f32 {
    match kind {
        LayoutKind::TitleBar => Y_TITLE.0,
        LayoutKind::AddressBar | LayoutKind::DirectoryBar => Y_ADDR.0,
        LayoutKind::CommandBar => Y_CMD.0,
        LayoutKind::StatusBar => Y_STATUS.0,
        // 三个窗格都取自正文区，x 由各自的固定列段决定（见 pane_uv）。
        LayoutKind::NavPane | LayoutKind::PreviewPane | LayoutKind::Content => Y_BODY.0,
        _ => Y_ADDR.0,
    }
}

/// Lay a dock's blocks out vertically inside `r`; panes absorb the leftover
/// height. Returns one rect per block plus the y positions of the gaps.
fn stack_blocks(blocks: &[LayoutBlock], r: Rect, scale: f32) -> (Vec<Rect>, Vec<f32>) {
    let n = blocks.len();
    let mut heights: Vec<f32> = vec![0.0; n];
    let panes: Vec<usize> = (0..n).filter(|i| blocks[*i].kind.is_pane()).collect();
    let fixed: f32 = (0..n).filter(|i| !blocks[*i].kind.is_pane())
        .map(|i| mini_h(blocks[i].kind, scale)).sum();
    if panes.is_empty() {
        for i in 0..n { heights[i] = mini_h(blocks[i].kind, scale); }
    } else {
        for i in 0..n {
            if !blocks[i].kind.is_pane() { heights[i] = mini_h(blocks[i].kind, scale); }
        }
        let pane_h = ((r.height() - fixed) / panes.len() as f32).max(16.0);
        for i in &panes { heights[*i] = pane_h; }
    }
    let total: f32 = heights.iter().sum();
    if total > r.height() && total > 0.0 {
        let k = r.height() / total;
        for h in &mut heights { *h = (*h * k).max(3.0); }
    }
    let mut rects = Vec::with_capacity(n);
    let mut gaps = vec![r.top()];
    let mut y = r.top();
    for (i, blk) in blocks.iter().enumerate() {
        let w = if blk.kind.is_button() {
            (r.width() * 0.32).clamp(26.0, 76.0)
        } else { r.width() };
        rects.push(Rect::from_min_size(
            egui::pos2(r.left(), y), egui::vec2(w, heights[i].max(2.0))));
        y += heights[i];
        gaps.push(y.min(r.bottom()));
    }
    (rects, gaps)
}

/// Side-dock bricks are full-height columns placed side by side, exactly like
/// the live `SidePanel`s. Sharing one column width keeps the blueprint and
/// the real window in agreement about where a left/right frame lands.
fn side_columns(blocks: &[LayoutBlock], r: Rect, _scale: f32) -> Vec<Rect> {
    let n = blocks.len();
    if n == 0 { return Vec::new(); }
    let thin = |b: &LayoutBlock| matches!(b.kind,
        LayoutKind::Separator | LayoutKind::Spacer);
    let thin_w = 4.0_f32;
    let thin_n = blocks.iter().filter(|b| thin(b)).count();
    let wide_n = (n - thin_n).max(1);
    let wide_w = ((r.width() - thin_n as f32 * thin_w) / wide_n as f32).max(6.0);
    let mut x = r.left();
    blocks.iter().map(|b| {
        let w = if thin(b) { thin_w } else { wide_w };
        let q = Rect::from_min_max(egui::pos2(x, r.top()),
                                   egui::pos2((x + w).min(r.right()), r.bottom()));
        x = (x + w).min(r.right());
        q
    }).collect()
}

fn build_geometry(cfg: &LayoutConfig, window: Rect) -> Geom {
    // ONE uniform scale for both axes: the reference crop of each brick is
    // exactly the size of that brick in reference pixels, so nothing is ever
    // stretched non-uniformly (the old code used separate sx / sy).
    let scale = (window.width() / REF_W).min(window.height() / REF_H);

    let top_blocks = cfg.blocks(LayoutDock::Top);
    let bottom_blocks = cfg.blocks(LayoutDock::Bottom);
    let full_h: f32 = top_blocks.iter().filter(|b| b.full_width())
        .map(|b| mini_h(b.kind, scale)).sum();
    let inset_h: f32 = top_blocks.iter().filter(|b| !b.full_width())
        .map(|b| mini_h(b.kind, scale)).sum();
    let bottom_h: f32 = bottom_blocks.iter().map(|b| mini_h(b.kind, scale)).sum();
    let cap = window.height() * 0.45;
    let (full_h, inset_h, bottom_h) = (full_h.min(cap), inset_h.min(cap), bottom_h.min(cap));

    let left_w = cfg.blocks(LayoutDock::Left).iter()
        .map(|b| side_brick_w(b.kind, scale, cfg)).sum::<f32>()
        .min(window.width() * 0.30);
    let right_w = cfg.blocks(LayoutDock::Right).iter()
        .map(|b| side_brick_w(b.kind, scale, cfg)).sum::<f32>()
        .min(window.width() * 0.30);
    let inset_left = window.left() + left_w;
    let inset_right = (window.right() - right_w).max(inset_left + 40.0);

    let side_top = window.top() + full_h;
    let content_top = side_top + inset_h;
    let content_bottom = (window.bottom() - bottom_h).max(content_top + 20.0);

    // The sidebar owns its ENTIRE column, top (beside the command row) and
    // bottom (beside the status row). Command / status strips are inset.
    let full_r = Rect::from_min_max(
        egui::pos2(window.left(), window.top()), egui::pos2(window.right(), side_top));
    let inset_r = Rect::from_min_max(
        egui::pos2(inset_left, side_top), egui::pos2(inset_right, content_top));
    let bottom_r = Rect::from_min_max(
        egui::pos2(inset_left, content_bottom), egui::pos2(inset_right, window.bottom()));
    let left_r = Rect::from_min_max(
        egui::pos2(window.left(), side_top), egui::pos2(inset_left, window.bottom()));
    let right_r = Rect::from_min_max(
        egui::pos2(inset_right, side_top), egui::pos2(window.right(), window.bottom()));
    let center_r = Rect::from_min_max(
        egui::pos2(inset_left, content_top), egui::pos2(inset_right, content_bottom));

    // Top dock has two horizontal bands; lay them out separately but keep the
    // original blueprint order / indices for move_to().
    let full_blocks: Vec<LayoutBlock> = top_blocks.iter().copied()
        .filter(|b| b.full_width()).collect();
    let inset_blocks: Vec<LayoutBlock> = top_blocks.iter().copied()
        .filter(|b| !b.full_width()).collect();
    let (full_rects, _) = stack_blocks(&full_blocks, full_r, scale);
    let (inset_rects, _) = stack_blocks(&inset_blocks, inset_r, scale);
    let (bottom_rects, _) = stack_blocks(&bottom_blocks, bottom_r, scale);

    // Smart seam: the boundary between the full-width rows and the twin panes.
    let row_gap = top_blocks.iter().position(|b| !b.full_width())
        .unwrap_or(top_blocks.len()) as u8;
    let title_count = top_blocks.iter()
        .filter(|b| b.kind == LayoutKind::TitleBar).count();
    let mut title_seen = 0usize;

    let mut docks = Vec::new();
    let mut bricks = Vec::new();
    let mut fi = 0usize;
    let mut ii = 0usize;
    let mut top_rects: Vec<Rect> = Vec::with_capacity(top_blocks.len());
    for b in &top_blocks {
        if b.full_width() {
            top_rects.push(full_rects.get(fi).copied().unwrap_or(full_r));
            fi += 1;
        } else {
            top_rects.push(inset_rects.get(ii).copied().unwrap_or(inset_r));
            ii += 1;
        }
    }

    for dock in LayoutDock::ALL {
        let (outer, rects, blocks) = match dock {
            LayoutDock::Top => (
                Rect::from_min_max(window.min, egui::pos2(window.right(), content_top)),
                top_rects.clone(), top_blocks.clone()),
            LayoutDock::Bottom => (bottom_r, bottom_rects.clone(), bottom_blocks.clone()),
            // A side dock is a set of FULL-HEIGHT columns, not a stack of
            // short horizontal rows: the live shell draws each one with
            // `SidePanel::left/right`, which owns the entire column height.
            // Mirroring that here is what makes "snap to the left boundary"
            // produce a real left frame instead of a 20px stub in the corner.
            LayoutDock::Left => {
                let blocks = cfg.blocks(LayoutDock::Left);
                (left_r, side_columns(&blocks, left_r, scale), blocks)
            }
            LayoutDock::Right => {
                let blocks = cfg.blocks(LayoutDock::Right);
                (right_r, side_columns(&blocks, right_r, scale), blocks)
            }
            LayoutDock::Center => (center_r,
                stack_blocks(&cfg.blocks(LayoutDock::Center), center_r, scale).0,
                cfg.blocks(LayoutDock::Center)),
        };
        // Gap positions are the y boundaries of this dock's bricks. With an
        // inset command row the bands sit at different y offsets, so sorting
        // the boundaries keeps the insertion indicator in the right place.
        let mut gaps: Vec<f32> = rects.iter().flat_map(|q| [q.top(), q.bottom()]).collect();
        gaps.sort_by(f32::total_cmp);
        gaps.dedup_by(|a, b| (*a - *b).abs() < 0.6);
        if gaps.is_empty() { gaps.push(outer.top()); }
        docks.push(DockGeom { dock, outer, inner: outer, gaps });

        for (i, blk) in blocks.iter().enumerate() {
            let r = rects.get(i).copied().unwrap_or(outer);
            let mut chips = Vec::new();
            let mut chip_gaps = Vec::new();
            let mut chip_cw = 0.0;
            // A bar with no chips yet (blank bar, title bar, status bar, or a
            // stock bar emptied by the user) accepts a dropped function button
            // ANYWHERE along its length, not just in a narrow invented band.
            let mut chip_band = Rect::from_min_max(
                egui::pos2(r.left() + 2.0, r.top() + 1.0),
                egui::pos2((r.right() - 2.0).max(r.left() + 3.0),
                           (r.bottom() - 1.0).max(r.top() + 2.0)));
            let mut context_x = r.right();
            if blk.kind.is_bar() {
                let list = cfg.bar_buttons(blk.id);
                let slots: &[(f32, f32)] = match blk.kind {
                    LayoutKind::AddressBar => ADDR_SLOTS,
                    LayoutKind::CommandBar => CMD_SLOTS,
                    _ => &[],
                };
                // Slots are measured in FULL reference-window x coordinates.
                // An inset bar must subtract its own left offset, otherwise
                // every chip lands 224px too far to the right.
                let src_x0 = (r.left() - window.left()) / scale;
                let src_span = (r.width() / scale).max(1.0);
                let to_rect = |s: (f32, f32)| Rect::from_min_max(
                    egui::pos2(r.left() + (s.0 - src_x0) / src_span * r.width(), r.top() + 1.0),
                    egui::pos2(r.left() + (s.1 - src_x0) / src_span * r.width(), r.bottom() - 1.0));
                let cells: Vec<Rect> = if !list.is_empty() && slots.len() == list.len() {
                    slots.iter().map(|s| to_rect(*s)).collect()
                } else if !list.is_empty() && !slots.is_empty() {
                    let x0 = slots[0].0;
                    let x1 = slots[slots.len() - 1].1;
                    let cw = (x1 - x0) / list.len() as f32;
                    (0..list.len()).map(|i| to_rect((x0 + i as f32 * cw, x0 + (i + 1) as f32 * cw)))
                        .collect()
                } else if !list.is_empty() {
                    // Bars without measured slots (blank bar, title bar,
                    // status bar ...) spread their own chips over the WHOLE
                    // row, so a dropped button is visible and grabbable.
                    let x0 = src_x0 + 6.0;
                    let x1 = (src_x0 + src_span - 6.0).max(x0 + 4.0);
                    let cw = (x1 - x0) / list.len() as f32;
                    (0..list.len()).map(|i| to_rect((x0 + i as f32 * cw, x0 + (i + 1) as f32 * cw)))
                        .collect()
                } else { Vec::new() };
                for (ci, c) in list.iter().enumerate() {
                    let cr = cells[ci];
                    chip_gaps.push(cr.left());
                    chips.push(ChipGeom { id: c.id, btn: c.btn, rect: cr });
                }
                if let Some(last) = cells.last() {
                    chip_gaps.push(last.right());
                } else {
                    chip_gaps = vec![chip_band.left(), chip_band.right()];
                }
                chip_cw = cells.first().map(|q| q.width()).unwrap_or(0.0);
                if !cells.is_empty() {
                    chip_band = Rect::from_min_max(
                        egui::pos2(cells[0].left(), r.top()),
                        egui::pos2(cells.last().unwrap().right(), r.bottom()));
                }
                context_x = chip_gaps.last().copied().unwrap_or(chip_band.left()) + 4.0;
            }
            let title_role = if blk.kind == LayoutKind::TitleBar
                && dock == LayoutDock::Top
            {
                title_seen += 1;
                if title_count < 2 { 0 } else if title_seen == 1 { 1 } else { 2 }
            } else { 0 };
            bricks.push(BrickGeom {
                id: blk.id, dock, index: i, kind: blk.kind, rect: r,
                chips, chip_band, chip_gaps, chip_cw, context_x, inner: None,
                title_role,
            });
        }
    }

    // --- region-snapped strips --------------------------------------------
    // A strip parked on a pane edge is a real, draggable brick. Carve its
    // rect OUT of the pane so the preview and the live shell agree: the pane
    // itself gets smaller, the new bar takes the freed band.
    let pane_ids: Vec<u8> = bricks.iter().filter(|b| b.kind.is_pane())
        .map(|b| b.id).collect();
    let mut inner_bricks: Vec<BrickGeom> = Vec::new();
    for pane in pane_ids {
        for edge in 0..4u8 {
            let strips = cfg.inner_strips(pane, edge);
            if strips.is_empty() { continue; }
            for it in strips {
                let Some(pb) = bricks.iter_mut().find(|b| b.id == pane) else { continue; };
                let r = pb.rect;
                let th = (r.height() * 0.13).clamp(9.0, 20.0)
                    .min(r.height() * 0.28);
                let tw = (r.width() * 0.13).clamp(9.0, 24.0)
                    .min(r.width() * 0.28);
                let (sr, shrunk) = match edge {
                    0 => (Rect::from_min_max(
                              egui::pos2(r.left(), r.top()),
                              egui::pos2(r.right(), (r.top() + th).min(r.bottom()))),
                          Rect::from_min_max(egui::pos2(r.left(), r.top() + th), r.max)),
                    2 => (Rect::from_min_max(
                              egui::pos2(r.left(), (r.bottom() - th).max(r.top())),
                              egui::pos2(r.right(), r.bottom())),
                          Rect::from_min_max(r.min, egui::pos2(r.right(), r.bottom() - th))),
                    3 => (Rect::from_min_max(
                              egui::pos2(r.left(), r.top()),
                              egui::pos2((r.left() + tw).min(r.right()), r.bottom())),
                          Rect::from_min_max(egui::pos2(r.left() + tw, r.top()), r.max)),
                    _ => (Rect::from_min_max(
                              egui::pos2((r.right() - tw).max(r.left()), r.top()),
                              egui::pos2(r.right(), r.bottom())),
                          Rect::from_min_max(r.min, egui::pos2(r.right() - tw, r.bottom()))),
                };
                pb.rect = shrunk;
                // An inner blank / status bar is a button container too: give
                // its chips real hit boxes so a function button can be dropped
                // straight into the region-snapped strip.
                let list = cfg.bar_buttons(it.id);
                let mut chips = Vec::new();
                let mut chip_gaps = Vec::new();
                let cw = sr.width() / list.len().max(1) as f32;
                for (ci, c) in list.iter().enumerate() {
                    let cr = Rect::from_min_max(
                        egui::pos2(sr.left() + ci as f32 * cw, sr.top() + 1.0),
                        egui::pos2(sr.left() + (ci + 1) as f32 * cw, sr.bottom() - 1.0));
                    chip_gaps.push(cr.left());
                    chips.push(ChipGeom { id: c.id, btn: c.btn, rect: cr });
                }
                if let Some(last) = chips.last() {
                    chip_gaps.push(last.rect.right());
                } else {
                    chip_gaps = vec![sr.left(), sr.right()];
                }
                inner_bricks.push(BrickGeom {
                    id: it.id, dock: pb.dock, index: 0, kind: it.kind, rect: sr,
                    chips, chip_band: sr, chip_gaps, chip_cw: cw,
                    context_x: sr.left() + 8.0,
                    inner: Some((pane, edge)), title_role: 0,
                });
            }
        }
    }
    bricks.extend(inner_bricks);
    let content_id = bricks.iter().find(|b| b.kind == LayoutKind::Content)
        .map(|b| b.id);
    let nav_id = bricks.iter().find(|b| b.kind == LayoutKind::NavPane)
        .map(|b| b.id);
    Geom {
        window, scale, docks, bricks,
        seam: side_top, content_left: inset_left,
        content_id, nav_id, row_gap,
    }
}

fn g_dock(g: &Geom, dock: LayoutDock) -> Option<&DockGeom> {
    g.docks.iter().find(|x| x.dock == dock)
}

/// The ONE real native button under the pointer (a chip inside a bar). This
/// is the authoritative hit test for selection: the button must win over the
/// whole bar brick, and no invented control may take its place.
fn chip_at(g: &Geom, q: Pos2) -> Option<(&BrickGeom, &ChipGeom)> {
    g.bricks.iter()
        .flat_map(|b| b.chips.iter().map(move |c| (b, c)))
        .find(|(_, c)| c.rect.expand(1.5).contains(q))
}

fn all_chips(g: &Geom) -> impl Iterator<Item = (&BrickGeom, &ChipGeom)> + '_ {
    g.bricks.iter().flat_map(|b| b.chips.iter().map(move |c| (b, c)))
}

fn rect_distance(r: Rect, p: Pos2) -> f32 {
    let dx = (r.left() - p.x).max(0.0).max(p.x - r.right());
    let dy = (r.top() - p.y).max(0.0).max(p.y - r.bottom());
    (dx * dx + dy * dy).sqrt()
}

fn drag_is_button(dr: &LayoutEditDrag, cfg: &LayoutConfig) -> bool {
    match dr.src {
        LayoutEditSource::BarButton(_) => true,
        LayoutEditSource::Palette(i) =>
            LAYOUT_PALETTE[(i as usize).min(LAYOUT_PALETTE.len() - 1)].is_button(),
        LayoutEditSource::Block(id) =>
            cfg.find_id(id).map(|(_, _, b)| b.kind.is_button()).unwrap_or(false)
            || cfg.find_inner(id).map(|x| x.kind.is_button()).unwrap_or(false),
    }
}

/// Only the three OUTER panes cannot be nested inside another pane. A
/// DirectoryBar is `is_pane()` in the model (it absorbs leftover height) but
/// it is really a BAR and must still be droppable on a pane edge.
fn outer_pane(kind: LayoutKind) -> bool {
    matches!(kind, LayoutKind::NavPane | LayoutKind::PreviewPane | LayoutKind::Content)
}

fn drag_is_pane(dr: &LayoutEditDrag, cfg: &LayoutConfig) -> bool {
    match dr.src {
        LayoutEditSource::Palette(i) =>
            outer_pane(LAYOUT_PALETTE[(i as usize).min(LAYOUT_PALETTE.len() - 1)]),
        LayoutEditSource::Block(id) =>
            cfg.find_id(id).map(|(_, _, b)| outer_pane(b.kind)).unwrap_or(false),
        _ => false,
    }
}

/// Region snapping: which pane edge, if any, owns this pointer. Only a NARROW
/// band along the edge qualifies - dropping in the middle of a pane still
/// targets the outer dock. This is what makes "add a bar at the TOP INSIDE
/// the content area" possible.
#[allow(dead_code)]
fn nearest_pane_edge(g: &Geom, pos: Pos2) -> Option<(u8, u8)> {
    let mut best: Option<(f32, u8, u8)> = None;
    for b in &g.bricks {
        if b.inner.is_some() || !b.kind.is_pane() { continue; }
        let r = b.rect;
        if !r.expand(3.0).contains(pos) { continue; }
        let snap = (r.height().min(r.width()) * 0.17).clamp(9.0, 17.0);
        let edges = [
            (0u8, (pos.y - r.top()).abs()),
            (1u8, (r.right() - pos.x).abs()),
            (2u8, (r.bottom() - pos.y).abs()),
            (3u8, (pos.x - r.left()).abs()),
        ];
        let (e, d) = edges.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        if d <= snap && best.is_none_or(|(bd, _, _)| d < bd) {
            best = Some((d, b.id, e));
        }
    }
    best.map(|(_, id, e)| (id, e))
}

/// Smart snapping. The seam between the full-width top row(s) and the twin
/// panes is deliberately ambiguous: users drag a bar "between the two" and
/// then nudge it. Position is the primary signal and the smoothed vertical
/// drag trend breaks the tie:
///   * nudge UP   -> a FULL-WIDTH row inserted above both panes;
///   * nudge DOWN -> a strip on the top edge of the pane under the pointer,
///     so a bar dropped over the main content column never
///     steals space from the navigation pane.
///   * LEFT / RIGHT edges of a pane keep the side-snap behaviour.
#[allow(dead_code)]
fn smart_seam_target(g: &Geom, pos: Pos2, dr: &LayoutEditDrag) -> Option<LayoutDropTarget> {
    let band = (g.scale * 30.0).clamp(11.0, 26.0);
    if (pos.y - g.seam).abs() > band { return None; }
    // trend is negative while the pointer is travelling upwards.
    let bias = dr.trend.clamp(-6.0, 6.0) * 2.0;
    if (pos.y - g.seam) + bias < 0.0 {
        return Some(LayoutDropTarget::Row(g.row_gap));
    }
    let over_content = pos.x >= g.content_left;
    if over_content {
        g.content_id.map(|id| LayoutDropTarget::Inner(id, 0))
    } else {
        g.nav_id.map(|id| LayoutDropTarget::Inner(id, 0))
            .or_else(|| g.content_id.map(|id| LayoutDropTarget::Inner(id, 0)))
    }
}


// ---------------------------------------------------------------------------
// Blank-region model
//
// The preview is a set of RECTANGULAR FRAMES. A frame filled by a brick is a
// strip; a frame with nothing in it is a blank region (the "big black box").
// Drops are resolved against these regions, never against a flat list of
// brick edges.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegionOwner {
    /// Free space in the outer window. Its four edges are the outer docks.
    Window,
    /// The interior of a pane brick. Its four edges are inner strips.
    Pane(u8),
    /// The interior of a bar. Buttons snap to its left / right end.
    Bar(u8),
}

#[derive(Clone, Copy, Debug)]
struct Region { rect: Rect, owner: RegionOwner }

/// Rectangular free-space decomposition: split the window at every brick
/// boundary, keep the cells no brick covers, then merge horizontal runs and
/// identical vertical runs into maximal blank frames.
fn free_rects(window: Rect, occupied: &[Rect]) -> Vec<Rect> {
    let mut xs = vec![window.left(), window.right()];
    let mut ys = vec![window.top(), window.bottom()];
    for r in occupied {
        if r.width() <= 0.5 || r.height() <= 0.5 { continue; }
        xs.push(r.left().max(window.left())); xs.push(r.right().min(window.right()));
        ys.push(r.top().max(window.top())); ys.push(r.bottom().min(window.bottom()));
    }
    xs.sort_by(f32::total_cmp); xs.dedup_by(|a, b| (*a - *b).abs() < 0.75);
    ys.sort_by(f32::total_cmp); ys.dedup_by(|a, b| (*a - *b).abs() < 0.75);
    let covered = |cx: f32, cy: f32| occupied.iter().any(|r| {
        cx >= r.left() - 0.4 && cx <= r.right() + 0.4
            && cy >= r.top() - 0.4 && cy <= r.bottom() + 0.4
    });
    let mut cells: Vec<(usize, usize, usize, usize)> = Vec::new();
    for iy in 0..ys.len().saturating_sub(1) {
        let cy = (ys[iy] + ys[iy + 1]) * 0.5;
        let mut run: Option<(usize, usize)> = None;
        for ix in 0..xs.len().saturating_sub(1) {
            let cx = (xs[ix] + xs[ix + 1]) * 0.5;
            let free = !covered(cx, cy);
            if free {
                match run {
                    None => run = Some((ix, ix + 1)),
                    Some((a, _)) => run = Some((a, ix + 1)),
                }
            } else if let Some((a, b)) = run.take() {
                cells.push((a, b, iy, iy + 1));
            }
        }
        if let Some((a, b)) = run { cells.push((a, b, iy, iy + 1)); }
    }
    // Merge vertically adjacent runs with identical x spans.
    let mut out: Vec<Rect> = Vec::new();
    let mut used = vec![false; cells.len()];
    for i in 0..cells.len() {
        if used[i] { continue; }
        used[i] = true;
        let (x0, x1, mut y0, mut y1) = cells[i];
        loop {
            let mut grew = false;
            for j in 0..cells.len() {
                if used[j] { continue; }
                let c = cells[j];
                if c.0 == x0 && c.1 == x1 && c.2 == y1 {
                    y1 = c.3; used[j] = true; grew = true;
                } else if c.0 == x0 && c.1 == x1 && c.3 == y0 {
                    y0 = c.2; used[j] = true; grew = true;
                }
            }
            if !grew { break; }
        }
        let r = Rect::from_min_max(egui::pos2(xs[x0], ys[y0]),
                                   egui::pos2(xs[x1], ys[y1]));
        if r.width() > 3.0 && r.height() > 3.0 { out.push(r); }
    }
    out
}

/// Every blank frame in the current blueprint, innermost first.
fn collect_regions(g: &Geom) -> Vec<Region> {
    let occupied: Vec<Rect> = g.bricks.iter().map(|b| b.rect).collect();
    let mut out: Vec<Region> = free_rects(g.window, &occupied).into_iter()
        .map(|rect| Region { rect, owner: RegionOwner::Window })
        .collect();
    for b in &g.bricks {
        if b.inner.is_some() { continue; }
        if b.kind.is_pane() {
            out.push(Region { rect: b.rect, owner: RegionOwner::Pane(b.id) });
        } else if b.kind.is_bar() {
            out.push(Region { rect: b.rect, owner: RegionOwner::Bar(b.id) });
        }
    }
    // Innermost first: a bar's own blank area wins over the window frame.
    out.sort_by(|a, b| (a.rect.width() * a.rect.height())
        .total_cmp(&(b.rect.width() * b.rect.height())));
    out
}

/// 0 = top, 1 = right, 2 = bottom, 3 = left. For a thin bar only the two
/// horizontal ends are meaningful, so its vertical edges are ignored.
fn region_edge(r: Rect, p: Pos2, horizontal_only: bool) -> (u8, f32) {
    let mut edges = vec![
        (0u8, (p.y - r.top()).abs()),
        (1u8, (r.right() - p.x).abs()),
        (2u8, (r.bottom() - p.y).abs()),
        (3u8, (p.x - r.left()).abs()),
    ];
    if horizontal_only { edges.retain(|(e, _)| *e == 1 || *e == 3); }
    edges.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
}

/// Which blank frame owns this pointer, and which of its edges is nearest.
fn pick_region(g: &Geom, p: Pos2) -> Option<(Region, u8)> {
    let regions = collect_regions(g);
    let inside = regions.iter().filter(|r| r.rect.contains(p))
        .min_by(|a, b| (a.rect.width() * a.rect.height())
                       .total_cmp(&(b.rect.width() * b.rect.height())));
    let reg = match inside {
        Some(r) => *r,
        None => *regions.iter().min_by(|a, b| rect_distance(a.rect, p)
                                        .total_cmp(&rect_distance(b.rect, p)))?,
    };
    let horizontal = matches!(reg.owner, RegionOwner::Bar(_));
    Some((reg, region_edge(reg.rect, p, horizontal).0))
}

/// 非吸附版：只在指针**明确落在**某个空区域矩形内时才返回；落在所有区域
/// 之外返回 None（不就近吸附到最接近的区域）。用于「吸附」开关关闭时。
fn pick_region_strict(g: &Geom, p: Pos2) -> Option<(Region, u8)> {
    let regions = collect_regions(g);
    let inside = regions.iter().filter(|r| r.rect.contains(p))
        .min_by(|a, b| (a.rect.width() * a.rect.height())
                       .total_cmp(&(b.rect.width() * b.rect.height())))?;
    let reg = *inside;
    let horizontal = matches!(reg.owner, RegionOwner::Bar(_));
    Some((reg, region_edge(reg.rect, p, horizontal).0))
}

/// Outer dock for a window-frame edge: top / right / bottom / left.
fn edge_dock(edge: u8) -> u8 {
    match edge {
        0 => LayoutDock::Top.index() as u8,
        1 => LayoutDock::Right.index() as u8,
        2 => LayoutDock::Bottom.index() as u8,
        _ => LayoutDock::Left.index() as u8,
    }
}

/// 外层窗格（导航 / 预览 / 内容）只能活在左 / 右 / 内容 dock。若被拖到
/// 顶 / 底条位，渲染侧只会画一条「导航窗格」死标签（真窗格不会出现），
/// 等于设置无效。这里把落点纠正到语义正确的一侧：
/// 导航→左、预览→右、内容→中。
fn clamp_pane_dock(kind: LayoutKind, dock: LayoutDock) -> LayoutDock {
    match dock {
        LayoutDock::Top | LayoutDock::Bottom => match kind {
            LayoutKind::NavPane => LayoutDock::Left,
            LayoutKind::PreviewPane => LayoutDock::Right,
            LayoutKind::Content => LayoutDock::Center,
            _ => dock,
        },
        _ => dock,
    }
}

/// Nearest chip gap of a bar by horizontal position. Dropping a button on an
/// existing button squeezes the row open right there.
fn bar_gap(_g: &Geom, b: &BrickGeom, p: Pos2) -> u8 {
    if b.chip_gaps.is_empty() { return 0; }
    let mut best = (0usize, f32::MAX);
    for (i, x) in b.chip_gaps.iter().enumerate() {
        let d = (x - p.x).abs();
        if d < best.1 { best = (i, d); }
    }
    best.0.min(u8::MAX as usize) as u8
}

/// Apply a drop to a configuration WITHOUT emitting it. Used both for the
/// live in-drag preview and for the final release, so the picture the user
/// sees while dragging is exactly the layout they get on mouse-up.
fn apply_target(
    mut cfg: LayoutConfig, src: LayoutEditSource, tg: LayoutDropTarget, g: &Geom,
) -> (LayoutConfig, bool) {
    let mut changed = false;
    let dock_of = |di: u8| LayoutDock::ALL[(di as usize).min(LAYOUT_DOCKS - 1)];
    match src {
        LayoutEditSource::Palette(pi) => {
            let kind = LAYOUT_PALETTE[(pi as usize).min(LAYOUT_PALETTE.len() - 1)];
            match tg {
                LayoutDropTarget::Bar(bar, gi) => {
                    if let LayoutKind::Button(btn) = kind {
                        changed |= cfg.insert_bar_button(bar, gi as usize, btn).is_some();
                    } else if let Some(br) = g.bricks.iter().find(|x| x.id == bar) {
                        changed |= cfg.add(kind, br.dock, br.index + 1).is_some();
                    }
                }
                LayoutDropTarget::Row(gi) => {
                    changed |= cfg.add_full(kind, LayoutDock::Top, gi as usize, true).is_some();
                }
                LayoutDropTarget::Inner(pane, edge) => {
                    changed |= cfg.add_inner(pane, edge, kind).is_some();
                }
                LayoutDropTarget::Dock(di, gi) => {
                    changed |= cfg.add(kind, clamp_pane_dock(kind, dock_of(di)),
                                       gi as usize).is_some();
                }
            }
        }
        LayoutEditSource::Block(id) => {
            let was_inner = cfg.find_inner(id);
            if let Some(inner) = was_inner {
                match tg {
                    LayoutDropTarget::Inner(pane, edge) => {
                        changed |= cfg.move_inner(id, pane, edge);
                    }
                    LayoutDropTarget::Row(gi) => {
                        changed |= cfg.remove_inner(id);
                        changed |= cfg.add_full(inner.kind, LayoutDock::Top,
                                                gi as usize, true).is_some() || changed;
                    }
                    LayoutDropTarget::Dock(di, gi) => {
                        changed |= cfg.remove_inner(id);
                        changed |= cfg.add(inner.kind,
                                           clamp_pane_dock(inner.kind, dock_of(di)),
                                           gi as usize).is_some() || changed;
                    }
                    LayoutDropTarget::Bar(bar, gi) => {
                        if let LayoutKind::Button(btn) = inner.kind {
                            changed |= cfg.remove_inner(id);
                            changed |= cfg.insert_bar_button(bar, gi as usize, btn).is_some()
                                || changed;
                        }
                    }
                }
            } else if let Some((_, _, blk)) = cfg.find_id(id) {
                let kind = blk.kind;
                match tg {
                    LayoutDropTarget::Bar(bar, gi) => {
                        if let LayoutKind::Button(btn) = kind {
                            if cfg.remove(id) {
                                changed |= cfg.insert_bar_button(bar, gi as usize, btn)
                                    .is_some() || changed;
                            }
                        } else if let Some(br) = g.bricks.iter().find(|x| x.id == bar) {
                            changed |= cfg.move_to(id, br.dock, br.index + 1);
                        }
                    }
                    LayoutDropTarget::Inner(pane, edge) => {
                        if !kind.is_pane() && cfg.remove(id) {
                            changed |= cfg.add_inner(pane, edge, kind).is_some() || changed;
                        } else if kind.is_pane() {
                            // A pane cannot be nested: its region edge maps
                            // back to the corresponding outer dock.
                            changed |= cfg.move_to(id,
                                clamp_pane_dock(kind, dock_of(edge_dock(edge))), 0);
                        }
                    }
                    LayoutDropTarget::Row(gi) => {
                        changed |= cfg.move_to(id, LayoutDock::Top, gi as usize);
                        changed |= cfg.set_full(id, true);
                    }
                    LayoutDropTarget::Dock(di, gi) => {
                        changed |= cfg.move_to(id, clamp_pane_dock(kind, dock_of(di)),
                                               gi as usize);
                        changed |= cfg.set_full(id, false);
                    }
                }
            }
        }
        LayoutEditSource::BarButton(btn_id) => {
            match tg {
                LayoutDropTarget::Bar(bar, gi) => {
                    changed |= cfg.move_bar_button(btn_id, bar, gi as usize);
                }
                LayoutDropTarget::Inner(pane, edge) => {
                    if let Some(btn) = cfg.remove_bar_button(btn_id) {
                        changed |= cfg.add_inner(pane, edge, LayoutKind::Button(btn))
                            .is_some() || changed;
                    }
                }
                LayoutDropTarget::Row(gi) => {
                    if let Some(btn) = cfg.remove_bar_button(btn_id) {
                        changed |= cfg.add(LayoutKind::Button(btn), LayoutDock::Top,
                                           gi as usize).is_some() || changed;
                    }
                }
                LayoutDropTarget::Dock(di, gi) => {
                    if let Some(btn) = cfg.remove_bar_button(btn_id) {
                        changed |= cfg.add(LayoutKind::Button(btn), dock_of(di),
                                           gi as usize).is_some() || changed;
                    }
                }
            }
        }
    }
    (cfg, changed)
}

/// Resolve a pointer position into ONE drop target using the user's rules:
///   * over an existing chip / strip  -> squeeze it open there;
///   * over a blank frame             -> snap to its nearest edge;
///   * bar interiors are blank frames for buttons.
fn pick_target(
    g: &Geom, pos: Pos2, cfg: &LayoutConfig, dr: &LayoutEditDrag,
) -> Option<LayoutDropTarget> {
    let snap = cfg.snap;
    // 关吸附时：松手点必须明确落在预览图（可略扩 2px 容错）内，不做 8px 宽松。
    let margin = if snap { 8.0 } else { 2.0 };
    if !g.window.expand(margin).contains(pos) { return None; }
    let is_btn = drag_is_button(dr, cfg);
    let is_pane = drag_is_pane(dr, cfg);

    // C. Dropping ONTO a real button squeezes the row open right there.
    if let Some((bar, chip)) = chip_at(g, pos) {
        if is_btn {
            return Some(LayoutDropTarget::Bar(bar.id, bar_gap(g, bar, pos)));
        }
        let past = pos.x > chip.rect.center().x;
        return Some(LayoutDropTarget::Dock(bar.dock.index() as u8,
                                           (bar.index + usize::from(past)) as u8));
    }

    // C. Dropping ONTO a solid strip squeezes that dock open. Panes are NOT
    //    strips - their interior is a blank frame (rule B).
    if !is_btn {
        if let Some(b) = g.bricks.iter().rev().find(|b| {
            b.inner.is_none() && !b.kind.is_pane() && b.rect.contains(pos)
        }) {
            let sideways = matches!(b.dock, LayoutDock::Left | LayoutDock::Right);
            let past = if sideways { pos.x > b.rect.center().x }
                       else { pos.y > b.rect.center().y };
            return Some(LayoutDropTarget::Dock(b.dock.index() as u8,
                                               (b.index + usize::from(past)) as u8));
        }
    }

    // A + B + D. Blank frame: snap to its nearest edge.
    // 关吸附时 pick_region 只认「松手点落在某区域矩形内」，不会就近吸附。
    let (reg, edge) = if snap {
        pick_region(g, pos)?
    } else {
        pick_region_strict(g, pos)?
    };
    match reg.owner {
        RegionOwner::Pane(pane) => {
            if is_pane {
                Some(LayoutDropTarget::Dock(edge_dock(edge), 0))
            } else {
                Some(LayoutDropTarget::Inner(pane, edge))
            }
        }
        RegionOwner::Bar(bar) => {
            let b = g.bricks.iter().find(|x| x.id == bar)?;
            Some(LayoutDropTarget::Bar(bar, bar_gap(g, b, pos)))
        }
        RegionOwner::Window => {
            if is_pane && matches!(edge, 0 | 2) {
                Some(LayoutDropTarget::Dock(LayoutDock::Center.index() as u8, 0))
            } else {
                Some(LayoutDropTarget::Dock(edge_dock(edge), 0))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// realistic miniature painting
// ---------------------------------------------------------------------------

fn fs(r: Rect) -> f32 { (r.height() * 0.30).clamp(6.5, 9.5) }

fn mini_window_buttons(p: &Painter, r: Rect, t: Theme) {
    let w = (r.height() * 0.85).clamp(7.0, 13.0);
    let mut x = r.right() - w * 3.0 - 3.0;
    for k in 0..3 {
        let q = Rect::from_min_size(egui::pos2(x, r.center().y - r.height() * 0.32),
                                    egui::vec2(w, r.height() * 0.64));
        if k == 0 {
            hline(p, q.left() + 2.0, q.right() - 2.0, q.center().y + 2.0, t.text_sub);
        } else if k == 1 {
            p.rect_stroke(Rect::from_min_size(q.min, egui::vec2(q.width() * 0.72, q.height() * 0.72)),
                          CornerRadius::ZERO, Stroke::new(1.0_f32, t.text_sub),
                          egui::StrokeKind::Inside);
        } else {
            p.line_segment([q.min, q.max], Stroke::new(1.0_f32, t.text_sub));
            p.line_segment([egui::pos2(q.right(), q.top()), egui::pos2(q.left(), q.bottom())],
                           Stroke::new(1.0_f32, t.text_sub));
        }
        x += w + 2.0;
    }
}

fn mini_breadcrumb(d: &mut Draw, p: &Painter, r: Rect, t: Theme) {
    if r.width() < 18.0 { return; }
    p.rect_filled(r, CornerRadius::same(3), anim::mix(t.chrome, t.text, 0.065));
    p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ic = (r.height() - 4.0).clamp(7.0, 13.0);
    paint_icon(d, p, ColorIcon::Folder,
               Rect::from_min_size(egui::pos2(r.left() + 3.0, r.center().y - ic * 0.5),
                                   egui::vec2(ic, ic)));
    let f = (r.height() * 0.40).clamp(6.0, 9.0);
    text(p, egui::pos2(r.left() + ic + 6.0, r.center().y), Align2::LEFT_CENTER,
         &fit(p, "此电脑  ›  本地磁盘 (C:)  ›", f, (r.width() - ic - 10.0).max(8.0)),
         f, t.text_sub);
}

fn mini_tree_rows(d: &mut Draw, p: &Painter, r: Rect, t: Theme) {
    let f = fs(r).clamp(6.0, 8.5);
    text(p, egui::pos2(r.left() + 7.0, r.top() + 9.0), Align2::LEFT_CENTER,
         "快速访问", f, t.text_faint);
    let rows = ["桌面", "下载", "文档", "图片", "此电脑", "本地磁盘 (C:)"];
    let rh = ((r.height() - 18.0) / rows.len() as f32).clamp(7.0, 15.0);
    for (i, name) in rows.iter().enumerate() {
        let y = r.top() + 18.0 + i as f32 * rh;
        if y + rh > r.bottom() { break; }
        let row = Rect::from_min_size(egui::pos2(r.left() + 3.0, y),
                                      egui::vec2(r.width() - 6.0, rh - 1.0));
        if i == 1 {
            p.rect_filled(row, CornerRadius::same(2), anim::dim(t.row_selected, 0.8));
        }
        let ic = (rh - 2.0).clamp(6.0, 11.0);
        mono_icon(d, p, if i == 5 { MonoIcon::HardDrive } else { MonoIcon::FolderOpen },
                  Rect::from_min_size(egui::pos2(row.left() + 4.0, row.center().y - ic * 0.5),
                                      egui::vec2(ic, ic)), t.accent);
        text(p, egui::pos2(row.left() + ic + 7.0, row.center().y), Align2::LEFT_CENTER,
             &fit(p, name, f, (row.width() - ic - 10.0).max(8.0)), f, t.text_sub);
    }
}

fn mini_file_list(d: &mut Draw, p: &Painter, r: Rect, t: Theme) {
    p.rect_filled(r, CornerRadius::ZERO, t.list_bg);
    let f = fs(r).clamp(6.0, 8.5);
    let hh = (r.height() * 0.16).clamp(9.0, 15.0);
    let cols = [(0.02, "名称"), (0.50, "修改日期"), (0.72, "类型"), (0.87, "大小")];
    for (frac, label) in cols {
        text(p, egui::pos2(r.left() + r.width() * frac, r.top() + hh * 0.5),
             Align2::LEFT_CENTER, label, f, t.text_faint);
    }
    hline(p, r.left(), r.right(), r.top() + hh, t.divider);
    let names = ["tools", "Users", "Windows", "Program Files", "readme.txt", "notes.md"];
    let rh = ((r.height() - hh) / names.len() as f32).max(6.0);
    for (i, name) in names.iter().enumerate() {
        let y = r.top() + hh + i as f32 * rh;
        if y + rh > r.bottom() + rh { break; }
        let row = Rect::from_min_size(egui::pos2(r.left(), y), egui::vec2(r.width(), rh));
        if i % 2 == 1 {
            p.rect_filled(row, CornerRadius::ZERO, anim::dim(t.row_hover, 0.30));
        }
        if i == 0 {
            p.rect_filled(row, CornerRadius::ZERO, anim::dim(t.row_selected, 0.8));
        }
        let ic = (rh - 2.0).clamp(6.0, 12.0);
        if i < 4 {
            paint_icon(d, p, ColorIcon::Folder,
                       Rect::from_min_size(egui::pos2(r.left() + 5.0, row.center().y - ic * 0.5),
                                           egui::vec2(ic, ic)));
        } else {
            mono_icon(d, p, MonoIcon::Document,
                      Rect::from_min_size(egui::pos2(r.left() + 5.0, row.center().y - ic * 0.5),
                                          egui::vec2(ic, ic)), t.text_faint);
        }
        text(p, egui::pos2(r.left() + ic + 9.0, row.center().y), Align2::LEFT_CENTER,
             &fit(p, name, f, r.width() * 0.44), f, t.text);
        text(p, egui::pos2(r.left() + r.width() * 0.50, row.center().y), Align2::LEFT_CENTER,
             "2026/11/09", f, t.text_faint);
        text(p, egui::pos2(r.left() + r.width() * 0.72, row.center().y), Align2::LEFT_CENTER,
             if i < 4 { "文件夹" } else { "文本文档" }, f, t.text_faint);
        text(p, egui::pos2(r.left() + r.width() * 0.87, row.center().y), Align2::LEFT_CENTER,
             if i < 4 { "" } else { "12 KB" }, f, t.text_faint);
    }
}

fn mini_preview(d: &mut Draw, p: &Painter, r: Rect, t: Theme) {
    p.rect_filled(r, CornerRadius::ZERO, t.surface);
    let f = fs(r).clamp(6.0, 8.5);
    let ic = (r.height() * 0.38).clamp(14.0, 42.0).min(r.width() * 0.45);
    paint_icon(d, p, ColorIcon::Folder,
               Rect::from_center_size(egui::pos2(r.center().x, r.top() + ic * 0.7 + 6.0),
                                      egui::vec2(ic, ic)));
    text(p, egui::pos2(r.center().x, r.top() + ic * 1.5 + 10.0), Align2::CENTER_CENTER,
         "tools", (f + 1.0).min(10.0), t.text);
    let y0 = r.top() + ic * 1.5 + 22.0;
    for (i, (k, v)) in [("类型", "文件夹"), ("修改日期", "2026/11/09"), ("大小", "")]
        .iter().enumerate()
    {
        let y = y0 + i as f32 * (f + 7.0);
        if y + f > r.bottom() { break; }
        hline(p, r.left() + 8.0, r.right() - 8.0, y - 3.0, t.divider);
        text(p, egui::pos2(r.left() + 9.0, y), Align2::LEFT_CENTER, k, f, t.text_faint);
        text(p, egui::pos2(r.right() - 9.0, y), Align2::RIGHT_CENTER, v, f, t.text_sub);
    }
}

/// Draw one brick as a literal crop of the real window capture. Returns
/// false for user-invented bricks that have no counterpart in the window
/// (blank bars, spacers, separators, standalone buttons).
fn paint_ref(p: &Painter, b: &BrickGeom, tex: &TextureHandle,
             window: Rect, scale: f32) -> bool {
    let r = b.rect;
    if !matches!(b.kind, LayoutKind::TitleBar | LayoutKind::AddressBar
        | LayoutKind::DirectoryBar | LayoutKind::CommandBar | LayoutKind::StatusBar
        | LayoutKind::NavPane | LayoutKind::Content | LayoutKind::PreviewPane) {
        return false;
    }
    // Crop EXACTLY the reference rectangle matching this brick's own position
    // and size. Source width / height are therefore dest width / height divided
    // by the same uniform scale, so `p.image` cannot stretch the pixels. This
    // is what fixes both the blur (full-res texture) and the abnormal stretch
    // (old code mapped a fixed 1320-wide row into an inset bar).
    let x0 = ((r.left() - window.left()) / scale).clamp(0.0, REF_W - 1.0);
    let x1 = ((r.right() - window.left()) / scale).clamp(x0 + 1.0, REF_W);
    let y0 = kind_row(b.kind);
    let y1 = (y0 + r.height() / scale).min(REF_H).max(y0 + 1.0);
    p.rect_filled(r, CornerRadius::ZERO, ref_bg(b.kind));
    ref_image(p, tex, r, ref_uv(x0, y0, x1, y1));
    // Two title bricks are ONE double-row title bar. The upper row keeps only
    // the brand + window controls, the lower row keeps only the tab strip.
    // Both are still crops of the real window - we simply erase the half that
    // belongs to the other row using the sampled title-bar colour.
    if b.kind == LayoutKind::TitleBar && b.title_role != 0 {
        let (a, z) = if b.title_role == 1 { (34.0, 1180.0) } else { (1180.0, REF_W) };
        let wipe = Rect::from_min_max(
            egui::pos2((window.left() + a * scale).max(r.left()), r.top()),
            egui::pos2((window.left() + z * scale).min(r.right()), r.bottom()));
        if wipe.width() > 0.5 {
            p.rect_filled(wipe, CornerRadius::ZERO, ref_bg(LayoutKind::TitleBar));
        }
    }
    // Only when the user has actually changed the button order/count do we
    // wipe the native button band (with the exact sampled chrome colour) and
    // re-lay real button crops below, so a reorder never leaves ghost pixels.
    if b.kind.is_bar() && !b.chips_stock() && !b.chips.is_empty() {
        p.rect_filled(b.chip_band, CornerRadius::ZERO, ref_chrome());
    }
    true
}

impl BrickGeom {
    fn chips_stock(&self) -> bool {
        if self.chips.is_empty() { return true; }
        let s = stock_buttons(self.kind);
        self.chips.len() == s.len()
            && self.chips.iter().zip(s).all(|(c, b)| c.btn == *b)
    }
}

/// A button brick is the exact pixels of that button in the real window.
/// Hover only adds a translucent wash; the button itself is never redrawn.
fn paint_real_button(
    d: &mut Draw, p: &Painter, r: Rect, btn: LayoutButton,
    t: Theme, hover: f32, tex: Option<&TextureHandle>,
) {
    if let Some(tx) = tex {
        let uv = btn_src(btn);
        let sw = uv.width() * REF_W;
        let sh = uv.height() * REF_H;
        // A dropped standalone button may land in a slot of a different shape;
        // fit instead of stretching so the real glyph never gets squashed.
        ref_image(p, tx, fit_into(sw, sh, r), uv);
        if hover > 0.01 {
            p.rect_filled(r, CornerRadius::same(2),
                          Color32::from_white_alpha((hover * 34.0) as u8));
        }
    } else {
        // Light-theme fallback (the capture is a dark window).
        paint_chip(d, p, r, btn, t, hover, 0.0);
    }
}

/// Paint one brick as its real UI counterpart, at miniature scale.
fn paint_brick_real(
    d: &mut Draw, p: &Painter, b: &BrickGeom, t: Theme,
    hover: f32, pulse: f32, lift: f32, skip_chip: Option<u8>,
    pointer: Option<Pos2>, tex: Option<&TextureHandle>,
    window: Rect, scale: f32,
) {
    let r = b.rect;
    if lift > 0.001 {
        p.rect_filled(anim::shift(r, 2.0, 3.0), CornerRadius::same(4),
                      anim::dim(t.shadow, 0.35 * lift));
    }
    let border = anim::mix(t.border, t.accent, (hover * 0.6 + pulse * 0.8).clamp(0.0, 1.0));
    let stroke = Stroke::new(1.0_f32 + pulse, border);

    let used_ref = tex.map(|tx| paint_ref(p, b, tx, window, scale)).unwrap_or(false);
    if !used_ref {
    match b.kind {
        LayoutKind::TitleBar => {
            p.rect_filled(r, CornerRadius::ZERO, t.titlebar);
            hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
            let ic = (r.height() - 5.0).clamp(7.0, 14.0);
            paint_icon(d, p, ColorIcon::Folder,
                       Rect::from_min_size(egui::pos2(r.left() + 3.0, r.center().y - ic * 0.5),
                                           egui::vec2(ic, ic)));
            let tab_y = r.top() + r.height() * 0.18;
            let tab_h = (r.height() * 0.82).max(6.0);
            let tw = (r.width() * 0.14).clamp(20.0, 46.0);
            let x0 = b.context_x;
            for (i, (label, active)) in [("此电脑", true), ("设置", false)].iter().enumerate() {
                let q = Rect::from_min_size(egui::pos2(x0 + i as f32 * (tw + 2.0), tab_y),
                                            egui::vec2(tw, tab_h));
                if q.right() > r.right() - 34.0 { break; }
                p.rect_filled(q, top_radius(3),
                              if *active { t.tab_active } else { t.tab_inactive });
                text(p, egui::pos2(q.left() + 4.0, q.center().y), Align2::LEFT_CENTER,
                     &fit(p, label, fs(r), q.width() - 6.0), fs(r),
                     if *active { t.text } else { t.text_sub });
            }
            mini_window_buttons(p, r, t);
        }
        LayoutKind::AddressBar | LayoutKind::DirectoryBar => {
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
            let search_w = (r.width() * 0.17).clamp(16.0, 60.0);
            let field = Rect::from_min_max(
                egui::pos2(b.context_x, r.top() + 2.0),
                egui::pos2((r.right() - search_w - 4.0).max(b.context_x + 4.0), r.bottom() - 2.0));
            mini_breadcrumb(d, p, field, t);
            let sr = Rect::from_min_max(
                egui::pos2((r.right() - search_w - 2.0).max(r.left() + 4.0), r.top() + 2.0),
                egui::pos2(r.right() - 2.0, r.bottom() - 2.0));
            if sr.width() > 12.0 {
                p.rect_filled(sr, CornerRadius::same(3), anim::mix(t.chrome, t.text, 0.065));
                p.rect_stroke(sr, CornerRadius::same(3), Stroke::new(1.0_f32, t.control_border),
                              egui::StrokeKind::Inside);
                let ic = (sr.height() - 4.0).clamp(6.0, 11.0);
                mono_icon(d, p, MonoIcon::Search,
                          Rect::from_min_size(egui::pos2(sr.left() + 3.0, sr.center().y - ic * 0.5),
                                              egui::vec2(ic, ic)), t.text_faint);
            }
        }
        LayoutKind::CommandBar => {
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
            if b.chips.is_empty() {
                text(p, egui::pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER,
                     "文件操作栏 · 拖按钮到这里", fs(r), t.text_faint);
            }
        }
        LayoutKind::StatusBar => {
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            hline(p, r.left(), r.right(), r.top() + 0.5, t.border);
            text(p, egui::pos2(b.context_x, r.center().y), Align2::LEFT_CENTER,
                 "6 个项目   已选中 1 项", fs(r), t.text_sub);
            let sw = (r.width() * 0.20).clamp(16.0, 70.0);
            text(p, egui::pos2(r.right() - sw - 6.0, r.center().y), Align2::RIGHT_CENTER,
                 "100%", fs(r), t.text_faint);
            let slider = Rect::from_min_size(
                egui::pos2(r.right() - sw * 0.8, r.center().y - 1.0),
                egui::vec2(sw * 0.7, 2.0));
            p.rect_filled(slider, CornerRadius::same(1), t.control_border);
            p.rect_filled(Rect::from_min_size(slider.min, egui::vec2(slider.width() * 0.35, 2.0)),
                          CornerRadius::same(1), t.accent);
        }
        LayoutKind::NavPane => {
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            separator(p, r.right() - 0.5, r.top(), r.bottom(), t.border);
            mini_tree_rows(d, p, r, t);
        }
        LayoutKind::Content => mini_file_list(d, p, r, t),
        LayoutKind::PreviewPane => {
            p.rect_filled(r, CornerRadius::ZERO, t.surface);
            separator(p, r.left() + 0.5, r.top(), r.bottom(), t.border);
            mini_preview(d, p, r, t);
        }
        LayoutKind::BlankBar => {
            p.rect_filled(r, CornerRadius::same(2), anim::mix(t.chrome, t.control_bg, 0.6));
            text(p, egui::pos2(r.right() - 5.0, r.center().y), Align2::RIGHT_CENTER,
                 "空白栏", fs(r), t.text_faint);
        }
        LayoutKind::Spacer => {
            p.rect_filled(r, CornerRadius::same(2), anim::dim(t.control_bg, 0.35));
            text(p, r.center(), Align2::CENTER_CENTER, ">   弹性空白   <", fs(r), t.text_faint);
        }
        LayoutKind::Separator => {
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            hline(p, r.left() + 4.0, r.right() - 4.0, r.center().y, t.divider);
        }
        LayoutKind::Button(btn) => {
            paint_real_button(d, p, r, btn, t, hover, tex);
            if tex.is_none() {
                p.circle_filled(egui::pos2(r.right() - 4.0, r.center().y), 1.8,
                                anim::dim(t.accent, 0.85));
            }
        }
        LayoutKind::Empty => {}
    }
    } // end theme-coloured fallback (light theme / invented bricks)

    // With a stock blueprint no outline is drawn: the tiles join edge to edge
    // and the preview reads as a genuine scaled screenshot. Outlines appear
    // only on hover / drop feedback, where they are useful affordances.
    if (b.kind.is_bar() || b.kind.is_pane()) && (hover > 0.02 || pulse > 0.02) {
        p.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
    }

    // Reordered buttons are re-laid from real button pixels. With a stock
    // button list the real row already contains them, so no overlay needed.
    let need_chips = !b.chips_stock() || skip_chip.is_some();
    if need_chips {
        // A stock bar is still the untouched real row, so when ONE chip is in
        // flight its original pixels have to be erased. Wiping the whole chip
        // band would also destroy the breadcrumb / search field, hence only
        // the dragged chip's own rect is cleared.
        if b.chips_stock() {
            if let Some(c) = b.chips.iter().find(|c| Some(c.id) == skip_chip) {
                p.rect_filled(c.rect, CornerRadius::ZERO,
                              if tex.is_some() { ref_chrome() } else { t.chrome });
            }
        }
        for c in &b.chips {
            if skip_chip == Some(c.id) { continue; }
            let tr = c.rect;
            let x = anim::number(d.ctx, ("le-cx", c.id), tr.min.x, 0.17);
            let y = anim::number(d.ctx, ("le-cy", c.id), tr.min.y, 0.17);
            let w = anim::number(d.ctx, ("le-cw", c.id), tr.width(), 0.17);
            let h = anim::number(d.ctx, ("le-ch", c.id), tr.height(), 0.17);
            let cr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w.max(4.0), h.max(4.0)));
            let over = pointer.map(|q| c.rect.contains(q)).unwrap_or(false);
            let hv = anim::fade(d.ctx, ("le-ch-h", c.id), over, anim::HOVER);
            paint_real_button(d, p, cr, c.btn, t, hv, tex);
        }
    }
}

/// A control-strip button (and its drag ghost): the real icon tile cut from
/// the window capture at native aspect ratio, plus the button's name. The icon
/// is never stretched and never drawn from primitives, so the dense grid stays
/// legible while the preview itself remains 100% real window pixels.
fn paint_button_cell(
    d: &mut Draw, p: &Painter, r: Rect, btn: LayoutButton,
    t: Theme, hv: f32, icons: Option<&TextureHandle>,
) {
    p.rect_filled(r, CornerRadius::same(3), ref_chrome());
    if let Some(it) = icons {
        let uv = icon_uv(btn);
        let ih = (r.height() - 4.0).max(8.0);
        let iw = (ih * ICON_TILE_W as f32 / ICON_TILE_H as f32)
            .min(r.width() * 0.44).max(8.0);
        let icon_box = Rect::from_min_size(
            egui::pos2(r.left() + 3.0, r.top() + 2.0), egui::vec2(iw, ih));
        let ir = fit_into(ICON_TILE_W as f32, ICON_TILE_H as f32, icon_box);
        ref_image(p, it, ir, uv);
        let f = (r.height() * 0.40).clamp(8.5, 10.0);
        let tx = icon_box.right() + 2.0;
        text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER,
             &fit(p, btn.label(), f, (r.right() - 3.0 - tx).max(4.0)), f, t.text);
    } else {
        paint_chip(d, p, r, btn, t, hv, 0.0);
    }
    p.rect_stroke(r, CornerRadius::same(3),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, hv * 0.6)),
                  egui::StrokeKind::Inside);
    if hv > 0.01 {
        p.rect_filled(r, CornerRadius::same(3),
                      Color32::from_white_alpha((hv * 26.0) as u8));
    }
}

fn paint_palette_item(
    d: &mut Draw, p: &Painter, r: Rect, kind: LayoutKind,
    t: Theme, hv: f32, tex: Option<&TextureHandle>, icons: Option<&TextureHandle>,
) {
    if kind.is_button() {
        let btn = match kind { LayoutKind::Button(b) => b, _ => LayoutButton::More };
        paint_button_cell(d, p, r, btn, t, hv, icons);
        return;
    }
    // Long bar: a dimmed crop of the very same real strip, so the palette
    // uses the same visual language as the preview.
    let slice = match kind {
        LayoutKind::TitleBar => Some(ref_uv(0.0, Y_TITLE.0, REF_W, Y_TITLE.1)),
        LayoutKind::AddressBar | LayoutKind::DirectoryBar =>
            Some(ref_uv(0.0, Y_ADDR.0, REF_W, Y_ADDR.1)),
        LayoutKind::CommandBar => Some(ref_uv(X_NAV.1, Y_CMD.0, REF_W, Y_CMD.1)),
        LayoutKind::NavPane => Some(ref_uv(X_NAV.0, Y_CMD.0, X_NAV.1, Y_BODY.1)),
        LayoutKind::Content => Some(ref_uv(X_CONTENT.0, Y_BODY.0, X_CONTENT.1, Y_BODY.1)),
        LayoutKind::PreviewPane => Some(ref_uv(X_PREVIEW.0, Y_BODY.0, X_PREVIEW.1, Y_BODY.1)),
        LayoutKind::StatusBar => Some(ref_uv(X_NAV.1, Y_STATUS.0, REF_W, Y_STATUS.1)),
        _ => None,
    };
    if let (Some(tx), Some(uv)) = (tex, slice) {
        ref_image(p, tx, r, uv);
        p.rect_filled(r, CornerRadius::same(3),
                      anim::dim(Color32::from_rgb(12, 12, 12), 0.72));
    } else {
        p.rect_filled(r, CornerRadius::same(3),
                      anim::mix(t.chrome, t.control_hover, hv * 0.5));
    }
    p.rect_stroke(r, CornerRadius::same(3),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, hv * 0.6)),
                  egui::StrokeKind::Inside);
    let ic = (r.height() - 6.0).clamp(9.0, 14.0);
    mono_icon(d, p, kind_icon(kind),
              Rect::from_min_size(egui::pos2(r.left() + 5.0, r.center().y - ic * 0.5),
                                  egui::vec2(ic, ic)), t.text_sub);
    let f = (r.height() * 0.42).clamp(8.0, 10.5);
    text(p, egui::pos2(r.left() + ic + 9.0, r.center().y), Align2::LEFT_CENTER,
         &fit(p, kind.label(), f, r.width() - ic - 14.0), f, t.text);
}

// ---------------------------------------------------------------------------
// editor
// ---------------------------------------------------------------------------


/// A blank frame: the dark box the user drops into. Its four edges are the
/// snap targets; the active edge is drawn as a solid accent band.
fn paint_blank_frame(p: &Painter, t: Theme, r: Rect, label: &str,
                     active_edge: Option<u8>, strong: bool) {
    let border = anim::mix(t.border, t.accent, if strong { 0.75 } else { 0.18 });
    p.rect_filled(r, CornerRadius::same(2),
                  anim::mix(t.list_bg, Color32::from_rgb(10, 10, 12), 0.55));
    p.rect_stroke(r, CornerRadius::same(2),
                  Stroke::new(if strong { 1.6_f32 } else { 1.0_f32 }, border),
                  egui::StrokeKind::Inside);
    if r.width() > 46.0 && r.height() > 24.0 {
        let f = (r.height() * 0.055).clamp(9.0, 14.0);
        text(p, r.center(), Align2::CENTER_CENTER, label, f,
             anim::mix(t.text_sub, t.accent, if strong { 0.45 } else { 0.0 }));
        // A small caption makes the frame unmistakably a drop container.
        let cap = Rect::from_min_size(
            egui::pos2(r.left() + 3.0, r.top() + 3.0), egui::vec2(38.0, 11.0));
        p.rect_filled(cap, CornerRadius::same(2),
                      anim::mix(t.control_bg, t.accent, if strong { 0.30 } else { 0.0 }));
        text(p, cap.center(), Align2::CENTER_CENTER, "空白框", 7.5, t.text_sub);
    }
    if let Some(e) = active_edge {
        let th = 4.0_f32;
        let band = match e {
            0 => Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                    egui::pos2(r.right(), (r.top() + th).min(r.bottom()))),
            2 => Rect::from_min_max(egui::pos2(r.left(), (r.bottom() - th).max(r.top())),
                                    egui::pos2(r.right(), r.bottom())),
            3 => Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                    egui::pos2((r.left() + th).min(r.right()), r.bottom())),
            _ => Rect::from_min_max(egui::pos2((r.right() - th).max(r.left()), r.top()),
                                    egui::pos2(r.right(), r.bottom())),
        };
        p.rect_filled(band, CornerRadius::same(1), t.accent);
    }
}

fn edge_word(e: u8) -> &'static str {
    match e { 0 => "上边界", 1 => "右边界", 2 => "下边界", _ => "左边界" }
}

/// Structural blueprint brick. Panes are blank frames; bars are real chrome
/// with their ordered buttons. Everything gets a visible frame so the user
/// can see exactly which box the snap applies to.
fn paint_blueprint_brick(
    d: &mut Draw, p: &Painter, b: &BrickGeom, t: Theme,
    hover: f32, pulse: f32, skip_chip: Option<u8>, pointer: Option<Pos2>,
    window: Rect, scale: f32, live: bool, tex: Option<&TextureHandle>,
) {
    let r = b.rect;
    if b.kind.is_pane() {
        // 窗格铺「资源管理器真实截图」的对应区域；边框与落点高亮叠在像素
        // 之上，空白框的深色底/文字只在拿不到截图时兜底。
        match (tex, pane_uv(b.kind)) {
            (Some(tx), Some(uv)) if r.width() > 12.0 && r.height() > 12.0 => {
                p.image(tx.id(), r, uv, Color32::WHITE);
                let border = anim::mix(t.border, t.accent, if live { 0.85 } else { 0.30 });
                p.rect_stroke(r, CornerRadius::same(2),
                              Stroke::new(if live { 1.6_f32 } else { 1.0_f32 }, border),
                              egui::StrokeKind::Inside);
            }
            _ => paint_blank_frame(p, t, r,
                                   &format!("{} · 空白区域", b.kind.label()), None, live),
        }
        return;
    }
    // Strips are FILLED frames, clearly distinct from the dark blank boxes:
    // a lighter chrome surface, a crisp border and a permanent name tag.
    let base = match b.kind {
        LayoutKind::Spacer | LayoutKind::Separator =>
            anim::mix(t.chrome, t.divider, 0.55),
        _ => anim::mix(t.chrome, t.control_bg, 0.35),
    };
    p.rect_filled(r, CornerRadius::same(2), base);
    let vertical = r.height() > r.width() * 1.6;
    // A full-height side column is a FRAME, not a squashed horizontal bar:
    // drawing the horizontal bar's icons / tabs into it produces artefacts.
    if !vertical {
        paint_brick_real(d, p, b, t, hover, pulse, 0.0, skip_chip, pointer,
                         tex, window, scale);
    } else if let Some(tx) = tex {
        // 竖排栏：同样用真实按钮像素裁剪，不再画手绘 chip。
        if let Some(tx) = Some(tx) {
            paint_ref(p, b, tx, window, scale);
        }
        for c in &b.chips {
            if skip_chip == Some(c.id) || !r.contains(c.rect.center()) { continue; }
            paint_real_button(d, p, c.rect, c.btn, t, 0.0, Some(tx));
        }
    } else {
        for c in &b.chips {
            if skip_chip == Some(c.id) || !r.contains(c.rect.center()) { continue; }
            paint_chip(d, p, c.rect, c.btn, t, 0.0, 0.0);
        }
    }
    let c = anim::mix(t.control_border, t.accent,
                      (hover * 0.5 + pulse * 0.6 + if live { 0.8 } else { 0.0 })
                          .clamp(0.0, 1.0));
    p.rect_stroke(r, CornerRadius::same(2),
                  Stroke::new(if live { 1.8_f32 } else { 1.0_f32 }, c),
                  egui::StrokeKind::Inside);
    // 名字标签已删除：预览现在是真实窗口截图，再叠「标题栏 / 地址栏 /
    // 文件操作栏」这类徽标只会盖住真实界面。栏位名在左侧列表和按钮清单页
    // 里都能看到，这里不再重复。
    if live && r.width() > 26.0 && r.height() > 16.0 {
        let tw = 46.0_f32.min(r.width() - 4.0);
        let tag = Rect::from_min_size(
            egui::pos2(r.right() - tw - 2.0, r.top() + 1.0), egui::vec2(tw, 11.0));
        p.rect_filled(tag, CornerRadius::same(2), t.accent);
        text(p, tag.center(), Align2::CENTER_CENTER, "落位", 7.5, t.on_accent);
    }
}

/// The ONE active drop indicator. Painted last so the drag ghost never covers
/// it. Every branch is LOCAL: no dock outlines, no line spanning both sides.
fn paint_target_indicator(
    p: &Painter, t: Theme, g: &Geom, tg: LayoutDropTarget, drag: Option<LayoutEditDrag>,
) {
    match tg {
        LayoutDropTarget::Dock(di, gi) => {
            // `gi` is a true GAP index in this dock's blueprint order.
            let dock = LayoutDock::ALL[(di as usize).min(LAYOUT_DOCKS - 1)];
            let rows: Vec<&BrickGeom> = g.bricks.iter()
                .filter(|b| b.dock == dock && b.inner.is_none()).collect();
            let (y, x0, x1) = if let Some(b) = rows.get(gi as usize) {
                (b.rect.top(), b.rect.left(), b.rect.right())
            } else if let Some(b) = rows.last() {
                (b.rect.bottom(), b.rect.left(), b.rect.right())
            } else if let Some(dk) = g_dock(g, dock) {
                (dk.outer.top(), dk.outer.left(), dk.outer.right())
            } else { return; };
            // A SHORT marker centred on the pointer.
            let cx = drag.map(|x| x.pos.x).unwrap_or((x0 + x1) * 0.5)
                .clamp(x0 + 6.0, (x1 - 6.0).max(x0 + 6.0));
            let half = ((x1 - x0) * 0.5).min(38.0);
            let lx = cx.clamp(x0 + half, (x1 - half).max(x0 + half)) - half;
            let rx = (lx + half * 2.0).min(x1);
            p.rect_filled(Rect::from_min_size(egui::pos2(lx, y - 1.5),
                                              egui::vec2((rx - lx).max(6.0), 3.0)),
                          CornerRadius::same(1), t.accent);
            p.circle_filled(egui::pos2(lx, y), 2.5, t.accent);
            p.circle_filled(egui::pos2(rx, y), 2.5, t.accent);
        }
        LayoutDropTarget::Row(_) => {
            // The ONE full-width insertion marker. A full row really does own
            // the whole width, so this is the only case where a long line is
            // the honest affordance - with a name tag so it can never be
            // confused with a dock outline.
            let y = g.seam;
            let x0 = g.window.left();
            let x1 = g.window.right();
            p.rect_filled(Rect::from_min_size(egui::pos2(x0, y - 1.5),
                                              egui::vec2(x1 - x0, 3.0)),
                          CornerRadius::same(1), t.accent);
            let tag = Rect::from_min_size(egui::pos2(x0 + 8.0, y - 13.0),
                                         egui::vec2(62.0, 12.0));
            p.rect_filled(tag, CornerRadius::same(2), t.accent);
            text(p, tag.center(), Align2::CENTER_CENTER, "整行栏位", 8.0, t.on_accent);
        }
        LayoutDropTarget::Bar(bar, gi) => {
            if let Some(b) = g.bricks.iter().find(|x| x.id == bar) {
                let x = b.chip_gaps.get(gi as usize).copied()
                    .unwrap_or(b.chip_band.left());
                let q = Rect::from_min_size(
                    egui::pos2(x - 1.5, b.chip_band.top() - 2.0),
                    egui::vec2(3.0, b.chip_band.height() + 4.0));
                p.rect_filled(q, CornerRadius::same(1), t.accent);
                p.circle_filled(egui::pos2(x, q.top()), 2.5, t.accent);
                p.circle_filled(egui::pos2(x, q.bottom()), 2.5, t.accent);
            }
        }
        LayoutDropTarget::Inner(pane, edge) => {
            if let Some(b) = g.bricks.iter().find(|x| x.id == pane) {
                let r = b.rect;
                let th = (r.height() * 0.13).clamp(9.0, 20.0).min(r.height() * 0.28);
                let tw = (r.width() * 0.13).clamp(9.0, 24.0).min(r.width() * 0.28);
                let q = match edge {
                    0 => Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                            egui::pos2(r.right(), r.top() + th)),
                    2 => Rect::from_min_max(egui::pos2(r.left(), r.bottom() - th),
                                            egui::pos2(r.right(), r.bottom())),
                    3 => Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                            egui::pos2(r.left() + tw, r.bottom())),
                    _ => Rect::from_min_max(egui::pos2(r.right() - tw, r.top()),
                                            egui::pos2(r.right(), r.bottom())),
                };
                p.rect_filled(q, CornerRadius::same(2), anim::dim(t.accent, 0.30));
                p.rect_stroke(q, CornerRadius::same(2),
                              Stroke::new(1.5_f32, t.accent), egui::StrokeKind::Inside);
                text(p, q.center(), Align2::CENTER_CENTER, "栏位放这里",
                     (q.height() * 0.42).clamp(7.0, 10.0), t.on_accent);
            }
        }
    }
}

pub(super) fn draw(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    let t = d.theme;

    // 顶部两页签：自由拖拽（原来的整图编辑）/ 按钮清单（左侧栏列表 +
    // 该栏内每个按钮逐条上移下移删除）。前者适合整体摆放，后者适合精确
    // 调整某个栏里的按钮顺序——两者改的是同一份 LayoutConfig。
    let tab_h = 28.0;
    let tabs = [("自由拖拽", 0u8), ("按钮清单", 1u8)];
    // 分段控件：两块紧贴、共用一条外框，选中块填 accent 底——比一排独立
    // 按钮更像「切换视图」，也不容易跟旁边的吸附开关混淆。
    let seg_w = 88.0;
    let seg_total = seg_w * tabs.len() as f32;
    let seg = Rect::from_min_size(egui::pos2(cx, cy), egui::vec2(seg_total, tab_h));
    p.rect_filled(seg, CornerRadius::same(7), t.control_bg);
    p.rect_stroke(seg, CornerRadius::same(7),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    for (k, (label, i)) in tabs.iter().enumerate() {
        let tr = Rect::from_min_size(
            egui::pos2(cx + k as f32 * seg_w + 1.0, cy + 1.0),
            egui::vec2(seg_w - 2.0, tab_h - 2.0));
        let resp = ui.interact(tr, Id::new(("zf-layout-tab", i)), Sense::click());
        let on = d.press.layout_tab == *i;
        let hv = anim::fade(d.ctx, ("zf-layout-tab-h", i), resp.hovered(), anim::HOVER);
        let act = anim::fade(d.ctx, ("zf-layout-tab-a", i), on, anim::NORMAL);
        p.rect_filled(tr, CornerRadius::same(6),
                      anim::mix(anim::mix(egui::Color32::TRANSPARENT,
                                          t.control_hover, hv), t.accent, act));
        text(p, tr.center(), Align2::CENTER_CENTER, label, 12.0,
             anim::mix(anim::mix(t.text_sub, t.text, hv), t.on_accent, act));
        if released_r(d, &resp) && !on {
            d.press.layout_tab = *i;
            anim::since_change(d.ctx, "zf-layout-page-in", *i, 0.20);
        }
    }
    let enter = anim::since_change(d.ctx, "zf-layout-page-in", d.press.layout_tab, 0.20);
    if enter < 1.0 { d.ctx.request_repaint(); }
    let body_cy = cy + tab_h + 8.0;
    let body_h = (avail_h - tab_h - 8.0).max(200.0);

    if d.press.layout_tab == 1 {
        draw_bar_list_page(d, ui, p, cx, cw, body_cy, body_h, enter);
        return;
    }

    // 自由拖拽页自己按 cy 排「说明行 + 预览 + 积木区」，这里把 cy 推到页签
    // 下方、可用高度同步扣掉页签，避免说明和页签重叠。
    draw_free_drag_page(d, ui, p, cx, cw, body_cy, body_h);
}

/// 「按钮清单」页：左侧栏位列表，右侧该栏内按钮逐条编辑。
///
/// 菜单页是「左侧菜单套数 + 右侧真菜单」；这里同构——左侧是窗口各栏
/// （顶部/底部/左侧/右侧/内容 + 内嵌栏），右侧列出选中栏里的每个按钮，
/// 可上移 / 下移 / 删除，底部可从按钮库添加。
fn draw_bar_list_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32, enter: f32,
) {
    let t = d.theme;
    let cfg = d.cfg.layout;
    let a = enter;

    // 收集所有「栏」：先外部栏（按 dock 顺序），再内嵌栏。
    struct BarEntry { id: u8, kind: LayoutKind, dock_label: &'static str, inner: bool }
    let mut bars: Vec<BarEntry> = Vec::new();
    for dk in LayoutDock::ALL {
        for b in cfg.blocks(dk) {
            if b.kind.is_bar() {
                bars.push(BarEntry { id: b.id, kind: b.kind, dock_label: dk.label(), inner: false });
            }
        }
    }
    for x in cfg.all_inners() {
        if x.kind.is_bar() {
            bars.push(BarEntry { id: x.id, kind: x.kind, dock_label: "内嵌栏", inner: true });
        }
    }

    let rail_w = 176.0_f32.min(cw * 0.34).max(140.0);
    let panel_x = cx + rail_w + 18.0;
    let panel_w = (cw - rail_w - 18.0).max(220.0);

    // 选中项：默认第一栏；选中的栏若已不存在则回落到第一栏。
    let mut sel = d.press.layout_sel_bar;
    if sel.is_none_or(|s| !bars.iter().any(|b| b.id == s)) {
        sel = bars.first().map(|b| b.id);
        d.press.layout_sel_bar = sel;
    }

    // ---- 左：栏位列表 ----
    let mut ry = cy + 2.0;
    for (i, b) in bars.iter().enumerate() {
        let rr = Rect::from_min_size(egui::pos2(cx, ry), egui::vec2(rail_w, 38.0));
        let resp = ui.interact(rr, Id::new(("zf-bar-row", i)), Sense::click());
        let on = sel == Some(b.id);
        let act = anim::fade(d.ctx, ("zf-bar-row-a", i), on, anim::NORMAL);
        let hv = anim::fade(d.ctx, ("zf-bar-row-h", i), resp.hovered() && !on, anim::HOVER);
        if act > 0.001 || hv > 0.001 {
            p.rect_filled(rr, CornerRadius::same(6),
                          anim::mix(anim::mix(t.control_bg, t.control_hover, hv),
                                    anim::mix(t.row_selected, t.accent, 0.18), act));
        }
        if act > 0.001 {
            p.rect_filled(Rect::from_min_size(egui::pos2(rr.left(), rr.top() + 8.0),
                                              egui::vec2(3.0, 22.0)),
                          CornerRadius::ZERO, anim::dim(t.accent, act));
        }
        let ic = 16.0;
        mono_icon(d, p, kind_icon(b.kind),
                  Rect::from_min_size(egui::pos2(rr.left() + 14.0, rr.center().y - ic * 0.5),
                                      egui::vec2(ic, ic)),
                  anim::mix(t.text_sub, t.text, act.max(hv)));
        text(p, egui::pos2(rr.left() + 38.0, rr.center().y - 7.0), Align2::LEFT_CENTER,
             b.kind.label(), 12.0, anim::mix(t.text_sub, t.text, act.max(hv)));
        let n = cfg.bar_buttons(b.id).len();
        text(p, egui::pos2(rr.left() + 38.0, rr.center().y + 8.0), Align2::LEFT_CENTER,
             &format!("{} · {} 个按钮", b.dock_label, n), 9.0, t.text_faint);
        if released_r(d, &resp) { d.press.layout_sel_bar = Some(b.id); }
        ry += 42.0;
        if ry > cy + avail_h { break; }
    }
    if bars.is_empty() {
        text(p, egui::pos2(cx, cy + 16.0), Align2::LEFT_CENTER,
             "当前布局没有可编辑的栏", 11.0, t.text_faint);
        return;
    }

    // ---- 右：选中栏的按钮清单 ----
    let Some(cur) = bars.iter().find(|b| Some(b.id) == sel) else { return };
    let panel = Rect::from_min_size(egui::pos2(panel_x, cy), egui::vec2(panel_w, avail_h));
    let slide = (1.0 - a) * 10.0;
    let hx = panel.left() + slide;
    mono_icon(d, p, kind_icon(cur.kind),
              Rect::from_min_size(egui::pos2(hx, cy + 2.0), egui::vec2(18.0, 18.0)),
              anim::dim(t.accent, a));
    text(p, egui::pos2(hx + 26.0, cy + 11.0), Align2::LEFT_CENTER,
         cur.kind.label(), 13.0, anim::dim(t.text, a));
    let name_w = width(p, cur.kind.label(), 13.0);
    text(p, egui::pos2(hx + 26.0 + name_w + 8.0, cy + 11.0), Align2::LEFT_CENTER,
         cur.dock_label, 10.0, anim::dim(t.text_faint, a));
    text(p, egui::pos2(hx, cy + 30.0), Align2::LEFT_CENTER,
         "▲▼ 调整按钮顺序，✕ 移除。下方按钮库可直接添加到本栏末尾。",
         10.5, anim::dim(t.text_sub, a));

    let btns = cfg.bar_buttons(cur.id);
    let row_h = 34.0;
    let mut by = cy + 46.0;
    if btns.is_empty() {
        text(p, egui::pos2(hx, by + 6.0), Align2::LEFT_CENTER,
             "此栏还没有按钮，从下方按钮库添加。", 11.0, anim::dim(t.text_faint, a));
        by += 26.0;
    }
    for (i, lb) in btns.iter().enumerate() {
        let row = Rect::from_min_size(egui::pos2(hx, by), egui::vec2(panel_w, row_h - 4.0));
        let hv = anim::fade(d.ctx, ("zf-bar-btn-h", cur.id, lb.id), false, anim::HOVER);
        p.rect_filled(row, CornerRadius::same(6), anim::dim(t.control_bg, a));
        p.rect_stroke(row, CornerRadius::same(6),
                      Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                      egui::StrokeKind::Inside);
        let ic = 16.0;
        mono_icon(d, p, kind_icon(LayoutKind::Button(lb.btn)),
                  Rect::from_min_size(egui::pos2(row.left() + 12.0, row.center().y - ic * 0.5),
                                      egui::vec2(ic, ic)), anim::dim(t.text, a));
        text(p, egui::pos2(row.left() + 38.0, row.center().y), Align2::LEFT_CENTER,
             lb.btn.label(), 12.0, anim::dim(t.text, a));
        // 右侧三个小按钮：▲ ▼ ✕
        let bsz = 24.0;
        let gap = 6.0;
        let del = Rect::from_min_size(
            egui::pos2(row.right() - 10.0 - bsz, row.center().y - bsz * 0.5),
            egui::vec2(bsz, bsz));
        let down = del.translate(egui::vec2(-(bsz + gap), 0.0));
        let up = down.translate(egui::vec2(-(bsz + gap), 0.0));
        for (br, glyph, key, enabled) in [
            (up, MonoIcon::ChevronUp, "up", i > 0),
            (down, MonoIcon::ChevronDown, "dn", i + 1 < btns.len()),
            (del, MonoIcon::Dismiss, "del", true),
        ] {
            let bresp = ui.interact(br, Id::new(("zf-bar-btn", cur.id, lb.id, key)),
                                    Sense::click());
            let _ = hv;
            let bh = anim::fade(d.ctx, ("zf-bar-btnb-h", cur.id, lb.id, key),
                                bresp.hovered() && enabled, anim::HOVER);
            if bh > 0.001 {
                p.rect_filled(br, CornerRadius::same(4),
                              anim::dim(if key == "del" { t.danger } else { t.control_hover },
                                        bh * 0.8));
            }
            let gcol = if !enabled { t.text_faint } else if key == "del" { t.danger } else { t.text_sub };
            mono_icon(d, p, glyph, br.shrink(5.0), anim::dim(gcol, a));
            if enabled && released_r(d, &bresp) {
                let mut c = cfg;
                match key {
                    "up" => { c.move_bar_button(lb.id, cur.id, i - 1); }
                    "dn" => { c.move_bar_button(lb.id, cur.id, i + 2); }
                    _ => { c.remove_bar_button(lb.id); }
                }
                anim::since_change(d.ctx, "zf-layout-page-in", d.press.layout_tab, 0.20);
                emit(d, Action::SetLayout(c));
            }
        }
        by += row_h;
        if by > cy + avail_h - 90.0 { break; }
    }

    // 按钮库：可以直接往当前栏追加。
    let shelf_y = (cy + avail_h - 78.0).max(by + 8.0);
    hline(p, panel.left(), panel.right(), shelf_y - 4.0, anim::dim(t.divider, a));
    text(p, egui::pos2(hx, shelf_y + 6.0), Align2::LEFT_CENTER,
         "按钮库 · 点一下加到本栏末尾", 10.0, anim::dim(t.text_faint, a));
    let btn_kinds: Vec<LayoutButton> = LAYOUT_PALETTE.iter().copied()
        .filter_map(|k| match k { LayoutKind::Button(b) => Some(b), _ => None }).collect();
    let cell_w = 74.0;
    let cell_h = 24.0;
    let per_row = ((panel_w + 6.0) / (cell_w + 6.0)).floor().max(1.0) as usize;
    for (i, btn) in btn_kinds.iter().enumerate() {
        let col = i % per_row;
        let rrow = i / per_row;
        let cr = Rect::from_min_size(
            egui::pos2(panel.left() + col as f32 * (cell_w + 6.0),
                       shelf_y + 20.0 + rrow as f32 * (cell_h + 5.0)),
            egui::vec2(cell_w, cell_h));
        let cresp = ui.interact(cr, Id::new(("zf-bar-lib", cur.id, i)), Sense::click());
        let ch = anim::fade(d.ctx, ("zf-bar-lib-h", cur.id, i), cresp.hovered(), anim::HOVER);
        p.rect_filled(cr, CornerRadius::same(4),
                      anim::mix(anim::dim(t.control_bg, a), t.control_hover, ch));
        p.rect_stroke(cr, CornerRadius::same(4),
                      Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, ch)),
                      egui::StrokeKind::Inside);
        text(p, cr.center(), Align2::CENTER_CENTER, btn.label(), 10.5,
             anim::dim(if cresp.hovered() { t.text } else { t.text_sub }, a));
        if released_r(d, &cresp) {
            let mut c = cfg;
            if c.insert_bar_button(cur.id, usize::MAX, *btn).is_some() {
                anim::since_change(d.ctx, "zf-layout-page-in", d.press.layout_tab, 0.20);
                emit(d, Action::SetLayout(c));
            }
        }
    }
}

/// 原来的整图拖拽编辑器（保持不变，只是从页签分流进入）。
fn draw_free_drag_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    let t = d.theme;
    let cfg = d.cfg.layout;
    // The preview is always built from the real captured window pixels. A
    // light app theme still shows the real (dark) window thumbnail rather
    // than a hand-drawn approximation.
    // The blueprint is drawn structurally, so a live drop can be
    // rendered in place. A fixed screenshot cannot represent a
    // layout that is still being assembled.
    // 真实窗口截图：布局预览必须是「资源管理器界面」本身，而不是手绘示意图。
    let tex: Option<TextureHandle> = ref_texture(d.ctx);
    let icons = icon_texture(d.ctx);

    // 吸附总开关：像游戏键位设置一样，先给用户一个明确的「吸附 开/关」。
    // 开 = 靠近空位轻微磁吸到最近落点；关 = 完全按松手点精确落（落在哪个
    // 砖/区域就放哪，不做就近吸附）。放右侧，点击切换。
    let snap_on = cfg.snap;
    let hint = if snap_on {
        "拖动任意积木或条内按钮重排 · 吸附开：靠近空位磁吸 · 拖出预览图即移除 · 单击可快速添加"
    } else {
        "拖动任意积木或条内按钮重排 · 吸附关：按松手点精确落位 · 拖出预览图即移除 · 单击可快速添加"
    };
    text(p, egui::pos2(cx, cy + 8.0), Align2::LEFT_CENTER, hint, 11.0, t.text_sub);
    // 吸附开关芯片（右对齐）。
    let chip_w = 96.0;
    let chip = Rect::from_min_size(
        egui::pos2(cx + cw - chip_w, cy - 2.0), egui::vec2(chip_w, 20.0));
    let chip_resp = ui.interact(chip, Id::new("zf-layout-snap"), Sense::click());
    let hv = anim::fade(d.ctx, "zf-layout-snap-h", chip_resp.hovered(), anim::HOVER);
    p.rect_filled(chip, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.control_hover, hv));
    p.rect_stroke(chip, CornerRadius::same(6),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent,
                                                 if snap_on { 0.9 } else { 0.3 * hv })),
                  egui::StrokeKind::Inside);
    text(p, chip.center(), Align2::CENTER_CENTER,
         if snap_on { "吸附：开" } else { "吸附：关" }, 10.5,
         if snap_on { t.accent } else { t.text_sub });
    if released_r(d, &chip_resp) { emit(d, Action::ToggleLayoutSnap); }

    let top = cy + 24.0;
    // The palette is a FIXED-size control strip: growing the window must never
    // stretch it. All extra width / height goes to the preview instead.
    let h = (avail_h - 30.0).max(300.0);
    let side_w = 268.0_f32.min((cw - 14.0) * 0.42).max(180.0);
    let mini_w = (cw - side_w - 14.0).max(240.0);
    let mini_card = Rect::from_min_size(egui::pos2(cx, top), egui::vec2(mini_w, h));
    let side_card = Rect::from_min_size(
        egui::pos2(mini_card.right() + 14.0, top),
        egui::vec2((cw - mini_w - 14.0).max(150.0), h),
    );
    set_card(d, p, mini_card, "界面布局预览 · 所见即所得", MonoIcon::PanelLeft);
    set_card(d, p, side_card, "可用积木 · 控件区", MonoIcon::Apps);

    // Exact 1320:840 aspect of the captured window, letterboxed inside the
    // card. Uniform scale keeps the reference pixels undistorted.
    let inner_w = (mini_card.width() - 24.0).max(120.0);
    let inner_h = (mini_card.height() - 72.0).max(120.0);
    let aspect = REF_W / REF_H;
    let (ww, wh) = if inner_w / inner_h > aspect {
        (inner_h * aspect, inner_h)
    } else {
        (inner_w, inner_w / aspect)
    };
    let window = Rect::from_min_size(
        egui::pos2(mini_card.center().x - ww * 0.5,
                   mini_card.top() + 46.0 + (inner_h - wh) * 0.5),
        egui::vec2(ww, wh),
    );
    p.rect_filled(window, CornerRadius::same(5), t.list_bg);
    p.rect_stroke(window, CornerRadius::same(5), Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);

    let geom = build_geometry(&cfg, window);
    // A removed / reset button must not leave a stale selection outline.
    if let Some(id) = d.press.layout_selected {
        if cfg.find_bar_button(id).is_none() { d.press.layout_selected = None; }
    }

    // --- palette / reset geometry -----------------------------------------
    let px = side_card.left() + 10.0;
    let pw = (side_card.width() - 20.0).max(80.0);
    let pal_top = side_card.top() + 44.0;
    let reset_r = Rect::from_min_size(
        egui::pos2(px, side_card.bottom() - 8.0 - 26.0), egui::vec2(pw, 26.0));
    let pal_h = (reset_r.top() - 10.0 - pal_top).max(80.0);

    // Long bars keep two columns. Standalone function buttons are packed
    // 4-5 per row with a tiny gutter, so there is no dead space between
    // neighbouring buttons. Row height is capped: resizing the window grows
    // the preview, never the controls.
    let gap = 3.0_f32;
    let bar_kinds: Vec<(usize, LayoutKind)> = LAYOUT_PALETTE.iter().copied()
        .enumerate().filter(|(_, k)| !k.is_button()).collect();
    let btn_n = LAYOUT_PALETTE.len() - bar_kinds.len();
    let btn_cols = ((pw + gap) / 60.0).floor().clamp(3.0, 5.0) as usize;
    let btn_rows = btn_n.div_ceil(btn_cols);
    // The three pane bricks (Content / PreviewPane / NavPane) occupy TWO rows
    // of height while keeping exactly one column of width. Reserve grid units
    // up front so the row height stays uniform for everything else.
    let tall = |k: LayoutKind| matches!(k,
        LayoutKind::Content | LayoutKind::PreviewPane | LayoutKind::NavPane);
    let units: usize = bar_kinds.iter().map(|(_, k)| if tall(*k) { 2 } else { 1 }).sum();
    let bar_rows = units.div_ceil(2) + 1;
    let total_rows = bar_rows + btn_rows;
    let head_h = 13.0_f32;
    let row_h = ((pal_h - head_h - gap * total_rows.saturating_sub(1) as f32)
                 / total_rows as f32).clamp(13.0, 26.0);
    let bar_col_w = (pw - gap) / 2.0;
    let btn_col_w = (pw - gap * (btn_cols - 1) as f32) / btn_cols as f32;
    let btn_top = pal_top + bar_rows as f32 * (row_h + gap) + head_h;

    // First-fit occupancy grid: tall bricks claim two vertically adjacent
    // cells in one column, short bricks take the first free single cell.
    let mut used = vec![[false; 2]; bar_rows.max(1)];
    let mut bar_rects: Vec<(usize, Rect)> = Vec::new();
    for (idx, k) in bar_kinds {
        let need = if tall(k) { 2usize } else { 1usize };
        let mut placed = None;
        'find: for row in 0..bar_rows {
            #[allow(clippy::needless_range_loop)]
            for col in 0..2usize {
                if (row + need) > bar_rows { continue; }
                if (0..need).all(|dy| !used[row + dy][col]) {
                    for dy in 0..need { used[row + dy][col] = true; }
                    placed = Some((row, col));
                    break 'find;
                }
            }
        }
        let (row, col) = placed.unwrap_or((bar_rows.saturating_sub(need), 0));
        let h = row_h * need as f32 + gap * (need - 1) as f32;
        bar_rects.push((idx, Rect::from_min_size(
            egui::pos2(px + col as f32 * (bar_col_w + gap),
                       pal_top + row as f32 * (row_h + gap)),
            egui::vec2(bar_col_w, h))));
    }

    let mut palette_rects: Vec<Rect> = vec![
        Rect::from_min_size(egui::pos2(px, pal_top), egui::vec2(0.0, 0.0));
        LAYOUT_PALETTE.len()
    ];
    for (idx, r) in bar_rects { palette_rects[idx] = r; }
    let mut ci = 0usize;
    for (i, k) in LAYOUT_PALETTE.iter().copied().enumerate() {
        if !k.is_button() { continue; }
        let (c, row) = (ci % btn_cols, ci / btn_cols);
        ci += 1;
        palette_rects[i] = Rect::from_min_size(
            egui::pos2(px + c as f32 * (btn_col_w + gap),
                       btn_top + row as f32 * (row_h + gap)),
            egui::vec2(btn_col_w, row_h));
    }
    text(p, egui::pos2(px, btn_top - head_h * 0.5), Align2::LEFT_CENTER,
         "单个功能按钮", 9.5, t.text_faint);
    let used_bottom = btn_top + btn_rows as f32 * (row_h + gap);
    if reset_r.top() - used_bottom > 34.0 {
        text(p, egui::pos2(px, used_bottom + 12.0), Align2::LEFT_CENTER,
             "拖出预览图即移除 · 单击可快速添加", 9.0, t.text_faint);
    }

    // --- gesture ----------------------------------------------------------
    let (pp, pd, pr, pos, origin) = d.ctx.input(|i| {
        let q = &i.pointer;
        (q.primary_pressed(), q.primary_down(), q.primary_released(),
         q.latest_pos(), q.press_origin())
    });
    let gated = d.menu.is_some() || d.menu_exit.is_some() || d.clicks_blocked || d.inert;

    if pp && !gated && d.press.layout_editor.is_none() {
        if let (Some(o), Some(q)) = (origin, pos) {
            // A real native button under the press origin becomes the
            // selected chip. Clicking anything else clears the selection.
            let hit_chip = chip_at(&geom, o).map(|(_, c)| c.id);
            d.press.layout_selected = hit_chip;
            // Chips first: they sit on top of their bar brick.
            let mut src: Option<LayoutEditSource> = hit_chip.map(LayoutEditSource::BarButton);
            // Chips inside bars are resolved above. Everything else inside a
            // pane (nav rows, file rows, column headers) is real window pixel,
            // NOT a brick: no hit target and no selection outline.
            if src.is_none() {
                for b in geom.bricks.iter().rev() {
                    if b.rect.contains(o) {
                        src = Some(LayoutEditSource::Block(b.id));
                        break;
                    }
                }
            }
            if src.is_none() {
                for (i, r) in palette_rects.iter().enumerate() {
                    if r.contains(o) {
                        src = Some(LayoutEditSource::Palette(i as u8));
                        break;
                    }
                }
            }
            if let Some(s) = src {
                d.press.layout_editor = Some(LayoutEditDrag {
                    src: s, origin: o, pos: q, target: None, started: false,
                    trend: 0.0,
                });
                d.ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
    }

    // --- gesture: live blueprint preview ----------------------------------
    // `geom` is the BASE geometry (used for hit testing and target picking).
    // While a drag is in flight the picture is built from `preview_cfg`,
    // which ALREADY contains the brick at the current target. That is the
    // real-time render the user asked for - no floating thumbnail.
    let mut drag = d.press.layout_editor;
    if let Some(mut dr) = drag {
        if let Some(q) = pos {
            let dy = q.y - dr.pos.y;
            if dy.abs() > 0.05 { dr.trend = dr.trend * 0.6 + dy * 0.4; }
            dr.pos = q;
            if dr.origin.distance(q) > 4.0 { dr.started = true; }
            dr.target = pick_target(&geom, q, &cfg, &dr);
        }
        if pr && !pp {
            let target = pos.and_then(|q| pick_target(&geom, q, &cfg, &dr));
            let outside = pos.map(|q| !geom.window.expand(10.0).contains(q))
                .unwrap_or(false);
            let mut final_cfg = cfg;
            let mut changed = false;
            if !dr.started {
                // Plain click on a palette item: quick-add to its natural place.
                if let LayoutEditSource::Palette(pi) = dr.src {
                    let kind = LAYOUT_PALETTE[(pi as usize).min(LAYOUT_PALETTE.len() - 1)];
                    if let LayoutKind::Button(btn) = kind {
                        let bar = final_cfg.blocks(LayoutDock::Top).into_iter()
                            .find(|b| b.kind == LayoutKind::CommandBar)
                            .or_else(|| final_cfg.blocks(LayoutDock::Top).into_iter()
                                     .find(|b| b.kind.is_bar()))
                            .map(|b| b.id);
                        if let Some(id) = bar {
                            changed |= final_cfg.insert_bar_button(id, usize::MAX, btn).is_some();
                        } else {
                            changed |= final_cfg.add(kind, LayoutDock::Top,
                                                     usize::MAX).is_some();
                        }
                    } else {
                        changed |= final_cfg.add(kind, kind.home(), usize::MAX).is_some();
                    }
                }
            } else if outside {
                // Dragged out of the preview = remove.
                match dr.src {
                    LayoutEditSource::Block(id) => changed |= final_cfg.remove(id),
                    LayoutEditSource::BarButton(id) =>
                        changed |= final_cfg.remove_bar_button(id).is_some(),
                    LayoutEditSource::Palette(_) => {}
                }
            } else if let Some(tg) = target {
                let (c, ch) = apply_target(cfg, dr.src, tg, &geom);
                final_cfg = c; changed = ch;
            }
            if changed {
                d.press.layout_drop_seq = d.press.layout_drop_seq.wrapping_add(1);
                emit(d, Action::SetLayout(final_cfg));
            }
            if let Some(id) = d.press.layout_selected {
                if final_cfg.find_bar_button(id).is_none() {
                    d.press.layout_selected = None;
                }
            }
            d.ctx.data_mut(|m| m.remove::<(String, LayoutConfig)>(Id::new("zf-le-live")));
            if dr.started { d.press.tab_drag_consumed = true; }
            d.press.layout_editor = None;
            drag = None;
            d.ctx.request_repaint();
        } else {
            d.press.layout_editor = Some(dr);
            drag = Some(dr);
            if pd { d.ctx.request_repaint_after(Duration::from_millis(16)); }
        }
    }

    // Live config for this frame. Cache by (source, target) so a stationary
    // drag does not allocate a fresh brick id every frame (which would reset
    // every position animation and make the preview flicker).
    let live_key = drag.filter(|x| x.started)
        .map(|x| format!("{:?}|{:?}", x.src, x.target));
    let cached: Option<(String, LayoutConfig)> =
        d.ctx.data(|m| m.get_temp(Id::new("zf-le-live")));
    let preview_cfg = match (live_key, cached) {
        (Some(key), Some((k, c))) if k == key => Some(c),
        (Some(key), _) => {
            let tg = drag.and_then(|x| x.target);
            match tg {
                Some(tg) => {
                    let (c, changed) = apply_target(cfg, drag.unwrap().src, tg, &geom);
                    if changed {
                        d.ctx.data_mut(|m| m.insert_temp(Id::new("zf-le-live"), (key, c)));
                        Some(c)
                    } else { None }
                }
                None => None,
            }
        }
        _ => None,
    };
    let render_cfg = preview_cfg.unwrap_or(cfg);
    let render_geom = build_geometry(&render_cfg, window);
    let live = drag.map(|x| x.started && x.target.is_some()).unwrap_or(false);
    // Rule C (dropping ONTO a strip/chip) squeezes it open: no "snap to edge"
    // guide in that case, or the two affordances contradict each other.
    let squeezing = live && pos.map(|q| {
        chip_at(&geom, q).is_some()
            || geom.bricks.iter().any(|b| b.inner.is_none() && !b.kind.is_pane()
                                      && b.rect.contains(q))
    }).unwrap_or(false);
    let live_region = if live && !squeezing {
        pos.and_then(|q| pick_region(&geom, q))
    } else { None };
    let active_edge = drag.and_then(|x| x.target).and_then(|tg| match tg {
        LayoutDropTarget::Inner(_, e) => Some(e),
        _ => None,
    }).or_else(|| live_region.map(|(_, e)| e));
    let base_ids: Vec<u8> = geom.bricks.iter().map(|b| b.id).collect();

    // --- blank frames behind the bricks ------------------------------------
    for reg in collect_regions(&render_geom) {
        if reg.owner != RegionOwner::Window { continue; }
        let strong = live && live_region.map(|(r, _)| {
            r.owner == RegionOwner::Window
                && (r.rect.min.x - reg.rect.min.x).abs() < 2.0
                && (r.rect.min.y - reg.rect.min.y).abs() < 2.0
                && (r.rect.max.x - reg.rect.max.x).abs() < 2.0
                && (r.rect.max.y - reg.rect.max.y).abs() < 2.0
        }).unwrap_or(false);
        paint_blank_frame(p, t, reg.rect, "空白区域",
                          if strong { active_edge } else { None }, strong);
    }

    // --- bricks (animated straight into their LIVE positions) --------------
    let drop_pulse = if d.press.layout_drop_seq == 0 {
        0.0
    } else {
        1.0 - anim::since_change(d.ctx, "le-drop", d.press.layout_drop_seq, 0.34)
    };
    let target_bar = match drag.and_then(|x| x.target) {
        Some(LayoutDropTarget::Bar(bar, _)) => Some(bar),
        _ => None,
    };
    for b in &render_geom.bricks {
        let tr = b.rect;
        let x = anim::number(d.ctx, ("le-x", b.id), tr.min.x, 0.17);
        let y = anim::number(d.ctx, ("le-y", b.id), tr.min.y, 0.17);
        let w = anim::number(d.ctx, ("le-w", b.id), tr.width(), 0.17);
        let hh = anim::number(d.ctx, ("le-h", b.id), tr.height(), 0.17);
        let mut r = Rect::from_min_size(egui::pos2(x, y),
                                        egui::vec2(w.max(4.0), hh.max(4.0)));
        let appear = anim::enter(d.ctx, ("le-in", b.id), 0.0, 0.22);
        r = anim::scale(r, 0.90 + 0.10 * appear);
        let mut b2 = b.clone();
        b2.rect = r;
        let is_live = live && (!base_ids.contains(&b.id)
            || matches!(drag.map(|x| x.src), Some(LayoutEditSource::Block(bid)) if bid == b.id));
        let dragged = drag.map(|dr| {
            matches!(dr.src, LayoutEditSource::Block(bid) if bid == b.id) && dr.started
        }).unwrap_or(false);
        let hovering = drag.is_none() && pos.map(|q| {
            b.rect.contains(q)
                && !b.chips.iter().any(|c| c.rect.expand(1.5).contains(q))
        }).unwrap_or(false);
        let hv = anim::fade(d.ctx, ("le-h", b.id), hovering, anim::HOVER);
        let skip_chip = match drag.map(|x| x.src) {
            Some(LayoutEditSource::BarButton(id)) if drag.map(|x| x.started).unwrap_or(false) => Some(id),
            _ => None,
        };
        if dragged && !is_live {
            p.rect_filled(r, CornerRadius::same(3), anim::dim(t.control_bg, 0.45));
            p.rect_stroke(r, CornerRadius::same(3),
                          Stroke::new(1.0_f32, anim::dim(t.divider, 0.9)),
                          egui::StrokeKind::Inside);
        } else {
            let pulse = if target_bar == Some(b.id) { 0.35 } else { drop_pulse };
            paint_blueprint_brick(d, p, &b2, t, hv, pulse, skip_chip, pos,
                                  window, render_geom.scale, is_live, tex.as_ref());
        }
    }

    // --- hover / selection of the real buttons -----------------------------
    if !drag.map(|x| x.started).unwrap_or(false) {
        let selected = d.press.layout_selected;
        let hovered = pos.and_then(|q| chip_at(&geom, q).map(|(_, c)| c.id));
        for (_b, c) in all_chips(&geom) {
            let is_sel = selected == Some(c.id);
            let is_hov = hovered == Some(c.id);
            if !is_sel && !is_hov { continue; }
            let a = anim::fade(d.ctx, ("le-btn-h", c.id), true, anim::HOVER);
            let r = c.rect;
            let strong = if is_sel { 1.0_f32 } else { a };
            p.rect_filled(r, CornerRadius::same(2),
                          Color32::from_white_alpha((strong * 24.0) as u8));
            p.rect_stroke(r, CornerRadius::same(2),
                          Stroke::new(if is_sel { 2.0 } else { 1.0 + a },
                                      anim::dim(t.accent, if is_sel { 1.0 } else { 0.45 + 0.55 * a })),
                          egui::StrokeKind::Inside);
            let tw = r.width().clamp(40.0, 74.0);
            let left = r.left().clamp(window.left(), (window.right() - tw).max(window.left()));
            let lr = Rect::from_min_size(egui::pos2(left, r.bottom() - 10.0),
                                        egui::vec2(tw, 10.0));
            p.rect_filled(lr, CornerRadius::same(2),
                          anim::dim(t.accent, if is_sel { 1.0 } else { 0.9 * a }));
            text(p, egui::pos2(lr.left() + 3.0, lr.center().y),
                 Align2::LEFT_CENTER, c.btn.label(), 7.5, t.on_accent);
        }
    }

    // --- the active blank frame + its snap edge ----------------------------
    // This is the real-time affordance: the box itself lights up, the chosen
    // edge gets a solid accent band, and a small tag names the edge.
    if let (Some((reg, edge)), true) = (live_region, live) {
        let q = reg.rect;
        let accent = anim::dim(t.accent, 0.9);
        p.rect_stroke(q.shrink(1.0), CornerRadius::same(2),
                      Stroke::new(1.4_f32, accent), egui::StrokeKind::Inside);
        let th = 5.0_f32;
        let band = match edge {
            0 => Rect::from_min_max(egui::pos2(q.left(), q.top()),
                                    egui::pos2(q.right(), (q.top() + th).min(q.bottom()))),
            2 => Rect::from_min_max(egui::pos2(q.left(), (q.bottom() - th).max(q.top())),
                                    egui::pos2(q.right(), q.bottom())),
            3 => Rect::from_min_max(egui::pos2(q.left(), q.top()),
                                    egui::pos2((q.left() + th).min(q.right()), q.bottom())),
            _ => Rect::from_min_max(egui::pos2((q.right() - th).max(q.left()), q.top()),
                                    egui::pos2(q.right(), q.bottom())),
        };
        p.rect_filled(band, CornerRadius::same(1), t.accent);
        let tw = 62.0;
        let tag = Rect::from_min_size(
            egui::pos2((q.center().x - tw * 0.5).clamp(window.left(),
                                                       (window.right() - tw).max(window.left())),
                       (q.center().y - 8.0).clamp(window.top(),
                                                  (window.bottom() - 16.0).max(window.top()))),
            egui::vec2(tw, 16.0));
        p.rect_filled(tag, CornerRadius::same(3), t.accent);
        text(p, tag.center(), Align2::CENTER_CENTER,
             &format!("贴 {}", edge_word(edge)), 9.0, t.on_accent);
    }

    // --- palette -----------------------------------------------------------
    for (i, r) in palette_rects.iter().enumerate() {
        let kind = LAYOUT_PALETTE[i];
        let hovering = drag.is_none() && pos.map(|q| r.contains(q)).unwrap_or(false);
        let hv = anim::fade(d.ctx, ("le-ph", i), hovering, anim::HOVER);
        paint_palette_item(d, p, *r, kind, t, hv, tex.as_ref(), icons.as_ref());
    }

    layout_button(d, ui, p, reset_r, "恢复默认布局", MonoIcon::Refresh,
                  "reset-layout", Action::ResetLayout);

    let count = |dock: LayoutDock| cfg.blocks(dock).len();
    let chips: usize = LayoutDock::ALL.iter()
        .flat_map(|dk| cfg.blocks(*dk))
        .filter(|b| b.kind.is_bar())
        .map(|b| cfg.bar_buttons(b.id).len()).sum();
    let live_note = if live { "  ·  实时落位中" } else { "" };
    text(p, egui::pos2(mini_card.left() + 12.0, mini_card.bottom() - 12.0),
         Align2::LEFT_CENTER,
         &format!("{} 块积木 · {} 个条内按钮 · {} 个区域内栏位  ·  上 {} / 下 {} / 左 {} / 右 {} / 中 {}{}",
                  cfg.block_count(), chips, cfg.all_inners().len(),
                  count(LayoutDock::Top), count(LayoutDock::Bottom),
                  count(LayoutDock::Left), count(LayoutDock::Right),
                  count(LayoutDock::Center), live_note),
         9.5, t.text_faint);

    // No floating thumbnail: the brick is already rendered IN the blueprint
    // at its destination, with its frame highlighted. Only a bar-internal
    // insertion still needs a thin caret between two buttons.
    if let Some(tg) = drag.and_then(|x| x.target) {
        if !live || matches!(tg, LayoutDropTarget::Bar(..)) {
            paint_target_indicator(p, t, &geom, tg, drag);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brick(kind: LayoutKind, r: Rect, chips: Vec<ChipGeom>) -> BrickGeom {
        BrickGeom {
            id: 6, dock: LayoutDock::Center, index: 0, kind, rect: r,
            chip_band: r, chip_gaps: vec![r.left()], chip_cw: 0.0,
            context_x: r.right(), inner: None, chips, title_role: 0,
        }
    }

    /// 布局预览必须用真实窗口截图，而不是手绘示意图：三个窗格的 UV 必须
    /// 落在截图里各自的固定竖带 + 正文高度段上，且都在 0..1 内。
    #[test]
    fn panes_crop_real_screenshot_regions() {
        for (k, x0, x1) in [
            (LayoutKind::NavPane, X_NAV.0, X_NAV.1),
            (LayoutKind::Content, X_CONTENT.0, X_CONTENT.1),
            (LayoutKind::PreviewPane, X_PREVIEW.0, X_PREVIEW.1),
        ] {
            let uv = pane_uv(k).expect("pane has uv");
            assert!((uv.min.x - x0 / REF_W).abs() < 1e-4, "{k:?} 左缘");
            assert!((uv.max.x - x1 / REF_W).abs() < 1e-4, "{k:?} 右缘");
            assert!((uv.min.y - Y_BODY.0 / REF_H).abs() < 1e-4, "{k:?} 顶=正文区");
            assert!((uv.max.y - Y_BODY.1 / REF_H).abs() < 1e-4, "{k:?} 底=正文区");
            assert!(uv.min.x >= 0.0 && uv.max.x <= 1.0 && uv.min.y >= 0.0 && uv.max.y <= 1.0);
        }
        // 边框等非窗格砖没有窗格 UV。
        assert!(pane_uv(LayoutKind::TitleBar).is_none());
        assert!(pane_uv(LayoutKind::CommandBar).is_none());
    }

    /// 真实截图资产必须够 1320×840 的 RGB 长度，否则会被静默跳过退化成手绘。
    #[test]
    fn real_screenshot_asset_is_complete() {
        let img = decode_ref().expect("window.png 必须能解码");
        assert!(img.size[0] >= TEX_W && img.size[1] >= TEX_H,
                "window.png 尺寸 {}×{} 小于 {}×{}", img.size[0], img.size[1], TEX_W, TEX_H);
    }

    /// Nav rows, file rows, column headers and preview artwork are literal
    /// screenshot pixels, NOT bricks. Hovering them must not produce any
    /// hit target, selection box or name tag - only real chips are selectable.
    #[test]
    fn no_pane_content_is_selectable() {
        let r = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 400.0));
        for k in [LayoutKind::NavPane, LayoutKind::Content, LayoutKind::PreviewPane] {
            let g = Geom {
                window: r, scale: 1.0, docks: Vec::new(),
                bricks: vec![brick(k, r, Vec::new())],
                seam: 100.0, content_left: 120.0,
                content_id: Some(6), nav_id: Some(4), row_gap: 2,
            };
            assert!(chip_at(&g, egui::pos2(40.0, 30.0)).is_none(), "{k:?}");
            assert!(chip_at(&g, egui::pos2(150.0, 200.0)).is_none(), "{k:?}");
        }
    }

    /// Smart seam: a bar nudged UP becomes a full-width row; nudged DOWN it
    /// becomes a strip on the top edge of the MAIN CONTENT pane only, never
    /// on the navigation pane.
    #[test]
    fn smart_seam_chooses_full_row_or_content_inner() {
        let win = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1320.0, 840.0));
        let g = Geom {
            window: win, scale: 1.0, docks: Vec::new(), bricks: Vec::new(),
            seam: 80.0, content_left: 224.0,
            content_id: Some(6), nav_id: Some(4), row_gap: 2,
        };
        let dr = LayoutEditDrag {
            src: LayoutEditSource::Palette(8), origin: egui::pos2(900.0, 90.0),
            pos: egui::pos2(900.0, 74.0), target: None, started: true, trend: -2.0,
        };
        assert!(matches!(smart_seam_target(&g, egui::pos2(900.0, 74.0), &dr),
                         Some(LayoutDropTarget::Row(2))));
        let down = LayoutEditDrag { trend: 2.0, pos: egui::pos2(900.0, 92.0), ..dr };
        assert!(matches!(smart_seam_target(&g, egui::pos2(900.0, 92.0), &down),
                         Some(LayoutDropTarget::Inner(6, 0))));
        // Over the nav column, DOWN snaps to the nav pane instead.
        assert!(matches!(smart_seam_target(&g, egui::pos2(100.0, 92.0), &down),
                         Some(LayoutDropTarget::Inner(4, 0))));
        // Far below the seam: no smart target, normal dock / edge snapping.
        assert!(smart_seam_target(&g, egui::pos2(900.0, 300.0), &down).is_none());
    }

    /// The native back / refresh / new buttons are chips with real hit boxes,
    /// so a press on them resolves to the button instead of the whole bar.
    #[test]
    fn native_button_chips_win_the_hit_test() {
        let r = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 40.0));
        let cr = Rect::from_min_size(egui::pos2(8.0, 2.0), egui::vec2(30.0, 36.0));
        let chip = ChipGeom { id: 11, btn: LayoutButton::Refresh, rect: cr };
        let g = Geom {
            window: r, scale: 1.0, docks: Vec::new(),
            bricks: vec![brick(LayoutKind::AddressBar, r, vec![chip])],
            seam: 0.0, content_left: 0.0,
            content_id: None, nav_id: None, row_gap: 0,
        };
        let hit = chip_at(&g, egui::pos2(20.0, 20.0));
        assert_eq!(hit.map(|(_, c)| c.id), Some(11));
        assert_eq!(hit.map(|(_, c)| c.btn.label()), Some("刷新"));
        assert!(chip_at(&g, egui::pos2(120.0, 20.0)).is_none());
    }

    fn geom(window: Rect, bricks: Vec<BrickGeom>) -> Geom {
        Geom {
            window, scale: 1.0, docks: Vec::new(), bricks,
            seam: window.top() + 80.0, content_left: window.left() + 224.0,
            content_id: None, nav_id: None, row_gap: 0,
        }
    }

    fn drag_palette(i: u8) -> LayoutEditDrag {
        LayoutEditDrag {
            src: LayoutEditSource::Palette(i), origin: egui::pos2(0.0, 0.0),
            pos: egui::pos2(0.0, 0.0), target: None, started: true, trend: 0.0,
        }
    }

    /// Rule A: with a completely empty blueprint the whole window is ONE
    /// blank frame; the pointer's nearest edge picks the outer dock.
    #[test]
    fn empty_blueprint_snaps_to_the_nearest_outer_edge() {
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let g = geom(w, Vec::new());
        let regs = collect_regions(&g);
        assert_eq!(regs.len(), 1, "one big blank frame, got {regs:?}");
        assert_eq!(regs[0].owner, RegionOwner::Window);
        let cfg = LayoutConfig::default();
        let cases = [
            (egui::pos2(12.0, 250.0), LayoutDock::Left.index() as u8),
            (egui::pos2(788.0, 250.0), LayoutDock::Right.index() as u8),
            (egui::pos2(400.0, 8.0), LayoutDock::Top.index() as u8),
            (egui::pos2(400.0, 492.0), LayoutDock::Bottom.index() as u8),
        ];
        for (p, want) in cases {
            let (_, e) = pick_region(&g, p).unwrap();
            assert_eq!(edge_dock(e), want, "pointer {p:?} chose edge {e}");
            assert!(matches!(pick_target(&g, p, &cfg, &drag_palette(8)),
                             Some(LayoutDropTarget::Dock(di, 0)) if di == want));
        }
    }

    /// Rule B: once the left column is occupied, the remaining big black box
    /// is a blank frame and the pointer snaps to ITS nearest inner edge.
    #[test]
    fn partially_filled_blueprint_uses_the_nearest_blank_frame() {
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let left = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 500.0));
        let g = geom(w, vec![brick(LayoutKind::NavPane, left, Vec::new())]);
        let free: Vec<Rect> = collect_regions(&g).into_iter()
            .filter(|r| r.owner == RegionOwner::Window).map(|r| r.rect).collect();
        assert_eq!(free.len(), 1, "exactly one big blank frame: {free:?}");
        assert!((free[0].left() - 200.0).abs() < 1.0);
        let (_, top_edge) = pick_region(&g, egui::pos2(500.0, 206.0)).unwrap();
        let (_, bottom_edge) = pick_region(&g, egui::pos2(500.0, 494.0)).unwrap();
        assert_eq!(top_edge, 0);
        assert_eq!(bottom_edge, 2);
    }

    /// Rule C: dropping ONTO an existing strip squeezes its dock open; it
    /// must NOT be treated as a blank region.
    #[test]
    fn dropping_on_a_strip_squeezes_its_dock() {
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let bar = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 40.0));
        let mut b = brick(LayoutKind::AddressBar, bar, Vec::new());
        b.dock = LayoutDock::Top; b.index = 1;
        let g = geom(w, vec![b]);
        let cfg = LayoutConfig::default();
        let before = pick_target(&g, egui::pos2(400.0, 10.0), &cfg, &drag_palette(8));
        let after = pick_target(&g, egui::pos2(400.0, 34.0), &cfg, &drag_palette(8));
        assert!(matches!(before, Some(LayoutDropTarget::Dock(0, 1))), "{before:?}");
        assert!(matches!(after, Some(LayoutDropTarget::Dock(0, 2))), "{after:?}");
    }

    /// Rule D: a function button dropped in a bar's blank space resolves to
    /// that bar (not to an outer dock), and a button dropped at a chip seam
    /// inserts between the chips.
    #[test]
    fn buttons_follow_the_same_rules_inside_a_bar() {
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let bar = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 40.0));
        let mut b = brick(LayoutKind::CommandBar, bar, Vec::new());
        b.dock = LayoutDock::Top;
        b.chip_gaps = vec![10.0, 90.0, 170.0, 250.0];
        let g = geom(w, vec![b]);
        let cfg = LayoutConfig::default();
        let t = pick_target(&g, egui::pos2(300.0, 20.0), &cfg, &drag_palette(11));
        assert!(matches!(t, Some(LayoutDropTarget::Bar(6, _))), "{t:?}");
        let t2 = pick_target(&g, egui::pos2(95.0, 20.0), &cfg, &drag_palette(11));
        assert!(matches!(t2, Some(LayoutDropTarget::Bar(6, 1))), "{t2:?}");
    }

    /// The live preview and the final release must agree: applying the same
    /// target twice is deterministic, so what is shown mid-drag is committed.
    #[test]
    fn live_preview_and_release_share_one_apply_function() {
        let mut cfg = LayoutConfig::default();
        for dk in LayoutDock::ALL {
            let ids: Vec<u8> = cfg.blocks(dk).iter().map(|b| b.id).collect();
            for id in ids { cfg.remove(id); }
        }
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let g = geom(w, Vec::new());
        let (a, ca) = apply_target(cfg, LayoutEditSource::Palette(8),
                                   LayoutDropTarget::Dock(2, 0), &g);
        let (b, cb) = apply_target(cfg, LayoutEditSource::Palette(8),
                                   LayoutDropTarget::Dock(2, 0), &g);
        assert!(ca && cb);
        assert_eq!(a.blocks(LayoutDock::Left).len(), 1);
        assert_eq!(a, b, "preview config must equal the committable config");
    }

    /// 吸附开关：开启时窗口外一点的落点仍会就近吸到内部空白区；关闭时只有
    /// 指针明确落在空白区域矩形内才落，落在区域之外返回 None（不就近吸附）。
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn snap_toggle_decides_whether_nearest_region_is_picked() {
        let w = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let g = geom(w, Vec::new());
        // 点落在窗口外 6px：吸附开时 expand(8) 仍命中并按最近边吸。
        let outside_near = egui::pos2(-6.0, 250.0);
        let mut on = LayoutConfig::default();
        on.snap = true;
        let mut off = LayoutConfig::default();
        off.snap = false;
        let d = drag_palette(8);
        assert!(pick_target(&g, outside_near, &on, &d).is_some(), "吸附开应命中");
        // 关闭吸附：2px 容错外，落点不再被磁吸。
        assert!(pick_target(&g, outside_near, &off, &d).is_none(), "吸附关不应就近命中");
        // 落在窗口内部任意位置：两种模式都应命中。
        let inside = egui::pos2(400.0, 250.0);
        assert!(pick_target(&g, inside, &off, &d).is_some());
        assert!(pick_target(&g, inside, &on, &d).is_some());
    }
}

#[cfg(test)]
mod pane_dock_tests {
    use super::*;

    #[test]
    fn outer_panes_never_land_in_top_or_bottom_strips() {
        // 顶/底是水平条位，窗格放进去只会变成死标签，必须纠正到语义正确的一侧。
        assert_eq!(clamp_pane_dock(LayoutKind::NavPane, LayoutDock::Top), LayoutDock::Left);
        assert_eq!(clamp_pane_dock(LayoutKind::NavPane, LayoutDock::Bottom), LayoutDock::Left);
        assert_eq!(clamp_pane_dock(LayoutKind::PreviewPane, LayoutDock::Top), LayoutDock::Right);
        assert_eq!(clamp_pane_dock(LayoutKind::PreviewPane, LayoutDock::Bottom), LayoutDock::Right);
        assert_eq!(clamp_pane_dock(LayoutKind::Content, LayoutDock::Top), LayoutDock::Center);
        assert_eq!(clamp_pane_dock(LayoutKind::Content, LayoutDock::Bottom), LayoutDock::Center);
    }

    #[test]
    fn left_right_center_are_untouched_and_bars_pass_through() {
        for d in [LayoutDock::Left, LayoutDock::Right, LayoutDock::Center] {
            assert_eq!(clamp_pane_dock(LayoutKind::NavPane, d), d);
            assert_eq!(clamp_pane_dock(LayoutKind::PreviewPane, d), d);
            assert_eq!(clamp_pane_dock(LayoutKind::Content, d), d);
        }
        // 条带类积木本来就该在顶/底，不被改。
        assert_eq!(clamp_pane_dock(LayoutKind::CommandBar, LayoutDock::Top), LayoutDock::Top);
        assert_eq!(clamp_pane_dock(LayoutKind::StatusBar, LayoutDock::Bottom), LayoutDock::Bottom);
    }
}
