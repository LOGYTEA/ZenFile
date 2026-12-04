/// Expandable "This PC" parent node. Clicking the row opens the This PC page;
/// clicking the chevron only expands or collapses the drive list.
fn nav_pc_node(d: &mut Draw, ui: &mut Ui, active_path: &PathBuf) {
    let t = d.theme;
    let pc = this_pc_path();
    let leaf = d.active_leaf;
    let (alloc, _) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 10.0, 32.0), Sense::hover());
    let r = Rect::from_min_size(egui::pos2(alloc.left() + 5.0, alloc.top()),
                                egui::vec2(alloc.width(), alloc.height()));
    let row = ui.interact(r, ui.id().with("nav-thispc-row"), Sense::click());
    d.press.nav_targets.push((r, pc.clone()));
    let ch = Rect::from_min_size(egui::pos2(r.left() + 4.0, r.top() + 6.0), egui::vec2(20.0, 20.0));
    let chevron = ui.interact(ch, ui.id().with("nav-thispc-chevron"), Sense::click());
    let p = ui.painter();
    let act = anim::fade(d.ctx, "nav-pc-active", *active_path == pc, anim::NORMAL);
    let hov = anim::fade(d.ctx, "nav-pc-hover", row.hovered() || chevron.hovered(), anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0), egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    // One rotating chevron. Previously ChevronDown and ChevronRight were
    // painted on the same rect with complementary alphas; the quantised
    // alpha in `mono_icon` left BOTH visible, producing an overlapping
    // black arrow (the reported artifact).
    let cr = Rect::from_min_size(egui::pos2(ch.left() + 3.0, ch.top() + 3.0), egui::vec2(14.0, 14.0));
    let exp = anim::fade(d.ctx, "pc-expand", d.cfg.pc_expanded, anim::NORMAL);
    paint_chevron(p, cr, exp, anim::mix(t.text_sub, t.accent, hov * 0.5));
    let ir = Rect::from_min_size(egui::pos2(r.left() + 28.0, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    paint_icon(d, p, ColorIcon::ThisPc, ir);
    text(p, egui::pos2(r.left() + 54.0, r.center().y), Align2::LEFT_CENTER,
         "此电脑", 12.5, t.text);
    if released_r(d, &chevron) {
        emit(d, Action::TogglePcExpand);
    } else if released_r(d, &row) {
        emit(d, Action::Navigate { leaf, path: pc.clone() });
    }
    if secondary_r(d, &row) {
        // Virtual "This PC" path: the RM probe simply finds no holders, so
        // 解除占用 stays correctly disabled here.
        d.press.context_path = Some(pc);
        open_menu(d, MenuId::NavPane, egui::pos2(r.left(), r.bottom()));
    }
}

fn nav_item(
    d: &mut Draw, ui: &mut Ui, icon: ColorIcon, label: &str, path: &PathBuf,
    active_path: &PathBuf, indent: f32, key: &str, reveal: f32,
) {
    let t = d.theme;
    let (r0, _) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 10.0, 32.0 * reveal), Sense::hover());
    let r = Rect::from_min_size(egui::pos2(r0.left() + 5.0, r0.top()), egui::vec2(r0.width(), r0.height()));
    let resp = ui.interact(r, ui.id().with(key), Sense::click());
    if nav_path_is_dir(path) { d.press.nav_targets.push((r, path.clone())); }
    let is_active = path == active_path;
    let clipped = ui.painter().with_clip_rect(r);
    let p = &clipped;
    let act = anim::fade(d.ctx, ("nav-active", key), is_active, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("nav-hover", key), resp.hovered() && !is_active, anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0), egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    // 按下时图标轻微收缩：点导航项时有一点触感，而不是纯静态跳转。
    let down = resp.is_pointer_button_down_on();
    let press = anim::fade(d.ctx, ("nav-press", key), down, 0.08);
    let mut ir = Rect::from_min_size(
        egui::pos2(r.left() + 10.0 + indent, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    if press > 0.001 { ir = anim::scale(ir, 1.0 - 0.10 * press); }
    // 收藏区允许放文件：文件必须画它自己的系统图标（.lnk 就是它指向的东西），
    // 拿 `ColorIcon` 只会得到一个通用链接线稿。
    if nav_path_is_file(path) {
        let entry = Entry {
            name: label.to_owned(),
            path: path.clone(),
            is_dir: false,
            size: 0,
            modified: 0,
            kind: zenfile_core::model::classify(path, false),
            attributes: 0,
        };
        paint_entry_icon_sized(d, p, &entry, ir, thumb_px(ir.width()));
    } else {
        paint_icon(d, p, icon, ir);
    }
    let tx = r.left() + 36.0 + indent;
    let label = fit(p, label, 12.5, r.right() - tx - 8.0);
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER, &label, 12.5, anim::dim(t.text, reveal));
    if released_r(d, &resp) {
        if nav_path_is_file(path) {
            // 收藏区允许放文件：点它应该像双击那样打开，而不是「导航到文件」。
            // 必须走统一打开策略（始终使用此应用 → 阅读器 → 系统关联），
            // 否则会和文件列表里的双击行为不一致。
            emit(d, Action::OpenViaPolicy { path: path.clone() });
        } else {
            emit(d, Action::Navigate { leaf: d.active_leaf, path: path.clone() });
        }
    }
    if secondary_r(d, &resp) {
        d.press.context_path = Some(path.clone());
        open_menu(d, MenuId::NavPane, egui::pos2(r.left(), r.bottom()));
    }
}

/// 收藏项在导航窗格里的显示名：末段名字；驱动器根目录显示盘符。
fn favorite_label(path: &Path) -> String {
    if zenfile_core::model::is_drive_root(path) {
        return path.to_string_lossy().trim_end_matches('\\').to_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 标签页在分屏时的名字：`主栏名丨分栏名`。单窗格时就是它自己的名字。
///
/// 「主栏」是当前活动窗格，所以切换活动窗格后这个串自然变成新的组合——
/// 名字必须每帧按当前树重算，不能缓存进 `Tab.title`。
fn split_tab_title(main: &str, other: Option<&str>, leaf_count: usize) -> String {
    match other {
        Some(o) if leaf_count > 1 && !o.is_empty() => format!("{main}丨{o}"),
        _ => main.to_string(),
    }
}

// split tree + virtual file list
/// 窗格矩形过渡。首次见到的窗格（刚分出来的那一半）从目标矩形靠分栏线
/// 的那条边塌成一条窄缝，再在 0.20s 内长开；之后每帧按缓动逼近目标。
/// 分栏比例被拖动时也走这里，所以拖分栏线本身就是跟手的平滑过渡。
fn pane_rect_anim(d: &Draw, leaf: u64, target: Rect) -> (Rect, bool) {
    let id = Id::new(("zf-pane-rect", leaf));
    let prev: Option<Rect> = d.ctx.data(|m| m.get_temp(id));
    let from = match prev {
        Some(p) => p,
        // 新窗格：从「贴着目标某条边的一条细缝」长出来。水平分屏长在左右，
        // 竖分屏长在上下——按目标矩形的宽高比挑更合理的一边。
        None => {
            if target.width() >= target.height() {
                Rect::from_min_max(
                    egui::pos2(target.left(), target.top()),
                    egui::pos2(target.left() + 1.0, target.bottom()))
            } else {
                Rect::from_min_max(
                    egui::pos2(target.left(), target.top()),
                    egui::pos2(target.right(), target.top() + 1.0))
            }
        }
    };
    let (r, busy) = anim::number_rect(d.ctx, ("zf-pane-rect-a", leaf), from, target, 0.20);
    d.ctx.data_mut(|m| m.insert_temp(id, target));
    (r, busy)
}

fn draw_split(d: &mut Draw, ui: &mut Ui, node: &mut Node, rect: Rect) {
    match node {
        Node::Leaf(pane) => {
            // 窗格矩形过渡：新分出来的一半从「贴着分栏线的一条窄缝」长到
            // 目标矩形，关闭另一半时幸存者从中间摊开。用按 leaf id 缓存的
            // 上一帧矩形做起点，一次过渡结束即收敛（不再请求重绘）。
            let id = pane.id;
            let (r, busy) = pane_rect_anim(d, id, rect);
            if busy { d.ctx.request_repaint(); }
            draw_leaf(d, ui, pane, r);
        }
        Node::Split { axis, ratio, a, b } => {
            let mut ids = Vec::new();
            a.leaf_ids(&mut ids);
            let sid = ids.first().copied().unwrap_or(0);
            let (ra, rb, sash) = match axis {
                Axis::Horizontal => {
                    let x = rect.left() + rect.width() * ratio.clamp(0.16, 0.84);
                    (
                        Rect::from_min_max(rect.min, egui::pos2(x - SASH_W / 2.0, rect.bottom())),
                        Rect::from_min_max(egui::pos2(x + SASH_W / 2.0, rect.top()), rect.max),
                        Rect::from_min_max(egui::pos2(x - SASH_W / 2.0, rect.top()), egui::pos2(x + SASH_W / 2.0, rect.bottom())),
                    )
                }
                Axis::Vertical => {
                    let y = rect.top() + rect.height() * ratio.clamp(0.16, 0.84);
                    (
                        Rect::from_min_max(rect.min, egui::pos2(rect.right(), y - SASH_W / 2.0)),
                        Rect::from_min_max(egui::pos2(rect.left(), y + SASH_W / 2.0), rect.max),
                        Rect::from_min_max(egui::pos2(rect.left(), y - SASH_W / 2.0), egui::pos2(rect.right(), y + SASH_W / 2.0)),
                    )
                }
            };
            // 分栏线登记为分界条，框选手势让开并沿拖动方向放宽 2pt。
            let grow = if *axis == Axis::Horizontal {
                egui::vec2(2.0, 0.0)
            } else {
                egui::vec2(0.0, 2.0)
            };
            d.press.sash_rects.push(sash.expand2(grow));
            let sash_resp = ui.interact(sash, ui.id().with(("sash", sid)), Sense::click_and_drag());
            // 拖动状态以「按下点落在分栏条上」为准：指针拖远之后
            // `hovered()` 为 false，`dragged()` 也可能因 widget 每帧重建而丢。
            // 这里与 `sash_width` 用同一套 origin 判定，稳定可靠。
            let pressed_here = d.press.primary_origin
                .is_some_and(|o| sash.expand(2.0).contains(o));
            let dragging = sash_resp.dragged()
                || (pressed_here && d.ctx.input(|i| i.pointer.primary_down()));
            if sash_resp.dragged() {
                let delta = sash_resp.drag_delta();
                let change = if *axis == Axis::Horizontal { delta.x / rect.width() } else { delta.y / rect.height() };
                *ratio = (*ratio + change).clamp(0.16, 0.84);
            }
            draw_split(d, ui, a, ra);
            draw_split(d, ui, b, rb);
            ui.painter().rect_filled(sash, CornerRadius::ZERO, d.theme.list_bg);
            // 分栏线：悬停/拖动时由细线长成一根 accent 握把，拖动中再宽一点。
            // 之前只有颜色变化，6pt 的命中区看不出「这里能拖」。
            // 光标必须在两侧内容都画完之后再设：egui 取本帧最后一次
            // `set_cursor_icon`，列表/滚动区会把光标改回箭头。
            if sash_resp.hovered() || dragging {
                d.ctx.set_cursor_icon(if *axis == Axis::Horizontal {
                    egui::CursorIcon::ResizeHorizontal
                } else {
                    egui::CursorIcon::ResizeVertical
                });
            }
            let sh = anim::fade(d.ctx, ("sash-hover", sid),
                                sash_resp.hovered() || dragging, anim::HOVER);
            // 交换 / 分屏动作后分栏线闪一下，让「换了」这件事看得见。
            let flash = d.ctx.data(|m| m.get_temp::<Instant>(egui::Id::new("zf-swap-flash")))
                .map(|t| (1.0 - t.elapsed().as_secs_f32() / 0.40).clamp(0.0, 1.0))
                .unwrap_or(0.0);
            if flash > 0.0 { d.ctx.request_repaint(); }
            let grip = anim::fade(d.ctx, ("sash-grip", sid), dragging, anim::FAST);
            let line = anim::mix(d.theme.border, d.theme.accent, sh.max(flash));
            let thick = 1.0 + sh * 1.0 + grip * 1.5;
            if *axis == Axis::Horizontal {
                let cx = sash.center().x;
                // 悬停/拖动时在两侧各铺一层很淡的 accent 底，作为可拖握把。
                if sh > 0.001 {
                    ui.painter().rect_filled(
                        Rect::from_min_max(egui::pos2(cx - 1.0 - grip, sash.top()),
                                           egui::pos2(cx + 1.0 + grip, sash.bottom())),
                        CornerRadius::ZERO, anim::dim(d.theme.accent, sh * 0.10));
                }
                separator(ui.painter(), cx, sash.top(), sash.bottom(), line);
                if thick > 1.01 {
                    ui.painter().line_segment(
                        [egui::pos2(cx, sash.top()), egui::pos2(cx, sash.bottom())],
                        Stroke::new(thick, line));
                }
            } else {
                let cy = sash.center().y;
                if sh > 0.001 {
                    ui.painter().rect_filled(
                        Rect::from_min_max(egui::pos2(sash.left(), cy - 1.0 - grip),
                                           egui::pos2(sash.right(), cy + 1.0 + grip)),
                        CornerRadius::ZERO, anim::dim(d.theme.accent, sh * 0.10));
                }
                ui.painter().line_segment(
                    [egui::pos2(sash.left(), cy), egui::pos2(sash.right(), cy)],
                    Stroke::new(thick, line),
                );
            }
        }
    }
}

// settings tab

fn set_card(d: &mut Draw, p: &Painter, r: Rect, title: &str, icon: MonoIcon) {
    let t = d.theme;
    p.rect_filled(r, CornerRadius::same(8), t.control_bg);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.top() + 10.0), egui::vec2(18.0, 18.0));
    mono_icon(d, p, icon, ir, t.text_sub);
    text(p, egui::pos2(r.left() + 40.0, r.top() + 19.0), Align2::LEFT_CENTER,
         title, 12.5, t.text);
    p.line_segment(
        [egui::pos2(r.left() + 12.0, r.top() + 38.0), egui::pos2(r.right() - 12.0, r.top() + 38.0)],
        Stroke::new(1.0_f32, t.divider),
    );
}

/// 统一的开关配色：开启态用与主题协调的柔和强调色，避免亮蓝跳脱。
fn switch_on(t: Theme) -> Color32 { anim::mix(t.accent, t.chrome, 0.18) }

/// 下拉选项当前展开的控件标识（空串 = 全部收起）。
fn dropdown_current(d: &Draw) -> String {
    d.ctx.data(|m| m.get_temp::<String>(Id::new("zf-set-dropdown"))
        .unwrap_or_default())
}
fn dropdown_set(d: &Draw, key: &str) {
    let v = key.to_owned();
    d.ctx.data_mut(|m| m.insert_temp(Id::new("zf-set-dropdown"), v));
}

/// 设置下拉的完整菜单几何。最终状态的上边距和下边距相等：菜单中心与触发
/// 按钮中心重合，因此展开时视觉上是从按钮往上下两侧同时长出来。
fn dropdown_menu_rect(ph: Rect, full_h: f32) -> Rect {
    Rect::from_center_size(ph.center(), egui::vec2(ph.width(), full_h))
}

/// 动画中的外壳。高度从按钮中心向上下同步增长，宽度保持最终宽度不变；
/// 内容另用完整几何绘制并按裁剪边界露出，不会被压扁成半行。
fn dropdown_expand_rect(menu: Rect, anchor: Pos2, a: f32) -> Rect {
    let h = (menu.height() * a.clamp(0.0, 1.0)).max(1.0);
    Rect::from_center_size(
        egui::pos2(menu.center().x, anchor.y),
        egui::vec2(menu.width(), h),
    )
}

/// 外壳先展开一点，文字再淡入；关闭时严格反向，内容先消失、外壳后收拢。
fn dropdown_content_alpha(a: f32) -> f32 { ((a - 0.28) / 0.52).clamp(0.0, 1.0) }

/// 退场期间弹层与条目都要继续绘制直到动画归零，只是不再接收输入。
fn dropdown_items_visible(a: f32) -> bool { a > 0.001 }
fn dropdown_interactive(open: bool, a: f32) -> bool { open && a > 0.62 }

fn dropdown_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    key: &str, r: Rect, icon: MonoIcon, label: &str, desc: &str,
    current: &str, options: &[(String, bool)],
) -> Option<usize> {
    let t = d.theme;
    // 行卡片外框
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    row_lead_icon(d, p, r, icon, t.text);

    let ph_w = (r.width() * 0.40).clamp(112.0, 186.0);
    let ph = Rect::from_min_size(
        egui::pos2(r.right() - 14.0 - ph_w, r.center().y - 14.0),
        egui::vec2(ph_w, 28.0));
    row_text(p, r, label, desc, ph.left() - 6.0, t.text, t);

    let open = dropdown_current(d) == key;
    let ph_resp = ui.interact(ph, ui.id().with(("zf-dd-ph", key)), Sense::click());
    let ph_hover = ph_resp.hovered() || open;
    let hv = anim::fade(d.ctx, ("zf-dd-ph-h", key), ph_hover, anim::HOVER);
    p.rect_filled(ph, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.accent, 0.20 * hv));
    p.rect_stroke(ph, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if open { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, egui::pos2(ph.left() + 10.0, ph.center().y), Align2::LEFT_CENTER,
         &fit(p, current, 11.0, ph.width() - 30.0), 11.0, t.text);
    let cr = Rect::from_min_size(
        egui::pos2(ph.right() - 20.0, ph.center().y - 7.0), egui::vec2(14.0, 14.0));
    mono_icon(d, p, MonoIcon::ChevronDown, cr, t.text_sub);
    if released_r(d, &ph_resp) {
        dropdown_set(d, if open { "" } else { key });
    }

    // 中心展开：用点击之后的状态，关闭当帧就沿同一条竖轴反向收拢。
    let open_now = dropdown_current(d) == key;
    let a = anim::fade(d.ctx, ("zf-dd-a", key), open_now, DROPDOWN_ANIM);
    if !dropdown_items_visible(a) { return None; }
    let full_h = options.len() as f32 * POPUP_ITEM_H + POPUP_MARGIN * 2.0;
    let menu = dropdown_menu_rect(ph, full_h);
    let card = dropdown_expand_rect(menu, ph.center(), a);
    let layer = egui::LayerId::new(egui::Order::Foreground,
                                   Id::new(("zf-dd-layer", key)));
    // 下拉外壳沿用右键菜单参数，不使用白色上高线。
    let shell = d.ctx.layer_painter(layer).with_clip_rect(card.expand(12.0));
    let shadow = card.translate(egui::vec2(0.0, 5.0));
    let shadow_col = popup_shadow_color(t);
    shell.rect_filled(shadow.expand2(egui::vec2(6.0, 4.0)),
                      CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.22 * a));
    shell.rect_filled(shadow.expand2(egui::vec2(3.0, 2.0)),
                      CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.42 * a));
    shell.rect_filled(shadow, CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.70 * a));
    d.backdrop.paint_menu(&shell, card, d.base_theme, a, &d.backdrop_conf, false, None);
    shell.rect_stroke(card, CornerRadius::same(POPUP_CORNER),
                      Stroke::new(1.0_f32, anim::dim(t.border, a)),
                      egui::StrokeKind::Inside);
    // ② 内容始终用完整菜单几何绘制，只由外壳裁剪边界逐帧露出；文字不缩放。
    let mut lp = d.ctx.layer_painter(layer).with_clip_rect(card.expand(2.0));
    lp.set_opacity(dropdown_content_alpha(a));
    let mut picked = None;
    // 退场期间条目照样完整绘制、和框一起淡出；只是不再接收输入。
    let interactive = dropdown_interactive(open_now, a);
    let inner = Rect::from_min_max(
        egui::pos2(menu.left() + POPUP_MARGIN, menu.top() + POPUP_MARGIN),
        egui::pos2(menu.right() - POPUP_MARGIN, menu.bottom() - POPUP_MARGIN));
    for (i, (name, active)) in options.iter().enumerate() {
        let ir = Rect::from_min_size(
            egui::pos2(inner.left(), inner.top() + i as f32 * POPUP_ITEM_H),
            egui::vec2(inner.width(), POPUP_ITEM_H));
        let hovered = if interactive {
            let hit = ir.intersect(card);
            hit.is_positive() && {
                let resp = ui.interact(hit, ui.id().with(("zf-dd-item", key, i)), Sense::click());
                if released_r(d, &resp) { picked = Some(i); }
                resp.hovered()
            }
        } else { false };
        let ih = anim::fade(d.ctx, ("zf-dd-item-h", key, i), hovered, anim::HOVER);
        let base = if *active { anim::mix(t.popup_hover, t.accent, 0.14) }
                   else { Color32::TRANSPARENT };
        let hi = if *active { anim::mix(t.popup_hover, t.accent, 0.24) }
                 else { t.popup_hover };
        lp.rect_filled(ir, CornerRadius::same(6), anim::mix(base, hi, ih));
        text(&lp, egui::pos2(ir.left() + 8.0, ir.center().y),
             Align2::LEFT_CENTER, &fit(&lp, name, 12.5, ir.width() - 16.0),
             12.5, t.text);
    }
    // 点击占位与菜单之外即收起；Esc 同样收起。退场动画期间不再接收输入。
    if open_now {
        let outside = d.ctx.input(|i| {
            if !i.pointer.primary_released() { return false; }
            i.pointer.latest_pos().is_some_and(|q| !ph.contains(q) && !menu.contains(q))
        });
        let esc = d.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if outside || esc || picked.is_some() {
            dropdown_set(d, "");
        }
    }
    d.ctx.request_repaint_after(Duration::from_millis(16));
    picked
}

/// Win11-style switch row. Every switch emits a real action; no fake state.
fn set_toggle(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, desc: &str, on: bool, action: Action,
) {
    let t = d.theme;
    // 每个开关独立外框（整组另有外框）。
    let base_row = anim::mix(t.control_bg, t.chrome, 0.35);
    p.rect_filled(r, CornerRadius::same(7), base_row);
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let resp = ui.interact(r, ui.id().with(("set-toggle", label)), Sense::click());
    let hh = anim::fade(d.ctx, ("set-toggle-h", label), resp.hovered(), anim::HOVER);
    if hh > 0.001 {
        p.rect_filled(r, CornerRadius::same(7),
                      anim::mix(base_row, t.accent, 0.20 * hh));
        p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
    }
    let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    row_lead_icon(d, p, r, icon, t.text);
    row_text(p, r, label, desc, sw.left() - 6.0, t.text, t);
    // 与功能区复选框、插件设置开关共用同一配色，但状态用逐帧缓动：
    // 轨道颜色、滑块位置同步插值，按下时滑块轻微放大，hover 加一圈提示环。
    // key 只用 label（不含坐标），滚动时动画不会因为行位置变化而重启。
    set_switch(d, p, sw, ("set-switch", label), &resp, on, switch_on(t), hh);
    if released_r(d, &resp) { emit(d, action); }
}

/// 设置页统一的开关外观；返回缓动进度供调用方同步其他元素。
fn set_switch(
    d: &Draw, p: &Painter, sw: Rect, key: impl std::hash::Hash, resp: &Response,
    on: bool, on_color: Color32, hover: f32,
) -> f32 {
    let t = d.theme;
    if hover > 0.001 {
        p.rect_stroke(sw.expand(2.0), CornerRadius::same(12),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.32 * hover)),
                      egui::StrokeKind::Inside);
    }
    let s = anim::fade(d.ctx, key, on, anim::NORMAL);
    let track = anim::mix(t.control_border, on_color, s);
    p.rect_filled(sw, CornerRadius::same(10), track);
    p.rect_stroke(sw, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, track, 0.9)),
                  egui::StrokeKind::Inside);
    let knob_x = sw.left() + 11.0 + (sw.width() - 22.0) * s;
    let knob_r = 7.0 + if resp.is_pointer_button_down_on() { 1.2 } else { 0.0 };
    p.circle_filled(egui::pos2(knob_x, sw.center().y + 0.7), knob_r + 0.8,
                    Color32::from_black_alpha(46));
    p.circle_filled(egui::pos2(knob_x, sw.center().y), knob_r,
                    anim::mix(t.on_accent, Color32::WHITE, s * 0.10));
    s
}

/// 「曲线」页的一行：色块（点一下换颜色）+ 名称/说明 + 开关（点一下显隐）。
///
/// 颜色与开关状态都从 `d.cfg.op_chart` 现读，行内不留快照，所以点下去的
/// 那一帧画的就是新状态。色块与开关是两个独立热区：行本身不做整体点击，
/// 免得「想换颜色却把曲线关掉」。
fn set_series(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, idx: u8) {
    use crate::opchart::{Series, PALETTE};
    let Some(series) = Series::from_index(idx as usize) else { return };
    let t = d.theme;
    let cfg = d.cfg.op_chart;
    let base_row = anim::mix(t.control_bg, t.chrome, 0.35);
    p.rect_filled(r, CornerRadius::same(7), base_row);
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    // 色块占行首 14..34 作数据标识，文字左缘仍固定 46，开关贴右边 46。
    let chip = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0),
                                   egui::vec2(20.0, 20.0));
    let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    let chip_resp = ui.interact(chip, ui.id().with(("set-series-chip", idx)), Sense::click());
    let sw_resp = ui.interact(sw, ui.id().with(("set-series-sw", idx)), Sense::click());
    let color = cfg.color(series);
    let sw_h = anim::fade(d.ctx, ("set-series-h", idx), sw_resp.hovered(), anim::HOVER);
    let on_s = set_switch(d, p, sw, ("set-series-on", idx), &sw_resp,
                          cfg.on(series), color, sw_h);
    // 换色用 0.18s 交叉淡入。`cycle_color` 会跳过其它序列已占用的槽，所以
    // 跳跃通常是 1~6 格；这里把「上一个槽位」当成旧颜色——过渡终点颜色是精确
    // 的，中途只是一段很短的相邻色过渡，看起来就是「颜色滑到新值」。要精确
    // 记住旧色就得给每行存快照，而快照正是这行刻意避开的那一帧延迟。
    let slot = cfg.slot(series) as usize;
    let prev = PALETTE[(slot + PALETTE.len() - 1) % PALETTE.len()];
    let cp = anim::since_change(d.ctx, ("set-series-c", idx), slot, 0.18);
    // 关闭状态把色块压向卡片底色：一眼看出「这条现在不画」，但颜色本身还在，
    // 用户仍知道重新打开会是哪种颜色（每个指标一个颜色，不能靠灰掉来区分）。
    let fill = anim::mix(color, base_row, 0.45 * (1.0 - on_s));
    let shown = anim::mix(prev, fill, cp);
    let chip_h = anim::fade(d.ctx, ("set-series-chip-h", idx), chip_resp.hovered(), anim::HOVER);
    if chip_h > 0.001 {
        p.rect_stroke(chip.expand(3.0), CornerRadius::same(5),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.40 * chip_h)),
                      egui::StrokeKind::Inside);
    }
    p.rect_filled(chip, CornerRadius::same(3), shown);
    p.rect_stroke(chip, CornerRadius::same(3),
                  Stroke::new(1.0_f32, anim::dim(t.text, 0.22)),
                  egui::StrokeKind::Inside);
    // 文字左缘与其他设置行同一条线，色块只让出图标槽位。
    row_text(p, r, series.label(), series.hint(), sw.left() - 6.0, t.text, t);
    if released_r(d, &chip_resp) {
        emit(d, Action::CycleOpChartColor { series: idx });
    }
    if released_r(d, &sw_resp) {
        emit(d, Action::ToggleOpChartSeries { series: idx });
    }
}

fn set_info(d: &mut Draw, p: &Painter, r: Rect, icon: MonoIcon, label: &str, desc: &str, value: &str) {
    let t = d.theme;
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    row_lead_icon(d, p, r, icon, t.text_sub);
    let vw = (r.width() * 0.36).max(40.0);
    row_text(p, r, label, desc, r.right() - 16.0 - vw, t.text, t);
    text(p, egui::pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER,
         &fit(p, value, 11.5, vw), 11.5, t.text_sub);
}

fn set_choices(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, options: Vec<(&'static str, bool, Action)>,
) {
    let current = options.iter().find(|x| x.1).map(|x| x.0).unwrap_or("");
    let items: Vec<(String, bool)> = options.iter()
        .map(|x| (x.0.to_owned(), x.1)).collect();
    if let Some(i) = dropdown_row(d, ui, p, label, r, icon, label, desc,
                                  current, &items) {
        if let Some(opt) = options.get(i) { emit(d, opt.2.clone()); }
    }
}

/// 插件设置里的「单选」行：与设置页共用同一下拉控件。
fn set_plugin_choice(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, plugin: &str, key: &str,
    options: &[String], current: &str,
) {
    let items: Vec<(String, bool)> = options.iter()
        .map(|x| (x.clone(), x == current)).collect();
    if let Some(i) = dropdown_row(d, ui, p, &format!("{plugin}/{key}"), r, icon,
                                  label, desc, current, &items) {
        if let Some(v) = options.get(i) {
            emit(d, Action::SetPluginSetting {
                plugin: plugin.to_owned(), key: key.to_owned(), value: v.clone(),
            });
        }
    }
}

/// 插件设置里的文本 / 路径行：右侧单行输入框，失焦即提交。
fn set_plugin_text(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, plugin: &str, key: &str, current: &str,
) {
    let t = d.theme;
    let id = Id::new(("plug-text", plugin, key));
    let mut buf: String = d.ctx.data(|m| m.get_temp(id).unwrap_or_else(|| current.to_owned()));
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    row_lead_icon(d, p, r, icon, t.text);
    let tw = (r.width() * 0.40).max(60.0);
    let er = Rect::from_min_size(
        egui::pos2(r.left() + tw + 6.0, r.center().y - 13.0),
        egui::vec2((r.right() - 12.0 - r.left() - tw - 6.0).max(40.0), 26.0));
    row_text(p, r, label, desc, er.left() - 6.0, t.text, t);
    p.rect_filled(er, CornerRadius::same(5), t.control_bg);
    p.rect_stroke(er, CornerRadius::same(5),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let hint = if current.is_empty() { "点击输入…" } else { "" };
    let resp = ui.put(er,
        egui::TextEdit::singleline(&mut buf).font(body_font(11.0))
            .hint_text(hint).margin(egui::vec2(6.0, 4.0)).frame(false));
    d.ctx.data_mut(|m| m.insert_temp(id, buf.clone()));
    if resp.lost_focus() && buf != current {
        emit(d, Action::SetPluginSetting {
            plugin: plugin.to_owned(), key: key.to_owned(), value: buf,
        });
    }
}

/// 缩略图的确定性参数。抽成纯函数，回归测试可以直接断言「五种材质的
/// 预览必须长得不一样」，避免以后改配色又退回成四张几乎相同的纯色块。
#[derive(Clone, Copy, Debug, PartialEq)]
struct MaterialPreviewStyle {
    /// 「无」：完全不透视，看不到下层彩色内容。
    opaque: bool,
    /// 下层色斑的扩散层数，越多越柔（模拟高斯半径）。
    glow_layers: u32,
    glow_alpha: f32,
    /// 叠在模糊层上的色调 RGBA，模拟 tint / 着色强度。
    tint: (u8, u8, u8, u8),
    /// 亚克力特有：细噪点。
    grain: bool,
    /// 云母 Alt 特有：标签栏再压深一层。
    dark_tabs: bool,
}

fn material_preview_style(m: Material) -> MaterialPreviewStyle {
    let base = MaterialPreviewStyle {
        opaque: false, glow_layers: 5, glow_alpha: 0.16,
        tint: (0, 0, 0, 0), grain: false, dark_tabs: false,
    };
    match m {
        Material::None => MaterialPreviewStyle {
            opaque: true, glow_layers: 0, glow_alpha: 0.0, ..base },
        // 朴素高斯：扩散最柔、无 tint、无颗粒，下层颜色最保真。
        Material::Blur => MaterialPreviewStyle {
            glow_layers: 7, glow_alpha: 0.22, ..base },
        // 亚克力：柔化 + 冷蓝薄雾 + 细噪点。
        Material::Acrylic => MaterialPreviewStyle {
            tint: (18, 38, 74, 92), grain: true, ..base },
        // 云母：只保留大块形状、低对比 + 中性着色。
        Material::Mica => MaterialPreviewStyle {
            glow_layers: 3, glow_alpha: 0.11, tint: (46, 50, 60, 146), ..base },
        // 云母 Alt：着色更重，标签栏再压深。
        Material::MicaAlt => MaterialPreviewStyle {
            glow_layers: 4, glow_alpha: 0.12, tint: (28, 32, 44, 190),
            dark_tabs: true, ..base },
    }
}

/// 用「外圈大而淡、内圈小而浓」的同心圆近似高斯扩散，纯绘制、无纹理。
fn preview_glow(p: &Painter, c: egui::Pos2, radius: f32, col: Color32,
               layers: u32, alpha: f32) {
    let n = layers.max(1);
    for i in 0..n {
        let k = i as f32 / n as f32;
        let rad = radius * (1.0 - 0.66 * k);
        let a = (alpha * (0.5 + 0.5 * k) * 255.0).min(255.0) as u8;
        p.circle_filled(c, rad,
            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a));
    }
}

/// 确定性伪随机噪点：同一材质每帧位置固定，不会闪烁。
fn preview_grain(p: &Painter, r: Rect) {
    let mut s: u32 = 0x9e37_79b9;
    for _ in 0..26 {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let fx = ((s >> 9) % 997) as f32 / 997.0;
        let fy = ((s >> 19) % 991) as f32 / 991.0;
        let q = egui::pos2(r.left() + 3.0 + fx * (r.width() - 6.0),
                           r.top() + 12.0 + fy * (r.height() - 15.0));
        p.rect_filled(Rect::from_min_size(q, egui::vec2(1.0, 1.0)),
                      CornerRadius::ZERO, Color32::from_white_alpha(34));
    }
}

/// Five side-by-side material cards. Each thumbnail shows the SAME vivid
/// content behind the window, then applies that material's blur/tint treatment,
/// so the difference between the five options is visible at a glance.
fn material_preview(p: &Painter, r: Rect, m: Material, t: Theme) {
    let s = material_preview_style(m);
    let clipped = p.clone().with_clip_rect(r.shrink(0.5));
    let p = &clipped;

    let bg = if s.opaque { t.control_bg } else { Color32::from_rgb(19, 23, 32) };
    p.rect_filled(r, CornerRadius::same(4), bg);

    if !s.opaque {
        // 固定的三块高饱和色，代表窗口背后的下层内容；五张卡片构图一致。
        let spots = [
            (egui::pos2(r.left() + r.width() * 0.26, r.top() + r.height() * 0.60),
             Color32::from_rgb(236, 88, 96)),
            (egui::pos2(r.left() + r.width() * 0.58, r.top() + r.height() * 0.44),
             Color32::from_rgb(64, 168, 226)),
            (egui::pos2(r.left() + r.width() * 0.82, r.top() + r.height() * 0.72),
             Color32::from_rgb(240, 190, 74)),
        ];
        for (c, col) in spots {
            preview_glow(p, c, r.height() * 0.66, col, s.glow_layers, s.glow_alpha);
        }
        if s.tint.3 > 0 {
            p.rect_filled(r, CornerRadius::same(4), Color32::from_rgba_unmultiplied(
                s.tint.0, s.tint.1, s.tint.2, s.tint.3));
        }
        if s.grain { preview_grain(p, r); }
    }

    // 窗口自身的 chrome：与材质无关，只有云母 Alt 的标签栏再压深。
    let mut bar = anim::mix(t.chrome, Color32::from_rgb(58, 66, 86), 0.55);
    if s.dark_tabs { bar = anim::dim(bar, 0.55); }
    p.rect_filled(Rect::from_min_size(r.min, egui::vec2(r.width(), 10.0)),
                  CornerRadius::same(4), bar);
    p.line_segment([egui::pos2(r.left() + 9.0, r.top() + 5.0),
                    egui::pos2(r.left() + 9.0 + (r.width() * 0.22).min(34.0), r.top() + 5.0)],
                   Stroke::new(1.5_f32, anim::dim(t.text, 0.75)));
    // 内容占位行 + 右侧半透明窗格，让缩略图读起来像一个窗口。
    for i in 0..3 {
        let y = r.top() + 20.0 + i as f32 * 11.0;
        let w = (r.width() * (0.34 - i as f32 * 0.04)).max(8.0);
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left() + 8.0, y),
                                          egui::vec2(w, 2.0)),
                      CornerRadius::same(1), anim::dim(t.text, 0.30));
    }
    p.rect_filled(Rect::from_min_size(
        egui::pos2(r.right() - 8.0 - r.width() * 0.25, r.top() + 16.0),
        egui::vec2(r.width() * 0.25, r.height() - 22.0)),
        CornerRadius::same(2), Color32::from_white_alpha(22));
}

fn set_material_cards(
    d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect,
    key: &str, title: &str, subtitle: &str, current: u8, for_menu: bool,
) {
    let t = d.theme;
    set_card(d, p, card, title, MonoIcon::Spark);
    text(p, egui::pos2(card.right() - 14.0, card.top() + 19.0), Align2::RIGHT_CENTER,
         subtitle, 10.0, t.text_sub);
    // 列数由 MATERIALS 决定，新增材质不需要再改布局算式。
    let n = MATERIALS.len() as f32;
    let gap = 8.0;
    let x0 = card.left() + 14.0;
    let w = (card.width() - 28.0 - (n - 1.0) * gap) / n;
    let preview_h = 62.0;
    let top = card.top() + 46.0;
    for (i, m) in MATERIALS.iter().enumerate() {
        let cr = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (w + gap), top),
            egui::vec2(w, preview_h + 30.0));
        let resp = ui.interact(cr, ui.id().with((key, i)), Sense::click());
        let on = current == m.as_u8();
        let act = anim::fade(d.ctx, (key, "on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, (key, "hov", i), resp.hovered() && !on, anim::HOVER);
        if hov > 0.001 {
            p.rect_filled(cr, CornerRadius::same(7), anim::dim(t.control_hover, hov * 0.55));
        }
        material_preview(p, Rect::from_min_size(
            egui::pos2(cr.left() + 7.0, cr.top() + 7.0),
            egui::vec2(cr.width() - 14.0, preview_h)), *m, t);
        p.rect_stroke(cr, CornerRadius::same(7),
                      Stroke::new(1.0_f32 + 0.8 * act,
                                  anim::mix(t.control_border, t.accent, act)),
                      egui::StrokeKind::Inside);
        let label = fit(p, m.label(), 10.5, (cr.width() - 10.0).max(24.0));
        text(p, egui::pos2(cr.center().x, cr.bottom() - 12.0), Align2::CENTER_CENTER,
             &label, 10.5, anim::mix(t.text_sub, t.accent, act));
        // 选中态只由描边和标题色表达，不再在右上角叠勾选徽章。
        if released_r(d, &resp) {
            emit(d, if for_menu { Action::SetMenuMaterial(m.as_u8()) }
                    else { Action::SetWindowMaterial(m.as_u8()) });
        }
    }
}

fn set_plain_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
                    label: &str, id: &str, action: Action) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(id), Sense::click());
    let hov = anim::fade(d.ctx, ("set-btn-hov", id), resp.hovered(), anim::HOVER);
    p.rect_filled(r, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.control_hover, hov));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    text(p, r.center(), Align2::CENTER_CENTER, label, 11.5, t.text);
    if released_r(d, &resp) { emit(d, action); }
}

fn set_background_card(d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect) {
    let t = d.theme;
    set_card(d, p, card, "自定义背景", MonoIcon::Image);
    let path = d.backdrop_conf.background.as_ref()
        .map(|q| q.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未设置 · 使用纯色或上方材质".into());
    let y0 = card.top() + 56.0;
    let btn_w = 128.0;
    let info_w = (card.width() - 28.0 - btn_w * 2.0 - 16.0).max(80.0);
    text(p, egui::pos2(card.left() + 14.0, y0 + 8.0), Align2::LEFT_CENTER,
         "图片或视频", 11.5, t.text_sub);
    text(p, egui::pos2(card.left() + 14.0, y0 + 27.0), Align2::LEFT_CENTER,
         &fit(p, &path, 11.0, info_w + btn_w - 16.0), 11.0, t.text);
    // 提示行（y0+45）同时是这处非阻塞选择器的反馈位：
    //   * 等待中 → 「正在等待选择器返回…」（三点跳动 + 呼吸点），最优先；
    //   * 出结果 → 淡入一句提示（成功用强调色），4 s 后淡出；
    //   * 都没有 → 原来的解码错误 / 格式说明。
    // 三次状态互斥，不新增行、不弹阻塞框。
    let picking = d.pick_ui.background_picking;
    let hint_y = y0 + 45.0;
    if picking {
        let dots = ".".repeat(((d.pick_ui.background_secs / 0.35) as i32)
            .rem_euclid(4) as usize);
        let label = format!("正在等待选择器返回{dots}");
        text(p, egui::pos2(card.left() + 14.0, hint_y), Align2::LEFT_CENTER,
             &label, 10.5, t.accent);
        let now = d.ctx.input(|i| i.time);
        let pulse = 0.45 + 0.55
            * ((now * std::f64::consts::TAU / 1.2).sin() as f32 * 0.5 + 0.5);
        p.circle_filled(egui::pos2(card.left() + 14.0 + width(p, &label, 10.5) + 10.0, hint_y),
                        3.5, anim::dim(t.accent, pulse));
        // 只有动效期间才请帧（等待结束 / 提示淡出完就彻底安静）。
        d.ctx.request_repaint_after(Duration::from_millis(33));
    } else if let Some((msg, age, ok)) = d.pick_ui.background_notice.as_ref() {
        if *age < 4.0 {
            let enter = anim::enter(d.ctx, ("zf-set-bg-pick-notice", msg.as_str()), 0.0, 0.22);
            let alpha = if *age > 3.2 { (1.0 - (*age - 3.2) / 0.8).clamp(0.0, 1.0) } else { 1.0 };
            let col = if *ok { t.accent } else { t.text_sub };
            let label = fit(p, msg, 10.5, card.width() - 28.0);
            text(p, egui::pos2(card.left() + 14.0, hint_y - (1.0 - enter) * 4.0),
                 Align2::LEFT_CENTER, &label, 10.5, anim::dim(col, alpha * enter));
            d.ctx.request_repaint_after(Duration::from_millis(50));
        }
    } else if let Some(err) = d.backdrop.error() {
        text(p, egui::pos2(card.left() + 14.0, hint_y), Align2::LEFT_CENTER,
             err, 10.5, t.danger);
    } else {
        text(p, egui::pos2(card.left() + 14.0, hint_y), Align2::LEFT_CENTER,
             "支持 PNG / JPG / WebP / BMP 与 MP4 / MKV / MOV 等视频", 10.0, t.text_faint);
    }
    let by = y0 - 2.0;
    set_plain_button(d, ui, p,
        Rect::from_min_size(egui::pos2(card.right() - 14.0 - btn_w * 2.0 - 8.0, by),
                            egui::vec2(btn_w, 30.0)),
        // 等待中显示等待文案，重复点击由 App 忽略。
        if picking { "等待选择…" } else { "选择图片 / 视频…" },
        "set-bg-pick", Action::PickBackground);
    set_plain_button(d, ui, p,
        Rect::from_min_size(egui::pos2(card.right() - 14.0 - btn_w, by),
                            egui::vec2(btn_w, 30.0)),
        "清除背景", "set-bg-clear", Action::SetBackground { path: None });
    let dim_y = y0 + 62.0;
    text(p, egui::pos2(card.left() + 14.0, dim_y), Align2::LEFT_CENTER,
         "背景暗化", 12.0, t.text);
    text(p, egui::pos2(card.left() + 96.0, dim_y), Align2::LEFT_CENTER,
         "数值越大越不透明，保证文字可读", 10.0, t.text_sub);
    let z = d.cfg.background_dim;
    text(p, egui::pos2(card.right() - 92.0, dim_y), Align2::CENTER_CENTER,
         &format!("{}%", (z * 100.0).round() as i32), 12.0, t.text);
    let minus = Rect::from_min_size(egui::pos2(card.right() - 172.0, dim_y - 14.0),
                                    egui::vec2(30.0, 28.0));
    let plus = Rect::from_min_size(egui::pos2(card.right() - 62.0, dim_y - 14.0),
                                   egui::vec2(30.0, 28.0));
    for (i, r) in [minus, plus].iter().enumerate() {
        let resp = ui.interact(*r, ui.id().with(("set-bg-dim", i)), Sense::click());
        let hov = anim::fade(d.ctx, ("set-bg-dim-hov", i), resp.hovered(), anim::HOVER);
        if hov > 0.001 {
            p.rect_filled(*r, CornerRadius::same(5), anim::dim(t.control_hover, hov));
        }
        p.rect_stroke(*r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        // ASCII only: the Fluent font has no U+2212 minus glyph (it renders
        // as a tofu box), so use the plain hyphen.
        text(p, r.center(), Align2::CENTER_CENTER, if i == 0 { "-" } else { "+" },
             14.0, t.text);
        if released_r(d, &resp) {
            emit(d, Action::SetBackgroundDim(z + if i == 0 { -0.1 } else { 0.1 }));
        }
    }
}

/// Settings > Shortcuts: a two-column, wheel-scrollable command table. Every
/// key chip is a real button that arms chord recording; the recording itself
/// is handled by `App::collect_keys` on the next key RELEASE.
fn layout_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, icon: MonoIcon, key: &str, action: Action,
) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("lb", key)), Sense::click());
    let h = anim::fade(d.ctx, ("lb-hover", key), resp.hovered(), anim::HOVER);
    p.rect_filled(r, CornerRadius::same(6), anim::mix(t.control_bg, t.control_hover, h));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 7.0),
                                 egui::vec2(14.0, 14.0));
    mono_icon(d, p, icon, ir, t.text_sub);
    text(p, egui::pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER,
         label, 11.0, t.text);
    if released_r(d, &resp) { emit(d, action); }
}

/// Settings > Layout: the real drag-and-drop blueprint editor lives in its
/// own module; this is just the hook from the settings section dispatcher.
fn draw_layout_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    layout_editor::draw(d, ui, p, cx, cw, cy, avail_h);
}

/// 菜单标签的左侧图标：按标签名取语义字形，未知标签落到兜底。
fn menu_tab_icon(name: &str) -> MonoIcon {
    match name {
        "文件 / 空白处右键" => MonoIcon::Document,
        "标签栏右键" => MonoIcon::Grid,
        "标签页右键" => MonoIcon::Square,
        // 列头是表格上方的标题行，格形转给标签栏。
        "列头右键" => MonoIcon::NumberRow,
        "导航窗格右键" => MonoIcon::PanelLeft,
        "收藏项右键" => MonoIcon::Star,
        "回收站右键" => MonoIcon::BinFull,
        "查看菜单" => MonoIcon::View,
        "排序方式菜单" => MonoIcon::Sort,
        "更多下拉" => MonoIcon::ChevronDown,
        _ => menu_tab_icon_fallback(),
    }
}

/// 未登记标签的兜底字形：中性但明确，不与任何已登记标签同形。
fn menu_tab_icon_fallback() -> MonoIcon { MonoIcon::AppsListDetail }

/// 右键菜单自定义页：**直接渲染真实右键菜单的样子**，在菜单上拖拽排序。
///
/// 每套菜单画一张真菜单卡片（深色圆角底、4×2 快捷格、行图标 + 文字 +
/// 子菜单箭头 / 快捷键、分组分隔线——和文件区右键弹出来的一模一样），然后：
///   * 按住任意一项拖动 = 排序（行浮起跟手、其余让位、插入线）；
///   * 拖到卡片下方「已隐藏」区 = 隐藏；从灰区拖回菜单 = 恢复。
fn draw_contextmenu_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    use crate::contextmenu as cm;
    let t = d.theme;

    // 左侧竖排标签：一套菜单一行，10 套一屏放得下，不用来回滚动。
    let rail_w = 132.0;
    let mut active_idx = d.press.menu_editor_tab.min(cm::MENUS.len().saturating_sub(1));
    let mut rail_y = cy + 4.0;
    for (i, (name, reg)) in cm::MENUS.iter().enumerate() {
        let rr = Rect::from_min_size(egui::pos2(cx, rail_y), egui::vec2(rail_w, 34.0));
        let resp = ui.interact(rr, Id::new(("zf-cm-tab", i)), Sense::click());
        let on = i == active_idx;
        let act = anim::fade(d.ctx, ("zf-cm-tab-active", i), on, anim::NORMAL);
        let hv = anim::fade(d.ctx, ("zf-cm-tab-h", i), resp.hovered() && !on, anim::HOVER);
        let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv),
                           anim::mix(t.row_selected, t.accent, 0.18), act);
        if act > 0.001 || hv > 0.001 {
            p.rect_filled(rr, CornerRadius::same(6), bg);
        }
        // 选中项左侧一条 accent 竖线，与左侧分区栏同一套指示器语言。
        if act > 0.001 {
            p.rect_filled(
                Rect::from_min_size(egui::pos2(rr.left(), rr.top() + 7.0),
                                    egui::vec2(3.0, 20.0)),
                CornerRadius::ZERO, anim::dim(t.accent, act));
        }
        mono_icon(d, p, menu_tab_icon(name),
                  Rect::from_min_size(egui::pos2(rr.left() + 10.0, rr.center().y - 7.0),
                                      egui::vec2(14.0, 14.0)),
                  anim::mix(t.text_faint, t.text, act.max(hv)));
        text(p, egui::pos2(rr.left() + 34.0, rr.center().y - 6.0), Align2::LEFT_CENTER,
             name, 11.5, anim::mix(t.text_sub, t.text, act.max(hv)));
        text(p, egui::pos2(rr.left() + 34.0, rr.center().y + 8.0), Align2::LEFT_CENTER,
             &format!("{} 项", reg.len()), 9.0, t.text_faint);
        if released_r(d, &resp) && i != active_idx {
            d.press.menu_editor_tab = i;
            d.press.cm_drag = None;
            // 切换重播入场：以 (新下标) 为 token，只在真正换了标签时归零。
            anim::since_change(d.ctx, "zf-cm-page-in", i, 0.22);
            active_idx = i;
        }
        rail_y += 38.0;
    }

    // ---- 右侧：当前这套菜单的真菜单预览 ----
    let panel_x = cx + rail_w + 24.0;
    let panel_w = (cw - rail_w - 24.0).max(200.0);
    let enter = anim::since_change(d.ctx, "zf-cm-page-in", active_idx, 0.22);
    if enter < 1.0 { d.ctx.request_repaint(); }

    let Some((menu_name, reg)) = cm::MENUS.get(active_idx).copied() else { return };
    let menu_name: &'static str = menu_name;
    let cfg = d.menu_cfg.get(menu_name);
    let visible: Vec<&'static str> = cfg.plan_for(reg);
    let hidden: Vec<&'static str> =
        reg.iter().map(|(k, _)| *k).filter(|k| cfg.is_hidden(k)).collect();

    let item_h = POPUP_ITEM_H;
    let sep_h = 7.0;
    let quick_h = 46.0 * 2.0;
    let pad = POPUP_MARGIN;
    let row_height = |key: &str| if key == "quick" { quick_h + 4.0 } else { item_h };
    let list_h: f32 = visible.iter().map(|k| row_height(k)).sum::<f32>()
        + sep_count(&visible) as f32 * sep_h;

    let menu_id = menu_id_for(menu_name);
    let natural_w = menu_id
        .map(|m| menu_body_width(d, m) + POPUP_MARGIN * 2.0)
        .unwrap_or(232.0)
        .max(180.0);
    let menu_w = natural_w.min(panel_w).floor();

    // 入场动画：整块预览淡入 + 自左向右滑入 10pt；只有真正的切换帧才播。
    let a = enter;
    let slide = (1.0 - a) * 10.0;
    let header_y = cy + 14.0;
    text(p, egui::pos2(panel_x + slide, header_y), Align2::LEFT_CENTER,
         menu_name, 13.0, anim::dim(t.text, a));
    let n_w = width(p, menu_name, 13.0);
    text(p, egui::pos2(panel_x + n_w + 8.0 + slide, header_y), Align2::LEFT_CENTER,
         &format!("{} 项", visible.len()), 10.0, anim::dim(t.text_faint, a));
    let reset_w = 78.0;
    let reset_r = Rect::from_min_size(
        egui::pos2(panel_x + menu_w - reset_w, header_y - 11.0), egui::vec2(reset_w, 22.0));
    let rr = ui.interact(reset_r, Id::new(("zf-cm-reset", menu_name)), Sense::click());
    let rhv = anim::fade(d.ctx, ("zf-cm-reset-h", menu_name), rr.hovered(), anim::HOVER);
    p.rect_filled(reset_r, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.control_hover, rhv));
    p.rect_stroke(reset_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    text(p, reset_r.center(), Align2::CENTER_CENTER, "恢复默认", 10.0,
         anim::dim(t.text_sub, a));
    if released_r(d, &rr) { emit(d, Action::ResetMenuItem(menu_name.to_string())); }

    text(p, egui::pos2(panel_x + slide, header_y + 20.0), Align2::LEFT_CENTER,
         "拖动排序；拖到「已隐藏」区可隐藏，拖回可恢复", 10.5, anim::dim(t.text_sub, a));

    // 真菜单卡片：严格按 menu_w × 内容高，不做任何拉伸。
    let card = Rect::from_min_size(
        egui::pos2(panel_x + slide, header_y + 36.0),
        egui::vec2(menu_w, pad + list_h + pad));
    p.rect_filled(card.translate(egui::vec2(2.0, 3.0)), CornerRadius::same(POPUP_CORNER),
                  anim::dim(Color32::BLACK, 0.28 * a));
    p.rect_filled(card, CornerRadius::same(POPUP_CORNER), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(POPUP_CORNER),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)), egui::StrokeKind::Inside);
    let content = card.shrink2(egui::vec2(0.0, pad));
    let inner_l = content.left() + 4.0;
    let inner_r = content.right() - 4.0;
    let inner_w = inner_r - inner_l;

    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let primary_down = d.ctx.input(|i| i.pointer.primary_down());
    let mut started: Option<CmDrag> = None;
    let mut commit_hide: Option<(String, String, bool)> = None;
    let mut commit_move: Option<(String, String, usize)> = None;
    let mut drag_active = d.press.cm_drag.clone();
    let dragging_here = drag_active.as_ref().map(|g| g.menu == *menu_name).unwrap_or(false);
    if dragging_here {
        if let Some(q) = pointer {
            if content.contains(q) {
                let mut acc = content.top();
                let mut to = visible.len();
                for (i, k) in visible.iter().enumerate() {
                    let hh = row_height(k) + (if needs_sep_before(&visible, i) { sep_h } else { 0.0 });
                    if q.y < acc + hh * 0.5 { to = i; break; }
                    acc += hh;
                }
                if let Some(g) = drag_active.as_mut() {
                    g.to = to;
                    g.over_hidden = false;
                }
            }
        }
    }

    let drag_key = drag_active.as_ref()
        .filter(|g| g.menu == *menu_name && !g.from_hidden).map(|g| g.key.clone());
    let drag_to = drag_active.as_ref().filter(|g| g.menu == *menu_name)
        .map(|g| g.to).unwrap_or(0);
    let mut draw_list: Vec<&'static str> = visible.clone();
    if let Some(k) = &drag_key {
        if let Some(pos) = draw_list.iter().position(|x| *x == k.as_str()) {
            draw_list.remove(pos);
            let ins = drag_to.min(draw_list.len());
            let kk = reg.iter().find(|(kk, _)| *kk == k.as_str()).map(|(kk, _)| *kk).unwrap_or("");
            draw_list.insert(ins, kk);
        }
    }
    let is_dragging = dragging_here;

    // 逐行错开的入场：第 i 行比前一行晚一点点出现，读起来像菜单在展开。
    let mut yc = content.top();
    for (vi, key) in draw_list.iter().enumerate() {
        let hh = row_height(key);
        let sep_before = vi > 0 && needs_sep_before(&draw_list, vi);
        if sep_before {
            p.line_segment(
                [egui::pos2(inner_l + 6.0, yc + sep_h * 0.5),
                 egui::pos2(inner_r - 6.0, yc + sep_h * 0.5)],
                Stroke::new(1.0_f32, anim::dim(t.border, 0.9 * a)));
            yc += sep_h;
        }
        let row = Rect::from_min_size(egui::pos2(inner_l, yc), egui::vec2(inner_w, hh));
        let is_ghost_src = drag_key.as_deref() == Some(*key);
        if !is_ghost_src {
            // 行级错开延迟：第 0 行立即出现，之后每行 +0.012s 进度。
            let stagger = (a - vi as f32 * 0.02).clamp(0.0, 1.0);
            let row_a = if is_dragging { 1.0 } else { stagger };
            draw_preview_item_alpha(d, p, ui, t, key, row, is_dragging, row_a);
        }
        if !is_dragging {
            let hit = ui.interact(row, Id::new(("zf-cm-prow", menu_name, *key)),
                                  Sense::click_and_drag());
            if hit.drag_started() {
                if let Some(q) = hit.interact_pointer_pos() {
                    started = Some(CmDrag {
                        menu: menu_name.to_string(),
                        key: (*key).to_string(),
                        from_hidden: false,
                        to: vi, over_hidden: false,
                        grab_dy: q.y - row.top(),
                    });
                }
            }
        }
        yc += hh;
    }

    // 已隐藏区：贴在真菜单下方，同样严格按 menu_w 宽。
    let hy_strip = content.bottom();
    if !hidden.is_empty() {
        p.line_segment([egui::pos2(inner_l + 6.0, hy_strip + sep_h * 0.5),
                        egui::pos2(inner_r - 6.0, hy_strip + sep_h * 0.5)],
                       Stroke::new(1.0_f32, anim::dim(t.divider, a)));
        text(p, egui::pos2(panel_x + slide, hy_strip + sep_h + 13.0), Align2::LEFT_CENTER,
             "已隐藏（拖回菜单可恢复）", 9.5, anim::dim(t.text_faint, a));
        let mut hy = hy_strip + sep_h + 26.0;
        let hz = Rect::from_min_size(
            egui::pos2(panel_x + slide, hy_strip + sep_h),
            egui::vec2(menu_w, 26.0 + hidden.len() as f32 * item_h));
        for key in &hidden {
            let row = Rect::from_min_size(egui::pos2(inner_l, hy), egui::vec2(inner_w, item_h));
            let dragged_out = drag_active.as_ref()
                .map(|g| g.menu == *menu_name && g.key == *key && !g.over_hidden).unwrap_or(false);
            if !dragged_out { draw_preview_item_faded(d, p, t, key, row); }
            if !is_dragging {
                let hit = ui.interact(row, Id::new(("zf-cm-hrow", menu_name, *key)),
                                      Sense::click_and_drag());
                if hit.drag_started() {
                    if let Some(q) = hit.interact_pointer_pos() {
                        started = Some(CmDrag {
                            menu: menu_name.to_string(),
                            key: (*key).to_string(),
                            from_hidden: true,
                            to: 0, over_hidden: true,
                            grab_dy: q.y - row.top(),
                        });
                    }
                }
            }
            hy += item_h;
        }
        if dragging_here {
            if let Some(q) = pointer {
                if hz.contains(q) {
                    if let Some(g) = drag_active.as_mut() { g.over_hidden = true; }
                }
            }
        }
    }

    // 浮起行（压在最上层）
    if let Some(g) = drag_active.clone() {
        if let Some(q) = pointer {
            let fr = Rect::from_min_size(
                egui::pos2(inner_l, q.y - g.grab_dy),
                egui::vec2(inner_w, if g.key == "quick" { quick_h + 4.0 } else { item_h }));
            p.rect_filled(fr.translate(egui::vec2(0.0, 3.0)), CornerRadius::same(6),
                          anim::dim(Color32::BLACK, 0.35));
            p.rect_filled(fr, CornerRadius::same(6), anim::mix(t.popup, t.accent, 0.22));
            p.rect_stroke(fr, CornerRadius::same(6), Stroke::new(1.5_f32, t.accent),
                          egui::StrokeKind::Inside);
            if g.key == "quick" {
                draw_quick_grid_preview(d, p, t, fr.shrink2(egui::vec2(6.0, 2.0)), 1.0);
            } else {
                draw_preview_row_full(d, p, t, &g.key, fr, false, 1.0, true);
            }
        }
    }

    if let Some(g) = drag_active.clone() {
        if !primary_down {
            if g.over_hidden {
                if !g.from_hidden { commit_hide = Some((g.menu.clone(), g.key.clone(), true)); }
            } else if g.from_hidden {
                commit_hide = Some((g.menu.clone(), g.key.clone(), false));
            } else {
                commit_move = Some((g.menu.clone(), g.key.clone(), g.to));
            }
            drag_active = None;
        }
    }
    let _ = avail_h;
    if let Some((menu, key, hide)) = commit_hide {
        if d.menu_cfg.get(&menu).is_hidden(&key) != hide {
            emit(d, Action::ToggleMenuItem(menu, key));
        }
    }
    if let Some((menu, key, to)) = commit_move {
        emit(d, Action::MoveMenuItemTo(menu, key, to));
    }
    if let Some(s) = started { drag_active = Some(s); }
    if drag_active.is_some() && !primary_down { drag_active = None; }
    d.press.cm_drag = drag_active;
}

/// 设置页菜单名 → 运行时 MenuId，用于复用真菜单的宽度测量。
fn menu_id_for(name: &str) -> Option<MenuId> {
    Some(match name {
        "文件 / 空白处右键" => MenuId::Blank,
        "标签栏右键" => MenuId::TabBar,
        "标签页右键" => MenuId::TabContext(0, 0),
        "列头右键" => MenuId::ColumnHeader,
        "导航窗格右键" => MenuId::NavPane,
        "收藏项右键" => MenuId::FavItem,
        "回收站右键" => MenuId::Recycle,
        "查看菜单" => MenuId::View,
        "排序方式菜单" => MenuId::Sort,
        "更多下拉" => MenuId::More,
        _ => return None,
    })
}

/// 可见项序列里，第 `i` 项之前是否需要分隔线（按默认布局的组边界）。
fn needs_sep_before(list: &[&'static str], i: usize) -> bool {
    if i == 0 { return false; }
    let cur = list[i];
    if cur == "shell_other" || cur == "toggle_preview" { return true; }
    list[i - 1] == "quick"
}

fn sep_count(list: &[&'static str]) -> usize {
    (1..list.len()).filter(|&i| needs_sep_before(list, i)).count()
}

/// 单项在预览里的图标 / 是否子菜单 / 快捷键（对照真实 menu_body）。
fn preview_spec(d: &Draw, key: &str) -> (MonoIcon, bool, String) {
    let sc = |c: crate::shortcuts::Cmd| d.shortcuts.label(c);
    match key {
        "quick" => (MonoIcon::Apps, false, String::new()),
        "hash_verify" => (MonoIcon::Shield, false, String::new()),
        "favorite" => (MonoIcon::Star, false, String::new()),
        "open_reader" => (MonoIcon::Open, false, String::new()),
        "archive_open" => (MonoIcon::Open, false, String::new()),
        "archive_extract_here" | "archive_extract_folder" => (MonoIcon::FolderOpen, false, String::new()),
        "compress" => (MonoIcon::HardDrive, false, String::new()),
        "unlock" => (MonoIcon::Shield, false, "未占用".to_string()),
        "format" => (MonoIcon::HardDrive, false, "分配单位".to_string()),
        "space_analysis" => (MonoIcon::Grid, false, "扫描占用".to_string()),
        "copy_path" => (MonoIcon::Link, false, String::new()),
        "shell_other" => (MonoIcon::Apps, true, String::new()),
        "new" => (MonoIcon::FolderAdd, true, String::new()),
        "view" => (MonoIcon::View, true, String::new()),
        "sort" => (MonoIcon::Sort, true, String::new()),
        "toggle_preview" => (MonoIcon::PanelRight, false, String::new()),
        "new_tab" => (MonoIcon::Add, false, sc(crate::shortcuts::Cmd::NewTab)),
        // 标签栏
        "tab_new" => (MonoIcon::Add, false, sc(crate::shortcuts::Cmd::NewTab)),
        "tab_nav" => (MonoIcon::Navigation, false, String::new()),
        "tab_preview" => (MonoIcon::PanelRight, false, String::new()),
        "tab_theme" => (MonoIcon::Moon, false, String::new()),
        "tab_settings" => (MonoIcon::Settings, false, String::new()),
        "tab_quit" => (MonoIcon::Dismiss, false, String::new()),
        // 标签页
        "tc_dup" => (MonoIcon::Copy, false, String::new()),
        "tc_new" => (MonoIcon::Add, false, String::new()),
        "tc_detach" => (MonoIcon::Open, false, String::new()),
        "tc_reload" => (MonoIcon::Refresh, false, String::new()),
        "tc_copy_path" => (MonoIcon::Link, false, String::new()),
        "tc_split_h" | "tc_split_v" => (MonoIcon::PanelRight, false, String::new()),
        "tc_close" | "tc_close_other" | "tc_close_right" => (MonoIcon::Dismiss, false, String::new()),
        // 列头
        "col_name" => (MonoIcon::Text, false, String::new()),
        "col_modified" => (MonoIcon::Clock, false, String::new()),
        "col_type" => (MonoIcon::Tag, false, String::new()),
        "col_size" => (MonoIcon::NumberRow, false, String::new()),
        "col_ext" => (MonoIcon::Document, false, String::new()),
        "col_loc" => (MonoIcon::FolderOpen, false, String::new()),
        "col_reset" => (MonoIcon::Refresh, false, String::new()),
        // 导航窗格 / 收藏项
        "nav_new" => (MonoIcon::Add, false, String::new()),
        "nav_fav" => (MonoIcon::Star, false, String::new()),
        "nav_unlock" => (MonoIcon::Shield, false, String::new()),
        "fav_quick" => (MonoIcon::Apps, false, String::new()),
        "fav_own" => (MonoIcon::Pin, false, String::new()),
        "fav_openwith" => (MonoIcon::Open, true, String::new()),
        // 回收站
        "rc_restore" => (MonoIcon::Refresh, false, String::new()),
        "rc_purge" | "rc_empty" => (MonoIcon::Delete, false, String::new()),
        "rc_refresh" => (MonoIcon::Refresh, false, String::new()),
        "rc_copy_path" => (MonoIcon::Link, false, String::new()),
        // 查看
        "vw_xlarge" | "vw_large" | "vw_medium" | "vw_small"
        | "vw_list" | "vw_details" | "vw_tiles" | "vw_content"
        | "vw_preview" => (MonoIcon::View, false, String::new()),
        "vw_hidden" | "vw_protected" => (MonoIcon::Filter, false, String::new()),
        // 排序
        "srt_name" => (MonoIcon::Text, false, String::new()),
        "srt_modified" => (MonoIcon::Clock, false, String::new()),
        "srt_type" => (MonoIcon::Tag, false, String::new()),
        "srt_size" => (MonoIcon::NumberRow, false, String::new()),
        "srt_reverse" => (MonoIcon::Sort, false, String::new()),
        // 更多下拉
        "more_newwin" => (MonoIcon::Open, false, String::new()),
        "more_undo" => (MonoIcon::More, false, String::new()),
        "more_copy_path" => (MonoIcon::Link, false, String::new()),
        "more_hidden" | "more_protected" => (MonoIcon::Filter, false, String::new()),
        "more_ops" => (MonoIcon::HardDrive, false, String::new()),
        "more_settings" => (MonoIcon::Settings, false, String::new()),
        _ => (MonoIcon::Document, false, String::new()),
    }
}

fn draw_preview_item(d: &mut Draw, p: &Painter, ui: &mut Ui, t: Theme,
                     key: &str, row: Rect, dragging: bool) {
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), 1.0);
        return;
    }
    let hov = !dragging && ui.rect_contains_pointer(row);
    draw_preview_row_full(d, p, t, key, row, hov, 1.0, false);
}

/// 入场动画用：整行按 `a` 淡入，快捷格也同样乘 alpha。
fn draw_preview_item_alpha(d: &mut Draw, p: &Painter, ui: &mut Ui, t: Theme,
                           key: &str, row: Rect, dragging: bool, a: f32) {
    if a >= 0.999 {
        draw_preview_item(d, p, ui, t, key, row, dragging);
        return;
    }
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), a);
        return;
    }
    let hov = !dragging && ui.rect_contains_pointer(row);
    draw_preview_row_full(d, p, t, key, row, hov, a, false);
}

fn draw_preview_item_faded(d: &mut Draw, p: &Painter, t: Theme, key: &str, row: Rect) {
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), 0.42);
        return;
    }
    draw_preview_row_full(d, p, t, key, row, false, 0.42, false);
}

fn draw_preview_row_full(d: &mut Draw, p: &Painter, t: Theme, key: &str, row: Rect,
                         hov: bool, alpha: f32, accent: bool) {
    let (icon, sub, sc) = preview_spec(d, key);
    let r = row.shrink2(egui::vec2(2.0, 0.0));
    if hov || accent {
        p.rect_filled(r, CornerRadius::same(6),
            if accent { anim::mix(t.popup_hover, t.accent, 0.25) }
            else { anim::dim(t.popup_hover, 0.9) });
    }
    let fg = anim::dim(t.text, alpha);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 8.0),
                                 egui::vec2(16.0, 16.0));
    mono_icon(d, p, icon, ir, fg);
    let label = crate::contextmenu::label(key);
    let label_x = r.left() + 30.0;
    let hint_left = if sc.is_empty() { r.right() - 26.0 }
                    else { r.right() - 16.0 - width(p, &sc, 11.0) };
    let avail = (hint_left - 8.0 - label_x).max(16.0);
    text(p, egui::pos2(label_x, r.center().y), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, avail), 12.5, fg);
    if sub {
        mono_icon(d, p, MonoIcon::ChevronRight,
            Rect::from_min_size(egui::pos2(r.right() - 21.0, r.center().y - 7.0),
                                egui::vec2(14.0, 14.0)), anim::dim(t.text_sub, alpha));
    } else if !sc.is_empty() {
        text(p, egui::pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER,
             &sc, 11.0, anim::dim(t.text_faint, alpha));
    }
}

#[cfg(test)]
mod set_row_paint_tests {
    use super::*;

    /// 只取产品代码：断言字面量本身也在本文件里，会在测试体内自证成立。
    fn prod_src() -> &'static str {
        let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"),
                                       "/src/ui/inc/ui_06.rs"));
        &src[..src.find("#[cfg(test)]").expect("缺少测试模块")]
    }

    /// 设置行必须画出各自的 20px 行首图标；曲线行保留色块但文字回到统一左缘。
    #[test]
    fn choice_and_series_rows_draw_row_start_icons() {
        let src = prod_src();
        let body = |name: &str| {
            let start = src.find(name).unwrap_or_else(|| panic!("缺少 {name}"));
            let rest = &src[start..];
            let end = rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(rest.len());
            &rest[..end]
        };
        let dd = body("fn dropdown_row(");
        assert!(dd.contains("row_lead_icon(d, p, r, icon, t.text)"),
                "下拉行没有画行首图标");
        assert!(dd.contains("row_text("), "下拉行未走统一行文字");
        for name in ["fn set_toggle(", "fn set_info(", "fn set_plugin_text("] {
            let b = body(name);
            assert!(b.contains("row_lead_icon("), "{name} 没有画行首图标");
            assert!(b.contains("row_text("), "{name} 未走统一行文字");
            assert!(b.contains("icon: MonoIcon"), "{name} 的图标参数被改名丢弃");
        }
        for name in ["fn set_choices(", "fn set_plugin_choice("] {
            let b = body(name);
            assert!(b.contains("icon: MonoIcon"), "{name} 的图标参数被改名丢弃");
            assert!(b.contains("icon,"), "{name} 没有把 icon 交给下拉行");
        }
        let se = body("fn set_series(");
        assert!(se.contains("rect_filled(chip"), "曲线行的色块不能删");
        assert!(se.contains("row_text(p, r,"), "曲线行文字必须回到统一左缘");
    }

    /// 菜单标签的图标槽位固定 14×14 @ +10，文字右移 20。
    #[test]
    fn menu_tabs_draw_fixed_icon_slot() {
        let src = prod_src();
        let start = src.find("fn draw_contextmenu_page").expect("缺少菜单编辑页");
        let rest = &src[start..];
        let end = rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(body.contains("rr.left() + 10.0"), "菜单标签图标没有按 10 起排");
        assert!(body.contains("egui::vec2(14.0, 14.0)"), "菜单标签图标不是 14x14");
        assert!(body.contains("rr.left() + 34.0"), "菜单标签文字没有右移 20");
    }

    /// 十个菜单标签各自一个语义字形，不许两个标签共用。
    #[test]
    fn menu_tab_icons_are_distinct() {
        let mut seen: Vec<MonoIcon> = Vec::new();
        for (name, _) in crate::contextmenu::MENUS {
            let icon = menu_tab_icon(name);
            assert!(!seen.contains(&icon), "菜单标签 {name} 与其它标签共用字形");
            seen.push(icon);
        }
        assert_eq!(seen.len(), crate::contextmenu::MENUS.len());
    }

    /// 每个菜单标签都必须显式登记字形，兜底只服务未登记的新菜单。
    #[test]
    fn menu_tab_icons_are_explicitly_registered() {
        let fallback = menu_tab_icon_fallback();
        for (name, _) in crate::contextmenu::MENUS {
            assert_ne!(menu_tab_icon(name), fallback, "菜单标签 {name} 落到了兜底字形");
        }
        assert!(!crate::contextmenu::MENUS.is_empty(), "菜单注册表为空");
    }
}

