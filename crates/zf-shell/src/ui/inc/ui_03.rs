/// Title / tab strip and address bar own the FULL window width. Every other
/// top strip (command bar, blank bars, user button strips ...) is a content
/// strip: it starts at the right edge of the left sidebar. This is the ORIGINAL
/// ZenFile frame - see `chrome_content_rect`, which relies on the side panes
/// being shown before the command row.
fn strip_full_width(s: &StripSpec) -> bool { s.full }

fn draw_dock_strips(
    d: &mut Draw, ctx: &Context, tree: &mut Node,
    dock: LayoutDock, cfg: &LayoutConfig,
) {
    draw_dock_strips_filtered(d, ctx, tree, dock, cfg, None);
}

/// `only_full` = Some(true) draws just the full-width chrome rows,
/// Some(false) just the content strips; None draws both (settings band).
fn draw_dock_strips_filtered(
    d: &mut Draw, ctx: &Context, tree: &mut Node,
    dock: LayoutDock, cfg: &LayoutConfig, only_full: Option<bool>,
) {
    // 插件接管 command_bar 时，整条命令栏从布局中移除（不留空白带）。
    // 直接跳过条带，egui 的 TopBottomPanel 就不会为它保留高度。
    let chrome = chrome_mask_for_active(d, tree);
    let hide_cmd = chrome.hides(zenfile_core::plugins::ChromePart::CommandBar);
    let hide_address = chrome.hides(zenfile_core::plugins::ChromePart::AddressBar);
    let mut specs: Vec<StripSpec> = collect_strips(cfg, dock).into_iter()
        .filter(|s| {
            if hide_cmd && s.kind == LayoutKind::CommandBar { return false; }
            if hide_address && s.kind == LayoutKind::AddressBar { return false; }
            match only_full {
                None => true,
                Some(want) => strip_full_width(s) == want,
            }
        })
        .collect();
    // egui stacks bottom panels from the bottom edge upwards.
    if dock == LayoutDock::Bottom { specs.reverse(); }
    for (i, spec) in specs.into_iter().enumerate() {
        let h = strip_height(spec.kind);
        draw_strip_panel(d, ctx, &mut *tree, dock.index() * 10 + i, spec, h, false,
                         dock == LayoutDock::Bottom);
    }
}

// ---------------------------------------------------------------------------
// Region snapping in the LIVE shell: strips parked on a pane edge actually
// render there (not only in the settings preview). `inner_geometry` carves
// the bands out of the pane rect so the pane content never hides behind them.
// ---------------------------------------------------------------------------
fn inner_geometry(
    cfg: &LayoutConfig, pane: u8, mut r: Rect,
) -> (Rect, Vec<(LayoutInner, Rect)>) {
    let mut out = Vec::new();
    for edge in 0..4u8 {
        for it in cfg.inner_strips(pane, edge) {
            let thin = matches!(it.kind, LayoutKind::Separator | LayoutKind::Spacer);
            let t: f32 = if thin { 6.0 } else { 30.0 };
            let h = t.min((r.height() * 0.30).max(2.0));
            let w = t.min((r.width() * 0.30).max(2.0));
            let (sr, nr) = match edge {
                0 => (Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                        egui::pos2(r.right(), r.top() + h)),
                      Rect::from_min_max(egui::pos2(r.left(), r.top() + h), r.max)),
                2 => (Rect::from_min_max(egui::pos2(r.left(), r.bottom() - h),
                                        egui::pos2(r.right(), r.bottom())),
                      Rect::from_min_max(r.min, egui::pos2(r.right(), r.bottom() - h))),
                3 => (Rect::from_min_max(egui::pos2(r.left(), r.top()),
                                        egui::pos2(r.left() + w, r.bottom())),
                      Rect::from_min_max(egui::pos2(r.left() + w, r.top()), r.max)),
                _ => (Rect::from_min_max(egui::pos2(r.right() - w, r.top()),
                                        egui::pos2(r.right(), r.bottom())),
                      Rect::from_min_max(r.min, egui::pos2(r.right() - w, r.bottom()))),
            };
            out.push((it, sr));
            r = nr;
        }
    }
    (r, out)
}

/// A region-snapped strip is drawn as flat, labelled chrome - exactly the
/// same visual language as the outer blueprint strips.
fn kind_row_tag(kind: LayoutKind) -> usize {
    match kind {
        LayoutKind::BlankBar => 1, LayoutKind::StatusBar => 2,
        LayoutKind::TitleBar => 3, LayoutKind::AddressBar => 4,
        LayoutKind::CommandBar => 5, LayoutKind::DirectoryBar => 6,
        _ => 7,
    }
}

fn draw_inner_strip(d: &mut Draw, ui: &Ui, r: Rect,
                    kind: LayoutKind, chips: &[LayoutButton]) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    if !chips.is_empty() {
        // A blank / status bar parked inside a pane is a real container.
        let ch = (r.height() - 6.0).clamp(12.0, 28.0);
        native_chip_row(d, ui, r.left() + 6.0, None, r.top() + 3.0,
                        ch, chips, 300 + kind_row_tag(kind), true);
        return;
    }
    if kind == LayoutKind::Separator {
        p.line_segment([egui::pos2(r.left() + 4.0, r.center().y),
                        egui::pos2(r.right() - 4.0, r.center().y)],
                       Stroke::new(1.0_f32, t.border));
        return;
    }
    if kind == LayoutKind::Spacer { return; }
    let bottom_edge = r.height() < r.width();
    if bottom_edge {
        p.line_segment([egui::pos2(r.left(), r.bottom() - 0.5),
                        egui::pos2(r.right(), r.bottom() - 0.5)],
                       Stroke::new(1.0_f32, t.border));
    }
    let ic = (r.height().min(20.0) - 4.0).clamp(7.0, 14.0);
    mono_icon(d, p, layout_editor::kind_icon(kind),
              Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - ic * 0.5),
                                  egui::vec2(ic, ic)), t.text_faint);
    if r.width() > 70.0 {
        text(p, egui::pos2(r.left() + ic + 14.0, r.center().y), Align2::LEFT_CENTER,
             &fit(p, kind.label(), 11.0, r.width() - ic - 22.0), 11.0, t.text_sub);
    }
}

/// Settings tab: the real blueprint is rendered LIVE in a fixed-height band.
/// Strips are proportionally compressed (and padded with a blank strip when
/// removed) so the settings surface - and the palette under the user's cursor
/// - never moves, while every order / chip change is visible immediately.
// 「设置」页只保留标题栏 + 目录/地址栏；命令栏那一整行不再出现。
const SETTINGS_TOP_BAND: f32 = TITLE_H + ADDRESS_H;
const SETTINGS_BOTTOM_BAND: f32 = STATUS_H;

fn draw_live_band(
    d: &mut Draw, ctx: &Context, tree: &mut Node,
    mut specs: Vec<StripSpec>, band: f32, bottom: bool, tag: usize,
) {
    let total: f32 = specs.iter().map(|s| strip_height(s.kind)).sum();
    let scale = if total > band { band / total } else { 1.0 };
    if bottom { specs.reverse(); }
    let mut items: Vec<(StripSpec, f32)> = specs.into_iter()
        .map(|s| { let h = (strip_height(s.kind) * scale).max(3.0); (s, h) })
        .collect();
    let used: f32 = items.iter().map(|(_, h)| *h).sum();
    if used < band {
        let filler = StripSpec {
            key: 900 + tag, kind: LayoutKind::BlankBar, chips: Vec::new(),
            full: false, title_role: 0,
        };
        if bottom { items.insert(0, (filler, band - used)); }
        else { items.push((filler, band - used)); }
    }
    let compact = scale < 0.82;
    for (i, (spec, h)) in items.into_iter().enumerate() {
        draw_strip_panel(d, ctx, &mut *tree, tag * 100 + i, spec, h,
                         compact, bottom);
    }
}

/// A side pane with a 6 px grab strip on its inner edge. Dragging that strip
/// writes the width straight back into the persisted layout.
fn draw_side_pane(
    d: &mut Draw, ctx: &Context, tree: &Node,
    is_nav: bool, left: bool, w: f32, panel_id: &str, tag: u8, pane_id: u8,
) {
    let t = d.theme;
    let cfg = d.cfg.layout;
    let fill = if is_nav { t.chrome } else { t.surface };
    let panel = if left { egui::SidePanel::left(Id::new(panel_id)) }
                else { egui::SidePanel::right(Id::new(panel_id)) };
    panel
        .exact_width(w.max(1.0))
        .frame(egui::Frame::NONE.fill(fill))
        .show_separator_line(false)
        .resizable(false)
        .show(ctx, |ui| {
            let r = ui.max_rect();
            let painter = ui.painter().clone();
            let p = &painter;
            p.rect_filled(r, CornerRadius::ZERO, fill);
            let sash = if left {
                Rect::from_min_size(egui::pos2(r.right() - SASH_W, r.top()),
                                    egui::vec2(SASH_W, r.height()))
            } else {
                Rect::from_min_size(egui::pos2(r.left(), r.top()),
                                    egui::vec2(SASH_W, r.height()))
            };
            if is_nav { draw_nav(d, ui, tree); } else { draw_preview(d, ui, tree); }

            // Region-snapped strips live inside this pane too.
            let (_, strips) = inner_geometry(&cfg, pane_id, r);
            for (it, sr) in strips {
                let chips: Vec<LayoutButton> = cfg.bar_buttons(it.id)
                    .iter().map(|x| x.btn).collect();
                draw_inner_strip(d, &*ui, sr, it.kind, &chips);
            }

            // 同样登记给框选让路（导航窗格分界也是 raw-input 手势的禁区）。
            d.press.sash_rects.push(sash.expand2(egui::vec2(2.0, 0.0)));
            let grip = ui.interact(sash, ui.id().with(("sash", panel_id)), Sense::click_and_drag());
            let active = d.press.layout_drag.map(|g| g.tag == tag).unwrap_or(false);
            // 悬停或拖动中保持左右调整光标，松手后才由其它控件改回去。
            if grip.hovered() || active {
                d.ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            let hv = anim::fade(d.ctx, ("sash-h", panel_id), grip.hovered() || active, anim::HOVER);

            if hv > 0.001 || active {
                p.rect_filled(sash, CornerRadius::ZERO,
                              anim::dim(t.accent, hv * 0.22 + if active { 0.22 } else { 0.0 }));
            }
            for k in -1..=1 {
                p.circle_filled(egui::pos2(sash.center().x, sash.center().y + k as f32 * 7.0),
                                1.3, anim::mix(t.text_faint, t.accent,
                                               hv.max(if active { 1.0 } else { 0.0 })));
            }
            let cur = if is_nav { d.cfg.layout.nav_width } else { d.cfg.layout.preview_width };
            if let Some(nw) = sash_width(d, sash, tag, cur, if left { 1.0 } else { -1.0 }) {
                let mut l = d.cfg.layout;
                if is_nav { l.nav_width = nw; } else { l.preview_width = nw; }
                emit(d, Action::SetLayout(l));
            }
        });
}

/// Narrow side dock for blank bars, spacers, separators and dropped buttons.
fn draw_side_strip(d: &mut Draw, ctx: &Context, dock: LayoutDock, key: usize, kind: LayoutKind) {
    let t = d.theme;
    let left = dock == LayoutDock::Left;
    let w = match kind {
        LayoutKind::Spacer => 12.0,
        LayoutKind::Separator => 3.0,
        LayoutKind::Button(_) => 104.0,
        _ => 92.0,
    };
    let panel = if left { egui::SidePanel::left(Id::new(("zf-side", dock.index(), key))) }
                else { egui::SidePanel::right(Id::new(("zf-side", dock.index(), key))) };
    panel.exact_width(w).frame(egui::Frame::NONE.fill(t.chrome))
        .show_separator_line(false).resizable(false)
        .show(ctx, |ui| {
            let r = ui.max_rect();
            let p = ui.painter().clone();
            p.rect_filled(r, CornerRadius::ZERO, t.chrome);
            if kind == LayoutKind::Separator {
                p.line_segment([egui::pos2(r.center().x, r.top()), egui::pos2(r.center().x, r.bottom())],
                               Stroke::new(1.0_f32, t.border));
                return;
            }
            if kind == LayoutKind::Spacer { return; }
            if let LayoutKind::Button(b) = kind {
                let br = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.top() + 10.0),
                                             egui::vec2(r.width() - 16.0, 28.0));
                let resp = ui.interact(br, ui.id().with(("zf-side-btn", key)), Sense::click());
                let hv = anim::fade(d.ctx, ("zf-side-h", key), resp.hovered(), anim::HOVER);
                p.rect_filled(br, CornerRadius::same(5), anim::mix(t.control_bg, t.control_hover, hv));
                mono_icon(d, &p, layout_editor::kind_icon(kind),
                          Rect::from_min_size(egui::pos2(br.left() + 6.0, br.center().y - 7.0),
                                              egui::vec2(14.0, 14.0)), t.text_sub);
                text(&p, egui::pos2(br.left() + 24.0, br.center().y), Align2::LEFT_CENTER,
                     b.label(), 10.5, t.text);
                if released_r(d, &resp) { layout_button_action(d, b, br); }
                return;
            }
            text(&p, egui::pos2(r.left() + 8.0, r.top() + 14.0), Align2::LEFT_TOP,
                 &fit(&p, kind.label(), 10.0, r.width() - 16.0), 10.0, t.text_faint);
        });
}

fn draw_side_dock(d: &mut Draw, ctx: &Context, tree: &Node, dock: LayoutDock) {
    let cfg = d.cfg.layout;
    let left = dock == LayoutDock::Left;
    // 插件可通过 host_chrome 的 preview_pane 声明隐藏右侧「详细信息」窗格，
    // 阅读器页面不应再显示文件属性面板。
    let chrome = chrome_mask_for_active(d, tree);
    let tasks_active = tree.pane(d.active_leaf)
        .map(|p| is_tasks(&p.tab().path)).unwrap_or(false);
    let hide_preview = tasks_active || chrome.hides(zenfile_core::plugins::ChromePart::PreviewPane);
    let hide_nav = (tasks_active && !crate::taskprefs::get().nav_side)
        || chrome.hides(zenfile_core::plugins::ChromePart::NavPane);
    for (i, b) in cfg.blocks(dock).iter().enumerate() {
        match b.kind {
            LayoutKind::NavPane | LayoutKind::DirectoryBar => {
                if hide_nav { continue; }
                draw_side_pane(d, ctx, tree, true, left, cfg.nav_width,
                               &format!("zf-nav-{}-{}", dock.index(), i), (10 + i) as u8, b.id);
            }
            LayoutKind::PreviewPane => {
                if hide_preview { continue; }
                draw_side_pane(d, ctx, tree, false, left, cfg.preview_width,
                               &format!("zf-preview-{}-{}", dock.index(), i), (20 + i) as u8, b.id);
            }
            _ => draw_side_strip(d, ctx, dock, i, b.kind),
        }
    }
}

pub fn draw_all(d: &mut Draw, tree: &mut Node, live: &crate::live_blur::LiveBlur) {
    crate::app::diag_ui_begin();
    // 命中区按帧登记，旧矩形不能跨帧存活。
    crate::hit::begin_frame();
    let ctx = d.ctx;
    let t = d.theme;
    // The backdrop must be the FIRST shape in the shared background layer.
    // Top/side/central egui Panels all paint into `LayerId::background()`;
    // drawing here means every one of them (title bar, address bar, side
    // docks, status bar AND the content) sits on top of the same image, so a
    // custom background / Acrylic blur spans the WHOLE window, not just the
    // central content rect.
    let bd = d.backdrop;
    let bd_conf = d.backdrop_conf.clone();
    let base_theme = d.base_theme;
    let material_on = d.backdrop.has_custom() || bd_conf.window != Material::None;
    if material_on {
        let bp = ctx.layer_painter(egui::LayerId::background());
        bd.paint_window(&bp, ctx.screen_rect(), base_theme, &bd_conf,
                         crate::backdrop::Backdrop::screen_rect(ctx));
    }
    crate::app::diag_stage("u_backdrop");
    // Rebuilt every frame. `prev_rows` is last frame's snapshot and is what
    // gesture dispatch uses to tell a row press from an empty-space press.
    d.press.nav_targets.clear();
    d.press.pane_targets.clear();
    d.press.drag_hints.clear();
    d.press.stage_rect = None;
    d.press.stage_rows.clear();
    d.press.stage_remove.clear();
    d.press.stage_panel_rect = None;
    d.press.stage_panel_click = false;
    d.press.search_rect = None;
    // 分界条矩形每帧由各自的 sash 重新登记（窗格 / 导航 / 预览）。
    d.press.sash_rects.clear();
    d.press.prev_rows = std::mem::take(&mut d.press.hit_cache);
    // A completed OLE drag ate the release. Keep the latch for the one frame
    // that may still report it, then clear it once everything is idle.
    let input_settled = d.ctx.input(|i| !i.pointer.any_down()
        && !i.pointer.primary_released() && !i.pointer.secondary_released());
    if input_settled { d.press.swallow_release = false; }

    // Inline rename is a modal text edit. Handle Enter / Escape ONCE here,
    // before the virtualised row loop: the renamed row can scroll out of view,
    // in which case its TextEdit is never created and `Memory::focused()` is
    // empty - the old row-local handler then let the global Enter shortcut
    // walk INTO the folder instead of committing the new name.
    if d.rename.is_some() {
        // A right-click INSIDE the rename box is judged as the input field,
        // before any folder-background or file-row hit test can claim it.
        if let Some(r) = d.press.rename_rect {
            if secondary_released(d, r) {
                let mp = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(r.center());
                open_menu(d, MenuId::Text(TEXT_RENAME), mp);
            }
        }
        // 编辑框的矩形每帧由 `draw_inline_rename` 重新登记。先清掉上一帧的，
        // 否则那一行滚出视口后旧矩形还留着，右键会落到「已经不存在的框」上。
        d.press.rename_rect = None;
    }
    // 模态确认弹窗打开时，回车 / Esc 归弹窗，不能顺手提交内联重命名。
    if d.rename.is_some() && !d.address_editing && d.confirm.is_none() {
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let enter = ctx.input(|i| i.key_released(egui::Key::Enter));
        if esc {
            d.rename = None;
            d.rename_path = None;
            d.press.rename_rect = None;
        } else if enter {
            d.press.rename_rect = None;
            if let Some((rl, _, name, _)) = d.rename.take() {
                emit(d, Action::Rename { leaf: rl, new_name: name });
            }
        }
    }
    // The settings tab is a full-page surface: Explorer's side panes step aside.
    let settings_active = tree.pane(d.active_leaf)
        .map(|p| is_settings(&p.tab().path)).unwrap_or(false);

    // The file tab renders the REAL blueprint. The settings tab keeps its
    // ORIGINAL, fixed chrome: title strip + the two slim settings rows +
    // status bar, with no blueprint chips or icon rows painted over it.
    // Blueprint edits are shown live by the WYSIWYG preview inside the
    // settings page, so the real window never changes while editing.
    let cfg = d.cfg.layout;
    if settings_active {
        // 两条固定栏：标题栏 + 资源管理器式目录/地址栏。原先第三条命令栏
        // 只画「设置 › 分区名」这一行冗余文字，已整行移除。
        let fixed = vec![
            StripSpec { key: 0, kind: LayoutKind::TitleBar,
                        chips: LayoutKind::TitleBar.default_buttons().to_vec(),
                        full: true, title_role: 0 },
            StripSpec { key: 1, kind: LayoutKind::AddressBar,
                        chips: LayoutKind::AddressBar.default_buttons().to_vec(),
                        full: true, title_role: 0 },
        ];
        draw_live_band(d, ctx, &mut *tree, fixed, SETTINGS_TOP_BAND, false, 0);
        let bottom = vec![
            StripSpec { key: 0, kind: LayoutKind::StatusBar, chips: Vec::new(),
                        full: false, title_role: 0 },
        ];
        draw_live_band(d, ctx, &mut *tree, bottom, SETTINGS_BOTTOM_BAND, true, 1);
    } else {
        // Frame order (this is what `chrome_content_rect` documents):
        //  1. full-width chrome: tab strip + address bar
        //  2. side panes FIRST: they own the whole column from the address bar
        //     down to the very bottom of the window (no status strip may eat
        //     into the navigation/preview pane)
        //  3. content strips (command bar, blank bars, ...) and the bottom
        //     status strip are shown AFTER the side panes, so egui clips both
        //     to the area between them. The sidebar gets the top AND bottom
        //     space back.
        //  4. center dock strips, then the central panel
        draw_dock_strips_filtered(d, ctx, &mut *tree, LayoutDock::Top, &cfg, Some(true));
        draw_side_dock(d, ctx, tree, LayoutDock::Left);
        draw_side_dock(d, ctx, tree, LayoutDock::Right);
        draw_dock_strips_filtered(d, ctx, &mut *tree, LayoutDock::Top, &cfg, Some(false));
        draw_dock_strips(d, ctx, &mut *tree, LayoutDock::Center, &cfg);
        draw_dock_strips(d, ctx, &mut *tree, LayoutDock::Bottom, &cfg);
    }

    // Backdrop is the bottom layer. With a material or custom background the
    // frame fill is transparent so the image / blurred wallpaper is visible
    // through the semi-transparent pane veils derived in `Backdrop::themed`.
    let frame_fill = if material_on { Color32::TRANSPARENT } else { t.list_bg };
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(frame_fill))
        .show(ctx, |ui| {
            let full = ui.available_rect_before_wrap();
            if !material_on {
                ui.painter().rect_filled(full, CornerRadius::ZERO, t.list_bg);
            }
            // Region snapping: a bar dropped on the TOP edge of the content
            // pane must really appear there in the live window, with the file
            // list pushed down instead of being covered by it.
            // The settings surface must NEVER move (its rail / palette hit
            // boxes are calibrated to a fixed rect), so region strips are
            // applied to the real file tab only; settings shows the change in
            // its WYSIWYG preview instead.
            let content_id = d.cfg.layout.find_kind(LayoutKind::Content)
                .and_then(|(dk, idx)| d.cfg.layout.blocks(dk).get(idx).map(|b| b.id));
            let (rect, strips) = match (settings_active, content_id) {
                (false, Some(id)) => inner_geometry(&d.cfg.layout, id, full),
                _ => (full, Vec::new()),
            };
            // Even without a Content brick the central panel stays alive, so
            // the settings tab can always be used to put it back.
            if !d.cfg.layout.has(LayoutKind::Content) {
                let hint = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 26.0));
                ui.painter().rect_filled(hint, CornerRadius::ZERO, t.control_bg);
                text(ui.painter(), egui::pos2(hint.left() + 12.0, hint.center().y),
                     Align2::LEFT_CENTER,
                     "内容区已从布局中移除 · 到 设置 → 布局 把「内容区」积木拖回来",
                     11.0, t.text_sub);
                let shrunk = Rect::from_min_max(
                    egui::pos2(rect.left(), hint.bottom()), rect.max);
                draw_split(d, ui, tree, shrunk);
            } else {
                draw_split(d, ui, tree, rect);
            }
            for (it, sr) in strips {
                let chips: Vec<LayoutButton> = cfg.bar_buttons(it.id)
                    .iter().map(|x| x.btn).collect();
                draw_inner_strip(d, &*ui, sr, it.kind, &chips);
            }
        });

    crate::app::diag_stage("u_center"); // 标题栏/导航/列表/状态栏（CentralPanel）
    draw_menus(d, ctx, tree, live);
    draw_radial_new(d, ctx);
    draw_search_panel(d, ctx, tree);
    draw_restore_prompt(d, ctx);
    draw_open_with(d, ctx);
    draw_cloud_login(d, ctx);
    draw_cloud_logout_confirm(d, ctx);
    draw_confirm(d, ctx);
    dialogs::draw_rename_failure_window(d, ctx);
    draw_properties_window(d, ctx);
    dialogs::draw_format_window(d, ctx);
    dialogs::draw_space_window(d, ctx);
    draw_operations_window(d, ctx);
    // One ghost for the entire window, including virtual pages. Must run
    // after draw_leaf has had a chance to consume an internal release.
    draw_global_drag(d, ctx);
    draw_split_drag_preview(d);
    draw_plugin_fx(d, ctx);
    draw_ai_panel(d, ctx);
    // 新的通知 toast：右侧滑入、悬停暂停、离场滑出；旧的 30px 药丸层不再绘制。
    crate::notify::draw(ctx, &d.theme, &mut *d.mono_icons);
    crate::app::diag_stage("u_popups");
}

fn properties_probe_allowed(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path)
}

fn properties_fallback_target(
    path: &Path,
    selected: Option<&Path>,
    first_entry: Option<&Path>,
) -> Option<PathBuf> {
    if selected.is_some() || !properties_probe_allowed(path) {
        return properties_fallback_target_with_local(path, selected, first_entry, None);
    }
    let local_first = std::fs::read_dir(path).ok()
        .and_then(|mut entries| entries.next())
        .and_then(|entry| entry.ok().map(|entry| entry.path()));
    properties_fallback_target_with_local(
        path,
        selected,
        first_entry,
        local_first.as_deref(),
    )
}

/// Pure F8 target selection. `local_first` is the first path produced by the
/// production `read_dir`; tests inject a fixed enumeration result. Cloud paths
/// ignore it and use only current entries or the virtual current directory.
fn properties_fallback_target_with_local(
    path: &Path,
    selected: Option<&Path>,
    first_entry: Option<&Path>,
    local_first: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(selected) = selected {
        return Some(selected.to_path_buf());
    }
    if crate::cloud::path::cloud_namespace_candidate(path) {
        if !is_cloud(path) {
            return None;
        }
        return first_entry.map(|entry| entry.to_path_buf())
            .or_else(|| Some(path.to_path_buf()));
    }
    local_first.map(|entry| entry.to_path_buf())
        .or_else(|| Some(path.to_path_buf()))
}

/// 预览层：悬停浮层先画，遮罩层后画（永远盖在最上面）。
pub fn draw_preview_layers(d: &mut Draw) {
    draw_hover_preview(d);
    draw_preview_overlay(d);
}

// ---------------------------------------------------------------------------
// AI 助手抽屉（窗口内展示，全部 egui 自绘）
// ---------------------------------------------------------------------------

const AI_PAD: f32 = 14.0;
const AI_HEAD_H: f32 = 52.0;
const AI_INPUT_H: f32 = 100.0;
const AI_RADIUS: f32 = 10.0;
/// 展开的「模型参数」浮块高度：备注 + 两个滑块 + 三个开关 + 两个按钮。
const PARAM_H: f32 = 196.0;

fn ai_tint(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (255.0 * a.clamp(0.0, 1.0)) as u8)
}

fn ai_block(p: &Painter, r: Rect, radius: f32, fill: Color32, edge: Color32) {
    p.rect_filled(r, CornerRadius::same(radius as u8), fill);
    if edge.a() > 0 {
        p.rect_stroke(r, CornerRadius::same(radius as u8),
                      Stroke::new(1.0_f32, edge), egui::StrokeKind::Inside);
    }
}

fn ai_clip_text(p: &Painter, s: &str, size: f32, max_w: f32) -> String {
    if p.layout_no_wrap(s.to_owned(), body_font(size), Color32::WHITE).size().x <= max_w {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if p.layout_no_wrap(t, body_font(size), Color32::WHITE).size().x <= max_w {
            lo = mid;
        } else { hi = mid - 1; }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// AI 抽屉专用的图标按钮（悬停淡入 / 按下收缩）。
fn ai_icon_btn(d: &mut Draw, ui: &Ui, r: Rect, icon: MonoIcon, key: impl std::hash::Hash,
               enabled: bool, active: bool) -> bool {
    let h = egui::util::hash(&key);
    let resp = ui.interact(r, Id::new(("ai-ib", h)), Sense::click());
    let t = d.theme;
    let hov = anim::fade(d.ctx, ("ai-ib-h", h), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("ai-ib-p", h),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = crate::anim::scale(r, press);
    let p = ui.painter().clone();
    if active {
        p.rect_filled(rr, CornerRadius::same(7), t.row_selected);
    } else if hov > 0.001 {
        p.rect_filled(rr, CornerRadius::same(7), anim::dim(t.control_hover, hov));
    }
    let fg = if !enabled { t.text_faint } else if active { t.accent } else { t.text_sub };
    let sz = 16.0_f32.min(rr.width() - 8.0).max(10.0);
    mono_icon(d, &p, icon, Rect::from_center_size(rr.center(), egui::vec2(sz, sz)), fg);
    enabled && resp.clicked()
}

fn ai_small_button(d: &mut Draw, ui: &Ui, r: Rect, key: &str, label: &str,
                   primary: bool) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("ai-sb", key)), Sense::click());
    let hov = anim::fade(d.ctx, ("ai-sb-h", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("ai-sb-p", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let (base, fg) = if primary { (t.accent, t.on_accent) } else { (t.control_bg, t.text) };
    let p = ui.painter();
    ai_block(p, rr, 7.0, anim::mix(base, Color32::WHITE, hov * 0.12),
             if primary { t.accent } else { t.control_border });
    text(p, rr.center(), Align2::CENTER_CENTER, label, 11.5, fg);
    resp.clicked()
}

/// 忙碌指示：三个点依次呼吸。用于「拉取中…」这类没有进度的等待。
fn ai_dots(p: &Painter, center: egui::Pos2, time: f32, color: Color32) {
    for i in 0..3 {
        let ph = (time * 2.4 - i as f32 * 0.34).rem_euclid(1.0);
        let k = if ph < 0.5 { ph * 2.0 } else { (1.0 - ph) * 2.0 };
        p.circle_filled(egui::pos2(center.x + i as f32 * 7.0, center.y),
                        1.6 + k * 1.0, anim::dim(color, 0.25 + 0.75 * k));
    }
}

fn ai_segment(d: &mut Draw, ui: &Ui, p: &Painter, r: Rect, key: impl std::hash::Hash,
              label: &str, on: bool) -> bool {
    let t = d.theme;
    let h = egui::util::hash(&key);
    let resp = ui.interact(r, Id::new(("ai-seg", h)), Sense::click());
    let hov = anim::fade(d.ctx, ("ai-seg-h", h), resp.hovered(), anim::HOVER);
    let fill = if on { t.accent } else { anim::mix(t.control_bg, t.control_hover, hov) };
    ai_block(p, r, 6.0, fill, if on { t.accent } else { t.control_border });
    text(p, r.center(), Align2::CENTER_CENTER, label, 10.0,
         if on { t.on_accent } else { t.text_sub });
    resp.clicked()
}

fn ai_row(d: &mut Draw, ui: &Ui, r: Rect, key: impl std::hash::Hash, label: &str,
          right: Option<&str>, selected: bool) -> bool {
    let t = d.theme;
    let h = egui::util::hash(&key);
    let resp = ui.interact(r, Id::new(("ai-row", h)), Sense::click());
    let hov = anim::fade(d.ctx, ("ai-row-h", h), resp.hovered(), anim::HOVER);
    let p = ui.painter();
    if selected || hov > 0.001 {
        let f = if selected { anim::mix(t.popup, t.row_selected, 0.55) }
                else { anim::mix(t.popup, t.control_hover, hov) };
        p.rect_filled(r, CornerRadius::same(6), f);
    }
    text(p, egui::pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER,
         &ai_clip_text(p, label, 12.0, r.width() - 70.0), 12.0,
         if selected { t.accent } else { t.text });
    if let Some(rr) = right {
        text(p, egui::pos2(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER,
             &ai_clip_text(p, rr, 10.0, r.width() * 0.5), 10.0, t.text_faint);
    }
    resp.clicked()
}

/// 在 `area`（内容区右缘，完整面板矩形）内绘制 AI 抽屉。
///
/// 全部交互都在主窗口里：没有独立窗口，因此不会再有「闪一下」和额外
/// CPU 开销；面板不再盖住窗口外的东西。
pub fn draw_ai_panel(d: &mut Draw, ctx: &Context) {
    // 模型条 / 编辑器产生的设置改动交给宿主落盘。
    if !d.ai.pending.is_empty() {
        for (key, value) in std::mem::take(&mut d.ai.pending) {
            d.actions.push(Action::SetPluginSetting {
                plugin: "zenfile.ai".into(), key, value,
            });
        }
    }
    if d.ai.want_pick_files {
        d.ai.want_pick_files = false;
        d.actions.push(Action::PickAiAttachments);
    }
    if d.ai.want_settings {
        d.ai.want_settings = false;
        // mini 版没有插件分区，AI 面板的「设置」也就没有落点。
        #[cfg(feature = "plugins")]
        {
            d.actions.push(Action::SetSettingsSection(SEC_PLUGINS));
            d.actions.push(Action::OpenSettings);
            d.actions.push(Action::SetPluginDetail(Some("zenfile.ai".into())));
        }
    }

    let active = crate::ai::active(d.ai);
    let was: bool = ctx.data(|m| m.get_temp(Id::new("zf-ai-was-active")).unwrap_or(false));
    if was != active { ctx.data_mut(|m| m.insert_temp(Id::new("zf-ai-was-active"), active)); }
    if !active && !was {
        // 已经彻底收起：清掉可能残留的点击禁区，否则那块区域会一直吞点击。
        ctx.data_mut(|m| m.remove_temp::<Option<Rect>>(Id::new("zf-ai-block")));
        return;
    }

    let p = crate::ai::progress(d.ai);
    if crate::ai::animating(d.ai, p) { ctx.request_repaint_after(Duration::from_millis(16)); }
    if !active { return; }

    let screen = ctx.screen_rect();
    let ppp = ctx.pixels_per_point().max(0.01);
    // 宽度：优先取配置值，窗口太窄时按比例收。
    let w = (crate::ai::PANEL_W * ppp).min(screen.width() * 0.45).max(300.0);
    // 抽屉必须从「所有顶部条带都画完之后」的那条线开始，否则会盖住命令栏。
    // used_rect 里含标题/地址/命令条，但底部状态栏也被算进来了；只取顶部边。
    let used = ctx.used_rect();
    let top = used.top().max(screen.top() + crate::theme::TITLE_H
                             + crate::theme::ADDRESS_H + crate::theme::COMMAND_H);
    let bottom = screen.bottom() - crate::theme::STATUS_H;
    let area = Rect::from_min_max(
        egui::pos2(screen.right() - w, top.min(bottom - 120.0)),
        egui::pos2(screen.right(), bottom));

    // 抽屉盖住的区域要拦下 raw-input：列表行、命令栏都不该响应。
    ctx.data_mut(|m| m.insert_temp(Id::new("zf-ai-block"), Some(area)));

    let _ = egui::Area::new(Id::new("zf-ai-drawer"))
        .fixed_pos(area.min)
        .order(egui::Order::Foreground)
        .constrain(false)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_clip_rect(area);
            let full = Rect::from_min_size(area.min, area.size());
            ui.allocate_exact_size(full.size(), Sense::hover());
            ai_panel_body(d, ui, full, p);
        });
}

fn ai_panel_body(d: &mut Draw, ui: &mut Ui, area: Rect, a: f32) {
    let ctx = ui.ctx().clone();
    let t = d.theme;
    let pnt = ui.painter().clone();
    // 抽屉滑入：整体从右侧平移 + 淡入。
    let slide = (1.0 - a) * 28.0;
    let r = area.translate(egui::vec2(slide, 0.0));
    // 左缘一道分隔线 + 淡淡的投影，和主程序的侧栏语气一致。
    pnt.rect_filled(r.translate(egui::vec2(-6.0, 0.0)),
                    CornerRadius::ZERO, Color32::from_black_alpha((18.0 * a) as u8));
    pnt.rect_filled(r, CornerRadius::ZERO, ai_tint(t.surface, a));
    pnt.line_segment([r.left_top(), r.left_bottom()],
                     Stroke::new(1.0_f32, ai_tint(t.border, a)));

    // ---- 头部 ----
    let head = Rect::from_min_size(r.min, egui::vec2(r.width(), AI_HEAD_H));
    let orb = egui::pos2(head.left() + AI_PAD + 15.0, head.center().y);
    let busy = d.ai.busy || d.ai.voice.recording;
    let pulse = if busy { 0.5 + 0.5 * (ctx.input(|i| i.time) as f32 * 2.4).sin() } else { 0.55 };
    let glow = if d.ai.voice.recording { t.danger } else { t.accent };
    pnt.circle_filled(orb, 15.0 + pulse * 1.5, ai_tint(glow, 0.16 * a));
    pnt.circle_filled(orb, 10.0, ai_tint(glow, 0.95 * a));
    pnt.circle_filled(orb, 3.2, ai_tint(Color32::WHITE, 0.9 * a));
    text(&pnt, egui::pos2(orb.x + 25.0, head.center().y - 8.0), Align2::LEFT_CENTER,
         "ZenFile AI", 14.0, ai_tint(t.text, a));
    let sub = if d.ai.voice.recording {
        format!("正在录音 {:.1}s", d.ai.voice.started
            .map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.0))
    } else if d.ai.busy { "正在思考…".to_owned() }
    else if let Some(pr) = d.ai.active_provider() { pr.short() }
    else { "未配置提供商".to_owned() };
    text(&pnt, egui::pos2(orb.x + 25.0, head.center().y + 9.0), Align2::LEFT_CENTER,
         &ai_clip_text(&pnt, &sub, 10.0, head.width() - 120.0), 10.0,
         ai_tint(t.text_faint, a));

    let close_r = Rect::from_center_size(
        egui::pos2(head.right() - AI_PAD - 12.0, head.center().y),
        egui::vec2(26.0, 26.0));
    if ai_icon_btn(d, ui, close_r, MonoIcon::Dismiss, "ai-close", true, false) {
        d.ai.toggle();
    }
    let plus_r = Rect::from_center_size(
        egui::pos2(close_r.left() - 26.0, head.center().y), egui::vec2(26.0, 26.0));
    if ai_icon_btn(d, ui, plus_r, MonoIcon::Add, "ai-new-chat", true, false) {
        d.ai.messages.clear();
        d.ai.attachments.clear();
        d.ai.input.clear();
        d.ai.onboarding_dismissed = true;
    }
    pnt.line_segment([egui::pos2(r.left() + AI_PAD, head.bottom()),
                      egui::pos2(r.right() - AI_PAD, head.bottom())],
                     Stroke::new(1.0_f32, ai_tint(t.divider, a)));

    // ---- 底部输入区（几何先行，消息区吃掉剩余）----
    let input = Rect::from_min_max(
        egui::pos2(r.left() + AI_PAD, r.bottom() - AI_PAD - AI_INPUT_H),
        egui::pos2(r.right() - AI_PAD, r.bottom() - AI_PAD));
    let body = Rect::from_min_max(
        egui::pos2(r.left(), head.bottom() + 1.0),
        egui::pos2(r.right(), input.top() - 10.0));

    // ---- 主体：未配置 → 引导；否则 → 消息 ----
    // 页面切换（会话/引导）整体做一次淡入上浮，避免硬切。
    let page = crate::ai::page(d.ai);
    let pg = anim::since_change(&ctx, "ai-page", page, anim::NORMAL);
    let body = body.translate(egui::vec2(0.0, (1.0 - pg) * 8.0));
    let ba = a * pg;
    if !d.ai.ready() {
        // 没有可用提供商（包括旧配置缺密钥）→ 引导添加，而不是假装已连接。
        ai_empty_state(d, ui, &pnt, body, ba);
    } else {
        ai_message_list(d, ui, &pnt, body, ba);
        ai_input_box(d, ui, &pnt, input, ba);
    }
    // 设置弹窗是覆盖在整块抽屉上的浮层，而不是挤进主体区域。
    if d.ai.editing.is_some() {
        ai_provider_editor(d, ui, &pnt, r, a);
    }
}

fn ai_empty_state(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    // 引导卡从下方 12px 淡入上浮，图标再错开半拍，避免整块"啪"地出现。
    let cin = anim::enter(d.ctx, "ai-empty-in", 0.0, 0.26);
    let a = a * cin;
    let w = (area.width() - AI_PAD * 2.0).min(330.0);
    let card = Rect::from_center_size(
        egui::pos2(area.center().x, area.center().y + (1.0 - cin) * 12.0),
        egui::vec2(w, 230.0));
    ai_block(p, card, AI_RADIUS, ai_tint(t.control_bg, a), ai_tint(t.control_border, a));
    let ic = egui::pos2(card.center().x, card.top() + 48.0);
    let orb = anim::enter(d.ctx, "ai-empty-orb", 0.06, 0.28);
    p.circle_filled(ic, 21.0 * (0.85 + 0.15 * orb), ai_tint(t.accent, 0.14 * a));
    mono_icon(d, p, MonoIcon::Spark,
              Rect::from_center_size(ic, egui::vec2(22.0, 22.0)), ai_tint(t.accent, a * orb));
    text(p, egui::pos2(card.center().x, card.top() + 88.0), Align2::CENTER_CENTER,
         "还没有配置模型提供商", 13.0, ai_tint(t.text, a));
    text(p, egui::pos2(card.center().x, card.top() + 110.0), Align2::CENTER_CENTER,
         "填入接口地址与密钥后即可对话。", 10.0, ai_tint(t.text_sub, a));
    text(p, egui::pos2(card.center().x, card.top() + 128.0), Align2::CENTER_CENTER,
         "支持任何 OpenAI 兼容服务，本地端点可免密钥。", 10.0, ai_tint(t.text_sub, a));
    let btn = Rect::from_center_size(
        egui::pos2(card.center().x, card.bottom() - 46.0), egui::vec2(158.0, 32.0));
    if ai_small_button(d, ui, btn, "ai-add-provider", "添加提供商", true) {
        d.ai.start_new_provider();
    }
    text(p, egui::pos2(area.center().x, card.bottom() + 24.0), Align2::CENTER_CENTER,
         "随时可在输入框左侧的设置里增删提供商", 9.5, ai_tint(t.text_faint, a));
}

// ---- 滑块：值 → 轨道位置，拖动即时反馈 ----
fn ai_slider(d: &mut Draw, ui: &Ui, p: &Painter, r: Rect, key: impl std::hash::Hash,
             frac: f32, label: &str, value: &str) -> Option<f32> {
    let t = d.theme;
    let h = egui::util::hash(&key);
    let resp = ui.interact(r, Id::new(("ai-sl", h)), Sense::click_and_drag());
    let track = Rect::from_center_size(r.center(), egui::vec2(r.width() - 4.0, 4.0));
    p.rect_filled(track, CornerRadius::same(2), t.control_border);
    // 点击/键盘改档时滑块自己滑过去；拖动时直接跟手，不能有滞后。
    let knob_key = ("ai-sl-knob", h);
    let f = if resp.dragged() {
        let q = resp.interact_pointer_pos()
            .map(|q| ((q.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0))
            .unwrap_or(frac);
        anim::snap(d.ctx, knob_key, q);
        q
    } else {
        anim::number(d.ctx, knob_key, frac.clamp(0.0, 1.0), 0.16)
    };
    let knob_x = track.left() + track.width() * f;
    let fill = Rect::from_min_max(track.min, egui::pos2(knob_x, track.bottom()));
    p.rect_filled(fill, CornerRadius::same(2), t.accent);
    let hov = anim::fade(d.ctx, ("ai-sl-h", h), resp.hovered() || resp.dragged(), anim::FAST);
    let kr = 7.0 + hov * 1.5;
    p.circle_filled(egui::pos2(knob_x, track.center().y), kr, t.accent);
    p.circle_filled(egui::pos2(knob_x, track.center().y), kr - 2.5, t.surface);
    text(p, egui::pos2(r.left(), r.top() - 2.0), Align2::LEFT_BOTTOM, label, 9.5, t.text_faint);
    text(p, egui::pos2(r.right(), r.top() - 2.0), Align2::RIGHT_BOTTOM, value, 10.0, t.text);
    if resp.dragged() || resp.clicked() {
        if let Some(q) = resp.interact_pointer_pos() {
            return Some(((q.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0));
        }
    }
    None
}

/// 分段滑块：离散档位（思考强度），拖动时吸附到最近档。
fn ai_steps(d: &mut Draw, ui: &Ui, p: &Painter, r: Rect, key: impl std::hash::Hash,
            idx: usize, labels: &[&str]) -> Option<usize> {
    let n = labels.len().max(1);
    let h = egui::util::hash(&key);
    let frac = if n <= 1 { 0.0 } else { idx as f32 / (n - 1) as f32 };
    let mut v = ai_slider(d, ui, p, r, ("st", h), frac, "思考强度", labels[idx.min(n - 1)]);
    if v.is_none() {
        // 点击档位刻度也能选。
        let resp = ui.interact(r, Id::new(("ai-st", h)), Sense::click());
        if resp.clicked() {
            if let Some(q) = resp.interact_pointer_pos() {
                let f = ((q.x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0);
                v = Some(f);
            }
        }
    }
    if let Some(f) = v {
        let step = (f * (n - 1) as f32).round() as usize;
        return Some(step.min(n - 1));
    }
    None
}

fn ai_switch(d: &mut Draw, ui: &Ui, p: &Painter, r: Rect, key: impl std::hash::Hash,
             on: bool, label: &str) -> bool {
    let t = d.theme;
    let h = egui::util::hash(&key);
    let resp = ui.interact(r, Id::new(("ai-sw", h)), Sense::click());
    let mut k = anim::fade(d.ctx, ("ai-sw-a", h), on, anim::NORMAL);
    if resp.clicked() { k = if on { 0.99 } else { 1.0 }; }
    let sw = Rect::from_min_size(
        egui::pos2(r.right() - 34.0, r.center().y - 9.0), egui::vec2(32.0, 18.0));
    let fill = anim::mix(t.control_border, t.accent, k);
    p.rect_filled(sw, CornerRadius::same(9), fill);
    let kx = anim::lerp(sw.left() + 9.0, sw.right() - 9.0, k);
    p.circle_filled(egui::pos2(kx, sw.center().y), 7.0, t.surface);
    text(p, egui::pos2(r.left(), r.center().y), Align2::LEFT_CENTER, label, 11.0, t.text);
    resp.clicked()
}

/// 单行输入框（带全选与聚焦描边），返回是否失焦提交。
fn ai_field_inline(d: &mut Draw, ui: &mut Ui, r: Rect, id: Id, buf: &mut String,
                   hint: &str, password: bool) -> bool {
    let t = d.theme;
    let p = ui.painter();
    ai_block(p, r, 7.0, t.list_bg, t.control_border);
    if ui.ctx().memory(|m| m.has_focus(id)) {
        p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.accent),
                      egui::StrokeKind::Inside);
    }
    let mut te = egui::TextEdit::singleline(buf)
        .id(id)
        .hint_text(hint)
        .frame(false)
        .margin(egui::Margin::symmetric(8, 6))
        .text_color(t.text)
        .desired_width(r.width() - 16.0);
    if password { te = te.password(true); }
    let resp = ui.put(r.shrink2(egui::vec2(4.0, 0.0)), te);
    if resp.gained_focus() {
        if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(buf.chars().count()))));
            st.store(ui.ctx(), id);
        }
    }
    resp.lost_focus()
}

/// 设置弹窗：三步（选模板 → 填凭据 → 配模型），居中浮在抽屉上方。
/// 不再铺满整个 AI 面板，也不再有整页表格式的堆叠。
/// `area` 是整个抽屉矩形：遮罩铺满它，卡片在其中居中。
fn ai_provider_editor(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    let ctx = ui.ctx().clone();
    if d.ai.editing.is_none() { return; }

    // 弹窗几何：宽 372，高按步骤取；左右各留 12，上下各留 16。
    let w = (area.width() - 24.0).min(372.0);
    let step_h: f32 = match d.ai.edit_step { 0 => 424.0, 1 => 336.0, _ => 404.0 };
    let h = step_h.min(area.height() - 32.0).max(240.0);
    let card0 = Rect::from_center_size(area.center(), egui::vec2(w, h));

    // 入场/退场：先缩后淡；退场动画跑完才真正清掉 editing。
    let open = anim::fade(&ctx, "ai-modal-in", !d.ai.modal_closing, anim::NORMAL);
    if d.ai.modal_closing && open < 0.02 {
        d.ai.editing = None;
        d.ai.draft = None;
        d.ai.modal_closing = false;
        return;
    }
    let card = anim::scale(card0, 0.94 + 0.06 * open);
    let a = a * open;

    // 遮罩：整块点击区吞掉抽屉里的输入，避免点穿到后面的消息列表。
    let mask = ui.interact(area, Id::new("ai-modal-mask"), Sense::click());
    p.rect_filled(area, CornerRadius::ZERO,
                  Color32::from_black_alpha((110.0 * a) as u8));
    // 只有点在卡片外才关闭：卡片内的空白/标题区不该被遮罩吞掉。
    if mask.clicked() {
        let outside = mask.interact_pointer_pos().is_none_or(|q| !card.contains(q));
        if outside { d.ai.modal_closing = true; }
    }
    for i in (1..=3).rev() {
        let sh = card.expand2(egui::vec2(i as f32 * 3.0, i as f32 * 2.0));
        p.rect_filled(sh.translate(egui::vec2(0.0, 4.0)), CornerRadius::same(11 + i as u8),
                      Color32::from_black_alpha((16.0 * a) as u8));
    }
    ai_block(p, card, 11.0, ai_tint(t.popup, a), ai_tint(t.border, a));

    // 标题栏：返回箭头（非首步）/ 图标与标题 / 步骤点 / 关闭。
    let hx = card.left() + 14.0;
    let hy = card.top() + 8.0;
    if d.ai.edit_step > 0 {
        let br = Rect::from_min_size(egui::pos2(hx, hy + 4.0), egui::vec2(22.0, 22.0));
        if ai_icon_btn(d, ui, br, MonoIcon::ArrowLeft, "ai-md-back", true, false) {
            d.ai.edit_step -= 1;
            d.ai.model_row_open = None;
        }
    }
    let title = match d.ai.edit_step {
        0 => "添加提供商",
        1 => "凭据",
        _ => "模型",
    };
    let mut tx = hx + if d.ai.edit_step > 0 { 28.0 } else { 2.0 };
    if let Some(pr) = d.ai.draft.as_ref().and_then(|x| crate::ai::presets::find(&x.preset)) {
        let ic = Rect::from_min_size(egui::pos2(tx, hy + 1.0), egui::vec2(22.0, 22.0));
        ai_preset_glyph(d, p, pr, ic, a);
        tx += 28.0;
    }
    text(p, egui::pos2(tx, hy + 15.0), Align2::LEFT_CENTER, title, 13.5, ai_tint(t.text, a));
    // 步骤点：三步进度可见。
    let dots_x = card.right() - 84.0;
    for i in 0..3u8 {
        let cx = dots_x + i as f32 * 9.0;
        let on = anim::fade(d.ctx, ("ai-md-dot", i), d.ai.edit_step >= i, anim::NORMAL);
        p.circle_filled(egui::pos2(cx, hy + 15.0), 2.6,
                        ai_tint(anim::mix(t.control_border, t.accent, on), a));
    }
    let cl = Rect::from_min_size(
        egui::pos2(card.right() - 34.0, hy + 4.0), egui::vec2(22.0, 22.0));
    if ai_icon_btn(d, ui, cl, MonoIcon::Dismiss, "ai-md-close", true, false) {
        d.ai.modal_closing = true;
    }
    p.line_segment([egui::pos2(card.left() + 12.0, card.top() + 38.0),
                    egui::pos2(card.right() - 12.0, card.top() + 38.0)],
                   Stroke::new(1.0_f32, ai_tint(t.divider, a)));

    let body = Rect::from_min_max(
        egui::pos2(card.left() + 14.0, card.top() + 46.0),
        egui::pos2(card.right() - 14.0, card.bottom() - 50.0));
    // 每步切换时内容淡入上浮。
    let sin = anim::since_change(&ctx, "ai-md-step", d.ai.edit_step, 0.16);
    let body = body.translate(egui::vec2(0.0, (1.0 - sin) * 6.0));
    let ba = a * sin;

    match d.ai.edit_step {
        0 => ai_step_templates(d, ui, p, body, ba),
        1 => ai_step_credentials(d, ui, p, body, ba),
        _ => ai_step_models(d, ui, p, body, ba),
    }

    // 底栏：首步放「自定义」，其余步骤放「下一步 / 保存 + 删除」。
    let fy = card.bottom() - 42.0;
    let right_btn = Rect::from_min_size(
        egui::pos2(card.right() - 14.0 - 92.0, fy), egui::vec2(92.0, 30.0));
    match d.ai.edit_step {
        0 => {
            let custom = Rect::from_min_size(
                egui::pos2(card.left() + 14.0, fy), egui::vec2(92.0, 30.0));
            if ai_small_button(d, ui, custom, "ai-md-custom", "自定义", false) {
                d.ai.start_blank_provider();
            }
        }
        1 => {
            if ai_small_button(d, ui, right_btn, "ai-md-next", "下一步", true) {
                d.ai.edit_step = 2;
            }
        }
        _ => {
            if ai_small_button(d, ui, right_btn, "ai-md-save", "保存", true) {
                if let Some(draft) = d.ai.draft.clone() {
                    d.ai.draft = Some(draft);
                    d.ai.commit_draft();
                }
                d.ai.model_row_open = None;
                d.ai.modal_closing = true;
            }
            if d.ai.providers.iter().any(|pr| {
                Some(pr.id.as_str()) == d.ai.editing.as_deref()
            }) {
                let del = Rect::from_min_size(
                    egui::pos2(card.left() + 14.0, fy), egui::vec2(64.0, 30.0));
                if ai_small_button(d, ui, del, "ai-md-del", "删除", false) {
                    if let Some(id) = d.ai.editing.clone() {
                        d.ai.delete_provider(&id);
                    }
                    d.ai.modal_closing = true;
                }
            }
        }
    }
}

/// 第一步：模板网格，一行两个。图标是纯图标，没有色块底。
fn ai_step_templates(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    let ctx = ui.ctx().clone();
    // 分类筛选：四个小胶囊，一行铺满。
    let kinds = crate::ai::presets::PresetKind::ALL;
    let kw = (area.width() - 3.0 * 6.0) / 4.0;
    for (i, k) in kinds.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(area.left() + i as f32 * (kw + 6.0), area.top()),
            egui::vec2(kw, 26.0));
        let on = d.ai.preset_kind == Some(*k);
        let resp = ui.interact(r, Id::new(("ai-tk", i)), Sense::click());
        let hv = anim::fade(d.ctx, ("ai-tk-h", i), resp.hovered(), anim::HOVER);
        let sel = anim::fade(d.ctx, ("ai-tk-s", i), on, anim::NORMAL);
        let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv), t.accent, sel);
        ai_block(p, r, 7.0, ai_tint(bg, a), ai_tint(t.control_border, a));
        p.text(r.center(), Align2::CENTER_CENTER, k.label(), body_font(10.0),
               ai_tint(anim::mix(t.text_sub, t.on_accent, sel), a));
        if resp.clicked() {
            d.ai.preset_kind = if on { None } else { Some(*k) };
            d.ai.preset_scroll = 0.0;
        }
    }

    // 网格：一行两个卡片。
    let list = Rect::from_min_max(
        egui::pos2(area.left(), area.top() + 34.0), area.max);
    let shown: Vec<&'static crate::ai::presets::Preset> = crate::ai::presets::PRESETS.iter()
        .filter(|pr| d.ai.preset_kind.is_none_or(|k| pr.kind == k))
        .collect();
    let gap = 8.0;
    let cw = (list.width() - gap) / 2.0;
    let ch = 64.0;
    let row_h = ch + gap;
    let rows = shown.len().div_ceil(2);
    let content = rows as f32 * row_h - gap;
    let over = ctx.input(|i| i.pointer.latest_pos()).map(|q| list.contains(q)).unwrap_or(false);
    if over {
        let dy = ctx.input(|i| i.raw_scroll_delta.y);
        if dy.abs() > 0.01 {
            d.ai.preset_scroll = (d.ai.preset_scroll - dy)
                .clamp(0.0, (content - list.height()).max(0.0));
        }
    }
    let clip = p.with_clip_rect(list);
    let mut pick: Option<&'static crate::ai::presets::Preset> = None;
    for (i, pr) in shown.iter().enumerate() {
        let col = i % 2;
        let row = i / 2;
        let r = Rect::from_min_size(
            egui::pos2(list.left() + col as f32 * (cw + gap),
                       list.top() + row as f32 * row_h - d.ai.preset_scroll),
            egui::vec2(cw, ch));
        if r.bottom() < list.top() || r.top() > list.bottom() + ch { continue; }
        // 换分类时按行错落入场。key 里带分类标签，换分类即重新计时。
        let kind_tag: u8 = match d.ai.preset_kind {
            None => 0,
            Some(crate::ai::presets::PresetKind::Api) => 1,
            Some(crate::ai::presets::PresetKind::Cloud) => 2,
            Some(crate::ai::presets::PresetKind::Relay) => 3,
            Some(crate::ai::presets::PresetKind::Local) => 4,
        };
        let inn = anim::enter(d.ctx, ("ai-tc-in", kind_tag, row), 0.0, 0.20);
        let ca = a * inn;
        let resp = ui.interact(r, Id::new(("ai-tc", pr.id)), Sense::click());
        let hv = anim::fade(d.ctx, ("ai-tc-h", pr.id), resp.hovered(), anim::HOVER);
        let lift = anim::number(d.ctx, ("ai-tc-l", pr.id),
                                if resp.hovered() { -1.0 } else { 0.0 }, anim::FAST);
        let rr = r.translate(egui::vec2(0.0, lift + (1.0 - inn) * 6.0));
        ai_block(&clip, rr, 9.0,
                 ai_tint(anim::mix(t.control_bg, t.control_hover, hv), ca),
                 ai_tint(anim::mix(t.control_border, t.accent, hv * 0.7), ca));
        // 纯图标：不铺底色；图标本身用官方品牌色。
        let g = Rect::from_min_size(egui::pos2(rr.left() + 11.0, rr.top() + 11.0),
                                    egui::vec2(20.0, 20.0));
        ai_preset_glyph(d, &clip, pr, g, ca);
        clip.text(egui::pos2(rr.left() + 39.0, rr.top() + 19.0), Align2::LEFT_CENTER,
                  ai_clip_text(&clip, pr.name, 11.5, cw - 48.0), body_font(11.5),
                  ai_tint(t.text, ca));
        clip.text(egui::pos2(rr.left() + 39.0, rr.top() + 36.0), Align2::LEFT_CENTER,
                  ai_clip_text(&clip, pr.note, 9.0, cw - 48.0), body_font(9.0),
                  ai_tint(t.text_faint, ca));
        // 计费方式单独一行，不与备注抢同一段横向空间。
        clip.text(egui::pos2(rr.left() + 39.0, rr.bottom() - 11.0), Align2::LEFT_CENTER,
                  pr.billing(), body_font(8.5), ai_tint(t.text_faint, ca * 0.85));
        if resp.clicked() { pick = Some(pr); }
    }
    // 滚动条：内容超出时给一条很细的位置提示。
    if content > list.height() + 1.0 {
        let frac = (list.height() / content).clamp(0.15, 1.0);
        let t0 = d.ai.preset_scroll / (content - list.height()).max(1.0);
        let bar_h = list.height() * frac;
        let by = list.top() + (list.height() - bar_h) * t0;
        p.rect_filled(
            Rect::from_min_size(egui::pos2(list.right() + 2.0, by), egui::vec2(2.0, bar_h)),
            CornerRadius::same(1), ai_tint(t.text_faint, a * 0.35));
    }
    if let Some(pr) = pick {
        d.ai.from_preset(pr);
        d.ai.edit_step = 1;
        if !pr.needs_key { d.ai.start_fetch(); }
    }
}

/// 第二步：名称 / 接口地址 / 密钥。字段与操作按钮分行排，不贴边。
fn ai_step_credentials(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    let Some(mut draft) = d.ai.draft.clone() else { return; };
    let id_base = draft.id.clone();
    let x = area.left();
    let w = area.width();
    let mut y = area.top();

    let rows: [(&str, &str); 3] = [
        ("名称", "显示名，如 DeepSeek"),
        ("接口地址", "https://…/v1/chat/completions"),
        ("API Key", "本地端点可留空"),
    ];
    let mut blur: Option<usize> = None;
    for (i, (name, hint)) in rows.iter().enumerate() {
        let fin = anim::enter(ui.ctx(), ("ai-md-f", id_base.clone(), i), i as f32 * 0.04, 0.22);
        text(p, egui::pos2(x, y + (1.0 - fin) * 4.0), Align2::LEFT_TOP,
             name, 9.5, ai_tint(t.text_faint, fin * a));
        y += 15.0;
        let fr = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, 30.0));
        let fid = Id::new(("ai-md-field", id_base.clone(), i));
        let buf = match i {
            0 => &mut draft.name,
            1 => &mut draft.endpoint,
            _ => &mut draft.api_key,
        };
        if ai_field_inline(d, ui, fr, fid, buf, hint, i == 2) { blur = Some(i); }
        y += 38.0;
        if i == 2 {
            // 「去拿密钥」「获取模型」横排，与字段留间距。
            let mut bx = x;
            if let Some(pr) = crate::ai::presets::find(&draft.preset) {
                if !pr.key_url.is_empty() {
                    let kr = Rect::from_min_size(egui::pos2(bx, y - 2.0), egui::vec2(96.0, 26.0));
                    if ai_small_button(d, ui, kr, "ai-md-key", "去拿密钥", false) {
                        d.actions.push(Action::OpenUrl(pr.key_url.to_owned()));
                    }
                    bx += 104.0;
                }
            }
            let fr = Rect::from_min_size(egui::pos2(bx, y - 2.0), egui::vec2(100.0, 26.0));
            let hooked = d.ai.fetch.is_some();
            if ai_small_button(d, ui, fr, "ai-md-fetch", "获取模型", false) && !hooked {
                d.ai.start_fetch();
            }
            if hooked {
                let time = ui.ctx().input(|i| i.time) as f32;
                ai_dots(p, fr.center(), time, t.accent);
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            }
            y += 26.0;
            if let Some(note) = d.ai.fetch_note.clone() {
                let bad = note.contains("失败") || note.contains("HTTP") || note.contains("没有");
                text(p, egui::pos2(x, y + 4.0), Align2::LEFT_TOP,
                     &ai_clip_text(p, &note, 9.5, w), 9.5,
                     if bad { t.danger } else { t.text_faint });
                y += 20.0;
            }
        }
    }
    if blur == Some(2) && d.ai.fetch.is_none() && !draft.api_key.trim().is_empty() {
        d.ai.draft = Some(draft.clone());
        d.ai.start_fetch();
    }
    d.ai.draft = Some(draft);
}

/// 第三步：模型列表。点开某一行才展开该模型自己的参数。
fn ai_step_models(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    let Some(mut draft) = d.ai.draft.clone() else { return; };
    let id_base = draft.id.clone();
    let x = area.left();
    let w = area.width();
    let mut y = area.top();

    text(p, egui::pos2(x, y), Align2::LEFT_TOP,
         &format!("{} 个模型", draft.models.len()), 9.5, ai_tint(t.text_faint, a));
    y += 18.0;

    let open_row = d.ai.model_row_open.clone();
    let param_h = if open_row.is_some() { PARAM_H + 8.0 } else { 0.0 };
    let add_space = 40.0;
    let list_h = (area.bottom() - y - add_space - param_h).max(64.0);
    let list = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, list_h));
    let clip = p.with_clip_rect(list);
    let row_h = 30.0;
    let mut my = list.top() - d.ai.scroll.max(0.0);
    let mut select: Option<String> = None;
    let mut toggle: Option<String> = None;
    for (i, m) in draft.models.iter().enumerate() {
        let rr = Rect::from_min_size(egui::pos2(list.left(), my), egui::vec2(w, row_h));
        if rr.top() < list.top() - row_h || rr.top() > list.bottom() { my += row_h; continue; }
        let cur = m.id == draft.model;
        let resp = ui.interact(rr, Id::new(("ai-mr", id_base.clone(), i)), Sense::click());
        let hv = anim::fade(d.ctx, ("ai-mr-h", id_base.clone(), i), resp.hovered(), anim::HOVER);
        let sel = anim::fade(d.ctx, ("ai-mr-s", id_base.clone(), m.id.clone()), cur, anim::NORMAL);
        if sel > 0.001 || hv > 0.001 {
            clip.rect_filled(rr, CornerRadius::same(7), anim::mix(
                anim::dim(t.control_hover, hv), t.row_selected, sel * 0.7));
        }
        clip.circle_stroke(egui::pos2(rr.left() + 12.0, rr.center().y), 5.0,
                           Stroke::new(1.2_f32, anim::mix(t.text_faint, t.accent, sel)));
        if sel > 0.01 {
            clip.circle_filled(egui::pos2(rr.left() + 12.0, rr.center().y), 2.8,
                               anim::dim(t.accent, sel));
        }
        clip.text(egui::pos2(rr.left() + 26.0, rr.center().y), Align2::LEFT_CENTER,
                  ai_clip_text(&clip, &m.id, 11.0, w - 118.0), body_font(11.0),
                  anim::mix(t.text_sub, t.text, sel));
        if !m.note.is_empty() {
            clip.text(egui::pos2(rr.right() - 30.0, rr.center().y), Align2::RIGHT_CENTER,
                      ai_clip_text(&clip, &m.note, 9.0, 58.0), body_font(9.0), t.text_faint);
        }
        let caret = Rect::from_center_size(
            egui::pos2(rr.right() - 16.0, rr.center().y), egui::vec2(20.0, 20.0));
        let flip = anim::fade(d.ctx, ("ai-mr-c", id_base.clone(), m.id.clone()),
                              d.ai.model_row_open.as_deref() == Some(m.id.as_str()), anim::NORMAL);
        let ang = flip * std::f32::consts::PI;
        let (sn, cs) = ang.sin_cos();
        let rot = |dx: f32, dy: f32| egui::vec2(dx * cs - dy * sn, dx * sn + dy * cs);
        let cc = caret.center();
        clip.add(egui::Shape::line(vec![
            cc + rot(-4.0, -2.0), cc + rot(0.0, 2.0), cc + rot(4.0, -2.0),
        ], Stroke::new(1.2_f32, t.text_faint)));
        let cr = ui.interact(caret, Id::new(("ai-mr-caret", id_base.clone(), i)), Sense::click());
        if resp.clicked() { select = Some(m.id.clone()); }
        if cr.clicked() { toggle = Some(m.id.clone()); }
        my += row_h;
    }
    if let Some(id) = select { draft.model = id; }
    if let Some(id) = toggle {
        d.ai.model_row_open = if d.ai.model_row_open.as_deref() == Some(id.as_str()) {
            None
        } else { Some(id) };
    }
    let over = ui.ctx().input(|i| i.pointer.latest_pos())
        .map(|q| list.contains(q)).unwrap_or(false);
    if over {
        let dy = ui.ctx().input(|i| i.raw_scroll_delta.y);
        if dy.abs() > 0.01 {
            let content = draft.models.len() as f32 * row_h - list_h;
            d.ai.scroll = (d.ai.scroll - dy).clamp(0.0, content.max(0.0));
        }
    }

    // 展开的参数：备注整行，两个滑块各占一行，开关一行三个。
    let y = list.bottom() + 6.0;
    if let Some(open_id) = d.ai.model_row_open.clone() {
        if let Some(m) = draft.model_cfg_mut(&open_id) {
            let grow = anim::since_change(d.ctx, "ai-md-param", open_id.as_str(), 0.20);
            let box_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, PARAM_H));
            let view = Rect::from_min_max(box_r.min,
                                          egui::pos2(box_r.right(), box_r.top() + PARAM_H * grow));
            let cp = p.with_clip_rect(view);
            if grow > 0.02 {
                ai_block(&cp, box_r, 8.0, ai_tint(t.control_bg, grow),
                         ai_tint(t.control_border, grow));
            }
            let bx = box_r.left() + 10.0;
            let bw = box_r.width() - 20.0;
            let mut by = box_r.top() + 8.0;
            text(&cp, egui::pos2(bx, by), Align2::LEFT_TOP, "备注", 9.0,
                 ai_tint(t.text_faint, grow));
            by += 12.0;
            let nr = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, 26.0));
            ai_field_inline(d, ui, nr, Id::new(("ai-md-note", open_id.clone(), id_base.clone())),
                            &mut m.note, "例如：写代码用 / 便宜", false);
            by += 32.0;
            // 两个滑块各占一整行：标签在左、数值在右，互不重叠。
            let lr = Rect::from_min_size(egui::pos2(bx, by + 11.0), egui::vec2(bw, 16.0));
            let labels: Vec<&str> = crate::ai::EFFORTS.iter().map(|(_, l)| *l).collect();
            let idx = crate::ai::EFFORTS.iter().position(|(k, _)| *k == m.effort).unwrap_or(2);
            if let Some(ni) = ai_steps(d, ui, p, lr, ("ai-md-eff", open_id.clone()), idx, &labels) {
                m.effort = crate::ai::EFFORTS[ni].0.to_owned();
            }
            by += 34.0;
            let rr = Rect::from_min_size(egui::pos2(bx, by + 11.0), egui::vec2(bw, 16.0));
            let ctxs = crate::ai::CONTEXTS;
            let ci = ctxs.iter().position(|n| *n >= m.context).unwrap_or(ctxs.len() - 1);
            let frac = if ctxs.len() <= 1 { 0.0 } else { ci as f32 / (ctxs.len() - 1) as f32 };
            if let Some(f) = ai_slider(d, ui, p, rr, ("ai-md-ctx", open_id.clone()), frac,
                                       "上下文", &crate::ai::context_label(m.context)) {
                let k = (f * (ctxs.len() - 1) as f32).round() as usize;
                m.context = ctxs[k.min(ctxs.len() - 1)];
            }
            by += 36.0;
            if grow > 0.35 {
                let tw = bw / 3.0;
                m.vision = ai_switch(d, ui, p,
                    Rect::from_min_size(egui::pos2(bx, by), egui::vec2(tw, 20.0)),
                    ("ai-md-v", open_id.clone()), m.vision, "图片理解");
                m.tools = ai_switch(d, ui, p,
                    Rect::from_min_size(egui::pos2(bx + tw, by), egui::vec2(tw, 20.0)),
                    ("ai-md-t", open_id.clone()), m.tools, "工具调用");
                m.reasoning = ai_switch(d, ui, p,
                    Rect::from_min_size(egui::pos2(bx + tw * 2.0, by), egui::vec2(tw, 20.0)),
                    ("ai-md-r", open_id.clone()), m.reasoning, "深度思考");
            }
            by += 26.0;
            if grow > 0.35 {
                if ai_small_button(d, ui, Rect::from_min_size(egui::pos2(bx, by),
                                                              egui::vec2(64.0, 22.0)),
                                   &format!("ai-md-rm{open_id}"), "移除", false) {
                    draft.models.retain(|z| z.id != open_id);
                    if draft.model == open_id {
                        draft.model = draft.models.first().map(|z| z.id.clone()).unwrap_or_default();
                    }
                    d.ai.model_row_open = None;
                }
                if ai_small_button(d, ui,
                    Rect::from_min_size(egui::pos2(bx + 72.0, by), egui::vec2(64.0, 22.0)),
                    &format!("ai-md-cl{open_id}"), "收起", false) {
                    d.ai.model_row_open = None;
                }
            }
        }
    }

    // 底部：一行两个 —— 输入框 + 添加按钮。
    let add_y = area.bottom() - 28.0;
    let ar = Rect::from_min_size(egui::pos2(x, add_y), egui::vec2(w - 66.0, 28.0));
    let aid = Id::new(("ai-md-add", id_base.clone()));
    let mut buf: String = ui.ctx().data(|m| m.get_temp(aid).unwrap_or_default());
    ai_field_inline(d, ui, ar, aid, &mut buf, "输入模型 id，回车添加", false);
    let submit = ui.ctx().input(|i| i.key_pressed(egui::Key::Enter))
        && ui.ctx().memory(|m| m.has_focus(aid)) && !buf.trim().is_empty();
    let ab = Rect::from_min_size(egui::pos2(x + w - 60.0, add_y), egui::vec2(60.0, 28.0));
    let clicked = ai_small_button(d, ui, ab, "ai-md-addb", "添加", true);
    if submit || clicked {
        let id = buf.trim().to_owned();
        if !id.is_empty() && !draft.models.iter().any(|m| m.id == id) {
            draft.models.push(crate::ai::ModelCfg::new(id.clone()));
            draft.model = id;
        }
        buf.clear();
    }
    ui.ctx().data_mut(|m| m.insert_temp(aid, buf));
    d.ai.draft = Some(draft);
}

