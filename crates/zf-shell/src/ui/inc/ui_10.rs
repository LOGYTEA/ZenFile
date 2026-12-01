/// 空文件夹 / 无命中 / 无权限时的提示。
fn draw_empty_hint(d: &mut Draw, ui: &Ui, pane: &mut Pane, body: Rect, path: &Path) {
    let t = d.theme;
    let p = ui.painter();
    let view = &pane.tab().view;
    let searching = !view.filter.trim().is_empty() || !d.search.trim().is_empty();
    let msg = if searching {
        "没有匹配的项目"
    } else if view.total_seen == 0 {
        "这个文件夹是空的"
    } else {
        "没有可显示的条目"
    };
    let sub = if searching {
        "换个关键词，或清除搜索条件"
    } else if view.truncated {
        "条目过多，只显示了一部分"
    } else {
        "可以把文件拖到这里"
    };
    let cy = body.center().y - 10.0;
    text(p, egui::pos2(body.center().x, cy), Align2::CENTER_CENTER, msg, 13.0, t.text_sub);
    text(p, egui::pos2(body.center().x, cy + 20.0), Align2::CENTER_CENTER, sub, 11.0, t.text_faint);
    let _ = path;
}

#[derive(Clone, Copy, Debug)]
pub struct ColumnCell {
    id: ColumnId,
    x: f32,
    w: f32,
    label: &'static str,
}

fn column_label(id: ColumnId, _short: bool) -> &'static str {
    match id {
        ColumnId::Name => "名称",
        ColumnId::Modified => "修改日期",
        ColumnId::Type => "类型",
        ColumnId::Size => "大小",
        ColumnId::Extension => "扩展名",
        ColumnId::Location => "位置",
    }
}

/// 当前生效的列配置：夹住宽度、保证名称列可见。
fn effective_column_cfg(d: &Draw) -> ColumnConfig {
    d.active_columns.clamped()
}

/// 静态列布局。名称列在 `name_fixed == false` 时是弹性列，吸收剩余宽度；
/// 回收站页没有「位置」列（每一行都在回收站里）。
fn column_layout(rect: Rect, zoom: f32, cfg: ColumnConfig, recycle_page: bool) -> Vec<ColumnCell> {
    let pad_right = 6.0;
    let avail = (rect.width() - pad_right).max(60.0);
    let cols: Vec<ColumnId> = cfg.order.iter().copied()
        .filter(|id| cfg.visible[id.index()])
        .filter(|id| !(recycle_page && *id == ColumnId::Location))
        .collect();
    let mut widths: Vec<f32> = cols.iter()
        .map(|id| (cfg.widths[id.index()] * zoom).max(COLUMN_MIN_W))
        .collect();
    // 名称列吸收剩余宽度：拖窄它时 `name_fixed` 置位，剩余转给最后一列。
    if let Some(ni) = cols.iter().position(|id| *id == ColumnId::Name) {
        let others: f32 = widths.iter().enumerate()
            .filter(|(i, _)| *i != ni).map(|(_, w)| *w).sum();
        if !cfg.name_fixed {
            widths[ni] = (avail - others).max(120.0 * zoom);
        }
        // 名称列永远留够图标 + 名字的位置：用户手动拖窄过（name_fixed）时也
        // 不能窄到让文字压到图标上（截图里的「鬼探头」就是宽度被拖到很小）。
        widths[ni] = widths[ni].max(180.0 * zoom);
    } else if !widths.is_empty() {
        // 名称列被隐藏（正常不会发生）：最后一列吃掉剩余空间。
        let used: f32 = widths.iter().sum();
        let last = widths.len() - 1;
        widths[last] = (widths[last] + (avail - used)).max(80.0);
    }
    let mut out = Vec::with_capacity(cols.len());
    let mut x = rect.left();
    for (i, id) in cols.iter().enumerate() {
        let w = widths[i];
        out.push(ColumnCell { id: *id, x, w, label: column_label(*id, false) });
        x += w;
    }
    out
}

/// 带让位动画的列布局：列顺序/宽度变化时平滑滑到位。
fn animated_column_cells(ctx: &egui::Context, rect: Rect, zoom: f32,
                         cfg: ColumnConfig, recycle_page: bool, salt: u64) -> Vec<ColumnCell> {
    let target = column_layout(rect, zoom, cfg, recycle_page);
    let mut moving = false;
    let out: Vec<ColumnCell> = target.into_iter().map(|mut c| {
        let ax = anim::number(ctx, ("col-x", salt, c.id), c.x, 0.16);
        let aw = anim::number(ctx, ("col-w", salt, c.id), c.w, 0.16);
        if (ax - c.x).abs() > 0.5 || (aw - c.w).abs() > 0.5 { moving = true; }
        c.x = ax;
        c.w = aw;
        c
    }).collect();
    // anim::number 自己不排下一帧：还有列在动就手动要一帧，否则会停在半路。
    if moving { ctx.request_repaint(); }
    out
}

/// 指针 `x` 处的落点：最接近的那一列（跳过正在被拖的那一列本身）。
fn column_drop_target(cells: &[ColumnCell], x: f32, id: ColumnId) -> usize {
    if let Some(last) = cells.last() {
        if x > last.x + last.w * 0.5 { return cells.len().saturating_sub(1); }
    }
    let mut best = (0usize, f32::MAX);
    for (i, c) in cells.iter().enumerate() {
        if c.id == id { continue; }
        let dist = (c.x + c.w * 0.5 - x).abs();
        if dist < best.1 { best = (i, dist); }
    }
    best.0
}

/// 拖动预览：把 `id` 挪到 `target` 槽位，返回新 order 与「落到第几槽」。
/// 槽位是 `order` 数组里的下标，不是枚举序号——重排过一次后两者就不等了。
fn column_drag_preview(cfg: ColumnConfig, id: ColumnId, target: usize) -> ([ColumnId; 6], usize) {
    let mut order: Vec<ColumnId> = cfg.order.to_vec();
    let Some(from) = order.iter().position(|c| *c == id) else {
        return (cfg.order, 0);
    };
    let to = target.min(order.len().saturating_sub(1));
    let moved = order.remove(from);
    order.insert(to, moved);
    let mut arr = cfg.order;
    for (i, c) in order.iter().take(6).enumerate() { arr[i] = *c; }
    (arr, to)
}

fn draw_header(d: &mut Draw, ui: &Ui, rect: Rect, sort: SortKey, desc: bool,
               leaf: u64, zoom: f32, recycle_page: bool) {
    let t = d.theme;
    let p = ui.painter();
    let fs = (12.0 * zoom).clamp(10.0, 15.0);
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    let mut cfg = effective_column_cfg(d);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let zoom_now = zoom;

    // 列宽拖动：抓住列头右缘横向拖动，实时改宽度，松手提交。优先级高于
    // 列头重排与排序，命中区是每列右缘 6pt。resize 时宽度要跟手，故用
    // 静态布局（不跑让位动画），避免 number 插值造成缝隙。
    let resize_grab: f32 = 10.0;
    let submitted = d.active_columns.clamped();
    // 命中几何用当前有效配置（含弹性列的真实右缘），不能用 submitted 的
    // 名义宽度——名称列是弹性列，两者右缘差很多，按 submitted 会命不中。
    let static_before = column_layout(rect, zoom_now, cfg, recycle_page);
    if let Some(rs) = d.press.column_resize {
        if let Some(pos) = pointer {
            let delta = (pos.x - rs.origin_x) / zoom_now;
            cfg = submitted.set_width(rs.id, rs.start_w + delta);
        }
        if d.ctx.input(|i| i.pointer.primary_released()) {
            let w = cfg.widths[rs.id.index()];
            emit(d, Action::ResizeColumn { id: rs.id, width: w });
            d.press.tab_drag_consumed = true;
            d.press.column_resize = None;
        } else {
            d.press.tab_drag_consumed = true;
            d.press.column_resize = Some(rs);
        }
    } else if d.menu.is_none() && d.press.column_drag.is_none() {
        if let (Some(origin), Some(pos)) = (d.press.primary_origin, pointer) {
            if rect.contains(origin)
                && d.ctx.input(|i| i.pointer.primary_down())
                && pos.distance(origin) > 3.0 {
                if let Some(c) = static_before.iter()
                    .find(|c| (c.x + c.w - resize_grab..=c.x + c.w).contains(&origin.x)) {
                    d.press.column_resize = Some(ColumnResize {
                        id: c.id, origin_x: origin.x,
                        // 名称列是弹性列，实际宽度可能远大于 cfg 最小值；用它
                        // 的当前显示宽度作起点，拖宽/拖窄才立即跟手。
                        start_w: if c.id == ColumnId::Name {
                            c.w / zoom_now
                        } else {
                            submitted.widths[c.id.index()]
                        },
                        active: true,
                    });
                }
            }
        }
    }
    let resizing = d.press.column_resize.is_some();

    // 绘制用动画后的几何（列平滑让位）；落点判定仍用静态 base_cells，
    // 否则动画中的位置会反过来喂给落点逻辑，重新引入自反馈闪烁。
    let mut cells = if resizing {
        column_layout(rect, zoom, cfg, recycle_page)
    } else {
        if d.pane_cells.is_empty() {
            animated_column_cells(d.ctx, rect, zoom, cfg, recycle_page, d.pane_anim_salt)
        } else { d.pane_cells.clone() }
    };
    let base_cells = column_layout(rect, zoom, d.active_columns.clamped(), recycle_page);

    // 左键拖动重排：拖动期间直接改预览 order，列头和数据列每帧按它重绘；
    // 松手才把最终 order 交给 reducer。提交帧吞掉 release，避免触发排序。
    if let Some(mut drag) = d.press.column_drag {
        if let Some(pos) = pointer {
            let target = column_drop_target(&base_cells, pos.x, drag.id);
            // 固定用提交配置做预览，绝不用 drag.order 反复推导，否则震荡。
            let (order, to) = column_drag_preview(
                d.active_columns.clamped(), drag.id, target);
            drag.order = order;
            drag.to = to;
        }
        cfg.order = drag.order;
        cells = if d.pane_cells.is_empty() {
            animated_column_cells(d.ctx, rect, zoom, cfg, recycle_page, d.pane_anim_salt)
        } else { d.pane_cells.clone() };
        let released = d.ctx.input(|i| i.pointer.primary_released());
        if released {
            if drag.from != drag.to {
                emit(d, Action::ReorderColumn { from: drag.from, to: drag.to });
            }
            // 释放帧必须无条件吞掉：松手点可能仍落在某个列头上，没吞就会
            // 被当成点击排序。拖了但没过半（未换位）时最容易撞上。
            d.press.tab_drag_consumed = true;
            d.press.column_drag = None;
        } else {
            d.press.tab_drag_consumed = true;
            d.press.column_drag = Some(drag);
        }
    } else if d.menu.is_none() && d.press.column_resize.is_none()
        && d.ctx.input(|i| i.pointer.primary_down()) {
        if let Some(origin) = d.press.primary_origin {
            if rect.contains(origin) {
                if let Some(c) = base_cells.iter().find(|c| origin.x >= c.x && origin.x < c.x + c.w) {
                    if pointer.map(|q| q.distance(origin) > 6.0).unwrap_or(false) {
                    // from/to 必须是 order 数组里的槽位。枚举序号只在默认
                    // 顺序下恰好相等；重排过一次后用 enum.index() 会移错列。
                    let from_slot = cfg.order.iter().position(|id| *id == c.id)
                        .unwrap_or(c.id.index());
                    d.press.column_drag = Some(ColumnDrag {
                        from: from_slot, to: from_slot, id: c.id,
                        origin, active: true, order: cfg.order,
                        grab_dx: origin.x - c.x,
                    });
                    // 新的拖动从原槽位起步，不要继承上次拖动残留的跟随值。
                    anim::snap(d.ctx, ("col-drag-x", c.id), c.x);
                    }
                }
            }
        }
    }
    if d.press.column_drag.is_none() && d.menu.is_none() {
        let mp = pointer.unwrap_or(rect.center());
        if secondary_released(d, rect) { open_menu(d, MenuId::ColumnHeader, mp); }
    }

    // 拖动/调宽中不做列头命中注册与 hover 动画：列正在实时让位，追逐 hover
    // 会让背景/文字看起来在闪。空槽边框和插入缝不要。
    let dragging = d.press.column_drag.is_some() || resizing;
    let drag_id = d.press.column_drag.map(|x| x.id);
    // 被拖的那一格**本身**跟着指针走，不再另画一份浮块。位置用 follow 平滑，
    // 拖动开始时由 snap 对齐到原槽位，避免沿用上一次拖动的旧坐标滑进来。
    let drag_follow = d.press.column_drag.and_then(|drag| {
        let cur = base_cells.iter().find(|c| c.id == drag.id)?;
        let target = pointer.map(|q| q.x - drag.grab_dx)?;
        Some((anim::follow(d.ctx, ("col-drag-x", drag.id), target, 0.05), *cur))
    });
    let mut want_resize_cursor = resizing;
    for cell in cells {
        if !dragging {
            if let Some(pos) = pointer {
                if (cell.x + cell.w - resize_grab..=cell.x + cell.w).contains(&pos.x)
                    && rect.contains(pos) {
                    want_resize_cursor = true;
                }
            }
        }
        let r = Rect::from_min_size(
            egui::pos2(cell.x, rect.top()), egui::vec2(cell.w - 6.0, rect.height()));
        let hovered = if dragging {
            false
        } else {
            let resp = ui.interact(r, ui.id().with(("head", cell.id)), Sense::click());
            let h = resp.hovered();
            if released_r(d, &resp) {
                if let Some(key) = cell.id.sort_key() {
                    if sort == key { emit(d, Action::ToggleSortDir); }
                    else { emit(d, Action::SetSort(key)); }
                }
            }
            h
        };
        let hh = anim::fade(d.ctx, ("head-hover", cell.id), hovered, anim::HOVER);
        // 正在被拖的那一格稍后画在指针位置，这里跳过，否则表头里会出现两份。
        if drag_follow.is_some() && drag_id == Some(cell.id) { continue; }
        paint_head_cell(d, p, r, &cell, fs, hh, false, sort, desc);
    }
    if let Some((fx, cell)) = drag_follow {
        let w = (cell.w - 6.0).max(24.0);
        let x = fx.clamp(rect.left(), (rect.right() - w).max(rect.left()));
        // 上抬 1pt + 一层淡投影：读起来是「把这一格从表头里拎起来」，而不是
        // 凭空多出一个复制品。宽度和文字位置与原槽位完全一致。
        let r = Rect::from_min_size(egui::pos2(x, rect.top() - 1.0),
                                    egui::vec2(w, rect.height() + 2.0));
        p.rect_filled(r.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(4),
                      Color32::from_black_alpha(55));
        p.rect_filled(r, CornerRadius::same(4), anim::dim(t.accent, 0.30));
        paint_head_cell(d, p, r, &cell, fs, 0.0, true, sort, desc);
    }
    if want_resize_cursor {
        d.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let _ = leaf;
}

/// 一列里显示什么值。名称列由 `paint_row` 自己画（带图标与扩展名分色），
/// 这里只处理数据列。
fn column_value(e: &Entry, id: ColumnId, recycle_page: bool) -> String {
    match id {
        ColumnId::Name => e.name.clone(),
        ColumnId::Modified => crate::loader::format_time(e.modified),
        ColumnId::Type => crate::format_icons::type_name(
                e.path.extension().and_then(|x| x.to_str()).unwrap_or(""))
            .map(|s| s.to_string())
            .unwrap_or_else(|| if e.is_dir { "文件夹".to_string() }
                            else { e.kind.label().to_string() }),
        ColumnId::Size => if e.is_dir { String::new() }
                          else { crate::loader::format_size(e.size) },
        ColumnId::Extension => e.path.extension()
            .map(|x| x.to_string_lossy().to_ascii_uppercase()).unwrap_or_default(),
        ColumnId::Location => if recycle_page { String::new() }
            else { e.path.parent().map(|p| p.display().to_string()).unwrap_or_default() },
    }
}

/// 画一格列头：hover/拖动底色、标题、排序箭头。拖动中的格子会被挪到指针
/// 位置再画一次，所以抽出来，避免两处几何各写一遍而错位。
fn paint_head_cell(d: &mut Draw, p: &Painter, r: Rect, cell: &ColumnCell,
                   fs: f32, hh: f32, dragged: bool, sort: SortKey, desc: bool) {
    let t = d.theme;
    if hh > 0.001 { p.rect_filled(r, CornerRadius::same(3), anim::dim(t.row_hover, hh)); }
    // 表头文字一律左对齐（数据行仍然右对齐，两者互不影响）：一列右对齐、
    // 其余左对齐会让表头看起来参差不齐。
    let tx = r.left() + 6.0;
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER,
         cell.label, fs, if dragged { t.accent } else { t.text_sub });
    if let Some(key) = cell.id.sort_key() {
        let active = anim::fade(d.ctx, ("head-sort", cell.id), sort == key, anim::NORMAL);
        if active > 0.001 {
            let ar = Rect::from_min_size(
                egui::pos2(r.right() - 16.0, r.center().y - 5.0),
                egui::vec2(10.0, 10.0));
            let col = anim::dim(t.accent, active);
            mono_icon(d, p, MonoIcon::ChevronDown, ar, anim::dim(col, if desc { active } else { 0.0 }));
            mono_icon(d, p, MonoIcon::ChevronUp, ar, anim::dim(col, if desc { 0.0 } else { active }));
        }
    }
}

/// Draws a real thumbnail when available, otherwise the normal Fluent colour
/// icon. Misses (empty folder, corrupt image, missing asset) stay invisible to
/// the user: they simply get the familiar default icon.
/// 这个文件我们自己在软件内打开（阅读器），而不是交给系统关联程序。
pub fn opens_in_app(path: &Path) -> bool {
    use zenfile_core::model::{classify, FileKind};
    matches!(classify(path, false), FileKind::Text | FileKind::Code)
}

fn paint_entry_icon(d: &mut Draw, p: &Painter, e: &Entry, rect: Rect) {
    let px = thumb_px(rect.width());
    paint_entry_icon_sized(d, p, e, rect, px);
}

/// Quantise the 2x supersampling request. A selection lift scales the icon
/// rect by up to 9%, so a raw `width * 2` changed EVERY animation frame;
/// ThumbCache then dropped and re-rendered the texture each frame, which is
/// the repeated flicker on selected rows.
fn thumb_px(width: f32) -> u32 {
    let raw = (width * 2.0).max(16.0);
    ((raw / 8.0).round() * 8.0).clamp(16.0, 256.0) as u32
}

fn paint_entry_icon_sized(d: &mut Draw, p: &Painter, e: &Entry, rect: Rect, px: u32) {
    paint_entry_icon_sized_alpha(d, p, e, rect, px, 1.0);
}

fn paint_entry_icon_sized_alpha(
    d: &mut Draw, p: &Painter, e: &Entry, rect: Rect, px: u32, alpha: f32,
) {
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * alpha) as u8);
    if crate::cloud::path::cloud_namespace_candidate(&e.path) {
        paint_icon_alpha(d, p, ColorIcon::for_entry(&e.path, e.is_dir, e.kind), rect, alpha);
        return;
    }
    // `.url` 不走缩略图队列：那条路对它会退化成一张全透明位图（Shell 直接
    // 给空图），缓存收下后就再也不会回落。这里直接按「登记的 IconFile →
    // 该文件自己的系统图标」要图，和属性窗口同一条路径。
    let is_url = e.path.extension().and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("url"));
    let tex = if is_url { None } else { d.thumbs.get(d.ctx, e, px) };
    let ready = tex.is_some();
    if let Some(tex) = tex {
        p.image(tex.id(), rect,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
    } else {
        if let Some(t) = url_icon_texture(d.ctx, &e.path, px) {
            p.image(t.id(), rect,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
        } else {
            paint_icon_alpha(d, p, ColorIcon::for_entry(&e.path, e.is_dir, e.kind), rect, alpha);
        }
    }
    // No per-thumbnail fade. `since_change` restarted the reveal every time
    // `ready` flipped (a cache miss, a re-render at a new size, a desktop.ini
    // change), so the icon blinked repeatedly while the animation was running.
    // The texture simply appears when it is ready; only the row entrance is
    // animated.
    let _ = ready;
}

/// `.url` 登记图标（`IconFile=`）的纹理，按 源文件 + 尺寸 缓存。
///
/// 没有 `IconFile=` 时直接问 Shell 要这个 `.url` 自己的图标——属性和列表
/// 走同一条系统接口，属性窗口能看到图标，列表就必须也能看到。返回的位图
/// 常带一圈透明留白，这里先裁到可见像素再上屏，否则缩到 20px 等于没画。
fn url_icon_texture(ctx: &egui::Context, path: &Path, px: u32) -> Option<egui::TextureHandle> {
    if !path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("url")) { return None; }
    let (src, is_ico) = match crate::shortcut::url_icon(path) {
        Some(p) => {
            let ico = p.extension().and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ico"));
            (p, ico)
        }
        None => (path.to_path_buf(), false),
    };
    let key = src.to_string_lossy().to_lowercase();
    let id = egui::Id::new(("zf-url-icon-v2", key.as_str(), px));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    // `.ico` 走系统缩略图解码器（能读出里面真正的那张图），并且必须用
    // **保留 alpha** 的那个入口：海报帧那条会把透明强制成不透明，透明留白
    // 就会画成一圈黑底。其余来源仍走图标接口。
    let raw = if is_ico {
        crate::loader::alpha_thumb(&src, px).or_else(|| crate::loader::file_icon(&src, px))
    } else {
        crate::loader::file_icon(&src, px)
    };
    let tex = raw.and_then(|(rgba, w, h)| {
        if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        let (rgba, w, h) = match crop_to_alpha(rgba, w, h) {
            Some(v) => v,
            None => return None,
        };
        if w == 0 || h == 0 { return None; }
        // 全透明就不算拿到了图标，交给上层的通用图标。
        if !rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 8) { return None; }
        // 图标常是宽幅（Steam 的封面就是 96×74），直接塞进方格会被拉长，
        // 先补成透明正方形，剩下的交给 egui 等比缩放。
        let (rgba, w, h) = pad_to_square(rgba, w, h);
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize], &rgba);
        Some(ctx.load_texture(format!("zf-url-icon:{}", src.display()), img,
                              egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 把任意宽高比补成正方形（居中、透明填充），避免被拉伸变形。
fn pad_to_square(rgba: Vec<u8>, w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    if w == h { return (rgba, w, h); }
    let side = w.max(h);
    let ox = (side - w) / 2;
    let oy = (side - h) / 2;
    let mut out = vec![0u8; (side * side * 4) as usize];
    for y in 0..h {
        let src = (y * w * 4) as usize;
        let dst = (((y + oy) * side + ox) * 4) as usize;
        out[dst..dst + (w * 4) as usize]
            .copy_from_slice(&rgba[src..src + (w * 4) as usize]);
    }
    (out, side, side)
}

/// 裁到 alpha > 8 的外接矩形（留 1px 余量）。Shell 给的图标常被塞在一张大
/// 透明画布中央，不裁的话缩到 20px 后只剩一个点。
fn crop_to_alpha(rgba: Vec<u8>, w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    for y in 0..h {
        for x in 0..w {
            if rgba[((y * w + x) * 4 + 3) as usize] > 8 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x1 < x0 || y1 < y0 { return None; }
    let x0 = x0.saturating_sub(1);
    let y0 = y0.saturating_sub(1);
    let x1 = (x1 + 1).min(w - 1);
    let y1 = (y1 + 1).min(h - 1);
    let nw = x1 - x0 + 1;
    let nh = y1 - y0 + 1;
    if nw == w && nh == h { return Some((rgba, w, h)); }
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in y0..=y1 {
        let start = ((y * w + x0) * 4) as usize;
        out.extend_from_slice(&rgba[start..start + (nw * 4) as usize]);
    }
    Some((out, nw, nh))
}

fn hidden_text_color(t: Theme, emphasized: bool) -> Color32 {
    anim::mix(t.text, t.text_faint, if emphasized { 0.15 } else { 0.45 })
}

fn hidden_icon_alpha(emphasized: bool) -> f32 {
    if emphasized { 0.82 } else { 0.55 }
}

fn system_marker_color(dark: bool) -> Color32 {
    if dark { Color32::from_rgb(0xFF, 0xC8, 0x57) }
    else { Color32::from_rgb(0x9A, 0x67, 0x00) }
}

fn ntfs_marker_color(marker: zenfile_core::model::NtfsMarker, dark: bool) -> Color32 {
    use zenfile_core::model::NtfsMarker;
    match marker {
        NtfsMarker::Compressed => if dark { Color32::from_rgb(0x56, 0xCC, 0xF2) }
                                      else { Color32::from_rgb(0x00, 0x7A, 0x8A) },
        NtfsMarker::Encrypted => if dark { Color32::from_rgb(0xC5, 0xA3, 0xFF) }
                                      else { Color32::from_rgb(0x6B, 0x3F, 0xA0) },
        NtfsMarker::Sparse => if dark { Color32::from_rgb(0xFF, 0x8F, 0xBF) }
                                   else { Color32::from_rgb(0xA2, 0x3A, 0x72) },
        NtfsMarker::Reparse => if dark { Color32::from_rgb(0x7B, 0xDB, 0x9A) }
                                   else { Color32::from_rgb(0x23, 0x7A, 0x45) },
    }
}

/// 类型列徽标的文字色：深色主题把分类色提亮到能读，浅色主题压暗，
/// 避免「白底白字」。两侧都保留分类色相，一列扫下来仍能分堆。
fn badge_text_color(col: Color32, dark: bool) -> Color32 {
    if dark { anim::mix(col, Color32::WHITE, 0.68) }
    else { anim::mix(col, Color32::BLACK, 0.45) }
}

/// 徽标底色：深色主题留极淡的分类色，浅色主题同样只留一层浅色底。
fn badge_plate_color(col: Color32, dark: bool) -> Color32 {
    let a = if dark { 26 } else { 34 };
    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a)
}

/// 选中时的图标变换：放大 9% + 上浮 3.5pt。`lift` 是 0..1 的选中动画量。
/// 文件列表与「此电脑」磁贴共用同一套参数，选中反馈才对得上。
fn raised_rect(ir: Rect, lift: f32) -> Rect {
    anim::scale(ir, 1.0 + lift * 0.09).translate(egui::vec2(0.0, -3.5 * lift))
}

/// Selected / marquee-selected icons lift slightly and grow ~9%, with a soft
/// drop shadow. `lift` is the animated 0..1 selection amount.
fn paint_raised_icon_alpha(
    d: &mut Draw, p: &Painter, e: &Entry, ir: Rect, lift: f32, alpha: f32,
) {
    // Selection is expressed only by the lift + tinted row background; the
    // old black rounded "shadow" plate read as a solid dark square behind the
    // transparent margins of the icon.
    let r = raised_rect(ir, lift);
    // Ask the cache for the STABLE size, then let the GPU scale it into the
    // animated rect. Requesting a new px each frame caused the flashing.
    let px = thumb_px(ir.width());
    paint_entry_icon_sized_alpha(d, p, e, r, px, alpha);
}

const SPECIAL_FADE: f32 = 0.12;

fn paint_special_markers(d: &mut Draw, p: &Painter, e: &Entry, ir: Rect, lift: f32) {
    let flags = zenfile_core::model::special_file_flags(&e.name, e.attributes);
    let system_amount = anim::fade(
        d.ctx, ("special-system", &e.path), d.cfg.visual_system && flags.system, SPECIAL_FADE,
    );
    let ntfs_amount = anim::fade(
        d.ctx, ("special-ntfs", &e.path), d.cfg.visual_ntfs && flags.ntfs.iter().any(Option::is_some), SPECIAL_FADE,
    );
    let r = raised_rect(ir, lift);
    if system_amount > 0.001 {
        let size = (r.width() * 0.42).clamp(8.0, 14.0);
        let badge = Rect::from_min_size(
            egui::pos2(r.right() - size * 0.70, r.top() - size * 0.08),
            egui::vec2(size, size),
        );
        mono_icon(d, p, MonoIcon::Shield, badge,
                  anim::dim(system_marker_color(d.theme.dark), 1.0 - system_amount));
    }
    let count = flags.ntfs.iter().flatten().count();
    if ntfs_amount > 0.001 && count > 0 {
        let gap = 1.0;
        let width = (r.width() * 0.52).clamp(10.0, 32.0);
        let segment = ((width - gap * (count.saturating_sub(1)) as f32) / count as f32).max(1.0);
        let mut x = r.center().x - width / 2.0;
        let y = r.bottom() - 2.0;
        for marker in flags.ntfs.iter().flatten() {
            let color = ntfs_marker_color(*marker, d.theme.dark);
            p.rect_filled(
                Rect::from_min_size(egui::pos2(x, y), egui::vec2(segment, 2.0)),
                CornerRadius::same(1),
                anim::dim(color, 1.0 - ntfs_amount),
            );
            x += segment + gap;
        }
    }
}

// ---------------------------------------------------------------------------
// 「大小」列的占用条：索引驱动的霓虹条 / 扫光（未索引时的缓冲动画）
// ---------------------------------------------------------------------------

/// 占用条的高度（视觉比例与行高都不动，只在这里微调）。
const SIZE_BAR_H: f32 = 3.0;
/// 扫光来回一次的周期（秒）。太快像故障灯，太慢看不出在动。
const SHIMMER_PERIOD: f64 = 1.4;
/// 扫光高光带占轨道宽度的比例。
const SHIMMER_BAND: f32 = 0.30;
/// 扫光 ↔ 霓虹的过渡时长（秒）。绝不能硬切。
const BAR_XFADE: f32 = 0.22;

/// 一行「大小」列的占用条画法。
#[derive(Clone, Copy, Debug, PartialEq)]
enum SizeBar {
    /// 索引未启用 / 无快照：保持原来的纯蓝色条（只有文件有）。
    Plain(f32),
    /// 已完整索引：实心霓虹条，宽度 = 占比。
    Solid(f32),
    /// 索引中：整条轨道扫光，没有实心填充。
    Busy,
    /// 未收录的**目录**：只剩极淡的轨道，不画填充（文件不会走到这里 —— 见
    /// `size_bar_model`，它用宿主自己的 `e.size` 补一条普通蓝条）。
    Track,
    /// 这一行根本不画条（未索引的文件夹等）。
    Hidden,
}

/// 一个条目占当前目录总字节数的比例（0..1）。
fn share_of(size: u64, total: u64) -> f32 {
    if total == 0 { return 0.0; }
    (size as f64 / total as f64).clamp(0.0, 1.0) as f32
}

/// 列表绘制期能用的索引子项表：`None` = 这一帧整体退回旧的纯文件大小条画法。
///
/// 三条规则，缺一条就出 bug：
/// - 索引未启用 → `None`；
/// - **空表 + 扫描中（`missing_state == 1`）→ 仍然交出空表**，每行按「索引中」
///   画扫光。首次建库时快照里一条子项都没有，而这恰恰是最该出现缓冲动画的
///   场景；拿 `is_empty()` 一刀切会让它变成全无动画的旧画法。
/// - 空表 + 不在扫描 → `None`：这一帧确实没有任何数据，别凭空画条。
///
/// 表里「有没有这个名字」由查表决定，「快照里有没有这条目录」由
/// `missing_state` 决定，两件事必须分开判断。抽成纯函数是为了让单测能直接
/// 覆盖这三条，不必构造整个 `Draw`（几十个借用的巨型结构）。
fn index_children_view<'a>(
    index_enabled: bool,
    children: &'a HashMap<String, IndexChild>,
    missing_state: u8,
) -> Option<&'a HashMap<String, IndexChild>> {
    if !index_enabled { return None; }
    if children.is_empty() && missing_state != 1 { return None; }
    Some(children)
}

/// 列表绘制期某个**栏位**可用的索引快照。
///
/// `children == None` = 这一帧这一栏整体退回旧的纯文件大小条画法。
struct PaneIndex<'a> {
    children: Option<&'a HashMap<String, IndexChild>>,
    /// 表里没有这个名字时的状态：1 = 索引中（扫光），2 = 未收录。
    missing_state: u8,
}

/// 按标签 id 从 `Draw::index_by_tab` 取这一栏自己的表。
///
/// 分屏时两栏的 `tab.id` 不同，所以这里必须按**栏位自己的** id 查：拿活动标签
/// 的表去画另一栏，就会把对面目录的名字当成本目录的索引（错位的霓虹条 / 把有
/// 索引的文件画成未收录）。抽成纯函数是为了让单测能直接喂「两个标签两张表」，
/// 不必构造整个 `Draw`。
fn pane_index_of<'a>(
    by_tab: &'a HashMap<u64, crate::app::IndexPaneStats>,
    index_enabled: bool,
    tab_id: u64,
) -> PaneIndex<'a> {
    let Some(stats) = by_tab.get(&tab_id) else {
        // 这张表里没有这个标签（虚拟页 / 枚举还没结束 / 索引未启用）。
        return PaneIndex { children: None, missing_state: 2 };
    };
    PaneIndex {
        children: index_children_view(index_enabled, &stats.children, stats.missing_state),
        missing_state: stats.missing_state,
    }
}

/// `pane_index_of` 的 `Draw` 适配器。
fn list_pane_index<'a>(d: &Draw<'a>, tab_id: u64) -> PaneIndex<'a> {
    pane_index_of(d.index_by_tab, d.index_enabled, tab_id)
}

/// 大小列的分母：所有文件字节 + **已完整索引**目录的子树字节，这样文件夹条
/// 和文件条才可比。
///
/// 目录只算 `state == 0`：扫光中的目录大小还没定，算进分母会让所有条一起跳。
/// `children = None`（索引未启用 / 空表且不在扫描 / ABI 缺符号）时保持旧算法
/// —— 只算文件，避免行为回退。空表 + 扫描中（`Some` 但空）同样只算文件，
/// 因为那时一条子项统计都还没有。
fn folder_total_of(entries: &[Entry], children: Option<&HashMap<String, IndexChild>>) -> u64 {
    let mut total = 0u64;
    for e in entries {
        if !e.is_dir {
            total = total.saturating_add(e.size);
            continue;
        }
        let Some(children) = children else { continue };
        let Some(c) = children.get(&e.name) else { continue };
        if c.state == 0 { total = total.saturating_add(c.size); }
    }
    total
}

/// 解出一行的条模型。`missing_state` 由 App 按插件 state 推导（扫描中 = 1）。
///
/// 状态 0 = 已完整索引，1 = 索引中，2 = 未收录（表里没有这个名字时也用
/// `missing_state`）。分母为 0 时不画填充 —— 唯一例外是「索引中」，它画的是
/// 扫光而不是填充，扫光正是要表达「大小还不知道」。
fn size_bar_model(
    e: &Entry,
    total: u64,
    children: Option<&HashMap<String, IndexChild>>,
    missing_state: u8,
) -> SizeBar {
    let Some(children) = children else {
        // 旧画法：只有文件画条，文件夹不画。
        if total == 0 { return SizeBar::Hidden; }
        return if e.is_dir { SizeBar::Hidden } else { SizeBar::Plain(share_of(e.size, total)) };
    };
    let child = children.get(&e.name);
    let state = child.map(|c| c.state).unwrap_or(missing_state);
    if state == 1 {
        // 索引中：大小还没定，扫光就是在说「正在量」。分母为 0 也照画，
        // 否则「空索引 + 扫描中」（首次建库）整页一条动画都没有。
        return SizeBar::Busy;
    }
    if total == 0 { return SizeBar::Hidden; }
    match state {
        0 => {
            // 文件的字节数用真实 size（和大小列显示一致），目录用索引里的子树和。
            let size = if e.is_dir { child.map(|c| c.size).unwrap_or(0) } else { e.size };
            SizeBar::Solid(share_of(size, total))
        }
        // 未收录。**文件不能退化成空轨道**：目录已经进了索引、但这个文件因为
        // 刚新建 / 刚改名 / 被 exclude 挡住而 k=2 时，旧实现（索引未启用）画的
        // 是比例条，这里用宿主自己手里的 `e.size` 补回同一条普通蓝条。
        // 目录没有可信的子树字节和，只剩极淡的轨道。
        _ => if e.is_dir { SizeBar::Track } else { SizeBar::Plain(share_of(e.size, total)) },
    }
}

/// 霓虹色：主题强调色（蓝）向紫（约 rgb(150,110,255)）混合，选中更亮更实。
fn index_bar_color(t: &Theme, selected: bool, alpha: f32) -> Color32 {
    const NEON_PURPLE: Color32 = Color32::from_rgb(150, 110, 255);
    let base = anim::mix(t.accent, NEON_PURPLE, 0.55);
    let c = if selected { anim::mix(base, Color32::WHITE, 0.18) } else { base };
    anim::dim(c, if selected { alpha } else { alpha * 0.92 })
}

/// 霓虹实心条：先打一层 2px 外发光，再画主体，最后压一条更亮的顶部高光。
/// 只把颜色调一调画不出霓虹感，必须「光晕 + 高光」两层。
fn paint_neon_bar(p: &Painter, bar: Rect, w: f32, t: &Theme, selected: bool, alpha: f32) {
    if alpha <= 0.002 { return; }
    let w = w.min(bar.width());
    if w <= 0.0 { return; }
    let body = Rect::from_min_size(bar.min, egui::vec2(w, bar.height()));
    // 外发光：向外扩 1.8px、低 alpha，叠在轨道上读作柔光而不是硬边色块。
    p.rect_filled(body.expand(1.8), CornerRadius::same(3),
                  index_bar_color(t, selected, alpha * 0.15));
    p.rect_filled(body, CornerRadius::same(1), index_bar_color(t, selected, alpha));
    // 顶部 1px 高光：让条看起来是一根「发光的管」。
    let hi = Rect::from_min_max(body.min, egui::pos2(body.max.x, body.min.y + 1.0));
    p.rect_filled(hi, CornerRadius::same(1),
                  anim::dim(anim::mix(index_bar_color(t, selected, 1.0), Color32::WHITE, 0.5),
                            alpha * 0.85));
}

/// 扫光的相位：0..1 来回（三角波），周期 `SHIMMER_PERIOD` 秒。
/// 来回比「一路往前再跳回起点」顺 —— 折返处不会闪一下。
fn shimmer_pos(time: f64) -> f32 {
    let p = (time / SHIMMER_PERIOD).rem_euclid(2.0);
    let t = if p > 1.0 { 2.0 - p } else { p };
    t as f32
}

/// 扫光：轨道上一条高光带来回移动，两侧用更淡的邻带做柔边。
/// 只有真的画了扫光的帧才请求下一帧（16ms），静止时窗口照常休眠。
fn paint_shimmer_bar(
    ctx: &Context, p: &Painter, bar: Rect, t: &Theme, selected: bool, alpha: f32, time: f64,
) {
    if alpha <= 0.002 { return; }
    ctx.request_repaint_after(Duration::from_millis(16));
    let w = bar.width();
    let band = (w * SHIMMER_BAND).clamp(8.0, w.max(8.0));
    let travel = (w - band).max(0.0);
    let x = bar.min.x + travel * shimmer_pos(time);
    let core = Rect::from_min_size(egui::pos2(x, bar.min.y), egui::vec2(band, bar.height()));
    p.rect_filled(core.expand2(egui::vec2(3.0, 0.0)), CornerRadius::same(2),
                  index_bar_color(t, selected, alpha * 0.10));
    p.rect_filled(core, CornerRadius::same(1), index_bar_color(t, selected, alpha * 0.34));
    // 高光带里再压一条更亮的芯，扫过去时才有「反光」的质感。
    let hot = Rect::from_min_size(
        egui::pos2(x + band * 0.30, bar.min.y),
        egui::vec2(band * 0.40, bar.height()));
    p.rect_filled(hot, CornerRadius::same(1),
                  anim::dim(anim::mix(index_bar_color(t, selected, 1.0), Color32::WHITE, 0.45),
                            alpha * 0.75));
}

fn paint_row(
    d: &mut Draw, ui: &Ui, rect: Rect, e: &Entry, selected: bool, focused: bool,
    mode: ViewMode, resp: &Response, zoom: f32, born: f32, restore_animation: u64, hide_name: bool,
    recycle_page: bool, folder_total: u64, idx: &PaneIndex<'_>,
) {
    let t = d.theme;
    let p = ui.painter();
    let fs = (12.5 * zoom).clamp(10.5, 16.0);
    let fs_sub = (12.0 * zoom).clamp(10.0, 15.0);
    let fade_in = |p: &Painter| {
        if born < 1.0 { p.rect_filled(rect, CornerRadius::ZERO, anim::dim(t.list_bg, 1.0 - born)); }
    };
    let sel = anim::fade(d.ctx, ("row-sel", &e.path, restore_animation), selected, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("row-hover", &e.path, restore_animation), resp.hovered() && !selected, anim::HOVER);
    if sel > 0.001 || hov > 0.001 {
        p.rect_filled(rect, CornerRadius::same(3),
                      anim::mix(anim::dim(t.row_hover, hov),
                                if focused { t.row_selected } else { t.row_selected_unfocused }, sel));
    }
    let special = zenfile_core::model::special_file_flags(&e.name, e.attributes);
    // 大小列占用条要用的索引子项表 —— 用**本栏**（`draw_dir_body` 按本栏
    // `tab.id` 取好的）那张，不在每个行里重新查（索引未启用 / 无快照时是 None）。
    let idx_children = idx.children;
    let hidden_amount = anim::fade(
        d.ctx, ("special-hidden", &e.path), d.cfg.visual_hidden && special.hidden, SPECIAL_FADE,
    );
    let emphasized = sel.max(hov) > 0.5;
    let icon_alpha = 1.0 - hidden_amount * (1.0 - hidden_icon_alpha(emphasized));
    let name_col = anim::mix(t.text, hidden_text_color(t, emphasized), hidden_amount);
    // No blue outline on selected rows: the lift + tinted background is enough.
    // 网格类（超大/大/中/小图标 + 平铺）：图标按模式边长画，名称统一带扩展名淡化。
    if mode.is_grid() {
        let icon_s = (mode.icon_px() * zoom).max(16.0);
        let ir = if mode == ViewMode::Tiles {
            // 平铺：图标靠左上，文字在右侧（见 name_geometry）。
            Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.center().y - icon_s / 2.0),
                egui::vec2(icon_s, icon_s),
            )
        } else {
            Rect::from_min_size(
                egui::pos2(rect.center().x - icon_s / 2.0,
                           rect.top() + (mode.icon_px() * 0.10 + 10.0) * zoom),
                egui::vec2(icon_s, icon_s),
            )
        };
        paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
        paint_special_markers(d, p, e, ir, sel);
        if !hide_name {
            let (nr, center) = name_geometry(mode, rect, zoom, 0.0, rect.left());
            let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
            if center {
                // 居中标签走 paint_name 的两行逻辑，扩展名单独淡化。
                paint_name_ext_centered(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            } else {
                paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            }
        }
        // 平铺：名字下第二行放类型（资源管理器同款）。
        if mode == ViewMode::Tiles && !hide_name {
            let (nr, _) = name_geometry(mode, rect, zoom, 0.0, rect.left());
            let sub_y = nr.top() + fs * 1.6;
            if sub_y + fs < nr.bottom() {
                text(p, egui::pos2(nr.left(), sub_y), Align2::LEFT_CENTER,
                     &fit(p, e.kind.label(), fs_sub - 1.5, nr.width()), fs_sub - 1.5,
                     t.text_faint);
            }
        }
        fade_in(p);
        return;
    }
    if mode == ViewMode::List || mode == ViewMode::Content {
        let s = (mode.row_icon() * zoom).clamp(14.0, 34.0);
        let ir = Rect::from_min_size(
            egui::pos2(rect.left() + 8.0, rect.center().y - s / 2.0), egui::vec2(s, s));
        paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
        paint_special_markers(d, p, e, ir, sel);
        if !hide_name {
            // 内容视图有列头，名称列宽度必须取自真实列几何（与详细信息一致）。
            let (name_x, name_w) = if mode.has_header() {
                d.pane_cells.iter().find(|c| c.id == ColumnId::Name)
                    .map(|c| (c.x, c.w))
                    .unwrap_or((rect.left(), rect.width() - 20.0))
            } else { (rect.left(), 0.0) };
            let (nr, _center) = name_geometry(mode, rect, zoom, name_w, name_x);
            let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
            paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            if mode == ViewMode::Content {
                // 内容视图：名字下第二行是类型与大小。
                let sub = format!("{}   {}", e.kind.label(),
                                  if e.is_dir { String::new() } else { crate::loader::format_size(e.size) });
                text(p, egui::pos2(nr.left(), nr.bottom() + 3.0), Align2::LEFT_CENTER,
                     &fit(p, &sub, fs_sub - 1.5, nr.width()), fs_sub - 1.5, t.text_sub);
            }
        }
        row_actions(d, ui, rect, rect.right() - 6.0, e, resp);
        fade_in(p);
        return;
    }

    let cells = if d.pane_cells.is_empty() {
        animated_column_cells(d.ctx, rect, zoom, effective_column_cfg(d), recycle_page, d.pane_anim_salt)
    } else { d.pane_cells.clone() };
    // 名称列被拖动重排后不一定在第一列：图标、文件名都必须落在它自己的
    // 单元格里，否则表头变了、数据行的名字还钉在最左边（截图里的错位）。
    let name_cell = cells.iter().find(|c| c.id == ColumnId::Name);
    // `name_x` 是单元格左缘，图标自己再内缩 ROW_ICON_INSET；回退值不能
    // 预先加上这个内缩，否则名称列缺席时整组会右移 10pt。
    let name_x = name_cell.map(|c| c.x).unwrap_or(rect.left());
    let name_w = name_cell.map(|c| c.w).unwrap_or(rect.width() - 20.0);
    let icon_s = (18.0 * zoom).clamp(14.0, 30.0);
    let ir = Rect::from_min_size(
        egui::pos2(name_x + ROW_ICON_INSET, rect.center().y - icon_s / 2.0),
        egui::vec2(icon_s, icon_s),
    );
    paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
    paint_special_markers(d, p, e, ir, sel);
    if !hide_name {
        let (nr, _center) = name_geometry(mode, rect, zoom, name_w, name_x);
        let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
        paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
    }
    let sub = if selected { t.text } else { t.text_sub };
    // 回收站里同名项很常见（同一个文件夹被删过很多次），「类型」一列全是
    // 「文件夹」毫无区分度，改成删除前的原位置；完整路径放悬停提示里。
    let original = if recycle_page { crate::recycle::original_for(&e.path) }
                   else { None };
    if resp.hovered() {
        if let Some(o) = &original {
            let _ = resp.clone().on_hover_text(format!("原位置：{o}"));
        }
    }
    for cell in cells.iter().filter(|c| c.id != ColumnId::Name) {
        let right = cell.id == ColumnId::Size;
        let tx = if right { cell.x + cell.w - 4.0 } else { cell.x + 6.0 };
        // 「类型」列前面挂一个带颜色的小方块（里面是扩展名），让类型一眼分堆。
        if cell.id == ColumnId::Type && !recycle_page && !e.is_dir {
            let ext = e.path.extension().and_then(|x| x.to_str()).unwrap_or("");
            let badge: String = ext.to_ascii_uppercase();
            if !badge.is_empty() && badge.chars().count() <= 4 {
                let col = crate::format_icons::badge_color(ext);
                // 淡一点的「标签」：只留一层很薄的底色，不描边。
                // 文字色必须跟着主题走：深色主题下分类色提亮才看得清，
                // 浅色主题下提亮等于白底白字，要压暗。
                let fg = badge_text_color(col, t.dark);
                let bg = badge_plate_color(col, t.dark);
                let fs_b = fs_sub;
                let bw = width(p, &badge, fs_b) + 8.0;
                let bh = (fs_b + 2.0).min(rect.height() - 4.0);
                let br = Rect::from_min_size(
                    egui::pos2(cell.x + 6.0, rect.center().y - bh * 0.5),
                    egui::vec2(bw, bh));
                p.rect_filled(br, CornerRadius::same(3), bg);
                text(p, br.center(), Align2::CENTER_CENTER, &badge, fs_b, fg);
                let rest_x = br.right() + 7.0;
                let rest_w = (cell.x + cell.w - 4.0 - rest_x).max(8.0);
                let rest = fit(p, &column_value(e, cell.id, recycle_page), fs_sub, rest_w);
                text(p, egui::pos2(rest_x, rect.center().y), Align2::LEFT_CENTER,
                     &rest, fs_sub, sub);
                continue;
            }
        }
        // 大小格：文字下面挂一条比例条，表示这个条目占当前文件夹的多少。
        // 索引开启后：已索引的文件 / 文件夹是蓝紫色霓虹实心条，索引中的行用
        // 扫光代替填充，未收录的目录只剩极淡的轨道；索引未启用时保持原样。
        // 分母为 0 时由 `size_bar_model` 自己决定（只有「索引中」的扫光照画）。
        if cell.id == ColumnId::Size && !recycle_page {
            let model = size_bar_model(e, folder_total, idx_children, idx.missing_state);
            if model != SizeBar::Hidden {
                let bar = Rect::from_min_size(
                    egui::pos2(cell.x + 6.0, rect.center().y + 7.0),
                    egui::vec2((cell.w - 12.0).max(10.0), SIZE_BAR_H));
                let track_alpha = match model {
                    SizeBar::Plain(_) => 0.9,
                    SizeBar::Track => 0.5,
                    _ => 0.85,
                };
                p.rect_filled(bar, CornerRadius::same(1), anim::dim(t.border, track_alpha));
                // 扫光淡出、霓虹淡入：两个方向的 alpha 都由 anim::fade 缓动，
                // 状态一变就是交叉淡入淡出，不会硬切（过渡期自动请求重绘）。
                let neon = anim::fade(d.ctx, ("idxbar-neon", &e.path),
                                      matches!(model, SizeBar::Solid(_)), BAR_XFADE);
                let scan = anim::fade(d.ctx, ("idxbar-scan", &e.path),
                                      model == SizeBar::Busy, BAR_XFADE);
                match model {
                    SizeBar::Plain(share) => {
                        let fill_w = (bar.width() * share)
                            .max(if share > 0.0 { 2.0 } else { 0.0 });
                        if fill_w > 0.0 {
                            p.rect_filled(
                                Rect::from_min_size(bar.min, egui::vec2(fill_w, bar.height())),
                                CornerRadius::same(1),
                                anim::dim(t.accent, if selected { 0.85 } else { 0.55 }));
                        }
                    }
                    SizeBar::Solid(share) => {
                        let fill_w = (bar.width() * share)
                            .max(if share > 0.0 { 2.0 } else { 0.0 });
                        paint_neon_bar(p, bar, fill_w, &t, selected, neon);
                    }
                    SizeBar::Busy => {
                        let time = d.ctx.input(|i| i.time);
                        paint_shimmer_bar(d.ctx, p, bar, &t, selected, scan, time);
                    }
                    SizeBar::Track | SizeBar::Hidden => {}
                }
            }
        }
        let value = fit(p, &column_value(e, cell.id, recycle_page), fs_sub, cell.w - 12.0);
        text(p, egui::pos2(tx, rect.center().y),
             if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
             &value, fs_sub, sub);
    }
    // 按钮贴着「名称」列自己的右边缘，不是整行的右边缘——名称列被拖到
    // 中间时按钮也要跟着它走，否则又会变成钉在行尾的孤儿。
    row_actions(d, ui, rect, name_x + name_w - 6.0, e, resp);
    fade_in(p);
}

/// 名称列右缘的悬停按钮：收藏星标，快捷方式（.lnk / .url）再在它左边多一个
/// 跳转。`name_end` 是**名称列**自己的右边缘（不是整行右缘）。
///
/// 两个按钮都是「悬停才出现」，所以入场用淡入 + 从右侧轻微滑入，退场走同一
/// 缓动，鼠标扫过整列时不会一格一格地闪。命中区就注册在行内：点击时把
/// `tab_drag_consumed` 置起来，行本身的 click 逻辑（选中 / 慢点击改名）
/// 就不会跟着触发。
fn row_actions(d: &mut Draw, ui: &Ui, rect: Rect, name_end: f32, e: &Entry, resp: &Response) {
    const BTN: f32 = 22.0;
    const GAP: f32 = 4.0;
    if rect.width() < 120.0 || name_end <= rect.left() + 90.0 { return; }
    // 回收站 / 压缩包 / 便携设备这些虚拟页里的条目不是真实路径，收藏它没有
    // 意义，跳转更不可能——整组按钮在虚拟路径上直接不出现。
    if zenfile_core::model::is_virtual(&e.path)
        || crate::cloud::path::cloud_namespace_candidate(&e.path) { return; }
    // 所有快捷方式都给一个「目标胶囊」：.url 显示它登记的地址（steam:// 这类
    // 协议根本没有所在文件夹），.lnk 显示它指向的路径。比一个看不出目标的
    // 文件夹图标有用得多。
    let url = crate::shortcut::url_raw(&e.path);
    let lnk_to = if url.is_none() && crate::shortcut::is_shortcut(&e.path) {
        crate::shortcut::target(&e.path).map(|p| p.display().to_string())
    } else { None };
    let chip = url.clone().or(lnk_to.clone());
    let jump_ok = chip.is_none() && crate::shortcut::reveal_folder(&e.path).is_some();
    let faved = d.favorites.iter().any(|p| p == &e.path);
    let star_r = Rect::from_min_size(
        egui::pos2(name_end - 6.0 - BTN, rect.center().y - BTN * 0.5),
        egui::vec2(BTN, BTN));
    let jump_r = star_r.translate(egui::vec2(-(BTN + GAP), 0.0));
    let star = ui.interact(star_r, ui.id().with(("zf-fav-btn", &e.path)), Sense::click());
    let jump = if jump_ok {
        Some(ui.interact(jump_r, ui.id().with(("zf-jump-btn", &e.path)), Sense::click()))
    } else {
        None
    };
    // 胶囊右缘贴着星标左侧，向左延伸；太长的地址截断，不挤掉文件名。
    let pill_r = chip.as_ref().map(|u| {
        let fs = 11.0;
        let tw = width(ui.painter(), u, fs);
        let w = (tw + 28.0).clamp(58.0, 260.0);
        let right = star_r.left() - GAP;
        Rect::from_min_size(
            egui::pos2(right - w, rect.center().y - 9.0),
            egui::vec2(w, 18.0))
    });
    let pill = pill_r.map(|r| ui.interact(r, ui.id().with(("zf-url-pill", &e.path)), Sense::click()));
    let star_hov = star.hovered();
    let jump_hov = jump.as_ref().map(|r| r.hovered()).unwrap_or(false);
    let pill_hov = pill.as_ref().map(|r| r.hovered()).unwrap_or(false);
    // 鼠标落在按钮上时行本身可能已经不算 hover，这里并进来，按钮才不会闪掉。
    let show = resp.hovered() || star_hov || jump_hov || pill_hov;
    let a = anim::fade(d.ctx, ("zf-row-act", &e.path), show, anim::HOVER);
    if a > 0.002 {
        let t = d.theme;
        let p = ui.painter();
        let shift = (1.0 - a) * 10.0;
        let sr = star_r.translate(egui::vec2(shift, 0.0));
        if star_hov { p.rect_filled(sr, CornerRadius::same(4), anim::dim(t.row_hover, a)); }
        let mut sir = Rect::from_min_size(
            egui::pos2(sr.center().x - 8.0, sr.center().y - 8.0), egui::vec2(16.0, 16.0));
        // 收藏状态自己的缓动：颜色从灰渐变到强调色，同时在切换过程中「弹」
        // 一下——`sin(πa)` 在 0 和 1 两头都是 0，所以只在翻转时鼓一次。
        let fav_a = anim::fade(d.ctx, ("zf-fav-on", &e.path), faved, 0.24);
        let pop = (std::f32::consts::PI * fav_a).sin();
        let hov_boost = if star_hov { 0.06 } else { 0.0 };
        sir = anim::scale(sir, 1.0 + 0.34 * pop + hov_boost);
        let star_col = anim::mix(
            anim::mix(t.text_sub, t.text, if star_hov { 1.0 } else { 0.0 }),
            t.accent, fav_a);
        mono_icon(d, p, if faved { MonoIcon::StarFill } else { MonoIcon::Star },
                  sir, anim::dim(star_col, a));
        if jump.is_some() {
            let jr = jump_r.translate(egui::vec2(shift, 0.0));
            if jump_hov { p.rect_filled(jr, CornerRadius::same(4), anim::dim(t.row_hover, a)); }
            let jir = Rect::from_min_size(
                egui::pos2(jr.center().x - 8.0, jr.center().y - 8.0), egui::vec2(16.0, 16.0));
            mono_icon(d, p, MonoIcon::FolderOpen, jir,
                      anim::dim(anim::mix(t.text_sub, t.text, if jump_hov { 1.0 } else { 0.0 }), a));
        }
        if let (Some(u), Some(pr)) = (chip.as_ref(), pill_r) {
            // 蓝色胶囊：左边一个图标，右边是目标本身。底色向黑色压深一档，
            // 否则浅色主题下白字压在亮蓝上根本看不清。
            let pr = pr.translate(egui::vec2(shift, 0.0));
            let base = anim::mix(t.accent, Color32::BLACK, 0.42);
            let bg = if pill_hov { anim::mix(t.accent, Color32::BLACK, 0.22) } else { base };
            p.rect_filled(pr, CornerRadius::same(9), anim::dim(bg, a));
            let ir = Rect::from_min_size(
                egui::pos2(pr.left() + 6.0, pr.center().y - 6.0), egui::vec2(12.0, 12.0));
            let ic = if url.is_some() { MonoIcon::Link } else { MonoIcon::FolderOpen };
            mono_icon(d, p, ic, ir, anim::dim(Color32::WHITE, a));
            let tx = pr.left() + 21.0;
            let tw = (pr.right() - 7.0 - tx).max(10.0);
            let s = fit(p, u, 11.0, tw);
            text(p, egui::pos2(tx, pr.center().y), Align2::LEFT_CENTER,
                 &s, 11.0, anim::dim(Color32::WHITE, a));
        }
        if star_hov {
            let _ = star.clone().on_hover_text(if faved { "取消收藏" } else { "收藏" });
        }
        if let Some(jr) = &jump {
            if jump_hov {
                let _ = jr.clone().on_hover_text("打开快捷方式的目标文件夹");
            }
        }
        if let Some(pl) = &pill {
            if pill_hov {
                let tip = match &url {
                    Some(u) => format!("打开 {u}"),
                    None => format!("打开目标所在文件夹：{}", chip.as_deref().unwrap_or("")),
                };
                let _ = pl.clone().on_hover_text(tip);
            }
        }
    }
    if released_r(d, &star) {
        emit(d, Action::ToggleFavorite(e.path.clone()));
        d.press.tab_drag_consumed = true;
    }
    if let Some(pl) = &pill {
        if released_r(d, pl) {
            if url.is_some() {
                // 打开 `.url` 文件本身＝双击它：系统读 URL= 再交给对应协议
                // 处理（steam:// 交给 Steam，http 交给浏览器）。比把地址当
                // 成路径去开更稳，也不会误当成硬盘位置。
                emit(d, Action::OpenExternal { path: e.path.clone() });
            } else {
                emit(d, Action::JumpToShortcut(e.path.clone()));
            }
            d.press.tab_drag_consumed = true;
        }
    }
    if let Some(jr) = &jump {
        if released_r(d, jr) {
            emit(d, Action::JumpToShortcut(e.path.clone()));
            d.press.tab_drag_consumed = true;
        }
    }
}

// ---------------------------------------------------------------------------
// 文件预览：按键遮罩层 + 悬停贴边浮层
// ---------------------------------------------------------------------------

/// 预览内容。图片 / 文档给纹理，文本给字符串，都不行就说明原因。
enum PreviewBody {
    Tex(egui::TextureHandle),
    Text(String),
    /// 文件夹 / 压缩包：按「大布局」画一排排带图标的条目，不铺纯文本。
    Grid(GridPreview),
    Empty(String),
}

/// 网格内容：条目（名字 + 是否文件夹）+ 总数量。
#[derive(Clone, Debug)]
struct GridPreview {
    items: Vec<(String, bool)>,
    total: usize,
}

fn preview_local_allowed(entry: &Entry) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(&entry.path)
}

fn preview_body(d: &mut Draw, e: &Entry, max_w: u32, max_h: u32) -> PreviewBody {
    use zenfile_core::model::FileKind;
    if !preview_local_allowed(e) {
        return PreviewBody::Empty(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into());
    }
    // 文件夹：预览它内部有什么，而不是画一个大文件夹图标。
    if e.is_dir {
        return match folder_listing(d.ctx, &e.path) {
            Some(grid) => PreviewBody::Grid(grid),
            None => PreviewBody::Empty("无法读取这个文件夹".into()),
        };
    }
    // 压缩包：只有压缩包插件在才干活，没有插件就不预览（和 Office 一个规矩）。
    if matches!(e.kind, FileKind::Archive) {
        return match archive_listing(d.ctx, &e.path) {
            Some(grid) => PreviewBody::Grid(grid),
            None => PreviewBody::Empty(
                "压缩包插件未启用，或这个包无法读取（支持 7z / zip / rar 等）".into()),
        };
    }
    // 图片：自己的解码器优先，失败再让系统缩略图试一次（同一张图系统可能有
    // 别的解码器）。命中失败的缓存条目 note 是空的，所以不能靠 note 判断。
    if matches!(e.kind, FileKind::Image) {
        let note = {
            let pv = crate::preview::preview_for(d.ctx, d.previews, e, max_w, max_h);
            if let Some(t) = pv.texture { return PreviewBody::Tex(t); }
            if let Some(s) = pv.text { return PreviewBody::Text(s); }
            pv.note
        };
        if let Some(t) = shell_preview_texture(d.ctx, &e.path, max_w.min(1024)) {
            return PreviewBody::Tex(t);
        }
        return PreviewBody::Empty(if note.is_empty() {
            "此图片无法解码（文件为空或已损坏）".into()
        } else { note });
    }
    if matches!(e.kind, FileKind::Text | FileKind::Code) {
        let note = {
            let pv = crate::preview::preview_for(d.ctx, d.previews, e, max_w, max_h);
            if let Some(t) = pv.texture { return PreviewBody::Tex(t); }
            if let Some(s) = pv.text { return PreviewBody::Text(s); }
            pv.note
        };
        return PreviewBody::Empty(if note.is_empty() { "无法读取文件内容".into() } else { note });
    }
    // 视频海报 / Office / PDF 这些我们没有解码器的类型：先问系统缩略图提供者
    // （装了 Office 就能出真正的页面画面）。
    if let Some(t) = shell_preview_texture(d.ctx, &e.path, max_w.min(1024)) {
        return PreviewBody::Tex(t);
    }
    // 系统给不出画面时，交给插件提供的预览（内置 `zenfile.ooxml` 自己解
    // OOXML 抽文字，不依赖 Office）。
    if let Some(text) = crate::loader::plugin_preview_text(&e.path) {
        return PreviewBody::Text(text);
    }
    PreviewBody::Empty("系统没有为这种类型提供缩略图；装好对应软件（或预览插件）后即可预览".into())
}

/// 目录 / 压缩包内容的缓存条目（2s 内复用，避免悬停时每帧读盘）。
#[derive(Clone)]
struct ListingCache { at: Instant, grid: GridPreview }

/// 文件夹在前、文件在后，各按名字排序。`limit` 是格子容量上限。
fn grid_from_parts(dirs: &mut [String], files: &mut [String], total: usize,
                   limit: usize) -> GridPreview {
    dirs.sort_by_key(|a| a.to_lowercase());
    files.sort_by_key(|a| a.to_lowercase());
    let mut items: Vec<(String, bool)> = Vec::with_capacity(limit.min(256));
    for d in dirs.iter() {
        if items.len() >= limit { break; }
        items.push((d.clone(), true));
    }
    for f in files.iter() {
        if items.len() >= limit { break; }
        items.push((f.clone(), false));
    }
    GridPreview { items, total }
}

fn folder_listing_allowed(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path)
}

/// 列一个文件夹的条目（文件夹在前，最多 200 条）。
fn folder_listing(ctx: &egui::Context, path: &Path) -> Option<GridPreview> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-prev-dir", path.to_path_buf()));
    if let Some(c) = ctx.data(|m| m.get_temp::<ListingCache>(id)) {
        if c.at.elapsed().as_secs_f32() < 2.0 { return Some(c.grid); }
    }
    let rd = std::fs::read_dir(path).ok()?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut total = 0usize;
    for entry in rd.flatten() {
        total += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if dirs.len() + files.len() < 200 {
            if is_dir { dirs.push(name); } else { files.push(name); }
        }
    }
    let grid = grid_from_parts(&mut dirs, &mut files, total, 200);
    ctx.data_mut(|m| m.insert_temp(id, ListingCache { at: Instant::now(), grid: grid.clone() }));
    Some(grid)
}

/// 列一个压缩包里的条目——走插件（`zenfile.archive`）。插件不在就返回 None，
/// 调用方按「没有预览」处理，和 Office 那种没有提供者的情况一致。
fn archive_listing(ctx: &egui::Context, path: &Path) -> Option<GridPreview> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-prev-arc", path.to_path_buf()));
    if let Some(c) = ctx.data(|m| m.get_temp::<ListingCache>(id)) {
        if c.at.elapsed().as_secs_f32() < 5.0 { return Some(c.grid); }
    }
    let json = crate::loader::archive_list(path)?;
    let names: Vec<String> = serde_json::from_str(&json).ok()?;
    let total = names.len();
    // 目录条目以 '/' 或反斜杠结尾（不同压缩格式），拆成两组显示。
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    // 反斜杠用码位构造，源码里就不必写转义序列。
    let bs = char::from(92u8);
    for n in &names {
        let is_dir = n.ends_with('/') || n.ends_with(bs);
        if dirs.len() + files.len() >= 200 { break; }
        if is_dir {
            let trimmed = n.trim_end_matches(['/', bs]);
            dirs.push(trimmed.to_string());
        } else { files.push(n.clone()); }
    }
    let grid = grid_from_parts(&mut dirs, &mut files, total, 200);
    ctx.data_mut(|m| m.insert_temp(id, ListingCache { at: Instant::now(), grid: grid.clone() }));
    Some(grid)
}

/// 系统缩略图（保留 alpha 的那一路），按 路径 + 尺寸 缓存。
fn shell_preview_texture(ctx: &egui::Context, path: &Path, px: u32) -> Option<egui::TextureHandle> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-preview-shell", path.to_path_buf(), px));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let raw = crate::loader::alpha_thumb(path, px)
        .or_else(|| crate::loader::video_preview(path, px))
        .or_else(|| crate::loader::shell_thumb(path, px));
    let tex = raw.and_then(|(rgba, w, h)| {
        if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        if !rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 8) { return None; }
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        Some(ctx.load_texture(format!("zf-prev-shell:{}", path.display()), img,
                              egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 等比放进目标矩形（contain），不裁切、不拉伸。
fn fit_rect(inner: Rect, w: f32, h: f32) -> Rect {
    if w <= 0.0 || h <= 0.0 { return inner; }
    let s = (inner.width() / w).min(inner.height() / h);
    let size = egui::vec2(w * s, h * s);
    Rect::from_center_size(inner.center(), size)
}

fn preview_meta(e: &Entry) -> String {
    let kind = crate::format_icons::type_name(
        e.path.extension().and_then(|x| x.to_str()).unwrap_or(""))
        .map(|s| s.to_string())
        .unwrap_or_else(|| e.kind.label().to_string());
    if e.is_dir { kind } else { format!("{kind} · {}", crate::loader::format_size(e.size)) }
}

/// 画一块预览内容到 `body` 里。`narrow` 时（悬停浮层）只画很少几行文字。
fn paint_preview_body(d: &mut Draw, p: &egui::Painter, body: Rect, e: &Entry, narrow: bool,
                      alpha: f32) {
    let t = d.theme;
    let (w, h) = if narrow { (300, 150) } else { (1024, 768) };
    match preview_body(d, e, w, h) {
        PreviewBody::Tex(tex) => {
            let size = tex.size_vec2();
            // 图片轻微放大入场（0.97 → 1.0），比硬切有质感。
            let r = fit_rect(body, size.x, size.y);
            let r = anim::scale(r, 0.97 + 0.03 * alpha);
            p.image(tex.id(), r,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    anim::dim(Color32::WHITE, alpha));
        }
        PreviewBody::Text(s) => {
            let fs = if narrow { 10.5 } else { 12.0 };
            let line_h = fs * 1.45;
            let max_lines = ((body.height() / line_h).floor() as usize).max(1);
            for (i, line) in s.lines().take(max_lines).enumerate() {
                // 逐行错开淡入：一行一行「落」下来，而不是整块一起闪。
                let la = (alpha * 1.5 - i as f32 * 0.045).clamp(0.0, 1.0);
                if la <= 0.002 { continue; }
                let y = body.top() + line_h * (i as f32 + 0.5);
                let shown = fit(p, line, fs, body.width());
                text(p, egui::pos2(body.left(), y), Align2::LEFT_CENTER,
                     &shown, fs, anim::dim(t.text_sub, la));
            }
        }
        PreviewBody::Grid(grid) => {
            let tile_w = if narrow { 68.0 } else { 96.0 };
            let tile_h = if narrow { 74.0 } else { 104.0 };
            let cols = ((body.width() / tile_w).floor() as usize).max(1);
            let rows = ((body.height() / tile_h).floor() as usize).max(1);
            let cap = cols * rows;
            if grid.total > cap && !narrow {
                let hint = format!("共 {} 项 · 显示前 {} 项", grid.total, cap);
                text(p, egui::pos2(body.right(), body.top()), Align2::RIGHT_TOP,
                     &hint, 10.5, anim::dim(t.text_faint, alpha));
            }
            let icon = if narrow { 26.0 } else { 38.0 };
            for (i, (name, is_dir)) in grid.items.iter().take(cap).enumerate() {
                let col = i % cols;
                let row = i / cols;
                let x = body.left() + col as f32 * tile_w;
                let y = body.top() + row as f32 * tile_h + (if !narrow && grid.total > cap { 16.0 } else { 0.0 });
                let t_rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(tile_w, tile_h));
                if !t_rect.intersects(body) { continue; }
                let ir = Rect::from_min_size(
                    egui::pos2(t_rect.center().x - icon * 0.5, t_rect.top() + 4.0),
                    egui::vec2(icon, icon));
                let ci = if *is_dir { ColorIcon::Folder }
                         else {
                             let ext = Path::new(name).extension().and_then(|x| x.to_str())
                                 .unwrap_or("");
                             ColorIcon::for_extension(ext).unwrap_or(ColorIcon::Document)
                         };
                paint_icon(d, p, ci, ir);
                let fs = if narrow { 9.5 } else { 10.5 };
                let label = fit(p, name, fs, tile_w - 6.0);
                text(p, egui::pos2(t_rect.center().x, ir.bottom() + 3.0 + fs * 0.6),
                     Align2::CENTER_TOP, &label, fs, anim::dim(t.text_sub, alpha));
            }
        }
        PreviewBody::Empty(msg) => {
            let fs = if narrow { 10.5 } else { 12.5 };
            text(p, body.center(), Align2::CENTER_CENTER,
                 &fit(p, &msg, fs, body.width() - 16.0), fs,
                 anim::dim(t.text_faint, alpha));
        }
    }
}

