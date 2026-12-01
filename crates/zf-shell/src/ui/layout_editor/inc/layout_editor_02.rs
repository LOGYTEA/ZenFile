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
