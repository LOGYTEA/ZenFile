/// 「新建」主菜单：命令栏下拉（NewItem）与右键子菜单（SubNew）共用这一份。
///
/// 布局是「一行多个格子」的类型面板，按文本 / Office / 数据 / 网页 / 编程 /
/// 批处理 / 其他分组。原来一长串竖排菜单行把近三十种格式平铺下来，看不清
/// 结构；格子面板一屏内就能扫完，且每个格子都带彩色文件图标。
/// 分屏时每个窗格顶部标题栏的高度。
const PANE_BAR_H: f32 = 28.0;

const NEW_TILE_COLS: usize = 4;
// 格子宽 = 一列的「节距」：图标 23 + 文字最长约 55，再留一点边。早前按 84
// 排，两列图标之间会空出 60pt，多数分组只有两项，看着像被拉开的两个孤岛。
// 现在压到 56（图标间 33pt），菜单整体也跟着收窄。
/// 格子内容保持原尺寸：用户要的是**菜单卡片变高**，不是把图标/文字/行距
/// 一起拉伸。下面这些数字回到 54/56/16/2/23/12/5 的原值。
const NEW_TILE_H: f32 = 54.0;
const NEW_TILE_W: f32 = 56.0;
/// 分组标题行高。标题是 10pt 小字，22 的高度让每组之间空出一道宽缝。
const NEW_CAPTION_H: f32 = 16.0;
/// 面板里竖向 item_spacing。
const NEW_ROW_GAP: f32 = 2.0;
/// 格子内「图标 + 文字」整块的高度：图标 23 + 间隙 5 + 文字 12。
const NEW_ICON: f32 = 23.0;
const NEW_LABEL_H: f32 = 12.0;
const NEW_ICON_GAP: f32 = 5.0;
const NEW_TILE_BLOCK_H: f32 = NEW_ICON + NEW_ICON_GAP + NEW_LABEL_H;
/// 「新建」菜单最大高度占屏幕高度的百分比，设置页的大胶囊滑块调这个值。
const MENU_HEIGHT_PCT_MIN: u8 = 35;
const MENU_HEIGHT_PCT_MAX: u8 = 85;

/// 菜单内容区的可用高度：按屏幕高度百分比封顶，再对齐到「标题 + 格子」
/// 整行，裁切边不会落在半行上。内容比上限矮时按内容给，不硬撑到上限。
///
/// 高度按**内容需要**给（见 `new_menu_wanted_h`），不是拿历史实测值往下压：
/// 滚动区的实测高度就是视口高度，用它当上限会让面板再也长不回去。
fn new_menu_cap_h(d: &Draw) -> f32 {
    new_menu_cap_h_in(d.ctx.screen_rect().height(), d.cfg.menu_max_height)
}

fn new_menu_cap_h_in(screen_h: f32, pct: u8) -> f32 {
    let row = NEW_CAPTION_H + NEW_ROW_GAP + NEW_TILE_H + NEW_ROW_GAP;
    let pct = pct.clamp(MENU_HEIGHT_PCT_MIN, MENU_HEIGHT_PCT_MAX) as f32 / 100.0;
    ((screen_h * pct) / row).floor().max(2.0) * row
}

fn new_panel_max_h(d: &Draw) -> f32 {
    let wanted = new_menu_wanted_h(d);
    let cap = new_menu_cap_h(d);
    let row = NEW_CAPTION_H + NEW_ROW_GAP + NEW_TILE_H + NEW_ROW_GAP;
    (wanted.min(cap) / row).ceil().max(2.0) * row
}

/// 「新建」菜单内容需要的高度（不含卡片内边距）。
///
/// 容器行 + 每个分组的标题行与格子行 + 两条分隔线 + 底部「编辑菜单」一行。
/// 自己算而不是读实测值，理由见 `new_panel_max_h`。
fn new_menu_wanted_h(d: &Draw) -> f32 {
    // 编辑态用的是编辑器里的临时条目，浏览态用已提交的菜单表。
    match &d.new_menu_editor {
        Some(ed) => new_items_wanted_h(&ed.items),
        None => new_items_wanted_h(&d.new_menu),
    }
}

fn new_items_wanted_h(items: &[crate::newitem::MenuEntry]) -> f32 {
    let rows = |n: usize| n.div_ceil(NEW_TILE_COLS) as f32;
    let mut h = 0.0_f32;
    let containers = crate::newitem::containers().len();
    if containers > 0 {
        h += rows(containers) * (NEW_TILE_H + NEW_ROW_GAP);
        h += MENU_SEP_H;
    }
    for (_, tiles) in tile_runs(items) {
        h += NEW_CAPTION_H + NEW_ROW_GAP;
        h += rows(tiles.len()) * (NEW_TILE_H + NEW_ROW_GAP);
    }
    h + MENU_SEP_H + POPUP_ITEM_H
}

/// 格子面板里的一个格子。`idx` 是它在条目数组里的下标（编辑 / 挑选态用来
/// 定位拖动、删除、改名），浏览态用不到。
struct Tile {
    spec: crate::newitem::NewSpec,
    label: String,
    idx: usize,
}

/// 编辑态一帧内收到的格子操作，统一在绘制结束后应用，避免边遍历边改数组。
#[derive(Default)]
struct TileHit {
    del: Option<usize>,
    rename: Option<usize>,
    commit: Option<(usize, String)>,
}

/// 编辑态传给格子面板的可变状态。字段来自 `NewMenuEditor` 的不同成员，
/// 分开借用才不会和条目数组打架。
struct TileEdit<'a> {
    hit: &'a mut TileHit,
    editing: &'a mut Option<(usize, String)>,
    drag: &'a mut Option<usize>,
    grab: &'a mut egui::Vec2,
    /// 本帧每个格子的「槽位」矩形，拖动落位靠它做命中测试。
    rects: &'a mut Vec<(usize, Rect)>,
    /// 上一帧的「条目下标 + 槽位左上角」，用于只在换位时播滑动动画。
    prev: &'a mut std::collections::HashMap<String, (usize, Pos2)>,
    /// 松手后会落到哪一格（画强调框）。拖动过程中网格不动，所以这个值稳定。
    target: Option<usize>,
    /// 实时「挤位」偏移：被拖走的空位后面那些格子要滑一格让开。
    shifts: &'a std::collections::HashMap<usize, egui::Vec2>,
}

/// 浏览态拖动排序：格子照样「点了就新建」，但按住拖动能当场调顺序。
///
/// 实时「挤位」：拖动时把目标位置之后的格子依次滑开一格，中间那个空位
/// 跟着指针走。只改绘制偏移，不改条目顺序——松手才真正提交。
fn drag_make_room(from: Option<usize>, target: Option<usize>,
                  slots: &[(usize, Rect)]) -> std::collections::HashMap<usize, egui::Vec2> {
    let mut out = std::collections::HashMap::new();
    let (Some(from), Some(to)) = (from, target) else { return out };
    if from == to || slots.len() < 2 { return out; }
    let pos = |i: usize| slots.iter().position(|(x, _)| *x == i);
    let (Some(pf), Some(pt)) = (pos(from), pos(to)) else { return out };
    if pf == pt { return out; }
    if pf < pt {
        for p in (pf + 1)..=pt {
            if let Some((idx, r)) = slots.get(p).copied() {
                out.insert(idx, slots[p - 1].1.min - r.min);
            }
        }
    } else {
        for p in pt..pf {
            if let Some((idx, r)) = slots.get(p).copied() {
                out.insert(idx, slots[p + 1].1.min - r.min);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 轮排（放射）新建菜单
// ---------------------------------------------------------------------------

/// 轮排新建会话：从「新建」主区按下并拖出后建立，松手结束。
#[derive(Clone, Copy, Debug)]
pub struct RadialNew {
    pub leaf: u64,
    /// 按钮中心（屏幕/客户区坐标，与 `Pos2` 其它地方一致）。
    pub center: Pos2,
    /// 按下点，用来算拖动距离（决定展开几圈）。
    pub origin: Pos2,
}

/// 设置页「右键菜单」编辑器的拖拽会话。拖动时被拖的行跟着指针浮起，
/// 其余行按 `to` 让位；松手提交排序 / 显隐。
#[derive(Clone, Debug)]
pub struct CmDrag {
    /// 菜单名（决定是哪一套列表）。
    pub menu: String,
    /// 正在拖的项 key。
    pub key: String,
    /// 是否从「已隐藏」区拖出（true = 当前隐藏，拖回菜单即恢复）。
    pub from_hidden: bool,
    /// 当前落点：可见项里的插入下标（0..=可见项数）。
    pub to: usize,
    /// 指针是否落在「已隐藏」区（true = 松手会隐藏该项）。
    pub over_hidden: bool,
    /// 指针相对行顶的偏移，让浮起行跟手。
    pub grab_dy: f32,
}

/// 轮排菜单的一圈：左半边放一个分组、右半边放下一个分组。
pub struct RadialRing {
    /// 本圈半径（相对中心）。
    pub radius: f32,
    /// 左半边的分组标题与格子中心点。
    pub left: (crate::newitem::Group, Vec<Pos2>),
    pub right: (crate::newitem::Group, Vec<Pos2>),
}

/// 轮排新建菜单总开关。设 false 时既不建立会话也不创建窗口，
/// 相关代码保留以便日后重启。当前状态：下线（卡顿与透明裁剪成本未解决）。
const RADIAL_ENABLED: bool = false;
/// 每圈每侧最多放几个类型。卡片沿半圆弧排，3 个是弧长与卡片宽的平衡点。
const RADIAL_PER_SIDE: usize = 3;
/// 第一圈半径；之后每圈 +RADIAL_RING_STEP。半径整体压小，轮盘不再占掉
/// 大半屏幕（用户看到 4 圈 532pt 半径的巨盘直接骂「会不会改」）。
const RADIAL_R0: f32 = 118.0;
const RADIAL_RING_STEP: f32 = 92.0;
const RADIAL_MAX_RINGS: usize = 3;
/// 每个类型的卡片尺寸。
const RADIAL_CARD: egui::Vec2 = egui::vec2(56.0, 52.0);
/// 轮盘展开时长。整组从圆心撑开，卡片再错峰跟进。
const RADIAL_OPEN_SECS: f32 = 0.15;

/// 把「分组 → 类型」铺成若干圈，左右交替。
///
/// 第 1 圈左 = 第 1 个分组、右 = 第 2 个；第 2 圈左 = 第 3 个、右 = 第 4 个，
/// 依此类推。单个分组的类型超过 `RADIAL_PER_SIDE` 时，多出来的顺延到下一圈
/// 的同一侧（保持「同一类在一侧」的直觉）。
///
/// 返回的坐标是**相对中心**的偏移；调用方加上按钮中心即可。
pub fn radial_layout(groups: &[(crate::newitem::Group, usize)]) -> Vec<RadialRing> {
    // 展开成「每侧最多 N 个」的槽位序列，按分组顺序填。
    let mut sides: Vec<(crate::newitem::Group, usize)> = Vec::new();
    for (g, n) in groups {
        let mut left = *n;
        while left > 0 {
            let take = left.min(RADIAL_PER_SIDE);
            sides.push((*g, take));
            left -= take;
        }
    }
    let mut out = Vec::new();
    let mut idx = 0usize;
    for ring in 0..RADIAL_MAX_RINGS {
        if idx >= sides.len() { break; }
        let radius = RADIAL_R0 + ring as f32 * RADIAL_RING_STEP;
        let take = |i: usize| -> (crate::newitem::Group, Vec<Pos2>) {
            let (g, n) = sides[i];
            (g, vec![Pos2::ZERO; n])
        };
        let left = take(idx);
        idx += 1;
        let right = if idx < sides.len() { let r = take(idx); idx += 1; r }
                    else { (left.0, Vec::new()) };
        out.push(RadialRing { radius, left, right });
    }
    // 每圈：左侧分组占左半圆（100°..260°）、右侧占右半圆（-80°..80°），
    // 各按本侧数量均分。半径必须够大，否则两侧靠上下两端的卡片会互相压住
    // ——`RADIAL_PER_SIDE` 与 `RADIAL_R0` 是配套的（每侧 3 张、r0=160 时
    // 相邻卡片弧距 ≈ 84pt，大于卡片宽 62）。
    for ring in out.iter_mut() {
        let r = ring.radius;
        let place = |n: usize, side_left: bool| -> Vec<Pos2> {
            if n == 0 { return Vec::new(); }
            (0..n).map(|i| {
                // 这一侧的弧段先按类型数量**等分**，每个类型落在自己那一份的
                // 正中（不是首尾贴边）——这样两侧看起来是对称的。
                let t = (i as f32 + 0.5) / n as f32;
                // 右半：-70°..70°；左半：110°..250°。两侧共用 140° 跨度，
                // 端点分别停在正上/正下方两侧，不会越过中线。
                let deg = if side_left { 110.0 + 140.0 * t } else { -70.0 + 140.0 * t };
                let th = deg.to_radians();
                let (s, c) = th.sin_cos();
                egui::pos2(c * r, -s * r)
            }).collect()
        };
        let ln = ring.left.1.len();
        let rn = ring.right.1.len();
        ring.left.1 = place(ln, true);
        ring.right.1 = place(rn, false);
    }
    out
}

/// 格子的三种用法：浏览（点了就新建）、编辑（拖动 / 改名 / 删除）、挑选
/// （右侧面板里点了加到末尾，也可以拖进左侧网格）。三者画法完全一样，只有
/// 点击语义不同——所以进编辑不会变成另一套界面。
enum TileMode<'a> {
    Browse { leaf: u64 },
    /// 浏览态 + 可拖动排序（右键「新建」菜单里用）。
    Edit(TileEdit<'a>),
    Pick {
        picked: &'a mut Option<usize>,
        drag_key: &'a mut Option<String>,
        /// 抓取偏移，拖出来的浮动格子靠它跟手。
        grab: &'a mut egui::Vec2,
    },
}

/// 把条目按「相邻两条同组」切成段：段序即显示序，段首插一条小字标题。
/// 重排之后分组跟着顺序走，不会出现「标题说文本、下面却是 Python」。
fn tile_runs(items: &[crate::newitem::MenuEntry]) -> Vec<(crate::newitem::Group, Vec<Tile>)> {
    let mut out: Vec<(crate::newitem::Group, Vec<Tile>)> = Vec::new();
    for (i, e) in items.iter().enumerate() {
        let Some(spec) = crate::newitem::entry_spec(e) else { continue };
        // 分组以条目自己记的为准（用户把它拖进别的组时），否则按扩展名。
        let g = crate::newitem::resolved_group(e)
            .unwrap_or_else(|| crate::newitem::group_of(&spec));
        let label = if e.label.trim().is_empty() {
            crate::newitem::tile_label(&spec)
        } else {
            e.label.trim().to_string()
        };
        let tile = Tile { spec, label, idx: i };
        match out.last_mut() {
            Some((last, v)) if *last == g => v.push(tile),
            _ => out.push((g, vec![tile])),
        }
    }
    out
}

/// 一组格子。`key` 只用于 egui 交互 id，同一张菜单里必须唯一。
fn new_tile_grid(d: &mut Draw, ui: &mut Ui, tiles: &[Tile], key: &str, mut mode: TileMode<'_>) {
    let t = d.theme;
    let a = d.menu_alpha;
    let editing = matches!(mode, TileMode::Edit(_));
    // 挑选面板的格子也要能拖（拖进左侧网格就是添加），所以两者都要
    // click_and_drag；只给 Edit 的话 Pick 那边连 drag_started 都不会有。
    let draggable = editing || matches!(mode, TileMode::Pick { .. });
    let p_owned = ui.painter().clone();
    let p = &p_owned;

    // 每格能放下的文字宽度。像「Markdown」这种 8 字符名宁可小半号也不截断——
    // 截断会变成「Markdo…」，而字号小一档几乎看不出来。同一组共用一个字号，
    // 免得一行里两种字号。
    let cell_w = ui.available_width() / NEW_TILE_COLS as f32;
    let text_w = (cell_w - 8.0).max(10.0);
    let mut label_fs = 12.0_f32;
    while label_fs > 9.0 && tiles.iter().any(|t| width(p, &t.label, label_fs) > text_w) {
        label_fs -= 0.5;
    }

    for (ri, chunk) in tiles.chunks(NEW_TILE_COLS).enumerate() {
        let (band, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), NEW_TILE_H), Sense::hover());
        let cell = band.width() / NEW_TILE_COLS as f32;

        // 改名：整行换成一条输入框。格子只有 ~60pt 宽，塞不下中文名；换成
        // 整行宽度后，改长名字也不用眯着眼看，位置仍在原处。
        let renaming = match &mode {
            TileMode::Edit(e) => chunk.iter()
                .find(|x| matches!(e.editing.as_ref(), Some((ei, _)) if *ei == x.idx))
                .map(|x| x.idx),
            _ => None,
        };
        if let (Some(idx), TileMode::Edit(e)) = (renaming, &mut mode) {
            let field = band.shrink2(egui::vec2(2.0, 2.0));
            p.rect_filled(field, CornerRadius::same(6), anim::dim(t.popup_hover, a));
            p.rect_stroke(field, CornerRadius::same(6),
                          Stroke::new(1.0_f32, anim::dim(t.accent, a)),
                          egui::StrokeKind::Inside);
            if let Some(k) = chunk.iter().position(|x| x.idx == idx) {
                paint_icon(d, p, crate::newitem::color_icon(&chunk[k].spec),
                           Rect::from_min_size(
                               egui::pos2(field.left() + 10.0, field.center().y - NEW_ICON * 0.5),
                               egui::vec2(NEW_ICON, NEW_ICON)));
            }
            if let Some((_, buf)) = e.editing.as_mut() {
                let tr = Rect::from_min_max(
                    egui::pos2(field.left() + 36.0, field.top() + 4.0),
                    egui::pos2(field.right() - 8.0, field.bottom() - 4.0));
                let rsp = ui.put(tr, egui::TextEdit::singleline(buf)
                    .id(Id::new("zf-nme-rename"))
                    .frame(false)
                    .font(body_font(12.5))
                    .margin(egui::Margin::symmetric(2, 2))
                    .hint_text("改名后回车")
                    .desired_width(tr.width()));
                rsp.request_focus();
                let enter = d.ctx.input(|i| i.key_pressed(egui::Key::Enter));
                let esc = d.ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let away = d.ctx.input(|i| {
                    i.pointer.primary_released()
                        && i.pointer.latest_pos().is_some_and(|q| !field.contains(q))
                });
                if esc {
                    *e.editing = None;
                } else if enter || away {
                    e.hit.commit = Some((idx, buf.trim().to_string()));
                    *e.editing = None;
                }
            }
            continue;
        }

        for (ci, tile) in chunk.iter().enumerate() {
            let slot = Rect::from_min_size(
                egui::pos2(band.left() + ci as f32 * cell + 1.0, band.top() + 1.0),
                egui::vec2(cell - 2.0, NEW_TILE_H - 2.0));
            // 位置动画只在「顺序真的变了」时触发：算一个「旧槽位 − 新槽位」
            // 的偏移，再让它衰减到 0。
            //
            // 早前是拿绝对槽位插值，结果每次滚动都会让每个格子去追自己的
            // 新槽位——图标、文字、分组标题各追各的，观感就是「不是一起动」。
            // 滚动只平移 slot、不改下标，所以这里不会产生偏移。
            let mut off = (0.0_f32, 0.0_f32);
            let prev_map = match &mut mode {
                TileMode::Edit(e) => Some(&mut *e.prev),
                _ => None,
            };
            if let Some(prev) = prev_map {
                let k = tile.spec.key.clone();
                if let Some((pi, ppos)) = prev.get(&k).copied() {
                    if pi != tile.idx {
                        anim::snap(d.ctx, ("tile-ox", key, &k), ppos.x - slot.left());
                        anim::snap(d.ctx, ("tile-oy", key, &k), ppos.y - slot.top());
                    }
                }
                prev.insert(k, (tile.idx, slot.min));
                let ox = anim::follow(d.ctx, ("tile-ox", key, &tile.spec.key), 0.0, 0.09);
                let oy = anim::follow(d.ctx, ("tile-oy", key, &tile.spec.key), 0.0, 0.09);
                // `follow` 不会自己排下一帧：还在滑动时必须主动要求重绘，
                // 否则指针不动时动画会停在半路。
                if ox.abs() > 0.3 || oy.abs() > 0.3 { d.ctx.request_repaint(); }
                off = (ox, oy);
            }
            // 实时挤位：目标位置让开的那一格用 `follow` 平滑滑过去。
            let sh = match &mode {
                TileMode::Edit(e) => e.shifts.get(&tile.idx).copied(),
                _ => None,
            }.unwrap_or(egui::Vec2::ZERO);
            let sx = anim::follow(d.ctx, ("tile-sx", key, &tile.spec.key), sh.x, 0.06);
            let sy = anim::follow(d.ctx, ("tile-sy", key, &tile.spec.key), sh.y, 0.06);
            if sx.abs() > 0.3 || sy.abs() > 0.3 { d.ctx.request_repaint(); }
            let mut r = slot.translate(egui::vec2(off.0 + sx, off.1 + sy));

            let sense = if draggable { Sense::click_and_drag() } else { Sense::click() };
            let resp = ui.interact(slot, ui.id().with(("new-tile", key, ri, ci)), sense);
            let (dragging, grab) = match &mode {
                TileMode::Edit(e) => (*e.drag == Some(tile.idx), *e.grab),
                _ => (false, egui::Vec2::ZERO),
            };
            // 0.05s 而不是 0.12s：快速一甩往往只有一两帧，上浮必须在第一帧
            // 就基本成形，否则用户眼里就是「按住拖了，什么都没发生」。
            let lift = anim::fade(d.ctx, ("tile-lift", key, &tile.spec.key), dragging, 0.05);
            let tgt = match &mode {
                TileMode::Edit(e) => e.target,
                _ => None,
            };
            if dragging {
                if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                    r = Rect::from_min_size(q - grab, slot.size());
                }
                // 有落点时不在原位留空槽：空位已经由「挤位」在目标处让出来了，
                // 这里再画一个框会同时出现两个空位。
                if tgt.is_none() {
                    p.rect_filled(slot, CornerRadius::same(6), anim::dim(t.accent, 0.10 * a));
                    p.rect_stroke(slot, CornerRadius::same(6),
                                  Stroke::new(1.2_f32, anim::dim(t.accent, 0.55 * a)),
                                  egui::StrokeKind::Inside);
                }
            }
            let hv = if d.ghost { 0.0 } else {
                anim::fade(d.ctx, ("nt-hover", key, ri, ci),
                           resp.hovered() || dragging, anim::HOVER)
            };
            // 落点框：拖动过程中网格本身不动，这一格就是「松手会落到哪」。
            // 挤位已经把这一格的邻居滑开了，所以框画在**静态槽位**上正好是
            // 那个让出来的空位。
            if !dragging && tgt == Some(tile.idx) {
                p.rect_filled(slot, CornerRadius::same(6), anim::dim(t.accent, 0.14 * a));
                p.rect_stroke(slot, CornerRadius::same(6),
                              Stroke::new(2.0_f32, anim::dim(t.accent, 0.95 * a)),
                              egui::StrokeKind::Inside);
            }
            // 从右侧面板被抓起的那一格：原位只留空槽，本体在指针处另画
            // （见 new_menu_picker 的浮动格子），这样「拖起来了」一眼可见。
            let picked_up = match &mode {
                TileMode::Pick { drag_key, .. } =>
                    drag_key.as_ref().map(|k| k.as_str()) == Some(tile.spec.key.as_str()),
                _ => false,
            };
            if picked_up {
                p.rect_filled(slot, CornerRadius::same(6), anim::dim(t.accent, 0.10 * a));
                p.rect_stroke(slot, CornerRadius::same(6),
                              Stroke::new(1.2_f32, anim::dim(t.accent, 0.55 * a)),
                              egui::StrokeKind::Inside);
                continue;
            }
            if hv > 0.001 && lift < 0.9 {
                p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup_hover, hv * a));
            }
            if lift > 0.001 {
                // 拖动中的格子只跟着指针走，不加自己的底色和描边——多出来
                // 的板子看着像另一层悬停，用户明确要求去掉。
                r = anim::scale(r, 1.0 + 0.04 * lift);
            }
            // 图标在上、短名在下：格子宽度放不下「图标+文字」横排，纵向排
            // 读起来更像调色板。整块（图标+间隙+文字）在格子里居中，上下留白
            // 相等；早前是图标贴顶 +9、文字贴底 −13，中间空出一道 9pt 的缝。
            let block_top = r.top() + ((r.height() - NEW_TILE_BLOCK_H) * 0.5).max(0.0);
            paint_tile_icon(d, p, &tile.spec,
                            Rect::from_min_size(egui::pos2(r.center().x - NEW_ICON * 0.5, block_top),
                                                egui::vec2(NEW_ICON, NEW_ICON)));
            text(p, egui::pos2(r.center().x, block_top + NEW_ICON + NEW_ICON_GAP + NEW_LABEL_H * 0.5),
                 Align2::CENTER_CENTER,
                 &fit(p, &tile.label, label_fs, r.width() - 6.0), label_fs,
                 anim::dim(t.text_sub, a));

            // 默认新建标记：右上角一颗小星，外加一圈 accent 描边。刚被设成
            // 默认时描边做一次 0.18s 的脉冲，让「设上了」看得见。
            if !editing && matches!(mode, TileMode::Browse { .. }) {
                let is_default = d.default_new.as_deref() == Some(tile.spec.key.as_str());
                let da = anim::fade(d.ctx, ("nt-default", key, &tile.spec.key), is_default, anim::NORMAL);
                if da > 0.001 {
                    p.rect_stroke(slot.shrink(1.0), CornerRadius::same(6),
                                  Stroke::new(1.2_f32, anim::dim(t.accent, 0.55 * a * da)),
                                  egui::StrokeKind::Inside);
                    let star = Rect::from_min_size(
                        egui::pos2(slot.right() - 15.0, slot.top() + 3.0),
                        egui::vec2(11.0, 11.0));
                    mono_icon(d, p, MonoIcon::StarFill, star, anim::dim(t.accent, a * da));
                }
                // 刚设成默认：一次性脉冲。token 用当前默认 key，换默认会重播。
                if is_default && !d.ghost {
                    let pulse = anim::pulse(d.ctx, "zf-default-pulse", tile.spec.key.as_str(), anim::NORMAL);
                    if pulse < 1.0 {
                        p.rect_stroke(slot.shrink(1.0), CornerRadius::same(6),
                                      Stroke::new(2.0_f32,
                                          anim::dim(t.accent, a * (1.0 - pulse) * 0.9)),
                                      egui::StrokeKind::Inside);
                    }
                }
            }

            // 编辑态：右上角 × 只在悬停时出现（仍在「点一下就能删」的直觉里，
            // 但不会一直挡着图标）。
            //
            // 底框**只在指针真的压在 × 上**才画：以前是「悬停格子就整块亮」，
            // 结果一颗格子上同时出现格子底色 + ×底框两层高亮，看着像两个悬停。
            let del_r = Rect::from_min_size(egui::pos2(slot.right() - 16.0, slot.top() + 1.0),
                                            egui::vec2(14.0, 14.0));
            let on_x = d.ctx.input(|i| i.pointer.latest_pos())
                .is_some_and(|q| del_r.contains(q));
            let dx = if editing && !dragging && !d.ghost {
                anim::fade(d.ctx, ("nme-del-h", &tile.label), resp.hovered(), anim::HOVER)
            } else { 0.0 };
            let dplate = if editing && !dragging && !d.ghost {
                anim::fade(d.ctx, ("nme-del-plate", &tile.label), on_x, anim::HOVER)
            } else { 0.0 };
            if dx > 0.001 {
                if dplate > 0.001 {
                    p.rect_filled(del_r, CornerRadius::same(7),
                                  anim::dim(t.popup_hover, a * dplate));
                }
                text(p, del_r.center(), Align2::CENTER_CENTER, "×", 10.5,
                     anim::dim(t.text_sub, a * dx));
            }
            if d.ghost { continue; }

            match &mut mode {
                TileMode::Browse { leaf } => {
                    // 浏览态不允许拖动：按住拖开再拖回来松手，不该被当成单击
                    // 去新建一个文件，所以再看一眼按下点到松手点的位移。
                    let moved = d.ctx.input(|i| match (i.pointer.press_origin(), i.pointer.latest_pos()) {
                        (Some(a), Some(b)) => (b - a).length(),
                        _ => 0.0,
                    });
                    let clicked = moved < 6.0 && layer_topmost(ui, slot) && released_r(d, &resp);
                    // 右键：把这一格设成「新建」按钮主区的默认类型（再点一次取消）。
                    // 放在 hover 提示之前：`on_hover_text` 会消费掉 resp。
                    // 命中判定走原始输入 + 槽位矩形（与单击同源），不用
                    // `layer_topmost`：菜单层自身就是最上层，多一道遮挡判定
                    // 反而在指针略偏时把它判丢。
                    if d.menu_layer && secondary_released(d, slot) {
                        let is_default = d.default_new.as_deref() == Some(tile.spec.key.as_str());
                        emit(d, Action::SetDefaultNew {
                            key: if is_default { None } else { Some(tile.spec.key.clone()) },
                        });
                    }
                    let tip = if tile.spec.hint.is_empty() {
                        tile.spec.label.clone()
                    } else {
                        format!("{} · {}", tile.spec.label, tile.spec.hint)
                    };
                    let _ = resp.on_hover_text(tip);
                    if clicked {
                        emit(d, Action::NewItem { leaf: *leaf, key: tile.spec.key.clone() });
                    }
                }
                TileMode::Pick { picked, drag_key, grab } => {
                    if resp.drag_started() {
                        **drag_key = Some(tile.spec.key.clone());
                        **grab = d.ctx.input(|i| i.pointer.latest_pos())
                            .map(|q| q - slot.min).unwrap_or(egui::Vec2::ZERO);
                    }
                    // egui 的 clicked() 在发生过拖动时为 false，所以拖动不会被
                    // 误判成「单击加到末尾」。
                    if resp.clicked() && layer_topmost(ui, slot) {
                        **picked = Some(tile.idx);
                    }
                }
                TileMode::Edit(e) => {
                    e.rects.push((tile.idx, slot));
                    if resp.drag_started() {
                        *e.drag = Some(tile.idx);
                        // 记下抓取偏移，格子才会跟手而不是跳到指针中心。
                        *e.grab = d.ctx.input(|i| i.pointer.latest_pos())
                            .map(|q| q - slot.min).unwrap_or(egui::Vec2::ZERO);
                    }
                    if resp.clicked() && layer_topmost(ui, slot) {
                        // × 在格子右上角：同一次按下先落到格子上，这里按坐标
                        // 分流，避免两个控件抢同一事件。
                        let on_del = d.ctx.input(|i| i.pointer.latest_pos())
                            .is_some_and(|q| del_r.contains(q));
                        if on_del { e.hit.del = Some(tile.idx); }
                        else { e.hit.rename = Some(tile.idx); }
                    }
                }
            }
        }
    }
}

/// 分组标题：一行小字，比菜单行矮一半，只做视觉分隔。
fn new_caption(d: &Draw, ui: &mut Ui, label: &str) {
    let (r, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), NEW_CAPTION_H), Sense::hover());
    text(ui.painter(), egui::pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER,
         label, 10.0, anim::dim(d.theme.text_faint, d.menu_alpha));
}

/// 编辑态底部三栏，横排成一行：等宽三格（取消 / 添加 / 删除），图标 + 文字
/// 水平居中。返回被点的那一格，以及「删除」格的矩形（拖动落位要用）。
fn nme_tri_row(d: &mut Draw, ui: &mut Ui, items: &[(&str, MonoIcon)],
               active: Option<usize>) -> Option<usize> {
    let (band, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), POPUP_ITEM_H), Sense::hover());
    let cell = band.width() / items.len() as f32;
    let t = d.theme;
    let a = d.menu_alpha;
    let p_owned = ui.painter().clone();
    let p = &p_owned;
    let mut hit: Option<usize> = None;

    for (i, (label, icon)) in items.iter().enumerate() {
        let r = Rect::from_min_size(
            egui::pos2(band.left() + i as f32 * cell + 1.0, band.top() + 1.0),
            egui::vec2(cell - 2.0, band.height() - 2.0));
        let resp = ui.interact(r, ui.id().with(("nme-tri", label)), Sense::click());
        let on = active == Some(i);
        let hv = if d.ghost { 0.0 } else {
            anim::fade(d.ctx, ("nme-tri-h", label), resp.hovered() || on, anim::HOVER)
        };
        if hv > 0.001 {
            p.rect_filled(r, CornerRadius::same(6), anim::dim(t.popup_hover, hv * a));
        }
        if on {
            p.rect_stroke(r, CornerRadius::same(6),
                          Stroke::new(1.0_f32, anim::dim(t.accent, a)),
                          egui::StrokeKind::Inside);
        }
        // 三格都是普通动作（取消 / 添加 / 重置），不再有需要警示色的删除格。
        let fg = if on { t.accent } else { t.text };
        let tw = p.layout_no_wrap(label.to_string(), body_font(12.0),
                                  Color32::PLACEHOLDER).size().x;
        let total = 16.0 + 6.0 + tw;
        let x0 = r.center().x - total * 0.5;
        mono_icon(d, p, *icon,
                  Rect::from_min_size(egui::pos2(x0, r.center().y - 8.0),
                                      egui::vec2(16.0, 16.0)),
                  anim::dim(fg, a));
        text(p, egui::pos2(x0 + 22.0, r.center().y), Align2::LEFT_CENTER,
             label, 12.0, anim::dim(fg, a));
        if !d.ghost && layer_topmost(ui, r) && released_r(d, &resp) { hit = Some(i); }
    }
    hit
}

/// 弹层 / 面板里的紧凑滚动条：悬浮细条、不占布局宽度、贴着右缘 2pt。
/// 全局样式是 solid + 9pt 外距（要避开窗口缩放带），弹层照搬会画出一条
/// 又宽又靠里的轨道。
fn compact_scroll(ui: &mut Ui) {
    let s = &mut ui.style_mut().spacing.scroll;
    s.floating = true;
    s.bar_width = 8.0;
    s.floating_width = 4.0;
    s.floating_allocated_width = 0.0;
    s.foreground_color = true;
    s.bar_outer_margin = 2.0;
    s.dormant_background_opacity = 0.0;
    s.active_background_opacity = 0.10;
    s.interact_background_opacity = 0.20;
    s.dormant_handle_opacity = 0.55;
    s.active_handle_opacity = 0.85;
    s.interact_handle_opacity = 1.0;
    s.handle_min_length = 28.0;
}

/// 右侧「添加类型」面板：列出菜单里还没有的类型。可以直接拖进左侧网格
/// （按落点实时插入），也可以单击加到末尾。
///
/// 尺寸直接取左侧菜单卡片的矩形——两块并排的浮层宽度/高度不一致会显得
/// 一边重一边轻。`mr` 由调用方给：编辑态可能在右键子菜单里，那时「左边那张
/// 卡片」是子菜单，不是 `d.menu_rect`（那是上一级的根菜单）。
fn new_menu_picker(d: &mut Draw, ed: &mut crate::app::NewMenuEditor, mr: Rect) {
    let t = d.theme;
    let bt = d.base_theme;
    let bd = d.backdrop;
    let mut picked: Option<usize> = None;

    // 候选按**固定组序**切段，而不是「相邻同组」：这一层是系统给的清单，
    // 没有用户自定义顺序，按相邻判定会把同一组拆成好几截标题。
    let missing = crate::newitem::missing_specs(&ed.items);
    let mut runs: Vec<(crate::newitem::Group, Vec<Tile>)> = Vec::new();
    for g in crate::newitem::Group::ALL {
        let mut v: Vec<Tile> = Vec::new();
        for (i, sp) in missing.iter().enumerate() {
            if crate::newitem::group_of(sp) != g { continue; }
            let label = crate::newitem::tile_label(sp);
            v.push(Tile { spec: sp.clone(), label, idx: i });
        }
        if !v.is_empty() { runs.push((g, v)); }
    }

    // 每次点「添加」都重播一次入场：从右侧滑进来，不硬切。
    let open = anim::since_change(d.ctx, "zf-picker-open", ed.pick_epoch, anim::NORMAL);
    let pos = egui::pos2(mr.right() + 7.0, mr.top() + (1.0 - open) * 10.0);
    let inner_w = (mr.width() - POPUP_MARGIN * 2.0).max(120.0);
    // 标题行之外的可视高度，两头都锁死 → 与左侧菜单同高。
    let list_h = (mr.height() - NEW_CAPTION_H - POPUP_MARGIN * 2.0 - 2.0).max(60.0);
    // 左侧菜单已经按上限裁过，这里再取一次上限防止菜单被屏幕余量压矮后
    // 右侧反而更高。
    let list_h = list_h.min(new_panel_max_h(d));

    let dctx = d.ctx;
    let area = egui::Area::new(Id::new("zf-new-picker"))
        .fixed_pos(pos)
        .order(egui::Order::Tooltip)
        .constrain(true)
        .show(dctx, |ui| {
            menu_frame(dctx, bd, d.backdrop_conf.clone(), ui, t, bt, open, false, false, false, false, None, None, |ui| {
                ui.set_width(inner_w);
                let (hr, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), NEW_CAPTION_H), Sense::hover());
                text(ui.painter(), egui::pos2(hr.left() + 8.0, hr.center().y),
                     Align2::LEFT_CENTER, "拖到左侧添加", 9.5,
                     anim::dim(t.text_faint, open));
                compact_scroll(ui);
                egui::ScrollArea::vertical()
                    .id_salt("zf-picker-list")
                    .max_height(list_h)
                    .min_scrolled_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = NEW_ROW_GAP;
                        if runs.is_empty() {
                            let (r, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), NEW_TILE_H), Sense::hover());
                            text(ui.painter(), r.center(), Align2::CENTER_CENTER,
                                 "全部类型都已在菜单里", 10.0,
                                 anim::dim(t.text_faint, open));
                            return;
                        }
                        for (gi, (g, items)) in runs.iter().enumerate() {
                            new_caption(d, ui, g.caption());
                            // run 序号进 key：同名分组可能出现多段（编程 / 编程），
                            // 只按标题命名会让两段格子共用 id。
                            new_tile_grid(d, ui, items, &format!("pick-{gi}-{}", g.caption()),
                                          TileMode::Pick {
                                              picked: &mut picked,
                                              drag_key: &mut ed.pick_drag,
                                              grab: &mut ed.pick_grab,
                                          });
                        }
                    });
                // 拖出来的格子跟着指针走：右侧面板自己的裁剪区装不下它，
                // 这里换成整屏裁剪，才能一路飘到左侧网格上。
                // 一旦它已经插进左侧网格（pick_at 有值），网格里那一格就是
                // 落点预览，此时不再画浮动格子，免得同一件事出现两份。
                if let Some(key) = ed.pick_drag.clone().filter(|_| ed.pick_target.is_none()) {
                    if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                        let label = runs.iter()
                            .flat_map(|(_, v)| v.iter())
                            .find(|x| x.spec.key == key)
                            .map(|x| x.label.clone());
                        if let Some(label) = label {
                            let spec = runs.iter()
                                .flat_map(|(_, v)| v.iter())
                                .find(|x| x.spec.key == key)
                                .map(|x| x.spec.clone());
                            if let Some(spec) = spec {
                                let gp = ui.painter().with_clip_rect(d.ctx.screen_rect());
                                let size = egui::vec2(NEW_TILE_W - 2.0, NEW_TILE_H - 2.0);
                                let fr = Rect::from_min_size(q - ed.pick_grab, size);
                                // 只画图标和名字，不铺底色、不加描边。
                                paint_icon(d, &gp, crate::newitem::color_icon(&spec),
                                           Rect::from_min_size(
                                               egui::pos2(fr.center().x - NEW_ICON * 0.5,
                                                          fr.top() + 8.0),
                                               egui::vec2(NEW_ICON, NEW_ICON)));
                                text(&gp, egui::pos2(fr.center().x, fr.bottom() - 12.0),
                                     Align2::CENTER_CENTER, &label, 11.0, t.text);
                            }
                        }
                    }
                }
            });
        });
    d.picker_rect = Some(area.response.rect);

    if let Some(i) = picked {
        if let Some(sp) = missing.get(i) {
            let key = sp.key.clone();
            crate::newitem::push_entry(&mut ed.items, &key);
        }
    }
}

/// 「新建」菜单的编辑态：**还是同一张格子面板**，只是每个格子能拖动排序、
/// 单击改名、右上角 × 移除，底部多出「取消 / 添加 / 删除」三栏。
///
/// 刻意不换成列表、也不另开窗口：布局一变就认不出来了。
fn new_menu_edit_body(d: &mut Draw, ui: &mut Ui, mode_a: f32) {
    let Some(ed) = d.new_menu_editor.take() else { return; };
    let t = d.theme;
    let a = d.menu_alpha;
    // 只淡内容，不改布局：编辑态仍是同一张菜单。
    ui.multiply_opacity(new_menu_mode_alpha(mode_a, true));
    // 先记住上一帧右侧面板的位置，再清空——本帧要在画面板之前用它判定
    // 「左栏格子被拖到右栏 = 删除」。
    let picker_rect = d.picker_rect;
    d.picker_rect = None;
    // 本帧开始前是否正在改名：Esc 用来「取消改名」，此时不能再顺手退出编辑态。
    let was_editing_row = ed.editing.is_some();
    let mut hit = TileHit::default();
    let mut rects: Vec<(usize, Rect)> = Vec::new();
    // 这一帧承载编辑面板的卡片矩形。不能用 `d.menu_rect`：编辑态可能开在
    // 右键「新建」子菜单里，那时 `d.menu_rect` 是上一级的根菜单，右侧添加
    // 面板会按错的卡片取尺寸、位置。
    let card = ui.max_rect();

    // 面板高度和浏览态完全一样：进编辑不该让菜单变高变矮。
    let max_h = new_panel_max_h(d);

    // 实时挤位：按上一帧的槽位算出「谁该滑开一格」。必须在绘制前算好，
    // 因为本帧的槽位是边画边收集的。
    let shifts = drag_make_room(ed.drag, ed.drag_target, &ed.drag_slots);

    compact_scroll(ui);
    egui::ScrollArea::vertical()
        .id_salt("zf-new-edit-groups")
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = NEW_ROW_GAP;
            let runs = tile_runs(&ed.items);
            if runs.is_empty() {
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), NEW_TILE_H), Sense::hover());
                text(ui.painter(), r.center(), Align2::CENTER_CENTER,
                     "菜单是空的，点下面「添加」", 10.5, anim::dim(t.text_faint, a));
                return;
            }
            for (gi, (g, items)) in runs.iter().enumerate() {
                new_caption(d, ui, g.caption());
                let target = if ed.drag.is_some() { ed.drag_target } else { ed.pick_target };
                let edit = TileEdit {
                    hit: &mut hit,
                    editing: &mut ed.editing,
                    drag: &mut ed.drag,
                    grab: &mut ed.grab,
                    rects: &mut rects,
                    prev: &mut ed.prev,
                    target,
                    shifts: &shifts,
                };
                // key 必须带上 run 序号：同一张菜单里「编程」「批处理」这类
                // 标题会出现多段，只按标题命名会让两段格子共用 egui id，
                // 悬停一格把另一段同位置的格子也点亮。
                new_tile_grid(d, ui, items, &format!("edit-{gi}-{}", g.caption()),
                              TileMode::Edit(edit));
            }
        });

    // 记下本帧槽位，下一帧的挤位按它算距离；拖动结束后清掉，避免残留偏移。
    if ed.drag.is_some() {
        ed.drag_slots = rects.clone();
    } else if !ed.drag_slots.is_empty() {
        ed.drag_slots.clear();
    }

    // ---- 底部四栏：取消 / 保存 / 添加 / 重置 ----
    menu_sep(d, ui, t);
    let tri = nme_tri_row(d, ui, &[
        ("取消", MonoIcon::ArrowLeft),
        ("保存", MonoIcon::Pin),
        ("添加", MonoIcon::Add),
        ("重置", MonoIcon::Refresh),
    ], if ed.adding { Some(2) } else { None });
    let c_cancel = tri == Some(0);
    let c_save = tri == Some(1);
    let c_add = tri == Some(2);
    let c_reset = tri == Some(3);

    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let released = d.ctx.input(|i| i.pointer.primary_released());
    // 右侧「添加」面板的位置：左栏的格子拖进去就算删除（该面板只在
    // 打开时存在，所以这条删除路径也只在打开「添加」时可用）。
    let over_picker = ed.drag.is_some()
        && picker_rect.zip(pointer).is_some_and(|(pr, q)| pr.contains(q));

    // ---- 拖动落位：**拖动过程中网格不动**，只画落点框；松手才换位 ----
    // 早前是一边拖一边换位，格子会在指针下反复重排，落点跟着自己跑，用户
    // 根本没法把东西放到想放的位置。现在指针压住哪一格，就在哪一格画强调
    // 框，松手才提交一次。
    if let Some(from) = ed.drag {
        if let Some(q) = pointer {
            if let Some((to, _)) = rects.iter().find(|(_, r)| r.contains(q)).copied() {
                ed.drag_target = Some(to);
            }
        }
        if released {
            if over_picker {
                // 拖到右侧「添加」面板上 = 删除这一项。
                crate::newitem::remove_entry(&mut ed.items, from);
            } else if let Some(to) = ed.drag_target.filter(|t| *t != from) {
                // 落点那一格属于哪个分组，就把这一条**归到那个分组**：
                // 这样 js 拖进「网页」就真的进网页组，而不是被扩展名强行
                // 拉回编程组——分组不再是扩展名的附属品。
                let want = ed.items.get(to)
                    .and_then(crate::newitem::resolved_group)
                    .map(|g| g.caption().to_string());
                if crate::newitem::move_entry_to(&mut ed.items, from, to) {
                    if let (Some(w), Some(e)) = (want, ed.items.get_mut(to)) {
                        e.group = Some(w);
                    }
                }
            }
            ed.drag = None;
            ed.drag_target = None;
        }
    } else if ed.drag_target.is_some() {
        ed.drag_target = None;
    }

    // ---- 从右侧面板拖进来：同样只在松手时插入 ----
    if let Some(key) = ed.pick_drag.clone() {
        if let Some(q) = pointer {
            let to = rects.iter().find(|(_, r)| r.contains(q)).map(|(i, _)| *i);
            ed.pick_target = to;
            if to.is_some() { ed.pick_at = to; }
        }
        // 松手（或指针已经抬起）就收尾：`released` 是单帧的，万一某帧漏掉，
        // 用 primary_down 兜底，否则浮动格子会一直粘在指针上。
        let still_down = d.ctx.input(|i| i.pointer.primary_down());
        if released || !still_down {
            // 拖动指定：按落点原样插入，不再夹到「自己所属分组」的边界——
            // 那样把一个编程类型拖到网页组里会被弹回编程组尾部，看着就跟
            // 默认追加一样。松手压在标题/缝隙上用最后一次有效落点。
            let at = ed.pick_target.or(ed.pick_at);
            if let Some(to) = at {
                // 落在哪一组，加入后就归到哪一组（和左栏内拖动同一规则）。
                let want = ed.items.get(to)
                    .and_then(crate::newitem::resolved_group)
                    .map(|g| g.caption().to_string());
                if crate::newitem::push_entry(&mut ed.items, &key) {
                    let last = ed.items.len() - 1;
                    if crate::newitem::move_entry_to(&mut ed.items, last, to) {
                        if let (Some(w), Some(e)) = (want, ed.items.get_mut(to)) {
                            e.group = Some(w);
                        }
                    }
                }
            }
            ed.pick_at = None;
            ed.pick_target = None;
            ed.pick_drag = None;
        }
    }

    // ---- 本帧的点击 / 改名结果 ----
    if let Some((i, name)) = hit.commit.take() {
        if i < ed.items.len() { ed.items[i].label = name; }
    }
    if let Some(i) = hit.del {
        crate::newitem::remove_entry(&mut ed.items, i);
        match &ed.editing {
            Some((ei, _)) if *ei == i => ed.editing = None,
            Some((ei, _)) if *ei > i => {
                let buf = ed.editing.as_ref().map(|(_, b)| b.clone()).unwrap_or_default();
                ed.editing = Some((ei - 1, buf));
            }
            _ => {}
        }
        ed.drag = None;
    }
    if let Some(i) = hit.rename {
        if i < ed.items.len() {
            let cur = {
                let e = &ed.items[i];
                crate::newitem::entry_spec(e).map(|sp| sp.label).unwrap_or_default()
            };
            ed.editing = Some((i, cur));
        }
    }
    if c_cancel {
        // 「取消」整份还原到进编辑之前。
        ed.items = ed.backup.clone();
        ed.editing = None;
        ed.drag = None;
        ed.pick_drag = None;
        ed.pick_at = None;
    }
    if c_reset {
        // 「重置」= 菜单回到出厂默认那套类型与顺序（仍然可以先「取消」反悔）。
        ed.items = crate::newitem::default_menu();
        ed.editing = None;
        ed.drag = None;
        ed.pick_drag = None;
        ed.pick_at = None;
    }
    if c_add {
        ed.adding = !ed.adding;
        ed.pick_epoch = ed.pick_epoch.wrapping_add(1);
    }
    // 右侧「添加类型」面板
    if ed.adding {
        new_menu_picker(d, ed, card);
    }

    if c_cancel {
        // 「取消」= 丢掉这次编辑（items 已还原成进编辑前的快照），回到类型
        // 面板。菜单本身不关——真正提交发生在菜单关闭时。
        d.new_menu_editor = Some(ed);
        emit(d, Action::CloseNewMenuEditor);
        return;
    }
    if c_save {
        // 「保存」= 收下这次编辑并回到类型面板，菜单留着。以前只有「取消」，
        // 用户改完找不到确认的入口，只能靠关菜单隐式提交。
        ed.adding = false;
        d.new_menu_editor = Some(ed);
        emit(d, Action::CloseNewMenuEditor);
        return;
    }
    d.new_menu_editor = Some(ed);
    if !was_editing_row && d.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        // 没有在改名的 Esc：先收右侧面板，再退出编辑态；菜单留着。
        if let Some(ed) = d.new_menu_editor.as_mut() {
            if ed.adding {
                ed.adding = false;
                return;
            }
        }
        emit(d, Action::CloseNewMenuEditor);
    }
}

/// 浏览态与编辑态共用一条过渡值：进编辑时编辑内容从 0 淡入，退出时浏览
/// 内容从 0 淡入。只影响绘制透明度，布局与命中区始终不变。
fn new_menu_mode_alpha(edit_a: f32, editing: bool) -> f32 {
    if editing { edit_a } else { 1.0 - edit_a }
}

#[cfg(test)]
mod click_timing_tests {
    use super::*;

    #[test]
    fn rename_click_threshold_uses_configured_boundary() {
        assert!(double_click_within_interval(0.499, 500));
        assert!(!double_click_within_interval(0.500, 500));
        assert!(double_click_within_interval(0.359, 360));
        assert!(!double_click_within_interval(0.360, 360));
    }

    #[test]
    fn click_chain_absorbs_the_whole_burst() {
        let mut p = PressState::default();
        let at = Pos2::new(100.0, 40.0);
        p.spend_click_chain(at, 10.0, 0.36);
        // 三击的后两下：同一点、都在窗口内，全部归入同一次手势。
        assert!(p.note_chain_release(Some(at), 10.2));
        assert!(p.note_chain_release(Some(at), 10.4));
        // 停手超过窗口之后恢复正常双击判定。
        assert!(!p.note_chain_release(Some(at), 11.0));
        assert!(!p.note_chain_release(Some(at), 11.1));
    }

    #[test]
    fn click_chain_breaks_on_movement() {
        let mut p = PressState::default();
        let at = Pos2::new(100.0, 40.0);
        p.spend_click_chain(at, 10.0, 0.36);
        // 换了位置就不再是「同一次连点」，守卫立刻作废。
        assert!(!p.note_chain_release(Some(Pos2::new(140.0, 40.0)), 10.1));
        assert!(p.chain_guard.is_none());
        assert!(!p.note_chain_release(Some(at), 10.2));
    }

    #[test]
    fn click_chain_expires_without_any_release() {
        let mut p = PressState::default();
        let at = Pos2::new(100.0, 40.0);
        p.spend_click_chain(at, 10.0, 0.36);
        p.drop_expired_chain(10.3);
        assert!(p.chain_guard.is_some());
        p.drop_expired_chain(10.4);
        assert!(p.chain_guard.is_none());
    }
}

#[cfg(test)]
mod nav_order_tests {
    use super::*;

    #[test]
    fn cloud_stays_after_videos_and_before_this_pc() {
        let cloud = cloud_root();
        assert!(!nav_is_drive_child(&cloud));
        assert!(!nav_pc_node_before(&cloud, false));

        let drive = PathBuf::from("C:\\");
        assert!(nav_is_drive_child(&drive));
        assert!(nav_pc_node_before(&drive, false));
        assert!(!nav_pc_node_before(&drive, true));
    }
}

#[cfg(test)]
mod menu_anim_tests {
    use super::*;

    fn frame(ctx: &Context, t: f64, f: impl FnOnce(&Context) -> f32) -> f32 {
        let mut out = 0.0;
        let mut f = Some(f);
        let input = egui::RawInput { time: Some(t), ..Default::default() };
        let _ = ctx.run(input, |c| {
            if let Some(g) = f.take() { out = g(c); }
        });
        out
    }

    /// 入场必须是「0 → 1 的连续变化」：预热延迟期间是 0，之后逐帧爬升，
    /// 到点收敛到 1。停在 0 就再也不动的写法会让卡片（跟着透明度淡）消失。
    #[test]
    fn reveal_ramps_from_zero_and_settles_at_one() {
        let ctx = Context::default();
        let secs = 0.2_f32;
        let first = frame(&ctx, 0.0, |c| anim::enter(c, "k", 0.0, secs));
        assert!(first < 0.02, "第一帧必须还没开始: {first}");
        let mid = frame(&ctx, secs as f64 * 0.5,
                        |c| anim::enter(c, "k", 0.0, secs));
        assert!(mid > 0.4 && mid < 0.98, "半程必须还在淡入: {mid}");
        let end = frame(&ctx, secs as f64 + 0.05,
                        |c| anim::enter(c, "k", 0.0, secs));
        assert!((end - 1.0).abs() < 0.001, "到时必须全亮: {end}");
    }

    /// 冷启动时窗口要隐藏预热两帧：这两帧绝不能把动画时钟跑掉。
    #[test]
    fn reveal_waits_for_the_visible_frame() {
        let ctx = Context::default();
        let key = "cold-start-menu";
        assert_eq!(frame(&ctx, 10.0, |c| menu_reveal(c, key, None)), 0.0);
        let first = frame(&ctx, 10.0, |c| menu_reveal(c, key, Some(Instant::now())));
        assert!(first < 0.02, "窗口亮出来的第一帧才从 0 开始: {first}");
        let mid = frame(&ctx, 10.1, |c| menu_reveal(c, key, Some(Instant::now())));
        assert!(mid > 0.4 && mid < 0.98, "第二帧必须已经进入动画: {mid}");
    }

    /// 新建菜单上限按屏幕比例算，旧配置传 0 时也落在合法下限。
    #[test]
    fn new_menu_cap_follows_screen_percentage() {
        let row = NEW_CAPTION_H + NEW_ROW_GAP + NEW_TILE_H + NEW_ROW_GAP;
        let cap = new_menu_cap_h_in(1000.0, 55);
        assert!(cap <= 550.0 && cap > 500.0, "55% 应约 518: {cap}");
        assert_eq!(cap % row, 0.0, "裁切边要对齐整行");
        assert_eq!(new_menu_cap_h_in(1000.0, 0),
                   new_menu_cap_h_in(1000.0, MENU_HEIGHT_PCT_MIN));
    }

    /// 卡片底色自己也要淡：只淡文字时，卡片本体在入场第一帧就是不透明色块。
    #[test]
    fn card_fill_fades_with_the_animation() {
        for t in [Theme::dark(), Theme::light()] {
            assert_eq!(menu_card_fill(t, 1.0).a(), 255, "终态必须不透明");
            assert_eq!(menu_card_fill(t, 0.0).a(), 0, "起点必须全透明");
            let mid = menu_card_fill(t, 0.5).a();
            assert!(mid > 60 && mid < 200, "半程应介于两者之间: {mid}");
        }
    }
}

#[cfg(test)]
mod raw_modal_gate_tests {
    use super::modal_blocks_raw_input;

    #[test]
    fn modal_gate_blocks_bottom_releases_but_not_modal_layer() {
        assert!(modal_blocks_raw_input(true, false));
        assert!(!modal_blocks_raw_input(true, true));
        assert!(!modal_blocks_raw_input(false, false));
    }
}

#[cfg(test)]
mod column_layout_tests {
    use super::*;

    fn cfg() -> ColumnConfig {
        ColumnConfig::default().clamped()
    }

    #[test]
    fn name_column_absorbs_the_rest() {
        let r = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 30.0));
        let cells = column_layout(r, 1.0, cfg(), false);
        let name = cells.iter().find(|c| c.id == ColumnId::Name).expect("名称列");
        let others: f32 = cells.iter().filter(|c| c.id != ColumnId::Name).map(|c| c.w).sum();
        assert!((name.w + others - 894.0).abs() < 2.0, "名称列要吃掉剩余宽度");
        // 列从左往右排，不能重叠
        for w in cells.windows(2) {
            assert!((w[0].x + w[0].w - w[1].x).abs() < 0.01);
        }
    }

    #[test]
    fn recycle_page_drops_the_location_column() {
        let r = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 30.0));
        let mut c = cfg();
        c.visible[ColumnId::Location.index()] = true;
        assert!(column_layout(r, 1.0, c, false).iter().any(|x| x.id == ColumnId::Location));
        assert!(!column_layout(r, 1.0, c, true).iter().any(|x| x.id == ColumnId::Location));
    }

    #[test]
    fn drag_preview_moves_the_column_into_the_slot() {
        let c = cfg();
        let order = c.order;
        let (new_order, to) = column_drag_preview(c, order[0], 2);
        assert_eq!(to, 2);
        assert_eq!(new_order[2], order[0], "被拖的列应落到目标槽位");
        assert_eq!(new_order[0], order[1], "其余列依次前移");
    }
}

#[cfg(test)]
mod split_title_tests {
    use super::split_tab_title;

    #[test]
    fn single_pane_keeps_its_own_name() {
        assert_eq!(split_tab_title("D:/Game", None, 1), "D:/Game");
        // 分屏了但拿不到另一半（过渡帧）：仍然是自己的名字，不显示半个分隔符
        assert_eq!(split_tab_title("D:/Game", None, 2), "D:/Game");
    }

    #[test]
    fn split_joins_main_and_other() {
        assert_eq!(split_tab_title("D:/Game", Some("D:/Tools"), 2), "D:/Game丨D:/Tools");
        // 切换主栏：参数顺序反过来就是新组合
        assert_eq!(split_tab_title("D:/Tools", Some("D:/Game"), 2), "D:/Tools丨D:/Game");
    }
}

#[cfg(test)]
mod listing_tests {
    use super::grid_from_parts;

    #[test]
    fn grid_puts_dirs_first_and_respects_capacity() {
        let mut dirs = vec!["项目".to_string(), "图片".to_string()];
        let mut files = vec!["readme.txt".to_string(), "b.png".to_string()];
        let g = grid_from_parts(&mut dirs, &mut files, 4, 3);
        assert_eq!(g.total, 4);
        assert_eq!(g.items.len(), 3, "容量上限要生效");
        assert!(g.items[0].1 && g.items[1].1, "先文件夹");
        assert!(!g.items[2].1, "再文件");
        assert_eq!(g.items[2].0, "b.png", "文件按名字排序");
    }
}

#[cfg(test)]
mod up_restore_visibility_tests {
    use super::*;

    fn folder(index: usize) -> Entry {
        let path = PathBuf::from(format!("C:/d/Folder_{index:02}"));
        Entry {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path,
            is_dir: true,
            size: 0,
            modified: 0,
            kind: FileKind::Other,
            attributes: 0,
        }
    }

    #[test]
    fn selected_source_is_centered_when_no_scroll_snapshot_is_restored() {
        let mut view = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        view.push_batch((0..40).map(folder).collect());
        view.reindex();
        view.selection.insert(PathBuf::from("C:/d/Folder_35"));
        assert_eq!(selected_restore_offset(&view, 10, 20.0, 1), Some(600.0));
        assert_eq!(selected_restore_offset(&view, 10, 20.0, 2), Some(240.0));
        view.selection = HashSet::from([PathBuf::from("C:/d/Folder_00")]);
        assert_eq!(selected_restore_offset(&view, 10, 20.0, 1), Some(0.0));
    }
}

#[cfg(test)]
mod special_file_visual_tests {
    use super::{hidden_icon_alpha, hidden_text_color, ntfs_marker_color, system_marker_color};
    use crate::theme::Theme;
    use zenfile_core::model::NtfsMarker;

    fn luminance(c: egui::Color32) -> f32 {
        let channel = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let la = luminance(a);
        let lb = luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn hidden_style_stays_readable_in_both_themes() {
        for theme in [Theme::dark(), Theme::light()] {
            let normal = hidden_text_color(theme, false);
            let emphasized = hidden_text_color(theme, true);
            assert_ne!(normal, theme.text);
            assert!(contrast(normal, theme.list_bg) >= 3.0, "普通隐藏文字至少 3:1");
            assert!(contrast(emphasized, theme.list_bg) >= 4.5, "选中/悬停文字至少 4.5:1");
            assert!((0.45..=0.65).contains(&hidden_icon_alpha(false)));
            assert!(hidden_icon_alpha(true) >= 0.80);
        }
    }

    #[test]
    fn special_marker_colors_are_distinct_and_visible_in_both_themes() {
        for theme in [Theme::dark(), Theme::light()] {
            let colors = [
                system_marker_color(theme.dark),
                ntfs_marker_color(NtfsMarker::Compressed, theme.dark),
                ntfs_marker_color(NtfsMarker::Encrypted, theme.dark),
                ntfs_marker_color(NtfsMarker::Sparse, theme.dark),
                ntfs_marker_color(NtfsMarker::Reparse, theme.dark),
            ];
            for (i, color) in colors.iter().enumerate() {
                assert!(contrast(*color, theme.list_bg) >= 3.0, "角标 {i} 至少 3:1");
                for other in colors.iter().skip(i + 1) {
                    assert_ne!(color, other, "角标颜色必须可区分");
                }
            }
        }
    }
}

#[cfg(test)]
mod preview_anim_tests {
    use super::{ghost_alpha, preview_alpha, PREVIEW_EXIT_SECS};
    use std::time::{Duration, Instant};

    #[test]
    fn overlay_fades_in_then_out() {
        let born = Instant::now();
        // 刚打开：完全透明，之后单调上升
        assert!(preview_alpha(born, None, born) < 0.01);
        let mid = preview_alpha(born, None, born + Duration::from_millis(60));
        let late = preview_alpha(born, None, born + Duration::from_millis(110));
        assert!(mid > 0.05 && mid < 0.95, "{mid}");
        assert!(late > mid);
        // 入场结束：完全不透明
        assert!((preview_alpha(born, None, born + Duration::from_millis(400)) - 1.0).abs() < 1e-4);
        // 关闭：立刻开始变淡，超时后归零
        let t = born + Duration::from_secs(1);
        assert!(preview_alpha(born, Some(t), t) > 0.99);
        assert!(preview_alpha(born, Some(t), t + Duration::from_millis(80)) < 0.6);
        let gone = t + Duration::from_secs_f32(PREVIEW_EXIT_SECS) + Duration::from_millis(10);
        assert_eq!(preview_alpha(born, Some(t), gone), 0.0);
    }

    #[test]
    fn hover_ghost_fades_out_and_stops() {
        assert!((ghost_alpha(1.0, 0.0) - 1.0).abs() < 1e-4);
        assert!(ghost_alpha(1.0, 0.06) < 0.6);
        assert_eq!(ghost_alpha(1.0, 0.13), 0.0);
    }
}

#[cfg(test)]
mod new_menu_mode_tests {
    use super::{drag_make_room, new_menu_mode_alpha};
    use egui::{pos2, vec2, Rect};

    /// 实时挤位：被拖走的那一格之后的格子要滑一格，方向跟着拖动方向走。
    #[test]
    fn make_room_shifts_neighbours_towards_the_gap() {
        let slots: Vec<(usize, Rect)> = (0..4)
            .map(|i| (i, Rect::from_min_size(pos2(i as f32 * 60.0, 0.0), vec2(56.0, 50.0))))
            .collect();
        // 往右拖：中间那些格子整体左移一格
        let s = drag_make_room(Some(0), Some(2), &slots);
        assert_eq!(s.len(), 2);
        assert!((s[&1].x + 60.0).abs() < 1e-3);
        assert!((s[&2].x + 60.0).abs() < 1e-3);
        // 往左拖：反方向让位
        let s = drag_make_room(Some(3), Some(1), &slots);
        assert!((s[&1].x - 60.0).abs() < 1e-3);
        assert!((s[&2].x - 60.0).abs() < 1e-3);
        // 原地、没有落点、槽位不全：都不产生偏移（否则会凭空抖动）
        assert!(drag_make_room(Some(1), Some(1), &slots).is_empty());
        assert!(drag_make_room(None, Some(1), &slots).is_empty());
        assert!(drag_make_room(Some(0), Some(9), &slots).is_empty());
    }

    #[test]
    fn edit_and_browse_fade_in_from_the_same_mode_alpha() {
        // 刚点「编辑」：编辑内容不能已经全亮，浏览内容也不该残留。
        assert!((new_menu_mode_alpha(0.0, true) - 0.0).abs() < 1e-6);
        assert!((new_menu_mode_alpha(0.0, false) - 1.0).abs() < 1e-6);
        // 动画结束：编辑全亮；退出时反过来，浏览内容从 0 长回来。
        assert!((new_menu_mode_alpha(1.0, true) - 1.0).abs() < 1e-6);
        assert!((new_menu_mode_alpha(1.0, false) - 0.0).abs() < 1e-6);
        assert!((new_menu_mode_alpha(0.5, true) + new_menu_mode_alpha(0.5, false) - 1.0).abs() < 1e-6);
    }
}

