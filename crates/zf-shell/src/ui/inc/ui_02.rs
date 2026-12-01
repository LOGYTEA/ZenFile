fn open_menu(d: &mut Draw, menu: MenuId, pos: Pos2) {
    if d.inert { return; }
    // 默认按指针落位；只有 `open_menu_below` 会把「贴哪个按钮」写进来。
    clear_menu_anchor(d);
    // A fresh popup always supersedes any closing ghost.
    d.menu_exit = None;
    d.menu_exit_request = None;
    // Both file-list items and nav-pane folders carry an explicit path.
    let has_target = matches!(menu, MenuId::Context(_) | MenuId::NavPane
        | MenuId::FavItem | MenuId::PortableDevice);
    if !has_target {
        d.press.context_path = None;
        d.press.context_paths.clear();
        d.press.context_show_arc = false;
    }
    // ONE Restart Manager session per menu, never once per frame. The old
    // two-call probe (is_locked + describe) paid for the session twice and
    // could disagree with the menu's enabled state.
    d.press.context_locked = false;
    d.press.context_holders.clear();
    if has_target {
        // 卷根目录不是可被单进程独占的文件：对 C:\ 起 Restart Manager
        // 会话既慢又无意义，还会让「解除占用」误报。
        if let Some(path) = d.press.context_path.clone()
            .filter(|p| !zenfile_core::model::is_drive_root(p)
                && !zenfile_core::model::is_virtual(p)
                && !crate::cloud::path::cloud_namespace_candidate(p)) {
            let ctx_now = d.ctx.clone();
            let probed = crate::lockprobe::cached(&path, move || ctx_now.request_repaint());
            // 首次查询（还没有缓存）时先按「未占用」渲染：菜单必须立刻出来，
            // 占用状态由后台探测补上后重绘。旧实现在这一帧同步跑 Restart
            // Manager，右键会卡住数百毫秒甚至更久。
            if let Some((locked, hs)) = probed {
                d.press.context_locked = locked;
                d.press.context_holders = hs;
            }
        }
    }
    d.menu_seq = d.menu_seq.wrapping_add(1);
    d.menu = Some((menu, pos));
    d.menu_rect = None;
    d.submenu = None;
    d.submenu_request = None;
    // Shell 菜单只在右键弹出的这一帧查询一次（COM / Shell 扩展较慢），结果
    // 由 App 持有的快照承载，后续重绘只读数据；切换标签等非目标菜单不查询。
    // 其余菜单先清空，避免上一次文件右键的动词出现在空白区菜单里。
    if matches!(menu, MenuId::Context(_))
        && !d.press.context_paths.is_empty()
        && crate::cloud::path::local_paths_allowed(&d.press.context_paths)
    {
        let paths = d.press.context_paths.clone();
        d.shell_menu.rebuild(crate::shellmenu::QueryKind::Item, &paths);
    } else {
        d.shell_menu.clear();
    }
}

/// Drop-down menus open centred on their trigger button instead of hanging
/// off its left edge. Context menus (right-click) keep the pointer position.
fn open_menu_centered(d: &mut Draw, menu: MenuId, center_x: f32, y: f32) {
    let w = menu_outer_width(d, menu);
    let screen = d.ctx.screen_rect();
    let max_x = (screen.right() - w - 4.0).max(4.0);
    let x = (center_x - w * 0.5).clamp(4.0, max_x);
    open_menu(d, menu, egui::pos2(x, y));
}

/// 按钮下拉：菜单**贴着这个按钮正下方**展开（左缘对齐按钮左缘），不再跟着
/// 指针、也不居中。右键菜单继续用 `open_menu`（跟鼠标）。
fn open_menu_below(d: &mut Draw, menu: MenuId, btn: Rect) {
    open_menu(d, menu, btn.center());
    set_menu_anchor(d, btn.translate(d.menu_origin.to_vec2()));
}

/// 「这张菜单贴哪个按钮」——主窗口客户区坐标。存在 Context 临时槽里而不是
/// `Draw` 上：`Draw` 每帧重建，菜单却要跨帧保持同一个锚点。
fn menu_anchor_id() -> Id { Id::new("zf-menu-anchor") }

fn set_menu_anchor(d: &Draw, btn: Rect) {
    d.ctx.data_mut(|m| m.insert_temp(menu_anchor_id(), btn));
}

fn clear_menu_anchor(d: &Draw) {
    d.ctx.data_mut(|m| m.remove::<Rect>(menu_anchor_id()));
}

fn menu_anchor(d: &Draw) -> Option<Rect> {
    d.ctx.data(|m| m.get_temp::<Rect>(menu_anchor_id()))
}

/// 按钮锚点的落位（纯几何）：左缘对齐按钮左缘、紧贴按钮下方；右边放不下
/// 就翻成「右缘对齐按钮右缘」向左长；下面放不下就翻到按钮上方。
/// 返回 `(锚点, pivot)`，与 `menu_place_in` 同义。
fn menu_place_below_in(sr: Rect, w: f32, h: f32, btn: Rect) -> (Pos2, Align2) {
    let gap = 2.0;
    let x_right = (sr.right() - 4.0).max(sr.left() + 4.0);
    let (x, top) = if btn.left() + w <= x_right {
        (btn.left().max(sr.left() + 4.0), Align2::LEFT_TOP)
    } else {
        ((btn.right() - w).max(sr.left() + 4.0), Align2::LEFT_TOP)
    };
    let below = btn.bottom() + gap;
    let above = btn.top() - gap;
    if below + h <= sr.bottom() - 4.0 {
        (egui::pos2(x, below), top)
    } else if above - h >= sr.top() + 4.0 {
        (egui::pos2(x, above), Align2::LEFT_BOTTOM)
    } else {
        // 上下一共放不下：贴着上缘往下画，高度交给菜单内部滚动。
        (egui::pos2(x, (sr.top() + 4.0).max(below.min(sr.bottom() - h - 4.0))),
         Align2::LEFT_TOP)
    }
}

fn body_font(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }

/// 菜单上一次实测到的高度（按菜单种类缓存）。翻转判定要用真实高度，
/// 但高度只有画完才知道；缓存上一次的值即可，首帧用保守默认值。
fn menu_height_hint(d: &Draw, menu: MenuId) -> f32 {
    // 「新建」按内容算（容器行 + 每个分组），不读实测值：它内部是滚动区，
    // 实测值恒等于视口高度，历史值一旦偏小就永远长不回去。
    if matches!(menu, MenuId::NewItem | MenuId::SubNew) {
        // 卡片高度自适应内容，只按屏幕比例封顶；固定加高已经删掉。
        return (new_menu_wanted_h(d) + POPUP_MARGIN * 2.0).min(new_menu_cap_h(d));
    }    let id = Id::new(("zf-menu-h", menu_token(menu)));
    d.ctx.data(|m| m.get_temp::<f32>(id)).unwrap_or(260.0)
}

fn menu_height_remember(d: &Draw, menu: MenuId, h: f32) {
    if h <= 1.0 { return; }
    let id = Id::new(("zf-menu-h", menu_token(menu)));
    d.ctx.data_mut(|m| m.insert_temp(id, h));
}

/// 菜单落位：默认从锚点向右下展开，右侧或下方放不下就翻到左/上。
/// 返回 `(fixed_pos, pivot)`——pivot 决定 Area 用哪个角对齐 `fixed_pos`，
/// 因此无需事先知道精确高度也能向左/向上生长。
fn menu_place(d: &Draw, menu: MenuId, anchor: Pos2) -> (Pos2, Align2) {
    // 按钮下拉：贴按钮正下方；右键菜单没有锚点按钮，继续跟指针。
    if let Some(btn) = menu_anchor(d) {
        let sr = d.ctx.screen_rect();
        return menu_place_below_in(sr, menu_outer_width(d, menu),
                                   menu_height_hint(d, menu), btn);
    }
    menu_place_pointer(d, menu, anchor)
}

/// 纯指针落位（右键菜单、子菜单）：锚点就是鼠标/父行位置。
fn menu_place_pointer(d: &Draw, menu: MenuId, anchor: Pos2) -> (Pos2, Align2) {
    let sr = d.ctx.screen_rect();
    let w = menu_outer_width(d, menu);
    let h = menu_height_hint(d, menu);
    menu_place_in(sr, w, h, anchor)
}

/// `menu_place` 的纯几何部分：给定窗口客户区、菜单宽高与锚点，返回落位与
/// 对齐角。右侧放不下就向左长、下方放不下就向上长；翻转后仍越过左/上缘时
/// 把位置推回窗口内（pivot 保证菜单整个在锚点那一侧）。
fn menu_place_in(sr: Rect, w: f32, h: f32, anchor: Pos2) -> (Pos2, Align2) {
    const GAP: f32 = 2.0;
    // 翻转前留的余量。菜单高度是「上一帧实测值」，与当前可用空间常常只差
    // 几像素；没有余量时菜单会在「向下 / 向上」之间来回翻，整块卡片和
    // 模糊底跟着跳（用户看到的「歪」）。24pt 滞回吃掉这点抖动。
    const HYST: f32 = 24.0;
    let flip_x = anchor.x + w + GAP > sr.right();
    // 下方放得下就不翻；只有「下方确实不够、且上方明显更宽裕」才翻。
    let room_below = sr.bottom() - anchor.y;
    let room_above = anchor.y - sr.top();
    let flip_y = anchor.y + h + GAP > sr.bottom() + HYST && room_above > room_below;
    let pivot = match (flip_x, flip_y) {
        (false, false) => Align2::LEFT_TOP,
        (true, false) => Align2::RIGHT_TOP,
        (false, true) => Align2::LEFT_BOTTOM,
        (true, true) => Align2::RIGHT_BOTTOM,
    };
    let mut p = anchor;
    if flip_x { p.x = p.x.max(sr.left() + w + GAP); }
    if flip_y { p.y = p.y.max(sr.top() + h + GAP); }
    (p, pivot)
}

/// 菜单内容区可用的最大高度（逻辑点）。
///
/// 菜单是主窗口内的 `Area`，画不出客户区；窗口被拖小后一张长菜单的底部
/// 会被窗口边界直接裁掉。这里按「锚点到它所朝那条窗口边」的真实余量给
/// 上限，超出部分交给 `menu_scroll_body` 内部滚动，最后一行永远够得着。
/// 向上展开（pivot 含 BOTTOM）时余量从锚点往上算。
fn menu_scroll_max_h(d: &Draw, anchor: Pos2, pivot: Align2) -> f32 {
    menu_scroll_max_h_in(d.ctx.screen_rect(), anchor, pivot)
}

/// `menu_scroll_max_h` 的纯几何部分（便于单测）。
fn menu_scroll_max_h_in(sr: Rect, anchor: Pos2, pivot: Align2) -> f32 {
    const PAD: f32 = 8.0;
    let room = if matches!(pivot, Align2::LEFT_BOTTOM | Align2::RIGHT_BOTTOM) {
        anchor.y - sr.top()
    } else {
        sr.bottom() - anchor.y
    };
    (room - PAD).max(POPUP_ITEM_H * 3.0)
}

/// 菜单主体：内容不超过 `max_h` 时行为完全不变；超过就套一层滚动区。
/// 返回**内容**的真实高度（未滚动时就是实际高，滚动时是内部内容高）。
///
/// 判定必须用「内容高」而不是「卡片高」：一旦切到滚动，卡片高被压成
/// `max_h`，若拿它当下一帧的 hint，`hint_h <= max_h` 立刻成立，滚动区被
/// 撤掉、菜单恢复全高，下一帧又超限……菜单就在「滚动 / 占满」之间反复
/// 跳（用户看到的「右键菜单直接占满整屏」）。所以滚动分支返回的是内部
/// 内容高（稳定后 > max_h），判定才不会再退回全高。
fn menu_scroll_body(ui: &mut Ui, max_h: f32, hint_h: f32,
                    body: impl FnOnce(&mut Ui)) -> f32 {
    if hint_h <= max_h {
        let before = ui.min_rect().height();
        body(ui);
        return (ui.min_rect().height() - before).max(0.0);
    }
    let inner = ui.available_width();
    compact_scroll(ui);
    // `max_h` 是「卡片可占的最大高」，里面要扣掉上下内边距才是滚动区高度，
    // 否则卡片外框会比可用空间多出两个 padding，底边超出窗口被裁。
    let list_h = (max_h - POPUP_MARGIN * 2.0).max(POPUP_ITEM_H * 2.0);
    let out = egui::ScrollArea::vertical()
        .id_salt("zf-menu-scroll")
        .max_height(list_h)
        .min_scrolled_height(list_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(inner);
            body(ui);
            ui.min_rect().height()
        });
    // 卡片高（max_h 封顶），但**内容高**要按内部真实高度回报，供下一帧判定。
    out.inner.max(out.content_size.y)
}

/// 入场/退场沿展开方向滑动：向下展开的菜单从上方滑入、向上展开的从下方
/// 滑入，向左展开的从右侧滑入。`k` 是"尚未展开的比例"（入场时 1→0，
/// 退场时 0→1 的反向），菜单始终朝自己生长的那条边收放。
fn menu_slide(pivot: Align2, k: f32) -> egui::Vec2 {
    let (mut dx, mut dy) = (0.0, 0.0);
    match pivot {
        Align2::LEFT_TOP => dy = -8.0,     // 向下展开：从上方滑入
        Align2::LEFT_BOTTOM => dy = 8.0,   // 向上展开：从下方滑入
        Align2::RIGHT_TOP => dx = 8.0,     // 向左展开：从右侧滑入
        Align2::RIGHT_BOTTOM => { dx = 8.0; dy = 8.0; }
        _ => {}
    }
    egui::vec2(dx * k, dy * k)
}

/// 右键菜单与设置下拉共用的弹层尺寸/描边参数。下拉不再自带一套近似值，
/// 否则两种菜单在同一主题下会呈现出不同的圆角、行距和边框。
const POPUP_CORNER: u8 = 10;
const POPUP_MARGIN: f32 = 7.0;
const POPUP_ITEM_H: f32 = 30.0;
/// 分组分隔线占的高度（见 `menu_sep`）：1pt 线 + 上下各 3pt 留白。
const MENU_SEP_H: f32 = 7.0;
/// 悬停展开「打开」子菜单前的驻留时间。立即展开会让指针只是路过就弹出
/// 一整片应用列表，想点右邻格子还得先绕开。
const OPEN_SUB_DELAY: f32 = 0.5;
/// 下拉展开/收拢总时长。比右键菜单 anim::NORMAL（0.20）更短：下拉多一段
/// 内容延迟淡入，用同样的秒数会显得拖沓。
const DROPDOWN_ANIM: f32 = 0.13;

fn popup_shadow_color(t: Theme) -> Color32 {
    Color32::from_black_alpha(if t.dark { 110 } else { 34 })
}

/// Measure text without a painter, so a popup can be sized before it is drawn.
fn text_w(ctx: &Context, s: &str, size: f32) -> f32 {
    ctx.fonts(|f| f.layout_no_wrap(s.to_owned(), body_font(size), Color32::WHITE).size().x)
}

/// Space one list row needs: 30 pt icon gutter, the label, 8 pt clearance,
/// then either the shortcut hint (16 pt pad + text) or a chevron, 8 pt right
/// padding, and 4 pt for the row's `shrink2(2, 0)` inset.
fn row_need(d: &Draw, label: &str, hint: f32, arrow: bool) -> f32 {
    let tail = if arrow { 28.0 } else if hint > 0.0 { 16.0 + hint } else { 0.0 };
    30.0 + text_w(d.ctx, label, 12.5) + 8.0 + tail + 8.0 + 4.0
}

/// 当前有效的「+」菜单注入条目。先克隆成 owned 值，避免渲染时与 `&mut Draw` 冲突。
fn tab_bar_injections(d: &Draw) -> Vec<zenfile_core::plugins::UiInjectItem> {
    use zenfile_core::plugins::{parse_ui_inject, ExtensionPoint};
    d.plugins.active_contributions(ExtensionPoint::UiInject)
        .into_iter()
        .filter_map(parse_ui_inject)
        .filter(|item| item.menu == "tab_bar" && !item.label.is_empty())
        .collect()
}

/// Width of a menu's content area, measured row by row. A fixed 256 pt body
/// left a large dead area once labels stopped being centred; combining the
/// single longest label with the single longest hint would instead truncate
/// rows where a long label actually has no hint.
fn menu_body_width(d: &Draw, menu: MenuId) -> f32 {
    let sc = |c: Cmd| text_w(d.ctx, &d.shortcuts.label(c), 11.0);
    let check = MENU_CHECK_W;
    let rows: Vec<(&str, f32, bool)> = match menu {
        MenuId::TabBar => vec![
            ("新建标签页", sc(Cmd::NewTab), false),
            ("显示/隐藏导航窗格", 0.0, false),
            ("显示/隐藏预览窗格", 0.0, false),
            ("切换深色/浅色主题", 0.0, false),
            ("设置", sc(Cmd::OpenSettings), false),
            ("退出", 0.0, false),
        ],
        // Tab titles are arbitrary paths; keep a readable fixed width.
        MenuId::TabOverflow(_) => vec![],
        MenuId::TabContext(..) => vec![
            ("复制标签页", 0.0, false),
            ("新建标签页", sc(Cmd::NewTab), false),
            ("移至新窗口", 0.0, false),
            ("重新加载", sc(Cmd::RefreshTab), false),
            ("复制标签页路径", 0.0, false),
            ("左右拆分", 0.0, false),
            ("上下拆分", 0.0, false),
            ("关闭标签页", sc(Cmd::CloseTab), false),
            ("关闭其他标签页", sc(Cmd::CloseOtherTabs), false),
            ("关闭右侧标签页", sc(Cmd::CloseRightTabs), false),
        ],
        MenuId::NewItem | MenuId::SubNew => vec![
            // 底部固定只有一行「编辑菜单」；这里的行只参与宽度估算。
            ("编辑菜单", 0.0, false),
        ],
        MenuId::Sort | MenuId::SubSort => vec![
            ("名称", check, false), ("修改日期", check, false),
            ("类型", check, false), ("大小", check, false),
            ("反转排序方向", 0.0, false),
        ],
        MenuId::ColumnHeader => vec![
            ("名称", check, false), ("修改日期", check, false),
            ("类型", check, false), ("大小", check, false),
            ("扩展名", check, false), ("所在位置", check, false),
            ("恢复默认列", 0.0, false),
        ],
        MenuId::View | MenuId::SubView => vec![
            ("详细信息", check, false), ("列表", check, false),
            ("大图标", check, false), ("显示隐藏的项目", 0.0, false),
            ("预览窗格", 0.0, false),
        ],
        MenuId::More => vec![
            ("新建窗口", 0.0, false),
            ("文件操作", 0.0, false), ("设置", sc(Cmd::OpenSettings), false),
        ],
        MenuId::Blank | MenuId::Context(_) => vec![
            ("重命名", sc(Cmd::RenameStart), false),
            ("解除占用", 0.0, false),
            ("打开方式", 0.0, true),
            ("格式化…", text_w(d.ctx, "分配单位", 11.0), false),
            ("清理内存", text_w(d.ctx, "扫描占用", 11.0), false),
            ("复制路径", 0.0, false),
            ("新建", 0.0, true), ("查看", 0.0, true), ("排序方式", 0.0, true),
            ("显示/隐藏预览窗格", 0.0, false),
            ("在此处新建标签页", sc(Cmd::NewTab), false),
            // 内置压缩包插件贡献的条目参与宽度计算，避免菜单被裁窄。
            ("解压到同名文件夹", 0.0, false),
            ("压缩为 tar.gz", 0.0, false),
            ("文件安全检验", 0.0, false),
        ],
        MenuId::NavPane => vec![
            ("在新标签页打开", 0.0, false), ("固定到快速访问", 0.0, false),
            ("解除占用", 0.0, false),
        ],
        // 收藏项菜单的尺寸由快捷格决定（见 menu_body_width）。
        MenuId::FavItem => vec![
            ("打开", 0.0, true), ("刷新", 0.0, false), ("重命名", 0.0, false),
            ("属性", 0.0, false), ("复制", 0.0, false), ("剪切", 0.0, false),
            ("删除", 0.0, false), ("粘贴", 0.0, false),
            ("取消收藏", 0.0, false), ("置顶", 0.0, false),
            ("上移", 0.0, false), ("下移", 0.0, false),
        ],
        // 阅读器专属菜单：两种文档类型各有一套条目；插入项收进两个子菜单。
        MenuId::ReaderText => vec![
            ("排版 / 源码切换", 0.0, false), ("立即保存", 0.0, false),
            ("全选", 0.0, false), ("复制", 0.0, false),
            ("剪切", 0.0, false), ("粘贴", 0.0, false),
            ("插入", 0.0, true), ("自动检测编码", 0.0, false),
            ("用系统程序打开", 0.0, false),
        ],
        MenuId::ReaderMarkdown => vec![
            ("排版 / 源码切换", 0.0, false), ("立即保存", 0.0, false),
            ("插入文字", 0.0, true), ("插入多媒体", 0.0, true),
            ("用系统程序打开", 0.0, false),
        ],
        MenuId::ReaderInsertText => vec![
            ("插入标题", 0.0, false), ("插入粗体", 0.0, false),
            ("插入斜体", 0.0, false), ("插入代码块", 0.0, false),
            ("插入链接", 0.0, false), ("插入表格", 0.0, false),
            ("插入公式", 0.0, false),
        ],
        MenuId::ReaderInsertMedia => vec![
            ("插入图片…", 0.0, false), ("插入附件链接", 0.0, false),
            ("插入视频链接", 0.0, false),
        ],
        MenuId::ReaderInsertPlain => vec![
            ("追加空行", 0.0, false), ("插入时间戳", 0.0, false),
            ("插入分隔线", 0.0, false),
        ],
        // One horizontal row of four icon+label cells, not a list of rows.
        MenuId::PortableDevice => vec![
            ("在 ZenFile 中打开", 0.0, false),
            ("在资源管理器中打开", 0.0, false),
        ],
        MenuId::Recycle => vec![
            ("还原", 0.0, false),
            ("永久删除", 0.0, false),
            ("清空回收站", 0.0, false),
            ("刷新", 0.0, false),
        ],
        // Shell 动词标签运行时才知道，逐条量宽，避免长应用名被裁切。
        // 「打开方式」是固定行，不来自快照，要单独计入。
        MenuId::ShellOpenWith => {
            let mut rows: Vec<(&str, f32, bool)> = vec![("打开方式", 0.0, false)];
            rows.extend(d.shell_menu.items.iter()
                .filter(|v| v.cat == crate::shellmenu::ShellCategory::OpenWith)
                .map(|v| (v.label.as_str(), 0.0, false)));
            rows
        }
        MenuId::ShellOther => d.shell_menu.items.iter()
            .filter(|v| v.cat != crate::shellmenu::ShellCategory::OpenWith)
            .map(|v| (v.label.as_str(), 0.0, false))
            .collect(),
        MenuId::Text(_) | MenuId::Crumbs(_) => vec![],
        // 键位菜单的内容按打开瞬间的快照定宽，这里只给一个合理下限。
        MenuId::Keys => d.press.status_hints.iter()
            .map(|(label, chord, _)| (label.as_str(), text_w(d.ctx, chord, 11.0), false))
            .collect(),
    };
    let mut w = match menu {
        MenuId::TabOverflow(_) => 190.0,
        MenuId::ReaderText => 200.0,
        MenuId::ReaderMarkdown => 200.0,
        MenuId::ReaderInsertText | MenuId::ReaderInsertMedia
        | MenuId::ReaderInsertPlain => 194.0,
        // 232 * 0.75: the first version of this popup was noticeably too big.
        MenuId::Text(_) => 174.0,
        MenuId::Crumbs(_) => 240.0,
        _ => rows.iter().fold(160.0_f32, |acc, (label, hint, arrow)| {
            acc.max(row_need(d, label, *hint, *arrow))
        }),
    };
    if matches!(menu, MenuId::TabBar) {
        for item in tab_bar_injections(d) {
            w = w.max(row_need(d, &item.label, 0.0, false));
        }
    }
    // The context menu's quick-action grid needs four readable cells.
    if matches!(menu, MenuId::Blank | MenuId::Context(_) | MenuId::FavItem) {
        w = w.max(4.0 * 46.0);
    }
    // 「打开」子菜单顶部现在是四格（当前标签 / 新标签 / 新窗口 / 资源管理器），
    // 每格要容下「资源管理器」这五个字，所以最小宽度按 4×62 算，
    // 同时这一层允许比别处宽一点，免得长应用名被截断。
    if matches!(menu, MenuId::ShellOpenWith) {
        // 目录右键这一行最多 5 格（当前/新标签/分屏/新窗口/资源管理器）。
        w = w.max(5.0 * 60.0);
        return w.clamp(160.0, 360.0);
    }
    // 「新建」是四列类型面板：每格要放得下「Markdown」这种 8 字符短名。
    // 节距就是格子宽（`NEW_TILE_W`），不额外放宽——格子越宽图标之间越空。
    if matches!(menu, MenuId::NewItem | MenuId::SubNew) {
        return w.max(4.0 * NEW_TILE_W).clamp(4.0 * NEW_TILE_W, 380.0);
    }
    // 「查看」是一行三格的布局网格，宽度按格子节距给，别按文字行的宽度收窄。
    if matches!(menu, MenuId::View | MenuId::SubView) {
        return w.max(VIEW_COLS as f32 * VIEW_CELL_W)
            .clamp(VIEW_COLS as f32 * VIEW_CELL_W, 300.0);
    }
    w.clamp(160.0, 240.0)
}

fn menu_outer_width(d: &Draw, menu: MenuId) -> f32 { menu_body_width(d, menu) + 14.0 }

fn text(p: &Painter, pos: Pos2, anchor: Align2, s: &str, size: f32, color: Color32) {
    p.text(pos, anchor, s.to_owned(), body_font(size), color);
}

fn width(p: &Painter, s: &str, size: f32) -> f32 {
    p.layout_no_wrap(s.to_owned(), body_font(size), Color32::WHITE).size().x
}

fn fit(p: &Painter, s: &str, size: f32, max_w: f32) -> String {
    if max_w <= 8.0 { return String::new(); }
    if width(p, s, size) <= max_w { return s.to_owned(); }
    let chars: Vec<char> = s.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t = format!("{}…", chars[..mid].iter().collect::<String>());
        if width(p, &t, size) <= max_w { lo = mid; } else { hi = mid - 1; }
    }
    format!("{}…", chars[..lo].iter().collect::<String>())
}

/// Split a filename into at most TWO lines. Only when the second line still
/// overflows is it truncated with an ellipsis. A natural separator (space,
/// dot, underscore, hyphen, closing bracket) is preferred for the break so
/// words are not cut in the middle when avoidable.
fn fit_lines(p: &Painter, s: &str, size: f32, max_w: f32) -> Vec<String> {
    if max_w <= 8.0 { return vec![String::new()]; }
    if width(p, s, size) <= max_w { return vec![s.to_owned()]; }
    let chars: Vec<char> = s.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect();
        if width(p, &t, size) <= max_w { lo = mid; } else { hi = mid - 1; }
    }
    let mut cut = lo.max(1).min(chars.len());
    if cut < chars.len() {
        let floor = cut.saturating_sub(cut / 2);
        if let Some(pos) = (floor..cut).rev().find(|&i| {
            matches!(chars[i], ' ' | '.' | '_' | '-' | '~' | ')' | ']' | '}')
        }) {
            if pos >= 2 { cut = pos + 1; }
        }
    }
    let first: String = chars[..cut].iter().collect::<String>().trim_end().to_owned();
    let rest: String = chars[cut..].iter().collect::<String>().trim_start().to_owned();
    if rest.is_empty() { return vec![first]; }
    vec![first, fit(p, &rest, size, max_w)]
}

/// Draw a filename inside `r`, wrapping to a second line when needed. `center`
/// mirrors the anchor used by the label (tiles centre, rows left-align).
/// Windows filename rules enforced WHILE typing: forbidden glyphs, control
/// characters and the 255-character component limit. A trailing dot is only
/// rejected on commit (Windows silently strips it), not here, so typing
/// "report." followed by "txt" still works.
fn clean_rename_input(s: &mut String) {
    if s.is_empty() { return; }
    s.retain(|c| !c.is_control()
        && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'));
    if s.chars().count() > 255 {
        *s = s.chars().take(255).collect();
    }
}

fn paint_name(p: &Painter, r: Rect, center: bool, s: &str, size: f32, color: Color32) {
    let lines = fit_lines(p, s, size, r.width());
    let a = if center { Align2::CENTER_CENTER } else { Align2::LEFT_CENTER };
    let x = if center { r.center().x } else { r.left() };
    let lh = ((size * 1.25).max(13.0)).min(r.height().max(13.0));
    if lines.len() == 1 {
        text(p, egui::pos2(x, r.center().y), a, &lines[0], size, color);
    } else {
        text(p, egui::pos2(x, r.center().y - lh * 0.5), a, &lines[0], size, color);
        text(p, egui::pos2(x, r.center().y + lh * 0.5), a, &lines[1], size, color);
    }
}

/// 把文件名拆成「主体」和「扩展名（含那个点）」。目录、前导点（.gitignore）、
/// 末尾带点的名字都不算有扩展名。
fn split_ext(name: &str, is_dir: bool) -> Option<(&str, &str)> {
    if is_dir { return None; }
    let i = name.rfind('.')?;
    if i == 0 || i + 1 >= name.len() { return None; }
    Some((&name[..i], &name[i..]))
}

/// 扩展名淡化的混合比例。所有视图共用同一个值，切换布局时观感一致；
/// 0.72 在深色主题下把扩展名压到约 40% 亮度，浅色主题同样有明确层次。
const EXT_DIM: f32 = 0.72;

/// 居中的两行标签，扩展名单独淡化。与 `paint_name` 的多行排版一致，
/// 只是把主体与扩展名拆成两段颜色画（网格视图专用）。
fn paint_name_ext_centered(p: &Painter, r: Rect, name: &str, is_dir: bool,
                           size: f32, color: Color32, ext_color: Color32) {
    let Some((base, ext)) = split_ext(name, is_dir) else {
        paint_name(p, r, true, name, size, color);
        return;
    };
    let full = format!("{base}{ext}");
    let total_w = width(p, &full, size);
    let lh = ((size * 1.25).max(13.0)).min(r.height().max(13.0));
    if total_w <= r.width() || r.height() < lh * 2.0 {
        // 单行放得下（或高度只够一行）：整行居中，主体与扩展名分色。
        let head = fit(p, base, size, (r.width() - width(p, ext, size)).max(12.0));
        let head_w = width(p, &head, size);
        let ext_w = width(p, ext, size);
        let x0 = r.center().x - (head_w + ext_w) / 2.0;
        text(p, egui::pos2(x0, r.center().y), Align2::LEFT_CENTER, &head, size, color);
        let gap = if head.ends_with('…') { 1.0 } else { 0.0 };
        text(p, egui::pos2(x0 + head_w + gap, r.center().y), Align2::LEFT_CENTER,
             ext, size, ext_color);
        return;
    }
    // 两行：第一行放主体（可截断），第二行放扩展名（淡化）。
    let head = fit(p, base, size, r.width());
    let y1 = r.center().y - lh * 0.5;
    let y2 = r.center().y + lh * 0.5;
    text(p, egui::pos2(r.center().x, y1), Align2::CENTER_CENTER, &head, size, color);
    text(p, egui::pos2(r.center().x, y2), Align2::CENTER_CENTER, ext, size, ext_color);
}

/// 列表里的文件名：扩展名用更淡的颜色单独画，扫一眼就能把「名字」和
/// 「这是哪种文件」分开。名字太长时先截名字，扩展名尽量留完整。
fn paint_name_ext(p: &Painter, r: Rect, name: &str, is_dir: bool,
                  size: f32, color: Color32, ext_color: Color32) {
    let Some((base, ext)) = split_ext(name, is_dir) else {
        paint_name(p, r, false, name, size, color);
        return;
    };
    let ew = width(p, ext, size);
    let room = (r.width() - ew).max(12.0);
    let head = fit(p, base, size, room);
    let y = r.center().y;
    text(p, egui::pos2(r.left(), y), Align2::LEFT_CENTER, &head, size, color);
    let hw = width(p, &head, size);
    // 名字被截断时，扩展名紧跟在省略号后面会显得粘在一起，稍微让开一点。
    let gap = if head.ends_with('…') { 1.0 } else { 0.0 };
    text(p, egui::pos2(r.left() + hw + gap, y), Align2::LEFT_CENTER, ext, size, ext_color);
}

/// ONE definition of where a filename lives in each view mode. Both the
/// normal label and the inline rename editor use it, so the edit text starts
/// at exactly the same pixel as the name it replaces and the edit plate
/// covers the whole name region (nothing can leak out behind it).
/// 行内重命名编辑框：宽度跟随当前文字长度，只包住文件名，不再占满名称列。
/// 图标视图沿用两行标签矩形，保持与 paint_name 完全一致的多行排版。
/// 进入内联重命名时默认选中的字符数：文件名主体，不含扩展名和那个点。
///
/// 新建「文本文档.txt」后直接打字应该得到「我的文档.txt」，而不是把
/// `.txt` 一起打掉。目录名没有扩展名语义（「my.folder」是完整名字），
/// 前导点（「.gitignore」）也不是扩展名分隔符，这两种都整名选中。
fn rename_seed_len(name: &str, is_dir: bool) -> usize {
    if is_dir {
        return name.chars().count();
    }
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].chars().count(),
        _ => name.chars().count(),
    }
}

/// 内联重命名编辑框。与名称标签共用 `name_geometry`，所以框正好压在原名上；
/// 首次进入时全选名字，打字即替换。
///
/// 文本缓冲由 `Draw::rename` 持有（UI 每帧写回），Enter / Escape 由
/// `draw_all` 在行循环之前统一处理——这样目标行滚出视口也不会丢键。
fn draw_inline_rename(d: &mut Draw, ui: &mut Ui, e: &Entry, item_rect: Rect,
                      mode: ViewMode, z: f32) {
    let Some((rl, _, name, need_focus)) = d.rename.clone() else { return };
    if rl != d.active_leaf { return; }
    if d.rename_path.as_ref().map(|p| p != &e.path).unwrap_or(true) { return; }
    // 与 paint_row 取同一份列几何：名称列被拖到别处时编辑框也要跟过去。
    let (name_x, name_w) = match d.pane_cells.iter().find(|c| c.id == ColumnId::Name) {
        Some(c) => (c.x, c.w),
        None => (item_rect.left(), item_rect.width() - 20.0),
    };
    let fs = (12.5 * z).clamp(10.5, 16.0);
    let (nr, centered) = name_geometry(mode, item_rect, z, name_w, name_x);
    let mut buf = name;
    let ep = ui.painter();
    let er = inline_edit_rect(mode, nr, width(ep, &buf, fs), fs);
    d.press.rename_rect = Some(er);
    // 底板必须盖住原名：框宽随文本增长，但原名更长时会从右侧露出来。
    ep.rect_filled(er, CornerRadius::same(3), d.theme.surface);
    ep.rect_stroke(er.shrink(0.5), CornerRadius::same(3),
                   Stroke::new(1.0_f32, d.theme.accent), egui::StrokeKind::Inside);

    let rsp = if mode.is_grid() {
        // 图标视图的名称是 1~2 行标签，必须用多行编辑器对齐，否则会错半行。
        ui.put(er, egui::TextEdit::multiline(&mut buf)
            .id(Id::new("zf-rename"))
            .frame(false)
            .margin(egui::Margin { left: RENAME_PAD as i8, right: RENAME_PAD as i8, top: 0, bottom: 0 })
            .font(body_font(fs))
            .text_color(d.theme.text)
            .desired_width(er.width())
            .desired_rows(2)
            .horizontal_align(if centered { egui::Align::Center } else { egui::Align::LEFT })
            .vertical_align(egui::Align::Center))
    } else {
        ui.put(er, egui::TextEdit::singleline(&mut buf)
            .id(Id::new("zf-rename"))
            .frame(false)
            .margin(egui::Margin { left: RENAME_PAD as i8, right: RENAME_PAD as i8, top: 0, bottom: 0 })
            .font(body_font(fs))
            .text_color(d.theme.text)
            .desired_width(er.width())
            .vertical_align(egui::Align::Center))
    };
    // egui 消费完本帧输入之后再清洗：控制字符永远进不了文件名。
    let raw = buf.clone();
    clean_rename_input(&mut buf);
    let edited = buf != raw;
    if need_focus {
        rsp.request_focus();
        // 首次进入全选，直接打字就是替换。
        let mut st = egui::widgets::text_edit::TextEditState::load(ui.ctx(), rsp.id)
            .unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(buf.chars().count()))));
        st.store(ui.ctx(), rsp.id);
    } else if edited {
        // 被截断后把光标收回缓冲区内。
        let mut st = egui::widgets::text_edit::TextEditState::load(ui.ctx(), rsp.id)
            .unwrap_or_default();
        let n = buf.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(n), egui::text::CCursor::new(n))));
        st.store(ui.ctx(), rsp.id);
    }
    if let Some(x) = d.rename.as_mut() {
        x.2 = buf;
        x.3 = false;
    }
}

/// 重命名框左右内边距：文字与描边之间留出这点距离，否则首字会压住左框线。
const RENAME_PAD: f32 = 5.0;

fn inline_edit_rect(mode: ViewMode, nr: Rect, text_w: f32, fs: f32) -> Rect {
    if mode.is_grid() { return nr; }
    // 框向左扩 RENAME_PAD，宽度上限要同步收窄，右缘才不会越过名称列。
    let max_w = (nr.width() - RENAME_PAD).max(38.0);
    // 左右各留 RENAME_PAD，文字不会压到描边上；原来的 +14 是从左缘算的
    // 总宽，现在按两侧内边距算才和 TextEdit 的 margin 对得上。
    let w = (text_w + RENAME_PAD * 2.0 + 4.0).clamp(38.0, max_w);
    // A collapsed row can be shorter than the minimum edit height; keep the
    // upper bound >= the lower bound so f32::clamp never panics.
    let h = (fs * 1.85).clamp(20.0, nr.height().max(20.0));
    Rect::from_min_size(
        egui::pos2(nr.left() - RENAME_PAD, nr.center().y - h / 2.0),
        egui::vec2(w, h),
    )
}

/// 详情视图名称单元格内的图标左内缩：图标画在单元格绝对左缘会压住列分隔
/// 线（离竖线只剩 1px），整组内容看起来顶在窗格边上。10 = 旧版基准，与
/// 表头文字（`paint_head_cell` 的 +6）同一量级。
const ROW_ICON_INSET: f32 = 10.0;
/// 图标右缘到文件名的净空，与旧版 `rect.left()+16+icon_s` 对 +10 图标一致。
const ROW_ICON_GAP: f32 = 6.0;

/// `left` 是名称列在 column_layout 里的实际左边缘（其它视图模式传 rect.left()）。
/// 列被拖动重排后 Name 不一定在第一列，图标/文字/编辑框必须跟着它走。
fn name_geometry(mode: ViewMode, rect: Rect, z: f32, name_w: f32, left: f32) -> (Rect, bool) {
    if mode.is_grid() {
        // 网格：图标下方 1~2 行标签。平铺视图图标在左、文字在右，单独处理。
        if mode == ViewMode::Tiles {
            let icon_s = mode.icon_px() * z;
            let x = rect.left() + icon_s + 18.0;
            return (Rect::from_min_max(
                egui::pos2(x, rect.top() + 6.0),
                egui::pos2((rect.right() - 8.0).max(x + 20.0), rect.bottom() - 6.0),
            ), false);
        }
        let top = rect.top() + (mode.icon_px() + 20.0) * z;
        return (Rect::from_min_size(
            egui::pos2(rect.left() + 6.0, top),
            egui::vec2((rect.width() - 12.0).max(20.0),
                       (rect.bottom() - top).max(24.0)),
        ), true);
    }
    match mode {
        ViewMode::List => {
            let icon_s = (mode.row_icon() * z).clamp(14.0, 30.0);
            let x = rect.left() + 14.0 + icon_s;
            (Rect::from_min_max(
                egui::pos2(x, rect.top() + 1.0),
                egui::pos2((rect.right() - 6.0).max(x + 20.0), rect.bottom() - 1.0),
            ), false)
        }
        ViewMode::Content => {
            // 内容视图：与详细信息共用列几何，名字在行上半、类型与大小在下半。
            let icon_s = (mode.row_icon() * z).clamp(18.0, 34.0);
            let x = left + ROW_ICON_INSET + icon_s + ROW_ICON_GAP;
            let right = (left + name_w - 6.0).min(rect.right() - 6.0);
            let w = (right - x).max(20.0);
            (Rect::from_min_size(
                egui::pos2(x, rect.top() + 4.0),
                egui::vec2(w, 17.0),
            ), false)
        }
        _ => {
            let icon_s = (mode.row_icon() * z).clamp(14.0, 30.0);
            let x = left + ROW_ICON_INSET + icon_s + ROW_ICON_GAP;
            let right = (left + name_w - 6.0).min(rect.right() - 6.0);
            (Rect::from_min_max(
                egui::pos2(x, rect.top() + 1.0),
                egui::pos2(right.max(x + 20.0), rect.bottom() - 1.0),
            ), false)
        }
    }
}

/// 「新建」格子里的图标：注册表发现来的类型优先用**该文件类型自己登记的
/// 图标**（`HKCR\<ProgID>\DefaultIcon`，也就是装那个软件时一起注册的），
/// 拿不到才退回我们自己的 SVG 彩色图标。
fn paint_tile_icon(d: &mut Draw, p: &Painter, spec: &crate::newitem::NewSpec, rect: Rect) {
    if spec.key.starts_with("ext:") && !spec.ext.is_empty() {
        if let Some(src) = crate::newitem::progid_icon(&spec.ext) {
            if let Some(tex) = crate::openwith::icon_texture(d.ctx, &src) {
                p.image(tex.id(), rect,
                        Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE);
                return;
            }
        }
    }
    paint_icon(d, p, crate::newitem::color_icon(spec), rect);
}

fn paint_icon(d: &mut Draw, p: &Painter, icon: ColorIcon, rect: Rect) {
    paint_icon_alpha(d, p, icon, rect, 1.0);
}

fn paint_icon_alpha(d: &mut Draw, p: &Painter, icon: ColorIcon, rect: Rect, alpha: f32) {
    let px = rect.width().round().max(12.0) as u32;
    if let Some(tex) = d.icons.get(d.ctx, icon, px) {
        p.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * alpha) as u8),
        );
    } else {
        let c = d.theme.text_faint;
        mono_icon(d, p, MonoIcon::Document, rect, anim::dim(c, 1.0 - alpha));
    }
}

fn flat_button(
    d: &mut Draw,
    ui: &Ui,
    rect: Rect,
    icon: MonoIcon,
    label: Option<&str>,
    enabled: bool,
    key: &str,
    // 右侧补一个下拉箭头：这个按钮点开的是菜单，不是立刻执行命令。
    arrow: bool,
) -> Response {
    let r = ui.interact(rect, ui.id().with(key), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let hover = anim::fade(d.ctx, ("btn-hover", key), enabled && r.hovered(), anim::HOVER);
    if hover > 0.001 {
        // 地址栏左侧的后退/前进/向上/刷新箭头同样要有明显反馈：旧的
        // control_hover 与 chrome 底色只差十几级，几乎看不出来。
        let hi = anim::mix(t.control_bg, t.accent, 0.14);
        let edge = anim::mix(t.control_border, t.accent, 0.28);
        p.rect_filled(rect, CornerRadius::same(4), anim::dim(hi, hover));
        p.rect_stroke(rect, CornerRadius::same(4),
                      Stroke::new(1.0_f32, anim::dim(edge, hover * 0.7)),
                      egui::StrokeKind::Inside);
    }
    let down = enabled && r.hovered() && d.ctx.input(|i| i.pointer.primary_down());
    let press = anim::fade(d.ctx, ("btn-press", key), down, anim::FAST);
    if press > 0.001 {
        p.rect_filled(anim::scale(rect, 1.0 - 0.05 * press), CornerRadius::same(4),
                      anim::dim(t.row_selected, press * 0.6));
    }
    let fg = if enabled { t.text } else { t.text_faint };
    // Centre the icon+label group inside the button's click rectangle. The
    // chevron sits in its own slice on the right, so the group is shifted left
    // by exactly that slice instead of overlapping it.
    let arrow_w = if arrow && label.is_some() { CHIP_ARROW_W } else { 0.0 };
    let x0 = match label {
        Some(l) => rect.center().x - (16.0 + 8.0 + width(p, l, 12.5) + arrow_w) * 0.5,
        None => rect.center().x - 8.0,
    };
    let ir = Rect::from_min_size(egui::pos2(x0, rect.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, icon, ir, fg);
    if let Some(l) = label {
        text(p, egui::pos2(x0 + 24.0, rect.center().y), Align2::LEFT_CENTER, l, 12.5, fg);
        if arrow_w > 0.0 {
            let cx = x0 + 24.0 + width(p, l, 12.5) + 4.0;
            mono_icon(d, p, MonoIcon::ChevronDown,
                      Rect::from_min_size(egui::pos2(cx, rect.center().y - 4.0),
                                          egui::vec2(8.0, 8.0)),
                      anim::mix(t.text_sub, t.text, hover * 0.6));
        }
    }
    r
}

fn mono_icon(d: &mut Draw, p: &Painter, icon: MonoIcon, rect: Rect, color: Color32) {
    // Quantise animated colours: an easing curve would otherwise produce a
    // brand-new rasterisation (and texture) on every frame of a hover fade.
    let q = |v: u8| ((v as f32 / 16.0).round() * 16.0).min(255.0) as u8;
    let color = Color32::from_rgba_unmultiplied(q(color.r()), q(color.g()), q(color.b()), q(color.a()));
    let px = rect.width().round().max(10.0) as u32;
    if let Some(tex) = d.mono_icons.get(d.ctx, icon, px, color) {
        p.image(tex.id(), rect,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
    }
}

fn mono_button(
    d: &mut Draw, ui: &Ui, rect: Rect, icon: MonoIcon,
    label: Option<&str>, enabled: bool, key: &str, icon_px: f32,
) -> Response {
    let r = ui.interact(rect, ui.id().with(key), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let hover = anim::fade(d.ctx, ("mb-hover", key), enabled && r.hovered(), anim::HOVER);
    if hover > 0.001 { p.rect_filled(rect, CornerRadius::same(4), anim::dim(t.control_hover, hover)); }
    let down = enabled && r.hovered() && d.ctx.input(|i| i.pointer.primary_down());
    let press = anim::fade(d.ctx, ("mb-press", key), down, anim::FAST);
    if press > 0.001 {
        p.rect_filled(anim::scale(rect, 1.0 - 0.05 * press), CornerRadius::same(4),
                      anim::dim(t.row_selected, press * 0.6));
    }
    let fg = if enabled { t.text } else { t.text_faint };
    let x0 = match label {
        Some(l) => rect.center().x - (icon_px + 8.0 + width(p, l, 12.5)) * 0.5,
        None => rect.center().x - icon_px * 0.5,
    };
    let icon_rect = Rect::from_min_size(
        egui::pos2(x0, rect.center().y - icon_px / 2.0),
        egui::vec2(icon_px, icon_px),
    );
    mono_icon(d, p, icon, icon_rect, fg);
    if let Some(l) = label {
        text(p, egui::pos2(x0 + icon_px + 8.0, rect.center().y),
             Align2::LEFT_CENTER, l, 12.5, fg);
    }
    r
}

fn color_button(d: &mut Draw, ui: &Ui, rect: Rect, icon: ColorIcon, label: &str, key: &str) -> Response {
    let r = ui.interact(rect, ui.id().with(key), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let hover = anim::fade(d.ctx, ("cb-hover", key), r.hovered(), anim::HOVER);
    if hover > 0.001 { p.rect_filled(rect, CornerRadius::same(4), anim::dim(t.control_hover, hover)); }
    paint_icon(d, p, icon, Rect::from_min_size(egui::pos2(rect.left() + 8.0, rect.center().y - 8.0), egui::vec2(16.0, 16.0)));
    text(p, egui::pos2(rect.left() + 30.0, rect.center().y), Align2::LEFT_CENTER, label, 12.5, t.text);
    let cr = Rect::from_min_size(egui::pos2(rect.right() - 15.0, rect.center().y - 5.0), egui::vec2(10.0, 10.0));
    mono_icon(d, p, MonoIcon::ChevronDown, cr, t.text_sub);
    r
}

fn separator(p: &Painter, x: f32, y0: f32, y1: f32, color: Color32) {
    p.line_segment([egui::pos2(x, y0), egui::pos2(x, y1)], Stroke::new(1.0_f32, color));
}

/// Horizontal rule. Several rows used to call `separator` with the right edge
/// as `y1`, which painted a stray full-height vertical line down the pane.
fn hline(p: &Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    p.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], Stroke::new(1.0_f32, color));
}

/// A SINGLE chevron that rotates from ">" (collapsed) to "v" (expanded).
/// Drawing two different glyphs at the same rect with complementary alphas
/// left both partially visible (the quantised alpha in `mono_icon` never
/// reaches a clean 0 during the fade), which looked like a black arrow
/// overlapping a light one. One shape cannot overlap itself.
fn paint_chevron(p: &Painter, r: Rect, expand: f32, color: Color32) {
    paint_chevron_turn(p, r, expand.clamp(0.0, 1.0) * 90.0, color);
}

/// Same single V-shaped chevron, rotated by an arbitrary angle in degrees.
/// 0 = ">" (open the flyout to the right), 180 = "<" (close it).
fn paint_chevron_turn(p: &Painter, r: Rect, deg: f32, color: Color32) {
    let c = r.center();
    let h = r.width().min(r.height()) * 0.27;
    let a = deg.to_radians();
    let (sin, cos) = a.sin_cos();
    let rot = |x: f32, y: f32| egui::pos2(c.x + x * cos - y * sin, c.y + x * sin + y * cos);
    let top = rot(-h * 0.55, -h);
    let tip = rot(h * 0.80, 0.0);
    let bottom = rot(-h * 0.55, h);
    let stroke = Stroke::new(1.6_f32, color);
    p.line_segment([top, tip], stroke);
    p.line_segment([tip, bottom], stroke);
}

/// A crisp 45-degree pencil for the flyout's edit button. The mono icon set
/// has no pencil; `rename.svg` is an I-beam inside brackets, which reads as a
/// book rather than "edit". Strokes keep it sharp at 14 px without a texture.
fn paint_pencil(p: &Painter, r: Rect, color: Color32, cut: Color32) {
    let a = egui::pos2(r.left() + 2.0, r.bottom() - 2.0); // graphite tip
    let b = egui::pos2(r.right() - 2.0, r.top() + 2.0);   // eraser end
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);
    p.line_segment([a, b], Stroke::new(3.4_f32, color));
    // The graphite/barrel seam is carved with the panel background.
    let s = egui::pos2(a.x + ux * 4.2, a.y + uy * 4.2);
    p.line_segment([egui::pos2(s.x + nx * 2.0, s.y + ny * 2.0),
                    egui::pos2(s.x - nx * 2.0, s.y - ny * 2.0)],
                   Stroke::new(1.2_f32, cut));
    p.line_segment([egui::pos2(b.x + nx * 2.1, b.y + ny * 2.1),
                    egui::pos2(b.x - nx * 2.1, b.y - ny * 2.1)],
                   Stroke::new(1.4_f32, color));
}

fn top_radius(r: u8) -> CornerRadius {
    CornerRadius { nw: r, ne: r, sw: 0, se: 0 }
}

// ---------------------------------------------------------------------------
// shell frame
// ---------------------------------------------------------------------------

/// A blueprinted strip: one kind, plus the ORDERED buttons that live inside
/// it. Bars carry their own chip list; a run of standalone button bricks is
/// folded into one strip with the same ordered list.
struct StripSpec {
    key: usize,
    kind: LayoutKind,
    chips: Vec<LayoutButton>,
    /// Owns the whole window width instead of starting after the side panes.
    full: bool,
    /// 0 = the only title row, 1 = upper row of a double title bar (window
    /// controls, no tabs), 2 = lower row (tabs, no window controls).
    title_role: u8,
}

fn collect_strips(cfg: &LayoutConfig, dock: LayoutDock) -> Vec<StripSpec> {
    let blocks = cfg.blocks(dock);
    let mut out = Vec::new();
    let title_count = blocks.iter().filter(|b| b.kind == LayoutKind::TitleBar).count();
    let mut title_seen = 0usize;
    let mut i = 0usize;
    while i < blocks.len() {
        if blocks[i].kind.is_button() {
            let key = i;
            let mut chips = Vec::new();
            while i < blocks.len() && blocks[i].kind.is_button() {
                if let LayoutKind::Button(b) = blocks[i].kind { chips.push(b); }
                i += 1;
            }
            out.push(StripSpec {
                key, kind: LayoutKind::Button(LayoutButton::More), chips,
                full: false, title_role: 0,
            });
        } else {
            // The real content list always lives in the CentralPanel. A
            // Content brick parked in a strip dock stays in the blueprint
            // (so it can be dragged back) but must not paint a redundant
            // "内容区" header above the actual list.
            if blocks[i].kind != LayoutKind::Content {
                let chips = cfg.bar_buttons(blocks[i].id)
                    .iter().map(|x| x.btn).collect();
                let role = if blocks[i].kind == LayoutKind::TitleBar {
                    title_seen += 1;
                    if title_count < 2 { 0 } else if title_seen == 1 { 1 } else { 2 }
                } else { 0 };
                out.push(StripSpec {
                    key: i, kind: blocks[i].kind, chips,
                    full: blocks[i].full_width(), title_role: role,
                });
            }
            i += 1;
        }
    }
    out
}

/// A stock bar keeps its original native flat chrome. As soon as the user
/// reorders / removes / adds one chip the SAME native flat buttons are drawn
/// from the blueprint's ordered list, so every drag is visible in the real
/// window instead of only in the settings preview.
fn chips_custom(kind: LayoutKind, chips: &[LayoutButton]) -> bool {
    let stock = kind.default_buttons();
    stock.len() != chips.len() || !stock.iter().zip(chips).all(|(a, b)| a == b)
}

fn strip_height(kind: LayoutKind) -> f32 {
    match kind {
        LayoutKind::TitleBar => TITLE_H,
        LayoutKind::AddressBar => ADDRESS_H,
        LayoutKind::CommandBar => COMMAND_H,
        LayoutKind::StatusBar => STATUS_H,
        LayoutKind::DirectoryBar => 34.0,
        LayoutKind::Separator => 3.0,
        LayoutKind::Spacer => 12.0,
        LayoutKind::BlankBar => 26.0,
        LayoutKind::Button(_) => 34.0,
        _ => 30.0,
    }
}

/// Actions behind user-dropped button bricks. They are the SAME actions the
/// menus and shortcuts emit, so a custom button can never drift out of sync.
/// `btn` 是按钮矩形：菜单类按钮要**贴着按钮正下方**展开（不是跟着鼠标）。
fn layout_button_action(d: &mut Draw, b: LayoutButton, btn: Rect) {
    let leaf = d.active_leaf;
    let pos = btn.center();
    match b {
        // 自定义布局里的「新建」按钮同样打开完整下拉，而不是只建文件夹。
        LayoutButton::NewFolder => open_menu_below(d, MenuId::NewItem, btn),
        LayoutButton::Refresh => emit(d, Action::Refresh { leaf }),
        LayoutButton::Back => emit(d, Action::Back { leaf }),
        LayoutButton::Forward => emit(d, Action::Forward { leaf }),
        LayoutButton::Up => emit(d, Action::Up { leaf }),
        LayoutButton::Copy => emit(d, Action::CopySel { leaf }),
        LayoutButton::Paste => emit(d, Action::Paste { leaf }),
        LayoutButton::Delete => emit(d, Action::DeleteSel { leaf }),
        LayoutButton::Search => emit(d, Action::FocusSearch),
        LayoutButton::Sort => open_menu_below(d, MenuId::Sort, btn),
        LayoutButton::View => open_menu_below(d, MenuId::View, btn),
        LayoutButton::More => open_menu_below(d, MenuId::More, btn),
        LayoutButton::Cut => emit(d, Action::CutSel { leaf }),
        LayoutButton::Rename => emit(d, Action::RenameStart { leaf, path: None }),
        LayoutButton::Share => emit(d, Action::CopyPath { leaf }),
    }
    let _ = pos;
}

/// One small, real button. Shared by the live chrome strips and the WYSIWYG
/// preview, so a reordered chip looks identical in both places.
fn paint_chip(
    d: &mut Draw, p: &Painter, r: Rect, btn: LayoutButton,
    t: Theme, hover: f32, lift: f32,
) {
    if lift > 0.001 {
        p.rect_filled(anim::shift(r, 1.0, 2.0), CornerRadius::same(4),
                      anim::dim(t.shadow, 0.45 * lift));
    }
    p.rect_filled(r, CornerRadius::same(4),
                  anim::mix(t.control_bg, t.control_hover, hover * 0.7));
    p.rect_stroke(r, CornerRadius::same(4),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, hover * 0.6)),
                  egui::StrokeKind::Inside);
    let icon_sz = (r.height() - 6.0).clamp(8.0, 16.0).min(r.width() * 0.52);
    let ir = Rect::from_min_size(
        egui::pos2(r.left() + 3.0, r.center().y - icon_sz * 0.5),
        egui::vec2(icon_sz, icon_sz));
    mono_icon(d, p, layout_editor::kind_icon(LayoutKind::Button(btn)), ir, t.text_sub);
    // 打开菜单的按钮带下拉箭头——预览里的缩略按钮也要有，否则「设置里的样子」
    // 和真实按钮又对不上。
    let arrow_w = if btn.opens_menu() && r.width() > icon_sz + 16.0 { 10.0 } else { 0.0 };
    if arrow_w > 0.0 {
        let cs = 7.0;
        let cr = Rect::from_min_size(
            egui::pos2(r.right() - 9.0, r.center().y - cs * 0.5), egui::vec2(cs, cs));
        mono_icon(d, p, MonoIcon::ChevronDown, cr,
                  anim::mix(t.text_faint, t.text, hover * 0.7));
    }
    if r.width() > icon_sz + 20.0 {
        let fs = (r.height() * 0.38).clamp(7.0, 11.0);
        text(p, egui::pos2(r.left() + icon_sz + 6.0, r.center().y), Align2::LEFT_CENTER,
             &fit(p, btn.label(), fs, r.width() - icon_sz - 9.0 - arrow_w), fs, t.text);
    }
}

/// Draw a strip's ordered chips at its left edge. Returns the width they take
/// so the native bar content can be shifted out from under them.
fn draw_chip_cluster(
    d: &mut Draw, ui: &mut Ui, p: &Painter, full: Rect,
    key: usize, chips: &[LayoutButton], compact: bool, desired: f32,
) -> f32 {
    if chips.is_empty() { return 0.0; }
    let t = d.theme;
    let n = chips.len();
    let max_w = full.width() * 0.62;
    let cw = (max_w / n as f32).clamp(if compact { 18.0 } else { 24.0 },
                                      if compact { 26.0 } else { desired });
    let ch = (full.height() - 8.0).clamp(12.0, 28.0);
    let mut x = full.left() + 6.0;
    for (i, b) in chips.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(x, full.center().y - ch * 0.5), egui::vec2((cw - 3.0).max(6.0), ch));
        let resp = ui.interact(r, ui.id().with(("zfl-chip", key, i)), Sense::click());
        let hv = anim::fade(d.ctx, ("zfl-chip-h", key, i), resp.hovered(), anim::HOVER);
        paint_chip(d, p, r, *b, t, hv, 0.0);
        if released_r(d, &resp) { layout_button_action(d, *b, r); }
        x += cw;
    }
    (x - full.left() + 4.0).min(full.width() * 0.70)
}

/// A compact breadcrumb strip for the "目录栏" brick.
fn draw_directory_strip(d: &mut Draw, ui: &mut Ui, tree: &Node) {
    let t = d.theme;
    let p = ui.painter().clone();
    let r = ui.max_rect();
    let path = tree.pane(d.active_leaf).map(|x| x.tab().path.clone()).unwrap_or_default();
    let name = folder_name(&path);
    let mut x = r.left() + 12.0;
    mono_icon(d, &p, MonoIcon::FolderOpen,
              Rect::from_min_size(egui::pos2(x, r.center().y - 8.0), egui::vec2(16.0, 16.0)), t.accent);
    x += 22.0;
    text(&p, egui::pos2(x, r.center().y), Align2::LEFT_CENTER, "此电脑", 11.5, t.text_sub);
    x += width(&p, "此电脑", 11.5) + 10.0;
    text(&p, egui::pos2(x, r.center().y), Align2::LEFT_CENTER, "›", 12.0, t.text_faint);
    x += 14.0;
    text(&p, egui::pos2(x, r.center().y), Align2::LEFT_CENTER,
         &fit(&p, &name, 11.5, (r.right() - x - 12.0).max(20.0)), 11.5, t.text);
}

fn draw_label_strip(d: &mut Draw, ui: &mut Ui, label: &str) {
    let t = d.theme;
    let p = ui.painter().clone();
    let r = ui.max_rect();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    p.line_segment([egui::pos2(r.left(), r.bottom() - 0.5), egui::pos2(r.right(), r.bottom() - 0.5)],
                   Stroke::new(1.0_f32, t.divider));
    mono_icon(d, &p, MonoIcon::Apps,
              Rect::from_min_size(egui::pos2(r.left() + 12.0, r.center().y - 7.0), egui::vec2(14.0, 14.0)),
              t.text_faint);
    text(&p, egui::pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, label, 11.0, t.text_sub);
}

fn p_line(ui: &mut Ui, color: Color32) {
    let r = ui.max_rect();
    ui.painter().line_segment(
        [egui::pos2(r.left(), r.center().y), egui::pos2(r.right(), r.center().y)],
        Stroke::new(1.0_f32, color));
}

/// The ordered chips of a user-edited bar, drawn with the SAME flat native
/// buttons as the stock chrome (never the rounded editor chips). Returns the
/// x just past the last button so native content can start there.
/// 命令栏按钮与右侧簇的尺寸常量。左侧自定义排和右侧簇必须用同一套数字，
/// 否则「够不够放」的预判与实际绘制会对不上，两者重叠。
const CHIP_W_LABEL: f32 = 78.0;
const CHIP_W_ICON: f32 = 30.0;
const CHIP_GAP: f32 = 2.0;
/// 带下拉箭头的按钮要比别处宽出这一段（箭头 + 间隙）。
const CHIP_ARROW_W: f32 = 12.0;
/// 右侧簇（排序/查看/更多）中带文字按钮的宽度。
const RIGHT_W_LABEL: f32 = 88.0;
/// 插件 AI 按钮：带文字 / 纯图标两档宽度。
const PLUGIN_W_LABEL: f32 = 54.0;
const PLUGIN_W_ICON: f32 = 34.0;

/// 判断自定义按钮排能否用「带文字」形态放进窗口宽度。
///
/// `draw_full_right` = 右侧还要画排序/查看/更多（自定义排里没有这三项时）；
/// 若自定义排自带这三项，右侧只剩 AI 按钮，需要预留的宽度小得多。
fn command_row_fits_labelled(n_chips: usize, width: f32, draw_full_right: bool) -> bool {
    let left = n_chips as f32 * (CHIP_W_LABEL + CHIP_GAP);
    let right = if draw_full_right {
        RIGHT_W_LABEL * 2.0 + 34.0 + 42.0 + PLUGIN_W_LABEL + 4.0 + 8.0
    } else {
        PLUGIN_W_LABEL + 4.0 + 8.0
    };
    left + right <= width - 8.0
}

/// 紧凑模式下这一排的实际宽度：新建永远 78，其余 30。
fn command_row_compact_width(n_chips: usize) -> f32 {
    if n_chips == 0 { return 0.0; }
    let lead = CHIP_W_LABEL + CHIP_GAP;                 // 新建（永远带文字）
    let rest = (n_chips - 1) as f32 * (CHIP_W_ICON + CHIP_GAP);
    lead + rest
}

/// 紧凑模式（纯图标）是否也放得下；放不下就要继续压缩（当前退化为允许
/// 轻微重叠，但至少优先选紧凑而不是带文字）。
fn command_row_fits_compact(n_chips: usize, width: f32) -> bool {
    command_row_compact_width(n_chips) + PLUGIN_W_LABEL + 4.0 + 8.0 <= width - 8.0
}

/// 这一排按钮。**新建永远带文字**，其余按钮在 `labelled=false`（窗口放不下）
/// 时退化成纯图标——和内置命令栏的规则一致。之前整排共用一个开关，新建
/// 也被一起缩成图标，用户明确要求「除了新建按钮」。
/// 命令栏按钮排的**唯一**布局规则：前 `n-3` 个贴左排，最后 3 个贴右排
/// （与设置里「布局」预览的参考图槽位一致：删除 / 视图 / 更多 在右侧）。
/// 真实命令栏只调这一个函数，不再自己算坐标。
fn chip_width(b: &LayoutButton, labelled: bool) -> f32 {
    let base = if labelled || matches!(b, LayoutButton::NewFolder) {
        CHIP_W_LABEL
    } else {
        CHIP_W_ICON
    };
    base + if b.opens_menu() { CHIP_ARROW_W } else { 0.0 }
}

fn command_chip_rects(chips: &[LayoutButton], left: f32, right: f32, y: f32, h: f32,
                      labelled: bool) -> Vec<Rect> {
    let n = chips.len();
    let split = n.saturating_sub(3);
    let mut out: Vec<Rect> = Vec::with_capacity(n);
    let mut x = left;
    for b in &chips[..split] {
        out.push(Rect::from_min_size(egui::pos2(x, y), egui::vec2(chip_width(b, labelled), h)));
        x += chip_width(b, labelled) + CHIP_GAP;
    }
    // 右侧组从右缘往回排，保证最后一项真的贴住右边。
    let mut tail: Vec<Rect> = Vec::with_capacity(n - split);
    let mut x = right;
    for b in chips[split..].iter().rev() {
        let w = chip_width(b, labelled);
        x -= w;
        tail.push(Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h)));
        x -= CHIP_GAP;
    }
    tail.reverse();
    out.extend(tail);
    out
}

/// 普通横条里的按钮排：从左往右排，不做左右分组。
fn left_chip_rects(chips: &[LayoutButton], left: f32, y: f32, h: f32,
                   labelled: bool) -> Vec<Rect> {
    let mut out = Vec::with_capacity(chips.len());
    let mut x = left;
    for b in chips {
        let w = chip_width(b, labelled);
        out.push(Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h)));
        x += w + CHIP_GAP;
    }
    out
}

/// 画一排按钮，返回用掉的右缘（`right = None` 时才需要调用方接着排内容）。
///
/// 命令栏传 `Some(右边界)`：前 n-3 个贴左、最后 3 个贴右，和设置里的布局
/// 预览一致。普通横条传 `None`：从左往右排。打开菜单的按钮一律带下拉箭头。
fn native_chip_row(
    d: &mut Draw, ui: &Ui, left: f32, right: Option<f32>, y: f32, h: f32,
    chips: &[LayoutButton], key: usize, labelled: bool,
) -> f32 {
    let rects = match right {
        Some(r) => command_chip_rects(chips, left, r, y, h, labelled),
        None => left_chip_rects(chips, left, y, h, labelled),
    };
    for (i, (b, r)) in chips.iter().zip(rects.iter()).enumerate() {
        // 新建不受紧凑模式影响：它是主操作，永远带文字。
        let with_text = labelled || matches!(b, LayoutButton::NewFolder);
        let id = format!("zfl-native-chip-{key}-{i}");
        let resp = flat_button(d, ui, *r,
            layout_editor::kind_icon(LayoutKind::Button(*b)),
            if with_text { Some(b.label()) } else { None }, true, &id,
            // 打开菜单的按钮必须带下拉箭头（用户第四次提这条）。
            b.opens_menu());
        if released_r(d, &resp) { layout_button_action(d, *b, *r); }
    }
    rects.last().map(|r| r.right()).unwrap_or(left)
}

/// One blueprinted horizontal strip. Top / Center docks use top panels; the
/// Bottom dock uses bottom panels. `tag` keeps panel ids unique when several
/// blueprint docks are folded into one live band.
fn draw_strip_panel(
    d: &mut Draw, ctx: &Context, tree: &mut Node,
    tag: usize, spec: StripSpec, h: f32, compact: bool, bottom: bool,
) {
    let t = d.theme;
    let id = Id::new(("zf-strip", tag, spec.key));
    let panel = if bottom {
        egui::TopBottomPanel::bottom(id)
    } else {
        egui::TopBottomPanel::top(id)
    };
    panel
        .exact_height(h)
        .frame(egui::Frame::NONE.fill(t.chrome))
        .show_separator_line(false)
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter().clone();
            p.rect_filled(full, CornerRadius::ZERO, t.chrome);
            // A strip made purely of user-dropped button bricks is drawn as a
            // cluster of flat buttons; everything else keeps the original
            // native flat chrome.
            if spec.kind.is_button() {
                draw_chip_cluster(d, ui, &p, full, spec.key, &spec.chips, compact, 74.0);
                return;
            }
            let custom = spec.kind.is_bar() && chips_custom(spec.kind, &spec.chips);
            // A stock bar keeps its untouched native layout. Once the user
            // reorders / removes / adds a chip the SAME native flat buttons
            // are laid out from the blueprint order, so the drag is visible in
            // the real window too. Generic bars (blank bar, status, ...) own
            // their chips here; address / command bars do it themselves.
            let mut lead = 0.0_f32;
            if custom && !matches!(spec.kind,
                LayoutKind::AddressBar | LayoutKind::CommandBar)
            {
                let ch = (full.height() - 6.0).clamp(12.0, 30.0);
                lead = native_chip_row(d, ui, full.left() + 6.0, None, full.top() + 3.0,
                                       ch, &spec.chips, tag * 100 + spec.key, true)
                    - full.left();
            }
            let native_r = Rect::from_min_max(
                egui::pos2(full.left() + lead, full.top()), full.max);
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(native_r)
                    .id_salt(("zfl-native", tag, spec.key)));
            match spec.kind {
                LayoutKind::TitleBar =>
                    draw_titlebar(d, &child, &mut *tree, spec.title_role),
                LayoutKind::AddressBar =>
                    draw_address_bar(d, &mut child, tree, true,
                                     if custom { Some(&spec.chips) } else { None }),
                LayoutKind::CommandBar =>
                    draw_command_bar(d, &child, tree, true,
                                     if custom { Some(&spec.chips) } else { None }),
                LayoutKind::StatusBar => draw_status(d, &child, tree),
                LayoutKind::DirectoryBar => draw_directory_strip(d, &mut child, tree),
                LayoutKind::Separator => p_line(&mut child, t.border),
                LayoutKind::Spacer | LayoutKind::BlankBar => {
                    if spec.kind == LayoutKind::BlankBar && spec.chips.is_empty() {
                        text(&p, egui::pos2(full.left() + 8.0, full.center().y),
                             Align2::LEFT_CENTER, "空白栏 · 拖功能按钮到这里",
                             10.0, t.text_faint);
                    }
                }
                _ => draw_label_strip(d, &mut child, spec.kind.label()),
            }
        });
}

