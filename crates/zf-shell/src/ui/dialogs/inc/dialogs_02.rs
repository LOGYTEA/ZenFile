/// 常规 tab > 格式化. 完整的文件系统 / 分配单位 / 卷标 / 快速格式化选项都
/// 收进独立向导窗口，属性页这里只呈现当前卷状态与一个入口，避免把破坏性
/// 操作和常规属性挤在同一屏。
fn draw_format_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    dcard_head(d, p, r, "格式化", MonoIcon::HardDrive);
    let class = crate::devices::classify(&view.path);
    let fss = crate::devices::format_fs_options(class);
    if fss.is_empty() {
        text(p, egui::pos2(r.left() + 14.0, r.top() + 54.0), Align2::LEFT_CENTER,
             &fit(p, crate::devices::unsupported_reason(class), 11.0, r.width() - 28.0),
             11.0, t.text_sub);
        return actions;
    }
    let fs = view.stat.as_ref().and_then(|s| s.fs_type.clone())
        .filter(|f| fss.iter().any(|(n, _)| *n == f.as_str()))
        .unwrap_or_else(|| crate::devices::default_fs(class));
    let unit = crate::devices::current_allocation_unit(&view.path)
        .map(crate::devices::unit_label).unwrap_or_else(|| "未知".to_owned());
    text(p, egui::pos2(r.left() + 14.0, r.top() + 50.0), Align2::LEFT_CENTER,
         &format!("文件系统 {fs}  ·  分配单位 {unit}"), 11.0, t.text);
    text(p, egui::pos2(r.left() + 14.0, r.top() + 65.0), Align2::LEFT_CENTER,
         "可指定簇大小、卷标与快速格式化；需二次确认", 9.5, t.text_sub);
    let bw = 128.0;
    let br = Rect::from_min_size(
        egui::pos2(r.right() - 14.0 - bw, r.bottom() - 30.0), egui::vec2(bw, 26.0));
    if dbutton(d, ui, p, br, "格式化…", true, true, "fmt", "wizard") {
        actions.push(Action::OpenFormat { path: view.path.clone() });
    }
    actions
}

/// 常规 tab > 磁盘清理. Non-destructive: launches Windows 磁盘清理 for the
/// drive so the user can reclaim temp / recycle-bin space.
fn draw_disk_cleanup_card(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    dcard_head(d, p, r, "磁盘清理", MonoIcon::Puzzle);
    let desc = "清理系统垃圾 / 回收站，或用 TreeMap 分析各目录实际占用";
    text(p, egui::pos2(r.left() + 14.0, r.top() + 50.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.0, r.width() - 28.0), 10.0, t.text_sub);
    let bw = 110.0;
    let by = r.bottom() - 28.0;
    let bx = r.right() - 14.0 - bw;
    let br = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, 26.0));
    let al = br.translate(egui::vec2(-(bw + 8.0), 0.0));
    if dbutton(d, ui, p, al, "空间分析", false, true, "clean", "analyse") {
        actions.push(Action::OpenSpaceAnalysis { path: view.path.clone() });
    }
    if dbutton(d, ui, p, br, "磁盘清理", true, true, "clean", "go") {
        actions.push(Action::OpenDiskCleanup { path: view.path.clone() });
    }
    actions
}

// ---------------------------------------------------------------------------
// Per-item drafts for the editable tabs. Stored in egui's temp map, keyed by
// path, so switching tabs never loses what the user typed and a different
// item always starts from its own real values.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PropDraft {
    icon_file: String,
    icon_index: i32,
    share_on: bool,
    share_name: String,
    share_remark: String,
    share_all: bool,
    share_max: u32,
    acl_principal: String,
    acl_right: String,
    acl_allow: bool,
    /// Two-step destructive-action confirmation, scoped to this dialog.
    confirm_delete_share: bool,
    acl_confirm: Option<String>,
    /// Selected target filesystem for the 格式化 card (NTFS / FAT32 / exFAT / ReFS).
    format_fs: String,
}

fn draft_id(view: &PropertiesView) -> Id {
    Id::new(("zf-prop-draft", view.path.to_string_lossy().to_string()))
}

fn seed_draft(view: &PropertiesView) -> PropDraft {
    let st = view.stat.as_ref();
    let own_name = st.and_then(|s| s.own_share.clone());
    let own_entry = st.and_then(|s| s.share.shares.iter().find(|s| s.name == own_name.as_deref().unwrap_or("")));
    PropDraft {
        // Before the async stat arrives the icon file is empty; applying the
        // default draft then wrote "IconResource=,3" into desktop.ini. Always
        // seed a real, valid icon resource.
        icon_file: st.map(|s| s.icon.file.clone()).filter(|f| !f.is_empty())
            .unwrap_or_else(|| crate::foldericon::presets()[0].1.clone()),
        icon_index: st.map(|s| s.icon.index).unwrap_or(3),
        share_on: own_name.is_some(),
        share_name: own_name.unwrap_or_else(|| folder_name(&view.path)),
        share_remark: own_entry.map(|s| s.remark.clone()).unwrap_or_default(),
        share_all: own_entry.map(|s| s.perm.contains("完全") || s.perm.contains("ALL")).unwrap_or(false),
        share_max: own_entry.map(|s| s.max_uses).unwrap_or(0),
        acl_principal: String::new(),
        acl_right: "RX".to_string(),
        acl_allow: true,
        confirm_delete_share: false,
        acl_confirm: None,
        format_fs: {
            // Only drive roots need a device classification; classifying a
            // regular file would issue a storage IOCTL on every dialog open.
            if zenfile_core::model::is_drive_root(&view.path) {
                let class = crate::devices::classify(&view.path);
                let opts = crate::devices::format_fs_options(class);
                let current = st.and_then(|s| s.fs_type.clone());
                match current.filter(|f| opts.iter().any(|(n, _)| *n == f.as_str())) {
                    Some(f) => f,
                    None => crate::devices::default_fs(class),
                }
            } else { "NTFS".to_owned() }
        },
    }
}

fn read_draft(d: &Draw, view: &PropertiesView) -> PropDraft {
    d.ctx.data(|m| m.get_temp::<PropDraft>(draft_id(view))
        .unwrap_or_else(|| seed_draft(view)))
}

fn write_draft(d: &Draw, view: &PropertiesView, dr: &PropDraft) {
    d.ctx.data_mut(|m| m.insert_temp(draft_id(view), dr.clone()));
}

/// Single-line labelled input drawn inside a card.
fn dinput(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
          label: &str, value: &mut String) {
    let t = d.theme;
    text(p, egui::pos2(r.left(), r.center().y), Align2::LEFT_CENTER,
         label, 10.5, t.text_sub);
    let fr = Rect::from_min_size(
        egui::pos2(r.left() + 66.0, r.top() + 1.0),
        egui::vec2((r.width() - 66.0).max(40.0), r.height() - 2.0));
    let _ = ui.put(fr, egui::TextEdit::singleline(value));
}

fn draw_prop_status(d: &mut Draw, p: &Painter, body: Rect,
                    status: &Option<(String, bool)>) {
    let Some((msg, err)) = status else { return; };
    let t = d.theme;
    let c = if *err { t.danger } else { t.accent };
    p.circle_filled(egui::pos2(body.left() + PAD + 4.0, body.bottom() - 15.0), 3.0, c);
    text(p, egui::pos2(body.left() + PAD + 14.0, body.bottom() - 15.0),
         Align2::LEFT_CENTER,
         &fit(p, msg, 10.0, body.width() - PAD * 2.0 - 14.0), 10.0, c);
}

fn draw_general_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    // Resolved from the real path at open time. Comparing a translated
    // `kind` string (and defaulting to true before the async stat arrived)
    // made a plain file look like a folder and drew the wrong icon.
    let is_dir = view.is_dir;
    let dash = if st.is_none() { "…" } else { "未知" };

    // --- identity ----------------------------------------------------------
    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 80.0));
    dcard(p, c1, t);
    // Use the EXACT same thumbnail pipeline as the file list. A custom
    // desktop.ini folder icon, a real .exe/.url game icon or an image
    // thumbnail must look identical here and in the list.
    let icon_r = Rect::from_min_size(
        egui::pos2(c1.left() + 16.0, c1.center().y - 22.0), egui::vec2(44.0, 44.0));
    // Drives use a disk icon, never the folder thumbnail the thumbnail
    // pipeline would otherwise fall back to for a drive root.
    // 属性窗口是独立视窗，和文件列表共用一份 ThumbCache 会让 96 px 的请求
    // 与列表 32 px 的请求互相把对方的条目判为过期并丢弃纹理，两个地方都
    // 永远拿不到缩略图，最终一起回退成默认彩色图标。这里用专用缓存，并把
    // 重绘请求发给「本视窗」的 Context，保证异步完成后这个窗口会刷新。
    let shown = if view.is_drive {
        false
    } else {
        d.prop_thumbs.get_path(ui.ctx(), &view.path, is_dir, 96)
            .map(|tex| {
                p.image(tex.id(), icon_r,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE);
            }).is_some()
    };
    if !shown && !view.is_drive {
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }
    if !shown {
        let icon = if view.is_drive {
            crate::devices::classify(&view.path).icon()
        } else {
            ColorIcon::for_entry(&view.path, is_dir, classify(&view.path, false))
        };
        paint_icon(d, p, icon, icon_r);
    }
    let kind = st.map(|s| s.kind.clone()).unwrap_or_else(|| "正在统计".into());
    let chip_w = (width(p, &kind, 10.0) + 20.0).clamp(54.0, 116.0);
    let chip = Rect::from_min_size(
        egui::pos2(c1.right() - 14.0 - chip_w, c1.center().y - 10.0),
        egui::vec2(chip_w, 20.0));
    dtype_chip(p, chip, &kind, t, kind_color(&view.path, is_dir, t));
    let tw = (chip.left() - c1.left() - 80.0).max(50.0);
    text(p, egui::pos2(c1.left() + 72.0, c1.center().y - 10.0), Align2::LEFT_CENTER,
         &fit(p, name, 14.5, tw), 14.5, t.text);
    let path_s = view.path.to_string_lossy().into_owned();
    text(p, egui::pos2(c1.left() + 72.0, c1.center().y + 11.0), Align2::LEFT_CENTER,
         &fit(p, &path_s, 10.0, tw), 10.0, t.text_sub);

    // --- two-column aligned information grid --------------------------------
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, 38.0 + 4.0 * 30.0 + 8.0));
    dcard_head(d, p, c2, "常规信息", MonoIcon::Info);
    let location = view.path.parent()
        .map(|q| q.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path_s.clone());
    let ext = view.path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_uppercase()))
        .unwrap_or_else(|| "无".into());
    let contain = if is_dir {
        st.map(|s| format!("{} 个文件 · {} 个文件夹", s.files, s.dirs))
          .unwrap_or_else(|| dash.into())
    } else { ext };
    // FIXED layout: 类型 is gone, the whole first row belongs to 位置 (a
    // path needs the width), then three rows of left = size/count and
    // right = the three timestamps. No index-based alternation, so the
    // columns never swap when a value is added or removed.
    let left_cells: Vec<(MonoIcon, &str, String)> = vec![
        (MonoIcon::HardDrive, "大小",
            st.map(|s| crate::loader::format_size(s.size)).unwrap_or_else(|| dash.into())),
        (MonoIcon::HardDrive, "占用空间",
            st.map(|s| crate::loader::format_size(s.disk_size)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Apps, if is_dir { "包含" } else { "扩展名" }, contain),
    ];
    let right_cells: Vec<(MonoIcon, &str, String)> = vec![
        (MonoIcon::Clock, "创建时间",
            st.map(|s| fmt_sys_time(s.created)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Clock, "修改时间",
            st.map(|s| fmt_sys_time(s.modified)).unwrap_or_else(|| dash.into())),
        (MonoIcon::Clock, "访问时间",
            st.map(|s| fmt_sys_time(s.accessed)).unwrap_or_else(|| dash.into())),
    ];
    let half = (c2.width() - 16.0) * 0.5;
    let top = c2.top() + 42.0;
    let full = Rect::from_min_size(
        egui::pos2(c2.left() + 8.0, top), egui::vec2(c2.width() - 16.0, 30.0));
    dinfo_cell(d, p, full, MonoIcon::FolderOpen, "位置", &location, t);
    hline(p, c2.left() + 12.0, c2.right() - 12.0, top + 30.0,
          anim::dim(t.divider, 0.85));
    let vx = c2.left() + 8.0 + half;
    p.line_segment([egui::pos2(vx, top + 33.0), egui::pos2(vx, c2.bottom() - 6.0)],
                   Stroke::new(1.0_f32, t.divider));
    for i in 0..3 {
        let y = top + 30.0 + i as f32 * 30.0;
        let lc = Rect::from_min_size(
            egui::pos2(c2.left() + 8.0, y), egui::vec2(half - 4.0, 30.0));
        let rc = Rect::from_min_size(
            egui::pos2(c2.left() + 8.0 + half, y), egui::vec2(half - 4.0, 30.0));
        if i > 0 {
            hline(p, c2.left() + 12.0, c2.right() - 12.0, y,
                  anim::dim(t.divider, 0.85));
        }
        let (li, ll, lv) = &left_cells[i];
        let (ri, rl, rv) = &right_cells[i];
        dinfo_cell(d, p, lc, *li, ll, lv, t);
        dinfo_cell(d, p, rc, *ri, rl, rv, t);
    }
    if st.is_none() {
        d.ctx.request_repaint_after(Duration::from_millis(40));
        let bar = Rect::from_min_size(egui::pos2(c2.left() + 14.0, c2.bottom() - 5.0),
                                     egui::vec2(c2.width() - 28.0, 2.0));
        p.rect_filled(bar, CornerRadius::same(1), t.divider);
        let now = d.ctx.input(|i| i.time) as f32;
        let sw = bar.width() * 0.28;
        let sx = bar.left() + (bar.width() - sw) * (now * 0.45).fract();
        p.rect_filled(Rect::from_min_size(egui::pos2(sx, bar.top()), egui::vec2(sw, 2.0)),
                      CornerRadius::same(1), t.accent);
    }

    // --- attribute switches / 格式化 + 磁盘清理 -------------------------------
    let mut prev_bottom = c2.bottom() + if view.is_drive { 6.0 } else { 10.0 };
    if view.is_drive {
        // 「硬盘信息」卡：介质 / 通道·协议 / 形态 / 连接方式 / 实测顺序读 / 容量。
        // 只读 `diskinfo::cached()`，未命中先画骨架（后台采集完成会 request_repaint）。
        // 属性页内容区不可滚动，这张卡的位置由 `theme::PROP_H` 同步 +26 pt 腾出。
        let cd = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                     egui::vec2(cw, DISK_CARD_H));
        draw_disk_info_card(d, ui, p, cd, view);
        prev_bottom = cd.bottom() + 6.0;
        // Drives replace the file-only 属性 / 文件检验 cards with 格式化
        // (choose a filesystem, then confirm) and 磁盘清理. Both are gated by
        // the device class: optical / floppy / network volumes get a short
        // explanatory card instead of hard-disk-only controls.
        let class = crate::devices::classify(&view.path);
        let cf = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                     egui::vec2(cw, 98.0));
        actions.extend(draw_format_card(d, ui, p, cf, view));
        prev_bottom = cf.bottom() + 6.0;
        if crate::devices::can_cleanup(class) {
            let cc = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                         egui::vec2(cw, 72.0));
            actions.extend(draw_disk_cleanup_card(d, ui, p, cc, view));
            prev_bottom = cc.bottom() + 6.0;
        }
    } else {
    // --- attribute switches: two aligned columns on one COMPACT row ---------
    // The hint now lives IN the header row (right-aligned), so there is no
    // bottom note line. The card shrinks from 140 to 84 pt; that space is
    // what makes room for the process table in 磁盘占用 below.
    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, prev_bottom),
                                 egui::vec2(cw, 84.0));
    dcard_head(d, p, c3, "属性", MonoIcon::Shield);
    let system = st.map(|s| s.system).unwrap_or(false);
    let nc = if system { t.danger } else { t.text_faint };
    let note = if system { "系统文件 · 部分属性由系统管理" }
               else { "更改需点击应用或确定才会写入磁盘" };
    let nw = width(p, note, 9.5);
    let note_end = c3.right() - 14.0;
    text(p, egui::pos2(note_end, c3.top() + 19.0), Align2::RIGHT_CENTER,
         note, 9.5, nc);
    mono_icon(d, p, if system { MonoIcon::Shield } else { MonoIcon::Info },
              Rect::from_min_size(egui::pos2(note_end - nw - 17.0, c3.top() + 13.0),
                                 egui::vec2(12.0, 12.0)), nc);
    let ro = view.draft_readonly;
    let hi = view.draft_hidden;
    let sw_r = Rect::from_min_size(egui::pos2(c3.left() + 8.0, c3.top() + 39.0),
                                   egui::vec2((c3.width() - 20.0) * 0.5, 38.0));
    let sw2 = sw_r.translate(egui::vec2(sw_r.width() + 4.0, 0.0));
    p.line_segment([egui::pos2(sw_r.right() + 2.0, sw_r.top() + 4.0),
                    egui::pos2(sw_r.right() + 2.0, sw_r.bottom() - 4.0)],
                   Stroke::new(1.0_f32, t.divider));
    if dswitch(d, ui, p, sw_r, MonoIcon::Shield, "只读", "防止修改或删除", ro,
               "prop", "sw-ro") {
        actions.push(Action::SetPropertyDraft { readonly: !ro, hidden: hi });
    }
    if dswitch(d, ui, p, sw2, MonoIcon::EyeOff, "隐藏", "列表中默认不显示", hi,
               "prop", "sw-hi") {
        actions.push(Action::SetPropertyDraft { readonly: ro, hidden: !hi });
    }

    // --- MD5 / SHA-1 / SHA-256, computed on demand -------------------------
    // A fixed 132 pt card between 属性 and 磁盘占用. PROP_H grew 760 -> 800
    // when SHA-256 was added, so 磁盘占用 keeps its original room and never
    // falls below the 86 pt needed to render its two columns.
    let c_hash = Rect::from_min_size(
        egui::pos2(body.left() + PAD, prev_bottom),
        egui::vec2(cw, 132.0));
    actions.extend(draw_hash_card(d, ui, p, c_hash, view));
    prev_bottom = c_hash.bottom() + 10.0;
    }

    // --- cluster footprint + file holders (two compact columns) -------------
    let c4 = Rect::from_min_max(
        egui::pos2(body.left() + PAD, prev_bottom),
        egui::pos2(body.right() - PAD, body.bottom() - 12.0));
    // 驱动器根已经有「容量 / 占用空间」，不再画一份会顶到底部按钮的「磁盘占用」。
    if !view.is_drive && c4.height() > 86.0 {
        dcard_head(d, p, c4, "磁盘占用", MonoIcon::HardDrive);
        let rf = Rect::from_min_size(
            egui::pos2(c4.right() - 82.0, c4.top() + 7.0), egui::vec2(74.0, 24.0));
        let cp = rf.translate(egui::vec2(-(74.0 + 6.0), 0.0));
        if dmini(d, ui, p, cp, "压缩", MonoIcon::Puzzle, "disk", "compact") {
            actions.push(Action::OpenCompactPanel);
        }
        if dmini(d, ui, p, rf, "刷新", MonoIcon::Refresh, "disk", "refresh") {
            actions.push(Action::RefreshFileHolders);
        }
        let inner_top = c4.top() + 40.0;
        let inner_bottom = c4.bottom() - 8.0;
        let mid = c4.center().x;
        p.line_segment([egui::pos2(mid, inner_top), egui::pos2(mid, inner_bottom)],
                       Stroke::new(1.0_f32, t.divider));
        let left = Rect::from_min_max(
            egui::pos2(c4.left() + 14.0, inner_top), egui::pos2(mid - 12.0, inner_bottom));
        let right = Rect::from_min_max(
            egui::pos2(mid + 12.0, inner_top), egui::pos2(c4.right() - 14.0, inner_bottom));

        // Left column: the original cluster-size information, condensed.
        let size = st.map(|s| s.size).unwrap_or(0);
        let disk = st.map(|s| s.disk_size).unwrap_or(0);
        let slack = disk.saturating_sub(size);
        let frac = if disk > 0 { size as f32 / disk as f32 } else { 0.0 };
        text(p, egui::pos2(left.left(), inner_top + 6.0), Align2::LEFT_CENTER,
             "簇空间", 10.0, t.text_sub);
        dbar(p, Rect::from_min_size(egui::pos2(left.left(), inner_top + 18.0),
                                    egui::vec2(left.width(), 5.0)), frac, t);
        text(p, egui::pos2(left.left(), inner_top + 35.0), Align2::LEFT_CENTER,
             &fit(p, &format!("实际数据 {}", crate::loader::format_size(size)),
                  9.5, left.width()), 9.5, t.text);
        text(p, egui::pos2(left.left(), inner_top + 52.0), Align2::LEFT_CENTER,
             &fit(p, &format!("簇占用 {} · 开销 {}",
                              crate::loader::format_size(disk),
                              crate::loader::format_size(slack)), 9.5, left.width()),
             9.5, t.text_sub);
        // Inline feedback for 终止 / 解除占用. The general tab otherwise has
        // no status strip, so a successful termination looked like a no-op.
        if let Some((msg, err)) = &view.status {
            text(p, egui::pos2(left.left(), inner_top + 68.0), Align2::LEFT_CENTER,
                 &fit(p, msg, 9.0, left.width()), 9.0,
                 if *err { t.danger } else { t.accent });
        }

        // Right column: Restart Manager holders with name, PID and 终止.
        let hs = view.holders.as_ref();
        let n = hs.map(|v| v.len()).unwrap_or(0);
        text(p, egui::pos2(right.left(), inner_top + 6.0), Align2::LEFT_CENTER,
             "文件占用", 10.0, t.text_sub);
        if n > 0 {
            text(p, egui::pos2(right.right(), inner_top + 6.0), Align2::RIGHT_CENTER,
                 &format!("{n} 个进程"), 9.5, t.accent);
        }
        match hs {
            None => {
                text(p, egui::pos2(right.left(), inner_top + 34.0), Align2::LEFT_CENTER,
                     "正在检测占用进程…", 9.5, t.text_faint);
                d.ctx.request_repaint_after(Duration::from_millis(60));
            }
            Some(v) if v.is_empty() => {
                // A tiny hand-drawn accent disc with a tick: the mono icon
                // set has no check glyph, and adding one would require a new
                // shipped SVG asset.
                let cc = egui::pos2(right.left() + 7.0, inner_top + 31.0);
                p.circle_filled(cc, 7.0, anim::dim(t.accent, 0.22));
                p.line_segment([egui::pos2(cc.x - 3.2, cc.y + 0.2),
                                egui::pos2(cc.x - 0.8, cc.y + 2.6)],
                               Stroke::new(1.6_f32, t.accent));
                p.line_segment([egui::pos2(cc.x - 0.8, cc.y + 2.6),
                                egui::pos2(cc.x + 3.4, cc.y - 2.6)],
                               Stroke::new(1.6_f32, t.accent));
                text(p, egui::pos2(right.left() + 20.0, inner_top + 31.0),
                     Align2::LEFT_CENTER, "未被占用", 10.0, t.accent);
                text(p, egui::pos2(right.left(), inner_top + 52.0), Align2::LEFT_CENTER,
                     "可正常重命名、移动或删除", 9.0, t.text_faint);
            }
            Some(v) => {
                for (i, h) in v.iter().take(3).enumerate() {
                    let row = Rect::from_min_size(
                        egui::pos2(right.left(), inner_top + 18.0 + i as f32 * 18.0),
                        egui::vec2(right.width(), 16.0));
                    let btn_w = 44.0;
                    let pid_w = 52.0;
                    let name_w = (row.width() - btn_w - pid_w - 8.0).max(30.0);
                    text(p, egui::pos2(row.left(), row.center().y), Align2::LEFT_CENTER,
                         &fit(p, &h.name, 9.5, name_w), 9.5,
                         if h.safe_to_end { t.text } else { t.danger });
                    text(p, egui::pos2(row.right() - btn_w - 6.0, row.center().y),
                         Align2::RIGHT_CENTER, &format!("PID {}", h.pid), 9.0, t.text_faint);
                    let br = Rect::from_min_size(
                        egui::pos2(row.right() - btn_w, row.top() - 1.0),
                        egui::vec2(btn_w, 18.0));
                    if dholder_button(d, ui, p, br, h.safe_to_end, "disk",
                                      &format!("end-{i}")) {
                        actions.push(Action::TerminateHolder { pid: h.pid });
                    }
                }
                if v.len() > 3 {
                    text(p, egui::pos2(right.left(), inner_top + 72.0), Align2::LEFT_CENTER,
                         &format!("另有 {} 个进程", v.len() - 3), 9.0, t.text_faint);
                }
            }
        }
    }
    actions
}

fn draw_share_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    let is_shared = st.and_then(|s| s.own_share.as_ref()).is_some();
    let mut dr = read_draft(d, view);

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 244.0));
    dcard_head(d, p, c1, "共享此文件夹", MonoIcon::Share);
    let refresh = Rect::from_min_size(egui::pos2(c1.right() - 90.0, c1.top() + 7.0),
                                     egui::vec2(76.0, 24.0));
    if dmini(d, ui, p, refresh, "刷新", MonoIcon::Refresh, "share", "refresh") {
        actions.push(Action::RefreshProperties);
    }
    let sw = Rect::from_min_size(egui::pos2(c1.left() + 8.0, c1.top() + 40.0),
                                 egui::vec2(c1.width() - 16.0, 34.0));
    if dswitch(d, ui, p, sw, MonoIcon::Share, "在网络上共享此文件夹",
               "其他计算机可通过网络路径访问", dr.share_on, "share", "sw-on") {
        dr.share_on = !dr.share_on;
    }
    let row = |top: f32| Rect::from_min_size(egui::pos2(c1.left() + 16.0, c1.top() + top),
                                            egui::vec2(c1.width() - 32.0, 27.0));
    if is_shared {
        let rr = row(78.0);
        p.rect_filled(rr, CornerRadius::same(5), t.control_bg);
        text(p, egui::pos2(rr.left() + 10.0, rr.center().y), Align2::LEFT_CENTER,
             &fit(p, &dr.share_name, 10.5, rr.width() - 20.0), 10.5, t.text);
        text(p, egui::pos2(rr.right() - 10.0, rr.center().y), Align2::RIGHT_CENTER,
             "共享名创建后不可修改", 9.0, t.text_faint);
    } else {
        dinput(d, ui, p, row(78.0), "共享名", &mut dr.share_name);
    }
    dinput(d, ui, p, row(110.0), "备注", &mut dr.share_remark);
    text(p, egui::pos2(row(142.0).left(), row(142.0).center().y),
         Align2::LEFT_CENTER, "共享权限", 10.5, t.text_sub);
    for (i, (label, all)) in [("读取", false), ("完全控制", true)].iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(c1.left() + 82.0 + i as f32 * 96.0, c1.top() + 143.0),
            egui::vec2(88.0, 25.0));
        let on = dr.share_all == *all;
        let resp = ui.interact(r, did("share", &format!("perm{i}")), Sense::click());
        p.rect_filled(r, CornerRadius::same(6),
                      if on { anim::dim(t.accent, 0.22) } else { t.control_bg });
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, r.center(), Align2::CENTER_CENTER, label, 10.5,
             if on { t.accent } else { t.text_sub });
        if dclick(d.ctx, &resp) { dr.share_all = *all; }
    }
    let maxr = row(174.0);
    text(p, egui::pos2(maxr.left(), maxr.center().y), Align2::LEFT_CENTER,
         "最大连接数", 10.5, t.text_sub);
    for (i, (label, delta)) in [("-", -1i32), ("+", 1i32)].iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(c1.left() + 82.0 + i as f32 * 34.0, c1.top() + 175.0),
            egui::vec2(30.0, 25.0));
        let resp = ui.interact(r, did("share", &format!("max{i}")), Sense::click());
        p.rect_filled(r, CornerRadius::same(5), t.control_bg);
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, r.center(), Align2::CENTER_CENTER, label, 12.0, t.text);
        if dclick(d.ctx, &resp) {
            dr.share_max = (dr.share_max as i32 + delta).clamp(0, 100) as u32;
        }
    }
    text(p, egui::pos2(c1.left() + 154.0, maxr.center().y), Align2::LEFT_CENTER,
         &format!("{}（0 表示不限制）", dr.share_max), 10.0, t.text_sub);
    let bw = 108.0;
    let apply_r = Rect::from_min_size(egui::pos2(c1.right() - 16.0 - bw * 2.0 - 8.0,
                                                c1.bottom() - 34.0),
                                     egui::vec2(bw, 28.0));
    let del_r = apply_r.translate(egui::vec2(bw + 8.0, 0.0));
    if dbutton(d, ui, p, apply_r, if is_shared { "保存更改" } else { "创建共享" }, true, dr.share_on, "share", "apply") {
        actions.push(Action::CreateShare {
            path: view.path.clone(), name: dr.share_name.clone(),
            remark: dr.share_remark.clone(), all_access: dr.share_all,
            max_uses: dr.share_max,
        });
    }
    if dbutton(d, ui, p, del_r, if dr.confirm_delete_share { "确认删除" } else { "删除共享" }, false, is_shared, "share", "delete") {
        if dr.confirm_delete_share {
            actions.push(Action::DeleteShare { path: view.path.clone(), name: dr.share_name.clone() });
            dr.confirm_delete_share = false;
        } else {
            dr.confirm_delete_share = true;
        }
    }

    let share_count = st.map(|s| s.share.shares.len()).unwrap_or(0);
    let c2h = (54.0 + share_count as f32 * 36.0).clamp(96.0, 420.0);
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, c2h));
    dcard_head(d, p, c2, "本机共享", MonoIcon::Apps);
    if let Some(si) = st.map(|s| &s.share) {
        let list: Vec<&sysinfo::ShareEntry> = si.shares.iter().collect();
        if let Some(err) = &si.error {
            text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
                 &fit(p, err, 10.0, c2.width() - 32.0), 10.0, t.danger);
        }
        for (i, sh) in list.iter().enumerate() {
            let rr = Rect::from_min_size(
                egui::pos2(c2.left() + 8.0, c2.top() + 42.0 + i as f32 * 36.0),
                egui::vec2(c2.width() - 16.0, 36.0));
            if i > 0 {
                hline(p, rr.left() + 6.0, rr.right() - 6.0, rr.top(),
                      anim::dim(t.divider, 0.85));
            }
            text(p, egui::pos2(rr.left() + 10.0, rr.center().y - 7.0), Align2::LEFT_CENTER,
                 &fit(p, &sh.name, 11.0, rr.width() * 0.45), 11.0, t.text);
            text(p, egui::pos2(rr.left() + 10.0, rr.center().y + 8.0), Align2::LEFT_CENTER,
                 &fit(p, &sh.path, 9.5, rr.width() * 0.6), 9.5, t.text_faint);
            let tag = if sh.special { "管理共享" } else { sh.perm.as_str() };
            let tw = (width(p, tag, 9.5) + 16.0).min(rr.width() * 0.35);
            dchip(p, Rect::from_min_size(
                     egui::pos2(rr.right() - 8.0 - tw, rr.center().y - 9.0),
                     egui::vec2(tw, 18.0)), tag, t, false);
        }
        if list.is_empty() && si.error.is_none() {
            text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
                 "本机当前没有共享", 10.5, t.text_faint);
        }
    } else {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 56.0), Align2::LEFT_CENTER,
             "正在读取共享信息…", 10.5, t.text_sub);
    }

    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, c2.bottom() + 10.0),
                                 egui::vec2(cw, 78.0));
    if c3.height() > 30.0 {
        dcard(p, c3, t);
        let own = st.and_then(|s| s.own_share.as_ref());
        let net = own.map(|n| {
            let host = st.map(|s| s.share.host.clone()).unwrap_or_default();
            format!("\\\\{host}\\{n}")
        }).unwrap_or_else(|| "无".to_string());
        text(p, egui::pos2(c3.left() + 14.0, c3.center().y - 8.0), Align2::LEFT_CENTER,
             &fit(p, &format!("网络路径  {}", net), 10.0, c3.width() - 130.0),
             10.0, t.text_sub);
        text(p, egui::pos2(c3.left() + 14.0, c3.center().y + 9.0), Align2::LEFT_CENTER,
             &fit(p, "启用密码保护共享后，访问者需使用本机账户", 9.5, c3.width() - 28.0),
             9.5, t.text_faint);
        if own.is_some() {
            let cr = Rect::from_min_size(egui::pos2(c3.right() - 96.0, c3.center().y - 12.0),
                                        egui::vec2(82.0, 24.0));
            let ck = "share-netpath";
            let label = if just_copied(d, ck) { "已复制" } else { "复制路径" };
            if dmini(d, ui, p, cr, label, MonoIcon::Copy, "share", ck) {
                d.ctx.copy_text(net.clone());
                mark_copied(d, ck);
            }
        }
    }
    let _ = name;
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

/// ONE palette for the four editable rights, shared by the ACL table chips and
/// the permission cards below them. A row and the block that selects it must
/// read as the same thing.
const PERM_PALETTE: [(&str, &str, (u8, u8, u8)); 4] = [
    ("读取和执行", "RX", (92, 156, 255)),
    ("写入",       "W",  (242, 164, 72)),
    ("修改",       "M",  (108, 204, 130)),
    ("完全控制",   "F",  (146, 142, 248)),
];

/// Resolve either an `icacls` Chinese summary or a card code to its colour.
fn perm_color(rights_or_code: &str) -> Color32 {
    let s = rights_or_code.trim();
    for (label, code, rgb) in PERM_PALETTE.iter() {
        if s == *label || s.eq_ignore_ascii_case(code) {
            return Color32::from_rgb(rgb.0, rgb.1, rgb.2);
        }
    }
    match s {
        "读取" | "常规读取/执行" | "删除" => Color32::from_rgb(92, 156, 255),
        _ => Color32::from_rgb(150, 150, 158), // 特殊权限 / 无访问权限
    }
}

/// `icacls` writes Chinese summaries while the editor works with codes; map
/// back so the selected trustee highlights the matching permission block.
fn perm_code(rights: &str) -> &'static str {
    let s = rights.trim();
    for (label, code, _) in PERM_PALETTE.iter() {
        if s == *label { return code; }
    }
    match s {
        "读取" | "常规读取/执行" => "RX",
        _ => "",
    }
}

fn draw_security_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let st = view.stat.as_ref();
    let mut dr = read_draft(d, view);
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "当前用户".into());
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let who = if domain.is_empty() { user } else { format!("{domain}\\{user}") };
    let kind = st.map(|s| s.kind.clone()).unwrap_or_else(|| "正在统计".into());

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 100.0));
    dcard_head(d, p, c1, "对象信息", MonoIcon::Apps);
    let half = (c1.width() - 16.0) * 0.5;
    let rows: [(MonoIcon, &str, String); 4] = [
        (MonoIcon::Info, "名称", name.to_string()),
        (MonoIcon::FolderOpen, "类型", kind),
        (MonoIcon::Apps, "进程账户", who.clone()),
        (MonoIcon::Shield, "权限来源", "对象安全描述符".into()),
    ];
    for (i, (ic, label, value)) in rows.iter().enumerate() {
        let cell = Rect::from_min_size(
            egui::pos2(c1.left() + 8.0 + (i % 2) as f32 * half,
                       c1.top() + 42.0 + (i / 2) as f32 * 26.0),
            egui::vec2(half - 4.0, 26.0));
        if i / 2 > 0 {
            hline(p, cell.left() + 4.0, cell.right() - 4.0, cell.top(),
                  anim::dim(t.divider, 0.7));
        }
        dinfo_cell(d, p, cell, *ic, label, value, t);
    }

    let acl_count = st.map(|s| s.acl.entries.len()).unwrap_or(0);
    let c2 = Rect::from_min_size(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                 egui::vec2(cw, (60.0 + acl_count as f32 * 28.0).max(112.0)));
    dcard_head(d, p, c2, "组或用户权限", MonoIcon::Shield);
    let refresh = Rect::from_min_size(egui::pos2(c2.right() - 88.0, c2.top() + 7.0),
                                     egui::vec2(74.0, 24.0));
    if let Some(ai) = st.map(|s| &s.acl) {
        text(p, egui::pos2(refresh.left() - 12.0, c2.top() + 19.0), Align2::RIGHT_CENTER,
             &format!("{} 个主体", ai.entries.len()), 10.0, t.text_sub);
    }
    if dmini(d, ui, p, refresh, "刷新", MonoIcon::Refresh, "sec", "refresh") {
        actions.push(Action::RefreshProperties);
    }
    let Some(ai) = st.map(|s| &s.acl) else {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 60.0), Align2::LEFT_CENTER,
             "正在读取权限信息…", 10.5, t.text_sub);
        write_draft(d, view, &dr);
        draw_prop_status(d, p, body, &view.status);
        return actions;
    };
    if let Some(err) = &ai.error {
        text(p, egui::pos2(c2.left() + 16.0, c2.top() + 52.0), Align2::LEFT_CENTER,
             &fit(p, err, 9.5, c2.width() - 32.0), 9.5, t.danger);
    }
    let list_r = Rect::from_min_max(egui::pos2(c2.left() + 8.0, c2.top() + 42.0),
                                    egui::pos2(c2.right() - 8.0, c2.bottom() - 6.0));
    let mut picked: Option<String> = None;
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list_r), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("zf-dlg-acl-scroll")
            .max_height(list_r.height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (ri, e) in ai.entries.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(
                        egui::vec2(list_r.width(), 28.0), Sense::click());
                    let q = ui.painter();
                    let resp = ui.interact(r, Id::new(("zf-dlg-ace", &e.name)), Sense::click());
                    let sel = dr.acl_principal == e.name;
                    let ah = anim::fade(d.ctx, ("sec-ace-h", &e.name),
                                        resp.hovered() && !sel, anim::HOVER);
                    let press = anim::pressed_scale(d.ctx, ("sec-ace-prs", &e.name),
                                                    resp.is_pointer_button_down_on());
                    let rr = anim::scale(r, press);
                    if sel {
                        q.rect_filled(rr, CornerRadius::same(5),
                                      anim::dim(t.accent, 0.16));
                    } else if ah > 0.001 {
                        q.rect_filled(rr, CornerRadius::same(5),
                                      anim::dim(t.popup_hover, 0.6 * ah));
                    }
                    if ri > 0 {
                        hline(q, r.left() + 4.0, r.right() - 4.0, r.top(),
                              anim::dim(t.divider, 0.55));
                    }
                    mono_icon(d, q, if sel { MonoIcon::Shield } else { MonoIcon::Apps },
                              Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 7.0),
                                                 egui::vec2(14.0, 14.0)),
                              if sel { t.accent } else { t.text_faint });
                    text(q, egui::pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER,
                         &fit(q, &e.name, 10.0, r.width() * 0.58), 10.0, t.text);
                    let tag = if e.allow { e.rights.clone() } else { format!("拒绝 {}", e.rights) };
                    let tagw = (width(q, &tag, 9.0) + 14.0).min(r.width() * 0.35);
                    let tr = Rect::from_min_size(
                        egui::pos2(r.right() - 8.0 - tagw, r.center().y - 8.0),
                        egui::vec2(tagw, 16.0));
                    if e.allow {
                        // Same colour as the permission card for this right,
                        // so the table and the editor are visually linked.
                        let col = perm_color(&e.rights);
                        q.rect_filled(tr, CornerRadius::same(8), anim::dim(col, 0.18));
                        q.rect_stroke(tr, CornerRadius::same(8),
                                      Stroke::new(1.0_f32, anim::dim(col, 0.70)),
                                      egui::StrokeKind::Inside);
                        text(q, tr.center(), Align2::CENTER_CENTER, &tag, 9.0, col);
                    } else {
                        q.rect_filled(tr, CornerRadius::same(8), anim::dim(t.danger, 0.16));
                        text(q, tr.center(), Align2::CENTER_CENTER, &tag, 9.0, t.danger);
                    }
                    if dclick(d.ctx, &resp) { picked = Some(e.name.clone()); }
                }
            });
    });
    if let Some(n) = picked {
        dr.acl_principal = n.clone();
        // Selecting a trustee must also bring its ACTUAL rights into the
        // editor, otherwise the four blocks never reflect that user.
        if let Some(e) = ai.entries.iter().find(|q| q.name == n) {
            dr.acl_right = perm_code(&e.rights).to_string();
            dr.acl_allow = e.allow;
        }
    }
    // First open (or no prior pick) auto-selects the first principal so the
    // edit cards always act on someone; a later change is kept in the draft.
    if dr.acl_principal.is_empty() {
        dr.acl_principal = ai.entries.first().map(|e| e.name.clone())
            .unwrap_or_else(|| who.clone());
        if let Some(e) = ai.entries.first() {
            dr.acl_right = perm_code(&e.rights).to_string();
            dr.acl_allow = e.allow;
        }
    }

    let c3 = Rect::from_min_size(egui::pos2(body.left() + PAD, c2.bottom() + 10.0),
                                 egui::vec2(cw, 236.0));
    dcard_head(d, p, c3, "编辑权限", MonoIcon::Shield);
    // Which trustee the cards act on: picked in the list above, or typed here
    // for a new one. A live lookup of that trustee's actual rights drives the
    // "已应用" highlight so the cards reflect disk state, not just the draft.
    dinput(d, ui, p, Rect::from_min_size(
        egui::pos2(c3.left() + 16.0, c3.top() + 42.0),
        egui::vec2(c3.width() - 32.0, 26.0)), "用户或组", &mut dr.acl_principal);
    // `icacls` stores Chinese summaries, the cards use codes. Compare in code
    // space, otherwise the selected trustee never highlights anything.
    let active_right = ai.entries.iter()
        .find(|e| e.name == dr.acl_principal)
        .filter(|e| e.allow)
        .map(|e| perm_code(&e.rights).to_string())
        .unwrap_or_default();

    // Four large permission cards (2x2). Clicking a card applies that right
    // immediately; each card is tinted by its permission family.
    let grid_top = c3.top() + 78.0;
    let grid_w = c3.width() - 32.0;
    let card_w = (grid_w - 8.0) * 0.5;
    let card_h = 50.0;
    for (i, (label, code, rgb)) in PERM_PALETTE.iter().enumerate() {
        let col = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
        let r = Rect::from_min_size(
            egui::pos2(c3.left() + 16.0 + (i % 2) as f32 * (card_w + 8.0),
                       grid_top + (i / 2) as f32 * (card_h + 8.0)),
            egui::vec2(card_w, card_h));
        let on = active_right == *code;
        let resp = ui.interact(r, did("sec", &format!("pcard{code}")), Sense::click());
        let act = anim::fade(d.ctx, ("sec-pcard-on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("sec-pcard-hov", i), resp.hovered() && act < 0.5, anim::HOVER);
        let press = anim::pressed_scale(d.ctx, ("sec-pcard-prs", i), resp.is_pointer_button_down_on());
        let rr = anim::scale(r, press);
        // Animated selection: the accent fill / stroke / label ease in and out
        // instead of snapping on click.
        p.rect_filled(rr, CornerRadius::same(8), anim::mix(t.control_bg, col, 0.22 * act));
        p.rect_stroke(rr, CornerRadius::same(8),
                      Stroke::new(1.0_f32 + 0.5_f32 * act,
                                  anim::mix(t.control_border, col, act)),
                      egui::StrokeKind::Inside);
        if hov > 0.001 {
            p.rect_filled(rr, CornerRadius::same(8), anim::dim(col, 0.10));
        }
        let cy = rr.center().y;
        p.circle_filled(egui::pos2(rr.left() + 16.0, cy), 5.0, anim::mix(t.text_faint, col, act));
        text(p, egui::pos2(rr.left() + 30.0, cy - 8.0), Align2::LEFT_CENTER,
             label, 12.0, anim::mix(t.text, col, act));
        text(p, egui::pos2(rr.left() + 30.0, cy + 9.0), Align2::LEFT_CENTER,
             if on { "已应用" } else { "点击应用" }, 9.0, t.text_faint);
        if dclick(d.ctx, &resp) {
            dr.acl_right = (*code).to_string();
            dr.acl_allow = true;
            if dr.acl_confirm.as_deref() == Some(dr.acl_principal.as_str()) {
                actions.push(Action::SetAccessRight {
                    path: view.path.clone(), principal: dr.acl_principal.clone(),
                    right: dr.acl_right.clone(), allow: true,
                });
                dr.acl_confirm = None;
            } else {
                dr.acl_confirm = Some(dr.acl_principal.clone());
            }
        }
    }
    // Clicking a permission block above already applies it directly as
    // "allow" (the card's dclick pushes SetAccessRight{allow:true} and sets
    // dr.acl_allow = true), so the separate 允许 / 拒绝 toggle row is
    // intentionally removed — there is no longer a deny path in the editor.
    // 移除此用户: full-width danger card.
    let rem_top = grid_top + 2.0 * (card_h + 8.0) + 8.0;
    let rem_r = Rect::from_min_size(
        egui::pos2(c3.left() + 16.0, rem_top), egui::vec2(c3.width() - 32.0, 30.0));
    let resp = ui.interact(rem_r, did("sec", "rem"), Sense::click());
    let hov = anim::fade(d.ctx, ("sec-rem-hov", 0), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("sec-rem-prs", 0), resp.is_pointer_button_down_on());
    let rr = anim::scale(rem_r, press);
    p.rect_filled(rr, CornerRadius::same(8), anim::mix(anim::dim(t.danger, 0.12), t.control_hover, hov));
    p.rect_stroke(rr, CornerRadius::same(8), Stroke::new(1.0_f32, anim::dim(t.danger, 0.55)), egui::StrokeKind::Inside);
    let confirming = dr.acl_confirm.as_deref() == Some(dr.acl_principal.as_str());
    text(p, rr.center(), Align2::CENTER_CENTER,
         if confirming { "再次点击确认移除" } else { "移除此用户" }, 12.0, t.danger);
    if dclick(d.ctx, &resp) {
        if confirming {
            actions.push(Action::RemoveAccessPrincipal {
                path: view.path.clone(), principal: dr.acl_principal.clone(),
            });
            dr.acl_confirm = None;
        } else {
            dr.acl_confirm = Some(dr.acl_principal.clone());
        }
    }
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

fn draw_personalize_tab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView, name: &str,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let cw = body.width() - PAD * 2.0;
    let bottom = body.bottom() - 30.0;
    // Resolved from the real path at open time. Deriving this from a
    // translated `kind` string (and defaulting to true before async stat
    // arrived) made a plain file look like a customizable folder.
    let is_dir = view.is_dir;
    let mut dr = read_draft(d, view);

    let c1 = Rect::from_min_size(egui::pos2(body.left() + PAD, body.top() + 14.0),
                                 egui::vec2(cw, 286.0));
    dcard_head(d, p, c1, "文件夹图标", MonoIcon::Color);
    // Large preview: the SAME thumbnail the file list uses, so a custom
    // desktop.ini icon shows up here too (and refreshes after 应用/还原).
    let preview = Rect::from_min_size(
        egui::pos2(c1.left() + 18.0, c1.top() + 48.0), egui::vec2(48.0, 48.0));
    let shown = d.thumbs.get_path(d.ctx, &view.path, view.is_dir, 96)
        .map(|tex| {
            p.image(tex.id(), preview,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
        }).is_some();
    if !shown {
        let icon = ColorIcon::for_entry(
            &view.path, view.is_dir,
            zenfile_core::model::classify(&view.path, false));
        paint_icon(d, p, icon, preview);
    }
    let cur = view.stat.as_ref().map(|s| &s.icon);
    text(p, egui::pos2(c1.left() + 80.0, c1.top() + 60.0), Align2::LEFT_CENTER,
         &fit(p, name, 13.0, c1.width() - 100.0), 13.0, t.text);
    let cur_line = cur.map(|i| format!("{} , {}", i.file, i.index))
        .unwrap_or_else(|| "正在读取…".to_string());
    text(p, egui::pos2(c1.left() + 80.0, c1.top() + 80.0), Align2::LEFT_CENTER,
         &fit(p, &format!("当前配置  {}", cur_line), 10.0, c1.width() - 100.0),
         10.0, if cur.map(|i| i.custom).unwrap_or(false) { t.accent } else { t.text_sub });

    if is_dir {
        let presets = crate::foldericon::presets();
        let cols = 3usize;
        let gap = 6.0;
        let pw = (c1.width() - 32.0 - gap * 2.0) / cols as f32;
        for (i, (label, file, index)) in presets.iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(c1.left() + 16.0 + (i % cols) as f32 * (pw + gap),
                           c1.top() + 106.0 + (i / cols) as f32 * 34.0),
                egui::vec2(pw, 30.0));
            let on = dr.icon_file == *file && dr.icon_index == *index;
            let resp = ui.interact(r, did("pers", &format!("preset{i}")), Sense::click());
            let hv = anim::fade(d.ctx, ("pers-hov", i), resp.hovered(), anim::HOVER);
            p.rect_filled(r, CornerRadius::same(6),
                          anim::mix(if on { anim::dim(t.accent, 0.22) } else { t.control_bg },
                                    t.control_hover, hv * 0.5));
            p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            text(p, r.center(), Align2::CENTER_CENTER,
                 &fit(p, label, 10.0, r.width() - 10.0), 10.0,
                 if on { t.accent } else { t.text });
            if dclick(d.ctx, &resp) {
                dr.icon_file = file.clone();
                dr.icon_index = *index;
            }
        }
        dinput(d, ui, p, Rect::from_min_size(
            egui::pos2(c1.left() + 16.0, c1.top() + 214.0),
            egui::vec2(c1.width() - 32.0, 26.0)), "图标文件", &mut dr.icon_file);
        let idx_r = Rect::from_min_size(egui::pos2(c1.left() + 16.0, c1.top() + 246.0),
                                        egui::vec2(c1.width() - 32.0, 26.0));
        text(p, egui::pos2(idx_r.left(), idx_r.center().y), Align2::LEFT_CENTER,
             "图标序号", 10.5, t.text_sub);
        for (k, (lab, delta)) in [("-", -1i32), ("+", 1i32)].iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(c1.left() + 66.0 + k as f32 * 34.0, idx_r.top() + 1.0),
                egui::vec2(30.0, 24.0));
            let resp = ui.interact(r, did("pers", &format!("idx{k}")), Sense::click());
            p.rect_filled(r, CornerRadius::same(5), t.control_bg);
            p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            text(p, r.center(), Align2::CENTER_CENTER, lab, 12.0, t.text);
            if dclick(d.ctx, &resp) {
                dr.icon_index = (dr.icon_index + delta).clamp(0, 999);
            }
        }
        text(p, egui::pos2(c1.left() + 140.0, idx_r.center().y), Align2::LEFT_CENTER,
             &dr.icon_index.to_string(), 11.0, t.text);
    } else {
        // A regular FILE has no desktop.ini of its own. Showing the
        // folder editor here was the "文件被判定成文件夹" bug.
        p.rect_filled(
            Rect::from_min_size(
                egui::pos2(c1.left() + 16.0, c1.top() + 108.0),
                egui::vec2(c1.width() - 32.0, 158.0)),
            CornerRadius::same(6), t.control_bg);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 150.0), Align2::LEFT_CENTER,
             "此项目是文件，不是文件夹", 12.0, t.text);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 174.0), Align2::LEFT_CENTER,
             "Windows 只允许文件夹通过 desktop.ini 自定义图标。", 10.5, t.text_sub);
        text(p, egui::pos2(c1.left() + 28.0, c1.top() + 196.0), Align2::LEFT_CENTER,
             "请在列表中选择一个文件夹后再打开属性。", 10.5, t.text_sub);
    }

    let c2 = Rect::from_min_max(egui::pos2(body.left() + PAD, c1.bottom() + 10.0),
                                egui::pos2(body.right() - PAD, bottom));
    dcard_head(d, p, c2, "应用个性化", MonoIcon::Color);
    let note = if is_dir {
        "选择预设或填写图标资源后，点击窗口底部的 应用 / 确定 才会写入 desktop.ini。"
    } else {
        "仅文件夹支持自定义图标；文件类型图标由系统关联决定。"
    };
    text(p, egui::pos2(c2.left() + 16.0, c2.top() + 52.0), Align2::LEFT_CENTER,
         &fit(p, note, 10.0, c2.width() - 32.0), 10.0, t.text_sub);
    // "应用图标" is gone: applying the icon is the job of the shared footer
    // 应用 / 确定 buttons, so there is exactly one write path and picking a
    // preset can NEVER touch the folder before the user confirms.
    let bw = 128.0;
    let gap = 8.0;
    let by = c2.bottom() - 38.0;
    let cache_r = Rect::from_min_size(
        egui::pos2(c2.right() - 16.0 - bw, by), egui::vec2(bw, 28.0));
    let reset_r = cache_r.translate(egui::vec2(-(bw + gap), 0.0));
    if dbutton(d, ui, p, reset_r, "还原默认", false, is_dir, "pers", "reset") {
        actions.push(Action::ResetFolderIcon { path: view.path.clone() });
    }
    // Always available: clears thumbnail / glyph / preview caches and forces
    // the Shell icon to be re-read on the next frame.
    if dbutton(d, ui, p, cache_r, "更新缓存", false, true, "pers", "cache") {
        actions.push(Action::RefreshIconCache { path: view.path.clone() });
    }
    write_draft(d, view, &dr);
    draw_prop_status(d, p, body, &view.status);
    actions
}

// ---------------------------------------------------------------------------
// Compression sub-panel. Rendered INSIDE the Properties window (no second OS
// viewport), so it inherits the parent's title strip, tabs and footer.
// ---------------------------------------------------------------------------

fn compact_skip_id(view: &PropertiesView) -> Id {
    Id::new(("zf-compact-skip", view.path.to_string_lossy().into_owned()))
}

fn read_compact_skip(d: &Draw, view: &PropertiesView) -> String {
    d.ctx.data(|m| m.get_temp::<String>(compact_skip_id(view))
        .unwrap_or_else(|| view.compact.skip.clone()))
}

fn write_compact_skip(d: &Draw, view: &PropertiesView, s: &str) {
    d.ctx.data_mut(|m| m.insert_temp(compact_skip_id(view), s.to_owned()));
}

/// One square toggle block: the WHOLE block is the button and highlights
/// when active. No checkbox glyph, and the three blocks share a single row.
fn dcmp_block(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, desc: &str, on: bool,
    ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let act = anim::fade(d.ctx, (ns, "blk-on", key), on, anim::NORMAL);
    let hov = anim::fade(d.ctx, (ns, "blk-hov", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "blk-prs", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = anim::mix(anim::mix(t.control_bg, t.accent, 0.20 * act),
                       t.control_hover, hov * 0.7);
    p.rect_filled(rr, CornerRadius::same(7), bg);
    p.rect_stroke(rr, CornerRadius::same(7),
                  Stroke::new(1.0_f32 + 0.5 * act,
                              anim::mix(t.control_border, anim::dim(t.accent, 0.75), act)),
                  egui::StrokeKind::Inside);
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(
            egui::pos2(rr.left() + 10.0, rr.bottom() - 4.0),
            egui::vec2(rr.width() - 20.0, 2.0)),
            CornerRadius::same(1), anim::dim(t.accent, act));
    }
    let iw = 15.0;
    let gap = 6.0;
    let lw = width(p, label, 10.5);
    let gx = rr.center().x - (iw + gap + lw) * 0.5;
    let fg = anim::mix(t.text, t.accent, act);
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(gx, rr.top() + 8.0), egui::vec2(iw, 15.0)),
              anim::mix(t.text_sub, t.accent, act));
    text(p, egui::pos2(gx + iw + gap, rr.top() + 15.5), Align2::LEFT_CENTER,
         label, 10.5, fg);
    text(p, egui::pos2(rr.center().x, rr.top() + 34.0), Align2::CENTER_CENTER,
         &fit(p, desc, 8.5, rr.width() - 12.0), 8.5,
         anim::mix(t.text_faint, t.text_sub, act));
    dclick(d.ctx, &resp)
}

/// Button with a hover lift, a press shrink and an accent primary state.
fn dcmp_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, primary: bool, enabled: bool, ns: &str, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, did(ns, key), Sense::click());
    let hov = anim::fade(d.ctx, (ns, "btn-hov", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, (ns, "btn-prs", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let base = if primary { anim::mix(t.accent, Color32::WHITE, hov * 0.16) }
               else { anim::mix(t.control_bg, t.control_hover, hov) };
    p.rect_filled(rr, CornerRadius::same(6),
                  if enabled { base } else { anim::dim(base, 0.5) });
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    let fg = if primary { t.on_accent } else { t.text };
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if enabled { fg } else { anim::dim(fg, 0.5) });
    enabled && dclick(d.ctx, &resp)
}

fn draw_compact_panel(
    d: &mut Draw, ui: &mut Ui, p: &Painter, body: Rect,
    view: &PropertiesView,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let x0 = body.left() + PAD;
    let w = body.width() - PAD * 2.0;
    let top = body.top() + 10.0;
    let cv = &view.compact;
    let pr = &cv.progress;
    let snap = cv.snapshot.as_ref();
    let fmt = crate::compact::Format::from_u8(cv.fmt);
    let second = Color32::from_rgb(96, 206, 168);
    let fmt_size = |v: u64| crate::loader::format_size(v);

    // --- header ------------------------------------------------------------
    let back = Rect::from_min_size(egui::pos2(x0, top), egui::vec2(76.0, 26.0));
    if dmini(d, ui, p, back, "返回", MonoIcon::ArrowLeft, "cmp", "back") {
        actions.push(Action::CloseCompactPanel);
    }
    text(p, egui::pos2(x0 + 88.0, top + 13.0), Align2::LEFT_CENTER,
         "压缩", 13.5, t.text);
    let all_compressed = snap.map(|s| !s.entries.is_empty()
        && s.compressed_count == s.entries.len()).unwrap_or(false);
    let some_compressed = snap.map(|s| s.compressed_count > 0).unwrap_or(false);
    let state = if snap.is_none() { "正在扫描…" }
        else if all_compressed { "已压缩" }
        else if some_compressed { "部分已压缩" }
        else { "未压缩" };
    let state_col = if some_compressed {
        Color32::from_rgb(232, 178, 74)
    } else { t.text_sub };
    let st_w = 86.0;
    let st_r = Rect::from_min_size(egui::pos2(x0 + w - st_w, top + 2.0),
                                   egui::vec2(st_w, 22.0));
    dtype_chip(p, st_r, state, t, state_col);
    text(p, egui::pos2(x0 + w - st_w - 10.0, top + 13.0), Align2::RIGHT_CENTER,
         "NTFS / WOF 透明压缩", 9.5, t.text_faint);

    // --- summary: original vs selected-mode size ---------------------------
    let card_a = Rect::from_min_size(egui::pos2(x0, top + 38.0), egui::vec2(w, 104.0));
    dcard(p, card_a, t);
    let orig = snap.map(|s| s.total_disk).unwrap_or(0);
    let predicted = if pr.finished && pr.after > 0 { pr.after }
        else { snap.map(|s| crate::compact::estimate(s, fmt)).unwrap_or(0) };
    let n_files = snap.map(|s| s.entries.len()).unwrap_or(0);
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 18.0), Align2::LEFT_CENTER,
         "当前占用", 10.0, t.text_sub);
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 36.0), Align2::LEFT_CENTER,
         &fmt_size(orig), 15.0, t.accent);
    text(p, egui::pos2(card_a.left() + 150.0, card_a.top() + 18.0), Align2::LEFT_CENTER,
         "压缩后", 10.0, t.text_sub);
    text(p, egui::pos2(card_a.left() + 150.0, card_a.top() + 36.0), Align2::LEFT_CENTER,
         &fmt_size(predicted), 15.0, second);
    text(p, egui::pos2(card_a.right() - 14.0, card_a.top() + 18.0), Align2::RIGHT_CENTER,
         &format!("{n_files} 个文件"), 10.0, t.text_sub);
    let saved_pct = if orig > 0 {
        (100.0 * (orig.saturating_sub(predicted)) as f32 / orig as f32).clamp(0.0, 100.0)
    } else { 0.0 };
    text(p, egui::pos2(card_a.right() - 14.0, card_a.top() + 36.0), Align2::RIGHT_CENTER,
         &format!("可节省 {saved_pct:.0}%"), 10.0, t.text_sub);
    // Primary colour = original size; secondary = the selected mode's result.
    let bar = Rect::from_min_size(egui::pos2(card_a.left() + 14.0, card_a.top() + 54.0),
                                  egui::vec2(card_a.width() - 28.0, 12.0));
    p.rect_filled(bar, CornerRadius::same(6), anim::dim(t.accent, 0.78));
    // The green segment eases to its new width when a different mode is
    // selected instead of jumping.
    let fill = anim::number(d.ctx, "cmp-bar-fill",
        if orig > 0 { (predicted as f32 / orig as f32).clamp(0.0, 1.0) } else { 0.0 },
        anim::NORMAL);
    if fill > 0.001 {
        p.rect_filled(Rect::from_min_size(bar.min,
                          egui::vec2((bar.width() * fill).max(2.0), bar.height())),
                      CornerRadius::same(6), second);
    }
    p.rect_stroke(bar, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    // Real job progress bar. The track is always drawn at a fixed height, so
    // the panel never changes size when compression starts, runs, or finishes
    // (the bug where a progress element pushed the layout around).
    let pbar = Rect::from_min_size(egui::pos2(card_a.left() + 14.0, card_a.top() + 72.0),
                                  egui::vec2(card_a.width() - 28.0, 10.0));
    p.rect_filled(pbar, CornerRadius::same(5), t.control_border);
    let prog = if pr.total > 0 { (pr.done as f32 / pr.total as f32).clamp(0.0, 1.0) } else { 0.0 };
    let pf = anim::number(d.ctx, ("cmp-prog-fill", cv.gen), prog, anim::NORMAL);
    if pf > 0.001 {
        let pcol = if pr.error.is_some() { t.danger }
            else if pr.monitoring { second } else { t.accent };
        p.rect_filled(Rect::from_min_size(pbar.min,
                          egui::vec2((pbar.width() * pf).max(2.0), pbar.height())),
                      CornerRadius::same(5), pcol);
    }
    p.rect_stroke(pbar, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let legend = if pr.running {
        format!("正在处理 {}/{} · {}", pr.done, pr.total, pr.last)
    } else if pr.monitoring {
        "自动压缩已启用 · 正在监控文件更新".to_owned()
    } else if pr.finished {
        format!("已完成 · {} 个文件 · 当前占用 {}", pr.done, fmt_size(pr.after))
    } else {
        "主色：原始占用    辅色：所选模式的压缩后大小（预计）".to_owned()
    };
    let legend_col = if pr.error.is_some() { t.danger }
        else if pr.monitoring || pr.finished { second } else { t.text_faint };
    text(p, egui::pos2(card_a.left() + 14.0, card_a.top() + 88.0), Align2::LEFT_CENTER,
         &fit(p, &legend, 9.5, card_a.width() - 28.0), 9.5, legend_col);
    if pr.running || pr.monitoring || snap.is_none() {
        d.ctx.request_repaint_after(Duration::from_millis(90));
    }

    // --- already-compressed notice -----------------------------------------
    let mut y = top + 148.0;
    if let Some(s) = snap {
        if s.compressed_count > 0 {
            let note = Rect::from_min_size(egui::pos2(x0, y), egui::vec2(w, 26.0));
            p.rect_filled(note, CornerRadius::same(6),
                          anim::dim(Color32::from_rgb(232, 178, 74), 0.13));
            p.rect_stroke(note, CornerRadius::same(6),
                          Stroke::new(1.0_f32, anim::dim(Color32::from_rgb(232, 178, 74), 0.5)),
                          egui::StrokeKind::Inside);
            mono_icon(d, p, MonoIcon::Info,
                      Rect::from_min_size(egui::pos2(note.left() + 8.0, note.center().y - 7.0),
                                         egui::vec2(14.0, 14.0)), t.text_sub);
            let prefix = if all_compressed { "全部文件均已压缩".to_owned() }
                else { format!("已有 {} 个文件处于压缩状态", s.compressed_count) };
            text(p, egui::pos2(note.left() + 28.0, note.center().y), Align2::LEFT_CENTER,
                 &fit(p, &format!("{prefix}，重新压缩可切换算法；也可用「解除压缩」还原。"),
                      9.5, note.width() - 36.0),
                 9.5, t.text);
            y += 32.0;
        }
        if let Some(err) = &s.error {
            text(p, egui::pos2(x0, y + 8.0), Align2::LEFT_CENTER,
                 &fit(p, err, 9.5, w), 9.5, t.danger);
            y += 22.0;
        }
    }

    // --- mode cards ---------------------------------------------------------
    text(p, egui::pos2(x0, y + 8.0), Align2::LEFT_CENTER,
         "压缩模式", 10.5, t.text);
    let card_y = y + 18.0;
    let gap = 8.0;
    let cw = (w - gap * 3.0) / 4.0;
    for (i, f) in crate::compact::Format::ALL.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (cw + gap), card_y), egui::vec2(cw, 68.0));
        let on = cv.fmt == f.as_u8();
        let resp = ui.interact(r, did("cmp", &format!("fmt{i}")), Sense::click());
        let act = anim::fade(d.ctx, ("cmp-fmt-on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("cmp-fmt-hov", i), resp.hovered() && !on, anim::HOVER);
        let press = anim::pressed_scale(d.ctx, ("cmp-fmt-prs", i),
                                        resp.is_pointer_button_down_on());
        let rr = anim::scale(r, press);
        p.rect_filled(rr, CornerRadius::same(6),
                      anim::mix(anim::mix(t.control_bg, t.accent, 0.14 * act),
                                t.control_hover, hov * 0.6));
        p.rect_stroke(rr, CornerRadius::same(6),
                      Stroke::new(1.0_f32 + 0.4 * act,
                          anim::mix(t.control_border, anim::dim(t.accent, 0.7), act)),
                      egui::StrokeKind::Inside);
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 16.0), Align2::LEFT_CENTER,
             f.label(), 11.0, anim::mix(t.text, t.accent, act));
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 33.0), Align2::LEFT_CENTER,
             f.hint(), 8.5, t.text_faint);
        let est = snap.map(|s| crate::compact::estimate(s, *f)).unwrap_or(0);
        text(p, egui::pos2(rr.left() + 10.0, rr.top() + 50.0), Align2::LEFT_CENTER,
             &format!("预计 {}", if snap.is_some() { fmt_size(est) } else { "…".into() }),
             9.5, anim::mix(t.text_sub, second, act));
        let mb = Rect::from_min_size(egui::pos2(rr.left() + 10.0, rr.top() + 60.0),
                                     egui::vec2(rr.width() - 20.0, 3.0));
        p.rect_filled(mb, CornerRadius::same(2), t.control_border);
        let ratio = if orig > 0 {
            anim::number(d.ctx, ("cmp-mode-ratio", i),
                         (est as f32 / orig as f32).clamp(0.0, 1.0), anim::NORMAL)
        } else { 0.0 };
        if ratio > 0.001 {
            p.rect_filled(Rect::from_min_size(mb.min, egui::vec2(mb.width() * ratio, 3.0)),
                          CornerRadius::same(2), anim::mix(t.accent, second, act));
        }
        if dclick(d.ctx, &resp) {
            actions.push(Action::SetCompactOption {
                fmt: Some(f.as_u8()), auto: None, efficient: None,
                skip_on: None, skip: None,
            });
        }
    }

    // --- configuration: ONE row of whole-block toggles ----------------------
    let cfg_y = card_y + 78.0;
    text(p, egui::pos2(x0, cfg_y + 8.0), Align2::LEFT_CENTER,
         "配置", 10.5, t.text);
    let block_y = cfg_y + 18.0;
    let bgap = 8.0;
    let bw2 = (w - bgap * 2.0) / 3.0;
    let blocks: [(MonoIcon, &str, String, bool); 3] = [
        (MonoIcon::Refresh, "自动压缩", "更新后自动重压".into(), cv.auto),
        (MonoIcon::Filter, "高效率压缩",
         format!("跳过低效 · {} 个", snap.map(|s| s.skipped_count).unwrap_or(0)), cv.efficient),
        (MonoIcon::Tag, "跳过指定格式", "自定义扩展名".into(), cv.skip_on),
    ];
    for (i, (ic, label, desc, on)) in blocks.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (bw2 + bgap), block_y), egui::vec2(bw2, 50.0));
        if dcmp_block(d, ui, p, r, *ic, label, desc, *on, "cmp", &format!("blk{i}")) {
            let v = !*on;
            actions.push(match i {
                0 => Action::SetCompactOption {
                    fmt: None, auto: Some(v), efficient: None, skip_on: None, skip: None },
                1 => Action::SetCompactOption {
                    fmt: None, auto: None, efficient: Some(v), skip_on: None, skip: None },
                _ => Action::SetCompactOption {
                    fmt: None, auto: None, efficient: None, skip_on: Some(v), skip: None },
            });
        }
    }
    // Extension list slides in only while the third block is active, so the
    // collapsed layout is genuinely one row tall.
    let show = anim::fade(d.ctx, ("cmp-skip-show", cv.gen), cv.skip_on, anim::NORMAL);
    let inp_y = block_y + 54.0;
    let mut skip = read_compact_skip(d, view);
    let before = skip.clone();
    if show > 0.01 {
        let inp = Rect::from_min_size(egui::pos2(x0, inp_y), egui::vec2(w, 26.0));
        p.rect_filled(inp, CornerRadius::same(5), t.control_bg);
        p.rect_stroke(inp, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, egui::pos2(inp.left() + 8.0, inp.center().y), Align2::LEFT_CENTER,
             "扩展名", 9.5, t.text_sub);
        let fr = Rect::from_min_size(egui::pos2(inp.left() + 52.0, inp.top() + 2.0),
                                     egui::vec2(inp.width() - 58.0, 22.0));
        if cv.skip_on {
            // Live widget only while active; during the fade-out we draw a
            // static copy so no invisible TextEdit keeps swallowing clicks.
            let resp = ui.put(fr, egui::TextEdit::singleline(&mut skip)
                .font(body_font(10.0))
                .frame(false)
                .hint_text("留空表示不跳过任何格式"));
            write_compact_skip(d, view, &skip);
            if (resp.lost_focus()
                || (resp.has_focus() && d.ctx.input(|i| i.key_pressed(egui::Key::Enter))))
                && (skip != before || skip != cv.skip) {
                    actions.push(Action::SetCompactOption {
                        fmt: None, auto: None, efficient: None,
                        skip_on: None, skip: Some(skip.clone()),
                    });
                }
        } else {
            text(p, egui::pos2(fr.left(), fr.center().y), Align2::LEFT_CENTER,
                 &fit(p, &skip, 10.0, fr.width()), 10.0, t.text_sub);
        }
        if show < 0.999 {
            p.rect_filled(inp, CornerRadius::same(5), anim::dim(t.surface, 1.0 - show));
        }
    }
    if show < 0.999 {
        d.ctx.request_repaint_after(Duration::from_millis(40));
    }

    // --- file detail (scrollable) ------------------------------------------
    let list_top = inp_y + 30.0 * show + 4.0;
    let btn_y = body.bottom() - 40.0;
    let list_h = (btn_y - 10.0 - list_top).max(0.0);
    if list_h > 22.0 {
        let lr = Rect::from_min_size(egui::pos2(x0, list_top), egui::vec2(w, list_h));
        dcard(p, lr, t);
        if let Some(s) = snap {
            let row_h = 22.0;
            let gutter = 14.0; // reserve space for the scrollbar on the right
            let visible = (((list_h - 12.0) / row_h).floor() as usize).max(1);
            let total = s.entries.len();
            let max_off = total.saturating_sub(visible);
            let sid = Id::new(("zf-cmp-scroll", view.path.to_string_lossy().into_owned()));
            let sb_id = Id::new(("zf-cmp-sb", view.path.to_string_lossy().into_owned()));
            let mut off = d.ctx.data(|m| m.get_temp::<f32>(sid)).unwrap_or(0.0);
            // Wheel scrolling, only while the pointer hovers the list.
            if ui.rect_contains_pointer(lr) {
                let wheel = ui.input(|i| i.raw_scroll_delta.y);
                if wheel != 0.0 {
                    off = (off + wheel / row_h).clamp(0.0, max_off as f32);
                    d.ctx.data_mut(|m| m.insert_temp(sid, off));
                }
            }
            // Vertical scrollbar: a track plus a draggable thumb.
            let track_w = 6.0;
            let track = Rect::from_min_size(
                egui::pos2(lr.right() - track_w - 5.0, lr.top() + 6.0),
                egui::vec2(track_w, list_h - 12.0));
            let mut dragging = d.ctx.data(|m| m.get_temp::<bool>(sb_id)).unwrap_or(false);
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                let down = ui.input(|i| i.pointer.primary_down());
                if down && (dragging || track.contains(pos)) {
                    dragging = true;
                    let ratio = ((pos.y - track.top()) / track.height()).clamp(0.0, 1.0);
                    off = (ratio * max_off as f32).clamp(0.0, max_off as f32);
                    d.ctx.data_mut(|m| m.insert_temp(sid, off));
                } else if !down {
                    dragging = false;
                }
            }
            d.ctx.data_mut(|m| m.insert_temp(sb_id, dragging));
            if total > visible {
                p.rect_filled(track, CornerRadius::same(3), anim::dim(t.divider, 0.6));
                let thumb_h = (track.height() * visible as f32 / total as f32)
                    .clamp(16.0, track.height().max(16.0));
                let thumb_y = if max_off > 0 {
                    track.top() + (track.height() - thumb_h) * (off / max_off as f32)
                } else { track.top() };
                p.rect_filled(Rect::from_min_size(egui::pos2(track.left(), thumb_y),
                                 egui::vec2(track_w, thumb_h)),
                              CornerRadius::same(3), t.control_border);
            }
            // Clip every row to the card and offset them by the scroll position.
            let cp = p.with_clip_rect(lr.shrink2(egui::vec2(0.0, 6.0)));
            let start = off.floor() as usize;
            let frac = off - off.floor();
            for (k, e) in s.entries.iter().enumerate().skip(start).take(visible + 1) {
                let yy = lr.top() + 6.0 - frac * row_h + k as f32 * row_h;
                let rr = Rect::from_min_size(
                    egui::pos2(lr.left() + 10.0, yy),
                    egui::vec2(lr.width() - 20.0 - gutter, row_h));
                if k > start {
                    hline(&cp, rr.left(), rr.right(), rr.top(), anim::dim(t.divider, 0.5));
                }
                let nm = e.path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                text(&cp, egui::pos2(rr.left(), rr.center().y), Align2::LEFT_CENTER,
                     &fit(&cp, &nm, 9.5, rr.width() * 0.55), 9.5, t.text);
                text(&cp, egui::pos2(rr.right() - 96.0, rr.center().y), Align2::RIGHT_CENTER,
                     &fmt_size(e.logical), 9.0, t.text_sub);
                let tag = if e.skip { "跳过" } else if e.compressed { "已压缩" } else { "待压缩" };
                let col = if e.skip { t.text_faint }
                    else if e.compressed { second } else { t.accent };
                text(&cp, egui::pos2(rr.right(), rr.center().y), Align2::RIGHT_CENTER,
                     tag, 9.0, col);
            }
            if s.entries.is_empty() {
                text(p, egui::pos2(lr.left() + 10.0, lr.center().y), Align2::LEFT_CENTER,
                     "没有可压缩的文件", 10.0, t.text_faint);
            }
        } else {
            text(p, egui::pos2(lr.left() + 10.0, lr.center().y), Align2::LEFT_CENTER,
                 "正在扫描文件…", 10.0, t.text_faint);
        }
    }

    // --- actions ------------------------------------------------------------
    let bw = 96.0;
    let gap_b = 8.0;
    let right = x0 + w;
    let start_r = Rect::from_min_size(egui::pos2(right - bw, btn_y), egui::vec2(bw, 30.0));
    let reset_r = start_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    let scan_r = reset_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    let stop_r = scan_r.translate(egui::vec2(-(bw + gap_b), 0.0));
    if dcmp_button(d, ui, p, scan_r, "重新扫描", false, true, "cmp", "scan") {
        actions.push(Action::CompactRescan);
    }
    if dcmp_button(d, ui, p, reset_r, "解除压缩", false,
                   snap.map(|s| s.compressed_count > 0).unwrap_or(false), "cmp", "uncomp") {
        actions.push(Action::CompactDecompress);
    }
    if (pr.running || pr.monitoring)
        && dcmp_button(d, ui, p, stop_r, "停止", false, true, "cmp", "stop") {
            actions.push(Action::CompactStop);
        }
    let pending = snap.map(|s| s.entries.iter()
        .filter(|e| !e.skip && !e.compressed).count()).unwrap_or(0);
    let can_start = !pr.running && pending > 0;
    let label = if pr.running { "压缩中…" } else { "开始压缩" };
    if dcmp_button(d, ui, p, start_r, label, !pr.running, can_start, "cmp", "start") {
        actions.push(Action::SetCompactOption {
            fmt: None, auto: None, efficient: None, skip_on: None,
            skip: Some(skip.clone()),
        });
        actions.push(Action::CompactStart);
    }
    if let Some(err) = &pr.error {
        text(p, egui::pos2(x0, btn_y + 15.0), Align2::LEFT_CENTER,
             &fit(p, err, 9.0, w - bw * 4.0 - gap_b * 4.0), 9.0, t.danger);
    }
    // Staggered entrance: four bands fade out slightly one after another.
    // `gen` changes on every open, so the effect replays each time the panel
    // is entered rather than only on the first visit.
    let bands = [
        Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x0 + w, card_a.bottom())),
        Rect::from_min_max(egui::pos2(x0, card_y - 14.0), egui::pos2(x0 + w, card_y + 68.0)),
        Rect::from_min_max(egui::pos2(x0, cfg_y - 14.0), egui::pos2(x0 + w, list_top)),
        Rect::from_min_max(egui::pos2(x0, list_top), egui::pos2(x0 + w, btn_y + 30.0)),
    ];
    for (i, band) in bands.iter().enumerate() {
        if band.width() <= 0.0 || band.height() <= 0.0 { continue; }
        // 同样按窗口实例隔离，避免多开时压缩面板的入场遮罩互相干扰。
        let a = anim::since_change(d.ctx, ("cmp-sec", i, view.page_gen), cv.gen,
                                   0.22 + i as f32 * 0.09);
        if a < 0.999 {
            p.rect_filled(*band, CornerRadius::ZERO,
                          anim::dim(t.surface, (1.0 - a) * 0.94));
            d.ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
    actions
}

