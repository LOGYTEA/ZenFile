const SPACE_BAR_H: f32 = 56.0;
const SPACE_ZOOM_SECS: f64 = 0.40;
/// 色块小于这个尺寸时无法在窗格内展开子层级，才退化为整窗格替换。
const SPACE_MIN_ZOOM_W: f32 = 150.0;
const SPACE_MIN_ZOOM_H: f32 = 96.0;
const TILE_TEXT: Color32 = Color32::from_rgb(24, 26, 30);

/// 「空间构成」卡片的数据源。始终来自当前悬停 / 选中的色块、当前层级或
/// 实时扫描进度，绝不写死。
#[derive(Clone)]
struct SpaceDetail {
    name: String,
    path: PathBuf,
    size: u64,
    disk_size: u64,
    children: u64,
    files: u64,
    frac: f64,
    is_dir: bool,
    /// 相对主窗格左上角的矩形，供 Enter / 双击下钻做原地展开。
    rect: Option<Rect>,
}

impl SpaceDetail {
    fn from_node(n: &crate::space::SpaceNode, total: u64) -> Self {
        SpaceDetail {
            name: n.name.clone(), path: n.path.clone(),
            size: n.size, disk_size: n.disk_size,
            children: n.children.len() as u64, files: n.files,
            frac: (n.size as f64 / total.max(1) as f64).min(1.0),
            is_dir: n.is_dir, rect: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZoomKind { Enter, Exit, Replace }

#[derive(Clone)]
struct SpaceAnim {
    /// 单调时钟，避免依赖子视口的帧时间推进。
    start: Instant,
    from: PathBuf,
    /// 相对主窗格的矩形。Enter 是要展开的色块，Exit 是要缩回去的色块。
    rect: Rect,
    kind: ZoomKind,
}

#[derive(Clone, Default)]
struct SpaceNav {
    focus: Option<PathBuf>,
    /// 每次下钻记录的 (目标, 色块矩形)，返回时用于反向动画。
    rects: Vec<(PathBuf, Rect)>,
    pending: Option<(PathBuf, Rect, ZoomKind)>,
    anim: Option<SpaceAnim>,
}

fn space_nav_key(id: u64) -> Id { Id::new(("zf-space-nav", id)) }
fn space_select_key(id: u64) -> Id { Id::new(("zf-space-sel", id)) }
fn space_depth_key(id: u64) -> Id { Id::new(("zf-space-depth", id)) }
fn space_scroll_key(id: u64) -> Id { Id::new(("zf-space-scroll", id)) }

fn space_nav(ctx: &Context, id: u64) -> SpaceNav {
    ctx.data(|m| m.get_temp(space_nav_key(id)).unwrap_or_default())
}
fn space_set_nav(ctx: &Context, id: u64, n: SpaceNav) {
    ctx.data_mut(|m| m.insert_temp(space_nav_key(id), n));
}
fn space_abs_rect(local: Rect, min: Pos2) -> Rect {
    Rect::from_min_size(egui::pos2(min.x + local.min.x, min.y + local.min.y), local.size())
}

/// 退出一层：从栈里取出当初展开该层的色块矩形，播放连贯的缩小动画。
fn space_prepare_back(nav: &mut SpaceNav, view: &crate::app::SpaceView) {
    let rect = nav.rects.iter().rposition(|(p, _)| p == &view.focus)
        .map(|i| { let r = nav.rects[i].1; nav.rects.truncate(i); r })
        .unwrap_or(Rect::ZERO);
    nav.pending = Some((PathBuf::new(), rect, ZoomKind::Exit));
}

/// 由排行 / 键盘等非色块入口下钻：没有可用的色块矩形，退化为整窗格淡入。
fn space_focus_replace(nav: &mut SpaceNav, view: &crate::app::SpaceView,
                       focus: PathBuf) -> Action {
    nav.pending = Some((focus.clone(), Rect::ZERO, ZoomKind::Replace));
    Action::SpaceFocus { path: view.path.clone(), focus }
}

pub(super) fn draw_space_window(d: &mut Draw, ctx: &Context) {
    let views = std::mem::take(&mut d.space);
    for view in views.iter() {
        let key = format!("zf-space-viewport-{}", view.instance_id);
        let name = folder_name(&view.path);
        let title = format!("{name} · 空间占用分析");
        let close = Action::CloseSpaceAnalysis { path: view.path.clone() };
        let actions = show_dialog(
            d, ctx, &key, &title,
            [crate::theme::SPACE_W, crate::theme::SPACE_H], view.pos,
            close.clone(), true,
            |d, ui, rect| draw_space_content(d, ui, rect, view, close.clone()),
        );
        for a in actions { emit(d, a); }
    }
    d.space = views;
}

/// 按文件类别配色的扁平色块（对齐 SpaceSniffer 的可读性）：文件夹是暖沙色，
/// 文件按扩展名分色，同级之间有稳定的微弱明暗差，深层略压暗。
fn tile_base(name: &str, is_dir: bool, depth: usize, dark: bool) -> Color32 {
    let ext = if is_dir { String::new() } else {
        name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
    };
    let (r, g, b): (u8, u8, u8) = if is_dir {
        (199, 152, 94)
    } else {
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" => (168, 137, 216),
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" => (216, 122, 140),
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" => (104, 186, 178),
            "zip" | "rar" | "7z" | "tar" | "gz" | "iso" | "cab" => (226, 170, 96),
            "doc" | "docx" | "pdf" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md"
                => (116, 166, 224),
            "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "java" | "go" | "json"
            | "toml" | "yml" | "yaml" | "html" | "css" => (126, 196, 140),
            "exe" | "dll" | "msi" | "sys" | "bat" | "ps1" => (146, 146, 220),
            _ => (144, 160, 184),
        }
    };
    let h = name.bytes().fold(2166136261u32, |a, b| (a ^ b as u32).wrapping_mul(16777619));
    let jitter = ((h % 15) as i32 - 7) as f32;
    let k = 1.0 - (depth as f32 * 0.055).min(0.26);
    let theme_k = if dark { 0.96 } else { 1.02 };
    let f = |c: u8| ((c as f32 + jitter) * k * theme_k).clamp(20.0, 245.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

fn space_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, icon: MonoIcon, active: bool, enabled: bool,
    id: u64, key: &str,
) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("space-btn", id, key)), Sense::click());
    let hov = anim::fade(d.ctx, ("space-btn-h", id, key),
                         resp.hovered() && enabled, anim::HOVER);
    p.rect_filled(r, CornerRadius::same(5),
                  anim::mix(t.control_bg, t.accent, if active { 0.20 } else { 0.0 }));
    p.rect_stroke(r, CornerRadius::same(5),
                  Stroke::new(1.0_f32, if active { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    if hov > 0.001 { p.rect_filled(r, CornerRadius::same(5), anim::dim(t.control_hover, hov)); }
    if label.is_empty() {
        mono_icon(d, p, icon, Rect::from_min_size(
            egui::pos2(r.center().x - 7.0, r.center().y - 7.0), egui::vec2(14.0, 14.0)),
            if enabled { t.text } else { t.text_faint });
    } else {
        mono_icon(d, p, icon, Rect::from_min_size(
            egui::pos2(r.left() + 7.0, r.center().y - 7.0), egui::vec2(14.0, 14.0)),
            if enabled { t.text_sub } else { t.text_faint });
        text(p, egui::pos2(r.left() + 25.0, r.center().y), Align2::LEFT_CENTER,
             label, 10.0, if enabled { t.text } else { t.text_faint });
    }
    enabled && dclick(d.ctx, &resp)
}

/// 输入映射：鼠标侧键、Alt+←/→、Backspace、Home、F5、1/2/3、+/-、Enter。
struct SpaceKeys {
    back: bool, forward: bool, rescan: bool, home: bool, enter: bool,
    depth: Option<usize>, depth_delta: i32,
}

fn space_keys(ctx: &Context) -> SpaceKeys {
    ctx.input(|i| {
        let alt = i.modifiers.alt;
        let ctrl = i.modifiers.ctrl;
        let kp = |k: egui::Key| i.key_pressed(k);
        let back = i.pointer.button_released(egui::PointerButton::Extra1)
            || kp(egui::Key::Backspace)
            || (alt && kp(egui::Key::ArrowLeft));
        let forward = i.pointer.button_released(egui::PointerButton::Extra2)
            || (alt && kp(egui::Key::ArrowRight));
        let depth = if kp(egui::Key::Num1) { Some(1usize) }
            else if kp(egui::Key::Num2) { Some(2usize) }
            else if kp(egui::Key::Num3) { Some(3usize) }
            else { None };
        let delta = if kp(egui::Key::Plus) || kp(egui::Key::Equals)
            || kp(egui::Key::ArrowUp) { 1 }
            else if kp(egui::Key::Minus) || kp(egui::Key::ArrowDown) { -1 }
            else { 0 };
        SpaceKeys {
            back, forward,
            rescan: kp(egui::Key::F5) || (ctrl && kp(egui::Key::R)),
            home: kp(egui::Key::Home),
            enter: kp(egui::Key::Enter),
            depth, depth_delta: delta,
        }
    })
}

/// 子视口的 Response.clicked() 未必可靠，用物理光标相对「光标所在那个 OS
/// 窗口」的局部坐标兜底。这里刻意不使用主窗口的 pointer.latest_pos()：
/// 那是主窗口坐标系，同一帧会落进另一个色块，导致多个色块同时被判定为点击。
fn space_click(ctx: &Context, r: &Response) -> bool {
    if r.clicked() { return true; }
    let phys = crate::native_drag::window_local_cursor(ctx);
    ctx.input(|i| {
        if !i.pointer.primary_released() { return false; }
        phys.is_some_and(|q| r.rect.contains(q))
    })
}

#[derive(Default)]
struct TileHits {
    hover: Option<SpaceDetail>,
    select: Option<SpaceDetail>,
    /// (下钻目标, 相对主窗格的色块矩形)
    drill: Option<(PathBuf, Rect)>,
}

/// 绘制一层 TreeMap。父色块先画、子色块嵌套在上，带页眉条与居中的
/// 名称/大小两行标签；`alpha` 供进入/退出动画做交叉淡入淡出。
#[allow(clippy::too_many_arguments)]
fn paint_tiles(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    node: &crate::space::SpaceNode, bounds: Rect, levels: usize,
    alpha: f32, interactive: bool, view: &crate::app::SpaceView,
    clip: Rect, map_min: Pos2, selected: Option<&SpaceDetail>,
) -> TileHits {
    let t = d.theme;
    let mut hits = TileHits::default();
    if alpha <= 0.001 || bounds.width() < 4.0 || bounds.height() < 4.0 { return hits; }
    let tiles = crate::space::build_tiles(node, bounds, levels + 1);
    let ip = p.with_clip_rect(clip);
    for (i, tl) in tiles.iter().enumerate() {
        let r = tl.rect;
        if r.width() < 2.0 || r.height() < 2.0 { continue; }
        let base = tile_base(&tl.name, tl.is_dir, tl.depth, t.dark);
        let resp = if interactive {
            Some(ui.interact(r, Id::new(("space-tile", view.instance_id, i)), Sense::click()))
        } else { None };
        let hovered = resp.as_ref().is_some_and(|x| x.hovered());
        let hv = anim::fade(d.ctx, ("space-tile-h", view.instance_id, i), hovered, anim::HOVER);
        let is_sel = selected.is_some_and(|s| s.path == tl.path);
        let fill = anim::mix(base, Color32::WHITE, 0.14 * hv);
        ip.rect_filled(r, CornerRadius::same(2), anim::dim(fill, alpha));
        let loud = hv.max(if is_sel { 1.0 } else { 0.0 });
        let edge = if loud > 0.001 { t.accent } else { Color32::from_rgb(28, 30, 34) };
        ip.rect_stroke(r, CornerRadius::same(2),
            Stroke::new(1.0_f32 + loud,
                anim::dim(edge, alpha * (0.72 + 0.28 * loud))),
            egui::StrokeKind::Inside);

        // 文件夹页眉条：像 SpaceSniffer 那样给嵌套层级留一条可辨认的边。
        let has_header = tl.is_dir && r.width() > 74.0 && r.height() > 44.0;
        if has_header {
            let hdr = Rect::from_min_size(r.min, egui::vec2(r.width(), 15.0));
            ip.rect_filled(hdr, CornerRadius::same(2),
                anim::dim(anim::mix(base, Color32::WHITE, 0.22), alpha));
            text(&ip, egui::pos2(hdr.left() + 5.0, hdr.center().y), Align2::LEFT_CENTER,
                 &fit(&ip, &tl.name, 9.0, r.width() - 10.0), 9.0,
                 anim::dim(TILE_TEXT, alpha));
        }
        if r.width() > 58.0 && r.height() > 30.0 {
            let cy = r.center().y + if has_header { 5.0 } else { 0.0 };
            if !has_header {
                text(&ip, egui::pos2(r.center().x, cy - 7.0), Align2::CENTER_CENTER,
                     &fit(&ip, &tl.name, 10.0, r.width() - 8.0), 10.0,
                     anim::dim(TILE_TEXT, alpha));
            }
            text(&ip, egui::pos2(r.center().x, cy + 7.0), Align2::CENTER_CENTER,
                 &fit(&ip, &crate::loader::format_size(tl.size), 9.0, r.width() - 8.0), 9.0,
                 anim::dim(anim::mix(TILE_TEXT, Color32::WHITE, 0.10), alpha));
        }
        let detail = SpaceDetail {
            name: tl.name.clone(), path: tl.path.clone(),
            size: tl.size, disk_size: tl.disk_size,
            children: tl.dirs, files: tl.files,
            frac: tl.frac, is_dir: tl.is_dir,
            rect: Some(Rect::from_min_size(
                egui::pos2(r.min.x - map_min.x, r.min.y - map_min.y), r.size())),
        };
        if let Some(resp) = &resp {
            if hovered { hits.hover = Some(detail.clone()); }
            if space_click(d.ctx, resp) {
                // 子视口常常既不上报 clicked() 也不上报 double_clicked()，
                // 所以用「两次点击同一色块」作为与节奏无关的可靠判定：
                // 第一次单击选中并刷新空间构成，第二次（或系统双击）下钻。
                let dbl = resp.double_clicked()
                    || selected.is_some_and(|s| s.path == tl.path);
                if dbl && tl.is_dir && !tl.name.starts_with("其他") {
                    if let Some(lr) = detail.rect { hits.drill = Some((tl.path.clone(), lr)); }
                } else {
                    hits.select = Some(detail.clone());
                }
            }
        }
    }
    hits
}

fn draw_space_tooltip(d: &Draw, p: &Painter, main: Rect, dt: &SpaceDetail) {
    let t = d.theme;
    let pos = d.ctx.input(|q| q.pointer.hover_pos()).unwrap_or_else(|| main.center());
    let (bw, bh) = (238.0, 100.0);
    let bx = (pos.x + 14.0).min(main.right() - bw - 6.0).max(main.left() + 4.0);
    let by = (pos.y + 14.0).min(main.bottom() - bh - 6.0).max(main.top() + 4.0);
    let tr = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(bw, bh));
    p.rect_filled(tr, CornerRadius::same(7), t.chrome);
    p.rect_stroke(tr, CornerRadius::same(7), Stroke::new(1.0_f32, t.accent),
                  egui::StrokeKind::Inside);
    text(p, egui::pos2(tr.left() + 10.0, tr.top() + 15.0), Align2::LEFT_CENTER,
         &fit(p, &dt.name, 11.5, bw - 20.0), 11.5, t.text);
    hline(p, tr.left() + 10.0, tr.right() - 10.0, tr.top() + 30.0, t.divider);
    let rows = [
        ("逻辑大小", crate::loader::format_size(dt.size)),
        ("磁盘占用", crate::loader::format_size(dt.disk_size)),
        ("占比", format!("{:.1}%", dt.frac * 100.0)),
        ("文件", format!("{}", dt.files)),
    ];
    for (k, (k1, v1)) in rows.iter().enumerate() {
        let y = tr.top() + 46.0 + k as f32 * 15.0;
        text(p, egui::pos2(tr.left() + 10.0, y), Align2::LEFT_CENTER,
             k1, 9.5, t.text_sub);
        text(p, egui::pos2(tr.right() - 10.0, y), Align2::RIGHT_CENTER,
             v1, 9.5, t.text);
    }
}

fn draw_space_content(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    view: &crate::app::SpaceView, close: Action,
) -> Vec<Action> {
    let t = d.theme;
    let mut actions = Vec::new();
    let p = ui.painter().clone();
    let p = &p;
    p.rect_filled(rect, CornerRadius::ZERO, t.surface);
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border),
                  egui::StrokeKind::Inside);
    let title_r = Rect::from_min_size(rect.min,
        egui::vec2(rect.width(), crate::theme::PROP_TITLE_H));
    let name = folder_name(&view.path);
    actions.extend(dtitlebar(d, ui, p, title_r, "space", MonoIcon::HardDrive,
                             "空间占用分析", &name, None, close));

    let id = view.instance_id;
    let now = ui.ctx().input(|i| i.time);
    let keys = space_keys(ui.ctx());
    let depth_key = space_depth_key(id);
    let mut depth: usize = ui.ctx().data(|m| m.get_temp(depth_key).unwrap_or(2usize));
    if let Some(v) = keys.depth { depth = v; }
    else if keys.depth_delta != 0 {
        depth = (depth as i32 + keys.depth_delta).clamp(1, 3) as usize;
    }

    // --- 下钻 / 返回动画状态机 --------------------------------------------
    let mut nav = space_nav(ui.ctx(), id);
    if nav.focus.as_deref() != Some(view.focus.as_path()) {
        let from = nav.focus.clone().unwrap_or_else(|| view.focus.clone());
        let (zr, kind) = match nav.pending.take() {
            Some((_, r, ZoomKind::Enter)) if r.width() >= SPACE_MIN_ZOOM_W
                && r.height() >= SPACE_MIN_ZOOM_H => (r, ZoomKind::Enter),
            Some((_, r, ZoomKind::Exit)) if r.width() >= SPACE_MIN_ZOOM_W
                && r.height() >= SPACE_MIN_ZOOM_H => (r, ZoomKind::Exit),
            _ => (Rect::ZERO, ZoomKind::Replace),
        };
        if kind == ZoomKind::Replace { nav.rects.clear(); }
        nav.anim = Some(SpaceAnim {
            start: Instant::now(), from, rect: zr, kind,
        });
        nav.focus = Some(view.focus.clone());
        ui.ctx().data_mut(|m| m.insert_temp(space_select_key(id), None::<SpaceDetail>));
    }
    let raw_p = nav.anim.as_ref()
        .map(|a| (a.start.elapsed().as_secs_f64() / SPACE_ZOOM_SECS).clamp(0.0, 1.0) as f32)
        .unwrap_or(1.0);
    let eased = anim::ease_in_out(raw_p);
    let anim_snapshot = nav.anim.clone();
    if raw_p >= 1.0 { nav.anim = None; }

    // --- 工具条 ------------------------------------------------------------
    let bar = Rect::from_min_size(egui::pos2(rect.left(), title_r.bottom()),
                                  egui::vec2(rect.width(), SPACE_BAR_H));
    p.rect_filled(bar, CornerRadius::ZERO, t.chrome);
    hline(p, bar.left(), bar.right(), bar.bottom() - 0.5, t.border);
    // 工具条空白处也能拖动窗口（标题栏之外给一个更大的抓取区）。
    let drag_key = egui::util::hash(ui.ctx().viewport_id()) ^ 0x5A5A_5A5A;
    let chrome_drag = ui.interact(
        Rect::from_min_max(egui::pos2(bar.left(), bar.top()),
                           egui::pos2(bar.right() - WINBTN_W, bar.bottom())),
        Id::new(("space-chrome-drag", id)), Sense::click_and_drag());
    // 注册在按钮之前，避免抢走按钮的点击。
    let by = bar.top() + 8.0;
    let mut x = bar.left() + 14.0;
    let next_btn = |x: &mut f32, w: f32| -> Rect {
        let r = Rect::from_min_size(egui::pos2(*x, by), egui::vec2(w, 30.0));
        *x += w + 8.0;
        r
    };
    // 同一帧里按钮与快捷键可能同时命中，用标志位保证每种动作只派发一次。
    let mut fired = [false; 4];       // back / forward / home / rescan
    if space_button(d, ui, p, next_btn(&mut x, 88.0), "返回上级",
                    MonoIcon::ArrowLeft, false, view.can_back, id, "back") {
        space_prepare_back(&mut nav, view);
        actions.push(Action::SpaceBack { path: view.path.clone() });
        fired[0] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 34.0), "",
                    MonoIcon::ArrowRight, false, view.can_forward, id, "fwd") {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceForward { path: view.path.clone() });
        fired[1] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 34.0), "",
                    MonoIcon::Navigation, false, view.focus != view.path, id, "home") {
        actions.push(space_focus_replace(&mut nav, view, view.path.clone()));
        fired[2] = true;
    }
    if space_button(d, ui, p, next_btn(&mut x, 94.0), "重新扫描",
                    MonoIcon::Refresh, false, true, id, "rescan") {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceRescan { path: view.path.clone() });
        fired[3] = true;
    }
    x += 4.0;
    for i in 1..=3usize {
        if space_button(d, ui, p, next_btn(&mut x, 44.0), &format!("{i} 层"),
                        MonoIcon::Grid, depth == i, true, id, &format!("depth{i}")) {
            depth = i;
        }
    }
    ui.ctx().data_mut(|m| m.insert_temp(depth_key, depth));
    // 工具条空白区也是抓取区；按钮只响应 click，拖动手势归这个区域。
    if chrome_drag.dragged() {
        crate::native_drag::dialog_drag_step(drag_key);
    } else {
        crate::native_drag::dialog_drag_end(drag_key);
    }

    let crumb_l = x + 8.0;
    let crumb_r = bar.right() - 166.0;
    if crumb_r > crumb_l + 56.0 {
        let cr = Rect::from_min_size(egui::pos2(crumb_l, by + 1.0),
                                     egui::vec2(crumb_r - crumb_l, 28.0));
        p.rect_filled(cr, CornerRadius::same(6), t.control_bg);
        p.rect_stroke(cr, CornerRadius::same(6),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        text(p, egui::pos2(cr.left() + 9.0, cr.center().y), Align2::LEFT_CENTER,
             &fit(p, &crate::app::display_path(&view.focus), 10.5, cr.width() - 18.0),
             10.5, t.text);
    }
    let total_s = view.root.as_ref()
        .map(|r| crate::loader::format_size(r.size)).unwrap_or_else(|| "扫描中".into());
    text(p, egui::pos2(bar.right() - 14.0, by + 9.0), Align2::RIGHT_CENTER,
         &format!("合计 {total_s}"), 10.5, t.accent);
    text(p, egui::pos2(bar.right() - 14.0, by + 23.0), Align2::RIGHT_CENTER,
         if view.progress.done { "扫描完成" } else { "扫描中" }, 9.0, t.text_sub);
    // 刚扫完那一瞬不显示「缓存于 0 秒前」；只有真正复用旧结果时才提示。
    let cached = view.cached_secs.filter(|s| *s > 2.0 && view.progress.done);
    let hint_w = bar.width() - 28.0 - if cached.is_some() { 210.0 } else { 0.0 };
    text(p, egui::pos2(bar.left() + 14.0, bar.bottom() - 8.0), Align2::LEFT_CENTER,
         &fit(p, "单击看构成 · 双击/再点下钻 · X1/X2 · Alt+←/→ · Home 回根 · F5 重扫 · 1/2/3 层级 · ± 层级 · Enter 下钻",
              9.0, hint_w), 9.0, t.text_faint);
    if let Some(secs) = cached {
        let age = if secs < 60.0 { format!("{secs:.0} 秒前") }
                  else { format!("{:.0} 分钟前", secs / 60.0) };
        text(p, egui::pos2(bar.right() - 14.0, bar.bottom() - 8.0), Align2::RIGHT_CENTER,
             &format!("缓存于 {age} · 重新扫描可刷新"), 9.0, t.text_faint);
    }

    // 键盘 / 鼠标侧键：与工具条等价，但只在窗口内容绘制时消费一次。
    if keys.back && view.can_back && !fired[0] {
        space_prepare_back(&mut nav, view);
        actions.push(Action::SpaceBack { path: view.path.clone() });
    }
    if keys.forward && view.can_forward && !fired[1] {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceForward { path: view.path.clone() });
    }
    if keys.home && view.focus != view.path && !fired[2] {
        actions.push(space_focus_replace(&mut nav, view, view.path.clone()));
    }
    if keys.rescan && !fired[3] {
        nav.pending = Some((PathBuf::new(), Rect::ZERO, ZoomKind::Replace));
        actions.push(Action::SpaceRescan { path: view.path.clone() });
    }

    // --- 主区 / 侧栏 -------------------------------------------------------
    let pad = 14.0;
    let side_w = 292.0;
    let foot = Rect::from_min_size(
        egui::pos2(rect.left(), rect.bottom() - 32.0), egui::vec2(rect.width(), 32.0));
    let main = Rect::from_min_max(
        egui::pos2(rect.left() + pad, bar.bottom() + pad),
        egui::pos2(rect.right() - pad - side_w - 10.0, foot.top() - 10.0));
    let side = Rect::from_min_max(
        egui::pos2(rect.right() - pad - side_w, bar.bottom() + pad),
        egui::pos2(rect.right() - pad, foot.top() - 10.0));
    p.rect_filled(main, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(main, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let map_r = main.shrink(5.0);
    let map_min = map_r.min;

    if view.root.is_none() {
        // 扫描中：环形指示 + 实时计数，右侧栏同时展示实时统计而不是空白。
        let c = main.center();
        let radius = 30.0_f32;
        for k in 0..28 {
            let a = (k as f32 / 28.0) * std::f32::consts::TAU;
            let phase = ((now as f32 * 0.9) + k as f32 / 28.0).fract();
            let col = anim::dim(t.accent, 0.18 + 0.82 * (1.0 - phase));
            p.circle_filled(egui::pos2(c.x + a.cos() * radius, c.y - 16.0 + a.sin() * radius),
                            2.4, col);
        }
        mono_icon(d, p, MonoIcon::HardDrive,
            Rect::from_min_size(egui::pos2(c.x - 11.0, c.y - 27.0), egui::vec2(22.0, 22.0)),
            t.accent);
        text(p, egui::pos2(c.x, c.y + 44.0), Align2::CENTER_CENTER,
             if view.error.is_some() { "扫描未完成" } else { "正在扫描磁盘占用…" },
             13.0, t.text);
        text(p, egui::pos2(c.x, c.y + 66.0), Align2::CENTER_CENTER,
             &format!("已读取 {} 项 · {}", view.progress.entries,
                      crate::loader::format_size(view.progress.bytes)),
             10.5, t.text_sub);
        let pr = Rect::from_min_size(egui::pos2(c.x - 150.0, c.y + 84.0),
                                     egui::vec2(300.0, 5.0));
        p.rect_filled(pr, CornerRadius::same(2), t.divider);
        let sweep = (now as f32 * 0.4).fract();
        p.rect_filled(Rect::from_min_size(
            egui::pos2(pr.left() + (pr.width() - 90.0) * sweep, pr.top()),
            egui::vec2(90.0, 5.0)), CornerRadius::same(2), t.accent);
        text(p, egui::pos2(c.x, c.y + 104.0), Align2::CENTER_CENTER,
             &fit(p, &view.progress.current, 9.0, main.width() - 60.0),
             9.0, t.text_faint);
        if let Some(e) = &view.error {
            text(p, egui::pos2(c.x, c.y + 126.0), Align2::CENTER_CENTER, e, 10.5, t.danger);
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        draw_space_sidebar(d, ui, p, side, view, None, None, t, &mut nav, &mut actions);
    } else if let Some(root) = &view.root {
        let focus_node = root.find(&view.focus).unwrap_or(&**root);
        let selected: Option<SpaceDetail> =
            ui.ctx().data(|m| m.get_temp(space_select_key(id)));
        let mut hits = TileHits::default();
        match &anim_snapshot {
            Some(a) => {
                let old = root.find(&a.from);
                match a.kind {
                    ZoomKind::Enter => {
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, map_r, depth, 1.0 - eased,
                                        false, view, map_r, map_min, None);
                        }
                        // 色块在窗格内部放大，子层级随矩形一起展开；
                        // 只有矩形太小时才会在状态机里退化成 Replace。
                        let target = anim::lerp_rect(
                            space_abs_rect(a.rect, map_min), map_r, eased);
                        paint_tiles(d, ui, p, focus_node, target, depth, eased,
                                    false, view, target, map_min, None);
                        p.rect_stroke(target, CornerRadius::ZERO,
                            Stroke::new(1.4_f32, anim::dim(t.accent, eased * 0.85)),
                            egui::StrokeKind::Inside);
                    }
                    ZoomKind::Exit => {
                        paint_tiles(d, ui, p, focus_node, map_r, depth, eased,
                                    false, view, map_r, map_min, None);
                        let child = anim::lerp_rect(
                            map_r, space_abs_rect(a.rect, map_min), eased);
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, child, depth, 1.0 - eased,
                                        false, view, child, map_min, None);
                        }
                        p.rect_stroke(child, CornerRadius::ZERO,
                            Stroke::new(1.4_f32, anim::dim(t.accent, (1.0 - eased) * 0.85)),
                            egui::StrokeKind::Inside);
                    }
                    ZoomKind::Replace => {
                        if let Some(on) = old {
                            paint_tiles(d, ui, p, on, map_r, depth, 1.0 - eased,
                                        false, view, map_r, map_min, None);
                        }
                        paint_tiles(d, ui, p, focus_node, map_r, depth, eased,
                                    false, view, map_r, map_min, None);
                    }
                }
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
            None => {
                hits = paint_tiles(d, ui, p, focus_node, map_r, depth, 1.0,
                                   true, view, map_r, map_min, selected.as_ref());
            }
        }
        if let Some(dt) = &hits.hover { draw_space_tooltip(d, p, main, dt); }
        if let Some(dt) = &hits.select {
            ui.ctx().data_mut(|m| m.insert_temp(space_select_key(id), dt.clone()));
        }
        if let Some((focus, lr)) = hits.drill {
            nav.pending = Some((focus.clone(), lr, ZoomKind::Enter));
            nav.rects.push((focus.clone(), lr));
            if nav.rects.len() > 64 { nav.rects.remove(0); }
            actions.push(Action::SpaceFocus { path: view.path.clone(), focus });
        }
        if keys.enter {
            let target = hits.hover.as_ref().or(selected.as_ref())
                .filter(|dt| dt.is_dir && !dt.name.starts_with("其他")).cloned();
            if let Some(dt) = target {
                let lr = dt.rect.filter(|r| r.width() >= SPACE_MIN_ZOOM_W
                    && r.height() >= SPACE_MIN_ZOOM_H);
                nav.pending = Some((dt.path.clone(), lr.unwrap_or(Rect::ZERO),
                    if lr.is_some() { ZoomKind::Enter } else { ZoomKind::Replace }));
                if let Some(r) = lr { nav.rects.push((dt.path.clone(), r)); }
                actions.push(Action::SpaceFocus { path: view.path.clone(), focus: dt.path });
            }
        }
        let fallback = SpaceDetail::from_node(focus_node, root.size.max(1));
        let shown = hits.hover.clone().or_else(|| selected.clone()).unwrap_or(fallback);
        draw_space_sidebar(d, ui, p, side, view, Some(focus_node),
                           Some(&shown), t, &mut nav, &mut actions);
    }

    // --- 状态栏 ------------------------------------------------------------
    p.rect_filled(foot, CornerRadius::ZERO, t.chrome);
    hline(p, foot.left(), foot.right(), foot.top() + 0.5, t.border);
    let (files, dirs, disk, size) = view.root.as_ref()
        .map(|r| (r.files, r.dirs, r.disk_size, r.size))
        .unwrap_or((0, 0, 0, 0));
    let slack = disk.saturating_sub(size);
    text(p, egui::pos2(foot.left() + 16.0, foot.center().y), Align2::LEFT_CENTER,
         &format!("{} 个文件 · {} 个文件夹 · 簇开销 {}", files, dirs,
                  crate::loader::format_size(slack)), 9.5, t.text_sub);
    let note = if view.progress.truncated { " · 已达扫描上限，结果按已读取部分统计" } else { "" };
    text(p, egui::pos2(foot.right() - 16.0, foot.center().y), Align2::RIGHT_CENTER,
         &format!("{}{note}", if view.progress.done { "扫描完成" } else { "扫描中" }),
         9.5, if view.progress.done { t.accent } else { t.text_faint });

    space_set_nav(ui.ctx(), id, nav);
    actions
}

fn draw_space_sidebar(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    view: &crate::app::SpaceView, focus: Option<&crate::space::SpaceNode>,
    detail: Option<&SpaceDetail>, t: Theme,
    nav: &mut SpaceNav, actions: &mut Vec<Action>,
) {
    let head = Rect::from_min_size(r.min, egui::vec2(r.width(), 34.0));
    p.rect_filled(head, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(head, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    text(p, egui::pos2(head.left() + 12.0, head.center().y), Align2::LEFT_CENTER,
         if focus.is_some() { "占用排行 · 清理参考" } else { "扫描进度" }, 11.5, t.text);
    // 表头始终是当前层级的合计，不随悬停色块跳动；实时数据放在下方卡片。
    let head_val = focus.map(|f| crate::loader::format_size(f.size))
        .unwrap_or_else(|| format!("{} 项", view.progress.entries));
    text(p, egui::pos2(head.right() - 12.0, head.center().y), Align2::RIGHT_CENTER,
         &head_val, 10.0, t.accent);

    let list = Rect::from_min_max(
        egui::pos2(r.left(), head.bottom() + 8.0),
        egui::pos2(r.right(), r.top() + 306.0));
    p.rect_filled(list, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(list, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let ip = p.with_clip_rect(list);
    let row_h = 34.0;
    let max_rows = ((list.height() - 16.0) / row_h).floor() as usize;
    let ranks = focus.map(|f| crate::space::largest(f, 24)).unwrap_or_default();
    let scroll_key = space_scroll_key(view.instance_id);
    let wheel = ui.ctx().input(|i| {
        let over = i.pointer.hover_pos().is_some_and(|q| list.contains(q));
        if over { i.smooth_scroll_delta.y } else { 0.0 }
    });
    let mut scroll: f32 = ui.ctx().data(|m| m.get_temp(scroll_key).unwrap_or(0.0));
    if wheel.abs() > 0.1 { scroll = (scroll + wheel / row_h * 0.35).max(0.0); }
    let max_scroll = ranks.len().saturating_sub(max_rows) as f32;
    scroll = scroll.min(max_scroll);
    ui.ctx().data_mut(|m| m.insert_temp(scroll_key, scroll));
    let start = scroll.floor() as usize;
    let max = ranks.first().map(|e| e.size).unwrap_or(1).max(1);
    for (k, e) in ranks.iter().skip(start).take(max_rows).enumerate() {
        let row = Rect::from_min_size(
            egui::pos2(list.left() + 8.0, list.top() + 8.0 + k as f32 * row_h),
            egui::vec2(list.width() - 16.0, row_h - 2.0));
        let resp = ui.interact(row, Id::new(("space-rank", view.instance_id, k)),
                               Sense::click());
        let hov = anim::fade(d.ctx, ("space-rank-h", view.instance_id, k),
                             resp.hovered(), anim::HOVER);
        if hov > 0.001 {
            ip.rect_filled(row, CornerRadius::same(4), anim::dim(t.control_hover, hov));
        }
        mono_icon(d, &ip, if e.is_dir { MonoIcon::FolderOpen } else { MonoIcon::Document },
            Rect::from_min_size(egui::pos2(row.left() + 4.0, row.top() + 5.0),
                                egui::vec2(14.0, 14.0)), t.accent);
        text(&ip, egui::pos2(row.left() + 24.0, row.top() + 10.0), Align2::LEFT_CENTER,
             &fit(&ip, &e.name, 10.0, row.width() - 100.0), 10.0, t.text);
        text(&ip, egui::pos2(row.right() - 4.0, row.top() + 10.0), Align2::RIGHT_CENTER,
             &crate::loader::format_size(e.size), 9.5, t.text_sub);
        let bar = Rect::from_min_size(
            egui::pos2(row.left() + 24.0, row.top() + 24.0),
            egui::vec2(row.width() - 28.0, 3.0));
        ip.rect_filled(bar, CornerRadius::same(1), t.divider);
        let w = bar.width() * (e.size as f32 / max as f32).clamp(0.02, 1.0);
        let bar_col = tile_base(&e.name, e.is_dir, 0, t.dark);
        ip.rect_filled(Rect::from_min_size(bar.min, egui::vec2(w, 3.0)),
                       CornerRadius::same(1), bar_col);
        if dclick(d.ctx, &resp) {
            if e.is_dir {
                actions.push(space_focus_replace(nav, view, e.path.clone()));
            } else {
                actions.push(Action::SpaceReveal { path: e.path.clone() });
            }
        }
    }
    if ranks.is_empty() {
        text(&ip, list.center(), Align2::CENTER_CENTER,
             if focus.is_some() { "该目录下没有可统计的文件" } else { "正在建立大小树…" },
             10.0, t.text_faint);
    }
    if max_scroll > 0.0 {
        let track = Rect::from_min_size(
            egui::pos2(list.right() - 5.0, list.top() + 4.0),
            egui::vec2(3.0, list.height() - 8.0));
        ip.rect_filled(track, CornerRadius::same(1), t.divider);
        let thumb_h = (track.height() * max_rows as f32 / ranks.len() as f32).max(20.0);
        let ty = track.top() + (track.height() - thumb_h) * (scroll / max_scroll);
        ip.rect_filled(Rect::from_min_size(egui::pos2(track.left(), ty),
                                           egui::vec2(3.0, thumb_h)),
                       CornerRadius::same(1), anim::dim(t.accent, 0.55));
    }

    // 详情卡片：数据来自悬停 / 选中色块，扫描中则来自实时进度。
    let card = Rect::from_min_max(
        egui::pos2(r.left(), list.bottom() + 10.0), egui::pos2(r.right(), r.bottom()));
    p.rect_filled(card, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(card, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let title = detail.map(|x| x.name.clone()).unwrap_or_else(|| "实时统计".into());
    text(p, egui::pos2(card.left() + 12.0, card.top() + 18.0), Align2::LEFT_CENTER,
         "空间构成", 11.5, t.text);
    text(p, egui::pos2(card.right() - 12.0, card.top() + 18.0), Align2::RIGHT_CENTER,
         &fit(p, &title, 10.0, card.width() * 0.56), 10.0, t.accent);
    hline(p, card.left() + 12.0, card.right() - 12.0, card.top() + 34.0, t.divider);
    let entries: Vec<(String, String)> = if let Some(dt) = detail {
        vec![
            ("逻辑数据".into(), crate::loader::format_size(dt.size)),
            ("实际占用".into(), crate::loader::format_size(dt.disk_size)),
            ("簇开销（可整理）".into(),
                crate::loader::format_size(dt.disk_size.saturating_sub(dt.size))),
            ("子项 / 文件".into(), format!("{} / {}", dt.children, dt.files)),
            ("占当前层".into(), format!("{:.1}%", dt.frac * 100.0)),
            ("类型".into(), if dt.is_dir { "文件夹".into() } else { "文件".into() }),
        ]
    } else {
        vec![
            ("已读取项目".into(), format!("{} 项", view.progress.entries)),
            ("逻辑数据".into(), crate::loader::format_size(view.progress.bytes)),
            ("当前位置".into(), view.progress.current.clone()),
            ("状态".into(), if view.progress.done { "扫描完成".into() } else { "正在扫描".into() }),
        ]
    };
    for (i, (k, v)) in entries.iter().enumerate() {
        let y = card.top() + 52.0 + i as f32 * 22.0;
        text(p, egui::pos2(card.left() + 12.0, y), Align2::LEFT_CENTER,
             k, 10.0, t.text_sub);
        text(p, egui::pos2(card.right() - 12.0, y), Align2::RIGHT_CENTER,
             &fit(p, v, 10.0, card.width() * 0.55), 10.0,
             if i == 2 { t.accent } else { t.text });
    }
    let open = Rect::from_min_size(
        egui::pos2(card.left() + 12.0, card.bottom() - 42.0),
        egui::vec2(card.width() - 24.0, 30.0));
    let reveal_path = detail.map(|x| x.path.clone()).unwrap_or_else(|| view.focus.clone());
    if space_button(d, ui, p, open, "在资源管理器中显示", MonoIcon::FolderOpen,
                    false, true, view.instance_id, "reveal") {
        actions.push(Action::SpaceReveal { path: reveal_path });
    }
}


#[cfg(test)]
mod permission_palette_tests {
    use super::*;

    #[test]
    fn every_icacls_label_maps_to_its_card_code() {
        assert_eq!(perm_code("完全控制"), "F");
        assert_eq!(perm_code("修改"), "M");
        assert_eq!(perm_code("读取和执行"), "RX");
        assert_eq!(perm_code("写入"), "W");
        assert_eq!(perm_code("常规读取/执行"), "RX");
        assert_eq!(perm_code("特殊权限"), "");
    }

    #[test]
    fn table_chip_matches_card_colour_for_both_label_and_code() {
        for (label, code, rgb) in PERM_PALETTE.iter() {
            let want = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
            assert_eq!(perm_color(label), want);
            assert_eq!(perm_color(code), want);
            assert_eq!(perm_color(perm_code(label)), want);
        }
    }
}

#[cfg(test)]
mod ops_window_tests {
    use super::*;

    /// 真实字体度量：裸 Painter 的文字宽度恒为 0，布局断言就失去意义了。
    /// 与 `settings_layout_tests` 走同一条路径（先装项目字体、再跑一帧）。
    fn legend_painter() -> Painter {
        let ctx = Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        Painter::new(ctx, egui::LayerId::background(),
                     Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(2000.0, 1000.0)))
    }

    #[test]
    fn eta_is_human_readable() {
        assert_eq!(fmt_eta(0.4), "即将完成");
        assert_eq!(fmt_eta(12.0), "剩余 12 秒");
        assert_eq!(fmt_eta(150.0), "剩余 2 分钟");
        assert_eq!(fmt_eta(7200.0), "剩余 2.0 小时");
        assert_eq!(fmt_eta(f32::NAN), "正在计算");
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn one_compact_window_size_pinned_to_the_block_rhythm() {
        // 只剩一个视图，两个高度常量必须一致，且总高比旧的 408 更紧凑。
        assert_eq!(OP_H_BAR, crate::theme::OP_H_SPEED);
        assert!(crate::theme::OP_H_SPEED >= 348.0, "紧凑但不能挤掉统计卡与曲线卡");
        assert!(OP_H_BAR < 408.0, "新窗口必须比旧窗口矮");
        // 固定节奏零冗余：内容区下端正好落在页脚上沿，不多不少。
        assert_eq!(OP_TITLE_H + OP_PAD_TOP + OP_BLOCKS.iter().sum::<f32>() + OP_FOOT_H,
                   OP_H_BAR);
        assert_eq!(op_content_bottom(), OP_H_BAR - OP_FOOT_H);
        assert_eq!(OP_BLOCKS.len(), 4, "概要/状态/统计/曲线，进度条块已删除");
        assert_eq!(OP_BLOCKS[3], op_chart_height() + OP_CHART_GAP);
        assert!(op_chart_height() > 96.0, "曲线卡要放得下图例与悬停浮层");
        assert!(OP_W < crate::theme::OPS_W, "新窗口必须比旧窗口窄");
    }

    #[test]
    fn legend_follows_the_configured_series_not_a_hard_coded_list() {
        let cfg = opchart::OpChartCfg::default();
        let legend = op_legend(&cfg);
        // 默认只看三条：图例集合就是配置里启用的那些序列，顺序按 Series::ALL。
        assert_eq!(legend.len(), cfg.active_count());
        assert_eq!(legend.len(), 3);
        for (i, s) in legend.iter().enumerate() {
            assert!(cfg.on(*s));
            assert_eq!(*s, opchart::Series::ALL[s.index()]);
            assert!(legend[..i].iter().all(|p| *p != *s), "图例不允许重复序列");
        }
        // 关掉全部 / 打开全部的极值也要跟着走，图例不能写死一份清单。
        let none = opchart::OpChartCfg { active: 0, colors: cfg.colors };
        assert!(op_legend(&none).is_empty());
        let all = opchart::OpChartCfg { active: 0xFF, colors: cfg.colors };
        assert_eq!(op_legend(&all).len(), opchart::Series::ALL.len());
    }

    #[test]
    fn curve_scale_gives_headroom_and_never_divides_by_zero() {
        assert!((op_norm_max(100.0) - 110.0).abs() < 0.001);
        assert_eq!(op_norm_max(0.0), 1.0, "峰值为 0 时按 1.0 兜底");
        assert_eq!(op_norm_max(f32::NAN), 1.0);
        assert_eq!(op_norm_max(-5.0), 1.0);
    }

    #[test]
    fn speed_series_reads_in_the_task_unit() {
        // 条目型任务（删除 / 新建 / 回收站）的速度是「项/s」，不能写成 B/s。
        assert_eq!(op_value_text(opchart::Series::Speed, OpUnit::Items, 150.0),
                   "150 项/s");
        assert_eq!(op_value_text(opchart::Series::Speed, OpUnit::Bytes, 4096.0),
                   opchart::fmt_value(opchart::Unit::Bytes, 4096.0));
        // 其余序列的量纲由 opchart 定义，不跟着任务单位走。
        assert_eq!(op_value_text(opchart::Series::Cpu, OpUnit::Items, 42.0),
                   opchart::fmt_value(opchart::Unit::Percent, 42.0));
        assert!(op_value_text(opchart::Series::DiskRead, OpUnit::Items, 1024.0)
                    .ends_with("/s"));
        assert!(op_value_text(opchart::Series::Ops, OpUnit::Bytes, 12.0)
                    .ends_with("项/s"));
    }

    #[test]
    fn legend_shows_the_peak_not_the_live_reading() {
        // 末端读数（20）与峰值（150）不同：图例必须报峰值，瞬时值留给统计卡。
        let cur = OpCurves {
            legend: vec![opchart::Series::Speed],
            trace: opchart::Trace::default(),
            peaks: vec![150.0],
            unit: OpUnit::Items,
            frac: 0.5,
            speed: 20.0,
        };
        assert_eq!(cur.speed, 20.0);
        assert_eq!(cur.legend_text(0, true), "150 项/s", "图例读峰值而不是瞬时值");
        // 暂停 / 取消 / 完成：峰值是单调统计量，停下依然有效，不能跟着瞬时
        // 读数一起消失——否则任务一结束全程峰值就再也看不到了。
        assert_eq!(cur.legend_text(0, false), "150 项/s（峰值）");
    }

    #[test]
    fn legend_never_creeps_into_the_title_at_worst_case_widths() {
        // 用真实字体度量（与 settings_layout_tests 同一条路径），不是估值。
        let p = legend_painter();
        let card = Rect::from_min_size(egui::pos2(0.0, 0.0),
                                       egui::vec2(OP_W, op_chart_height()));
        let title_w = width(&p, "全程曲线", 10.5);
        let title_right = card.left() + 12.0 + title_w;
        // 6 条全开 + 各种量纲下的最大宽度读数。
        let rows: Vec<(&str, String)> = opchart::Series::ALL.iter().map(|s| {
            (s.label(), match s.unit() {
                opchart::Unit::Bytes => "999.9 GB/s".to_owned(),
                opchart::Unit::Count => "999.9 万项/s".to_owned(),
                opchart::Unit::Percent => "100%（峰值）".to_owned(),
            })
        }).collect();
        let refs: Vec<(&str, &str)> = rows.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let lay = op_legend_layout(card, title_w, &refs, |s, size| width(&p, s, size));
        // 名称级、色点+读数级都装不下 6 条最宽的读数，必须再退到只画色点。
        assert_eq!(lay.mode, OpLegendMode::Dots,
                   "最宽读数下必须退化到色点级");
        assert_eq!(lay.xs.len(), 6, "色点级能放下 6 条，不该折叠");
        assert_eq!(lay.folded, 0);
        let left = lay.xs.first().copied().unwrap_or(f32::MAX);
        assert!(left >= lay.left_lim - 0.01,
                "图例左端 {left} 侵入了标题右边界 {}", lay.left_lim);
        assert!(left >= title_right, "图例必须整体落在标题右侧");
        assert_eq!(lay.left_lim, title_right + 8.0);

        // 极窄卡片：连色点都放不下时折叠出「⋯N」，但仍不越过硬下界。
        let narrow = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(150.0, 114.0));
        let lay2 = op_legend_layout(narrow, title_w, &refs, |s, size| width(&p, s, size));
        assert_eq!(lay2.mode, OpLegendMode::Dots);
        assert!(lay2.folded > 0, "放不下的尾部要折叠");
        assert_eq!(lay2.xs.len() + lay2.folded, 6);
        assert!(lay2.xs.first().copied().unwrap_or(f32::MAX) >= lay2.left_lim - 0.01);
        let tail = lay2.xs.last().copied().unwrap_or(0.0) + OP_LEGEND_DOT_W
                   + OP_LEGEND_FOLD_W;
        assert!(tail <= narrow.right() - 12.0 + 0.01, "折叠标记不能越出卡片");
    }

    #[test]
    fn curve_colour_never_snaps_when_the_palette_changes() {
        let ctx = Context::default();
        let mut cfg = opchart::OpChartCfg::default();
        let speed = opchart::Series::Speed;
        let before = op_series_color(&ctx, &cfg, 11, speed);
        assert_eq!(before, cfg.color(speed), "首帧直接落目标色");
        // 设置页换了一个槽位：换色的那一帧必须还是旧色（过渡起点），不能瞬变。
        cfg.colors[speed.index()] = 5;
        assert_ne!(cfg.color(speed), before);
        assert_eq!(op_series_color(&ctx, &cfg, 11, speed), before,
                   "配色改变的首帧必须仍返回旧色");
    }

    #[test]
    fn sample_rates_are_continuous_and_reset_on_pause() {
        let mut st = OpSampleState::default();
        // 首帧只对齐真值，没有速率。
        let (rate, ops, frac) = st.advance(1.0, 100, 200, 0, true);
        assert_eq!(rate, 0.0);
        assert_eq!(ops, 0.0);
        assert!((frac - 0.5).abs() < 1e-6);
        // 比例是连续量：真值不动时不会瞬间跳到别处，且始终在 0..1 内。
        let (_, _, frac) = st.advance(1.1, 100, 200, 0, true);
        assert!(frac >= 0.5 && frac <= 1.0);
        // 真值前进：位置跟着走，比例增加。
        let (_, _, frac2) = st.advance(1.6, 150, 200, 3, true);
        assert!(frac2 > 0.5, "真值前进后比例必须增加，实际 {frac2}");
        // 暂停：速率清零，位置直接对齐真值。
        let (rate, ops, frac) = st.advance(1.7, 150, 200, 3, false);
        assert_eq!(rate, 0.0);
        assert_eq!(ops, 0.0);
        assert!((frac - 0.75).abs() < 1e-6);
    }

    #[test]
    fn item_jobs_are_formatted_as_items_not_bytes() {
        assert_eq!(fmt_amount(120, OpUnit::Items), "120 项");
        assert_eq!(fmt_amount(352, OpUnit::Items), "352 项");
        assert_eq!(fmt_rate(66.0, OpUnit::Items), "66 项/s");
        // 字节型任务仍走文件大小格式，不能把两者混用。
        assert!(fmt_amount(4096, OpUnit::Bytes).contains("K"));
        assert!(fmt_rate(4096.0, OpUnit::Bytes).ends_with("/s"));
        // 统计卡与曲线图例必须用同一套数字写法，不能各写一份阈值。
        assert_eq!(fmt_rate(4096.0, OpUnit::Bytes),
                   opchart::fmt_value(opchart::Unit::Bytes, 4096.0));
        assert_eq!(fmt_rate(9000.0, OpUnit::Items),
                   opchart::fmt_value(opchart::Unit::Count, 9000.0));
    }

    /// 超大任务的分母可能是几百 GB：1 位小数会让百分比长时间停在 0.0%。
    #[test]
    fn percent_keeps_two_decimals_below_one() {
        assert_eq!(fmt_pct(0.0), "0.00%");
        assert_eq!(fmt_pct(0.0004), "0.04%");
        assert_eq!(fmt_pct(0.0099), "0.99%");
        assert_eq!(fmt_pct(0.01), "1.0%");
        assert_eq!(fmt_pct(0.704), "70.4%");
        assert_eq!(fmt_pct(1.0), "100.0%");
        assert_eq!(fmt_pct(1.4), "100.0%", "越界值必须夹紧");
    }

    #[test]
    fn eta_text_stops_saying_calculating() {
        assert_eq!(op_eta(0.5, 232.0, 0.0, false, false, false), "正在计算");
        assert_eq!(op_eta(3.0, 232.0, 0.0, false, false, false), "等待中");
        assert_eq!(op_eta(3.0, 232.0, 12.0, false, false, false), "剩余 19 秒");
        assert_eq!(op_eta(3.0, 0.0, 12.0, false, true, false), "已暂停");
        assert_eq!(op_eta(3.0, 0.0, 12.0, false, false, true), "正在停止");
        assert_eq!(op_eta(3.0, 0.0, 12.0, true, false, true), "已取消");
        assert_eq!(op_eta(3.0, 0.0, 12.0, true, false, false), "已完成");
        assert_eq!(fmt_eta_short(19.3), "19 秒");
    }

    #[test]
    fn failed_operations_never_claim_completion() {
        assert!(op_failed(Some("拒绝访问"), false));
        assert!(!op_failed(Some("__ZENFILE_CANCELLED__"), true));
        assert!(!op_failed(None, false));
        assert_eq!(op_heading("新建", false, true, Some("拒绝访问")), "新建失败");
        assert_eq!(op_status(Some("拒绝访问"), false, false, true, false), "操作失败");
        assert_eq!(op_heading("复制", true, true, Some("拒绝访问")), "已取消");
        assert_eq!(op_status(Some("拒绝访问"), true, false, true, false), "已取消，已处理的部分不会回滚");
        assert_eq!(op_heading("复制", false, true, None), "复制完成");
        assert_eq!(op_status(None, false, false, true, false), "已完成");
    }

    // 「暂停不产点 / 无进度不推进」的采样语义已由 opchart::record 自身的
    // 单测覆盖，这里不再复制一份实现细节。

    #[test]
    fn content_blocks_never_overlap_the_footer() {
        let footer_top = OP_H_BAR - OP_FOOT_H;
        assert!(op_content_bottom() <= footer_top,
                "content ends at {}, footer starts at {}", op_content_bottom(), footer_top);
        assert!(crate::theme::OP_H_SPEED - OP_FOOT_H >= op_content_bottom());
        // 最后一个块不含进度条：曲线卡吃掉「去掉页脚后」的全部剩余高度。
        assert_eq!(OP_BLOCKS.len(), 4);
    }

    /// 回收站操作复用复制/移动那张进度卡片，动词必须正确映射。
    #[test]
    fn recycle_jobs_share_the_transfer_window_verbs() {
        assert_eq!(op_verb(OpKind::RecyclePurge).0, "删除");
        assert_eq!(op_verb(OpKind::RecycleEmpty).0, "删除");
        assert_eq!(op_verb(OpKind::RecycleRestore).0, "还原");
        assert_eq!(op_verb(OpKind::Copy).0, "复制");
        assert_eq!(op_verb(OpKind::Download).0, "下载");
    }
}

#[cfg(test)]
mod format_dropdown_tests {
    use super::*;

    #[test]
    fn opening_one_dropdown_closes_the_other_and_closing_clears_both() {
        let ctx = Context::default();
        fmt_dd_set(&ctx, 7, Some("fs"));
        assert_eq!(fmt_dd_active(&ctx, 7), Some("fs"));
        fmt_dd_set(&ctx, 7, Some("unit"));
        assert_eq!(fmt_dd_active(&ctx, 7), Some("unit"));
        assert!(!fmt_dd_is_open(&ctx, "fs", 7));
        fmt_dd_set(&ctx, 7, None);
        assert_eq!(fmt_dd_active(&ctx, 7), None);
        assert_eq!(fmt_dd_last(&ctx, 7).as_deref(), Some("unit"));
    }

    #[test]
    fn bottom_close_button_no_longer_shares_the_titlebar_close_id() {
        assert_ne!(did("fmtwiz", "close"), did("fmtwiz", "close-text"));
    }
}

#[cfg(test)]
mod space_zoom_tests {
    use super::*;

    #[test]
    fn zoom_rect_is_pane_local_and_round_trips() {
        let min = egui::pos2(100.0, 200.0);
        let local = Rect::from_min_size(egui::pos2(30.0, 40.0), egui::vec2(120.0, 80.0));
        let abs = space_abs_rect(local, min);
        assert_eq!(abs.min, egui::pos2(130.0, 240.0));
        let back = Rect::from_min_size(
            egui::pos2(abs.min.x - min.x, abs.min.y - min.y), abs.size());
        assert_eq!(back, local);
    }

    #[test]
    fn only_small_tiles_fall_back_to_a_whole_pane_replace() {
        let small = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 60.0));
        assert!(small.width() < SPACE_MIN_ZOOM_W || small.height() < SPACE_MIN_ZOOM_H);
        let big = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0));
        assert!(big.width() >= SPACE_MIN_ZOOM_W && big.height() >= SPACE_MIN_ZOOM_H);
    }

    #[test]
    fn tile_palette_is_stable_and_separates_categories() {
        assert_eq!(tile_base("a", true, 0, true), tile_base("a", true, 0, true));
        assert_ne!(tile_base("x.png", false, 0, true), tile_base("x.mp4", false, 0, true));
        assert_ne!(tile_base("a", true, 0, true), tile_base("a", false, 0, true));
    }
}

#[cfg(test)]
mod disk_info_card_tests {
    use super::*;

    fn info(form: Option<&str>, speed: Option<u32>) -> crate::diskinfo::DiskInfo {
        crate::diskinfo::DiskInfo {
            media: "SSD",
            channel: "PCIe 4.0 ×4 · NVMe".into(),
            form: form.map(|s| s.to_owned()),
            link: "直连".into(),
            seq_read_mbps: speed,
            capacity: 954 * 1024 * 1024 * 1024,
            evidence: vec![],
        }
    }

    #[test]
    fn disk_chip_specs_cover_all_six_categories() {
        let specs = disk_chip_specs(&info(None, Some(3120)));
        assert_eq!(specs.len(), DISK_CHIP_COUNT);
        let kinds: Vec<_> = specs.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [
            DiskChipKind::Media,
            DiskChipKind::Channel,
            DiskChipKind::Form,
            DiskChipKind::Link,
            DiskChipKind::Speed,
            DiskChipKind::Capacity,
        ]);
        assert_eq!(specs[0].value, "SSD");
        assert_eq!(specs[1].value, "PCIe 4.0 ×4 · NVMe");
        assert_eq!(specs[2].value, "无法自动识别");
        assert_eq!(specs[3].value, "直连");
        assert_eq!(specs[4].value, "3120 MB/s");
        assert_eq!(specs[5].value, crate::loader::format_size(954 * 1024 * 1024 * 1024));
    }

    #[test]
    fn disk_chip_colors_are_stable_and_unique_per_category() {
        let kinds = [
            DiskChipKind::Media,
            DiskChipKind::Channel,
            DiskChipKind::Form,
            DiskChipKind::Link,
            DiskChipKind::Speed,
            DiskChipKind::Capacity,
        ];
        let mut seen = std::collections::HashSet::new();
        for kind in kinds {
            assert_eq!(disk_chip_rgb(kind), disk_chip_rgb(kind));
            assert!(seen.insert(disk_chip_rgb(kind)), "{kind:?} must own one colour");
        }
    }

    #[test]
    fn disk_chip_layout_is_single_row() {
        let card = Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(520.0, DISK_CARD_H));
        let row = disk_chip_row(card);
        let (xs, content_w) = disk_chip_xs(DISK_CHIP_COUNT);
        assert!(card.contains_rect(row));
        assert_eq!(row.height(), DISK_CHIP_H);
        assert_eq!(xs.len(), DISK_CHIP_COUNT);
        assert!(xs.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(content_w,
                   DISK_CHIP_COUNT as f32 * DISK_CHIP_W
                   + (DISK_CHIP_COUNT - 1) as f32 * DISK_CHIP_GAP);
    }

    #[test]
    fn marquee_scrolls_slowly_only_when_content_overflows() {
        let (_, content_w) = disk_chip_xs(DISK_CHIP_COUNT);
        assert_eq!(disk_marquee_offset(10.0, 200.0, 480.0), 0.0);
        let off = disk_marquee_offset(5.0, content_w, 480.0);
        assert_eq!(off, 5.0 * DISK_SCROLL_SPEED);
        // 首尾副本必须无缝：多走一个循环长度后偏移应回到同一点。
        let cycle_s = (content_w + DISK_CHIP_GAP) as f64 / DISK_SCROLL_SPEED as f64;
        let wrapped = disk_marquee_offset(100.0 + cycle_s, content_w, 480.0);
        assert!((wrapped - disk_marquee_offset(100.0, content_w, 480.0)).abs() < 0.01);
    }
}
