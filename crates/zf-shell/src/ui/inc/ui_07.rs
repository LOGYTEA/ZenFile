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

/// 快捷键行的行首图标：每个 Cmd 显式给一个语义字形。
fn cmd_icon(cmd: Cmd) -> MonoIcon {
    match cmd {
        Cmd::NewTab => MonoIcon::Add,
        Cmd::NewWindow => MonoIcon::Apps,
        Cmd::DuplicateTab => MonoIcon::Copy,
        Cmd::DetachTab => MonoIcon::Share,
        Cmd::CloseTab => MonoIcon::Dismiss,
        Cmd::CloseOtherTabs => MonoIcon::Subtract,
        Cmd::CloseRightTabs => MonoIcon::ChevronRight,
        Cmd::NextTab => MonoIcon::ChevronDown,
        Cmd::PrevTab => MonoIcon::ChevronUp,
        Cmd::RefreshTab => MonoIcon::Refresh,
        Cmd::Back => MonoIcon::ArrowLeft,
        Cmd::Forward => MonoIcon::ArrowRight,
        Cmd::Up => MonoIcon::ArrowUp,
        Cmd::FocusAddress => MonoIcon::Location,
        Cmd::FocusSearch => MonoIcon::Search,
        Cmd::OpenSelected | Cmd::OpenWith => MonoIcon::Open,
        Cmd::SelectAll => MonoIcon::Checkmark,
        Cmd::CopySel => MonoIcon::Copy,
        Cmd::CutSel => MonoIcon::Cut,
        Cmd::Paste => MonoIcon::Paste,
        Cmd::ShowProperties => MonoIcon::Info,
        Cmd::DeleteSel => MonoIcon::Delete,
        Cmd::RenameStart => MonoIcon::Rename,
        Cmd::Refresh => MonoIcon::Refresh,
        Cmd::NewFolder => MonoIcon::FolderAdd,
        Cmd::CopyPath => MonoIcon::Link,
        Cmd::ToggleHidden => MonoIcon::EyeOff,
        Cmd::ToggleProtected => MonoIcon::Shield,
        Cmd::OpenSettings => MonoIcon::Settings,
        Cmd::ViewDetails => MonoIcon::View,
        Cmd::ViewList => MonoIcon::AppsList,
        Cmd::ViewIcons => MonoIcon::Grid,
        Cmd::TogglePreview => MonoIcon::Eye,
        Cmd::Quit => MonoIcon::Power,
    }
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

    // 顶部标题行：只画标题与图标，不画整卡外框。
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

        mono_icon(d, &lp, cmd_icon(*cmd),
                  Rect::from_min_size(egui::pos2(rr.left() + 10.0, rr.center().y - 7.0),
                                      egui::vec2(14.0, 14.0)), t.text_sub);
        text(&lp, egui::pos2(rr.left() + 30.0, rr.center().y - 9.0), Align2::LEFT_CENTER,
             cmd.label(), 11.5, t.text);
        text(&lp, egui::pos2(rr.left() + 30.0, rr.center().y + 9.0), Align2::LEFT_CENTER,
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
/// `icon` 是行首图标，渲染时统一画在行卡左侧 20px 槽位。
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
    /// 任务栏中键结束范围下拉：窗口 / 进程 / 进程树。
    CloseScope {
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
    /// 只存序列下标，颜色与开关状态每帧从配置读取，确保点击当帧更新。
    /// 视觉上跟 Toggle 行是同一类「开关卡片」，所以高度取默认的 54、
    /// 跨度占一列，栅格与隔壁的开关行严格对齐。
    Series { idx: u8 },
    /// 内嵌系统设置标签：点开在设置页内部展开对应子页，不离开 ZenFile。
    SysTab { icon: MonoIcon, label: &'static str, desc: &'static str, tab: Option<usize> },
    /// 内嵌子页的只读行：标题、说明与数值都来自当帧读取的本机数据。
    SysInfo { icon: MonoIcon, label: String, desc: String, value: String },
    /// 就地接管控件：滑条与开关直接读写本机状态，不经过 Action 队列。
    Snap { icon: MonoIcon, label: &'static str, desc: &'static str, kind: SnapKind },
    /// 就地开关：注册表或系统参数读本机值，点一下写回并广播。
    Flag { icon: MonoIcon, label: &'static str, desc: &'static str, ctl: SysFlag },
    /// 就地枚举：右侧下拉读本机当前值，选中即写回。
    Pick { icon: MonoIcon, label: &'static str, desc: &'static str, ctl: SysPick },
    /// 就地滑条：拖动只改显示，松手才落盘并广播。
    Slider { icon: MonoIcon, label: &'static str, desc: &'static str, ctl: SysSlider },
    /// 每应用条目：一行一个应用，开关写回该应用自己的条目。
    AppToggle { icon: MonoIcon, label: String, desc: String, on: bool, target: AppTarget },
    /// 枚举出来的行：名字来自本机，点一下执行对应的系统动作。
    SysAct { icon: MonoIcon, label: String, desc: String, value: String, act: SysAct },
    /// 就地文本框：直接读写注册表里的字符串项。
    SysText { icon: MonoIcon, label: &'static str, desc: &'static str, field: SysText },
}

/// 就地接管控件类型。滑条读本机当前值，拖动即写回；静音是开关。
/// 带设备下标的两个变体走 IAudioEndpointVolume，作用于该输出设备自己。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapKind { Brightness, Volume, Mute, DeviceVolume(u32), DeviceMute(u32) }

/// 普通设置行的统一高度：两行文字与右侧控件共用同一条中线。
/// 54 与曲线页栅格同一档，改这个值会牵动跨文件的布局测试。
const SET_ROW_H: f32 = 54.0;
/// 文字与轨道左缘：行首 20px 图标槽位之后统一起点。
const ROW_PAD_X: f32 = 46.0;
/// 就地枚举行的下拉宽度：固定值，不随窗口自适应。
const PICK_W: f32 = 132.0;

/// 行卡外壳：填充 + 内侧描边 + 悬停淡入。圆角沿用大卡 9 / 行卡 7 的档位阶梯。
fn row_card(p: &Painter, r: Rect, t: Theme, hover: f32) {
    let base = anim::mix(t.control_bg, t.chrome, 0.35);
    p.rect_filled(r, CornerRadius::same(7), base);
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    if hover > 0.001 {
        p.rect_filled(r, CornerRadius::same(7), anim::mix(base, t.accent, 0.20 * hover));
        p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
    }
}

/// 行首图标：所有设置行共用同一 20px 槽位。
fn row_lead_icon(d: &mut Draw, p: &Painter, r: Rect, icon: MonoIcon, color: Color32) {
    mono_icon(d, p, icon,
              Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0),
                                  egui::vec2(20.0, 20.0)), color);
}

/// 行左侧两行文字：标题在上、说明在下，基线固定，右侧控件左边界之外不落字。
fn row_text(p: &Painter, r: Rect, label: &str, desc: &str, right: f32,
            label_color: Color32, t: Theme) {
    let tw = (right - r.left() - ROW_PAD_X - 10.0).max(28.0);
    text(p, egui::pos2(r.left() + ROW_PAD_X, r.center().y - 9.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, tw), 12.5, label_color);
    text(p, egui::pos2(r.left() + ROW_PAD_X, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
}

/// 只读数据行：右侧是当帧读到的值。
fn row_info(d: &mut Draw, p: &Painter, r: Rect, icon: MonoIcon,
            label: &str, desc: &str, value: &str) {
    let t = d.theme;
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, t.text_sub);
    let vw = (r.width() * 0.36).max(40.0);
    row_text(p, r, label, desc, r.right() - 16.0 - vw, t.text, t);
    text(p, egui::pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER,
         &fit(p, value, 11.5, vw), 11.5, t.text_sub);
}

/// 开关行：整行可点，右侧是沿用设置页配色的开关。
fn row_toggle(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
              label: &str, desc: &str, on: bool, action: Action) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("set-toggle", label)), Sense::click());
    let hh = anim::fade(d.ctx, ("set-toggle-h", label), resp.hovered(), anim::HOVER);
    row_card(p, r, t, hh);
    row_lead_icon(d, p, r, icon, t.text);
    let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    row_text(p, r, label, desc, sw.left() - 6.0, t.text, t);
    set_switch(d, p, sw, ("set-switch", label), &resp, on, switch_on(t), hh);
    if released_r(d, &resp) { emit(d, action); }
}

impl SetRow {
    /// 大卡片 / 蓝图 / 快捷键表格自己就是整块画布，不能拆列。
    fn full_width(&self) -> bool {
        // 系统子页的只读数据与就地控件占满整行：型号、容量这些值放一列必被截断。
        matches!(self, SetRow::Zoom | SetRow::MenuHeight { .. } | SetRow::Material { .. }
            | SetRow::Background | SetRow::Layout | SetRow::Shortcuts
            | SetRow::ContextMenu | SetRow::SysInfo { .. } | SetRow::Snap { .. }
            | SetRow::Slider { .. } | SetRow::AppToggle { .. } | SetRow::SysText { .. })
    }

    /// 每个普通项固定占一列，一行三个；文字放行内截断，不因文字长而扩列。
    /// 大画布整行；延时轨道与就地下拉在列宽不足时整行独占。
    fn span(&self, cols: usize, unit: f32, _gap: f32, _p: &Painter) -> usize {
        if self.full_width() || unit < self.min_width() { cols.max(1) } else { 1 }
    }

    /// 行首图标槽 46 之后要留出固定的右侧几何：延时轨道 178、就地下拉 12+132。
    fn min_width(&self) -> f32 {
        match self {
            SetRow::Delay { .. } => ROW_PAD_X + 10.0 + 178.0,
            SetRow::Pick { .. } => ROW_PAD_X + 10.0 + 12.0 + PICK_W,
            _ => 0.0,
        }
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
            // 普通行高度一致：标题、说明与右侧控件都在同一行高中居中。
            _ => SET_ROW_H,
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
            SetRow::SysTab { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::SysInfo { label, desc, .. } => (label.clone(), desc.clone()),
            SetRow::Snap { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Flag { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Pick { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Slider { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::AppToggle { label, desc, .. } => (label.clone(), desc.clone()),
            SetRow::SysAct { label, desc, .. } => (label.clone(), desc.clone()),
            SetRow::SysText { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Choice { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::ColumnScope { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::CloseScope { label, desc, .. } => (label.to_string(), desc.to_string()),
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
    /// 分组标题左侧的 18px 图标。
    icon: MonoIcon,
    rows: Vec<SetRow>,
    /// 自定义大卡片自带表头，分组不再画外层卡片。
    bare: bool,
    /// 保持作者写下的顺序：系统页要按 Windows 设置的标签次序排，不吃拼音排序。
    ordered: bool,
}

impl SetGroup {
    fn new(title: &'static str, desc: &'static str, icon: MonoIcon,
           rows: Vec<SetRow>) -> Self {
        SetGroup { title, desc, icon, rows, bare: false, ordered: false }
    }
    fn bare(rows: Vec<SetRow>) -> Self {
        SetGroup { title: "", desc: "", icon: MonoIcon::Apps, rows, bare: true,
                   ordered: true }
    }
    /// 系统页专用：分组与行都按写下的次序呈现。
    fn fixed(title: &'static str, desc: &'static str, icon: MonoIcon,
             rows: Vec<SetRow>) -> Self {
        SetGroup { title, desc, icon, rows, bare: false, ordered: true }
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
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, MonoIcon::ZoomIn, t.text);
    row_text(p, r, "界面缩放", "同步作用于行高、图标与字号；Ctrl+滚轮亦可",
             r.right() - 170.0, t.text, t);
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
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, MonoIcon::NumberRow, t.text);
    text(p, egui::pos2(r.left() + ROW_PAD_X, r.top() + 20.0), Align2::LEFT_CENTER,
         "新建菜单最大高度", 12.5, t.text);
    text(p, egui::pos2(r.left() + ROW_PAD_X, r.top() + 38.0), Align2::LEFT_CENTER,
         "按屏幕高度自适应，超出部分滚动", 10.5, t.text_sub);

    let track = Rect::from_min_size(
        egui::pos2(r.left() + ROW_PAD_X, r.bottom() - 19.0),
        egui::vec2((r.width() - ROW_PAD_X - 72.0).max(80.0), 12.0));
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
            row_toggle(d, ui, p, r, *icon, label, desc, *on, action.clone()),
        SetRow::Info { icon, label, desc, value } => row_info(d, p, r, *icon, label, desc, value),
        SetRow::Status { icon, label, desc, value, ok } => {
            let t = d.theme;
            row_card(p, r, t, 0.0);
            row_lead_icon(d, p, r, *icon, if *ok { t.text_sub } else { t.danger });
            let vw = (r.width() * 0.36).max(40.0);
            row_text(p, r, label, desc, r.right() - 16.0 - vw, t.text, t);
            // 状态文字按 ok 切换颜色，并用 fade 过渡，避免改设置时闪一下。
            let on = anim::fade(d.ctx, ("set-status", *label), *ok, anim::NORMAL);
            let color = anim::mix(t.danger, t.accent, on);
            text(p, egui::pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER,
                 &fit(p, value, 11.5, vw), 11.5, color);
        }
        SetRow::Action { icon, label, desc, value, action } => {
            if action_row(d, ui, p, r, *icon, label, desc, value, label) {
                emit(d, action.clone());
            }
        }
        SetRow::Choice { icon, label, desc, options } =>
            set_choices(d, ui, p, r, *icon, label, desc, options.clone()),
        SetRow::ColumnScope { icon, label, desc, scope } => {
            let t = d.theme;
            row_card(p, r, t, 0.0);
            row_lead_icon(d, p, r, *icon, t.text);
            let selected = if *scope == 1 { "全局" } else { "当前目录" };
            let combo_rect = Rect::from_min_size(
                egui::pos2(r.right() - 132.0, r.center().y - 14.0), egui::vec2(118.0, 28.0));
            row_text(p, r, label, desc, combo_rect.left(), t.text, t);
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
        SetRow::CloseScope { icon, label, desc, scope } => {
            let t = d.theme;
            row_card(p, r, t, 0.0);
            row_lead_icon(d, p, r, *icon, t.text);
            let selected = match *scope { 1 => "进程", 2 => "进程树", _ => "窗口" };
            let combo_rect = Rect::from_min_size(
                egui::pos2(r.right() - 132.0, r.center().y - 14.0), egui::vec2(118.0, 28.0));
            row_text(p, r, label, desc, combo_rect.left(), t.text, t);
            let mut picked = *scope;
            ui.put(combo_rect, |ui: &mut egui::Ui| {
                egui::ComboBox::from_id_salt("taskbar-close-scope")
                    .selected_text(selected)
                    .width(118.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut picked, 0, "窗口");
                        ui.selectable_value(&mut picked, 1, "进程");
                        ui.selectable_value(&mut picked, 2, "进程树");
                    })
                    .response
            });
            if picked != *scope {
                emit(d, Action::SetCloseScope(picked));
            }
        }
        SetRow::Delay { icon, label, desc, ms, min_ms, max_ms, action } => {
            let t = d.theme;
            row_card(p, r, t, 0.0);
            row_lead_icon(d, p, r, *icon, t.text);
            let track = Rect::from_min_size(
                egui::pos2(r.right() - 120.0 - 12.0 - 46.0, r.center().y - 2.0),
                egui::vec2(120.0, 4.0));
            row_text(p, r, label, desc, track.left(), t.text, t);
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
        SetRow::SysTab { icon, label, desc, tab } =>
            set_systab(d, ui, p, r, *icon, label, desc, *tab),
        SetRow::SysInfo { icon, label, desc, value } => row_info(d, p, r, *icon, label, desc, value),
        SetRow::Snap { icon, label, desc, kind } =>
            set_snap(d, ui, p, r, *icon, label, desc, *kind),
        SetRow::Flag { icon, label, desc, ctl } =>
            set_flag(d, ui, p, r, *icon, label, desc, *ctl),
        SetRow::Pick { icon, label, desc, ctl } =>
            set_pick(d, ui, p, r, *icon, label, desc, *ctl),
        SetRow::Slider { icon, label, desc, ctl } =>
            set_slider(d, ui, p, r, *icon, label, desc, *ctl),
        SetRow::AppToggle { icon, label, desc, on, target } =>
            set_app_toggle(d, ui, p, r, *icon, label, desc, *on, target),
        SetRow::SysAct { icon, label, desc, value, act } => {
            if action_row(d, ui, p, r, *icon, label, desc, value, label) {
                run_sys_act_row(d, label, act);
            }
        }
        SetRow::SysText { icon, label, desc, field } =>
            set_sys_text(d, ui, p, r, *icon, label, desc, *field),
    }
}

/// 行内动作按钮外壳：返回是否被点下。右侧是按钮，不是只读文字。
fn action_row(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
              label: &str, desc: &str, value: &str, key: &str) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("set-act", key)), Sense::click());
    let ah = anim::fade(d.ctx, ("set-act-h", key), resp.hovered(), anim::HOVER);
    row_card(p, r, t, ah);
    row_lead_icon(d, p, r, icon, t.text);
    let vw = (r.width() * 0.42).clamp(80.0, 190.0);
    row_text(p, r, label, desc, r.right() - 12.0 - vw, t.text, t);
    let br = Rect::from_min_size(egui::pos2(r.right() - 12.0 - vw, r.center().y - 13.0),
                                 egui::vec2(vw, 26.0));
    p.rect_filled(br, CornerRadius::same(5),
                  anim::mix(anim::dim(t.accent, 0.14), t.accent, 0.35 * ah));
    text(p, br.center(), Align2::CENTER_CENTER, &fit(p, value, 10.5, vw - 10.0), 10.5,
         anim::mix(t.accent, t.on_accent, ah));
    released_r(d, &resp)
}

/// 「设置-系统」里一条可展开的标签：点一下就在设置页内部打开对应子页。
fn set_systab(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, tab: Option<usize>,
) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("set-systab", label)), Sense::click());
    let hh = anim::fade(d.ctx, ("set-systab-h", label), resp.hovered(), anim::HOVER);
    row_card(p, r, t, hh);
    row_lead_icon(d, p, r, icon, t.text);
    let vw = 78.0_f32;
    row_text(p, r, label, desc, r.right() - 12.0 - vw, t.text, t);
    let br = Rect::from_min_size(egui::pos2(r.right() - 12.0 - vw, r.center().y - 13.0),
                                 egui::vec2(vw, 26.0));
    let (chip, chip_on) = match tab {
        Some(_) => ("在页内打开", true),
        None => ("返回列表", false),
    };
    p.rect_filled(br, CornerRadius::same(5),
                  if chip_on { anim::mix(anim::dim(t.accent, 0.14), t.accent, 0.35 * hh) }
                  else { anim::dim(t.control_hover, 0.7) });
    text(p, br.center(), Align2::CENTER_CENTER, chip, 10.0,
         if chip_on { anim::mix(t.accent, t.on_accent, hh) } else { t.text_sub });
    if released_r(d, &resp) {
        let page = settings_system_page(d.ctx);
        match tab {
            Some(tab) => {
                set_settings_system_tab(d.ctx, page, tab);
                // 子页换了要重播入场：与分类切换共用同一条 reveal 动画。
                d.press.settings_page_scroll = 0.0;
                d.ctx.request_repaint();
            }
            None => {
                clear_settings_system_tab(d.ctx);
                d.press.settings_page_scroll = 0.0;
                d.ctx.request_repaint();
            }
        }
    }
}

/// 就地接管的滑条 / 开关：拖动、点击立刻写回本机，读不到就整行禁用。
fn set_snap(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, kind: SnapKind,
) {
    let t = d.theme;
    let now = snap_read(kind);
    let enabled = now.is_some();
    let pct = now.unwrap_or(0);
    let tag = snap_tag(kind);
    let key = tag.as_str();
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, if enabled { t.text } else { t.text_faint });
    let mute = matches!(kind, SnapKind::Mute | SnapKind::DeviceMute(_));
    let ctrl_left = if mute { r.right() - 46.0 } else { r.right() - 178.0 };
    row_text(p, r, label, desc, ctrl_left,
             if enabled { t.text } else { t.text_faint }, t);
    if mute {
        let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                     egui::vec2(36.0, 20.0));
        let resp = ui.interact(r, ui.id().with(("set-snap", key)), Sense::click());
        let hh = anim::fade(d.ctx, ("set-snap-h", key), resp.hovered() && enabled,
                            anim::HOVER);
        let on = pct == 0;
        if enabled { set_switch(d, p, sw, ("set-snap-sw", key), &resp, !on, switch_on(t), hh); }
        if enabled && released_r(d, &resp) {
            snap_toggle_mute(kind);
            audio_cache_clear();
            d.ctx.request_repaint();
        }
        return;
    }
    let track = Rect::from_min_size(
        egui::pos2(r.right() - 120.0 - 12.0 - 46.0, r.center().y - 2.0),
        egui::vec2(120.0, 4.0));
    let resp = ui.interact(track.expand2(egui::vec2(4.0, 12.0)),
                           ui.id().with(("set-snap-track", key)), Sense::click_and_drag());
    let frac = pct as f32 / 100.0;
    p.rect_filled(track, CornerRadius::same(2),
                  if enabled { t.control_border } else { anim::dim(t.control_border, 0.5) });
    p.rect_filled(
        Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
        CornerRadius::same(2), if enabled { t.accent } else { t.text_faint });
    p.circle_filled(egui::pos2(track.left() + track.width() * frac, track.center().y),
                    5.0, if enabled { t.accent } else { t.text_faint });
    let value = if enabled { format!("{pct}%") } else { "不可用".to_owned() };
    text(p, egui::pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER,
         &value, 11.5, if enabled { t.text } else { t.text_faint });
    if enabled && (resp.clicked() || resp.dragged()) && layer_topmost(ui, track) {
        if let Some(q) = resp.interact_pointer_pos() {
            let f = ((q.x - track.left()) / track.width()).clamp(0.0, 1.0);
            snap_write(kind, (f * 100.0).round() as u32);
            audio_cache_clear();
            d.ctx.request_repaint();
        }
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
        // 标题图标占 18px 槽位，标题文字左缘固定在卡片内 40。
        mono_icon(d, p, g.icon,
                  Rect::from_min_size(egui::pos2(r.left() + 14.0, r.top() + 11.0),
                                      egui::vec2(18.0, 18.0)), t.text_sub);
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

fn about_group() -> SetGroup {
    use MonoIcon as I;
    SetGroup::new("关于 ZenFile", "版本、路径与许可", I::Info, vec![
        SetRow::Action { icon: I::Tag, label: "版本",
            desc: "Rust / eframe + egui".into(), value: concat!("复制 ", env!("CARGO_PKG_VERSION")).into(),
            action: Action::CopyText(concat!("ZenFile ", env!("CARGO_PKG_VERSION"), " (Rust / eframe + egui)").into()) },
        SetRow::Action { icon: I::Apps, label: "组件",
            desc: "exe + 3 个动态库".into(), value: "复制清单".into(),
            action: Action::CopyText(component_list().into()) },
        SetRow::Action { icon: I::FolderOpen, label: "资源目录",
            desc: "彩色 / 单色 SVG、主题 JSON".into(), value: "打开目录".into(),
            action: Action::RevealFolder(crate::loader::paths().assets.clone()) },
        SetRow::Action { icon: I::Key, label: "图标许可",
            desc: "Fluent UI System Icons".into(), value: "复制 MIT".into(),
            action: Action::CopyText("Fluent UI System Icons — MIT".into()) },
    ])
}

/// 按中文显示名的拼音首字母排序。覆盖设置页实际用到的首字；未收录的汉字
/// 按码位排到 Z 之后，保证排序稳定、可测试，不引入外部词库。
fn pinyin_initial(s: &str) -> u8 {
    let c = s.chars().next().unwrap_or('\0');
    if c.is_ascii() { return c.to_ascii_uppercase() as u8; }
    const TABLE: &[(u8, &str)] = &[
        (b'A', "啊阿"), (b'B', "八白包保备本比避编并发不部布"),
        (b'C', "菜参操查常超成程处传创磁存错插"),
        (b'D', "大带单当到灯等地第调顶动独短登电"),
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

fn taskbar_spacing_tight() -> bool {
    #[cfg(all(windows, feature = "shell"))]
    { crate::shellmode::icon_spacing_tight() }
    #[cfg(not(all(windows, feature = "shell")))]
    { true }
}

/// 外壳自己的勾选项：`pin_first` 落在 pinned.json，其余落在 barmenu.json。
fn local_flag(key: &'static str) -> bool {
    #[cfg(all(windows, feature = "shell"))]
    {
        match key {
            "pin_first" => crate::shellmode::taskbar::pinned::new_pin_first(),
            _ => crate::shellmode::taskbar::barmenus::flag_on(key),
        }
    }
    #[cfg(not(all(windows, feature = "shell")))]
    { let _ = key; true }
}

fn set_local_flag(key: &'static str, on: bool) -> Result<(), String> {
    #[cfg(all(windows, feature = "shell"))]
    {
        match key {
            "pin_first" => crate::shellmode::taskbar::pinned::set_new_pin_first(on),
            _ => { crate::shellmode::taskbar::barmenus::set_flag(key, on); Ok(()) }
        }
    }
    #[cfg(not(all(windows, feature = "shell")))]
    { let _ = (key, on); Err("外壳配置仅 Windows 版可写".into()) }
}

fn settings_sort_key(s: &str) -> (u8, String) {
    (pinyin_initial(s), s.to_lowercase())
}

fn sort_settings_groups(groups: &mut [SetGroup]) {
    // 系统页按 Windows 设置的标签次序呈现，不吃拼音排序。
    if groups.iter().all(|g| g.ordered) { return; }
    groups.sort_by(|a, b| {
        if a.bare != b.bare { return b.bare.cmp(&a.bare); }
        // 外跳分组永远排在页内条目之后：用户先看到能就地改的东西。
        let (ae, be) = (a.title == SYSTEM_EXTERNAL_GROUP, b.title == SYSTEM_EXTERNAL_GROUP);
        if ae != be { return ae.cmp(&be); }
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

/// 设置分区的分组内容；精简发行排除无对应实现的入口。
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
        SEC_SYSTEM => system_page_groups(d.ctx, settings_system_page(d.ctx)),
        _ => legacy_settings_groups_full(d, sec, show_hidden, show_protected, mode, sort),
    }
}

fn about_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::new("资源预算", "设计红线与实时用量", I::Shield, vec![
            SetRow::Info { icon: I::NumberRow, label: "单目录条目上限",
                desc: "超出即标记截断（设计红线）", value: format!("{} 项", MAX_ENTRIES) },
            SetRow::Action { icon: I::Puzzle, label: "插件运行时",
                desc: format!("{} 个描述符 · 按需实例化",
                              crate::loader::plugin_count()),
                value: "卸载空闲".into(), action: Action::UnloadIdlePlugins },
        ]),
        about_group(),
    ]
}

/// 「设置-系统」内嵌子页的下标。
const SYS_TAB_DISPLAY: usize = 0;
const SYS_TAB_SOUND: usize = 1;
const SYS_TAB_NOTIFY: usize = 2;
const SYS_TAB_POWER: usize = 3;
const SYS_TAB_STORAGE: usize = 4;
const SYS_TAB_ABOUT: usize = 5;
const SYS_TAB_DATETIME: usize = 6;
const SYS_TAB_LANGUAGE: usize = 7;
const SYS_TAB_COLORS: usize = 8;
const SYS_TAB_MOUSE: usize = 9;
const SYS_TAB_STARTUP: usize = 10;
const SYS_TAB_GAMEBAR: usize = 11;
const SYS_TAB_GAMEDVR: usize = 12;
const SYS_TAB_GAMEMODE: usize = 13;
const SYS_TAB_EASE_KEYBOARD: usize = 14;
const SYS_TAB_EASE_MOUSE: usize = 15;
const SYS_TAB_WEBCAM: usize = 16;
const SYS_TAB_MIC: usize = 17;
const SYS_TAB_NOTIFICATIONS: usize = 18;
const SYS_TAB_POWERSLEEP: usize = 19;
const SYS_TAB_WU_OPTIONS: usize = 20;
const SYS_TAB_WU_HISTORY: usize = 21;
const SYS_TAB_DISPLAY_ADV: usize = 22;
const SYS_TAB_STORAGE_SENSE: usize = 23;
const SYS_TAB_WALLPAPER: usize = 24;
const SYS_TAB_THEMES: usize = 25;
const SYS_TAB_LOCKSCREEN: usize = 26;
const SYS_TAB_START: usize = 27;
const SYS_TAB_TASKBAR_SYS: usize = 28;
const SYS_TAB_ETHERNET: usize = 29;
const SYS_TAB_VPN: usize = 30;
const SYS_TAB_PROXY: usize = 31;
const SYS_TAB_PRINTERS: usize = 32;
const SYS_TAB_IMAGING: usize = 33;
const SYS_TAB_USB: usize = 34;
const SYS_TAB_APPS: usize = 35;
const SYS_TAB_OPTIONAL: usize = 36;
const SYS_TAB_YOURINFO: usize = 37;
const SYS_TAB_USERS: usize = 38;
const SYS_TAB_SPEECH: usize = 39;
const SYS_TAB_SOUND_DEVICES: usize = 40;
const SYS_TAB_WIFI: usize = 41;
const SYS_TAB_BLUETOOTH: usize = 42;
const SYS_TAB_NARRATOR: usize = 43;
const SYS_TAB_MAGNIFIER: usize = 44;
const SYS_TAB_COLORFILTER: usize = 45;
const SYS_TAB_LOCATION: usize = 46;
const SYS_TAB_UPDATE: usize = 47;
const SYS_TAB_UPDATE_PAUSE: usize = 48;
const SYS_TAB_COUNT: usize = 49;

/// 每页登记在册的内嵌子页。下标全局唯一，但只有登记在本页的才可打开；
/// 跨页遗留的下标一律退回标签列表，不会画出别的页的子页。
fn system_page_tabs(page: usize) -> &'static [usize] {
    match page {
        0 => &[SYS_TAB_DISPLAY, SYS_TAB_DISPLAY_ADV, SYS_TAB_SOUND, SYS_TAB_SOUND_DEVICES,
               SYS_TAB_NOTIFY, SYS_TAB_NOTIFICATIONS, SYS_TAB_POWER, SYS_TAB_POWERSLEEP,
               SYS_TAB_STORAGE, SYS_TAB_STORAGE_SENSE, SYS_TAB_ABOUT],
        1 => &[SYS_TAB_COLORS, SYS_TAB_WALLPAPER, SYS_TAB_THEMES, SYS_TAB_LOCKSCREEN,
               SYS_TAB_START, SYS_TAB_TASKBAR_SYS],
        2 => &[SYS_TAB_WIFI, SYS_TAB_ETHERNET, SYS_TAB_VPN, SYS_TAB_PROXY],
        3 => &[SYS_TAB_BLUETOOTH, SYS_TAB_MOUSE, SYS_TAB_PRINTERS, SYS_TAB_IMAGING,
               SYS_TAB_USB],
        4 => &[SYS_TAB_STARTUP, SYS_TAB_APPS, SYS_TAB_OPTIONAL],
        5 => &[SYS_TAB_YOURINFO, SYS_TAB_USERS],
        6 => &[SYS_TAB_DATETIME, SYS_TAB_LANGUAGE, SYS_TAB_SPEECH],
        7 => &[SYS_TAB_GAMEBAR, SYS_TAB_GAMEDVR, SYS_TAB_GAMEMODE],
        8 => &[SYS_TAB_NARRATOR, SYS_TAB_MAGNIFIER, SYS_TAB_COLORFILTER,
               SYS_TAB_EASE_KEYBOARD, SYS_TAB_EASE_MOUSE],
        9 => &[SYS_TAB_WEBCAM, SYS_TAB_MIC, SYS_TAB_LOCATION],
        10 => &[SYS_TAB_UPDATE, SYS_TAB_WU_HISTORY, SYS_TAB_WU_OPTIONS,
                SYS_TAB_UPDATE_PAUSE],
        _ => &[],
    }
}

/// 内嵌子页状态：`(所属系统页, 子页下标)`。带上页号是为了切换左侧子页时
/// 不会把上一页的详情留在新页面上。
const SYS_TAB_ID: &str = "zf-settings-system-tab";

/// 子页末尾那组纯外跳入口的标题，排序时整体沉到最后。
const SYSTEM_EXTERNAL_GROUP: &str = "仍需系统设置";

fn settings_system_tab(ctx: &egui::Context, page: usize) -> Option<usize> {
    let slot: Option<(usize, usize)> = ctx.data(|m| m.get_temp(Id::new(SYS_TAB_ID)));
    match slot {
        Some((p, tab)) if p == page && tab < SYS_TAB_COUNT
            && system_page_tabs(page).contains(&tab) => Some(tab),
        _ => None,
    }
}

fn set_settings_system_tab(ctx: &egui::Context, page: usize, tab: usize) {
    ctx.data_mut(|m| m.insert_temp(Id::new(SYS_TAB_ID), (page, tab)));
}

fn clear_settings_system_tab(ctx: &egui::Context) {
    ctx.data_mut(|m| m.remove::<(usize, usize)>(Id::new(SYS_TAB_ID)));
}

/// 入场动画的 token：内嵌子页换了要重播，与分类 / 子页切换共用同一条 reveal。
fn system_tab_token(ctx: &egui::Context, sec: usize, page: usize) -> usize {
    if sec != SEC_SYSTEM { return 0; }
    settings_system_tab(ctx, page).map_or(0, |t| t + 1)
}

fn system_page_groups(ctx: &egui::Context, page: usize) -> Vec<SetGroup> {
    if let Some(groups) = system_tab_groups(ctx, page) {
        return groups;
    }
    system_page_list(page)
}

/// 本页的标签列表。搜索也走这一份：查询命中的是标签本身，不是停在详情里。
fn system_page_list(page: usize) -> Vec<SetGroup> {
    use MonoIcon as I;
    match page {
        0 => vec![
            SetGroup::fixed("显示", "分辨率、刷新率与亮度", I::Desktop, vec![
                sys_tab_row(I::Desktop, "显示", "当前分辨率、刷新率与亮度滑条", SYS_TAB_DISPLAY),
                sys_tab_row(I::Grid, "高级显示", "全部显示模式与实时切换",
                            SYS_TAB_DISPLAY_ADV),
            ]),
            SetGroup::fixed("声音", "输出音量与静音", I::Speaker2, vec![
                sys_tab_row(I::Speaker2, "声音", "主音量滑条与静音开关", SYS_TAB_SOUND),
                sys_tab_row(I::PlugConnected, "声音设备", "输出设备列表、每设备音量与静音",
                            SYS_TAB_SOUND_DEVICES),
            ]),
            SetGroup::fixed("通知", "通知中心与专注", I::Alert, vec![
                sys_tab_row(I::Megaphone, "通知和操作", "ZenFile 通知条数与最近一条", SYS_TAB_NOTIFY),
                sys_tab_row(I::AppsList, "系统通知", "总开关与每应用通知", SYS_TAB_NOTIFICATIONS),
                SetRow::Flag { icon: I::Alert, label: "通知横幅",
                    desc: "写 PushNotifications\\ToastEnabled，关闭后系统不再弹横幅",
                    ctl: SysFlag::ToastEnabled },
            ]),
            SetGroup::fixed("电源和电池", "供电方式、电量与剩余时间", I::Battery10, vec![
                sys_tab_row(I::Battery10, "电源和电池", "供电状态、电量与剩余时间", SYS_TAB_POWER),
                sys_tab_row(I::Moon, "屏幕和睡眠", "关闭屏幕与进入睡眠的时间", SYS_TAB_POWERSLEEP),
            ]),
            SetGroup::fixed("存储", "各磁盘总量、可用空间与占用率", I::HardDrive, vec![
                sys_tab_row(I::HardDrive, "存储", "各磁盘总量、可用与占用率", SYS_TAB_STORAGE),
                sys_tab_row(I::Refresh, "存储感知", "临时文件、回收站与下载的自动清理",
                            SYS_TAB_STORAGE_SENSE),
            ]),
            SetGroup::fixed("关于", "设备规格与系统版本", I::Info, vec![
                sys_tab_row(I::Info, "关于", "处理器、内存、显卡与系统版本", SYS_TAB_ABOUT),
            ]),
        ],
        1 => vec![
            SetGroup::fixed("背景", "图片、纯色与幻灯片", I::Image, vec![
                sys_tab_row(I::Image, "背景", "壁纸文件、填充方式与纯色桌面", SYS_TAB_WALLPAPER),
            ]),
            SetGroup::fixed("颜色", "深浅模式与强调色", I::Color, vec![
                sys_tab_row(I::Color, "颜色和透明度", "深浅模式、透明效果与强调色", SYS_TAB_COLORS),
                sys_tab_row(I::Spark, "主题", "本机主题包与一键应用", SYS_TAB_THEMES),
            ]),
            SetGroup::fixed("锁屏和开始", "锁屏、开始菜单与任务栏", I::LockClosed, vec![
                sys_tab_row(I::LockClosed, "锁屏界面", "轮换开关与缓存图片数", SYS_TAB_LOCKSCREEN),
                sys_tab_row(I::Apps, "开始", "最近文档、推荐内容与账户提醒", SYS_TAB_START),
                sys_tab_row(I::Desktop, "系统任务栏", "小图标、任务视图与应用按钮",
                            SYS_TAB_TASKBAR_SYS),
            ]),
        ],
        2 => vec![
            SetGroup::fixed("无线和有线", "Wi-Fi、以太网与热点", I::Wifi1, vec![
                sys_tab_row(I::Wifi1, "Wi-Fi", "可用网络、信号与已有配置的连接", SYS_TAB_WIFI),
                sys_tab_row(I::Link, "以太网", "本机网卡、IPv4 与链路速率", SYS_TAB_ETHERNET),
                system_row_external(I::Share, "移动热点", "ms-settings:network-mobilehotspot"),
            ]),
            SetGroup::fixed("VPN 和代理", "远程网络与代理服务器", I::Shield, vec![
                sys_tab_row(I::Shield, "VPN", "已配置连接、拨号与挂断", SYS_TAB_VPN),
                sys_tab_row(I::Globe, "代理", "启用开关、代理服务器与 PAC 地址",
                            SYS_TAB_PROXY),
            ]),
        ],
        3 => vec![
            SetGroup::fixed("蓝牙", "配对、设备与发现", I::Bluetooth, vec![
                sys_tab_row(I::Bluetooth, "蓝牙", "收发器状态与已配对设备", SYS_TAB_BLUETOOTH),
            ]),
            SetGroup::fixed("设备和打印机", "打印机、鼠标、摄像头与 USB", I::Print, vec![
                sys_tab_row(I::Print, "打印机和扫描仪", "打印机列表与默认打印机", SYS_TAB_PRINTERS),
                sys_tab_row(I::Cursor, "鼠标和触摸板", "指针速度、双击速度与触摸板", SYS_TAB_MOUSE),
                sys_tab_row(I::Camera, "摄像头", "imaging 类设备与本机相机", SYS_TAB_IMAGING),
                sys_tab_row(I::PlugConnected, "USB", "USB 设备列表与弹出", SYS_TAB_USB),
            ]),
        ],
        4 => {
            let mut defaults = association_rows();
            defaults.push(system_row_external(I::Open, "更改默认应用", "ms-settings:defaultapps"));
            defaults.push(sys_tab_row(I::Power, "启动应用", "开机自启项的启用与禁用",
                                      SYS_TAB_STARTUP));
            vec![
                SetGroup::fixed("应用和功能", "安装、卸载与可选功能", I::Apps, vec![
                    sys_tab_row(I::AppsList, "应用和功能", "已安装程序、大小与卸载", SYS_TAB_APPS),
                    sys_tab_row(I::Puzzle, "可选功能", "可选功能清单，写入需管理员",
                                SYS_TAB_OPTIONAL),
                ]),
                SetGroup::fixed("默认应用和启动", "默认打开方式与开机启动", I::Open, defaults),
            ]
        }
        5 => vec![
            SetGroup::fixed("账户", "账户信息、家庭与工作", I::Person, vec![
                sys_tab_row(I::Person, "账户信息", "用户名、域或工作组与账户类型",
                            SYS_TAB_YOURINFO),
                sys_tab_row(I::People, "其他用户", "本地用户列表与管理员组成员", SYS_TAB_USERS),
                system_row_external(I::Key, "访问工作或学校", "ms-settings:workplace"),
            ]),
            SetGroup::fixed("登录选项", "登录方式与安全", I::LockClosed, vec![
                system_row_external(I::Key, "登录选项", "ms-settings:signinoptions"),
            ]),
        ],
        6 => vec![
            SetGroup::fixed("日期和时间", "时区、时间与 UTC 偏移", I::Clock, vec![
                sys_tab_row(I::Calendar, "日期和时间", "当前时间、时区与 UTC 偏移", SYS_TAB_DATETIME),
            ]),
            SetGroup::fixed("语言和区域", "语言、键盘布局与区域", I::Text, vec![
                sys_tab_row(I::Globe, "语言和区域", "已安装的键盘布局与系统区域", SYS_TAB_LANGUAGE),
                sys_tab_row(I::Mic, "语音", "在线语音隐私开关与语音包", SYS_TAB_SPEECH),
            ]),
        ],
        7 => vec![SetGroup::fixed("游戏", "游戏栏、捕获与游戏模式", I::XboxController, vec![
            sys_tab_row(I::PanelRight, "游戏栏", "游戏栏与开机启动面板", SYS_TAB_GAMEBAR),
            sys_tab_row(I::Record, "捕获", "后台录制与捕获总开关", SYS_TAB_GAMEDVR),
            sys_tab_row(I::XboxController, "游戏模式", "游戏模式与自动启用", SYS_TAB_GAMEMODE),
        ])],
        8 => vec![SetGroup::fixed("辅助功能", "视觉、听觉、键盘与鼠标", I::Accessibility, vec![
            sys_tab_row(I::Megaphone, "讲述人", "运行状态与启动 Narrator.exe", SYS_TAB_NARRATOR),
            sys_tab_row(I::ZoomIn, "放大镜", "放大倍数与启动 Magnify.exe", SYS_TAB_MAGNIFIER),
            sys_tab_row(I::Color, "颜色滤镜", "总开关与六种滤镜类型", SYS_TAB_COLORFILTER),
            sys_tab_row(I::Keyboard, "键盘", "粘滞键、切换键与筛选键", SYS_TAB_EASE_KEYBOARD),
            sys_tab_row(I::Cursor, "鼠标键和指针", "鼠标键开关与指针大小", SYS_TAB_EASE_MOUSE),
        ])],
        9 => vec![SetGroup::fixed("隐私和安全性", "权限、相机、麦克风与安全中心", I::Shield, vec![
            system_row_external(I::Shield, "Windows 安全中心", "ms-settings:windowsdefender"),
            sys_tab_row(I::Camera, "相机", "访问总开关与每应用授权", SYS_TAB_WEBCAM),
            sys_tab_row(I::Mic, "麦克风", "访问总开关与每应用授权", SYS_TAB_MIC),
            sys_tab_row(I::Location, "位置", "访问总开关与每应用授权", SYS_TAB_LOCATION),
        ])],
        _ => vec![SetGroup::fixed("Windows 更新", "更新、历史记录与高级选项", I::Refresh, vec![
            sys_tab_row(I::Refresh, "检查更新", "在线搜索本机可用更新", SYS_TAB_UPDATE),
            sys_tab_row(I::History, "更新历史", "最近安装的更新记录", SYS_TAB_WU_HISTORY),
            sys_tab_row(I::Settings, "高级选项", "活动时间与更新策略", SYS_TAB_WU_OPTIONS),
            sys_tab_row(I::Pause, "暂停更新", "暂停起止时间与最大暂停天数",
                        SYS_TAB_UPDATE_PAUSE),
        ])],
    }
}

/// 进程内无法实现的系统项：右侧是可点按钮，行内写明为什么要离开 ZenFile。
/// 白名单是唯一允许出现 `ms-settings:` 的地方，新增一项必须同时改测试与报告。
const SYSTEM_EXTERNAL: [(&str, &str); 5] = [
    ("ms-settings:network-mobilehotspot",
     "移动热点由系统网络操作接口独占，工作区没有引入该 API"),
    ("ms-settings:defaultapps",
     "改默认关联要按 UserChoice 的哈希签名写入，只有系统界面能签"),
    ("ms-settings:workplace",
     "工作或学校账户要走 MDM / Entra 的身份验证组件"),
    ("ms-settings:signinoptions",
     "登录选项涉及 Windows Hello 与凭据服务，必须由系统凭据界面操作"),
    ("ms-settings:windowsdefender",
     "实时保护由 Defender 服务与管理员权限共同决定，进程内不能安全改写"),
];

fn system_row_external(icon: MonoIcon, label: &'static str, uri: &'static str) -> SetRow {
    let reason = SYSTEM_EXTERNAL.iter().find(|(u, _)| *u == uri)
        .map(|(_, r)| *r).unwrap_or("由系统组件独占");
    SetRow::Action { icon, label, desc: format!("{reason} · 离开 ZenFile"),
        value: "打开系统设置".into(), action: Action::OpenUrl(uri.to_owned()) }
}

/// 文件关联的当前默认程序：读用户档 UserChoice 的 ProgId，改写不在本进程内。
fn association_rows() -> Vec<SetRow> {
    const TARGETS: [(&str, &str, MonoIcon); 4] = [
        (".txt", "文本文件", MonoIcon::Text), (".zip", "压缩包", MonoIcon::HardDrive),
        (".png", "图片", MonoIcon::Image), (".pdf", "PDF 文档", MonoIcon::Document),
    ];
    TARGETS.iter().map(|(ext, name, icon)| {
        let sub = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext}\\UserChoice");
        let value = reg_string_via(1, &sub, "ProgId").unwrap_or_else(|| "未登记".into());
        SetRow::SysInfo { icon: *icon, label: format!("{name} {ext}"),
            desc: format!("FileExts\\{ext}\\UserChoice 的 ProgId"), value }
    }).collect()
}

fn sys_tab_row(icon: MonoIcon, label: &'static str, desc: &'static str, tab: usize) -> SetRow {
    SetRow::SysTab { icon, label, desc, tab: Some(tab) }
}

/// 内嵌子页的标题与说明，供设置页头部的面包屑使用。
fn system_tab_label(tab: usize) -> (&'static str, &'static str) {
    match tab {
        SYS_TAB_DISPLAY => ("显示", "分辨率、刷新率与亮度"),
        SYS_TAB_SOUND => ("声音", "主音量与静音"),
        SYS_TAB_NOTIFY => ("通知和操作", "ZenFile 通知条数与最近一条"),
        SYS_TAB_POWER => ("电源和电池", "供电、电量与剩余时间"),
        SYS_TAB_STORAGE => ("存储", "各磁盘总量、可用与占用率"),
        SYS_TAB_ABOUT => ("关于", "设备规格与系统版本"),
        SYS_TAB_DATETIME => ("日期和时间", "当前时间、时区与偏移"),
        SYS_TAB_LANGUAGE => ("语言和区域", "键盘布局与系统区域"),
        SYS_TAB_COLORS => ("颜色和透明度", "深浅模式、透明效果与强调色"),
        SYS_TAB_MOUSE => ("鼠标和触摸板", "指针速度、双击速度与触摸板"),
        SYS_TAB_STARTUP => ("启动应用", "开机自启项的启用与禁用"),
        SYS_TAB_GAMEBAR => ("游戏栏", "游戏栏与开机启动面板"),
        SYS_TAB_GAMEDVR => ("捕获", "后台录制与捕获总开关"),
        SYS_TAB_GAMEMODE => ("游戏模式", "游戏模式与自动启用"),
        SYS_TAB_EASE_KEYBOARD => ("键盘", "粘滞键、切换键与筛选键"),
        SYS_TAB_EASE_MOUSE => ("鼠标键和指针", "鼠标键开关与指针大小"),
        SYS_TAB_WEBCAM => ("相机", "访问总开关与每应用授权"),
        SYS_TAB_MIC => ("麦克风", "访问总开关与每应用授权"),
        SYS_TAB_NOTIFICATIONS => ("系统通知", "总开关与每应用通知"),
        SYS_TAB_POWERSLEEP => ("屏幕和睡眠", "关闭屏幕与进入睡眠的时间"),
        SYS_TAB_WU_OPTIONS => ("高级选项", "活动时间与更新策略"),
        SYS_TAB_WU_HISTORY => ("更新历史", "最近安装的更新记录"),
        SYS_TAB_DISPLAY_ADV => ("高级显示", "全部显示模式与实时切换"),
        SYS_TAB_STORAGE_SENSE => ("存储感知", "自动清理临时文件、回收站与下载"),
        SYS_TAB_WALLPAPER => ("背景", "壁纸文件、填充方式与纯色桌面"),
        SYS_TAB_THEMES => ("主题", "本机主题包与一键应用"),
        SYS_TAB_LOCKSCREEN => ("锁屏界面", "轮换开关与缓存图片"),
        SYS_TAB_START => ("开始", "最近文档、推荐内容与账户提醒"),
        SYS_TAB_TASKBAR_SYS => ("系统任务栏", "小图标、任务视图与应用按钮"),
        SYS_TAB_ETHERNET => ("以太网", "本机网卡、IPv4 与链路速率"),
        SYS_TAB_VPN => ("VPN", "已配置连接、拨号与挂断"),
        SYS_TAB_PROXY => ("代理", "启用开关、代理服务器与 PAC 地址"),
        SYS_TAB_PRINTERS => ("打印机和扫描仪", "打印机列表与默认打印机"),
        SYS_TAB_IMAGING => ("摄像头", "imaging 类设备与本机相机"),
        SYS_TAB_USB => ("USB", "USB 设备列表与弹出"),
        SYS_TAB_APPS => ("应用和功能", "已安装程序、大小与卸载"),
        SYS_TAB_OPTIONAL => ("可选功能", "可选功能清单，写入需管理员"),
        SYS_TAB_YOURINFO => ("账户信息", "用户名、域或工作组与账户类型"),
        SYS_TAB_USERS => ("其他用户", "本地用户列表与管理员组成员"),
        SYS_TAB_SPEECH => ("语音", "在线语音隐私开关与语音包"),
        SYS_TAB_SOUND_DEVICES => ("声音设备", "输出设备、每设备音量与静音"),
        SYS_TAB_WIFI => ("Wi-Fi", "可用网络、信号与已有配置的连接"),
        SYS_TAB_BLUETOOTH => ("蓝牙", "收发器状态与已配对设备"),
        SYS_TAB_NARRATOR => ("讲述人", "运行状态与启动 Narrator.exe"),
        SYS_TAB_MAGNIFIER => ("放大镜", "放大倍数与启动 Magnify.exe"),
        SYS_TAB_COLORFILTER => ("颜色滤镜", "总开关与六种滤镜类型"),
        SYS_TAB_LOCATION => ("位置", "访问总开关与每应用授权"),
        SYS_TAB_UPDATE => ("检查更新", "在线搜索本机可用更新"),
        SYS_TAB_UPDATE_PAUSE => ("暂停更新", "暂停起止时间与最大暂停天数"),
        _ => ("系统", "系统设置接管"),
    }
}

/// 打开着的内嵌子页；没打开就返回 `None`，页面上照常列标签。
fn system_tab_groups(ctx: &egui::Context, page: usize) -> Option<Vec<SetGroup>> {
    let tab = settings_system_tab(ctx, page)?;
    let mut groups = vec![SetGroup::bare(vec![SetRow::SysTab {
        icon: MonoIcon::ArrowLeft, label: "返回标签列表", desc: "回到本页的系统标签列表",
        tab: None }])];
    groups.extend(system_tab_detail(ctx, tab));
    Some(groups)
}

fn system_tab_detail(ctx: &egui::Context, tab: usize) -> Vec<SetGroup> {
    use MonoIcon as I;
    match tab {
        SYS_TAB_DISPLAY => {
            let mode = display_mode();
            vec![SetGroup::fixed("显示", "本机当前显示模式与亮度", I::Desktop, vec![
                SetRow::SysInfo { icon: I::Grid, label: "分辨率".into(),
                    desc: "EnumDisplaySettingsExW 读到的主显示器模式".into(),
                    value: mode.as_ref().map(|m| format!("{}×{}", m.0, m.1))
                        .unwrap_or_else(|| "不可用".into()) },
                SetRow::SysInfo { icon: I::Refresh, label: "刷新率".into(),
                    desc: "主显示器当前模式的垂直刷新频率".into(),
                    value: match mode {
                        Some((_, _, hz)) if hz > 1 => format!("{hz} Hz"),
                        _ => "不可用".into(),
                    } },
                SetRow::SysInfo { icon: I::Desktop, label: "显示适配器".into(),
                    desc: "EnumDisplayDevicesW 读到的适配器名".into(),
                    value: display_adapter().unwrap_or_else(|| "不可用".into()) },
                SetRow::Snap { icon: I::Sun, label: "亮度",
                    desc: "按显示器 Gamma 读写，驱动不支持时显示不可用",
                    kind: SnapKind::Brightness },
            ])]
        }
        SYS_TAB_SOUND => vec![SetGroup::fixed("声音", "主音量与静音", I::Speaker2, vec![
            SetRow::Snap { icon: I::Speaker2, label: "主音量",
                desc: "默认输出设备（waveOut 映射器）", kind: SnapKind::Volume },
            SetRow::Snap { icon: I::SpeakerMute, label: "静音",
                desc: "关闭主音量后再打开会回到上一次音量", kind: SnapKind::Mute },
        ])],
        SYS_TAB_NOTIFY => {
            let items = crate::notify::history_items();
            let last = items.first()
                .map(|(msg, _, at)| format!("{msg} · {at}"))
                .unwrap_or_else(|| "暂无提醒".to_string());
            vec![
                SetGroup::fixed("通知", "ZenFile 通知中心", I::Alert, vec![
                    SetRow::SysInfo { icon: I::NumberRow, label: "通知条数".into(),
                        desc: "通知中心保留的历史条数".into(),
                        value: format!("{} 条", items.len()) },
                    SetRow::SysInfo { icon: I::Clock, label: "最近一条".into(),
                        desc: "最新一条提醒与时间".into(), value: last },
                    SetRow::Flag { icon: I::Alert, label: "通知横幅",
                        desc: "写 PushNotifications\\ToastEnabled，关闭后系统不再弹横幅",
                        ctl: SysFlag::ToastEnabled },
                ]),
            ]
        }
        SYS_TAB_POWER => {
            let status = power_status();
            let mut rows = Vec::new();
            match status.as_ref().map(|p| p.on_ac) {
                Some(true) => rows.push(SetRow::SysInfo { icon: I::PlugConnected,
                    label: "供电方式".into(), desc: "GetSystemPowerStatus 读到的供电状态".into(),
                    value: "交流电源".into() }),
                Some(false) => rows.push(SetRow::SysInfo { icon: I::PlugConnected,
                    label: "供电方式".into(), desc: "GetSystemPowerStatus 读到的供电状态".into(),
                    value: "电池供电".into() }),
                None => rows.push(SetRow::SysInfo { icon: I::PlugConnected, label: "供电方式".into(),
                    desc: "GetSystemPowerStatus 读取失败".into(), value: "不可用".into() }),
            }
            if let Some(p) = status.filter(|p| p.has_battery) {
                rows.push(SetRow::SysInfo { icon: I::Battery10, label: "电池电量".into(),
                    desc: "BatteryLifePercent 原始读数".into(),
                    value: p.percent.map(|v| format!("{v}%")).unwrap_or_else(|| "不可用".into()) });
                rows.push(SetRow::SysInfo { icon: I::Clock, label: "剩余时间".into(),
                    desc: "BatteryLifeTime 折算，仅放电时有值".into(),
                    value: match p.secs_left {
                        Some(s) if s > 0 => format!("{} 小时 {} 分", s / 3600, s % 3600 / 60),
                        _ => "不可用".into(),
                    } });
            } else {
                rows.push(SetRow::SysInfo { icon: I::Battery10, label: "电池".into(),
                    desc: "本机没有被系统报告的电池".into(), value: "无电池".into() });
            }
            vec![SetGroup::fixed("电源和电池", "供电、电量与剩余时间", I::Battery10, rows)]
        }
        SYS_TAB_STORAGE => {
            let drives = volume_rows(ctx);
            let mut groups = vec![SetGroup::fixed("存储", "各磁盘总量、可用与占用率",
                I::HardDrive, drives)];
            groups.push(SetGroup::fixed("清理", "自动清理策略在存储感知子页里设置",
                I::Delete, vec![sys_tab_row(I::Refresh, "存储感知",
                                            "临时文件、回收站与下载的自动清理",
                                            SYS_TAB_STORAGE_SENSE)]));
            groups
        }
        SYS_TAB_ABOUT => vec![SetGroup::fixed("关于", "设备规格与系统版本", I::Info, vec![
            SetRow::SysInfo { icon: I::Board, label: "处理器".into(),
                desc: "注册表 ProcessorNameString".into(),
                value: cpu_name().unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::Grid, label: "逻辑处理器".into(),
                desc: "GetSystemInfo 报告的处理器数量".into(),
                value: logical_cpus().map(|n| format!("{n} 个")).unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::NumberRow, label: "物理内存".into(),
                desc: "GlobalMemoryStatusEx 报告的总内存".into(),
                value: total_ram().map(|b| format!("{:.1} GB", b as f64 / 1073741824.0))
                    .unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::Desktop, label: "显卡".into(),
                desc: "EnumDisplayDevicesW 枚举到的适配器".into(),
                value: display_adapter().unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::WinLogo, label: "系统版本".into(),
                desc: "注册表 ProductName / DisplayVersion / CurrentBuild".into(),
                value: os_version().unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::Person, label: "计算机名".into(),
                desc: "GetComputerNameExW 读取的 DNS 主机名".into(),
                value: computer_name().unwrap_or_else(|| "不可用".into()) },
            SetRow::SysInfo { icon: I::Info, label: "ZenFile 版本".into(),
                desc: "当前运行的构建版本".into(),
                value: concat!("ZenFile ", env!("CARGO_PKG_VERSION")).into() },
        ])],
        SYS_TAB_DATETIME => {
            let now = chrono::Local::now();
            vec![
                SetGroup::fixed("日期和时间", "当前时间、时区与偏移", I::Clock, vec![
                    SetRow::SysInfo { icon: I::Clock, label: "当前时间".into(),
                        desc: "GetLocalTime 读到的本机本地时间".into(),
                        value: local_clock_text().unwrap_or_else(||
                            now.format("%Y-%m-%d %H:%M:%S").to_string()) },
                    SetRow::SysInfo { icon: I::Globe, label: "时区".into(),
                        desc: "注册表 TimeZoneKeyName".into(),
                        value: timezone_name().unwrap_or_else(|| "不可用".into()) },
                    SetRow::SysInfo { icon: I::NumberRow, label: "UTC 偏移".into(),
                        desc: "GetTimeZoneInformation 报告的 Bias".into(),
                        value: timezone_bias_text().unwrap_or_else(||
                            now.format("%:z").to_string()) },
                    SetRow::SysInfo { icon: I::Refresh, label: "时间同步".into(),
                        desc: "W32Time\\Parameters 的同步类型与时间源".into(),
                        value: time_sync_text() },
                    SetRow::SysInfo { icon: I::Options, label: "时钟补偿".into(),
                        desc: "GetSystemTimeAdjustment 的每周期补偿量".into(),
                        value: clock_adjust_text().unwrap_or_else(|| "不可用".into()) },
                    SetRow::Status { icon: I::LockClosed, label: "修改系统时间", ok: false,
                        desc: "写入时间需要 SE_SYSTEMTIME_NAME，改时区需要管理员".into(),
                        value: "系统限制：需要管理员权限".into() },
                ]),
            ]
        }
        SYS_TAB_LANGUAGE => {
            let layouts = keyboard_layouts();
            let joined = if layouts.is_empty() { "不可用".to_string() } else { layouts.join(" · ") };
            vec![
                SetGroup::fixed("语言和区域", "键盘布局与系统区域", I::Text, vec![
                    SetRow::SysInfo { icon: I::Keyboard, label: "键盘布局".into(),
                        desc: "GetKeyboardLayoutList 枚举到的输入法与布局".into(),
                        value: joined },
                    SetRow::SysInfo { icon: I::NumberRow, label: "布局数量".into(),
                        desc: "已安装的键盘布局个数".into(),
                        value: if layouts.is_empty() { "不可用".into() }
                            else { format!("{} 个", layouts.len()) } },
                    SetRow::SysInfo { icon: I::Globe, label: "系统区域".into(),
                        desc: "注册表 LocaleName".into(),
                        value: system_locale().unwrap_or_else(|| "不可用".into()) },
                ]),
                SetGroup::fixed("日期与数字格式", "写 Control Panel\\International 并广播", I::Calendar,
                    vec![
                        SetRow::SysText { icon: I::Calendar, label: "短日期",
                            desc: "sShortDate，例如 yyyy/M/d", field: SysText::ShortDate },
                        SetRow::SysText { icon: I::Calendar, label: "长日期",
                            desc: "sLongDate，例如 yyyy'年'M'月'd'日'", field: SysText::LongDate },
                        SetRow::SysText { icon: I::Clock, label: "时间格式",
                            desc: "sTimeFormat，例如 H:mm:ss", field: SysText::TimeFormat },
                        SetRow::SysText { icon: I::NumberRow, label: "小数符号",
                            desc: "sDecimal，数字的小数分隔符", field: SysText::Decimal },
                        SetRow::SysText { icon: I::Tag, label: "货币符号",
                            desc: "sCurrency，金额前缀符号", field: SysText::Currency },
                        SetRow::Status { icon: I::LockClosed, label: "安装 / 删除语言", ok: false,
                            desc: "语言包与显示语言由 DISM 与系统语言接口管理".into(),
                            value: "系统限制：需要管理员权限".into() },
                    ]),
            ]
        }
        SYS_TAB_COLORS => {
            let accent = reg_dword(1, SYS_DWM, "ColorizationColor");
            vec![SetGroup::fixed("颜色和透明度", "深浅模式与透明效果", I::Color, vec![
                SetRow::Flag { icon: I::Sun, label: "应用浅色模式",
                    desc: "写 AppsUseLightTheme，并广播 ImmersiveColorSet", ctl: SysFlag::AppsLight },
                SetRow::Flag { icon: I::Desktop, label: "系统浅色模式",
                    desc: "写 SystemUsesLightTheme，作用于任务栏与开始菜单", ctl: SysFlag::SystemLight },
                SetRow::Flag { icon: I::Spark, label: "透明效果",
                    desc: "写 EnableTransparency，关闭后窗口不做透明合成", ctl: SysFlag::Transparency },
                SetRow::SysInfo { icon: I::Color, label: "强调色".into(),
                    desc: "DWM\\ColorizationColor 的当前取值".into(),
                    value: accent.map(|c| format!("#{:06X}", c & 0x00FF_FFFF))
                        .unwrap_or_else(|| "不可用".into()) },
            ])]
        }
        SYS_TAB_MOUSE => vec![
            SetGroup::fixed("鼠标", "指针速度与双击速度", I::Cursor, vec![
                SetRow::Slider { icon: I::Cursor, label: "指针速度",
                    desc: "MouseSensitivity 1-20，写后同步 SPI_SETMOUSESPEED",
                    ctl: SysSlider::MouseSensitivity },
                SetRow::Slider { icon: I::Clock, label: "双击速度",
                    desc: "DoubleClickSpeed 200-900 毫秒，写后同步系统双击时间",
                    ctl: SysSlider::DoubleClick },
            ]),
            SetGroup::fixed("触摸板", "精确式触摸板", I::Cursor, vec![
                SetRow::Flag { icon: I::Checkmark, label: "点按单击",
                    desc: "写 PrecisionTouchPad\\TapsEnabled", ctl: SysFlag::TouchpadTaps },
                SetRow::Pick { icon: I::Navigation, label: "滚动方向",
                    desc: "写 PrecisionTouchPad\\ScrollDirection", ctl: SysPick::TouchpadScroll },
                SetRow::Slider { icon: I::Cursor, label: "光标速度",
                    desc: "PrecisionTouchPad\\CursorSpeed 1-20", ctl: SysSlider::TouchpadCursor },
            ]),
        ],
        SYS_TAB_STARTUP => {
            crate::sysservices::refresh(false);
            vec![SetGroup::fixed("启动应用", "开机自启项，禁用后仍可再启用",
                I::Power, app_list_rows(AppListKind::Startup, I::Power))]
        }
        SYS_TAB_GAMEBAR => vec![SetGroup::fixed("游戏栏", "Xbox Game Bar", I::XboxController, vec![
            SetRow::Flag { icon: I::XboxController, label: "游戏栏",
                desc: "写 GameBar\\UseNexusForGameBarEnabled", ctl: SysFlag::GameBar },
            SetRow::Flag { icon: I::PlugConnected, label: "开机启动面板",
                desc: "写 GameBar\\ShowStartupPanel", ctl: SysFlag::GameBarStartup },
        ])],
        SYS_TAB_GAMEDVR => vec![SetGroup::fixed("捕获", "后台录制与捕获授权", I::Record, vec![
            SetRow::Flag { icon: I::Record, label: "后台录制",
                desc: "写 GameDVR\\AppCaptureEnabled", ctl: SysFlag::GameDvrCapture },
            SetRow::Flag { icon: I::Record, label: "允许捕获",
                desc: "写 GameConfigStore\\GameDVR_Enabled", ctl: SysFlag::GameDvrStore },
        ])],
        SYS_TAB_GAMEMODE => vec![SetGroup::fixed("游戏模式", "游戏模式与自动启用", I::XboxController, vec![
            SetRow::Flag { icon: I::XboxController, label: "游戏模式",
                desc: "写 GameBar\\AutoGameModeEnabled", ctl: SysFlag::GameMode },
            SetRow::Flag { icon: I::Checkmark, label: "自动启用",
                desc: "写 GameBar\\AllowAutoGameMode", ctl: SysFlag::GameModeAllow },
        ])],
        SYS_TAB_EASE_KEYBOARD => vec![SetGroup::fixed("键盘", "粘滞键、切换键与筛选键",
            I::Keyboard, vec![
                SetRow::Flag { icon: I::Keyboard, label: "粘滞键",
                    desc: "SPI_SETSTICKYKEYS，连按 Shift 五次也可切换", ctl: SysFlag::StickyKeys },
                SetRow::Flag { icon: I::Options, label: "切换键",
                    desc: "SPI_SETTOGGLEKEYS，按住 Num Lock 五秒也可切换", ctl: SysFlag::ToggleKeys },
                SetRow::Flag { icon: I::Filter, label: "筛选键",
                    desc: "SPI_SETFILTERKEYS，忽略短促或重复的击键", ctl: SysFlag::FilterKeys },
            ])],
        SYS_TAB_EASE_MOUSE => vec![SetGroup::fixed("鼠标键和指针", "鼠标键与指针大小",
            I::Accessibility, vec![
                SetRow::Flag { icon: I::Accessibility, label: "鼠标键",
                    desc: "SPI_SETMOUSEKEYS，用数字键盘移动指针", ctl: SysFlag::MouseKeys },
                SetRow::Slider { icon: I::Cursor, label: "指针大小",
                    desc: "写 Cursors\\CursorBaseSize 32-256 并重建系统光标",
                    ctl: SysSlider::CursorSize },
            ])],
        SYS_TAB_WEBCAM => vec![SetGroup::fixed("相机", "访问总开关与每应用授权", I::Camera,
            consent_rows("允许应用访问相机", "写 ConsentStore\\webcam 的 Value：Allow / Deny",
                         SysFlag::WebcamConsent, AppListKind::Webcam, I::Camera))],
        SYS_TAB_MIC => vec![SetGroup::fixed("麦克风", "访问总开关与每应用授权", I::Mic,
            consent_rows("允许应用访问麦克风", "写 ConsentStore\\microphone 的 Value：Allow / Deny",
                         SysFlag::MicConsent, AppListKind::Microphone, I::Mic))],
        SYS_TAB_NOTIFICATIONS => vec![SetGroup::fixed("系统通知", "总开关与每应用通知", I::Alert,
            std::iter::once(SetRow::Flag { icon: I::Alert, label: "通知总开关",
                desc: "写 PushNotifications\\ToastEnabled",
                ctl: SysFlag::ToastEnabled })
                .chain(app_list_rows(AppListKind::Notifications, I::AppsList))
                .collect())],
        SYS_TAB_POWERSLEEP => vec![SetGroup::fixed("屏幕和睡眠", "交流电源下的超时时间",
            I::Moon, vec![
                SetRow::Pick { icon: I::Desktop, label: "关闭屏幕",
                    desc: "GUID_VIDEO_POWERDOWN_TIMEOUT，写后立即切换活动方案",
                    ctl: SysPick::ScreenOff },
                SetRow::Pick { icon: I::Moon, label: "进入睡眠",
                    desc: "GUID_STANDBY_TIMEOUT，写后立即切换活动方案",
                    ctl: SysPick::SleepTimeout },
            ])],
        SYS_TAB_WU_OPTIONS => {
            let start = reg_dword(0, SYS_WU_UX, "ActiveHoursStart");
            let end = reg_dword(0, SYS_WU_UX, "ActiveHoursEnd");
            let ux = reg_dword(0, SYS_WU_UX, "UxOption");
            vec![SetGroup::fixed("高级选项", "活动时间与更新策略", I::Settings, vec![
                SetRow::SysInfo { icon: I::Clock, label: "活动时间开始".into(),
                    desc: "WindowsUpdate\\UX\\Settings\\ActiveHoursStart".into(),
                    value: start.map(|h| format!("{h}:00")).unwrap_or_else(|| "不可用".into()) },
                SetRow::SysInfo { icon: I::Clock, label: "活动时间结束".into(),
                    desc: "WindowsUpdate\\UX\\Settings\\ActiveHoursEnd".into(),
                    value: end.map(|h| format!("{h}:00")).unwrap_or_else(|| "不可用".into()) },
                SetRow::SysInfo { icon: I::Options, label: "更新策略".into(),
                    desc: "WindowsUpdate\\UX\\Settings\\UxOption".into(),
                    value: ux.map(|v| format!("UxOption {v}")).unwrap_or_else(|| "不可用".into()) },
            ])]
        }
        SYS_TAB_WU_HISTORY => {
            let mut rows = vec![SetRow::SysInfo { icon: I::Document, label: "事件通道".into(),
                desc: "WindowsUpdateClient 的安装记录".into(),
                value: "WindowsUpdateClient/Operational".into() }];
            match update_history() {
                Ok(items) => {
                    rows.push(SetRow::SysInfo { icon: I::NumberRow, label: "记录条数".into(),
                        desc: "读取到的事件条数（最多 20 条）".into(),
                        value: format!("{} 条", items.len()) });
                    rows.extend(items.into_iter().map(|(at, title, detail)| SetRow::SysInfo {
                        icon: I::Clock, label: title, desc: detail, value: at }));
                }
                Err(e) => rows.push(SetRow::SysInfo { icon: I::Refresh, label: "更新历史".into(),
                    desc: format!("读取失败：{e}"), value: "不可用".into() }),
            }
            vec![SetGroup::fixed("更新历史", "最近安装的更新记录", I::History, rows)]
        }
        SYS_TAB_DISPLAY_ADV => display_adv_groups(),
        SYS_TAB_STORAGE_SENSE => storage_sense_groups(),
        SYS_TAB_WALLPAPER => wallpaper_groups(),
        SYS_TAB_THEMES => theme_groups(),
        SYS_TAB_LOCKSCREEN => lockscreen_groups(),
        SYS_TAB_START => start_groups(),
        SYS_TAB_TASKBAR_SYS => system_taskbar_groups(),
        SYS_TAB_ETHERNET => ethernet_groups(ctx),
        SYS_TAB_VPN => vpn_groups(),
        SYS_TAB_PROXY => proxy_groups(),
        SYS_TAB_PRINTERS => printer_groups(),
        SYS_TAB_IMAGING => imaging_groups(),
        SYS_TAB_USB => usb_groups(),
        SYS_TAB_APPS => apps_groups(),
        SYS_TAB_OPTIONAL => optional_groups(),
        SYS_TAB_YOURINFO => yourinfo_groups(),
        SYS_TAB_USERS => users_groups(),
        SYS_TAB_SPEECH => speech_groups(),
        SYS_TAB_SOUND_DEVICES => sound_device_groups(),
        SYS_TAB_WIFI => wifi_groups(),
        SYS_TAB_BLUETOOTH => bluetooth_groups(),
        SYS_TAB_NARRATOR => narrator_groups(),
        SYS_TAB_MAGNIFIER => magnifier_groups(),
        SYS_TAB_COLORFILTER => color_filter_groups(),
        SYS_TAB_LOCATION => location_groups(),
        SYS_TAB_UPDATE => update_groups(ctx),
        SYS_TAB_UPDATE_PAUSE => update_pause_groups(),
        _ => Vec::new(),
    }
}

// 内嵌子页的数据源：全部直接读本机，读不到就写「不可用」，不造数。

/// 主显示器当前模式：(宽, 高, 刷新率)。
#[cfg(windows)]
fn display_mode() -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsExW, DEVMODEW,
                                           ENUM_CURRENT_SETTINGS};
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if unsafe { EnumDisplaySettingsExW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm, 0) } == 0 {
        return None;
    }
    Some((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency))
}

#[cfg(not(windows))]
fn display_mode() -> Option<(u32, u32, u32)> { None }

/// 主显示适配器名。
#[cfg(windows)]
fn display_adapter() -> Option<String> {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
    let mut dd: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
    dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    if unsafe { EnumDisplayDevicesW(std::ptr::null(), 0, &mut dd, 0) } == 0 { return None; }
    let name = utf16z(&dd.DeviceString);
    (!name.trim().is_empty()).then_some(name)
}

#[cfg(not(windows))]
fn display_adapter() -> Option<String> { None }

#[cfg(windows)]
fn utf16z(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim().to_owned()
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    // windows-sys 0.59 里 GetLocaleInfoW 被 Win32_Globalization 挡着，工作区没开该
    // feature；这里按 kernel32 的导出签名手工声明，与 imebar 的做法一致。
    fn GetLocaleInfoW(locale: u32, kind: u32, buf: *mut u16, len: i32) -> i32;
    fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

struct PowerReading {
    on_ac: bool,
    has_battery: bool,
    percent: Option<u32>,
    secs_left: Option<u32>,
}

#[cfg(windows)]
fn power_status() -> Option<PowerReading> {
    let mut st = SystemPowerStatus::default();
    if unsafe { GetSystemPowerStatus(&mut st) } == 0 { return None; }
    // BatteryFlag 128 = 无系统电池，255 = 未知。
    let has_battery = st.battery_flag != 128 && st.battery_flag != 255;
    Some(PowerReading {
        on_ac: st.ac_line_status == 1,
        has_battery,
        // BatteryLifePercent 255 = 未知。
        percent: (st.battery_life_percent != 255).then_some(st.battery_life_percent as u32),
        // BatteryLifeTime u32::MAX = 未知。
        secs_left: (st.battery_life_time != u32::MAX).then_some(st.battery_life_time),
    })
}

#[cfg(not(windows))]
fn power_status() -> Option<PowerReading> { None }

/// 主音量 / 静音：读写系统默认输出（waveOut 映射器）。
#[cfg(windows)]
fn volume_percent() -> Option<u32> {
    use windows_sys::Win32::Media::Audio::waveOutGetVolume;
    let mut raw = 0u32;
    if unsafe { waveOutGetVolume(std::ptr::null_mut(), &mut raw) } != 0 { return None; }
    Some((raw & 0xffff) * 100 / 0xffff)
}

#[cfg(not(windows))]
fn volume_percent() -> Option<u32> { None }

#[cfg(windows)]
fn set_volume_percent(percent: u32) {
    use windows_sys::Win32::Media::Audio::waveOutSetVolume;
    let v = (percent.min(100) * 0xffff / 100) & 0xffff;
    unsafe { waveOutSetVolume(std::ptr::null_mut(), v | (v << 16)); }
}

#[cfg(not(windows))]
fn set_volume_percent(_percent: u32) {}

fn last_volume() -> &'static std::sync::Mutex<u32> {
    static V: std::sync::Mutex<u32> = std::sync::Mutex::new(60);
    &V
}

fn toggle_mute() {
    let Some(current) = volume_percent() else { return };
    let mut last = last_volume().lock().unwrap_or_else(|e| e.into_inner());
    if current == 0 {
        set_volume_percent((*last).max(1));
    } else {
        *last = current;
        set_volume_percent(0);
    }
}

/// 亮度基线：首次读写时抓一次 Gamma ramp，之后按比例缩放。
fn gamma_baseline() -> &'static std::sync::Mutex<Option<[u16; 256 * 3]>> {
    static B: std::sync::Mutex<Option<[u16; 256 * 3]>> = std::sync::Mutex::new(None);
    &B
}

#[cfg(windows)]
fn gamma_ramp(read: bool, data: &mut [u16; 256 * 3]) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() { return false; }
        let ok = if read { GetDeviceGammaRamp(dc, data.as_mut_ptr().cast()) != 0 }
                 else { SetDeviceGammaRamp(dc, data.as_ptr().cast()) != 0 };
        ReleaseDC(std::ptr::null_mut(), dc);
        ok
    }
}

#[cfg(not(windows))]
fn gamma_ramp(_read: bool, _data: &mut [u16; 256 * 3]) -> bool { false }

/// 亮度百分比：按 ramp 最亮一档相对满量程折算；读不到 Gamma 即不可用。
fn brightness_percent() -> Option<u32> {
    let mut now = [0u16; 256 * 3];
    if !gamma_ramp(true, &mut now) || now[255] == 0 { return None; }
    let mut base = gamma_baseline().lock().unwrap_or_else(|e| e.into_inner());
    if base.is_none() {
        let mut first = [0u16; 256 * 3];
        if !gamma_ramp(true, &mut first) { return None; }
        *base = Some(first);
    }
    Some((now[255] as u32 * 100 / 0xffff).clamp(1, 100))
}

fn set_brightness_percent(percent: u32) {
    let mut base = gamma_baseline().lock().unwrap_or_else(|e| e.into_inner());
    if base.is_none() {
        let mut first = [0u16; 256 * 3];
        if !gamma_ramp(true, &mut first) { return; }
        *base = Some(first);
    }
    let Some(origin) = *base else { return };
    let factor = percent.clamp(10, 100) as f32 / 100.0;
    let mut data = origin;
    for v in &mut data { *v = ((*v as f32 * factor).round() as u16).min(0xffff); }
    gamma_ramp(false, &mut data);
}

fn snap_read(kind: SnapKind) -> Option<u32> {
    match kind {
        SnapKind::Brightness => brightness_percent(),
        SnapKind::Volume | SnapKind::Mute => volume_percent(),
        SnapKind::DeviceVolume(i) => audio_devices().get(i as usize)?.volume,
        SnapKind::DeviceMute(i) => {
            let dev = audio_devices().into_iter().nth(i as usize)?;
            Some(if dev.muted { 0 } else { 100 })
        }
    }
}

fn snap_write(kind: SnapKind, percent: u32) {
    match kind {
        SnapKind::Brightness => set_brightness_percent(percent),
        SnapKind::Volume | SnapKind::Mute => set_volume_percent(percent),
        SnapKind::DeviceVolume(i) => {
            let label = audio_devices().get(i as usize)
                .map(|d| d.name.clone()).unwrap_or_else(|| format!("设备 {}", i + 1));
            if let Err(e) = audio_set_volume(i, percent) {
                crate::notify::push(format!("{label}：{e}"), true);
            }
        }
        // 静音走开关，不走滑条。
        SnapKind::DeviceMute(_) => {}
    }
}

fn snap_toggle_mute(kind: SnapKind) {
    match kind {
        SnapKind::DeviceMute(i) => {
            if let Err(e) = audio_toggle_mute(i) {
                crate::notify::push(format!("设备 {}：{e}", i + 1), true);
            }
        }
        _ => toggle_mute(),
    }
}

/// 各固定磁盘的总量 / 可用空间；容量查询走后台缓存，绘制线程不阻塞。
fn volume_rows(ctx: &egui::Context) -> Vec<SetRow> {
    use MonoIcon as I;
    let rows: Vec<SetRow> = drive_volumes(ctx)
        .into_iter()
        .map(|(label, space)| {
            let value = match space {
                Some((total, free)) if total > 0 => {
                    let used = total.saturating_sub(free);
                    format!("{:.1} / {:.1} / {:.1} GB · {}%",
                            total as f64 / 1073741824.0,
                            used as f64 / 1073741824.0,
                            free as f64 / 1073741824.0,
                            used * 100 / total)
                }
                _ => "不可用".into(),
            };
            SetRow::SysInfo { icon: I::HardDrive, label,
                desc: "总量 / 已用 / 可用 GB · 占用率".into(), value }
        })
        .collect();
    if rows.is_empty() {
        return vec![SetRow::SysInfo { icon: I::HardDrive, label: "磁盘".into(),
            desc: "系统还没有报告任何固定磁盘".into(), value: "不可用".into() }];
    }
    rows
}

/// (盘符, 容量)。容量查询走 `devices` 的后台缓存：首帧给 `None`，查到后回调重绘。
fn drive_volumes(ctx: &egui::Context) -> Vec<(String, Option<(u64, u64)>)> {
    let wake = {
        let ctx = ctx.clone();
        move || ctx.request_repaint()
    };
    crate::devices::list_drives_cached(wake)
        .into_iter()
        .map(|e| {
            let space = crate::devices::drive_space_cached(&e.path, {
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            });
            (e.name, space)
        })
        .collect()
}

#[cfg(windows)]
fn reg_string(hive: windows_sys::Win32::System::Registry::HKEY, sub: &str, name: &str)
    -> Option<String>
{
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let sub: Vec<u16> = sub.encode_utf16().chain(Some(0)).collect();
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut buf = [0u16; 256];
    let mut len = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(hive, sub.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(),
                     buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != 0 { return None; }
    let n = (len as usize / 2).saturating_sub(1).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// 处理器型号、系统版本、区域、时区都是会话内稳定的注册表值，只读一次。
fn cached_reg(key: &'static str, hive: u8, sub: &'static str, name: &'static str)
    -> Option<String>
{
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<&'static str, Option<String>>>> =
        std::sync::OnceLock::new();
    let store = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(g) = store.lock() {
        if let Some(v) = g.get(key) { return v.clone(); }
    }
    let value = reg_string_via(hive, sub, name);
    if let Ok(mut g) = store.lock() { g.insert(key, value.clone()); }
    value
}

#[cfg(windows)]
fn reg_string_via(hive: u8, sub: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    reg_string(if hive == 0 { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, sub, name)
}

#[cfg(not(windows))]
fn reg_string_via(_hive: u8, _sub: &str, _name: &str) -> Option<String> { None }

fn cpu_name() -> Option<String> {
    cached_reg("cpu", 0, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
               "ProcessorNameString")
}

fn os_version() -> Option<String> {
    let sub = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let product = cached_reg("os_product", 0, sub, "ProductName")?;
    let version = cached_reg("os_version", 0, sub, "DisplayVersion").unwrap_or_default();
    let build = cached_reg("os_build", 0, sub, "CurrentBuild").unwrap_or_default();
    let tail = match (version.is_empty(), build.is_empty()) {
        (false, false) => format!(" {version} ({build})"),
        (false, true) => format!(" {version}"),
        (true, false) => format!(" ({build})"),
        (true, true) => String::new(),
    };
    Some(format!("{product}{tail}"))
}

fn timezone_name() -> Option<String> {
    cached_reg("tz", 0, "SYSTEM\\CurrentControlSet\\Control\\TimeZoneInformation",
               "TimeZoneKeyName")
}

fn system_locale() -> Option<String> {
    cached_reg("locale", 1, "Control Panel\\International", "LocaleName")
}

#[cfg(windows)]
fn logical_cpus() -> Option<u32> {
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    (si.dwNumberOfProcessors > 0).then_some(si.dwNumberOfProcessors)
}

#[cfg(not(windows))]
fn logical_cpus() -> Option<u32> { None }

#[cfg(windows)]
fn total_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut st) } != 0).then_some(st.ullTotalPhys)
}

#[cfg(not(windows))]
fn total_ram() -> Option<u64> { None }

#[cfg(windows)]
fn computer_name() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{GetComputerNameExW,
                                                       ComputerNameDnsHostname};
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    let name = utf16z(&buf[..len as usize]);
    (!name.is_empty()).then_some(name)
}

#[cfg(not(windows))]
fn computer_name() -> Option<String> { None }

/// 已安装的输入法 / 键盘布局，名字取系统的本地化显示名。
#[cfg(windows)]
fn keyboard_layouts() -> Vec<String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;
    const LOCALE_SLOCALIZEDDISPLAYNAME: u32 = 0x0000_0002;
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let n = GetKeyboardLayoutList(0, std::ptr::null_mut());
        if n <= 0 { return out; }
        let mut list = vec![std::ptr::null_mut(); n as usize];
        let got = GetKeyboardLayoutList(list.len() as i32, list.as_mut_ptr());
        for h in list.into_iter().take(got.max(0) as usize) {
            if h.is_null() { continue; }
            let langid = (h as usize & 0xffff) as u32;
            let mut buf = [0u16; 128];
            let len = GetLocaleInfoW(langid, LOCALE_SLOCALIZEDDISPLAYNAME, buf.as_mut_ptr(),
                                     buf.len() as i32);
            let name = if len > 1 {
                String::from_utf16_lossy(&buf[..len as usize - 1]).trim().to_owned()
            } else { format!("键盘 {langid:04X}") };
            if !name.is_empty() && !out.contains(&name) { out.push(name); }
        }
    }
    out
}

#[cfg(not(windows))]
fn keyboard_layouts() -> Vec<String> { Vec::new() }

// ---- 系统设置就地接管：注册表 / 系统参数读写与就地控件 ----------------------

const SYS_NOTIFY_SETTINGS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";
const SYS_PUSH_NOTIFICATIONS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications";
const SYS_PERSONALIZE: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const SYS_GAME_BAR: &str = "Software\\Microsoft\\GameBar";
const SYS_GAME_DVR: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR";
const SYS_GAME_CONFIG: &str = "System\\GameConfigStore";
const SYS_TOUCHPAD: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad";
const SYS_CAPABILITY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager";
const SYS_CONSENT_WEBCAM: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\webcam";
const SYS_CONSENT_MIC: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
const SYS_MOUSE: &str = "Control Panel\\Mouse";
const SYS_CURSORS: &str = "Control Panel\\Cursors";
const SYS_DWM: &str = "Software\\Microsoft\\Windows\\DWM";
const SYS_WU_UX: &str = "SOFTWARE\\Microsoft\\WindowsUpdate\\UX\\Settings";
const SYS_STARTUP_BACKUP: &str = "Software\\ZenFile\\StartupBackup";
const SYS_STORAGE_POLICY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\StorageSense\\Parameters\\StoragePolicy";
const SYS_SPEECH_ONE_CORE: &str = "Software\\Microsoft\\Speech_OneCore\\Settings\\OnlineSpeechPrivacy";
const SYS_PROXY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
const SYS_EXPLORER_ADV: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const SYS_STUCK_RECTS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StuckRects3";
const SYS_CDM: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager";
const SYS_THEMES_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes";
const SYS_CP_DESKTOP: &str = "Control Panel\\Desktop";
const SYS_CP_COLORS: &str = "Control Panel\\Colors";
const SYS_INTERNATIONAL: &str = "Control Panel\\International";
const SYS_NARRATOR: &str = "Software\\Microsoft\\Narrator\\NoRoam";
const SYS_MAGNIFIER: &str = "Software\\Microsoft\\ScreenMagnifier";
const SYS_COLOR_FILTERING: &str = "Software\\Microsoft\\ColorFiltering";
const SYS_CONSENT_LOCATION: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\location";
const SYS_MMDEVICES_RENDER: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render";

/// 每应用列表一次最多画出的行数；多出来的靠页面滚动看不完，只报总数。
const APP_LIST_MAX: usize = 24;
/// SPI 辅助键结构里「已启用」永远是第 0 位。
const SPI_FLAG_ON: u32 = 1;

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() }

/// 写完之后系统不广播就等于没写：已运行的程序只看这条消息。
#[cfg(windows)]
fn broadcast_setting_change(section: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
    let section = wide(section);
    unsafe {
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, section.as_ptr() as isize,
                            SMTO_ABORTIFHUNG, 120, std::ptr::null_mut());
    }
}

#[cfg(not(windows))]
fn broadcast_setting_change(_section: &str) {}

#[cfg(windows)]
fn win_err(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

#[cfg(windows)]
fn hive_key(which: u8) -> windows_sys::Win32::System::Registry::HKEY {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    if which == 0 { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }
}

#[cfg(windows)]
fn reg_dword(which: u8, sub: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let sub = wide(sub);
    let name = wide(name);
    let mut value = 0u32;
    let mut len = 4u32;
    let rc = unsafe {
        RegGetValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD,
                     std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut len)
    };
    (rc == 0).then_some(value)
}

#[cfg(not(windows))]
fn reg_dword(_which: u8, _sub: &str, _name: &str) -> Option<u32> { None }

/// `Ok(None)` 表示键在、值不在；`Err` 表示连读都读不了。
#[cfg(windows)]
fn reg_dword_checked(which: u8, sub: &str, name: &str) -> Result<Option<u32>, u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let sub = wide(sub);
    let name = wide(name);
    let mut value = 0u32;
    let mut len = 4u32;
    let rc = unsafe {
        RegGetValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD,
                     std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut len)
    };
    match rc {
        0 => Ok(Some(value)),
        // ERROR_FILE_NOT_FOUND：值没被写过，不是读失败。
        2 => Ok(None),
        other => Err(other),
    }
}

#[cfg(not(windows))]
fn reg_dword_checked(_which: u8, _sub: &str, _name: &str) -> Result<Option<u32>, u32> {
    Err(0)
}

/// Control Panel 下不少数值是 REG_SZ 存的十进制字符串，读的时候要转换。
#[cfg(windows)]
fn reg_text_num(which: u8, sub: &str, name: &str) -> Option<u32> {
    reg_string_via(which, sub, name).and_then(|s| s.trim().parse::<u32>().ok())
}

#[cfg(not(windows))]
fn reg_text_num(_which: u8, _sub: &str, _name: &str) -> Option<u32> { None }

#[cfg(windows)]
fn reg_put_text_num(which: u8, sub: &str, name: &str, value: u32) -> Result<(), String> {
    reg_put_sz(which, sub, name, &value.to_string())
}

#[cfg(not(windows))]
fn reg_put_text_num(_which: u8, _sub: &str, _name: &str, _value: u32) -> Result<(), String> {
    Err("仅 Windows 支持注册表写入".into())
}

#[cfg(windows)]
fn reg_put_dword(which: u8, sub: &str, name: &str, value: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, REG_DWORD};
    let sub = wide(sub);
    let name = wide(name);
    let rc = unsafe {
        RegSetKeyValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), REG_DWORD,
                        (&value as *const u32).cast(), 4)
    };
    if rc == 0 { Ok(()) } else { Err(win_err(rc)) }
}

#[cfg(not(windows))]
fn reg_put_dword(_which: u8, _sub: &str, _name: &str, _value: u32) -> Result<(), String> {
    Err("仅 Windows 支持注册表写入".into())
}

#[cfg(windows)]
fn reg_put_sz(which: u8, sub: &str, name: &str, value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, REG_SZ};
    let sub = wide(sub);
    let name = wide(name);
    let text = wide(value);
    let rc = unsafe {
        RegSetKeyValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), REG_SZ,
                        text.as_ptr().cast(), (text.len() * 2) as u32)
    };
    if rc == 0 { Ok(()) } else { Err(win_err(rc)) }
}

#[cfg(not(windows))]
fn reg_put_sz(_which: u8, _sub: &str, _name: &str, _value: &str) -> Result<(), String> {
    Err("仅 Windows 支持注册表写入".into())
}

#[cfg(windows)]
fn reg_subkeys(which: u8, sub: &str) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, KEY_READ};
    let path = wide(sub);
    let mut key: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(hive_key(which), path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..512u32 {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, std::ptr::null(),
                          std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        if rc != 0 { break; }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
    }
    unsafe { RegCloseKey(key) };
    out
}

#[cfg(not(windows))]
fn reg_subkeys(_which: u8, _sub: &str) -> Vec<String> { Vec::new() }

/// 枚举一个键下的字符串值：(值名, 字符串内容)。启动项备份用的就是值而不是子键。
#[cfg(windows)]
fn reg_values(which: u8, sub: &str) -> Vec<(String, String)> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, KEY_READ};
    let path = wide(sub);
    let mut key: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(hive_key(which), path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..256u32 {
        let mut name = [0u16; 256];
        let mut nlen = name.len() as u32;
        let mut kind = 0u32;
        let mut data = [0u8; 2048];
        let mut dlen = data.len() as u32;
        let rc = unsafe {
            RegEnumValueW(key, i, name.as_mut_ptr(), &mut nlen, std::ptr::null_mut(), &mut kind,
                          data.as_mut_ptr(), &mut dlen)
        };
        if rc != 0 { break; }
        let text = if kind == 1 || kind == 2 {
            let words: Vec<u16> = data[..(dlen as usize).min(data.len())].chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            utf16z(&words)
        } else { String::new() };
        out.push((String::from_utf16_lossy(&name[..nlen as usize]), text));
    }
    unsafe { RegCloseKey(key) };
    out
}

#[cfg(not(windows))]
fn reg_values(_which: u8, _sub: &str) -> Vec<(String, String)> { Vec::new() }

#[cfg(windows)]
fn reg_delete_value(which: u8, sub: &str, name: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::RegDeleteKeyValueW;
    let sub = wide(sub);
    let name = wide(name);
    let rc = unsafe { RegDeleteKeyValueW(hive_key(which), sub.as_ptr(), name.as_ptr()) };
    if rc == 0 { Ok(()) } else { Err(win_err(rc)) }
}

#[cfg(not(windows))]
fn reg_delete_value(_which: u8, _sub: &str, _name: &str) -> Result<(), String> {
    Err("仅 Windows 支持注册表写入".into())
}

/// 开关型接管项的取值位置。
enum FlagSource {
    /// 注册表 DWORD，非 0 即开。
    Dword { hive: u8, sub: &'static str, name: &'static str, section: &'static str },
    /// 权限存储的 REG_SZ：`Allow` / `Deny`。
    Consent { sub: &'static str, section: &'static str },
    /// 系统参数：SPI 读、SPI 写，启用位固定在 bit0。
    Spi { get: u32, set: u32, size: u32, fill: [u32; 4] },
    /// 外壳自己的配置文件，与注册表无关；键决定读哪一项。
    Local(&'static str),
}

/// 就地开关的读数：注册表里可能根本没有这个值，那是「未设置」而不是「关」。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagState { On, Off, Unset, Unavailable }

/// 就地开关接管项。每一项对应本机一个真实开关，读写都不经过 Action 队列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysFlag {
    ToastEnabled,
    AppsLight,
    SystemLight,
    Transparency,
    GameBar,
    GameBarStartup,
    GameDvrCapture,
    GameDvrStore,
    GameMode,
    GameModeAllow,
    StickyKeys,
    ToggleKeys,
    FilterKeys,
    MouseKeys,
    TouchpadTaps,
    WebcamConsent,
    MicConsent,
    SenseEnabled,
    SenseTemp,
    SenseRecycle,
    SenseDownloads,
    SenseNotify,
    SpeechOnline,
    ProxyEnable,
    StartTrackDocs,
    StartIris,
    StartAccount,
    TaskbarSmallIcons,
    TaskbarView,
    TaskbarWidgets,
    TaskbarChat,
    ColorFilterActive,
    LocationConsent,
    TaskbarNewPinFirst,
    /// 点击固定图标唤回已运行（含托盘）的窗口。
    TaskbarPinRestore,
}

impl SysFlag {
    fn source(self) -> FlagSource {
        use SysFlag::*;
        let dword = |sub, name, section| FlagSource::Dword { hive: 1, sub, name, section };
        match self {
            ToastEnabled => dword(SYS_PUSH_NOTIFICATIONS, "ToastEnabled", SYS_NOTIFY_SETTINGS),
            AppsLight => dword(SYS_PERSONALIZE, "AppsUseLightTheme", "ImmersiveColorSet"),
            SystemLight => dword(SYS_PERSONALIZE, "SystemUsesLightTheme", "ImmersiveColorSet"),
            Transparency => dword(SYS_PERSONALIZE, "EnableTransparency", "ImmersiveColorSet"),
            GameBar => dword(SYS_GAME_BAR, "UseNexusForGameBarEnabled", SYS_GAME_BAR),
            GameBarStartup => dword(SYS_GAME_BAR, "ShowStartupPanel", SYS_GAME_BAR),
            GameDvrCapture => dword(SYS_GAME_DVR, "AppCaptureEnabled", SYS_GAME_DVR),
            GameDvrStore => dword(SYS_GAME_CONFIG, "GameDVR_Enabled", SYS_GAME_CONFIG),
            GameMode => dword(SYS_GAME_BAR, "AutoGameModeEnabled", SYS_GAME_BAR),
            GameModeAllow => dword(SYS_GAME_BAR, "AllowAutoGameMode", SYS_GAME_BAR),
            TouchpadTaps => dword(SYS_TOUCHPAD, "TapsEnabled", SYS_TOUCHPAD),
            WebcamConsent => FlagSource::Consent { sub: SYS_CONSENT_WEBCAM, section: SYS_CAPABILITY },
            MicConsent => FlagSource::Consent { sub: SYS_CONSENT_MIC, section: SYS_CAPABILITY },
            StickyKeys => spi_source(windows_sys::Win32::UI::WindowsAndMessaging::SPI_GETSTICKYKEYS,
                                     windows_sys::Win32::UI::WindowsAndMessaging::SPI_SETSTICKYKEYS, 8,
                                     [0; 4]),
            ToggleKeys => spi_source(windows_sys::Win32::UI::WindowsAndMessaging::SPI_GETTOGGLEKEYS,
                                     windows_sys::Win32::UI::WindowsAndMessaging::SPI_SETTOGGLEKEYS, 8,
                                     [0; 4]),
            FilterKeys => spi_source(windows_sys::Win32::UI::WindowsAndMessaging::SPI_GETFILTERKEYS,
                                     windows_sys::Win32::UI::WindowsAndMessaging::SPI_SETFILTERKEYS, 24,
                                     [1000, 1000, 500, 0]),
            MouseKeys => spi_source(windows_sys::Win32::UI::WindowsAndMessaging::SPI_GETMOUSEKEYS,
                                    windows_sys::Win32::UI::WindowsAndMessaging::SPI_SETMOUSEKEYS, 28,
                                    [0; 4]),
            SenseEnabled => dword(SYS_STORAGE_POLICY, "01", "StorageSense"),
            SenseTemp => dword(SYS_STORAGE_POLICY, "04", "StorageSense"),
            SenseRecycle => dword(SYS_STORAGE_POLICY, "08", "StorageSense"),
            SenseDownloads => dword(SYS_STORAGE_POLICY, "32", "StorageSense"),
            SenseNotify => dword(SYS_STORAGE_POLICY, "2048", "StorageSense"),
            SpeechOnline => dword(SYS_SPEECH_ONE_CORE, "HasAccepted", "Speech_OneCore"),
            ProxyEnable => dword(SYS_PROXY, "ProxyEnable", SYS_PROXY),
            StartTrackDocs => dword(SYS_EXPLORER_ADV, "Start_TrackDocs", "Explorer"),
            StartIris => dword(SYS_EXPLORER_ADV, "Start_IrisRecommendations", "Explorer"),
            StartAccount => dword(SYS_EXPLORER_ADV, "Start_AccountNotifications", "Explorer"),
            TaskbarSmallIcons => dword(SYS_EXPLORER_ADV, "TaskbarSmallIcons", "TraySettings"),
            TaskbarView => dword(SYS_EXPLORER_ADV, "ShowTaskViewButton", "TraySettings"),
            TaskbarWidgets => dword(SYS_EXPLORER_ADV, "TaskbarDa", "TraySettings"),
            TaskbarChat => dword(SYS_EXPLORER_ADV, "TaskbarMn", "TraySettings"),
            ColorFilterActive => dword(SYS_COLOR_FILTERING, "Active", "Accessibility"),
            LocationConsent =>
                FlagSource::Consent { sub: SYS_CONSENT_LOCATION, section: SYS_CAPABILITY },
            TaskbarNewPinFirst => FlagSource::Local("pin_first"),
            TaskbarPinRestore => FlagSource::Local("pin_restore"),
        }
    }

    fn state(self) -> FlagState {
        match self.source() {
            FlagSource::Dword { hive, sub, name, .. } =>
                match reg_dword_checked(hive, sub, name) {
                    Ok(Some(v)) => if v != 0 { FlagState::On } else { FlagState::Off },
                    Ok(None) => FlagState::Unset,
                    Err(_) => FlagState::Unavailable,
                },
            FlagSource::Consent { sub, .. } =>
                match reg_string_via(1, sub, "Value") {
                    Some(v) => if v.eq_ignore_ascii_case("Deny") {
                        FlagState::Off
                    } else { FlagState::On },
                    None => FlagState::Unset,
                },
            FlagSource::Spi { get, size, .. } => match spi_get(get, size) {
                Some(f) => if f & SPI_FLAG_ON != 0 { FlagState::On } else { FlagState::Off },
                None => FlagState::Unavailable,
            },
            FlagSource::Local(key) =>
                if local_flag(key) { FlagState::On } else { FlagState::Off },
        }
    }

    fn write(self, on: bool) -> Result<(), String> {
        match self.source() {
            FlagSource::Dword { hive, sub, name, section } => {
                reg_put_dword(hive, sub, name, u32::from(on))?;
                broadcast_setting_change(section);
            }
            FlagSource::Consent { sub, section } => {
                reg_put_sz(1, sub, "Value", if on { "Allow" } else { "Deny" })?;
                broadcast_setting_change(section);
            }
            FlagSource::Spi { get, set, size, fill } => {
                let current = spi_get(get, size).ok_or_else(|| "系统参数读取失败".to_string())?;
                let flags = if on { current | SPI_FLAG_ON } else { current & !SPI_FLAG_ON };
                spi_set(set, size, fill, flags)?;
            }
            FlagSource::Local(key) => set_local_flag(key, on)?,
        }
        Ok(())
    }
}

#[cfg(windows)]
fn spi_source(get: u32, set: u32, size: u32, fill: [u32; 4]) -> FlagSource {
    FlagSource::Spi { get, set, size, fill }
}

#[cfg(not(windows))]
fn spi_source(_get: u32, _set: u32, _size: u32, _fill: [u32; 4]) -> FlagSource {
    FlagSource::Spi { get: 0, set: 0, size: 0, fill: [0; 4] }
}

/// 读取 SPI 结构体的 dwFlags。`size` 必须与结构体对齐，否则系统直接拒读。
#[cfg(windows)]
fn spi_get(get: u32, size: u32) -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
    if size == 0 || size > 28 { return None; }
    let mut buf = [0u32; 7];
    buf[0] = size;
    let ok = unsafe { SystemParametersInfoW(get, size, buf.as_mut_ptr().cast(), 0) };
    (ok != 0).then_some(buf[1])
}

#[cfg(not(windows))]
fn spi_get(_get: u32, _size: u32) -> Option<u32> { None }

/// 写入 SPI 结构体；`fill` 是启用时要带上的默认参数（筛选键需要）。
#[cfg(windows)]
fn spi_set(set: u32, size: u32, fill: [u32; 4], flags: u32) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
    let mut buf = [0u32; 7];
    buf[0] = size;
    buf[1] = flags;
    buf[2..6].copy_from_slice(&fill);
    // 0x1 写用户配置，0x2 广播 WM_SETTINGCHANGE
    let ok = unsafe { SystemParametersInfoW(set, size, buf.as_mut_ptr().cast(), 3) };
    if ok != 0 { Ok(()) } else { Err(win_err(unsafe {
        windows_sys::Win32::Foundation::GetLastError()
    })) }
}

#[cfg(not(windows))]
fn spi_set(_set: u32, _size: u32, _fill: [u32; 4], _flags: u32) -> Result<(), String> {
    Err("仅 Windows 支持系统参数写入".into())
}

/// 就地滑条接管项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysSlider { MouseSensitivity, DoubleClick, TouchpadCursor, CursorSize, Magnifier }

/// 控制面板里同类数值有两种存法，读写得跟着走。
#[derive(Clone, Copy)]
enum NumKind { Dword, Text }

impl SysSlider {
    fn spec(self) -> (u8, &'static str, &'static str, u32, u32, &'static str, NumKind) {
        match self {
            // 这两项在 Control Panel\Mouse 下是 REG_SZ 十进制字符串。
            SysSlider::MouseSensitivity =>
                (1, SYS_MOUSE, "MouseSensitivity", 1, 20, SYS_MOUSE, NumKind::Text),
            SysSlider::DoubleClick =>
                (1, SYS_MOUSE, "DoubleClickSpeed", 200, 900, SYS_MOUSE, NumKind::Text),
            SysSlider::TouchpadCursor =>
                (1, SYS_TOUCHPAD, "CursorSpeed", 1, 20, SYS_TOUCHPAD, NumKind::Dword),
            SysSlider::CursorSize =>
                (1, SYS_CURSORS, "CursorBaseSize", 32, 256, SYS_CURSORS, NumKind::Dword),
            SysSlider::Magnifier =>
                (1, SYS_MAGNIFIER, "Magnification", 100, 1600, SYS_MAGNIFIER, NumKind::Dword),
        }
    }
    fn range(self) -> (u32, u32) {
        let (_, _, _, min, max, _, _) = self.spec();
        (min, max)
    }
    fn unit(self) -> &'static str {
        match self {
            SysSlider::DoubleClick => " ms",
            SysSlider::Magnifier => "%",
            _ => "",
        }
    }
    fn read(self) -> Option<u32> {
        let (hive, sub, name, min, max, _, kind) = self.spec();
        let raw = match kind {
            NumKind::Dword => reg_dword(hive, sub, name),
            NumKind::Text => reg_text_num(hive, sub, name),
        };
        raw.map(|v| v.clamp(min, max))
    }
    fn write(self, value: u32) -> Result<(), String> {
        let (hive, sub, name, min, max, section, kind) = self.spec();
        let value = value.clamp(min, max);
        match kind {
            NumKind::Dword => reg_put_dword(hive, sub, name, value)?,
            NumKind::Text => reg_put_text_num(hive, sub, name, value)?,
        }
        apply_slider_spi(self, value)?;
        broadcast_setting_change(section);
        Ok(())
    }
}

/// 同一个量在系统参数里还有一份，只改注册表要等下次登录才生效。
#[cfg(windows)]
fn apply_slider_spi(kind: SysSlider, value: u32) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_SETCURSORS, SPI_SETDOUBLECLICKTIME, SPI_SETMOUSESPEED};
    let (action, uiparam) = match kind {
        SysSlider::MouseSensitivity => (SPI_SETMOUSESPEED, value),
        SysSlider::DoubleClick => (SPI_SETDOUBLECLICKTIME, value),
        SysSlider::CursorSize => (SPI_SETCURSORS, 0),
        SysSlider::TouchpadCursor => return Ok(()),
        SysSlider::Magnifier => return Ok(()),
    };
    let ok = unsafe { SystemParametersInfoW(action, uiparam, std::ptr::null_mut(), 3) };
    if ok != 0 { Ok(()) } else { Err(win_err(unsafe {
        windows_sys::Win32::Foundation::GetLastError()
    })) }
}

#[cfg(not(windows))]
fn apply_slider_spi(_kind: SysSlider, _value: u32) -> Result<(), String> { Ok(()) }

/// 就地枚举接管项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysPick {
    TouchpadScroll, ScreenOff, SleepTimeout,
    DisplayMode, SenseFrequency, WallpaperStyle, ColorFilter,
}

/// 电源方案里的两个超时设置。
const POWER_VIDEO_SUBGROUP: u128 = 0x7516b95f_f776_4464_8c53_06167f40cc99;
const POWER_VIDEO_TIMEOUT: u128 = 0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e;
const POWER_SLEEP_SUBGROUP: u128 = 0x238c9fa8_0aad_41ed_83f4_97be242c8f20;
const POWER_STANDBY_TIMEOUT: u128 = 0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da;

impl SysPick {
    fn options(self) -> Vec<(String, u32)> {
        match self {
            SysPick::TouchpadScroll =>
                vec![("标准方向".to_string(), 0), ("反向滚动".to_string(), 1)],
            SysPick::ScreenOff | SysPick::SleepTimeout =>
                [(1u32, "1 分钟"), (2, "2 分钟"), (5, "5 分钟"), (10, "10 分钟"),
                 (15, "15 分钟"), (30, "30 分钟"), (60, "1 小时"), (120, "2 小时"),
                 (180, "3 小时"), (0, "从不")]
                    .iter().map(|(m, t)| (t.to_string(), *m)).collect(),
            SysPick::SenseFrequency =>
                [(0u32, "磁盘空间不足时"), (1, "每天"), (7, "每周"), (30, "每月")]
                    .iter().map(|(m, t)| (t.to_string(), *m)).collect(),
            SysPick::WallpaperStyle =>
                [(10u32, "填充"), (6, "适应"), (2, "拉伸"), (0, "平铺")]
                    .iter().map(|(m, t)| (t.to_string(), *m)).collect(),
            SysPick::DisplayMode => display_modes().unwrap_or_default().iter()
                .enumerate()
                .map(|(i, m)| (format!("{}×{} @ {} Hz", m.0, m.1, m.2), i as u32))
                .collect(),
            // 取值与系统 ColorFiltering\FilterType 一一对应。
            SysPick::ColorFilter =>
                [(0u32, "灰度"), (1, "反转"), (2, "灰度反转"),
                 (3, "红绿（绿色弱）"), (4, "红绿（红色弱）"), (5, "蓝黄")]
                    .iter().map(|(v, t)| (t.to_string(), *v)).collect(),
        }
    }
    /// 当前值不在选项表里时的兜底文字：模式与样式不能套用「分钟」。
    fn fallback_label(self, value: u32) -> String {
        match self {
            SysPick::DisplayMode => "当前模式".to_string(),
            SysPick::WallpaperStyle => "居中".to_string(),
            SysPick::ColorFilter => format!("滤镜 {value}"),
            _ => format!("{value} 分钟"),
        }
    }
    fn read(self) -> Option<u32> {
        match self {
            SysPick::TouchpadScroll => reg_dword(1, SYS_TOUCHPAD, "ScrollDirection"),
            SysPick::ScreenOff =>
                power_read(POWER_VIDEO_SUBGROUP, POWER_VIDEO_TIMEOUT),
            SysPick::SleepTimeout =>
                power_read(POWER_SLEEP_SUBGROUP, POWER_STANDBY_TIMEOUT),
            SysPick::SenseFrequency => reg_dword(1, SYS_STORAGE_POLICY, "256"),
            SysPick::WallpaperStyle => reg_text_num(1, SYS_CP_DESKTOP, "WallpaperStyle"),
            SysPick::ColorFilter => reg_dword(1, SYS_COLOR_FILTERING, "FilterType"),
            SysPick::DisplayMode => display_modes().ok()?.iter()
                .position(|m| Some(*m) == display_mode()).map(|i| i as u32),
        }
    }
    fn write(self, value: u32) -> Result<(), String> {
        match self {
            SysPick::TouchpadScroll => {
                reg_put_dword(1, SYS_TOUCHPAD, "ScrollDirection", value)?;
                broadcast_setting_change(SYS_TOUCHPAD);
                Ok(())
            }
            SysPick::ScreenOff => power_write(POWER_VIDEO_SUBGROUP, POWER_VIDEO_TIMEOUT, value),
            SysPick::SleepTimeout => power_write(POWER_SLEEP_SUBGROUP, POWER_STANDBY_TIMEOUT, value),
            SysPick::SenseFrequency => {
                reg_put_dword(1, SYS_STORAGE_POLICY, "256", value)?;
                broadcast_setting_change("StorageSense");
                Ok(())
            }
            SysPick::WallpaperStyle => wallpaper_style_write(value),
            SysPick::ColorFilter => {
                reg_put_dword(1, SYS_COLOR_FILTERING, "FilterType", value.min(5))?;
                broadcast_setting_change("Accessibility");
                Ok(())
            }
            SysPick::DisplayMode => {
                let modes = display_modes()?;
                let mode = modes.get(value as usize).copied()
                    .ok_or_else(|| "显示模式下标越界".to_string())?;
                display_apply(mode)
            }
        }
    }
}

#[cfg(windows)]
fn power_read(sub: u128, setting: u128) -> Option<u32> {
    use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex};
    use windows_sys::core::GUID;
    let mut scheme: *mut GUID = std::ptr::null_mut();
    if unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) } != 0 { return None; }
    let sub = GUID::from_u128(sub);
    let setting = GUID::from_u128(setting);
    let mut value = 0u32;
    let rc = unsafe {
        PowerReadACValueIndex(std::ptr::null_mut(), scheme, &sub, &setting, &mut value)
    };
    unsafe { windows_sys::Win32::Foundation::LocalFree(scheme.cast()) };
    (rc == 0).then_some(value)
}

#[cfg(not(windows))]
fn power_read(_sub: u128, _setting: u128) -> Option<u32> { None }

#[cfg(windows)]
fn power_write(sub: u128, setting: u128, value: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Power::{
        PowerGetActiveScheme, PowerSetActiveScheme, PowerWriteACValueIndex};
    use windows_sys::core::GUID;
    let mut scheme: *mut GUID = std::ptr::null_mut();
    if unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) } != 0 {
        return Err("读取当前电源方案失败".into());
    }
    let sub = GUID::from_u128(sub);
    let setting = GUID::from_u128(setting);
    let rc = unsafe {
        PowerWriteACValueIndex(std::ptr::null_mut(), scheme, &sub, &setting, value)
    };
    let active = if rc == 0 {
        unsafe { PowerSetActiveScheme(std::ptr::null_mut(), scheme) }
    } else { 1 };
    unsafe { windows_sys::Win32::Foundation::LocalFree(scheme.cast()) };
    if rc != 0 { return Err(format!("写入电源方案失败：{}", win_err(rc))); }
    if active != 0 { return Err("电源方案重新激活失败".into()); }
    Ok(())
}

#[cfg(not(windows))]
fn power_write(_sub: u128, _setting: u128, _value: u32) -> Result<(), String> {
    Err("仅 Windows 支持电源方案写入".into())
}

/// 每应用条目的归属：注册表位置决定读写方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppListKind { Notifications, Webcam, Microphone, Startup, Location }

/// 一条每应用开关指向的条目。
struct AppTarget { kind: AppListKind, key: String }

/// 列表里的一行：应用名、位置说明、当前开关与写回标识。
struct AppEntry { name: String, detail: String, on: bool, key: String }

fn app_entries(kind: AppListKind) -> Result<Vec<AppEntry>, String> {
    match kind {
        AppListKind::Notifications => notification_entries(),
        AppListKind::Webcam => consent_entries(SYS_CONSENT_WEBCAM),
        AppListKind::Microphone => consent_entries(SYS_CONSENT_MIC),
        AppListKind::Location => consent_entries(SYS_CONSENT_LOCATION),
        AppListKind::Startup => startup_entries(),
    }
}

fn app_toggle(target: &AppTarget, on: bool) -> Result<(), String> {
    match target.kind {
        AppListKind::Notifications => {
            let sub = format!("{SYS_NOTIFY_SETTINGS}\\{}", target.key);
            reg_put_dword(1, &sub, "Enabled", u32::from(on))?;
            broadcast_setting_change(SYS_NOTIFY_SETTINGS);
            Ok(())
        }
        AppListKind::Webcam | AppListKind::Microphone | AppListKind::Location => {
            let root = match target.kind {
                AppListKind::Webcam => SYS_CONSENT_WEBCAM,
                AppListKind::Microphone => SYS_CONSENT_MIC,
                _ => SYS_CONSENT_LOCATION,
            };
            let sub = format!("{root}\\{}", target.key);
            reg_put_sz(1, &sub, "Value", if on { "Allow" } else { "Deny" })?;
            broadcast_setting_change(SYS_CAPABILITY);
            Ok(())
        }
        AppListKind::Startup => {
            let (scope, key) = target.key.split_once('|')
                .ok_or_else(|| "启动项标识损坏".to_string())?;
            let item = crate::sysservices::StartupInfo {
                name: key.to_string(), scope: scope.to_string(), key: key.to_string(),
                ..Default::default()
            };
            crate::sysservices::set_startup(&item, on)?;
            if on {
                // 启用成功就丢掉备份值，否则这一项会在列表里同时出现在两处。
                let backup = format!("{SYS_STARTUP_BACKUP}\\{}", scope.replace(' ', "_"));
                reg_delete_value(1, &backup, key)?;
            }
            crate::sysservices::refresh(true);
            Ok(())
        }
    }
}

fn notification_entries() -> Result<Vec<AppEntry>, String> {
    let mut out = Vec::new();
    for aumid in reg_subkeys(1, SYS_NOTIFY_SETTINGS) {
        let sub = format!("{SYS_NOTIFY_SETTINGS}\\{aumid}");
        out.push(AppEntry {
            name: aumid_display(&aumid),
            detail: aumid.clone(),
            on: reg_dword(1, &sub, "Enabled").is_none_or(|v| v != 0),
            key: aumid,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    if out.is_empty() { return Err("系统里没有登记每应用通知条目".into()); }
    Ok(out)
}

/// AppUserModelId 的注册显示名；没有就退回 AUMID 的包名段。
fn aumid_display(aumid: &str) -> String {
    let sub = format!("Software\\Classes\\AppUserModelId\\{aumid}");
    let shown = reg_string_via(1, &sub, "DisplayName").unwrap_or_default();
    if shown.is_empty() || shown.starts_with('@') {
        let head = aumid.split('!').next().unwrap_or(aumid);
        let head = head.split('_').next().unwrap_or(head);
        if head.is_empty() { aumid.to_string() } else { head.to_string() }
    } else { shown }
}

fn consent_entries(root: &'static str) -> Result<Vec<AppEntry>, String> {
    let mut out = Vec::new();
    for child in reg_subkeys(1, root) {
        if child == "NonPackaged" {
            let np = format!("{root}\\NonPackaged");
            for exe in reg_subkeys(1, &np) {
                let sub = format!("{np}\\{exe}");
                // 非打包条目把路径写进键名，反斜杠被转义成 '#'，显示前还原。
                let shown = exe.replace('#', "\\");
                out.push(AppEntry {
                    name: shown.rsplit('\\').next().unwrap_or(&shown).to_string(),
                    detail: shown,
                    on: consent_on(&sub),
                    key: format!("NonPackaged\\{exe}"),
                });
            }
            continue;
        }
        let sub = format!("{root}\\{child}");
        out.push(AppEntry { name: child.clone(), detail: "打包应用".to_string(),
                            on: consent_on(&sub), key: child });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    if out.is_empty() { return Err("权限存储里没有应用条目".into()); }
    Ok(out)
}

/// 条目没有 `Value` 时按系统默认放行。
fn consent_on(sub: &str) -> bool {
    reg_string_via(1, sub, "Value").is_none_or(|v| !v.eq_ignore_ascii_case("Deny"))
}

fn startup_entries() -> Result<Vec<AppEntry>, String> {
    let snapshot = crate::sysservices::snapshot()
        .ok_or_else(|| "正在读取启动项".to_string())?;
    let mut out: Vec<AppEntry> = snapshot.startup.iter().map(|s| AppEntry {
        name: s.name.clone(),
        detail: format!("{} · {}", s.scope, s.command),
        on: s.enabled,
        key: format!("{}|{}", s.scope, s.key),
    }).collect();
    // 被 ZenFile 禁用过的 HKCU 项存在备份键的值里，列表要能把它再启用回来。
    for scope in ["HKCU Run", "HKCU RunOnce"] {
        let backup = format!("{SYS_STARTUP_BACKUP}\\{}", scope.replace(' ', "_"));
        for (name, command) in reg_values(1, &backup) {
            out.push(AppEntry {
                name: name.clone(),
                detail: format!("{scope} · 已禁用（ZenFile 备份）· {command}"),
                on: false,
                key: format!("{scope}|{name}"),
            });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    if out.is_empty() { return Err("没有可管理的启动项".into()); }
    Ok(out)
}

/// 最近 20 条更新客户端事件：(时间, 事件文本, 事件编号)。只读一次并缓存。
fn update_history() -> Result<Vec<(String, String, String)>, String> {
    type Rows = Vec<(String, String, String)>;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Result<Rows, String>>>> =
        std::sync::OnceLock::new();
    let store = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(g) = store.lock() {
        if let Some(value) = g.as_ref() { return value.clone(); }
    }
    let value = read_update_history();
    if let Ok(mut g) = store.lock() { *g = Some(value.clone()); }
    value
}

#[cfg(windows)]
fn read_update_history() -> Result<Vec<(String, String, String)>, String> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection};
    const CHANNEL: &str = "Microsoft-Windows-WindowsUpdateClient/Operational";
    let channel = wide(CHANNEL);
    let query = wide("*");
    let query_handle = unsafe {
        EvtQuery(0, channel.as_ptr(), query.as_ptr(),
                 EvtQueryChannelPath | EvtQueryReverseDirection)
    };
    if query_handle == 0 { return Err("更新客户端事件通道不可读".into()); }
    let mut out = Vec::new();
    let mut events = [0isize; 20];
    let mut returned = 0u32;
    let got = unsafe {
        EvtNext(query_handle, events.len() as u32, events.as_mut_ptr(), 0, 0, &mut returned)
    };
    if got != 0 {
        for ev in events.iter().take(returned as usize).copied() {
            if let Some(row) = render_update_event(ev) { out.push(row); }
            unsafe { EvtClose(ev) };
        }
    }
    unsafe { EvtClose(query_handle) };
    if out.is_empty() { return Err("事件通道里没有可读记录".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn read_update_history() -> Result<Vec<(String, String, String)>, String> {
    Err("仅 Windows 支持事件日志读取".into())
}

#[cfg(windows)]
fn render_update_event(event: isize) -> Option<(String, String, String)> {
    use windows_sys::Win32::System::EventLog::{EvtRender, EvtRenderEventXml};
    let mut buf = vec![0u8; 8192];
    let mut used = 0u32;
    let mut props = 0u32;
    let mut ok = unsafe {
        EvtRender(0, event, EvtRenderEventXml, buf.len() as u32,
                  buf.as_mut_ptr().cast(), &mut used, &mut props)
    };
    if ok == 0 {
        let need = used.max(1024) as usize;
        if need > 65536 { return None; }
        buf = vec![0u8; need];
        ok = unsafe {
            EvtRender(0, event, EvtRenderEventXml, buf.len() as u32,
                      buf.as_mut_ptr().cast(), &mut used, &mut props)
        };
    }
    if ok == 0 { return None; }
    let words: Vec<u16> = buf.chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let xml = utf16z(&words);
    let stamp = between(&xml, "<TimeCreated SystemTime=\"", "\"")
        .or_else(|| between(&xml, "SystemTime='", "'"))?;
    let at = stamp.get(..19).map(|s| s.replace('T', " ")).unwrap_or(stamp);
    let id = between(&xml, "<EventID>", "<").unwrap_or_default();
    let text = format_event_message(event).unwrap_or_else(|| format!("更新事件 {id}"));
    Some((at, text, format!("WindowsUpdateClient · EventID {id}")))
}

#[cfg(windows)]
fn format_event_message(event: isize) -> Option<String> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtFormatMessage, EvtFormatMessageEvent, EvtOpenPublisherMetadata};
    let provider = wide("Microsoft-Windows-WindowsUpdateClient");
    let meta = unsafe {
        EvtOpenPublisherMetadata(0, provider.as_ptr(), std::ptr::null(), 0, 0)
    };
    if meta == 0 { return None; }
    let mut buf = vec![0u16; 2048];
    let mut used = 0u32;
    let ok = unsafe {
        EvtFormatMessage(meta, event, 0, 0, std::ptr::null(), EvtFormatMessageEvent,
                         buf.len() as u32, buf.as_mut_ptr(), &mut used)
    };
    unsafe { EvtClose(meta) };
    if ok == 0 || used == 0 { return None; }
    let text = String::from_utf16_lossy(&buf[..used.saturating_sub(1) as usize]);
    let text = text.trim().replace(['\r', '\n'], " ");
    (!text.is_empty()).then_some(text)
}

/// 取 `head` 与 `tail` 之间的第一段文本。
fn between(hay: &str, head: &str, tail: &str) -> Option<String> {
    let start = hay.find(head)? + head.len();
    let rest = &hay[start..];
    let end = rest.find(tail)?;
    Some(rest[..end].to_string())
}

/// 生效的开关行外壳：返回用户点下的新值，写入由调用方决定。
fn switch_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, state: FlagState, key: &str,
) -> Option<bool> {
    let t = d.theme;
    let usable = state != FlagState::Unavailable;
    let on = state == FlagState::On;
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, if usable { t.text } else { t.text_faint });
    let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    row_text(p, r, label, desc, sw.left() - 8.0,
             if usable { t.text } else { t.text_faint }, t);
    if !usable {
        text(p, egui::pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER,
             "不可用", 11.5, t.text_faint);
        return None;
    }
    let resp = ui.interact(r, ui.id().with(("set-switch-row", key)), Sense::click());
    let hover = anim::fade(d.ctx, ("set-switch-row-h", key), resp.hovered(), anim::HOVER);
    if state == FlagState::Unset {
        text(p, egui::pos2(sw.left() - 8.0, r.center().y), Align2::RIGHT_CENTER,
             "未设置", 10.5, t.text_faint);
    }
    set_switch(d, p, sw, ("set-switch-row-sw", key), &resp, on, switch_on(t), hover);
    released_r(d, &resp).then_some(!on)
}

fn set_flag(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
            label: &str, desc: &str, ctl: SysFlag) {
    let state = ctl.state();
    let Some(next) = switch_row(d, ui, p, r, icon, label, desc, state, label) else {
        return;
    };
    if let Err(e) = ctl.write(next) {
        crate::notify::push(format!("{label}：{e}"), true);
    }
    d.ctx.request_repaint();
}

fn set_app_toggle(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
                  label: &str, desc: &str, on: bool, target: &AppTarget) {
    let key = format!("{label}/{}/{}", target.kind as u8, target.key);
    let state = if on { FlagState::On } else { FlagState::Off };
    let Some(next) = switch_row(d, ui, p, r, icon, label, desc, state, &key) else {
        return;
    };
    if let Err(e) = app_toggle(target, next) {
        crate::notify::push(format!("{label}：{e}"), true);
    }
    d.ctx.request_repaint();
}

/// 就地枚举：右侧下拉列出本机可选值，选中即写回。
fn set_pick(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
            label: &str, desc: &str, ctl: SysPick) {
    let t = d.theme;
    let Some(now) = ctl.read() else {
        row_info(d, p, r, icon, label, desc, "不可用");
        return;
    };
    let opts = ctl.options();
    let mut values: Vec<u32> = opts.iter().map(|(_, v)| *v).collect();
    let mut texts: Vec<String> = opts.iter().map(|(t, _)| t.clone()).collect();
    if !values.contains(&now) {
        values.insert(0, now);
        texts.insert(0, ctl.fallback_label(now));
    }
    let current = texts.iter().zip(values.iter())
        .find(|(_, v)| **v == now).map(|(t, _)| t.clone())
        .unwrap_or_else(|| ctl.fallback_label(now));
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, t.text);
    let combo_rect = Rect::from_min_size(
        egui::pos2(r.right() - 12.0 - PICK_W, r.center().y - 14.0),
        egui::vec2(PICK_W, 28.0));
    row_text(p, r, label, desc, combo_rect.left(), t.text, t);
    let mut picked: Option<u32> = None;
    ui.put(combo_rect, |ui: &mut egui::Ui| {
        egui::ComboBox::from_id_salt(("sys-pick", label))
            .selected_text(current.clone())
            .width(PICK_W - 12.0)
            .show_ui(ui, |ui| {
                for (text, value) in texts.iter().zip(values.iter()) {
                    if ui.selectable_label(*value == now, text).clicked() {
                        picked = Some(*value);
                    }
                }
            })
            .response
    });
    if let Some(value) = picked {
        if let Err(e) = ctl.write(value) {
            crate::notify::push(format!("{label}：{e}"), true);
        }
        d.ctx.request_repaint();
    }
}

fn set_slider(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
              label: &str, desc: &str, ctl: SysSlider) {
    let t = d.theme;
    let (min, max) = ctl.range();
    let now = ctl.read();
    let enabled = now.is_some();
    let drag_id = Id::new(("set-slider-drag", label));
    let pending: Option<u32> = d.ctx.data(|m| m.get_temp(drag_id));
    let shown = pending.or(now).unwrap_or(min).clamp(min, max);
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, if enabled { t.text } else { t.text_faint });
    let track = Rect::from_min_size(
        egui::pos2(r.right() - 120.0 - 12.0 - 60.0, r.center().y - 2.0),
        egui::vec2(120.0, 4.0));
    row_text(p, r, label, desc, track.left() - 12.0,
             if enabled { t.text } else { t.text_faint }, t);
    let resp = ui.interact(track.expand2(egui::vec2(4.0, 12.0)),
                           ui.id().with(("set-slider-track", label)), Sense::click_and_drag());
    let hover = anim::fade(d.ctx, ("set-slider-h", label),
                           resp.hovered() && enabled, anim::HOVER);
    let frac = ((shown - min) as f32 / (max - min).max(1) as f32).clamp(0.0, 1.0);
    if hover > 0.001 {
        p.rect_stroke(track.expand(5.0), CornerRadius::same(6),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.28 * hover)),
                      egui::StrokeKind::Inside);
    }
    p.rect_filled(track, CornerRadius::same(2),
                  if enabled { t.control_border } else { anim::dim(t.control_border, 0.5) });
    p.rect_filled(
        Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
        CornerRadius::same(2), if enabled { t.accent } else { t.text_faint });
    p.circle_filled(egui::pos2(track.left() + track.width() * frac, track.center().y),
                    5.0 + hover, if enabled { t.accent } else { t.text_faint });
    let value = if enabled {
        format!("{shown}{}", ctl.unit())
    } else { "不可用".to_string() };
    text(p, egui::pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER,
         &value, 11.5, if enabled { t.text } else { t.text_faint });
    if !enabled || !(resp.dragged() || resp.clicked()) || !layer_topmost(ui, track) {
        return;
    }
    let Some(q) = resp.interact_pointer_pos() else { return; };
    let f = ((q.x - track.left()) / track.width()).clamp(0.0, 1.0);
    let value = (min as f32 + f * (max - min) as f32).round() as u32;
    d.ctx.data_mut(|m| m.insert_temp(drag_id, value));
    // 松手才落盘：SPI 每次写入都要广播，逐帧写会把整页拖住。
    if resp.drag_stopped() || resp.clicked() {
        if let Err(e) = ctl.write(value) {
            crate::notify::push(format!("{label}：{e}"), true);
        }
        d.ctx.data_mut(|m| m.remove::<u32>(drag_id));
    }
    d.ctx.request_repaint();
}

/// 每应用列表：顶部一条真实计数，随后一行一个应用。
fn app_list_rows(kind: AppListKind, icon: MonoIcon) -> Vec<SetRow> {
    match app_entries(kind) {
        Ok(entries) => {
            let mut rows = vec![SetRow::SysInfo {
                icon, label: "已登记条目".into(),
                desc: "本机权限存储 / 启动位置里登记的应用数".into(),
                value: format!("{} 个", entries.len()) }];
            rows.extend(entries.into_iter().take(APP_LIST_MAX).map(|e| SetRow::AppToggle {
                icon, label: e.name, desc: e.detail, on: e.on,
                target: AppTarget { kind, key: e.key },
            }));
            rows
        }
        Err(e) => vec![SetRow::SysInfo { icon, label: "应用列表".into(),
            desc: format!("读取失败：{e}"), value: "不可用".into() }],
    }
}

/// 权限页：总开关 + 每应用授权。
/// `icon` 由调用方按权限对象传入，相机 / 麦克风 / 位置各用自己的字形。
fn consent_rows(flag_label: &'static str, flag_desc: &'static str,
                flag: SysFlag, kind: AppListKind, icon: MonoIcon) -> Vec<SetRow> {
    let mut rows = vec![SetRow::Flag { icon, label: flag_label,
        desc: flag_desc, ctl: flag }];
    rows.extend(app_list_rows(kind, icon));
    rows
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
    let tight = taskbar_spacing_tight();
    vec![SetGroup::new("任务栏布局", "图标尺寸、固定项与屏幕位置", I::Grid, vec![
        SetRow::Choice { icon: I::NumberRow, label: "显示密度",
            desc: "紧凑 40px / 标准 48px；控制中心也提供同一开关",
            options: vec![
                ("紧凑", compact, Action::SetTaskbarDensity(true)),
                ("标准", !compact, Action::SetTaskbarDensity(false)),
            ] },
        SetRow::Choice { icon: I::ArrowRight, label: "图标间距",
            desc: "紧档图标中心距 44px / 标准 52px；改完任务栏 2 秒内缓动过渡",
            options: vec![
                ("紧", tight, Action::SetTaskbarIconSpacing(true)),
                ("标准", !tight, Action::SetTaskbarIconSpacing(false)),
            ] },
        SetRow::Info { icon: I::Pin, label: "固定项上限",
            desc: "可固定任意文件、文件夹与系统固定软件", value: "32 项".into() },
        SetRow::Flag { icon: I::Sort, label: "新固定项排在前面",
            desc: "从面板或右键新加的固定项，重启后保持最前",
            ctl: SysFlag::TaskbarNewPinFirst },
        SetRow::Flag { icon: I::Pin, label: "点击固定图标唤回窗口",
            desc: "程序已退到托盘时点任务栏固定图标：开＝唤回它的窗口（系统规则），关＝总是新开一份",
            ctl: SysFlag::TaskbarPinRestore },
        SetRow::CloseScope { icon: I::Dismiss, label: "中键结束软件的范围",
            desc: "任务栏按钮或预览缩略图上按中键：窗口＝只关当前窗口，进程＝关掉该程序所有窗口，进程树＝连子进程一起结束",
            scope: crate::shellmode::taskbar::barmenus::close_scope() },
        SetRow::Info { icon: I::Desktop, label: "任务栏位置",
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
            SetRow::Info { icon: I::Grid, label: "快捷开关集合",
                desc: "系统设置 / 任务栏 / 个性化 / 通知 / 蓝牙 / 网络 六格，两列三行",
                value: "6 项".into() },
            SetRow::Info { icon: I::Wifi1, label: "网络格状态",
                desc: "只有网络格画真实连接状态；蓝牙格是系统设置入口，不画假开关",
                value: "实时探测".into() },
        ]),
        SetGroup::new("亮度与音量", "控制中心底部两条滑条", I::Options, vec![
            SetRow::Info { icon: I::Sun, label: "亮度",
                desc: "10% – 100%，按显示器 Gamma 读写；驱动不开放时该行显示「不可用」，不出 0% 假值",
                value: "控制中心内".into() },
            SetRow::Info { icon: I::Speaker2, label: "音量设备",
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
            SetRow::Status { icon: I::Wifi1, label: "网络",
                desc: "按连接类型显示有线 / 无线，点开看地址与速率",
                value: "常驻显示".into(), ok: true },
            SetRow::Status { icon: I::Speaker2, label: "音量",
                desc: "点开静音或拖动音量，图标随静音切换",
                value: "常驻显示".into(), ok: true },
            SetRow::Status { icon: I::Alert, label: "通知",
                desc: "默认收起，点溢出箭头后打开通知中心", value: "展开后显示".into(), ok: true },
            SetRow::Status { icon: I::Settings, label: "控制",
                desc: "默认收起，点溢出箭头后打开控制中心", value: "展开后显示".into(), ok: true },
        ]),
        SetGroup::new("显隐与溢出", "宽度预算与收纳规则", I::PanelLeft, vec![
            SetRow::Info { icon: I::Eye, label: "图标显隐",
                desc: "网络、音量与语言栏常驻；通知与控制默认收起，点箭头切换",
                value: "分区显示".into() },
            SetRow::Info { icon: I::More, label: "溢出区",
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
        SetGroup::new("通知中心", "条目、最近一条与历史", I::Alert, vec![
            SetRow::Info { icon: I::NumberRow, label: "通知条数",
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
                icon: I::Apps, label: "外壳宿主",
                desc: "看护任务栏与桌面，崩溃超限后回落资源管理器",
                value: s.host.1.clone(), ok: s.host.0,
            },
            SetRow::Status {
                icon: I::Grid, label: "任务栏",
                desc: "自绘任务栏：窗口列表 / 缩略图 / 时钟 / AppBar",
                value: s.taskbar.1.clone(), ok: s.taskbar.0,
            },
            SetRow::Status {
                icon: I::Desktop, label: "桌面",
                desc: "桌面进程：心跳看护，壁纸与图标尚未接管",
                value: s.desktop.1.clone(), ok: s.desktop.0,
            },
            SetRow::Status {
                icon: I::EyeOff, label: "系统任务栏",
                desc: "自绘任务栏运行时隐藏，退出后自动恢复",
                value: if s.system_taskbar_visible { "可见".into() } else { "已隐藏".into() },
                ok: s.system_taskbar_visible,
            },
        ]),
        SetGroup::new("登录外壳接管", "仅写当前用户注册表 · 可一键还原", I::Link, vec![
            SetRow::Status {
                icon: I::Key, label: "接管状态",
                desc: "HKCU\\...\\Winlogon\\Shell",
                value: s.registry_label.clone(), ok: s.registry_applied,
            },
            SetRow::Action {
                icon: I::Checkmark, label: "接管登录外壳",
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
                icon: I::Question, label: "手动救援",
                desc: "外壳起不来时：Ctrl+Alt+Del → 任务管理器 → 运行 explorer.exe",
                value: "已写入 shell.log".into(),
            },
        ]),
        SetGroup::new("运行控制", "overlay 模式：不写注册表，停止即恢复系统任务栏", I::Options, vec![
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

/// 云盘行图标：按 provider id 稳定映射，列表里每行不再共用同一朵云。
fn cloud_row_icon(provider: &str) -> MonoIcon {
    match provider {
        "pan123" => MonoIcon::Cloud,
        "lanzou" => MonoIcon::HardDrive,
        "lanzou-plus" => MonoIcon::Star,
        "xunlei" => MonoIcon::ArrowRight,
        "guangya" => MonoIcon::Image,
        "quark" => MonoIcon::Document,
        "uc" => MonoIcon::Globe,
        "baidu" => MonoIcon::Link,
        "139" => MonoIcon::Person,
        "115" => MonoIcon::FolderOpen,
        _ => MonoIcon::Cloud,
    }
}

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
                SetRow::Toggle { icon: I::FolderOpen, label: "显示系统文件",
                    desc: "地址栏目录下拉中列出受保护的系统文件夹",
                    on: d.show_system, action: Action::ToggleSystem },
                SetRow::Toggle { icon: I::ArrowUp, label: "返回上级时恢复滚动位置",
                    desc: "从子文件夹向上一级时，回到父目录离开前的滚动位置",
                    on: d.cfg.restore_up_scroll, action: Action::ToggleRestoreUpScroll },
                SetRow::Toggle { icon: I::Cursor, label: "返回上级时选中来源文件夹",
                    desc: "从子文件夹向上一级时，选中刚离开的文件夹",
                    on: d.cfg.restore_up_selection, action: Action::ToggleRestoreUpSelection },
                SetRow::Delay { icon: I::Clock, label: "单击重命名判定时长",
                    desc: "双击打开与慢速单击重命名的分界，默认跟随 Windows",
                    ms: d.cfg.rename_click_ms, min_ms: 200, max_ms: 2000,
                    action: Action::SetRenameClickDelay(0) },
                SetRow::Info { icon: I::Delete, label: "删除到回收站",
                    desc: "所有删除均可撤销", value: "已启用".into() },
                SetRow::Toggle { icon: I::BinFull, label: "快速回收站",
                    desc: "本地 NTFS 直接写入回收站记录，大文件夹秒删；不满足条件自动回退",
                    on: d.cfg.fast_recycle, action: Action::ToggleFastRecycle },
            ]),
            SetGroup::new("特殊文件视觉", "隐藏、系统与 NTFS 状态的轻量标记", I::View, vec![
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
            SetGroup::new("系统文件框", "接管别人的「打开 / 另存为」对话框", I::Open, vec![
                SetRow::Choice { icon: I::Link, label: "接管方式",
                    desc: "部分接管＝对话框下方贴一条栏；完全接管＝装钩子走自己的文件框",
                    options: vec![
                        ("不接管", d.cfg.dialog_mode == 0, Action::SetDialogMode(0)),
                        ("部分接管", d.cfg.dialog_mode == 1, Action::SetDialogMode(1)),
                        ("完全接管", d.cfg.dialog_mode == 2, Action::SetDialogMode(2)),
                    ] },
                SetRow::Toggle { icon: I::Checkmark, label: "选中即确认",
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
                I::Puzzle, {
                let mut rows = vec![
                    SetRow::Info { icon: I::Link, label: "钩子状态",
                        desc: "全局钩子在下次取消息时把目标进程的 GetOpenFileName 换掉",
                        value: if crate::inject::hook_active() { "已注入".to_string() }
                               else { "未注入".to_string() } },
                    SetRow::Action { icon: I::FolderAdd, label: "添加文件夹",
                        desc: "扫描该文件夹里的 exe/dll，找出会打开文件框的组件".to_string(),
                        value: "选择…".to_string(), action: Action::AddInjectDir },
                    SetRow::Action { icon: I::Open, label: "立即注入",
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
                SetRow::Toggle { icon: I::Power, label: "开机自动启动",
                    desc: "登录后在后台静默就绪", on: d.cfg.autostart,
                    action: Action::ToggleAutostart },
                SetRow::Toggle { icon: I::Moon, label: "静默后台启动",
                    desc: "启动时不显示主窗口", on: d.cfg.silent_start,
                    action: Action::ToggleSilentStart },
            ]),
            SetGroup::new("会话恢复", "重启后回到上次的工作区", I::History, vec![
                SetRow::Info { icon: I::ArrowCounterclockwise, label: "恢复标签页",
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
            SetGroup::new("默认视图", "打开文件夹时的呈现方式", I::View, vec![
                SetRow::Choice { icon: I::Grid, label: "视图模式", desc: "八种布局与 Windows 资源管理器一致",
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
            SetGroup::new("列布局", "调整列顺序、宽度与显示列", I::Options, vec![
                SetRow::ColumnScope {
                    icon: I::View, label: "生效范围",
                    desc: "当前目录只影响正在浏览的文件夹；全局影响所有文件夹",
                    scope: d.cfg.column_scope,
                },
            ]),
            SetGroup::new("菜单渲染方式", "独立窗口可以把菜单画到主窗口之外", I::AppsList, vec![
                SetRow::Choice {
                    icon: I::View, label: "方式",
                    desc: "整合 = 画在主窗口内，超出窗口会被裁；独立 = 贴主窗口的独立小窗，可画到窗口外，不抢焦点",
                    options: vec![
                        ("整合", d.cfg.menu_window == 0, Action::SetMenuWindow(0)),
                        ("独立窗口", d.cfg.menu_window == 1, Action::SetMenuWindow(1)),
                    ],
                },
            ]),
            SetGroup::new("新建菜单高度", "内容自适应；超过屏幕比例上限才滚动", I::NumberRow, vec![
                SetRow::MenuHeight { pct: d.cfg.menu_max_height },
            ]),
            SetGroup::new("模糊引擎", "窗口与菜单背后的模糊来源", I::Spark, vec![
                SetRow::Choice {
                    icon: I::Options, label: "引擎",
                    desc: "自研 = 抓取窗口背后的屏幕并实时模糊（推荐，Win10/11 都可用）；系统 DWM = 交给系统合成器（Win10 上会整窗变黑，仅 Win11 建议）",
                    options: vec![
                        ("自研实时", d.cfg.menu_backdrop == 1, Action::SetMenuBackdrop(1)),
                        ("系统 DWM", d.cfg.menu_backdrop == 0, Action::SetMenuBackdrop(0)),
                    ],
                },
                SetRow::Status {
                    icon: I::Eye,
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
                icon: I::Spark,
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
                icon: I::Refresh,
                label: "恢复默认曲线",
                desc: "速度 + 硬盘读取 + 硬盘写入，配色回到出厂调色板".into(),
                value: active.join(" · "),
                action: Action::ResetOpChart,
            });
            // 保底规则必须写在页面上：只剩一条时再点开关不会有任何反应，
            // 不说清楚就会被当成开关坏了。`ok = false` 走警告色提醒。
            rows.push(SetRow::Status {
                icon: I::LockClosed,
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
                SetRow::Action { icon: I::Apps, label: "图标纹理缓存",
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
            SetGroup::new("并发与线程", "后台任务与资源回收", I::Grid, vec![
                SetRow::Choice { icon: I::AppsList, label: "文件操作队列", desc: "复制 / 移动 / 删除最大并发",
                    options: vec![
                        ("2 路", d.max_concurrency == 2, Action::SetMaxConcurrency(2)),
                        ("4 路", d.max_concurrency == 4, Action::SetMaxConcurrency(4)),
                        ("8 路", d.max_concurrency == 8, Action::SetMaxConcurrency(8)),
                    ] },
                SetRow::Choice { icon: I::Copy, label: "复制 / 移动策略",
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
                SetRow::Action { icon: I::NumberRow, label: "多线程线程数",
                    desc: format!("点击 +1 循环 1…{}，到顶回到 1", d.thread_limit),
                    value: format!("{} 线程", d.copy_threads),
                    action: Action::SetCopyThreads(
                        if d.copy_threads >= d.thread_limit { 1 } else { d.copy_threads + 1 }) },
                SetRow::Info { icon: I::Shield, label: "安全线程上限",
                    desc: "按 CPU 核数与并发路数自动收紧，防止资源耗尽",
                    value: format!("{} 线程", d.thread_limit) },
                SetRow::Info { icon: I::Clock, label: "空闲资源回收",
                    desc: "媒体 DLL 空闲卸载", value: "45 s / 12 s".into() },
            ]),
            about_group(),
        ],
        SEC_CLOUD => {
            let rows: Vec<SetRow> = crate::cloud::PROVIDERS
                .iter()
                .map(|descriptor| SetRow::Action {
                    icon: cloud_row_icon(descriptor.id),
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
                SetRow::Choice { icon: I::Link, label: "接管文件夹打开",
                    desc: "双击文件夹时的处理方式（可随时切回关闭）",
                    options: vec![
                        ("关闭", d.folder_open_mode == 0, Action::SetFolderOpenMode(0)),
                        ("默认动词（推荐）", d.folder_open_mode == 1, Action::SetFolderOpenMode(1)),
                        ("open 动词", d.folder_open_mode == 2, Action::ShowFolderVerbConfirm),
                        ("代理监视", d.folder_open_mode == 3, Action::SetFolderOpenMode(3)),
                    ] },
                SetRow::Toggle { icon: I::Desktop, label: "接管此电脑",
                    desc: "桌面「此电脑」入口改用 ZenFile",
                    on: d.shell_mask & crate::loader::SHELL_THISPC != 0,
                    action: Action::ToggleShellBit(1) },
                SetRow::Toggle { icon: I::AppsList, label: "接管库打开",
                    desc: "Windows 库（文档 / 图片等）入口",
                    on: d.shell_mask & crate::loader::SHELL_LIBRARY != 0,
                    action: Action::ToggleShellBit(2) },
                SetRow::Toggle { icon: I::HardDrive, label: "接管压缩包打开",
                    desc: "zip / 7z / rar 等由 ZenFile 直接浏览",
                    on: d.shell_mask & crate::loader::SHELL_ARCHIVE != 0,
                    action: Action::ToggleShellBit(3) },
                SetRow::Toggle { icon: I::Open, label: "文件选择接管",
                    desc: "启用常驻进程：旧式系统文件框直接替换，其它软件用全局热键",
                    on: d.shell_mask & crate::loader::SHELL_PICKER != 0,
                    action: Action::ToggleShellBit(4) },
                SetRow::Toggle { icon: I::Delete, label: "接管回收站打开",
                    desc: "桌面 / 资源管理器回收站改用 ZenFile 浏览与还原",
                    on: d.shell_mask & crate::loader::SHELL_RECYCLE != 0,
                    action: Action::ToggleShellBit(5) },
                SetRow::Toggle { icon: I::Keyboard, label: "接管 Win+E",
                    desc: "按 Win+E 打开 / 唤醒 ZenFile，而不是资源管理器（需常驻代理）",
                    on: d.shell_mask & crate::loader::SHELL_WIN_E != 0,
                    action: Action::ToggleShellBit(6) },
                SetRow::Toggle { icon: I::Link, label: "接管「打开文件夹 / 在磁盘中显示」",
                    desc: "微信 / QQ / 浏览器 / 下载器 / IDE 里的「打开所在文件夹」「在磁盘中显示」改用 ZenFile（需常驻代理）",
                    on: d.shell_mask & crate::loader::SHELL_OPEN_FOLDER != 0,
                    action: Action::ToggleShellBit(7) },
            ]),
            SetGroup::new("文件选择接管", "全局热键 + 32/64 位兼容层 · 开关关闭后不残留进程", I::Cursor, vec![
                SetRow::Toggle { icon: I::Keyboard, label: "全局热键 Ctrl+Alt+O",
                    desc: "任意软件的打开 / 保存框中按热键，用 ZenFile 选择并回填路径",
                    on: d.pick_cfg.enable_hotkey,
                    action: Action::TogglePickHotkey },
                SetRow::Toggle { icon: I::Apps, label: "接管旧式系统文件框",
                    desc: "注入兼容层直接替换 GetOpenFileName / GetSaveFileName",
                    on: d.pick_cfg.enable_hook,
                    action: Action::TogglePickHook },
                SetRow::Toggle { icon: I::Checkmark, label: "回填后自动确认",
                    desc: "填好路径后自动回车提交；自绘输入框建议保持关闭",
                    on: d.pick_cfg.auto_enter,
                    action: Action::TogglePickAutoEnter },
                SetRow::Info { icon: I::Info, label: "覆盖范围",
                    desc: "现代 COM 文件框 / 沙箱 / 自绘选择器无法被静默替换，一律用热键覆盖",
                    value: "热键适用于全部软件".into() },
            ]),
            SetGroup::new("注册文件打开方式", "按类型注册 ZenFile 为默认打开程序", I::Open, vec![
                SetRow::Toggle { icon: I::HardDrive, label: "压缩包",
                    desc: "zip 7z rar tar gz 等 13 种", on: d.shell_assoc & 1 != 0,
                    action: Action::ToggleShellBit(8) },
                SetRow::Toggle { icon: I::Document, label: "文档",
                    desc: "txt md pdf doc xls ppt 等 14 种", on: d.shell_assoc & 2 != 0,
                    action: Action::ToggleShellBit(9) },
                SetRow::Toggle { icon: I::Image, label: "图片",
                    desc: "png jpg gif webp svg 等 11 种", on: d.shell_assoc & 4 != 0,
                    action: Action::ToggleShellBit(10) },
                SetRow::Toggle { icon: I::Video, label: "音视频",
                    desc: "mp3 mp4 mkv avi wav 等 11 种", on: d.shell_assoc & 8 != 0,
                    action: Action::ToggleShellBit(11) },
                SetRow::Toggle { icon: I::Text, label: "代码与其它",
                    desc: "rs py js ts html css 等 16 种", on: d.shell_assoc & 16 != 0,
                    action: Action::ToggleShellBit(12) },
            ]),
            SetGroup::new("文件图标接管", "只补图标，不劫持已有图标", I::View, vec![
                SetRow::Choice { icon: I::Filter, label: "图标范围", desc: "选择接管哪些文件类型的图标",
                    options: vec![
                        ("关闭", d.shell_icons == 0, Action::SetShellIcons(0)),
                        ("仅接管类型", d.shell_icons == 1, Action::SetShellIcons(1)),
                        ("补全无图标类型", d.shell_icons == 2, Action::SetShellIcons(2)),
                    ] },
                SetRow::Info { icon: I::LockClosed, label: "保留原图标",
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
                SetRow::Info { icon: I::History, label: "最近操作",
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

// ---- 第二批内嵌接管：显示模式 / 桌面外观 / 网络 / 设备 / 账户 -----------------

/// 枚举出来的列表项动作。名字来自本机，动作本身在编译期确定。
#[derive(Clone, Debug, PartialEq, Eq)]
enum SysAct {
    PickWallpaper,
    SolidWallpaper,
    ApplyTheme(String),
    DefaultPrinter(String),
    VpnDial(String),
    VpnHangUp(String),
    EjectUsb(String),
    Uninstall(String),
    Launch(String),
    WifiConnect(String),
    WifiDisconnect,
}

/// 行内动作统一收尾：失败必须留在页面上，不能静默。
fn run_sys_act_row(d: &mut Draw, label: &str, act: &SysAct) {
    if let Err(e) = run_sys_act(act) {
        crate::notify::push(format!("{label}：{e}"), true);
    }
    d.ctx.request_repaint();
}

fn run_sys_act(act: &SysAct) -> Result<(), String> {
    match act {
        SysAct::PickWallpaper => wallpaper_pick_start(),
        SysAct::SolidWallpaper => wallpaper_apply_solid(),
        SysAct::ApplyTheme(path) => theme_apply(path),
        SysAct::DefaultPrinter(name) => printer_set_default(name),
        SysAct::VpnDial(name) => vpn_dial(name),
        SysAct::VpnHangUp(name) => vpn_hang_up(name),
        SysAct::EjectUsb(id) => usb_eject(id),
        SysAct::Uninstall(cmd) => app_uninstall(cmd),
        SysAct::Launch(exe) => launch_exe(exe),
        SysAct::WifiConnect(ssid) => wifi_connect(ssid),
        SysAct::WifiDisconnect => wifi_disconnect(),
    }
}

/// 只启动编译期写死的系统程序，不接受外部传入的任意命令。
fn launch_exe(exe: &str) -> Result<(), String> {
    std::process::Command::new(exe)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动 {exe} 失败：{e}"))
}

fn info_row(icon: MonoIcon, label: &str, desc: &str, value: String) -> SetRow {
    SetRow::SysInfo { icon, label: label.to_string(), desc: desc.to_string(), value }
}

fn act_row(icon: MonoIcon, label: String, desc: String, value: &str, act: SysAct) -> SetRow {
    SetRow::SysAct { icon, label, desc, value: value.to_string(), act }
}

/// 代理配置与区域格式的字符串项：文本框直接读写注册表。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysText {
    ProxyServer, ProxyOverride, AutoConfigUrl,
    ShortDate, LongDate, TimeFormat, Decimal, Currency,
}

impl SysText {
    fn spec(self) -> (&'static str, &'static str) {
        match self {
            SysText::ProxyServer => (SYS_PROXY, "ProxyServer"),
            SysText::ProxyOverride => (SYS_PROXY, "ProxyOverride"),
            SysText::AutoConfigUrl => (SYS_PROXY, "AutoConfigURL"),
            SysText::ShortDate => (SYS_INTERNATIONAL, "sShortDate"),
            SysText::LongDate => (SYS_INTERNATIONAL, "sLongDate"),
            SysText::TimeFormat => (SYS_INTERNATIONAL, "sTimeFormat"),
            SysText::Decimal => (SYS_INTERNATIONAL, "sDecimal"),
            SysText::Currency => (SYS_INTERNATIONAL, "sCurrency"),
        }
    }
    fn read(self) -> String {
        let (sub, name) = self.spec();
        reg_string_via(1, sub, name).unwrap_or_default()
    }
    fn write(self, value: &str) -> Result<(), String> {
        let (sub, name) = self.spec();
        reg_put_sz(1, sub, name, value)?;
        if sub == SYS_INTERNATIONAL {
            broadcast_setting_change("intl");
            return Ok(());
        }
        proxy_refresh()
    }
}

/// 就地文本框：编辑中留在临时状态里，失焦或回车才落盘。
fn set_sys_text(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
                label: &str, desc: &str, field: SysText) {
    let t = d.theme;
    let id = Id::new(("set-sys-text", label));
    let mut buf: String = d.ctx.data(|m| m.get_temp(id)).unwrap_or_else(|| field.read());
    row_card(p, r, t, 0.0);
    row_lead_icon(d, p, r, icon, t.text);
    let box_rect = Rect::from_min_size(egui::pos2(r.right() - 14.0 - FIELD_W,
                                                 r.center().y - 13.0),
                                       egui::vec2(FIELD_W, 26.0));
    row_text(p, r, label, desc, box_rect.left() - 12.0, t.text, t);
    p.rect_filled(box_rect, CornerRadius::same(5), t.control_bg);
    p.rect_stroke(box_rect, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let resp = ui.put(box_rect.shrink2(egui::vec2(6.0, 4.0)),
                      egui::TextEdit::singleline(&mut buf)
                          .desired_width(f32::INFINITY)
                          .font(egui::FontId::proportional(11.5)));
    let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if resp.lost_focus() || enter {
        if buf != field.read() {
            if let Err(e) = field.write(&buf) {
                crate::notify::push(format!("{label}：{e}"), true);
            }
            d.ctx.request_repaint();
        }
        d.ctx.data_mut(|m| m.remove::<String>(id));
    } else {
        d.ctx.data_mut(|m| m.insert_temp(id, buf.clone()));
    }
}

/// 文本框固定宽度，不随窗口自适应。
const FIELD_W: f32 = 300.0;
/// 列表类子页一次最多画出的行数，多出来的靠页面滚动看不完，只报总数。
const LIST_MAX: usize = 12;

#[cfg(windows)]
fn cstr_i8(buf: &[i8]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let bytes: Vec<u8> = buf[..n].iter().map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

#[cfg(windows)]
fn cstr_u16(buf: windows_sys::core::PWSTR) -> String {
    if buf.is_null() { return String::new(); }
    let mut len = 0usize;
    unsafe { while *buf.add(len) != 0 && len < 4096 { len += 1; } }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(buf, len) })
}

// ---- 显示模式 ----

#[cfg(windows)]
fn display_modes() -> Result<Vec<(u32, u32, u32)>, String> {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsExW, DEVMODEW};
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    for i in 0..512u32 {
        let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if unsafe { EnumDisplaySettingsExW(std::ptr::null(), i, &mut dm, 0) } == 0 { break; }
        if dm.dmBitsPerPel < 32 || dm.dmPelsWidth < 640 { continue; }
        let mode = (dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency);
        if !out.contains(&mode) { out.push(mode); }
    }
    if out.is_empty() { return Err("显示器没有报告可切换模式".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn display_modes() -> Result<Vec<(u32, u32, u32)>, String> {
    Err("仅 Windows 支持显示模式读取".into())
}

/// 主显示器当前模式的色深。
#[cfg(windows)]
fn display_depth() -> Option<u32> {
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsExW, DEVMODEW,
                                           ENUM_CURRENT_SETTINGS};
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsExW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm, 0) };
    (ok != 0 && dm.dmBitsPerPel > 0).then_some(dm.dmBitsPerPel)
}

#[cfg(not(windows))]
fn display_depth() -> Option<u32> { None }

#[cfg(windows)]
fn display_apply(mode: (u32, u32, u32)) -> Result<(), String> {
    use windows_sys::Win32::Graphics::Gdi::{ChangeDisplaySettingsExW, DEVMODEW,
        CDS_UPDATEREGISTRY, DM_PELSHEIGHT, DM_PELSWIDTH, DM_DISPLAYFREQUENCY};
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dm.dmPelsWidth = mode.0;
    dm.dmPelsHeight = mode.1;
    dm.dmDisplayFrequency = mode.2;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    let rc = unsafe {
        ChangeDisplaySettingsExW(std::ptr::null(), &dm, std::ptr::null_mut(),
                                 CDS_UPDATEREGISTRY, std::ptr::null())
    };
    // 0 立即生效，1 需要重启才生效；其余是系统拒绝。
    match rc {
        0 => Ok(()),
        1 => Err("显示模式已登记，重启后生效".into()),
        other => Err(format!("系统拒绝该显示模式：代码 {other}")),
    }
}

#[cfg(not(windows))]
fn display_apply(_mode: (u32, u32, u32)) -> Result<(), String> {
    Err("仅 Windows 支持显示模式切换".into())
}

// ---- 桌面背景与主题 ----

fn wallpaper_path() -> String {
    reg_string_via(1, SYS_CP_DESKTOP, "Wallpaper").unwrap_or_default()
}

fn wallpaper_background_color() -> String {
    reg_string_via(1, SYS_CP_COLORS, "Background").unwrap_or_default()
}

/// `WallpaperStyle` 是 REG_SZ 的数字，映射到系统的填充方式。
fn wallpaper_style_label(style: u32) -> &'static str {
    match style {
        10 => "填充",
        6 => "适应",
        2 => "拉伸",
        0 => "平铺",
        _ => "系统默认",
    }
}

#[cfg(windows)]
fn wallpaper_refresh() -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW,
                                                     SPI_SETDESKWALLPAPER};
    let path = wide(&wallpaper_path());
    // 0x1 写用户配置，0x2 广播 WM_SETTINGCHANGE
    let ok = unsafe {
        SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, path.as_ptr() as *mut std::ffi::c_void, 3)
    };
    if ok != 0 { Ok(()) } else { Err(win_err(unsafe {
        windows_sys::Win32::Foundation::GetLastError()
    })) }
}

#[cfg(not(windows))]
fn wallpaper_refresh() -> Result<(), String> { Err("仅 Windows 支持壁纸写入".into()) }

fn wallpaper_style_write(style: u32) -> Result<(), String> {
    reg_put_text_num(1, SYS_CP_DESKTOP, "WallpaperStyle", style)?;
    reg_put_text_num(1, SYS_CP_DESKTOP, "TileWallpaper", u32::from(style == 0))?;
    wallpaper_refresh()
}

/// 纯色桌面：壁纸路径置空，桌面取 `Control Panel\Colors\Background`。
fn wallpaper_apply_solid() -> Result<(), String> {
    let color = wallpaper_background_color();
    if color.trim().is_empty() { return Err("系统里没有登记桌面背景色".into()); }
    reg_put_sz(1, SYS_CP_DESKTOP, "Wallpaper", "")?;
    wallpaper_refresh()
}

/// 壁纸选择器的结果通道：`pick_async` 的句柄不是 Sync，只能挂在静态通道后面。
static WALLPAPER_PICK: std::sync::Mutex<
    Option<std::sync::mpsc::Receiver<Option<Vec<std::path::PathBuf>>>>> =
    std::sync::Mutex::new(None);

fn wallpaper_pick_start() -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("zenfile-wallpaper-pick".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let Some(mut job) = crate::filepicker::pick_async(
                None, &["jpg", "jpeg", "png", "bmp", "gif"], "选择桌面背景图片", false)
            else {
                let _ = tx.send(None);
                return;
            };
            loop {
                if let Some(result) = job.try_take() { let _ = tx.send(result); return; }
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        })
        .map_err(|e| e.to_string())?;
    if let Ok(mut slot) = WALLPAPER_PICK.lock() { *slot = Some(rx); }
    Ok(())
}

/// 每帧取一次选择结果；取到图片就写进壁纸并广播。
fn wallpaper_pick_poll() {
    let mut slot = match WALLPAPER_PICK.lock() { Ok(s) => s, Err(_) => return };
    let Some(rx) = slot.take() else { return };
    match rx.try_recv() {
        Ok(Some(paths)) => {
            let Some(path) = paths.first() else { return };
            if let Err(e) = wallpaper_apply_file(path) {
                crate::notify::push(format!("背景：{e}"), true);
            }
        }
        // 用户取消：什么都不做，保持原壁纸。
        Ok(None) => {}
        Err(std::sync::mpsc::TryRecvError::Empty) => { *slot = Some(rx); }
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
    }
}

fn wallpaper_apply_file(path: &std::path::Path) -> Result<(), String> {
    let text = path.to_string_lossy().to_string();
    if text.trim().is_empty() { return Err("没有选中图片".into()); }
    reg_put_sz(1, SYS_CP_DESKTOP, "Wallpaper", &text)?;
    reg_put_text_num(1, SYS_CP_DESKTOP, "WallpaperStyle", 10)?;
    reg_put_text_num(1, SYS_CP_DESKTOP, "TileWallpaper", 0)?;
    wallpaper_refresh()
}

/// 本机主题包：(显示名, 完整路径)。
fn theme_files() -> Vec<(String, String)> {
    let Some(base) = dirs::data_local_dir() else { return Vec::new() };
    let dir = base.join("Microsoft").join("Windows").join("Themes");
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, String)> = entries.filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("theme")))
        .map(|p| {
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            (name, p.to_string_lossy().to_string())
        })
        .collect();
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

fn current_theme() -> Option<String> {
    reg_string_via(1, SYS_THEMES_KEY, "CurrentTheme")
        .filter(|s| !s.trim().is_empty())
}

/// 应用主题：交给系统主题宿主，它自己写当前主题与配色。
fn theme_apply(path: &str) -> Result<(), String> {
    if !std::path::Path::new(path).exists() { return Err("主题文件已不存在".into()); }
    open::that(path).map_err(|e| e.to_string())?;
    broadcast_setting_change("ImmersiveColorSet");
    Ok(())
}

// ---- 锁屏 / 开始 / 系统任务栏 ----

fn cdm_dword(name: &str) -> Option<u32> {
    reg_dword(1, SYS_CDM, name)
}

/// 锁屏画报缓存的图片数：系统把图片投放到这个包的 Assets 目录。
fn lockscreen_assets() -> usize {
    let Some(base) = dirs::data_local_dir() else { return 0 };
    let dir = base.join("Packages")
        .join("Microsoft.Windows.ContentDeliveryManager_cw5n1h2txyewy")
        .join("LocalState").join("Assets");
    std::fs::read_dir(dir).map(|e| e.filter_map(|x| x.ok()).count()).unwrap_or(0)
}

/// `StuckRects3\Settings` 是 12 字节头 + 每边标志，第 9 字节 bit0 是自动隐藏。
fn system_taskbar_autohide() -> Option<bool> {
    let blob = reg_bin(1, SYS_STUCK_RECTS, "Settings")?;
    blob.get(8).map(|b| b & 1 != 0)
}

#[cfg(windows)]
fn reg_bin(which: u8, sub: &str, name: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_BINARY};
    let sub = wide(sub);
    let name = wide(name);
    let mut len = 0u32;
    let rc = unsafe {
        RegGetValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), RRF_RT_REG_BINARY,
                     std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
    };
    if rc != 0 || len == 0 || len > 4096 { return None; }
    let mut buf = vec![0u8; len as usize];
    let rc = unsafe {
        RegGetValueW(hive_key(which), sub.as_ptr(), name.as_ptr(), RRF_RT_REG_BINARY,
                     std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    (rc == 0).then(|| buf)
}

#[cfg(not(windows))]
fn reg_bin(_which: u8, _sub: &str, _name: &str) -> Option<Vec<u8>> { None }

// ---- 以太网 ----

struct NicRow { desc: String, ip: String, mac: String, link: u64, up: bool }

#[cfg(windows)]
fn nic_rows() -> Result<Vec<NicRow>, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersInfo, IP_ADAPTER_INFO};
    let mut size = 0u32;
    unsafe { GetAdaptersInfo(std::ptr::null_mut(), &mut size) };
    if size == 0 { return Err("系统没有报告网络适配器".into()); }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe { GetAdaptersInfo(buf.as_mut_ptr().cast(), &mut size) };
    if rc != 0 { return Err(format!("网卡枚举失败：{}", win_err(rc))); }
    let snapshot = crate::sysmon::snapshot();
    let mut out = Vec::new();
    let mut node = buf.as_ptr() as *const IP_ADAPTER_INFO;
    while !node.is_null() {
        let info = unsafe { &*node };
        let desc = cstr_i8(&info.Description);
        let ip = cstr_i8(&info.IpAddressList.IpAddress.String);
        let mac = info.Address[..(info.AddressLength as usize).min(8)]
            .iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
        // 链路速率与连接状态在 sysmon 快照里，同一块网卡按描述对应。
        let live = snapshot.as_ref().and_then(|s| s.nics.iter()
            .find(|n| n.description == desc || n.name == desc));
        let has_ip = !ip.is_empty();
        out.push(NicRow {
            desc: if desc.is_empty() { format!("适配器 {}", info.Index) } else { desc },
            ip: if has_ip { ip } else { "无 IPv4 地址".to_string() },
            mac: if mac.is_empty() { "不可用".to_string() } else { mac },
            link: live.map(|n| n.link_bps).unwrap_or(0),
            up: live.map(|n| n.status == "已连接").unwrap_or(has_ip),
        });
        node = info.Next;
        if out.len() >= LIST_MAX { break; }
    }
    if out.is_empty() { return Err("网卡列表为空".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn nic_rows() -> Result<Vec<NicRow>, String> { Err("仅 Windows 支持网卡枚举".into()) }

fn speed_label(bps: u64) -> String {
    if bps == 0 { return "速率不可用".to_string(); }
    if bps >= 1_000_000_000 { format!("{} Gbps", (bps as f64 / 1e9 * 10.0).round() / 10.0) }
    else { format!("{} Mbps", (bps as f64 / 1e6).round() as u64) }
}

// ---- VPN ----

/// 已拨通的连接句柄，挂断时要用同一份句柄。
static VPN_CONNS: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
fn vpn_entries() -> Result<Vec<String>, String> {
    use windows_sys::Win32::NetworkManagement::Rras::{RasEnumEntriesW, RASENTRYNAMEW};
    let mut size = 0u32;
    let mut count = 0u32;
    let mut probe = RASENTRYNAMEW { dwSize: std::mem::size_of::<RASENTRYNAMEW>() as u32,
        szEntryName: [0; 257], dwFlags: 0, szPhonebookPath: [0; 261] };
    unsafe {
        RasEnumEntriesW(std::ptr::null(), std::ptr::null(), &mut probe, &mut size, &mut count);
    }
    if size == 0 || count == 0 { return Err("系统里没有已配置的拨号或 VPN 连接".into()); }
    let n = (size as usize / std::mem::size_of::<RASENTRYNAMEW>()).max(1);
    let mut buf = vec![probe; n];
    for slot in buf.iter_mut() { slot.dwSize = std::mem::size_of::<RASENTRYNAMEW>() as u32; }
    let rc = unsafe {
        RasEnumEntriesW(std::ptr::null(), std::ptr::null(), buf.as_mut_ptr(), &mut size, &mut count)
    };
    if rc != 0 { return Err(format!("连接枚举失败：{}", win_err(rc))); }
    let mut out: Vec<String> = buf.iter().take(count as usize)
        .map(|e| utf16z(&e.szEntryName)).filter(|s| !s.is_empty()).collect();
    out.dedup();
    if out.is_empty() { return Err("连接名称为空".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn vpn_entries() -> Result<Vec<String>, String> { Err("仅 Windows 支持拨号连接".into()) }

/// 拨号会阻塞到连接结果，放在工作线程里跑，界面不跟着卡。
fn vpn_dial(entry: &str) -> Result<(), String> {
    let name = entry.to_owned();
    std::thread::Builder::new()
        .name("zenfile-vpn-dial".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            match vpn_dial_blocking(&name) {
                Ok(conn) => {
                    if let Ok(mut g) = VPN_CONNS.lock() { g.push((name.clone(), conn)); }
                    crate::notify::push(format!("{name} 已连接"), false);
                }
                Err(e) => crate::notify::push(format!("{name}：{e}"), true),
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn vpn_dial_blocking(entry: &str) -> Result<usize, String> {
    use windows_sys::Win32::NetworkManagement::Rras::{RasDialW, HRASCONN, RASDIALPARAMSW};
    let mut params: RASDIALPARAMSW = unsafe { std::mem::zeroed() };
    params.dwSize = std::mem::size_of::<RASDIALPARAMSW>() as u32;
    for (i, c) in entry.encode_utf16().take(256).enumerate() { params.szEntryName[i] = c; }
    let mut conn: HRASCONN = std::ptr::null_mut();
    let rc = unsafe {
        RasDialW(std::ptr::null(), std::ptr::null(), &params, 0, std::ptr::null(), &mut conn)
    };
    if rc != 0 { return Err(format!("拨号失败：{}", win_err(rc))); }
    Ok(conn as usize)
}

#[cfg(not(windows))]
fn vpn_dial_blocking(_entry: &str) -> Result<usize, String> {
    Err("仅 Windows 支持拨号".into())
}

#[cfg(windows)]
fn vpn_hang_up(entry: &str) -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::Rras::RasHangUpW;
    let conn = {
        let Ok(mut g) = VPN_CONNS.lock() else { return Err("连接表不可读".into()); };
        let Some(pos) = g.iter().position(|(name, _)| name == entry) else {
            return Err("当前进程没有拨通这个连接".into());
        };
        g.remove(pos).1
    };
    let rc = unsafe { RasHangUpW(conn as *mut std::ffi::c_void) };
    if rc != 0 { return Err(format!("挂断失败：{}", win_err(rc))); }
    Ok(())
}

#[cfg(not(windows))]
fn vpn_hang_up(_entry: &str) -> Result<(), String> { Err("仅 Windows 支持挂断".into()) }

fn vpn_connected(entry: &str) -> bool {
    VPN_CONNS.lock().map(|g| g.iter().any(|(name, _)| name == entry)).unwrap_or(false)
}

// ---- 代理 ----

#[cfg(windows)]
fn proxy_refresh() -> Result<(), String> {
    use windows_sys::Win32::Networking::WinInet::{InternetSetOptionW,
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED};
    for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
        let ok = unsafe {
            InternetSetOptionW(std::ptr::null(), option, std::ptr::null(), 0)
        };
        if ok == 0 { return Err(win_err(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        })); }
    }
    Ok(())
}

#[cfg(not(windows))]
fn proxy_refresh() -> Result<(), String> { Err("仅 Windows 支持代理刷新".into()) }

// ---- 打印机 ----

#[cfg(windows)]
fn printer_list() -> Result<Vec<String>, String> {
    use windows_sys::Win32::Graphics::Printing::{EnumPrintersW, PRINTER_ENUM_CONNECTIONS,
        PRINTER_ENUM_LOCAL, PRINTER_INFO_4W};
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut need = 0u32;
    let mut got = 0u32;
    unsafe {
        EnumPrintersW(flags, std::ptr::null(), 4, std::ptr::null_mut(), 0, &mut need, &mut got);
    }
    if need == 0 { return Err("系统里没有已安装的打印机".into()); }
    let mut buf = vec![0u8; need as usize];
    let ok = unsafe {
        EnumPrintersW(flags, std::ptr::null(), 4, buf.as_mut_ptr(), need, &mut need, &mut got)
    };
    if ok == 0 { return Err(format!("打印机枚举失败：{}", win_err(unsafe {
        windows_sys::Win32::Foundation::GetLastError()
    }))); }
    let items = unsafe {
        std::slice::from_raw_parts(buf.as_ptr() as *const PRINTER_INFO_4W, got as usize)
    };
    let out: Vec<String> = items.iter().map(|p| cstr_u16(p.pPrinterName))
        .filter(|s| !s.is_empty()).collect();
    if out.is_empty() { return Err("打印机列表为空".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn printer_list() -> Result<Vec<String>, String> { Err("仅 Windows 支持打印机枚举".into()) }

#[cfg(windows)]
fn default_printer() -> Option<String> {
    use windows_sys::Win32::Graphics::Printing::GetDefaultPrinterW;
    let mut len = 0u32;
    unsafe { GetDefaultPrinterW(std::ptr::null_mut(), &mut len) };
    if len == 0 { return None; }
    let mut buf = vec![0u16; len as usize];
    let ok = unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| utf16z(&buf))
}

#[cfg(not(windows))]
fn default_printer() -> Option<String> { None }

#[cfg(windows)]
fn printer_set_default(name: &str) -> Result<(), String> {
    use windows_sys::Win32::Graphics::Printing::SetDefaultPrinterW;
    let text = wide(name);
    if unsafe { SetDefaultPrinterW(text.as_ptr()) } == 0 {
        return Err(win_err(unsafe { windows_sys::Win32::Foundation::GetLastError() }));
    }
    broadcast_setting_change("WindowsPrinter");
    Ok(())
}

#[cfg(not(windows))]
fn printer_set_default(_name: &str) -> Result<(), String> {
    Err("仅 Windows 支持设置默认打印机".into())
}

// ---- 摄像头（imaging 类设备） ----

#[cfg(windows)]
fn imaging_devices() -> Result<Vec<String>, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_DEVICEDESC,
        SPDRP_FRIENDLYNAME};
    // {ca3e7ab9-b4c3-4ae6-8251-579ef933890f} 是系统的 Image 设备类。
    const IMAGE_CLASS: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0xca3e7ab9_b4c3_4ae6_8251_579ef933890f);
    let set = unsafe {
        SetupDiGetClassDevsW(&IMAGE_CLASS, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT)
    };
    if set == -1 || set == 0 { return Err("imaging 设备类枚举失败".into()); }
    let mut out = Vec::new();
    let mut i = 0u32;
    while out.len() < LIST_MAX {
        let mut dev: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut dev) } == 0 { break; }
        i += 1;
        let mut buf = [0u8; 512];
        let mut got = unsafe {
            SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_FRIENDLYNAME,
                std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut())
        };
        if got == 0 {
            got = unsafe {
                SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_DEVICEDESC,
                    std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32,
                    std::ptr::null_mut())
            };
        }
        if got == 0 { continue; }
        let words = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u16, buf.len() / 2) };
        let name = utf16z(words);
        if !name.is_empty() { out.push(name); }
    }
    unsafe { SetupDiDestroyDeviceInfoList(set) };
    if out.is_empty() { return Err("系统没有报告摄像头硬件".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn imaging_devices() -> Result<Vec<String>, String> { Err("仅 Windows 支持设备枚举".into()) }

// ---- USB ----

#[cfg(windows)]
fn usb_devices() -> Result<Vec<(String, String)>, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_IDW, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT,
        SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME};
    let enumerator = wide("USB");
    let set = unsafe {
        SetupDiGetClassDevsW(std::ptr::null(), enumerator.as_ptr(), std::ptr::null_mut(),
                             DIGCF_PRESENT | DIGCF_ALLCLASSES)
    };
    if set == -1 || set == 0 { return Err("USB 枚举器不可用".into()); }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0u32;
    while out.len() < LIST_MAX {
        let mut dev: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut dev) } == 0 { break; }
        i += 1;
        let mut id = [0u16; 256];
        let rc = unsafe { CM_Get_Device_IDW(dev.DevInst, id.as_mut_ptr(), id.len() as u32, 0) };
        if rc != 0 { continue; }
        let instance = utf16z(&id);
        let mut buf = [0u8; 512];
        let mut got = unsafe {
            SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_FRIENDLYNAME,
                std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut())
        };
        if got == 0 {
            got = unsafe {
                SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_DEVICEDESC,
                    std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32,
                    std::ptr::null_mut())
            };
        }
        let name = if got == 0 {
            instance.split('\\').nth(1).unwrap_or(&instance).to_string()
        } else {
            let words = unsafe {
                std::slice::from_raw_parts(buf.as_ptr() as *const u16, buf.len() / 2)
            };
            utf16z(words)
        };
        if !instance.is_empty() { out.push((name, instance)); }
    }
    unsafe { SetupDiDestroyDeviceInfoList(set) };
    if out.is_empty() { return Err("没有可弹出的 USB 设备".into()); }
    Ok(out)
}

#[cfg(not(windows))]
fn usb_devices() -> Result<Vec<(String, String)>, String> { Err("仅 Windows 支持 USB 枚举".into()) }

#[cfg(windows)]
fn usb_eject(instance: &str) -> Result<(), String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Locate_DevNodeW, CM_Request_Device_EjectW, CM_LOCATE_DEVNODE_NORMAL};
    let id = wide(instance);
    let mut node = 0u32;
    let rc = unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    if rc != 0 { return Err(format!("定位设备失败：代码 {rc}")); }
    let rc = unsafe {
        CM_Request_Device_EjectW(node, std::ptr::null_mut(), std::ptr::null_mut(), 0, 0)
    };
    if rc != 0 { return Err(format!("设备拒绝弹出：代码 {rc}")); }
    Ok(())
}

#[cfg(not(windows))]
fn usb_eject(_instance: &str) -> Result<(), String> { Err("仅 Windows 支持设备弹出".into()) }

// ---- 应用和功能 ----

struct AppRow { name: String, version: String, size: String, cmd: String }

/// 三个卸载登记位置：64 位、32 位与当前用户。
const UNINSTALL_ROOTS: [(u8, &str); 3] = [
    (0, "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    (0, "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    (1, "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
];

fn uninstall_entries() -> Result<Vec<AppRow>, String> {
    let mut out: Vec<AppRow> = Vec::new();
    for (hive, root) in UNINSTALL_ROOTS {
        for sub in reg_subkeys(hive, root) {
            let key = format!("{root}\\{sub}");
            // SystemComponent=1 是系统组件，Windows 设置也不列出来。
            if reg_dword(hive, &key, "SystemComponent").is_some_and(|v| v != 0) { continue; }
            if reg_string_via(hive, &key, "ParentKeyName").is_some_and(|s| !s.is_empty()) {
                continue;
            }
            let Some(name) = reg_string_via(hive, &key, "DisplayName")
                .filter(|s| !s.trim().is_empty()) else { continue };
            let cmd = reg_string_via(hive, &key, "UninstallString").unwrap_or_default();
            let version = reg_string_via(hive, &key, "DisplayVersion").unwrap_or_default();
            let size = reg_dword(hive, &key, "EstimatedSize")
                .map(|kb| format!("{:.1} MB", kb as f64 / 1024.0))
                .unwrap_or_else(|| "大小不可用".to_string());
            out.push(AppRow { name, version, size, cmd });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.dedup_by(|a, b| a.name == b.name && a.version == b.version);
    if out.is_empty() { return Err("卸载登记表里没有可读条目".into()); }
    Ok(out)
}

/// 卸载命令行原样交给 cmd：MSI 与自带卸载器都接受同一条字符串。
fn app_uninstall(cmd: &str) -> Result<(), String> {
    let cmd = cmd.trim();
    if cmd.is_empty() { return Err("该条目没有登记卸载命令".into()); }
    std::process::Command::new("cmd")
        .args(["/c", cmd])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动卸载程序失败：{e}"))
}

// ---- 可选功能（WMI Win32_OptionalFeature，只读） ----

#[cfg(windows)]
fn optional_features() -> Result<Vec<(String, u32)>, String> {
    use windows::core::{BSTR, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
        CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE};
    use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
    use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_I4};
    use windows::Win32::System::Wmi::{IWbemClassObject, IWbemLocator, WbemLocator,
        WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE,
        WBEM_INFINITE};
    let mut out: Vec<(String, u32)> = Vec::new();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = hr.is_ok();
        let result = (|| -> Result<(), String> {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WMI 初始化失败：{e}"))?;
            let services = locator.ConnectServer(
                &BSTR::from("ROOT\\CIMV2"), &BSTR::new(), &BSTR::new(), &BSTR::new(),
                0, &BSTR::new(), None)
                .map_err(|e| format!("WMI 连接失败：{e}"))?;
            // 提供程序按调用者的模拟级别鉴权，默认级别会被拒（0x80041003）。
            CoSetProxyBlanket(&services, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None,
                              RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None,
                              EOLE_AUTHENTICATION_CAPABILITIES(0))
                .map_err(|e| format!("WMI 权限设置失败：{e}"))?;
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
            let rows = services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT Name, InstallState FROM Win32_OptionalFeature"),
                flags, None)
                .map_err(|e| format!("WMI 查询失败：{e}"))?;
            loop {
                let mut batch: [Option<IWbemClassObject>; 8] = Default::default();
                let mut got = 0u32;
                let _ = rows.Next(WBEM_INFINITE as i32, &mut batch, &mut got);
                if got == 0 { break; }
                for object in batch.iter().take(got as usize).flatten() {
                    let mut name = VARIANT::default();
                    let mut state = VARIANT::default();
                    if object.Get(&HSTRING::from("Name"), 0, &mut name, None, None).is_err() {
                        continue;
                    }
                    let _ = object.Get(&HSTRING::from("InstallState"), 0, &mut state, None, None);
                    let text = if name.Anonymous.Anonymous.vt == VT_BSTR {
                        name.Anonymous.Anonymous.Anonymous.bstrVal.to_string()
                    } else { String::new() };
                    let code = if state.Anonymous.Anonymous.vt == VT_I4 {
                        state.Anonymous.Anonymous.Anonymous.lVal as u32
                    } else { 0 };
                    if !text.is_empty() { out.push((text, code)); }
                }
            }
            Ok(())
        })();
        if uninit { CoUninitialize(); }
        result?;
    }
    if out.is_empty() { return Err("系统没有报告可选功能".into()); }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok(out)
}

#[cfg(not(windows))]
fn optional_features() -> Result<Vec<(String, u32)>, String> {
    Err("仅 Windows 支持可选功能查询".into())
}

fn optional_state_label(code: u32) -> &'static str {
    match code {
        1 => "已启用",
        2 => "已禁用",
        3 => "未安装",
        4 => "未知",
        _ => "状态不可用",
    }
}

// ---- 账户 ----

#[cfg(windows)]
#[link(name = "secur32")]
extern "system" {
    fn GetUserNameExW(format: u32, buf: *mut u16, len: *mut u32) -> u8;
}

/// 显示名（`NameDisplay`）。账户没设显示名时退回空串。
#[cfg(windows)]
fn user_display_name() -> Option<String> {
    const NAME_DISPLAY: u32 = 3;
    let mut len = 0u32;
    unsafe { GetUserNameExW(NAME_DISPLAY, std::ptr::null_mut(), &mut len) };
    if len == 0 { return None; }
    let mut buf = vec![0u16; len as usize];
    if unsafe { GetUserNameExW(NAME_DISPLAY, buf.as_mut_ptr(), &mut len) } == 0 { return None; }
    let name = utf16z(&buf);
    (!name.is_empty()).then_some(name)
}

#[cfg(not(windows))]
fn user_display_name() -> Option<String> { None }

/// 域 / 工作组：(名称, 归属类型)。
#[cfg(windows)]
fn join_info() -> Option<(String, String)> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetGetJoinInformation, NetSetupDomainName, NetSetupWorkgroupName};
    let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
    let mut kind = 0i32;
    let rc = unsafe { NetGetJoinInformation(std::ptr::null(), &mut buf, &mut kind) };
    if rc != 0 { return None; }
    let name = cstr_u16(buf);
    unsafe { NetApiBufferFree(buf.cast()) };
    let label = if kind == NetSetupDomainName { "域" }
        else if kind == NetSetupWorkgroupName { "工作组" } else { "未加入" };
    Some((name, label.to_string()))
}

#[cfg(not(windows))]
fn join_info() -> Option<(String, String)> { None }

/// 当前账户是否在本机管理员组里。
#[cfg(windows)]
fn account_is_admin() -> Option<bool> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetUserGetLocalGroups, LOCALGROUP_USERS_INFO_0};
    const MAX_PREFERRED_LENGTH: u32 = u32::MAX;
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    if unsafe { GetUserNameW(name.as_mut_ptr(), &mut len) } == 0 { return None; }
    let user = wide(&utf16z(&name));
    let mut buf: *mut u8 = std::ptr::null_mut();
    let mut read = 0u32;
    let mut total = 0u32;
    let rc = unsafe {
        NetUserGetLocalGroups(std::ptr::null(), user.as_ptr(), 0, 0, &mut buf,
                              MAX_PREFERRED_LENGTH, &mut read, &mut total)
    };
    if rc != 0 { return None; }
    let items = unsafe {
        std::slice::from_raw_parts(buf as *const LOCALGROUP_USERS_INFO_0, read as usize)
    };
    let admin = items.iter().any(|g| cstr_u16(g.lgrui0_name).contains("Administrators"));
    unsafe { NetApiBufferFree(buf.cast()) };
    Some(admin)
}

#[cfg(not(windows))]
fn account_is_admin() -> Option<bool> { None }

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetUserNameW(buf: *mut u16, len: *mut u32) -> i32;
}

/// 账户头像：系统把每个用户的头像路径登记在这个键下。
fn account_picture() -> Option<String> {
    const ROOT: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AccountPicture\\Users";
    for sid in reg_subkeys(0, ROOT) {
        for value in ["Image192", "Image96", "Image48", "Image32"] {
            let path = reg_string_via(0, &format!("{ROOT}\\{sid}"), value).unwrap_or_default();
            if std::path::Path::new(&path).exists() { return Some(path); }
        }
    }
    None
}

/// 本地用户：(名称, 是否在管理员组)。
#[cfg(windows)]
fn local_users() -> Result<Vec<(String, bool)>, String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetUserEnum, USER_INFO_1, FILTER_NORMAL_ACCOUNT};
    const MAX_PREFERRED_LENGTH: u32 = u32::MAX;
    let mut buf: *mut u8 = std::ptr::null_mut();
    let mut read = 0u32;
    let mut total = 0u32;
    let mut resume = 0u32;
    let rc = unsafe {
        NetUserEnum(std::ptr::null(), 1, FILTER_NORMAL_ACCOUNT, &mut buf, MAX_PREFERRED_LENGTH,
                    &mut read, &mut total, &mut resume)
    };
    if rc != 0 { return Err(format!("本地用户枚举失败：{}", win_err(rc))); }
    let items = unsafe { std::slice::from_raw_parts(buf as *const USER_INFO_1, read as usize) };
    let admins = admin_members();
    let out: Vec<(String, bool)> = items.iter()
        .map(|u| {
            let name = cstr_u16(u.usri1_name);
            let admin = admins.iter().any(|a| a.eq_ignore_ascii_case(&name));
            (name, admin)
        })
        .filter(|(n, _)| !n.is_empty())
        .collect();
    unsafe { NetApiBufferFree(buf.cast()) };
    if out.is_empty() { return Err("没有本地用户".into()); }
    Ok(out)
}

#[cfg(windows)]
fn admin_members() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetLocalGroupGetMembers, LOCALGROUP_MEMBERS_INFO_3};
    const MAX_PREFERRED_LENGTH: u32 = u32::MAX;
    let group = wide("Administrators");
    let mut buf: *mut u8 = std::ptr::null_mut();
    let mut read = 0u32;
    let mut total = 0u32;
    let rc = unsafe {
        NetLocalGroupGetMembers(std::ptr::null(), group.as_ptr(), 3, &mut buf,
                                MAX_PREFERRED_LENGTH, &mut read, &mut total, std::ptr::null_mut())
    };
    if rc != 0 { return Vec::new(); }
    let items = unsafe {
        std::slice::from_raw_parts(buf as *const LOCALGROUP_MEMBERS_INFO_3, read as usize)
    };
    let out: Vec<String> = items.iter()
        .map(|m| cstr_u16(m.lgrmi3_domainandname).rsplit('\\').next()
            .unwrap_or_default().to_string())
        .filter(|s| !s.is_empty()).collect();
    unsafe { NetApiBufferFree(buf.cast()) };
    out
}

#[cfg(not(windows))]
fn local_users() -> Result<Vec<(String, bool)>, String> { Err("仅 Windows 支持本地用户枚举".into()) }

/// 已装的 OneCore 语音包数。
fn speech_voice_count() -> usize {
    reg_subkeys(0, "SOFTWARE\\Microsoft\\Speech_OneCore\\Voices\\Tokens").len()
}

// ---- 十八个子页的正文 ----

fn display_adv_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let now = display_mode();
    let modes = display_modes();
    let current = now.map(|m| format!("{}×{} @ {} Hz", m.0, m.1, m.2))
        .unwrap_or_else(|| "不可用".into());
    let count = modes.as_ref().map(|m| format!("{} 种", m.len()))
        .unwrap_or_else(|_| "不可用".into());
    let mut g = SetGroup::fixed("显示模式", "主显示器的实时模式", I::Desktop, vec![
        info_row(I::Grid, "当前模式", "EnumDisplaySettingsExW 读到的主屏模式", current),
        info_row(I::AppsList, "可选模式", "按 32 位色深枚举出的分辨率与刷新率组合", count),
        info_row(I::Color, "色深", "当前模式的每像素位数",
                 display_depth().map(|d| format!("{d} 位"))
                     .unwrap_or_else(|| "不可用".into())),
        info_row(I::Desktop, "显示适配器", "EnumDisplayDevicesW 读到的适配器名",
                 display_adapter().unwrap_or_else(|| "不可用".into())),
        SetRow::Pick { icon: I::Refresh, label: "切换显示模式",
            desc: "选中即调用 ChangeDisplaySettingsExW，写入当前用户配置", ctl: SysPick::DisplayMode },
    ]);
    if let Err(e) = modes { g = with_note(g, "模式枚举", &e); }
    vec![g]
}

/// 数据源读不到时把原因写进页面，不画假值。
fn with_note(mut group: SetGroup, label: &str, reason: &str) -> SetGroup {
    group.rows.push(info_row(MonoIcon::Info, label, "读取失败原因", reason.to_string()));
    group
}

fn storage_sense_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![SetGroup::fixed("存储感知", "自动释放磁盘空间的四个开关与频率", I::HardDrive, vec![
        SetRow::Flag { icon: I::Options, label: "存储感知总开关",
            desc: "StoragePolicy 的 01 值", ctl: SysFlag::SenseEnabled },
        SetRow::Pick { icon: I::Clock, label: "运行频率",
            desc: "StoragePolicy 的 256 值", ctl: SysPick::SenseFrequency },
        SetRow::Flag { icon: I::Document, label: "清理临时文件",
            desc: "StoragePolicy 的 04 值", ctl: SysFlag::SenseTemp },
        SetRow::Flag { icon: I::Delete, label: "清空回收站",
            desc: "StoragePolicy 的 08 值", ctl: SysFlag::SenseRecycle },
        SetRow::Flag { icon: I::FolderOpen, label: "清理下载文件夹",
            desc: "StoragePolicy 的 32 值", ctl: SysFlag::SenseDownloads },
        SetRow::Flag { icon: I::Alert, label: "清理提醒",
            desc: "StoragePolicy 的 2048 值", ctl: SysFlag::SenseNotify },
    ])]
}

fn wallpaper_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    wallpaper_pick_poll();
    let path = wallpaper_path();
    let shown = if path.trim().is_empty() { "纯色桌面".to_string() } else { path };
    let style = reg_text_num(1, SYS_CP_DESKTOP, "WallpaperStyle").unwrap_or(0);
    vec![
        SetGroup::fixed("背景", "桌面图片与本机壁纸设置", I::Image, vec![
            info_row(I::Image, "当前壁纸", "Control Panel\\Desktop 的 Wallpaper 值", shown),
            info_row(I::Image, "填充方式", "WallpaperStyle 与 TileWallpaper 的当前组合",
                     wallpaper_style_label(style).to_string()),
            info_row(I::Color, "纯色背景", "Control Panel\\Colors 的 Background 值",
                     wallpaper_background_color().replace(' ', ",")),
            act_row(I::FolderOpen, "选择壁纸图片".into(),
                    "文件选择器；选中后写注册表并广播 WM_SETTINGCHANGE".into(),
                    "浏览", SysAct::PickWallpaper),
        ]),
        SetGroup::fixed("桌面色彩", "填充方式与纯色桌面", I::Color, vec![
            SetRow::Pick { icon: I::Image, label: "填充方式",
                desc: "写入 WallpaperStyle 后立即重设壁纸", ctl: SysPick::WallpaperStyle },
            act_row(I::Desktop, "使用纯色桌面".into(),
                    "清空壁纸路径，桌面改用背景色".into(), "应用", SysAct::SolidWallpaper),
        ]),
    ]
}

fn theme_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let files = theme_files();
    let current = current_theme().unwrap_or_else(|| "不可用".into());
    let mut rows = vec![
        info_row(I::Color, "当前主题", "Themes 键的 CurrentTheme 值", current),
        info_row(I::NumberRow, "主题包数量", "本机 Themes 目录里的 .theme 文件", 
                 format!("{} 个", files.len())),
    ];
    for (name, path) in files.iter().take(LIST_MAX) {
        rows.push(act_row(I::Image, name.clone(), path.clone(), "应用", 
                          SysAct::ApplyTheme(path.clone())));
    }
    let mut group = SetGroup::fixed("主题", "本机主题包与一键应用", I::Color, rows);
    if files.is_empty() {
        group = with_note(group, "主题包", "Themes 目录里没有 .theme 文件");
    }
    vec![group]
}

fn lockscreen_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let rotating = cdm_dword("RotatingLockScreenEnabled")
        .map(|v| if v != 0 { "开启" } else { "关闭" }.to_string());
    let overlay = cdm_dword("RotatingLockScreenOverlayEnabled")
        .map(|v| if v != 0 { "开启" } else { "关闭" }.to_string());
    let assets = lockscreen_assets();
    vec![SetGroup::fixed("锁屏界面", "轮换设置与画报缓存（只读）", I::LockClosed, vec![
        info_row(I::Image, "轮换壁纸", "ContentDeliveryManager 的 RotatingLockScreenEnabled",
                 rotating.unwrap_or_else(|| "不可用".into())),
        info_row(I::Spark, "覆盖层动画", "ContentDeliveryManager 的 RotatingLockScreenOverlayEnabled",
                 overlay.unwrap_or_else(|| "不可用".into())),
        info_row(I::HardDrive, "画报缓存", "ContentDeliveryManager 包的 Assets 目录图片数",
                 if assets == 0 { "不可用".into() } else { format!("{assets} 张") }),
        info_row(I::LockClosed, "写入限制", "锁屏轮换由 Shell 内部状态机维护，无公开写入接口",
                 "只读".into()),
    ])]
}

fn start_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![SetGroup::fixed("开始菜单", "最近文档、推荐内容与账户提醒", I::Apps, vec![
        SetRow::Flag { icon: I::History, label: "显示最近打开的文档",
            desc: "Explorer\\Advanced 的 Start_TrackDocs", ctl: SysFlag::StartTrackDocs },
        SetRow::Flag { icon: I::Star, label: "显示推荐内容",
            desc: "Explorer\\Advanced 的 Start_IrisRecommendations",
            ctl: SysFlag::StartIris },
        SetRow::Flag { icon: I::Person, label: "显示账户提醒",
            desc: "Explorer\\Advanced 的 Start_AccountNotifications",
            ctl: SysFlag::StartAccount },
        info_row(I::Info, "生效方式", "写入当前用户注册表并广播，资源管理器下次刷新即生效",
                 "即时".into()),
    ])]
}

fn system_taskbar_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let autohide = system_taskbar_autohide()
        .map(|v| if v { "自动隐藏" } else { "常驻" }.to_string());
    vec![
        SetGroup::fixed("系统任务栏", "Windows 任务栏的显示开关", I::Desktop, vec![
            SetRow::Flag { icon: I::Grid, label: "使用小图标",
                desc: "Explorer\\Advanced 的 TaskbarSmallIcons", ctl: SysFlag::TaskbarSmallIcons },
            SetRow::Flag { icon: I::Square, label: "显示任务视图按钮",
                desc: "Explorer\\Advanced 的 ShowTaskViewButton", ctl: SysFlag::TaskbarView },
            SetRow::Flag { icon: I::Apps, label: "小组件按钮",
                desc: "Explorer\\Advanced 的 TaskbarDa", ctl: SysFlag::TaskbarWidgets },
            SetRow::Flag { icon: I::People, label: "聊天按钮",
                desc: "Explorer\\Advanced 的 TaskbarMn", ctl: SysFlag::TaskbarChat },
            info_row(I::EyeOff, "自动隐藏", "StuckRects3 的 Settings 二进制第 9 字节",
                     autohide.unwrap_or_else(|| "不可用".into())),
            info_row(I::Info, "生效方式", "改动写入注册表，任务栏需重启资源管理器后刷新",
                     "需重启 explorer".into()),
        ]),
        SetGroup::fixed("ZenFile 任务栏", "自绘任务栏与系统任务栏互不影响", I::Grid, vec![
            info_row(I::View, "自绘任务栏", "ZenFile 任务栏的布局与显隐在自己的分类里设置",
                     "即时生效".into()),
            info_row(I::EyeOff, "系统任务栏", "自绘任务栏运行时隐藏系统任务栏，退出后恢复",
                     "自动恢复".into()),
        ]),
    ]
}

fn ethernet_groups(ctx: &egui::Context) -> Vec<SetGroup> {
    use MonoIcon as I;
    // 速率来自后台快照：催一次采样，采不到就稍后重绘，界面不等它。
    crate::sysmon::refresh(false);
    let mut rows = Vec::new();
    let mut pending = false;
    match nic_rows() {
        Ok(list) => {
            rows.push(info_row(I::NumberRow, "适配器数量", "GetAdaptersInfo 报告的网卡数",
                               format!("{} 个", list.len())));
            for nic in list {
                if nic.up && nic.link == 0 { pending = true; }
                rows.push(info_row(I::Link, &nic.desc,
                                   &format!("IPv4 {} · MAC {}", nic.ip, nic.mac),
                                   if nic.up { speed_label(nic.link) } else { "已断开".into() }));
            }
        }
        Err(e) => rows.push(info_row(I::Link, "网卡列表", "读取失败原因", e)),
    }
    if pending {
        ctx.request_repaint_after(std::time::Duration::from_millis(900));
    }
    vec![SetGroup::fixed("以太网", "本机网卡、IPv4 与链路速率（只读）", I::Link, rows)]
}

fn vpn_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match vpn_entries() {
        Ok(entries) => {
            rows.push(info_row(I::NumberRow, "连接数量", "RasEnumEntriesW 报告的连接名",
                               format!("{} 个", entries.len())));
            for entry in entries.iter().take(LIST_MAX) {
                let dialed = vpn_connected(entry);
                rows.push(act_row(I::Link, entry.clone(),
                    if dialed { "本进程已拨通，可直接挂断".to_string() }
                    else { "RasDialW 拨号，凭据取系统保存的那一份".to_string() },
                    if dialed { "挂断" } else { "连接" },
                    if dialed { SysAct::VpnHangUp(entry.clone()) }
                    else { SysAct::VpnDial(entry.clone()) }));
            }
        }
        Err(e) => rows.push(info_row(I::Link, "连接列表", "读取失败原因", e)),
    }
    vec![SetGroup::fixed("VPN", "已配置连接与拨号状态", I::Shield, rows)]
}

fn proxy_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::fixed("代理", "当前用户的 Internet 代理设置", I::LockClosed, vec![
            SetRow::Flag { icon: I::Globe, label: "使用代理服务器",
                desc: "Internet Settings 的 ProxyEnable", ctl: SysFlag::ProxyEnable },
            SetRow::SysText { icon: I::Link, label: "代理服务器",
                desc: "ProxyServer，形如 127.0.0.1:7890", field: SysText::ProxyServer },
            SetRow::SysText { icon: I::Filter, label: "绕过列表",
                desc: "ProxyOverride，分号分隔", field: SysText::ProxyOverride },
            SetRow::SysText { icon: I::Text, label: "自动配置脚本",
                desc: "AutoConfigURL，PAC 地址", field: SysText::AutoConfigUrl },
            info_row(I::Info, "生效方式", "写入后调用 InternetSetOption 刷新 WinINet 配置缓存",
                     "即时".into()),
        ]),
    ]
}

fn printer_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let current = default_printer().unwrap_or_else(|| "不可用".into());
    let mut rows = vec![
        info_row(I::Print, "默认打印机", "GetDefaultPrinterW 读到的当前默认", current.clone()),
    ];
    match printer_list() {
        Ok(list) => {
            rows.push(info_row(I::NumberRow, "打印机数量", "EnumPrintersW 枚举的本机与连接打印机",
                               format!("{} 台", list.len())));
            for name in list.iter().take(LIST_MAX) {
                rows.push(act_row(I::Print, name.clone(),
                    if *name == current { "当前默认打印机".to_string() }
                    else { "SetDefaultPrinterW 设为默认".to_string() },
                    if *name == current { "已默认" } else { "设为默认" },
                    SysAct::DefaultPrinter(name.clone())));
            }
        }
        Err(e) => rows.push(info_row(I::Print, "打印机列表", "读取失败原因", e)),
    }
    vec![SetGroup::fixed("打印机和扫描仪", "打印机列表与默认打印机", I::Print, rows)]
}

fn imaging_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match imaging_devices() {
        Ok(list) => {
            rows.push(info_row(I::NumberRow, "摄像头数量", "imaging 设备类里在线设备数",
                               format!("{} 个", list.len())));
            for name in list {
                rows.push(info_row(I::Camera, &name, "imaging 设备类 {ca3e7ab9} 的在线设备",
                                   "在线".into()));
            }
        }
        Err(e) => rows.push(info_row(I::Camera, "摄像头列表", "读取失败原因", e)),
    }
    vec![SetGroup::fixed("摄像头", "本机 imaging 类设备（只读）", I::Camera, rows)]
}

fn usb_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match usb_devices() {
        Ok(list) => {
            rows.push(info_row(I::NumberRow, "USB 设备数量", "USB 枚举器里在线设备数",
                               format!("{} 个", list.len())));
            for (name, instance) in list {
                rows.push(act_row(I::PlugConnected, name, instance.clone(), "弹出",
                                  SysAct::EjectUsb(instance)));
            }
        }
        Err(e) => rows.push(info_row(I::PlugConnected, "USB 列表", "读取失败原因", e)),
    }
    vec![SetGroup::fixed("USB", "USB 设备列表与安全弹出", I::PlugConnected, rows)]
}

fn apps_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match uninstall_entries() {
        Ok(list) => {
            rows.push(info_row(I::AppsList, "已登记程序", "三个卸载登记位置里的可卸载条目",
                               format!("{} 个", list.len())));
            for app in list.iter().take(LIST_MAX) {
                let desc = if app.version.is_empty() {
                    app.size.clone()
                } else { format!("{} · {}", app.version, app.size) };
                rows.push(act_row(I::Apps, app.name.clone(), desc,
                                  if app.cmd.is_empty() { "无卸载命令" } else { "卸载" },
                                  SysAct::Uninstall(app.cmd.clone())));
            }
        }
        Err(e) => rows.push(info_row(I::AppsList, "已登记程序", "读取失败原因", e)),
    }
    vec![SetGroup::fixed("应用和功能", "已安装程序列表与卸载", I::Apps, rows)]
}

fn optional_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match optional_features() {
        Ok(list) => {
            let enabled = list.iter().filter(|(_, s)| *s == 1).count();
            rows.push(info_row(I::NumberRow, "可选功能数量", "Win32_OptionalFeature 报告的功能数",
                               format!("{} 个", list.len())));
            rows.push(info_row(I::Checkmark, "已启用", "InstallState = 1 的功能数",
                               format!("{enabled} 个")));
            for (name, state) in list.iter().take(LIST_MAX) {
                rows.push(info_row(I::Puzzle, name, "可选功能名称", optional_state_label(*state)
                    .to_string()));
            }
        }
        Err(e) => rows.push(info_row(I::Puzzle, "可选功能列表", "读取失败原因", e)),
    }
    rows.push(info_row(I::LockClosed, "写入限制",
                       "启用或禁用可选功能要 DISM 在线映像会话，需要管理员权限",
                       "需管理员".into()));
    vec![SetGroup::fixed("可选功能", "本机可选功能清单（只读）", I::Puzzle, rows)]
}

fn yourinfo_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let name = user_display_name()
        .or_else(|| std::env::var("USERNAME").ok())
        .unwrap_or_else(|| "不可用".into());
    let mut rows = vec![
        info_row(I::Person, "账户名称", "GetUserNameExW 的 NameDisplay，缺省退回登录名", name),
    ];
    match join_info() {
        Some((name, kind)) => {
            rows.push(info_row(I::People, "所属", "NetGetJoinInformation 报告的归属",
                               kind.clone()));
            rows.push(info_row(I::Tag, &format!("{kind}名称"),
                               "NetGetJoinInformation 返回的名称", name));
        }
        None => rows.push(info_row(I::People, "所属", "读取失败原因", "不可用".into())),
    }
    rows.push(info_row(I::Shield, "账户类型", "NetUserGetLocalGroups 查管理员组成员",
                       match account_is_admin() {
                           Some(true) => "管理员".into(),
                           Some(false) => "标准用户".into(),
                           None => "不可用".into(),
                       }));
    rows.push(info_row(I::Image, "账户头像", "AccountPicture\\Users 登记的头像文件",
                       account_picture().unwrap_or_else(|| "不可用".into())));
    vec![SetGroup::fixed("账户信息", "当前登录账户的只读信息", I::Person, rows)]
}

fn users_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let mut rows = Vec::new();
    match local_users() {
        Ok(list) => {
            rows.push(info_row(I::NumberRow, "本地用户数量", "NetUserEnum 报告的本地账户数",
                               format!("{} 个", list.len())));
            for (name, admin) in list {
                rows.push(info_row(I::Person, &name, "NetUserEnum 与管理员组成员",
                                   if admin { "管理员".to_string() } else { "标准用户".to_string() }));
            }
        }
        Err(e) => rows.push(info_row(I::People, "本地用户列表", "读取失败原因", e)),
    }
    rows.push(info_row(I::LockClosed, "写入限制", "新建或删除本地账户要管理员权限，本页只读",
                       "只读".into()));
    vec![SetGroup::fixed("其他用户", "本地用户列表与管理员组（只读）", I::People, rows)]
}

fn speech_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![SetGroup::fixed("语音", "在线语音隐私与语音包", I::Mic, vec![
        SetRow::Flag { icon: I::Globe, label: "在线语音识别",
            desc: "Speech_OneCore 的 OnlineSpeechPrivacy\\HasAccepted",
            ctl: SysFlag::SpeechOnline },
        info_row(I::NumberRow, "语音包数量", "OneCore 语音令牌键数量",
                 format!("{} 个", speech_voice_count())),
        info_row(I::Info, "生效方式", "写入当前用户注册表并广播 Speech_OneCore",
                 "即时".into()),
    ])]
}

// ---- 第三批内嵌接管：声音设备 / 无线 / 蓝牙 / 辅助功能 / 位置 / 更新 / 时间 ----

/// 输出设备的一条：名字、是否默认、当前音量与静音状态。
#[derive(Clone, PartialEq, Eq)]
struct AudioDevice { name: String, default: bool, volume: Option<u32>, muted: bool }

fn audio_cache() -> &'static std::sync::Mutex<Option<(Instant, Vec<AudioDevice>)>> {
    static C: std::sync::OnceLock<std::sync::Mutex<Option<(Instant, Vec<AudioDevice>)>>> =
        std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(None))
}

fn audio_cache_clear() {
    if let Ok(mut g) = audio_cache().lock() { *g = None; }
}

/// 枚举要过一遍 COM，两秒内的重复调用直接吃缓存，滑条每一帧都读得起。
fn audio_devices() -> Vec<AudioDevice> {
    let now = Instant::now();
    if let Ok(g) = audio_cache().lock() {
        if let Some((at, list)) = g.as_ref() {
            if now.duration_since(*at) < Duration::from_secs(2) { return list.clone(); }
        }
    }
    let list = audio_devices_now();
    if let Ok(mut g) = audio_cache().lock() { *g = Some((now, list.clone())); }
    list
}

#[cfg(windows)]
fn audio_com() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
}

#[cfg(windows)]
fn audio_enumerator() -> Option<windows::Win32::Media::Audio::IMMDeviceEnumerator> {
    use windows::Win32::Media::Audio::MMDeviceEnumerator;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    audio_com();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
}

/// 端点 id 由 CoTaskMem 分配，读完必须还给系统。
#[cfg(windows)]
fn audio_id_text(dev: &windows::Win32::Media::Audio::IMMDevice) -> String {
    use windows::Win32::System::Com::CoTaskMemFree;
    unsafe {
        let Ok(p) = dev.GetId() else { return String::new(); };
        let text = pwstr_text(p);
        CoTaskMemFree(Some(p.0.cast()));
        text
    }
}

#[cfg(windows)]
fn pwstr_text(p: windows::core::PWSTR) -> String {
    if p.0.is_null() { return String::new(); }
    let mut len = 0usize;
    unsafe { while *p.0.add(len) != 0 && len < 4096 { len += 1; } }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p.0, len) })
}

#[cfg(windows)]
fn audio_default_id() -> String {
    use windows::Win32::Media::Audio::{eConsole, eRender};
    let Some(en) = audio_enumerator() else { return String::new(); };
    unsafe {
        match en.GetDefaultAudioEndpoint(eRender, eConsole) {
            Ok(dev) => audio_id_text(&dev),
            Err(_) => String::new(),
        }
    }
}

#[cfg(windows)]
fn audio_endpoint_state(dev: &windows::Win32::Media::Audio::IMMDevice)
    -> (Option<u32>, bool)
{
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::System::Com::CLSCTX_ALL;
    unsafe {
        let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
            return (None, false);
        };
        let pct = vol.GetMasterVolumeLevelScalar().ok()
            .map(|f| (f * 100.0).round().clamp(0.0, 100.0) as u32);
        let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        (pct, muted)
    }
}

#[cfg(windows)]
fn audio_devices_now() -> Vec<AudioDevice> {
    use windows::Win32::Media::Audio::{eRender, DEVICE_STATE_ACTIVE};
    let mut out = Vec::new();
    let Some(en) = audio_enumerator() else { return out; };
    let default_id = audio_default_id();
    unsafe {
        let Ok(list) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out; };
        let count = list.GetCount().unwrap_or(0).min(16);
        for i in 0..count {
            let Ok(dev) = list.Item(i) else { continue; };
            let id = audio_id_text(&dev);
            let name = audio_device_name(&id).unwrap_or_else(|| format!("输出设备 {}", i + 1));
            let (volume, muted) = audio_endpoint_state(&dev);
            out.push(AudioDevice {
                name, default: !default_id.is_empty() && id == default_id, volume, muted });
        }
    }
    out
}

#[cfg(not(windows))]
fn audio_devices_now() -> Vec<AudioDevice> { Vec::new() }

/// 设备名在 MMDevices 的 Properties 里；取不到就退回枚举序号。
#[cfg(windows)]
fn audio_device_name(id: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let guid = id.rsplit('{').next()?.trim_end_matches('}');
    if guid.is_empty() { return None; }
    let sub = format!("{SYS_MMDEVICES_RENDER}\\{{{guid}}}\\Properties");
    reg_string(HKEY_LOCAL_MACHINE, &sub, "{a45c254e-df1c-4efd-8020-67d146a850e0},14")
        .or_else(|| reg_string(HKEY_LOCAL_MACHINE, &sub,
                               "{a45c254e-df1c-4efd-8020-67d146a850e0},2"))
}

#[cfg(not(windows))]
fn audio_device_name(_id: &str) -> Option<String> { None }

#[cfg(windows)]
fn audio_endpoint(index: u32)
    -> Option<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume>
{
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eRender, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::CLSCTX_ALL;
    let en = audio_enumerator()?;
    unsafe {
        let list = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        let dev = list.Item(index).ok()?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

#[cfg(windows)]
fn audio_set_volume(index: u32, percent: u32) -> Result<(), String> {
    let vol = audio_endpoint(index).ok_or_else(|| "输出设备不可用".to_string())?;
    unsafe { vol.SetMasterVolumeLevelScalar(percent.min(100) as f32 / 100.0,
                                            std::ptr::null()) }
        .map_err(|e| format!("写入音量失败：{e}"))?;
    audio_cache_clear();
    Ok(())
}

#[cfg(not(windows))]
fn audio_set_volume(_index: u32, _percent: u32) -> Result<(), String> {
    Err("仅 Windows 支持音量写入".into())
}

#[cfg(windows)]
fn audio_toggle_mute(index: u32) -> Result<(), String> {
    let vol = audio_endpoint(index).ok_or_else(|| "输出设备不可用".to_string())?;
    let muted = unsafe { vol.GetMute() }.map(|b| b.as_bool()).unwrap_or(false);
    unsafe { vol.SetMute(!muted, std::ptr::null()) }
        .map_err(|e| format!("切换静音失败：{e}"))?;
    audio_cache_clear();
    Ok(())
}

#[cfg(not(windows))]
fn audio_toggle_mute(_index: u32) -> Result<(), String> {
    Err("仅 Windows 支持静音切换".into())
}

/// 滑条的 egui 键要带上设备下标，否则多个设备行会互相抢同一个交互 ID。
fn snap_tag(kind: SnapKind) -> String {
    match kind {
        SnapKind::Brightness => "b".into(),
        SnapKind::Volume => "v".into(),
        SnapKind::Mute => "m".into(),
        SnapKind::DeviceVolume(i) => format!("dv{i}"),
        SnapKind::DeviceMute(i) => format!("dm{i}"),
    }
}

fn sound_device_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let devices = audio_devices();
    if devices.is_empty() {
        return vec![SetGroup::fixed("声音设备", "输出设备与每设备音量", I::Speaker2, vec![
            info_row(I::Speaker2, "输出设备", "IMMDeviceEnumerator 没有返回活动渲染端点",
                     "不可用".into()),
        ])];
    }
    let mut rows = vec![info_row(I::NumberRow, "输出设备数",
        "IMMDeviceEnumerator 枚举到的活动渲染端点",
        format!("{} 个", devices.len()))];
    for (i, dev) in devices.iter().enumerate().take(6) {
        let suffix = if dev.default { " · 默认设备" } else { "" };
        let state = match (dev.volume, dev.muted) {
            (Some(v), true) => format!("{v}% · 已静音"),
            (Some(v), false) => format!("{v}%"),
            (None, _) => "不可用".to_string(),
        };
        rows.push(info_row(I::Speaker2, &format!("{}{suffix}", dev.name),
                           "IAudioEndpointVolume 的主音量", state));
        rows.push(SetRow::Snap { icon: I::Speaker2, label: "设备音量",
            desc: "该输出设备的主音量 0-100", kind: SnapKind::DeviceVolume(i as u32) });
        rows.push(SetRow::Snap { icon: I::SpeakerMute, label: "设备静音",
            desc: "该输出设备的静音开关", kind: SnapKind::DeviceMute(i as u32) });
    }
    rows.push(SetRow::Status { icon: I::LockClosed, label: "切换默认设备", ok: false,
        desc: "默认端点由未公开的 IPolicyConfig 决定".into(),
        value: "系统限制：需要管理员权限".into() });
    vec![SetGroup::fixed("声音设备", "输出设备与每设备音量", I::Speaker2, rows)]
}

/// 可用无线网络的一条：SSID、信号质量、加密与是否已连接。
#[derive(Clone, PartialEq, Eq)]
struct WifiNet { ssid: String, signal: u32, secure: bool, connected: bool }

fn wifi_slot() -> &'static std::sync::Mutex<Option<Vec<WifiNet>>> {
    static S: std::sync::OnceLock<std::sync::Mutex<Option<Vec<WifiNet>>>> =
        std::sync::OnceLock::new();
    S.get_or_init(|| std::sync::Mutex::new(None))
}

fn wifi_slot_clear() {
    if let Ok(mut g) = wifi_slot().lock() { *g = None; }
}

/// 同 SSID 只留信号最强的一条，按信号降序，空 SSID 丢弃。
fn rank_wifi(list: Vec<WifiNet>) -> Vec<WifiNet> {
    let mut out: Vec<WifiNet> = Vec::with_capacity(list.len());
    for net in list {
        if net.ssid.is_empty() { continue; }
        match out.iter_mut().find(|o| o.ssid == net.ssid) {
            Some(o) => {
                o.connected |= net.connected;
                o.secure |= net.secure;
                if net.signal > o.signal { o.signal = net.signal; }
            }
            None => out.push(net),
        }
    }
    out.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.ssid.cmp(&b.ssid)));
    out
}

/// 枚举会触发一次扫描，只能在后台线程里跑；绘制线程只读快照。
fn wifi_worker() {
    static STARTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-set-wifi".into()).spawn(|| loop {
        let list = wifi_scan();
        if let Ok(mut g) = wifi_slot().lock() { *g = Some(list); }
        std::thread::sleep(Duration::from_millis(4_000));
    });
}

fn wifi_snapshot() -> Vec<WifiNet> {
    wifi_worker();
    wifi_slot().lock().ok().and_then(|g| g.clone()).unwrap_or_default()
}

#[cfg(windows)]
fn wifi_scan() -> Vec<WifiNet> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList,
        WlanOpenHandle, WLAN_AVAILABLE_NETWORK_CONNECTED,
        WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES, WLAN_INTERFACE_INFO_LIST,
    };
    let mut out = Vec::new();
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 { return out; }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            for info in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
                let mut nets = std::ptr::null_mut();
                if WlanGetAvailableNetworkList(handle, &info.InterfaceGuid,
                    WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES,
                    std::ptr::null(), &mut nets) != 0 || nets.is_null() { continue; }
                let count = (*nets).dwNumberOfItems as usize;
                for row in std::slice::from_raw_parts((*nets).Network.as_ptr(), count) {
                    let len = (row.dot11Ssid.uSSIDLength as usize)
                        .min(row.dot11Ssid.ucSSID.len());
                    let ssid = String::from_utf8_lossy(&row.dot11Ssid.ucSSID[..len])
                        .trim().to_owned();
                    if ssid.is_empty() { continue; }
                    out.push(WifiNet { ssid, signal: row.wlanSignalQuality.min(100),
                        secure: row.bSecurityEnabled != 0,
                        connected: row.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0 });
                }
                WlanFreeMemory(nets as *const _);
            }
            WlanFreeMemory(list as *const _);
        }
        WlanCloseHandle(handle, std::ptr::null());
    }
    rank_wifi(out)
}

#[cfg(not(windows))]
fn wifi_scan() -> Vec<WifiNet> { Vec::new() }

#[cfg(windows)]
fn wifi_profiles() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetProfileList,
        WlanOpenHandle, WLAN_INTERFACE_INFO_LIST, WLAN_PROFILE_INFO_LIST,
    };
    let mut out = Vec::new();
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 { return out; }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            for info in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
                let mut profiles: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
                if WlanGetProfileList(handle, &info.InterfaceGuid, std::ptr::null(),
                                      &mut profiles) != 0 || profiles.is_null() { continue; }
                let count = (*profiles).dwNumberOfItems as usize;
                for p in std::slice::from_raw_parts((*profiles).ProfileInfo.as_ptr(), count) {
                    let name = utf16z(&p.strProfileName);
                    if !name.is_empty() && !out.contains(&name) { out.push(name); }
                }
                WlanFreeMemory(profiles as *const _);
            }
            WlanFreeMemory(list as *const _);
        }
        WlanCloseHandle(handle, std::ptr::null());
    }
    out
}

#[cfg(not(windows))]
fn wifi_profiles() -> Vec<String> { Vec::new() }

/// 只用已保存的配置连接；没有配置时明确回报，不假装连上。
#[cfg(windows)]
fn wifi_connect(ssid: &str) -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        dot11_BSS_type_infrastructure, wlan_connection_mode_profile, WlanCloseHandle,
        WlanConnect, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
        WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST,
    };
    if !wifi_profiles().iter().any(|p| p == ssid) {
        return Err(format!("{ssid} 没有已保存的配置，本页不能新建"));
    }
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 {
            return Err("无线服务不可用".into());
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0
            || list.is_null() || (*list).dwNumberOfItems == 0 {
            if !list.is_null() { WlanFreeMemory(list as *const _); }
            WlanCloseHandle(handle, std::ptr::null());
            return Err("没有可用的无线网卡".into());
        }
        let guid = (*(*list).InterfaceInfo.as_ptr()).InterfaceGuid;
        WlanFreeMemory(list as *const _);
        let profile = wide(ssid);
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: profile.as_ptr(),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        let rc = WlanConnect(handle, &guid, &params, std::ptr::null());
        WlanCloseHandle(handle, std::ptr::null());
        wifi_slot_clear();
        if rc == 0 { Ok(()) } else { Err(format!("连接请求被拒绝（错误 {rc}）")) }
    }
}

#[cfg(not(windows))]
fn wifi_connect(_ssid: &str) -> Result<(), String> { Err("仅 Windows 支持无线连接".into()) }

#[cfg(windows)]
fn wifi_disconnect() -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanCloseHandle, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
        WLAN_INTERFACE_INFO_LIST,
    };
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 {
            return Err("无线服务不可用".into());
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0
            || list.is_null() || (*list).dwNumberOfItems == 0 {
            if !list.is_null() { WlanFreeMemory(list as *const _); }
            WlanCloseHandle(handle, std::ptr::null());
            return Err("没有可用的无线网卡".into());
        }
        let guid = (*(*list).InterfaceInfo.as_ptr()).InterfaceGuid;
        WlanFreeMemory(list as *const _);
        let rc = WlanDisconnect(handle, &guid, std::ptr::null());
        WlanCloseHandle(handle, std::ptr::null());
        wifi_slot_clear();
        if rc == 0 { Ok(()) } else { Err(format!("断开请求被拒绝（错误 {rc}）")) }
    }
}

#[cfg(not(windows))]
fn wifi_disconnect() -> Result<(), String> { Err("仅 Windows 支持无线断开".into()) }

fn wifi_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let nets = wifi_snapshot();
    let profiles = wifi_profiles();
    let current = nets.iter().find(|n| n.connected).map(|n| n.ssid.clone());
    let mut rows = vec![
        info_row(I::Wifi1, "连接状态", "WLAN_AVAILABLE_NETWORK_CONNECTED 标记",
                 current.unwrap_or_else(|| "未连接".into())),
        info_row(I::Wifi1, "可用网络", "WlanGetAvailableNetworkList 的枚举结果",
                 if nets.is_empty() { "不可用".into() }
                 else { format!("{} 个", nets.len()) }),
        info_row(I::NumberRow, "已保存配置", "WlanGetProfileList 枚举的 profile",
                 if profiles.is_empty() { "无配置".into() }
                 else { format!("{} 个", profiles.len()) }),
    ];
    for net in nets.iter().take(LIST_MAX) {
        let desc = format!("信号 {}% · {}{}", net.signal,
                           if net.secure { "加密" } else { "开放" },
                           if net.connected { " · 已连接" } else { "" });
        let (value, act) = if net.connected {
            ("断开", SysAct::WifiDisconnect)
        } else {
            ("连接", SysAct::WifiConnect(net.ssid.clone()))
        };
        rows.push(act_row(I::Wifi1, net.ssid.clone(), desc, value, act));
    }
    rows.push(SetRow::Status { icon: I::LockClosed, label: "新建配置", ok: false,
        desc: "本页只用已保存的配置连接".into(),
        value: "系统限制：需打开系统设置".into() });
    vec![SetGroup::fixed("Wi-Fi", "可用网络与已有配置", I::Wifi1, rows)]
}

/// 蓝牙收发器与它下面已配对设备的一条。
#[derive(Clone, PartialEq, Eq)]
struct BtRadio { name: String, address: String, devices: Vec<(String, bool)> }

fn bt_cache() -> &'static std::sync::Mutex<Option<(Instant, Vec<BtRadio>)>> {
    static C: std::sync::OnceLock<std::sync::Mutex<Option<(Instant, Vec<BtRadio>)>>> =
        std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(None))
}

fn bt_radios() -> Vec<BtRadio> {
    let now = Instant::now();
    if let Ok(g) = bt_cache().lock() {
        if let Some((at, list)) = g.as_ref() {
            if now.duration_since(*at) < Duration::from_secs(5) { return list.clone(); }
        }
    }
    let list = bt_radios_now();
    if let Ok(mut g) = bt_cache().lock() { *g = Some((now, list.clone())); }
    list
}

#[cfg(windows)]
fn bt_address(addr: &windows_sys::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS) -> String {
    let raw = unsafe { addr.Anonymous.rgBytes };
    raw.iter().rev().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[cfg(windows)]
fn bt_radios_now() -> Vec<BtRadio> {
    use windows_sys::Win32::Devices::Bluetooth::{
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
        BluetoothFindNextDevice, BluetoothFindNextRadio, BluetoothFindRadioClose,
        BluetoothGetRadioInfo, BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
        BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_RADIO_INFO,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    let mut out = Vec::new();
    unsafe {
        let params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
        let mut radio: HANDLE = std::ptr::null_mut();
        let find = BluetoothFindFirstRadio(&params, &mut radio);
        if find.is_null() { return out; }
        loop {
            let mut info: BLUETOOTH_RADIO_INFO = std::mem::zeroed();
            info.dwSize = std::mem::size_of::<BLUETOOTH_RADIO_INFO>() as u32;
            if BluetoothGetRadioInfo(radio, &mut info) == 0 {
                let mut entry = BtRadio { name: utf16z(&info.szName),
                    address: bt_address(&info.address), devices: Vec::new() };
                let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
                    dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
                    fReturnAuthenticated: 1, fReturnRemembered: 1, fReturnConnected: 1,
                    fReturnUnknown: 0, fIssueInquiry: 0, cTimeoutMultiplier: 0, hRadio: radio,
                };
                let mut dev: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
                dev.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
                let dfind = BluetoothFindFirstDevice(&search, &mut dev);
                if !dfind.is_null() {
                    loop {
                        let name = utf16z(&dev.szName);
                        if !name.is_empty() {
                            entry.devices.push((name, dev.fConnected != 0));
                        }
                        if BluetoothFindNextDevice(dfind, &mut dev) == 0 { break; }
                    }
                    BluetoothFindDeviceClose(dfind);
                }
                out.push(entry);
            }
            CloseHandle(radio);
            if BluetoothFindNextRadio(find, &mut radio) == 0 { break; }
        }
        BluetoothFindRadioClose(find);
    }
    out
}

#[cfg(not(windows))]
fn bt_radios_now() -> Vec<BtRadio> { Vec::new() }

fn bluetooth_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let radios = bt_radios();
    let mut rows = Vec::new();
    if radios.is_empty() {
        rows.push(info_row(I::Bluetooth, "蓝牙收发器",
                           "BluetoothFindFirstRadio 没有找到收发器", "不可用".into()));
    }
    for radio in radios.iter().take(2) {
        rows.push(info_row(I::Bluetooth, &format!("收发器 {}", radio.name),
                           &format!("地址 {}", radio.address), "存在".into()));
        rows.push(info_row(I::Bluetooth, "已配对设备", "BluetoothFindFirstDevice 的枚举结果",
                           format!("{} 个", radio.devices.len())));
        for (name, connected) in radio.devices.iter().take(LIST_MAX) {
            rows.push(info_row(I::Bluetooth, name, "已配对设备",
                if *connected { "已连接".to_string() } else { "未连接".to_string() }));
        }
    }
    rows.push(SetRow::Status { icon: I::LockClosed, label: "收发器开关", ok: false,
        desc: "开关蓝牙收发器需要 WinRT 的 Radio 接口".into(),
        value: "系统限制：需打开系统设置".into() });
    vec![SetGroup::fixed("蓝牙", "收发器状态与已配对设备", I::Bluetooth, rows)]
}

fn process_state_text(state: Option<u32>) -> String {
    match state {
        Some(0) => "未运行".into(),
        Some(1) => "运行中".into(),
        Some(v) => format!("状态 {v}"),
        None => "不可用".into(),
    }
}

fn narrator_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let state = reg_dword(1, SYS_NARRATOR, "RunningState");
    vec![SetGroup::fixed("讲述人", "运行状态与启动", I::Megaphone, vec![
        info_row(I::Info, "运行状态", "Narrator\\NoRoam 的 RunningState",
                 process_state_text(state)),
        act_row(I::Open, "启动讲述人".into(),
                "按当前用户的讲述人设置启动 Narrator.exe".into(),
                "启动", SysAct::Launch("Narrator.exe".into())),
        SetRow::Status { icon: I::LockClosed, label: "讲述人运行状态", ok: false,
            desc: "RunningState 由讲述人进程自己维护，ZenFile 不代写".into(),
            value: "系统限制：需打开系统设置".into() },
    ])]
}

fn magnifier_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let state = reg_dword(1, SYS_MAGNIFIER, "RunningState");
    vec![SetGroup::fixed("放大镜", "放大倍数与运行状态", I::ZoomIn, vec![
        info_row(I::Info, "运行状态", "ScreenMagnifier 的 RunningState",
                 process_state_text(state)),
        SetRow::Slider { icon: I::ZoomIn, label: "放大倍数",
            desc: "ScreenMagnifier\\Magnification 100-1600，启动后生效",
            ctl: SysSlider::Magnifier },
        act_row(I::Open, "启动放大镜".into(),
                "按上面的倍数启动 Magnify.exe".into(),
                "启动", SysAct::Launch("Magnify.exe".into())),
    ])]
}

fn color_filter_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let kind = reg_dword(1, SYS_COLOR_FILTERING, "FilterType");
    vec![SetGroup::fixed("颜色滤镜", "总开关与六种滤镜", I::Color, vec![
        SetRow::Flag { icon: I::Color, label: "颜色滤镜",
            desc: "写 ColorFiltering\\Active，并广播 Accessibility",
            ctl: SysFlag::ColorFilterActive },
        SetRow::Pick { icon: I::Filter, label: "滤镜类型",
            desc: "写 FilterType 0-5，选中即生效", ctl: SysPick::ColorFilter },
        info_row(I::NumberRow, "当前取值", "ColorFiltering\\FilterType 的原值",
                 kind.map(|v| v.to_string()).unwrap_or_else(|| "未设置".into())),
    ])]
}

fn location_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    vec![
        SetGroup::fixed("位置", "访问总开关与每应用授权", I::Location,
            consent_rows("允许应用访问位置",
                         "写 ConsentStore\\location 的 Value：Allow / Deny",
                         SysFlag::LocationConsent, AppListKind::Location, I::Location)),
        SetGroup::fixed("系统级定位", "定位服务总开关", I::Shield, vec![
            SetRow::Status { icon: I::LockClosed, label: "系统定位服务", ok: false,
                desc: "LOCATION_SERVICE 由系统服务与 HKLM 策略管理".into(),
                value: "系统限制：需要管理员权限".into() },
        ]),
    ]
}

/// 可用更新的一条：标题、下载大小与是否已下载。
#[derive(Clone, PartialEq, Eq)]
struct WuItem { title: String, size: Option<u64>, downloaded: bool }

/// 在线搜索的状态机：搜索在后台线程跑，页面只读结果。
#[derive(Clone, PartialEq, Eq)]
enum WuState { Idle, Running, Ready(Vec<WuItem>), Failed(String) }

fn wu_slot() -> &'static std::sync::Mutex<WuState> {
    static S: std::sync::OnceLock<std::sync::Mutex<WuState>> = std::sync::OnceLock::new();
    S.get_or_init(|| std::sync::Mutex::new(WuState::Idle))
}

fn wu_lock() -> std::sync::MutexGuard<'static, WuState> {
    wu_slot().lock().unwrap_or_else(|e| e.into_inner())
}

fn wu_start(ctx: &egui::Context) {
    {
        let mut g = wu_lock();
        if *g != WuState::Idle { return; }
        *g = WuState::Running;
    }
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("zf-set-wu".into()).spawn(move || {
        let next = match wu_search() {
            Ok(items) => WuState::Ready(items),
            Err(e) => WuState::Failed(e),
        };
        *wu_lock() = next;
        ctx.request_repaint();
    });
}

fn update_groups(ctx: &egui::Context) -> Vec<SetGroup> {
    use MonoIcon as I;
    wu_start(ctx);
    let state = wu_lock().clone();
    let mut rows = Vec::new();
    match state {
        WuState::Idle | WuState::Running => {
            rows.push(info_row(I::Refresh, "搜索状态",
                               "IUpdateSearcher::Search(\"IsInstalled=0\")",
                               "正在搜索…".into()));
            ctx.request_repaint_after(Duration::from_millis(400));
        }
        WuState::Failed(e) =>
            rows.push(info_row(I::Refresh, "搜索失败", &e, "不可用".into())),
        WuState::Ready(items) => {
            rows.push(info_row(I::Refresh, "可用更新",
                               "搜索结果条数（最多列出 20 条）",
                               format!("{} 条", items.len())));
            for item in items.iter().take(20) {
                let size = item.size
                    .map(|b| if b < 1_048_576 { format!("{:.0} KB", b as f64 / 1024.0) }
                         else { format!("{:.1} MB", b as f64 / 1_048_576.0) })
                    .unwrap_or_else(|| "大小不可用".to_string());
                rows.push(info_row(I::Refresh, &item.title,
                                   &format!("{size} · 搜索条件 IsInstalled=0"),
                                   if item.downloaded { "已下载" } else { "未下载" }.to_string()));
            }
        }
    }
    rows.push(SetRow::Status { icon: I::LockClosed, label: "下载与安装", ok: false,
        desc: "下载与安装由系统更新代理完成".into(),
        value: "系统限制：需要管理员权限".into() });
    vec![SetGroup::fixed("检查更新", "在线搜索本机可用更新", I::Refresh, rows)]
}

#[cfg(windows)]
fn decimal_u64(d: &windows::Win32::Foundation::DECIMAL) -> Option<u64> {
    unsafe {
        if d.Anonymous1.Anonymous.sign != 0 || d.Hi32 != 0 { return None; }
        let mut v = d.Anonymous2.Lo64;
        for _ in 0..d.Anonymous1.Anonymous.scale.min(6) { v /= 10; }
        // 更新包不会超过 100 GB；越界说明该端点没有给出真实大小。
        (v > 0 && v < 100 * 1_073_741_824).then_some(v)
    }
}

#[cfg(windows)]
fn wu_search() -> Result<Vec<WuItem>, String> {
    use windows::core::BSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER,
                                      COINIT_MULTITHREADED};
    use windows::Win32::System::UpdateAgent::{IUpdateSession, UpdateSession};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let session: IUpdateSession =
            CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("更新会话不可用：{e}"))?;
        let searcher = session.CreateUpdateSearcher()
            .map_err(|e| format!("搜索器不可用：{e}"))?;
        let found = searcher.Search(&BSTR::from("IsInstalled=0"))
            .map_err(|e| format!("搜索失败：{e}"))?;
        let updates = found.Updates().map_err(|e| format!("结果不可用：{e}"))?;
        let count = updates.Count().unwrap_or(0).clamp(0, 20);
        let mut out = Vec::new();
        for i in 0..count {
            let Ok(update) = updates.get_Item(i) else { continue; };
            let title = update.Title().map(|b| b.to_string()).unwrap_or_default();
            let title = title.trim().to_string();
            if title.is_empty() { continue; }
            let size = update.MaxDownloadSize().ok().and_then(|d| decimal_u64(&d));
            let downloaded = update.IsDownloaded().map(|b| b.as_bool()).unwrap_or(false);
            out.push(WuItem { title, size, downloaded });
        }
        Ok(out)
    }
}

#[cfg(not(windows))]
fn wu_search() -> Result<Vec<WuItem>, String> {
    Err("仅 Windows 支持更新搜索".into())
}

fn update_pause_groups() -> Vec<SetGroup> {
    use MonoIcon as I;
    let start = reg_string_via(0, SYS_WU_UX, "PauseUpdatesStartTime");
    let expiry = reg_string_via(0, SYS_WU_UX, "PauseUpdatesExpiryTime");
    let max_days = reg_dword(0, SYS_WU_UX, "FlightSettingsMaxPauseDays");
    vec![SetGroup::fixed("暂停更新", "暂停起止时间与上限", I::Pause, vec![
        info_row(I::Clock, "暂停开始", "WindowsUpdate\\UX\\Settings\\PauseUpdatesStartTime",
                 start.unwrap_or_else(|| "未设置".into())),
        info_row(I::Clock, "暂停到期", "WindowsUpdate\\UX\\Settings\\PauseUpdatesExpiryTime",
                 expiry.unwrap_or_else(|| "未设置".into())),
        info_row(I::NumberRow, "最大暂停天数", "FlightSettingsMaxPauseDays",
                 max_days.map(|d| format!("{d} 天")).unwrap_or_else(|| "未设置".into())),
        SetRow::Status { icon: I::LockClosed, label: "修改暂停设置", ok: false,
            desc: "暂停窗口由系统更新策略服务写入".into(),
            value: "系统限制：需要管理员权限".into() },
    ])]
}

#[cfg(windows)]
fn local_clock_text() -> Option<String> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    (st.wYear > 0).then(|| format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond))
}

#[cfg(not(windows))]
fn local_clock_text() -> Option<String> { None }

/// Bias 是「本地时间比 UTC 晚的分钟数」，显示时取反。
#[cfg(windows)]
fn timezone_bias_text() -> Option<String> {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    let rc = unsafe { GetTimeZoneInformation(&mut tz) };
    if rc == 0xFFFF_FFFF { return None; }
    let minutes = -(tz.Bias);
    Some(format!("{}{:02}:{:02}", if minutes < 0 { '-' } else { '+' },
                 minutes.unsigned_abs() / 60, minutes.unsigned_abs() % 60))
}

#[cfg(not(windows))]
fn timezone_bias_text() -> Option<String> { None }

/// W32Time 的 Type 决定时间源：NTP 走外部服务器，NT5DS 跟随域控，NoSync 不同步。
fn time_sync_text() -> String {
    const PARAMS: &str = "SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters";
    let kind = reg_string_via(0, PARAMS, "Type").unwrap_or_default();
    let label = match kind.as_str() {
        "NTP" => "外部时间源",
        "NT5DS" => "域控制器",
        "NoSync" => "不同步",
        "" => return "不可用".into(),
        _ => "系统默认",
    };
    match reg_string_via(0, PARAMS, "NtpServer") {
        Some(server) if kind == "NTP" => format!("{label} · {server}"),
        _ => label.to_string(),
    }
}

#[cfg(windows)]
fn clock_adjust_text() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAdjustment;
    let mut adjustment = 0u32;
    let mut increment = 0u32;
    let mut disabled = 0i32;
    let ok = unsafe { GetSystemTimeAdjustment(&mut adjustment, &mut increment, &mut disabled) };
    if ok == 0 || increment == 0 { return None; }
    Some(if disabled != 0 { "已禁用补偿".to_string() }
         else { format!("每 {increment} 单位补偿 {adjustment}") })
}

#[cfg(not(windows))]
fn clock_adjust_text() -> Option<String> { None }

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

#[cfg(test)]
mod system_takeover_tests {
    use super::*;

    /// 只取产品代码：断言字面量本身也在本文件里，会在测试体内自证成立。
    fn prod_src() -> &'static str {
        let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"),
                                       "/src/ui/inc/ui_07.rs"));
        &src[..src.find("#[cfg(test)]").expect("缺少测试模块")]
    }

    fn rows_of(groups: &[SetGroup]) -> Vec<&SetRow> {
        groups.iter().flat_map(|g| g.rows.iter()).collect()
    }

    /// 每个系统页登记的内嵌标签都必须真的画成一行入口，双向都要对上。
    #[test]
    fn embedded_tabs_exist_on_their_pages() {
        let ctx = egui::Context::default();
        for page in 0..SYSTEM_PAGE_COUNT {
            let groups = system_page_groups(&ctx, page);
            let opened: Vec<usize> = rows_of(&groups).into_iter()
                .filter_map(|r| match r { SetRow::SysTab { tab: Some(t), .. } => Some(*t),
                                          _ => None })
                .collect();
            for tab in system_page_tabs(page) {
                assert!(opened.contains(tab), "系统页 {page} 缺少内嵌标签 {tab}");
            }
            for tab in opened {
                assert!(system_page_tabs(page).contains(&tab),
                        "系统页 {page} 画了没登记的标签 {tab}");
            }
        }
    }

    /// 每个登记在册的内嵌子页都必须有真实数据行，并且返回入口排在最前。
    #[test]
    fn every_embedded_tab_renders_rows_and_a_way_back() {
        let ctx = egui::Context::default();
        for page in 0..SYSTEM_PAGE_COUNT {
            for tab in system_page_tabs(page).iter().copied() {
                set_settings_system_tab(&ctx, page, tab);
                let groups = system_tab_groups(&ctx, page)
                    .unwrap_or_else(|| panic!("标签 {tab} 没有子页"));
                let back = groups.first().expect("子页必须有返回分组");
                assert!(back.bare, "标签 {tab} 的返回分组不该画卡片");
                assert!(matches!(back.rows.as_slice(),
                                 [SetRow::SysTab { tab: None, .. }]),
                        "标签 {tab} 的第一行必须是返回入口");
                let body: Vec<&SetRow> = groups.iter().skip(1)
                    .flat_map(|g| g.rows.iter()).collect();
                assert!(!body.is_empty(), "标签 {tab} 的子页没有任何数据行");
                assert!(body.iter().any(|r| matches!(r, SetRow::SysInfo { .. }
                                                         | SetRow::Snap { .. }
                                                         | SetRow::Flag { .. }
                                                         | SetRow::Pick { .. }
                                                         | SetRow::Slider { .. }
                                                         | SetRow::AppToggle { .. }
                                                         | SetRow::Status { .. })),
                        "标签 {tab} 的子页没有一行真实数据");
                clear_settings_system_tab(&ctx);
            }
        }
    }

    /// 内嵌子页的取值只有「读到」和「不可用」两种，不允许出现 0 / 空串假值。
    #[test]
    fn embedded_rows_never_show_placeholder_numbers() {
        let ctx = egui::Context::default();
        for page in 0..SYSTEM_PAGE_COUNT {
            for tab in system_page_tabs(page).iter().copied() {
                set_settings_system_tab(&ctx, page, tab);
                let groups = system_tab_groups(&ctx, page).expect("子页");
                for row in groups.iter().skip(1).flat_map(|g| g.rows.iter()) {
                    if let SetRow::SysInfo { label, value, .. } = row {
                        assert!(!value.trim().is_empty(), "标签 {tab} 的「{label}」是空值");
                        assert!(!value.contains("NaN"), "标签 {tab} 的「{label}」算出了 NaN");
                    }
                    if let SetRow::AppToggle { label, target, .. } = row {
                        assert!(!label.trim().is_empty(), "标签 {tab} 有一条空名应用行");
                        assert!(!target.key.is_empty(), "标签 {tab} 的应用行没有写回标识");
                    }
                }
                clear_settings_system_tab(&ctx);
            }
        }
    }

    /// 内嵌子页按所属系统页隔离：换了页号就不该再拿到上一页的子页。
    #[test]
    fn embedded_tab_state_is_scoped_to_its_page() {
        let ctx = egui::Context::default();
        set_settings_system_tab(&ctx, 1, SYS_TAB_COLORS);
        assert_eq!(settings_system_tab(&ctx, 1), Some(SYS_TAB_COLORS));
        assert_eq!(settings_system_tab(&ctx, 0), None, "别的系统页不该看到这条子页");
        assert_ne!(system_tab_token(&ctx, SEC_SYSTEM, 1),
                   system_tab_token(&ctx, SEC_SYSTEM, 0));
        clear_settings_system_tab(&ctx);
        assert_eq!(settings_system_tab(&ctx, 1), None);
        assert!(system_tab_groups(&ctx, 1).is_none(), "清空后必须回到标签列表");
    }

    /// 越界的子页下标不能画成空页，也不能让 token 越界。
    #[test]
    fn out_of_range_tab_index_falls_back_to_the_list() {
        let ctx = egui::Context::default();
        set_settings_system_tab(&ctx, 0, SYS_TAB_COUNT + 5);
        assert_eq!(settings_system_tab(&ctx, 0), None);
        assert!(system_tab_groups(&ctx, 0).is_none());
        assert!(!system_page_groups(&ctx, 0).is_empty());
    }

    /// 登记在别的页上的子页下标，在错误的页上必须无效。
    #[test]
    fn tab_registered_on_another_page_is_rejected() {
        let ctx = egui::Context::default();
        set_settings_system_tab(&ctx, 1, SYS_TAB_COLORS);
        assert_eq!(settings_system_tab(&ctx, 9), None, "跨页下标必须无效");
        assert!(system_tab_groups(&ctx, 1).is_some(), "本页必须能看到自己的子页");
        set_settings_system_tab(&ctx, 9, SYS_TAB_COLORS);
        assert_eq!(settings_system_tab(&ctx, 9), None, "错页登记必须被拒");
        clear_settings_system_tab(&ctx);
    }

    /// 只有白名单里的系统项允许离开 ZenFile，且行内必须写清理由。
    /// 新增外跳要同时改 `SYSTEM_EXTERNAL` 与本测试，不允许悄悄加一条。
    #[test]
    fn system_external_rows_are_whitelisted() {
        let ctx = egui::Context::default();
        let mut seen: Vec<String> = Vec::new();
        for page in 0..SYSTEM_PAGE_COUNT {
            let mut groups = system_page_groups(&ctx, page);
            for tab in system_page_tabs(page).iter().copied() {
                set_settings_system_tab(&ctx, page, tab);
                groups.extend(system_tab_groups(&ctx, page).expect("子页"));
                clear_settings_system_tab(&ctx);
            }
            for row in rows_of(&groups) {
                let SetRow::Action { desc, action: Action::OpenUrl(uri), .. } = row else {
                    continue;
                };
                let Some((_, reason)) = SYSTEM_EXTERNAL.iter().find(|(u, _)| u == uri) else {
                    panic!("系统页 {page} 冒出白名单外的外跳 {uri}");
                };
                assert!(desc.contains(reason), "{uri} 的行内没有写明理由");
                assert!(desc.contains("离开 ZenFile"), "{uri} 没标注会外跳");
                seen.push(uri.clone());
            }
        }
        for (uri, _) in SYSTEM_EXTERNAL {
            assert!(seen.iter().any(|u| u == uri), "白名单里的 {uri} 没有对应行");
        }
    }

    /// 普通设置行高度一致，大画布行不受这个值影响。
    #[test]
    fn normal_rows_share_one_height() {
        let action = Action::SetZoom(1.0);
        let rows = vec![
            SetRow::Toggle { icon: MonoIcon::Info, label: "a", desc: "b", on: true,
                             action: action.clone() },
            SetRow::Info { icon: MonoIcon::Info, label: "a", desc: "b", value: String::new() },
            SetRow::Status { icon: MonoIcon::Info, label: "a", desc: "b",
                             value: String::new(), ok: true },
            SetRow::Action { icon: MonoIcon::Info, label: "a", desc: String::new(),
                             value: String::new(), action: action.clone() },
            SetRow::Choice { icon: MonoIcon::Info, label: "a", desc: "b", options: Vec::new() },
            SetRow::ColumnScope { icon: MonoIcon::Info, label: "a", desc: "b", scope: 0 },
            SetRow::Delay { icon: MonoIcon::Info, label: "a", desc: "b", ms: 1, min_ms: 1,
                            max_ms: 2, action },
            SetRow::Zoom,
            SetRow::Series { idx: 0 },
            SetRow::SysTab { icon: MonoIcon::Info, label: "a", desc: "b", tab: None },
            SetRow::SysInfo { icon: MonoIcon::Info, label: "a".into(), desc: "b".into(),
                              value: String::new() },
            SetRow::Snap { icon: MonoIcon::Info, label: "a", desc: "b",
                           kind: SnapKind::Volume },
            SetRow::Flag { icon: MonoIcon::Info, label: "a", desc: "b",
                           ctl: SysFlag::AppsLight },
            SetRow::Pick { icon: MonoIcon::Info, label: "a", desc: "b",
                           ctl: SysPick::TouchpadScroll },
            SetRow::Slider { icon: MonoIcon::Info, label: "a", desc: "b",
                             ctl: SysSlider::MouseSensitivity },
            SetRow::AppToggle { icon: MonoIcon::Info, label: "a".into(), desc: "b".into(),
                                on: true, target: AppTarget { kind: AppListKind::Webcam,
                                                              key: String::new() } },
            SetRow::SysAct { icon: MonoIcon::Info, label: "a".into(), desc: "b".into(),
                             value: "c".into(), act: SysAct::WifiDisconnect },
            SetRow::SysText { icon: MonoIcon::Info, label: "a", desc: "b",
                              field: SysText::Decimal },
        ];
        for row in &rows {
            assert_eq!(row.height(), SET_ROW_H, "普通行没有统一到同一高度");
        }
        for row in [SetRow::Material { for_menu: false }, SetRow::Background,
                    SetRow::Layout, SetRow::MenuHeight { pct: 50 }] {
            assert_ne!(row.height(), SET_ROW_H, "大画布行不该压到普通行高");
        }
    }

    /// 窄列下延时轨道与就地下拉不得压到行首图标槽与文字。
    #[test]
    fn delay_and_pick_rows_keep_clear_of_the_lead_icon() {
        let ctx = egui::Context::default();
        let p = ctx.layer_painter(egui::LayerId::background());
        let rows = vec![
            SetRow::Delay { icon: MonoIcon::Clock, label: "悬停停留时间", desc: "说明",
                            ms: 600, min_ms: 100, max_ms: 2000,
                            action: Action::SetHoverDelay(600) },
            SetRow::Pick { icon: MonoIcon::Navigation, label: "滚动方向", desc: "说明",
                           ctl: SysPick::TouchpadScroll },
        ];
        for w in [604.0_f32, 900.0, 1296.0] {
            let (rects, _) = layout_rows(&rows, 3, 0.0, 0.0, w, 8.0, 700.0, &p);
            let track_left = rects[0].right() - 178.0;
            let combo_left = rects[1].right() - 12.0 - PICK_W;
            assert!(rows[0].full_width() || track_left >= rects[0].left() + ROW_PAD_X,
                    "宽度 {w} 下延时轨道压到行首图标槽");
            assert!(rows[1].full_width() || combo_left >= rects[1].left() + ROW_PAD_X,
                    "宽度 {w} 下就地下拉压到行首图标槽");
        }
    }

    /// 云盘列表逐行不同字形，同一 provider 取值稳定。
    #[test]
    fn cloud_rows_use_distinct_icons() {
        let mut seen: Vec<MonoIcon> = Vec::new();
        for descriptor in crate::cloud::PROVIDERS {
            let icon = cloud_row_icon(descriptor.id);
            assert_eq!(icon, cloud_row_icon(descriptor.id), "{} 的图标不稳定", descriptor.id);
            assert!(!seen.contains(&icon), "{} 与其他云盘共用 {icon:?}", descriptor.id);
            seen.push(icon);
        }
        assert_eq!(seen.len(), crate::cloud::PROVIDERS.len());
    }

    /// 行渲染必须消费 `icon`：每个行渲染函数都要画行首图标，文字左缘统一 46。
    #[test]
    fn row_renderers_draw_row_start_icons() {
        let src = prod_src();
        let body = |name: &str| {
            let start = src.find(name).unwrap_or_else(|| panic!("缺少 {name}"));
            let rest = &src[start..];
            let end = rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(rest.len());
            &rest[..end]
        };
        for name in ["fn row_toggle", "fn row_info", "fn action_row", "fn set_systab",
                     "fn set_snap", "fn switch_row", "fn set_pick", "fn set_slider",
                     "fn set_sys_text", "fn draw_zoom_row", "fn draw_menu_height_row"] {
            assert!(body(name).contains("row_lead_icon("), "{name} 没有画行首图标");
        }
        assert!(src.contains("const ROW_PAD_X: f32 = 46.0"),
                "行文字左缘没有回到 46");
        let dsr = body("fn draw_set_row");
        assert_eq!(dsr.matches("row_lead_icon(d, p, r, *icon").count(), 4,
                   "状态 / 列范围 / 中键范围 / 延时行必须画各自的行首图标");
        assert!(dsr.contains("if *ok { t.text_sub } else { t.danger }"),
                "状态行的图标没有按 ok 取色");
        assert!(dsr.contains("set_choices(d, ui, p, r, *icon"),
                "枚举行没有把 icon 交给下拉行");
    }

    /// 行图标槽位：行卡 20×20 @ +14，分组 18×18 @ 标题 +40，快捷键页 14×14 @ 文字 +30。
    #[test]
    fn lead_icon_geometry_is_fixed() {
        let src = prod_src();
        let body = |name: &str| {
            let start = src.find(name).unwrap_or_else(|| panic!("缺少 {name}"));
            let rest = &src[start..];
            let end = rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(rest.len());
            &rest[..end]
        };
        let lead = body("fn row_lead_icon(");
        assert!(lead.contains("r.left() + 14.0"), "行首图标没有按 14 起排");
        assert!(lead.contains("egui::vec2(20.0, 20.0)"), "行首图标不是 20x20");
        assert!(body("fn render_group").contains("egui::vec2(18.0, 18.0)"),
                "分组标题图标不是 18x18");
        assert!(body("fn render_group").contains("r.left() + 40.0"),
                "分组卡标题没有按 40 起排");
        let sc = body("fn draw_shortcuts_page");
        assert!(sc.contains("egui::vec2(14.0, 14.0)"), "快捷键行图标不是 14x14");
        assert!(sc.contains("rr.left() + 30.0"), "快捷键行文字没有按 30 起排");
        assert!(sc.contains("cmd_icon(*cmd)"), "快捷键行没有画行首图标");
    }

    /// 每个快捷键命令都要有自己的语义字形，不许落到兜底。
    #[test]
    fn every_cmd_has_a_semantic_icon() {
        let mut seen: Vec<MonoIcon> = Vec::new();
        for cmd in Cmd::ALL {
            seen.push(cmd_icon(*cmd));
        }
        assert_eq!(seen.len(), Cmd::ALL.len());
        assert!(seen.iter().filter(|i| **i == MonoIcon::Info).count() <= 1,
                "多个命令共用 Info 说明映射是兜底填的");
    }

    /// 分组卡标题必须画图标，标题文字左缘固定 40。
    #[test]
    fn group_titles_draw_icons() {
        let src = prod_src();
        let start = src.find("fn render_group").expect("缺少 render_group");
        let rest = &src[start..];
        let end = rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(body.contains("g.icon"), "分组卡标题没有读 icon 字段");
        assert!(body.contains("egui::vec2(18.0, 18.0)"), "分组标题图标不是 18x18");
        assert!(body.contains("r.left() + 40.0"), "分组卡标题没有按 40 起排");
        assert!(!body.contains("8.0 + ROW_PAD_X"), "分组卡标题仍按行内边距偏移");
        // 顶部「键盘快捷键」标题同样带图标。
        let sc_start = src.find("fn draw_shortcuts_page").expect("缺少 draw_shortcuts_page");
        let sc_rest = &src[sc_start..];
        let sc_end = sc_rest[1..].find("\nfn ").map(|i| i + 7).unwrap_or(sc_rest.len());
        let sc = &sc_rest[..sc_end];
        assert!(sc.contains("MonoIcon::Keyboard"), "快捷键页标题没有画图标");
        assert!(sc.contains("cx + 28.0"), "快捷键页标题没有让出图标槽位");
    }

    /// 停画标题图标不改变卡片高度：表头 44 加内边距 10 仍比 bare 组多 54。
    #[test]
    fn group_header_height_is_kept() {
        let ctx = egui::Context::default();
        let p = ctx.layer_painter(egui::LayerId::background());
        let row = || SetRow::Info { icon: MonoIcon::Info, label: "a", desc: "b",
                                    value: String::new() };
        let card = SetGroup::new("关于", "说明", MonoIcon::Info, vec![row()]);
        let bare = SetGroup::bare(vec![row()]);
        assert_eq!(card.height(3, 800.0, 900.0, &p) - bare.height(3, 800.0, 900.0, &p), 54.0,
                   "分组表头高度被改动");
    }

    /// 每个系统页都必须有一条外跳或内嵌入口，不能只剩空标题。
    #[test]
    fn every_system_page_offers_at_least_one_entry() {
        let ctx = egui::Context::default();
        for page in 0..SYSTEM_PAGE_COUNT {
            let groups = system_page_groups(&ctx, page);
            let entries = groups.iter().flat_map(|g| g.rows.iter())
                .filter(|r| matches!(r, SetRow::Action { .. } | SetRow::SysTab { .. }))
                .count();
            assert!(entries > 0, "系统页 {page} 没有任何可点入口");
        }
    }

    /// 子页里能就地改的分组排在纯外跳分组前面，返回行永远第一。
    #[test]
    fn embedded_rows_come_before_external_groups() {
        let ctx = egui::Context::default();
        for page in 0..SYSTEM_PAGE_COUNT {
            for tab in system_page_tabs(page).iter().copied() {
                set_settings_system_tab(&ctx, page, tab);
                let mut groups = system_tab_groups(&ctx, page).expect("子页");
                assert!(groups[0].bare, "标签 {tab} 的返回行必须排第一");
                groups.remove(0);
                sort_settings_groups(&mut groups);
                let ext: Vec<usize> = groups.iter().enumerate()
                    .filter(|(_, g)| g.title == SYSTEM_EXTERNAL_GROUP)
                    .map(|(i, _)| i).collect();
                if let Some(first) = ext.first() {
                    assert_eq!(*first, groups.len() - ext.len(),
                               "标签 {tab} 的外跳分组没有排到最后");
                }
                clear_settings_system_tab(&ctx);
            }
        }
    }

    /// 就地开关各自写不同的键，复制粘贴写重了就会互相覆盖。
    #[test]
    fn flag_write_targets_are_distinct() {
        use SysFlag::*;
        let flags = [ToastEnabled, AppsLight, SystemLight, Transparency, GameBar,
                     GameBarStartup, GameDvrCapture, GameDvrStore, GameMode, GameModeAllow,
                     StickyKeys, ToggleKeys, FilterKeys, MouseKeys, TouchpadTaps,
                     WebcamConsent, MicConsent, SenseEnabled, SenseTemp, SenseRecycle,
                     SenseDownloads, SenseNotify, SpeechOnline, ProxyEnable, StartTrackDocs,
                     StartIris, StartAccount, TaskbarSmallIcons, TaskbarView, TaskbarWidgets,
                     TaskbarChat, ColorFilterActive, LocationConsent, TaskbarNewPinFirst,
                     TaskbarPinRestore];
        let mut seen: Vec<(u8, &'static str, &'static str)> = Vec::new();
        for flag in flags {
            let target = match flag.source() {
                FlagSource::Dword { hive, sub, name, .. } => (hive, sub, name),
                FlagSource::Consent { sub, .. } => (1, sub, "Value"),
                FlagSource::Spi { size, .. } => {
                    assert!(size > 0 && size <= 28, "SPI 结构体长度越界");
                    continue;
                }
                FlagSource::Local(_) => continue,
            };
            assert!(!seen.contains(&target), "{flag:?} 与已登记的开关写同一个键");
            seen.push(target);
        }
        assert!(seen.len() >= 12, "注册表型开关只登记了 {} 项", seen.len());
    }

    /// 滑条范围必须能写出至少两个取值，否则整条轨道没有意义。
    #[test]
    fn slider_ranges_are_writable() {
        for ctl in [SysSlider::MouseSensitivity, SysSlider::DoubleClick,
                    SysSlider::TouchpadCursor, SysSlider::CursorSize,
                    SysSlider::Magnifier] {
            let (min, max) = ctl.range();
            assert!(min < max, "{ctl:?} 的范围反了");
            if let Some(v) = ctl.read() {
                assert!((min..=max).contains(&v), "{ctl:?} 读到越界值 {v}");
            }
        }
    }

    /// 枚举项必须自带可写取值，且当前值不在表内时要能被补进下拉。
    #[test]
    fn pick_options_cover_their_values() {
        for ctl in [SysPick::TouchpadScroll, SysPick::ScreenOff, SysPick::SleepTimeout,
                    SysPick::SenseFrequency, SysPick::WallpaperStyle, SysPick::ColorFilter] {
            let options = ctl.options();
            assert!(options.len() >= 2, "{ctl:?} 的选项不足两项");
            let values: Vec<u32> = options.iter().map(|(_, v)| *v).collect();
            assert!(values.windows(2).all(|w| w[0] != w[1]), "{ctl:?} 有重复取值");
        }
    }

    /// 每应用条目全部来自本机，读到的条目必须带写回标识。
    #[test]
    fn app_entries_are_addressable() {
        for kind in [AppListKind::Notifications, AppListKind::Webcam,
                     AppListKind::Microphone, AppListKind::Startup, AppListKind::Location] {
            let Ok(entries) = app_entries(kind) else { continue };
            for entry in entries {
                assert!(!entry.name.trim().is_empty(), "{kind:?} 有条目没有名字");
                assert!(!entry.key.is_empty(), "{kind:?} 有条目没有写回标识");
                assert!(!entry.key.contains('\n'), "{kind:?} 的标识带了换行");
            }
        }
    }

    /// 第二批接管的十八项：全部内嵌，列表里不许再留同名的外跳行。
    const SECOND_BATCH: [(usize, usize, &str); 18] = [
        (0, SYS_TAB_DISPLAY_ADV, "ms-settings:display-advanced"),
        (0, SYS_TAB_STORAGE_SENSE, "ms-settings:storagepolicies"),
        (1, SYS_TAB_WALLPAPER, "ms-settings:personalization-background"),
        (1, SYS_TAB_THEMES, "ms-settings:themes"),
        (1, SYS_TAB_LOCKSCREEN, "ms-settings:lockscreen"),
        (1, SYS_TAB_START, "ms-settings:personalization-start"),
        (1, SYS_TAB_TASKBAR_SYS, "ms-settings:taskbar"),
        (2, SYS_TAB_ETHERNET, "ms-settings:network-ethernet"),
        (2, SYS_TAB_VPN, "ms-settings:network-vpn"),
        (2, SYS_TAB_PROXY, "ms-settings:network-proxy"),
        (3, SYS_TAB_PRINTERS, "ms-settings:printers"),
        (3, SYS_TAB_IMAGING, "ms-settings:camera"),
        (3, SYS_TAB_USB, "ms-settings:usb"),
        (4, SYS_TAB_APPS, "ms-settings:appsfeatures"),
        (4, SYS_TAB_OPTIONAL, "ms-settings:optionalfeatures"),
        (5, SYS_TAB_YOURINFO, "ms-settings:yourinfo"),
        (5, SYS_TAB_USERS, "ms-settings:otherusers"),
        (6, SYS_TAB_SPEECH, "ms-settings:speech"),
    ];

    #[test]
    fn second_batch_pages_are_embedded_not_external() {
        let ctx = egui::Context::default();
        for (page, tab, uri) in SECOND_BATCH {
            assert!(system_page_tabs(page).contains(&tab), "标签 {tab} 没登记在页 {page}");
            set_settings_system_tab(&ctx, page, tab);
            let groups = system_tab_groups(&ctx, page).expect("子页");
            assert!(groups.len() > 1, "标签 {tab} 只有一个返回分组");
            clear_settings_system_tab(&ctx);
            for row in rows_of(&system_page_groups(&ctx, page)) {
                let SetRow::Action { action: Action::OpenUrl(target), .. } = row else {
                    continue;
                };
                assert_ne!(target, uri, "{uri} 仍在列表里外跳");
            }
        }
    }

    /// 列表型子页一次画出的行数有上限，越界的条目只报总数。
    #[test]
    fn list_pages_respect_their_row_budget() {
        let ctx = egui::Context::default();
        for (page, tab, _) in SECOND_BATCH {
            set_settings_system_tab(&ctx, page, tab);
            let groups = system_tab_groups(&ctx, page).expect("子页");
            let rows: usize = groups.iter().skip(1).map(|g| g.rows.len()).sum();
            assert!(rows <= LIST_MAX * 2 + 8, "标签 {tab} 画了 {rows} 行，超出预算");
            clear_settings_system_tab(&ctx);
        }
    }

    /// 就地文本框全部落在代理键下，且各自写不同的值名。
    #[test]
    fn proxy_text_fields_are_distinct() {
        let mut seen: Vec<&'static str> = Vec::new();
        for field in [SysText::ProxyServer, SysText::ProxyOverride, SysText::AutoConfigUrl] {
            let (sub, name) = field.spec();
            assert_eq!(sub, SYS_PROXY, "{field:?} 不在代理键下");
            assert!(!seen.contains(&name), "{field:?} 与已登记项同名");
            seen.push(name);
        }
        assert_eq!(seen.len(), 3);
    }

    /// 枚举型动作必须带非空目标，否则点下去只会失败。
    #[test]
    fn sys_acts_carry_a_target() {
        let acts = [
            SysAct::ApplyTheme("a.theme".into()),
            SysAct::DefaultPrinter("打印机".into()),
            SysAct::VpnDial("VPN".into()),
            SysAct::VpnHangUp("VPN".into()),
            SysAct::EjectUsb("USB\\VID_0000".into()),
            SysAct::Uninstall("msiexec /x {0000}".into()),
            SysAct::Launch("Magnify.exe".into()),
            SysAct::WifiConnect("Home".into()),
            SysAct::WifiDisconnect,
        ];
        for act in acts {
            let target = match &act {
                SysAct::ApplyTheme(s) | SysAct::DefaultPrinter(s) | SysAct::VpnDial(s)
                | SysAct::VpnHangUp(s) | SysAct::EjectUsb(s) | SysAct::Uninstall(s)
                | SysAct::Launch(s) | SysAct::WifiConnect(s) => s.clone(),
                SysAct::PickWallpaper | SysAct::SolidWallpaper
                | SysAct::WifiDisconnect => "action".to_string(),
            };
            assert!(!target.trim().is_empty(), "{act:?} 没有目标");
        }
    }

    /// 可写项真的落进注册表：读旧值 → 写新值 → 读回比对 → 还原。
    #[test]
    fn writable_flags_roundtrip_through_the_registry() {
        // 只探不会立刻改动桌面或清理文件的项：写入后马上还原。
        let probes = [SysFlag::SenseNotify, SysFlag::StartTrackDocs, SysFlag::SpeechOnline];
        for flag in probes {
            let FlagSource::Dword { hive, sub, name, .. } = flag.source() else {
                panic!("{flag:?} 不是注册表开关");
            };
            let before = reg_dword_checked(hive, sub, name).ok().flatten();
            let target = if before == Some(1) { 0 } else { 1 };
            if flag.write(target != 0).is_err() { continue; }
            assert_eq!(reg_dword(hive, sub, name), Some(target),
                       "{flag:?} 写入后读回不一致");
            let restored = match before {
                Some(v) => reg_put_dword(hive, sub, name, v).is_ok(),
                None => reg_delete_value(hive, sub, name).is_ok(),
            };
            assert!(restored, "{flag:?} 没能还原原值");
        }
    }

    /// 显示模式枚举必须包含当前模式，否则下拉里选不到本机现状。
    #[test]
    fn display_modes_include_the_current_mode() {
        let Ok(modes) = display_modes() else { return };
        assert!(!modes.is_empty());
        for mode in &modes {
            assert!(mode.0 >= 640 && mode.1 > 0, "枚举出越界模式 {mode:?}");
        }
        if let Some(now) = display_mode() {
            assert!(modes.iter().any(|m| m.0 == now.0 && m.1 == now.1),
                    "当前模式不在枚举结果里");
        }
    }

    /// 第三批接管的十一项：全部内嵌，列表里不许再留同名的 `ms-settings:` 外跳。
    const THIRD_BATCH: [(usize, usize, &str); 11] = [
        (0, SYS_TAB_SOUND_DEVICES, "ms-settings:sound-devices"),
        (2, SYS_TAB_WIFI, "ms-settings:network-wifi"),
        (3, SYS_TAB_BLUETOOTH, "ms-settings:bluetooth"),
        (8, SYS_TAB_NARRATOR, "ms-settings:easeofaccess-narrator"),
        (8, SYS_TAB_MAGNIFIER, "ms-settings:easeofaccess-magnifier"),
        (8, SYS_TAB_COLORFILTER, "ms-settings:easeofaccess-colorfilter"),
        (9, SYS_TAB_LOCATION, "ms-settings:privacy-location"),
        (10, SYS_TAB_UPDATE, "ms-settings:windowsupdate"),
        (10, SYS_TAB_UPDATE_PAUSE, "ms-settings:windowsupdate-restartoptions"),
        (6, SYS_TAB_DATETIME, "ms-settings:dateandtime"),
        (6, SYS_TAB_LANGUAGE, "ms-settings:regionlanguage"),
    ];

    #[test]
    fn third_batch_pages_are_embedded_not_external() {
        let ctx = egui::Context::default();
        for (page, tab, uri) in THIRD_BATCH {
            assert!(system_page_tabs(page).contains(&tab), "标签 {tab} 没登记在页 {page}");
            set_settings_system_tab(&ctx, page, tab);
            let groups = system_tab_groups(&ctx, page).expect("子页");
            assert!(groups.len() > 1, "标签 {tab} 只有一个返回分组");
            clear_settings_system_tab(&ctx);
            for row in rows_of(&system_page_groups(&ctx, page)) {
                let SetRow::Action { action: Action::OpenUrl(target), .. } = row else {
                    continue;
                };
                assert_ne!(target, uri, "{uri} 仍在列表里外跳");
            }
        }
    }

    /// 第三批子页的行数同样受预算约束，越界的网络会撑爆一页。
    #[test]
    fn third_batch_pages_respect_their_row_budget() {
        let ctx = egui::Context::default();
        for (page, tab, _) in THIRD_BATCH {
            set_settings_system_tab(&ctx, page, tab);
            let groups = system_tab_groups(&ctx, page).expect("子页");
            let rows: usize = groups.iter().skip(1).map(|g| g.rows.len()).sum();
            assert!(rows <= LIST_MAX * 3, "标签 {tab} 画了 {rows} 行，超出预算");
            clear_settings_system_tab(&ctx);
        }
    }

    fn net(ssid: &str, signal: u32, secure: bool, connected: bool) -> WifiNet {
        WifiNet { ssid: ssid.into(), signal, secure, connected }
    }

    /// 同 SSID 只留信号最强的一条，结果降序，已连接与加密标记合并。
    #[test]
    fn wifi_ranking_keeps_the_strongest_copy() {
        let ranked = rank_wifi(vec![
            net("B", 20, false, false),
            net("A", 70, true, false),
            net("A", 90, true, true),
            net("", 99, false, false),
        ]);
        assert_eq!(ranked.len(), 2, "空 SSID 丢掉，同 SSID 归并");
        assert_eq!(ranked[0].ssid, "A");
        assert_eq!(ranked[0].signal, 90, "必须留信号最强的那条");
        assert!(ranked[0].connected && ranked[0].secure, "标记要合并");
        assert!(ranked[0].signal >= ranked[1].signal, "必须降序");
    }

    /// 输出设备的音量只能在 0-100 之间，名字不能为空。
    #[test]
    fn audio_devices_report_sane_state() {
        for dev in audio_devices() {
            assert!(!dev.name.trim().is_empty(), "输出设备没有名字");
            if let Some(v) = dev.volume {
                assert!(v <= 100, "{} 的音量越界：{v}", dev.name);
            }
        }
    }

    /// 每设备滑条 / 静音行各自一个交互键，否则多设备会互相抢点击。
    #[test]
    fn device_snap_keys_are_unique() {
        let mut keys: Vec<String> = (0..8)
            .flat_map(|i| [snap_tag(SnapKind::DeviceVolume(i)),
                           snap_tag(SnapKind::DeviceMute(i))])
            .collect();
        let total = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), total, "设备行交互键重复");
        assert_ne!(snap_tag(SnapKind::Volume), snap_tag(SnapKind::DeviceVolume(0)));
    }

    /// 滤镜下拉必须覆盖系统认可的六种取值。
    #[test]
    fn color_filter_pick_covers_all_six_types() {
        let values: Vec<u32> = SysPick::ColorFilter.options()
            .iter().map(|(_, v)| *v).collect();
        assert_eq!(values, vec![0, 1, 2, 3, 4, 5]);
    }

    /// 区域格式文本框全部落在 International 键下，且各写不同的值名。
    #[test]
    fn international_text_fields_are_distinct() {
        let mut seen: Vec<&'static str> = Vec::new();
        for field in [SysText::ShortDate, SysText::LongDate, SysText::TimeFormat,
                      SysText::Decimal, SysText::Currency] {
            let (sub, name) = field.spec();
            assert_eq!(sub, SYS_INTERNATIONAL, "{field:?} 不在 International 键下");
            assert!(!seen.contains(&name), "{field:?} 与已登记项同名");
            seen.push(name);
        }
        assert_eq!(seen.len(), 5);
    }

    /// 滤镜类型真的写进注册表：写 → 读回 → 还原。
    #[test]
    fn color_filter_type_roundtrips() {
        let before = reg_dword(1, SYS_COLOR_FILTERING, "FilterType");
        let target = if before == Some(1) { 2 } else { 1 };
        if SysPick::ColorFilter.write(target).is_err() { return; }
        assert_eq!(reg_dword(1, SYS_COLOR_FILTERING, "FilterType"), Some(target),
                   "滤镜类型写入后读回不一致");
        match before {
            Some(v) => assert!(reg_put_dword(1, SYS_COLOR_FILTERING, "FilterType", v).is_ok()),
            None => assert!(reg_delete_value(1, SYS_COLOR_FILTERING, "FilterType").is_ok()),
        }
    }

    /// 放大倍数写进 ScreenMagnifier，值必须落在 100-1600 内并还原。
    #[test]
    fn magnifier_zoom_roundtrips() {
        let before = reg_dword(1, SYS_MAGNIFIER, "Magnification");
        let target = if before == Some(300) { 400 } else { 300 };
        if SysSlider::Magnifier.write(target).is_err() { return; }
        assert_eq!(reg_dword(1, SYS_MAGNIFIER, "Magnification"), Some(target),
                   "放大倍数写入后读回不一致");
        if let Some(v) = before {
            assert!(reg_put_dword(1, SYS_MAGNIFIER, "Magnification", v).is_ok(),
                    "放大倍数没能还原");
        }
    }

    /// 区域格式文本框真的写进注册表：写 → 读回 → 还原。
    #[test]
    fn international_text_roundtrips() {
        let field = SysText::Currency;
        let (sub, name) = field.spec();
        let before = reg_string_via(1, sub, name);
        if before.as_deref() == Some("§") { return; }
        if field.write("§").is_err() { return; }
        assert_eq!(reg_string_via(1, sub, name).as_deref(), Some("§"),
                   "区域格式写入后读回不一致");
        match before {
            Some(v) => assert!(reg_put_sz(1, sub, name, &v).is_ok(), "区域格式没能还原"),
            None => assert!(reg_delete_value(1, sub, name).is_ok(), "区域格式没能删除"),
        }
    }
}

