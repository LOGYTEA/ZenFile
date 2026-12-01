/// 按键预览：整窗遮罩 + 居中内容卡片。点空白 / Esc / 再按预览键关闭。
pub fn draw_preview_overlay(d: &mut Draw) {
    let Some(st) = d.preview.as_ref().cloned() else { return; };
    let ctx = d.ctx;
    let t = d.theme;
    let screen = ctx.screen_rect();
    // 入场用 born 计时（`PREVIEW_ENTER_SECS`），关闭时按 closing 反向播同一段时间。
    let now = Instant::now();
    let a = preview_alpha(st.born, st.closing, now);
    let pop = if st.closing.is_some() { 0.985 } else { 0.94 + 0.06 * a };
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-preview-layer"));
    let p = ctx.layer_painter(layer);

    // 遮罩：压暗背景（真高斯模糊要读回帧缓冲，egui 做不到；用深压暗 +
    // 卡片自带的不透明底保证内容清晰）。
    p.rect_filled(screen, CornerRadius::ZERO,
                  Color32::from_black_alpha((150.0 * a) as u8));

    let card = Rect::from_center_size(
        screen.center(),
        egui::vec2((screen.width() * 0.78).min(1180.0),
                   (screen.height() * 0.78).min(760.0)));
    // 入场：从下方轻微上浮 + 放大；关闭时几乎不缩放，只淡出。
    let card = anim::scale(card, pop)
        .translate(egui::vec2(0.0, 8.0 * (1.0 - a) * if st.closing.is_some() { 0.3 } else { 1.0 }));
    p.rect_filled(card, CornerRadius::same(14), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(14),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);

    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 46.0));
    let title = fit(&p, &st.entry.name, 13.5, head.width() - 96.0);
    text(&p, egui::pos2(head.left() + 18.0, head.center().y), Align2::LEFT_CENTER,
         &title, 13.5, anim::dim(t.text, a));
    let meta = fit(&p, &preview_meta(&st.entry), 11.0, head.width() * 0.5);
    text(&p, egui::pos2(head.right() - 46.0, head.center().y), Align2::RIGHT_CENTER,
         &meta, 11.0, anim::dim(t.text_sub, a));
    hline(&p, card.left() + 14.0, card.right() - 14.0, head.bottom(), anim::dim(t.border, a));

    // 关闭按钮
    let close = Rect::from_min_size(
        egui::pos2(head.right() - 34.0, head.top() + 12.0), egui::vec2(22.0, 22.0));
    let over_close = ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| close.contains(q)));
    if over_close {
        p.rect_filled(close, CornerRadius::same(5), anim::dim(t.row_hover, a));
    }
    mono_icon(d, &p, MonoIcon::Dismiss, close.shrink(4.0),
              anim::dim(if over_close { t.text } else { t.text_sub }, a));

    let body = Rect::from_min_max(
        egui::pos2(card.left() + 16.0, head.bottom() + 14.0),
        egui::pos2(card.right() - 16.0, card.bottom() - 34.0));
    paint_preview_body(d, &p, body, &st.entry, false, a);

    text(&p, egui::pos2(card.center().x, card.bottom() - 18.0), Align2::CENTER_CENTER,
         "Esc / 再按一次预览键 / 点击空白处 关闭", 10.5, anim::dim(t.text_faint, a));

    // ---- 关闭条件（淡出中不再响应）----
    if st.closing.is_none() {
    let pos = ctx.input(|i| i.pointer.latest_pos());
    let released = ctx.input(|i| i.pointer.primary_released());
    let clicked_out = released && pos.is_none_or(|q| !card.contains(q));
    let hit_close = released && pos.is_some_and(|q| close.contains(q));
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if clicked_out || hit_close || esc {
        emit(d, Action::ClosePreview);
    }
    }
    ctx.request_repaint();
}

/// 悬停卡片的「残影」：指针离开后按同一位置淡出 0.12s，避免卡片硬消失。
#[derive(Clone)]
struct HoverGhost { entry: Entry, card: Rect, alpha: f32, at: Instant }

fn draw_hover_ghost(d: &mut Draw) {
    let Some(g) = d.ctx.data(|m| m.get_temp::<HoverGhost>(egui::Id::new("zf-hover-ghost"))) else {
        return;
    };
    let age = Instant::now().duration_since(g.at).as_secs_f32();
    let a = ghost_alpha(g.alpha, age);
    if a <= 0.01 { return; }
    let t = d.theme;
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-hover-preview"));
    let p = d.ctx.layer_painter(layer);
    let card = anim::scale(g.card, 1.0 - 0.02 * (1.0 - a));
    p.rect_filled(card, CornerRadius::same(10), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);
    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 30.0));
    let title = fit(&p, &g.entry.name, 11.5, head.width() - 20.0);
    text(&p, egui::pos2(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER,
         &title, 11.5, anim::dim(t.text, a));
    hline(&p, card.left() + 8.0, card.right() - 8.0, head.bottom(), anim::dim(t.border, a));
    let body = Rect::from_min_max(
        egui::pos2(card.left() + 10.0, head.bottom() + 8.0),
        egui::pos2(card.right() - 10.0, card.bottom() - 8.0));
    paint_preview_body(d, &p, body, &g.entry, true, a);
    d.ctx.request_repaint();
}

/// 悬停计时的跨帧载体（存在 egui temp data 里，按路径区分）。
#[derive(Clone)]
struct HoverClock { path: PathBuf, since: Instant }

/// 悬停预览：鼠标在某一行停够 `hover_delay_ms` 后，在行边弹一块小浮层。
pub fn draw_hover_preview(d: &mut Draw) {
    let Some((entry, row)) = d.hover_preview.clone() else {
        // 指针离开列表：把计时清掉，下次悬停重新计时（否则会立刻弹出来）。
        d.ctx.data_mut(|m| m.remove::<HoverClock>(egui::Id::new("zf-hover-clock")));
        draw_hover_ghost(d);
        return;
    };
    if !d.cfg.hover_preview || d.cfg.hover_delay_ms == 0 || d.preview.is_some() {
        return;
    }
    let delay = d.cfg.hover_delay_ms as f32 / 1000.0;

    // 计时必须存在 Draw 之外：Draw 每帧重建，放在里面等于每帧都从 0 开始，
    // 永远等不到「停够时间」那一帧。用 egui 的 temp data（按路径记起点）。
    let clock_id = egui::Id::new("zf-hover-clock");
    let now = Instant::now();
    let since = match d.ctx.data(|m| m.get_temp::<HoverClock>(clock_id)) {
        Some(c) if c.path == entry.path => c.since,
        _ => {
            d.ctx.data_mut(|m| m.insert_temp(clock_id, HoverClock {
                path: entry.path.clone(), since: now,
            }));
            // 到点前主动排一帧，否则指针不动就永远不会弹。
            d.ctx.request_repaint_after(std::time::Duration::from_millis(
                (delay * 1000.0) as u64 + 8));
            return;
        }
    };
    let waited = now.duration_since(since).as_secs_f32();
    if waited < delay {
        d.ctx.request_repaint_after(std::time::Duration::from_millis(
            ((delay - waited) * 1000.0) as u64 + 8));
        return;
    }

    let t = d.theme;
    let screen = d.ctx.screen_rect();
    let size = egui::vec2(320.0, 236.0);
    // 贴着**指针**放（不是贴着整行）：行是整行宽的，按行右缘算会把卡片推到
    // 窗口外，翻到行左侧又会飞到导航栏上。指针右边放不下就翻到左边。
    let anchor = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(row.center());
    let mut x = anchor.x + 18.0;
    if x + size.x > screen.right() - 8.0 { x = anchor.x - size.x - 18.0; }
    x = x.clamp(screen.left() + 8.0, (screen.right() - size.x - 8.0).max(screen.left() + 8.0));
    let mut y = anchor.y + 16.0;
    if y + size.y > screen.bottom() - 8.0 { y = anchor.y - size.y - 16.0; }
    y = y.clamp(screen.top() + 8.0, (screen.bottom() - size.y - 8.0).max(screen.top() + 8.0));
    let _ = row;
    let card = Rect::from_min_size(egui::pos2(x, y), size);
    // 按路径做 key：换一行会重新淡入，而不是沿用上一张卡片的 1.0。
    let a = anim::fade(d.ctx, ("zf-hover-prev", &entry.path), true, 0.14);
    let card = anim::scale(card, 0.96 + 0.04 * a)
        .translate(egui::vec2(0.0, 6.0 * (1.0 - a)));
    // 记下这一帧的卡片位置：指针一离开就用它播淡出。
    d.ctx.data_mut(|m| m.insert_temp(egui::Id::new("zf-hover-ghost"),
        HoverGhost { entry: entry.clone(), card, alpha: a, at: Instant::now() }));
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-hover-preview"));
    let p = d.ctx.layer_painter(layer);
    p.rect_filled(card.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(10),
                  Color32::from_black_alpha((60.0 * a) as u8));
    p.rect_filled(card, CornerRadius::same(10), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);

    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 30.0));
    let title = fit(&p, &entry.name, 11.5, head.width() - 20.0);
    text(&p, egui::pos2(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER,
         &title, 11.5, anim::dim(t.text, a));
    hline(&p, card.left() + 8.0, card.right() - 8.0, head.bottom(), anim::dim(t.border, a));
    let body = Rect::from_min_max(
        egui::pos2(card.left() + 10.0, head.bottom() + 8.0),
        egui::pos2(card.right() - 10.0, card.bottom() - 8.0));
    paint_preview_body(d, &p, body, &entry, true, a);
    d.ctx.request_repaint();
}

/// 系统「打开 / 另存为」对话框下方的伴随工具条。
///
/// 这类对话框我们接管不了（沙箱应用或直接走 COM），于是在它下面贴一条
/// 自己的栏：在当前目录里搜索，选中后把完整路径填进对话框的文件名框。
pub fn draw_dialog_bar(d: &mut Draw) {
    // 只有「部分接管」才画这条伴随栏；完全接管时对话框根本不会出现。
    if d.cfg.dialog_mode != 1 { return; }
    let Some(snap) = crate::dlgbar::current() else { return; };
    // 对话框不是前台窗口就收起（用户切到别的程序时不该还挂着）。
    if !snap.focused { return; }
    let ctx = d.ctx;
    let t = d.theme;
    let (l, _, r, b) = snap.rect;
    let w = (r - l).clamp(420.0, 1400.0);
    let bar_h = crate::dlgbar::BAR_H;

    // 查询串存在 egui temp data：Draw 每帧重建，不能放里面。
    let qid = egui::Id::new("zf-dlgbar-query");
    let mut query: String = ctx.data(|m| m.get_temp(qid).unwrap_or_default());
    let menu_id = egui::Id::new("zf-dlgbar-menu");
    let mut menu_open: bool = ctx.data(|m| m.get_temp(menu_id).unwrap_or(false));

    // 候选：最多留 6 行给面板，超出的靠滚动。
    let hits: Vec<PathBuf> = if query.trim().is_empty() || snap.folder.as_os_str().is_empty() {
        Vec::new()
    } else {
        crate::dlgbar::search(&snap.folder, &query, 200)
    };
    let rows = hits.len().min(6);
    let panel_h = if rows > 0 { rows as f32 * 24.0 + 10.0 } else { 0.0 };
    let total_h = bar_h + panel_h;
    // 底边固定贴对话框下方 2px：面板向上展开（覆盖对话框底部一条），
    // 这样列表永远朝屏幕里侧长，不会跑出屏幕。
    let bottom = b + 2.0 + bar_h;
    let pos = egui::pos2(l, bottom - total_h);

    let mut pick: Option<PathBuf> = None;
    let mut picked_menu: Option<usize> = None;

    let mut b2 = egui::ViewportBuilder::default()
        .with_title(crate::dlgbar::BAR_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([w, total_h])
        .with_min_inner_size([w, total_h])
        .with_max_inner_size([w, total_h])
        .with_position([pos.x, pos.y])
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false);
    if let Some(icon) = crate::window_icon_cached() { b2 = b2.with_icon(icon); }

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-dlgbar"), b2,
        |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(t.popup))
                .show(vctx, |ui| {
                    let full = ui.max_rect();
                    let bar = Rect::from_min_size(
                        egui::pos2(full.left(), full.bottom() - bar_h),
                        egui::vec2(full.width(), bar_h));
                    let p_owned = ui.painter().clone();
                    let p = &p_owned;
                    p.rect_filled(full, CornerRadius::same(8), t.popup);
                    p.rect_stroke(full, CornerRadius::same(8),
                                  Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);

                    // 左：ZenFile 的**软件图标**（不是字母块）
                    let logo = Rect::from_min_size(
                        egui::pos2(bar.left() + 10.0, bar.center().y - 10.0),
                        egui::vec2(20.0, 20.0));
                    match app_icon_texture(d.ctx) {
                        Some(tex) => { p.image(tex.id(), logo,
                            Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE); }
                        None => {
                            p.rect_filled(logo, CornerRadius::same(5), t.accent);
                            text(p, logo.center(), Align2::CENTER_CENTER, "Z", 11.0, t.on_accent);
                        }
                    }

                    // 右：当前目录胶囊 + 省略菜单
                    let more = Rect::from_min_size(
                        egui::pos2(bar.right() - 34.0, bar.center().y - 12.0),
                        egui::vec2(24.0, 24.0));
                    let dir_name = snap.folder.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "此电脑".to_string());
                    let pill_w = (width(p, &dir_name, 11.0) + 26.0).min(190.0);
                    let pill = Rect::from_min_size(
                        egui::pos2(more.left() - 8.0 - pill_w, bar.center().y - 10.0),
                        egui::vec2(pill_w, 20.0));
                    p.rect_filled(pill, CornerRadius::same(10), anim::dim(t.accent, 0.20));
                    p.circle_filled(egui::pos2(pill.left() + 10.0, pill.center().y), 3.0, t.accent);
                    text(p, egui::pos2(pill.left() + 18.0, pill.center().y), Align2::LEFT_CENTER,
                         &fit(p, &dir_name, 11.0, pill.width() - 26.0), 11.0, t.text);

                    let more_r = ui.interact(more, ui.id().with("dlgbar-more"), Sense::click());
                    if more_r.hovered() {
                        p.rect_filled(more, CornerRadius::same(5), anim::dim(t.row_hover, 1.0));
                    }
                    mono_icon(d, p, MonoIcon::More, more.shrink(5.0), t.text_sub);
                    if more_r.clicked() { menu_open = !menu_open; }

                    // 中：搜索框
                    let field = Rect::from_min_max(
                        egui::pos2(logo.right() + 8.0, bar.top() + 8.0),
                        egui::pos2(pill.left() - 8.0, bar.bottom() - 8.0));
                    p.rect_filled(field, CornerRadius::same(6), t.control_bg);
                    p.rect_stroke(field, CornerRadius::same(6),
                                  Stroke::new(1.0_f32, t.control_border),
                                  egui::StrokeKind::Inside);
                    let tr = field.shrink2(egui::vec2(8.0, 6.0));
                    ui.put(tr, egui::TextEdit::singleline(&mut query)
                        .id(egui::Id::new("zf-dlgbar-input"))
                        .frame(false)
                        .hint_text("在这个目录里找文件…（回车取第一个）")
                        .font(egui::FontId::proportional(12.0))
                        .desired_width(tr.width()));

                    // 面板：向上展开的候选列表，超出滚动
                    if rows > 0 {
                        let panel = Rect::from_min_max(
                            egui::pos2(full.left() + 4.0, full.top() + 4.0),
                            egui::pos2(full.right() - 4.0, bar.top() - 2.0));
                        p.rect_filled(panel, CornerRadius::same(7), t.control_bg);
                        p.rect_stroke(panel, CornerRadius::same(7),
                                      Stroke::new(1.0_f32, t.control_border),
                                      egui::StrokeKind::Inside);
                        let mut list_ui = ui.new_child(
                            egui::UiBuilder::new().max_rect(panel.shrink(4.0)));
                        compact_scroll(&mut list_ui);
                        egui::ScrollArea::vertical()
                            .id_salt("zf-dlgbar-list")
                            .auto_shrink([false, false])
                            .show(&mut list_ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for hit in &hits {
                                    let name = hit.file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let (row, r) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 23.0), Sense::click());
                                    if r.hovered() {
                                        p.rect_filled(row, CornerRadius::same(4),
                                                      anim::dim(t.row_hover, 1.0));
                                    }
                                    let dir = hit.is_dir();
                                    mono_icon(d, p,
                                              if dir { MonoIcon::FolderOpen } else { MonoIcon::Document },
                                              Rect::from_min_size(
                                                  egui::pos2(row.left() + 6.0, row.center().y - 7.0),
                                                  egui::vec2(14.0, 14.0)),
                                              t.text_sub);
                                    text(p, egui::pos2(row.left() + 26.0, row.center().y),
                                         Align2::LEFT_CENTER,
                                         &fit(p, &name, 11.5, row.width() - 34.0),
                                         11.5, t.text);
                                    if r.clicked() { pick = Some(hit.clone()); }
                                }
                            });
                    }

                    if menu_open {
                        let items = [
                            ("选中后直接确认", d.cfg.dialog_bar_confirm),
                            ("隐藏这条栏", false),
                        ];
                        // 向上展开：底边贴栏顶，超出的高度往上长
                        let mh = items.len() as f32 * 26.0 + 8.0;
                        let mr = Rect::from_min_max(
                            egui::pos2(more.right() - 170.0, bar.top() - mh - 4.0),
                            egui::pos2(more.right(), bar.top() - 4.0));
                        p.rect_filled(mr, CornerRadius::same(8), t.popup);
                        p.rect_stroke(mr, CornerRadius::same(8),
                                      Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);
                        for (i, (label, on)) in items.iter().enumerate() {
                            let row = Rect::from_min_size(
                                egui::pos2(mr.left() + 4.0, mr.top() + 4.0 + i as f32 * 26.0),
                                egui::vec2(mr.width() - 8.0, 24.0));
                            let r = ui.interact(row, ui.id().with(("dlgbar-menu", i)),
                                                Sense::click());
                            if r.hovered() {
                                p.rect_filled(row, CornerRadius::same(5),
                                              anim::dim(t.row_hover, 1.0));
                            }
                            text(p, egui::pos2(row.left() + 8.0, row.center().y),
                                 Align2::LEFT_CENTER, label, 11.0, t.text);
                            if i == 0 {
                                let box_r = Rect::from_min_size(
                                    egui::pos2(row.right() - 18.0, row.center().y - 5.0),
                                    egui::vec2(10.0, 10.0));
                                p.rect_stroke(box_r, CornerRadius::same(2),
                                              Stroke::new(1.0_f32, t.control_border),
                                              egui::StrokeKind::Inside);
                                if *on {
                                    p.rect_filled(box_r.shrink(2.0), CornerRadius::same(1), t.accent);
                                }
                            }
                            if r.clicked() { picked_menu = Some(i); }
                        }
                    }
                });
        });

    // 回车 = 取第一个候选。只在我们的输入框有焦点时才认，否则用户在对话框
    // 里按回车打开文件，会被我们顺手改掉文件名。
    if let Some(first) = hits.first() {
        let focused = ctx.memory(|m| m.has_focus(egui::Id::new("zf-dlgbar-input")));
        if focused && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            pick = Some(first.clone());
        }
    }

    ctx.data_mut(|m| m.insert_temp(qid, query));
    if let Some(i) = picked_menu {
        match i {
            0 => emit(d, Action::ToggleDialogBarConfirm),
            1 => { emit(d, Action::ToggleDialogBar); menu_open = false; }
            _ => {}
        }
    }
    ctx.data_mut(|m| m.insert_temp(menu_id, menu_open));

    if let Some(path) = pick {
        crate::dlgbar::fill_filename(snap.hwnd, &path);
        if d.cfg.dialog_bar_confirm { crate::dlgbar::confirm(snap.hwnd); }
        ctx.data_mut(|m| m.insert_temp(qid, String::new()));
    }
    // 16ms 追一帧：拖动对话框时栏才会贴着手走，而不是一秒跳四次。
    ctx.request_repaint_after(std::time::Duration::from_millis(16));
}

/// 应用自己的图标（exe 图标）当作工具条左侧标记，取一次就缓存。
fn app_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::new("zf-bar-app-icon");
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let tex = crate::window_icon_cached().and_then(|ic| {
        let (w, h) = (ic.width as usize, ic.height as usize);
        if w == 0 || h == 0 || ic.rgba.len() < w * h * 4 { return None; }
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &ic.rgba);
        Some(ctx.load_texture("zf-bar-app-icon", img, egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

// ---------------------------------------------------------------------------
// preview / details pane
// ---------------------------------------------------------------------------

fn draw_preview(d: &mut Draw, ui: &Ui, tree: &Node) {
    let t = d.theme;
    let rect = ui.max_rect();
    let p = ui.painter();

    let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 38.0));
    text(p, egui::pos2(head.left() + 16.0, head.center().y), Align2::LEFT_CENTER, "详细信息", 12.5, t.text);
    let close_r = Rect::from_min_size(egui::pos2(head.right() - 34.0, head.top() + 4.0), egui::vec2(30.0, 30.0));
    // Visible X close button (the hit-box was previously invisible).
    let close_resp = ui.interact(close_r, ui.id().with("pv-close"), Sense::click());
    let close_hv = anim::fade(d.ctx, ("pv-close-hover",), close_resp.hovered(), anim::HOVER);
    if close_hv > 0.001 {
        p.rect_filled(close_r, CornerRadius::same(5), anim::dim(t.row_hover, close_hv));
    }
    let ir = Rect::from_min_size(
        egui::pos2(close_r.center().x - 8.0, close_r.center().y - 8.0),
        egui::vec2(16.0, 16.0));
    mono_icon(d, p, MonoIcon::Dismiss, ir, anim::mix(t.text_sub, t.text, close_hv));
    if released(d, close_r) {
        emit(d, Action::TogglePreview);
    }
    hline(p, head.left(), head.right(), head.bottom() - 0.5, t.border);

    let Some(pane) = tree.pane(d.active_leaf) else { return; };
    let tab = pane.tab();
    let selected = tab.view.selected_entries();
    let mut y = head.bottom() + 12.0;
    let cx = rect.center().x;
    // Cross-fade the pane whenever the selection changes.
    let token: Vec<PathBuf> = selected.iter().map(|e| e.path.clone()).collect();
    let hero_in = anim::since_change(d.ctx, "pv-hero", token, anim::NORMAL);
    let fade_region = Rect::from_min_max(
        egui::pos2(rect.left(), head.bottom()), egui::pos2(rect.right(), rect.bottom() - 46.0));
    let pv_fade = |p: &Painter| {
        if hero_in < 1.0 {
            p.rect_filled(fade_region, CornerRadius::ZERO,
                          anim::dim(t.surface, (1.0 - hero_in) * 0.85));
        }
    };

    if selected.len() > 1 {
        text(p, egui::pos2(cx, y + 30.0), Align2::CENTER_CENTER,
             &format!("已选中 {} 个项目", selected.len()), 13.0, t.text);
        text(p, egui::pos2(cx, y + 56.0), Align2::CENTER_CENTER,
             &format!("合计 {}", crate::loader::format_size(selected.iter().map(|e| e.size).sum())), 12.0, t.text_sub);
        pv_fade(p);
        return;
    }

    let entry = selected.first().cloned().unwrap_or_else(|| Entry {
        name: folder_name(&tab.path),
        path: tab.path.clone(),
        is_dir: true,
        size: 0,
        modified: 0,
        kind: FileKind::Folder,
        attributes: 0,
    });

    let big = Rect::from_min_size(egui::pos2(cx - 40.0, y + 4.0), egui::vec2(80.0, 80.0));
    if selected.is_empty() {
        paint_icon(d, p, ColorIcon::for_path(&entry.path), big);
    } else {
        paint_entry_icon(d, p, &entry, big);
    }
    y += 96.0;
    let name = fit(p, &entry.name, 14.0, rect.width() - 32.0);
    text(p, egui::pos2(cx, y), Align2::CENTER_CENTER, &name, 14.0, t.text);
    y += 24.0;
    text(p, egui::pos2(cx, y), Align2::CENTER_CENTER, entry.kind.label(), 11.5, t.text_sub);
    y += 30.0;

    // 文件夹预览它内部的内容；压缩包只有插件在时才列条目。
    let cloud_entry = crate::cloud::path::cloud_namespace_candidate(&entry.path);
    let listing = if entry.is_dir && !cloud_entry {
        folder_listing(d.ctx, &entry.path)
    } else if !cloud_entry && matches!(entry.kind, zenfile_core::model::FileKind::Archive) {
        archive_listing(d.ctx, &entry.path)
    } else {
        None
    };
    if let Some(grid) = &listing {
        // 窗格里同样是「大布局」：两行图标 + 名字，不再铺一行行文字。
        let r = Rect::from_min_size(
            egui::pos2(rect.left() + 14.0, y),
            egui::vec2(rect.width() - 28.0, 132.0));
        p.rect_filled(r, CornerRadius::same(4), t.control_bg);
        let tile_w = (r.width() / 4.0).max(48.0);
        let cols = ((r.width() / tile_w).floor() as usize).max(1);
        let icon = 26.0;
        let limit = cols * 2;
        for (i, (name, is_dir)) in grid.items.iter().take(limit).enumerate() {
            let col = i % cols;
            let row = i / cols;
            let x = r.left() + col as f32 * tile_w;
            let ty = r.top() + 8.0 + row as f32 * 58.0;
            let ir = Rect::from_min_size(
                egui::pos2(x + tile_w * 0.5 - icon * 0.5, ty), egui::vec2(icon, icon));
            let ci = if *is_dir { ColorIcon::Folder } else {
                let ext = Path::new(name).extension().and_then(|x| x.to_str()).unwrap_or("");
                ColorIcon::for_extension(ext).unwrap_or(ColorIcon::Document)
            };
            paint_icon(d, p, ci, ir);
            let label = fit(p, name, 9.5, tile_w - 6.0);
            text(p, egui::pos2(x + tile_w * 0.5, ir.bottom() + 2.0),
                 Align2::CENTER_TOP, &label, 9.5, t.text_sub);
        }
        text(p, egui::pos2(r.right() - 6.0, r.bottom() - 6.0), Align2::RIGHT_BOTTOM,
             &format!("共 {} 项", grid.total), 9.5, t.text_faint);
        y += r.height() + 12.0;
    } else if entry.is_dir && !cloud_entry {
        text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER,
             "无法读取这个文件夹", 11.5, t.text_faint);
        y += 30.0;
    } else if cloud_entry {
        text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER,
             crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE, 11.5, t.text_faint);
        y += 30.0;
    } else {
        let max_w = (rect.width() - 32.0).max(32.0) as u32;
        let pv = preview::preview_for(d.ctx, d.previews, &entry, max_w, 240);
        if let Some(tex) = pv.texture {
            let sz = tex.size_vec2();
            let scale = ((rect.width() - 32.0) / sz.x).min(220.0 / sz.y).min(1.0);
            let r = Rect::from_min_size(egui::pos2(cx - sz.x * scale / 2.0, y), sz * scale);
            p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
            y += r.height() + 12.0;
        } else if let Some(s) = pv.text {
            let preview = s.chars().take(420).collect::<String>();
            let r = Rect::from_min_size(egui::pos2(rect.left() + 14.0, y), egui::vec2(rect.width() - 28.0, 108.0));
            p.rect_filled(r, CornerRadius::same(4), t.control_bg);
            for (i, line) in preview.lines().take(7).enumerate() {
                let line = fit(p, line, 11.0, r.width() - 12.0);
                text(p, egui::pos2(r.left() + 6.0, r.top() + 6.0 + i as f32 * 14.0),
                     Align2::LEFT_TOP, &line, 11.0, t.text_sub);
            }
            y += r.height() + 12.0;
        } else if !pv.note.is_empty() {
            text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER, &pv.note, 11.5, t.text_faint);
            y += 30.0;
        }
        if let Some((w, h)) = pv.dims {
            meta_row(p, rect, &mut y, "尺寸", &format!("{w} × {h}"), t);
        }
    }

    hline(p, rect.left() + 16.0, rect.right() - 16.0, y, t.border);
    y += 12.0;
    meta_row(p, rect, &mut y, "类型", entry.kind.label(), t);
    if !entry.is_dir { meta_row(p, rect, &mut y, "大小", &crate::loader::format_size(entry.size), t); }
    let mt = crate::loader::format_time(entry.modified);
    if !mt.is_empty() { meta_row(p, rect, &mut y, "修改时间", &mt, t); }
    let ps = crate::app::display_path(&entry.path);
    let ps = fit(p, &ps, 11.0, rect.width() - 110.0);
    meta_row(p, rect, &mut y, "位置", &ps, t);

    let foot = Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.bottom() - 42.0), egui::vec2(rect.width() - 24.0, 30.0));
    let bw = foot.width() / 2.0 - 2.0;
    let open_r = Rect::from_min_size(foot.min, egui::vec2(bw, 30.0));
    let del_r = Rect::from_min_size(egui::pos2(foot.left() + bw + 4.0, foot.top()), egui::vec2(bw, 30.0));
    if released(d, open_r) {
        emit(d, Action::OpenSelected { leaf: d.active_leaf });
    }
    if released(d, del_r) {
        emit(d, Action::DeleteSel { leaf: d.active_leaf });
    }
    pv_fade(p);
}

fn meta_row(p: &Painter, rect: Rect, y: &mut f32, key: &str, val: &str, t: Theme) {
    text(p, egui::pos2(rect.left() + 16.0, *y), Align2::LEFT_CENTER, key, 11.5, t.text_sub);
    let v = fit(p, val, 11.5, rect.width() - 108.0);
    text(p, egui::pos2(rect.right() - 16.0, *y), Align2::RIGHT_CENTER, &v, 11.5, t.text);
    *y += 22.0;
}

// ---------------------------------------------------------------------------
// status bar
// ---------------------------------------------------------------------------

/// 真实进程工作集（RAM）。旧的「图标 KB · 预览 KB」只是纹理缓存的估算
/// 字节，与任务管理器看到的内存无关，读数因此长期偏低且不可核对。
fn process_working_set() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut c,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        if ok != 0 { return c.WorkingSetSize as u64; }
    }
    0
}

fn status_memory_text(d: &Draw) -> String {
    let cache = (d.icons.used_bytes() + d.previews.used_bytes()) as u64;
    let ws = process_working_set();
    if ws > 0 {
        format!("内存 {} · 缓存 {}",
                crate::loader::format_size(ws), crate::loader::format_size(cache))
    } else {
        format!("缓存 {}", crate::loader::format_size(cache))
    }
}

/// 键位提示的一行：显示文案 + 键位 + 可执行的命令下标（`None` = 纯说明，
/// 比如「Esc 取消拖拽」这种没有对应 `Cmd` 的临时手势）。
type HintRow = (String, String, Option<usize>);

/// 往提示表里追加一个可重映射命令。没有绑定的命令不出现——提示上写一个
/// 空键位只会让人以为坏了。
fn push_cmd_hint(rows: &mut Vec<HintRow>, d: &Draw, label: &str, cmd: Cmd) {
    let chord = d.shortcuts.label(cmd);
    if !chord.is_empty() { rows.push((label.to_owned(), chord, Some(cmd.index()))); }
}

fn push_literal_hint(rows: &mut Vec<HintRow>, label: &str, chord: &str) {
    rows.push((label.to_owned(), chord.to_owned(), None));
}

/// 键位提示取的场景。判定顺序就是优先级：编辑态 > 手势 > 列表。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HintScene {
    Rename,
    AddressEdit,
    SearchFocus,
    SplitDrag,
    FileDrag,
    List,
}

/// 纯判定：谁在占用键盘。抽出来是为了让优先级可以被单测钉住——改名时
/// Enter 是「确认」，绝不能再提示「打开选中项」。
fn hint_scene(renaming: bool, address_editing: bool, search_focused: bool,
              split_drag: bool, file_drag: bool) -> HintScene {
    if renaming { HintScene::Rename }
    else if address_editing { HintScene::AddressEdit }
    else if search_focused { HintScene::SearchFocus }
    else if split_drag { HintScene::SplitDrag }
    else if file_drag { HintScene::FileDrag }
    else { HintScene::List }
}

/// 当前场景可用的键位，按「最常用 / 最贴切」排序。状态栏只取前两条，
/// 点开菜单列出全部。
fn status_hint_rows(d: &Draw, sel: usize) -> Vec<HintRow> {
    let mut r: Vec<HintRow> = Vec::new();
    let scene = hint_scene(
        d.rename.is_some(),
        d.address_editing,
        d.ctx.memory(|m| m.focused() == Some(Id::new("zf-search-box"))),
        d.press.split_drag.is_some(),
        d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false),
    );
    match scene {
        HintScene::Rename => {
            push_literal_hint(&mut r, "确认改名", "Enter");
            push_literal_hint(&mut r, "取消改名", "Esc");
            return r;
        }
        HintScene::AddressEdit => {
            push_literal_hint(&mut r, "跳转到输入位置", "Enter");
            push_literal_hint(&mut r, "取消编辑", "Esc");
            return r;
        }
        HintScene::SearchFocus => {
            push_literal_hint(&mut r, "退出搜索框", "Esc");
            push_cmd_hint(&mut r, d, "打开选中项", Cmd::OpenSelected);
            push_cmd_hint(&mut r, d, "定位到地址栏", Cmd::FocusAddress);
            return r;
        }
        HintScene::SplitDrag => {
            push_literal_hint(&mut r, "取消分屏", "Esc / 左键");
            return r;
        }
        HintScene::FileDrag => {
            push_literal_hint(&mut r, "取消拖拽", "Esc");
            push_literal_hint(&mut r, "复制而非移动", "按住 Ctrl");
            return r;
        }
        HintScene::List => {}
    }
    if sel > 0 {
        push_cmd_hint(&mut r, d, "打开选中项", Cmd::OpenSelected);
        push_cmd_hint(&mut r, d, "重命名", Cmd::RenameStart);
        push_cmd_hint(&mut r, d, "复制", Cmd::CopySel);
        push_cmd_hint(&mut r, d, "剪切", Cmd::CutSel);
        push_cmd_hint(&mut r, d, "删除到回收站", Cmd::DeleteSel);
        push_cmd_hint(&mut r, d, "复制路径", Cmd::CopyPath);
        push_cmd_hint(&mut r, d, "打开方式", Cmd::OpenWith);
    }
    if !d.clipboard.paths.is_empty() {
        push_cmd_hint(&mut r, d, "粘贴", Cmd::Paste);
    }
    if sel == 0 {
        push_cmd_hint(&mut r, d, "搜索", Cmd::FocusSearch);
        push_cmd_hint(&mut r, d, "新建文件夹", Cmd::NewFolder);
        push_cmd_hint(&mut r, d, "刷新", Cmd::Refresh);
    }
    push_cmd_hint(&mut r, d, "全选", Cmd::SelectAll);
    push_cmd_hint(&mut r, d, "定位到地址栏", Cmd::FocusAddress);
    push_cmd_hint(&mut r, d, "新建标签页", Cmd::NewTab);
    push_cmd_hint(&mut r, d, "关闭标签页", Cmd::CloseTab);
    push_cmd_hint(&mut r, d, "下一个标签页", Cmd::NextTab);
    push_cmd_hint(&mut r, d, "上一个标签页", Cmd::PrevTab);
    push_cmd_hint(&mut r, d, "详细信息视图", Cmd::ViewDetails);
    push_cmd_hint(&mut r, d, "预览窗格", Cmd::TogglePreview);
    push_cmd_hint(&mut r, d, "显示隐藏的项目", Cmd::ToggleHidden);
    push_cmd_hint(&mut r, d, "显示受保护的隐藏文件", Cmd::ToggleProtected);
    push_cmd_hint(&mut r, d, "打开设置", Cmd::OpenSettings);
    push_cmd_hint(&mut r, d, "退出", Cmd::Quit);
    r
}

/// 状态栏中间的通知槽。更新提示优先于一次性复制反馈；两者共用同一块
/// 居中区域，避免像旧版 `copied_flash` 那样写死 left+250 后与两侧信息重叠。
fn draw_status_notification(
    d: &mut Draw, ui: &Ui, rect: Rect, left_end: f32, right_start: f32,
) {
    let p = ui.painter();
    let t = d.theme;
    let avail = right_start - left_end;
    if avail < 92.0 { return; }
    let h = (rect.height() - 6.0).max(14.0);
    let y = rect.top() + 3.0;

    if let Some(msg) = crate::notify::update_notice() {
        let pad = 8.0;
        let icon_w = 16.0;
        let gap = 6.0;
        let close_w = 16.0;
        let text_w = (avail - pad * 2.0 - icon_w - close_w - gap * 2.0).max(0.0);
        let label = fit(p, &msg, 11.0, text_w);
        let measured = width(p, &label, 11.0);
        let w = (pad * 2.0 + icon_w + gap + measured + gap + close_w).min(avail);
        let left = (rect.center().x - w * 0.5)
            .clamp(left_end, (right_start - w).max(left_end));
        let chip = Rect::from_min_size(egui::pos2(left, y), egui::vec2(w, h));
        p.rect_filled(chip, CornerRadius::same(5), anim::dim(t.accent, 0.16));
        p.rect_stroke(chip, CornerRadius::same(5),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.48)),
                      egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(
            egui::pos2(chip.left() + pad, chip.center().y - 7.0),
            egui::vec2(14.0, 14.0));
        mono_icon(d, p, MonoIcon::Info, ir, t.accent);
        text(p, egui::pos2(ir.right() + gap, chip.center().y),
             Align2::LEFT_CENTER, &label, 11.0, t.text);
        let cr = Rect::from_min_size(
            egui::pos2(chip.right() - pad - close_w, chip.center().y - 7.0),
            egui::vec2(14.0, 14.0));
        let close = ui.interact(cr, ui.id().with("status-update-dismiss"), Sense::click());
        let ch = anim::fade(d.ctx, "status-update-dismiss-h", close.hovered(), anim::HOVER);
        if ch > 0.001 {
            p.rect_filled(cr.expand(3.0), CornerRadius::same(4),
                          anim::dim(t.control_hover, ch));
        }
        mono_icon(d, p, MonoIcon::Dismiss, cr,
                  anim::mix(t.text_sub, t.text, ch));
        if released_r(d, &close) { crate::notify::dismiss_update(); }
        return;
    }

    // 复制类动作没有视觉结果，继续保留会淡出的状态反馈，只是把它收进同一个
    // 通知槽，不再固定在状态栏左侧某个像素位置。
    if let Some((msg, at)) = d.press.copied_flash.clone() {
        let age = at.elapsed().as_secs_f32();
        if age > 2.6 {
            d.press.copied_flash = None;
        } else {
            let a = ((2.6 - age) / 0.6).clamp(0.0, 1.0);
            let tw = width(p, &msg, 11.5).min(460.0).min(avail - 20.0);
            let w = tw + 20.0;
            let left = (rect.center().x - w * 0.5)
                .clamp(left_end, (right_start - w).max(left_end));
            let chip = Rect::from_min_size(egui::pos2(left, y), egui::vec2(w, h));
            p.rect_filled(chip, CornerRadius::same(5), anim::dim(t.accent, 0.16 * a));
            text(p, chip.center(), Align2::CENTER_CENTER,
                 &fit(p, &msg, 11.5, tw), 11.5, anim::dim(t.accent, a));
            d.ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

/// 状态栏用的硬盘信息精简版：`容量 · 通道 · 实测 N MB/s`。
///
/// 刻意**不含**形态与连接方式（属性页 `disk_line` 才给全量），状态栏右侧簇
/// 已经很挤，一行只留「多大 · 什么通道 · 多快」这三个最想一眼看到的量。
/// 速度未测完就整段省略，不写「—」占位。
fn status_disk_text(info: &crate::diskinfo::DiskInfo) -> String {
    let speed = match info.seq_read_mbps {
        Some(v) => format!(" · 实测 {v} MB/s"),
        None => String::new(),
    };
    format!("{} · {}{}", crate::loader::format_size(info.capacity), info.channel, speed)
}

/// 左侧计数文字到硬盘信息之间的间隔。
const STATUS_DISK_GAP: f32 = 18.0;
/// 硬盘信息之后到通知槽 / 右侧簇之间的间隔。
const STATUS_DISK_TAIL: f32 = 14.0;
/// 可用宽度低于这个值就整段不画：宁可没有，也不能截成「954 GB…」这种
/// 只剩容量、还挤掉通知槽的残句。
const STATUS_DISK_MIN_W: f32 = 90.0;

/// 状态栏左侧还剩多少宽度可以给硬盘信息。
///
/// `left_end` 是左侧计数文字的右边界，`right_start` 是右侧簇 / 通知槽的
/// 左边界；两者之间就是空隙。空隙先扣掉硬盘信息自己的两个间隔，有通知待
/// 显示时再让出通知槽的最小宽度（`draw_status_notification` 的 92 门槛 +
/// 间隔），剩下的才是文字预算——负数代表「一格都没有」。
fn status_disk_avail(left_end: f32, right_start: f32, notify_pending: bool) -> f32 {
    let reserve = if notify_pending { 92.0 + 12.0 } else { 0.0 };
    right_start - left_end - STATUS_DISK_GAP - STATUS_DISK_TAIL - reserve
}

/// 索引截断提示与前一段文字之间的间隔。
const STATUS_INDEX_TRUNC_GAP: f32 = 18.0;
/// 索引截断提示之后到下一段（硬盘信息 / 通知槽）之间的间隔。
const STATUS_INDEX_TRUNC_TAIL: f32 = 14.0;
/// 可用宽度低于这个值就整段不画：截成「索引状态只覆…」没有任何信息量，
/// 还会白白挤掉硬盘信息与通知槽。
const STATUS_INDEX_TRUNC_MIN_W: f32 = 120.0;

fn draw_status(d: &mut Draw, ui: &Ui, tree: &Node) {
    let t = d.theme;
    let tab = tree.pane(d.active_leaf).map(|x| x.tab());
    let in_settings = tab.map(|x| is_settings(&x.path)).unwrap_or(false);
    let full = ui.max_rect();
    let rect = chrome_content_rect(full, in_settings);
    let p = ui.painter();
    hline(p, rect.left(), rect.right(), rect.top() + 0.5, t.border);
    let mask = chrome_mask_for_active(d, tree);
    // 任务管理器是独立工具页：状态栏显示采样概况，绝不能沿用阅读器的
    // 「文档阅读器 · 插件接管」文案（那是 host_chrome 另一条规则专用）。
    if tab.map(|x| is_tasks(&x.path)).unwrap_or(false) {
        let info = match crate::procman::snapshot() {
            Some(s) => format!("任务管理器  ·  {} 个进程  ·  CPU {:.1}%  ·  后台采样",
                               s.procs.len(), s.total_cpu),
            None => "任务管理器  ·  正在采样…".to_owned(),
        };
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y),
             Align2::LEFT_CENTER, &info, 11.0, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y),
             Align2::RIGHT_CENTER, "系统监控", 10.5, t.text_faint);
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, &info, 11.0) + 12.0,
            rect.right() - 14.0 - width(p, "系统监控", 10.5) - 12.0);
        return;
    }
    // 插件页面不显示「N 个项目 / 已选中 N 项」这类文件夹信息，
    // 也不显示视图切换与缩放滑块（它们只影响文件夹呈现方式）。
    if mask.hides(zenfile_core::plugins::ChromePart::StatusCounts) {
        let (body, enc) = if let Some(e) = d.reader_edit.as_ref() {
            (e.text.as_str(), e.enc.clone())
        } else if let Some(doc) = d.reader_doc.as_ref() {
            (doc.text.as_str(), doc.enc.clone())
        } else { ("", String::new()) };
        let lines = body.split('\n').count();
        let chars = body.chars().count();
        let mut s = format!("{lines} 行  ·  {chars} 字符");
        if !enc.is_empty() { s.push_str(&format!("  ·  {enc}")); }
        if let Some(e) = d.reader_edit.as_ref() {
            s.push_str(match e.state {
                crate::app::SaveState::Pending => "  ·  待保存",
                crate::app::SaveState::Saved => "  ·  已保存",
                crate::app::SaveState::Failed => "  ·  保存失败",
                crate::app::SaveState::Idle => "  ·  实时保存",
            });
        }
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y),
             Align2::LEFT_CENTER, &s, 11.0, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y),
             Align2::RIGHT_CENTER, "文档阅读器 · 插件接管", 10.5, t.text_faint);
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, &s, 11.0) + 12.0,
            rect.right() - 14.0 - width(p, "文档阅读器 · 插件接管", 10.5) - 12.0);
        return;
    }
    // The status bar drops explorer counters and view controls on settings.
    if tab.map(|x| is_settings(&x.path)).unwrap_or(false) {
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER,
             concat!("设置  ·  ZenFile ", env!("CARGO_PKG_VERSION")), 11.5, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER,
             "有界流式数据层 · 4 个组件", 10.5, t.text_faint);
        let right_label = "有界流式数据层 · 4 个组件";
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, concat!("设置  ·  ZenFile ", env!("CARGO_PKG_VERSION")), 11.5) + 12.0,
            rect.right() - 14.0 - width(p, right_label, 10.5) - 12.0);
        return;
    }
    let total = tab.map(|x| x.view.visible.len()).unwrap_or(0);
    let sel = tab.map(|x| x.view.selection.len()).unwrap_or(0);
    let mut s = if d.picker_mode {
        "选择文件模式 · 双击文件即返回给调用程序".to_owned()
    } else { format!("{total} 个项目") };
    if sel > 0 { s.push_str(&format!("   已选中 {sel} 项")); }
    if tab.map(|x| x.view.truncated).unwrap_or(false) {
        s.push_str(&format!("   · 已达有界上限 {} 项", MAX_ENTRIES));
    }
    if let Some(e) = tab.and_then(|x| x.view.error.as_ref()) { s.push_str(&format!("   · {e}")); }
    let count_pulse = anim::pulse(d.ctx, "status-count", (total, sel), anim::NORMAL);
    text(p, egui::pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, &s, 11.5,
         anim::mix(t.text_sub, t.accent, count_pulse * 0.75));

    // 右侧簇（自右向左）：缩放滑块 → 百分比 → 视图按钮+模式名 → 键位提示
    // → 内存/缓存。键位提示属于「当前场景能按什么」，排在资源读数之前，
    // 内存/缓存因此整体左移。
    let mem = status_memory_text(d);
    let hints: Vec<HintRow> = status_hint_rows(d, sel).into_iter().take(2).collect();
    let hints_w = status_hints_width(p, &hints);

    let mut left_end = rect.left() + 14.0 + width(p, &s, 11.5) + 12.0;
    let right_start = if mask.hides(zenfile_core::plugins::ChromePart::StatusViewControls) {
        rect.right() - 14.0
    } else {
        // 右侧簇自右向左的真实占位（与下面的绘制共用同一串常数）：
        // 收尾 6 + 滑块 112 + 6 + 百分比 42 + 视图按钮与模式名 30 + 模式名宽
        // + 键位提示簇 + 内存文本 + 收尾 12。
        let name_w = tab.map(|x| x.view_mode.label())
            .map(|l| width(p, l, 10.5)).unwrap_or(0.0);
        rect.right() - 6.0 - 112.0 - 6.0 - 42.0 - 30.0 - name_w
            - hints_w - width(p, &mem, 10.5) - 12.0
    };

    // 索引截断提示（非阻塞）：当前可见目录的索引状态只覆盖前 N 项时，在左侧
    // 计数之后补一句说明。它与「大小」列的条无关（那一列照旧只画已有条目，
    // 缺的部分按「未收录」处理），所以做成淡入淡出的一行小字 —— 既不是错误色，
    // 也不弹窗、不打断操作。
    //
    // 宽度规则与硬盘信息同一套：有通知待显示时先让出通知槽，放不下就整段不画，
    // 绝不挤掉通知槽和右侧簇。
    let notify_pending = crate::notify::update_notice().is_some()
        || d.press.copied_flash.is_some();
    let trunc_a = anim::fade(d.ctx, "status-index-trunc", d.index_trunc_fresh, anim::SLOW);
    if trunc_a > 0.002 && !d.index_trunc_note.is_empty() {
        let avail = right_start - left_end - STATUS_INDEX_TRUNC_GAP - STATUS_INDEX_TRUNC_TAIL
            - if notify_pending { 92.0 + 12.0 } else { 0.0 };
        if avail >= STATUS_INDEX_TRUNC_MIN_W {
            let x = left_end + STATUS_INDEX_TRUNC_GAP;
            let shown = fit(p, d.index_trunc_note, 10.5, avail);
            // 淡入淡出直接乘在文字色上（faint → sub），不会在状态栏里跳成
            // 「一条硬边界」。
            text(p, egui::pos2(x, rect.center().y), Align2::LEFT_CENTER,
                 &shown, 10.5,
                 anim::dim(anim::mix(t.text_faint, t.text_sub, trunc_a), trunc_a));
            left_end = x + width(p, &shown, 10.5) + STATUS_INDEX_TRUNC_TAIL;
        }
    }

    // 硬盘信息：只读缓存，仅「当前标签位于驱动器根 + 已采集到」时出现。
    // 位置在左侧计数之后、通知槽之前，`left_end` 随文字宽度一起推后，
    // 通知槽与右侧簇因此永远不会被压到。
    let disk_text = tab.map(|x| x.path.clone())
        .filter(|x| zenfile_core::model::is_drive_root(x))
        .and_then(|x| crate::diskinfo::cached(&x))
        .map(|info| status_disk_text(&info));
    // 窄窗口处理：
    // 1. 先扣掉自身两侧间隔；有通知待显示时再让出通知槽的最小宽度，
    //    否则中等宽度的窗口里硬盘信息会把「已复制 / 有更新」这类瞬时
    //    反馈整个挤没。
    // 2. 剩余可用宽度低于 STATUS_DISK_MIN_W 就整段不画——只截成
    //    「954 GB…」这种残句毫无信息量。
    // 3. 够宽但文字放不下时用 fit() 加省略号截断。
    // 由于文字右边界被夹在 `disk_avail` 内，它永远碰不到右侧簇。
    // （`notify_pending` 已在更上面的索引截断提示那段算好，两段共用同一个
    // 「通知槽要让出多少」的判断，不会各自让一次 / 都不让。）
    let disk_avail = status_disk_avail(left_end, right_start, notify_pending);
    let disk_ok = disk_text.is_some() && disk_avail >= STATUS_DISK_MIN_W;
    // 每帧都喂一次（含 `false`）：离开驱动器根时状态自然回落到 0，
    // 下次再进根目录就能重播淡入，而不是凭空闪出来。
    let disk_a = anim::fade(d.ctx, "status-disk", disk_ok, anim::NORMAL);
    if let (true, Some(dt)) = (disk_ok, &disk_text) {
        let x = left_end + STATUS_DISK_GAP;
        let shown = fit(p, dt, 10.5, disk_avail);
        text(p, egui::pos2(x, rect.center().y), Align2::LEFT_CENTER, &shown, 10.5,
             anim::dim(anim::mix(t.text_faint, t.text_sub, disk_a), disk_a));
        left_end = x + width(p, &shown, 10.5) + STATUS_DISK_TAIL;
    }
    draw_status_notification(d, ui, rect, left_end, right_start);

    // 插件可单独要求隐藏「改变文件夹呈现方式」的控件。
    if mask.hides(zenfile_core::plugins::ChromePart::StatusViewControls) {
        return;
    }
    // Right cluster, laid out LEFT -> RIGHT: budget readout, icon toggle,
    // view switcher, percentage, zoom slider (slider now sits at the far right).
    let z = d.cfg.zoom;
    let za = anim::number(d.ctx, "status-zoom", z, anim::NORMAL);
    let mut x = rect.right() - 6.0;

    // 1) Zoom slider occupies the far right.
    let sw = 112.0;
    let sr = Rect::from_min_size(egui::pos2(x - sw, rect.top()), egui::vec2(sw, STATUS_H));
    x -= sw;
    let minus_r = Rect::from_min_size(egui::pos2(sr.left(), sr.top() + 4.0), egui::vec2(16.0, STATUS_H - 8.0));
    let plus_r = Rect::from_min_size(egui::pos2(sr.right() - 16.0, sr.top() + 4.0), egui::vec2(16.0, STATUS_H - 8.0));
    let mr = ui.interact(minus_r, ui.id().with("zoom-minus"), Sense::click());
    let pr = ui.interact(plus_r, ui.id().with("zoom-plus"), Sense::click());
    let mh = anim::fade(d.ctx, "zoom-minus-h", mr.hovered(), anim::HOVER);
    let ph = anim::fade(d.ctx, "zoom-plus-h", pr.hovered(), anim::HOVER);
    if mh > 0.001 { p.rect_filled(minus_r, CornerRadius::same(3), anim::dim(t.control_hover, mh)); }
    if ph > 0.001 { p.rect_filled(plus_r, CornerRadius::same(3), anim::dim(t.control_hover, ph)); }
    let mir = Rect::from_min_size(egui::pos2(minus_r.center().x - 5.0, minus_r.center().y - 5.0),
                                  egui::vec2(10.0, 10.0));
    let pir = Rect::from_min_size(egui::pos2(plus_r.center().x - 5.0, plus_r.center().y - 5.0),
                                  egui::vec2(10.0, 10.0));
    mono_icon(d, p, MonoIcon::Subtract, mir, anim::mix(t.text_sub, t.text, mh));
    mono_icon(d, p, MonoIcon::Add, pir, anim::mix(t.text_sub, t.text, ph));
    if released_r(d, &mr) { emit(d, Action::SetZoom(snap_zoom(z - 0.1))); }
    if released_r(d, &pr) { emit(d, Action::SetZoom(snap_zoom(z + 0.1))); }
    let track = Rect::from_min_size(
        egui::pos2(sr.left() + 20.0, sr.center().y - 1.5),
        egui::vec2(sr.width() - 40.0, 3.0),
    );
    let frac = ((za - 0.7) / 1.3).clamp(0.0, 1.0);
    p.rect_filled(track, CornerRadius::same(2), t.control_border);
    p.rect_filled(
        Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
        CornerRadius::same(2), t.accent,
    );
    // 100% confirmation tick.
    let tick_x = track.left() + track.width() * ((1.0 - 0.7) / 1.3);
    p.line_segment(
        [egui::pos2(tick_x, sr.center().y - 7.0), egui::pos2(tick_x, sr.center().y + 7.0)],
        Stroke::new(1.0_f32, t.text_faint),
    );
    let knob = Rect::from_min_size(
        egui::pos2(track.left() + track.width() * frac - 2.0, sr.center().y - 5.0),
        egui::vec2(4.0, 10.0),
    );
    p.rect_filled(knob, CornerRadius::same(2), t.accent);
    let hit = track.expand2(egui::vec2(3.0, 10.0));
    let slider = ui.interact(hit, ui.id().with("zoom-track"), Sense::click_and_drag());
    let drag_live = slider.dragged();
    let released_here = released(d, hit);
    if drag_live || released_here {
        if let Some(pos) = ui.ctx().input(|i| i.pointer.latest_pos()) {
            let v = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            let raw = 0.7 + v * 1.3;
            emit(d, Action::SetZoom(if released_here { snap_zoom(raw) } else { raw }));
        }
    }

    // 2) Percentage, immediately to the left of the slider.
    x -= 6.0;
    let pct = (za * 100.0).round() as i32;
    let pop = anim::pulse(d.ctx, "status-pct", pct, anim::NORMAL);
    text(p, egui::pos2(x, rect.center().y), Align2::RIGHT_CENTER,
         &format!("{pct}%"), 10.5, anim::mix(t.text_sub, t.accent, pop * 0.8));
    x -= 42.0;

    // 3) 视图切换：八种布局放不进状态栏，改成单按钮弹出「查看」菜单，
    //    按钮图标反映当前模式所属的家族（网格 / 列表 / 详细信息）。
    let current = tab.map(|x| x.view_mode).unwrap_or(ViewMode::Details);
    let (cur_icon, cur_key) = if current.is_grid() {
        (MonoIcon::Grid, "st-view-grid")
    } else if current.is_details() {
        (MonoIcon::AppsListDetail, "st-view-details")
    } else {
        (MonoIcon::AppsList, "st-view-list")
    };
    let r = Rect::from_min_size(egui::pos2(x - 24.0, rect.top() + 3.0),
                                egui::vec2(24.0, STATUS_H - 6.0));
    let resp = ui.interact(r, ui.id().with("st-view"), Sense::click());
    let hv = anim::fade(d.ctx, "st-view-hover", resp.hovered(), anim::HOVER);
    if hv > 0.001 { p.rect_filled(r, CornerRadius::same(4), anim::dim(t.control_hover, hv)); }
    let ir = Rect::from_min_size(egui::pos2(r.center().x - 7.0, r.center().y - 7.0),
                                 egui::vec2(14.0, 14.0));
    mono_icon(d, p, cur_icon, ir, anim::mix(t.text_sub, t.text, hv));
    if released_r(d, &resp) {
        open_menu(d, MenuId::View, egui::pos2(r.left(), rect.top() - 4.0));
    }
    let _ = cur_key;
    // 当前模式名放在按钮左侧，一眼看出用的是哪种布局。
    let name_w = width(p, current.label(), 10.5);
    text(p, egui::pos2(x - 30.0, rect.center().y), Align2::RIGHT_CENTER,
         current.label(), 10.5, t.text_sub);
    x -= 30.0 + name_w;

    // 5) 键位提示（最多两条，点击打开全部可用项）。放在内存/缓存右侧。
    draw_status_hint_chips(d, ui, &hints, x, rect, sel);

    // 6) Real process memory + explicit cache budget (two different things).
    text(p, egui::pos2(x - hints_w, rect.center().y), Align2::RIGHT_CENTER,
         &mem, 10.5, t.text_faint);
}

/// 键位提示簇的总宽度（含描边留白与簇尾到内存文本的间隔），供中间通知区
/// 与内存读数让位。几何与 `draw_status_hint_chips` 共用同一份定义。
fn status_hints_width(p: &Painter, hints: &[HintRow]) -> f32 {
    if hints.is_empty() { return 0.0; }
    let inner: f32 = hints.iter().map(|h| hint_chip_width(p, h)).sum::<f32>()
        + HINT_GAP * (hints.len() as f32 - 1.0);
    inner + HINT_PAD * 2.0 + HINT_TAIL
}

/// 提示簇内部：胶囊与文案之间的间距。
const HINT_KEY_GAP: f32 = 6.0;
/// 相邻两条提示之间的间距。
const HINT_GAP: f32 = 8.0;
/// 提示簇左右的内缩（悬停高亮底与胶囊之间要留一点边）。
const HINT_PAD: f32 = 4.0;
/// 提示簇右侧到下一块内容（内存读数）的间隔。
const HINT_TAIL: f32 = 6.0;

/// 一个键位提示块的宽度：键位胶囊 + 间距 + 文案。
fn hint_chip_width(p: &Painter, h: &HintRow) -> f32 {
    width(p, &h.1, 10.0) + 10.0 + HINT_KEY_GAP + width(p, &h.0, 10.5)
}

/// 状态栏右侧的键位提示：最多两条，`x` 是这条提示簇的右边界（自右向左排）。
/// 整簇可点击——点任意一条都会弹出「当前可用快捷键」菜单，不会直接执行，
/// 避免在状态栏上误触一个破坏性命令。
fn draw_status_hint_chips(d: &mut Draw, ui: &Ui, hints: &[HintRow], x: f32,
                          rect: Rect, sel: usize) {
    if hints.is_empty() { return; }
    let t = d.theme;
    let p = ui.painter();
    let total_w = status_hints_width(p, hints);
    let cluster = Rect::from_min_size(
        egui::pos2(x - total_w, rect.top()),
        egui::vec2(total_w - HINT_TAIL, STATUS_H));
    let resp = ui.interact(cluster, ui.id().with("status-hints"), Sense::click());
    let hv = anim::fade(d.ctx, "status-hints-h", resp.hovered(), anim::HOVER);
    if hv > 0.001 {
        p.rect_filled(cluster.shrink2(egui::vec2(1.0, 3.0)), CornerRadius::same(4),
                      anim::dim(t.control_hover, hv * 0.8));
    }
    let mut cx = x - HINT_TAIL - HINT_PAD;
    // 正序：`hints[0]` 是最常用的一条，落在最右侧，视线最先扫到。
    for h in hints.iter() {
        let label_w = width(p, &h.0, 10.5);
        let key_w = width(p, &h.1, 10.0) + 10.0;
        let w = key_w + HINT_KEY_GAP + label_w;
        cx -= w;
        // 键位胶囊：与菜单里的快捷键提示同一视觉语言（浅底 + 细描边）。
        let cap = Rect::from_min_size(
            egui::pos2(cx, rect.center().y - 8.0), egui::vec2(key_w, 16.0));
        p.rect_filled(cap, CornerRadius::same(3),
                      anim::mix(t.control_bg, t.accent, 0.10 + hv * 0.10));
        p.rect_stroke(cap, CornerRadius::same(3),
                      Stroke::new(1.0_f32, anim::dim(t.control_border, 0.9)),
                      egui::StrokeKind::Inside);
        text(p, cap.center(), Align2::CENTER_CENTER, &h.1, 10.0,
             anim::mix(t.text_faint, t.text, hv));
        text(p, egui::pos2(cap.right() + HINT_KEY_GAP, rect.center().y), Align2::LEFT_CENTER,
             &h.0, 10.5, anim::mix(t.text_sub, t.text, hv));
        cx -= HINT_GAP;
    }
    if released_r(d, &resp) {
        let snapshot: Vec<HintRow> = status_hint_rows(d, sel);
        d.press.status_hints = snapshot;
        open_menu(d, MenuId::Keys, egui::pos2(cluster.left(), rect.top() - 4.0));
    }
}

/// Compact choice chip used inside the advanced-search panel.
fn search_chip(d: &mut Draw, ui: &mut Ui, r: Rect, label: &str, active: bool, action: Action) {
    let resp = ui.interact(r, ui.id().with(("sr-chip", label)), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let hv = anim::fade(d.ctx, ("sr-chip-h", label), resp.hovered(), anim::HOVER);
    let a = anim::fade(d.ctx, ("sr-chip-a", label), active, anim::NORMAL);
    let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv * (1.0 - a)), t.accent, a);
    p.rect_filled(r, CornerRadius::same(5), bg);
    text(p, r.center(), Align2::CENTER_CENTER, label, 10.5,
         anim::mix(t.text, t.on_accent, a));
    if released_r(d, &resp) { emit(d, action); }
}

/// Fixed-size native dialogs live in `ui::dialogs`; these wrappers keep the
/// shell frame's draw order unchanged.
fn draw_properties_window(d: &mut Draw, ctx: &Context) {
    dialogs::draw_properties_window(d, ctx);
}

fn draw_operations_window(d: &mut Draw, ctx: &Context) {
    dialogs::draw_operations_window(d, ctx);
}

/// 主窗口内的模态确认卡片：遮罩 + 居中卡片，和「打开方式」共用一套
/// 命中判定（绕开 clicks_blocked，否则模态自身也点不动）。
fn confirm_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
                  label: &str, danger: bool, key: &str) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("zf-confirm-btn", key)), Sense::click());
    let hov = anim::fade(d.ctx, ("zf-confirm-h", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("zf-confirm-p", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if danger {
        anim::mix(anim::dim(t.danger, 0.88), Color32::WHITE, hov * 0.12)
    } else {
        anim::mix(t.control_bg, t.control_hover, hov)
    };
    p.rect_filled(rr, CornerRadius::same(6), bg);
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if danger { t.danger } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if danger { t.on_accent } else { t.text });
    ow_click(d, r)
}

fn draw_confirm(d: &mut Draw, ctx: &Context) {
    let Some(kind) = d.confirm else { return; };
    match kind {
        crate::app::ConfirmKind::FolderOpenVerb => {
            draw_confirm_folder_verb(d, ctx);
            return;
        }
        crate::app::ConfirmKind::RecyclePurge { .. } => {
            draw_confirm_recycle_purge(d, ctx);
            return;
        }
        crate::app::ConfirmKind::PasteConflict { .. } => {
            draw_confirm_paste_conflict(d, ctx);
            return;
        }
        crate::app::ConfirmKind::RecycleEmpty { .. } => {}
    }
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 430.0_f32.min(sr.width() - 40.0).max(320.0);
    let h = 208.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);

    let (count, total, _) = crate::recycle::summary();
    let leaf = match kind {
        crate::app::ConfirmKind::RecycleEmpty { leaf } => leaf,
        crate::app::ConfirmKind::FolderOpenVerb
        | crate::app::ConfirmKind::RecyclePurge { .. }
        | crate::app::ConfirmKind::PasteConflict { .. } => return,
    };
    let mut actions: Vec<Action> = Vec::new();

    let _ = egui::Area::new(Id::new("zf-confirm"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            // 危险图标徽标
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Delete,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "清空回收站？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "删除后将无法从回收站还原", 10.5, anim::dim(t.text_faint, a));

            let line1 = format!("将永久删除 {} 个项目，共 {}。",
                                count, crate::loader::format_size(total));
            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 52.0));
            p.rect_filled(body, CornerRadius::same(7),
                          anim::dim(t.control_bg, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 18.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &line1, 11.5, body.width() - 24.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 37.0),
                 Align2::LEFT_CENTER, "此操作无法撤销。", 11.0,
                 anim::dim(t.danger, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let ok_w = 108.0;
            let cancel_w = 84.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - ok_w, foot.top()),
                egui::vec2(ok_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(ok_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "cancel") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, ok_r, "清空回收站", true, "ok") {
                actions.push(Action::RecycleEmptyConfirm { leaf });
            }
            // 点卡片外的遮罩关闭。
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        actions.push(Action::RecycleEmptyConfirm { leaf });
    }
    for a in actions { emit(d, a); }
}

/// 回收站条目「永久删除」确认卡片。与「清空回收站」同一遮罩/卡片语言，
/// 只删选中的 n 项，按钮是「取消 / 永久删除」，Enter 即执行。
fn draw_confirm_recycle_purge(d: &mut Draw, ctx: &Context) {
    let Some(crate::app::ConfirmKind::RecyclePurge { leaf, n }) = d.confirm else { return; };
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 430.0_f32.min(sr.width() - 40.0).max(320.0);
    let h = 208.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);
    let mut actions: Vec<Action> = Vec::new();
    let _ = egui::Area::new(Id::new("zf-confirm"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Delete,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "要永久删除吗？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "项目将从回收站中直接移除", 10.5, anim::dim(t.text_faint, a));

            let line1 = if n == 1 {
                "将永久删除这 1 个项目。".to_string()
            } else {
                format!("将永久删除选中的 {} 个项目。", n)
            };
            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 52.0));
            p.rect_filled(body, CornerRadius::same(7),
                          anim::dim(t.control_bg, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 18.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &line1, 11.5, body.width() - 24.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 37.0),
                 Align2::LEFT_CENTER, "此操作无法撤销。", 11.0,
                 anim::dim(t.danger, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let ok_w = 108.0;
            let cancel_w = 84.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - ok_w, foot.top()),
                egui::vec2(ok_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(ok_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "cancel") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, ok_r, "永久删除", true, "ok") {
                actions.push(Action::RecyclePurgeConfirm { leaf });
            }
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        actions.push(Action::RecyclePurgeConfirm { leaf });
    }
    for a in actions { emit(d, a); }
}

