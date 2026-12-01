fn new_menu_body(d: &mut Draw, ui: &mut Ui, leaf: u64, _right: f32) {
    let t = d.theme;
    // 编辑态就地替换同一张菜单的内容，不另开窗口、也不换布局。
    let editing = d.new_menu_editor.is_some();
    let edit_a = anim::fade(d.ctx, "zf-new-edit-mode", editing, anim::NORMAL);
    if editing {
        new_menu_edit_body(d, ui, edit_a);
        return;
    }
    ui.multiply_opacity(new_menu_mode_alpha(edit_a, false));
    // 顶部：文件夹 / 快捷方式。它们是「造容器」，不是文件格式，所以不参与
    // 分组，单独占第一行。
    let containers: Vec<Tile> = crate::newitem::containers().into_iter().enumerate()
        .map(|(i, s)| {
            let l = crate::newitem::tile_label(&s);
            Tile { spec: s, label: l, idx: i }
        })
        .collect();
    if !containers.is_empty() {
        new_tile_grid(d, ui, &containers, "containers", TileMode::Browse { leaf });
        menu_sep(d, ui, t);
    }

    // 浏览态只是「点一下新建」：**不允许拖动**改顺序。要调顺序请点下面的
    // 「编辑菜单」，那里才有拖拽。
    let runs = tile_runs(d.new_menu);

    // 面板限高滚动：类型多到超过上限就滚动，不再一路长到贴屏幕边。
    let max_h = new_panel_max_h(d);
    if runs.is_empty() {
        menu_item(d, ui, "菜单是空的，点下面「编辑菜单」添加类型",
                  MonoIcon::Settings, "", false, Action::CloseMenu);
    } else {
        compact_scroll(ui);
        egui::ScrollArea::vertical()
            .id_salt("zf-new-groups")
            .max_height(max_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = NEW_ROW_GAP;
                for (gi, (g, items)) in runs.iter().enumerate() {
                    new_caption(d, ui, g.caption());
                    // run 序号进 key：同名分组可能出现多段（编程 / 编程），
                    // 只按标题命名会让两段格子共用 egui id，悬停互相点亮。
                    new_tile_grid(d, ui, items, &format!("{gi}-{}", g.caption()),
                                  TileMode::Browse { leaf });
                }
            });
    }

    menu_sep(d, ui, t);
    menu_item(d, ui, "编辑菜单", MonoIcon::Settings, "", true, Action::EditNewMenu);
}

/// 菜单里「已选中」的标记。字体里没有可靠的 U+2713（微软雅黑缺字，会回退成
/// 别的字体），所以用一个私有哨兵值，绘制时换成自绘对勾。
const MENU_CHECK: &str = "\u{E000}";
/// 对勾在 11pt 下的占位宽度（图标 + 间隙），供菜单宽度估算用。
const MENU_CHECK_W: f32 = 14.0;

/// 自绘对勾：不依赖任何字体，粗细与正文描边一致。
fn paint_check(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    p.add(egui::Shape::line(vec![
        egui::pos2(center.x - s, center.y),
        egui::pos2(center.x - s * 0.25, center.y + s * 0.6),
        egui::pos2(center.x + s, center.y - s * 0.6),
    ], Stroke::new(1.4_f32, color)));
}

fn menu_item(d: &mut Draw, ui: &mut Ui, label: &str, icon: MonoIcon, shortcut: &str, enabled: bool, action: Action) {
    menu_item_impl(d, ui, label, icon, None, None, shortcut, enabled, action);
}

/// 菜单层里的「点中了」判定。三条路取并集，别处不要再各写一套：
///
/// * egui 自己的 `clicked()`——不绕过 `clicks_blocked` 等模态门控；
/// * 全局 release + 命中矩形（合成点击序列里 raw-input 常常没有 release）；
/// * 独立菜单窗口的 `direct`：物理光标要按那个窗口的坐标系读，用
///   `input_override` 指向的菜单 Context，坐标仍是主窗口客户区点。
///
/// 前景 `Area` 的 `interact` 在部分事件序列里既拿不到 `clicked()` 也拿不到
/// `origin_ok`，只按任何一种判都会出现「看得见点不动」。
fn menu_hit(d: &Draw, ui: &Ui, r: Rect, resp: &Response) -> bool {
    if d.ghost || d.inert { return false; }
    let direct = d.menu_layer && input_ctx(d).input(|i| {
        i.pointer.primary_released()
            && i.pointer.latest_pos().is_some_and(|q| r.contains(q))
    });
    // 被更高层（子菜单）盖住时不得响应：released/direct 都绕过遮挡判定。
    resp.clicked() || (layer_topmost(ui, r) && (released_r(d, resp) || direct))
}

/// 菜单行，可带真实应用图标（系统 Shell 动词用）。
/// `tex` 有值时画纹理，否则退回单色 `icon`。
fn menu_item_tex(d: &mut Draw, ui: &mut Ui, label: &str, icon: MonoIcon,
                 tex: Option<&egui::TextureHandle>, shortcut: &str, enabled: bool, action: Action) {
    menu_item_impl(d, ui, label, icon, tex, None, shortcut, enabled, action);
}

/// 菜单行，用彩色文件类型图标（`assets/filetypes/ft-*.svg`）。「新建」这类
/// 菜单要的是「我将要创建的文件长什么样」，单色线稿没有这个信息量。
fn menu_item_ci(d: &mut Draw, ui: &mut Ui, label: &str, icon: crate::coloricons::ColorIcon,
                shortcut: &str, enabled: bool, action: Action) {
    menu_item_impl(d, ui, label, MonoIcon::Document, None, Some(icon), shortcut, enabled, action);
}

fn menu_item_impl(d: &mut Draw, ui: &mut Ui, label: &str, icon: MonoIcon,
                  tex: Option<&egui::TextureHandle>, ci: Option<crate::coloricons::ColorIcon>,
                  shortcut: &str, enabled: bool, action: Action) {
    let (alloc, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), POPUP_ITEM_H), Sense::hover());
    let r = alloc.shrink2(egui::vec2(2.0, 0.0));
    let resp = ui.interact(r, ui.id().with(("mi", label, shortcut)), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    if resp.hovered() { d.submenu_close = true; }
    let a = d.menu_alpha;
    let hv = if d.ghost { 0.0 } else {
        anim::fade(d.ctx, ("mi-hover", label, shortcut), enabled && resp.hovered(), anim::HOVER)
    };
    if hv > 0.001 { p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup_hover, hv * a)); }
    let fg = anim::dim(if enabled { t.text } else { t.text_faint }, a);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 8.0), egui::vec2(16.0, 16.0));
    if let Some(tex) = tex {
        // 应用图标本身就是彩色位图，不要再乘主题前景色，否则会被洗白。
        p.image(tex.id(), ir, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                anim::dim(Color32::WHITE, a));
    } else if let Some(c) = ci {
        // 彩色 SVG 同理：按原色绘制，不乘主题前景色。
        paint_icon(d, p, c, ir);
    } else {
        mono_icon(d, p, icon, ir, fg);
    }
    // List rows read left-to-right: icon, then label, then the shortcut hint
    // pinned to the right edge. Centring the label only made short rows look
    // like they had a hole in the middle.
    let label_x = r.left() + 30.0;
    let hint_left = if shortcut.is_empty() {
        r.right() - 8.0
    } else {
        r.right() - 16.0 - width(p, shortcut, 11.0)
    };
    let avail = (hint_left - 8.0 - label_x).max(16.0);
    text(p, egui::pos2(label_x, r.center().y), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, avail), 12.5, fg);
    if shortcut == MENU_CHECK {
        paint_check(p, egui::pos2(r.right() - 14.0, r.center().y), 11.0,
                    anim::dim(t.accent, a));
    } else if !shortcut.is_empty() {
        text(p, egui::pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, shortcut, 11.0,
             anim::dim(t.text_faint, a));
    }
    // A ghost is a picture, not a control: no clicks, no submenu requests.
    if d.ghost { return; }
    if !enabled || !menu_hit(d, ui, r, &resp) {
        return;
    }
    if let Action::ShowMenu { menu, .. } = &action {
        let pos = ui.ctx().input(|i| i.pointer.latest_pos()).unwrap_or(r.left_bottom());
        // 窗口局部坐标 -> 主窗口客户区坐标，供下一帧定位新菜单窗口。
        open_menu(d, *menu, pos + d.menu_origin.to_vec2());
    } else {
        // `emit` routes every non-ShowMenu action through `close_menu`, so
        // the ghost starts on this same frame. No second dismissal write here.
        emit(d, action);
    }
}

/// Menu item whose shortcut hint comes from the live, remappable command table.
fn menu_item_sc(d: &mut Draw, ui: &mut Ui, label: &str, icon: MonoIcon,
                cmd: Cmd, enabled: bool, action: Action) {
    let s = d.shortcuts.label(cmd);
    menu_item(d, ui, label, icon, &s, enabled, action);
}

/// Win11-style quick-action grid: two rows of three icon buttons. Hovering a
/// button highlights it, shows a tooltip and closes any open cascading submenu.
/// `open_sub`: when the first cell ("打开") has system "Open with" verbs, it
/// doubles as a hover parent that expands into that submenu.
fn menu_quick_grid(d: &mut Draw, ui: &mut Ui, rows: Vec<Vec<(MonoIcon, &'static str, Action, bool)>>,
                   key: &str, open_sub: Option<MenuId>, _right: f32) {
    let w = ui.available_width();
    let cols = rows.first().map(|r| r.len().max(1)).unwrap_or(3);
    let cell = (w - 4.0) / cols as f32;
    for (ri, row) in rows.iter().enumerate() {
        let (band, _) = ui.allocate_exact_size(egui::vec2(w, 46.0), Sense::hover());
        // 「打开」是第 0 行第 0 格，而子菜单弹在菜单右缘之外——用户要够到它
        // 必须沿这一行横穿刷新/重命名/属性。那些格子照常置 submenu_close，
        // 子菜单会在半路就被关掉（用户实测「压根点不到」）。因此当子菜单
        // 已打开、指针还在第 0 行且已越过「打开」格右缘时，视为正在前往，
        // 不关。
        let ptr = ui.ctx().input(|i| i.pointer.latest_pos());
        let sub_open = open_sub
            .is_some_and(|s| d.submenu.is_some_and(|(m, _)| m == s));
        let en_route = ri == 0 && sub_open
            && ptr.is_some_and(|p| band.contains(p) && p.x > band.left() + cell - 2.0);
        for (ci, (icon, label, action, enabled)) in row.iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(band.left() + ci as f32 * cell + 2.0, band.top() + 2.0),
                egui::vec2(cell - 4.0, 42.0),
            );
            let resp = ui.interact(r, ui.id().with((key, ri, ci)), Sense::click());
            let t = d.theme;
            let p = ui.painter();
            let a = d.menu_alpha;
            let is_open_parent = open_sub.is_some() && ri == 0 && ci == 0;
            // 悬停「打开」满 OPEN_SUB_DELAY 才展开；离开即清零，重新进入
            // 要重新计时。`dwell` 会自己安排到点重绘，指针静止也能按时弹出。
            let dwelled = is_open_parent && !d.ghost
                && anim::dwell(d.ctx, ("mq-dwell", key, ri, ci), resp.hovered(), OPEN_SUB_DELAY);
            if resp.hovered() {
                if let Some(sub) = open_sub.filter(|_| dwelled) {
                    // 「打开」既是默认动作又是悬停父项：hover 展开系统动词子菜单。
                    // 锚在格子自身右侧 2pt 处，而不是菜单右缘——菜单右缘离这个
                    // 左上角格子有一整个菜单宽，指针要横穿刷新/重命名/属性才够得着，
                    // 途中就被判为离开而收起（用户实测「压根点不到」）。
                    // 贴着格子弹，指针只需右移几像素，且悬停期间会盖住右邻格子，
                    // 那些格子拿不到 hover，也就不会反过来关掉它。
                    d.submenu_request = Some((sub,
                        egui::pos2(r.right() + 2.0, r.top() - 7.0) + d.menu_origin.to_vec2(),
                        false));
                } else if !en_route {
                    d.submenu_close = true;
                }
            }
            let hv = if d.ghost { 0.0 } else {
                anim::fade(d.ctx, ("mq-hover", key, ri, ci), *enabled && resp.hovered(), anim::HOVER)
            };
            if hv > 0.001 { p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup_hover, hv * a)); }
            let fg = anim::dim(if *enabled { t.text } else { t.text_faint }, a);
            let ir = Rect::from_min_size(
                egui::pos2(r.center().x - 10.0, r.top() + 5.0),
                egui::vec2(20.0, 20.0),
            );
            mono_icon(d, p, *icon, ir, fg);
            text(p, egui::pos2(r.center().x, r.bottom() - 9.0), Align2::CENTER_CENTER,
                 label, 10.5, anim::dim(if *enabled { t.text_sub } else { t.text_faint }, a));
            if is_open_parent {
                // 箭头紧贴图标右侧、与图标垂直居中，提示「悬停可展开」。
                // 不要放在格子右上角——那里跟图标没有任何视觉关联。
                let cr = Rect::from_min_size(
                    egui::pos2(r.center().x + 12.0, r.top() + 10.0), egui::vec2(10.0, 10.0));
                mono_icon(d, p, MonoIcon::ChevronRight, cr, anim::dim(t.text_sub, a));
            }
            // Stagger entrance is a live animation: replaying it inside the
            // ghost used to restart on a later frame and flash an opaque card.
            let born = if d.ghost { 1.0 } else {
                anim::enter(d.ctx, ("mq-in", key, ri, ci),
                           (ri * cols + ci) as f32 * 0.014, anim::NORMAL)
            };
            if born < 1.0 { p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup, (1.0 - born) * a)); }
            if d.ghost { continue; }
            let clicked = *enabled && layer_topmost(ui, r) && released_r(d, &resp);
            let _ = resp.on_hover_text(*label);
            if clicked { emit(d, action.clone()); }
        }
    }
}

// ---------------------------------------------------------------------------
// Text-field context menu: address bar / search box / inline rename
// ---------------------------------------------------------------------------

/// Payload of `MenuId::Text`: which input field owns the popup.
const TEXT_ADDRESS: u8 = 0;
const TEXT_SEARCH: u8 = 1;
const TEXT_RENAME: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextCmd { SelectAll, Copy, Cut, Paste }

/// Read the OS text clipboard. egui exposes only a write path (`copy_text`)
/// and delivers paste as an input event, so a menu-driven paste needs a direct
/// read. `arboard` is already a transitive dependency of egui-winit.
fn clipboard_text() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let mut cb = arboard::Clipboard::new().ok()?;
        cb.get_text().ok()
    }
    #[cfg(not(target_os = "windows"))]
    { None }
}

fn text_field_id(target: u8) -> Option<Id> {
    match target {
        TEXT_ADDRESS => Some(Id::new("zf-address-edit")),
        TEXT_SEARCH => Some(Id::new("zf-search-box")),
        TEXT_RENAME => Some(Id::new("zf-rename")),
        _ => None,
    }
}

/// Right-click inside the small inline-rename box belongs to the TEXT editor,
/// never to the file row or the blank folder area underneath it.
fn rename_box_hit(d: &Draw) -> bool {
    if d.rename.is_none() { return false; }
    let Some(r) = d.press.rename_rect else { return false; };
    d.ctx.input(|i| i.pointer.latest_pos().is_some_and(|p| r.contains(p)))
}

/// Apply one of the four commands to BOTH the live buffer and egui's
/// `TextEditState`, so the next frame shows the new selection / text.
fn text_field_cmd(d: &mut Draw, target: u8, cmd: TextCmd) {
    use egui::text::{CCursor, CCursorRange};
    let ctx = d.ctx;
    let Some(id) = text_field_id(target) else { return; };
    let buf: &mut String = match target {
        TEXT_ADDRESS => &mut d.address,
        TEXT_SEARCH => &mut d.search,
        TEXT_RENAME => match d.rename.as_mut() { Some(x) => &mut x.2, None => return },
        _ => return,
    };
    let mut st = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let len = buf.chars().count();
    let range = st.cursor.char_range()
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(0)));
    let mut a = range.primary.index.min(len);
    let mut b = range.secondary.index.min(len);
    if a > b { std::mem::swap(&mut a, &mut b); }
    // CCursor indices are CHARACTER indices, String ranges are BYTE indices.
    let byte_at = |s: &str, n: usize| -> usize {
        s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len())
    };
    match cmd {
        TextCmd::SelectAll => {
            st.cursor.set_char_range(Some(
                CCursorRange::two(CCursor::new(0), CCursor::new(len))));
        }
        TextCmd::Copy => {
            if b > a { ctx.copy_text(buf[byte_at(buf, a)..byte_at(buf, b)].to_owned()); }
        }
        TextCmd::Cut => {
            if b > a {
                let (ba, bb) = (byte_at(buf, a), byte_at(buf, b));
                ctx.copy_text(buf[ba..bb].to_owned());
                buf.replace_range(ba..bb, "");
                st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(a))));
            }
        }
        TextCmd::Paste => {
            let Some(raw) = clipboard_text() else { return; };
            // All three fields are single-line: a pasted block must not smuggle
            // newlines into a filename, a path or a search query.
            let text = raw.replace(['\r', '\n'], " ");
            let (ba, bb) = (byte_at(buf, a), byte_at(buf, b));
            buf.replace_range(ba..bb, &text);
            let n = text.chars().count();
            st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(a + n))));
        }
    }
    egui::TextEdit::store_state(ctx, id, st);
    ctx.memory_mut(|m| m.request_focus(id));
}

/// Compact four-cell popup: icon above label, exactly the four requested
/// commands in order, nothing else. Mirrors the Win11 quick-action grid.
fn text_field_menu(d: &mut Draw, ui: &mut Ui, target: u8) {
    let items: [(MonoIcon, &str, TextCmd); 4] = [
        (MonoIcon::Text,  "全选", TextCmd::SelectAll),
        (MonoIcon::Copy,  "复制", TextCmd::Copy),
        (MonoIcon::Cut,   "剪切", TextCmd::Cut),
        (MonoIcon::Paste, "粘贴", TextCmd::Paste),
    ];
    let w = ui.available_width();
    let cell = (w - 3.0) / items.len() as f32;
    // All geometry is 75% of the original quick-action grid.
    let (band, _) = ui.allocate_exact_size(egui::vec2(w, 34.0), Sense::hover());
    let t = d.theme;
    let a = d.menu_alpha;
    for (ci, (icon, label, cmd)) in items.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(band.left() + ci as f32 * cell + 1.5, band.top() + 1.5),
            egui::vec2(cell - 3.0, 31.0),
        );
        let resp = ui.interact(r, ui.id().with(("tfm", target, ci)), Sense::click());
        let p = ui.painter();
        let hv = if d.ghost { 0.0 } else {
            anim::fade(d.ctx, ("tfm-hover", target, ci), resp.hovered(), anim::HOVER)
        };
        if hv > 0.001 {
            p.rect_filled(r, CornerRadius::same(5), anim::dim(t.popup_hover, hv * a));
        }
        let fg = anim::dim(t.text, a);
        let ir = Rect::from_min_size(
            egui::pos2(r.center().x - 7.5, r.top() + 3.5), egui::vec2(15.0, 15.0));
        mono_icon(d, p, *icon, ir, fg);
        text(p, egui::pos2(r.center().x, r.bottom() - 7.0), Align2::CENTER_CENTER,
             label, 9.0, anim::dim(t.text_sub, a));
        // A ghost is a picture, not a control: never execute a command there.
        if d.ghost { continue; }
        if released_r(d, &resp) {
            text_field_cmd(d, target, *cmd);
            close_menu(d);
            return;
        }
        let _ = resp.on_hover_text(*label);
    }
}

/// Parent row of a cascading submenu. The submenu opens on hover (and on click),
/// anchored to the right edge of the parent popup.
fn menu_sub_item(d: &mut Draw, ui: &mut Ui, label: &str, icon: MonoIcon, sub: MenuId, right: f32) {
    let (alloc, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), POPUP_ITEM_H), Sense::hover());
    let r = alloc.shrink2(egui::vec2(2.0, 0.0));
    let resp = ui.interact(r, ui.id().with(("ms", label)), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let active = d.submenu.map(|(m, _)| m == sub).unwrap_or(false);
    let a = d.menu_alpha;
    let hv = if d.ghost { 0.0 } else {
        anim::fade(d.ctx, ("ms-hover", label), resp.hovered() || active, anim::HOVER)
    };
    if hv > 0.001 { p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup_hover, hv * a)); }
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, icon, ir, anim::dim(t.text, a));
    let label_x = r.left() + 30.0;
    let avail = (r.right() - 28.0 - label_x).max(16.0);
    text(p, egui::pos2(label_x, r.center().y), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, avail), 12.5, anim::dim(t.text, a));
    let cr = Rect::from_min_size(egui::pos2(r.right() - 21.0, r.center().y - 7.0), egui::vec2(14.0, 14.0));
    mono_icon(d, p, MonoIcon::ChevronRight, cr, anim::dim(t.text_sub, a));
    if d.ghost { return; }
    // right 是「内容右缘 + 9pt」，减 2 正好落在卡片外缘（POPUP_MARGIN=7），
    // 与菜单边齐平，不留缝。
    let anchor = egui::pos2(right - 2.0, r.top() - 7.0) + d.menu_origin.to_vec2();
    let clicked = layer_topmost(ui, r) && released_r(d, &resp);
    let pinned_here = active && d.submenu_pinned;
    if clicked {
        if pinned_here {
            // 再点一次已固定的父项：收起（开关语义）。固定态会忽略 close，
            // 所以要先把固定解开。
            d.submenu_pinned = false;
            d.submenu_close = true;
        } else {
            // 点击 = 固定展开：之后指针怎么移动都不收起，只有点击外部或
            // 点其他项才关闭。
            d.submenu_request = Some((sub, anchor, true));
        }
    } else if resp.hovered() {
        // 悬停 = 临时展开：指针离开卡片（含移到子菜单里）就收起。
        d.submenu_request = Some((sub, anchor, false));
    }
}

fn menu_sep(d: &Draw, ui: &mut Ui, t: Theme) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), MENU_SEP_H), Sense::hover());
    ui.painter().line_segment(
        [egui::pos2(r.left() + 8.0, r.center().y), egui::pos2(r.right() - 8.0, r.center().y)],
        Stroke::new(1.0_f32, anim::dim(t.border, d.menu_alpha)),
    );
}

fn menu_body(d: &mut Draw, ui: &mut Ui, menu: MenuId, tree: &Node, right: f32) {
    let leaf = d.active_leaf;
    let t = d.theme;
    match menu {
        MenuId::Crumbs(k) => crumbs_menu_body(d, ui, k as usize),
        // The only text-input menu: exactly four commands, no separators,
        // no extra entries, in the requested order.
        MenuId::Text(target) => text_field_menu(d, ui, target),
        MenuId::TabBar => {
            let plan = d.menu_cfg.plan("标签栏右键");
            let mut drawn_any = false;
            for key in &plan {
                let key: &str = key;
                // 分隔线：导航项前、退出前（默认布局的两个分组边界）。
                if drawn_any && (key == "tab_nav" || key == "tab_quit") { menu_sep(d, ui, t); }
                match key {
                    "tab_new" => {
                        menu_item_sc(d, ui, "新建标签页", MonoIcon::Add, Cmd::NewTab, true, Action::NewTab { leaf, path: None });
                        for item in tab_bar_injections(d) {
                            let action = match item.command.as_str() {
                                "open:tasks" => Action::NewTab { leaf, path: Some(zenfile_core::model::tasks_path()) },
                                "open:settings" => Action::OpenSettings,
                                "recovery:open" => Action::OpenRecovery,
                                _ => continue,
                            };
                            let icon = match item.icon.as_str() {
                                "apps" => MonoIcon::Apps, "settings" => MonoIcon::Settings,
                                "refresh" => MonoIcon::Refresh, "history" => MonoIcon::Clock,
                                _ => MonoIcon::Grid,
                            };
                            menu_item(d, ui, &item.label, icon, "", true, action);
                        }
                    }
                    "tab_nav" => menu_item(d, ui, "显示/隐藏导航窗格", MonoIcon::Navigation, "", true, Action::ToggleNav),
                    "tab_preview" => menu_item(d, ui, "显示/隐藏预览窗格", MonoIcon::PanelRight, "", true, Action::TogglePreview),
                    "tab_theme" => menu_item(d, ui, "切换深色/浅色主题", if t.dark { MonoIcon::Moon } else { MonoIcon::Sun }, "", true, Action::ToggleTheme),
                    "tab_settings" => menu_item_sc(d, ui, "设置", MonoIcon::Settings, Cmd::OpenSettings, true, Action::OpenSettings),
                    "tab_quit" => menu_item(d, ui, "退出", MonoIcon::Dismiss, "", true, Action::Quit),
                    _ => {}
                }
                drawn_any = true;
            }
        }
        MenuId::TabOverflow(from) => {
            // Only the tabs that could not fit in the strip are listed here;
            // the main dropdown stays a pure command menu.
            let mut leaves = Vec::new();
            tree.leaf_ids(&mut leaves);
            for lid in leaves {
                if let Some(p) = tree.pane(lid) {
                    for (i, tab) in p.tabs.iter().enumerate().skip(from) {
                        menu_item(d, ui, &fit(ui.painter(), &tab.title, 12.5, 150.0),
                                  if is_settings(&tab.path) { MonoIcon::Settings } else { MonoIcon::FolderOpen },
                                  "", true, Action::ActivateTab { leaf: lid, index: i });
                    }
                }
            }
        }
        MenuId::TabContext(lid, idx) => {
            let plan = d.menu_cfg.plan("标签页右键");
            let has_right = tree.pane(lid).map(|p| idx + 1 < p.tabs.len()).unwrap_or(false);
            let mut drawn_any = false;
            for key in &plan {
                let key: &str = key;
                if drawn_any && matches!(key, "tc_detach" | "tc_split_h" | "tc_close") {
                    menu_sep(d, ui, t);
                }
                match key {
                    "tc_dup" => menu_item(d, ui, "复制标签页", MonoIcon::Copy, "", true, Action::DuplicateTab { leaf: lid, index: idx }),
                    "tc_new" => menu_item_sc(d, ui, "新建标签页", MonoIcon::Add, Cmd::NewTab, true, Action::NewTab { leaf: lid, path: None }),
                    "tc_detach" => menu_item(d, ui, "移至新窗口", MonoIcon::Open, "", true, Action::DetachTab { leaf: lid, index: idx }),
                    "tc_reload" => menu_item_sc(d, ui, "重新加载", MonoIcon::Refresh, Cmd::RefreshTab, true, Action::RefreshTab { leaf: lid, index: idx }),
                    "tc_copy_path" => menu_item(d, ui, "复制标签页路径", MonoIcon::Link, "", true, Action::CopyTabPath { leaf: lid, index: idx }),
                    "tc_split_h" => menu_item(d, ui, "左右拆分", MonoIcon::PanelRight, "", true, Action::Split { leaf: lid, axis: Axis::Horizontal }),
                    "tc_split_v" => menu_item(d, ui, "上下拆分", MonoIcon::Apps, "", true, Action::Split { leaf: lid, axis: Axis::Vertical }),
                    "tc_close" => menu_item_sc(d, ui, "关闭标签页", MonoIcon::Dismiss, Cmd::CloseTab, true, Action::CloseTab { leaf: lid, index: idx }),
                    "tc_close_other" => menu_item_sc(d, ui, "关闭其他标签页", MonoIcon::Dismiss, Cmd::CloseOtherTabs, true, Action::CloseOtherTabs { leaf: lid, index: idx }),
                    "tc_close_right" => menu_item_sc(d, ui, "关闭右侧标签页", MonoIcon::Dismiss, Cmd::CloseRightTabs, has_right, Action::CloseTabsRight { leaf: lid, index: idx }),
                    _ => {}
                }
                drawn_any = true;
            }
        }
        MenuId::NewItem | MenuId::SubNew => new_menu_body(d, ui, leaf, right),
        MenuId::Sort => draw_sort_menu(d, ui, tree, t),
        MenuId::SubSort => draw_sort_menu(d, ui, tree, t),
        MenuId::ColumnHeader => {
            let cfg = d.active_columns.clamped();
            let plan = d.menu_cfg.plan("列头右键");
            let mut drawn_any = false;
            for key in &plan {
                let key: &str = key;
                if drawn_any && key == "col_reset" { menu_sep(d, ui, t); }
                let col = match key {
                    "col_name" => Some((ColumnId::Name, MonoIcon::Text)),
                    "col_modified" => Some((ColumnId::Modified, MonoIcon::Clock)),
                    "col_type" => Some((ColumnId::Type, MonoIcon::Tag)),
                    "col_size" => Some((ColumnId::Size, MonoIcon::NumberRow)),
                    "col_ext" => Some((ColumnId::Extension, MonoIcon::Document)),
                    "col_loc" => Some((ColumnId::Location, MonoIcon::FolderOpen)),
                    _ => None,
                };
                match col {
                    Some((id, icon)) => {
                        let sc = if cfg.is_visible(id) { MENU_CHECK } else { "" };
                        menu_item(d, ui, column_label(id, false), icon, sc,
                                  id != ColumnId::Name, Action::ToggleColumn(id));
                    }
                    None if key == "col_reset" => {
                        menu_item(d, ui, "恢复默认列", MonoIcon::Refresh, "", true, Action::ResetColumns);
                    }
                    None => {}
                }
                drawn_any = true;
            }
        }
        MenuId::View => {
            draw_view_menu(d, ui, tree, t, right);
        }
        MenuId::SubView => {
            draw_view_menu(d, ui, tree, t, right);
        }
        MenuId::More => {
            draw_more_menu(d, ui, t, leaf);
        }
        MenuId::Blank | MenuId::Context(_) => {
            let has_sel = matches!(menu, MenuId::Context(_));
            let can_paste = !d.clipboard.paths.is_empty();
            // 空白处右键没有选中项，要走的是「目录背景」菜单——注册表里
            // `Directory\Background\shell` 那一套（在终端中打开、Git Bash Here），
            // 与目录项自身的 `Directory\shell` 是两类动词，因此查询类型
            // 必须显式传 Background，不能拿当前目录当选中项去查。
            // `ensure` 幂等，逐帧调用也只有第一次真正走 COM。
            let blank_dir = if has_sel { None } else {
                tree.pane(leaf).map(|pn| pn.tab().path.clone())
                    .filter(|p| crate::cloud::path::cloud_namespace_candidate(p) || p.is_dir())
            };
            if !d.ghost {
                if let Some(dir) = &blank_dir {
                    if !crate::cloud::path::cloud_namespace_candidate(dir) {
                        d.shell_menu.ensure(crate::shellmenu::QueryKind::Background,
                                            std::slice::from_ref(dir));
                    }
                }
            }
            // "Properties" targets the first selected item, or the current
            // folder when nothing is selected.
            let prop_path = d.press.context_path.clone().or_else(|| {
                tree.pane(d.active_leaf).map(|pn| {
                    let tb = pn.tab();
                    tb.view.selected_entries().first()
                        .map(|e| e.path.clone())
                        .unwrap_or_else(|| tb.path.clone())
                })
            }).unwrap_or_else(|| PathBuf::from("."));
            // The right-clicked item, captured before any selection change.
            let rename_target = d.press.context_path.clone();
            // 磁盘（驱动器根目录）没有「删除」语义：把破坏性的删除入口
            // 换成格式化，并额外提供空间占用分析。文件夹保留删除，但也
            // 增加空间分析入口。
            let drive_target = d.press.context_path.clone()
                .filter(|p| zenfile_core::model::is_drive_root(p));
            let scan_target = d.press.context_path.clone()
                .filter(|p| crate::cloud::path::cloud_namespace_candidate(p)
                    || p.is_dir() || zenfile_core::model::is_drive_root(p));
            // Win11-style quick actions: two rows of four icon buttons.
            let delete_cell = if let Some(drv) = &drive_target {
                (MonoIcon::HardDrive, "格式化",
                 Action::OpenFormat { path: drv.clone() }, true)
            } else {
                (MonoIcon::Delete, "删除", Action::DeleteSel { leaf }, has_sel)
            };
            // 「打开」格现在承载全部打开入口（三种打开形式 / 资源管理器 /
            // 打开方式 / 应用注册项），因此总带 chevron、总能展开——不再
            // 依赖 Shell 是否查到了 OpenWith 动词。
            let open_sub = Some(MenuId::ShellOpenWith);
            // 空白处的「打开」没有选中项可开，指向当前目录（交给资源管理器）。
            let open_cell = match (&blank_dir, has_sel) {
                (Some(dir), false) => (Action::OpenInExplorer { path: dir.clone() }, true),
                _ => (Action::OpenSelected { leaf }, has_sel),
            };
            // ---- 可自定义：按用户配置的顺序 + 显隐逐项渲染 -------------
            // 每一项的条件逻辑（有没有选中、是否驱动器、是否压缩包、是否被
            // 占用…）保持不变，只是「画不画、第几个画」交给 menu_cfg.plan()。
            let ow_path = d.press.context_path.clone().or_else(|| {
                tree.pane(d.active_leaf).and_then(|pn| pn.tab().view
                    .selected_entries().first().map(|e| e.path.clone()))
            });
            let ctx_path = d.press.context_path.clone();
            let reader_on = d.plugins.all_manifests().iter()
                .any(|m| m.id == "zenfile.reader" && m.enabled);
            let show_arc = d.press.context_show_arc;
            let archive_plug_fmt = d.plugins.all_manifests().iter()
                .find(|m| m.id == "zenfile.archive")
                .and_then(|m| m.setting("default_format"))
                .map(|s| s.value.clone()).unwrap_or_else(|| "zip".to_owned());
            let arc_current = tree.pane(leaf).map(|p| p.tab().path.clone())
                .unwrap_or_else(|| PathBuf::from("."));
            let arc_target = d.press.context_path.clone();
            let arc_is_archive = arc_target.as_ref()
                .filter(|p| !crate::cloud::path::cloud_namespace_candidate(p))
                .map(|p| crate::loader::archive_classify(p).0 > 0).unwrap_or(false);
            let unlock_path = d.press.context_path.clone().unwrap_or_default();
            let locked = d.press.context_locked;
            let nh = d.press.context_holders.len();
            let first_holder = d.press.context_holders.first()
                .map(|h| h.name.clone()).unwrap_or_default();
            let lock_hint = if !locked { "未占用".to_owned() }
                else if nh == 1 && first_holder.chars().count() <= 9 { first_holder }
                else if nh == 1 { "已占用".to_owned() }
                else { format!("{nh} 个进程") };

            let plan = d.menu_cfg.plan("文件 / 空白处右键");
            // 分隔线：默认布局下在「快捷格之后 / 其他应用操作前 / 预览开关前」
            // 各画一条；用户重排后仍按这三个锚点画。drawn_any 防止开头空线。
            let mut drawn_any = false;
            let mut quick_done = false;
            for key in &plan {
                let key: &str = key;
                let sep_before = key == "shell_other"
                    || key == "toggle_preview"
                    || (quick_done && !drawn_any);
                if drawn_any && sep_before { menu_sep(d, ui, t); }
                match key {
                    "quick" => {
                        menu_quick_grid(d, ui, vec![
                            vec![
                                (MonoIcon::Open, "打开", open_cell.0.clone(), open_cell.1),
                                (MonoIcon::Refresh, "刷新", Action::Refresh { leaf }, true),
                                (MonoIcon::Rename, "重命名", Action::RenameStart { leaf, path: rename_target.clone() }, has_sel),
                                (MonoIcon::Info, "属性", Action::ShowProperties { path: prop_path.clone() }, true),
                            ],
                            vec![
                                (MonoIcon::Copy, "复制", Action::CopySel { leaf }, has_sel),
                                (MonoIcon::Cut, "剪切", Action::CutSel { leaf }, has_sel),
                                delete_cell.clone(),
                                (MonoIcon::Paste, "粘贴", Action::Paste { leaf }, can_paste),
                            ],
                        ], if has_sel { "ctx-quick" } else { "blank-quick" }, open_sub, right);
                    }
                    "hash_verify" => {
                        if let Some(vp) = ow_path.clone().filter(|q|
                            crate::cloud::path::cloud_namespace_candidate(q) || q.is_file())
                        {
                            menu_item(d, ui, "文件安全检验", MonoIcon::Shield, "", true,
                                      Action::OpenHashVerify { path: vp });
                        }
                    }
                    "favorite" => {
                        if let Some(fp) = ctx_path.clone() {
                            let faved = d.favorites.iter().any(|x| x == &fp);
                            menu_item(d, ui,
                                      if faved { "取消收藏" } else { "收藏" },
                                      if faved { MonoIcon::StarFill } else { MonoIcon::Star },
                                      "", has_sel, Action::ToggleFavorite(fp));
                        }
                    }
                    "open_reader" => {
                        if let Some(rp) = ctx_path.clone() {
                            if (crate::cloud::path::cloud_namespace_candidate(&rp) || rp.is_file()) && reader_on
                                && !crate::loader::reader_kind(&rp).is_empty() {
                                menu_item(d, ui, "在阅读器中打开", MonoIcon::Open, "", true,
                                          Action::OpenInReader { path: rp });
                            }
                        }
                    }
                    "archive_open" | "archive_extract_here" | "archive_extract_folder" => {
                        if show_arc && has_sel && arc_is_archive {
                            if let Some(src) = arc_target.clone() {
                                let parent = src.parent().map(|p| p.to_path_buf())
                                    .unwrap_or_else(|| arc_current.clone());
                                let stem = src.file_stem()
                                    .map(|x| x.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "解压结果".to_owned());
                                match key {
                                    "archive_open" => menu_item(d, ui, "打开压缩包", MonoIcon::Open, "", true,
                                        Action::OpenArchive { path: src }),
                                    "archive_extract_here" => menu_item(d, ui, "解压到当前位置", MonoIcon::FolderOpen, "", true,
                                        Action::ExtractArchive { src, dst: parent }),
                                    _ => menu_item(d, ui, "解压到同名文件夹", MonoIcon::FolderOpen, "", true,
                                        Action::ExtractArchive { src, dst: parent.join(stem) }),
                                }
                            }
                        }
                    }
                    "compress" => {
                        if show_arc && has_sel && !arc_is_archive {
                            let selected = d.press.context_paths.clone();
                            if !selected.is_empty() {
                                let fmt = archive_plug_fmt.clone();
                                let base = selected.first().and_then(|p| p.file_stem())
                                    .map(|x| x.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "压缩包".to_owned());
                                let dst = arc_current.join(format!("{base}.{fmt}"));
                                menu_item(d, ui, &format!("压缩为 {fmt}"), MonoIcon::HardDrive, "", true,
                                          Action::CompressArchive { paths: selected, dst, format: fmt });
                            }
                        }
                    }
                    "unlock" => {
                        menu_item(d, ui, "解除占用", MonoIcon::Shield, &lock_hint,
                                  has_sel && locked, Action::UnlockFile { path: unlock_path.clone() });
                    }
                    "format" => {
                        if let Some(drv) = &drive_target {
                            menu_item(d, ui, "格式化…", MonoIcon::HardDrive, "分配单位", true,
                                      Action::OpenFormat { path: drv.clone() });
                        }
                    }
                    "space_analysis" => {
                        if let Some(sp) = &scan_target {
                            menu_item(d, ui, "清理内存", MonoIcon::Grid, "扫描占用", true,
                                      Action::OpenSpaceAnalysis { path: sp.clone() });
                        }
                    }
                    "copy_path" => {
                        menu_item(d, ui, "复制路径", MonoIcon::Link, "", true, Action::CopyPath { leaf });
                    }
                    "shell_other" => {
                        if d.shell_menu.has_non_openwith() {
                            menu_sub_item(d, ui, "其他应用操作", MonoIcon::Apps, MenuId::ShellOther, right);
                        }
                    }
                    "new" => menu_sub_item(d, ui, "新建", MonoIcon::FolderAdd, MenuId::SubNew, right),
                    "view" => menu_sub_item(d, ui, "查看", MonoIcon::View, MenuId::SubView, right),
                    "sort" => menu_sub_item(d, ui, "排序方式", MonoIcon::Sort, MenuId::SubSort, right),
                    "toggle_preview" => menu_item(d, ui, "显示/隐藏预览窗格", MonoIcon::PanelRight, "", true, Action::TogglePreview),
                    "new_tab" => menu_item_sc(d, ui, "在此处新建标签页", MonoIcon::Add, Cmd::NewTab, true, Action::NewTab { leaf, path: None }),
                    _ => {}
                }
                if key == "quick" { quick_done = true; }
                drawn_any = true;
            }
        }
        MenuId::ShellOpenWith => {
            // 目录目标：文件/文件夹右键用被右击的那一项；空白处右键没有
            // context_path，回退到当前标签页的目录。文件右键不出现三格。
            let dir_target = match d.press.context_path.clone() {
                Some(p) => Some(p)
                    .filter(|p| crate::cloud::path::cloud_namespace_candidate(p)
                        || p.is_dir() || zenfile_core::model::is_drive_root(p)),
                None => tree.pane(leaf).map(|pn| pn.tab().path.clone())
                    .filter(|p| crate::cloud::path::cloud_namespace_candidate(p) || p.is_dir()),
            };
            // 「用资源管理器打开」和三种打开形式排在同一行：它们都是
            // 「把这个目录交给谁」的选择，拆成两处反而多一道分隔线。
            let file_target = d.press.context_path.clone()
                .filter(|p| crate::cloud::path::cloud_namespace_candidate(p) || p.is_file());
            let exp_target = dir_target.clone().or_else(|| file_target.clone());
            let mut cells: Vec<(MonoIcon, &'static str, Action, bool)> = Vec::new();
            if let Some(dir) = dir_target.clone() {
                cells.push((MonoIcon::Open, "当前标签",
                            Action::Navigate { leaf, path: dir.clone() }, true));
                cells.push((MonoIcon::Add, "新标签",
                            Action::NewTab { leaf, path: Some(dir.clone()) }, true));
                cells.push((MonoIcon::Square, "新窗口",
                            Action::NewWindow { path: Some(dir) }, true));
            }
            // 分屏打开：文件夹直接开成新窗格；软件内能打开的文件开成阅读器窗格。
            if let Some(p) = dir_target.clone()
                .or_else(|| file_target.clone().filter(|p| opens_in_app(p))) {
                cells.push((MonoIcon::PanelRight, "分屏打开",
                            Action::OpenInSplit { leaf, path: p }, true));
            }
            if let Some(p) = exp_target.clone() {
                // 标签很短：一格只有 ~60pt，写「用资源管理器打开」会被挤掉。
                cells.push((MonoIcon::FolderOpen, "资源管理器",
                            Action::OpenInExplorer { path: p }, true));
            }
            let has_grid = !cells.is_empty();
            if has_grid {
                menu_quick_grid(d, ui, vec![cells], "shell-open-modes", None, right);
                menu_sep(d, ui, t);
            }
            let mut has_rows = false;
            // 「打开方式」：目录没有关联程序，只对文件显示。它从一级菜单
            // 挪到这里，占原来「用资源管理器打开」的位置。
            if let Some(p) = file_target {
                menu_item(d, ui, "打开方式", MonoIcon::Open, "", true,
                          Action::OpenWith { path: p });
                has_rows = true;
            }
            // 「用 xxx 打开」：所有项来自系统 Shell，点击交给 InvokeCommand。
            // 先克隆成 owned，避免渲染时同时持有 d.shell_menu 的借用和 &mut d。
            type ShellVerbRow = (usize, u16, String, Option<PathBuf>, Option<(usize, usize, Vec<u8>)>);
            let verbs: Vec<ShellVerbRow> =
                d.shell_menu
                    .by_category(crate::shellmenu::ShellCategory::OpenWith)
                    .map(|v| (v.ctx, v.id, v.label.clone(), v.exe.clone(), v.icon.clone()))
                    .collect();
            if !verbs.is_empty() { menu_sep(d, ui, t); }
            if verbs.is_empty() && !has_rows {
                menu_item(d, ui, "（无可用程序）", MonoIcon::Open, "", false, Action::CloseMenu);
            }
            for (ctx, id, label, exe, bmp) in verbs {
                // 图标优先级：exe 的高清图标 → Shell 菜单位图（GUID 动词
                // 只有这一条路）→ 单色线条兜底。
                let tex = exe.as_deref()
                    .and_then(|e| crate::openwith::icon_texture(ui.ctx(), e))
                    .or_else(|| bmp.as_ref().and_then(|(w, h, rgba)|
                        crate::openwith::bitmap_texture(ui.ctx(), *w, *h, rgba)));
                menu_item_tex(d, ui, &label, MonoIcon::Open, tex.as_ref(), "", true,
                              Action::InvokeShellVerb { ctx, id });
            }
        }
        MenuId::ShellOther => {
            use crate::shellmenu::ShellCategory;
            // 按归类分节渲染，节间用分隔线；每节标题是只读说明行。
            let cats = [ShellCategory::Share, ShellCategory::Archive,
                        ShellCategory::Edit, ShellCategory::Other];
            type Row = (usize, u16, String, Option<PathBuf>, Option<(usize, usize, Vec<u8>)>);
            let grouped: Vec<(ShellCategory, Vec<Row>)> =
                cats.iter()
                    .map(|c| (*c, d.shell_menu.by_category(*c)
                        .map(|v| (v.ctx, v.id, v.label.clone(), v.exe.clone(), v.icon.clone()))
                        .collect::<Vec<_>>()))
                    .filter(|(_, v)| !v.is_empty())
                    .collect();
            for (i, (cat, verbs)) in grouped.iter().enumerate() {
                if i > 0 { menu_sep(d, ui, t); }
                menu_item(d, ui, cat.label(), MonoIcon::Apps, "", false, Action::CloseMenu);
                for (ctx, id, label, exe, bmp) in verbs {
                    let tex = exe.as_deref()
                        .and_then(|e| crate::openwith::icon_texture(ui.ctx(), e))
                        .or_else(|| bmp.as_ref().and_then(|(w, h, rgba)|
                            crate::openwith::bitmap_texture(ui.ctx(), *w, *h, rgba)));
                    menu_item_tex(d, ui, label, MonoIcon::Open, tex.as_ref(), "", true,
                                  Action::InvokeShellVerb { ctx: *ctx, id: *id });
                }
            }
        }
        MenuId::FavItem => {
            let target = d.press.context_path.clone().unwrap_or_default();
            let is_dir = nav_path_is_dir(&target);
            let exists = crate::cloud::path::cloud_namespace_candidate(&target) || target.exists();
            let can_paste = !d.clipboard.paths.is_empty();
            let delete_cell = if zenfile_core::model::is_drive_root(&target) {
                (MonoIcon::HardDrive, "格式化", Action::OpenFormat { path: target.clone() }, true)
            } else {
                (MonoIcon::Delete, "删除",
                 Action::DeletePaths(vec![target.clone()]), exists)
            };
            let open_cell = if is_dir {
                (Action::Navigate { leaf, path: target.clone() }, true)
            } else {
                (Action::OpenViaPolicy { path: target.clone() }, exists)
            };
            let idx = d.favorites.iter().position(|x| x == &target).unwrap_or(0);
            let total = d.favorites.len();
            let plan = d.menu_cfg.plan("收藏项右键");
            let mut drawn_any = false;
            for key in &plan {
                let key: &str = key;
                if drawn_any && matches!(key, "fav_own" | "fav_openwith") { menu_sep(d, ui, t); }
                match key {
                    "fav_quick" => {
                        menu_quick_grid(d, ui, vec![
                            vec![
                                (MonoIcon::Open, "打开", open_cell.0.clone(), open_cell.1),
                                (MonoIcon::Refresh, "刷新", Action::Refresh { leaf }, true),
                                (MonoIcon::Rename, "重命名", Action::RenameStart { leaf, path: Some(target.clone()) }, exists),
                                (MonoIcon::Info, "属性", Action::ShowProperties { path: target.clone() }, exists),
                            ],
                            vec![
                                (MonoIcon::Copy, "复制", Action::CopyPaths(vec![target.clone()]), exists),
                                (MonoIcon::Cut, "剪切", Action::CutPaths(vec![target.clone()]), exists),
                                delete_cell.clone(),
                                (MonoIcon::Paste, "粘贴", Action::Paste { leaf }, can_paste),
                            ],
                        ], "fav-quick", None, right);
                    }
                    "fav_own" => {
                        let fav_cells = vec![
                            (MonoIcon::StarFill, "取消收藏", Action::ToggleFavorite(target.clone()), true),
                            (MonoIcon::Pin, "置顶", Action::PinFavorite(target.clone()), idx > 0),
                            (MonoIcon::ChevronUp, "上移", Action::MoveFavorite { path: target.clone(), delta: -1 }, idx > 0),
                            (MonoIcon::ChevronDown, "下移", Action::MoveFavorite { path: target.clone(), delta: 1 }, idx + 1 < total),
                        ];
                        menu_quick_grid(d, ui, vec![fav_cells], "fav-own", None, right);
                    }
                    "fav_openwith"
                        if !is_dir && exists => {
                            menu_item(d, ui, "打开方式", MonoIcon::Open, "", true,
                                      Action::OpenWith { path: target.clone() });
                        }
                    _ => {}
                }
                drawn_any = true;
            }
        }
        MenuId::NavPane => {
            let plan = d.menu_cfg.plan("导航窗格右键");
            let target = d.press.context_path.clone().unwrap_or_default();
            let locked = d.press.context_locked;
            let nh = d.press.context_holders.len();
            let hint = if locked { format!("{nh} 个进程") } else { "未占用".to_owned() };
            for key in &plan {
                match *key {
                    "nav_new" => menu_item(d, ui, "在新标签页打开", MonoIcon::Add, "", true, Action::NewTab { leaf, path: None }),
                    "nav_fav" => {
                        if let Some(p) = d.press.context_path.clone() {
                            let faved = d.favorites.iter().any(|x| x == &p);
                            menu_item(d, ui,
                                      if faved { "取消收藏" } else { "收藏" },
                                      if faved { MonoIcon::StarFill } else { MonoIcon::Star },
                                      "", true, Action::ToggleFavorite(p));
                        }
                    }
                    "nav_unlock" => menu_item(d, ui, "解除占用", MonoIcon::Shield, &hint, locked,
                                              Action::UnlockFile { path: target.clone() }),
                    _ => {}
                }
            }
        }
        MenuId::ReaderText => {
            menu_item(d, ui, "排版 / 源码切换", MonoIcon::View, "Ctrl+E", true,
                      Action::ToggleReaderView);
            menu_item(d, ui, "立即保存", MonoIcon::Open, "Ctrl+S", true,
                      Action::ReaderSaveNow);
            menu_sep(d, ui, t);
            menu_item(d, ui, "全选", MonoIcon::Text, "Ctrl+A", true, Action::ReaderSelectAll);
            menu_item(d, ui, "复制", MonoIcon::Copy, "Ctrl+C", true, Action::ReaderClipboard(0));
            menu_item(d, ui, "剪切", MonoIcon::Cut, "Ctrl+X", true, Action::ReaderClipboard(1));
            menu_item(d, ui, "粘贴", MonoIcon::Paste, "Ctrl+V", true, Action::ReaderClipboard(2));
            menu_sep(d, ui, t);
            menu_sub_item(d, ui, "插入", MonoIcon::Add, MenuId::ReaderInsertPlain, right);
            menu_item(d, ui, "自动检测编码", MonoIcon::Refresh, "", true,
                      Action::SetReaderEncoding(String::new()));
            menu_sep(d, ui, t);
            let path = d.reader_doc.as_ref().map(|x| x.path.clone()).unwrap_or_default();
            menu_item(d, ui, "用系统程序打开", MonoIcon::Open, "", !path.as_os_str().is_empty(),
                      Action::OpenExternal { path });
        }
        MenuId::ReaderMarkdown => {
            menu_item(d, ui, "排版 / 源码切换", MonoIcon::View, "Ctrl+E", true,
                      Action::ToggleReaderView);
            menu_item(d, ui, "立即保存", MonoIcon::Open, "Ctrl+S", true,
                      Action::ReaderSaveNow);
            menu_sep(d, ui, t);
            // Office 式分类：所有插入项合并为「文字」「多媒体」两个子菜单。
            menu_sub_item(d, ui, "插入文字", MonoIcon::Text,
                          MenuId::ReaderInsertText, right);
            menu_sub_item(d, ui, "插入多媒体", MonoIcon::Grid,
                          MenuId::ReaderInsertMedia, right);
            menu_sep(d, ui, t);
            let path = d.reader_doc.as_ref().map(|x| x.path.clone()).unwrap_or_default();
            menu_item(d, ui, "用系统程序打开", MonoIcon::Open, "", !path.as_os_str().is_empty(),
                      Action::OpenExternal { path });
        }
        MenuId::ReaderInsertText => {
            menu_item(d, ui, "插入标题", MonoIcon::Text, "", true,
                      Action::ReaderInsert("## 新标题
".into()));
            menu_item(d, ui, "插入粗体", MonoIcon::Text, "Ctrl+B", true,
                      Action::ReaderWrap { before: "**".into(), after: "**".into() });
            menu_item(d, ui, "插入斜体", MonoIcon::Text, "", true,
                      Action::ReaderWrap { before: "*".into(), after: "*".into() });
            menu_item(d, ui, "插入代码块", MonoIcon::Apps, "", true,
                      Action::ReaderInsert("
```rust

```
".into()));
            menu_item(d, ui, "插入链接", MonoIcon::Link, "", true,
                      Action::ReaderWrap { before: "[".into(), after: "](https://)".into() });
            menu_item(d, ui, "插入表格", MonoIcon::Grid, "", true,
                      Action::ReaderInsert("
| 列 1 | 列 2 |
| --- | --- |
| 值 | 值 |
".into()));
            menu_item(d, ui, "插入公式", MonoIcon::Question, "", true,
                      Action::ReaderWrap { before: "$".into(), after: "$".into() });
        }
        MenuId::ReaderInsertMedia => {
            menu_item(d, ui, "插入图片…", MonoIcon::Open, "", true,
                      Action::SetReaderImagePicker(true));
            menu_item(d, ui, "插入附件链接", MonoIcon::Link, "", true,
                      Action::ReaderWrap { before: "[附件](".into(), after: ")".into() });
            menu_item(d, ui, "插入视频链接", MonoIcon::View, "", true,
                      Action::ReaderWrap { before: "[视频](".into(), after: ")".into() });
        }
        MenuId::ReaderInsertPlain => {
            menu_item(d, ui, "追加空行", MonoIcon::Add, "", true,
                      Action::ReaderInsert("
".into()));
            menu_item(d, ui, "插入时间戳", MonoIcon::Clock, "", true,
                      Action::ReaderInsert(crate::app::reader_stamp()));
            menu_item(d, ui, "插入分隔线", MonoIcon::Subtract, "", true,
                      Action::ReaderInsert("
---
".into()));
        }
        MenuId::Recycle => {
            let sel: Vec<PathBuf> = tree.pane(leaf)
                .map(|p| p.tab().view.selection.iter().cloned().collect())
                .unwrap_or_default();
            let has_sel = !sel.is_empty();
            let plan = d.menu_cfg.plan("回收站右键");
            let mut drawn_any = false;
            for key in &plan {
                let key: &str = key;
                if drawn_any && key == "rc_empty" { menu_sep(d, ui, t); }
                match key {
                    "rc_restore" => menu_item(d, ui, "还原", MonoIcon::Refresh, "", has_sel, Action::RecycleRestore { leaf, paths: sel.clone() }),
                    "rc_purge" => menu_item(d, ui, "永久删除", MonoIcon::Delete, "", has_sel, Action::RecyclePurge { leaf, paths: sel.clone() }),
                    "rc_empty" => menu_item(d, ui, "清空回收站", MonoIcon::Delete, "需确认", true, Action::RecycleEmpty { leaf }),
                    "rc_refresh" => menu_item(d, ui, "刷新", MonoIcon::Refresh, "", true, Action::RecycleRefresh { leaf }),
                    "rc_copy_path" => menu_item(d, ui, "复制原路径", MonoIcon::Link, "", has_sel, Action::CopyPath { leaf }),
                    _ => {}
                }
                drawn_any = true;
            }
        }
        MenuId::PortableDevice => {
            let (name, id, _) = d.press.context_path.as_deref()
                .and_then(device_source).unwrap_or_default();
            menu_item(d, ui, "在 ZenFile 中打开", MonoIcon::Open, "", !id.is_empty(),
                      Action::OpenPortableDevice {
                          id: id.clone(), name: name.clone(), leaf });
            menu_item(d, ui, "在资源管理器中打开", MonoIcon::FolderOpen, "",
                      !id.is_empty(), Action::OpenPortableExternal { id });
        }
        MenuId::Keys => {
            // 内容来自打开瞬间的快照：菜单弹出后选区 / 聚焦若变了，已画出的
            // 列表不会中途换一套（尺寸跳动比内容略旧更刺眼）。
            let rows = d.press.status_hints.clone();
            if rows.is_empty() {
                menu_item(d, ui, "当前没有可用的快捷键", MonoIcon::Keyboard, "", false,
                          Action::CloseMenu);
            }
            for (label, chord, cmd) in rows {
                let action = match cmd {
                    Some(i) => Action::RunCmd { cmd: i },
                    // 纯说明行（如「Esc 取消拖拽」）：点击只收起菜单，
                    // 不做一个看不出来的空动作。
                    None => Action::CloseMenu,
                };
                menu_item(d, ui, &label, MonoIcon::Keyboard, &chord, true, action);
            }
        }
    }
}

/// 「查看」菜单（View / SubView 共用）：按 menu_cfg 的「查看菜单」顺序与显隐渲染。
/// 「查看」菜单的一格：图标居中 + 布局名。
const VIEW_CELL_W: f32 = 74.0;
const VIEW_CELL_H: f32 = 52.0;
const VIEW_COLS: usize = 3;

/// 视图模式的缩略图：直接画出**这个布局长什么样**（2×2 大格 / 4×3 中格 /
/// 列表的三行短横 / 详细信息的列 / 平铺的格子 + 文字条 / 内容的大图标 +
/// 两行说明）。八种模式共用一个通用图标等于没标，所以这里按模式现画。
fn view_mode_glyph(p: &Painter, r: Rect, color: Color32, mode: ViewMode) {
    let stroke = Stroke::new(1.2_f32, color);
    // 网格类：cols×rows 的小方块，格子越大数量越少——和真实布局一致。
    let grid = |cols: usize, rows: usize, pad: f32, round: f32| {
        let gap = pad;
        let w = (r.width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let h = (r.height() - gap * (rows as f32 - 1.0)) / rows as f32;
        for cy in 0..rows {
            for cx in 0..cols {
                let cell = Rect::from_min_size(
                    egui::pos2(r.left() + cx as f32 * (w + gap),
                               r.top() + cy as f32 * (h + gap)),
                    egui::vec2(w, h));
                p.rect_filled(cell, CornerRadius::same(round as u8), color);
            }
        }
    };
    // 行式：左边一个小方块 + 右边一到两条细横线。
    let rows = |n: usize, lines: usize, square: f32| {
        let step = r.height() / n as f32;
        for i in 0..n {
            let y = r.top() + step * (i as f32 + 0.5);
            let sq = Rect::from_center_size(
                egui::pos2(r.left() + square * 0.5, y), egui::vec2(square, square));
            p.rect_filled(sq, CornerRadius::same(1), color);
            for l in 0..lines {
                let ly = y + (l as f32 - (lines as f32 - 1.0) * 0.5) * 3.4;
                let x0 = r.left() + square + 3.0 + if l > 0 { 8.0 } else { 0.0 };
                p.line_segment([egui::pos2(x0, ly), egui::pos2(r.right(), ly)], stroke);
            }
        }
    };
    match mode {
        ViewMode::ExtraLarge => grid(2, 2, 2.0, 2.0),
        ViewMode::Large => grid(3, 2, 1.8, 2.0),
        ViewMode::Medium => grid(4, 3, 1.6, 1.0),
        ViewMode::Small => grid(5, 4, 1.4, 1.0),
        ViewMode::List => rows(3, 1, 5.0),
        ViewMode::Details => rows(3, 2, 5.0),
        ViewMode::Tiles => {
            // 平铺：两列「图标 + 文字条」。
            for i in 0..2 {
                let cx = r.left() + r.width() * (0.25 + 0.5 * i as f32);
                p.rect_filled(Rect::from_center_size(
                    egui::pos2(cx, r.top() + r.height() * 0.36),
                    egui::vec2(9.0, 9.0)), CornerRadius::same(2), color);
                p.rect_filled(Rect::from_min_size(
                    egui::pos2(cx - 7.0, r.top() + r.height() * 0.72),
                    egui::vec2(14.0, 2.0)), CornerRadius::same(1), color);
            }
        }
        ViewMode::Content => {
            // 内容：左边大图标 + 右边两行文字。
            p.rect_filled(Rect::from_center_size(
                egui::pos2(r.left() + 7.0, r.center().y),
                egui::vec2(12.0, 12.0)), CornerRadius::same(2), color);
            for l in 0..2 {
                let y = r.center().y + (l as f32 - 0.5) * 4.5;
                p.line_segment([egui::pos2(r.left() + 16.0, y),
                                egui::pos2(r.right(), y)], stroke);
            }
        }
    }
}

/// 「查看」菜单：八种布局排成一行三格的网格（图标就是布局缩略图），
/// 与下面三个开关（显示隐藏 / 显示受保护 / 预览窗格）用分隔线分开。
fn draw_view_menu(d: &mut Draw, ui: &mut Ui, tree: &Node, t: Theme, _right: f32) {
    let leaf = d.active_leaf;
    let tab = tree.pane(leaf).map(|p| p.tab());
    let cur = tab.map(|x| x.view_mode);
    let plan = d.menu_cfg.plan("查看菜单");

    let mut modes: Vec<ViewMode> = Vec::new();
    let mut toggles: Vec<&'static str> = Vec::new();
    for key in &plan {
        match *key {
            "vw_xlarge" => modes.push(ViewMode::ExtraLarge),
            "vw_large" => modes.push(ViewMode::Large),
            "vw_medium" => modes.push(ViewMode::Medium),
            "vw_small" => modes.push(ViewMode::Small),
            "vw_list" => modes.push(ViewMode::List),
            "vw_details" => modes.push(ViewMode::Details),
            "vw_tiles" => modes.push(ViewMode::Tiles),
            "vw_content" => modes.push(ViewMode::Content),
            "vw_hidden" => toggles.push("vw_hidden"),
            "vw_protected" => toggles.push("vw_protected"),
            "vw_preview" => toggles.push("vw_preview"),
            _ => {}
        }
    }

    if !modes.is_empty() {
        view_mode_grid(d, ui, t, &modes, cur);
    }
    if !toggles.is_empty() {
        if !modes.is_empty() { menu_sep(d, ui, t); }
        for key in toggles {
            match key {
                "vw_hidden" => menu_item(
                    d, ui, "显示隐藏的项目",
                    if tab.map(|x| x.show_hidden).unwrap_or(false) { MonoIcon::Eye } else { MonoIcon::EyeOff },
                    "", true, Action::ToggleHidden),
                "vw_protected" => menu_item(
                    d, ui, "显示受保护的隐藏文件", MonoIcon::Shield, "", true,
                    Action::ToggleProtected),
                _ => menu_item(d, ui, "预览窗格", MonoIcon::PanelRight, "", true,
                               Action::TogglePreview),
            }
        }
    }
}

/// 视图网格：一行 `VIEW_COLS` 格，当前布局用 accent 边框 + accent 文字标出。
fn view_mode_grid(d: &mut Draw, ui: &mut Ui, t: Theme, modes: &[ViewMode],
                  cur: Option<ViewMode>) {
    let a = d.menu_alpha;
    let p_owned = ui.painter().clone();
    let p = &p_owned;
    for (ri, chunk) in modes.chunks(VIEW_COLS).enumerate() {
        let (band, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), VIEW_CELL_H), Sense::hover());
        let cw = band.width() / VIEW_COLS as f32;
        for (i, m) in chunk.iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(band.left() + cw * i as f32 + 2.0, band.top()),
                egui::vec2(cw - 4.0, VIEW_CELL_H - 3.0));
            let resp = ui.interact(r, ui.id().with(("zf-vw-cell", ri, i)), Sense::click());
            let on = cur == Some(*m);
            let hv = if d.ghost { 0.0 } else {
                anim::fade(d.ctx, ("zf-vw-h", m.label()), resp.hovered() && !on, anim::HOVER)
            };
            let selected = if on { 1.0 } else { hv * 0.6 };
            if selected > 0.001 {
                p.rect_filled(r, CornerRadius::same(6),
                              anim::dim(anim::mix(t.popup_hover, t.row_selected, 0.5 * selected), a * selected));
                p.rect_stroke(r, CornerRadius::same(6),
                              Stroke::new(1.0_f32, anim::dim(t.accent, a * selected)),
                              egui::StrokeKind::Inside);
            }
            let fg = if on { t.accent } else { t.text_sub };
            // 图标区：格子上方 26pt；文字贴在底部。
            let gr = Rect::from_center_size(
                egui::pos2(r.center().x, r.top() + 17.0), egui::vec2(26.0, 16.0));
            view_mode_glyph(p, gr, anim::dim(fg, a), *m);
            text(p, egui::pos2(r.center().x, r.bottom() - 11.0), Align2::CENTER_CENTER,
                 &fit(p, m.label(), 11.0, r.width() - 4.0), 11.0,
                 anim::dim(if on { t.text } else { t.text_sub }, a));
            if menu_hit(d, ui, r, &resp) {
                emit(d, Action::SetViewMode(*m));
            }
        }
    }
}

/// 「排序方式」菜单（Sort / SubSort 共用）。
fn draw_sort_menu(d: &mut Draw, ui: &mut Ui, tree: &Node, t: Theme) {
    let leaf = d.active_leaf;
    let cur = tree.pane(leaf).map(|p| p.tab().view.sort);
    let plan = d.menu_cfg.plan("排序方式菜单");
    let mut drawn_any = false;
    for key in &plan {
        let key: &str = key;
        if drawn_any && key == "srt_reverse" { menu_sep(d, ui, t); }
        let k = match key {
            "srt_name" => Some((SortKey::Name, "名称", MonoIcon::Text)),
            "srt_modified" => Some((SortKey::Modified, "修改日期", MonoIcon::Clock)),
            "srt_type" => Some((SortKey::Type, "类型", MonoIcon::Tag)),
            "srt_size" => Some((SortKey::Size, "大小", MonoIcon::NumberRow)),
            _ => None,
        };
        if let Some((sk, label, g)) = k {
            let sc = if cur == Some(sk) { MENU_CHECK } else { "" };
            menu_item(d, ui, label, g, sc, true, Action::SetSort(sk));
        } else if key == "srt_reverse" {
            menu_item(d, ui, "反转排序方向", MonoIcon::Sort, "", true, Action::ToggleSortDir);
        }
        drawn_any = true;
    }
}

/// 命令栏「更多」下拉（MenuId::More）。
fn draw_more_menu(d: &mut Draw, ui: &mut Ui, t: Theme, leaf: u64) {
    let _ = (t, leaf);
    let plan = d.menu_cfg.plan("更多下拉");
    for key in &plan {
        match *key {
            "more_newwin" => menu_item(d, ui, "新建窗口", MonoIcon::Open, "", true, Action::NewWindow { path: None }),
            "more_ops" => menu_item(d, ui, "文件操作", MonoIcon::HardDrive, "", true, Action::ToggleOperations),
            "more_settings" => menu_item_sc(d, ui, "设置", MonoIcon::Settings, Cmd::OpenSettings, true, Action::OpenSettings),
            // 已合并/删除的旧键（更多里不再重复别的菜单已有的功能）：
            // more_undo / more_copy_path / more_hidden / more_protected。
            _ => {}
        }
    }
}

#[cfg(test)]
mod settings_layout_tests {
    use super::*;
    use egui::LayerId;

    fn painter() -> Painter {
        let ctx = Context::default();
        // eframe 正常启动时会装载项目字体；裸 Painter 单测必须走同一条路径，
        // 否则文字测量恒为 0，span 测试会失去意义。
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        Painter::new(ctx, LayerId::background(),
                     Rect::from_min_max(Pos2::ZERO, egui::pos2(2000.0, 1000.0)))
    }

    fn info() -> SetRow {
        SetRow::Info {
            icon: MonoIcon::Info, label: "标签", desc: "说明",
            value: "值".to_owned(),
        }
    }
    fn choice(desc: &'static str) -> SetRow {
        SetRow::Choice { icon: MonoIcon::Settings, label: "选择", desc,
            options: vec![("全新标签", true, Action::SetStartupMode(0))] }
    }

    #[test]
    fn three_rows_share_one_line_and_each_takes_one_column() {
        // 产品决策：每个设置项占一列，一行三个。
        let p = painter();
        let rows = vec![info(), info(), info()];
        let (rects, h) = layout_rows(&rows, 3, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        let unit = (900.0 - 16.0) / 3.0;
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].top(), rects[1].top());
        assert_eq!(rects[1].top(), rects[2].top());
        assert!(rects[1].left() >= rects[0].right());
        assert!(rects[2].left() >= rects[1].right());
        for r in &rects {
            assert!((r.width() - unit).abs() < 0.01, "每项宽度 {}", r.width());
        }
        assert!(h >= rects[0].bottom() - 0.001);
    }

    #[test]
    fn long_text_still_takes_only_one_column() {
        // 文字再长也不扩列、不独占整行，只在列内截断。
        let p = painter();
        let rows = vec![choice("Restore tabs and previous window paths when ZenFile starts")];
        let (rects, _) = layout_rows(&rows, 3, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        let unit = (900.0 - 16.0) / 3.0;
        assert!((rects[0].width() - unit).abs() < 0.01,
                "实际宽度 {}", rects[0].width());
    }

    #[test]
    fn big_canvas_rows_still_span_the_whole_row() {
        let p = painter();
        let rows = vec![SetRow::Shortcuts];
        let (rects, _) = layout_rows(&rows, 3, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        assert!((rects[0].width() - 900.0).abs() < 0.01,
                "大画布应铺满整行，实际 {}", rects[0].width());
    }

    #[test]
    fn shortcuts_row_fills_the_visible_body() {
        let p = painter();
        let rows = vec![SetRow::Shortcuts];
        let (rects, h) = layout_rows(&rows, 2, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        assert!((rects[0].height() - 660.0).abs() < 0.01);
        assert!((h - 660.0).abs() < 0.01);
    }

    #[test]
    fn group_height_matches_its_rendered_rows() {
        let p = painter();
        let make_rows = || vec![info(), info(), info(), choice("说明")];
        let g = SetGroup::new("分组", "说明", MonoIcon::Settings, make_rows());
        let h = g.height(3, 700.0, 900.0, &p);
        let rows = make_rows();
        let (rects, body) = layout_rows(&rows, 3, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        assert_eq!(rects.len(), 4);
        assert!((h - (44.0 + body + 10.0)).abs() < 0.01,
                "实际高度 {h}，期望 {}", 44.0 + body + 10.0);
    }

    /// 「曲线」页 = 6 条曲线 + 恢复默认 + 保底说明 + 归一化说明，共 9 行，
    /// 每行各占一列，正好排成 3 行 3 列。分组高度必须等于逐行量出来的高度，
    /// 否则外层滚动区的长度与实际内容对不上（滚不到底 / 底部留白）。
    #[test]
    fn chart_group_fits_a_three_by_three_grid() {
        let p = painter();
        let rows = || {
            let mut rows: Vec<SetRow> = crate::opchart::Series::ALL.iter()
                .map(|s| SetRow::Series { idx: s.index() as u8 })
                .collect();
            rows.push(info());
            rows.push(info());
            rows.push(info());
            rows
        };
        let g = SetGroup::new("文件操作窗曲线", "选择指标与配色", MonoIcon::Spark, rows());
        let h = g.height(3, 700.0, 900.0, &p);
        let (rects, body) = layout_rows(&rows(), 3, 0.0, 0.0, 900.0, 8.0, 700.0, &p);
        assert_eq!(rects.len(), 9);
        // 3 行 × 54 高 + 2 × 8 行距。
        assert!((body - 178.0).abs() < 0.01, "内容高度 {body}");
        assert!((h - (44.0 + body + 10.0)).abs() < 0.01, "分组高度 {h}");
    }

    /// 曲线行必须和 Toggle 行同高同列：混排时栅格才对得齐。
    #[test]
    fn series_rows_are_single_column_toggle_height() {
        let p = painter();
        for s in crate::opchart::Series::ALL {
            let row = SetRow::Series { idx: s.index() as u8 };
            assert!(!row.full_width());
            assert_eq!(row.span(3, 280.0, 8.0, &p), 1);
            assert_eq!(row.height(), 54.0);
            // 设置搜索要能按「速度」「硬盘读取」这类词命中。
            let (label, hint) = row.search_text();
            assert_eq!(label, s.label());
            assert_eq!(hint, s.hint());
        }
    }

    /// 五种材质的预览参数必须两两不同，否则设置页又会出现几张一样的纯色块。
    #[test]
    fn all_material_previews_are_visually_distinct() {
        let styles: Vec<_> = MATERIALS.iter()
            .map(|m| material_preview_style(*m)).collect();
        assert_eq!(styles.len(), 5);
        for i in 0..styles.len() {
            for j in (i + 1)..styles.len() {
                assert_ne!(styles[i], styles[j], "{} 与 {} 的预览参数相同",
                           MATERIALS[i].label(), MATERIALS[j].label());
            }
        }
        assert!(material_preview_style(Material::None).opaque);
        let blur = material_preview_style(Material::Blur);
        assert_eq!(blur.tint.3, 0, "高斯模糊不应带色调");
        assert!(!blur.grain, "高斯模糊不应带颗粒");
        assert!(blur.glow_layers >
                material_preview_style(Material::Mica).glow_layers);
        assert!(material_preview_style(Material::Acrylic).grain);
        assert!(material_preview_style(Material::MicaAlt).dark_tabs);
    }
}

