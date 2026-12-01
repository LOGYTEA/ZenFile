pub type MenuState = Option<(MenuId, Pos2)>;


/// 收藏区一次最多直接显示的条目数；超出后该区内部滚动（滚轮查看），
/// 不再继续撑高整个导航栏。
const FAV_VISIBLE_ROWS: usize = 6;
/// 收藏项单行高度。
const FAV_ROW_H: f32 = 32.0;

/// 滚动条与窗口外缘之间保留的空白（逻辑点）。
///
/// 窗口边缘缩放已交回 `hit.rs` 的 `WM_NCHITTEST`，缩放带落在**客户区之外**
/// 的系统边框上，不再与自绘滚动条抢命中，因此这里只需保持原生观感的间距。
/// 20pt 的旧值就是「所有滚动条都偏左」的原因。
const SCROLL_GUTTER: f32 = 4.0;

/// Transient pointer state shared between the shell and the UI layer.
/// Actions are decided on RELEASE; the press origin is only recorded, never
/// used to fire anything.
/// 按键预览的遮罩层：内容由路径决定，`born` 只用来播入场淡入。
#[derive(Clone, Debug)]
pub struct PreviewState {
    pub entry: Entry,
    pub born: Instant,
    /// 正在淡出：记下关闭时刻，播完 `PREVIEW_EXIT_SECS` 再真正移除（App 负责回收）。
    pub closing: Option<Instant>,
}

/// 遮罩层透明度：入场 `PREVIEW_ENTER_SECS` 缓动到 1；关闭时按 `PREVIEW_EXIT_SECS` 反向线性。
fn preview_alpha(born: Instant, closing: Option<Instant>, now: Instant) -> f32 {
    match closing {
        Some(t) => (1.0 - now.duration_since(t).as_secs_f32() / PREVIEW_EXIT_SECS).clamp(0.0, 1.0),
        None => {
            let k = (now.duration_since(born).as_secs_f32() / PREVIEW_ENTER_SECS).clamp(0.0, 1.0);
            anim::ease(k)
        }
    }
}

/// 悬停残影的淡出曲线：0.12s 内线性归零。
fn ghost_alpha(base: f32, age: f32) -> f32 {
    (base * (1.0 - age / 0.12)).clamp(0.0, 1.0)
}

/// 遮罩层淡出时长；App 与绘制共用，避免两边各写一个数。
pub const PREVIEW_EXIT_SECS: f32 = 0.12;
/// 遮罩层淡入时长。与淡出同档，整组预览动画不超过 150ms。
const PREVIEW_ENTER_SECS: f32 = 0.12;

/// Transient pointer state shared between the shell and the UI layer.
/// Actions are decided on RELEASE; the press origin is only recorded, never
/// used to fire anything.
#[derive(Clone, Debug, Default)]
pub struct PressState {
    pub primary_origin: Option<Pos2>,
    pub press_at: Option<(Pos2, f64)>,
    pub secondary_origin: Option<Pos2>,
    /// 右键按住期间第一次看到的光标。当 egui 与 App 都没能记下按下点时，
    /// 用它当起手点（否则分屏拖拽永远起不来）。松手即清。
    pub secondary_seen: Option<Pos2>,
    /// 右键按住那一帧的物理屏幕光标。拖拽期间用「物理位移」推算窗口内
    /// 光标，保证与 egui 的 rect 处于同一坐标系（外框换算会偏一圈）。
    pub split_phys_origin: Option<(i32, i32)>,
    pub clear_primary: bool,
    pub clear_secondary: bool,
    pub last_primary: Option<(Pos2, f64)>,
    pub prev_primary: Option<(Pos2, f64)>,
    /// Modifier snapshots taken on the press event, not the release frame.
    pub primary_mods: Option<Modifiers>,
    pub prev_primary_mods: Option<Modifiers>,
    /// 连点手势守卫：`(锚点, 失效时刻, 每次续期的窗口)`。布局在指针下改变
    /// （进入下一级目录、关闭 / 新建标签）之后，同一点上紧跟的松开都属于这
    /// 同一次连点手势，只能按单击处理；否则三击的第三下会被当成新控件上的
    /// 双击，把刚进入的目录再进一级、或把滑到指针下的标签也一起关掉。
    pub chain_guard: Option<(Pos2, f64, f64)>,
    /// 本次松开是否属于已经花掉的一次连点手势。每帧由 App 重算。
    pub chain_hot: bool,
    /// Rubber-band selection, started only on EMPTY list space.
    pub marquee: Option<Marquee>,
    /// File drag, started only on an actual file/folder ROW.
    pub file_drag: Option<FileDrag>,
    /// Rows drawn this frame (viewport-bounded), used as drop targets.
    pub hit_cache: Vec<(Rect, PathBuf, bool)>,
    /// Previous frame's rows, used to decide whether a press landed on a row.
    pub prev_rows: Vec<(Rect, PathBuf, bool)>,
    /// Nav-pane drop targets (rect + destination path).
    pub nav_targets: Vec<(Rect, PathBuf)>,
    /// Live tab drag: reorder inside the strip, or detach into a new window.
    pub tab_drag: Option<TabDrag>,
    /// True on the frame a tab drag finishes; swallows that releasing click.
    pub tab_drag_consumed: bool,
    /// 右键拖到窗格边缘 = 分屏。左键拖拽仍然是移动 / 复制。
    pub split_drag: Option<SplitDrag>,
    /// 这次手势已被用户取消：右键松开之前不再重新起手，否则「点左键取消」
    /// 之后只要鼠标还在动，下一帧就会立刻又开一个分屏会话。
    pub split_canceled: bool,
    /// 分屏拖拽提交的那一帧，吞掉同一次右键松开（否则会连带弹右键菜单）。
    pub split_drag_consumed: bool,
    /// 文件列表列头拖动。提交帧复用 `tab_drag_consumed` 吞掉排序点击。
    pub column_drag: Option<ColumnDrag>,
    /// 列宽拖动。松手提交该列的新宽度。
    pub column_resize: Option<ColumnResize>,
    /// Scroll offset of the shortcut list on the settings page.
    pub settings_scroll: f32,
    /// Wheel target and last measured content height of the scrollable
    /// settings body. Shared across sections; reset on a section change.
    pub settings_page_scroll: f32,
    pub settings_page_max: f32,
    /// 兼容字段：插件设置已改为整页，恒为 None。
    pub plugin_detail_rect: Option<Rect>,
    /// 地址栏进入编辑后要请求焦点并全选的剩余帧数。
    /// `focus_address` 每帧被 App 清零，不能承担这个职责；
    /// egui TextEdit 在 gained_focus 那一帧会把光标重置到末尾，所以选区
    /// 必须连续覆盖数帧，而不是一次性写一次。
    pub addr_select: u8,
    /// 最近一次「复制」的可见反馈（文字 + 时间），2.6 秒后自动消失。
    pub copied_flash: Option<(String, std::time::Instant)>,
    /// Live sash drag in the real shell or the layout editor. `tag` keeps
    /// several handles from stealing each other's gesture.
    pub layout_drag: Option<LayoutDrag>,
    /// 本帧所有可拖分界条的矩形（窗格分栏、导航/预览窗格边缘）。
    /// 框选用 raw-input 判定、绕过 egui 遮挡，必须自己排除这些条，
    /// 否则拖分界条会同时起一个选择框。
    pub sash_rects: Vec<Rect>,
    /// 「新建」按钮拖出的轮排菜单会话：中心点 + 当前圈数。
    /// None = 没在拖。松手即按命中的格子新建并清空。
    pub radial_new: Option<RadialNew>,
    /// 设置页「右键菜单」编辑器的拖拽会话：正在拖哪套菜单的哪一行、
    /// 当前插入位。None = 没在拖。
    pub cm_drag: Option<CmDrag>,
    /// 设置 › 菜单 页面当前选中的菜单标签（`contextmenu::MENUS` 下标）。
    pub menu_editor_tab: usize,
    /// 设置 › 布局 页面左侧列表选中的栏（`LayoutBlock.id`）；`None` = 未选。
    pub layout_sel_bar: Option<u8>,
    /// 设置 › 布局 页签：0 = 自由拖拽，1 = 按钮清单。
    pub layout_tab: u8,
    /// Live brick drag inside Settings > Layout. Kept here (not in egui
    /// temps) so a drop can be committed on the release frame even when the
    /// pointer moved off the brick it started on.
    pub layout_editor: Option<LayoutEditDrag>,
    /// Increments on each successful drop; drives the landing pulse.
    pub layout_drop_seq: u32,
    /// Chip id selected by a click on a REAL native button in the layout
    /// preview. Kept out of the drag state so a plain click can leave the
    /// button visibly selected.
    pub layout_selected: Option<u8>,
    /// Screen rect of the search field, used to anchor the advanced panel.
    pub search_rect: Option<Rect>,
    /// Exact rect of the inline-rename TextEdit. Kept here (not in egui
    /// temps) so a right-click on the edit box is reliably judged as the
    /// INPUT FIELD on the very next frame, even when the virtualised row is
    /// scrolled or the editor is repainted late in the frame.
    pub rename_rect: Option<Rect>,
    /// Staging station: drop zone, visible rows and remove buttons. Rebuilt
    /// each frame by `draw_staging`, consumed by drop resolution and by the
    /// station's own gesture handling.
    pub stage_rect: Option<Rect>,
    pub stage_rows: Vec<(Rect, PathBuf)>,
    pub stage_remove: Vec<(Rect, PathBuf)>,
    /// 中转站卡片本身占用的区域。它盖在导航滚动区之上，但滚动区的内容
    /// 视觉上仍会延伸到卡片底下（ScrollArea 只是裁剪显示，命中测试照旧）。
    /// 所以卡片矩形要作为**点击禁区**登记：任何 raw-input 判定先查它，
    /// 否则点卡片会命中被它盖住的导航行（用户实测：点中转站却跳到了
    /// 「本地磁盘 (E)」）。
    pub stage_card_rect: Option<Rect>,
    /// 正在绘制中转站自身（期间禁区对它自己的控件不生效）。
    pub stage_card_owner: bool,
    /// Right-hand staging flyout state. `stage_edit` toggles the per-row
    /// pin/delete buttons; `stage_scroll` is the WHEEL TARGET (the painted
    /// offset eases towards it); `stage_panel_click` blocks raw-input
    /// releases underneath the overlay for one frame.
    pub stage_edit: bool,
    pub stage_scroll: f32,
    pub stage_prev_n: usize,
    pub stage_panel_rect: Option<Rect>,
    pub stage_panel_click: bool,
    /// A completed OLE drag consumed the release; swallow it for one frame so
    /// the file list does not clear the selection or open a context menu.
    pub swallow_release: bool,
    /// An OLE handoff queued by the global drag layer. `DoDragDrop` must run
    /// at the START of a later App::update, after a clean frame was swapped:
    /// running it inside the paint pass freezes the previous frame (with its
    /// in-window drag ghost) on screen for the entire gesture.
    pub ole_pending: Option<(Vec<PathBuf>, bool)>,
    /// Result of that handoff, consumed by the UI once hit rects are rebuilt.
    pub ole_result: Option<(Vec<PathBuf>, crate::native_drag::DragResult)>,
    /// After DoDragDrop returns, winit can still report the button as held.
    /// Block rubber-band / drag starts until a genuinely NEW primary press,
    /// otherwise the layer under the staging flyout grows a selection box.
    /// Unlike `swallow_release` this must NOT be cleared by an idle frame.
    pub gesture_locked: bool,
    /// 目录窗格正文落点（矩形 + 该窗格当前目录 + 窗格 id），每帧由
    /// draw_dir_body 登记。分屏时两栏各登记一份，拖拽松手按光标所在矩形
    /// 找目标窗格；id 用于把落点高亮排除在源窗格之外。
    pub pane_targets: Vec<(Rect, PathBuf, u64)>,
    /// Drop-target hints rebuilt each frame. Later entries win: a virtual
    /// page registers its whole rect as 不可用, then its drive tiles as
    /// 无权限. The global drag ghost uses these to label the in-window drag.
    pub drag_hints: Vec<(Rect, &'static str)>,
    /// 状态栏键位提示菜单打开瞬间的快照（标签、键位、可执行的命令下标）。
    /// 冻结下来，菜单尺寸与内容不会因为选区变化而在弹出的过程中跳动。
    pub status_hints: Vec<(String, String, Option<usize>)>,
    /// Recently closed tabs, replayed at the EXACT rect they occupied when
    /// closed (captured in the UI layer, not recomputed from the new layout).
    pub closing_tabs: Vec<(Rect, u64, String, PathBuf, Instant)>,
    /// Exact item a file context menu was opened on. Selection can change or
    /// be empty by the time "属性" is clicked, so the menu must carry its own
    /// target instead of guessing from the current selection.
    pub context_path: Option<PathBuf>,
    /// 右键菜单打开瞬间的选区与插件开关快照，保证菜单项不会在
    /// 动画期间突然少一行导致整体尺寸跳变。
    pub context_paths: Vec<PathBuf>,
    pub context_show_arc: bool,
    /// Lock probe performed ONCE when a context menu opens. Running the
    /// Restart Manager on every painted frame would stall the UI.
    pub context_locked: bool,
    /// Actual Restart Manager holders captured ONCE when a context menu
    /// opens. Used to gate 解除占用 and to label the item with the count.
    pub context_holders: Vec<crate::filelock::Holder>,
}

/// 连点手势里两次松开允许的最大位移；超出就不再算同一次手势。
/// 与 `double_released_within` 的 10px 对齐：凡是能被判成双击的位移，
/// 都必须落在这道守卫里。
const CLICK_CHAIN_RADIUS: f32 = 10.0;

impl PressState {
    /// 记录一次会改变指针下方布局的松开，开启连点守卫。
    ///
    /// `window` 必须覆盖「下一次松开还能被判定成双击」的窗口：标签是
    /// `DOUBLE_CLICK_MS`，文件行是配置里的改名间隔。守卫在每次命中的松开
    /// 上顺延同样长的一段，所以一整串连点只会消耗掉一次布局变化。
    pub fn spend_click_chain(&mut self, pos: Pos2, time: f64, window: f64) {
        let step = window.clamp(0.2, 2.0);
        self.chain_guard = Some((pos, time + step, step));
    }

    /// 把本次松开归入连点手势并续期。返回 true 时调用方只能按单击处理。
    pub fn note_chain_release(&mut self, pos: Option<Pos2>, time: f64) -> bool {
        let hot = match (self.chain_guard, pos) {
            (Some((anchor, until, _)), Some(q)) =>
                time < until && q.distance(anchor) <= CLICK_CHAIN_RADIUS,
            _ => false,
        };
        self.chain_hot = hot;
        self.chain_guard = match self.chain_guard {
            Some((anchor, _, step)) if hot => Some((anchor, time + step, step)),
            _ => None,
        };
        hot
    }

    /// 手势窗口过期就丢掉，避免很久之后的同点单击被误判成连点。
    pub fn drop_expired_chain(&mut self, time: f64) {
        if self.chain_guard.is_some_and(|(_, until, _)| time >= until) {
            self.chain_guard = None;
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutDrag {
    pub tag: u8,
    pub ox: f32,
    pub oy: f32,
    pub base: f32,
}

/// 列头拖动会话。`from`/`to` 都是 `ColumnConfig.order` 的槽位，隐藏列也保留
/// 槽位，所以拖动过程中切换可见性不会让下标失效。
#[derive(Clone, Copy, Debug)]
pub struct ColumnDrag {
    /// 原始 `ColumnConfig.order` 中被抓住的槽位，提交时给 reducer。
    pub from: usize,
    /// 当前预览顺序里被抓列的目标槽位；松手时提交这个最终值。
    pub to: usize,
    pub id: ColumnId,
    pub origin: Pos2,
    pub active: bool,
    /// 拖动中的列顺序。列表与列头每一帧都按它重绘，松手才落到配置里。
    pub order: [ColumnId; 6],
    /// 按下点相对列头左边缘的偏移，让 ghost 跟手。
    pub grab_dx: f32,
}

/// 「新建」菜单浏览态的拖动会话：菜单里按住格子就能直接调顺序。
///
/// 列宽拖动会话：抓住列头右缘，横向拖动改该列逻辑宽度。
#[derive(Clone, Copy, Debug)]
pub struct ColumnResize {
    pub id: ColumnId,
    /// 按下时的指针 x（屏幕坐标）与该列的逻辑宽度。
    pub origin_x: f32,
    pub start_w: f32,
    pub active: bool,
}

/// Where a Settings > Layout brick drag came from.
#[derive(Clone, Copy, Debug)]
pub enum LayoutEditSource {
    /// An existing brick in the preview, by its stable blueprint id.
    Block(u8),
    /// A button chip INSIDE a bar, by its own stable id.
    BarButton(u8),
    /// A fresh brick from the palette, by palette index.
    Palette(u8),
}

/// What the in-flight brick is magnetised to this frame.
#[derive(Clone, Copy, Debug)]
pub enum LayoutDropTarget {
    /// (dock index, gap index): insert a whole brick between two rows.
    Dock(u8, u8),
    /// (gap index in the Top dock): insert a FULL-WIDTH row above the side
    /// panes. Chosen by smart seam snapping when the pointer moves upwards.
    Row(u8),
    /// (bar block id, chip gap index): insert a button into a bar.
    Bar(u8, u8),
    /// (pane brick id, edge): 0=top 1=right 2=bottom 3=left. Dropping here
    /// inserts a strip INSIDE that pane instead of into the outer dock.
    Inner(u8, u8),
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutEditDrag {
    pub src: LayoutEditSource,
    pub origin: Pos2,
    pub pos: Pos2,
    /// Snapped target, recomputed every drag frame.
    pub target: Option<LayoutDropTarget>,
    /// True once the pointer left the press origin by > 4 px.
    pub started: bool,
    /// Smoothed vertical movement (negative = dragging up). Smart seam
    /// snapping uses it to disambiguate a full row from a pane-internal strip
    /// when the pointer sits exactly on the boundary.
    pub trend: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    pub leaf: u64,
    pub index: usize,
    pub tab_id: u64,
    pub origin: Pos2,
    pub pos: Pos2,
    /// Target slot while reordering.
    pub to: usize,
    /// Pointer left the strip: releasing here opens a new window.
    pub out: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Marquee {
    pub leaf: u64,
    pub origin: Pos2,
    pub active: bool,
    pub add: bool,
}

#[derive(Clone, Debug)]
pub struct FileDrag {
    pub leaf: u64,
    pub paths: Vec<PathBuf>,
    pub origin: Pos2,
    pub active: bool,
    pub copy: bool,
    /// Started from the staging flyout rather than a file-list row. Such a
    /// drag is leaf-agnostic: only the ACTIVE leaf may consume it, so a
    /// split view's inactive pane cannot swallow or clear it.
    pub stage: bool,
}

/// 右键拖拽 = 分屏。按住右键把条目拖到窗格正文某一侧的**边缘圈**才成立；
/// 正文中央是死区，在那里松手什么都不会发生。左键拖拽仍走 `FileDrag`。
#[derive(Clone, Debug)]
pub struct SplitDrag {
    pub leaf: u64,
    pub paths: Vec<PathBuf>,
    pub origin: Pos2,
    /// 当前指针所在的一侧（0 左 / 1 右 / 2 上 / 3 下）。`None` = 指针在
    /// 正文中央死区，此时没有落点预览、松手也不提交。
    pub side: Option<u8>,
    /// 源窗格正文矩形（每帧刷新），用于画落点预览与判边。
    pub body: Rect,
}

fn origin_ok(rect: Rect, origin: Option<Pos2>) -> bool {
    origin.is_none_or(|o| rect.contains(o))
}

/// 指针是否落在「本层」最上方。
///
/// `released()` 读的是原始输入、刻意绕过 egui 的遮挡判定（否则某些合成
/// 点击序列拿不到 release）。代价是层叠时必须自己判：子菜单是 Tooltip 层、
/// 盖在父菜单（Foreground）之上，若不加这道检查，点子菜单里与父格重叠的
/// 行时父格会先命中并 `emit`——实测点「打开」子项却弹出「属性」面板。
fn layer_topmost(ui: &Ui, rect: Rect) -> bool {
    let pos = ui.ctx().input(|i| i.pointer.latest_pos());
    pos.is_some_and(|q| {
        rect.contains(q)
            && ui.ctx().layer_id_at(q).is_none_or(|l| l == ui.layer_id())
    })
}

/// raw-input 判定所使用的 Context。菜单已迁到独立 OS viewport，点击事件
/// 只进入那个 viewport 的 Context；根窗口 Context 在菜单激活期间收不到
/// pointer。菜单绘制时 `input_override` 被临时设为菜单 viewport 的
/// Context，其余时间仍是根窗口，主界面所有判定行为完全不变。
fn input_ctx<'b>(d: &'b Draw<'_>) -> &'b Context {
    d.input_override.as_ref().unwrap_or(d.ctx)
}

fn modal_blocks_raw_input(clicks_blocked: bool, menu_layer: bool) -> bool {
    clicks_blocked && !menu_layer
}

/// Primary-button RELEASE inside `rect`. egui's `Response::clicked()` is
/// suppressed when the pointer moves a pixel between press and release, which
/// made clicks feel unresponsive. Both endpoints are checked here instead, so a
/// small hand movement no longer loses the click.
fn released(d: &Draw, rect: Rect) -> bool {
    // 中转站卡片盖在导航滚动区之上，滚动区内容仍可能延伸到卡片底下。
    // 落在卡片内的点击一律归卡片：**只要 q 在卡片里就拦**，不能再用
    // `!rect.contains(q)` 放行——被盖住的导航行与卡片在同一段布局里，
    // 它们的矩形本来就重叠，放行等于把那行又还给了导航（用户实测：
    // 点中转站跳到「本地磁盘 (E)」）。卡片自己的控件由 owner 豁免。
    if !d.press.stage_card_owner {
        if let Some(card) = d.press.stage_card_rect {
            if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                if card.contains(q) { return false; }
            }
        }
    }
    // 最大化时 AI 面板是窗口内浮层，它自己的控件用 egui 交互；但列表行用
    // raw-input 判定，不过这道闸门就会被「面板上的点击」同时命中。
    if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
        if ai_block_rect(d.ctx).map(|r| r.contains(q)).unwrap_or(false) { return false; }
    }
    // Modal gate: while ANY menu layer is visible (including the frozen
    // fade-out ghost), only widgets INSIDE that layer may consume a release.
    // `released()` reads raw input and bypasses egui's occlusion test, so
    // without this gate the click that dismisses a menu also hits the button
    // or row underneath and can open a menu again on the following frame.
    // `clicks_blocked` 表示这次 release 归弹层所有；但菜单层自己绘制时
    // 必须仍然能判定，否则菜单项永远收不到点击。底层控件在菜单打开期间
    // 由 Draw 构造时的 clicks_blocked 统一挡住。
    if modal_blocks_raw_input(d.clicks_blocked, d.menu_layer) { return false; }
    if d.press.swallow_release { return false; }
    // 预览遮罩打开时，底层任何控件都不该吃掉同一次点击。
    if d.preview.is_some() { return false; }
    // The staging flyout is a foreground overlay on top of the file list.
    // It handles its own releases, so raw-input widgets underneath must not
    // also see the same click.
    if d.press.stage_panel_click { return false; }
    // 只在菜单「还开着」的这一帧挡底层：淡出中的 ghost 是 inert 的，不会再
    // 吃点击，继续挡会让「关掉菜单马上点别处」多出一次无效点击。
    if d.menu.is_some() && !d.menu_layer { return false; }
    // 轮排新建正在展开：那次 release 归轮排层，底下的行/按钮不能再吃一次。
    if d.press.radial_new.is_some() { return false; }
    if d.press.tab_drag_consumed { return false; }
    if d.press.marquee.map(|m| m.active).unwrap_or(false) { return false; }
    if d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false) { return false; }
    // 按下点记在主窗口客户区坐标系里；菜单窗口局部坐标 = 客户区坐标 -
    // menu_origin，所以两个坐标系必须对齐后再做 origin 判定。
    //
    // 菜单层例外：菜单迁到独立 OS 窗口后，按在菜单上的那一下根本不进主窗口
    // 的消息循环，`primary_origin` 一直停在上一次主窗口按下（右键开菜单那
    // 一下）的位置，换算过来永远落在菜单格子外 —— 每个菜单项都会判「这次
    // 松开不从本格开始」而被丢掉。菜单层自己就是最上层，按下/松开都在同一
    // 窗口内，origin 闸门对它没有意义，直接放行。
    let origin = d.press.primary_origin.map(|o| o - d.menu_origin.to_vec2());
    input_ctx(d).input(|i| {
        if !i.pointer.primary_released() { return false; }
        let Some(pos) = i.pointer.latest_pos() else { return false; };
        rect.contains(pos) && (d.menu_layer || origin_ok(rect, origin))
    })
}

fn released_r(d: &Draw, r: &Response) -> bool { released(d, r.rect) }

/// 最大化态 AI 浮层的矩形（上一帧登记）。独立贴边窗口不需要它：那块区域的
/// 点击落在 AI 窗口自己的消息循环里，主窗口收不到。
fn ai_block_rect(ctx: &Context) -> Option<Rect> {
    ctx.data(|m| m.get_temp::<Option<Rect>>(Id::new("zf-ai-block")).flatten())
}

fn secondary_released(d: &Draw, rect: Rect) -> bool {
    // 与 `released` 同一条禁区：中转站卡片内的右键归卡片所有。
    if !d.press.stage_card_owner {
        if let Some(card) = d.press.stage_card_rect {
            if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                if card.contains(q) { return false; }
            }
        }
    }
    if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
        if ai_block_rect(d.ctx).map(|r| r.contains(q)).unwrap_or(false) { return false; }
    }
    // 与 `released` 同一条模态门控：菜单开着时，这次右键归菜单层所有。
    // 与 `released` 同一条模态门控：菜单开着时，这次右键归菜单层所有。
    // 少了这一条，右键菜单里的格子会「同时」触发底下那一行——新建菜单被
    // 顶成文件右键菜单（用户实测：右键格子弹出的是列表菜单）。
    if modal_blocks_raw_input(d.clicks_blocked, d.menu_layer) { return false; }
    if d.press.swallow_release { return false; }
    // 预览遮罩打开时，底层任何控件都不该吃掉同一次点击。
    if d.preview.is_some() { return false; }
    if d.press.stage_panel_click { return false; }
    // The release that ends a right-button FILE DRAG must not also open a
    // context menu on the row or background underneath.
    if d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false) { return false; }
    // 右键拖拽 = 分屏：拖完那次松手只提交分屏，不能再弹右键菜单。
    if d.press.split_drag.is_some() || d.press.split_drag_consumed { return false; }
    let origin = d.press.secondary_origin.map(|o| o - d.menu_origin.to_vec2());
    input_ctx(d).input(|i| {
        if !i.pointer.secondary_released() { return false; }
        let Some(pos) = i.pointer.latest_pos() else { return false; };
        rect.contains(pos) && (d.menu_layer || origin_ok(rect, origin))
    })
}

fn secondary_r(d: &Draw, r: &Response) -> bool { secondary_released(d, r.rect) }

fn double_click_within_interval(elapsed_secs: f64, max_ms: u16) -> bool {
    elapsed_secs >= 0.0 && elapsed_secs < max_ms as f64 / 1000.0
}

/// 两次主键松开的双击判定窗口（毫秒）。
const DOUBLE_CLICK_MS: u16 = 360;

/// Two primary releases within `DOUBLE_CLICK_MS` and 10 px count as a double
/// click.
fn double_released(d: &Draw, rect: Rect) -> bool {
    double_released_within(d, rect, DOUBLE_CLICK_MS)
}

fn double_released_within(d: &Draw, rect: Rect, max_ms: u16) -> bool {
    // 连点手势的后续松开不是新的双击：布局刚在指针下变过，同一点的这一下
    // 只算单击。少了这一条，三击会把刚滑到指针下的标签也关掉、把刚进入的
    // 目录再进一级。
    if d.press.chain_hot { return false; }

    if modal_blocks_raw_input(d.clicks_blocked, d.menu_layer) { return false; }
    if d.press.stage_panel_click { return false; }
    if d.press.tab_drag_consumed { return false; }
    if d.press.marquee.map(|m| m.active).unwrap_or(false) { return false; }
    if d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false) { return false; }
    let origin = d.press.primary_origin.map(|o| o - d.menu_origin.to_vec2());
    let prev = d.press.prev_primary.map(|(p, t)| (p - d.menu_origin.to_vec2(), t));
    input_ctx(d).input(|i| {
        if !i.pointer.primary_released() { return false; }
        let Some(pos) = i.pointer.latest_pos() else { return false; };
        // 菜单层例外同 `released()`：独立菜单窗口里的按下不进主窗口，
        // `primary_origin` 是上一次主窗口按下的旧值，换算后必然落在格子外。
        if !rect.contains(pos) || !(d.menu_layer || origin_ok(rect, origin)) { return false; }
        // Both releases must land on the SAME widget. A global position-only
        // test turned three quick clicks on the "+" button into a "double
        // click" on the freshly created tab underneath the pointer.
        prev.map(|(p, t)| double_click_within_interval(i.time - t, max_ms)
                && p.distance(pos) < 10.0 && rect.contains(p))
            .unwrap_or(false)
    })
}

fn double_r(d: &Draw, r: &Response) -> bool { double_released(d, r.rect) }

fn alt_double_r(d: &Draw, r: &Response) -> bool {
    alt_double_release(d, r.rect, DOUBLE_CLICK_MS)
}

fn alt_double_release(d: &Draw, rect: Rect, max_ms: u16) -> bool {
    alt_double_modifiers(d.press.prev_primary_mods, d.press.primary_mods,
                         double_released_within(d, rect, max_ms))
}

fn alt_double_modifiers(prev: Option<Modifiers>, current: Option<Modifiers>, double: bool) -> bool {
    double && prev.map(|m| m.alt).unwrap_or(false) && current.map(|m| m.alt).unwrap_or(false)
}

/// 一次松开刚刚改变了指针下方的布局（进入下一级目录 / 关闭或新建标签）。
///
/// 同一位置上紧跟的松开都会被 `PressState::note_chain_release` 归入这次连点
/// 手势，只按单击处理——于是「三击」只生效一次，第三下落在滑过来的控件上
/// 时是「切过去 / 选中」，而不是再执行一遍双击动作。
fn spend_click_chain(d: &mut Draw, window: f64) {
    let (pos, now) = d.ctx.input(|i| (i.pointer.latest_pos(), i.time));
    if let Some(p) = pos { d.press.spend_click_chain(p, now, window); }
}

/// Very light magnetic snapping around 100% and each 10% step.
fn snap_zoom(v: f32) -> f32 {
    let v = v.clamp(0.7, 2.0);
    if (v - 1.0).abs() < 0.035 { return 1.0; }
    let step = (v * 10.0).round() / 10.0;
    if (v - step).abs() < 0.012 { step } else { v }
}

/// Low-saturation steel blue for the rubber band: easier on the eyes than
/// the bright cyan accent used for interactive controls.
const MARQUEE_BLUE: Color32 = Color32::from_rgb(0x5B, 0x96, 0xC7);

/// 设置分区的内部路由常量。左侧只露出五个分类，布局、快捷键、系统集成、
/// 云盘账号、索引等仍是内部子页，由对应的分类入口进入。
#[cfg(all(feature = "plugins", feature = "shell"))]
pub(crate) const INTERNAL_SECTION_COUNT: usize = 12;
#[cfg(all(feature = "plugins", not(feature = "shell")))]
pub(crate) const INTERNAL_SECTION_COUNT: usize = 11;
#[cfg(not(feature = "plugins"))]
pub(crate) const INTERNAL_SECTION_COUNT: usize = 8;

const NAV_COUNT: usize = 5;
const NAV_PLUGINS: usize = 0;
const NAV_TASKBAR: usize = 1;
const NAV_SYSTEM: usize = 2;
const NAV_MENU: usize = 3;
const NAV_EXPLORER: usize = 4;

/// 左侧分类按中文显示名的拼音首字母排序：插件 C、任务栏 R、系统 X、右键菜单 Y、资源管理器 Z。
/// 第三列是分类描述，与实际子项一一对应，不做缺省承诺。
const SETTINGS_SECTIONS: [(&str, MonoIcon, &str); NAV_COUNT] = [
    ("插件", MonoIcon::Puzzle, "插件、索引与云盘账号"),
    ("任务栏", MonoIcon::Maximize, "布局、托盘、通知与外壳接管"),
    ("系统", MonoIcon::HardDrive, "接管系统设置 11 个子页"),
    ("右键菜单", MonoIcon::AppsListDetail, "菜单编辑、排序与显隐"),
    ("资源管理器", MonoIcon::FolderOpen, "常规、外观、布局与系统集成"),
];

#[cfg(feature = "plugins")]
const NAV_PLUGINS_INTERNAL: usize = SEC_PLUGINS;
#[cfg(not(feature = "plugins"))]
const NAV_PLUGINS_INTERNAL: usize = usize::MAX;
#[cfg(all(windows, feature = "shell"))]
const NAV_TASKBAR_INTERNAL: usize = SEC_SHELL;
#[cfg(not(all(windows, feature = "shell")))]
const NAV_TASKBAR_INTERNAL: usize = usize::MAX;
const NAV_SYSTEM_INTERNAL: usize = SEC_SYSTEM;
const NAV_MENU_INTERNAL: usize = SEC_MENU;
const NAV_EXPLORER_INTERNAL: usize = SEC_GENERAL;

const NAV_INTERNAL: [usize; NAV_COUNT] = [
    NAV_PLUGINS_INTERNAL,
    NAV_TASKBAR_INTERNAL,
    NAV_SYSTEM_INTERNAL,
    NAV_MENU_INTERNAL,
    NAV_EXPLORER_INTERNAL,
];

fn settings_nav_for(sec: usize) -> usize {
    match sec {
        SEC_PLUGINS | SEC_CLOUD | SEC_INDEX => NAV_PLUGINS,
        SEC_SHELL => NAV_TASKBAR,
        SEC_SYSTEM => NAV_SYSTEM,
        SEC_MENU => NAV_MENU,
        SEC_GENERAL | SEC_LOOK | SEC_CHART | SEC_LAYOUT | SEC_SHORTCUTS
        | SEC_INTEGRATION => NAV_EXPLORER,
        _ => NAV_EXPLORER,
    }
}

const SYSTEM_PAGE_COUNT: usize = 11;
/// 「没有分类展开」的哨兵：所有分类都收起时左侧只剩五个分类行。
const NAV_COLLAPSED: usize = NAV_COUNT;
const NAV_CHILDREN_ID: &str = "zf-settings-expanded";
const SYSTEM_PAGE_ID: &str = "zf-settings-system-page";

const SYSTEM_CHILDREN: [(&str, &str, MonoIcon); SYSTEM_PAGE_COUNT] = [
    ("系统", "显示、声音、通知、电源与存储", MonoIcon::Settings),
    ("个性化", "背景、颜色、锁屏与开始菜单", MonoIcon::Color),
    ("网络和 Internet", "Wi-Fi、以太网、VPN 与代理", MonoIcon::Cloud),
    ("蓝牙和设备", "蓝牙、打印机、鼠标与摄像头", MonoIcon::Link),
    ("应用", "已安装应用、默认应用与启动项", MonoIcon::Apps),
    ("账户", "账户、登录选项、家庭与工作", MonoIcon::Shield),
    ("时间和语言", "日期时间、语言、区域与语音", MonoIcon::Clock),
    ("游戏", "游戏栏、捕获与游戏模式", MonoIcon::AppsList),
    ("辅助功能", "讲述人、放大镜、颜色滤镜与键盘", MonoIcon::Eye),
    ("隐私和安全性", "相机、麦克风、位置与安全中心", MonoIcon::Shield),
    ("Windows 更新", "更新、历史记录、高级选项与暂停", MonoIcon::Refresh),
];

/// 任务栏分类的五个子页。数组下标就是 `NavChild::system_page`，也是 `TASKBAR_PAGE_*`
/// 常量：左侧高亮、面包屑、标题和正文分组都读同一个下标，改顺序必须一起改。
const TASKBAR_PAGE_COUNT: usize = 5;
const TASKBAR_PAGE_LAYOUT: usize = 0;
const TASKBAR_PAGE_CONTROL: usize = 1;
const TASKBAR_PAGE_TRAY: usize = 2;
const TASKBAR_PAGE_NOTIFY: usize = 3;
const TASKBAR_PAGE_SHELL: usize = 4;

const TASKBAR_CHILDREN: [(&str, &str, MonoIcon); TASKBAR_PAGE_COUNT] = [
    ("布局", "图标密度、固定项与位置", MonoIcon::Grid),
    ("控制中心", "快捷开关、亮度与音量设备", MonoIcon::AppsList),
    ("托盘", "输入法、网络与音量图标", MonoIcon::Pin),
    ("通知", "通知条数、历史与勿扰", MonoIcon::Info),
    ("外壳与任务栏", "接管开关与运行控制", MonoIcon::Maximize),
];

#[derive(Clone, Copy)]
struct NavChild {
    label: &'static str,
    desc: &'static str,
    icon: MonoIcon,
    section: usize,
    system_page: Option<usize>,
}

/// 分类内子项。`system_page` 是**分区内**的子页下标：系统类对应
/// `SYSTEM_CHILDREN` 的内容下标，任务栏对应 `TASKBAR_CHILDREN`；右键菜单
/// 仍复用整页，靠这个下标区分高亮与面包屑，所以每一档都必须有值。
fn nav_children(parent: usize) -> Vec<NavChild> {
    match parent {
        NAV_PLUGINS => {
            let mut v = vec![NavChild {
                label: "插件", desc: "已安装与插件市场", icon: MonoIcon::Puzzle,
                section: NAV_PLUGINS_INTERNAL, system_page: None,
            }];
            #[cfg(feature = "plugins")]
            v.push(NavChild { label: "索引", desc: "范围、快照与重建", icon: MonoIcon::Search,
                section: SEC_INDEX, system_page: None });
            #[cfg(feature = "plugins")]
            v.push(NavChild { label: "云盘账号", desc: "登录、退出与账号", icon: MonoIcon::Cloud,
                section: SEC_CLOUD, system_page: None });
            v.retain(|c| c.section != usize::MAX);
            v
        }
        NAV_TASKBAR => {
            if NAV_TASKBAR_INTERNAL == usize::MAX { return Vec::new(); }
            TASKBAR_CHILDREN.iter().enumerate().map(|(i, (label, desc, icon))| NavChild {
                label, desc, icon: *icon, section: NAV_TASKBAR_INTERNAL, system_page: Some(i),
            }).collect()
        }
        NAV_SYSTEM => SYSTEM_CHILDREN.iter().enumerate().map(|(i, (label, desc, icon))| {
            NavChild { label, desc, icon: *icon, section: SEC_SYSTEM, system_page: Some(i) }
        }).collect(),
        NAV_MENU => {
            let rows = [
                ("菜单编辑", "拖动排序、勾选显隐", MonoIcon::AppsListDetail),
                ("排序", "拖动调整菜单项顺序 · 复用本页", MonoIcon::Grid),
                ("显隐", "勾选显示或隐藏菜单项 · 复用本页", MonoIcon::Eye),
            ];
            rows.iter().enumerate().map(|(i, (label, desc, icon))| NavChild {
                label, desc, icon: *icon, section: NAV_MENU_INTERNAL, system_page: Some(i),
            }).collect()
        }
        NAV_EXPLORER => {
            let mut v = vec![
                NavChild { label: "布局", desc: "窗格、工具栏与状态栏",
                    icon: MonoIcon::PanelLeft, section: SEC_LAYOUT, system_page: None },
                NavChild { label: "常规", desc: "文件浏览、启动与会话恢复",
                    icon: MonoIcon::Settings, section: SEC_GENERAL, system_page: None },
                NavChild { label: "个性化", desc: "主题、视图与窗口材质",
                    icon: MonoIcon::Color, section: SEC_LOOK, system_page: None },
                NavChild { label: "快捷键", desc: "查看、录制与重置组合键",
                    icon: MonoIcon::Keyboard, section: SEC_SHORTCUTS, system_page: None },
                NavChild { label: "曲线", desc: "文件操作窗指标曲线",
                    icon: MonoIcon::Spark, section: SEC_CHART, system_page: None },
            ];
            if SEC_INTEGRATION != usize::MAX {
                v.push(NavChild { label: "系统集成", desc: "接管资源管理器、关联与图标",
                    icon: MonoIcon::Link, section: SEC_INTEGRATION, system_page: None });
            }
            v
        }
        _ => Vec::new(),
    }
}

/// 左侧展示顺序：分类内子项按中文首字母排。`nav_children` 保持内容表顺序，
/// 因为 `system_page` 就是内容下标，跟着显示顺序动会把页面配错。
fn nav_children_sorted(parent: usize) -> Vec<NavChild> {
    let mut v = nav_children(parent);
    v.sort_by(|a, b| settings_sort_key(a.label).cmp(&settings_sort_key(b.label)));
    v
}

/// 搜索命中分类内的子项：返回 (分类下标, 子项)，第一处命中即跳转目标。
fn nav_child_hit(query: &str) -> Option<(usize, NavChild)> {
    let q = query.trim();
    if q.is_empty() { return None; }
    (0..NAV_COUNT).find_map(|i| {
        nav_children_sorted(i).into_iter()
            .find(|c| c.section != usize::MAX && (c.label.contains(q) || c.desc.contains(q)))
            .map(|c| (i, c))
    })
}

fn settings_expanded(ctx: &egui::Context, default: usize) -> usize {
    ctx.data(|m| m.get_temp(egui::Id::new(NAV_CHILDREN_ID))).unwrap_or(default)
}

fn set_settings_expanded(ctx: &egui::Context, parent: usize) {
    ctx.data_mut(|m| m.insert_temp(egui::Id::new(NAV_CHILDREN_ID), parent));
}

fn settings_system_page(ctx: &egui::Context) -> usize {
    ctx.data(|m| m.get_temp(egui::Id::new(SYSTEM_PAGE_ID)))
        .unwrap_or(0).min(SYSTEM_PAGE_COUNT - 1)
}

fn set_settings_system_page(ctx: &egui::Context, page: usize) {
    ctx.data_mut(|m| m.insert_temp(egui::Id::new(SYSTEM_PAGE_ID),
                                   page.min(SYSTEM_PAGE_COUNT - 1)));
}

/// 分区内当前选中的子项。`sub` 越界（跨分区遗留值）时退回第一个子项，
/// 这样标题、面包屑和高亮永远有落点，不会出现「选中了却哪一行都不亮」。
fn selected_child(sec: usize, sub: usize) -> Option<NavChild> {
    let mine: Vec<NavChild> = nav_children(settings_nav_for(sec))
        .into_iter().filter(|c| c.section == sec).collect();
    let i = mine.iter().position(|c| c.system_page == Some(sub)).unwrap_or(0);
    mine.into_iter().nth(i)
}

/// 分区下标。mini 版缺的分区用 `usize::MAX` 占位，使 `sec == SEC_PLUGINS`
/// 之类的比较恒为 false，从而不必把每个调用点都套一层 cfg。
pub(crate) const SEC_GENERAL: usize = 0;
pub(crate) const SEC_LOOK: usize = 1;
/// 「曲线」在两个版式里都是第 3 个分区（下标 2），因为 mini 版缺的是它后面的
/// 插件 / 系统集成，所以不需要按 cfg 分叉。
pub(crate) const SEC_CHART: usize = 2;

#[cfg(feature = "plugins")]
pub(crate) const SEC_PLUGINS: usize = 3;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_PLUGINS: usize = usize::MAX;

#[cfg(feature = "plugins")]
pub(crate) const SEC_LAYOUT: usize = 4;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_LAYOUT: usize = 3;

#[cfg(feature = "plugins")]
pub(crate) const SEC_SHORTCUTS: usize = 5;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_SHORTCUTS: usize = 4;

#[cfg(feature = "plugins")]
pub(crate) const SEC_MENU: usize = 6;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_MENU: usize = 5;

#[cfg(feature = "plugins")]
pub(crate) const SEC_SYSTEM: usize = 7;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_SYSTEM: usize = 6;

#[cfg(feature = "plugins")]
pub(crate) const SEC_INTEGRATION: usize = 8;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_INTEGRATION: usize = usize::MAX;

#[cfg(feature = "plugins")]
pub(crate) const SEC_CLOUD: usize = 9;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_CLOUD: usize = 7;

/// 「索引」分区：带插件的版次里排在「云盘账号」之后。
///
/// 不带插件的版次不加载 `zenfile_plugins.dll`，整个分区没有实现可画，所以用
/// `usize::MAX` 占位让 `sec == SEC_INDEX` 恒为 false（与 `SEC_PLUGINS` /
/// `SEC_INTEGRATION` 同一套写法），分区表里也不放它。
#[cfg(feature = "plugins")]
pub(crate) const SEC_INDEX: usize = 10;
#[cfg(not(feature = "plugins"))]
pub(crate) const SEC_INDEX: usize = usize::MAX;

/// 「外壳」分区：只有 max（`shell` feature）有，排在最后。
///
/// 任务栏 / 桌面 / 托盘 / 登录 Shell 接管全部在 `shellmode` 里，不带外壳的
/// 版次没有实现可画，用 `usize::MAX` 占位。`shellmode` 本身只有 Windows
/// 实现，非 Windows 平台同样按「无此分区」处理。
#[cfg(all(windows, feature = "shell"))]
pub(crate) const SEC_SHELL: usize = 11;
#[cfg(not(all(windows, feature = "shell")))]
pub(crate) const SEC_SHELL: usize = usize::MAX;

// ---------------------------------------------------------------------------
// 资源管理器式面包屑：地址栏与「设置」分区共用同一套数据与交互
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum CrumbTarget {
    Path(PathBuf),
    Section(usize),
    SubPage(usize),
    /// 插件整页设置：点这一级返回插件列表。
    PluginDetail,
}

#[derive(Clone)]
pub struct CrumbSpec {
    label: String,
    target: CrumbTarget,
}

#[derive(Clone, Copy)]
pub enum CrumbIcon {
    Mono(MonoIcon),
    Color(ColorIcon),
}

#[derive(Clone)]
pub struct CrumbChoice {
    label: String,
    target: CrumbTarget,
    icon: CrumbIcon,
}

/// 按实际可用宽度决定省略哪些段：保留首段与最后两段，中间从右往左
/// 逐段收起，直到总宽度放得下。返回 (显示的下标, 被折叠的下标)。
fn collapse_crumbs(widths: &[f32], max_w: f32) -> (Vec<usize>, Vec<usize>) {
    let sep = 14.0;
    let ell_w = 18.0;
    let total = |shown: &[usize], hidden: &[usize]| -> f32 {
        let mut w: f32 = shown.iter().map(|&i| widths[i]).sum();
        if !hidden.is_empty() { w += ell_w; }
        // 每个显示段（含省略号）后面都有一个可点击箭头。
        let items = shown.len() + usize::from(!hidden.is_empty());
        w += sep * items as f32;
        w
    };
    let mut shown: Vec<usize> = (0..widths.len()).collect();
    let mut hidden: Vec<usize> = Vec::new();
    while total(&shown, &hidden) > max_w && shown.len() > 3 {
        let pos = shown.len() - 3;
        hidden.insert(0, shown.remove(pos));
    }
    (shown, hidden)
}

/// 把显示段与折叠标记合成绘制序列：省略号必须落在真正被折叠的那一段
/// 附近（资源管理器行为），不能固定画在第一段之后。
fn crumb_items(shown: &[usize], hidden: &[usize]) -> Vec<Option<usize>> {
    let mut items = Vec::new();
    let mut placed = false;
    for &i in shown {
        if !placed && !hidden.is_empty() && hidden.iter().any(|&h| h < i) {
            items.push(None);
            placed = true;
        }
        items.push(Some(i));
    }
    if !placed && !hidden.is_empty() { items.push(None); }
    items
}

fn crumb_action(target: &CrumbTarget, leaf: u64) -> Action {
    match target {
        CrumbTarget::Path(p) => Action::Navigate { leaf, path: p.clone() },
        CrumbTarget::Section(i) => Action::SetSettingsSection(NAV_INTERNAL[*i]),
        CrumbTarget::SubPage(i) => Action::SetPluginSubPage(*i),
        CrumbTarget::PluginDetail => Action::SetPluginDetail(None),
    }
}

/// Keep display names in the shell layer. The core crumb model intentionally
/// emits the stable provider id so virtual paths remain display-independent.
fn cloud_crumb_label(label: String, path: &Path) -> String {
    if let Some((provider, remote)) = cloud_source(path) {
        if remote.is_empty() && label == provider {
            return crate::cloud::path::provider_name(&provider).to_owned();
        }
    }
    label
}

/// 箭头下拉的内容：目录段列出该层子目录（带文件/文件夹图标），
/// 设置段列出全部分区，插件段列出两个子页。
fn crumb_choices(spec: &CrumbSpec, show_hidden: bool,
                 show_system: bool) -> Vec<CrumbChoice> {
    match &spec.target {
        CrumbTarget::Section(_) => SETTINGS_SECTIONS.iter().enumerate()
            .map(|(i, (label, icon, _))| CrumbChoice {
                label: (*label).to_owned(), target: CrumbTarget::Section(i),
                icon: CrumbIcon::Mono(*icon),
            }).collect(),
        CrumbTarget::SubPage(_) => vec![
            CrumbChoice { label: "已安装".into(), target: CrumbTarget::SubPage(0),
                          icon: CrumbIcon::Mono(MonoIcon::Puzzle) },
            CrumbChoice { label: "插件市场".into(), target: CrumbTarget::SubPage(1),
                          icon: CrumbIcon::Mono(MonoIcon::Apps) },
        ],
        CrumbTarget::PluginDetail => Vec::new(),
        CrumbTarget::Path(p) => {
            // 云盘没有本地目录项；异步列表结果属于当前页，不属于全局 crumbs 缓存。
            if crate::cloud::path::cloud_namespace_candidate(p) {
                return Vec::new();
            }
            // 「此电脑」是虚拟路径，没有 read_dir；下拉应列出本地磁盘。
            if is_this_pc(p) {
                // 面包屑下拉只在展开时算一次，但仍不能同步枚举：断开的网络盘
                // 会让 is_dir() 阻塞。读后台快照即可，缺一两个盘下次展开就有。
                return crate::devices::list_drives_cached(|| {}).into_iter().map(|e| {
                    let icon = CrumbIcon::Color(crate::devices::classify(&e.path).icon());
                    CrumbChoice {
                        label: e.name,
                        target: CrumbTarget::Path(e.path),
                        icon,
                    }
                }).collect();
            }
            let mut out = Vec::new();
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten().take(400) {
                    let path = e.path();
                    let name = e.file_name().to_string_lossy().into_owned();
                    // 紧跟资源管理器的显示规则：点开头 / Windows 隐藏属性
                    // 归「显示隐藏的项目」，系统属性归「显示系统文件」。
                    // 两个开关都没勾时，下拉里不应该冒出这些目录。
                    let (win_hidden, win_system) =
                        crate::native_drag::file_flags(&path);
                    if !show_hidden && (name.starts_with('.') || win_hidden) { continue; }
                    if !show_system && win_system { continue; }
                    let is_dir = path.is_dir();
                    // 目录栏下拉只列文件夹；文件不出现在层级导航里。
                    if !is_dir { continue; }
                    out.push(CrumbChoice {
                        label: name,
                        target: CrumbTarget::Path(path),
                        icon: if is_dir { CrumbIcon::Color(ColorIcon::Folder) }
                              else { CrumbIcon::Color(ColorIcon::Document) },
                    });
                }
            }
            // 文件夹在前、名称不区分大小写排序，和资源管理器一致。
            out.sort_by(|a, b| {
                let ad = matches!(a.icon, CrumbIcon::Color(ColorIcon::Folder));
                let bd = matches!(b.icon, CrumbIcon::Color(ColorIcon::Folder));
                bd.cmp(&ad).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            });
            out
        }
    }
}

// ---------------------------------------------------------------------------
// shared drag primitives (real sashes + the layout editor)
// ---------------------------------------------------------------------------

/// Horizontal sash drag. `sign` is +1 for a pane docked on the left (it grows
/// rightward) and -1 for a pane docked on the right.
/// The press origin and the base width are captured once, so emitting a new
/// width on every drag frame never accumulates rounding drift.
fn sash_width(d: &mut Draw, r: Rect, tag: u8, width: f32, sign: f32) -> Option<f32> {
    let (down, rel, pos) = d.ctx.input(|i| (
        i.pointer.primary_down(),
        i.pointer.primary_released(),
        i.pointer.latest_pos(),
    ));
    if d.press.layout_drag.map(|g| g.tag) != Some(tag) && down {
        if let (Some(o), Some(p)) = (d.press.primary_origin, pos) {
            if r.contains(o) && p.distance(o) > 3.0 {
                d.press.layout_drag = Some(LayoutDrag { tag, ox: o.x, oy: o.y, base: width });
            }
        }
    }
    let g = d.press.layout_drag.filter(|g| g.tag == tag)?;
    let p = pos?;
    if down { return Some(g.base + (p.x - g.ox) * sign); }
    if rel {
        d.press.layout_drag = None;
        // The releasing click must not land on whatever is under the pointer.
        d.press.tab_drag_consumed = true;
        return Some(g.base + (p.x - g.ox) * sign);
    }
    None
}

/// Displacement of a press that started inside `r`; the third flag marks the
/// release frame. Used for reorder drags in the layout editor.
fn drag_origin(d: &mut Draw, r: Rect) -> Option<(f32, f32, bool)> {
    let o = d.press.primary_origin?;
    if !r.contains(o) { return None; }
    let (down, rel, pos) = d.ctx.input(|i| (
        i.pointer.primary_down(),
        i.pointer.primary_released(),
        i.pointer.latest_pos(),
    ));
    let p = pos?;
    let dx = p.x - o.x;
    let dy = p.y - o.y;
    if down { return Some((dx, dy, false)); }
    if rel {
        if dx.abs() > 4.0 || dy.abs() > 4.0 { d.press.tab_drag_consumed = true; }
        return Some((dx, dy, true));
    }
    None
}

/// 索引页两个「一次性操作」的进行中 / 结果状态（App 每帧给出只读快照）。
///
/// 清空索引与添加索引范围都改成了 **UI 只发起、工作线程完成、每帧轮询结果**，
/// 所以界面需要一个「进行中 + 已用时长 + 最近一次提示」的小状态机，用来画
/// 「正在清空…」（扫光条）与「等待选择…」（三点跳动），以及不阻塞的页内提示。
#[derive(Clone, Default)]
pub struct IndexOps {
    /// 清空索引进行中：按钮文案换成「正在清空…」，并在按钮条下方走扫光。
    pub clearing: bool,
    /// 已进行的秒数（扫光条按 `ctx` 时间走，这里只给文案节奏用）。
    pub clearing_secs: f32,
    /// 正在等选择器返回：按钮文案换成「等待选择…」+ 三点跳动。
    pub picking: bool,
    pub picking_secs: f32,
    /// 等的是文件夹（true）还是单个文件（false），只影响文案。
    pub picking_folder: bool,
    /// 最近一次操作的页内提示：(文案, 已过秒数, 是否成功)。4 秒后淡出。
    pub notice: Option<(String, f32, bool)>,
}

/// 另两处非阻塞选择器（打开方式浏览 / 自定义背景）的进行中与提示快照。
///
/// 这两处旧实现都是 UI 线程同步等选择器子进程（主窗口「(未响应)」），现在和
/// 索引页一样：App 只发起、工作线程等结果、每帧轮询。UI 侧因此只需要一个
/// 「在等 / 等了多久 / 上一次结果」的只读快照，画在**各自的**面板里：
///   * 打开方式：对话框「浏览」那一行；
///   * 自定义背景：设置 > 外观卡片里的提示行。
/// 两路互相独立，谁的提示就画在自己那块，不会串到对方的位置上。
#[derive(Clone, Default)]
pub struct PickUi {
    /// 打开方式：正在等选择器。
    pub openwith_picking: bool,
    /// 打开方式：已等待秒数（驱动三点 / 呼吸点的节奏）。
    pub openwith_secs: f32,
    /// 打开方式：最近一次结果提示：(文案, 已过秒数, 是否成功)。4 秒后淡出。
    pub openwith_notice: Option<(String, f32, bool)>,
    /// 自定义背景：正在等选择器。
    pub background_picking: bool,
    /// 自定义背景：已等待秒数。
    pub background_secs: f32,
    /// 自定义背景：最近一次结果提示：(文案, 已过秒数, 是否成功)。
    pub background_notice: Option<(String, f32, bool)>,
}

pub struct Draw<'a> {
    pub ctx: &'a Context,
    /// Per-frame palette with the chosen material already applied.
    pub theme: Theme,
    /// Untinted palette, needed to blend material layers correctly.
    pub base_theme: Theme,
    /// Precomputed backdrop textures (wallpaper blur, noise, custom image /
    /// video frame). Shared, read-only during paint.
    pub backdrop: &'a Backdrop,
    pub backdrop_conf: BackdropConf,
    pub icons: &'a mut ColorIconCache,
    pub mono_icons: &'a mut MonoIconCache,
    pub previews: &'a mut PreviewCache,
    pub thumbs: &'a mut ThumbCache,
    /// 属性窗口专用缩略图缓存（与列表分离，避免不同尺寸请求互相失效）。
    pub prop_thumbs: &'a mut ThumbCache,
    /// 按键预览的遮罩层内容（None = 关闭）。由 App 持有，UI 只负责画。
    pub preview: &'a mut Option<PreviewState>,
    /// 设置页正在「按下要用的键」的捕获状态。
    pub preview_capture: bool,
    /// 当前窗口有几个窗格（分屏时才在窗格角落画「交换 / 关闭」）。
    pub leaf_count: usize,
    /// 正在绘制的窗格 id：列宽/列位动画的 key 必须按窗格分开，
    /// 否则两栏共用同一组 key，右边的列会画到左边那套坐标上。
    pub pane_anim_salt: u64,
    /// 本窗格这一帧的列几何：表头和数据行共用同一份，杜绝两边各算一次导致
    /// 名称列与表头错开（截图里图标/名字探头到表头左边）。
    pub pane_cells: Vec<ColumnCell>,
    /// 「完全接管 → 注入应用」的扫描结果：目录 + 会弹文件框的组件名。
    pub inject_scan: &'a Vec<(std::path::PathBuf, Vec<String>)>,
    pub inject_labels: &'a Vec<&'static str>,
    /// 悬停预览：命中项 + 悬停计时，由列表逐帧写入，遮罩层统一绘制。
    pub hover_preview: Option<(Entry, Rect)>,
    pub menu: MenuState,
    pub menu_rect: Option<Rect>,
    /// Immutable snapshot of the closing menu, published by App. The UI never
    /// invents or re-arms this state; it only paints it.
    pub menu_exit: Option<(MenuId, Pos2)>,
    /// Fade progress for that snapshot (1 -> 0), computed by App from one
    /// Instant so every element of the ghost shares exactly the same alpha.
    /// 1.0 on the closing frame, so it is continuous with the live menu.
    pub menu_exit_alpha: f32,
    /// A dismissal detected during draw asks App to stamp the fade once.
    pub menu_exit_request: Option<(MenuId, Pos2, Instant)>,
    /// True only while painting the closing ghost. Inner hover/stagger
    /// animations and tooltips are skipped so the ghost is a frozen image
    /// and can never request an extra repaint or pop back into view.
    pub ghost: bool,
    /// True ONLY while `draw_menus` is painting the live menu layer. A modal
    /// popup must swallow the pointer release that dismisses it; otherwise
    /// the same release is also seen by the widget underneath, which can
    /// immediately re-open a menu (the classic "one more flash").
    pub menu_layer: bool,
    /// Set by `close_menu`: the release that dismissed a popup must not be
    /// consumed by any other widget later in the same frame. `released()`
    /// reads raw input, so without this a single click can close a menu and
    /// immediately re-open one from the layer underneath.
    pub clicks_blocked: bool,
    /// Cascading submenu (opened by hovering a parent row) and its screen rect.
    pub submenu: MenuState,
    pub submenu_rect: Option<Rect>,
    /// 右侧「添加类型」面板的矩形（上一帧）。判定「点菜单外关闭」时要把它
    /// 算进菜单内部，否则点这个面板会把整张菜单关掉。
    pub picker_rect: Option<Rect>,
    /// 子菜单是否被「点击固定」。悬停展开只是临时状态：指针离开卡片就收起；
    /// 只有点了带子菜单的那一行才固定，固定后要等点击外部或别的项才关闭。
    pub submenu_pinned: bool,
    /// Transient per-frame hover reports, consumed by `draw_menus`.
    /// `true` 表示这次请求来自点击（固定展开），`false` 来自悬停。
    pub submenu_request: Option<(MenuId, Pos2, bool)>,
    pub submenu_close: bool,
    /// 右键时抓取的 Windows Shell 菜单快照。UI 在右键弹出的那一帧调用
    /// `rebuild` 查询一次，其余帧只读；App 持有 COM 对象直到下次查询。
    pub shell_menu: &'a mut crate::shellmenu::ShellMenuState,
    /// 「新建」菜单的条目（顺序 / 自定义名 / 增删）。只读；改动一律走编辑器。
    pub new_menu: &'a [crate::newitem::MenuEntry],
    /// 「新建」按钮主区点一下要建的类型；None = 建空白文件。
    pub default_new: Option<String>,
    /// 菜单编辑器会话。None = 关闭。打开期间由 Draw 直接改 `items`。
    pub new_menu_editor: Option<&'a mut crate::app::NewMenuEditor>,
    pub address: String,
    pub address_editing: bool,
    pub search: String,
    /// 搜索框是否处于「全盘索引」模式。
    pub index_mode: bool,
    /// 插件 DLL 的索引状态 JSON（App 节流刷新，UI 只读）。
    pub index_status: String,
    /// 索引 ABI 是否可用（旧组件缺失时隐藏入口）。
    pub index_available: bool,
    /// 索引插件是否处于启用态（禁用 / 卸载后按钮置灰）。
    pub index_enabled: bool,
    /// 每个标签（栏位）**各自当前目录**的子项索引统计：标签 id → 快照。
    ///
    /// 为什么是「按标签」而不是一张表：分屏时两栏是两个不同目录，只放一张
    /// 「活动标签」的表会让另一栏的行拿自己目录的名字去查对面的表 —— 名字撞上
    /// 就画错位的霓虹条，撞不上就把有索引的文件画成「未收录」。列表绘制时一律
    /// 用栏位自己的 `tab.id` 取（见 `pane_index_of`）。
    ///
    /// **空表不等于没有快照**：首次建库时插件返回的就是空表，那时靠
    /// `missing_state == 1` 给每行画扫光。真正「拿不到索引」只在该标签不在
    /// 这张表里（虚拟页 / 索引未启用）时发生，那时整列退回旧的纯文件大小条。
    pub index_by_tab: &'a HashMap<u64, crate::app::IndexPaneStats>,
    /// 状态栏的「这个目录条目太多，索引状态只覆盖前 N 项」提示（空串 = 不显示）。
    /// 由 App 按**当前可见目录**的 `truncated` 填，非阻塞、只是说明。
    pub index_trunc_note: &'a str,
    /// 上面那句提示这一帧是否仍然成立（`anim::fade` 的目标：成立淡入、
    /// 取消淡出）。文本会比这个标志多留一会儿，否则淡出画不出来。
    pub index_trunc_fresh: bool,
    /// 索引页两个一次性操作（清空索引 / 添加索引范围）的进行中状态与结果提示。
    /// 两者都在后台线程里做，UI 只按这份快照画「正在清空…」「等待选择…」。
    pub index_ops: IndexOps,
    /// 打开方式 / 自定义背景两处非阻塞选择器（等待中 + 页内提示）。
    pub pick_ui: PickUi,
    pub cfg: UiConfig,
    pub dir_columns: &'a HashMap<PathBuf, ColumnConfig>,
    /// Effective layout for the pane currently being drawn.
    pub active_columns: ColumnConfig,
    pub active_leaf: u64,
    pub clipboard: &'a Clipboard,
    pub ops: &'a OpQueue,
    pub nav: &'a [(ColorIcon, String, PathBuf)],
    pub rename: Option<(u64, usize, String, bool)>,
    /// Exact path the inline rename editor belongs to.
    pub rename_path: Option<PathBuf>,
    /// Full failure record for the independent feedback viewport.
    pub rename_error: Option<RenameFailure>,
    /// Files pinned at the bottom of the navigation pane.
    pub staging: &'a [PathBuf],
    /// 导航窗格「收藏」：文件与文件夹混排，顺序即显示顺序。
    pub favorites: &'a [PathBuf],
    pub stage_panel_open: bool,
    pub actions: Vec<Action>,
    pub maximized: bool,
    pub settings_section: usize,
    /// 插件页当前子页（0 已安装 / 1 插件市场），由地址栏面包屑共用。
    pub plugin_subpage: usize,
    /// 当前打开的插件整页设置 id。
    pub plugin_detail: Option<String>,
    /// zenfile.recovery 插件面板的只读快照（扫描结果由 App 持有）。
    pub recovery: &'a crate::app::RecoveryUi,
    /// 后台文件操作最大并发路数。
    pub max_concurrency: usize,
    /// 文件操作默认策略 / 自定义线程数 / 当前安全线程上限。
    pub copy_policy: zenfile_core::model::CopyPolicy,
    pub copy_threads: usize,
    pub thread_limit: usize,
    /// 压缩包虚拟页当前是否递归平铺。
    pub archive_flat: bool,
    /// --pick 文件选择器模式。
    pub picker_mode: bool,
    /// 系统集成（HKCU Shell 接管）设置与运行时状态。
    pub shell_mask: u32,
    pub shell_assoc: u32,
    pub shell_icons: u8,
    pub shell_applied: u32,
    pub shell_feedback: Option<(bool, String)>,
    /// 「接管文件夹打开」的实现路径（0 关闭 / 1 默认动词 / 2 open 动词 /
    /// 3 代理监视）。设置页下拉直接编辑它。
    pub folder_open_mode: u8,
    /// 有未应用的系统集成改动。
    pub shell_pending: bool,
    /// 内置文档阅读器的解码结果与视图设置。
    pub reader_doc: Option<crate::app::ReaderDoc>,
    pub reader_view: u8,
    pub reader_font: f32,
    pub reader_enc: String,
    pub reader_enc_list: Vec<crate::loader::ReaderEncoding>,
    /// 编辑缓冲（可变引用，避免每帧克隆整篇文档）。
    pub reader_edit: &'a mut Option<crate::app::ReaderEdit>,
    /// 「插入本地图片」选择器展开状态。
    pub reader_image_picker: bool,
    /// 功能区当前标签页。
    pub reader_tab: u8,
    /// 排版视图原地编辑草稿（可变引用）。
    pub reader_inline: &'a mut Option<(usize, usize, String, bool)>,
    /// 最近一次导出反馈。
    pub reader_export_status: Option<(bool, String)>,
    /// 本地图片纹理缓存（可变引用）。
    pub reader_images: &'a mut HashMap<PathBuf, Option<(TextureHandle, u32, u32)>>,
    /// 已卸载（可恢复）的插件 id。
    pub plugin_uninstalled: Vec<String>,
    /// 主窗口内「打开方式」对话框快照。
    pub open_with: Option<crate::openwith::Dialog>,
    /// Cloud account dialog and its secret-bearing transient fields.
    pub cloud_ui: &'a mut crate::cloud::ui::CloudUiState,
    /// Background-loaded account display cache; draw never touches DPAPI.
    pub cloud_accounts: &'a HashMap<String, crate::cloud::ui::CloudAccountState>,
    /// 当前打开的主窗口内确认弹窗（清空回收站）。
    pub confirm: Option<crate::app::ConfirmKind>,
    /// 属性窗口内「文件安全检验」弹窗状态（可编辑输入框需要可变借用）。
    pub verify: &'a mut Option<crate::app::VerifyState>,
    /// 文件选择接管常驻进程的当前配置（设置页子开关）。
    pub pick_cfg: crate::pickagent::AgentConfig,
    /// 自绘校验文件选择器快照（替代系统 Open 对话框）。
    pub picker: Option<crate::app::FilePickerState>,
    /// 用户隐藏的进度窗口 id。
    pub hidden_op_windows: HashSet<u64>,
    /// 地址栏下拉是否显示带系统属性的文件夹。
    pub show_system: bool,
    /// 每个面包屑箭头 / 省略号对应的下拉目录，地址栏每帧重建，
    /// 菜单层在本帧稍后读取。
    pub crumb_dropdowns: Vec<Vec<CrumbChoice>>,
    /// Shared command table, used for live menu hints and the settings page.
    pub shortcuts: &'a Shortcuts,
    /// Command index recording a new chord, if any.
    pub shortcut_capture: Option<usize>,
    pub shortcut_error: &'a str,
    pub press: &'a mut PressState,
    /// 插件扩展点注册表（只读）。
    pub plugins: &'a zenfile_core::plugins::PluginRegistry,
    /// AI 助手插件的宿主状态（面板开关、消息、请求）。
    pub ai: &'a mut crate::ai::AiState,
    /// 主窗口 HWND：AI 浮窗做成它的从属窗口，几何查询也直接用它。
    pub hwnd: isize,
    /// 插件页最近一次操作反馈。
    pub archive_status: Option<(bool, String)>,
    pub marquee_active: bool,
    pub focus_search: bool,
    pub focus_address: bool,
    /// 菜单层现在是独立的 OS viewport：它的指针/按键事件落在自己的
    /// `Context` 上，根窗口 Context 收不到。绘制菜单时把这个槽设成菜单
    /// viewport 的 Context，`released()` 等 raw-input 判定改读它。Context
    /// 是 Arc 包装，Clone 很廉价，也不会带来跨 viewport 的状态同步。
    pub input_override: Option<Context>,
    /// 当前正在绘制的菜单窗口锚点（主窗口客户区坐标）。窗口局部坐标 =
    /// 客户区坐标 - 该锚点，`menu_rect` / `ShowMenu` 的位置都要换算回来。
    pub menu_origin: Pos2,
    /// Alpha applied to popup colours during open/close animations.
    pub menu_alpha: f32,
    /// True while replaying a fading-out popup: interactions are ignored.
    pub inert: bool,
    /// 右键拖拽分屏在「起点不在任何行上」时的目标：当前窗格正在看的路径。
    /// 由 `draw_leaf` 每帧按窗格路径设置（虚拟页也返回自身）。
    pub fallback_split_target: Option<PathBuf>,
    /// Advanced-search popup visibility. Menus disappear in one piece: a
    /// fading outline made the icons vanish before the frame did.
    pub search_panel: bool,
    /// Startup restore mode for the settings page.
    pub startup_mode: u8,
    /// Paths offered by the "restore session?" prompt.
    pub ask_restore: Vec<String>,
    /// Snapshot for the self-drawn Properties windows (one per open target).
    pub properties: Vec<PropertiesView>,
    /// 当前打开的格式化向导快照。
    pub format_view: Option<crate::app::FormatView>,
    /// 每个空间占用分析窗口的快照。
    pub space: Vec<crate::app::SpaceView>,
    /// Self-drawn file-operation window visibility.
    pub operations_open: bool,
    /// Screen position captured when the transfer viewport opened.
    pub ops_pos: Option<[f32; 2]>,
    /// Tokens that change whenever a popup opens, so entrances restart.
    pub menu_seq: u64,
    pub sub_seq: u64,
    /// 右键菜单自定义（各菜单顺序 + 显隐）。只读快照，渲染按它决定画哪些项。
    pub menu_cfg: crate::contextmenu::MenuCustom,
}

// ---------------------------------------------------------------------------
// primitives
// ---------------------------------------------------------------------------

impl Draw<'_> {
    /// 主窗口外框（物理像素）。有 HWND 就直接 `GetWindowRect`，不走
    /// `tray::window_rect()` 那套「按 PID 枚举全部顶层窗口找根窗口」，
    /// 后者每帧调用等于把 CPU 白送给 EnumWindows。
    pub fn hwnd_direct_rect(&self) -> Option<[i32; 4]> {
        crate::tray::rect_of(self.hwnd)
    }
}

fn emit(d: &mut Draw, a: Action) {
    if d.inert { return; }
    // 「编辑菜单」把当前这张新建菜单就地切成编辑态，菜单必须留着；同理
    // 「完成」只是退出编辑态回到类型面板，也不该关菜单。这两个动作既不能
    // 触发 close_menu，也不能清掉 submenu（右键菜单里的「新建」是子菜单，
    // 清了整张菜单就消失了）。列勾选、新建菜单里拖动排序都是「就地改」，
    // 关掉菜单等于把用户正在摆的东西收走。
    let in_place = matches!(a,
        Action::EditNewMenu | Action::CloseNewMenuEditor | Action::ToggleColumn(_)
        // 设默认是「就地改一个标记」，菜单必须留着——关掉再让用户点开
        // 才能看到星标，等于把这次操作藏起来了。
        | Action::MoveNewMenuEntry { .. } | Action::SetDefaultNew { .. });
    if !in_place && !matches!(a, Action::ShowMenu { .. }) {
        close_menu(d);
    }
    if !in_place {
        d.submenu = None;
        d.submenu_request = None;
    }
    d.actions.push(a);
}

/// THE single UI-side path that dismisses a menu. It only leaves ONE request
/// for App to stamp the fade; it publishes NO drawable ghost layer. The frame
/// on which it is called is still painted as the LIVE menu (see `draw_menus`),
/// so the fade begins without a blank gap. There is deliberately no other
/// `d.menu = None` assignment in the shell.
fn close_menu(d: &mut Draw) {
    if let Some((menu, pos)) = d.menu.take() {
        if d.menu_exit_request.is_none() {
            d.menu_exit_request = Some((menu, pos, Instant::now()));
        }
    }
    d.menu = None;
    d.menu_rect = None;
    d.submenu = None;
    d.submenu_rect = None;
    // 关掉之后这张菜单的按钮锚点就作废了：留着会让下一次右键菜单（没有锚点）
    // 误按「贴按钮」的规则落位。
    clear_menu_anchor(d);
    // The dismissing pointer release belongs to the menu only. Nothing else
    // in this frame (row underneath, tray popup, search panel, ...) may act
    // on it, otherwise a closed menu can be re-opened one frame later.
    d.clicks_blocked = true;
}

/// 传给 `menu_scroll_body` 的高度提示：新建菜单的卡片额外高度**不算内容高**，
/// 否则明明装得下也会被判成超长、退场时整张卡变成滚动式。
fn menu_content_hint(d: &Draw, menu: MenuId) -> f32 {
    if matches!(menu, MenuId::NewItem | MenuId::SubNew) {
        return new_menu_wanted_h(d) + POPUP_MARGIN * 2.0;
    }
    menu_height_hint(d, menu)
}

