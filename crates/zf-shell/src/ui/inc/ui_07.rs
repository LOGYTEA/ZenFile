/// 「真菜单」的 4×2 快捷格预览（不可交互，仅展示真实外观）。
fn draw_quick_grid_preview(d: &mut Draw, p: &Painter, t: Theme, r: Rect, alpha: f32) {
    let cells = [
        (MonoIcon::Open, "打开"), (MonoIcon::Refresh, "刷新"),
        (MonoIcon::Rename, "重命名"), (MonoIcon::Info, "属性"),
        (MonoIcon::Copy, "复制"), (MonoIcon::Cut, "剪切"),
        (MonoIcon::Delete, "删除"), (MonoIcon::Paste, "粘贴"),
    ];
    let cols = 4usize;
    let cell_w = r.width() / cols as f32;
    let cell_h = r.height() / 2.0;
    for (i, (icon, label)) in cells.iter().enumerate() {
        let ci = i % cols; let ri = i / cols;
        let cr = Rect::from_min_size(
            egui::pos2(r.left() + ci as f32 * cell_w, r.top() + ri as f32 * cell_h),
            egui::vec2(cell_w, cell_h));
        mono_icon(d, p, *icon,
            Rect::from_min_size(egui::pos2(cr.center().x - 10.0, cr.top() + 5.0),
                                egui::vec2(20.0, 20.0)), anim::dim(t.text, alpha));
        text(p, egui::pos2(cr.center().x, cr.bottom() - 9.0), Align2::CENTER_CENTER,
             label, 10.5, anim::dim(t.text_sub, alpha));
    }
}

struct ShortcutLayout {
    reset: Rect,
    list: Rect,
    track: Rect,
    col_w: f32,
    rows_per_col: usize,
    row_h: f32,
    content_h: f32,
}

/// 快捷键页的表头、双列列表与滚动条槽位必须互斥：旧版两列铺满 `cw`，后画
/// 的行卡片会盖住先画的滚动条；复位按钮又和第一行重叠。这里统一计算几何。
fn shortcut_layout(cx: f32, cw: f32, cy: f32, avail_h: f32) -> ShortcutLayout {
    const HEADER_H: f32 = 58.0;
    const ROW_H: f32 = 54.0;
    const ROW_GAP: f32 = 6.0;
    const GUTTER: f32 = SCROLL_GUTTER + 8.0;
    let list_top = cy + HEADER_H;
    let list_h = (avail_h - HEADER_H).clamp(200.0, 620.0);
    let list_w = (cw - GUTTER).max(240.0);
    let rows_per_col = Cmd::ALL.len().div_ceil(2);
    ShortcutLayout {
        reset: Rect::from_min_size(egui::pos2(cx + cw - 106.0, cy + 22.0),
                                   egui::vec2(94.0, 26.0)),
        list: Rect::from_min_size(egui::pos2(cx, list_top), egui::vec2(list_w, list_h)),
        track: Rect::from_min_size(
            egui::pos2(cx + cw - SCROLL_GUTTER - 4.0, list_top),
            egui::vec2(4.0, list_h)),
        col_w: (list_w - 12.0) / 2.0,
        rows_per_col,
        row_h: ROW_H,
        content_h: rows_per_col as f32 * (ROW_H + ROW_GAP),
    }
}

/// 把 Ctrl / Shift / T 这类组合拆成彼此独立、右对齐的键帽。宽度按项目字体
/// 实测，并按可用宽度等比收紧，避免四个修饰键的长组合顶到左侧标题。
fn shortcut_key_rects(
    p: &Painter, parts: &[String], right: f32, cy: f32, max_w: f32,
) -> Vec<Rect> {
    if parts.is_empty() { return Vec::new(); }
    const GAP: f32 = 4.0;
    const H: f32 = 18.0;
    let mut widths: Vec<f32> = parts.iter()
        .map(|s| (width(p, s, 10.0) + 12.0).clamp(20.0, 56.0))
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32;
    if total > max_w {
        let scale = max_w / total;
        for w in &mut widths { *w = (*w * scale).max(16.0); }
    }
    let total: f32 = widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32;
    let mut x = right - total;
    widths.into_iter().map(|w| {
        let r = Rect::from_min_size(egui::pos2(x, cy - H * 0.5), egui::vec2(w, H));
        x += w + GAP;
        r
    }).collect()
}

fn draw_shortcuts_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    let t = d.theme;
    let err = d.shortcut_error;
    let hint = if err.is_empty() {
        "单击右侧按键框后按下新组合键  ·  Esc 取消  ·  Backspace 清除该绑定".to_string()
    } else {
        err.to_string()
    };
    text(p, egui::pos2(cx, cy + 8.0), Align2::LEFT_CENTER, &hint, 11.0,
         if err.is_empty() { t.text_sub } else { Color32::from_rgb(0xF1, 0x70, 0x7B) });

    // 表头、双列列表与滚动条槽位统一计算，避免行卡片覆盖恢复默认/滚动条。
    let layout = shortcut_layout(cx, cw, cy, avail_h);
    let list_top = layout.list.top();
    let list_h = layout.list.height();
    let col_w = layout.col_w;
    let rows_per_col = layout.rows_per_col;
    let row_h = layout.row_h;
    let content_h = layout.content_h;
    let max_scroll = (content_h - list_h).max(0.0);

    // 顶部标题行（不再画整卡外框）。
    mono_icon(d, p, MonoIcon::Keyboard,
              Rect::from_min_size(egui::pos2(cx + 2.0, cy + 26.0),
                                  egui::vec2(18.0, 18.0)), t.text_sub);
    text(p, egui::pos2(cx + 28.0, cy + 35.0), Align2::LEFT_CENTER,
         "键盘快捷键", 12.5, t.text);
    let reset_r = layout.reset;
    let rr = ui.interact(reset_r, ui.id().with("sc-reset"), Sense::click());
    let rh = anim::fade(d.ctx, "sc-reset-h", rr.hovered(), anim::HOVER);
    p.rect_filled(reset_r, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.accent, 0.20 * rh));
    p.rect_stroke(reset_r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    text(p, reset_r.center(), Align2::CENTER_CENTER, "恢复默认", 11.0, t.text);
    if released_r(d, &rr) { emit(d, Action::ResetShortcuts); }

    let (wheel, pointer, ctrl) = d.ctx.input(|i| {
        (i.smooth_scroll_delta.y, i.pointer.latest_pos(), i.modifiers.ctrl)
    });
    let list_rect = layout.list;
    let wheel_rect = Rect::from_min_size(egui::pos2(cx, list_top),
                                         egui::vec2(cw, list_h));
    if !ctrl && pointer.is_some_and(|q| wheel_rect.contains(q)) && wheel.abs() > 0.01 {
        d.press.settings_scroll = (d.press.settings_scroll - wheel)
            .clamp(0.0, max_scroll);
        d.ctx.input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
            i.raw_scroll_delta.y = 0.0;
        });
    }
    let scroll = d.press.settings_scroll.min(max_scroll);
    let lp = p.with_clip_rect(list_rect);

    for (k, cmd) in Cmd::ALL.iter().enumerate() {
        let col = k / rows_per_col;
        let row = k % rows_per_col;
        let ry = list_top + row as f32 * (row_h + 6.0) - scroll;
        if ry + row_h < list_top || ry > list_top + list_h { continue; }
        let rx = cx + col as f32 * (col_w + 12.0);
        let rr = Rect::from_min_size(egui::pos2(rx, ry), egui::vec2(col_w, row_h));
        let capturing = d.shortcut_capture == Some(k);

        // 每一个快捷键自己一个外框。
        lp.rect_filled(rr, CornerRadius::same(7),
                       anim::mix(t.control_bg, t.chrome, 0.35));
        lp.rect_stroke(rr, CornerRadius::same(7),
                       Stroke::new(1.0_f32, if capturing { switch_on(t) }
                                           else { t.control_border }),
                       egui::StrokeKind::Inside);

        text(&lp, egui::pos2(rr.left() + 12.0, rr.center().y - 9.0), Align2::LEFT_CENTER,
             cmd.label(), 11.5, t.text);
        text(&lp, egui::pos2(rr.left() + 12.0, rr.center().y + 9.0), Align2::LEFT_CENTER,
             cmd.group(), 9.5, t.text_faint);

        // 读取结构化绑定而不是拆分 label：'+' 本身也可能是主键。
        let parts = if capturing { Vec::new() } else {
            d.shortcuts.get(*cmd).map(|b| b.parts()).unwrap_or_default()
        };
        let key_right = rr.right() - 10.0;
        let key_rects = shortcut_key_rects(
            &lp, &parts, key_right, rr.center().y, (rr.width() * 0.42).clamp(120.0, 180.0));
        let hit = if let (Some(first), Some(last)) = (key_rects.first(), key_rects.last()) {
            Rect::from_min_max(
                egui::pos2(first.left() - 6.0, rr.center().y - 13.0),
                egui::pos2(last.right() + 6.0, rr.center().y + 13.0))
        } else {
            Rect::from_center_size(
                egui::pos2(key_right - 58.0, rr.center().y), egui::vec2(116.0, 26.0))
        };
        let cr = ui.interact(hit, ui.id().with(("sc-chip", k)), Sense::click());
        let ch = anim::fade(d.ctx, ("sc-chip-h", k), cr.hovered() && !capturing, anim::HOVER);
        let pulse = if capturing {
            0.5 + 0.5 * (d.ctx.input(|i| i.time * 4.0).sin() as f32)
        } else { 0.0 };

        if parts.is_empty() {
            let pill = hit;
            let shown = if capturing { "请按组合键…" } else { "未设置" };
            let bg = if capturing {
                anim::mix(t.control_bg, switch_on(t), 0.22 + pulse * 0.16)
            } else { anim::mix(t.control_bg, t.accent, 0.20 * ch) };
            lp.rect_filled(pill, CornerRadius::same(5), bg);
            lp.rect_stroke(pill, CornerRadius::same(5),
                           Stroke::new(1.0_f32, if capturing { switch_on(t) }
                                               else { t.control_border }),
                           egui::StrokeKind::Inside);
            text(&lp, pill.center(), Align2::CENTER_CENTER, shown, 10.5,
                 if capturing { t.accent } else { t.text_faint });
        } else {
            for (part, br) in parts.iter().zip(key_rects.iter()) {
                let bg = anim::mix(t.control_bg, t.accent, 0.20 * ch);
                lp.rect_filled(*br, CornerRadius::same(4), bg);
                lp.rect_stroke(*br, CornerRadius::same(4),
                               Stroke::new(1.0_f32, t.control_border),
                               egui::StrokeKind::Inside);
                text(&lp, br.center(), Align2::CENTER_CENTER,
                     &fit(&lp, part, 10.0, br.width() - 6.0), 10.0, t.text);
            }
        }
        if released_r(d, &cr) { emit(d, Action::CaptureShortcut(Some(k))); }
    }

    // 滚动条最后绘制，且轨道位于双列列表右侧的独立槽位中；行卡片不会再盖住它。
    if max_scroll > 0.5 {
        let track = layout.track;
        p.rect_filled(track, CornerRadius::same(2), t.divider);
        let thumb_h = (list_h * list_h / content_h).max(26.0).min(list_h);
        let frac = scroll / max_scroll;
        let thumb = Rect::from_min_size(
            egui::pos2(track.left(), list_top + (list_h - thumb_h) * frac),
            egui::vec2(4.0, thumb_h));
        p.rect_filled(thumb, CornerRadius::same(2), switch_on(t));
        let sb = ui.interact(track, ui.id().with("sc-scrollbar"), Sense::click_and_drag());
        if sb.dragged() {
            if let Some(q) = pointer {
                let f = ((q.y - list_top - thumb_h * 0.5) / (list_h - thumb_h)).clamp(0.0, 1.0);
                d.press.settings_scroll = f * max_scroll;
            }
        }
    }
}

fn delay_action(action: &Action, value: u16) -> Action {
    match action {
        Action::SetHoverDelay(_) => Action::SetHoverDelay(value),
        Action::SetRenameClickDelay(_) => Action::SetRenameClickDelay(value),
        _ => unreachable!("delay row must carry a delay action"),
    }
}

/// 设置项的一行。声明式描述让「布局计算」与「实际绘制」共用同一套规则，
/// 滚动区域因此能精确知道内容总高，不需要再测量一遍。
enum SetRow {
    Toggle {
        icon: MonoIcon, label: &'static str, desc: &'static str,
        on: bool, action: Action,
    },
    Info { icon: MonoIcon, label: &'static str, desc: &'static str, value: String },
    /// 只读状态行，但右侧文字按 `ok` 用强调色/警告色，并在状态切换时淡入。
    /// 设置项之间常常有「这个开关在什么条件下才有可见效果」的依赖，靠它
    /// 把当前组合的真实结果直接写在页面上，而不是让用户自己猜。
    Status {
        icon: MonoIcon, label: &'static str, desc: &'static str,
        value: String, ok: bool,
    },
    /// 右侧是一个真正可点的动作按钮，而不是只读文字。
    Action {
        icon: MonoIcon, label: &'static str, desc: String,
        value: String, action: Action,
    },
    Choice {
        icon: MonoIcon, label: &'static str, desc: &'static str,
        options: Vec<(&'static str, bool, Action)>,
    },
    /// 列布局修改范围下拉：当前目录 / 全局。
    ColumnScope {
        icon: MonoIcon, label: &'static str, desc: &'static str, scope: u8,
    },
    /// 毫秒级时间条：一条可拖动/点击的轨道，不是下拉菜单。
    Delay {
        icon: MonoIcon,
        label: &'static str,
        desc: &'static str,
        ms: u16,
        min_ms: u16,
        max_ms: u16,
        action: Action,
    },
    Zoom,
    /// 「新建」菜单最大高度：一条大胶囊滑块，按屏幕高度百分比设置。
    MenuHeight { pct: u8 },
    Material { for_menu: bool },
    Background,
    Layout,
    Shortcuts,
    /// 右键菜单自定义：逐项显隐 + 排序 + 恢复默认的整块编辑页。
    ContextMenu,
    /// 文件操作窗的一条指标曲线：左侧色块（点一下换色）+ 右侧开关。
    ///
    /// 只存序列下标，颜色与开关状态每帧从 `d.cfg.op_chart` 现读：若把颜色
    /// 快照进行里，用户点完色块的那一帧画的还是旧颜色，要等下一帧才更新，
    /// 视觉上就是「点了没反应」。数据驱动反而少一次同步。
    /// 视觉上跟 Toggle 行是同一类「开关卡片」，所以高度取默认的 54、
    /// 跨度占一列，栅格与隔壁的开关行严格对齐。
    Series { idx: u8 },
}

impl SetRow {
    /// 大卡片 / 蓝图 / 快捷键表格自己就是整块画布，不能拆列。
    fn full_width(&self) -> bool {
        matches!(self, SetRow::Zoom | SetRow::MenuHeight { .. } | SetRow::Material { .. }
            | SetRow::Background | SetRow::Layout | SetRow::Shortcuts
            | SetRow::ContextMenu)
    }

    /// 每个普通项固定占一列，一行三个；文字放行内截断，不再扩列或独占整行。
    /// 只有材质 / 背景 / 布局 / 快捷键 / 缩放这些大画布才占满整行。
    fn span(&self, cols: usize, _unit: f32, _gap: f32, _p: &Painter) -> usize {
        if self.full_width() { cols.max(1) } else { 1 }
    }

    fn height(&self) -> f32 {
        match self {
            SetRow::Material { .. } => 156.0,
            SetRow::Background => 142.0,
            SetRow::Layout => 560.0,
            SetRow::MenuHeight { .. } => 76.0,
            SetRow::Shortcuts => 0.0, // 由外层按可视高度决定
            // 右键菜单编辑页：每套菜单一张卡片（标题 34 + 每行 38 + 收尾 6）+
            // 卡间距 16，外加顶部说明行。外层滚动区据此容纳整页。
            SetRow::ContextMenu => crate::contextmenu::page_height(),
            _ => 54.0,
        }
    }
}

impl SetRow {
    /// 搜索用：取这一行的标题与说明。
    fn search_text(&self) -> (String, String) {        match self {
            SetRow::Toggle { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Info { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Status { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Action { label, desc, .. } => (label.to_string(), desc.clone()),
            SetRow::Choice { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::ColumnScope { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Delay { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Zoom => ("缩放比例".into(), "手动视图缩放".into()),
            SetRow::MenuHeight { .. } => (
                "新建菜单最大高度".into(),
                "按屏幕高度百分比限制新建菜单，超出后滚动".into()),
            SetRow::Material { for_menu } => (
                if *for_menu { "菜单材质".into() } else { "窗口材质".into() },
                "模糊效果与材质选择".into()),
            SetRow::Background => ("背景图".into(), "自定义窗口背景".into()),
            SetRow::Layout => ("窗格布局".into(), "拖拽调整窗格与工具栏".into()),
            SetRow::Shortcuts => ("快捷键".into(), "查看、录制与重置组合键".into()),
            SetRow::ContextMenu => ("右键菜单".into(), "调整顺序与显隐".into()),
            SetRow::Series { idx } => match crate::opchart::Series::from_index(*idx as usize) {
                Some(s) => (s.label().to_string(), s.hint().to_string()),
                // 越界下标不该出现在这里（settings_groups_full 只按
                // Series::ALL 生成），但搜索框不能因为一个坏下标就崩。
                None => ("曲线".into(), "指标曲线".into()),
            },
        }
    }
}

struct SetGroup {
    title: &'static str,
    desc: &'static str,
    icon: MonoIcon,
    rows: Vec<SetRow>,
    /// 自定义大卡片自带表头，分组不再画外层卡片。
    bare: bool,
}

impl SetGroup {
    fn new(title: &'static str, desc: &'static str, icon: MonoIcon,
           rows: Vec<SetRow>) -> Self {
        SetGroup { title, desc, icon, rows, bare: false }
    }
    fn bare(rows: Vec<SetRow>) -> Self {
        SetGroup { title: "", desc: "", icon: MonoIcon::Apps, rows, bare: true }
    }
    fn height(&self, cols: usize, view_h: f32, w: f32, p: &Painter) -> f32 {
        let head = if self.bare { 0.0 } else { 44.0 };
        let pad = if self.bare { 0.0 } else { 10.0 };
        let (_, body) = layout_rows(&self.rows, cols, 0.0, 0.0, w, 8.0, view_h, p);
        head + body + pad
    }
}

/// 把若干行按列宽打包成矩形。每行高度取该行中最高的一项，返回的第二个
/// 值是内容区总高度（相对传入的 y）。跨度按实际文字和控件宽度决定：普通项
/// 先占一列，放不下才扩一列，只有大画布才占满整行。
fn layout_rows(
    rows: &[SetRow], cols: usize, x: f32, y: f32, w: f32, gap: f32, view_h: f32,
    p: &Painter,
) -> (Vec<Rect>, f32) {
    let unit = (w - (cols - 1) as f32 * gap) / cols as f32;
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut used = 0usize;
    for (i, row) in rows.iter().enumerate() {
        let s = row.span(cols, unit, gap, p).clamp(1, cols);
        if used + s > cols && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push(i);
        used += s;
        if used >= cols {
            lines.push(std::mem::take(&mut cur));
            used = 0;
        }
    }
    if !cur.is_empty() { lines.push(cur); }
    let mut rects = vec![Rect::ZERO; rows.len()];
    let mut cy = y;
    for line in lines {
        let lh = line.iter().map(|i| {
            let h = rows[*i].height();
            if h <= 0.0 { (view_h - 40.0).max(320.0) } else { h }
        }).fold(0.0, f32::max);
        let mut col = 0usize;
        for i in line {
            let s = rows[i].span(cols, unit, gap, p).clamp(1, cols);
            let rw = s as f32 * unit + (s - 1) as f32 * gap;
            rects[i] = Rect::from_min_size(
                egui::pos2(x + col as f32 * (unit + gap), cy),
                egui::vec2(rw, lh));
            col += s;
        }
        cy += lh + gap;
    }
    (rects, (cy - y - gap).max(0.0))
}

fn draw_zoom_row(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect) {
    let t = d.theme;
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0),
                                 egui::vec2(20.0, 20.0));
    mono_icon(d, p, MonoIcon::View, ir, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         "界面缩放", 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         "同步作用于行高、图标与字号；Ctrl+滚轮亦可", 10.5, t.text_sub);
    let z = d.cfg.zoom;
    let by = r.center().y - 14.0;
    for (i, (label, delta)) in [("−", -0.1), ("+", 0.1)].iter().enumerate() {
        let br = Rect::from_min_size(
            egui::pos2(r.right() - 166.0 + i as f32 * 130.0, by),
            egui::vec2(30.0, 28.0));
        let resp = ui.interact(br, ui.id().with(("set-zoom", i)), Sense::click());
        let zh = anim::fade(d.ctx, ("set-zoom-h", i), resp.hovered(), anim::HOVER);
        p.rect_filled(br, CornerRadius::same(6),
                      anim::mix(t.control_bg, t.accent, 0.20 * zh));
        p.rect_stroke(br, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        text(p, br.center(), Align2::CENTER_CENTER, label, 15.0, t.text);
        if released_r(d, &resp) { emit(d, Action::SetZoom(z + delta)); }
    }
    text(p, egui::pos2(r.right() - 101.0, r.center().y), Align2::CENTER_CENTER,
         &format!("{}%", (z * 100.0).round() as i32), 12.0, t.text);
}

/// 大胶囊滑块：轨道和拇指都比毫秒行粗一圈，拖起来不费劲。
fn draw_menu_height_row(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, pct: u8) {
    let t = d.theme;
    let pct = pct.clamp(MENU_HEIGHT_PCT_MIN, MENU_HEIGHT_PCT_MAX);
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0),
                                 egui::vec2(20.0, 20.0));
    mono_icon(d, p, MonoIcon::View, ir, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.top() + 20.0), Align2::LEFT_CENTER,
         "新建菜单最大高度", 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.top() + 38.0), Align2::LEFT_CENTER,
         "按屏幕高度自适应，超出部分滚动", 10.5, t.text_sub);

    let track = Rect::from_min_size(
        egui::pos2(r.left() + 46.0, r.bottom() - 19.0),
        egui::vec2((r.width() - 46.0 - 86.0).max(80.0), 12.0));
    let resp = ui.interact(track.expand2(egui::vec2(8.0, 16.0)),
                           ui.id().with("set-menu-height"), Sense::click_and_drag());
    let frac = (pct - MENU_HEIGHT_PCT_MIN) as f32
        / (MENU_HEIGHT_PCT_MAX - MENU_HEIGHT_PCT_MIN) as f32;
    p.rect_filled(track, CornerRadius::same(6), t.control_border);
    p.rect_filled(
        Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
        CornerRadius::same(6), t.accent);
    let thumb_x = track.left() + track.width() * frac;
    p.circle_filled(egui::pos2(thumb_x, track.center().y), 13.0, t.accent);
    p.circle_stroke(egui::pos2(thumb_x, track.center().y), 13.0,
                    Stroke::new(1.0_f32, t.on_accent));
    text(p, egui::pos2(r.right() - 14.0, track.center().y), Align2::RIGHT_CENTER,
         &format!("{pct}%"), 12.0, t.text);
    if (resp.clicked() || resp.dragged()) && layer_topmost(ui, track) {
        if let Some(q) = resp.interact_pointer_pos() {
            let f = ((q.x - track.left()) / track.width()).clamp(0.0, 1.0);
            let value = MENU_HEIGHT_PCT_MIN as f32
                + f * (MENU_HEIGHT_PCT_MAX - MENU_HEIGHT_PCT_MIN) as f32;
            emit(d, Action::SetMenuMaxHeight(value.round() as u8));
        }
    }
}

fn draw_set_row(d: &mut Draw, ui: &mut Ui, p: &Painter, row: &SetRow, r: Rect) {
    match row {
        SetRow::Toggle { icon, label, desc, on, action } =>
            set_toggle(d, ui, p, r, *icon, label, desc, *on, action.clone()),
        SetRow::Info { icon, label, desc, value } =>
            set_info(d, p, r, *icon, label, desc, value),
        SetRow::Status { icon, label, desc, value, ok } => {
            let t = d.theme;
            p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
            p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
            mono_icon(d, p, *icon, ir, if *ok { t.text_sub } else { t.danger });
            let vw = (r.width() * 0.36).max(40.0);
            let tw = (r.width() - 46.0 - vw - 14.0).max(28.0);
            text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
                 &fit(p, label, 12.5, tw), 12.5, t.text);
            text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
                 &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
            // 状态文字按 ok 切换颜色，并用 fade 过渡，避免改设置时闪一下。
            let on = anim::fade(d.ctx, ("set-status", *label), *ok, anim::NORMAL);
            let color = anim::mix(t.danger, t.accent, on);
            text(p, egui::pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER,
                 &fit(p, value, 11.5, vw), 11.5, color);
        }
        SetRow::Action { icon, label, desc, value, action } => {
            let t = d.theme;
            let resp = ui.interact(r, ui.id().with(("set-act", label)), Sense::click());
            let ah = anim::fade(d.ctx, ("set-act-h", label), resp.hovered(), anim::HOVER);
            let base_row = anim::mix(t.control_bg, t.chrome, 0.35);
            p.rect_filled(r, CornerRadius::same(7), base_row);
            p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            if ah > 0.001 {
                p.rect_filled(r, CornerRadius::same(7),
                              anim::mix(base_row, t.accent, 0.20 * ah));
                p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                              egui::StrokeKind::Inside);
            }
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
            mono_icon(d, p, *icon, ir, t.text);
            let vw = (r.width() * 0.42).clamp(80.0, 190.0);
            let tw = (r.width() - 46.0 - vw - 14.0).max(28.0);
            text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
                 &fit(p, label, 12.5, tw), 12.5, t.text);
            text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
                 &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
            let br = Rect::from_min_size(
                egui::pos2(r.right() - 12.0 - vw, r.center().y - 13.0),
                egui::vec2(vw, 26.0));
            p.rect_filled(br, CornerRadius::same(5),
                          anim::mix(anim::dim(t.accent, 0.14), t.accent, 0.35 * ah));
            text(p, br.center(), Align2::CENTER_CENTER,
                 &fit(p, value, 10.5, vw - 10.0), 10.5,
                 anim::mix(t.accent, t.on_accent, ah));
            if released_r(d, &resp) { emit(d, action.clone()); }
        }
        SetRow::Choice { icon, label, desc, options } =>
            set_choices(d, ui, p, r, *icon, label, desc, options.clone()),
        SetRow::ColumnScope { icon, label, desc, scope } => {
            let t = d.theme;
            p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
            p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
            mono_icon(d, p, *icon, ir, t.text);
            let selected = if *scope == 1 { "全局" } else { "当前目录" };
            let combo_rect = Rect::from_min_size(
                egui::pos2(r.right() - 132.0, r.center().y - 14.0), egui::vec2(118.0, 28.0));
            let tw = (combo_rect.left() - 46.0 - r.left() - 12.0).max(28.0);
            text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
                 &fit(p, label, 12.5, tw), 12.5, t.text);
            text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
                 &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
            let mut selected_scope = *scope;
            ui.put(combo_rect, |ui: &mut egui::Ui| {
                egui::ComboBox::from_id_salt("column-layout-scope")
                    .selected_text(selected)
                    .width(118.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut selected_scope, 0, "当前目录");
                        ui.selectable_value(&mut selected_scope, 1, "全局");
                    })
                    .response
            });
            if selected_scope != *scope {
                emit(d, Action::SetColumnScope(selected_scope));
            }
        }
        SetRow::Delay { icon, label, desc, ms, min_ms, max_ms, action } => {
            let t = d.theme;
            p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
            p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                          egui::StrokeKind::Inside);
            let ir = Rect::from_min_size(
                egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
            mono_icon(d, p, *icon, ir, t.text);
            let track = Rect::from_min_size(
                egui::pos2(r.right() - 120.0 - 12.0 - 46.0, r.center().y - 2.0),
                egui::vec2(120.0, 4.0));
            let tw = (track.left() - 46.0 - r.left() - 12.0).max(28.0);
            text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
                 &fit(p, label, 12.5, tw), 12.5, t.text);
            text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
                 &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
            let resp = ui.interact(track.expand2(egui::vec2(4.0, 12.0)),
                                   ui.id().with(("set-delay", label)),
                                   Sense::click_and_drag());
            let frac = ((*ms as f32) - *min_ms as f32)
                / (*max_ms as f32 - *min_ms as f32).max(1.0);
            let frac = frac.clamp(0.0, 1.0);
            p.rect_filled(track, CornerRadius::same(2), t.control_border);
            p.rect_filled(
                Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
                CornerRadius::same(2), t.accent);
            p.circle_filled(egui::pos2(track.left() + track.width() * frac, track.center().y),
                            5.0, t.accent);
            text(p, egui::pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER,
                 &format!("{ms} ms"), 11.5, t.text);
            if (resp.clicked() || resp.dragged()) && layer_topmost(ui, track) {
                if let Some(q) = resp.interact_pointer_pos() {
                    let f = ((q.x - track.left()) / track.width()).clamp(0.0, 1.0);
                    let value = *min_ms as f32 + f * (*max_ms as f32 - *min_ms as f32);
                    emit(d, delay_action(action, value.round() as u16));
                }
            }
        }
        SetRow::Zoom => draw_zoom_row(d, ui, p, r),
        SetRow::MenuHeight { pct } => draw_menu_height_row(d, ui, p, r, *pct),
        SetRow::Material { for_menu } => set_material_cards(d, ui, p, r,
            if *for_menu { "set-material-menu" } else { "set-material-window" },
            if *for_menu { "菜单模糊效果" } else { "主窗口材质" },
            if *for_menu { "应用于右键菜单与下拉菜单" }
            else { "应用于内容区、窗格与标题栏底层" },
            if *for_menu { d.cfg.menu_material } else { d.cfg.window_material },
            *for_menu),
        SetRow::Background => set_background_card(d, ui, p, r),
        SetRow::Layout => draw_layout_page(d, ui, p, r.left(), r.width(),
                                           r.top(), r.height()),
        SetRow::Shortcuts => draw_shortcuts_page(d, ui, p, r.left(), r.width(),
                                                r.top(), r.height()),
        SetRow::ContextMenu => draw_contextmenu_page(d, ui, p, r.left(), r.width(),
                                                     r.top(), r.height()),
        SetRow::Series { idx } => set_series(d, ui, p, r, *idx),
    }
}

fn render_group(
    d: &mut Draw, ui: &mut Ui, p: &Painter, g: &SetGroup,
    r: Rect, cols: usize, sec: usize, gi: usize, view_h: f32, clip: Rect,
) {
    let t = d.theme;
    let enter = anim::enter(d.ctx, ("set-group", sec, gi), gi as f32 * 0.055, 0.30);
    let r = anim::rise(r, enter, 14.0);
    if !r.intersects(clip) { return; }
    let (bx, by, bw, head) = if g.bare {
        (r.left(), r.top(), r.width(), 0.0)
    } else {
        p.rect_filled(r, CornerRadius::same(9), t.control_bg);
        p.rect_stroke(r, CornerRadius::same(9),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(
            egui::pos2(r.left() + 14.0, r.top() + 11.0), egui::vec2(18.0, 18.0));
        mono_icon(d, p, g.icon, ir, t.text_sub);
        text(p, egui::pos2(r.left() + 40.0, r.top() + 20.0), Align2::LEFT_CENTER,
             g.title, 12.5, t.text);
        text(p, egui::pos2(r.right() - 14.0, r.top() + 20.0), Align2::RIGHT_CENTER,
             &fit(p, g.desc, 10.0, (r.width() * 0.48).max(60.0)), 10.0, t.text_faint);
        p.line_segment(
            [egui::pos2(r.left() + 12.0, r.top() + 38.0),
             egui::pos2(r.right() - 12.0, r.top() + 38.0)],
            Stroke::new(1.0_f32, t.divider));
        (r.left() + 8.0, r.top() + 44.0, r.width() - 16.0, 44.0)
    };
    let _ = head;
    let (rects, _) = layout_rows(&g.rows, cols, bx, by, bw, 8.0, view_h, p);
    for (i, row) in g.rows.iter().enumerate() {
        if rects[i].intersects(clip) {
            draw_set_row(d, ui, p, row, rects[i]);
        }
    }
    // 「从背景色淡入」：比逐个改控件颜色更稳，也不需要碰已有控件签名。
    if enter < 1.0 {
        p.rect_filled(r, CornerRadius::same(9), anim::dim(t.list_bg, 1.0 - enter));
    }
}

fn cloud_auth_summary(methods: &[crate::cloud::AuthMethod]) -> String {
    methods
        .iter()
        .map(|method| crate::cloud::auth_method_label(*method))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn cloud_account_summary(state: Option<&crate::cloud::ui::CloudAccountState>) -> String {
    match state {
        Some(crate::cloud::ui::CloudAccountState::LoggedIn(account)) => {
            format!("已登录：{account}")
        }
        Some(crate::cloud::ui::CloudAccountState::Loading) => "正在读取账号…".into(),
        Some(crate::cloud::ui::CloudAccountState::Failed) => "账号读取失败".into(),
        Some(crate::cloud::ui::CloudAccountState::LoggedOut) | None => "未登录".into(),
        Some(crate::cloud::ui::CloudAccountState::Unknown) => "尚未读取".into(),
    }
}

/// 每个标签下的设置项按语义重新归组。返回静态结构，状态值当帧从 Draw 读取。
/// 设置 > 系统 > 关于，「复制清单」的实际文本。mini 版随包不带插件 DLL。
fn component_list() -> &'static str {
    #[cfg(not(feature = "plugins"))]
    {
        "ZenFile.exe, zenfile_shell.dll, zenfile_core.dll, zenfile_media.dll"
    }
    #[cfg(feature = "plugins")]
    {
        "ZenFile.exe, zenfile_core.dll, zenfile_media.dll, zenfile_plugins.dll"
    }
}

/// 按中文显示名的拼音首字母排序。覆盖设置页实际用到的首字；未收录的汉字
/// 按码位排到 Z 之后，保证排序稳定、可测试，不引入外部词库。
fn pinyin_initial(s: &str) -> u8 {
    let c = s.chars().next().unwrap_or('\0');
    if c.is_ascii() { return c.to_ascii_uppercase() as u8; }
    const TABLE: &[(u8, &str)] = &[
        (b'A', "啊阿"), (b'B', "八白包保备本比避编并发不部布"),
        (b'C', "菜参操查常超成程处传创磁存错插"),
        (b'D', "大带单当到灯等地第调顶动独短登"),
        (b'F', "发反方房飞分风服复父否辅"),
        (b'G', "高哥个跟工功关管光广归规关于"),
        (b'H', "行航好合黑后恢会灰活火"),
        (b'J', "几机急级计记家加监简键接截禁经静距旧镜"),
        (b'K', "开看考空控快宽"),
        (b'L', "蓝老类历列连临零领流录路轮罗落"),
        (b'M', "每默名密面模糊目"),
        (b'N', "内能你年"),
        (b'P', "排配频评凭破"),
        (b'Q', "启前强轻清区取全确群曲"),
        (b'R', "任日容软热"),
        (b'S', "三删上设深时使事视收手首输数速素搜私锁所"),
        (b'T', "态天添通同统突图退条停托"),
        (b'W', "外完网往微维文位未稳无五"),
        (b'X', "系显现限相消新心信选旋悬寻迅下小"),
        (b'Y', "压雅言应英雄用右优邮有语远运云员预游隐"),
        (b'Z', "增展站账针真置中重主注专转资综总组最尊左坐状准自字"),
    ];
    for (initial, chars) in TABLE {
        if chars.contains(c) { return *initial; }
    }
    b'['
}

fn taskbar_density_compact() -> bool {
    #[cfg(all(windows, feature = "shell"))]
    { crate::shellmode::density_compact() }
    #[cfg(not(all(windows, feature = "shell")))]
    { true }
}

fn set_taskbar_density(compact: bool) -> Result<(), String> {
    #[cfg(all(windows, feature = "shell"))]
    { crate::shellmode::set_density_compact(compact) }
    #[cfg(not(all(windows, feature = "shell")))]
    { let _ = compact; Err("任务栏仅在 max 版可用".into()) }
}

fn settings_sort_key(s: &str) -> (u8, String) {
    (pinyin_initial(s), s.to_lowercase())
}

fn sort_settings_groups(groups: &mut [SetGroup]) {
    groups.sort_by(|a, b| {
        if a.bare != b.bare { return b.bare.cmp(&a.bare); }
        settings_sort_key(a.title).cmp(&settings_sort_key(b.title))
    });
    for g in groups {
        if !g.bare {
            g.rows.sort_by(|a, b| {
                settings_sort_key(&a.search_text().0).cmp(&settings_sort_key(&b.search_text().0))
            });
        }
    }
}

/// 设置分区的分组内容。mini 版在这里把插件相关与两个个性化功能整块摘掉：
/// 这些入口在精简发行里没有对应实现，留着只会点了没反应。
fn settings_groups(
    d: &Draw, sec: usize, show_hidden: bool, show_protected: bool,
    mode: ViewMode, sort: SortKey,
) -> Vec<SetGroup> {
    let mut groups = {
        #[cfg(not(feature = "plugins"))]
        {
            strip_mini_only(settings_groups_full(d, sec, show_hidden, show_protected, mode, sort))
        }
        #[cfg(feature = "plugins")]
        {
            settings_groups_full(d, sec, show_hidden, show_protected, mode, sort)
        }
    };
    sort_settings_groups(&mut groups);
    groups
}

/// mini 版不含菜单模糊、自定义背景与插件运行时：把对应行 / 整组摘掉。
/// 配置里的历史值由 app.rs 在装配背板时强制清空，不依赖这里。
#[cfg(not(feature = "plugins"))]
fn strip_mini_only(groups: Vec<SetGroup>) -> Vec<SetGroup> {
    let mut out = Vec::with_capacity(groups.len());
    for mut g in groups {
        if g.title == "模糊引擎" { continue; }
        g.rows.retain(|r| !matches!(
            r,
            SetRow::Background
                | SetRow::Material { for_menu: true }
                | SetRow::Action { label: "插件运行时", .. }
        ));
        if g.rows.is_empty() { continue; }
        out.push(g);
    }
    out
}

fn settings_groups_full(
    d: &Draw, sec: usize, show_hidden: bool, show_protected: bool,
    mode: ViewMode, sort: SortKey,
) -> Vec<SetGroup> {
    match sec {
        SEC_GENERAL => {
            let mut groups = legacy_settings_groups_full(
                d, SEC_GENERAL, show_hidden, show_protected, mode, sort);
            groups.extend(about_groups());
            groups
        }
        SEC_SHELL => taskbar_settings_groups(settings_system_page(d.ctx)),
        SEC_SYSTEM => system_page_groups(settings_system_page(d.ctx)),
        _ => legacy_settings_groups_full(d, sec, show_hidden, show_protected, mode, sort),
    }
}

fn about_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::new("资源预算", "设计红线与实时用量", I::Shield, vec![
            SetRow::Info { icon: I::NumberRow, label: "单目录条目上限",
                desc: "超出即标记截断（设计红线）", value: format!("{} 项", MAX_ENTRIES) },
            SetRow::Action { icon: I::AppsList, label: "插件运行时",
                desc: format!("{} 个描述符 · 按需实例化",
                              crate::loader::plugin_count()),
                value: "卸载空闲".into(), action: Action::UnloadIdlePlugins },
        ]),
        SetGroup::new("关于 ZenFile", "版本、路径与许可", I::Info, vec![
            SetRow::Action { icon: I::Info, label: "版本",
                desc: "Rust / eframe + egui".into(), value: concat!("复制 ", env!("CARGO_PKG_VERSION")).into(),
                action: Action::CopyText(concat!("ZenFile ", env!("CARGO_PKG_VERSION"), " (Rust / eframe + egui)").into()) },
            SetRow::Action { icon: I::Apps, label: "组件",
                desc: "exe + 3 个动态库".into(), value: "复制清单".into(),
                action: Action::CopyText(component_list().into()) },
            SetRow::Action { icon: I::FolderOpen, label: "资源目录",
                desc: "彩色 / 单色 SVG、主题 JSON".into(), value: "打开目录".into(),
                action: Action::RevealFolder(crate::loader::paths().assets.clone()) },
            SetRow::Action { icon: I::Shield, label: "图标许可",
                desc: "Fluent UI System Icons".into(), value: "复制 MIT".into(),
                action: Action::CopyText("Fluent UI System Icons — MIT".into()) },
        ]),
    ]
}

fn system_page_groups(page: usize) -> Vec<SetGroup> {
    use MonoIcon as I;
    match page {
        0 => vec![
            SetGroup::new("显示", "亮度、缩放与多显示器", I::Sun, vec![
                system_row(I::Sun, "显示", "ms-settings:display"),
                system_row(I::Maximize, "高级显示", "ms-settings:display-advanced"),
            ]),
            SetGroup::new("声音", "输出、输入与音量混合器", I::Spark, vec![
                system_row(I::Spark, "声音", "ms-settings:sound"),
                system_row(I::Mic, "声音设备", "ms-settings:sound-devices"),
            ]),
            SetGroup::new("通知", "通知、专注与勿扰", I::Info, vec![
                system_row(I::Info, "通知和操作", "ms-settings:notifications"),
                system_row(I::EyeOff, "专注助手", "ms-settings:quiethours"),
            ]),
            SetGroup::new("电源和电池", "电源模式、电池与休眠", I::HardDrive, vec![
                system_row(I::HardDrive, "电源和电池", "ms-settings:batterysaver"),
                system_row(I::Moon, "电源和睡眠", "ms-settings:powersleep"),
            ]),
            SetGroup::new("存储", "存储感知、磁盘与清理", I::HardDrive, vec![
                system_row(I::HardDrive, "存储", "ms-settings:storagesense"),
                system_row(I::Delete, "存储感知", "ms-settings:storagepolicies"),
            ]),
            SetGroup::new("关于", "设备规格、重命名与系统信息", I::Info, vec![
                system_row(I::Info, "关于", "ms-settings:about"),
            ]),
        ],
        1 => vec![
            SetGroup::new("背景", "图片、纯色与幻灯片", I::Color, vec![
                system_row(I::Color, "背景", "ms-settings:personalization-background"),
            ]),
            SetGroup::new("颜色", "深浅模式与强调色", I::Color, vec![
                system_row(I::Color, "颜色", "ms-settings:colors"),
                system_row(I::Sun, "主题", "ms-settings:themes"),
            ]),
            SetGroup::new("锁屏和开始", "锁屏、开始菜单与任务栏", I::Maximize, vec![
                system_row(I::Clock, "锁屏界面", "ms-settings:lockscreen"),
                system_row(I::Apps, "开始", "ms-settings:personalization-start"),
                system_row(I::Maximize, "任务栏", "ms-settings:taskbar"),
            ]),
        ],
        2 => vec![
            SetGroup::new("无线和有线", "Wi-Fi、以太网与热点", I::Cloud, vec![
                system_row(I::Cloud, "Wi-Fi", "ms-settings:network-wifi"),
                system_row(I::Link, "以太网", "ms-settings:network-ethernet"),
                system_row(I::Navigation, "移动热点", "ms-settings:network-mobilehotspot"),
            ]),
            SetGroup::new("VPN 和代理", "远程网络与代理服务器", I::Link, vec![
                system_row(I::Link, "VPN", "ms-settings:network-vpn"),
                system_row(I::Navigation, "代理", "ms-settings:network-proxy"),
            ]),
        ],
        3 => vec![
            SetGroup::new("蓝牙", "配对、设备与发现", I::Link, vec![
                system_row(I::Link, "蓝牙", "ms-settings:bluetooth"),
            ]),
            SetGroup::new("设备和打印机", "打印机、鼠标、摄像头与 USB", I::AppsList, vec![
                system_row(I::Apps, "打印机和扫描仪", "ms-settings:printers"),
                system_row(I::Grid, "鼠标", "ms-settings:mousetouchpad"),
                system_row(I::Color, "摄像头", "ms-settings:camera"),
                system_row(I::HardDrive, "USB", "ms-settings:usb"),
            ]),
        ],
        4 => vec![
            SetGroup::new("应用和功能", "安装、卸载与可选功能", I::Apps, vec![
                system_row(I::Apps, "应用和功能", "ms-settings:appsfeatures"),
                system_row(I::Puzzle, "可选功能", "ms-settings:optionalfeatures"),
            ]),
            SetGroup::new("默认应用和启动", "默认打开方式与开机启动", I::Open, vec![
                system_row(I::Open, "默认应用", "ms-settings:defaultapps"),
                system_row(I::Refresh, "启动应用", "ms-settings:startupapps"),
            ]),
        ],
        5 => vec![
            SetGroup::new("账户", "账户信息、家庭与工作", I::Shield, vec![
                system_row(I::Shield, "账户信息", "ms-settings:yourinfo"),
                system_row(I::Apps, "家庭和其他用户", "ms-settings:otherusers"),
                system_row(I::Link, "访问工作或学校", "ms-settings:workplace"),
            ]),
            SetGroup::new("登录选项", "登录方式与安全", I::Keyboard, vec![
                system_row(I::Keyboard, "登录选项", "ms-settings:signinoptions"),
            ]),
        ],
        6 => vec![
            SetGroup::new("日期和时间", "时区、时间和自动同步", I::Clock, vec![
                system_row(I::Clock, "日期和时间", "ms-settings:dateandtime"),
            ]),
            SetGroup::new("语言和区域", "语言、区域、键盘与语音", I::Text, vec![
                system_row(I::Text, "语言和区域", "ms-settings:regionlanguage"),
                system_row(I::Mic, "语音", "ms-settings:speech"),
            ]),
        ],
        7 => vec![SetGroup::new("游戏", "游戏栏、捕获与游戏模式", I::AppsList, vec![
            system_row(I::AppsList, "游戏栏", "ms-settings:gaming-gamebar"),
            system_row(I::Color, "捕获", "ms-settings:gaming-gamedvr"),
            system_row(I::Maximize, "游戏模式", "ms-settings:gaming-gamemode"),
        ])],
        8 => vec![SetGroup::new("辅助功能", "视觉、听觉、键盘与鼠标", I::Eye, vec![
            system_row(I::Eye, "讲述人", "ms-settings:easeofaccess-narrator"),
            system_row(I::Search, "放大镜", "ms-settings:easeofaccess-magnifier"),
            system_row(I::Color, "颜色滤镜", "ms-settings:easeofaccess-colorfilter"),
            system_row(I::Keyboard, "键盘", "ms-settings:easeofaccess-keyboard"),
            system_row(I::Apps, "鼠标指针", "ms-settings:easeofaccess-mouse"),
        ])],
        9 => vec![SetGroup::new("隐私和安全性", "权限、相机、麦克风与安全中心", I::Shield, vec![
            system_row(I::Shield, "Windows 安全中心", "ms-settings:windowsdefender"),
            system_row(I::Color, "相机", "ms-settings:privacy-webcam"),
            system_row(I::Mic, "麦克风", "ms-settings:privacy-microphone"),
            system_row(I::Navigation, "位置", "ms-settings:privacy-location"),
        ])],
        _ => vec![SetGroup::new("Windows 更新", "更新、历史记录与高级选项", I::Refresh, vec![
            system_row(I::Refresh, "检查更新", "ms-settings:windowsupdate"),
            system_row(I::Clock, "更新历史", "ms-settings:windowsupdate-history"),
            system_row(I::Settings, "高级选项", "ms-settings:windowsupdate-options"),
            system_row(I::Square, "暂停更新", "ms-settings:windowsupdate-restartoptions"),
        ])],
    }
}

fn system_row(icon: MonoIcon, label: &'static str, uri: &'static str) -> SetRow {
    SetRow::Action { icon, label, desc: "在 ZenFile 设置中打开对应系统页".into(),
        value: "打开".into(), action: Action::OpenUrl(uri.to_owned()) }
}

/// 任务栏分类五个子页各自的正文。`page` 就是 `TASKBAR_CHILDREN` 的下标，与左侧
/// 子项、面包屑、标题读同一个值；越界（跨分类遗留值）退回第一档，不留空页。
fn taskbar_settings_groups(page: usize) -> Vec<SetGroup> {
    match page {
        TASKBAR_PAGE_CONTROL => taskbar_control_groups(),
        TASKBAR_PAGE_TRAY => taskbar_tray_groups(),
        TASKBAR_PAGE_NOTIFY => taskbar_notify_groups(),
        TASKBAR_PAGE_SHELL => shell_settings_groups(),
        TASKBAR_PAGE_LAYOUT => taskbar_layout_groups(),
        _ => taskbar_layout_groups(),
    }
}

fn taskbar_layout_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let compact = taskbar_density_compact();
    vec![SetGroup::new("任务栏布局", "图标尺寸、固定项与屏幕位置", I::Grid, vec![
        SetRow::Choice { icon: I::Grid, label: "显示密度",
            desc: "紧凑 36px / 标准 48px；控制中心也提供同一开关",
            options: vec![
                ("紧凑", compact, Action::SetTaskbarDensity(true)),
                ("标准", !compact, Action::SetTaskbarDensity(false)),
            ] },
        SetRow::Info { icon: I::Pin, label: "固定项上限",
            desc: "可固定任意文件、文件夹与系统固定软件", value: "32 项".into() },
        SetRow::Info { icon: I::Square, label: "任务栏位置",
            desc: "自绘任务栏注册为屏幕底边 AppBar，左右 / 顶部位置未实现",
            value: "底边".into() },
        SetRow::Info { icon: I::EyeOff, label: "自动隐藏",
            desc: "自绘任务栏常驻底边，不跟随系统「自动隐藏任务栏」",
            value: "常驻".into() },
    ])]
}

fn taskbar_control_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::new("控制中心", "六格快捷开关与真实状态", I::AppsList, vec![
            SetRow::Info { icon: I::AppsList, label: "快捷开关集合",
                desc: "系统设置 / 任务栏 / 个性化 / 通知 / 蓝牙 / 网络 六格，两列三行",
                value: "6 项".into() },
            SetRow::Info { icon: I::Cloud, label: "网络格状态",
                desc: "只有网络格画真实连接状态；蓝牙格是系统设置入口，不画假开关",
                value: "实时探测".into() },
        ]),
        SetGroup::new("亮度与音量", "控制中心底部两条滑条", I::Sun, vec![
            SetRow::Info { icon: I::Sun, label: "亮度",
                desc: "10% – 100%，按显示器 Gamma 读写；驱动不开放时该行显示「不可用」，不出 0% 假值",
                value: "控制中心内".into() },
            SetRow::Info { icon: I::Spark, label: "音量设备",
                desc: "默认输出设备（waveOut 映射器）；静音后再拖动回到上一次音量",
                value: "默认设备".into() },
        ]),
    ]
}

fn taskbar_tray_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::new("托盘图标", "自绘托盘分区绘制，语言栏贴时钟", I::Pin, vec![
            SetRow::Status { icon: I::Keyboard, label: "输入法",
                desc: "显示当前键盘布局，点开切换输入法", value: "常驻·最右".into(), ok: true },
            SetRow::Status { icon: I::Cloud, label: "网络",
                desc: "按连接类型显示有线 / 无线，点开看地址与速率",
                value: "常驻显示".into(), ok: true },
            SetRow::Status { icon: I::Spark, label: "音量",
                desc: "点开静音或拖动音量，图标随静音切换",
                value: "常驻显示".into(), ok: true },
            SetRow::Status { icon: I::Info, label: "通知",
                desc: "默认收起，点溢出箭头后打开通知中心", value: "展开后显示".into(), ok: true },
            SetRow::Status { icon: I::Settings, label: "控制",
                desc: "默认收起，点溢出箭头后打开控制中心", value: "展开后显示".into(), ok: true },
        ]),
        SetGroup::new("显隐与溢出", "宽度预算与收纳规则", I::PanelLeft, vec![
            SetRow::Info { icon: I::Eye, label: "图标显隐",
                desc: "网络、音量与语言栏常驻；通知与控制默认收起，点箭头切换",
                value: "分区显示".into() },
            SetRow::Info { icon: I::PanelLeft, label: "溢出区",
                desc: "托盘最多占任务栏宽度的 26%；收起态显示箭头，展开态就地显示通知与控制并滑动淡入",
                value: "箭头切换".into() },
        ]),
    ]
}

fn taskbar_notify_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let items = crate::notify::history_items();
    let last = items.first()
        .map(|(msg, _, at)| format!("{msg} · {at}"))
        .unwrap_or_else(|| "暂无提醒".to_string());
    vec![
        SetGroup::new("通知中心", "条目、最近一条与历史", I::Info, vec![
            SetRow::Info { icon: I::Info, label: "通知条数",
                desc: "通知中心只列最近 3 条，其余历史留在内存里",
                value: format!("{} 条", items.len()) },
            SetRow::Info { icon: I::Clock, label: "最近一条",
                desc: "外壳通知中心里最新的一条提醒与时间", value: last },
            SetRow::Info { icon: I::Delete, label: "清空历史",
                desc: "在任务栏通知面板底部点「清空」；清空后本页条数同步归零",
                value: "面板内操作".into() },
        ]),
        SetGroup::new("勿扰与保留", "提醒的静音与保留策略", I::Moon, vec![
            SetRow::Info { icon: I::Moon, label: "勿扰",
                desc: "外壳通知中心不拦系统提醒；要静音请在系统「专注助手」里设置",
                value: "跟随系统".into() },
            SetRow::Info { icon: I::Clock, label: "保留策略",
                desc: "历史只存本次运行的内存条目，退出外壳后清空",
                value: "仅本次运行".into() },
        ]),
    ]
}

/// 外壳进程 / 登录接管 / 运行控制：只读状态，动作全部走已有 `Action`。
#[cfg(all(windows, feature = "shell"))]
fn shell_settings_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let s = crate::shellmode::status_report();
    vec![
        SetGroup::new("外壳进程", "宿主 / 任务栏 / 桌面的当前状态", I::Maximize, vec![
            SetRow::Status {
                icon: I::Maximize, label: "外壳宿主",
                desc: "看护任务栏与桌面，崩溃超限后回落资源管理器",
                value: s.host.1.clone(), ok: s.host.0,
            },
            SetRow::Status {
                icon: I::Grid, label: "任务栏",
                desc: "自绘任务栏：窗口列表 / 缩略图 / 时钟 / AppBar",
                value: s.taskbar.1.clone(), ok: s.taskbar.0,
            },
            SetRow::Status {
                icon: I::Square, label: "桌面",
                desc: "桌面进程：心跳看护，壁纸与图标尚未接管",
                value: s.desktop.1.clone(), ok: s.desktop.0,
            },
            SetRow::Status {
                icon: I::Shield, label: "系统任务栏",
                desc: "自绘任务栏运行时隐藏，退出后自动恢复",
                value: if s.system_taskbar_visible { "可见".into() } else { "已隐藏".into() },
                ok: s.system_taskbar_visible,
            },
        ]),
        SetGroup::new("登录外壳接管", "仅写当前用户注册表 · 可一键还原", I::Link, vec![
            SetRow::Status {
                icon: I::Info, label: "接管状态",
                desc: "HKCU\\...\\Winlogon\\Shell",
                value: s.registry_label.clone(), ok: s.registry_applied,
            },
            SetRow::Action {
                icon: I::Open, label: "接管登录外壳",
                desc: "登录时直接启动 ZenFile 外壳，重启后生效".into(),
                value: "启用".into(),
                action: Action::ShellTakeover(true),
            },
            SetRow::Action {
                icon: I::Dismiss, label: "还原登录外壳",
                desc: "写回接管前的值；原本没有该值时删除它".into(),
                value: "还原".into(),
                action: Action::ShellTakeover(false),
            },
            SetRow::Info {
                icon: I::Shield, label: "手动救援",
                desc: "外壳起不来时：Ctrl+Alt+Del → 任务管理器 → 运行 explorer.exe",
                value: "已写入 shell.log".into(),
            },
        ]),
        SetGroup::new("运行控制", "overlay 模式：不写注册表，停止即恢复系统任务栏", I::Shield, vec![
            SetRow::Action {
                icon: I::Open, label: "启动外壳",
                desc: "拉起宿主并看护任务栏 / 桌面进程".into(),
                value: "启动".into(),
                action: Action::ShellHost(true),
            },
            SetRow::Action {
                icon: I::Dismiss, label: "停止外壳",
                desc: "退出宿主并恢复 Windows 任务栏".into(),
                value: "停止".into(),
                action: Action::ShellHost(false),
            },
        ]),
    ]
}

/// 精简版没有外壳层（`SEC_SHELL` 是 `usize::MAX`，这一档到不了），留空即可。
#[cfg(not(all(windows, feature = "shell")))]
fn shell_settings_groups() -> Vec<SetGroup> { Vec::new() }

fn legacy_settings_groups_full(
    d: &Draw, sec: usize, show_hidden: bool, show_protected: bool,
    mode: ViewMode, sort: SortKey,
) -> Vec<SetGroup> {
    use MonoIcon as I;
    match sec {
        SEC_GENERAL => vec![
            SetGroup::new("文件浏览", "显示规则与安全删除", I::FolderOpen, vec![
                SetRow::Toggle { icon: I::EyeOff, label: "显示隐藏的项目",
                    desc: "隐藏属性或点开头的条目", on: show_hidden,
                    action: Action::ToggleHidden },
                SetRow::Toggle { icon: I::Shield, label: "显示受保护的隐藏文件",
                    desc: "带系统属性的条目；普通隐藏项不受此开关影响",
                    on: show_protected, action: Action::ToggleProtected },
                SetRow::Toggle { icon: I::Shield, label: "显示系统文件",
                    desc: "地址栏目录下拉中列出受保护的系统文件夹",
                    on: d.show_system, action: Action::ToggleSystem },
                SetRow::Toggle { icon: I::ArrowUp, label: "返回上级时恢复滚动位置",
                    desc: "从子文件夹向上一级时，回到父目录离开前的滚动位置",
                    on: d.cfg.restore_up_scroll, action: Action::ToggleRestoreUpScroll },
                SetRow::Toggle { icon: I::FolderOpen, label: "返回上级时选中来源文件夹",
                    desc: "从子文件夹向上一级时，选中刚离开的文件夹",
                    on: d.cfg.restore_up_selection, action: Action::ToggleRestoreUpSelection },
                SetRow::Delay { icon: I::Clock, label: "单击重命名判定时长",
                    desc: "双击打开与慢速单击重命名的分界，默认跟随 Windows",
                    ms: d.cfg.rename_click_ms, min_ms: 200, max_ms: 2000,
                    action: Action::SetRenameClickDelay(0) },
                SetRow::Info { icon: I::Delete, label: "删除到回收站",
                    desc: "所有删除均可撤销", value: "已启用".into() },
                SetRow::Toggle { icon: I::Delete, label: "快速回收站",
                    desc: "本地 NTFS 直接写入回收站记录，大文件夹秒删；不满足条件自动回退",
                    on: d.cfg.fast_recycle, action: Action::ToggleFastRecycle },
            ]),
            SetGroup::new("特殊文件视觉", "隐藏、系统与 NTFS 状态的轻量标记", I::Color, vec![
                SetRow::Toggle { icon: I::EyeOff, label: "隐藏文件淡化",
                    desc: "降低隐藏条目图标与文字透明度，选中时保持可读",
                    on: d.cfg.visual_hidden, action: Action::ToggleVisualHidden },
                SetRow::Toggle { icon: I::Shield, label: "系统文件护盾",
                    desc: "在系统属性条目图标右上角显示护盾角标",
                    on: d.cfg.visual_system, action: Action::ToggleVisualSystem },
                SetRow::Toggle { icon: I::HardDrive, label: "NTFS 特殊状态",
                    desc: "用彩色状态条标记压缩、加密、稀疏与重解析点",
                    on: d.cfg.visual_ntfs, action: Action::ToggleVisualNtfs },
            ]),
            SetGroup::new("预览", "看内容不用打开文件", I::Eye, vec![
                SetRow::Action { icon: I::Keyboard, label: "按键预览",
                    desc: if d.preview_capture {
                        "现在按下要用的键或鼠标键（Esc 取消）".into()
                    } else {
                        "弹出遮罩层预览选中项；Esc、再按一次或点空白处关闭".into()
                    },
                    value: if d.preview_capture { "等待按键…".into() }
                           else { crate::previewkey::label(d.cfg.preview_key).into() },
                    action: Action::CapturePreviewKey(true) },
                SetRow::Toggle { icon: I::Eye, label: "悬停预览",
                    desc: "鼠标在某一行停住后在旁边浮出预览",
                    on: d.cfg.hover_preview, action: Action::ToggleHoverPreview },
                SetRow::Delay { icon: I::Clock, label: "悬停停留时间",
                    desc: "停多久才弹出来", ms: d.cfg.hover_delay_ms,
                    min_ms: 200, max_ms: 3000, action: Action::SetHoverDelay(0) },
            ]),
            SetGroup::new("系统文件框", "接管别人的「打开 / 另存为」对话框", I::FolderOpen, vec![
                SetRow::Choice { icon: I::FolderOpen, label: "接管方式",
                    desc: "部分接管＝对话框下方贴一条栏；完全接管＝装钩子走自己的文件框",
                    options: vec![
                        ("不接管", d.cfg.dialog_mode == 0, Action::SetDialogMode(0)),
                        ("部分接管", d.cfg.dialog_mode == 1, Action::SetDialogMode(1)),
                        ("完全接管", d.cfg.dialog_mode == 2, Action::SetDialogMode(2)),
                    ] },
                SetRow::Toggle { icon: I::Pin, label: "选中即确认",
                    desc: "部分接管时，点中的文件直接填入并确认对话框",
                    on: d.cfg.dialog_bar_confirm, action: Action::ToggleDialogBarConfirm },
                SetRow::Info { icon: I::Search, label: "探测状态",
                    desc: "部分接管：有系统「打开」对话框时会自动贴到它下面",
                    value: match crate::dlgbar::current() {
                        Some(s) if !s.folder.as_os_str().is_empty() =>
                            format!("已连接 · {}", s.folder.display()),
                        Some(_) => "已连接 · 目录未知".to_string(),
                        None => "未检测到对话框".to_string(),
                    } },
            ]),
            SetGroup::new("注入应用（完全接管）", "只列「完全接管」时生效：按文件夹找会弹文件框的组件",
                I::AppsList, {
                let mut rows = vec![
                    SetRow::Info { icon: I::Shield, label: "钩子状态",
                        desc: "全局钩子在下次取消息时把目标进程的 GetOpenFileName 换掉",
                        value: if crate::inject::hook_active() { "已注入".to_string() }
                               else { "未注入".to_string() } },
                    SetRow::Action { icon: I::FolderOpen, label: "添加文件夹",
                        desc: "扫描该文件夹里的 exe/dll，找出会打开文件框的组件".to_string(),
                        value: "选择…".to_string(), action: Action::AddInjectDir },
                    SetRow::Action { icon: I::Shield, label: "立即注入",
                        desc: "按当前接管方式装/卸全局钩子".to_string(),
                        value: "执行".to_string(), action: Action::InjectNow },
                ];
                for (i, (_dir, comps)) in d.inject_scan.iter().enumerate() {
                    let name: &'static str = d.inject_labels.get(i).copied()
                        .unwrap_or("（目录）");
                    rows.push(SetRow::Action {
                        icon: I::AppsList,
                        label: name,
                        desc: if comps.is_empty() {
                            "没有找到会弹文件框的组件".to_string()
                        } else {
                            format!("{} 个组件：{}", comps.len(), comps.join("、"))
                        },
                        value: "移除".to_string(),
                        action: Action::RemoveInjectDir(i),
                    });
                }
                rows
            }),
            SetGroup::new("启动与退出", "开机行为、后台驻留与关闭语义", I::Settings, vec![
                SetRow::Toggle { icon: I::Refresh, label: "开机自动启动",
                    desc: "登录后在后台静默就绪", on: d.cfg.autostart,
                    action: Action::ToggleAutostart },
                SetRow::Toggle { icon: I::EyeOff, label: "静默后台启动",
                    desc: "启动时不显示主窗口", on: d.cfg.silent_start,
                    action: Action::ToggleSilentStart },
            ]),
            SetGroup::new("会话恢复", "重启后回到上次的工作区", I::Clock, vec![
                SetRow::Info { icon: I::Document, label: "恢复标签页",
                    desc: "打开的路径写入 state.json", value: "已启用".into() },
                SetRow::Choice { icon: I::Refresh, label: "启动恢复", desc: "打开窗口时的标签页行为",
                    options: vec![
                        ("全新标签", d.startup_mode == 0, Action::SetStartupMode(0)),
                        ("上次位置", d.startup_mode == 1, Action::SetStartupMode(1)),
                        ("询问恢复", d.startup_mode == 2, Action::SetStartupMode(2)),
                    ] },
            ]),
        ],
        SEC_LOOK => vec![
            SetGroup::new("主题与窗格", "配色与左右窗格", I::Color, vec![
                SetRow::Toggle { icon: if d.theme.dark { I::Moon } else { I::Sun },
                    label: "深色主题", desc: "切换深色 / 浅色配色",
                    on: d.theme.dark, action: Action::ToggleTheme },
                SetRow::Toggle { icon: I::PanelLeft, label: "导航窗格",
                    desc: "左侧快速访问与磁盘树", on: d.cfg.layout.show_nav,
                    action: Action::ToggleNav },
                SetRow::Toggle { icon: I::PanelRight, label: "预览窗格",
                    desc: "右侧属性与内容预览", on: d.cfg.layout.show_preview,
                    action: Action::TogglePreview },
            ]),
            SetGroup::new("默认视图", "打开文件夹时的呈现方式", I::Grid, vec![
                SetRow::Choice { icon: I::View, label: "视图模式", desc: "八种布局与 Windows 资源管理器一致",
                    options: ViewMode::ALL.iter()
                        .map(|m| (m.label(), mode == *m, Action::SetViewMode(*m)))
                        .collect() },
                SetRow::Choice { icon: I::Sort, label: "排序依据", desc: "列头点击可临时反转方向",
                    options: vec![
                        ("名称", sort == SortKey::Name, Action::SetSort(SortKey::Name)),
                        ("修改日期", sort == SortKey::Modified, Action::SetSort(SortKey::Modified)),
                        ("类型", sort == SortKey::Type, Action::SetSort(SortKey::Type)),
                        ("大小", sort == SortKey::Size, Action::SetSort(SortKey::Size)),
                    ] },
                SetRow::Zoom,
            ]),
            SetGroup::new("列布局", "调整列顺序、宽度与显示列", I::Grid, vec![
                SetRow::ColumnScope {
                    icon: I::View, label: "生效范围",
                    desc: "当前目录只影响正在浏览的文件夹；全局影响所有文件夹",
                    scope: d.cfg.column_scope,
                },
            ]),
            SetGroup::new("菜单渲染方式", "独立窗口可以把菜单画到主窗口之外", I::View, vec![
                SetRow::Choice {
                    icon: I::View, label: "方式",
                    desc: "整合 = 画在主窗口内，超出窗口会被裁；独立 = 贴主窗口的独立小窗，可画到窗口外，不抢焦点",
                    options: vec![
                        ("整合", d.cfg.menu_window == 0, Action::SetMenuWindow(0)),
                        ("独立窗口", d.cfg.menu_window == 1, Action::SetMenuWindow(1)),
                    ],
                },
            ]),
            SetGroup::new("新建菜单高度", "内容自适应；超过屏幕比例上限才滚动", I::View, vec![
                SetRow::MenuHeight { pct: d.cfg.menu_max_height },
            ]),
            SetGroup::new("模糊引擎", "窗口与菜单背后的模糊来源", I::Color, vec![
                SetRow::Choice {
                    icon: I::Eye, label: "引擎",
                    desc: "自研 = 抓取窗口背后的屏幕并实时模糊（推荐，Win10/11 都可用）；系统 DWM = 交给系统合成器（Win10 上会整窗变黑，仅 Win11 建议）",
                    options: vec![
                        ("自研实时", d.cfg.menu_backdrop == 1, Action::SetMenuBackdrop(1)),
                        ("系统 DWM", d.cfg.menu_backdrop == 0, Action::SetMenuBackdrop(0)),
                    ],
                },
                SetRow::Status {
                    icon: I::Shield,
                    label: "当前效果",
                    desc: if d.cfg.menu_backdrop == 1 {
                        "自研：抓取窗口背后画面并实时模糊，窗口/菜单都生效"
                    } else {
                        "系统 DWM：Win10 的 GL 交换链无逐像素 alpha，会整窗变黑"
                    },
                    value: if d.cfg.window_material == 0 {
                        "未启用（窗口材质为无）".to_owned()
                    } else if d.cfg.menu_backdrop == 1 {
                        "生效".to_owned()
                    } else {
                        "系统合成".to_owned()
                    },
                    ok: d.cfg.window_material != 0,
                },
            ]),
            SetGroup::bare(vec![SetRow::Material { for_menu: true }]),
            SetGroup::bare(vec![SetRow::Material { for_menu: false }]),
            SetGroup::bare(vec![SetRow::Info {
                icon: I::Shield,
                label: "材质引擎",
                desc: "自研离屏模糊 · 不依赖 Win11 系统背板 · 纹理预算受控",
                value: d.backdrop.engine_stats(),
            }]),
            SetGroup::bare(vec![SetRow::Background]),
        ],
        // 「曲线」：文件操作窗里画哪几条指标、每条用什么颜色。这里只把
        // `op_chart` 的当前状态翻译成行，行本身不存快照。
        SEC_CHART => {
            let chart = d.cfg.op_chart;
            let mut rows: Vec<SetRow> = crate::opchart::Series::ALL.iter()
                .map(|s| SetRow::Series { idx: s.index() as u8 })
                .collect();
            let active: Vec<&'static str> = crate::opchart::Series::ALL.iter()
                .filter(|s| chart.on(**s))
                .map(|s| s.label())
                .collect();
            let count = active.len();
            rows.push(SetRow::Action {
                icon: I::Spark,
                label: "恢复默认曲线",
                desc: "速度 + 硬盘读取 + 硬盘写入，配色回到出厂调色板".into(),
                value: active.join(" · "),
                action: Action::ResetOpChart,
            });
            // 保底规则必须写在页面上：只剩一条时再点开关不会有任何反应，
            // 不说清楚就会被当成开关坏了。`ok = false` 走警告色提醒。
            rows.push(SetRow::Status {
                icon: I::Shield,
                label: "最少保留一条曲线",
                desc: if count <= 1 {
                    "已是最后一条，再点开关会被忽略"
                } else {
                    "关到只剩一条后，开关将不再响应"
                },
                value: format!("已启用 {count} 条"),
                ok: count > 1,
            });
            // 每个序列的单位不同（B/s、个/s、%），归一化后画在同一张图上，
            // 只能看各自的形状，不能横着比高低。
            rows.push(SetRow::Info {
                icon: I::NumberRow,
                label: "纵轴归一化",
                desc: "每条曲线按自身峰值归一化，不同单位之间不可直接比较",
                value: "独立量纲".to_string(),
            });
            vec![SetGroup::new("文件操作窗曲线", "选择指标与配色", I::Spark, rows)]
        }
        SEC_LAYOUT => vec![SetGroup::bare(vec![SetRow::Layout])],
        SEC_SHORTCUTS => vec![SetGroup::bare(vec![SetRow::Shortcuts])],
        SEC_MENU => vec![SetGroup::bare(vec![SetRow::ContextMenu])],
        SEC_SYSTEM => vec![
            SetGroup::new("资源预算", "设计红线与实时用量", I::Shield, vec![
                SetRow::Info { icon: I::NumberRow, label: "单目录条目上限",
                    desc: "超出即标记截断（设计红线）", value: format!("{} 项", MAX_ENTRIES) },
                SetRow::Action { icon: I::Grid, label: "图标纹理缓存",
                    desc: format!("{:.0} KB 已用 · 按字节预算 LRU 淘汰",
                                  d.icons.used_bytes() as f32 / 1024.0),
                    value: "清理缓存".into(), action: Action::ClearCaches },
                SetRow::Action { icon: I::Document, label: "预览缓存",
                    desc: format!("{:.0} / {} KB · 文本只映射当前窗口",
                                  d.previews.used_bytes() as f32 / 1024.0,
                                  d.previews.budget_bytes() / 1024),
                    value: "清理缓存".into(), action: Action::ClearCaches },
                SetRow::Action { icon: I::Puzzle, label: "插件运行时",
                    desc: format!("{} 个描述符 · 按需实例化",
                                  crate::loader::plugin_count()),
                    value: "卸载空闲".into(), action: Action::UnloadIdlePlugins },
            ]),
            SetGroup::new("并发与线程", "后台任务与资源回收", I::HardDrive, vec![
                SetRow::Choice { icon: I::AppsList, label: "文件操作队列", desc: "复制 / 移动 / 删除最大并发",
                    options: vec![
                        ("2 路", d.max_concurrency == 2, Action::SetMaxConcurrency(2)),
                        ("4 路", d.max_concurrency == 4, Action::SetMaxConcurrency(4)),
                        ("8 路", d.max_concurrency == 8, Action::SetMaxConcurrency(8)),
                    ] },
                SetRow::Choice { icon: I::AppsList, label: "复制 / 移动策略",
                    desc: "自动实测选最快；无缓冲同卷最快；多线程可自定义",
                    options: vec![
                        ("自动", d.copy_policy == zenfile_core::model::CopyPolicy::Auto,
                         Action::SetCopyPolicy(zenfile_core::model::CopyPolicy::Auto)),
                        ("单线程", d.copy_policy == zenfile_core::model::CopyPolicy::Single,
                         Action::SetCopyPolicy(zenfile_core::model::CopyPolicy::Single)),
                        ("无缓冲", d.copy_policy == zenfile_core::model::CopyPolicy::NoBuffer,
                         Action::SetCopyPolicy(zenfile_core::model::CopyPolicy::NoBuffer)),
                        ("多线程", matches!(d.copy_policy, zenfile_core::model::CopyPolicy::Multi(_)),
                         Action::SetCopyPolicy(zenfile_core::model::CopyPolicy::Multi(d.copy_threads as u8))),
                    ] },
                SetRow::Action { icon: I::AppsList, label: "多线程线程数",
                    desc: format!("点击 +1 循环 1…{}，到顶回到 1", d.thread_limit),
                    value: format!("{} 线程", d.copy_threads),
                    action: Action::SetCopyThreads(
                        if d.copy_threads >= d.thread_limit { 1 } else { d.copy_threads + 1 }) },
                SetRow::Info { icon: I::Clock, label: "安全线程上限",
                    desc: "按 CPU 核数与并发路数自动收紧，防止资源耗尽",
                    value: format!("{} 线程", d.thread_limit) },
                SetRow::Info { icon: I::Clock, label: "空闲资源回收",
                    desc: "媒体 DLL 空闲卸载", value: "45 s / 12 s".into() },
            ]),
            SetGroup::new("关于 ZenFile", "版本、路径与许可", I::Info, vec![
                SetRow::Action { icon: I::Info, label: "版本",
                    desc: "Rust / eframe + egui".into(), value: concat!("复制 ", env!("CARGO_PKG_VERSION")).into(),
                    action: Action::CopyText(concat!("ZenFile ", env!("CARGO_PKG_VERSION"), " (Rust / eframe + egui)").into()) },
                SetRow::Action { icon: I::Apps, label: "组件",
                    desc: "exe + 3 个动态库".into(), value: "复制清单".into(),
                    action: Action::CopyText(component_list().into()) },
                SetRow::Action { icon: I::FolderOpen, label: "资源目录",
                    desc: "彩色 / 单色 SVG、主题 JSON".into(), value: "打开目录".into(),
                    action: Action::RevealFolder(crate::loader::paths().assets.clone()) },
                SetRow::Action { icon: I::Shield, label: "图标许可",
                    desc: "Fluent UI System Icons".into(), value: "复制 MIT".into(),
                    action: Action::CopyText("Fluent UI System Icons — MIT".into()) },
            ]),
        ],
        SEC_CLOUD => {
            #[cfg_attr(not(debug_assertions), allow(unused_mut))]
            let mut rows: Vec<SetRow> = crate::cloud::PROVIDERS
                .iter()
                .map(|descriptor| SetRow::Action {
                    icon: I::Cloud,
                    label: descriptor.display_name,
                    desc: format!(
                        "{} · {}",
                        cloud_auth_summary(descriptor.auth_methods),
                        cloud_account_summary(d.cloud_accounts.get(descriptor.id))
                    ),
                    value: "重新登录".into(),
                    action: Action::OpenCloudLogin {
                        provider: descriptor.id.into(),
                    },
                })
                .collect();
            #[cfg(debug_assertions)]
            rows.push(SetRow::Action {
                icon: I::Cloud,
                label: "mock（调试）",
                desc: format!(
                    "{} · {}",
                    cloud_auth_summary(crate::cloud::ui::auth_methods("mock")),
                    cloud_account_summary(d.cloud_accounts.get("mock"))
                ),
                value: "重新登录".into(),
                action: Action::OpenCloudLogin {
                    provider: "mock".into(),
                },
            });
            vec![SetGroup::new(
                "云盘账号",
                "登录状态仅保存在本机 DPAPI 保险库",
                I::Cloud,
                rows,
            )]
        }
        SEC_INTEGRATION => vec![
            SetGroup::new("接管系统资源管理器", "仅写入当前用户注册表 · 全部可一键还原", I::Link, vec![
                // 「接管文件夹打开」是唯一有多条实现路径的开关，用下拉给出
                // 三种方式。选「open 动词」会先弹风险确认（见 draw_confirm）。
                SetRow::Choice { icon: I::FolderOpen, label: "接管文件夹打开",
                    desc: "双击文件夹时的处理方式（可随时切回关闭）",
                    options: vec![
                        ("关闭", d.folder_open_mode == 0, Action::SetFolderOpenMode(0)),
                        ("默认动词（推荐）", d.folder_open_mode == 1, Action::SetFolderOpenMode(1)),
                        ("open 动词", d.folder_open_mode == 2, Action::ShowFolderVerbConfirm),
                        ("代理监视", d.folder_open_mode == 3, Action::SetFolderOpenMode(3)),
                    ] },
                SetRow::Toggle { icon: I::HardDrive, label: "接管此电脑",
                    desc: "桌面「此电脑」入口改用 ZenFile", on: d.shell_mask & 2 != 0,
                    action: Action::ToggleShellBit(1) },
                SetRow::Toggle { icon: I::AppsList, label: "接管库打开",
                    desc: "Windows 库（文档 / 图片等）入口", on: d.shell_mask & 4 != 0,
                    action: Action::ToggleShellBit(2) },
                SetRow::Toggle { icon: I::Grid, label: "接管压缩包打开",
                    desc: "zip / 7z / rar 等由 ZenFile 直接浏览", on: d.shell_mask & 8 != 0,
                    action: Action::ToggleShellBit(3) },
                SetRow::Toggle { icon: I::View, label: "文件选择接管",
                    desc: "启用常驻进程：旧式系统文件框直接替换，其它软件用全局热键",
                    on: d.shell_mask & 16 != 0,
                    action: Action::ToggleShellBit(4) },
                SetRow::Toggle { icon: I::Delete, label: "接管回收站打开",
                    desc: "桌面 / 资源管理器回收站改用 ZenFile 浏览与还原",
                    on: d.shell_mask & 32 != 0,
                    action: Action::ToggleShellBit(5) },
                SetRow::Toggle { icon: I::Keyboard, label: "接管 Win+E",
                    desc: "按 Win+E 打开 / 唤醒 ZenFile，而不是资源管理器（需常驻代理）",
                    on: d.shell_mask & 64 != 0,
                    action: Action::ToggleShellBit(6) },
                SetRow::Toggle { icon: I::FolderOpen, label: "接管「打开文件夹 / 在磁盘中显示」",
                    desc: "微信 / QQ / 浏览器 / 下载器 / IDE 里的「打开所在文件夹」「在磁盘中显示」改用 ZenFile（需常驻代理）",
                    on: d.shell_mask & 128 != 0,
                    action: Action::ToggleShellBit(7) },
            ]),
            SetGroup::new("文件选择接管", "全局热键 + 32/64 位兼容层 · 开关关闭后不残留进程", I::Link, vec![
                SetRow::Toggle { icon: I::View, label: "全局热键 Ctrl+Alt+O",
                    desc: "任意软件的打开 / 保存框中按热键，用 ZenFile 选择并回填路径",
                    on: d.pick_cfg.enable_hotkey,
                    action: Action::TogglePickHotkey },
                SetRow::Toggle { icon: I::Apps, label: "接管旧式系统文件框",
                    desc: "注入兼容层直接替换 GetOpenFileName / GetSaveFileName",
                    on: d.pick_cfg.enable_hook,
                    action: Action::TogglePickHook },
                SetRow::Toggle { icon: I::Open, label: "回填后自动确认",
                    desc: "填好路径后自动回车提交；自绘输入框建议保持关闭",
                    on: d.pick_cfg.auto_enter,
                    action: Action::TogglePickAutoEnter },
                SetRow::Info { icon: I::Document, label: "覆盖范围",
                    desc: "现代 COM 文件框 / 沙箱 / 自绘选择器无法被静默替换，一律用热键覆盖",
                    value: "热键适用于全部软件".into() },
            ]),
            SetGroup::new("注册文件打开方式", "按类型注册 ZenFile 为默认打开程序", I::Open, vec![
                SetRow::Toggle { icon: I::Grid, label: "压缩包",
                    desc: "zip 7z rar tar gz 等 13 种", on: d.shell_assoc & 1 != 0,
                    action: Action::ToggleShellBit(8) },
                SetRow::Toggle { icon: I::Document, label: "文档",
                    desc: "txt md pdf doc xls ppt 等 14 种", on: d.shell_assoc & 2 != 0,
                    action: Action::ToggleShellBit(9) },
                SetRow::Toggle { icon: I::Apps, label: "图片",
                    desc: "png jpg gif webp svg 等 11 种", on: d.shell_assoc & 4 != 0,
                    action: Action::ToggleShellBit(10) },
                SetRow::Toggle { icon: I::View, label: "音视频",
                    desc: "mp3 mp4 mkv avi wav 等 11 种", on: d.shell_assoc & 8 != 0,
                    action: Action::ToggleShellBit(11) },
                SetRow::Toggle { icon: I::Text, label: "代码与其它",
                    desc: "rs py js ts html css 等 16 种", on: d.shell_assoc & 16 != 0,
                    action: Action::ToggleShellBit(12) },
            ]),
            SetGroup::new("文件图标接管", "只补图标，不劫持已有图标", I::Color, vec![
                SetRow::Choice { icon: I::Color, label: "图标范围", desc: "选择接管哪些文件类型的图标",
                    options: vec![
                        ("关闭", d.shell_icons == 0, Action::SetShellIcons(0)),
                        ("仅接管类型", d.shell_icons == 1, Action::SetShellIcons(1)),
                        ("补全无图标类型", d.shell_icons == 2, Action::SetShellIcons(2)),
                    ] },
                SetRow::Info { icon: I::Shield, label: "保留原图标",
                    desc: "跳过 exe / 快捷方式 / 系统类型，以及原本已有图标的类型",
                    value: "可随时还原".into() },
            ]),
            SetGroup::new("应用与还原", "改动即时写入 HKCU 并通知 Explorer", I::Refresh, vec![
                SetRow::Info { icon: I::Info, label: "运行状态",
                    desc: "由组件 DLL 报告的当前生效项",
                    value: if d.shell_applied & 0x8000_0000 != 0 {
                        format!("已接管 · 掩码 {} · 图标范围 {}",
                                d.shell_applied & 0xffff, (d.shell_applied >> 16) & 0xff)
                    } else { "未接管（系统默认）".into() } },
                SetRow::Info { icon: I::Info, label: "最近操作",
                    desc: "只在点击应用或还原后更新",
                    value: d.shell_feedback.as_ref()
                        .map(|(ok, m)| format!("{} {m}", if *ok { "成功 ·" } else { "失败 ·" }))
                        .unwrap_or_else(|| "尚未应用".into()) },
            ]),
        ],
        // 「索引」是整块自绘的页面（状态卡 + 范围列表 + 时间输入），没有逐项
        // 卡片；这里给搜索补几条可检索、点一下就能跳过去的入口，否则搜「索引」
        // 会因为分区名命中而分组为空，显示成「没有匹配的设置」。
        // mini 版没有这个分区（常量是 usize::MAX，会与「系统集成」撞车），整臂裁掉。
        #[cfg(feature = "plugins")]
        SEC_INDEX => vec![
            SetGroup::new("索引", "整页：状态、范围与重建时机", I::Search, vec![
                SetRow::Action { icon: I::Search, label: "索引状态与操作",
                    desc: "立即重建、取消扫描、清空索引、释放内存".into(),
                    value: "打开".into(),
                    action: Action::SetSettingsSection(SEC_INDEX) },
                SetRow::Action { icon: I::FolderOpen, label: "索引范围",
                    desc: "添加文件夹或单个文件，逐条移除".into(),
                    value: "打开".into(),
                    action: Action::SetSettingsSection(SEC_INDEX) },
                SetRow::Action { icon: I::Clock, label: "自动索引时机",
                    desc: "空闲时重建、时间段限制、重建间隔".into(),
                    value: "打开".into(),
                    action: Action::SetSettingsSection(SEC_INDEX) },
            ]),
        ],
        _ => Vec::new(),
    }
}

#[cfg(all(test, windows, feature = "shell"))]
mod taskbar_subpage_tests {
    use super::*;

    /// 任务栏五档各画各的分组：空页与「标题和内容对不上」都算回归。
    #[test]
    fn every_taskbar_subpage_returns_its_own_groups() {
        let keywords = ["布局", "控制中心", "托盘", "通知", "外壳"];
        assert_eq!(keywords.len(), TASKBAR_PAGE_COUNT);
        for (page, keyword) in keywords.iter().enumerate() {
            assert!(TASKBAR_CHILDREN[page].0.contains(keyword),
                    "子项 {} 与关键词 {keyword} 不对应", TASKBAR_CHILDREN[page].0);
            let groups = taskbar_settings_groups(page);
            assert!(!groups.is_empty(), "子页 {page} 没有任何分组");
            assert!(groups.iter().all(|g| !g.rows.is_empty()), "子页 {page} 有空分组");
            assert!(groups.iter().any(|g| g.title.contains(keyword)),
                    "子页 {page} 的分组标题里没有「{keyword}」");
        }
    }

    /// 跨分类遗留的越界子页下标必须退到第一档，不能画成空页。
    #[test]
    fn stale_subpage_index_falls_back_to_a_real_page() {
        for page in TASKBAR_PAGE_COUNT..TASKBAR_PAGE_COUNT + 6 {
            assert!(!taskbar_settings_groups(page).is_empty(), "子页 {page} 是空页");
        }
    }
}

