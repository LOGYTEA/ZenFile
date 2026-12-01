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

