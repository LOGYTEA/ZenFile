/// Tiles in the "文件夹" group of the This PC page. Icons for virtual pages
/// are resolved through `ColorIcon::for_path` so they stay in sync with the
/// breadcrumbs, file list and navigation pane.
fn pc_folder_entries() -> Vec<(ColorIcon, &'static str, PathBuf)> {
    let home = zenfile_core::model::home_path();
    let mut v: Vec<(ColorIcon, &'static str, PathBuf)> = Vec::new();
    for (icon, label, sub) in [
        (ColorIcon::Desktop, "桌面", "Desktop"),
        (ColorIcon::Document, "文档", "Documents"),
        (ColorIcon::Downloads, "下载", "Downloads"),
        (ColorIcon::Image, "图片", "Pictures"),
        (ColorIcon::Audio, "音乐", "Music"),
        (ColorIcon::Video, "视频", "Videos"),
    ] {
        let path = home.join(sub);
        if path.is_dir() { v.push((icon, label, path)); }
    }
    let recycle = zenfile_core::model::recycle_path();
    v.push((ColorIcon::for_path(&recycle), "回收站", recycle));
    v
}

/// Win11 "This PC" page: grouped folders + device/drive tiles with capacity bars.
/// Drive counts (and therefore memory) are bounded by the 26 possible letters.
fn draw_this_pc(d: &mut Draw, ui: &mut Ui, pane: &mut Pane, rect: Rect) {
    // Cheap hot-plug detection: a changed logical-drive mask invalidates all
    // device caches before the tiles are built this frame.
    crate::devices::poll_device_changes();
    let t = d.theme;
    let painter = ui.painter().clone();
    let p = &painter;
    let z = anim::number(d.ctx, "this-pc-zoom", d.cfg.zoom, anim::NORMAL);
    let leaf = pane.id;
    let gen = pane.tab().view.generation;
    let x0 = rect.left() + 24.0;
    let content_w = (rect.width() - 48.0).max(200.0);
    let mut y = rect.top() + 18.0;

    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    // A virtual page cannot accept drops. Register the whole leaf as 不可用,
    // then override each drive tile with 无权限 (writing to a drive root is a
    // permission issue, not a valid copy). Later entries win in the ghost.
    d.press.drag_hints.push((rect, "不可用"));

    let group = |p: &Painter, label: &str, gy: f32, t: Theme| {
        text(p, egui::pos2(x0, gy), Align2::LEFT_CENTER, label, 13.0, t.text);
        p.line_segment(
            [egui::pos2(x0, gy + 15.0), egui::pos2(x0 + content_w, gy + 15.0)],
            Stroke::new(1.0_f32, t.divider),
        );
    };

    // Folders group
    group(p, "文件夹", y, t);
    y += 28.0;
    let folders = pc_folder_entries();
    let tw = 104.0 * z;
    let th = 82.0 * z;
    let cols = (content_w / tw).floor().max(1.0) as usize;
    for (i, (icon, label, path)) in folders.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let r = Rect::from_min_size(
            egui::pos2(x0 + col as f32 * tw, y + row as f32 * th),
            egui::vec2(tw - 6.0, th - 6.0),
        );
        let resp = ui.interact(r, ui.id().with(("pc-folder", i)), Sense::click());
        // 框选命中区：磁贴矩形 + 该磁贴代表的路径。
        d.press.hit_cache.push((r, path.clone(), true));
        // 与磁盘磁贴同一套选中反馈：框选 / 单击后能看出选中了哪一格。
        let selected = pane.tab().view.selection.contains(path);
        let sel = anim::fade(d.ctx, ("pc-folder-sel", i), selected, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("pc-folder-hover", i),
                             resp.hovered() && !selected, anim::HOVER);
        if sel > 0.001 || hov > 0.001 {
            p.rect_filled(r, CornerRadius::same(6),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
        }
        let born = anim::enter(d.ctx, ("pc-folder-in", gen, i), i as f32 * 0.025, anim::SLOW);
        let isz = 32.0 * z;
        let ir = Rect::from_min_size(
            egui::pos2(r.center().x - isz / 2.0, r.top() + 10.0 * z),
            egui::vec2(isz, isz),
        );
        // 图标与文件列表同一套选中反馈：放大 9% + 上浮 3.5pt。
        paint_icon(d, p, *icon, raised_rect(ir, sel));
        text(p, egui::pos2(r.center().x, r.bottom() - 16.0 * z),
             Align2::CENTER_CENTER, label, (12.0 * z).clamp(10.0, 15.0), t.text);
        if born < 1.0 { p.rect_filled(r, CornerRadius::same(6), anim::dim(t.list_bg, 1.0 - born)); }
        if released_r(d, &resp) {
            let mut sel = HashSet::new();
            sel.insert(path.clone());
            pane.tab_mut().view.selection = sel;
        }
        if secondary_r(d, &resp) {
            // 此电脑的常用文件夹磁贴之前没有右键分支，右键落到底层空白
            // 菜单上，既没有目标路径也没有「清理内存」入口。
            d.press.context_path = Some(path.clone());
            d.press.context_paths = vec![path.clone()];
            d.press.context_show_arc = false;
            let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(r.center());
            open_menu(d, MenuId::Context(i), mp);
        }
        if alt_double_r(d, &resp) {
            emit(d, Action::ShowProperties { path: path.clone() });
        } else if double_r(d, &resp) {
            emit(d, Action::Navigate { leaf, path: path.clone() });
        }
    }
    y += (folders.len().div_ceil(cols)) as f32 * th + 22.0;

    // Devices and drives: group by physical device class instead of showing
    // every volume as "本地磁盘". U 盘 / 移动硬盘 / 光盘 / 软盘 / 网络盘 /
    // RAM 盘 each get their own label and glyph.
    // 盘符枚举同样不能在绘制线程同步做：已映射但断开的网络盘会让
    // A–Z 的 is_dir() 探测逐个阻塞。这里读后台快照，查到新结果后重绘。
    let ctx_now = d.ctx.clone();
    let drives = crate::devices::list_drives_cached(move || ctx_now.request_repaint());
    let classified: Vec<(crate::devices::DriveClass,
                         &zenfile_core::model::Entry)> = drives.iter()
        .map(|e| (crate::devices::classify(&e.path), e))
        .collect();
    let cw = 214.0 * z;
    let ch = 82.0 * z;
    let dcols = (content_w / cw).floor().max(1.0) as usize;
    let mut tile_index = 0usize;

    for group_name in ["硬盘和存储", "可移动存储", "光驱和软驱", "网络位置", "其他设备"] {
        let items: Vec<_> = classified.iter()
            .filter(|(c, _)| c.group() == group_name).collect();
        if items.is_empty() { continue; }
        group(p, &format!("{} ({})", group_name, items.len()), y, t);
        y += 28.0;
        for (i, (class, e)) in items.iter().enumerate() {
            let col = i % dcols;
            let row = i / dcols;
            let r = Rect::from_min_size(
                egui::pos2(x0 + col as f32 * cw, y + row as f32 * ch),
                egui::vec2(cw - 8.0, ch - 8.0),
            );
            d.press.drag_hints.push((r, "无权限"));
            let key = tile_index;
            tile_index += 1;
            let resp = ui.interact(r, ui.id().with(("pc-drive", key)), Sense::click());
            d.press.hit_cache.push((r, e.path.clone(), true));
            let selected = pane.tab().view.selection.contains(&e.path);
            let sel = anim::fade(d.ctx, ("pc-drive-sel", key), selected, anim::NORMAL);
            let hov = anim::fade(d.ctx, ("pc-drive-hover", key),
                                resp.hovered() && !selected, anim::HOVER);
            if sel > 0.001 || hov > 0.001 {
                p.rect_filled(r, CornerRadius::same(6),
                              anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
            }
            let born = anim::enter(d.ctx, ("pc-drive-in", gen, key),
                                   0.08 + key as f32 * 0.04, anim::SLOW);
            let isz = 32.0 * z;
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 10.0 * z, r.top() + 10.0 * z),
                egui::vec2(isz, isz),
            );
            paint_icon(d, p, class.icon(), raised_rect(ir, sel));
            // `e.name` already contains the volume label AND the letter. The
            // device class is shown on its own line so both facts stay visible.
            let name = e.name.clone();
            let tx = r.left() + 16.0 * z + isz;
            let tw = (r.right() - 8.0 - tx).max(20.0);
            text(p, egui::pos2(tx, r.top() + 19.0 * z),
                 Align2::LEFT_CENTER, &fit(p, &name, 12.5, tw),
                 (12.5 * z).clamp(10.5, 16.0), t.text);
            text(p, egui::pos2(tx, r.top() + 36.0 * z),
                 Align2::LEFT_CENTER, &fit(p, class.label(), 10.0, tw),
                 (10.0 * z).clamp(9.0, 12.0), t.text_sub);

            // 容量查询走缓存 + 后台刷新：网络盘/掉线的移动盘上
            // GetDiskFreeSpaceEx 单次可阻塞数十秒，绘制线程绝不能同步等它
            // （那是「窗口莫名未响应」的主因）。
            let ctx_now = d.ctx.clone();
            let (total, free) = crate::devices::drive_space_cached(&e.path, move || {
                ctx_now.request_repaint();
            }).unwrap_or((0, 0));
            let used = if total > 0 {
                (1.0 - free as f32 / total as f32).clamp(0.0, 1.0)
            } else { 0.0 };
            let bar = Rect::from_min_size(
                egui::pos2(r.left() + 12.0 * z, r.top() + 50.0 * z),
                egui::vec2(r.width() - 24.0 * z, 5.0 * z),
            );
            p.rect_filled(bar, CornerRadius::same(2), t.control_border);
            let grow = anim::enter(d.ctx, ("pc-bar", gen, key),
                                   0.14 + key as f32 * 0.04, anim::SLOW);
            if used > 0.0 {
                p.rect_filled(
                    Rect::from_min_size(bar.min,
                                        egui::vec2(bar.width() * used * grow, bar.height())),
                    CornerRadius::same(2),
                    if used > 0.9 { t.danger } else { t.accent },
                );
            }
            let info = if total > 0 {
                format!("{} 可用，共 {}",
                        crate::loader::format_size(free), crate::loader::format_size(total))
            } else if matches!(class, crate::devices::DriveClass::Optical
                | crate::devices::DriveClass::Floppy) {
                "无介质或容量未知".into()
            } else { "容量未知".into() };
            text(p, egui::pos2(r.left() + 12.0 * z, r.bottom() - 10.0 * z),
                 Align2::LEFT_CENTER, &info, (10.5 * z).clamp(9.5, 13.0), t.text_sub);
            if born < 1.0 {
                p.rect_filled(r, CornerRadius::same(6), anim::dim(t.list_bg, 1.0 - born));
            }

            if released_r(d, &resp) {
                let mut sel = HashSet::new();
                sel.insert(e.path.clone());
                pane.tab_mut().view.selection = sel;
            }
            // 磁盘磁贴必须自己接住右键：以前只有 left/double 分支，右键
            // 落到 blank_area 的 MenuId::Blank，context_path 为空，导致
            // 「格式化 / 清理内存」永远不出现在磁盘右键菜单里。
            if secondary_r(d, &resp) {
                let mut sel = HashSet::new();
                sel.insert(e.path.clone());
                pane.tab_mut().view.selection = sel;
                d.press.context_path = Some(e.path.clone());
                d.press.context_paths = vec![e.path.clone()];
                d.press.context_show_arc = false;
                let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(r.center());
                open_menu(d, MenuId::Context(key), mp);
            }
            if alt_double_r(d, &resp) {
                emit(d, Action::ShowProperties { path: e.path.clone() });
            } else if double_r(d, &resp) {
                emit(d, Action::Navigate { leaf, path: e.path.clone() });
            }
        }
        y += (items.len().div_ceil(dcols)) as f32 * ch + 14.0;
    }

    // MTP/PTP phones and cameras have no drive letter, so they are a separate
    // group and are opened through the Windows Shell namespace.
    let portables = crate::devices::portable_devices();
    if !portables.is_empty() {
        group(p, &format!("便携设备 ({}) · 已连接", portables.len()), y, t);
        y += 28.0;
        for (i, dev) in portables.iter().enumerate() {
            let col = i % dcols;
            let row = i / dcols;
            let r = Rect::from_min_size(
                egui::pos2(x0 + col as f32 * cw, y + row as f32 * ch),
                egui::vec2(cw - 8.0, ch - 8.0),
            );
            d.press.drag_hints.push((r, "不可用"));
            let resp = ui.interact(r, ui.id().with(("pc-portable", i)), Sense::click());
            // 便携设备用虚拟路径当命中目标，与它的单击选中一致。
            let dev_path = device_at(&dev.name, &dev.id, "");
            d.press.hit_cache.push((r, dev_path.clone(), true));
            let selected = pane.tab().view.selection.contains(&dev_path);
            let sel = anim::fade(d.ctx, ("pc-portable-sel", i), selected, anim::NORMAL);
            let hov = anim::fade(d.ctx, ("pc-portable-hover", i),
                                resp.hovered() && !selected, anim::HOVER);
            if sel > 0.001 || hov > 0.001 {
                p.rect_filled(r, CornerRadius::same(6),
                              anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
            }
            let born = anim::enter(d.ctx, ("pc-portable-in", gen, i),
                                   0.08 + i as f32 * 0.04, anim::SLOW);
            let isz = 32.0 * z;
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 10.0 * z, r.top() + 10.0 * z),
                egui::vec2(isz, isz),
            );
            paint_icon(d, p, dev.kind.icon(), raised_rect(ir, sel));
            // 与磁盘磁贴同一套版式：名称 / 类型 / 容量条 / 容量文字。
            let tx = r.left() + 16.0 * z + isz;
            let tw = (r.right() - 8.0 - tx).max(20.0);
            text(p, egui::pos2(tx, r.top() + 19.0 * z), Align2::LEFT_CENTER,
                 &fit(p, &dev.name, 12.5, tw), (12.5 * z).clamp(10.5, 16.0), t.text);
            text(p, egui::pos2(tx, r.top() + 36.0 * z), Align2::LEFT_CENTER,
                 &fit(p, &format!("{} · 已连接", dev.kind.label()), 10.0, tw),
                 (10.0 * z).clamp(9.0, 12.0), t.text_sub);

            // MTP 设备没有盘符，容量只能经 Shell/WPD 属性异步取得；查询期间
            // 保持灰条，不阻塞绘制，也不显示假的 0 B。
            let cap = crate::devices::portable_capacity(dev);
            let (total, free) = cap.unwrap_or((0, 0));
            let used = if total > 0 {
                (1.0 - free as f32 / total as f32).clamp(0.0, 1.0)
            } else { 0.0 };
            let bar = Rect::from_min_size(
                egui::pos2(r.left() + 12.0 * z, r.top() + 50.0 * z),
                egui::vec2(r.width() - 24.0 * z, 5.0 * z),
            );
            p.rect_filled(bar, CornerRadius::same(2), t.control_border);
            if used > 0.0 {
                let grow = anim::enter(d.ctx, ("pc-portable-bar", gen, i),
                                       0.14 + i as f32 * 0.04, anim::SLOW);
                p.rect_filled(
                    Rect::from_min_size(bar.min,
                        egui::vec2(bar.width() * used * grow, bar.height())),
                    CornerRadius::same(2),
                    if used > 0.9 { t.danger } else { t.accent },
                );
            }
            let info = if total > 0 {
                format!("{} 可用，共 {}",
                        crate::loader::format_size(free),
                        crate::loader::format_size(total))
            } else { "容量未知".into() };
            text(p, egui::pos2(r.left() + 12.0 * z, r.bottom() - 10.0 * z),
                 Align2::LEFT_CENTER,
                 &fit(p, &info, 10.5, bar.width()),
                 (10.5 * z).clamp(9.5, 13.0), t.text_sub);
            if born < 1.0 {
                p.rect_filled(r, CornerRadius::same(6), anim::dim(t.list_bg, 1.0 - born));
            }
            if released_r(d, &resp) {
                let mut sel = HashSet::new();
                // 虚拟路径根也放进选区，让「属性 / 复制路径」等动作有目标。
                sel.insert(dev_path.clone());
                pane.tab_mut().view.selection = sel;
            }
            if secondary_r(d, &resp) {
                d.press.context_path = Some(dev_path.clone());
                d.press.context_paths.clear();
                d.press.context_show_arc = false;
                let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(r.center());
                open_menu(d, MenuId::PortableDevice, mp);
            }
            if double_r(d, &resp) {
                emit(d, Action::OpenPortableDevice {
                    id: dev.id.clone(), name: dev.name.clone(), leaf });
            }
        }
        y += (portables.len().div_ceil(dcols)) as f32 * ch;
    }

    // Cloud uses the same tile geometry as drives, but remains a virtual
    // navigation target rather than a filesystem volume.
    group(p, "云盘", y, t);
    y += 28.0;
    let cloud_path = cloud_root();
    let cloud_tile = Rect::from_min_size(egui::pos2(x0, y), egui::vec2(cw - 8.0, ch - 8.0));
    let cloud_response = ui.interact(
        cloud_tile,
        ui.id().with("pc-cloud"),
        Sense::click(),
    );
    d.press.hit_cache.push((cloud_tile, cloud_path.clone(), true));
    let cloud_selected = pane.tab().view.selection.contains(&cloud_path);
    let cloud_sel = anim::fade(d.ctx, "pc-cloud-selected", cloud_selected, anim::NORMAL);
    let cloud_hover = anim::fade(
        d.ctx,
        "pc-cloud-hover",
        cloud_response.hovered() && !cloud_selected,
        anim::HOVER,
    );
    if cloud_sel > 0.001 || cloud_hover > 0.001 {
        p.rect_filled(
            cloud_tile,
            CornerRadius::same(6),
            anim::mix(anim::dim(t.row_hover, cloud_hover), t.row_selected, cloud_sel),
        );
    }
    let cloud_born = anim::enter(d.ctx, ("pc-cloud-in", gen), 0.0, CLOUD_ENTRY_SECONDS);
    let cloud_icon_size = 32.0 * z;
    let cloud_icon = Rect::from_min_size(
        egui::pos2(cloud_tile.left() + 10.0 * z, cloud_tile.top() + 10.0 * z),
        egui::vec2(cloud_icon_size, cloud_icon_size),
    );
    paint_icon(d, p, ColorIcon::Cloud, raised_rect(cloud_icon, cloud_sel));
    let cloud_text_x = cloud_tile.left() + 16.0 * z + cloud_icon_size;
    let cloud_text_w = (cloud_tile.right() - 8.0 - cloud_text_x).max(20.0);
    text(
        p,
        egui::pos2(cloud_text_x, cloud_tile.top() + 30.0 * z),
        Align2::LEFT_CENTER,
        "云盘",
        12.5 * z,
        t.text,
    );
    text(
        p,
        egui::pos2(cloud_text_x, cloud_tile.top() + 50.0 * z),
        Align2::LEFT_CENTER,
        &fit(p, "登录与管理云盘账号", 10.5 * z, cloud_text_w),
        10.5 * z,
        t.text_sub,
    );
    if cloud_born < 1.0 {
        p.rect_filled(
            cloud_tile,
            CornerRadius::same(6),
            anim::dim(t.list_bg, 1.0 - cloud_born),
        );
    }
    if released_r(d, &cloud_response) {
        let mut selection = HashSet::new();
        selection.insert(cloud_path.clone());
        pane.tab_mut().view.selection = selection;
    }
    if double_r(d, &cloud_response) {
        emit(d, Action::Navigate { leaf, path: cloud_path });
    }
    y += ch + 14.0;

    let blank_area = Rect::from_min_max(rect.min, egui::pos2(rect.right(), y.max(rect.bottom())));
    if d.menu.is_none() && secondary_released(d, blank_area) {
        let pos = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
        open_menu(d, MenuId::Blank, pos);
    }

    // 长按拖拽框选：与文件列表同一套（空白起手、超过 3pt 才成框）。
    // 磁贴的命中区已在上面的循环里逐格注册进 `hit_cache`。
    marquee_band(d, ui, leaf, rect);
}

/// Windows OLE handoff. Explorer and any other CF_HDROP-capable application
/// can accept the files. Internal drops never need this: they are resolved by
/// the egui drag path with the folder/nav/station hit rects. The handoff is
/// deliberately split into queue (paint pass) / execute (next App::update) /
/// resolve (paint pass after hit rects are rebuilt).
///
/// Pre-render the same Fluent glyph the in-window ghost uses, for the OLE
/// layered drag image. Called from `App::update`, NEVER from inside a paint
/// pass (the latter is what used to freeze a stale ghost on screen).
pub fn build_drag_icon(paths: &[PathBuf]) -> Option<crate::native_drag::DragIcon> {
    if !crate::cloud::path::local_paths_allowed(paths) { return None; }
    let p = paths.first()?;
    let ci = ColorIcon::for_entry(p, p.is_dir(),
        zenfile_core::model::classify(p, false));
    let svg = ci.svg()?;
    let (rgba, w, h) = crate::loader::icon_render(&svg, 48)?;
    Some(crate::native_drag::DragIcon { rgba, w, h })
}

/// Queue the OLE handoff for the NEXT frame. `DoDragDrop` runs a nested Win32
/// message loop on the UI thread; calling it from the middle of `draw_all`
/// means `App::update` never returns, `swap_buffers` never runs and the LAST
/// painted frame - complete with its in-window drag ghost - stays frozen on
/// screen while a SECOND (OLE) image follows the cursor. Deferring by one
/// frame lets a clean frame reach the swapchain first.
fn queue_ole_drag(d: &mut Draw, paths: Vec<PathBuf>, copy: bool) {
    if paths.is_empty() { return; }
    if !crate::cloud::path::local_paths_allowed(&paths) {
        crate::notify::push(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
        return;
    }
    crate::native_drag::release_capture();
    d.press.file_drag = None;
    d.press.marquee = None;
    d.press.press_at = None;
    d.press.swallow_release = true;
    d.press.gesture_locked = true;
    d.press.ole_pending = Some((paths, copy));
    d.ctx.request_repaint();
}

/// 窗口内拖拽松手时的落点解析。命中顺序与资源管理器一致：
/// 中转站 → 文件夹行 → 目标窗格正文（放进该栏当前目录）→ 左侧导航栏。
///
/// `pos` 是 egui 窗口逻辑坐标；`copy` 是 Ctrl/Shift 修饰后的复制语义。
/// 抽成纯函数：真实松手、OLE 回投和单测都走同一份判定。
fn resolve_drop_target(
    pos: Pos2,
    stage: Option<Rect>,
    rows: &[(Rect, PathBuf, bool)],
    panes: &[(Rect, PathBuf, u64)],
    nav: &[(Rect, PathBuf)],
    paths: &[PathBuf],
) -> DropTarget {
    if stage.is_some_and(|r| r.contains(pos)) { return DropTarget::Stage; }
    for (r, path, is_dir) in rows {
        if *is_dir && r.contains(pos) && !paths.contains(path) {
            return DropTarget::Folder(path.clone());
        }
    }
    // 分屏时两栏正文都在这里；源窗格的正文命中的是「同目录」，由调用方
    // 按 same_dir 判空，所以不必在这里排除源窗格。
    for (r, path, _) in panes {
        if r.contains(pos) && !is_virtual(path)
            && !crate::cloud::path::cloud_namespace_candidate(path)
            && !paths.contains(path)
        {
            return DropTarget::Folder(path.clone());
        }
    }
    for (r, path) in nav {
        if r.contains(pos) && !is_virtual(path)
            && !crate::cloud::path::cloud_namespace_candidate(path)
            && !paths.contains(path)
        {
            return DropTarget::Folder(path.clone());
        }
    }
    DropTarget::None
}

/// 松手落在哪：暂存槽 / 某个目录 / 窗口内但没有有效落点。
#[derive(Debug, PartialEq)]
enum DropTarget {
    Stage,
    Folder(PathBuf),
    None,
}

/// 落点目录是否可接收：虚拟页与驱动器根目录都拒绝（在「此电脑」上把文件
/// 投进盘符根会产生空的 "0 个项目" 传输，拖拽标签已提示无权限）。
fn drop_dest_usable(dest: &Path) -> bool {
    !is_virtual(dest)
        && !crate::cloud::path::cloud_namespace_candidate(dest)
        && dest.parent().is_some()
}

/// 在窗口内松手：按 `resolve_drop_target` 找落点并提交移动 / 复制。
/// OLE 回投和普通松手共用；返回 true 表示已落到某个目录（含「同目录」这种
/// 无需动作的情况），false 表示窗口内没有有效落点。
fn commit_internal_drop(d: &mut Draw, paths: Vec<PathBuf>, pos: Pos2, copy: bool) -> bool {
    if !crate::cloud::path::local_paths_allowed(&paths) {
        crate::notify::push(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
        return true;
    }
    let target = resolve_drop_target(pos, d.press.stage_rect, &d.press.prev_rows,
                                     &d.press.pane_targets, &d.press.nav_targets,
                                     &paths);
    match target {
        DropTarget::Stage => {
            emit(d, Action::StageAdd { paths });
            true
        }
        DropTarget::Folder(to) => {
            if crate::cloud::path::cloud_namespace_candidate(&to) {
                crate::notify::push(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
                return true;
            }
            if !drop_dest_usable(&to) { return false; }
            let same_dir = paths.iter().all(|x| x.parent() == Some(to.as_path()));
            if !same_dir {
                emit(d, if copy { Action::CopyTo { paths, dest: to } }
                        else { Action::MoveTo { paths, dest: to } });
            }
            true
        }
        DropTarget::None => false,
    }
}

/// Resolve an OLE drop once `draw_all` has rebuilt this frame's hit rects.
/// Physical screen point -> window-local egui points.
fn screen_to_local(screen: (i32, i32), ppp: f32, outer: Rect) -> Pos2 {
    let ppp = ppp.max(0.01);
    egui::pos2(screen.0 as f32 / ppp - outer.left(),
               screen.1 as f32 / ppp - outer.top())
}

fn resolve_ole_drop(d: &mut Draw, paths: Vec<PathBuf>,
                    res: crate::native_drag::DragResult) {
    if !res.dropped { return; }

    // Convert the physical screen drop point back into egui's window-local
    // logical points. egui-winit divides physical window-relative pixels by
    // pixels_per_point, and `viewport().outer_rect` is the global outer rect
    // already divided by the same factor.
    let ppp = d.ctx.pixels_per_point().max(0.01);
    let outer = d.ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::ZERO);
    let pos = screen_to_local(res.screen, ppp, outer);

    if !commit_internal_drop(d, paths, pos, res.copy) {
        // An external OLE target (Explorer, editor, ...) performed the
        // copy/move itself. Re-enumerate so our view reflects it.
        if res.effect != 0 { emit(d, Action::Refresh { leaf: d.active_leaf }); }
    }
}

/// Window-wide drag layer. It owns the OLE handoff and the pointer ghost so
/// that virtual pages (此电脑 / 设置) - which return early from `draw_leaf` -
/// still show a drag image. Both renderers share `native_drag::DRAG_*`, so
/// the in-window ghost and the OLE image are the same size and use the same
/// Fluent glyph.
fn draw_external_drag(d: &mut Draw) {
    let drops = crate::native_drag::take_external_drops();
    let ppp = d.ctx.pixels_per_point().max(0.01);
    let outer = d.ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::ZERO);
    for drop in drops {
        let pos = screen_to_local(drop.screen, ppp, outer);
        if !commit_internal_drop(d, drop.paths, pos, drop.copy) {
            crate::notify::push("无法拖放到这里，请选择文件夹或列表空白处".into(), true);
        }
    }
    let Some(screen) = crate::native_drag::external_hover_point() else {
        crate::native_drag::set_external_drop_ok(false);
        return;
    };
    let pos = screen_to_local(screen, ppp, outer);
    let target = resolve_drop_target(pos, d.press.stage_rect, &d.press.prev_rows,
                                     &d.press.pane_targets, &d.press.nav_targets, &[]);
    let usable = matches!(&target, DropTarget::Stage)
        || matches!(&target, DropTarget::Folder(path) if drop_dest_usable(path));
    crate::native_drag::set_external_drop_ok(usable);
    let (rect, color) = match target {
        DropTarget::Stage => (d.press.stage_rect, d.theme.accent),
        DropTarget::Folder(path) if drop_dest_usable(&path) => {
            (d.press.pane_targets.iter().find(|(_, p, _)| p == &path).map(|x| x.0),
             d.theme.accent)
        }
        _ => (None, d.theme.text_faint),
    };
    if let Some(rect) = rect {
        let p = d.ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground, Id::new("zf-external-drop")));
        let r = rect.shrink(3.0);
        p.rect_filled(r, CornerRadius::same(5), anim::dim(color, 0.09));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.5_f32, anim::dim(color, 0.55)),
                      egui::StrokeKind::Inside);
    }
}

fn draw_global_drag(d: &mut Draw, ctx: &Context) {
    draw_external_drag(d);
    let t = d.theme;
    let (is_release, cursor, copy_mod) = ctx.input(|i| (
        i.pointer.primary_released() || i.pointer.secondary_released(),
        i.pointer.latest_pos(),
        // 右键状态在 OLE 嵌套消息循环结束后可能残留，不能再作为复制修饰键；
        // 右键拖动在 FileDrag 初始化时已通过 f.copy 记录。
        i.modifiers.ctrl || i.modifiers.shift,
    ));
    // A deferred OLE drag returned at the start of this App::update. Hit
    // rects have been rebuilt by draw_all, so resolve the drop now.
    if let Some((paths, res)) = d.press.ole_result.take() {
        resolve_ole_drop(d, paths, res);
    }
    let Some(f) = d.press.file_drag.clone() else { return; };
    if !crate::cloud::path::local_paths_allowed(&f.paths) {
        crate::notify::push(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
        crate::native_drag::release_capture();
        d.press.file_drag = None;
        d.press.marquee = None;
        return;
    }

    // A live drag MUST keep repainting on its own. When the pointer leaves the
    // window, winit stops delivering CursorMoved and eframe can go idle - the
    // OLE handoff below would then never get a frame to run in. This was the
    // reason "files could not be dragged out of the window".
    if f.active {
        ctx.request_repaint_after(Duration::from_millis(8));
    }
    // Physical state, independent of egui/winit event delivery. Outside the
    // window `egui_down` / `latest_pos()` are stale or missing, so every
    // crossing decision has to use the OS instead.
    let physical_down = crate::native_drag::pointer_down();
    let cursor = cursor.or_else(|| crate::native_drag::pointer_pos(ctx));

    if f.active && std::env::var_os("ZF_DRAG_DIAG").is_some() {
        use std::io::Write;
        let path = std::env::temp_dir().join("zenfile-dragdiag.log");
        if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true)
            .open(path) {
            let _ = writeln!(fh, "down={} outside={} locked={} rel={}",
                physical_down, crate::native_drag::cursor_outside_window(),
                d.press.gesture_locked, is_release);
        }
    }

    // 1) Pointer left the window: Windows OLE takes over. This must be here,
    //    not in draw_leaf, or 此电脑 drags silently vanish.
    if f.active && !d.press.gesture_locked && physical_down
        && crate::native_drag::cursor_outside_window()
    {
        // Never run the blocking OLE loop here: it would freeze this frame's
        // predecessor (with its ghost) on screen next to the OLE image.
        queue_ole_drag(d, f.paths.clone(), f.copy || copy_mod);
        return;
    }
    // Releasing outside the window never reaches winit as a click. Without
    // this, a cancelled drag would leave a ghost on screen forever.
    if !physical_down && !is_release && f.active {
        crate::native_drag::release_capture();
        d.press.file_drag = None;
        d.press.marquee = None;
        return;
    }
    // 拖拽途中按 Esc = 取消本次拖拽（鼠标仍在窗口内时走这里；指针已经越出
    // 窗口的 OLE 阶段由 `DoDragDrop` 自己的 Esc 处理）。文件拖拽占用左键，
    // 无法再「点左键」，所以它的取消键是 Esc。
    if f.active && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        crate::native_drag::release_capture();
        d.press.file_drag = None;
        d.press.marquee = None;
        d.press.swallow_release = true;
        return;
    }

    // 2) Release inside the window. Folder rows (either pane), the other
    //    pane's body (its current folder) and the nav pane are all targets;
    //    `commit_internal_drop` resolves them in Explorer's order.
    if is_release {
        crate::native_drag::release_capture();
        d.press.file_drag = None;
        if let Some(pos) = cursor {
            commit_internal_drop(d, f.paths.clone(), pos, f.copy || copy_mod);
        }
        return;
    }
    if is_release || !f.active { return; }
    let Some(dp) = cursor else { return; };

    // 3) Compact translucent ghost, clamped INSIDE the viewport so it can
    //    never be cut in half at a window edge.
    let k = 1.0 / ctx.pixels_per_point().max(0.01);
    let w = crate::native_drag::DRAG_W * k;
    let h = crate::native_drag::DRAG_H * k;
    let icon_px = crate::native_drag::DRAG_ICON * k;
    let opacity = crate::native_drag::DRAG_OPACITY;
    let copy = f.copy || copy_mod;
    // Virtual pages / drive roots are not valid drop targets. Show an explicit
    // state instead of a misleading 移动/复制 label. Later hints win, so a
    // drive tile overrides the page-wide 不可用 with 无权限.
    let hint = d.press.drag_hints.iter().rev()
        .find(|(r, _)| r.contains(dp)).map(|(_, s)| *s);
    let verb: &str = hint.unwrap_or(if copy { "复制" } else { "移动" });
    let n = f.paths.len();
    let token = (n, f.paths.first().cloned());
    let appear = anim::since_change(d.ctx, "zf-drag-ghost", token, anim::NORMAL);
    // 1:1 pointer tracking. The old exponential follower (0.055 s) needed
    // ~3 frames to catch up and the entrance added another 8 px of vertical
    // drift, which read as "vsync lag". Only the FADE is animated now; the
    // position is always the raw cursor + the fixed 12 px offset.
    let gx0 = dp.x + 12.0 * k;
    let gy0 = dp.y + 12.0 * k;
    let screen = ctx.screen_rect();
    let gx = gx0.clamp(screen.left() + 2.0,
                       (screen.right() - w - 2.0).max(screen.left() + 2.0));
    let gy = gy0.clamp(screen.top() + 2.0,
                       (screen.bottom() - h - 2.0).max(screen.top() + 2.0));
    let g = Rect::from_min_size(egui::pos2(gx, gy), egui::vec2(w, h));
    let a = appear * opacity;
    let frame = match verb {
        "不可用" => Color32::from_rgb(0x90, 0x94, 0x9E),
        "无权限" => t.danger,
        // 复制=绿色（带 + 语义），移动=主题强调蓝，两者明确区分。
        _ if copy => Color32::from_rgb(0x4C, 0xC2, 0x6D),
        _ => t.accent,
    };
    let q = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground, Id::new("zf-drag-ghost")));
    let radius = (9.0 * k).round().max(2.0) as u8;
    q.rect_filled(g, CornerRadius::same(radius),
                  anim::dim(t.popup, a * 0.60));
    q.rect_stroke(g, CornerRadius::same(radius),
        Stroke::new(1.0 * k, anim::dim(frame, a * 0.85)), egui::StrokeKind::Inside);
    if let Some(first) = f.paths.first() {
        let ci = ColorIcon::for_entry(first, first.is_dir(),
            zenfile_core::model::classify(first, false));
        if let Some(tex) = d.icons.get(d.ctx, ci, 48) {
            let ir = Rect::from_min_size(
                egui::pos2(g.center().x - icon_px * 0.5, g.top() + 8.0 * k),
                egui::vec2(icon_px, icon_px));
            q.image(tex.id(), ir,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::from_rgba_unmultiplied(255, 255, 255, (a * 255.0) as u8));
        }
    }
    if n > 1 {
        let b = egui::pos2(g.right() - 11.0 * k, g.top() + 11.0 * k);
        q.circle_filled(b, 8.0 * k, anim::dim(frame, a));
        text(&q, b, Align2::CENTER_CENTER, &n.to_string(), 9.0 * k,
             anim::dim(t.on_accent, a));
    }
    let head = if hint.is_some() { verb.to_owned() }
               else { format!("{verb} {n} 个项目") };
    text(&q, egui::pos2(g.center().x, g.top() + 54.0 * k), Align2::CENTER_CENTER,
         &head, 11.0 * k,
         anim::dim(if hint.is_some() { frame } else { t.text }, a));
    let name = f.paths.first().and_then(|x| x.file_name())
        .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    text(&q, egui::pos2(g.center().x, g.top() + 72.0 * k), Align2::CENTER_CENTER,
         &fit(&q, &name, 9.0 * k, w - 12.0 * k), 9.0 * k,
         anim::dim(t.text_sub, a));
    ctx.request_repaint_after(Duration::from_millis(16));
}

/// 回收站虚拟页操作栏：还原 / 永久删除选中项、清空、刷新。
/// 这一行直接占用原来的命令栏位置，回收站不需要「新建 / 剪切 / 复制…」。
fn draw_recycle_bar(d: &mut Draw, ui: &Ui, pane: &Pane, r: Rect) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
    let (count, total, busy) = crate::recycle::summary();
    let op_busy = crate::recycle::action_busy();
    let state = if op_busy { " · 正在处理…" }
                else if busy { " · 正在读取" } else { "" };
    text(p, egui::pos2(r.left() + 14.0, r.center().y), Align2::LEFT_CENTER,
         &format!("回收站 · {} 项 · 共 {}{}", count,
                  crate::loader::format_size(total), state),
         11.5, t.text);
    let leaf = pane.id;
    let sel: Vec<PathBuf> = pane.tab().view.selection.iter().cloned().collect();
    let has_sel = !sel.is_empty() && !op_busy;
    let ready = !op_busy;
    let mut x = r.right() - 12.0;
    let btn = |d: &mut Draw, ui: &Ui, x: &mut f32, w: f32,
               label: &str, icon: MonoIcon, enabled: bool, key: &str,
               action: Action| {
        let br = Rect::from_min_size(
            egui::pos2(*x - w, r.top() + 7.0), egui::vec2(w, 28.0));
        *x -= w + 8.0;
        let resp = mono_button(d, ui, br, icon, Some(label), enabled, key, 13.0);
        if enabled && released_r(d, &resp) { emit(d, action); }
    };
    btn(d, ui, &mut x, 96.0, "清空回收站", MonoIcon::Delete, ready,
        "recycle-empty", Action::RecycleEmpty { leaf });
    btn(d, ui, &mut x, 88.0, "永久删除", MonoIcon::Delete, has_sel,
        "recycle-purge", Action::RecyclePurge { leaf, paths: sel.clone() });
    btn(d, ui, &mut x, 88.0, "还原选中", MonoIcon::Refresh, has_sel,
        "recycle-restore", Action::RecycleRestore { leaf, paths: sel });
    btn(d, ui, &mut x, 68.0, "刷新", MonoIcon::Refresh, ready,
        "recycle-refresh", Action::RecycleRefresh { leaf });
}

/// 任务管理器命令栏：信息已压进内容区顶部的紧凑摘要栏，这里只保留刷新。
fn draw_tasks_bar(d: &mut Draw, ui: &Ui, r: Rect) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    hline(p, r.left(), r.right(), r.bottom() - 0.5, t.border);
    let br = Rect::from_min_size(egui::pos2(r.right() - 82.0, r.top() + 7.0),
                                 egui::vec2(70.0, 28.0));
    let resp = mono_button(d, ui, br, MonoIcon::Refresh, Some("刷新"), true,
                           "tasks-refresh", 13.0);
    if released_r(d, &resp) { emit(d, Action::RefreshTaskManager); }
}

/// 右键拖拽在空白处起手时的目标。真实目录 / 盘符直接用；虚拟页
/// （此电脑 / 设置 / 任务 / 回收站）返回它自己——分屏里照样能把这一页
/// 开成新窗格，否则在这种页面上整条手势会看起来「没反应」。
fn split_fallback_target(path: &Path) -> Option<PathBuf> {
    if crate::cloud::path::cloud_namespace_candidate(path) {
        return is_cloud(path).then(|| path.to_path_buf());
    }
    if path.is_dir() || zenfile_core::model::is_drive_root(path) {
        return Some(path.to_path_buf());
    }
    if is_this_pc(path) || is_settings(path) || is_tasks(path) || is_recycle(path) {
        return Some(path.to_path_buf());
    }
    None
}

fn draw_leaf(d: &mut Draw, ui: &mut Ui, pane: &mut Pane, mut rect: Rect) {
    d.pane_anim_salt = pane.id;
    // A viewport can report a zero-size content rect for one frame while it
    // is created or resized. No page renderer is valid on such a rect.
    if rect.width() <= 0.0 || rect.height() <= 0.0 { return; }
    // 右键拖拽分屏是**窗格级**手势：在任何页面（此电脑 / 设置 / 阅读器 /
    // 普通目录）上都应能用，所以必须在各页面 return 之前处理。之前只挂在
    // draw_dir_body 上，用户在「此电脑」页拖盘符时整条手势根本没被跑到。
    // 起点不在任何行上时（空白处 / 磁贴缝隙），目标退回本窗格正在看的目录。
    let leaf_path = pane.tab().path.clone();
    d.active_columns = d.dir_columns.get(&leaf_path).copied().unwrap_or(d.cfg.columns).clamped();
    d.fallback_split_target = split_fallback_target(&leaf_path);
    right_drag_split(d, pane.id, rect);
    if is_tasks(&pane.tab().path) {
        tasks_page::draw(d, ui, rect);
        return;
    }
    if is_settings(&pane.tab().path) {
        let (hidden, protected, mode, sort) = {
            let tb = pane.tab();
            (tb.show_hidden, tb.show_system, tb.view_mode, tb.view.sort)
        };
        draw_settings_page(d, ui, rect, hidden, protected, mode, sort);
        return;
    }
    // 「此电脑」有专用渲染（快捷文件夹 + 盘符），会忽略视图里的搜索结果。
    // 全盘索引模式一旦有查询词，就退回普通文件列表，让索引命中真正可见、
    // 可点、可双击打开。关闭全盘模式后立刻恢复原来的此电脑页面。
    let index_results_active = d.index_mode && !d.search.trim().is_empty();
    if is_this_pc(&pane.tab().path) && !index_results_active {
        draw_this_pc(d, ui, pane, rect);
        return;
    }
    // 命令栏这一行已被活动窗格的回收站操作栏接管；分屏时非活动窗格
    // 仍保留一条就地操作栏，避免另一半窗格没有任何操作入口。
    if is_recycle(&pane.tab().path) && pane.id != d.active_leaf {
        let bar = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 42.0));
        draw_recycle_bar(d, ui, pane, bar);
        rect = Rect::from_min_max(egui::pos2(rect.left(), bar.bottom()), rect.max);
    }
    if let Some(src) = reader_source(&pane.tab().path) {
        reader_page::draw(d, ui, rect, &src);
        return;
    }
    let t = d.theme;
    let leaf = pane.id;
    let focused = leaf == d.active_leaf;
    let painter = ui.painter().clone();
    let p = &painter;
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, if focused { t.border } else { t.divider }), egui::StrokeKind::Inside);
    let _ = (p, t);
    draw_dir_body(d, ui, pane, rect);
}

/// 窗格标题栏上的名字：目录名；驱动器根目录显示盘符。
fn pane_title(path: &Path) -> String {
    if zenfile_core::model::is_drive_root(path) {
        let s = path.to_string_lossy();
        let trimmed = s.trim_end_matches(['/', char::from(92u8)]);
        return trimmed.to_owned();
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// 文件列表正文：列头 + 可滚动的行 + 交互（选择 / 打开 / 拖出 / 框选）。
///
/// 交互一律先记成 `RowIntent`，等滚动区的借用结束再统一落到 `pane` 上——
/// 直接边遍历边改 `selection` 会把 `entries` 的借用撞在一起。
/// 框选（rubber band）：文件列表与「此电脑」页共用。
///
/// 起点必须落在 `body` 的空白处——落在已有条目上的是选择/拖动，不是框选。
/// 判定用上一帧的 `prev_rows`（本帧命中区还在逐行写入，不能当场读）。
/// 命中目标从本帧的 `hit_cache` 取，两个页面都把自己的磁贴/行注册进去。
/// 框选起手判定：按下点必须落在列表正文里，且不在条目、分界条、缩放边缘或弹层上。
/// 抽成纯函数以便单测（框选和分界条都读 raw input，谁让开谁是关键）。
fn marquee_may_start(
    o: Pos2, body: Rect, on_item: bool, on_sash: bool, menu_open: bool,
) -> bool {
    body.contains(o) && !on_item && !on_sash && !menu_open
}

/// 菜单只在「起点落在菜单里」时挡住框选。菜单外的那次点击既要关菜单，
/// 也要清掉旧选区；否则用户必须先关菜单、再点第二次空白才生效。
fn marquee_menu_blocks(menu_open: bool, menu: Option<Rect>, submenu: Option<Rect>,
                       picker: Option<Rect>, origin: Pos2) -> bool {
    if !menu_open { return false; }
    if menu.is_none() && submenu.is_none() && picker.is_none() { return true; }
    [menu, submenu, picker].into_iter().flatten()
        .any(|r| r.expand(3.0).contains(origin))
}

/// 本帧要不要尝试建立框选会话。
///
/// 除了「按钮正按着」，**松开帧也要算**：手速快的时候按下与松开落在同一帧，
/// 那一帧 `primary_down()` 已经是 false。只认 down 会让会话根本没建立，
/// 后面的「空白单击取消选中」被 `let Some(m) = ... else` 跳过。
fn marquee_frame_armed(down: bool, released: bool) -> bool { down || released }

fn marquee_band(d: &mut Draw, ui: &Ui, leaf: u64, body: Rect) {
    let (down, rel, cur, ctrl) = d.ctx.input(|i| (
        i.pointer.primary_down(),
        i.pointer.primary_released(),
        i.pointer.latest_pos(),
        i.modifiers.ctrl || i.modifiers.command,
    ));
    // 快速单击时「按下」和「松开」可能落在同一帧：那一帧 `primary_down()`
    // 已经是 false。起手判定必须也认这个松开帧，否则会话根本没建立，后面的
    // 「空白单击取消选中」就被 `let Some(m) = ... else` 直接跳过（用户实测
    // 手速快时点空白取消不掉）。
    if d.press.marquee.is_none() && marquee_frame_armed(down, rel)
        && d.press.file_drag.is_none() && d.press.layout_drag.is_none()
        && d.press.radial_new.is_none() {
        if let Some(o) = d.press.primary_origin.map(|o| o - d.menu_origin.to_vec2()) {
            let on_item = d.press.prev_rows.iter().any(|(r, _, _)| r.contains(o));
            // 落在分界条上的是「调整尺寸」，不是框选——两套手势都读 raw
            // input，不在这里让开就会同时生效。
            let on_sash = d.press.sash_rects.iter().any(|r| r.contains(o));
            let menu_blocks = marquee_menu_blocks(
                d.menu.is_some(), d.menu_rect, d.submenu_rect, d.picker_rect, o);
            if marquee_may_start(o, body, on_item, on_sash, menu_blocks) {
                d.press.marquee = Some(Marquee { leaf, origin: o, active: false, add: ctrl });
            }
        }
    }
    let Some(mut m) = d.press.marquee else { return };
    if m.leaf != leaf { return; }
    if let Some(q) = cur {
        // 超过 3pt 才算真的在框选：单击空白处不该闪一下选择框。
        if !m.active && (q - m.origin).length() > 3.0 { m.active = true; }
        if m.active {
            let band = Rect::from_two_pos(m.origin, q);
            let p = ui.painter();
            p.rect_filled(band, CornerRadius::ZERO,
                          anim::dim(d.theme.accent, 0.12));
            p.rect_stroke(band, CornerRadius::ZERO,
                          Stroke::new(1.0_f32, anim::dim(d.theme.accent, 0.75)),
                          egui::StrokeKind::Inside);
            let mut paths: Vec<PathBuf> = d.press.hit_cache.iter()
                .filter(|(r, _, _)| band.intersects(*r))
                .map(|(_, pth, _)| pth.clone())
                .collect();
            paths.dedup();
            // 空框也要提交：普通框选会清掉旧选区，Ctrl 框选则保持原选区。
            emit(d, Action::MarqueeSelect { leaf, paths, add: m.add });
        }
    }
    if down {
        d.press.marquee = Some(m);
    } else {
        // 空白处单击（按下→松开没拖动）= 取消选中。之前这里只是把框选
        // 状态丢掉，选区原封不动，用户点了空白处发现选中的东西还在。
        // Ctrl+单击空白保留选区（与资源管理器一致）。
        if !m.active && !m.add {
            emit(d, Action::MarqueeSelect { leaf, paths: Vec::new(), add: false });
        }
        d.press.marquee = None;
    }
}

/// 右键位移超过这个距离才算「拖拽」。低于它仍是单击右键（弹菜单）。
/// 原值 9px 时右键菜单的手抖就会整块分屏（实测太敏感），放宽到 26px。
const SPLIT_DRAG_MIN: f32 = 26.0;

/// 正文中央的「死区」：按宽高各自的比例取，落在这块里松手不算分屏。
/// 分屏是有破坏性的布局动作，只认「明确拖到某一侧边缘圈」的意图；
/// 同时拖拽预览也只在边缘圈里显示，看到预览 == 松手会分屏。
const SPLIT_DEAD_ZONE: f32 = 0.30;

/// 右键拖拽的起手判定：按住右键、位移已超过阈值即可。
///
/// 不再要求起点落在正文里：从标题栏 / 内容上方向下拖同样要能分屏，
/// 目标回退到该窗格当前浏览的路径。单击右键（位移不足）依旧不建会话。
fn split_drag_armed(down: bool, origin: Option<Pos2>, cur: Option<Pos2>) -> bool {
    let (Some(o), Some(q)) = (origin, cur) else { return false; };
    down && q.distance(o) > SPLIT_DRAG_MIN
}

/// 手势的一步输出，由调用方落到 `Draw` 上（便于离屏单测）。
#[derive(Debug, PartialEq)]
enum SplitStep {
    /// 什么都不做。
    Idle,
    /// 起手：开始一次分屏拖拽会话。
    Start,
    /// 仍在拖拽：本次光标所在的一侧（`None` = 落在正文中央死区）。
    Track(Option<u8>),
    /// 松手且落在某一侧的边缘圈：提交分屏（side 已确定）。
    Commit(u8),
    /// 松手但没真正拖过、或落在中央死区：只是结束手势，不提交。
    Cancel,
}

/// 右键拖拽分屏的纯状态机：不碰任何全局状态，只根据「当前是否有会话、
/// 在飞时命中的那一侧、输入、落点」决定这一步是什么。真实调用与单测
/// 共用这一份逻辑。
fn split_drag_step(in_flight: bool, live_side: Option<u8>, down: bool,
                   cursor: Option<Pos2>, origin: Option<Pos2>, body: Rect) -> SplitStep {
    if !in_flight {
        return if split_drag_armed(down, origin, cursor) { SplitStep::Start }
               else { SplitStep::Idle };
    }
    if down {
        // 鼠标仍在主界面里：每帧按光标位置实时给出落点侧。落在中央
        // 死区时没有侧——预览消失，用户能立刻看出「松手不会分屏」。
        return match cursor {
            Some(q) => SplitStep::Track(split_side_at(body, q)),
            None => SplitStep::Track(live_side),
        };
    }
    // 松手：没真正拖过就只是取消；拖过了且落在边缘圈才提交。
    let moved = match (origin, cursor) {
        (Some(o), Some(q)) => q.distance(o) > SPLIT_DRAG_MIN,
        _ => true,
    };
    if !moved { return SplitStep::Cancel; }
    match live_side {
        Some(side) => SplitStep::Commit(side),
        None => SplitStep::Cancel,
    }
}

/// 右键拖拽落在窗格的哪一侧（0 左 / 1 右 / 2 上 / 3 下）。
///
/// 把正文按中心分成四个扇区，但比较的是**到对应半边中线的像素距离**，
/// 而不是归一化比例：窗口通常又宽又矮，按比例算会让「拖到右边」被判成
/// 「拖到下边」。用真实像素距离才符合直觉——鼠标在右半边就一定是左右分屏。
/// 光标超出正文时按越出方向定边。
///
/// 落在正文中央的死区（`SPLIT_DEAD_ZONE`）里返回 `None`：那里松手不分屏，
/// 这样「按住右键顺手划一下」不会把整个窗口拆开。死区按宽高各自的比例取，
/// 窄长的窗格也不会只剩一条能落地的缝。
fn split_side_at(body: Rect, p: Pos2) -> Option<u8> {
    let (ox, oy) = (overflow_x(body, p), overflow_y(body, p));
    if ox > 0.0 || oy > 0.0 {
        return Some(if ox >= oy {
            if p.x < body.left() { 0 } else { 1 }
        } else if p.y < body.top() { 2 } else { 3 });
    }
    let c = body.center();
    let half_w = body.width() * 0.5;
    let half_h = body.height() * 0.5;
    // 中央死区：横竖都离中心很近。
    if (p.x - c.x).abs() < half_w * SPLIT_DEAD_ZONE
        && (p.y - c.y).abs() < half_h * SPLIT_DEAD_ZONE
    {
        return None;
    }
    // 离哪条边最近就判哪一侧，直接比较像素距离——窗口宽而矮时，
    // 「拖到右半边」仍然是左右分屏，不会被纵向比例抢走。
    let (l, r) = (p.x - body.left(), body.right() - p.x);
    let (t, b) = (p.y - body.top(), body.bottom() - p.y);
    let hx = l.min(r);   // 离最近的竖边多远
    let vy = t.min(b);   // 离最近的水平边多远
    Some(if hx <= vy {
        if p.x < c.x { 0 } else { 1 }
    } else if p.y < c.y { 2 } else { 3 })
}

/// 指针在 `body` 横向 / 纵向越出多少（在内部时为 0）。
fn overflow_x(body: Rect, p: Pos2) -> f32 {
    if p.x < body.left() { body.left() - p.x }
    else if p.x > body.right() { p.x - body.right() }
    else { 0.0 }
}
fn overflow_y(body: Rect, p: Pos2) -> f32 {
    if p.y < body.top() { body.top() - p.y }
    else if p.y > body.bottom() { p.y - body.bottom() }
    else { 0.0 }
}

/// 右键拖拽 = 分屏的整个生命周期。
///
/// 左键拖拽（`FileDrag`）已经在 `resp.drag_started()` 里处理，这里只认物理
/// 右键：egui 的 `drag_started` 只对主键生效，所以起点与位移都要自己量。
/// 松手时若落在边缘带内就提交 `OpenInSplitSide`，否则什么都不做（右键菜单
/// 在按下-松手未移动时仍由 `secondary_r` 正常弹出）。
fn right_drag_split(d: &mut Draw, leaf: u64, body: Rect) {
    if d.press.file_drag.is_some() || d.press.tab_drag.is_some()
        || d.press.layout_drag.is_some() || d.press.radial_new.is_some()
        || d.menu.is_some() || d.inert {
        return;
    }
    // egui 自己的右键状态是窗口内的权威值；只有指针移出窗口后它才会
    // 失真，那时用物理键兜底。两者都是纯值读取，不会重入 Context。
    let (egui_down, egui_origin, latest) = d.ctx.input(|i| (
        i.pointer.secondary_down(),
        i.pointer.press_origin(),
        i.pointer.latest_pos(),
    ));
    let down = egui_down || crate::native_drag::secondary_down();
    // 起点：App 在右键按下时记录的 `secondary_origin` 与 egui 的
    // press_origin 应当是同一帧同一个点，取先有的那个。
    let mut origin = d.press.secondary_origin.or(egui_origin);
    // 兜底：某些输入路径下（行内控件先吃掉了按下事件）两个来源都可能为空，
    // 但 `secondary_down()` 已经是 true。这时把**本轮按住后第一次看到的光标**
    // 当作起点，否则手势永远起不来（实测这正是「完全没反应」的原因）。
    if down && origin.is_none() {
        if d.press.secondary_seen.is_none() {
            d.press.secondary_seen = latest;
        }
        origin = d.press.secondary_seen;
    }
    if !down {
        d.press.secondary_seen = None;
        d.press.split_phys_origin = None;
        d.press.split_canceled = false;
    }
    // 光标必须和 `body` 在**同一坐标系**里（egui 客户区逻辑点）。
    // 拖到窗口外时 winit 不再投递 CursorMoved，`latest_pos()` 会冻住；
    // 这时用「按下时的窗口内点 + 物理位移」推算：物理光标与按下点的差
    // 就是真实位移，和 egui 坐标系只差一个常量平移，方向与距离完全正确。
    let cursor = if down || d.press.split_drag.is_some() {
        let phys = crate::native_drag::screen_cursor();
        match d.press.split_phys_origin {
            Some((px, py)) => {
                let base = origin.unwrap_or(latest.unwrap_or(body.center()));
                let ppp = d.ctx.pixels_per_point().max(0.01);
                Some(egui::pos2(base.x + (phys.0 - px) as f32 / ppp,
                                base.y + (phys.1 - py) as f32 / ppp))
            }
            None => latest,
        }
    } else {
        latest
    };
    let in_flight = d.press.split_drag.is_some();
    // 会话属于创建它的那个窗格；分屏后另一个窗格也在画，不能让它抢走手势。
    if let Some(sd) = d.press.split_drag.as_ref() {
        if sd.leaf != leaf { return; }
    }
    // 拖拽途中点左键 = 取消本次分屏手势：按住右键拖到一半觉得拖错了方向，
    // 再点一下左键就能收手，松手不会再提交分屏。Esc 是同一效果的键兜底。
    if in_flight {
        let cancel = d.ctx.input(|i| i.pointer.primary_pressed())
            || d.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if cancel {
            d.press.split_drag = None;
            d.press.split_phys_origin = None;
            d.press.secondary_seen = None;
            // 右键还没松开时不能重新起手：置位后由 `!down` 那一帧清掉。
            d.press.split_canceled = true;
            crate::native_drag::release_capture();
            // 取消发生在右键仍按住的时候，之后那次右键松开不能被当成
            // 「单击右键」弹出行菜单。`swallow_release` 一直挡到所有键松开。
            d.press.swallow_release = true;
            d.ctx.request_repaint();
            return;
        }
    }
    // 已被取消的手势：右键松开前一律不再起手。
    if d.press.split_canceled && down { return; }
    let live_side = d.press.split_drag.as_ref().and_then(|s| s.side);
    match split_drag_step(in_flight, live_side, down, cursor, origin, body) {
        SplitStep::Idle => {}
        SplitStep::Start => {
            let o = origin.unwrap();
            // 拖拽目标：落在某一行上就用那一项；落在空白处就用当前窗格
            // 正在浏览的目录。之前「必须起点命中行」会让此电脑页的空白处
            // 与磁贴缝隙彻底起不来手势。
            let row = d.press.prev_rows.iter().find(|(r, _, _)| r.contains(o));
            let path = match row {
                Some((_, p, _)) => p.clone(),
                None => match d.fallback_split_target.clone() {
                    Some(p) => p,
                    None => return,
                },
            };
            // 起手那一帧就按当前光标定边，预览立刻出现在正确的一侧
            // （起点在中央死区时还没有侧，预览留空）。
            let side = cursor.and_then(|q| split_side_at(body, q));
            d.press.split_drag = Some(SplitDrag {
                leaf,
                paths: vec![path],
                origin: o,
                side,
                body,
            });
            crate::native_drag::set_capture();
            d.ctx.request_repaint();
        }
        SplitStep::Track(side) => {
            let Some(mut sd) = d.press.split_drag.take() else { return; };
            sd.body = body;
            sd.side = side;
            d.press.split_drag = Some(sd);
            d.ctx.request_repaint_after(Duration::from_millis(8));
        }
        SplitStep::Commit(side) => {
            let Some(sd) = d.press.split_drag.take() else { return; };
            crate::native_drag::release_capture();
            // 右键拖拽是一次完整手势，无论提交与否都吞掉这次右键松开，
            // 否则拖到正文中间会顺手弹出行的右键菜单。
            d.press.split_drag_consumed = true;
            if let Some(path) = sd.paths.first().cloned() {
                // 多选时按第一条落，避免一次拆出多个窗格。
                emit(d, Action::OpenInSplitSide { leaf: sd.leaf, path, side });
            }
        }
        SplitStep::Cancel => {
            // 拖过但落点在中央死区：只是「没瞄准」，松手按普通右键处理——
            // 菜单照常弹出（这里不再吞掉松开）。分屏是破坏性的，误触的代价
            // 必须只是多出一个菜单，而不是窗口被拆开。
            if d.press.split_drag.take().is_some() {
                crate::native_drag::release_capture();
            }
        }
    }
}

/// 预览的落点半屏：光标所在的一侧占整块正文的一半。
fn split_half_rect(body: Rect, side: u8) -> Rect {
    match side {
        0 => Rect::from_min_max(body.min, egui::pos2(body.center().x, body.bottom())),
        1 => Rect::from_min_max(egui::pos2(body.center().x, body.top()), body.max),
        2 => Rect::from_min_max(body.min, egui::pos2(body.right(), body.center().y)),
        _ => Rect::from_min_max(egui::pos2(body.left(), body.center().y), body.max),
    }
}

/// 右键拖拽时的实时落点预览：光标所在的那一半铺 accent 底 + 描边 + 提示。
/// 只有指针进入某一侧的边缘圈（离开中央死区）才出现——看到预览就代表
/// 此时松手会分屏，看不到就是不会，避免「随手划一下把窗口拆了」。
fn draw_split_drag_preview(d: &mut Draw) {
    let Some(sd) = d.press.split_drag.as_ref() else { return; };
    let side = sd.side;
    // 进入死区时照样推进淡出，回到边缘圈才不会「啪」地弹出来。
    let a = anim::fade(d.ctx, "zf-split-drag", side.is_some(), anim::FAST);
    let Some(side) = side else { return; };
    if a < 0.001 { return; }
    let half = split_half_rect(sd.body, side);
    let t = d.theme;
    let p = d.ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground, Id::new("zf-split-drag")));
    p.rect_filled(half.shrink(4.0), CornerRadius::same(8),
                  anim::dim(t.accent, 0.16 * a));
    p.rect_stroke(half.shrink(4.0), CornerRadius::same(8),
                  Stroke::new(2.0_f32, anim::dim(t.accent, 0.85 * a)),
                  egui::StrokeKind::Inside);
    let icon = match side {
        0 => MonoIcon::PanelLeft,
        2 => MonoIcon::PanelLeft,
        _ => MonoIcon::PanelRight,
    };
    let c = half.shrink(4.0).center();
    mono_icon(d, &p, icon,
              Rect::from_center_size(c - egui::vec2(0.0, 10.0), egui::vec2(26.0, 26.0)),
              anim::dim(t.accent, a));
    text(&p, c + egui::vec2(0.0, 16.0), Align2::CENTER_CENTER,
         "松手在此分屏打开", 11.5, anim::dim(t.text, a));
}

/// 拖拽经过「另一栏」正文时的落点提示：一层淡强调底 + 描边，淡入用
/// anim::FAST（与文件夹行高亮同档）。源窗格自身不画——那里松手是同目录，
/// 标成落点会让用户以为文件会被搬走。
fn draw_pane_drop_glow(d: &mut Draw, ui: &Ui, leaf: u64, body: Rect) {
    // 中转站拖出来的条目没有源窗格，任何一栏都该有落点提示。
    let Some(f) = d.press.file_drag.as_ref()
        .filter(|f| f.active && (f.stage || f.leaf != leaf))
        else { return; };
    let Some(pos) = d.ctx.input(|i| i.pointer.latest_pos()) else { return; };
    let a = anim::fade(d.ctx, ("zf-pane-drop", leaf), body.contains(pos), anim::FAST);
    if a < 0.001 { return; }
    let copy = f.copy || d.ctx.input(|i| i.modifiers.ctrl || i.modifiers.shift);
    let t = d.theme;
    let p = ui.painter();
    let r = body.shrink(3.0);
    // 复制=绿、移动=强调蓝，与拖拽幽灵和文件夹行高亮保持同一套配色。
    let c = if copy { Color32::from_rgb(0x4C, 0xC2, 0x6D) } else { t.accent };
    p.rect_filled(r, CornerRadius::same(5), anim::dim(c, 0.09 * a));
    p.rect_stroke(r, CornerRadius::same(5),
                  Stroke::new(1.5_f32, anim::dim(c, 0.55 * a)),
                  egui::StrokeKind::Inside);
}

fn selected_restore_offset(
    view: &DirView, viewport_rows: usize, row_h: f32, per_row: usize,
) -> Option<f32> {
    let per = per_row.max(1);
    let pos = view.visible.iter().position(|&ei| {
        view.entries.get(ei).map(|e| view.selection.contains(&e.path)).unwrap_or(false)
    })?;
    let row = pos / per;
    Some(row.saturating_sub(viewport_rows.max(1) / 2) as f32 * row_h)
}

fn draw_dir_body(d: &mut Draw, ui: &mut Ui, pane: &mut Pane, rect: Rect) {
    enum RowIntent {
        SelectOne(PathBuf),
        Toggle(PathBuf),
        RangeTo(usize),
        Open(PathBuf, bool),
        Properties(PathBuf),
        Rename(PathBuf),
        Drag(Vec<PathBuf>, Pos2, bool),
        /// 行右键：选中该行并弹出上下文菜单（回收站页换成 Recycle 菜单）。
        Context(PathBuf, Pos2),
    }

    let t = d.theme;
    let leaf = pane.id;
    let focused = leaf == d.active_leaf;
    let tab_id = pane.tab().id;
    let generation = pane.tab().view.generation;
    let restore_animation = pane.tab().view.restore_animation;
    let mode = pane.tab().view_mode;
    let sort = pane.tab().view.sort;
    let desc = pane.tab().view.desc;
    let current_path = pane.tab().path.clone();
    let recycle_page = is_recycle(&current_path);
    let z = d.cfg.zoom;
    // 表头与数据行用同一份列几何，且不带动画插值：两处一旦各自插值，
    // 名称列就会和表头错开几十像素。
    d.pane_cells = column_layout(rect, z, effective_column_cfg(d), recycle_page);

    // 分屏时这一块必须裁在自己的矩形里：`new_child` 只改布局区，不裁绘制，
    // 两栏的内容会互相画到对方身上（第一版就是这样叠成一团的）。
    let mut pane_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    pane_ui.set_clip_rect(rect);
    let ui = &mut pane_ui;
    // 分屏时每个窗格顶上一条自己的标题栏：左边是这一栏的目录名，右边是
    // 「交换 / 关闭」。之前把两个图标浮在列表右上角，既压住列头也关不掉。
    let mut top = rect.top();
    if d.leaf_count > 1 {
        // 标题栏入场：跟着窗格一起淡入并轻微上滑，分屏裂开时不是「啪」地
        // 多出一条灰条。token 用 leaf id，只在窗格首次出现时播一次。
        let bar_in = anim::since_change(d.ctx, ("pane-bar-in", leaf), leaf, 0.20);
        if bar_in < 1.0 { d.ctx.request_repaint(); }
        let bar = Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + (1.0 - bar_in) * 6.0),
            egui::vec2(rect.width(), PANE_BAR_H));
        let p = ui.painter().clone();
        let p = &p;
        p.rect_filled(bar, CornerRadius::ZERO, anim::dim(t.control_bg, bar_in));
        hline(p, bar.left(), bar.right(), bar.bottom() - 0.5, anim::dim(t.border, bar_in));
        // 活动窗格的标题栏左缘亮一条 accent：分屏后一眼能看出焦点在哪一栏。
        // 焦点切换时淡入淡出，不闪。
        let foc = anim::fade(d.ctx, ("pane-focus", leaf), focused, anim::NORMAL);
        if foc > 0.001 {
            p.rect_filled(
                Rect::from_min_size(bar.min, egui::vec2(2.5, bar.height())),
                CornerRadius::ZERO, anim::dim(t.accent, foc * bar_in));
        }
        let title = pane_title(&current_path);
        // 交换窗格后标题做一次短距离横向滑入：两栏内容对调，光闪一下分栏线
        // 不够直观。token 用当前目录名，换目录时不误播。
        let swap_in = anim::since_change(d.ctx, ("pane-swap-in", leaf),
                                         (leaf, title.clone()), anim::NORMAL);
        if swap_in < 1.0 { d.ctx.request_repaint(); }
        let title_x = bar.left() + 10.0 + (1.0 - swap_in) * 8.0;
        text(p, egui::pos2(title_x, bar.center().y), Align2::LEFT_CENTER,
             &fit(p, &title, 11.5, (bar.width() - 100.0).max(40.0)), 11.5,
             anim::dim(if focused { t.text } else { t.text_sub }, bar_in * swap_in));
        let close_r = Rect::from_min_size(
            egui::pos2(bar.right() - 10.0 - 22.0, bar.center().y - 11.0),
            egui::vec2(22.0, 22.0));
        let swap_r = close_r.translate(egui::vec2(-26.0, 0.0));
        for (r, icon, key, act) in [
            (swap_r, MonoIcon::Refresh, "pane-swap", Action::SwapPanes { leaf }),
            (close_r, MonoIcon::Dismiss, "pane-close", Action::CloseLeaf { leaf }),
        ] {
            let resp = ui.interact(r, ui.id().with((key, leaf)), Sense::click());
            let hv = anim::fade(d.ctx, (key, leaf), resp.hovered(), anim::HOVER);
            if hv > 0.001 {
                p.rect_filled(r, CornerRadius::same(4), anim::dim(t.control_hover, hv));
            }
            mono_icon(d, p, icon, r.shrink(5.0), anim::mix(t.text_sub, t.text, hv));
            if released_r(d, &resp) { emit(d, act); }
        }
        // 内容区按标题栏的**最终**位置排版，不跟着入场偏移一起抖。
        top = rect.top() + PANE_BAR_H;
    }
    // 列头只有「详细信息」与「内容」才有；其余视图整块都是列表本体。
    let header_h = if mode.has_header() { HEADER_H } else { 0.0 };
    if header_h > 0.0 {
        let hdr = Rect::from_min_size(egui::pos2(rect.left(), top),
                                      egui::vec2(rect.width(), header_h));
        draw_header(d, ui, hdr, sort, desc, leaf, z, recycle_page);
    }
    let body = Rect::from_min_max(
        egui::pos2(rect.left(), top + header_h),
        rect.max);
    if body.width() <= 2.0 || body.height() <= 2.0 { return; }
    // 点非活动窗格 → 把焦点切过来（主栏换了，标签名的「丨」也会跟着换）。
    if leaf != d.active_leaf {
        let inside = d.ctx.input(|i| i.pointer.latest_pos()).is_some_and(|q| rect.contains(q));
        let pressed = d.ctx.input(|i| i.pointer.primary_pressed() || i.pointer.primary_released());
        if inside && pressed { emit(d, Action::FocusLeaf { leaf }); }
    }
    // 空白处按下 = 框选起点；同时这一块正文是拖拽落点（放进本栏当前目录）。
    if !is_virtual(&current_path)
        && !crate::cloud::path::cloud_namespace_candidate(&current_path)
    {
        d.press.pane_targets.push((body, current_path.clone(), leaf));
    }
    draw_pane_drop_glow(d, ui, leaf, body);
    d.marquee_active = d.press.marquee.map(|m| m.active).unwrap_or(false);

    let n = pane.tab().view.visible.len();
    let per_row = if mode.is_grid() {
        ((body.width() / (mode.cell_w() * z).max(mode.cell_w() * 0.7)).floor() as usize).max(1)
    } else { 1 };
    let row_h = match mode {
        m if m.is_grid() => (m.icon_px() + 46.0).max(64.0) * z,
        m => (m.row_h() * z).max(18.0),
    };

    if n == 0 {
        let view = &mut pane.tab_mut().view;
        if view.complete {
            view.apply_restore_selection();
            view.restore_scroll_offset = None;
        }
        draw_empty_hint(d, ui, pane, body, &current_path);
        return;
    }

    let gesture_active = d.press.marquee.map(|m| m.active).unwrap_or(false)
        || d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let drag_active = d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let drag_copy = d.ctx.input(|i| i.modifiers.ctrl || i.modifiers.shift);
    let drag_pos = d.ctx.input(|i| i.pointer.latest_pos());
    let rows = n.div_ceil(per_row);
    let (selection_restored, mut restore_offset) = {
        let view = &mut pane.tab_mut().view;
        if view.reveal.is_some() { view.apply_reveal(row_h, per_row); }
        let selection_restored = view.apply_restore_selection();
        let reveal_offset = view.reveal_offset.take();
        let restore_scroll = view.take_restore_scroll_offset();
        (selection_restored, reveal_offset.or(restore_scroll))
    };
    if selection_restored && restore_offset.is_none() {
        let viewport_rows = (body.height() / row_h).floor().max(1.0) as usize;
        restore_offset = selected_restore_offset(&pane.tab().view, viewport_rows, row_h, per_row);
    }
    // 大小列的分母：文件字节 + 已完整索引目录的子树字节（文件夹条才能和
    // 文件条比大小）。索引未启用 / 无快照时保持旧的「只算文件」算法。
    // **按本栏自己的 tab_id 取表**（分屏两栏是不同目录）。
    let pane_index = list_pane_index(d, tab_id);
    let folder_total: u64 = folder_total_of(&pane.tab().view.entries, pane_index.children);

    let mut intents: Vec<RowIntent> = Vec::new();
    {
        let view = &pane.tab().view;
        let entries = &view.entries;
        let visible = &view.visible;
        let selection = &view.selection;
        let mut child = ui.new_child(
            egui::UiBuilder::new().max_rect(body).id_salt(("list", tab_id, generation)));
        child.set_clip_rect(body);
        child.spacing_mut().item_spacing.y = 0.0;
        let scroll_id = format!("zf-list-{tab_id}-{generation}");
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .enable_scrolling(!gesture_active)
            .drag_to_scroll(false);
        if let Some(off) = restore_offset {
            scroll = scroll.vertical_scroll_offset(off);
        }
        let out = scroll
            .show_rows(&mut child, row_h, rows, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in range {
                    let start = row * per_row;
                    let end = (start + per_row).min(n);
                    let (alloc, _) = ui.allocate_exact_size(
                        egui::vec2(body.width(), row_h), Sense::hover());
                    for (offset, ei) in visible[start..end].iter().copied().enumerate() {
                        let col = start + offset;
                        let Some(e) = entries.get(ei) else { continue; };
                        let item_rect = if per_row == 1 {
                            alloc
                        } else {
                            let cw = alloc.width() / per_row as f32;
                            Rect::from_min_size(
                                egui::pos2(alloc.left() + (col - start) as f32 * cw, alloc.top()),
                                egui::vec2(cw, row_h))
                        };
                        let resp = ui.interact(item_rect,
                            ui.id().with(("row", tab_id, ei)), Sense::click_and_drag());
                        let renaming_here = d.rename.is_some()
                            && d.rename_path.as_ref().map(|q| q == &e.path).unwrap_or(false);
                        let selected = selection.contains(&e.path);
                        let born = anim::enter(d.ctx, ("row-in", tab_id, restore_animation, &current_path, ei),
                                               (row.min(16)) as f32 * 0.012, anim::NORMAL);
                        // 斑马纹只属于逐行排布的视图。网格视图整行提亮会让
                        // 第二排图标的底比第一排亮，看起来像脏底。
                        if mode.is_row() && row % 2 == 1 {
                            ui.painter().rect_filled(item_rect, CornerRadius::ZERO,
                                                     anim::mix(t.list_bg, t.text, 0.030));
                        }
                        // 悬停预览：记下这一帧停在哪一行，浮层在列表之后统一画。
                        if resp.hovered() && !renaming_here && d.menu.is_none() && !gesture_active {
                            d.hover_preview = Some((e.clone(), item_rect));
                        }
                        paint_row(d, ui, item_rect, e, selected,
                                  focused, mode, &resp, z, born, restore_animation, renaming_here,
                                  recycle_page, folder_total, &pane_index);
                        d.press.hit_cache.push((item_rect, e.path.clone(), e.is_dir));

                        // 拖到文件夹行上：给出落点提示。
                        let drop_here = drag_active && drag_pos.is_some_and(|q| e.is_dir
                            && item_rect.contains(q));
                        let dh = anim::fade(d.ctx, ("zf-drop-row", &e.path), drop_here, anim::FAST);
                        if dh > 0.001 {
                            let a = if drag_copy { t.accent }
                                    else { Color32::from_rgb(0x4C, 0xC2, 0x6D) };
                            let q = ui.painter();
                            let inner = anim::scale(item_rect.shrink(1.0), 0.985 + 0.015 * dh);
                            q.rect_filled(inner, CornerRadius::same(4), anim::dim(a, 0.15 * dh));
                            q.rect_stroke(inner, CornerRadius::same(4),
                                          Stroke::new(1.5_f32, anim::dim(a, dh)),
                                          egui::StrokeKind::Inside);
                        }

                        if renaming_here {
                            // 内联重命名编辑框：必须画在这一行**自己的**矩形里，
                            // 且与名称标签同一套几何（`name_geometry`），否则
                            // 编辑时名字会整段消失——这里曾只剩 `continue`，
                            // 行被跳过、编辑框又没人画。
                            draw_inline_rename(d, ui, e, item_rect, mode, z);
                            continue;
                        }
                        // 右键先于拖拽/双击判定：同一帧里它只该开菜单。
                        // 内联重命名框内的右键归输入框（已在前面单独处理），
                        // 这里用 renaming_here 跳过整行。
                        if secondary_r(d, &resp) {
                            let mp = d.ctx.input(|i| i.pointer.latest_pos())
                                .unwrap_or(item_rect.center());
                            intents.push(RowIntent::Context(e.path.clone(), mp));
                        } else if resp.drag_started_by(egui::PointerButton::Primary) {
                            // 拖出：带上当前选中的整组（若这一行没被选，就只拖它）。
                            // 只认左键：egui 的 drag_started 不分按键，右键拖拽
                            // 属于分屏手势，不能被文件拖拽抢走。
                            let mut paths: Vec<PathBuf> = if selected {
                                selection.iter().cloned().collect()
                            } else {
                                Vec::new()
                            };
                            if paths.is_empty() { paths.push(e.path.clone()); }
                            let origin = d.ctx.input(|i| i.pointer.latest_pos())
                                .unwrap_or(item_rect.center());
                            intents.push(RowIntent::Drag(paths, origin, drag_copy));
                        } else if alt_double_release(d, item_rect, d.cfg.rename_click_ms) {
                            intents.push(RowIntent::Properties(e.path.clone()));
                        } else if double_released_within(d, item_rect, d.cfg.rename_click_ms) {
                            intents.push(RowIntent::Open(e.path.clone(), e.is_dir));
                        } else if released_r(d, &resp) {
                            let ctrl = d.ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                            let shift = d.ctx.input(|i| i.modifiers.shift);
                            // 已经选中、又是慢慢来的第二下、且点在名字上 → 改名。
                            // 连点手势里的那几下只能选中，不能顺手打开改名框。
                            let name_area = if mode.has_header() {
                                item_rect.left() + 320.0
                            } else { item_rect.center().x };
                            let on_name = d.ctx.input(|i| i.pointer.latest_pos())
                                .is_some_and(|q| q.x <= name_area);
                            if selected && on_name && !ctrl && !shift && !d.press.chain_hot {
                                intents.push(RowIntent::Rename(e.path.clone()));
                            } else if ctrl {
                                intents.push(RowIntent::Toggle(e.path.clone()));
                            } else if shift {
                                intents.push(RowIntent::RangeTo(col));
                            } else {
                                intents.push(RowIntent::SelectOne(e.path.clone()));
                            }
                        }
                    }
                }
            });
        pane.tab_mut().view.scroll_offset = out.state.offset.y;
    }

    // ---- 内联重命名：点框外提交 ---------------------------------------
    // 资源管理器的规则：在名字框以外的地方单击就提交当前输入。矩形由
    // `draw_inline_rename` 在上一帧登记（`rename_rect`），所以目标行滚出
    // 视口时这条判定依然有效。弹层上的点击归弹层，不提交。
    if d.rename.is_some() {
        let last = d.press.rename_rect;
        let outside = d.ctx.input(|i| {
            if !i.pointer.primary_released() { return false; }
            let Some(q) = i.pointer.latest_pos() else { return false; };
            last.is_some_and(|r| !r.contains(q))
        });
        let popup = d.menu.is_some() || d.submenu.is_some() || d.inert;
        if outside && !popup {
            if let Some((rl, _, name, _)) = d.rename.take() {
                emit(d, Action::Rename { leaf: rl, new_name: name });
            }
            d.press.rename_rect = None;
        }
    }

    // ---- 列表空白处右键：目录背景菜单 --------------------------------
    // 行右键在行循环里已经 open_menu（同一帧 d.menu 变成 Some），这里的
    // 判定天然不会覆盖它。回收站页用 Recycle 菜单。
    if d.menu.is_none() && d.press.rename_rect.is_none_or(|r| {
        d.ctx.input(|i| i.pointer.latest_pos()).is_none_or(|q| !r.contains(q))
    }) && secondary_released(d, body) {
        let pos = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(body.center());
        let mid = if recycle_page { MenuId::Recycle } else { MenuId::Blank };
        open_menu(d, mid, pos);
    }

    // ---- 框选（rubber band）------------------------------------------
    marquee_band(d, ui, leaf, body);

    for intent in intents {
        match intent {
            RowIntent::SelectOne(path) => {
                let view = &mut pane.tab_mut().view;
                view.selection.clear();
                view.selection.insert(path);
                view.anchor = None;
            }
            RowIntent::Toggle(path) => {
                let view = &mut pane.tab_mut().view;
                if !view.selection.remove(&path) { view.selection.insert(path); }
            }
            RowIntent::Context(path, pos) => {
                // 右键行：先把它变成唯一选中项（右键不追加选区，与资源
                // 管理器一致），再按右键前的选区把整组路径交给菜单。
                let view = &mut pane.tab_mut().view;
                if !view.selection.contains(&path) {
                    view.selection.clear();
                    view.selection.insert(path.clone());
                    view.anchor = None;
                }
                // 右键点在该组已选中项上时保留整组；否则只针对这一项。
                let mut paths: Vec<PathBuf> = view.selection.iter().cloned().collect();
                if paths.is_empty() { paths.push(path.clone()); }
                d.press.context_path = Some(path.clone());
                d.press.context_paths = paths;
                d.press.context_show_arc = d.plugins.all_manifests().iter()
                    .find(|m| m.id == "zenfile.archive")
                    .and_then(|m| m.setting("show_in_context_menu"))
                    .map(|s| s.bool_value()).unwrap_or(true);
                let mid = if recycle_page { MenuId::Recycle } else { MenuId::Context(0) };
                open_menu(d, mid, pos);
            }
            RowIntent::RangeTo(col) => {
                let (anchor, order): (usize, Vec<usize>) = {
                    let view = &pane.tab().view;
                    (view.anchor.unwrap_or(col), view.visible.clone())
                };
                let (lo, hi) = if anchor <= col { (anchor, col) } else { (col, anchor) };
                let view = &mut pane.tab_mut().view;
                for i in lo..=hi.min(order.len().saturating_sub(1)) {
                    if let Some(ei) = order.get(i) {
                        if let Some(e) = view.entries.get(*ei) {
                            view.selection.insert(e.path.clone());
                        }
                    }
                }
                if view.anchor.is_none() { view.anchor = Some(anchor); }
            }
            RowIntent::Properties(path) => emit(d, Action::ShowProperties { path }),
            RowIntent::Open(path, is_dir) => {
                if is_dir {
                    // 三击的第三下落在新目录里同位置的文件夹上时只选中，
                    // 不能再进一级。
                    let window = d.cfg.rename_click_ms as f64 / 1000.0;
                    spend_click_chain(d, window);
                    emit(d, Action::Navigate { leaf, path });
                } else {
                    // 统一打开策略：与收藏栏、快捷方式一致，才能尊重
                    // 「始终使用此应用」和阅读器插件。之前这里只判
                    // opens_in_app，绕过了 default_apps。
                    emit(d, Action::OpenViaPolicy { path });
                }
            }
            RowIntent::Rename(path) => {
                emit(d, Action::RenameStart { leaf, path: Some(path) });
            }
            RowIntent::Drag(paths, origin, copy) => {
                if !crate::cloud::path::local_paths_allowed(&paths) {
                    crate::notify::push(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
                    continue;
                }
                d.press.marquee = None;
                d.press.file_drag = Some(FileDrag {
                    leaf, paths, origin, active: true, copy, stage: false,
                });
                d.ctx.request_repaint();
            }
        }
    }
}

