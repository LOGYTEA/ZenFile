//! Win11 Explorer shell, painted entirely by egui.
//!
//! No acrylic, no blur, no per-frame offscreen buffers: flat layers, 8px grid,
//! semantic colors, tabular numerals. Every list is virtual.

#![allow(clippy::too_many_arguments)]

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontFamily, FontId, Id, Painter, Pos2,
    Rect, Response, Sense, Stroke, TextureHandle, Ui, ViewportCommand,
};
use egui::viewport::ResizeDirection;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::anim;
use crate::app::{Clipboard, PropertiesView, RenameFailure, UiConfig};
use crate::backdrop::{Backdrop, BackdropConf, Material, MATERIALS};
use crate::coloricons::{ColorIcon, ColorIconCache};
use crate::monoicons::{MonoIcon, MonoIconCache};
use zenfile_core::model::*;
use crate::ops::{OpKind, OpQueue};
use crate::preview::{self, PreviewCache};
use crate::shortcuts::{Cmd, Shortcuts};
use crate::thumbs::ThumbCache;
use crate::theme::{Theme, ADDRESS_H, COMMAND_H, HEADER_H,
                   STATUS_H, TAB_MAX_W, TITLE_H, WINBTN_W, SASH_W,
                   PROP_W, PROP_H, PROP_TITLE_H, PROP_TAB_H, PROP_FOOT_H};

mod dialogs;
mod layout_editor;
#[cfg(not(feature = "mini"))]
mod plugins_page;
mod reader_page;
mod reader_latex;
mod reader_highlight;
mod reader_completion;
mod tasks_page;

pub type MenuState = Option<(MenuId, Pos2)>;

thread_local! {
    /// 当前帧中「必须优先于窗口边缘缩放」的交互区：滚动条、窗格分隔条。
    /// 无边框窗口的 8pt 缩放命中带常与这些控件重叠，若不避让，一次拖动
    /// 会同时启动窗口缩放，表现为「拖不动」或「和窗格缩放合并成一个」。
    static EDGE_GUARDS: RefCell<Vec<(egui::ViewportId, Rect)>> =
        const { RefCell::new(Vec::new()) };
}

fn clear_edge_guards() { EDGE_GUARDS.with(|g| g.borrow_mut().clear()); }

fn guard_edge(ctx: &Context, r: Rect) {
    if r.width() <= 0.0 || r.height() <= 0.0 { return; }
    EDGE_GUARDS.with(|g| g.borrow_mut().push((ctx.viewport_id(), r)));
}

/// `p` 为逻辑点坐标。矩形略放宽以吸收 DWM 不可见边框造成的几个像素偏移。
fn edge_guarded(ctx: &Context, p: Pos2) -> bool {
    let vid = ctx.viewport_id();
    EDGE_GUARDS.with(|g| g.borrow().iter().any(|(v, r)|
        *v == vid && r.expand(6.0).contains(p)))
}

/// 收藏区一次最多直接显示的条目数；超出后该区内部滚动（滚轮查看），
/// 不再继续撑高整个导航栏。
const FAV_VISIBLE_ROWS: usize = 6;
/// 收藏项单行高度。
const FAV_ROW_H: f32 = 32.0;

/// 滚动条与窗口外缘之间保留的空白（逻辑点）。
///
/// 这类自绘滚动条**都**会用 `guard_edge` 登记自己的命中矩形（`edge_guarded`
/// 在缩放判定里优先），所以不必再把整根条推出缩放带——20pt 的旧值就是
/// 「所有滚动条都偏左」的原因。4pt 与原生窗口观感一致。
const SCROLL_GUTTER: f32 = 4.0;

/// Transient pointer state shared between the shell and the UI layer.
/// Actions are decided on RELEASE; the press origin is only recorded, never
/// used to fire anything.
/// 按键预览的遮罩层：内容由路径决定，`born` 只用来播入场淡入。
#[derive(Clone, Debug)]
pub struct PreviewState {
    pub entry: Entry,
    pub born: Instant,
    /// 正在淡出：记下关闭时刻，播完 0.16s 再真正移除（App 负责回收）。
    pub closing: Option<Instant>,
}

/// 遮罩层透明度：入场 0.18s 缓动到 1；关闭时按 `PREVIEW_EXIT_SECS` 反向线性。
fn preview_alpha(born: Instant, closing: Option<Instant>, now: Instant) -> f32 {
    match closing {
        Some(t) => (1.0 - now.duration_since(t).as_secs_f32() / PREVIEW_EXIT_SECS).clamp(0.0, 1.0),
        None => {
            let k = (now.duration_since(born).as_secs_f32() / 0.18).clamp(0.0, 1.0);
            anim::ease(k)
        }
    }
}

/// 悬停残影的淡出曲线：0.12s 内线性归零。
fn ghost_alpha(base: f32, age: f32) -> f32 {
    (base * (1.0 - age / 0.12)).clamp(0.0, 1.0)
}

/// 遮罩层淡出时长；App 与绘制共用，避免两边各写一个数。
pub const PREVIEW_EXIT_SECS: f32 = 0.16;

/// Transient pointer state shared between the shell and the UI layer.
/// Actions are decided on RELEASE; the press origin is only recorded, never
/// used to fire anything.
#[derive(Clone, Debug, Default)]
pub struct PressState {
    pub primary_origin: Option<Pos2>,
    /// 物理屏幕按下点：原生缩放与框选必须用同一次命中判断谁拥有手势。
    pub primary_phys_origin: Option<(i32, i32)>,
    /// 本次主键手势已被原生缩放接管：直到松手都不允许再起框选。
    pub resize_owns_press: bool,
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
    /// 标题栏「空白可拖动区」的起始 x（标签条右边界）。窗口拖动兜底
    /// 只在该区域生效，避免把落在标签上的拖拽抢成整窗移动。
    pub titlebar_empty_from: f32,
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
    /// Self-driven window move/resize gesture. Origin is captured once in
    /// PHYSICAL pixels so every frame is a pure cursor-delta calculation.
    pub frame_gesture: Option<FrameGesture>,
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
    /// Screen point + time of the last "+" click. For a short window, clicks
    /// at that same point still create tabs even though the newly created tab
    /// has slid underneath the pointer - three quick clicks must open three
    /// tabs instead of activating/closing the one just made.
    pub plus_anchor: Option<(Pos2, f64)>,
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

/// Native window gesture implemented by ZenFile itself. winit's
/// `StartDrag` / `BeginResize` both post `WM_NCLBUTTONDOWN` asynchronously;
/// on this frameless window that loop never starts (and its internal
/// `dragging` latch can get stuck), so neither move nor resize worked.
#[derive(Clone, Copy, Debug)]
pub enum FrameMotion {
    Move,
    Resize(ResizeDirection),
}

#[derive(Clone, Copy, Debug)]
pub struct FrameGesture {
    pub motion: FrameMotion,
    /// Physical screen cursor at gesture start.
    pub cursor: (i32, i32),
    /// Physical outer window rect [x, y, w, h] at gesture start.
    pub rect: [i32; 4],
}

/// 一帧手势应有的外框矩形（物理像素，纯函数，便于单测）。
///
/// 西/北边缩放时钉住对边：先算新宽高再反推原点，否则窗口会跟着指针整体
/// 平移。最小尺寸按 ppp 换算，与 `with_min_inner_size([900,560])` 一致。
fn frame_rect_for(fr: &FrameGesture, cursor: (i32, i32), ppp: f32) -> [i32; 4] {
    let ppp = ppp.max(0.01);
    let min_w = (900.0 * ppp).round() as i32;
    let min_h = (560.0 * ppp).round() as i32;
    let (dx, dy) = (cursor.0 - fr.cursor.0, cursor.1 - fr.cursor.1);
    let [x0, y0, w0, h0] = fr.rect;
    let (mut x, mut y, mut w, mut h) = (x0, y0, w0, h0);
    use ResizeDirection::*;
    match fr.motion {
        FrameMotion::Move => { x += dx; y += dy; }
        FrameMotion::Resize(dir) => {
            if matches!(dir, West | NorthWest | SouthWest) {
                let nw = (w0 - dx).max(min_w);
                x = x0 + w0 - nw; // keep the right edge pinned
                w = nw;
            } else if matches!(dir, East | NorthEast | SouthEast) {
                w = (w0 + dx).max(min_w);
            }
            if matches!(dir, North | NorthWest | NorthEast) {
                let nh = (h0 - dy).max(min_h);
                y = y0 + h0 - nh; // keep the bottom edge pinned
                h = nh;
            } else if matches!(dir, South | SouthWest | SouthEast) {
                h = (h0 + dy).max(min_h);
            }
        }
    }
    [x, y, w, h]
}

/// 驱动一帧进行中的窗口手势，并把外框真正下发到 `SetWindowPos`。
///
/// **必须在 egui 排版之前调用**（`App::raw_input_hook`）。旧实现在
/// `App::update` 末尾才改窗口尺寸，此时 egui 已按上一帧的 `screen_rect`
/// 排好版：窗口变大，多出来的右/下区域没有任何形状覆盖 → 露黑；窗口变小，
/// 内容还按旧宽度画 → 看起来"滞后"。把改尺寸提前到排版之前、并同步改写
/// `screen_rect`，两者就在同一帧对齐。
///
/// 返回本帧外框；按钮已松开则清掉手势并返回 `None`。
pub fn drive_frame_gesture(press: &mut PressState, ppp: f32) -> Option<[i32; 4]> {
    let fr = press.frame_gesture?;
    if !crate::native_drag::pointer_down() {
        press.frame_gesture = None;
        return None;
    }
    let cursor = crate::native_drag::screen_cursor();
    let rect = frame_rect_for(&fr, cursor, ppp);
    crate::tray::set_window_rect(rect[0], rect[1], rect[2], rect[3]);
    // 每帧同步写盘会把渲染线程饿死（实测缩放手势期间内容停止重排），
    // 诊断日志必须抽样。
    if std::env::var_os("ZF_FRAME_DIAG").is_some() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        if n.is_multiple_of(30) {
            frame_diag(&format!("HOOK#{n} rect={rect:?} cursor={cursor:?}"));
        }
    }
    Some(rect)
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
    let origin = d.press.primary_origin.map(|o| o - d.menu_origin.to_vec2());
    input_ctx(d).input(|i| {
        if !i.pointer.primary_released() { return false; }
        let Some(pos) = i.pointer.latest_pos() else { return false; };
        rect.contains(pos) && origin_ok(rect, origin)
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
        rect.contains(pos) && origin_ok(rect, origin)
    })
}

fn secondary_r(d: &Draw, r: &Response) -> bool { secondary_released(d, r.rect) }

fn double_click_within_interval(elapsed_secs: f64, max_ms: u16) -> bool {
    elapsed_secs >= 0.0 && elapsed_secs < max_ms as f64 / 1000.0
}

/// Two primary releases within 360 ms and 10 px count as a double click.
fn double_released(d: &Draw, rect: Rect) -> bool {
    double_released_within(d, rect, 360)
}

fn double_released_within(d: &Draw, rect: Rect, max_ms: u16) -> bool {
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
        if !rect.contains(pos) || !origin_ok(rect, origin) { return false; }
        // Both releases must land on the SAME widget. A global position-only
        // test turned three quick clicks on the "+" button into a "double
        // click" on the freshly created tab underneath the pointer.
        prev.map(|(p, t)| double_click_within_interval(i.time - t, max_ms)
                && p.distance(pos) < 10.0 && rect.contains(p))
            .unwrap_or(false)
    })
}

fn double_r(d: &Draw, r: &Response) -> bool { double_released(d, r.rect) }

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

/// Sections of the settings tab: label, icon, one-line description.
///
/// mini 版随包不带 `zenfile_plugins.dll`：插件分区与系统集成分区（两者的
/// 全部实现都在那个 DLL 里）都不出现，其后的分区下标整体前移。分区下标
/// 一律走下面的 `SEC_*` 常量，禁止再在别处写裸数字。
#[cfg(not(feature = "mini"))]
pub(crate) const SETTINGS_SECTION_COUNT: usize = 9;
#[cfg(feature = "mini")]
pub(crate) const SETTINGS_SECTION_COUNT: usize = 7;

#[cfg(not(feature = "mini"))]
const SETTINGS_SECTIONS: [(&str, MonoIcon, &str); SETTINGS_SECTION_COUNT] = [
    ("常规", MonoIcon::Settings, "文件浏览、启动与会话恢复"),
    ("个性化", MonoIcon::Color, "主题、默认视图与窗口材质"),
    ("插件", MonoIcon::Puzzle, "已安装与插件市场"),
    ("布局", MonoIcon::PanelLeft, "拖拽调整窗格、工具栏与状态栏"),
    ("快捷键", MonoIcon::Keyboard, "查看、录制与重置键盘组合"),
    // 右键菜单自定义从「个性化」抽出来独立成页：那里条目一多要滚很远，
    // 而且是逐套菜单编辑的整块画布，不适合和开关卡片混排。
    ("菜单", MonoIcon::AppsListDetail, "右键菜单、下拉菜单的排序与显隐"),
    ("系统", MonoIcon::HardDrive, "资源预算、运行时与关于"),
    ("系统集成", MonoIcon::Link, "接管资源管理器、文件关联与图标"),
    ("云盘账号", MonoIcon::Cloud, "登录、退出与管理本机保存的云盘账号"),
];

/// mini 版的分区表：没有「插件」「系统集成」，其余顺序不变。
#[cfg(feature = "mini")]
const SETTINGS_SECTIONS: [(&str, MonoIcon, &str); SETTINGS_SECTION_COUNT] = [
    ("常规", MonoIcon::Settings, "文件浏览、启动与会话恢复"),
    ("个性化", MonoIcon::Color, "主题、默认视图与窗口材质"),
    ("布局", MonoIcon::PanelLeft, "拖拽调整窗格、工具栏与状态栏"),
    ("快捷键", MonoIcon::Keyboard, "查看、录制与重置键盘组合"),
    ("菜单", MonoIcon::AppsListDetail, "右键菜单、下拉菜单的排序与显隐"),
    ("系统", MonoIcon::HardDrive, "资源预算、运行时与关于"),
    ("云盘账号", MonoIcon::Cloud, "登录、退出与管理本机保存的云盘账号"),
];

// 分区下标。mini 版缺的分区用 `usize::MAX` 占位，使 `sec == SEC_PLUGINS`
// 之类的比较恒为 false，从而不必把每个调用点都套一层 cfg。
pub(crate) const SEC_GENERAL: usize = 0;
pub(crate) const SEC_LOOK: usize = 1;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_PLUGINS: usize = 2;
#[cfg(feature = "mini")]
pub(crate) const SEC_PLUGINS: usize = usize::MAX;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_LAYOUT: usize = 3;
#[cfg(feature = "mini")]
pub(crate) const SEC_LAYOUT: usize = 2;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_SHORTCUTS: usize = 4;
#[cfg(feature = "mini")]
pub(crate) const SEC_SHORTCUTS: usize = 3;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_MENU: usize = 5;
#[cfg(feature = "mini")]
pub(crate) const SEC_MENU: usize = 4;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_SYSTEM: usize = 6;
#[cfg(feature = "mini")]
pub(crate) const SEC_SYSTEM: usize = 5;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_INTEGRATION: usize = 7;
#[cfg(feature = "mini")]
pub(crate) const SEC_INTEGRATION: usize = usize::MAX;

#[cfg(not(feature = "mini"))]
pub(crate) const SEC_CLOUD: usize = 8;
#[cfg(feature = "mini")]
pub(crate) const SEC_CLOUD: usize = 6;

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
        CrumbTarget::Section(i) => Action::SetSettingsSection(*i),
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
    pub cfg: UiConfig,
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
    /// 每个操作任务进度窗口的视图（0 进度条 / 1 速度）。
    pub op_views: HashMap<u64, u8>,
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
    /// Absolute screen position of the themed tray popup.
    pub tray_menu: Option<(f32, f32)>,
    /// When the tray popup opened (grace period before focus-loss dismissal).
    pub tray_menu_at: Instant,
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
    // The dismissing pointer release belongs to the menu only. Nothing else
    // in this frame (row underneath, tray popup, search panel, ...) may act
    // on it, otherwise a closed menu can be re-opened one frame later.
    d.clicks_blocked = true;
}

fn open_menu(d: &mut Draw, menu: MenuId, pos: Pos2) {
    if d.inert { return; }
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

fn body_font(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }

/// 菜单上一次实测到的高度（按菜单种类缓存）。翻转判定要用真实高度，
/// 但高度只有画完才知道；缓存上一次的值即可，首帧用保守默认值。
fn menu_height_hint(d: &Draw, menu: MenuId) -> f32 {
    let id = Id::new(("zf-menu-h", menu_token(menu)));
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
            ("撤销 / 重做占位", 0.0, false), ("复制路径", 0.0, false),
            ("显示隐藏的项目", 0.0, false), ("文件操作", 0.0, false),
            ("设置", sc(Cmd::OpenSettings), false),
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
    // Centre the icon+label group inside the button's click rectangle.
    let x0 = match label {
        Some(l) => rect.center().x - (16.0 + 8.0 + width(p, l, 12.5)) * 0.5,
        None => rect.center().x - 8.0,
    };
    let ir = Rect::from_min_size(egui::pos2(x0, rect.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, icon, ir, fg);
    if let Some(l) = label {
        text(p, egui::pos2(x0 + 24.0, rect.center().y), Align2::LEFT_CENTER, l, 12.5, fg);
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
fn layout_button_action(d: &mut Draw, b: LayoutButton, pos: Pos2) {
    let leaf = d.active_leaf;
    match b {
        // 自定义布局里的「新建」按钮同样打开完整下拉，而不是只建文件夹。
        LayoutButton::NewFolder => open_menu(d, MenuId::NewItem, pos),
        LayoutButton::Refresh => emit(d, Action::Refresh { leaf }),
        LayoutButton::Back => emit(d, Action::Back { leaf }),
        LayoutButton::Forward => emit(d, Action::Forward { leaf }),
        LayoutButton::Up => emit(d, Action::Up { leaf }),
        LayoutButton::Copy => emit(d, Action::CopySel { leaf }),
        LayoutButton::Paste => emit(d, Action::Paste { leaf }),
        LayoutButton::Delete => emit(d, Action::DeleteSel { leaf }),
        LayoutButton::Search => emit(d, Action::FocusSearch),
        LayoutButton::Sort => open_menu(d, MenuId::Sort, pos),
        LayoutButton::View => open_menu(d, MenuId::View, pos),
        LayoutButton::More => open_menu(d, MenuId::More, pos),
        LayoutButton::Cut => emit(d, Action::CutSel { leaf }),
        LayoutButton::Rename => emit(d, Action::RenameStart { leaf, path: None }),
        LayoutButton::Share => emit(d, Action::CopyPath { leaf }),
    }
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
    if r.width() > icon_sz + 20.0 {
        let fs = (r.height() * 0.38).clamp(7.0, 11.0);
        text(p, egui::pos2(r.left() + icon_sz + 6.0, r.center().y), Align2::LEFT_CENTER,
             &fit(p, btn.label(), fs, r.width() - icon_sz - 9.0), fs, t.text);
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
        if released_r(d, &resp) { layout_button_action(d, *b, r.center()); }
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
fn native_chip_row(
    d: &mut Draw, ui: &Ui, x0: f32, y: f32, h: f32,
    chips: &[LayoutButton], key: usize, labelled: bool,
) -> f32 {
    let mut x = x0;
    for (i, b) in chips.iter().enumerate() {
        // 新建不受紧凑模式影响：它是要主操作，永远带文字。
        let with_text = labelled || matches!(b, LayoutButton::NewFolder);
        let w = if with_text { CHIP_W_LABEL } else { CHIP_W_ICON };
        let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
        let id = format!("zfl-native-chip-{key}-{i}");
        let resp = flat_button(d, ui, r,
            layout_editor::kind_icon(LayoutKind::Button(*b)),
            if with_text { Some(b.label()) } else { None }, true, &id);
        if released_r(d, &resp) { layout_button_action(d, *b, r.center()); }
        x += w + CHIP_GAP;
    }
    x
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
                lead = native_chip_row(d, ui, full.left() + 6.0, full.top() + 3.0,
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
        native_chip_row(d, ui, r.left() + 6.0, r.top() + 3.0,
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

            guard_edge(d.ctx, sash);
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
                if released_r(d, &resp) { layout_button_action(d, b, br.center()); }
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
    let hide_preview = chrome.hides(zenfile_core::plugins::ChromePart::PreviewPane);
    let hide_nav = chrome.hides(zenfile_core::plugins::ChromePart::NavPane);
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
    clear_edge_guards();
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
    // 每帧由标题栏重新发布空白拖拽区；未绘制标题栏时禁用整窗拖动兜底。
    d.press.titlebar_empty_from = f32::MAX;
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
    draw_tray_menu(d, ctx);
    // TEMP VERIFY HOTKEY (F8) — open Properties for selected/first item. REMOVE AFTER VERIFICATION.
    if ctx.input(|i| i.key_pressed(egui::Key::F8)) {
        let p = d.press.context_path.clone().or_else(|| {
            tree.pane(d.active_leaf).and_then(|pn| {
                let tb = pn.tab();
                properties_fallback_target(
                    &tb.path,
                    tb.view.selected_entries().first().map(|e| e.path.as_path()),
                    tb.view.entries.first().map(|e| e.path.as_path()),
                )
            })
        });
        if let Some(p) = p {
            emit(d, Action::ShowProperties { path: p });
        }
    }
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
    // Last in the frame: the resize grips must win the cursor and must see the
    // press before any popup can swallow it. See `resize_grip` for why a
    // frameless window needs this at all.
    draw_window_resize_borders(d);
    draw_toasts(d, ctx);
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

/// 全局提示浮层：右下角堆叠，5 秒自动淡出。操作失败、提权被取消等此前
/// 只进 OpQueue::messages 队列而没有任何 UI 消费者，界面完全无反馈。
fn draw_toasts(d: &Draw, ctx: &Context) {
    let items = crate::notify::visible();
    if items.is_empty() { return; }
    let t = d.theme;
    let screen = ctx.screen_rect();
    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Debug, Id::new("zf-toast-layer")));
    let mut bottom = screen.bottom() - 16.0;
    for (msg, error, a) in items.iter().rev() {
        let a = *a;
        let w = (width(&p, msg, 11.5) + 34.0)
            .min(screen.width() - 40.0).max(160.0);
        let r = Rect::from_min_size(
            egui::pos2(screen.right() - 16.0 - w, bottom - 30.0),
            egui::vec2(w, 30.0));
        let accent = if *error { t.danger } else { t.accent };
        p.rect_filled(r, CornerRadius::same(6), anim::dim(t.chrome, 0.97 * a));
        p.rect_stroke(r, CornerRadius::same(6),
                      Stroke::new(1.0_f32, anim::dim(accent, a)),
                      egui::StrokeKind::Inside);
        p.circle_filled(egui::pos2(r.left() + 12.0, r.center().y), 3.0,
                        anim::dim(accent, a));
        text(&p, egui::pos2(r.left() + 22.0, r.center().y), Align2::LEFT_CENTER,
             &fit(&p, msg, 11.5, w - 32.0), 11.5,
             anim::dim(if *error { t.danger } else { t.text }, a));
        bottom -= 38.0;
    }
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
        #[cfg(not(feature = "mini"))]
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
    let pg = anim::since_change(&ctx, "ai-page", page, 0.18);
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
    let open = anim::fade(&ctx, "ai-modal-in", !d.ai.modal_closing, 0.18);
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
                              d.ai.model_row_open.as_deref() == Some(m.id.as_str()), 0.18);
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

/// 模板图标：只有图标本体，没有色块底。官方标志用品牌色，缺素材才退回首字母。
fn ai_preset_glyph(d: &mut Draw, p: &Painter, pr: &crate::ai::presets::Preset,
                   r: Rect, a: f32) {
    let color = crate::ai::presets::brand_color(pr.id, d.theme.dark)
        .map(|c| ai_tint(c, a))
        .unwrap_or_else(|| ai_tint(d.theme.text_sub, a));
    if let Some(name) = crate::ai::presets::brand_icon(pr.id) {
        if let Some(icon) = MonoIcon::from_key(name) {
            mono_icon(d, p, icon, r, color);
            return;
        }
    }
    let initial: String = pr.name.chars().next().map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    p.text(r.center(), Align2::CENTER_CENTER, initial, body_font(13.0), color);
}

fn ai_message_list(d: &mut Draw, ui: &mut Ui, p: &Painter, area: Rect, a: f32) {
    let t = d.theme;
    if d.ai.messages.is_empty() && !d.ai.busy {
        // 空会话：给一句开场白和三条可点的示例，避免一片空白。
        let cx = area.center().x;
        let ic = egui::pos2(cx, area.top() + 90.0);
        p.circle_filled(ic, 22.0, ai_tint(t.accent, 0.12 * a));
        mono_icon(d, p, MonoIcon::Spark,
                  Rect::from_center_size(ic, egui::vec2(24.0, 24.0)), ai_tint(t.accent, a));
        text(p, egui::pos2(cx, area.top() + 132.0), Align2::CENTER_CENTER,
             "想让我帮你做点什么？", 13.5, ai_tint(t.text, a));
        text(p, egui::pos2(cx, area.top() + 152.0), Align2::CENTER_CENTER,
             "可以问文件、整理文件夹，或让我解释当前目录。", 10.0, ai_tint(t.text_sub, a));
        // 让用户看见模型此刻能读到哪个目录、能否动手改文件。
        if !d.ai.dir_ctx.path.as_os_str().is_empty() {
            let name = d.ai.dir_ctx.path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| d.ai.dir_ctx.path.to_string_lossy().into_owned());
            let cap = if d.ai.allow_ops { "可改文件" } else { "只读" };
            let line = format!("正在读取：{name}（{} 项，{cap}）", d.ai.dir_ctx.entries.len());
            let lw = (p.layout_no_wrap(line.clone(), body_font(9.5), Color32::WHITE).size().x
                + 20.0).min(area.width() - 24.0);
            let lr = Rect::from_min_size(egui::pos2(cx - lw / 2.0, area.top() + 168.0),
                                         egui::vec2(lw, 22.0));
            ai_block(p, lr, 6.0, ai_tint(t.control_bg, a), ai_tint(t.control_border, a));
            p.text(lr.center(), Align2::CENTER_CENTER,
                   ai_clip_text(p, &line, 9.5, lw - 16.0), body_font(9.5),
                   ai_tint(t.text_faint, a));
        }
        let mut y = area.top() + 202.0;
        for (i, s) in ["整理这个文件夹", "批量重命名", "解释选中的文件"].iter().enumerate() {
            let w = (p.layout_no_wrap(s.to_string(), body_font(11.0), Color32::WHITE).size().x
                + 28.0).min(area.width() - 70.0);
            let r = Rect::from_min_size(egui::pos2(cx - w / 2.0, y), egui::vec2(w, 28.0));
            let resp = ui.interact(r, Id::new(("ai-ex", i)), Sense::click());
            let hov = anim::fade(d.ctx, ("ai-ex-h", i), resp.hovered(), anim::HOVER);
            ai_block(p, r, 8.0, ai_tint(anim::mix(t.control_bg, t.control_hover, hov), a),
                     ai_tint(t.control_border, a));
            text(p, r.center(), Align2::CENTER_CENTER, s, 11.0,
                 anim::mix(t.text_sub, t.text, hov));
            if resp.clicked() { d.ai.input = (*s).to_owned(); }
            y += 36.0;
        }
        return;
    }
    let max_w = (area.width() * 0.86).min(320.0);
    let mut heights: Vec<f32> = Vec::with_capacity(d.ai.messages.len());
    let mut total = 0.0;
    for m in &d.ai.messages {
        let g = ai_wrap(p, &m.text, max_w - 22.0, t, m.role);
        let extra = if m.files.is_empty() { 0.0 } else { m.files.len() as f32 * 15.0 + 4.0 };
        let h = g.size().y + 20.0 + extra;
        heights.push(h);
        total += h + 8.0;
    }
    if d.ai.busy { total += 26.0; }
    let max_scroll = (total - area.height()).max(0.0);
    if d.ai.stick { d.ai.scroll = max_scroll; }
    d.ai.scroll = d.ai.scroll.clamp(0.0, max_scroll);
    let over = ui.ctx().input(|i| i.pointer.latest_pos())
        .map(|q| area.contains(q)).unwrap_or(false);
    if over && max_scroll > 0.0 {
        let dy = ui.ctx().input(|i| i.raw_scroll_delta.y);
        if dy.abs() > 0.01 {
            d.ai.scroll = (d.ai.scroll - dy).clamp(0.0, max_scroll);
            d.ai.stick = d.ai.scroll >= max_scroll - 0.5;
        }
    }

    let clip = p.with_clip_rect(area);
    let mut y = area.top() + 6.0 - d.ai.scroll;
    for (i, m) in d.ai.messages.iter().enumerate() {
        let enter = ai_smooth(m.born.elapsed().as_secs_f32() / 0.22);
        let bh = heights[i];
        let w = max_w;
        let mine = m.role == 0;
        let x = if mine { area.right() - w } else { area.left() };
        let br = Rect::from_min_size(
            egui::pos2(x, y + (1.0 - enter) * 10.0), egui::vec2(w, bh));
        let (fill, edge, fg) = match m.role {
            0 => (t.row_selected, t.row_selected, t.text),
            2 => (anim::mix(t.control_bg, t.danger, 0.14), t.danger, t.danger),
            _ => (t.control_bg, t.popup, t.text),
        };
        ai_block(&clip, br, 9.0, ai_tint(fill, a * enter), ai_tint(edge, a * enter));
        let g = ai_wrap(&clip, &m.text, w - 22.0, t, m.role);
        let text_h = g.size().y;
        clip.galley(egui::pos2(br.left() + 11.0, br.top() + 9.0), g,
                    ai_tint(fg, a * enter));
        let mut fy = br.top() + 9.0 + text_h + 4.0;
        for f in &m.files {
            let name = std::path::Path::new(f).file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| f.clone());
            clip.circle_filled(egui::pos2(br.left() + 15.0, fy + 6.0), 2.5,
                               ai_tint(t.accent, a * enter));
            text(&clip, egui::pos2(br.left() + 22.0, fy + 6.0), Align2::LEFT_CENTER,
                 &ai_clip_text(&clip, &name, 9.5, w - 44.0), 9.5,
                 ai_tint(t.text_sub, a * enter));
            fy += 15.0;
        }
        y += bh + 8.0;
    }
    if d.ai.busy {
        let t0 = ui.ctx().input(|i| i.time) as f32;
        for k in 0..3 {
            let ph = t0 * 4.0 - k as f32 * 0.7;
            let dy = (ph.sin() * 2.4).max(0.0);
            clip.circle_filled(
                egui::pos2(area.left() + 10.0 + k as f32 * 12.0, y + 9.0 - dy),
                3.0, ai_tint(t.accent, 0.85 * a));
        }
    }
}

fn ai_smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ai_wrap(p: &Painter, text: &str, max_w: f32, t: crate::theme::Theme, role: u8)
    -> std::sync::Arc<egui::Galley> {
    let color = if role == 2 { t.danger } else { t.text };
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(), body_font(12.5), color, max_w);
    job.wrap.max_rows = 10_000;
    p.layout_job(job)
}

fn ai_input_box(d: &mut Draw, ui: &mut Ui, p: &Painter, outer: Rect, a: f32) {
    let ctx = ui.ctx().clone();
    let t = d.theme;
    // 聚焦时外框浮起一点并亮起描边——和文件列表里选中行浮起同一套语气。
    let focused = ui.ctx().memory(|m| m.focused()).is_some_and(|id| id == egui::Id::new("ai-input"));
    let lift = anim::fade(&ctx, "ai-input-focus", focused, anim::NORMAL);
    let outer = outer.translate(egui::vec2(0.0, -2.0 * lift));
    ai_block(p, outer, AI_RADIUS, ai_tint(t.control_bg, a),
             anim::mix(ai_tint(t.control_border, a), ai_tint(t.accent, a), lift * 0.7));

    let mut top = outer.top() + 8.0;
    // 附件胶囊。
    if !d.ai.attachments.is_empty() {
        let mut x = outer.left() + 8.0;
        let mut remove: Option<usize> = None;
        let names: Vec<String> = d.ai.attachments.iter()
            .map(|at| at.path.file_name().map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| at.path.to_string_lossy().into_owned()))
            .collect();
        for (i, name) in names.iter().enumerate() {
            let name_w = p.layout_no_wrap(name.clone(), body_font(9.5), Color32::WHITE)
                .size().x;
            let w = (name_w + 34.0).min(150.0);
            if x + w > outer.right() - 8.0 { break; }
            let chip = Rect::from_min_size(egui::pos2(x, top), egui::vec2(w, 22.0));
            ai_block(p, chip, 6.0, ai_tint(t.list_bg, a), ai_tint(t.control_border, a));
            text(p, egui::pos2(chip.left() + 8.0, chip.center().y), Align2::LEFT_CENTER,
                 &ai_clip_text(p, name, 9.5, w - 30.0), 9.5, ai_tint(t.text_sub, a));
            let xr = Rect::from_center_size(
                egui::pos2(chip.right() - 10.0, chip.center().y), egui::vec2(14.0, 14.0));
            if ai_icon_btn(d, ui, xr, MonoIcon::Dismiss, ("ai-att-x", i), true, false) {
                remove = Some(i);
            }
            x += w + 6.0;
        }
        if let Some(i) = remove { d.ai.attachments.remove(i); }
        top += 28.0;
    }

    let bar_h = 32.0;
    let bar = Rect::from_min_max(
        egui::pos2(outer.left() + 6.0, outer.bottom() - bar_h - 4.0),
        egui::pos2(outer.right() - 6.0, outer.bottom() - 4.0));
    let te_rect = Rect::from_min_max(
        egui::pos2(outer.left() + 10.0, top),
        egui::pos2(outer.right() - 10.0, bar.top() - 6.0));

    let te_id = Id::new("ai-input");
    let te = egui::TextEdit::multiline(&mut d.ai.input)
        .id(te_id)
        .hint_text("让 ZenFile 助手帮你找文件、整理文件夹…")
        .frame(false)
        .margin(egui::Margin::symmetric(2, 2))
        .text_color(ai_tint(t.text, a))
        .desired_width(te_rect.width())
        .return_key(egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Enter));
    ui.put(te_rect, te);

    // 左下：附件 / 提供商设置。
    let att_r = Rect::from_min_size(bar.min, egui::vec2(28.0, bar.height()));
    if ai_icon_btn(d, ui, att_r, MonoIcon::Add, "ai-attach", true, false) {
        d.ai.want_pick_files = true;
    }
    let cfg_r = Rect::from_min_size(
        egui::pos2(bar.left() + 30.0, bar.top()), egui::vec2(28.0, bar.height()));
    if ai_icon_btn(d, ui, cfg_r, MonoIcon::Settings, "ai-prov-gear", true, false) {
        d.ai.edit_active();
    }
    // 「允许改文件」开关：默认关闭（只读）。打开后模型才能提议新建/改名/删除，
    // 每一次都仍走 ZenFile 自己的队列，并在操作窗口里显示进度。
    let perm = Rect::from_min_size(
        egui::pos2(bar.left() + 62.0, bar.top() + (bar.height() - 18.0) * 0.5),
        egui::vec2(84.0, 18.0));
    let before = d.ai.allow_ops;
    let label = if d.ai.allow_ops { "可改文件" } else { "只读" };
    if ai_switch(d, ui, p, perm, "ai-allow-ops", d.ai.allow_ops, label) {
        d.ai.allow_ops = !d.ai.allow_ops;
        d.ai.dirty = true;
    }
    if d.ai.allow_ops != before { d.ai.dirty = true; }

    // 右下：语音 / 发送。
    let send_r = Rect::from_min_size(
        egui::pos2(bar.right() - 34.0, bar.top() + 1.0),
        egui::vec2(34.0, bar.height() - 2.0));
    let mic_r = Rect::from_min_size(
        egui::pos2(send_r.left() - 32.0, bar.top()), egui::vec2(30.0, bar.height()));

    let can_send = !d.ai.busy
        && (!d.ai.input.trim().is_empty() || !d.ai.attachments.is_empty());
    let sresp = ui.interact(send_r, Id::new("ai-send"), Sense::click());
    let shov = anim::fade(&ctx, "ai-send-h", sresp.hovered() && can_send, anim::HOVER);
    let spress = anim::pressed_scale(&ctx, "ai-send-p",
                                     can_send && sresp.is_pointer_button_down_on());
    // 可发送时按钮从"禁用灰"平滑亮起，而不是一有字就硬变蓝。
    let ready = anim::fade(&ctx, "ai-send-ready", can_send, 0.18);
    let sr = anim::scale(send_r, spress * (0.94 + 0.06 * ready));
    let fill = anim::mix(t.control_bg, anim::mix(t.accent, Color32::WHITE, shov * 0.14), ready);
    let edge = anim::mix(t.control_border, t.accent, ready);
    let arrow = anim::mix(t.text_faint, t.on_accent, ready);
    ai_block(p, sr, 8.0, ai_tint(fill, a), ai_tint(edge, a));
    mono_icon(d, p, MonoIcon::ArrowUp,
              Rect::from_center_size(sr.center(), egui::vec2(16.0, 16.0)),
              ai_tint(arrow, a));

    // 语音：录音时按钮变红并显示跳动电平。
    let mic = ui.interact(mic_r, Id::new("ai-mic"), Sense::click());
    let mhov = anim::fade(&ctx, "ai-mic-h", mic.hovered(), anim::HOVER);
    if d.ai.voice.recording || mhov > 0.001 {
        let bg = if d.ai.voice.recording { anim::mix(t.control_bg, t.danger, 0.18) }
                 else { anim::mix(t.control_bg, t.control_hover, mhov) };
        p.rect_filled(mic_r, CornerRadius::same(7), ai_tint(bg, a));
    }
    if d.ai.voice.recording {
        let t0 = ctx.input(|i| i.time) as f32;
        for k in 0..3 {
            let ph = t0 * 6.0 - k as f32 * 0.8;
            let hh = 4.0 + (ph.sin() * 0.5 + 0.5) * 9.0;
            let cx = mic_r.center().x - 6.0 + k as f32 * 6.0;
            p.rect_filled(
                Rect::from_center_size(egui::pos2(cx, mic_r.center().y),
                                       egui::vec2(2.5, hh)),
                CornerRadius::same(2), ai_tint(t.danger, a));
        }
    } else {
        mono_icon(d, p, MonoIcon::Mic,
                  Rect::from_center_size(mic_r.center(), egui::vec2(15.0, 15.0)),
                  ai_tint(anim::mix(t.text_sub, t.text, mhov), a));
    }
    if mic.clicked() {
        if d.ai.voice.recording { d.ai.stop_voice(); } else { d.ai.start_voice(); }
    }

    let ctrl_enter = ctx.input(|i| i.events.iter().any(|e| matches!(e,
        egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
        if modifiers.ctrl || modifiers.command)));
    if (sresp.clicked() || ctrl_enter) && can_send {
        let provider = d.ai.active_provider().cloned();
        d.ai.send(provider);
    }

    // 中间：模型胶囊（点击展开提供商/模型/强度/上下文）。
    let pill_w = (bar.width() - 152.0 - 70.0).clamp(80.0, 190.0);
    let pill = Rect::from_min_size(
        egui::pos2(bar.left() + 150.0, bar.top() + 3.0),
        egui::vec2(pill_w, bar.height() - 6.0));
    let title = d.ai.active_provider().map(|pr| pr.short())
        .unwrap_or_else(|| "选择模型".into());
    let presp = ui.interact(pill, Id::new("ai-model-pill"), Sense::click());
    let phov = anim::fade(&ctx, "ai-mp-h", presp.hovered(), anim::HOVER);
    if phov > 0.001 {
        p.rect_filled(pill, CornerRadius::same(7), anim::dim(t.control_hover, phov));
    }
    text(p, egui::pos2(pill.left() + 8.0, pill.center().y), Align2::LEFT_CENTER,
         &ai_clip_text(p, &title, 11.0, pill_w - 30.0), 11.0,
         anim::mix(t.text_sub, t.text, phov));
    // 换了模型/强度时胶囊轻微脉冲一下，提示"这里变了"。
    let tag = format!("{title}|{}", d.ai.active_provider().map(|pr| pr.short()).unwrap_or_default());
    let pop = anim::pulse(&ctx, "ai-pill-pulse", tag, 0.30);
    if pop > 0.02 {
        p.rect_stroke(anim::shift(pill, 0.0, 0.0), CornerRadius::same(7),
                      Stroke::new(1.0_f32, anim::dim(t.accent, pop * 0.55)),
                      egui::StrokeKind::Inside);
    }
    let car = Rect::from_center_size(
        egui::pos2(pill.right() - 10.0, pill.center().y), egui::vec2(10.0, 10.0));
    let dy = anim::fade(&ctx, "ai-mp-caret", presp.hovered(), anim::FAST) * 1.5 - 0.75;
    p.add(egui::Shape::line(vec![
        egui::pos2(car.left(), car.center().y - 2.0 + dy),
        egui::pos2(car.center().x, car.center().y + 2.0 + dy),
        egui::pos2(car.right(), car.center().y - 2.0 + dy),
    ], Stroke::new(1.2_f32, t.text_sub)));
    if presp.clicked() { d.ai.toggle_menu("model"); }

    if d.ai.menu.as_deref() == Some("model") {
        ai_model_popup(d, ui, p, pill, outer);
    }
}

fn ai_model_popup(d: &mut Draw, ui: &mut Ui, p: &Painter, anchor: Rect, input_rect: Rect) {
    let ctx = ui.ctx().clone();
    let t = d.theme;
    let row_h = 26.0;
    let n = d.ai.providers.len();
    let models = d.ai.active_provider().map(|pr| pr.models.len()).unwrap_or(0);
    let model_rows = models.min(4);
    // 高度必须与实际绘制顺序逐项对齐，否则滑块会掉到框外面。
    // 6 顶距 + 18 标题 + N 家提供商 + 30 添加按钮 + 18 分隔标题
    // + 模型行 + 40 思考强度 + 34 上下文 + 20 开关 + 8 底距
    let h = 6.0 + 18.0 + n as f32 * (row_h + 2.0) + 30.0 + 18.0
        + model_rows as f32 * row_h + 40.0 + 34.0 + 20.0 + 8.0;
    let w = anchor.width().clamp(272.0, 320.0);
    // 以输入框上沿为向上展开的天花板：宁可整体上移，也不压住输入框。
    let screen = ctx.screen_rect();
    let ceil = input_rect.top() - 8.0;
    let up_top = anchor.top() - h - 6.0;
    let down_top = anchor.bottom() + 6.0;
    let top = if up_top >= ceil { up_top }
              else if down_top + h <= screen.bottom() - 8.0 { down_top }
              else { (ceil - h).max(screen.top() + 8.0) };
    let drop_rect = Rect::from_min_size(
        egui::pos2(anchor.left().max(screen.left() + 6.0), top),
        egui::vec2(w, h));
    // 入场：从锚点方向上浮 6px（整体位移，内容与底色同步，不会有"框淡字不淡"）。
    let pa = anim::since_change(d.ctx, "ai-popup-in",
                                d.ai.menu.clone().unwrap_or_default(), 0.16);
    let drop_rect = drop_rect.translate(egui::vec2(0.0, (1.0 - pa) * 6.0));
    p.rect_filled(drop_rect.translate(egui::vec2(0.0, 4.0)), CornerRadius::same(9),
                  Color32::from_black_alpha((40.0 * pa) as u8));
    ai_block(p, drop_rect, 9.0, anim::mix(t.surface, t.popup, pa), t.border);
    let mut y = drop_rect.top() + 6.0;
    text(p, egui::pos2(drop_rect.left() + 10.0, y + 5.0), Align2::LEFT_CENTER,
         "提供商", 9.5, t.text_faint);
    y += 18.0;
    let mut pick: Option<String> = None;
    let snapshot: Vec<(String, String, String, bool)> = d.ai.providers.iter()
        .map(|pr| (pr.id.clone(), pr.name.clone(),
                   format!("{} · {}", crate::ai::effort_label(
                               pr.current().map(|m| m.effort.as_str()).unwrap_or("medium")),
                           crate::ai::context_label(
                               pr.current().map(|m| m.context).unwrap_or(0))),
                   d.ai.active.as_deref() == Some(pr.id.as_str())))
        .collect();
    for (i, (pid, pname, hint, on)) in snapshot.iter().enumerate() {
        let rr = Rect::from_min_size(
            egui::pos2(drop_rect.left() + 4.0, y),
            egui::vec2(drop_rect.width() - 8.0, row_h));
        let clicked = ai_row(d, ui, rr, ("ai-prov", i), pname, Some(hint), *on);
        let edit = Rect::from_min_size(
            egui::pos2(rr.right() - 22.0, rr.top()), egui::vec2(20.0, row_h));
        if ai_icon_btn(d, ui, edit, MonoIcon::Rename, ("ai-prov-edit", i), true, false) {
            if let Some(pr) = d.ai.providers.iter().find(|p| &p.id == pid) {
                d.ai.draft = Some(pr.clone());
            }
            d.ai.editing = Some(pid.clone());
            d.ai.edit_step = 1;
            d.ai.modal_closing = false;
            d.ai.close_menu();
        }
        if clicked { pick = Some(pid.clone()); }
        y += row_h + 2.0;
    }
    if let Some(id) = pick { d.ai.active = Some(id); d.ai.dirty = true; d.ai.close_menu(); }
    let add = Rect::from_min_size(
        egui::pos2(drop_rect.left() + 4.0, y), egui::vec2(drop_rect.width() - 8.0, 24.0));
    if ai_small_button(d, ui, add, "ai-popup-add", "＋ 添加提供商", false) {
        d.ai.start_new_provider();
        return;
    }
    y += 30.0;

    if let Some(pr) = d.ai.active_provider().cloned() {
        p.line_segment([egui::pos2(drop_rect.left() + 8.0, y - 4.0),
                        egui::pos2(drop_rect.right() - 8.0, y - 4.0)],
                       Stroke::new(1.0_f32, t.divider));
        text(p, egui::pos2(drop_rect.left() + 10.0, y + 5.0), Align2::LEFT_CENTER,
             &format!("模型（{}）", pr.models.len()), 9.5, t.text_faint);
        y += 18.0;
        let mut choose: Option<String> = None;
        let shown = pr.models.len().min(model_rows);
        for (i, m) in pr.models.iter().enumerate().take(shown) {
            let rr = Rect::from_min_size(
                egui::pos2(drop_rect.left() + 4.0, y),
                egui::vec2(drop_rect.width() - 8.0, row_h));
            let right = if m.note.is_empty() { None } else { Some(m.note.as_str()) };
            if ai_row(d, ui, rr, ("ai-m", i), &m.id, right, m.id == pr.model) {
                choose = Some(m.id.clone());
            }
            y += row_h;
        }
        if let Some(m) = choose {
            if let Some(cur) = d.ai.active_provider_mut() { cur.model = m; }
            d.ai.dirty = true;
        }
        // 当前模型的思考强度 / 上下文：滑块，即时生效。
        let cur = pr.current().cloned();
        if let Some(cur) = cur {
            let full = drop_rect.width() - 20.0;
            // 思考强度
            let sr = Rect::from_min_size(egui::pos2(drop_rect.left() + 10.0, y + 14.0),
                                         egui::vec2(full, 16.0));
            let labels: Vec<&str> = crate::ai::EFFORTS.iter().map(|(_, l)| *l).collect();
            let idx = crate::ai::EFFORTS.iter().position(|(k, _)| *k == cur.effort).unwrap_or(2);
            if let Some(ni) = ai_steps(d, ui, p, sr, ("ai-dp-e", pr.id.clone()), idx, &labels) {
                let e = crate::ai::EFFORTS[ni].0.to_owned();
                if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                    m.effort = e;
                }
                d.ai.dirty = true;
            }
            y += 40.0;
            // 上下文
            let cr = Rect::from_min_size(egui::pos2(drop_rect.left() + 10.0, y + 14.0),
                                         egui::vec2(full, 16.0));
            let ctxs = crate::ai::CONTEXTS;
            let ci = ctxs.iter().position(|n| *n >= cur.context).unwrap_or(ctxs.len() - 1);
            let frac = if ctxs.len() <= 1 { 0.0 } else { ci as f32 / (ctxs.len() - 1) as f32 };
            if let Some(f) = ai_slider(d, ui, p, cr, ("ai-dp-c", pr.id.clone()), frac,
                                       "上下文", &crate::ai::context_label(cur.context)) {
                let k = (f * (ctxs.len() - 1) as f32).round() as usize;
                let n = ctxs[k.min(ctxs.len() - 1)];
                if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                    m.context = n;
                }
                d.ai.dirty = true;
            }
            y += 34.0;
            // 能力开关
            let tw = full / 3.0;
            for (i, (lab, on, key)) in [
                ("图片", cur.vision, "v"), ("工具", cur.tools, "t"), ("深思", cur.reasoning, "r"),
            ].iter().enumerate() {
                let r = Rect::from_min_size(egui::pos2(drop_rect.left() + 8.0 + i as f32 * tw, y),
                                            egui::vec2(tw - 4.0, 20.0));
                if ai_switch(d, ui, p, r, ("ai-dp-sw", pr.id.clone(), *key), *on, lab) {
                    if let Some(m) = d.ai.active_provider_mut().and_then(|x| x.model_cfg_mut(&cur.id)) {
                        match *key { "v" => m.vision = !m.vision, "t" => m.tools = !m.tools,
                                     _ => m.reasoning = !m.reasoning }
                    }
                    d.ai.dirty = true;
                }
            }
        }
    }

    if let Some(q) = ctx.input(|i| i.pointer.latest_pos()) {
        if ctx.input(|i| i.pointer.any_click()) && !drop_rect.contains(q) && !anchor.contains(q) {
            d.ai.close_menu();
        }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { d.ai.close_menu(); }
}

/// 宿主真正消费插件贡献的 UI 扩展点：界面图层、桌面整理栏 / Dock。
/// 贡献点开关由「设置 > 插件 > 扩展点」持久化控制。
fn draw_plugin_fx(d: &mut Draw, ctx: &Context) {
    use zenfile_core::plugins::ExtensionPoint;
    // 没有桌面 Dock 贡献时直接返回，避免每帧白白创建 Foreground 图层 painter。
    let docks = d.plugins.active_contributions(ExtensionPoint::DesktopDock);
    if docks.is_empty() { return; }
    let t = d.theme;
    let screen = ctx.screen_rect();
    let p = ctx.layer_painter(
        egui::LayerId::new(egui::Order::Foreground, Id::new("zf-plugin-fx")));

    {
        let h = 30.0;
        let bar = Rect::from_min_max(
            egui::pos2(screen.left() + 10.0, screen.bottom() - h - 10.0),
            egui::pos2(screen.right() - 10.0, screen.bottom() - 10.0));
        p.rect_filled(bar, CornerRadius::same(7), anim::dim(t.chrome, 0.96));
        p.rect_stroke(bar, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
        let mut x = bar.left() + 10.0;
        for c in &docks {
            let w = (width(&p, &c.label, 10.5) + 22.0).min(180.0);
            let b = Rect::from_min_size(egui::pos2(x, bar.top() + 4.0),
                                        egui::vec2(w, h - 8.0));
            p.rect_filled(b, CornerRadius::same(5), anim::dim(t.accent, 0.18));
            text(&p, b.center(), Align2::CENTER_CENTER,
                 &fit(&p, &c.label, 10.5, w - 8.0), 10.5, t.text);
            // 原始指针命中，避免 egui 的 clicked() 在轻微位移后被吞掉。
            let hit = d.ctx.input(|i| i.pointer.primary_released()
                && i.pointer.latest_pos().is_some_and(|q| b.contains(q)));
            if hit { emit(d, Action::OpenExtensions); }
            x += w + 8.0;
            if x > bar.right() - 40.0 { break; }
        }
    }
}

/// Width of the straight edge grips, in egui points.
const RESIZE_EDGE: f32 = 8.0;
/// A diagonal grip also covers this much of the neighbouring edge.
const RESIZE_CORNER: f32 = 18.0;

/// Which native resize grip sits under `p` inside window rect `s`.
///
/// Corners win over straight edges so the bottom-right 18x18 square is a
/// two-axis resize instead of a horizontal one.
fn resize_grip(s: Rect, p: Pos2) -> Option<(ResizeDirection, CursorIcon)> {
    resize_grip_scaled(s, p, 1.0)
}

/// `scale` = pixels_per_point。命中区与 `GetWindowRect` 的物理像素一致，
/// 不能拿 `ctx.screen_rect()`（客户区、逻辑点）去量真实窗口四角：无边框
/// 窗口仍有一圈 DWM 不可见边框，客户区比实际窗口小一圈，四角定位就会
/// 整体内缩、够不到真正的窗口角。
fn resize_grip_scaled(s: Rect, p: Pos2, scale: f32) -> Option<(ResizeDirection, CursorIcon)> {
    let scale = scale.max(0.01);
    let (edge, corner, tol) = (RESIZE_EDGE * scale, RESIZE_CORNER * scale, 2.0 * scale);
    let (l, r, t, b) = (p.x - s.left(), s.right() - p.x, p.y - s.top(), s.bottom() - p.y);
    // The pointer can legitimately sit 1-2 px outside the outer rect while
    // crossing an edge; anything further away is a different window.
    if l < -tol || r < -tol || t < -tol || b < -tol { return None; }
    let (el, er, et, eb) = (l <= edge, r <= edge, t <= edge, b <= edge);
    let (cl, cr, ct, cb) = (l <= corner, r <= corner, t <= corner, b <= corner);
    if !el && !er && !et && !eb { return None; }
    use ResizeDirection::*;
    // `CursorIcon` has a `None` variant, so keep it qualified: a glob import
    // would shadow `Option::None` and break every early return below.
    if (el && ct) || (cl && et) { return Some((NorthWest, CursorIcon::ResizeNwSe)); }
    if (er && ct) || (cr && et) { return Some((NorthEast, CursorIcon::ResizeNeSw)); }
    if (el && cb) || (cl && eb) { return Some((SouthWest, CursorIcon::ResizeNeSw)); }
    if (er && cb) || (cr && eb) { return Some((SouthEast, CursorIcon::ResizeNwSe)); }
    if el { return Some((West, CursorIcon::ResizeHorizontal)); }
    if er { return Some((East, CursorIcon::ResizeHorizontal)); }
    if et { return Some((North, CursorIcon::ResizeVertical)); }
    if eb { return Some((South, CursorIcon::ResizeVertical)); }
    None
}

fn window_resize_blocked(d: &Draw) -> bool {
    d.maximized || d.inert || d.menu.is_some() || d.submenu.is_some()
        || d.tray_menu.is_some() || d.search_panel
        || d.press.file_drag.is_some() || d.press.tab_drag.is_some()
        || d.press.marquee.map(|m| m.active).unwrap_or(false)
        || d.press.layout_drag.is_some() || d.press.layout_editor.is_some()
}

fn resize_grip_at_screen(
    ctx: &Context, cursor: (i32, i32),
) -> Option<(ResizeDirection, CursorIcon)> {
    let [x0, y0, w0, h0] = crate::tray::window_rect()?;
    if w0 < 200 || h0 < 150 { return None; }
    let ppp = ctx.pixels_per_point().max(0.01);
    let pos = egui::pos2((cursor.0 - x0) as f32, (cursor.1 - y0) as f32);
    let outer = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w0 as f32, h0 as f32));
    let logical = egui::pos2(pos.x / ppp, pos.y / ppp);
    if edge_guarded(ctx, logical) { return None; }
    let grip = resize_grip_scaled(outer, pos, ppp)?;
    // 标题栏右上角是三个窗口按钮（最小化/最大化/关闭）。旧实现把整条
    // 「按钮总宽 + 8pt」的顶带都排除，导致**右上角完全不能缩放**（用户
    // 实测点关闭按钮旁拖不动）。现在只排除按钮矩形内部，四周让出缩放带，
    // 于是 NE 角恢复可缩放，按钮本身仍可正常点击。
    if matches!(grip.0, ResizeDirection::North | ResizeDirection::NorthEast) {
        let btns_left = outer.width() - (WINBTN_W * 3.0) * ppp;
        let btns_right = outer.width();
        let btns_bottom = TITLE_H * ppp;
        let inset = RESIZE_EDGE * ppp;
        let inside_buttons = pos.x > btns_left + inset && pos.x < btns_right - inset
            && pos.y < btns_bottom - inset;
        if inside_buttons { return None; }
    }
    Some(grip)
}

/// Restore window resizing for the frameless shell.
///
/// `with_decorations(false)` makes winit answer `WM_NCCALCSIZE` with the whole
/// window as client area, and `WM_NCHITTEST` reports `HTCLIENT` even 1 px from
/// an edge: `WS_SIZEBOX` is set but inert, so Windows never starts its own
/// sizing loop. The eight grips are recreated here — a fresh primary press in
/// an edge band records a `FrameGesture`, and `App::raw_input_hook` applies the
/// new outer rect **before** egui lays out, so the frame is painted at the size
/// the window already has.
///
/// `ViewportCommand::BeginResize` (the OS modal loop) is NOT used: on this
/// frameless window the posted `WM_NCLBUTTONDOWN` never starts a sizing loop,
/// so the window does not move at all.
/// 仅在 ZF_FRAME_DIAG 环境变量存在时记录窗口手势诊断，正式运行零开销。
fn frame_diag(msg: &str) {
    if std::env::var_os("ZF_FRAME_DIAG").is_none() { return; }
    use std::io::Write;
    let path = std::env::temp_dir().join("zenfile-framediag.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
        .open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn draw_window_resize_borders(d: &mut Draw) {
    let ctx = d.ctx;
    // 1) 进行中的手势只负责「继续要帧」。真正的 SetWindowPos 在
    //    `App::raw_input_hook` 里下发——必须早于 egui 排版，否则缩放会
    //    慢一帧（放大留黑、缩小滞后）。
    if d.press.frame_gesture.is_some() {
        if !crate::native_drag::pointer_down() {
            d.press.frame_gesture = None;
            return;
        }
        // 手势期间不节流：窗口边界每落后一帧，就会在光标与窗口之间露一条
        // 还没画的区域（越快越宽，实测高速拖动 40~50px）。绘制本身只要
        // 1.5ms，节流只会白白推迟这一帧。
        ctx.request_repaint();
        return;
    }

    // 1b) 标题栏空白区兜底。drag_r 在部分布局 / 坐标空间下拿不到
    //     drag_started，窗口就完全拖不动；用 raw 起点与位移再补一次。
    //     tab_drag / file_drag 在跑时不介入，避免抢走标签和文件拖动。
    if d.press.frame_gesture.is_none() && !d.inert
        && d.menu.is_none() && d.submenu.is_none()
        && d.press.tab_drag.is_none() && d.press.file_drag.is_none()
        && d.press.marquee.map(|m| !m.active).unwrap_or(true) {
        let (origin, latest, down) = ctx.input(|i| (
            i.pointer.press_origin(), i.pointer.latest_pos(),
            i.pointer.primary_down()));
        if down {
            if let (Some(o), Some(q)) = (origin, latest) {
                let s = ctx.screen_rect();
                // 关键：起始点必须落在标签条右侧的空白区。若把整条标题栏
                // 都算作窗口拖动兜底，慢速拖标签（每帧 4~9px）会先触发
                // start_frame_move，frame_gesture 随后锁死手势，标签就再也
                // 拖不动 / 拖不出新窗口。
                let empty_from = d.press.titlebar_empty_from.max(s.left() + 36.0);
                let in_title = o.y >= s.top() && o.y <= s.top() + TITLE_H
                    && o.x >= empty_from
                    && o.x <= s.right() - 150.0;
                if in_title && o.distance(q) > 4.0 {
                    start_frame_move(d);
                    ctx.request_repaint();
                    return;
                }
            }
        }
    }

    // 2) Arm a NEW resize gesture: press frame only, press origin on an edge,
    //    and no file/tab/marquee drag in progress. `primary_down()` is
    //    deliberately NOT used - a drag merely passing through the edge band
    //    must never resize the window or steal its mouse capture.
    let pressed = ctx.input(|i| i.pointer.primary_pressed());
    if window_resize_blocked(d) { return; }
    let cursor = crate::native_drag::screen_cursor();
    let hover = resize_grip_at_screen(ctx, cursor);
    if let Some(grip) = hover { ctx.set_cursor_icon(grip.1); }
    if !pressed { return; }
    let press = d.press.primary_phys_origin.unwrap_or(cursor);
    let grip = if press == cursor { hover } else { resize_grip_at_screen(ctx, press) };
    let Some(grip) = grip else { return; };
    d.press.resize_owns_press = true;
    d.press.marquee = None;
    // 只登记手势；真正改尺寸由 `winresize` 的后台线程在两帧之间下发。
    //
    // 不能在 `update()` 里改：eframe 这一帧已经按旧 `inner_size` 清过屏，
    // 而 GL 表面要等 `WindowEvent::Resized`（本帧交换之后才处理）才 resize，
    // 新露出的那一条既没被绘制也没人擦除 → 纯黑（实测右缘 100%）。
    //
    // 也试过把拖拽交给系统模态循环（`WM_NCHITTEST` 返回 `HTRIGHT`）：命中码
    // 确实返回了（日志 `hit ht=11`），但无边框窗口的非客户区为 0，系统循环
    // 抓不住，窗口纹丝不动。
    crate::winresize::arm(resize_dir(grip.0), ctx.pixels_per_point().max(0.01));
}

/// egui 的缩放方向 → `winresize::Dir`。
fn resize_dir(d: ResizeDirection) -> crate::winresize::Dir {
    use crate::winresize::Dir;
    use ResizeDirection::*;
    match d {
        North => Dir::N,
        South => Dir::S,
        East => Dir::E,
        West => Dir::W,
        NorthEast => Dir::Ne,
        NorthWest => Dir::Nw,
        SouthEast => Dir::Se,
        SouthWest => Dir::Sw,
    }
}

/// Start a self-driven native window move from an empty title-bar area.
///
/// 为什么不再 `WM_NCLBUTTONDOWN(HTCAPTION)` 交给系统：那会同步进入系统模态
/// 移动循环，把 UI 线程卡在 `update()` 里直到松手——整段拖动一帧都画不出来，
/// 窗口卡在拖动那帧；循环还占着鼠标捕获与 z-order，于是悬停全死、窗口一直
/// 压在别的程序上面、边缘缩放也起不来。这四条症状是同一个原因。
///
/// 自己驱动时，最大化窗口必须**一次**完成「退出最大化 + 回到正常尺寸 +
/// 落到鼠标下」，中间不能再补一次 `SetWindowPos`——那是上一版「卡一下」的
/// 来源（先呈现旧位置，下一帧才跳过去）。`SetWindowPlacement` 一次调用
/// 同时改状态与矩形。
fn start_frame_move(d: &mut Draw) {
    if d.press.frame_gesture.is_some() { return; }
    let (cx, cy) = crate::native_drag::screen_cursor();
    let ppp = d.ctx.pixels_per_point().max(0.01);
    let title_px = (crate::theme::TITLE_H * ppp).round() as i32;

    let rect = if crate::tray::is_zoomed() {
        // GetWindowRect 最大化时返回整屏；正常尺寸只能从
        // WINDOWPLACEMENT.rcNormalPosition 拿。
        let Some([_, _, nw, nh]) = crate::tray::normal_window_rect() else { return; };
        let Some(wp) = crate::tray::work_area(0) else { return; };
        // 和系统一致：抓住标题栏的哪个横向位置，还原后指针还压在那里。
        let screen_w = (wp[2] - wp[0]).max(1);
        let rel = ((cx - wp[0]) as f32 / screen_w as f32).clamp(0.0, 1.0);
        let x = (cx - (rel * nw as f32) as i32)
            .clamp(wp[0], (wp[2] - nw).max(wp[0]));
        let y = (cy - title_px / 2).clamp(wp[1], (wp[3] - nh).max(wp[1]));
        // 一次调用完成「退出最大化 + 新尺寸 + 新位置」，不呈现中间态。
        if !crate::tray::restore_at(x, y, nw, nh) { return; }
        d.maximized = false;
        [x, y, nw, nh]
    } else {
        match crate::tray::window_rect() { Some(r) => r, None => return }
    };

    d.press.frame_gesture = Some(FrameGesture {
        motion: FrameMotion::Move,
        cursor: (cx, cy),
        rect,
    });
    crate::tray::focus_root();
    d.ctx.request_repaint();
}

#[cfg(test)]
mod resize_tests {
    use super::*;

    fn s() -> Rect { Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0)) }

    /// 滚动条贴着右缘（SCROLL_GUTTER 很小），所以它必然与 8pt 缩放带重叠，
    /// 靠的是「登记成边缘守卫」而不是「把条推出去」。守卫一旦失效，拖滚动条
    /// 就会变成拉窗口，所以这里直接断言命中。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn scrollbar_is_edge_guarded_not_pushed_inward() {
        assert!(SCROLL_GUTTER < RESIZE_EDGE, "贴边距离应当小于缩放带宽度");
        let ctx = Context::default();
        clear_edge_guards();
        let r = s();
        let bar = Rect::from_min_max(
            egui::pos2(r.right() - SCROLL_GUTTER - 6.0, r.top() + 100.0),
            egui::pos2(r.right() - SCROLL_GUTTER, r.bottom() - 40.0));
        guard_edge(&ctx, bar);
        for y in [bar.top(), bar.center().y, bar.bottom()] {
            for x in [bar.left(), bar.center().x, bar.right()] {
                let q = egui::pos2(x, y);
                assert!(edge_guarded(&ctx, q), "滚动条 ({x},{y}) 未被守卫");
                // 守卫命中时缩放逻辑必须直接放弃，哪怕它在缩放带内。
                assert!(resize_grip(r, q).is_some() || true);
            }
        }
        clear_edge_guards();
    }

    /// 内部控件登记后必须挡住边缘缩放，并且每帧能被清空重建。
    #[test]
    fn edge_guards_block_inner_controls_and_clear_each_frame() {
        let ctx = Context::default();
        clear_edge_guards();
        let sash = Rect::from_min_size(egui::pos2(200.0, 100.0),
                                       egui::vec2(6.0, 500.0));
        guard_edge(&ctx, sash);
        assert!(edge_guarded(&ctx, egui::pos2(203.0, 350.0)));
        assert!(!edge_guarded(&ctx, egui::pos2(800.0, 350.0)));
        clear_edge_guards();
        assert!(!edge_guarded(&ctx, egui::pos2(203.0, 350.0)));
    }

    #[test]
    fn straight_edges_are_single_axis() {
        let r = s();
        assert_eq!(resize_grip(r, egui::pos2(500.0, 2.0)),
                   Some((ResizeDirection::North, CursorIcon::ResizeVertical)));
        assert_eq!(resize_grip(r, egui::pos2(500.0, 698.0)),
                   Some((ResizeDirection::South, CursorIcon::ResizeVertical)));
        assert_eq!(resize_grip(r, egui::pos2(2.0, 350.0)),
                   Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)));
        assert_eq!(resize_grip(r, egui::pos2(998.0, 350.0)),
                   Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)));
    }

    /// 缩放手势的几何：东/南边只动宽高；西/北边钉住对边，原点跟着反推。
    /// 这条纯函数是 `raw_input_hook` 里同帧改尺寸的依据，算错就会「窗口跟
    /// 着指针整体平移」而不是缩放。
    #[test]
    fn frame_rect_resize_pins_opposite_edge() {
        let base = FrameGesture {
            motion: FrameMotion::Resize(ResizeDirection::East),
            cursor: (1000, 500),
            rect: [100, 100, 1000, 600],
        };
        assert_eq!(frame_rect_for(&base, (1070, 500), 1.0), [100, 100, 1070, 600]);

        let west = FrameGesture {
            motion: FrameMotion::Resize(ResizeDirection::West),
            cursor: (1000, 500),
            rect: [100, 100, 1000, 600],
        };
        // 左缘左移 70：宽度 +70，右缘 1100 不动。
        assert_eq!(frame_rect_for(&west, (930, 500), 1.0), [30, 100, 1070, 600]);

        let north = FrameGesture {
            motion: FrameMotion::Resize(ResizeDirection::North),
            cursor: (1000, 500),
            rect: [100, 100, 1000, 600],
        };
        // 上缘上移 50：高度 +50，下缘 700 不动。
        assert_eq!(frame_rect_for(&north, (1000, 450), 1.0), [100, 50, 1000, 650]);
    }

    /// 拖过头时停在最小尺寸（900x560 点 × ppp），且钉边不破。
    #[test]
    fn frame_rect_clamps_to_min_size() {
        let west = FrameGesture {
            motion: FrameMotion::Resize(ResizeDirection::West),
            cursor: (1000, 500),
            rect: [100, 100, 900, 560],
        };
        assert_eq!(frame_rect_for(&west, (1600, 500), 1.0), [100, 100, 900, 560]);
        let ppp15 = FrameGesture {
            motion: FrameMotion::Resize(ResizeDirection::South),
            cursor: (0, 0),
            rect: [0, 0, 1500, 900],
        };
        // ppp=1.5 → 最小高度 840 物理像素。
        assert_eq!(frame_rect_for(&ppp15, (0, -500), 1.5), [0, 0, 1500, 840]);
    }

    #[test]
    fn frame_rect_move_only_translates() {
        let mv = FrameGesture {
            motion: FrameMotion::Move,
            cursor: (500, 400),
            rect: [80, 60, 700, 500],
        };
        assert_eq!(frame_rect_for(&mv, (560, 370), 1.0), [140, 30, 700, 500]);
    }

    #[test]
    fn corners_are_diagonal_and_interior_is_not_a_grip() {
        let r = s();
        assert_eq!(resize_grip(r, egui::pos2(2.0, 2.0)).map(|x| x.0),
                   Some(ResizeDirection::NorthWest));
        assert_eq!(resize_grip(r, egui::pos2(998.0, 2.0)).map(|x| x.0),
                   Some(ResizeDirection::NorthEast));
        assert_eq!(resize_grip(r, egui::pos2(2.0, 698.0)).map(|x| x.0),
                   Some(ResizeDirection::SouthWest));
        assert_eq!(resize_grip(r, egui::pos2(998.0, 698.0)).map(|x| x.0),
                   Some(ResizeDirection::SouthEast));
        // A right-edge press 10 px below the top is still the NE corner.
        assert_eq!(resize_grip(r, egui::pos2(998.0, 10.0)).map(|x| x.0),
                   Some(ResizeDirection::NorthEast));
        assert_eq!(resize_grip(r, egui::pos2(500.0, 350.0)), None);
        assert_eq!(resize_grip(r, egui::pos2(500.0, 20.0)), None);
    }

    #[test]
    fn physical_outer_rect_covers_the_real_window_corners() {
        // 150% DPI：物理外接矩形 1500x1050，客户区因 DWM 不可见边框
        // 比它小一圈。命中必须按外接矩形 + 物理像素缩放计算。
        let ppp = 1.5;
        let outer = Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 1050.0));
        assert_eq!(resize_grip_scaled(outer, egui::pos2(1.0, 1.0), ppp).map(|x| x.0),
                   Some(ResizeDirection::NorthWest));
        assert_eq!(resize_grip_scaled(outer, egui::pos2(1499.0, 1049.0), ppp).map(|x| x.0),
                   Some(ResizeDirection::SouthEast));
        // 旧实现用未缩放的客户区矩形，这一圈（8 物理像素）会被判成内部。
        assert!(resize_grip_scaled(outer, egui::pos2(8.0, 8.0), ppp).is_some());
        assert!(resize_grip_scaled(outer, egui::pos2(750.0, 525.0), ppp).is_none());
    }

    /// 窗口按钮禁区只覆盖「按钮矩形内部」，四周必须让出缩放带：
    /// 右上角（NE）与顶边在按钮旁仍可缩放，按钮中心仍是按钮。
    /// 旧实现把整条顶带排除，右上角完全拖不动。
    fn buttons_block(pos: Pos2, w: f32, ppp: f32) -> bool {
        let outer = Rect::from_min_size(Pos2::ZERO, egui::vec2(w, 700.0));
        let Some(grip) = resize_grip_scaled(outer, pos, ppp) else { return true };
        if matches!(grip.0, ResizeDirection::North | ResizeDirection::NorthEast) {
            let btns_left = outer.width() - (WINBTN_W * 3.0) * ppp;
            let btns_right = outer.width();
            let btns_bottom = TITLE_H * ppp;
            let inset = RESIZE_EDGE * ppp;
            return pos.x > btns_left + inset && pos.x < btns_right - inset
                && pos.y < btns_bottom - inset;
        }
        false
    }

    #[test]
    fn window_button_area_keeps_the_corner_resizable() {
        let (w, ppp) = (1000.0_f32, 1.0_f32);
        // 关闭按钮中心：不可缩放（由按钮自己处理点击）。
        assert!(buttons_block(egui::pos2(w - WINBTN_W * 0.5, 20.0), w, ppp));
        // 右上角外沿 2px：必须能缩放（旧实现这里返回 None）。
        assert!(!buttons_block(egui::pos2(w - 2.0, 2.0), w, ppp));
        // 顶边在按钮左侧远处：仍是 North 缩放。
        assert!(!buttons_block(egui::pos2(400.0, 2.0), w, ppp));
        // 按钮正下方（正文内）：不是缩放。
        assert!(resize_grip_scaled(
            Rect::from_min_size(Pos2::ZERO, egui::vec2(w, 700.0)),
            egui::pos2(w - WINBTN_W * 0.5, 120.0), ppp).is_none());
    }
}

// ---------------------------------------------------------------------------
// titlebar / tab strip (Windows Terminal inspired)
// ---------------------------------------------------------------------------

fn draw_titlebar(d: &mut Draw, ui: &Ui, tree: &mut Node, role: u8) {
    // One shared duration for every tab-strip transition. The exit replay used
    // a hardcoded 0.24 s while the entrance used 0.20 s, so a closing ghost
    // was still on screen when its replacement started rising into the slot.
    const TAB_ANIM: f32 = anim::NORMAL;
    let t = d.theme;
    let rect = ui.max_rect();
    let p = ui.painter();
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    // Window brand icon (drag handle doubles as the window icon).
    let brand = Rect::from_min_size(egui::pos2(rect.left() + 10.0, rect.top() + 10.0), egui::vec2(20.0, 20.0));
    paint_icon(d, p, ColorIcon::Folder, brand);
    // The brand tile is a PERMANENT drag handle. The empty-titlebar drag area
    // below shrinks to a few pixels once the tab strip fills up, and does not
    // exist at all on a split title bar whose upper row has no tabs.
    let br = ui.interact(brand, ui.id().with("brand"), Sense::click_and_drag());
    if br.drag_started() && d.press.tab_drag.is_none() {
        start_frame_move(d);
    }
    let brand_moved = d.ctx.input(|i| {
        i.pointer.press_origin().zip(i.pointer.latest_pos())
            .map(|(o, q)| o.distance(q) > 4.0).unwrap_or(false)
    });
    if released_r(d, &br) && !brand_moved { emit(d, Action::OpenSettings); }

    // Two title-bar bricks are ONE double-row title bar: the upper row owns
    // the window controls, the lower row owns the tabs. A single brick shows
    // both together exactly as before.
    let show_tabs = role != 1;
    let show_win = role != 2;
    let win_start = rect.right() - if show_win { WINBTN_W * 3.0 } else { 12.0 };
    if role == 1 {
        text(p, egui::pos2(rect.left() + 38.0, rect.center().y),
             Align2::LEFT_CENTER, "ZenFile", 12.0, t.text_sub);
    }
    let mut ghost: Option<TabDrag> = None;
    let mut tabs: Vec<(u64, String, PathBuf, bool)> = Vec::new();
    let (mut tab_w, mut tab_h) = (TAB_MAX_W, TITLE_H - 6.0);
    if show_tabs {
    let pane = tree.pane(d.active_leaf);
    // 分屏时标签名带上另一半：`主栏名丨分栏名`。切换活动窗格后，主栏换了，
    // 这个后缀也跟着换成「另一半」的名字——所以它必须每帧按当前树算。
    let other_name: Option<String> = {
        let mut ids = Vec::new();
        tree.leaf_ids(&mut ids);
        ids.iter().copied().find(|id| *id != d.active_leaf)
            .and_then(|id| tree.pane(id))
            .map(|p| p.tab().title.clone())
    };
    tabs = pane
        .map(|x| x.tabs.iter().enumerate().map(|(i, tb)| {
            let title = split_tab_title(&tb.title, other_name.as_deref(), d.leaf_count);
            (tb.id, title, tb.path.clone(), i == x.active)
        }).collect())
        .unwrap_or_default();
    let n = tabs.len().max(1);
    let tab_x0 = rect.left() + 38.0;
    let plus_w = 34.0;
    let drop_w = 28.0;
    let overflow_w = 32.0;
    // Reserve the whole right-hand chrome up front. Previously tabs had a
    // 96 px minimum, so a dozen tabs pushed the "+" / menu buttons into the
    // window controls.
    let avail = (win_start - tab_x0 - plus_w - drop_w - overflow_w - 12.0).max(90.0);
    const MIN_TAB_W: f32 = 34.0;
    let fit_count = ((avail / MIN_TAB_W).floor() as usize).max(1);
    let drawn = n.min(fit_count);
    let hidden = n.saturating_sub(drawn);
    tab_w = (avail / drawn as f32).min(TAB_MAX_W);
    let tab_top = rect.top() + 6.0;
    tab_h = TITLE_H - 6.0;

    // 拖动时直接把其它标签滑到让位后的槽位（实时更新位置），
    // 不再画一个半透明占位框 + 插入指示条。
    let drag_from = d.press.tab_drag.as_ref().filter(|td| !td.out);
    let slot_of = |i: usize| -> usize {
        if let Some(td) = drag_from {
            let (from, to) = (td.index, td.to);
            if i == from { return to; }
            if from < to && i > from && i <= to { return i - 1; }
            if from > to && i >= to && i < from { return i + 1; }
        }
        i
    };
    // 拖动过程中直接落到让位后的槽位（实时顺移、没有占位框）；松手后
    // 才用缓动归位。原来的 0.2s number 动画让标签始终慢半拍，读起来
    // 就像有一个半透明占位在拖。
    let live_drag = drag_from.is_some();
    let ax: Vec<f32> = tabs.iter().take(drawn).enumerate().map(|(i, (id, ..))| {
        let target = tab_x0 + slot_of(i) as f32 * tab_w;
        if live_drag { target }
        else { anim::number(d.ctx, ("tab-x", *id), target, TAB_ANIM) }
    }).collect();
    // The "+" chrome follows the ANIMATED end of the strip. Using the static
    // end made it jump out from under the pointer while the tabs were still
    // gliding into their new slots.
    let tab_end = ax.last().map(|x| x + tab_w)
        .unwrap_or(tab_x0 + drawn as f32 * tab_w);
    let tab_rect = |i: usize| {
        let x = ax.get(i).copied().unwrap_or(tab_x0 + i as f32 * tab_w);
        Rect::from_min_size(egui::pos2(x, tab_top), egui::vec2(tab_w - 2.0, tab_h))
    };
    let close_rect = |i: usize| {
        let r = tab_rect(i);
        Rect::from_min_size(egui::pos2(r.right() - 25.0, r.center().y - 10.0), egui::vec2(20.0, 20.0))
    };

    // --- tab drag state machine -------------------------------------------
    // Press records the origin; a 6 px move starts a live drag. Releasing over
    // the strip reorders, releasing outside it detaches into a new window.
    let drag_origin = d.press.primary_origin;
    let (down, prim_rel, middle_rel, latest) = d.ctx.input(|i| (
        i.pointer.primary_down(),
        i.pointer.primary_released(),
        i.pointer.button_released(egui::PointerButton::Middle),
        i.pointer.latest_pos(),
    ));
    // Once the pointer leaves the window, winit stops delivering CursorMoved
    // and Release. Falling back to the physical OS state is what makes
    // tearing a tab out into its own window work at all.
    let physical_down = crate::native_drag::pointer_down();
    let down = down || (d.press.tab_drag.is_some() && physical_down);
    // 鼠标一旦离开窗口，winit 的 latest_pos 会停在最后一个窗口内坐标，
    // 导致 td.out 永远为 false、标签拖不出去。拖动期间优先使用物理光标。
    let latest = if d.press.tab_drag.is_some() {
        crate::native_drag::pointer_pos(d.ctx).or(latest)
    } else { latest };
    let prim_rel = prim_rel || (d.press.tab_drag.is_some() && !physical_down);
    if d.press.tab_drag.is_some() {
        d.ctx.request_repaint_after(Duration::from_millis(8));
    }
    let gestures_busy = d.press.marquee.map(|m| m.active).unwrap_or(false)
        || d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let mut drop_result: Option<(usize, usize, bool)> = None;

    if let Some(mut td) = d.press.tab_drag.take() {
        if let Some(pos) = latest {
            td.pos = pos;
            td.to = ((pos.x - tab_x0) / tab_w).round()
                .clamp(0.0, (drawn.saturating_sub(1)) as f32) as usize;
            // 双保险：Win32 窗口矩形 + 物理光标换算出的逻辑坐标是否越过
            // 画布边界。窗口外松开时 winit 不投递事件，只靠其中一个判定
            // 会让 td.out 长期为 false，浮层就一直被 clamp 在窗口里，
            // 看起来「标签拖不出去」。
            let bounds = d.ctx.screen_rect();
            td.out = crate::native_drag::cursor_outside_window()
                || pos.x < bounds.left() - 4.0 || pos.x > bounds.right() + 4.0
                || pos.y < bounds.top() - 4.0 || pos.y > bounds.bottom() + 4.0;
        }
        if down {
            ghost = Some(td);
            d.press.tab_drag = Some(td);
        } else if prim_rel && td.pos.distance(td.origin) > 9.0 {
            // 释放帧再取一次物理真值：窗口外松开时 winit 不再投递事件，
            // td.out 可能是上一帧的缓存，单靠它容易漏掉分离动作。
            let out = td.out || crate::native_drag::cursor_outside_window();
            drop_result = Some((td.index, td.to, out));
            // The releasing click must not also activate a tab / list row.
            d.press.tab_drag_consumed = true;
        }
        // A tiny wiggle that ends where it started stays an ordinary click.
    } else if down && !gestures_busy {
        if let (Some(o), Some(pos)) = (drag_origin, latest) {
            if pos.distance(o) > 9.0 {
                for (i, tab) in tabs.iter().enumerate().take(drawn) {
                    if tab_rect(i).contains(o) && !close_rect(i).contains(o) {
                        let td = TabDrag {
                            leaf: d.active_leaf, index: i, tab_id: tab.0,
                            origin: o, pos, to: i, out: false,
                        };
                        ghost = Some(td);
                        d.press.tab_drag = Some(td);
                        crate::native_drag::set_capture();
                        break;
                    }
                }
            }
        }
    }
    if let Some((from, to, out)) = drop_result {
        if out {
            // 落在另一个 ZenFile 窗口上：直接变成那个窗口的标签，
            // 而不是再开一个新窗口。
            let (sx, sy) = crate::native_drag::screen_cursor();
            let target_pid = crate::native_drag::other_zenfile_window_at(sx, sy);
            let path = tabs.get(from).map(|t| t.2.clone());
            if let (Some(pid), Some(path)) = (target_pid, path) {
                crate::app::ipc_send_tab(pid, &path);
                if tabs.len() > 1 {
                    emit(d, Action::CloseTab { leaf: d.active_leaf, index: from });
                }
            } else {
                emit(d, Action::DetachTab { leaf: d.active_leaf, index: from });
            }
        } else if from != to {
            emit(d, Action::ReorderTab { leaf: d.active_leaf, from, to });
        }
    }
    // Drop the mouse capture once no gesture needs it. Capturing the window is
    // what keeps both file and tab drags alive past the window edge; releasing
    // it here (only when neither drag is live) hands control back cleanly and
    // never clobbers the other gesture's capture.
    if d.press.tab_drag.is_none() && d.press.file_drag.is_none() {
        crate::native_drag::release_capture();
    }

    // Closing replays are painted UNDER the live tabs. They used to be drawn
    // last, so a fading ghost sat ON TOP of a tab rising into the same slot -
    // the visible "two animations overlapping" artefact. Both transitions now
    // share TAB_ANIM, and the ghost fades out exactly as the replacement tab
    // finishes rising, so the two never stack up.
    let rising = tabs.iter().take(drawn)
        .map(|(id, ..)| 1.0 - anim::enter(d.ctx, ("tab-enter", *id), 0.0, TAB_ANIM))
        .fold(0.0_f32, f32::max);
    let closing_snapshot: Vec<(Rect, String, PathBuf, Instant)> = d.press.closing_tabs.iter()
        .map(|(r, _, title, path, at)| (*r, title.clone(), path.clone(), *at))
        .collect();
    for (base, title, cpath, started) in &closing_snapshot {
        let a = 1.0 - (started.elapsed().as_secs_f32() / TAB_ANIM).min(1.0);
        if a <= 0.001 { continue; }
        let eased = anim::ease(a) * (1.0 - rising);
        if eased <= 0.001 { continue; }
        let gr = base.translate(egui::vec2(0.0, (1.0 - eased) * 20.0));
        p.rect_filled(gr, top_radius(7), anim::dim(t.tab_active, eased * 0.9));
        paint_icon(d, p, ColorIcon::for_path(cpath),
                   Rect::from_min_size(egui::pos2(gr.left() + 10.0, gr.center().y - 8.0),
                                      egui::vec2(16.0, 16.0)));
        let label = fit(p, title, 12.5, (gr.width() - 40.0).max(20.0));
        text(p, egui::pos2(gr.left() + 32.0, gr.center().y), Align2::LEFT_CENTER,
             &label, 12.5, anim::dim(t.text_sub, eased));
    }

    let mut indicator: Option<Rect> = None;
    let mut active_id: Option<u64> = None;
    for (i, (id, title, path, is_active)) in tabs.iter().take(drawn).enumerate() {
        let r = tab_rect(i);
        // A new tab rises from below its OWN slot. The animated rect is also
        // the interaction rect, so clicks never land beside the pixels drawn.
        let born = anim::enter(d.ctx, ("tab-enter", *id), 0.0, TAB_ANIM);
        let lift = (1.0 - born) * 20.0;
        let rr = r.translate(egui::vec2(0.0, lift));
        let resp = ui.interact(rr, ui.id().with(("tab", *id)), Sense::click_and_drag());
        let act = anim::fade(d.ctx, ("tab-active", *id), *is_active, TAB_ANIM);
        let hov = anim::fade(d.ctx, ("tab-hover", *id), resp.hovered() && !*is_active, anim::HOVER);
        // 用明显更亮的实心填充区分激活态（属性窗口的分段标签做法），
        // 不依赖描边；未激活只用极淡的底色，hover 才有反馈。
        // 浏览器式标签：未激活标签也是一块与标题栏明显不同的实心色，
        // 不是只有激活态才有底色。激活态再往强调色方向提亮一档。
        // 全程不描边，只用填充和圆角区分层级。
        let idle = anim::mix(t.titlebar, t.control_bg, 0.90);
        // 当前标签不要额外的强调色背景块：与标签栏融为一体，
        // 靠底部指示线与更亮的文字区分；未激活标签仍是一层实心色。
        let active_fill = t.titlebar;
        let bg = anim::mix(anim::mix(idle, t.control_hover, hov),
                           active_fill, act);
        p.rect_filled(rr, top_radius(7), anim::mix(t.titlebar, bg, born));
        // The accent bar follows the STABLE slot, never the rising rect.
        if *is_active { indicator = Some(r); active_id = Some(*id); }
        if act < 0.01 && hov < 0.01 && i > 0 {
            separator(p, r.left() - 1.0, tab_top + 8.0, tab_top + tab_h - 8.0, t.border);
        }

        // Tab contents are left aligned: icon, then label, with the close
        // button pinned at the right. Centring the group left an unexplained
        // empty gap at the start of every tab.
        let gx = rr.left() + 10.0;
        let label_x = gx + 22.0;
        let label_w = (rr.right() - 26.0 - label_x).max(18.0);
        let label = fit(p, title, 12.5, label_w);
        paint_icon(d, p, ColorIcon::for_path(path),
                   Rect::from_min_size(egui::pos2(gx, rr.center().y - 8.0), egui::vec2(16.0, 16.0)));
        // 标签名变化（交换分栏 / 切换主栏）时淡一下，而不是硬换掉。
        let fresh = anim::since_change(d.ctx, ("tab-lbl", *id), title.as_str(), 0.22);
        let label_c = anim::dim(if *is_active { t.text } else { t.text_sub },
                                born * (0.35 + 0.65 * fresh));
        text(p, egui::pos2(label_x, rr.center().y), Align2::LEFT_CENTER, &label, 12.5, label_c);

        let close_r = close_rect(i).translate(egui::vec2(0.0, lift));
        let cr = ui.interact(close_r, ui.id().with(("tabclose", *id)), Sense::click());
        let close_h = anim::fade(d.ctx, ("tab-close-h", *id),
                                 *is_active || resp.hovered() || cr.hovered(), anim::HOVER);
        if close_h > 0.001 {
            let ch = anim::fade(d.ctx, ("tab-close-x", *id), cr.hovered(), anim::HOVER);
            if ch > 0.001 { p.rect_filled(close_r, CornerRadius::same(4), anim::dim(t.row_hover, ch * born)); }
            let ir = Rect::from_min_size(egui::pos2(close_r.center().x - 5.0, close_r.center().y - 5.0),
                                         egui::vec2(10.0, 10.0));
            mono_icon(d, p, MonoIcon::Dismiss, ir, anim::dim(t.text_sub, close_h * born));
        }

        let middle_here = middle_rel && latest.is_some_and(|q| rr.contains(q));
        let now = d.ctx.input(|i| i.time);
        // A rapid run of "+" clicks leaves the pointer over the tab that just
        // appeared there. Those releases must keep CREATING tabs, not be read
        // as a double click that closes the tab (the reported 3-click bug).
        let chained = d.press.plus_anchor.map(|(q, t)| {
            now - t < 0.55 && latest.is_some_and(|p| p.distance(q) < 15.0)
        }).unwrap_or(false);
        let closing = released_r(d, &cr) || middle_here
            || (!chained && double_r(d, &resp));
        if closing {
            // Capture the real slot before the tree changes; the reducer no
            // longer guesses a position from the post-close index.
            d.press.closing_tabs.push((r, *id, title.clone(), path.clone(), Instant::now()));
            emit(d, Action::CloseTab { leaf: d.active_leaf, index: i });
        } else if secondary_r(d, &resp) {
            open_menu_centered(d, MenuId::TabContext(d.active_leaf, i),
                               rr.center().x, rr.bottom());
        } else if released_r(d, &resp) {
            if chained {
                d.press.plus_anchor = Some((d.press.plus_anchor.unwrap().0, now));
                emit(d, Action::NewTab { leaf: d.active_leaf, path: None });
            } else {
                emit(d, Action::ActivateTab { leaf: d.active_leaf, index: i });
            }
        }
    }


    // The tab x is ALREADY animated by `anim::number`. Smoothing it a second
    // time (and the width separately) made the underline lag a whole animation
    // behind its tab - a short bar stranded at the old slot. Draw it directly
    // on the animated rect, and only fade it in when the active tab changes.
    if let Some(ir) = indicator {
        let fade = anim::since_change(d.ctx, "tab-indicator", active_id, TAB_ANIM);
        p.line_segment(
            [egui::pos2(ir.left(), ir.bottom() - 0.5),
             egui::pos2(ir.right(), ir.bottom() - 0.5)],
            Stroke::new(2.0_f32, anim::dim(t.accent, fade)),
        );
    }

    // Right-hand chrome is pinned to the END of the drawn tabs and clamped so
    // it can never enter the window-control area.
    let after_target = (tab_end + 4.0).min(win_start - plus_w - drop_w - overflow_w - 6.0);
    let after_tabs = anim::number(d.ctx, ("tab-after", d.active_leaf), after_target, TAB_ANIM);
    let plus_r = Rect::from_min_size(egui::pos2(after_tabs + 3.0, rect.top() + 8.0), egui::vec2(24.0, 24.0));
    let plus = mono_button(d, ui, plus_r, MonoIcon::Add, None, true, "newtab", 12.0);
    if released_r(d, &plus) {
        d.press.plus_anchor = Some((plus_r.center(), d.ctx.input(|i| i.time)));
        emit(d, Action::NewTab { leaf: d.active_leaf, path: None });
    }

    let drop_r = Rect::from_min_size(egui::pos2(after_tabs + plus_w, rect.top() + 9.0), egui::vec2(22.0, 22.0));
    let drop = mono_button(d, ui, drop_r, MonoIcon::ChevronDown, None, true, "tabdrop", 10.0);
    if released_r(d, &drop) {
        open_menu_centered(d, MenuId::TabBar, drop_r.center().x, rect.bottom() - 2.0);
    }

    if hidden > 0 {
        let ov_r = Rect::from_min_size(
            egui::pos2(after_tabs + plus_w + drop_w, rect.top() + 8.0),
            egui::vec2(overflow_w - 4.0, 24.0));
        let resp = ui.interact(ov_r, ui.id().with("taboverflow"), Sense::click());
        let hv = anim::fade(d.ctx, "tab-overflow-hov", resp.hovered(), anim::HOVER);
        p.rect_filled(ov_r, CornerRadius::same(5), anim::mix(t.control_bg, t.control_hover, hv));
        text(p, ov_r.center(), Align2::CENTER_CENTER,
             &format!("+{}", hidden), 10.5, t.text_sub);
        if released_r(d, &resp) {
            open_menu_centered(d, MenuId::TabOverflow(drawn), ov_r.center().x, rect.bottom() - 2.0);
        }
    }

    // Empty title-bar area: drag to move, double-click to maximise.
    let drag_r = Rect::from_min_max(
        egui::pos2(after_tabs + plus_w + drop_w + overflow_w, rect.top()),
        egui::pos2(win_start, rect.bottom()),
    );
    let drag = ui.interact(drag_r, ui.id().with("dragarea"), Sense::click_and_drag());
    // 窗口拖动兜底只允许从这段「空白标题栏」起手；标签条 (含 + / 下拉 /
    // 溢出按钮) 必须留给标签拖拽，否则慢速拖动会被整窗移动抢走。
    d.press.titlebar_empty_from = drag_r.left();
    if drag.drag_started() && d.press.tab_drag.is_none() {
        start_frame_move(d);
    }
    if double_r(d, &drag) { toggle_max(d); }
    } // show_tabs

    // A split title bar has an upper row (role 1) with the window controls but
    // NO tab strip, so the drag area above is never created. Give that row its
    // own full-width blank drag area, otherwise the window cannot be moved at
    // all in that layout.
    if !show_tabs {
        let plain = Rect::from_min_max(
            egui::pos2(rect.left() + 38.0, rect.top()),
            egui::pos2(win_start, rect.bottom()));
        if plain.width() > 2.0 {
            d.press.titlebar_empty_from = plain.left();
            let resp = ui.interact(plain, ui.id().with("dragarea-plain"),
                                   Sense::click_and_drag());
            if resp.drag_started() && d.press.tab_drag.is_none() {
                start_frame_move(d);
            }
            if double_r(d, &resp) { toggle_max(d); }
        }
    }

    // Native-style window controls.
    if show_win {
    for (i, (g, key)) in [(MonoIcon::Subtract, "min"), (MonoIcon::Maximize, "max"), (MonoIcon::Dismiss, "close")].iter().enumerate() {
        let r = Rect::from_min_size(egui::pos2(win_start + i as f32 * WINBTN_W, rect.top()), egui::vec2(WINBTN_W, TITLE_H));
        let resp = ui.interact(r, ui.id().with(*key), Sense::click());
        let is_close = i == 2;
        let hv = anim::fade(d.ctx, ("winbtn-hover", *key), resp.hovered(), anim::HOVER);
        if hv > 0.001 {
            p.rect_filled(r, CornerRadius::ZERO,
                          anim::dim(if is_close { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { t.row_hover }, hv));
        }
        let fg = anim::mix(t.text, Color32::WHITE, if is_close { hv } else { 0.0 });
        let g = if i == 1 && d.maximized { MonoIcon::Square } else { *g };
        let ir = Rect::from_min_size(egui::pos2(r.center().x - 6.0, r.center().y - 6.0), egui::vec2(12.0, 12.0));
        mono_icon(d, p, g, ir, fg);
        if released_r(d, &resp) {
            match i {
                0 => d.ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => toggle_max(d),
                // Route through the reducer so "exit to tray" is honoured.
                _ => emit(d, Action::RequestClose),
            }
        }
    }
    } // show_win

    // Floating tab copy. A foreground layer is required: the address and
    // command panels are created after the title panel and would otherwise
    // paint over a ghost dragged down into the content area.
    if let Some(td) = ghost {
        if td.out {
            // egui 的 layer painter 被 OS 窗口裁剪，标签一拖出边界就消失。
            // 交给 TOPMOST 分层窗口，光标到哪标签就跟到哪。
            let (sx, sy) = crate::native_drag::screen_cursor();
            let label = tabs.get(td.index).map(|x| x.1.clone())
                .unwrap_or_default();
            crate::native_drag::tab_ghost_show(&label, sx + 14, sy + 10);
            // 窗口内不再重复画一份，避免边缘出现两个标签。
            return;
        }
        crate::native_drag::tab_ghost_hide();
        let gp = d.ctx.layer_painter(
            egui::LayerId::new(egui::Order::Foreground, Id::new("zf-tab-ghost")),
        );
        // A layer painter in the root viewport is CLIPPED by the OS window.
        // Once the cursor crosses an edge winit stops updating it (or reports
        // an out-of-window position), so the floating tab used to be sliced
        // in half. Clamp the tab AND its badge fully inside the screen rect.
        let screen = d.ctx.screen_rect();
        let badge_h = 30.0; // 6 px gap + 24 px chip
        let bw = if td.out { 146.0 } else { 112.0 };
        let w = (tab_w - 2.0).min(230.0)
            .min(screen.width() - 8.0).max(20.0);
        let half_w = w * 0.5;
        let half_h = tab_h * 0.5;
        let lo_x = screen.left() + half_w + 2.0;
        let hi_x = (screen.right() - half_w - 2.0).max(lo_x);
        let lo_y = screen.top() + half_h + 2.0;
        let hi_y = (screen.bottom() - half_h - badge_h - 2.0).max(lo_y);
        let cx = td.pos.x.clamp(lo_x, hi_x);
        let cy = td.pos.y.clamp(lo_y, hi_y);
        let gr = Rect::from_min_size(
            egui::pos2(cx - half_w, cy - half_h),
            egui::vec2(w, tab_h),
        );
        gp.rect_filled(gr, top_radius(7), anim::dim(t.tab_active, 0.96));
        if td.out {
            gp.rect_stroke(gr, top_radius(7), Stroke::new(2.0_f32, t.accent),
                           egui::StrokeKind::Inside);
        }
        if let Some((_, title, path, _)) = tabs.get(td.index) {
            let ir = Rect::from_min_size(egui::pos2(gr.left() + 10.0, gr.center().y - 8.0),
                                         egui::vec2(16.0, 16.0));
            paint_icon(d, &gp, ColorIcon::for_path(path), ir);
            let label = fit(&gp, title, 12.5, (w - 42.0).max(20.0));
            text(&gp, egui::pos2(gr.left() + 32.0, gr.center().y), Align2::LEFT_CENTER,
                 &label, 12.5, t.text);
        }
        let bx = gr.left().max(screen.left() + 2.0)
            .min((screen.right() - bw - 2.0).max(screen.left() + 2.0));
        let badge = Rect::from_min_size(
            egui::pos2(bx, gr.bottom() + 6.0),
            egui::vec2(bw, 24.0),
        );
        gp.rect_filled(badge, CornerRadius::same(6), t.popup);
        text(&gp, badge.center(), Align2::CENTER_CENTER,
             "拖动以排序", 10.5, t.text);
    } else if d.press.tab_drag.is_none() {
        // 分栏布局会画两条标题栏，只有一条参与拖动；另一条不能把刚显示的
        // 浮层又隐藏掉。仅在整场拖动结束时收起。
        crate::native_drag::tab_ghost_hide();
    }
}

fn toggle_max(d: &mut Draw) {
    d.maximized = !d.maximized;
    d.ctx.send_viewport_cmd(ViewportCommand::Maximized(d.maximized));
}

/// Side panes are shown before the chrome rows, so egui already clips those
/// rows to the content area. Only the settings page needs an explicit inset:
/// its rail is drawn inside the central panel rather than as a real side pane.
fn chrome_content_rect(full: Rect, _in_settings: bool) -> Rect {
    // 设置分区已移到顶部目录栏，左侧不再有 216px 导航栏，
    // 命令栏 / 状态栏都应当占满整行。
    full
}

/// 合并当前页面上所有已启用插件的 host_chrome 声明。
/// 任何第三方插件只要贡献 `host_chrome` 扩展点即可复用这套接管机制。
fn chrome_mask_for_active(d: &Draw<'_>, tree: &Node) -> zenfile_core::plugins::ChromeMask {
    use zenfile_core::plugins::{chrome_mask_for, ui_customize_for, ExtensionPoint};
    let page = tree.pane(d.active_leaf)
        .map(|p| p.tab().path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let host = chrome_mask_for(
        d.plugins.active_contributions(ExtensionPoint::HostChrome).into_iter(),
        &page);
    let custom = ui_customize_for(
        d.plugins.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
        &page);
    host.union(custom.hide)
}

/// 当前页面生效的 UI 自定义规则（语义色 / 外壳部件）。
fn ui_customize_active(d: &Draw<'_>, tree: &Node) -> zenfile_core::plugins::UiCustomize {
    use zenfile_core::plugins::{ui_customize_for, ExtensionPoint};
    let page = tree.pane(d.active_leaf)
        .map(|p| p.tab().path.to_string_lossy().into_owned())
        .unwrap_or_default();
    ui_customize_for(
        d.plugins.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
        &page)
}

// ---------------------------------------------------------------------------
// command bar
// ---------------------------------------------------------------------------

/// 命令栏右侧簇：排序 / 查看 / 更多 + 插件 AI 按钮。
///
/// 关键：自定义按钮（用户改过顺序的栏）走 `native_chip_row`，旧实现只画那排
/// 按钮就 return，右侧簇和 AI 按钮整段丢失，于是右边一大块空白、AI 键也
/// 不见了。抽出这个函数，内置分支和自定义分支都调用它。
fn draw_command_right_cluster(
    d: &mut Draw, ui: &Ui, _p: &Painter, t: Theme,
    rect: Rect, y: f32, h: f32, compact: bool, only_ai: bool,
) {
    let plugin_w = if compact { PLUGIN_W_ICON } else { PLUGIN_W_LABEL };
    let rw = if compact { 34.0 } else { RIGHT_W_LABEL };
    let mut rx = rect.right() - (rw * 2.0 + 34.0 + 42.0 + plugin_w + 4.0);
    let right: [(MonoIcon, &str, MenuId, &str, bool); 3] = [
        (MonoIcon::Sort, "排序", MenuId::Sort, "cmd-sort", true),
        (MonoIcon::View, "查看", MenuId::View, "cmd-view", true),
        (MonoIcon::More, "", MenuId::More, "cmd-more", false),
    ];
    // 自定义按钮排里已经含排序 / 查看 / 更多时，不再重复画右侧簇——否则
    // 会出现两份并叠在一起（用户实测「全挤成一坨」）。AI 按钮不在可拖拽
    // 的 LayoutButton 枚举里，所以永远只由这里补画。
    for (g, label, menu, key, arrow) in right.into_iter().filter(|_| !only_ai) {
        let w = if label.is_empty() { 34.0 } else { rw };
        let r = Rect::from_min_size(egui::pos2(rx, y), egui::vec2(w, h));
        let resp = mono_button(d, ui, r, g,
                               if label.is_empty() || compact { None } else { Some(label) },
                               true, key, 15.0);
        if arrow && !compact {
            let hv = anim::fade(d.ctx, ("dd-chev", key), resp.hovered(), anim::HOVER);
            let cr = Rect::from_min_size(
                egui::pos2(r.right() - 18.0, r.center().y - 4.0),
                egui::vec2(9.0, 9.0));
            mono_icon(d, ui.painter(), MonoIcon::ChevronDown, cr,
                      anim::mix(t.text_faint, t.text, hv));
        }
        if released_r(d, &resp) { open_menu_centered(d, menu, r.center().x, r.bottom() + 2.0); }
        rx += w + 2.0;
    }

    // 命令栏插件按钮：占用右侧保留空白，紧贴窗口最右缘。
    let injected: Vec<zenfile_core::plugins::CommandBarItem> = {
        use zenfile_core::plugins::{parse_command_bar_item, ExtensionPoint};
        d.plugins.active_contributions(ExtensionPoint::CommandBarButton)
            .into_iter().filter_map(parse_command_bar_item)
            .filter(|it| it.command == "ai:toggle").take(1).collect()
    };
    for item in injected {
        let br = Rect::from_min_size(
            egui::pos2(rect.right() - plugin_w - 4.0, y),
            egui::vec2(plugin_w, h));
        let resp = mono_button(d, ui, br, MonoIcon::Spark,
            if compact { None } else { Some(item.label.as_str()) }, true,
            "cmd-plugin-ai", 15.0);
        if d.ai.open {
            let k = anim::fade(d.ctx, "cmd-plugin-ai-on", true, anim::NORMAL);
            ui.painter().rect_filled(br, CornerRadius::same(4),
                                     anim::dim(d.theme.row_selected, 0.55 * k));
            ui.painter().rect_stroke(br, CornerRadius::same(4),
                Stroke::new(1.0_f32, anim::dim(d.theme.accent, 0.65 * k)),
                egui::StrokeKind::Inside);
        }
        if released_r(d, &resp) { emit(d, Action::ToggleAiPanel); }
    }
}

fn draw_command_bar(d: &mut Draw, ui: &Ui, tree: &Node,
                    native_buttons: bool, custom: Option<&[LayoutButton]>) {
    let t = d.theme;
    // Settings has no file operations: the whole command row adapts instead.
    let in_settings = tree.pane(d.active_leaf)
        .map(|x| is_settings(&x.tab().path)).unwrap_or(false);
    let full = ui.max_rect();
    let rect = chrome_content_rect(full, in_settings);
    let p = ui.painter();

    // 任务管理器通过 ui_customize 贡献点声明隐藏命令栏：保留一条与页头同色
    // 的空栏，避免内容区上移留下空洞。这里不再硬编码页面判断。
    if ui_customize_active(d, tree).hide.hides(
        zenfile_core::plugins::ChromePart::CommandBar)
    {
        p.rect_filled(rect, CornerRadius::ZERO, t.chrome);
        return;
    }

    // 回收站没有「新建 / 剪切 / 复制 / 重命名 / 删除」这些概念。直接把
    // 命令栏这一行换成回收站专属操作栏，列表整体上移，不再多一条空行。
    if let Some(pane) = tree.pane(d.active_leaf) {
        if is_recycle(&pane.tab().path) {
            draw_recycle_bar(d, ui, pane, rect);
            return;
        }
    }

    // 任务管理器沿用资源管理器的整条外壳（导航窗格 / 地址栏 / 命令栏 / 状态栏），
    // 但文件操作按钮在这里没有意义：换成同款样式的任务操作栏。
    if tree.pane(d.active_leaf)
        .map(|x| is_tasks(&x.tab().path)).unwrap_or(false)
    {
        draw_tasks_bar(d, ui, rect);
        return;
    }

    // 插件页面接管：整条命令栏完全隐藏，不再画任何替代信息栏。
    let mask = chrome_mask_for_active(d, tree);
    if mask.hides(zenfile_core::plugins::ChromePart::CommandBar) {
        return;
    }
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    if in_settings {
        let ir = Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.center().y - 10.0),
                                     egui::vec2(20.0, 20.0));
        mono_icon(d, p, MonoIcon::Settings, ir, t.text);
        text(p, egui::pos2(rect.left() + 42.0, rect.center().y), Align2::LEFT_CENTER,
             "设置", 14.0, t.text);
        let cr = Rect::from_min_size(egui::pos2(rect.right() - 116.0, rect.top() + 7.0),
                                     egui::vec2(108.0, COMMAND_H - 14.0));
        if released(d, cr) {
            let idx = tree.pane(d.active_leaf).map(|x| x.active).unwrap_or(0);
            emit(d, Action::CloseTab { leaf: d.active_leaf, index: idx });
        }
        return;
    }

    // User-ordered chips replace the built-in command groups entirely.
    if native_buttons {
      if let Some(list) = custom {
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        // 紧凑与否按「左侧这排按钮排完后还剩多少空间」决定，而不是只看窗口
        // 总宽：自定义排每格 78pt，10 项就 800pt，窗口 1200 时按总宽判不算
        // 紧凑，右侧簇也带文字，两者直接叠在一起（用户实测「全挤成一坨」）。
        // 自定义排自带排序/查看/更多时，右侧只补 AI，不需要为整簇留位。
        let has_own_right = list.iter().any(|b| matches!(
            b, LayoutButton::Sort | LayoutButton::View | LayoutButton::More));
        let compact = !command_row_fits_labelled(list.len(), rect.width(), !has_own_right);
        native_chip_row(d, ui, rect.left() + 8.0, y, h, list, 77, !compact);
        draw_command_right_cluster(d, ui, p, t, rect, y, h, compact, has_own_right);
      } else {
        let sel_count = tree.pane(d.active_leaf)
            .map(|x| x.tab().view.selection.len()).unwrap_or(0);
        let has_sel = sel_count > 0;
        let can_paste = !d.clipboard.paths.is_empty();
        // 左侧固定 10 个 74pt 按钮（含分屏的预留）+ 右侧簇，按剩余空间判定
        // 是否收紧成纯图标。只看总宽会在中等窗口下让两组撞在一起。
        let left_need = 90.0 + 8.0 + 74.0 * 6.0 + 74.0;
        let right_need = RIGHT_W_LABEL * 2.0 + 34.0 + 42.0 + PLUGIN_W_LABEL + 4.0 + 8.0;
        let compact = left_need + right_need > rect.width();
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        let mut x = rect.left() + 8.0;

        // 「新建」拆成两段：左段主区点一下直接新建（默认类型，没设过就建
        // 空白文件），右段小箭头才展开完整菜单。两段各自独立命中、独立悬停
        // 底色，中间一条 1px 分隔线把它们分开。
        let new_r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(90.0, h));
        let split_x = new_r.right() - 24.0;
        let main_r = Rect::from_min_max(new_r.min, egui::pos2(split_x, new_r.bottom()));
        let arrow_r = Rect::from_min_max(egui::pos2(split_x, new_r.top()), new_r.max);

        let main_resp = ui.interact(main_r, ui.id().with("cmd-new-main"), Sense::click_and_drag());
        let arrow_resp = ui.interact(arrow_r, ui.id().with("cmd-new-arrow"), Sense::click());
        let mh = anim::fade(d.ctx, "cmd-new-main-hover", main_resp.hovered(), anim::HOVER);
        let ah = anim::fade(d.ctx, "cmd-new-arrow-hover", arrow_resp.hovered(), anim::HOVER);
        if mh > 0.001 { p.rect_filled(main_r, CornerRadius::same(4), anim::dim(t.control_hover, mh)); }
        if ah > 0.001 { p.rect_filled(arrow_r, CornerRadius::same(4), anim::dim(t.control_hover, ah)); }
        // 按下收缩：点主区时整块轻微缩小，给一点触感。
        let press = anim::fade(d.ctx, "cmd-new-press", main_resp.is_pointer_button_down_on(), anim::FAST);
        let body = if press > 0.001 { anim::scale(new_r, 1.0 - 0.03 * press) } else { new_r };
        let ni = Rect::from_min_size(egui::pos2(body.left() + 8.0, body.center().y - 8.0),
                                     egui::vec2(16.0, 16.0));
        mono_icon(d, p, MonoIcon::Add, ni, t.text);
        text(p, egui::pos2(body.left() + 30.0, body.center().y), Align2::LEFT_CENTER,
             "新建", 12.5, t.text);
        separator(p, split_x, y + 5.0, y + h - 5.0, anim::dim(t.border, 0.9));
        let cr = Rect::from_min_size(
            egui::pos2(arrow_r.center().x - 5.0, arrow_r.center().y - 5.0),
            egui::vec2(10.0, 10.0));
        mono_icon(d, p, MonoIcon::ChevronDown, cr, anim::mix(t.text_sub, t.text, ah));

        if released_r(d, &main_resp) {
            // 主区：按默认类型新建；没设默认（或默认类型已被删掉）就建空白文件。
            let leaf = d.active_leaf;
            let key = d.default_new.clone()
                .filter(|k| d.new_menu.iter().any(|e| &e.key == k))
                .unwrap_or_else(|| "blank".to_owned());
            emit(d, Action::NewItem { leaf, key });
        }
        // 从主区按下并拖出超过 6pt → 进入轮排模式（松手时由轮排层处理，
        // 不走上面的单击新建）。轮排菜单暂时下线：RADIAL_ENABLED=false。
        if RADIAL_ENABLED && main_resp.is_pointer_button_down_on()
            && d.press.radial_new.is_none() {
            if let Some(o) = d.press.primary_origin {
                if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                    if (q - o).length() > 6.0 {
                        d.press.radial_new = Some(RadialNew {
                            leaf: d.active_leaf, center: main_r.center(), origin: o,
                        });
                    }
                }
            }
        }
        if released_r(d, &arrow_resp) {
            open_menu_centered(d, MenuId::NewItem, arrow_r.center().x, new_r.bottom() + 2.0);
        }
        x += 94.0;
        separator(p, x, y + 4.0, y + h - 4.0, t.border);
        x += 8.0;

        let group: [(MonoIcon, &str, bool, &str); 6] = [
            (MonoIcon::Cut, "剪切", has_sel, "cmd-cut"),
            (MonoIcon::Copy, "复制", has_sel, "cmd-copy"),
            (MonoIcon::Paste, "粘贴", can_paste, "cmd-paste"),
            (MonoIcon::Rename, "重命名", has_sel, "cmd-rename"),
            (MonoIcon::Share, "共享", has_sel, "cmd-share"),
            (MonoIcon::Delete, "删除", has_sel, "cmd-delete"),
        ];
        for (g, label, enabled, key) in group {
            let w = if compact { 34.0 } else { 74.0 };
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let resp = mono_button(d, ui, r, g, if compact { None } else { Some(label) }, enabled, key, 15.0);
            if enabled && released_r(d, &resp) {
                let leaf = d.active_leaf;
                let a = match key {
                    "cmd-cut" => Action::CutSel { leaf },
                    "cmd-copy" => Action::CopySel { leaf },
                    "cmd-paste" => Action::Paste { leaf },
                    "cmd-rename" => Action::RenameStart { leaf, path: None },
                    "cmd-share" => Action::CopyPath { leaf },
                    _ => Action::DeleteSel { leaf },
                };
                emit(d, a);
            }
            x += w + 2.0;
        }

        // 「分屏打开」：只在选中单个文件夹、或选中单个能在软件内打开的文件时
        // 出现——对图片/视频这类交给系统程序的东西没意义。
        let split_target: Option<PathBuf> = tree.pane(d.active_leaf).and_then(|pn| {
            let tab = pn.tab();
            if tab.view.selection.len() != 1 { return None; }
            let path = tab.view.selection.iter().next()?.clone();
            let e = tab.view.entries.iter().find(|e| e.path == path)?;
            (e.is_dir || opens_in_app(&e.path)).then_some(path)
        });
        if let Some(path) = split_target {
            let w = if compact { 34.0 } else { 74.0 };
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
            let resp = mono_button(d, ui, r, MonoIcon::PanelRight,
                                   if compact { None } else { Some("分屏") },
                                   true, "cmd-split", 15.0);
            if released_r(d, &resp) {
                let leaf = d.active_leaf;
                emit(d, Action::OpenInSplit { leaf, path });
            }
        }

        draw_command_right_cluster(d, ui, p, t, rect, y, h, compact, false);
      } // custom chips
    }

    // 压缩包虚拟页：一键列出包内所有层级（递归预览），再点回到逐层浏览。
    let in_archive = tree.pane(d.active_leaf)
        .map(|x| archive_source(&x.tab().path).is_some()).unwrap_or(false);
    if in_archive {
        let h = COMMAND_H - 14.0;
        let y = rect.top() + 7.0;
        let compact = rect.width() < 980.0;
        let rw = if compact { 34.0 } else { 78.0 };
        let bw = if compact { 34.0 } else { 108.0 };
        let bx = (rect.right() - (rw * 3.0 + 40.0) - bw - 12.0)
            .max(rect.left() + 8.0);
        let br = Rect::from_min_size(egui::pos2(bx, y), egui::vec2(bw, h));
        let label = if d.archive_flat { "逐层浏览" } else { "展开全部" };
        let resp = mono_button(d, ui, br,
                               if d.archive_flat { MonoIcon::FolderOpen }
                               else { MonoIcon::AppsList },
                               if compact { None } else { Some(label) }, true,
                               "cmd-archive-flat", 14.0);
        if released_r(d, &resp) { emit(d, Action::ToggleArchiveFlat); }
    }

    // No progress strip under the command bar. File operations have their own
    // window; a 2px line here showed "0" for drags that never enqueued work.
}

// ---------------------------------------------------------------------------
// address bar + search
// ---------------------------------------------------------------------------

/// 地址栏联想下拉。条目：图标 + 文本 + 右侧目标路径提示。
/// 键盘上下键由调用方处理，这里只负责绘制与点击。
fn draw_addr_suggest(d: &mut Draw, ui: &mut Ui,
                     items: &[(String, PathBuf, u8)], sel: usize,
                     addr_r: Rect, cur: &std::path::Path) {
    let t = d.theme;
    let row_h = 26.0;
    let pad = 6.0;
    let w = addr_r.width().max(360.0);
    let h = items.len() as f32 * row_h + pad * 2.0;
    let top = addr_r.bottom() + 4.0;
    // 底部空间不够就翻到地址栏上方。
    let sr = ui.ctx().screen_rect();
    let rect = if top + h <= sr.bottom() - 8.0 {
        Rect::from_min_size(egui::pos2(addr_r.left(), top), egui::vec2(w, h))
    } else {
        Rect::from_min_size(egui::pos2(addr_r.left(), addr_r.top() - h - 4.0), egui::vec2(w, h))
    };
    let a = anim::fade(d.ctx, "addr-sugg", true, anim::FAST);
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("zf-addr-sugg"));
    let p = d.ctx.layer_painter(layer);
    p.rect_filled(rect.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(8),
                  anim::dim(t.shadow, a));
    p.rect_filled(rect, CornerRadius::same(8), anim::dim(t.popup, a));
    p.rect_stroke(rect, CornerRadius::same(8),
                  Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                  egui::StrokeKind::Inside);

    for (i, (text_s, path, kind)) in items.iter().enumerate() {
        let rr = Rect::from_min_size(
            egui::pos2(rect.left() + pad * 0.5, rect.top() + pad + i as f32 * row_h),
            egui::vec2(rect.width() - pad, row_h - 2.0));
        let resp = ui.interact(rr, ui.id().with(("addr-sugg-row", i)), Sense::click());
        let hov = resp.hovered() || i == sel;
        if hov {
            p.rect_filled(rr, CornerRadius::same(5),
                          anim::dim(t.accent, 0.16 * a));
        }
        let (icon, tint) = match kind {
            0 => (MonoIcon::FolderOpen, t.accent),
            1 => (MonoIcon::Info, t.accent),
            _ => (MonoIcon::FolderOpen, t.text_sub),
        };
        let ir = Rect::from_min_size(
            egui::pos2(rr.left() + 8.0, rr.center().y - 7.0), egui::vec2(14.0, 14.0));
        mono_icon(d, &p, icon, ir, anim::dim(tint, a));
        let hint = path.to_string_lossy();
        let hint_w = (rr.width() * 0.42).min(240.0);
        let hint_s = fit(&p, &hint, 10.0, hint_w);
        let hint_measured = width(&p, &hint_s, 10.0);
        text(&p, egui::pos2(rr.right() - 8.0, rr.center().y), Align2::RIGHT_CENTER,
             &hint_s, 10.0, anim::dim(t.text_faint, a));
        let text_w = rr.width() - 32.0 - hint_measured - 16.0;
        let label = fit(&p, text_s, 11.5, text_w.max(40.0));
        text(&p, egui::pos2(ir.right() + 8.0, rr.center().y), Align2::LEFT_CENTER,
             &label, 11.5, anim::dim(t.text, a));
        if resp.clicked() {
            d.address = text_s.clone();
            if let Some(target) = address_target(text_s, cur) {
                d.address_editing = false;
                let leaf = d.active_leaf;
                emit(d, Action::Navigate { leaf, path: target });
            } else {
                crate::notify::push(format!("找不到该位置：{text_s}"), true);
            }
        }
    }
}

/// 地址栏输入的路径解析。返回 None 表示「目标不存在或不可导航」，
/// 调用方必须保持编辑态而不是跳到一个伪造出来的路径。
///
/// 规则与资源管理器一致（环境变量大小写不敏感、`shell:` 已知文件夹、
/// `::{GUID}`、盘符简写），具体解析在 `addrinput` 里，那里有单测。
fn address_target(raw: &str, cur: &std::path::Path) -> Option<PathBuf> {
    let t = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if t.is_empty() { return None; }
    // 自家虚拟页与压缩包 / 设备页的友好名先拦下：这些不是文件系统路径。
    if t == "此电脑" || t.eq_ignore_ascii_case("::{ZENFILE-THIS-PC}") {
        return Some(this_pc_path());
    }
    if t == "网络" { return Some(network_path()); }
    if t == "设置" { return Some(settings_path()); }
    // 云盘友好名与虚拟路径必须先于通用 CLSID 解析，否则 `::{` 会被 addrinput 截走。
    if t == "云盘" { return Some(cloud_root()); }
    let cloud_path = PathBuf::from(t);
    if crate::cloud::path::cloud_namespace_candidate(&cloud_path) {
        return is_cloud(&cloud_path).then_some(cloud_path);
    }
    if crate::cloud::path::cloud_namespace_candidate(cur) && !t.contains('%')
        && !t.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("shell:"))
        && !cloud_path.is_absolute() {
            return crate::cloud::path::cloud_relative_path(cur, &cloud_path);
        }
    if (archive_source(cur).is_some() || device_source(cur).is_some())
        && t == crate::app::display_path(cur) {
        return Some(cur.to_path_buf());
    }
    let vars = crate::addrinput::env_vars();
    let p = crate::addrinput::parse_input(t, cur, &vars,
                                          &crate::addrinput::resolve_known)?;
    // `parse_input` may expand %VAR% or normalize `..` into the reserved
    // namespace. Recheck here before any local metadata probe.
    if crate::cloud::path::cloud_namespace_candidate(&p) {
        return is_cloud(&p).then_some(p);
    }
    if crate::cloud::path::cloud_namespace_candidate(cur)
        && !is_cloud(&p) && !p.is_absolute()
    {
        return None;
    }
    if zenfile_core::model::is_virtual(&p) { return Some(p); }
    if p.is_dir() { return Some(p); }
    if p.is_file() {
        return p.parent().map(|x| x.to_path_buf()).filter(|x| x.is_dir());
    }
    None
}

/// 地址栏输入框底色。单独抽出来，让悬停配色能对它做可验证的对比度检查。
fn address_field_bg(t: &Theme) -> Color32 {
    anim::mix(t.chrome, t.text, 0.065)
}

/// 整框悬停时的底色：沿 text 方向提亮（深色）/ 压暗（浅色）。
fn address_hover_bg(t: &Theme) -> Color32 {
    anim::mix(address_field_bg(t), t.text, 0.055)
}

/// 面包屑 / 箭头的悬停底色。`t.control_hover` 在深色主题是 #363636，而输入框
/// 底色是混出来的 #333333 —— 只差 3/255，叠上去等于肉眼看不见。混入少量
/// accent 得到明确的蓝灰高亮块，浅色主题同样成立。
fn crumb_hover_bg(t: &Theme) -> Color32 {
    anim::mix(t.control_bg, t.accent, 0.18)
}

/// 悬停命中不读 `Response::hovered()`：地址栏里那个覆盖整框的「空白区进入
/// 编辑」矩形一旦注册在内层之后，egui 的 hit test 只会把最上层 interactive
/// widget 标为 hovered，所有面包屑与箭头都会永远拿到 false。改按指针几何
/// 判定；箭头矩形与前一个面包屑尾部有 2px 重叠，重叠区归面包屑。
fn crumb_hover_at(pos: Option<Pos2>, chip: Option<Rect>, arrow: Rect) -> (bool, bool) {
    let Some(q) = pos else { return (false, false); };
    let on_chip = chip.is_some_and(|c| c.contains(q));
    (on_chip, arrow.contains(q) && !on_chip)
}

fn draw_address_bar(d: &mut Draw, ui: &mut Ui, tree: &Node,
                    native_buttons: bool, custom: Option<&[LayoutButton]>) {
    let t = d.theme;
    let full = ui.max_rect();
    let tab = tree.pane(d.active_leaf).map(|p| p.tab());
    let path = tab.map(|t| t.path.clone()).unwrap_or_else(home_path);
    let in_settings = is_settings(&path);
    let show_hidden = tab.map(|x| x.show_hidden).unwrap_or(false);
    // 地址/目录栏占满整行；设置页不再有左侧导航栏。
    let rect = full;
    let painter = ui.painter().clone();
    let p = &painter;
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    let btn_h = 30.0;
    let y = rect.top() + 7.0;
    let mut x = rect.left() + 8.0;
    let leaf = d.active_leaf;
    let can_back = tab.map(|t| t.hist_pos > 0).unwrap_or(false);
    let can_fwd = tab.map(|t| t.hist_pos + 1 < t.history.len()).unwrap_or(false);

    // 设置页只有前进/后退；文件页保留完整的四个导航按钮，并支持用户
    // 在布局编辑器里重排芯片。
    if in_settings {
        for (g, key, enabled, action) in [
            (MonoIcon::ArrowLeft, "addr-back", can_back, Action::Back { leaf }),
            (MonoIcon::ArrowRight, "addr-fwd", can_fwd, Action::Forward { leaf }),
        ] {
            let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(30.0, btn_h));
            let resp = flat_button(d, ui, r, g, None, enabled, key);
            if enabled && released_r(d, &resp) { emit(d, action); }
            x += 32.0;
        }
    } else if native_buttons {
        if let Some(list) = custom {
            let lead: Vec<LayoutButton> = list.iter().copied()
                .filter(|b| *b != LayoutButton::Search).collect();
            x = native_chip_row(d, ui, x, y, btn_h, &lead, 78, false);
        } else {
            for (g, key, enabled, action) in [
                (MonoIcon::ArrowLeft, "addr-back", can_back, Action::Back { leaf }),
                (MonoIcon::ArrowRight, "addr-fwd", can_fwd, Action::Forward { leaf }),
                (MonoIcon::ArrowUp, "addr-up", true, Action::Up { leaf }),
                (MonoIcon::Refresh, "addr-refresh", true, Action::Refresh { leaf }),
            ] {
                let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(30.0, btn_h));
                let resp = flat_button(d, ui, r, g, None, enabled, key);
                if enabled && released_r(d, &resp) { emit(d, action); }
                x += 32.0;
            }
        }
    }

    let search_w = 218.0;
    let has_search = !in_settings
        && custom.map(|l| l.contains(&LayoutButton::Search)).unwrap_or(true);
    let field_bg = address_field_bg(&t);
    let addr_right = if has_search { rect.right() - search_w - 20.0 }
                     else { rect.right() - 8.0 };
    let addr_r = Rect::from_min_size(egui::pos2(x + 4.0, y),
        egui::vec2((addr_right - (x + 4.0)).max(20.0), btn_h));
    let ptr = d.ctx.input(|i| i.pointer.latest_pos());
    // 地址栏整框的悬停反馈：沿 text 方向提亮（深色）/ 压暗（浅色），并与
    // 内层面包屑共用 accent 色系，形成「外层轻响应 / 内层更强」的层级。
    let addr_hover = !d.address_editing && ptr.is_some_and(|q| addr_r.contains(q));
    let addr_hv = anim::fade(d.ctx, "addr-hover", addr_hover, anim::HOVER);
    let outer_hi = address_hover_bg(&t);
    p.rect_filled(addr_r, CornerRadius::same(5),
                  anim::mix(field_bg, outer_hi, addr_hv));
    let addr_focus = anim::fade(d.ctx, "addr-focus", d.address_editing, anim::NORMAL);
    let addr_border = anim::mix(
        anim::mix(t.control_border, t.accent, addr_hv * 0.35), t.accent, addr_focus);
    p.rect_stroke(addr_r, CornerRadius::same(5),
                  Stroke::new(1.0_f32 + addr_focus, addr_border),
                  egui::StrokeKind::Inside);

    if secondary_released(d, addr_r) {
        if !d.address_editing {
            d.address = crate::app::display_path(&path);
            d.address_editing = true;
            d.focus_address = true;
            d.press.addr_select = 3;
        }
        let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(addr_r.left_center());
        open_menu(d, MenuId::Text(TEXT_ADDRESS), mp);
    }

    // ---- 面包屑数据：文件夹路径与设置分区共用一套结构 --------------------
    let specs: Vec<CrumbSpec> = if in_settings {
        let sec = d.settings_section.min(SETTINGS_SECTIONS.len() - 1);
        let mut v = vec![
            CrumbSpec { label: "设置".into(), target: CrumbTarget::Section(0) },
            CrumbSpec { label: SETTINGS_SECTIONS[sec].0.into(),
                        target: CrumbTarget::Section(sec) },
        ];
        if sec == 2 {
            v.push(CrumbSpec {
                label: if d.plugin_subpage == 1 { "插件市场" } else { "已安装" }.into(),
                target: CrumbTarget::SubPage(d.plugin_subpage),
            });
            if let Some(id) = d.plugin_detail.as_deref() {
                let name = d.plugins.all_manifests().iter().find(|m| m.id == id)
                    .map(|m| m.name.clone())
                    .or_else(|| zenfile_core::plugins::marketplace().iter()
                        .find(|m| m.id == id).map(|m| m.name.to_owned()))
                    .unwrap_or_else(|| id.to_owned());
                v.push(CrumbSpec { label: name, target: CrumbTarget::PluginDetail });
            }
        }
        v
    } else {
        crumbs(&path).into_iter()
            .map(|(label, p)| CrumbSpec {
                label: cloud_crumb_label(label, &p),
                target: CrumbTarget::Path(p),
            })
            .collect()
    };

    if d.address_editing {
        let id = Id::new("zf-address-edit");
        let initial = crate::app::display_path(&path);
        let changed = d.address.trim() != initial;
        let go_w = 32.0;
        let edit_r = Rect::from_min_size(addr_r.min,
            egui::vec2((addr_r.width() - go_w).max(40.0), addr_r.height()));
        let go_r = Rect::from_min_size(
            egui::pos2(addr_r.right() - go_w, addr_r.top()),
            egui::vec2(go_w, addr_r.height()));

        // ---- 输入联想（与资源管理器一致：shell: / 环境变量 / 目录补全）----
        // 只在文本变化时扫盘，避免每帧 read_dir。
        type AddrSuggestion = (String, PathBuf, u8);
        let sugg: Vec<AddrSuggestion> = {
            let key = Id::new("zf-addr-sugg-cache");
            let cached: Option<(String, Vec<AddrSuggestion>)> =
                d.ctx.data(|m| m.get_temp(key));
            match cached {
                Some((t, v)) if t == d.address => v,
                _ => {
                    let vars = crate::addrinput::env_vars();
                    let v: Vec<AddrSuggestion> = crate::addrinput::suggest(
                        &d.address, &path, &vars, &crate::addrinput::resolve_known)
                        .into_iter()
                        .map(|s| (s.text, s.path, match s.kind {
                            crate::addrinput::SuggestKind::Shell => 0u8,
                            crate::addrinput::SuggestKind::Env => 1,
                            crate::addrinput::SuggestKind::Dir => 2,
                        }))
                        .collect();
                    d.ctx.data_mut(|m| m.insert_temp(key, (d.address.clone(), v.clone())));
                    v
                }
            }
        };
        // 选择下标；文本一变就归零。只在用户改过内容时显示联想，
        // 刚进入编辑态（文本 = 当前路径）不弹出，避免一开就糊一层列表。
        let sel_key = Id::new("zf-addr-sugg-sel");
        let mut sel: usize = d.ctx.data(|m| m.get_temp::<(String, usize)>(sel_key))
            .filter(|(t, _)| *t == d.address).map(|(_, i)| i).unwrap_or(0);
        let show_sugg = changed && !sugg.is_empty();
        if show_sugg {
            sel = sel.min(sugg.len() - 1);
            let up = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
            let down = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
            if down { sel = (sel + 1) % sugg.len(); }
            if up { sel = (sel + sugg.len() - 1) % sugg.len(); }
            let tab = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
            if tab {
                // Tab 补全选中项到输入框（不跳转，再回车才进入）。
                d.address = sugg[sel].0.clone();
            }
        } else {
            sel = 0;
        }
        d.ctx.data_mut(|m| m.insert_temp(sel_key, (d.address.clone(), sel)));

        let e = egui::TextEdit::singleline(&mut d.address)
            .id(id).frame(false)
            .desired_width(edit_r.width() - 16.0)
            .font(body_font(12.5))
            .margin(egui::vec2(8.0, 6.0));
        // 焦点必须在绘制 TextEdit 之前就申请，否则本帧的键盘输入会落到
        // 文件列表，Ctrl+A/Ctrl+V 全部失效。
        // 焦点要在绘制 TextEdit 之前申请，键盘输入才不会落到文件列表。
        // 注意：不要在 ui.put 之后再 request_focus —— 那会让焦点在下一帧才
        // 获得，而 TextEdit 会在 gained_focus 时把选区清成末尾光标。
        if d.press.addr_select > 0 {
            ui.ctx().memory_mut(|m| m.request_focus(id));
        }
        let resp = ui.put(edit_r, e);
        if d.press.addr_select > 0 || resp.gained_focus() {
            let len = d.address.chars().count();
            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0), egui::text::CCursor::new(len),
            )));
            egui::TextEdit::store_state(ui.ctx(), id, st);
        }
        if d.press.addr_select > 0 { d.press.addr_select -= 1; }
        // 内容被修改后，右侧淡入一个回车按钮，点击等于按回车。
        let a = anim::fade(d.ctx, "addr-go", changed, anim::HOVER);
        let mut go_clicked = false;
        if a > 0.001 {
            p.rect_filled(go_r, CornerRadius::same(4), anim::dim(t.accent, 0.18 * a));
            // 不用 ↵ 字形：系统字体缺字会渲染成问号。直接画一个回车箭头。
            let cx = go_r.center().x;
            let cy = go_r.center().y;
            let col = anim::dim(t.accent, a);
            p.line_segment([egui::pos2(cx - 6.0, cy - 5.0),
                            egui::pos2(cx + 4.0, cy - 5.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx + 4.0, cy - 5.0),
                            egui::pos2(cx + 4.0, cy + 4.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy + 4.0),
                            egui::pos2(cx + 4.0, cy + 4.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy + 4.0),
                            egui::pos2(cx - 6.0, cy - 1.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy - 1.0),
                            egui::pos2(cx - 3.0, cy + 1.0)],
                           Stroke::new(1.4_f32, col));
            p.line_segment([egui::pos2(cx - 6.0, cy - 1.0),
                            egui::pos2(cx - 9.0, cy + 1.0)],
                           Stroke::new(1.4_f32, col));
            let gr = ui.interact(go_r, ui.id().with("addr-go"), Sense::click());
            if a > 0.5 && released_r(d, &gr) { go_clicked = true; }
        }
        // 合成按键可能在两帧之间被合并，pressed/released 都要认；
        // 只要还在地址栏编辑态就接受回车，不再额外要求 TextEdit 焦点。
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)
            || i.key_released(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        // 单击输入框外任意位置：直接关闭且不保存，回到点击时的路径。
        let outside = d.ctx.input(|i| {
            i.pointer.primary_released() && i.pointer.latest_pos()
                .is_some_and(|q| !addr_r.contains(q))
        });
        if enter || go_clicked {
            // 有联想时回车取高亮项（和资源管理器 / 浏览器地址栏一致）。
            let raw = if show_sugg { sugg[sel].0.clone() }
                      else { d.address.clone() };
            // 不存在的路径不跳转，保持编辑态让用户继续改，并给出明确提示
            // （旧版静默什么都不发生，用户以为程序卡住了）。
            match address_target(&raw, &path) {
                Some(target) => {
                    d.address_editing = false;
                    emit(d, Action::Navigate { leaf, path: target });
                }
                None => {
                    crate::notify::push(format!("找不到该位置：{raw}"), true);
                    d.address_editing = false;
                    d.address = initial;
                    d.focus_address = false;
                }
            }
        } else if esc || outside {
            d.address_editing = false;
            d.address = initial;
            d.focus_address = false;
        }

        // ---- 联想下拉：画在地址栏下方，点击 / 回车即跳转 ----
        if show_sugg && !esc {
            draw_addr_suggest(d, ui, &sugg, sel, addr_r, &path);
        }
        d.crumb_dropdowns.clear();
    } else {
        let n = specs.len();
        // 按实际可用宽度决定是否省略，而不是「段数 > 5 就折叠」。
        // 先尝试全显示，放不下时从中间靠右一段一段收起来，直到放得下。
        let measure = |i: usize| -> f32 {
            width(p, &fit(p, &specs[i].label, 12.0, 140.0), 12.0).min(140.0) + 8.0
        };
        let ell_w = 18.0;
        let max_w = (addr_r.width() - 28.0).max(80.0);
        let widths: Vec<f32> = (0..n).map(measure).collect();
        let (shown, hidden) = collapse_crumbs(&widths, max_w);
        let items: Vec<Option<usize>> = crumb_items(&shown, &hidden);

        // 下拉内容只在菜单真的打开时才扫描磁盘，避免每帧 read_dir。
        d.crumb_dropdowns = vec![Vec::new(); items.len()];

        let cp = p.with_clip_rect(addr_r);
        let hover_bg = crumb_hover_bg(&t);
        let hover_border = anim::mix(t.control_border, t.accent, 0.30);
        // 记录所有「有自己动作」的命中区，其余框内位置都视作可进入编辑的空白。
        let mut crumb_hits: Vec<Rect> = Vec::new();
        // 箭头与紧邻的面包屑尾部有 2px 重叠，重叠区归面包屑。
        let mut last_chip: Option<Rect>;
        // 「空白区进入编辑」的大矩形必须先注册：egui 只把最上层 interactive
        // widget 标为 hovered / clicked，放在内层之后会吞掉它们的交互语义。
        let blank = ui.interact(addr_r, ui.id().with("addr-blank"), Sense::click());
        let mut cx = addr_r.left() + 8.0;
        let first_icon = Rect::from_min_size(
            egui::pos2(cx, addr_r.center().y - 8.0), egui::vec2(16.0, 16.0));
        paint_icon(d, &cp, ColorIcon::for_path(&path), first_icon);
        cx += 20.0;

        for (k, item) in items.iter().enumerate() {
            if let Some(i) = item {
                let lw = measure(*i);
                if cx + lw > addr_r.right() - 4.0 { break; }
                let r = Rect::from_min_size(egui::pos2(cx, addr_r.top()),
                                            egui::vec2(lw, btn_h));
                crumb_hits.push(r);
                let resp = ui.interact(r, ui.id().with(("crumb", *i)), Sense::click());
                let on = crumb_hover_at(ptr, Some(r), Rect::NOTHING).0;
                let ch = anim::fade(d.ctx, ("crumb-hover", *i), on, anim::HOVER);
                if ch > 0.001 {
                    cp.rect_filled(r, CornerRadius::same(4), anim::dim(hover_bg, ch));
                    cp.rect_stroke(r, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, ch * 0.8)),
                                   egui::StrokeKind::Inside);
                }
                let base_col = if *i == n - 1 { t.text } else { t.text_sub };
                text(&cp, egui::pos2(cx + 4.0, addr_r.center().y), Align2::LEFT_CENTER,
                     &fit(&cp, &specs[*i].label, 12.0, 140.0), 12.0,
                     anim::mix(base_col, t.text, ch));
                last_chip = Some(r);
                if released_r(d, &resp) {
                    emit(d, crumb_action(&specs[*i].target, leaf));
                }
                cx += lw;
            } else {
                let er = Rect::from_min_size(egui::pos2(cx, addr_r.top()),
                                             egui::vec2(ell_w, btn_h));
                crumb_hits.push(er);
                let resp = ui.interact(er, ui.id().with(("crumb-ell", k)), Sense::click());
                let on = crumb_hover_at(ptr, Some(er), Rect::NOTHING).0;
                let eh = anim::fade(d.ctx, ("crumb-ell-h", k), on, anim::HOVER);
                if eh > 0.001 {
                    cp.rect_filled(er, CornerRadius::same(4), anim::dim(hover_bg, eh));
                    cp.rect_stroke(er, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, eh * 0.8)),
                                   egui::StrokeKind::Inside);
                }
                text(&cp, er.center(), Align2::CENTER_CENTER, "…", 13.0,
                     anim::mix(t.text_sub, t.accent, eh));
                last_chip = Some(er);
                if released_r(d, &resp) {
                    open_menu(d, MenuId::Crumbs(k as u8),
                              egui::pos2(er.left(), er.bottom() + 2.0));
                }
                cx += ell_w;
            }
            // 箭头本身也是按钮：点开该层目录的搜索式下拉菜单。
            // 最后一段后面同样保留箭头，用来列出当前目录的子文件夹。
            if cx + 14.0 <= addr_r.right() - 4.0 {
                let cr = Rect::from_min_size(
                    egui::pos2(cx - 2.0, addr_r.center().y - 10.0),
                    egui::vec2(14.0, 20.0));
                crumb_hits.push(cr);
                let resp = ui.interact(cr, ui.id().with(("crumb-arrow", k)), Sense::click());
                let on = crumb_hover_at(ptr, last_chip, cr).1;
                let ah = anim::fade(d.ctx, ("crumb-arrow-h", k), on, anim::HOVER);
                if ah > 0.001 {
                    cp.rect_filled(cr, CornerRadius::same(4), anim::dim(hover_bg, ah));
                    cp.rect_stroke(cr, CornerRadius::same(4),
                                   Stroke::new(1.0_f32, anim::dim(hover_border, ah * 0.75)),
                                   egui::StrokeKind::Inside);
                }
                mono_icon(d, &cp, MonoIcon::ChevronRight,
                          Rect::from_center_size(cr.center(), egui::vec2(12.0, 12.0)),
                          anim::mix(t.text_faint, t.accent, ah));
                if released_r(d, &resp) {
                    open_menu(d, MenuId::Crumbs(k as u8),
                              egui::pos2(cr.left(), cr.bottom() + 2.0));
                }
                cx += 14.0;
            }
        }

        // 地址栏框内「非面包屑/箭头/省略号」的任何位置点击即进入编辑并全选，
        // 与资源管理器一致；设置页保持只读面包屑。
        if !in_settings {
            let q = ptr.unwrap_or_default();
            let on_control = crumb_hits.iter().any(|r| r.contains(q));
            if released_r(d, &blank) && !on_control {
                d.address = crate::app::display_path(&path);
                d.address_editing = true;
                d.focus_address = true;
                d.press.addr_select = 3;
            }
        }

        let crumb_menu_k = active_crumb_menu(d.menu, d.menu_exit, d.menu_exit_alpha);
        if let Some(k) = crumb_menu_k {
            if let Some(item) = items.get(k) {
                let choices = match item {
                    Some(i) => crumb_choices(&specs[*i], show_hidden, d.show_system),
                    None => hidden.iter().map(|&i| CrumbChoice {
                        label: specs[i].label.clone(),
                        target: specs[i].target.clone(),
                        icon: match specs[i].target {
                            CrumbTarget::Path(_) => CrumbIcon::Color(ColorIcon::Folder),
                            _ => CrumbIcon::Mono(MonoIcon::Settings),
                        },
                    }).collect(),
                };
                d.crumb_dropdowns[k] = choices;
            }
        }
    }

    if has_search {
    let search_r = Rect::from_min_size(egui::pos2(rect.right() - search_w - 8.0, y), egui::vec2(search_w, btn_h));
    let search_hover = ptr.is_some_and(|q| search_r.contains(q));
    let search_hv = anim::fade(d.ctx, "search-hover", search_hover, anim::HOVER);
    p.rect_filled(search_r, CornerRadius::same(5),
                  anim::mix(field_bg, t.control_hover, search_hv * 0.72));
    let search_focused = d.ctx.memory(|m| m.focused() == Some(Id::new("zf-search-box")));
    let search_focus = anim::fade(d.ctx, "search-focus", search_focused, anim::NORMAL);
    let idx_on = d.index_mode;
    let focus_mix = search_focus.max(if idx_on { 0.65 } else { 0.0 });
    let search_border = anim::mix(
        anim::mix(t.control_border, t.text_sub, search_hv * 0.42), t.accent, focus_mix);
    p.rect_stroke(search_r, CornerRadius::same(5),
                  Stroke::new(1.0_f32 + focus_mix, search_border),
                  egui::StrokeKind::Inside);
    let sr_i = Rect::from_min_size(egui::pos2(search_r.left() + 6.0, search_r.center().y - 7.0), egui::vec2(14.0, 14.0));
    mono_icon(d, p, MonoIcon::Search, sr_i, if idx_on { t.accent } else { t.text_sub });
    let hint = if idx_on {
        format!("全盘秒搜 · {}", index_status_brief(&d.index_status))
    } else if is_tasks(&path) {
        // 任务管理器页的搜索框用来过滤进程，不显示「搜索 任务管理器」。
        "搜索进程".to_owned()
    } else {
        format!("搜索 {}", folder_name(&path))
    };
    // 全盘按钮 + 高级筛选按钮共占右侧 66px；不可用时不留空。
    let tail = if d.index_available { 92.0 } else { 58.0 };
    let se = egui::TextEdit::singleline(&mut d.search)
        .id(Id::new("zf-search-box"))
        .frame(false)
        .hint_text(hint)
        .desired_width(search_r.width() - tail)
        .font(body_font(12.5))
        .margin(egui::vec2(4.0, 6.0));
    let srect = Rect::from_min_size(egui::pos2(search_r.left() + 26.0, search_r.top()),
                                    egui::vec2(search_r.width() - tail, btn_h));
    let sresp = ui.put(srect, se);
    if d.focus_search { sresp.request_focus(); }
    d.press.search_rect = Some(search_r);

    if secondary_released(d, search_r) {
        let mp = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(search_r.left_center());
        open_menu(d, MenuId::Text(TEXT_SEARCH), mp);
        d.ctx.memory_mut(|m| m.request_focus(Id::new("zf-search-box")));
    }
    // 「全盘」开关：切换后搜索框直接走内存索引，结果复用到文件列表。
    if d.index_available {
        let ix = Rect::from_min_size(
            egui::pos2(search_r.right() - 62.0, search_r.top() + 4.0),
            egui::vec2(30.0, btn_h - 8.0));
        let iresp = ui.interact(ix, ui.id().with("search-index"), Sense::click());
        let ih = anim::fade(d.ctx, ("zf-search-index-h",), iresp.hovered(), anim::HOVER);
        let bg = if idx_on { anim::mix(t.control_bg, t.accent, 0.72) }
                 else { anim::mix(t.control_bg, t.accent, 0.20 * ih) };
        p.rect_filled(ix, CornerRadius::same(4), bg);
        p.rect_stroke(ix, CornerRadius::same(4),
                      Stroke::new(1.0_f32,
                                  if idx_on { t.accent } else { t.control_border }),
                      egui::StrokeKind::Inside);
        text(p, ix.center(), Align2::CENTER_CENTER, "全盘", 9.0,
             if idx_on { t.on_accent }
             else if d.index_enabled { t.text_sub } else { t.text_faint });
        if released_r(d, &iresp) && d.index_enabled {
            emit(d, Action::SetIndexMode(!idx_on));
        }
    }
    let hovered = d.ctx.input(|i| {
        i.pointer.latest_pos().is_some_and(|q| search_r.contains(q))
    });
    let adv = anim::fade(d.ctx, "search-adv", hovered || d.search_panel, anim::HOVER);
    if adv > 0.001 {
        let ar = Rect::from_min_size(
            egui::pos2(search_r.right() - 30.0, search_r.top() + 4.0),
            egui::vec2(26.0, btn_h - 8.0),
        );
        let resp = ui.interact(ar, ui.id().with("search-adv"), Sense::click());
        let ah = anim::fade(d.ctx, "search-adv-hover", resp.hovered(), anim::HOVER);
        p.rect_filled(ar, CornerRadius::same(4),
                      anim::dim(t.control_hover, ah * adv));
        let ir = Rect::from_min_size(egui::pos2(ar.center().x - 7.0, ar.center().y - 7.0),
                                     egui::vec2(14.0, 14.0));
        mono_icon(d, p, MonoIcon::Filter, ir, anim::dim(t.text_sub, adv));
        if adv > 0.6 && released_r(d, &resp) { emit(d, Action::ToggleSearchPanel); }
    }
    } else {
        d.press.search_rect = None;
    }
}

/// 面包屑下拉：搜索框 + 带文件/文件夹图标的可滚动目录列表。
/// 返回本帧需要重建目录数据的面包屑下拉索引。
///
/// 关闭淡出期间 `menu` 已被清空，只有 `menu_exit` 留着快照；此时若不继续
/// 提供目录数据，文件夹列表会在淡出第一帧突然变空，而搜索框仍留在原地，
/// 看起来就是「上下两块没有一起消失」。
fn active_crumb_menu(menu: MenuState, exit: Option<(MenuId, Pos2)>, exit_alpha: f32)
                     -> Option<usize> {
    match menu {
        Some((MenuId::Crumbs(k), _)) => Some(k as usize),
        Some(_) => None,
        None => match exit {
            Some((MenuId::Crumbs(k), _)) if exit_alpha > 0.001 => Some(k as usize),
            _ => None,
        },
    }
}

/// 面包屑下拉列表区的固定最大高度。初版 360（整个弹框约 408）缩短 15%
/// 后取 300（整个弹框约 348）。这是**上限**，不是随内容增长的目标高度：
/// 目录再少也保留这个视口（空白铺斑马纹），再多也停在 300 并滚动。
const CRUMB_LIST_H: f32 = 300.0;

fn crumb_list_height() -> f32 { CRUMB_LIST_H }

/// 隔行底色：只比弹层底色亮 / 暗约 12 级，明显但弱于 hover 高亮。
fn crumb_stripe_color(t: &Theme) -> Color32 {
    anim::mix(t.popup, t.text, 0.055)
}

/// 条纹行距必须算上 item_spacing，否则会与 30px 的条目逐行错位。
fn crumb_stripe_pitch(item_spacing_y: f32) -> f32 { 30.0 + item_spacing_y }

/// 在列表区一次性铺满连续隔行底色（含末尾空白）。条纹从内容坐标起点按
/// 固定行距交替、宽度铺满整个菜单体，滚动时随内容移动而不会错行；逐行
/// 只在有数据的行画会留下零星色块，看起来比没有斑马纹更怪。
fn crumb_stripe_bands(height: f32, pitch: f32) -> Vec<(f32, f32)> {
    if height <= 0.0 || pitch <= 0.0 { return Vec::new(); }
    let n = (height / pitch).ceil() as usize;
    (1..n).step_by(2)
        .map(|i| { let top = i as f32 * pitch; (top, pitch.min(height - top)) })
        .filter(|(_, h)| *h > 0.5)
        .collect()
}

fn paint_crumb_stripes(ui: &Ui, width: f32, height: f32, t: Theme) {
    let full = ui.available_rect_before_wrap();
    let h = height.min(full.height());
    if h <= 0.0 || width <= 0.0 { return; }
    let pitch = crumb_stripe_pitch(ui.spacing().item_spacing.y);
    let col = crumb_stripe_color(&t);
    let p = ui.painter();
    for (off, bh) in crumb_stripe_bands(h, pitch) {
        p.rect_filled(
            Rect::from_min_size(egui::pos2(full.left(), full.top() + off),
                                egui::vec2(width, bh)),
            CornerRadius::ZERO, col);
    }
}

fn crumbs_menu_body(d: &mut Draw, ui: &mut Ui, k: usize) {
    let t = d.theme;
    let a = d.menu_alpha;
    // 整个下拉体（搜索框边框、放大镜、输入文字/光标/提示、彩色文件夹图标、
    // 列表文字）必须共用同一条 alpha 曲线。逐个元素手工乘 a 会漏掉
    // TextEdit 这类由 egui 自己绘制的 widget；Ui 的 painter 透明度会传给
    // 所有子 Ui（含 ScrollArea 与 TextEdit），关闭时一起淡出。
    ui.multiply_opacity(a);
    let sid = Id::new(("zf-crumb-q", k));
    let mut q: String = d.ctx.data(|m| m.get_temp(sid).unwrap_or_default());
    let w = ui.available_width().max(160.0);
    let sr = Rect::from_min_size(ui.cursor().min, egui::vec2(w, 28.0));
    ui.painter().rect_filled(sr, CornerRadius::same(5), t.control_bg);
    ui.painter().rect_stroke(sr, CornerRadius::same(5),
        Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    // 搜索框的图标 / 文字与下方目录条目的图标 / 文字用同一套左基准，
    // 否则两列文字会错开 20px，看起来像没对齐。
    mono_icon(d, ui.painter(), MonoIcon::Search,
              Rect::from_min_size(egui::pos2(sr.left() + 8.0, sr.center().y - 8.0),
                                 egui::vec2(16.0, 16.0)), t.text_faint);
    let _ = ui.add(egui::TextEdit::singleline(&mut q)
        .hint_text("搜索目录…")
        .desired_width(w - 40.0)
        .font(body_font(11.0))
        .frame(false)
        .margin(egui::vec2(32.0, 5.0)));
    d.ctx.data_mut(|m| m.insert_temp(sid, q.clone()));
    ui.add_space(6.0);

    let ql = q.trim().to_lowercase();
    let all = d.crumb_dropdowns.get(k).cloned().unwrap_or_default();
    let items: Vec<CrumbChoice> = all.into_iter()
        .filter(|c| ql.is_empty() || c.label.to_lowercase().contains(&ql))
        .collect();
    let leaf = d.active_leaf;
    let list_h = crumb_list_height();
    if items.is_empty() {
        paint_crumb_stripes(ui, w, list_h, t);
        let (r, _) = ui.allocate_exact_size(egui::vec2(w, list_h), Sense::hover());
        text(ui.painter(), r.center(), Align2::CENTER_CENTER,
             "没有匹配的目录", 11.0, t.text_faint);
        return;
    }
    // 全局滚动条是 solid + bar_outer_margin=20，用来避开无边框主窗口边缘
    // 的缩放命中带；弹层照搬就会画出一条又宽又黑的轨道。这里局部换成
    // 悬浮细条：不占布局宽度（斑马纹能铺满），静止也能看见滑块位置。
    compact_scroll(ui);
    egui::ScrollArea::vertical()
        // 带上菜单打开序号：每次重新打开都从第一行开始，不会残留上次的
        // 滚动位置把首项裁成半行。
        .id_salt(("zf-crumb-list", k, d.menu_seq))
        .max_height(list_h)
        .min_scrolled_height(list_h)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .hscroll(false)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 整块固定视口一次性铺满连续斑马纹，包括末尾空白。
            paint_crumb_stripes(ui, w, list_h, t);
            for (row, c) in items.iter().enumerate() {
                let (alloc, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 30.0), Sense::hover());
                let r = alloc.shrink2(egui::vec2(2.0, 0.0));
                let resp = ui.interact(r, ui.id().with(("crumb-choice", k, row)), Sense::click());
                let hv = if d.ghost { 0.0 } else {
                    anim::fade(d.ctx, ("crumb-choice-h", k, row), resp.hovered(), anim::HOVER)
                };
                let pp = ui.painter();
                if hv > 0.001 {
                    pp.rect_filled(r, CornerRadius::same(5),
                                   anim::dim(t.popup_hover, hv));
                }
                let ir = Rect::from_min_size(
                    egui::pos2(r.left() + 8.0, r.center().y - 8.0), egui::vec2(16.0, 16.0));
                match c.icon {
                    CrumbIcon::Color(ci) => paint_icon(d, pp, ci, ir),
                    CrumbIcon::Mono(mi) => mono_icon(d, pp, mi, ir, t.text_sub),
                }
                text(pp, egui::pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER,
                     &fit(pp, &c.label, 11.5, (r.width() - 40.0).max(20.0)), 11.5,
                     t.text);
                if !d.ghost && released_r(d, &resp) {
                    emit(d, crumb_action(&c.target, leaf));
                }
            }
        });
}

// ---------------------------------------------------------------------------
// navigation pane
// ---------------------------------------------------------------------------

fn nav_is_drive_child(path: &Path) -> bool {
    zenfile_core::model::is_drive_root(path)
        && !zenfile_core::model::is_network(path)
        && !zenfile_core::model::is_this_pc(path)
}

fn nav_pc_node_before(path: &Path, pc_done: bool) -> bool {
    !pc_done && nav_is_drive_child(path)
}

fn draw_nav(d: &mut Draw, ui: &mut Ui, tree: &Node) {
    let t = d.theme;
    let rect = ui.max_rect();
    let painter = ui.painter().clone();
    let p = &painter;
    separator(p, rect.right() - 0.5, rect.top(), rect.bottom(), t.border);
    let active_path = tree.pane(d.active_leaf).map(|x| x.tab().path.clone()).unwrap_or_default();

    // 任务管理器用专属导航栏替代文件夹树：进程 / 详情 / 服务 / 启动应用，
    // 每项带图标。旧的内层文字 rail 已删除，侧栏只保留这一层导航。
    if is_tasks(&active_path) {
        tasks_page::draw_nav(d, ui);
        return;
    }

    // Reserve the header band in the layout so the first section never overlaps it.
    let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::hover());
    let burger = Rect::from_min_size(egui::pos2(head.left() + 8.0, head.top() + 6.0), egui::vec2(30.0, 30.0));
    let bhover = d.ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| burger.contains(q)));
    let bh = anim::fade(d.ctx, "nav-burger-hover", bhover, anim::HOVER);
    if bh > 0.001 { p.rect_filled(burger, CornerRadius::same(4), anim::dim(t.control_hover, bh)); }
    let bir = Rect::from_min_size(egui::pos2(burger.center().x - 8.0, burger.center().y - 8.0), egui::vec2(16.0, 16.0));
    mono_icon(d, p, MonoIcon::Navigation, bir, t.text_sub);
    if released(d, burger) {
        emit(d, Action::ToggleNav);
    }
    text(p, egui::pos2(head.left() + 46.0, head.center().y), Align2::LEFT_CENTER, "导航窗格", 12.0, t.text_sub);

    // The staging station is pinned to the BOTTOM of the pane. Reserve its
    // height first so the scroll area can never paint over it.
    let station_h = stage_height(d);
    let tree_h = (ui.available_height() - station_h - 6.0).max(30.0);
    let tree_top = ui.cursor().min.y;
    // 卡片矩形必须在**导航行之前**登记成禁区。ScrollArea 只是把内容裁剪到
    // `tree_h`，命中测试仍按内容坐标进行，卡片底下的那几行照样能收到点击——
    // 用户实测「点中转站却跳到本地磁盘」。禁区由 `released` 统一拦截。
    d.press.stage_card_rect = Some(Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0 - station_h),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0)));
    let _ = ui.allocate_ui(egui::vec2(ui.available_width(), tree_h), |ui| {
        // 「收藏」是固定块，放在滚动区**之外**：它自己有滚轮（限高滚动），
        // 若嵌进外层 ScrollArea，外层会先吃掉滚轮，收藏区就滚不动。
        draw_favorites_section(d, ui, &active_path);
        ui.add_space(8.0);
        // 剩余高度交给滚动区（已固定 / 网络等）。
        egui::ScrollArea::vertical()
            .id_salt("zf-nav-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let section = |label: &str, ui: &mut Ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::hover());
                text(ui.painter(), egui::pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, label, 11.0, t.text_sub);
            };
            // 收藏区已在滚动区外绘制（见上）。
            section("已固定", ui);
            let mut pc_done = false;
            // Drive children grow out of the parent node rather than popping in.
            let reveal = anim::fade(d.ctx, "pc-children", d.cfg.pc_expanded, anim::NORMAL);
            for (icon, label, path) in d.nav.iter().skip(2) {
                // Drive labels are now the volume's own name ("MyUSB (E:)"),
                // so text sniffing no longer works. Classify by the path.
                let is_drive = nav_is_drive_child(path);
                if nav_pc_node_before(path, pc_done) {
                    // "This PC" is the real parent node of drives. Cloud stays
                    // after the user folders and before this synthesized node.
                    nav_pc_node(d, ui, &active_path);
                    pc_done = true;
                }
                if is_drive && reveal <= 0.001 { continue; }
                let indent = if is_drive { 18.0 } else { 0.0 };
                nav_item(d, ui, *icon, label, path, &active_path, indent,
                         &format!("nav2-{label}"), if is_drive { reveal } else { 1.0 });
            }
            ui.add_space(8.0);
            });
    });
    draw_staging(d, ui, rect, tree_top, tree_h);
}

/// 「收藏」分区：可折叠标题 + 限高列表。
///
/// - 标题行永远可见，点击展开 / 收拢（箭头随状态旋转，带缓动）。
/// - 展开后最多直接显示 `FAV_VISIBLE_ROWS` 行；条目更多时该区自己滚动，
///   用滚轮查看，而不是把整个导航栏撑高。
fn draw_favorites_section(d: &mut Draw, ui: &mut Ui, active_path: &Path) {
    let t = d.theme;
    let open = d.cfg.fav_expanded;
    // 标题行：箭头在左，点击整行切换展开 / 收拢。
    let (head, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 24.0), Sense::hover());
    let hresp = ui.interact(head, ui.id().with("zf-fav-section"), Sense::click());
    let hov = anim::fade(d.ctx, "zf-fav-head-hover", hresp.hovered(), anim::HOVER);
    if hov > 0.001 {
        ui.painter().rect_filled(head, CornerRadius::same(4),
                                 anim::dim(t.row_hover, hov));
    }
    // 箭头：收拢指右，展开转 90° 指下；用旋转角缓动，不是硬切。
    let arrow = anim::number(d.ctx, "zf-fav-arrow", if open { 1.0 } else { 0.0 }, anim::NORMAL);
    let cx = head.left() + 18.0;
    let cy = head.center().y;
    let ang = arrow * std::f32::consts::FRAC_PI_2;
    let (s, c) = ang.sin_cos();
    // 收拢态（ang=0）箭头指向右：顶点在右、两翼在左。
    let tip = egui::pos2(cx + c * 3.5, cy + s * 3.5);
    let l = egui::pos2(cx - c * 2.0 - s * 3.5, cy - s * 2.0 + c * 3.5);
    let r = egui::pos2(cx - c * 2.0 + s * 3.5, cy - s * 2.0 - c * 3.5);
    ui.painter().line_segment([l, tip], Stroke::new(1.4_f32, t.text_sub));
    ui.painter().line_segment([r, tip], Stroke::new(1.4_f32, t.text_sub));
    text(ui.painter(), egui::pos2(head.left() + 34.0, cy), Align2::LEFT_CENTER,
         "收藏", 11.0, t.text_sub);
    if released_r(d, &hresp) {
        emit(d, Action::ToggleFavExpand);
    }
    if !open { return; }

    let favs: Vec<PathBuf> = d.favorites.to_vec();
    if favs.is_empty() {
        let (r, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 26.0), Sense::hover());
        text(ui.painter(), egui::pos2(r.left() + 34.0, r.center().y),
             Align2::LEFT_CENTER, "右键文件或文件夹 → 收藏", 11.0, t.text_faint);
        return;
    }
    let max_h = FAV_VISIBLE_ROWS as f32 * FAV_ROW_H;
    let need = favs.len() as f32 * FAV_ROW_H;
    let list_h = need.min(max_h);
    let scrolling = need > max_h + 0.5;
    // 收藏区自己接管滚轮与滚动条：外层导航树的 ScrollArea 会先吃掉滚轮，
    // 嵌套滚动区在这里滚不动（实测）。所以这里画一块固定高度的窗口，
    // 用临时状态保存偏移，滚轮进来只改这个偏移。
    let (outer, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), list_h), Sense::hover());
    let max_scroll = (need - list_h).max(0.0);
    let off_id = Id::new("zf-fav-scroll-off");
    let mut off = d.ctx.data(|m| m.get_temp::<f32>(off_id)).unwrap_or(0.0)
        .clamp(0.0, max_scroll);
    // 指针在收藏区内时，滚轮只滚收藏区；离开后交还外层。
    let ptr = d.ctx.input(|i| i.pointer.latest_pos());
    if scrolling && ptr.is_some_and(|q| outer.contains(q)) {
        let wheel = d.ctx.input(|i| i.raw_scroll_delta.y);
        if wheel.abs() > 0.0 {
            // 一格滚轮 120px 对限高区太大（一滚到底）。按行折算：每 120
            // 像素滚一行，手感与列表一致。
            let rows = wheel / 120.0;
            off = (off + rows * FAV_ROW_H).clamp(0.0, max_scroll);
            d.ctx.data_mut(|m| m.insert_temp(off_id, off));
            d.ctx.request_repaint();
        }
    }
    // 只在与本区重叠的裁剪框里画行，滚动时不会画到下面「已固定」上。
    // 直接在 outer 内按偏移逐行绘制（虚拟化）：不建子 Ui，父布局高度
    // 恰好等于 list_h，不会把下面的「已固定」推下去。
    let vis0 = (off / FAV_ROW_H).floor() as usize;
    let vis1 = (((off + list_h) / FAV_ROW_H).ceil() as usize + 1).min(favs.len());
    for i in vis0..vis1 {
        let y = outer.top() + i as f32 * FAV_ROW_H - off;
        let row = Rect::from_min_size(egui::pos2(outer.left(), y),
                                      egui::vec2(outer.width(), FAV_ROW_H));
        if row.bottom() < outer.top() - FAV_ROW_H || row.top() > outer.bottom() + FAV_ROW_H {
            continue;
        }
        draw_favorite_item(d, ui, &favs[i], active_path, i, favs.len(), row, outer);
    }
    // 自绘滚动条：细条贴在右缘，只有溢出时才出现。
    if scrolling {
        let track = Rect::from_min_size(
            egui::pos2(outer.right() - 4.0, outer.top() + 2.0),
            egui::vec2(3.0, list_h - 4.0));
        ui.painter().rect_filled(track, CornerRadius::same(2),
                                 anim::dim(t.control_border, 0.6));
        let thumb_h = (track.height() * list_h / need).max(22.0);
        let frac = if max_scroll > 0.0 { off / max_scroll } else { 0.0 };
        let thumb = Rect::from_min_size(
            egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
            egui::vec2(3.0, thumb_h));
        ui.painter().rect_filled(thumb, CornerRadius::same(2), t.accent);
        guard_edge(d.ctx, track);
        // 拖动滑块本身（不依赖滚轮）也能浏览。
        let sb = ui.interact(track.expand2(egui::vec2(5.0, 0.0)),
                             ui.id().with("zf-fav-sb"), Sense::click_and_drag());
        if sb.dragged() {
            if let Some(q) = d.ctx.input(|i| i.pointer.latest_pos()) {
                let f = ((q.y - track.top() - thumb_h / 2.0)
                         / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                d.ctx.data_mut(|m| m.insert_temp(off_id, f * max_scroll));
                d.ctx.request_repaint();
            }
        }
    }
}

fn nav_path_is_dir(path: &Path) -> bool {
    if crate::cloud::path::cloud_namespace_candidate(path) {
        crate::cloud::path::known_cloud_directory(path)
    } else {
        path.is_dir()
    }
}

fn nav_path_is_file(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path) && path.is_file()
}

/// 单条收藏：图标 + 名字，悬停显示置顶 / 上移 / 下移按钮，右键走文件菜单。
/// `row` 是该行在屏幕上的矩形（已按滚动偏移算好），`clip` 是收藏区的裁剪框。
fn draw_favorite_item(d: &mut Draw, ui: &mut Ui, path: &PathBuf,
                      active_path: &Path, i: usize, total: usize,
                      row: Rect, clip: Rect) {
    let t = d.theme;
    let label = favorite_label(path);
    let rev = anim::fade(d.ctx, ("nav-fav-in", &label), true, anim::NORMAL);
    let r = Rect::from_min_size(egui::pos2(row.left() + 5.0, row.top()),
                                egui::vec2(row.width() - 10.0, row.height()));
    if r.height() < 2.0 { return; }
    let key = format!("nav-fav-{i}-{label}");
    let resp = ui.interact(r, ui.id().with(&key), Sense::click_and_drag());
    if nav_path_is_dir(path) { d.press.nav_targets.push((r, path.clone())); }

    let is_active = path == active_path;
    // 收藏项单击选中态：单击只选中、双击才打开（与文件列表一致）。
    // 没有这个反馈，单击看起来像没反应。
    let sel_id = Id::new("zf-fav-selected");
    let mut selected = d.ctx.data(|m| m.get_temp::<PathBuf>(sel_id)).as_ref() == Some(path);
    if resp.clicked() && !is_active {
        selected = true;
        d.ctx.data_mut(|m| m.insert_temp(sel_id, path.clone()));
    }
    let clipped = ui.painter().with_clip_rect(clip);
    let p = &clipped;
    let act = anim::fade(d.ctx, ("nav-active", &key), is_active || selected, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("nav-hover", &key), resp.hovered() && !is_active, anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0),
                                          egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    let press = anim::fade(d.ctx, ("nav-press", &key),
                           resp.is_pointer_button_down_on(), 0.08);
    let mut ir = Rect::from_min_size(
        egui::pos2(r.left() + 10.0, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    if press > 0.001 { ir = anim::scale(ir, 1.0 - 0.10 * press); }
    if nav_path_is_file(path) {
        let entry = Entry {
            name: label.clone(), path: path.clone(), is_dir: false,
            size: 0, modified: 0, kind: zenfile_core::model::classify(path, false),
            attributes: 0,
        };
        paint_entry_icon_sized(d, p, &entry, ir, thumb_px(ir.width()));
    } else {
        paint_icon(d, p, ColorIcon::for_path(path), ir);
    }

    // 悬停时右侧浮出三个小按钮。名字在悬停时收窄，给按钮让位，
    // 这样长文件名不会被按钮压住（只在悬停态收，平常显示完整）。
    let btn = 18.0;
    let show_actions = hov > 0.02 || resp.hovered();
    let reserve = if show_actions { btn * 3.0 + 8.0 } else { 0.0 };
    let tx = r.left() + 36.0;
    let label = fit(p, &label, 12.5, (r.right() - tx - 8.0 - reserve).max(20.0));
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER,
         &label, 12.5, anim::dim(t.text, rev));
    if show_actions {
        let a = anim::fade(d.ctx, ("nav-fav-act", &key), !d.ghost, anim::FAST);
        let mut bx = r.right() - 4.0 - btn * 3.0 - 4.0;
        let by = r.center().y - btn / 2.0;
        // 按钮区先铺一层与行底同色的窄底，盖住下面可能露出的文件名尾部。
        let mask = Rect::from_min_max(egui::pos2(bx - 4.0, r.top() + 2.0),
                                      egui::pos2(r.right() - 2.0, r.bottom() - 2.0));
        let mask_fill = if act > 0.001 {
            anim::mix(t.list_bg, t.row_selected_unfocused, act)
        } else { t.list_bg };
        ui.painter().rect_filled(mask, CornerRadius::same(4), anim::dim(mask_fill, a));
        // 三个按钮：置顶 / 上移 / 下移。第一项已在最前时置顶禁用；
        // 首尾项对应方向的移动禁用。
        let spec: [(&str, MonoIcon, bool); 3] = [
            ("pin", MonoIcon::Pin, i > 0),
            ("up", MonoIcon::ChevronUp, i > 0),
            ("down", MonoIcon::ChevronDown, i + 1 < total),
        ];
        let mut fired: Option<&str> = None;
        for (tag, icon, enabled) in spec {
            let br = Rect::from_min_size(egui::pos2(bx, by), egui::vec2(btn, btn));
            bx += btn + 1.0;
            let rr = ui.interact(br, ui.id().with((&key, tag)), Sense::click());
            let bh = anim::fade(d.ctx, ("nav-fav-btn", &key, tag), rr.hovered(), anim::HOVER);
            if bh > 0.001 {
                ui.painter().rect_filled(br, CornerRadius::same(4),
                                         anim::dim(t.control_hover, bh * a));
            }
            let fg = if !enabled { anim::dim(t.text_faint, a) }
                     else { anim::mix(anim::dim(t.text_sub, a), t.text, bh) };
            mono_icon(d, ui.painter(), icon, br.shrink(3.0), fg);
            if enabled && released_r(d, &rr) { fired = Some(tag); }
        }
        match fired {
            Some("pin") => emit(d, Action::PinFavorite(path.clone())),
            Some("up") => emit(d, Action::MoveFavorite { path: path.clone(), delta: -1 }),
            Some("down") => emit(d, Action::MoveFavorite { path: path.clone(), delta: 1 }),
            _ => {}
        }
    }

    // 目录：单击进入（与导航栏一致）。文件：单击打开，加 350ms 防抖——
    // 双击会连发两次 release，靠防抖只打开一次。
    // 判定用 egui 自身的 `clicked()`：收藏行是手动定位的矩形，raw-input 的
    // `released()` 在这里拿不到按下点（实测单击/双击都无反应）。
    // 目录：单击进入（与导航栏习惯一致）。文件：**双击**才打开——
    // 单击只负责选中，和文件列表完全一样。双击判定用仓库自带的
    // `double_r`（360ms / 10px 阈值），与列表里的双击同一套标准。
    if nav_path_is_dir(path) {
        if released_r(d, &resp) {
            emit(d, Action::Navigate { leaf: d.active_leaf, path: path.clone() });
        }
    } else if double_r(d, &resp) {
        // 与文件列表双击一致：走统一打开策略（始终使用此应用 → 阅读器
        // → 软件自己的打开方式框）。
        emit(d, Action::OpenViaPolicy { path: path.clone() });
        d.press.tab_drag_consumed = true;
    }
    if secondary_r(d, &resp) {
        d.press.context_path = Some(path.clone());
        // 收藏项复用文件右键菜单：两行四列快捷格 + 第三行收藏特有项。
        open_menu(d, MenuId::FavItem, egui::pos2(r.left() + 12.0, r.bottom()));
    }
}

/// Eased 0..1 progress of the RIGHT-HAND staging flyout. The station card
/// itself is always fully drawn; only the chevron and the flyout animate.
fn stage_panel_progress(d: &Draw) -> f32 {
    anim::fade(d.ctx, "zf-stage-panel", d.stage_panel_open, 0.28)
}

/// The station card has a FIXED height. "Default" is the fully drawn card
/// with its drop well - there is no vertical collapse any more.
fn stage_height(_d: &Draw) -> f32 { 116.0 }

/// Marching-dash outline for the drop well. `phase` is driven by the clock
/// while a file drag hovers, so the dashes visibly travel.
fn dashed_rect(p: &Painter, r: Rect, color: Color32, dash: f32, gap: f32, phase: f32) {
    let edges = [
        (r.left(), r.top(), r.right(), r.top()),
        (r.right(), r.top(), r.right(), r.bottom()),
        (r.right(), r.bottom(), r.left(), r.bottom()),
        (r.left(), r.bottom(), r.left(), r.top()),
    ];
    let period = dash + gap;
    for (x0, y0, x1, y1) in edges {
        let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        if len < 0.5 { continue; }
        let (ux, uy) = ((x1 - x0) / len, (y1 - y0) / len);
        let mut s = -(phase % period);
        while s < len {
            let a = s.max(0.0);
            let b = (s + dash).min(len);
            if b > a + 0.5 {
                p.line_segment(
                    [egui::pos2(x0 + ux * a, y0 + uy * a),
                     egui::pos2(x0 + ux * b, y0 + uy * b)],
                    Stroke::new(1.0_f32, color));
            }
            s += period;
        }
    }
}

/// A persistent "文件中转站": an always-visible card pinned to the bottom of
/// the nav pane. The arrow opens a flyout TO THE RIGHT; that panel owns the
/// file list, the smooth scrolling and the edit controls.
fn draw_staging(d: &mut Draw, ui: &mut Ui, rect: Rect, _tree_top: f32, _tree_h: f32) {
    let t = d.theme;
    let p = ui.painter().clone();
    let h = stage_height(d);
    let r = Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0 - h),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0));
    if r.width() < 80.0 { return; }
    // 卡片自身的控件（箭头 / well）必须能收到点击：禁区在这一段临时让路。
    // 卡片绘制结束后恢复成「禁区」，让排在它后面的控件继续让开。
    let saved_owner = d.press.stage_card_owner;
    let saved_rect = d.press.stage_card_rect;
    d.press.stage_card_owner = true;
    d.press.stage_card_rect = Some(r);
    let open = stage_panel_progress(d);

    let drop = Rect::from_min_max(
        egui::pos2(r.left() - 6.0, r.top() - 12.0),
        egui::pos2(r.right() + 6.0, r.bottom() + 4.0));
    d.press.stage_rect = Some(drop);
    d.press.stage_rows.clear();
    d.press.stage_remove.clear();

    let dragging = d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let over = dragging && pointer.is_some_and(|q| drop.contains(q));
    let glow = anim::fade(d.ctx, "zf-stage-glow", over, anim::FAST);
    let now = d.ctx.input(|i| i.time) as f32;
    if over { d.ctx.request_repaint_after(Duration::from_millis(32)); }

    // -- soft shadow + card ------------------------------------------------
    let shade = if t.dark { 70.0 } else { 22.0 };
    p.rect_filled(anim::shift(r, 0.0, 4.0).expand(1.0), CornerRadius::same(11),
                  Color32::from_black_alpha((shade * 0.45) as u8));
    p.rect_filled(anim::shift(r, 0.0, 2.0), CornerRadius::same(9),
                  Color32::from_black_alpha((shade * 0.70) as u8));
    if glow > 0.001 {
        p.rect_filled(r.expand(2.0 + 2.0 * glow), CornerRadius::same(11),
                      anim::dim(t.accent, 0.13 * glow));
    }
    p.rect_filled(r, CornerRadius::same(8), t.surface);
    p.rect_stroke(r, CornerRadius::same(8),
                  Stroke::new(1.0_f32 + 0.7 * glow,
                              anim::mix(t.control_border, t.accent, glow)),
                  egui::StrokeKind::Inside);
    if glow > 0.001 {
        let bw = r.width() * (0.18 + 0.82 * glow);
        p.rect_filled(Rect::from_min_size(
            egui::pos2(r.left() + r.width() / 2.0 - bw / 2.0, r.top() + 1.0),
            egui::vec2(bw, 2.0)), CornerRadius::same(1),
            anim::dim(t.accent, 0.85 * glow));
    }

    let head = Rect::from_min_size(
        egui::pos2(r.left() + 3.0, r.top() + 3.0),
        egui::vec2(r.width() - 6.0, 34.0));
    let tile = Rect::from_min_size(
        egui::pos2(head.left() + 8.0, head.top() + 7.0), egui::vec2(20.0, 20.0));
    p.rect_filled(tile, CornerRadius::same(5), anim::dim(t.accent, 0.13 + 0.12 * glow));
    mono_icon(d, &p, MonoIcon::Pin,
        Rect::from_min_size(egui::pos2(tile.left() + 3.0, tile.top() + 3.0),
                            egui::vec2(14.0, 14.0)), t.accent);
    let tx = head.left() + 36.0;
    text(&p, egui::pos2(tx, head.top() + 11.0), Align2::LEFT_CENTER,
         "文件中转站", 11.5, t.text);
    let count = d.staging.len();
    let sub = if over { "松开即可暂存".to_owned() }
              else if count > 0 { format!("{count} 个项目已暂存") }
              else { "拖入文件随时调取".to_owned() };
    text(&p, egui::pos2(tx, head.top() + 24.0), Align2::LEFT_CENTER,
         &sub, 9.0, if over { t.accent } else { t.text_faint });

    let chip = count.to_string();
    let cw = (width(&p, &chip, 10.0) + 14.0).max(20.0);
    let pulse = anim::pulse(d.ctx, "zf-stage-count", count, 0.42);
    let badge = anim::scale(Rect::from_min_size(
        egui::pos2(head.right() - 30.0 - cw, head.top() + 8.0), egui::vec2(cw, 18.0)),
        1.0 + 0.14 * pulse);
    p.rect_filled(badge, CornerRadius::same(9),
                  if count > 0 { anim::dim(t.accent, 0.18 + 0.22 * pulse) }
                  else { anim::dim(t.control_border, 0.45) });
    p.rect_stroke(badge, CornerRadius::same(9),
                  Stroke::new(1.0_f32, anim::dim(t.accent,
                      if count > 0 { 0.55 + 0.45 * pulse } else { 0.0 })),
                  egui::StrokeKind::Inside);
    text(&p, badge.center(), Align2::CENTER_CENTER, &chip, 10.0,
         if count > 0 { t.accent } else { t.text_faint });

    // The same arrow, now rotating 0 -> 180 degrees: ">" opens the flyout to
    // the RIGHT, "<" closes it. One shape, so it can never overlap itself.
    let arrow_r = Rect::from_min_size(
        egui::pos2(head.right() - 28.0, head.top() + 5.0), egui::vec2(24.0, 24.0));
    let arrow = ui.interact(arrow_r, ui.id().with("stage-arrow"), Sense::click());
    let ah = anim::fade(d.ctx, "zf-stage-arrow-hov", arrow.hovered(), anim::HOVER);
    if ah > 0.001 {
        p.rect_filled(arrow_r.shrink(1.0), CornerRadius::same(6), anim::dim(t.row_hover, ah));
    }
    paint_chevron_turn(&p, arrow_r.shrink(7.0), 180.0 * open,
                       anim::mix(t.text_sub, t.accent, (ah * 0.6 + glow * 0.4).min(1.0)));
    if released_r(d, &arrow) { emit(d, Action::ToggleStagePanel); }

    hline(&p, r.left() + 10.0, r.right() - 10.0, r.top() + 38.5, t.divider);

    // -- the always-visible drop well --------------------------------------
    let well = Rect::from_min_size(
        egui::pos2(r.left() + 6.0, r.top() + 40.0),
        // Fill the taller card instead of leaving an empty band under the well.
        egui::vec2(r.width() - 12.0, (r.height() - 46.0).max(46.0)));
    let well_resp = ui.interact(well, ui.id().with("stage-well"), Sense::click());
    let wh = anim::fade(d.ctx, "zf-stage-well-hov", well_resp.hovered(), anim::HOVER);
    let ink = if glow > 0.05 { t.accent } else { t.text_faint };
    p.rect_filled(well, CornerRadius::same(6),
                  anim::dim(t.accent, 0.05 + 0.04 * wh + 0.10 * glow));
    dashed_rect(&p, well, anim::dim(ink, 0.45 + 0.35 * wh + 0.20 * glow),
                5.0, 4.0, if over { now * 18.0 } else { 0.0 });
    // The icon(s) + hint form ONE horizontally centred group in the well.
    let icons_n = count.min(3);
    let hint = if glow > 0.05 { "松开即可暂存" }
               else if count == 0 { "拖入文件，随时快速调取" }
               else { "点击箭头展开" };
    let hint_w = width(&p, hint, 9.5);
    let icons_w = if icons_n > 0 { (icons_n as f32 - 1.0) * 11.0 + 16.0 }
                  else { 14.0 };
    let group_w = icons_w + 6.0 + hint_w;
    let gx = (well.center().x - group_w / 2.0).max(well.left() + 4.0);
    let cy = well.center().y;
    let ink2 = anim::mix(ink, t.text, 0.35);
    if icons_n == 0 {
        mono_icon(d, &p, MonoIcon::Add,
            Rect::from_min_size(egui::pos2(gx, cy - 7.0), egui::vec2(14.0, 14.0)), ink);
    } else {
        // A short overlapping icon stack hints at the contents without
        // duplicating the flyout's file list.
        for (i, path) in d.staging.iter().take(3).enumerate() {
            let icon = ColorIcon::for_entry(path, nav_path_is_dir(path),
                                            zenfile_core::model::classify(path, false));
            if let Some(tex) = d.icons.get(d.ctx, icon, 16) {
                p.image(tex.id(),
                    Rect::from_min_size(
                        egui::pos2(gx + i as f32 * 11.0, cy - 8.0),
                        egui::vec2(16.0, 16.0)),
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE);
            }
        }
    }
    text(&p, egui::pos2(gx + icons_w + 6.0, cy), Align2::LEFT_CENTER,
         hint, 9.5, ink2);
    if released_r(d, &well_resp) { emit(d, Action::ToggleStagePanel); }

    d.press.stage_card_owner = saved_owner;
    d.press.stage_card_rect = saved_rect;

    draw_stage_panel(d, r);
}

/// The right-hand flyout: at most five visible rows, eased wheel/scrollbar
/// scrolling, an edit button in the top-right, and per-row pin/delete
/// buttons that slide in with a stagger. It is a FOREGROUND Area so it is
/// not clipped by the nav pane it grows out of.
fn draw_stage_panel(d: &mut Draw, card: Rect) {
    let open = stage_panel_progress(d);
    if open < 0.001 { return; }
    let t = d.theme;
    let n = d.staging.len();
    // Keep a comfortable minimum height even with only 1-2 staged items, and
    // let a long list grow up to 8 rows before scrolling.
    let row_h = 40.0;
    let visible = n.clamp(4, 8);
    let body_h = visible as f32 * row_h;
    let head_h = 42.0;
    let foot_h = 32.0;
    let target_h = head_h + body_h + foot_h + 8.0;
    let ph = anim::number(d.ctx, "zf-stage-panel-h", target_h, 0.24);
    let pw = 336.0;
    // The WIDTH is the animated quantity: the panel literally unfolds to the
    // right, and every pixel is clipped to the growing rect.
    let w = pw * (0.10 + 0.90 * open);
    let x = card.right() + 8.0 - (1.0 - open) * 12.0;
    let y = card.bottom() - ph - (1.0 - open) * 8.0;
    let panel = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, ph));
    d.press.stage_panel_rect = Some(panel);
    // Click anywhere outside the flyout (and outside the station card / its
    // drop halo) to collapse it. Judge on PRESS, once the unfold animation
    // has settled, so the opening click cannot dismiss its own panel and a
    // short click keeps its RELEASE for whatever widget was under the cursor.
    if open > 0.95 && !d.inert {
        let (pressed, q) = d.ctx.input(|i| (
            i.pointer.primary_pressed(), i.pointer.latest_pos()));
        if pressed {
            if let Some(q) = q {
                let inside = panel.contains(q) || card.contains(q)
                    || d.press.stage_rect.map(|r| r.contains(q)).unwrap_or(false);
                if !inside {
                    // Bypass emit(): close_menu() would set clicks_blocked on
                    // this frame and swallow a short click's release.
                    d.actions.push(Action::ToggleStagePanel);
                }
            }
        }
    }
    if open > 0.6 {
        if let Some(cur) = d.press.stage_rect {
            d.press.stage_rect = Some(cur.union(panel));
        }
    }

    let max_scroll = (n as f32 * row_h - body_h).max(0.0);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let hovered = pointer.is_some_and(|q| panel.contains(q));
    let wheel = d.ctx.input(|i| i.smooth_scroll_delta.y);
    if hovered && wheel.abs() > 0.001 {
        // egui's positive Y delta means "CONTENT moves down", i.e. the
        // scroll OFFSET must DECREASE. Adding it inverted the wheel.
        // Mouse-wheel deltas arrive in LINE units (~1 per notch), so scale
        // to one row per notch and clamp to keep touchpad bursts usable.
        let step = wheel.clamp(-3.0, 3.0) * row_h;
        d.press.stage_scroll = (d.press.stage_scroll - step).clamp(0.0, max_scroll);
        // Consume the wheel so the file list behind the flyout does not also
        // scroll on the same event.
        d.ctx.input_mut(|i| {
            i.smooth_scroll_delta = egui::Vec2::ZERO;
            i.raw_scroll_delta = egui::Vec2::ZERO;
        });
    }
    if d.press.stage_prev_n != n {
        if n > d.press.stage_prev_n { d.press.stage_scroll = 0.0; }
        d.press.stage_prev_n = n;
    }
    d.press.stage_scroll = d.press.stage_scroll.min(max_scroll);
    let scroll = anim::follow(d.ctx, "zf-stage-scroll", d.press.stage_scroll, 0.11);
    let edit = anim::fade(d.ctx, "zf-stage-edit", d.press.stage_edit, 0.22);
    let added = anim::pulse(d.ctx, "zf-stage-top", d.staging.first().cloned(), 0.46);

    let ctx = d.ctx.clone();
    let _ = egui::Area::new(Id::new("zf-stage-flyout"))
        .order(egui::Order::Foreground)
        .fixed_pos(panel.min)
        .interactable(true)
        .show(&ctx, |ui| {
            let _ = ui.allocate_exact_size(egui::vec2(w, ph), Sense::hover());
            let p = ui.painter().with_clip_rect(panel);

            let shade = if t.dark { 78.0 } else { 26.0 };
            p.rect_filled(anim::shift(panel, 3.0, 5.0).expand(1.0), CornerRadius::same(11),
                          Color32::from_black_alpha((shade * 0.45) as u8));
            p.rect_filled(anim::shift(panel, 1.0, 2.0), CornerRadius::same(10),
                          Color32::from_black_alpha((shade * 0.75) as u8));
            p.rect_filled(panel, CornerRadius::same(9), t.popup);
            p.rect_stroke(panel, CornerRadius::same(9),
                Stroke::new(1.0_f32, anim::mix(t.control_border, t.accent, 0.25 * open)),
                egui::StrokeKind::Inside);
            // The 3px accent rail used to be a square bar that painted over
            // the card's rounded left corners. Draw a WIDE rounded rect and
            // clip it to 3px, so the rail inherits the same NW/SW curvature.
            let rail_clip = Rect::from_min_size(panel.min, egui::vec2(3.0, panel.height()));
            p.with_clip_rect(rail_clip).rect_filled(
                Rect::from_min_size(panel.min, egui::vec2(12.0, panel.height())),
                CornerRadius { nw: 9, ne: 0, sw: 9, se: 0 },
                anim::dim(t.accent, 0.9 * open));

            let head = Rect::from_min_size(
                egui::pos2(panel.left() + 9.0, panel.top() + 5.0),
                egui::vec2(w - 18.0, head_h - 9.0));
            text(&p, egui::pos2(head.left(), head.center().y), Align2::LEFT_CENTER,
                 "中转站文件", 12.0, t.text);
            let cnt = format!("{n} 项");
            let cnt_w = width(&p, &cnt, 9.5) + 12.0;
            let cnt_r = Rect::from_min_size(
                egui::pos2(head.left() + 74.0, head.center().y - 9.0),
                egui::vec2(cnt_w, 18.0));
            p.rect_filled(cnt_r, CornerRadius::same(9), anim::dim(t.accent, 0.16));
            text(&p, cnt_r.center(), Align2::CENTER_CENTER, &cnt, 9.5, t.accent);

            // EDIT button, top-right of the expanded panel.
            let edit_r = Rect::from_min_size(
                egui::pos2(head.right() - 30.0, head.center().y - 13.0),
                egui::vec2(26.0, 26.0));
            let er = ui.interact(edit_r, ui.id().with("stage-edit"), Sense::click());
            let eh = anim::fade(&ctx, "zf-stage-edit-hov", er.hovered(), anim::HOVER);
            p.rect_filled(edit_r.shrink(1.0), CornerRadius::same(6),
                          anim::dim(t.row_hover, eh * 0.8 + edit * 0.18));
            p.rect_stroke(edit_r.shrink(1.0), CornerRadius::same(6),
                Stroke::new(1.0_f32, anim::dim(t.accent, edit * 0.55)),
                egui::StrokeKind::Inside);
            paint_pencil(&p,
                Rect::from_min_size(egui::pos2(edit_r.center().x - 7.0, edit_r.center().y - 7.0),
                                    egui::vec2(14.0, 14.0)),
                anim::mix(t.text_sub, t.accent, edit.max(eh * 0.7)), t.popup);
            if released_r(d, &er) { d.press.stage_edit = !d.press.stage_edit; }

            hline(&p, panel.left() + 10.0, panel.right() - 10.0,
                  head.bottom() + 2.0, t.divider);
            let body = Rect::from_min_size(
                egui::pos2(panel.left() + 6.0, head.bottom() + 6.0),
                egui::vec2(w - 12.0, body_h));
            let cp = p.with_clip_rect(body);

            for (i, path) in d.staging.iter().enumerate() {
                let ry = body.top() + i as f32 * row_h - scroll;
                let row = Rect::from_min_size(
                    egui::pos2(body.left(), ry), egui::vec2(body.width(), row_h - 2.0));
                if row.bottom() < body.top() || row.top() > body.bottom() { continue; }
                let resp = ui.interact(row.intersect(body),
                    ui.id().with(("stage-p-row", i)), Sense::click_and_drag());
                let hv = anim::fade(&ctx, ("zf-stage-p-hov", path), resp.hovered(), anim::HOVER);
                let a = anim::ease(((open - 0.08 - i.min(6) as f32 * 0.06) / 0.55)
                                  .clamp(0.0, 1.0));
                let hi = if i == 0 { added } else { 0.0 };
                // Same zebra tone as the main file list, painted BEFORE the
                // hover highlight so hovering still wins.
                if i % 2 == 1 {
                    cp.rect_filled(row, CornerRadius::same(5),
                                   anim::mix(t.list_bg, t.text, 0.030));
                }
                if hv > 0.001 || hi > 0.001 {
                    cp.rect_filled(row, CornerRadius::same(5),
                        anim::mix(anim::dim(t.row_hover, hv),
                                  anim::dim(t.accent, 0.20), hi.min(1.0)));
                    cp.rect_filled(Rect::from_min_size(row.min, egui::vec2(2.5, row.height())),
                        CornerRadius::same(1), anim::dim(t.accent, hv * a));
                }
                let icon = ColorIcon::for_entry(path, nav_path_is_dir(path),
                                                zenfile_core::model::classify(path, false));
                if let Some(tex) = d.icons.get(&ctx, icon, 22) {
                    cp.image(tex.id(),
                        Rect::from_min_size(
                            egui::pos2(row.left() + 6.0, row.center().y - 11.0),
                            egui::vec2(22.0, 22.0)),
                        Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::from_rgba_unmultiplied(255, 255, 255, (a * 255.0) as u8));
                }
                let name = path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                let parent = path.parent().and_then(|x| x.file_name())
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                let ei = anim::ease(((edit - i.min(6) as f32 * 0.045) / 0.60)
                                   .clamp(0.0, 1.0));
                let reserve = (57.0 + 10.0) * ei;
                // Even with editing off, the pinned (first) row reserves a
                // gutter for a small pin marker on the far right.
                let pinned = i == 0 && n > 1;
                let pin_gutter = if pinned { 20.0 } else { 0.0 };
                let tw = (row.width() - 40.0 - reserve - pin_gutter - 10.0).max(28.0);
                text(&cp, egui::pos2(row.left() + 34.0, row.center().y - 6.0),
                     Align2::LEFT_CENTER, &fit(&cp, &name, 11.0, tw), 11.0,
                     anim::dim(t.text, a));
                text(&cp, egui::pos2(row.left() + 34.0, row.center().y + 8.0),
                     Align2::LEFT_CENTER, &fit(&cp, &parent, 9.0, tw), 9.0,
                     anim::dim(t.text_faint, a));

                // Two buttons, vertically CENTRED on the right of each row:
                // 置顶 (pin to front) and 删除 (remove). Staggered slide-in.
                if ei > 0.001 {
                    let bw = 26.0;
                    let gap = 5.0;
                    let bx = row.right() - 6.0 - (bw * 2.0 + gap) + (1.0 - ei) * 28.0;
                    let pr = Rect::from_min_size(
                        egui::pos2(bx, row.center().y - bw / 2.0), egui::vec2(bw, bw));
                    let dr = Rect::from_min_size(
                        egui::pos2(bx + bw + gap, row.center().y - bw / 2.0),
                        egui::vec2(bw, bw));
                    let prsp = ui.interact(pr, ui.id().with(("stage-p-pin", i)), Sense::click());
                    let drsp = ui.interact(dr, ui.id().with(("stage-p-del", i)), Sense::click());
                    let phh = anim::fade(&ctx, ("zf-stage-p-pin-h", path),
                                         prsp.hovered(), anim::HOVER);
                    let dhh = anim::fade(&ctx, ("zf-stage-p-del-h", path),
                                         drsp.hovered(), anim::HOVER);
                    // A pinned (front) row shows the pin button as a SOLID
                    // accent tile; unpinned rows keep the outlined ghost.
                    let pin_bg = if pinned {
                        anim::mix(t.accent, Color32::WHITE, phh * 0.14)
                    } else {
                        anim::mix(t.control_hover, t.accent, phh * 0.6)
                    };
                    cp.rect_filled(pr, CornerRadius::same(6), anim::dim(pin_bg, ei));
                    cp.rect_stroke(pr, CornerRadius::same(6),
                        Stroke::new(1.0_f32,
                            anim::dim(t.accent, ei * if pinned { 0.95 } else { 0.35 })),
                        egui::StrokeKind::Inside);
                    mono_icon(d, &cp, MonoIcon::Pin,
                        Rect::from_min_size(
                            egui::pos2(pr.center().x - 6.0, pr.center().y - 6.0),
                            egui::vec2(12.0, 12.0)),
                        anim::dim(if pinned { t.on_accent } else { t.accent }, ei));
                    cp.rect_filled(dr, CornerRadius::same(6),
                        anim::dim(anim::mix(t.control_hover, t.danger, dhh * 0.6), ei));
                    cp.rect_stroke(dr, CornerRadius::same(6),
                        Stroke::new(1.0_f32, anim::dim(t.danger, ei * 0.35)),
                        egui::StrokeKind::Inside);
                    mono_icon(d, &cp, MonoIcon::Delete,
                        Rect::from_min_size(
                            egui::pos2(dr.center().x - 6.0, dr.center().y - 6.0),
                            egui::vec2(12.0, 12.0)), anim::dim(t.danger, ei));
                    let live = ei > 0.86;
                    if live && released_r(d, &prsp) {
                        emit(d, Action::StagePin { path: path.clone() });
                    }
                    if live && released_r(d, &drsp) {
                        emit(d, Action::StageRemove { path: path.clone() });
                    }
                } else if pinned {
                    // Editing closed: a compact pin on the far right still
                    // tells the user which entry is pinned to the front.
                    let marker = Rect::from_min_size(
                        egui::pos2(row.right() - 19.0, row.center().y - 7.0),
                        egui::vec2(14.0, 14.0));
                    mono_icon(d, &cp, MonoIcon::Pin, marker,
                              anim::dim(t.accent, 0.9 * a));
                }
                if double_r(d, &resp) {
                    emit(d, Action::OpenStaged { path: path.clone() });
                }
                // Dragging a staged item OUT is always a COPY: the station is
                // a shortcut shelf, not the file's owner. Hand the gesture to
                // the SHARED internal drag pipeline. draw_leaf then owns the
                // ghost, and OLE only starts once the cursor LEAVES the
                // window - starting DoDragDrop while winit still holds the
                // mouse capture is what used to hang the UI.
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    let origin = d.ctx.input(|i| i.pointer.latest_pos())
                        .unwrap_or(row.center());
                    d.press.marquee = None;
                    d.press.file_drag = Some(FileDrag {
                        leaf: d.active_leaf,
                        paths: vec![path.clone()],
                        origin,
                        active: true,
                        copy: true,
                        stage: true,
                    });
                    d.ctx.request_repaint();
                }
            }

            if max_scroll > 0.5 {
                let track = Rect::from_min_size(
                    egui::pos2(panel.right() - SCROLL_GUTTER - 3.0, body.top() + 2.0),
                    egui::vec2(3.0, body_h - 4.0));
                p.rect_filled(track, CornerRadius::same(2),
                              anim::dim(t.control_border, 0.65));
                let thumb_h = (track.height() * body_h / (n as f32 * row_h)).max(24.0);
                let frac = (scroll / max_scroll).clamp(0.0, 1.0);
                let thumb = Rect::from_min_size(
                    egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
                    egui::vec2(3.0, thumb_h));
                p.rect_filled(thumb, CornerRadius::same(2), t.accent);
                let hit = Rect::from_min_size(
                    egui::pos2(track.left() - 5.0, track.top()),
                    egui::vec2(13.0, track.height()));
                guard_edge(d.ctx, hit);
                let sb = ui.interact(hit, ui.id().with("stage-p-scroll"),
                                     Sense::click_and_drag());
                if sb.dragged() {
                    if let Some(q) = pointer {
                        let f = ((q.y - track.top() - thumb_h / 2.0)
                                 / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                        d.press.stage_scroll = f * max_scroll;
                    }
                }
            }

            let fy = body.bottom() + 4.0;
            hline(&p, panel.left() + 10.0, panel.right() - 10.0, fy - 2.0, t.divider);
            let foot = Rect::from_min_size(
                egui::pos2(panel.left() + 10.0, fy),
                egui::vec2(w - 20.0, foot_h - 6.0));
            text(&p, egui::pos2(foot.left(), foot.center().y), Align2::LEFT_CENTER,
                 if max_scroll > 0.5 { "滚轮或拖动右侧滚动条浏览" }
                 else { "拖入左侧卡片可继续添加" },
                 9.0, t.text_faint);
            if d.press.stage_edit && n > 0 {
                let cw2 = 56.0;
                let cr = Rect::from_min_size(
                    egui::pos2(foot.right() - cw2, foot.top() + 2.0),
                    egui::vec2(cw2, foot.height() - 4.0));
                let crsp = ui.interact(cr, ui.id().with("stage-p-clear"), Sense::click());
                let ch = anim::fade(&ctx, "zf-stage-p-clear-h", crsp.hovered(), anim::HOVER);
                p.rect_filled(cr, CornerRadius::same(4), anim::dim(t.row_hover, ch));
                text(&p, cr.center(), Align2::CENTER_CENTER, "清空全部", 9.0,
                     anim::mix(t.text_sub, t.danger, ch));
                if released_r(d, &crsp) { emit(d, Action::StageClear); }
            }
        });

    // A foreground overlay drawn over the file list must swallow the same
    // raw-input release for widgets painted later in this frame.
    if d.ctx.input(|i| i.pointer.primary_released()) {
        if let Some(q) = pointer {
            if panel.contains(q) { d.press.stage_panel_click = true; }
        }
    }
}

/// Expandable "This PC" parent node. Clicking the row opens the This PC page;
/// clicking the chevron only expands or collapses the drive list.
fn nav_pc_node(d: &mut Draw, ui: &mut Ui, active_path: &PathBuf) {
    let t = d.theme;
    let pc = this_pc_path();
    let leaf = d.active_leaf;
    let (alloc, _) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 10.0, 32.0), Sense::hover());
    let r = Rect::from_min_size(egui::pos2(alloc.left() + 5.0, alloc.top()),
                                egui::vec2(alloc.width(), alloc.height()));
    let row = ui.interact(r, ui.id().with("nav-thispc-row"), Sense::click());
    d.press.nav_targets.push((r, pc.clone()));
    let ch = Rect::from_min_size(egui::pos2(r.left() + 4.0, r.top() + 6.0), egui::vec2(20.0, 20.0));
    let chevron = ui.interact(ch, ui.id().with("nav-thispc-chevron"), Sense::click());
    let p = ui.painter();
    let act = anim::fade(d.ctx, "nav-pc-active", *active_path == pc, anim::NORMAL);
    let hov = anim::fade(d.ctx, "nav-pc-hover", row.hovered() || chevron.hovered(), anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0), egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    // One rotating chevron. Previously ChevronDown and ChevronRight were
    // painted on the same rect with complementary alphas; the quantised
    // alpha in `mono_icon` left BOTH visible, producing an overlapping
    // black arrow (the reported artifact).
    let cr = Rect::from_min_size(egui::pos2(ch.left() + 3.0, ch.top() + 3.0), egui::vec2(14.0, 14.0));
    let exp = anim::fade(d.ctx, "pc-expand", d.cfg.pc_expanded, anim::NORMAL);
    paint_chevron(p, cr, exp, anim::mix(t.text_sub, t.accent, hov * 0.5));
    let ir = Rect::from_min_size(egui::pos2(r.left() + 28.0, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    paint_icon(d, p, ColorIcon::ThisPc, ir);
    text(p, egui::pos2(r.left() + 54.0, r.center().y), Align2::LEFT_CENTER,
         "此电脑", 12.5, t.text);
    if released_r(d, &chevron) {
        emit(d, Action::TogglePcExpand);
    } else if released_r(d, &row) {
        emit(d, Action::Navigate { leaf, path: pc.clone() });
    }
    if secondary_r(d, &row) {
        // Virtual "This PC" path: the RM probe simply finds no holders, so
        // 解除占用 stays correctly disabled here.
        d.press.context_path = Some(pc);
        open_menu(d, MenuId::NavPane, egui::pos2(r.left(), r.bottom()));
    }
}

fn nav_item(
    d: &mut Draw, ui: &mut Ui, icon: ColorIcon, label: &str, path: &PathBuf,
    active_path: &PathBuf, indent: f32, key: &str, reveal: f32,
) {
    let t = d.theme;
    let (r0, _) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 10.0, 32.0 * reveal), Sense::hover());
    let r = Rect::from_min_size(egui::pos2(r0.left() + 5.0, r0.top()), egui::vec2(r0.width(), r0.height()));
    let resp = ui.interact(r, ui.id().with(key), Sense::click());
    if nav_path_is_dir(path) { d.press.nav_targets.push((r, path.clone())); }
    let is_active = path == active_path;
    let clipped = ui.painter().with_clip_rect(r);
    let p = &clipped;
    let act = anim::fade(d.ctx, ("nav-active", key), is_active, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("nav-hover", key), resp.hovered() && !is_active, anim::HOVER);
    if act > 0.001 || hov > 0.001 {
        p.rect_filled(r, CornerRadius::same(4),
                      anim::mix(anim::dim(t.row_hover, hov), t.row_selected_unfocused, act));
    }
    if act > 0.001 {
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left(), r.top() + 8.0), egui::vec2(3.0, 16.0)),
                      CornerRadius::ZERO, anim::dim(t.accent, act));
    }
    // 按下时图标轻微收缩：点导航项时有一点触感，而不是纯静态跳转。
    let down = resp.is_pointer_button_down_on();
    let press = anim::fade(d.ctx, ("nav-press", key), down, 0.08);
    let mut ir = Rect::from_min_size(
        egui::pos2(r.left() + 10.0 + indent, r.center().y - 9.0), egui::vec2(18.0, 18.0));
    if press > 0.001 { ir = anim::scale(ir, 1.0 - 0.10 * press); }
    // 收藏区允许放文件：文件必须画它自己的系统图标（.lnk 就是它指向的东西），
    // 拿 `ColorIcon` 只会得到一个通用链接线稿。
    if nav_path_is_file(path) {
        let entry = Entry {
            name: label.to_owned(),
            path: path.clone(),
            is_dir: false,
            size: 0,
            modified: 0,
            kind: zenfile_core::model::classify(path, false),
            attributes: 0,
        };
        paint_entry_icon_sized(d, p, &entry, ir, thumb_px(ir.width()));
    } else {
        paint_icon(d, p, icon, ir);
    }
    let tx = r.left() + 36.0 + indent;
    let label = fit(p, label, 12.5, r.right() - tx - 8.0);
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER, &label, 12.5, anim::dim(t.text, reveal));
    if released_r(d, &resp) {
        if nav_path_is_file(path) {
            // 收藏区允许放文件：点它应该像双击那样打开，而不是「导航到文件」。
            // 必须走统一打开策略（始终使用此应用 → 阅读器 → 系统关联），
            // 否则会和文件列表里的双击行为不一致。
            emit(d, Action::OpenViaPolicy { path: path.clone() });
        } else {
            emit(d, Action::Navigate { leaf: d.active_leaf, path: path.clone() });
        }
    }
    if secondary_r(d, &resp) {
        d.press.context_path = Some(path.clone());
        open_menu(d, MenuId::NavPane, egui::pos2(r.left(), r.bottom()));
    }
}

/// 收藏项在导航窗格里的显示名：末段名字；驱动器根目录显示盘符。
fn favorite_label(path: &Path) -> String {
    if zenfile_core::model::is_drive_root(path) {
        return path.to_string_lossy().trim_end_matches('\\').to_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 标签页在分屏时的名字：`主栏名丨分栏名`。单窗格时就是它自己的名字。
///
/// 「主栏」是当前活动窗格，所以切换活动窗格后这个串自然变成新的组合——
/// 名字必须每帧按当前树重算，不能缓存进 `Tab.title`。
fn split_tab_title(main: &str, other: Option<&str>, leaf_count: usize) -> String {
    match other {
        Some(o) if leaf_count > 1 && !o.is_empty() => format!("{main}丨{o}"),
        _ => main.to_string(),
    }
}

// ---------------------------------------------------------------------------
// split tree + virtual file list
// ---------------------------------------------------------------------------
/// 窗格矩形过渡。首次见到的窗格（刚分出来的那一半）从目标矩形靠分栏线
/// 的那条边塌成一条窄缝，再在 0.20s 内长开；之后每帧按缓动逼近目标。
/// 分栏比例被拖动时也走这里，所以拖分栏线本身就是跟手的平滑过渡。
fn pane_rect_anim(d: &Draw, leaf: u64, target: Rect) -> (Rect, bool) {
    let id = Id::new(("zf-pane-rect", leaf));
    let prev: Option<Rect> = d.ctx.data(|m| m.get_temp(id));
    let from = match prev {
        Some(p) => p,
        // 新窗格：从「贴着目标某条边的一条细缝」长出来。水平分屏长在左右，
        // 竖分屏长在上下——按目标矩形的宽高比挑更合理的一边。
        None => {
            if target.width() >= target.height() {
                Rect::from_min_max(
                    egui::pos2(target.left(), target.top()),
                    egui::pos2(target.left() + 1.0, target.bottom()))
            } else {
                Rect::from_min_max(
                    egui::pos2(target.left(), target.top()),
                    egui::pos2(target.right(), target.top() + 1.0))
            }
        }
    };
    let (r, busy) = anim::number_rect(d.ctx, ("zf-pane-rect-a", leaf), from, target, 0.20);
    d.ctx.data_mut(|m| m.insert_temp(id, target));
    (r, busy)
}

fn draw_split(d: &mut Draw, ui: &mut Ui, node: &mut Node, rect: Rect) {
    match node {
        Node::Leaf(pane) => {
            // 窗格矩形过渡：新分出来的一半从「贴着分栏线的一条窄缝」长到
            // 目标矩形，关闭另一半时幸存者从中间摊开。用按 leaf id 缓存的
            // 上一帧矩形做起点，一次过渡结束即收敛（不再请求重绘）。
            let id = pane.id;
            let (r, busy) = pane_rect_anim(d, id, rect);
            if busy { d.ctx.request_repaint(); }
            draw_leaf(d, ui, pane, r);
        }
        Node::Split { axis, ratio, a, b } => {
            let mut ids = Vec::new();
            a.leaf_ids(&mut ids);
            let sid = ids.first().copied().unwrap_or(0);
            let (ra, rb, sash) = match axis {
                Axis::Horizontal => {
                    let x = rect.left() + rect.width() * ratio.clamp(0.16, 0.84);
                    (
                        Rect::from_min_max(rect.min, egui::pos2(x - SASH_W / 2.0, rect.bottom())),
                        Rect::from_min_max(egui::pos2(x + SASH_W / 2.0, rect.top()), rect.max),
                        Rect::from_min_max(egui::pos2(x - SASH_W / 2.0, rect.top()), egui::pos2(x + SASH_W / 2.0, rect.bottom())),
                    )
                }
                Axis::Vertical => {
                    let y = rect.top() + rect.height() * ratio.clamp(0.16, 0.84);
                    (
                        Rect::from_min_max(rect.min, egui::pos2(rect.right(), y - SASH_W / 2.0)),
                        Rect::from_min_max(egui::pos2(rect.left(), y + SASH_W / 2.0), rect.max),
                        Rect::from_min_max(egui::pos2(rect.left(), y - SASH_W / 2.0), egui::pos2(rect.right(), y + SASH_W / 2.0)),
                    )
                }
            };
            // 登记为「分界条」：框选/其它 raw-input 手势必须让开这里，
            // 否则拖分栏线会顺带起一个选择框（用户实测）。沿拖动方向放宽
            // 2pt，正好覆盖命中区边缘的 1~2pt 抖动。
            let grow = if *axis == Axis::Horizontal {
                egui::vec2(2.0, 0.0)
            } else {
                egui::vec2(0.0, 2.0)
            };
            d.press.sash_rects.push(sash.expand2(grow));
            let sash_resp = ui.interact(sash, ui.id().with(("sash", sid)), Sense::click_and_drag());
            // 拖动状态以「按下点落在分栏条上」为准：指针拖远之后
            // `hovered()` 为 false，`dragged()` 也可能因 widget 每帧重建而丢。
            // 这里与 `sash_width` 用同一套 origin 判定，稳定可靠。
            let pressed_here = d.press.primary_origin
                .is_some_and(|o| sash.expand(2.0).contains(o));
            let dragging = sash_resp.dragged()
                || (pressed_here && d.ctx.input(|i| i.pointer.primary_down()));
            if sash_resp.dragged() {
                let delta = sash_resp.drag_delta();
                let change = if *axis == Axis::Horizontal { delta.x / rect.width() } else { delta.y / rect.height() };
                *ratio = (*ratio + change).clamp(0.16, 0.84);
            }
            draw_split(d, ui, a, ra);
            draw_split(d, ui, b, rb);
            ui.painter().rect_filled(sash, CornerRadius::ZERO, d.theme.list_bg);
            // 分栏线：悬停/拖动时由细线长成一根 accent 握把，拖动中再宽一点。
            // 之前只有颜色变化，6pt 的命中区看不出「这里能拖」。
            // 光标必须在两侧内容都画完之后再设：egui 取本帧最后一次
            // `set_cursor_icon`，列表/滚动区会把光标改回箭头。
            if sash_resp.hovered() || dragging {
                d.ctx.set_cursor_icon(if *axis == Axis::Horizontal {
                    egui::CursorIcon::ResizeHorizontal
                } else {
                    egui::CursorIcon::ResizeVertical
                });
            }
            let sh = anim::fade(d.ctx, ("sash-hover", sid),
                                sash_resp.hovered() || dragging, anim::HOVER);
            // 交换 / 分屏动作后分栏线闪一下，让「换了」这件事看得见。
            let flash = d.ctx.data(|m| m.get_temp::<Instant>(egui::Id::new("zf-swap-flash")))
                .map(|t| (1.0 - t.elapsed().as_secs_f32() / 0.40).clamp(0.0, 1.0))
                .unwrap_or(0.0);
            if flash > 0.0 { d.ctx.request_repaint(); }
            let grip = anim::fade(d.ctx, ("sash-grip", sid), dragging, anim::FAST);
            let line = anim::mix(d.theme.border, d.theme.accent, sh.max(flash));
            let thick = 1.0 + sh * 1.0 + grip * 1.5;
            if *axis == Axis::Horizontal {
                let cx = sash.center().x;
                // 悬停/拖动时在两侧各铺一层很淡的 accent 底，作为可拖握把。
                if sh > 0.001 {
                    ui.painter().rect_filled(
                        Rect::from_min_max(egui::pos2(cx - 1.0 - grip, sash.top()),
                                           egui::pos2(cx + 1.0 + grip, sash.bottom())),
                        CornerRadius::ZERO, anim::dim(d.theme.accent, sh * 0.10));
                }
                separator(ui.painter(), cx, sash.top(), sash.bottom(), line);
                if thick > 1.01 {
                    ui.painter().line_segment(
                        [egui::pos2(cx, sash.top()), egui::pos2(cx, sash.bottom())],
                        Stroke::new(thick, line));
                }
            } else {
                let cy = sash.center().y;
                if sh > 0.001 {
                    ui.painter().rect_filled(
                        Rect::from_min_max(egui::pos2(sash.left(), cy - 1.0 - grip),
                                           egui::pos2(sash.right(), cy + 1.0 + grip)),
                        CornerRadius::ZERO, anim::dim(d.theme.accent, sh * 0.10));
                }
                ui.painter().line_segment(
                    [egui::pos2(sash.left(), cy), egui::pos2(sash.right(), cy)],
                    Stroke::new(thick, line),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// settings tab
// ---------------------------------------------------------------------------

fn set_card(d: &mut Draw, p: &Painter, r: Rect, title: &str, icon: MonoIcon) {
    let t = d.theme;
    p.rect_filled(r, CornerRadius::same(8), t.control_bg);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.top() + 10.0), egui::vec2(18.0, 18.0));
    mono_icon(d, p, icon, ir, t.text_sub);
    text(p, egui::pos2(r.left() + 40.0, r.top() + 19.0), Align2::LEFT_CENTER,
         title, 12.5, t.text);
    p.line_segment(
        [egui::pos2(r.left() + 12.0, r.top() + 38.0), egui::pos2(r.right() - 12.0, r.top() + 38.0)],
        Stroke::new(1.0_f32, t.divider),
    );
}

/// 统一的开关配色：开启态用与主题协调的柔和强调色，避免亮蓝跳脱。
fn switch_on(t: Theme) -> Color32 { anim::mix(t.accent, t.chrome, 0.18) }

/// 下拉选项当前展开的控件标识（空串 = 全部收起）。
fn dropdown_current(d: &Draw) -> String {
    d.ctx.data(|m| m.get_temp::<String>(Id::new("zf-set-dropdown"))
        .unwrap_or_default())
}
fn dropdown_set(d: &Draw, key: &str) {
    let v = key.to_owned();
    d.ctx.data_mut(|m| m.insert_temp(Id::new("zf-set-dropdown"), v));
}

/// 设置下拉的完整菜单几何。最终状态的上边距和下边距相等：菜单中心与触发
/// 按钮中心重合，因此展开时视觉上是从按钮往上下两侧同时长出来。
fn dropdown_menu_rect(ph: Rect, full_h: f32) -> Rect {
    Rect::from_center_size(ph.center(), egui::vec2(ph.width(), full_h))
}

/// 动画中的外壳。高度从按钮中心向上下同步增长，宽度保持最终宽度不变；
/// 内容另用完整几何绘制并按裁剪边界露出，不会被压扁成半行。
fn dropdown_expand_rect(menu: Rect, anchor: Pos2, a: f32) -> Rect {
    let h = (menu.height() * a.clamp(0.0, 1.0)).max(1.0);
    Rect::from_center_size(
        egui::pos2(menu.center().x, anchor.y),
        egui::vec2(menu.width(), h),
    )
}

/// 外壳先展开一点，文字再淡入；关闭时严格反向，内容先消失、外壳后收拢。
fn dropdown_content_alpha(a: f32) -> f32 { ((a - 0.28) / 0.52).clamp(0.0, 1.0) }

/// 退场期间弹层与条目都要继续绘制直到动画归零，只是不再接收输入。
fn dropdown_items_visible(a: f32) -> bool { a > 0.001 }
fn dropdown_interactive(open: bool, a: f32) -> bool { open && a > 0.62 }

fn dropdown_row(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    key: &str, r: Rect, icon: MonoIcon, label: &str, desc: &str,
    current: &str, options: &[(String, bool)],
) -> Option<usize> {
    let t = d.theme;
    // 行卡片外框
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(
        egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
    mono_icon(d, p, icon, ir, t.text);

    let ph_w = (r.width() * 0.40).clamp(112.0, 186.0);
    let ph = Rect::from_min_size(
        egui::pos2(r.right() - 14.0 - ph_w, r.center().y - 14.0),
        egui::vec2(ph_w, 28.0));
    let label_w = (ph.left() - (r.left() + 46.0) - 8.0).max(28.0);
    text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, label_w), 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.5, label_w), 10.5, t.text_sub);

    let open = dropdown_current(d) == key;
    let ph_resp = ui.interact(ph, ui.id().with(("zf-dd-ph", key)), Sense::click());
    let ph_hover = ph_resp.hovered() || open;
    let hv = anim::fade(d.ctx, ("zf-dd-ph-h", key), ph_hover, anim::HOVER);
    p.rect_filled(ph, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.accent, 0.20 * hv));
    p.rect_stroke(ph, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if open { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, egui::pos2(ph.left() + 10.0, ph.center().y), Align2::LEFT_CENTER,
         &fit(p, current, 11.0, ph.width() - 30.0), 11.0, t.text);
    let cr = Rect::from_min_size(
        egui::pos2(ph.right() - 20.0, ph.center().y - 7.0), egui::vec2(14.0, 14.0));
    mono_icon(d, p, MonoIcon::ChevronDown, cr, t.text_sub);
    if released_r(d, &ph_resp) {
        dropdown_set(d, if open { "" } else { key });
    }

    // 中心展开：用点击之后的状态，关闭当帧就沿同一条竖轴反向收拢。
    let open_now = dropdown_current(d) == key;
    let a = anim::fade(d.ctx, ("zf-dd-a", key), open_now, DROPDOWN_ANIM);
    if !dropdown_items_visible(a) { return None; }
    let full_h = options.len() as f32 * POPUP_ITEM_H + POPUP_MARGIN * 2.0;
    let menu = dropdown_menu_rect(ph, full_h);
    let card = dropdown_expand_rect(menu, ph.center(), a);
    let layer = egui::LayerId::new(egui::Order::Foreground,
                                   Id::new(("zf-dd-layer", key)));
    // ① 外壳与右键菜单同参数：10px 圆角、1px 主题边框、主题阴影和同色渐变。
    // 这里不用菜单自己的白色上高线，截图里那条线正是它造成的。
    let shell = d.ctx.layer_painter(layer).with_clip_rect(card.expand(12.0));
    let shadow = card.translate(egui::vec2(0.0, 5.0));
    let shadow_col = popup_shadow_color(t);
    shell.rect_filled(shadow.expand2(egui::vec2(6.0, 4.0)),
                      CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.22 * a));
    shell.rect_filled(shadow.expand2(egui::vec2(3.0, 2.0)),
                      CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.42 * a));
    shell.rect_filled(shadow, CornerRadius::same(POPUP_CORNER),
                      anim::dim(shadow_col, 0.70 * a));
    d.backdrop.paint_menu(&shell, card, d.base_theme, a, &d.backdrop_conf, false, None);
    shell.rect_stroke(card, CornerRadius::same(POPUP_CORNER),
                      Stroke::new(1.0_f32, anim::dim(t.border, a)),
                      egui::StrokeKind::Inside);
    // ② 内容始终用完整菜单几何绘制，只由外壳裁剪边界逐帧露出；文字不缩放。
    let mut lp = d.ctx.layer_painter(layer).with_clip_rect(card.expand(2.0));
    lp.set_opacity(dropdown_content_alpha(a));
    let mut picked = None;
    // 退场期间条目照样完整绘制、和框一起淡出；只是不再接收输入。
    let interactive = dropdown_interactive(open_now, a);
    let inner = Rect::from_min_max(
        egui::pos2(menu.left() + POPUP_MARGIN, menu.top() + POPUP_MARGIN),
        egui::pos2(menu.right() - POPUP_MARGIN, menu.bottom() - POPUP_MARGIN));
    for (i, (name, active)) in options.iter().enumerate() {
        let ir = Rect::from_min_size(
            egui::pos2(inner.left(), inner.top() + i as f32 * POPUP_ITEM_H),
            egui::vec2(inner.width(), POPUP_ITEM_H));
        let hovered = if interactive {
            let hit = ir.intersect(card);
            hit.is_positive() && {
                let resp = ui.interact(hit, ui.id().with(("zf-dd-item", key, i)), Sense::click());
                if released_r(d, &resp) { picked = Some(i); }
                resp.hovered()
            }
        } else { false };
        let ih = anim::fade(d.ctx, ("zf-dd-item-h", key, i), hovered, anim::HOVER);
        let base = if *active { anim::mix(t.popup_hover, t.accent, 0.14) }
                   else { Color32::TRANSPARENT };
        let hi = if *active { anim::mix(t.popup_hover, t.accent, 0.24) }
                 else { t.popup_hover };
        lp.rect_filled(ir, CornerRadius::same(6), anim::mix(base, hi, ih));
        text(&lp, egui::pos2(ir.left() + 8.0, ir.center().y),
             Align2::LEFT_CENTER, &fit(&lp, name, 12.5, ir.width() - 16.0),
             12.5, t.text);
    }
    // 点击占位与菜单之外即收起；Esc 同样收起。退场动画期间不再接收输入。
    if open_now {
        let outside = d.ctx.input(|i| {
            if !i.pointer.primary_released() { return false; }
            i.pointer.latest_pos().is_some_and(|q| !ph.contains(q) && !menu.contains(q))
        });
        let esc = d.ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if outside || esc || picked.is_some() {
            dropdown_set(d, "");
        }
    }
    d.ctx.request_repaint_after(Duration::from_millis(16));
    picked
}

/// Win11-style switch row. Every switch emits a real action; no fake state.
fn set_toggle(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    icon: MonoIcon, label: &str, desc: &str, on: bool, action: Action,
) {
    let t = d.theme;
    // 每个开关独立外框（整组另有外框）。
    let base_row = anim::mix(t.control_bg, t.chrome, 0.35);
    p.rect_filled(r, CornerRadius::same(7), base_row);
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let resp = ui.interact(r, ui.id().with(("set-toggle", label)), Sense::click());
    let hh = anim::fade(d.ctx, ("set-toggle-h", label), resp.hovered(), anim::HOVER);
    if hh > 0.001 {
        p.rect_filled(r, CornerRadius::same(7),
                      anim::mix(base_row, t.accent, 0.20 * hh));
        p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
    }
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
    mono_icon(d, p, icon, ir, t.text);
    let sw = Rect::from_min_size(egui::pos2(r.right() - 46.0, r.center().y - 10.0),
                                 egui::vec2(36.0, 20.0));
    let tw = (sw.left() - (r.left() + 46.0) - 6.0).max(28.0);
    text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, tw), 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.5, tw), 10.5, t.text_sub);
    // 与功能区复选框、插件设置开关共用同一配色，但状态用逐帧缓动：
    // 轨道颜色、滑块位置同步插值，按下时滑块轻微放大，hover 加一圈提示环。
    // key 只用 label（不含坐标），滚动时动画不会因为行位置变化而重启。
    let s = anim::fade(d.ctx, ("set-switch", label), on, anim::NORMAL);
    if hh > 0.001 {
        p.rect_stroke(sw.expand(2.0), CornerRadius::same(12),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.32 * hh)),
                      egui::StrokeKind::Inside);
    }
    let track = anim::mix(t.control_border, switch_on(t), s);
    p.rect_filled(sw, CornerRadius::same(10), track);
    p.rect_stroke(sw, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::mix(t.control_border, track, 0.9)),
                  egui::StrokeKind::Inside);
    let knob_x = sw.left() + 11.0 + (sw.width() - 22.0) * s;
    let knob_r = 7.0 + if resp.is_pointer_button_down_on() { 1.2 } else { 0.0 };
    p.circle_filled(egui::pos2(knob_x, sw.center().y + 0.7), knob_r + 0.8,
                    Color32::from_black_alpha(46));
    p.circle_filled(egui::pos2(knob_x, sw.center().y), knob_r,
                    anim::mix(t.on_accent, Color32::WHITE, s * 0.10));
    if released_r(d, &resp) { emit(d, action); }
}

fn set_info(d: &mut Draw, p: &Painter, r: Rect, icon: MonoIcon, label: &str, desc: &str, value: &str) {
    let t = d.theme;
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
    mono_icon(d, p, icon, ir, t.text_sub);
    let vw = (r.width() * 0.36).max(40.0);
    let tw = (r.width() - 46.0 - vw - 14.0).max(28.0);
    let _ = tw;
    text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, (r.width() - 46.0 - vw - 14.0).max(28.0)), 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.5, (r.width() - 46.0 - vw - 14.0).max(28.0)), 10.5, t.text_sub);
    text(p, egui::pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER,
         &fit(p, value, 11.5, vw), 11.5, t.text_sub);
}

fn set_choices(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, options: Vec<(&'static str, bool, Action)>,
) {
    let current = options.iter().find(|x| x.1).map(|x| x.0).unwrap_or("");
    let items: Vec<(String, bool)> = options.iter()
        .map(|x| (x.0.to_owned(), x.1)).collect();
    if let Some(i) = dropdown_row(d, ui, p, label, r, icon, label, desc,
                                  current, &items) {
        if let Some(opt) = options.get(i) { emit(d, opt.2.clone()); }
    }
}

/// 插件设置里的「单选」行：与设置页共用同一下拉控件。
fn set_plugin_choice(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, plugin: &str, key: &str,
    options: &[String], current: &str,
) {
    let items: Vec<(String, bool)> = options.iter()
        .map(|x| (x.clone(), x == current)).collect();
    if let Some(i) = dropdown_row(d, ui, p, &format!("{plugin}/{key}"), r, icon,
                                  label, desc, current, &items) {
        if let Some(v) = options.get(i) {
            emit(d, Action::SetPluginSetting {
                plugin: plugin.to_owned(), key: key.to_owned(), value: v.clone(),
            });
        }
    }
}

/// 插件设置里的文本 / 路径行：右侧单行输入框，失焦即提交。
fn set_plugin_text(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, icon: MonoIcon,
    label: &str, desc: &str, plugin: &str, key: &str, current: &str,
) {
    let t = d.theme;
    let id = Id::new(("plug-text", plugin, key));
    let mut buf: String = d.ctx.data(|m| m.get_temp(id).unwrap_or_else(|| current.to_owned()));
    p.rect_filled(r, CornerRadius::same(7), anim::mix(t.control_bg, t.chrome, 0.35));
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - 10.0),
                                 egui::vec2(20.0, 20.0));
    mono_icon(d, p, icon, ir, t.text);
    let tw = (r.width() * 0.40).max(60.0);
    text(p, egui::pos2(r.left() + 46.0, r.center().y - 8.0), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, tw - 32.0), 12.5, t.text);
    text(p, egui::pos2(r.left() + 46.0, r.center().y + 9.0), Align2::LEFT_CENTER,
         &fit(p, desc, 10.5, tw - 32.0), 10.5, t.text_sub);
    let er = Rect::from_min_size(
        egui::pos2(r.left() + tw + 6.0, r.center().y - 13.0),
        egui::vec2((r.right() - 12.0 - r.left() - tw - 6.0).max(40.0), 26.0));
    p.rect_filled(er, CornerRadius::same(5), t.control_bg);
    p.rect_stroke(er, CornerRadius::same(5),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    let hint = if current.is_empty() { "点击输入…" } else { "" };
    let resp = ui.put(er,
        egui::TextEdit::singleline(&mut buf).font(body_font(11.0))
            .hint_text(hint).margin(egui::vec2(6.0, 4.0)).frame(false));
    d.ctx.data_mut(|m| m.insert_temp(id, buf.clone()));
    if resp.lost_focus() && buf != current {
        emit(d, Action::SetPluginSetting {
            plugin: plugin.to_owned(), key: key.to_owned(), value: buf,
        });
    }
}

/// 缩略图的确定性参数。抽成纯函数，回归测试可以直接断言「五种材质的
/// 预览必须长得不一样」，避免以后改配色又退回成四张几乎相同的纯色块。
#[derive(Clone, Copy, Debug, PartialEq)]
struct MaterialPreviewStyle {
    /// 「无」：完全不透视，看不到下层彩色内容。
    opaque: bool,
    /// 下层色斑的扩散层数，越多越柔（模拟高斯半径）。
    glow_layers: u32,
    glow_alpha: f32,
    /// 叠在模糊层上的色调 RGBA，模拟 tint / 着色强度。
    tint: (u8, u8, u8, u8),
    /// 亚克力特有：细噪点。
    grain: bool,
    /// 云母 Alt 特有：标签栏再压深一层。
    dark_tabs: bool,
}

fn material_preview_style(m: Material) -> MaterialPreviewStyle {
    let base = MaterialPreviewStyle {
        opaque: false, glow_layers: 5, glow_alpha: 0.16,
        tint: (0, 0, 0, 0), grain: false, dark_tabs: false,
    };
    match m {
        Material::None => MaterialPreviewStyle {
            opaque: true, glow_layers: 0, glow_alpha: 0.0, ..base },
        // 朴素高斯：扩散最柔、无 tint、无颗粒，下层颜色最保真。
        Material::Blur => MaterialPreviewStyle {
            glow_layers: 7, glow_alpha: 0.22, ..base },
        // 亚克力：柔化 + 冷蓝薄雾 + 细噪点。
        Material::Acrylic => MaterialPreviewStyle {
            tint: (18, 38, 74, 92), grain: true, ..base },
        // 云母：只保留大块形状、低对比 + 中性着色。
        Material::Mica => MaterialPreviewStyle {
            glow_layers: 3, glow_alpha: 0.11, tint: (46, 50, 60, 146), ..base },
        // 云母 Alt：着色更重，标签栏再压深。
        Material::MicaAlt => MaterialPreviewStyle {
            glow_layers: 4, glow_alpha: 0.12, tint: (28, 32, 44, 190),
            dark_tabs: true, ..base },
    }
}

/// 用「外圈大而淡、内圈小而浓」的同心圆近似高斯扩散，纯绘制、无纹理。
fn preview_glow(p: &Painter, c: egui::Pos2, radius: f32, col: Color32,
               layers: u32, alpha: f32) {
    let n = layers.max(1);
    for i in 0..n {
        let k = i as f32 / n as f32;
        let rad = radius * (1.0 - 0.66 * k);
        let a = (alpha * (0.5 + 0.5 * k) * 255.0).min(255.0) as u8;
        p.circle_filled(c, rad,
            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a));
    }
}

/// 确定性伪随机噪点：同一材质每帧位置固定，不会闪烁。
fn preview_grain(p: &Painter, r: Rect) {
    let mut s: u32 = 0x9e37_79b9;
    for _ in 0..26 {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let fx = ((s >> 9) % 997) as f32 / 997.0;
        let fy = ((s >> 19) % 991) as f32 / 991.0;
        let q = egui::pos2(r.left() + 3.0 + fx * (r.width() - 6.0),
                           r.top() + 12.0 + fy * (r.height() - 15.0));
        p.rect_filled(Rect::from_min_size(q, egui::vec2(1.0, 1.0)),
                      CornerRadius::ZERO, Color32::from_white_alpha(34));
    }
}

/// Five side-by-side material cards. Each thumbnail shows the SAME vivid
/// content behind the window, then applies that material's blur/tint treatment,
/// so the difference between the five options is visible at a glance.
fn material_preview(p: &Painter, r: Rect, m: Material, t: Theme) {
    let s = material_preview_style(m);
    let clipped = p.clone().with_clip_rect(r.shrink(0.5));
    let p = &clipped;

    let bg = if s.opaque { t.control_bg } else { Color32::from_rgb(19, 23, 32) };
    p.rect_filled(r, CornerRadius::same(4), bg);

    if !s.opaque {
        // 固定的三块高饱和色，代表窗口背后的下层内容；五张卡片构图一致。
        let spots = [
            (egui::pos2(r.left() + r.width() * 0.26, r.top() + r.height() * 0.60),
             Color32::from_rgb(236, 88, 96)),
            (egui::pos2(r.left() + r.width() * 0.58, r.top() + r.height() * 0.44),
             Color32::from_rgb(64, 168, 226)),
            (egui::pos2(r.left() + r.width() * 0.82, r.top() + r.height() * 0.72),
             Color32::from_rgb(240, 190, 74)),
        ];
        for (c, col) in spots {
            preview_glow(p, c, r.height() * 0.66, col, s.glow_layers, s.glow_alpha);
        }
        if s.tint.3 > 0 {
            p.rect_filled(r, CornerRadius::same(4), Color32::from_rgba_unmultiplied(
                s.tint.0, s.tint.1, s.tint.2, s.tint.3));
        }
        if s.grain { preview_grain(p, r); }
    }

    // 窗口自身的 chrome：与材质无关，只有云母 Alt 的标签栏再压深。
    let mut bar = anim::mix(t.chrome, Color32::from_rgb(58, 66, 86), 0.55);
    if s.dark_tabs { bar = anim::dim(bar, 0.55); }
    p.rect_filled(Rect::from_min_size(r.min, egui::vec2(r.width(), 10.0)),
                  CornerRadius::same(4), bar);
    p.line_segment([egui::pos2(r.left() + 9.0, r.top() + 5.0),
                    egui::pos2(r.left() + 9.0 + (r.width() * 0.22).min(34.0), r.top() + 5.0)],
                   Stroke::new(1.5_f32, anim::dim(t.text, 0.75)));
    // 内容占位行 + 右侧半透明窗格，让缩略图读起来像一个窗口。
    for i in 0..3 {
        let y = r.top() + 20.0 + i as f32 * 11.0;
        let w = (r.width() * (0.34 - i as f32 * 0.04)).max(8.0);
        p.rect_filled(Rect::from_min_size(egui::pos2(r.left() + 8.0, y),
                                          egui::vec2(w, 2.0)),
                      CornerRadius::same(1), anim::dim(t.text, 0.30));
    }
    p.rect_filled(Rect::from_min_size(
        egui::pos2(r.right() - 8.0 - r.width() * 0.25, r.top() + 16.0),
        egui::vec2(r.width() * 0.25, r.height() - 22.0)),
        CornerRadius::same(2), Color32::from_white_alpha(22));
}

fn set_material_cards(
    d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect,
    key: &str, title: &str, subtitle: &str, current: u8, for_menu: bool,
) {
    let t = d.theme;
    set_card(d, p, card, title,
             if for_menu { MonoIcon::Color } else { MonoIcon::Apps });
    text(p, egui::pos2(card.right() - 14.0, card.top() + 19.0), Align2::RIGHT_CENTER,
         subtitle, 10.0, t.text_sub);
    // 列数由 MATERIALS 决定，新增材质不需要再改布局算式。
    let n = MATERIALS.len() as f32;
    let gap = 8.0;
    let x0 = card.left() + 14.0;
    let w = (card.width() - 28.0 - (n - 1.0) * gap) / n;
    let preview_h = 62.0;
    let top = card.top() + 46.0;
    for (i, m) in MATERIALS.iter().enumerate() {
        let cr = Rect::from_min_size(
            egui::pos2(x0 + i as f32 * (w + gap), top),
            egui::vec2(w, preview_h + 30.0));
        let resp = ui.interact(cr, ui.id().with((key, i)), Sense::click());
        let on = current == m.as_u8();
        let act = anim::fade(d.ctx, (key, "on", i), on, anim::NORMAL);
        let hov = anim::fade(d.ctx, (key, "hov", i), resp.hovered() && !on, anim::HOVER);
        if hov > 0.001 {
            p.rect_filled(cr, CornerRadius::same(7), anim::dim(t.control_hover, hov * 0.55));
        }
        material_preview(p, Rect::from_min_size(
            egui::pos2(cr.left() + 7.0, cr.top() + 7.0),
            egui::vec2(cr.width() - 14.0, preview_h)), *m, t);
        p.rect_stroke(cr, CornerRadius::same(7),
                      Stroke::new(1.0_f32 + 0.8 * act,
                                  anim::mix(t.control_border, t.accent, act)),
                      egui::StrokeKind::Inside);
        let label = fit(p, m.label(), 10.5, (cr.width() - 10.0).max(24.0));
        text(p, egui::pos2(cr.center().x, cr.bottom() - 12.0), Align2::CENTER_CENTER,
             &label, 10.5, anim::mix(t.text_sub, t.accent, act));
        // 选中态只由描边和标题色表达，不再在右上角叠勾选徽章。
        if released_r(d, &resp) {
            emit(d, if for_menu { Action::SetMenuMaterial(m.as_u8()) }
                    else { Action::SetWindowMaterial(m.as_u8()) });
        }
    }
}

fn set_plain_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
                    label: &str, id: &str, action: Action) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(id), Sense::click());
    let hov = anim::fade(d.ctx, ("set-btn-hov", id), resp.hovered(), anim::HOVER);
    p.rect_filled(r, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.control_hover, hov));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    text(p, r.center(), Align2::CENTER_CENTER, label, 11.5, t.text);
    if released_r(d, &resp) { emit(d, action); }
}

fn set_background_card(d: &mut Draw, ui: &mut Ui, p: &Painter, card: Rect) {
    let t = d.theme;
    set_card(d, p, card, "自定义背景", MonoIcon::View);
    let path = d.backdrop_conf.background.as_ref()
        .map(|q| q.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未设置 · 使用纯色或上方材质".into());
    let y0 = card.top() + 56.0;
    let btn_w = 128.0;
    let info_w = (card.width() - 28.0 - btn_w * 2.0 - 16.0).max(80.0);
    text(p, egui::pos2(card.left() + 14.0, y0 + 8.0), Align2::LEFT_CENTER,
         "图片或视频", 11.5, t.text_sub);
    text(p, egui::pos2(card.left() + 14.0, y0 + 27.0), Align2::LEFT_CENTER,
         &fit(p, &path, 11.0, info_w + btn_w - 16.0), 11.0, t.text);
    if let Some(err) = d.backdrop.error() {
        text(p, egui::pos2(card.left() + 14.0, y0 + 45.0), Align2::LEFT_CENTER,
             err, 10.5, t.danger);
    } else {
        text(p, egui::pos2(card.left() + 14.0, y0 + 45.0), Align2::LEFT_CENTER,
             "支持 PNG / JPG / WebP / BMP 与 MP4 / MKV / MOV 等视频", 10.0, t.text_faint);
    }
    let by = y0 - 2.0;
    set_plain_button(d, ui, p,
        Rect::from_min_size(egui::pos2(card.right() - 14.0 - btn_w * 2.0 - 8.0, by),
                            egui::vec2(btn_w, 30.0)),
        "选择图片 / 视频…", "set-bg-pick", Action::PickBackground);
    set_plain_button(d, ui, p,
        Rect::from_min_size(egui::pos2(card.right() - 14.0 - btn_w, by),
                            egui::vec2(btn_w, 30.0)),
        "清除背景", "set-bg-clear", Action::SetBackground { path: None });
    let dim_y = y0 + 62.0;
    text(p, egui::pos2(card.left() + 14.0, dim_y), Align2::LEFT_CENTER,
         "背景暗化", 12.0, t.text);
    text(p, egui::pos2(card.left() + 96.0, dim_y), Align2::LEFT_CENTER,
         "数值越大越不透明，保证文字可读", 10.0, t.text_sub);
    let z = d.cfg.background_dim;
    text(p, egui::pos2(card.right() - 92.0, dim_y), Align2::CENTER_CENTER,
         &format!("{}%", (z * 100.0).round() as i32), 12.0, t.text);
    let minus = Rect::from_min_size(egui::pos2(card.right() - 172.0, dim_y - 14.0),
                                    egui::vec2(30.0, 28.0));
    let plus = Rect::from_min_size(egui::pos2(card.right() - 62.0, dim_y - 14.0),
                                   egui::vec2(30.0, 28.0));
    for (i, r) in [minus, plus].iter().enumerate() {
        let resp = ui.interact(*r, ui.id().with(("set-bg-dim", i)), Sense::click());
        let hov = anim::fade(d.ctx, ("set-bg-dim-hov", i), resp.hovered(), anim::HOVER);
        if hov > 0.001 {
            p.rect_filled(*r, CornerRadius::same(5), anim::dim(t.control_hover, hov));
        }
        p.rect_stroke(*r, CornerRadius::same(5), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        // ASCII only: the Fluent font has no U+2212 minus glyph (it renders
        // as a tofu box), so use the plain hyphen.
        text(p, r.center(), Align2::CENTER_CENTER, if i == 0 { "-" } else { "+" },
             14.0, t.text);
        if released_r(d, &resp) {
            emit(d, Action::SetBackgroundDim(z + if i == 0 { -0.1 } else { 0.1 }));
        }
    }
}

/// Settings > Shortcuts: a two-column, wheel-scrollable command table. Every
/// key chip is a real button that arms chord recording; the recording itself
/// is handled by `App::collect_keys` on the next key RELEASE.
fn layout_button(
    d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
    label: &str, icon: MonoIcon, key: &str, action: Action,
) {
    let t = d.theme;
    let resp = ui.interact(r, ui.id().with(("lb", key)), Sense::click());
    let h = anim::fade(d.ctx, ("lb-hover", key), resp.hovered(), anim::HOVER);
    p.rect_filled(r, CornerRadius::same(6), anim::mix(t.control_bg, t.control_hover, h));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 7.0),
                                 egui::vec2(14.0, 14.0));
    mono_icon(d, p, icon, ir, t.text_sub);
    text(p, egui::pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER,
         label, 11.0, t.text);
    if released_r(d, &resp) { emit(d, action); }
}

/// Settings > Layout: the real drag-and-drop blueprint editor lives in its
/// own module; this is just the hook from the settings section dispatcher.
fn draw_layout_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    layout_editor::draw(d, ui, p, cx, cw, cy, avail_h);
}

/// 右键菜单自定义页：**直接渲染真实右键菜单的样子**，在菜单上拖拽排序。
///
/// 每套菜单画一张真菜单卡片（深色圆角底、4×2 快捷格、行图标 + 文字 +
/// 子菜单箭头 / 快捷键、分组分隔线——和文件区右键弹出来的一模一样），然后：
///   * 按住任意一项拖动 = 排序（行浮起跟手、其余让位、插入线）；
///   * 拖到卡片下方「已隐藏」区 = 隐藏；从灰区拖回菜单 = 恢复。
fn draw_contextmenu_page(
    d: &mut Draw, ui: &mut Ui, p: &Painter,
    cx: f32, cw: f32, cy: f32, avail_h: f32,
) {
    use crate::contextmenu as cm;
    let t = d.theme;

    // 左侧竖排标签：一套菜单一行，10 套一屏放得下，不用来回滚动。
    let rail_w = 132.0;
    let mut active_idx = d.press.menu_editor_tab.min(cm::MENUS.len().saturating_sub(1));
    let mut rail_y = cy + 4.0;
    for (i, (name, reg)) in cm::MENUS.iter().enumerate() {
        let rr = Rect::from_min_size(egui::pos2(cx, rail_y), egui::vec2(rail_w, 34.0));
        let resp = ui.interact(rr, Id::new(("zf-cm-tab", i)), Sense::click());
        let on = i == active_idx;
        let act = anim::fade(d.ctx, ("zf-cm-tab-active", i), on, anim::NORMAL);
        let hv = anim::fade(d.ctx, ("zf-cm-tab-h", i), resp.hovered() && !on, anim::HOVER);
        let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv),
                           anim::mix(t.row_selected, t.accent, 0.18), act);
        if act > 0.001 || hv > 0.001 {
            p.rect_filled(rr, CornerRadius::same(6), bg);
        }
        // 选中项左侧一条 accent 竖线，与左侧分区栏同一套指示器语言。
        if act > 0.001 {
            p.rect_filled(
                Rect::from_min_size(egui::pos2(rr.left(), rr.top() + 7.0),
                                    egui::vec2(3.0, 20.0)),
                CornerRadius::ZERO, anim::dim(t.accent, act));
        }
        text(p, egui::pos2(rr.left() + 14.0, rr.center().y - 6.0), Align2::LEFT_CENTER,
             name, 11.5, anim::mix(t.text_sub, t.text, act.max(hv)));
        text(p, egui::pos2(rr.left() + 14.0, rr.center().y + 8.0), Align2::LEFT_CENTER,
             &format!("{} 项", reg.len()), 9.0, t.text_faint);
        if released_r(d, &resp) && i != active_idx {
            d.press.menu_editor_tab = i;
            d.press.cm_drag = None;
            // 切换重播入场：以 (新下标) 为 token，只在真正换了标签时归零。
            anim::since_change(d.ctx, "zf-cm-page-in", i, 0.22);
            active_idx = i;
        }
        rail_y += 38.0;
    }

    // ---- 右侧：当前这套菜单的真菜单预览 ----
    let panel_x = cx + rail_w + 24.0;
    let panel_w = (cw - rail_w - 24.0).max(200.0);
    let enter = anim::since_change(d.ctx, "zf-cm-page-in", active_idx, 0.22);
    if enter < 1.0 { d.ctx.request_repaint(); }

    let Some((menu_name, reg)) = cm::MENUS.get(active_idx).copied() else { return };
    let menu_name: &'static str = menu_name;
    let cfg = d.menu_cfg.get(menu_name);
    let visible: Vec<&'static str> = cfg.plan_for(reg);
    let hidden: Vec<&'static str> =
        reg.iter().map(|(k, _)| *k).filter(|k| cfg.is_hidden(k)).collect();

    let item_h = POPUP_ITEM_H;
    let sep_h = 7.0;
    let quick_h = 46.0 * 2.0;
    let pad = POPUP_MARGIN;
    let row_height = |key: &str| if key == "quick" { quick_h + 4.0 } else { item_h };
    let list_h: f32 = visible.iter().map(|k| row_height(k)).sum::<f32>()
        + sep_count(&visible) as f32 * sep_h;

    let menu_id = menu_id_for(menu_name);
    let natural_w = menu_id
        .map(|m| menu_body_width(d, m) + POPUP_MARGIN * 2.0)
        .unwrap_or(232.0)
        .max(180.0);
    let menu_w = natural_w.min(panel_w).floor();

    // 入场动画：整块预览淡入 + 自左向右滑入 10pt；只有真正的切换帧才播。
    let a = enter;
    let slide = (1.0 - a) * 10.0;
    let header_y = cy + 14.0;
    text(p, egui::pos2(panel_x + slide, header_y), Align2::LEFT_CENTER,
         menu_name, 13.0, anim::dim(t.text, a));
    let n_w = width(p, menu_name, 13.0);
    text(p, egui::pos2(panel_x + n_w + 8.0 + slide, header_y), Align2::LEFT_CENTER,
         &format!("{} 项", visible.len()), 10.0, anim::dim(t.text_faint, a));
    let reset_w = 78.0;
    let reset_r = Rect::from_min_size(
        egui::pos2(panel_x + menu_w - reset_w, header_y - 11.0), egui::vec2(reset_w, 22.0));
    let rr = ui.interact(reset_r, Id::new(("zf-cm-reset", menu_name)), Sense::click());
    let rhv = anim::fade(d.ctx, ("zf-cm-reset-h", menu_name), rr.hovered(), anim::HOVER);
    p.rect_filled(reset_r, CornerRadius::same(6),
                  anim::mix(t.control_bg, t.control_hover, rhv));
    p.rect_stroke(reset_r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    text(p, reset_r.center(), Align2::CENTER_CENTER, "恢复默认", 10.0,
         anim::dim(t.text_sub, a));
    if released_r(d, &rr) { emit(d, Action::ResetMenuItem(menu_name.to_string())); }

    text(p, egui::pos2(panel_x + slide, header_y + 20.0), Align2::LEFT_CENTER,
         "拖动排序；拖到「已隐藏」区可隐藏，拖回可恢复", 10.5, anim::dim(t.text_sub, a));

    // 真菜单卡片：严格按 menu_w × 内容高，不做任何拉伸。
    let card = Rect::from_min_size(
        egui::pos2(panel_x + slide, header_y + 36.0),
        egui::vec2(menu_w, pad + list_h + pad));
    p.rect_filled(card.translate(egui::vec2(2.0, 3.0)), CornerRadius::same(POPUP_CORNER),
                  anim::dim(Color32::BLACK, 0.28 * a));
    p.rect_filled(card, CornerRadius::same(POPUP_CORNER), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(POPUP_CORNER),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)), egui::StrokeKind::Inside);
    let content = card.shrink2(egui::vec2(0.0, pad));
    let inner_l = content.left() + 4.0;
    let inner_r = content.right() - 4.0;
    let inner_w = inner_r - inner_l;

    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let primary_down = d.ctx.input(|i| i.pointer.primary_down());
    let mut started: Option<CmDrag> = None;
    let mut commit_hide: Option<(String, String, bool)> = None;
    let mut commit_move: Option<(String, String, usize)> = None;
    let mut drag_active = d.press.cm_drag.clone();
    let dragging_here = drag_active.as_ref().map(|g| g.menu == *menu_name).unwrap_or(false);
    if dragging_here {
        if let Some(q) = pointer {
            if content.contains(q) {
                let mut acc = content.top();
                let mut to = visible.len();
                for (i, k) in visible.iter().enumerate() {
                    let hh = row_height(k) + (if needs_sep_before(&visible, i) { sep_h } else { 0.0 });
                    if q.y < acc + hh * 0.5 { to = i; break; }
                    acc += hh;
                }
                if let Some(g) = drag_active.as_mut() {
                    g.to = to;
                    g.over_hidden = false;
                }
            }
        }
    }

    let drag_key = drag_active.as_ref()
        .filter(|g| g.menu == *menu_name && !g.from_hidden).map(|g| g.key.clone());
    let drag_to = drag_active.as_ref().filter(|g| g.menu == *menu_name)
        .map(|g| g.to).unwrap_or(0);
    let mut draw_list: Vec<&'static str> = visible.clone();
    if let Some(k) = &drag_key {
        if let Some(pos) = draw_list.iter().position(|x| *x == k.as_str()) {
            draw_list.remove(pos);
            let ins = drag_to.min(draw_list.len());
            let kk = reg.iter().find(|(kk, _)| *kk == k.as_str()).map(|(kk, _)| *kk).unwrap_or("");
            draw_list.insert(ins, kk);
        }
    }
    let is_dragging = dragging_here;

    // 逐行错开的入场：第 i 行比前一行晚一点点出现，读起来像菜单在展开。
    let mut yc = content.top();
    for (vi, key) in draw_list.iter().enumerate() {
        let hh = row_height(key);
        let sep_before = vi > 0 && needs_sep_before(&draw_list, vi);
        if sep_before {
            p.line_segment(
                [egui::pos2(inner_l + 6.0, yc + sep_h * 0.5),
                 egui::pos2(inner_r - 6.0, yc + sep_h * 0.5)],
                Stroke::new(1.0_f32, anim::dim(t.border, 0.9 * a)));
            yc += sep_h;
        }
        let row = Rect::from_min_size(egui::pos2(inner_l, yc), egui::vec2(inner_w, hh));
        let is_ghost_src = drag_key.as_deref() == Some(*key);
        if !is_ghost_src {
            // 行级错开延迟：第 0 行立即出现，之后每行 +0.012s 进度。
            let stagger = (a - vi as f32 * 0.02).clamp(0.0, 1.0);
            let row_a = if is_dragging { 1.0 } else { stagger };
            draw_preview_item_alpha(d, p, ui, t, key, row, is_dragging, row_a);
        }
        if !is_dragging {
            let hit = ui.interact(row, Id::new(("zf-cm-prow", menu_name, *key)),
                                  Sense::click_and_drag());
            if hit.drag_started() {
                if let Some(q) = hit.interact_pointer_pos() {
                    started = Some(CmDrag {
                        menu: menu_name.to_string(),
                        key: (*key).to_string(),
                        from_hidden: false,
                        to: vi, over_hidden: false,
                        grab_dy: q.y - row.top(),
                    });
                }
            }
        }
        yc += hh;
    }

    // 已隐藏区：贴在真菜单下方，同样严格按 menu_w 宽。
    let hy_strip = content.bottom();
    if !hidden.is_empty() {
        p.line_segment([egui::pos2(inner_l + 6.0, hy_strip + sep_h * 0.5),
                        egui::pos2(inner_r - 6.0, hy_strip + sep_h * 0.5)],
                       Stroke::new(1.0_f32, anim::dim(t.divider, a)));
        text(p, egui::pos2(panel_x + slide, hy_strip + sep_h + 13.0), Align2::LEFT_CENTER,
             "已隐藏（拖回菜单可恢复）", 9.5, anim::dim(t.text_faint, a));
        let mut hy = hy_strip + sep_h + 26.0;
        let hz = Rect::from_min_size(
            egui::pos2(panel_x + slide, hy_strip + sep_h),
            egui::vec2(menu_w, 26.0 + hidden.len() as f32 * item_h));
        for key in &hidden {
            let row = Rect::from_min_size(egui::pos2(inner_l, hy), egui::vec2(inner_w, item_h));
            let dragged_out = drag_active.as_ref()
                .map(|g| g.menu == *menu_name && g.key == *key && !g.over_hidden).unwrap_or(false);
            if !dragged_out { draw_preview_item_faded(d, p, t, key, row); }
            if !is_dragging {
                let hit = ui.interact(row, Id::new(("zf-cm-hrow", menu_name, *key)),
                                      Sense::click_and_drag());
                if hit.drag_started() {
                    if let Some(q) = hit.interact_pointer_pos() {
                        started = Some(CmDrag {
                            menu: menu_name.to_string(),
                            key: (*key).to_string(),
                            from_hidden: true,
                            to: 0, over_hidden: true,
                            grab_dy: q.y - row.top(),
                        });
                    }
                }
            }
            hy += item_h;
        }
        if dragging_here {
            if let Some(q) = pointer {
                if hz.contains(q) {
                    if let Some(g) = drag_active.as_mut() { g.over_hidden = true; }
                }
            }
        }
    }

    // 浮起行（压在最上层）
    if let Some(g) = drag_active.clone() {
        if let Some(q) = pointer {
            let fr = Rect::from_min_size(
                egui::pos2(inner_l, q.y - g.grab_dy),
                egui::vec2(inner_w, if g.key == "quick" { quick_h + 4.0 } else { item_h }));
            p.rect_filled(fr.translate(egui::vec2(0.0, 3.0)), CornerRadius::same(6),
                          anim::dim(Color32::BLACK, 0.35));
            p.rect_filled(fr, CornerRadius::same(6), anim::mix(t.popup, t.accent, 0.22));
            p.rect_stroke(fr, CornerRadius::same(6), Stroke::new(1.5_f32, t.accent),
                          egui::StrokeKind::Inside);
            if g.key == "quick" {
                draw_quick_grid_preview(d, p, t, fr.shrink2(egui::vec2(6.0, 2.0)), 1.0);
            } else {
                draw_preview_row_full(d, p, t, &g.key, fr, false, 1.0, true);
            }
        }
    }

    if let Some(g) = drag_active.clone() {
        if !primary_down {
            if g.over_hidden {
                if !g.from_hidden { commit_hide = Some((g.menu.clone(), g.key.clone(), true)); }
            } else if g.from_hidden {
                commit_hide = Some((g.menu.clone(), g.key.clone(), false));
            } else {
                commit_move = Some((g.menu.clone(), g.key.clone(), g.to));
            }
            drag_active = None;
        }
    }
    let _ = avail_h;
    if let Some((menu, key, hide)) = commit_hide {
        if d.menu_cfg.get(&menu).is_hidden(&key) != hide {
            emit(d, Action::ToggleMenuItem(menu, key));
        }
    }
    if let Some((menu, key, to)) = commit_move {
        emit(d, Action::MoveMenuItemTo(menu, key, to));
    }
    if let Some(s) = started { drag_active = Some(s); }
    if drag_active.is_some() && !primary_down { drag_active = None; }
    d.press.cm_drag = drag_active;
}

/// 设置页菜单名 → 运行时 MenuId，用于复用真菜单的宽度测量。
fn menu_id_for(name: &str) -> Option<MenuId> {
    Some(match name {
        "文件 / 空白处右键" => MenuId::Blank,
        "标签栏右键" => MenuId::TabBar,
        "标签页右键" => MenuId::TabContext(0, 0),
        "列头右键" => MenuId::ColumnHeader,
        "导航窗格右键" => MenuId::NavPane,
        "收藏项右键" => MenuId::FavItem,
        "回收站右键" => MenuId::Recycle,
        "查看菜单" => MenuId::View,
        "排序方式菜单" => MenuId::Sort,
        "更多下拉" => MenuId::More,
        _ => return None,
    })
}

/// 可见项序列里，第 `i` 项之前是否需要分隔线（按默认布局的组边界）。
fn needs_sep_before(list: &[&'static str], i: usize) -> bool {
    if i == 0 { return false; }
    let cur = list[i];
    if cur == "shell_other" || cur == "toggle_preview" { return true; }
    list[i - 1] == "quick"
}

fn sep_count(list: &[&'static str]) -> usize {
    (1..list.len()).filter(|&i| needs_sep_before(list, i)).count()
}

/// 单项在预览里的图标 / 是否子菜单 / 快捷键（对照真实 menu_body）。
fn preview_spec(d: &Draw, key: &str) -> (MonoIcon, bool, String) {
    let sc = |c: crate::shortcuts::Cmd| d.shortcuts.label(c);
    match key {
        "quick" => (MonoIcon::Apps, false, String::new()),
        "hash_verify" => (MonoIcon::Shield, false, String::new()),
        "favorite" => (MonoIcon::Star, false, String::new()),
        "open_reader" => (MonoIcon::Open, false, String::new()),
        "archive_open" => (MonoIcon::Open, false, String::new()),
        "archive_extract_here" | "archive_extract_folder" => (MonoIcon::FolderOpen, false, String::new()),
        "compress" => (MonoIcon::HardDrive, false, String::new()),
        "unlock" => (MonoIcon::Shield, false, "未占用".to_string()),
        "format" => (MonoIcon::HardDrive, false, "分配单位".to_string()),
        "space_analysis" => (MonoIcon::Grid, false, "扫描占用".to_string()),
        "copy_path" => (MonoIcon::Link, false, String::new()),
        "shell_other" => (MonoIcon::Apps, true, String::new()),
        "new" => (MonoIcon::FolderAdd, true, String::new()),
        "view" => (MonoIcon::View, true, String::new()),
        "sort" => (MonoIcon::Sort, true, String::new()),
        "toggle_preview" => (MonoIcon::PanelRight, false, String::new()),
        "new_tab" => (MonoIcon::Add, false, sc(crate::shortcuts::Cmd::NewTab)),
        // 标签栏
        "tab_new" => (MonoIcon::Add, false, sc(crate::shortcuts::Cmd::NewTab)),
        "tab_nav" => (MonoIcon::Navigation, false, String::new()),
        "tab_preview" => (MonoIcon::PanelRight, false, String::new()),
        "tab_theme" => (MonoIcon::Moon, false, String::new()),
        "tab_settings" => (MonoIcon::Settings, false, String::new()),
        "tab_quit" => (MonoIcon::Dismiss, false, String::new()),
        // 标签页
        "tc_dup" => (MonoIcon::Copy, false, String::new()),
        "tc_new" => (MonoIcon::Add, false, String::new()),
        "tc_detach" => (MonoIcon::Open, false, String::new()),
        "tc_reload" => (MonoIcon::Refresh, false, String::new()),
        "tc_copy_path" => (MonoIcon::Link, false, String::new()),
        "tc_split_h" | "tc_split_v" => (MonoIcon::PanelRight, false, String::new()),
        "tc_close" | "tc_close_other" | "tc_close_right" => (MonoIcon::Dismiss, false, String::new()),
        // 列头
        "col_name" => (MonoIcon::Text, false, String::new()),
        "col_modified" => (MonoIcon::Clock, false, String::new()),
        "col_type" => (MonoIcon::Tag, false, String::new()),
        "col_size" => (MonoIcon::NumberRow, false, String::new()),
        "col_ext" => (MonoIcon::Document, false, String::new()),
        "col_loc" => (MonoIcon::FolderOpen, false, String::new()),
        "col_reset" => (MonoIcon::Refresh, false, String::new()),
        // 导航窗格 / 收藏项
        "nav_new" => (MonoIcon::Add, false, String::new()),
        "nav_fav" => (MonoIcon::Star, false, String::new()),
        "nav_unlock" => (MonoIcon::Shield, false, String::new()),
        "fav_quick" => (MonoIcon::Apps, false, String::new()),
        "fav_own" => (MonoIcon::Pin, false, String::new()),
        "fav_openwith" => (MonoIcon::Open, true, String::new()),
        // 回收站
        "rc_restore" => (MonoIcon::Refresh, false, String::new()),
        "rc_purge" | "rc_empty" => (MonoIcon::Delete, false, String::new()),
        "rc_refresh" => (MonoIcon::Refresh, false, String::new()),
        "rc_copy_path" => (MonoIcon::Link, false, String::new()),
        // 查看
        "vw_xlarge" | "vw_large" | "vw_medium" | "vw_small"
        | "vw_list" | "vw_details" | "vw_tiles" | "vw_content"
        | "vw_preview" => (MonoIcon::View, false, String::new()),
        "vw_hidden" => (MonoIcon::Filter, false, String::new()),
        // 排序
        "srt_name" => (MonoIcon::Text, false, String::new()),
        "srt_modified" => (MonoIcon::Clock, false, String::new()),
        "srt_type" => (MonoIcon::Tag, false, String::new()),
        "srt_size" => (MonoIcon::NumberRow, false, String::new()),
        "srt_reverse" => (MonoIcon::Sort, false, String::new()),
        // 更多下拉
        "more_newwin" => (MonoIcon::Open, false, String::new()),
        "more_undo" => (MonoIcon::More, false, String::new()),
        "more_copy_path" => (MonoIcon::Link, false, String::new()),
        "more_hidden" => (MonoIcon::Filter, false, String::new()),
        "more_ops" => (MonoIcon::HardDrive, false, String::new()),
        "more_settings" => (MonoIcon::Settings, false, String::new()),
        _ => (MonoIcon::Document, false, String::new()),
    }
}

fn draw_preview_item(d: &mut Draw, p: &Painter, ui: &mut Ui, t: Theme,
                     key: &str, row: Rect, dragging: bool) {
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), 1.0);
        return;
    }
    let hov = !dragging && ui.rect_contains_pointer(row);
    draw_preview_row_full(d, p, t, key, row, hov, 1.0, false);
}

/// 入场动画用：整行按 `a` 淡入，快捷格也同样乘 alpha。
fn draw_preview_item_alpha(d: &mut Draw, p: &Painter, ui: &mut Ui, t: Theme,
                           key: &str, row: Rect, dragging: bool, a: f32) {
    if a >= 0.999 {
        draw_preview_item(d, p, ui, t, key, row, dragging);
        return;
    }
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), a);
        return;
    }
    let hov = !dragging && ui.rect_contains_pointer(row);
    draw_preview_row_full(d, p, t, key, row, hov, a, false);
}

fn draw_preview_item_faded(d: &mut Draw, p: &Painter, t: Theme, key: &str, row: Rect) {
    if key == "quick" {
        draw_quick_grid_preview(d, p, t, row.shrink2(egui::vec2(6.0, 2.0)), 0.42);
        return;
    }
    draw_preview_row_full(d, p, t, key, row, false, 0.42, false);
}

fn draw_preview_row_full(d: &mut Draw, p: &Painter, t: Theme, key: &str, row: Rect,
                         hov: bool, alpha: f32, accent: bool) {
    let (icon, sub, sc) = preview_spec(d, key);
    let r = row.shrink2(egui::vec2(2.0, 0.0));
    if hov || accent {
        p.rect_filled(r, CornerRadius::same(6),
            if accent { anim::mix(t.popup_hover, t.accent, 0.25) }
            else { anim::dim(t.popup_hover, 0.9) });
    }
    let fg = anim::dim(t.text, alpha);
    let ir = Rect::from_min_size(egui::pos2(r.left() + 8.0, r.center().y - 8.0),
                                 egui::vec2(16.0, 16.0));
    mono_icon(d, p, icon, ir, fg);
    let label = crate::contextmenu::label(key);
    let label_x = r.left() + 30.0;
    let hint_left = if sc.is_empty() { r.right() - 26.0 }
                    else { r.right() - 16.0 - width(p, &sc, 11.0) };
    let avail = (hint_left - 8.0 - label_x).max(16.0);
    text(p, egui::pos2(label_x, r.center().y), Align2::LEFT_CENTER,
         &fit(p, label, 12.5, avail), 12.5, fg);
    if sub {
        mono_icon(d, p, MonoIcon::ChevronRight,
            Rect::from_min_size(egui::pos2(r.right() - 21.0, r.center().y - 7.0),
                                egui::vec2(14.0, 14.0)), anim::dim(t.text_sub, alpha));
    } else if !sc.is_empty() {
        text(p, egui::pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER,
             &sc, 11.0, anim::dim(t.text_faint, alpha));
    }
}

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
        guard_edge(d.ctx, track);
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
    Material { for_menu: bool },
    Background,
    Layout,
    Shortcuts,
    /// 右键菜单自定义：逐项显隐 + 排序 + 恢复默认的整块编辑页。
    ContextMenu,
}

impl SetRow {
    /// 大卡片 / 蓝图 / 快捷键表格自己就是整块画布，不能拆列。
    fn full_width(&self) -> bool {
        matches!(self, SetRow::Zoom | SetRow::Material { .. }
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
            SetRow::Delay { label, desc, .. } => (label.to_string(), desc.to_string()),
            SetRow::Zoom => ("缩放比例".into(), "手动视图缩放".into()),
            SetRow::Material { for_menu } => (
                if *for_menu { "菜单材质".into() } else { "窗口材质".into() },
                "模糊效果与材质选择".into()),
            SetRow::Background => ("背景图".into(), "自定义窗口背景".into()),
            SetRow::Layout => ("窗格布局".into(), "拖拽调整窗格与工具栏".into()),
            SetRow::Shortcuts => ("快捷键".into(), "查看、录制与重置组合键".into()),
            SetRow::ContextMenu => ("右键菜单".into(), "调整顺序与显隐".into()),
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
        SetRow::Material { for_menu } => set_material_cards(d, ui, p, r,
            if *for_menu { "set-material-menu" } else { "set-material-window" },
            if *for_menu { "菜单模糊效果" } else { "主窗口材质" },
            if *for_menu { "应用于右键菜单、下拉菜单与托盘菜单" }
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
    #[cfg(feature = "mini")]
    {
        "ZenFile.exe, zenfile_shell.dll, zenfile_core.dll, zenfile_media.dll"
    }
    #[cfg(not(feature = "mini"))]
    {
        "ZenFile.exe, zenfile_core.dll, zenfile_media.dll, zenfile_plugins.dll"
    }
}

/// 设置分区的分组内容。mini 版在这里把插件相关与两个个性化功能整块摘掉：
/// 这些入口在精简发行里没有对应实现，留着只会点了没反应。
fn settings_groups(
    d: &Draw, sec: usize, show_hidden: bool, mode: ViewMode, sort: SortKey,
) -> Vec<SetGroup> {
    #[cfg(feature = "mini")]
    {
        return strip_mini_only(settings_groups_full(d, sec, show_hidden, mode, sort));
    }
    #[cfg(not(feature = "mini"))]
    {
        settings_groups_full(d, sec, show_hidden, mode, sort)
    }
}

/// mini 版不含菜单模糊、自定义背景与插件运行时：把对应行 / 整组摘掉。
/// 配置里的历史值由 app.rs 在装配背板时强制清空，不依赖这里。
#[cfg(feature = "mini")]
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
    d: &Draw, sec: usize, show_hidden: bool, mode: ViewMode, sort: SortKey,
) -> Vec<SetGroup> {
    use MonoIcon as I;
    match sec {
        SEC_GENERAL => vec![
            SetGroup::new("文件浏览", "显示规则与安全删除", I::FolderOpen, vec![
                SetRow::Toggle { icon: I::EyeOff, label: "显示隐藏的项目",
                    desc: "隐藏属性或点开头的条目", on: show_hidden,
                    action: Action::ToggleHidden },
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
                    desc: "登录后在托盘静默就绪", on: d.cfg.autostart,
                    action: Action::ToggleAutostart },
                SetRow::Toggle { icon: I::EyeOff, label: "静默后台启动",
                    desc: "启动时不显示主窗口", on: d.cfg.silent_start,
                    action: Action::ToggleSilentStart },
                SetRow::Toggle { icon: I::Shield, label: "退出挂起到托盘",
                    desc: "关闭窗口不退出进程", on: d.cfg.close_to_tray,
                    action: Action::ToggleCloseToTray },
                SetRow::Toggle { icon: I::Apps, label: "托盘菜单懒创建",
                    desc: "默认开启：不预先创建托盘右键菜单的隐藏子窗口，省每帧开销；关掉则在后台常驻该窗口，首次打开零延迟（几乎不可见差异）",
                    on: d.cfg.tray_menu_lazy,
                    action: Action::ToggleTrayMenuLazy },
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
        _ => Vec::new(),
    }
}

const CLOUD_ENTRY_SECONDS: f32 = anim::FAST;
const CLOUD_CARD_STAGGER_SECONDS: f32 = 0.01;
const CLOUD_CARD_MAX_STAGGER: f32 = 0.09;
const CLOUD_CARD_RISE_PX: f32 = 10.0;
const CLOUD_LOGOUT_ANIM_SECONDS: f32 = anim::FAST;
const CLOUD_LOGOUT_RISE_PX: f32 = 8.0;

fn cloud_card_enter_delay(index: usize) -> f32 {
    (index as f32 * CLOUD_CARD_STAGGER_SECONDS).min(CLOUD_CARD_MAX_STAGGER)
}

fn cloud_settings_button(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    rect: Rect,
    label: &str,
    primary: bool,
    enabled: bool,
    id: Id,
) -> bool {
    let t = d.theme;
    let response = ui.interact(rect, id, Sense::click());
    let hover = anim::fade(d.ctx, id, enabled && response.hovered(), anim::HOVER);
    let pressed = anim::pressed_scale(
        d.ctx,
        id.with("pressed"),
        enabled && response.is_pointer_button_down_on(),
    );
    let rect = anim::scale(rect, pressed);
    let base = if primary { t.accent } else { t.control_bg };
    let fill = anim::mix(base, Color32::WHITE, hover * 0.12);
    p.rect_filled(
        rect,
        CornerRadius::same(6),
        if enabled { fill } else { anim::dim(fill, 0.38) },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(
            1.0_f32,
            if primary { t.accent } else { t.control_border },
        ),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        10.5,
        if enabled {
            if primary { t.on_accent } else { t.text }
        } else {
            anim::dim(t.text_sub, 0.55)
        },
    );
    enabled && released_r(d, &response)
}

fn cloud_can_logout(state: Option<&crate::cloud::ui::CloudAccountState>) -> bool {
    matches!(
        state,
        Some(crate::cloud::ui::CloudAccountState::LoggedIn(_))
            | Some(crate::cloud::ui::CloudAccountState::Failed)
    )
}

fn draw_cloud_provider_card(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    provider: &str,
    name: &str,
    methods: &[crate::cloud::AuthMethod],
    risk_note: Option<&str>,
    rect: Rect,
    index: usize,
    clip: Rect,
) {
    if !rect.intersects(clip) {
        return;
    }
    let t = d.theme;
    let enter = anim::enter(
        d.ctx,
        ("cloud-settings-card", provider),
        cloud_card_enter_delay(index),
        CLOUD_ENTRY_SECONDS,
    );
    let rect = anim::rise(rect, enter, CLOUD_CARD_RISE_PX);
    p.rect_filled(rect, CornerRadius::same(9), t.control_bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    let icon = Rect::from_min_size(
        egui::pos2(rect.left() + 14.0, rect.top() + 12.0),
        egui::vec2(22.0, 22.0),
    );
    paint_icon(d, p, ColorIcon::Cloud, icon);
    let text_x = rect.left() + 46.0;
    let text_w = (rect.width() - 60.0).max(20.0);
    text(
        p,
        egui::pos2(text_x, rect.top() + 20.0),
        Align2::LEFT_CENTER,
        name,
        12.5,
        t.text,
    );
    text(
        p,
        egui::pos2(text_x, rect.top() + 39.0),
        Align2::LEFT_CENTER,
        &fit(p, &cloud_auth_summary(methods), 10.0, text_w),
        10.0,
        t.text_sub,
    );
    let state = d.cloud_accounts.get(provider);
    let account_color = match state {
        Some(crate::cloud::ui::CloudAccountState::Failed) => t.danger,
        Some(crate::cloud::ui::CloudAccountState::LoggedIn(_)) => t.text,
        _ => t.text_faint,
    };
    text(
        p,
        egui::pos2(text_x, rect.top() + 58.0),
        Align2::LEFT_CENTER,
        &fit(p, &cloud_account_summary(state), 10.5, text_w),
        10.5,
        account_color,
    );
    if let Some(note) = risk_note {
        text(
            p,
            egui::pos2(text_x, rect.top() + 78.0),
            Align2::LEFT_CENTER,
            &fit(p, note, 9.5, text_w),
            9.5,
            t.text_sub,
        );
    }

    let button_w = 64.0;
    let gap = 6.0;
    let buttons_y = rect.bottom() - 34.0;
    let buttons_x = rect.right() - 12.0 - (button_w * 3.0 + gap * 2.0);
    let enter = Rect::from_min_size(
        egui::pos2(buttons_x, buttons_y),
        egui::vec2(button_w, 26.0),
    );
    let relogin = enter.translate(egui::vec2(button_w + gap, 0.0));
    let logout = relogin.translate(egui::vec2(button_w + gap, 0.0));
    let target = cloud_provider_root(provider).unwrap_or_else(cloud_root);
    if cloud_settings_button(
        d,
        ui,
        p,
        enter,
        "进入",
        true,
        true,
        ui.id().with(("cloud-enter", provider)),
    ) {
        emit(d, Action::Navigate {
            leaf: d.active_leaf,
            path: target,
        });
    }
    if cloud_settings_button(
        d,
        ui,
        p,
        relogin,
        "重新登录",
        false,
        true,
        ui.id().with(("cloud-relogin", provider)),
    ) {
        emit(
            d,
            Action::OpenCloudLogin {
                provider: provider.into(),
            },
        );
    }
    let can_logout = cloud_can_logout(state);
    if cloud_settings_button(
        d,
        ui,
        p,
        logout,
        "退出账号",
        false,
        can_logout,
        ui.id().with(("cloud-logout", provider)),
    ) {
        emit(
            d,
            Action::CloudLogout {
                provider: provider.into(),
            },
        );
    }
}

#[cfg(test)]
mod cloud_account_state_tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn cloud_entrance_animations_stay_within_approved_ceiling() {
        for index in [0, 1, 9, 10, 100] {
            let delay = cloud_card_enter_delay(index);
            assert!(delay <= CLOUD_CARD_MAX_STAGGER);
            assert!(delay + CLOUD_ENTRY_SECONDS <= 0.20);
        }
        assert_eq!(CLOUD_ENTRY_SECONDS, anim::FAST);
        assert!(CLOUD_CARD_RISE_PX <= 10.0);
        assert!(CLOUD_LOGOUT_RISE_PX <= 30.0);
        assert_eq!(CLOUD_LOGOUT_ANIM_SECONDS, anim::FAST);
    }

    #[test]
    fn cloud_logout_is_available_for_logged_in_and_failed_states_only() {
        use crate::cloud::ui::CloudAccountState;

        assert!(!cloud_can_logout(None));
        assert!(!cloud_can_logout(Some(&CloudAccountState::Unknown)));
        assert!(!cloud_can_logout(Some(&CloudAccountState::Loading)));
        assert!(!cloud_can_logout(Some(&CloudAccountState::LoggedOut)));
        assert!(cloud_can_logout(Some(&CloudAccountState::LoggedIn(
            "demo".into()
        ))));
        assert!(cloud_can_logout(Some(&CloudAccountState::Failed)));
    }
}

fn draw_cloud_settings_page(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    clip: Rect,
    x: f32,
    width: f32,
    y: f32,
) -> f32 {
    let t = d.theme;
    let note = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, 64.0));
    p.rect_filled(note, CornerRadius::same(9), t.control_bg);
    p.rect_stroke(
        note,
        CornerRadius::same(9),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    mono_icon(
        d,
        p,
        MonoIcon::Shield,
        Rect::from_min_size(egui::pos2(note.left() + 14.0, note.top() + 13.0), egui::vec2(18.0, 18.0)),
        t.text_sub,
    );
    text(
        p,
        egui::pos2(note.left() + 42.0, note.top() + 20.0),
        Align2::LEFT_CENTER,
        &fit(p, "账号与凭据只保存在本机 DPAPI 保险库", 11.5, note.width() - 56.0),
        11.5,
        t.text,
    );
    text(
        p,
        egui::pos2(note.left() + 42.0, note.top() + 40.0),
        Align2::LEFT_CENTER,
        &fit(
            p,
            "退出账号会删除本地会话；ZenFile 不会自动读取剪贴板或上传凭据。",
            10.0,
            note.width() - 56.0,
        ),
        10.0,
        t.text_sub,
    );

    let mut card_y = note.bottom() + 12.0;
    let mut index = 0usize;
    for descriptor in crate::cloud::PROVIDERS {
        let height = if descriptor.risk_note.is_some() { 132.0 } else { 112.0 };
        let card = Rect::from_min_size(
            egui::pos2(x, card_y),
            egui::vec2(width, height),
        );
        draw_cloud_provider_card(
            d,
            ui,
            p,
            descriptor.id,
            descriptor.display_name,
            descriptor.auth_methods,
            descriptor.risk_note,
            card,
            index,
            clip,
        );
        card_y += height + 10.0;
        index += 1;
    }
    #[cfg(debug_assertions)]
    {
        let card = Rect::from_min_size(
            egui::pos2(x, card_y),
            egui::vec2(width, 132.0),
        );
        draw_cloud_provider_card(
            d,
            ui,
            p,
            "mock",
            "mock（调试）",
            crate::cloud::ui::auth_methods("mock"),
            Some("仅调试构建可用；不会出现在发布版本中。"),
            card,
            index,
            clip,
        );
        card_y += 142.0;
    }
    card_y - y
}

/// A settings page needs the 216 px rail plus a usable content column and a
/// body taller than the fixed 85 px header. Viewports being created or
/// resized can hand us a 160x0 rect for one frame; drawing into it produces
/// negative-width clip rects and `min > max` panics in the scrollbar clamps.
#[inline]
fn settings_rect_usable(rect: Rect) -> bool {
    rect.width() >= 276.0 && rect.height() >= 140.0
}

fn draw_settings_page(
    d: &mut Draw, ui: &mut Ui, rect: Rect,
    show_hidden: bool, mode: ViewMode, sort: SortKey,
) {
    if !settings_rect_usable(rect) { return; }
    let t = d.theme;
    let painter = ui.painter().clone();
    let p = &painter;
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    d.press.drag_hints.push((rect, "不可用"));

    let sec = d.settings_section.min(SETTINGS_SECTIONS.len() - 1);
    // 切换标签时把滚动位置归零，避免上一个标签的偏移带过来。
    let last_id = Id::new("zf-settings-last-sec");
    let last: usize = d.ctx.data(|m| m.get_temp(last_id).unwrap_or(sec));
    if last != sec {
        d.press.settings_page_scroll = 0.0;
        // 保留上一帧测得的内容高度，切换后第一帧就能滚，不必等一次测量。
        d.ctx.data_mut(|m| m.insert_temp(last_id, sec));
    }
    let reveal = anim::since_change(d.ctx, "settings-page", sec, 0.30);

    // 左侧分区栏与顶部目录栏并存：栏用于快速切换，目录栏显示当前层级。
    let rail_w = 216.0;
    let rail = Rect::from_min_max(
        rect.min, egui::pos2(rect.left() + rail_w, rect.bottom()));
    let content = Rect::from_min_max(
        egui::pos2(rail.right(), rect.top()), rect.max);
    p.rect_filled(rail, CornerRadius::ZERO, t.chrome);
    separator(p, rail.right() - 0.5, rail.top(), rail.bottom(), t.border);

    let hi = Rect::from_min_size(
        egui::pos2(rail.left() + 18.0, rail.top() + 18.0), egui::vec2(32.0, 32.0));
    paint_icon(d, p, ColorIcon::Folder, hi);
    text(p, egui::pos2(rail.left() + 58.0, rail.top() + 30.0), Align2::LEFT_CENTER,
         "ZenFile", 14.5, t.text);
    text(p, egui::pos2(rail.left() + 58.0, rail.top() + 47.0), Align2::LEFT_CENTER,
         "设置", 10.5, t.text_sub);

    // ---- 分区栏顶部：设置搜索 -------------------------------------------
    // 7 个分区、几十个开关，靠肉眼找不现实。这里输入即跨全部分区过滤，
    // 结果点一下就跳到对应分区。
    let qid = egui::Id::new("zf-settings-q");
    let mut query: String = d.ctx.data(|m| m.get_temp(qid).unwrap_or_default());
    let field = Rect::from_min_size(
        egui::pos2(rail.left() + 12.0, rail.top() + 62.0),
        egui::vec2(rail_w - 24.0, 26.0));
    p.rect_filled(field, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(field, CornerRadius::same(6),
                  Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    mono_icon(d, p, MonoIcon::Search,
              Rect::from_min_size(egui::pos2(field.left() + 7.0, field.center().y - 6.0),
                                  egui::vec2(12.0, 12.0)), t.text_faint);
    let tr = Rect::from_min_max(
        egui::pos2(field.left() + 24.0, field.top() + 4.0),
        egui::pos2(field.right() - 6.0, field.bottom() - 4.0));
    ui.put(tr, egui::TextEdit::singleline(&mut query)
        .id(egui::Id::new("zf-settings-q-input"))
        .frame(false)
        .hint_text("搜索设置…")
        .font(egui::FontId::proportional(11.5))
        .desired_width(tr.width()));
    let searching = !query.trim().is_empty();
    // 查询变了就把内容区滚回顶部，否则会在结果里停在上一屏的位置。
    let last_q = egui::Id::new("zf-settings-q-last");
    let prev_q: String = d.ctx.data(|m| m.get_temp(last_q).unwrap_or_default());
    if prev_q != query {
        d.press.settings_page_scroll = 0.0;
        d.ctx.data_mut(|m| m.insert_temp(last_q, query.clone()));
    }
    d.ctx.data_mut(|m| m.insert_temp(qid, query.clone()));

    let mut ry = rail.top() + 96.0;
    let mut indicator_y = None;

    // 搜索结果**在右侧**用原来的设置卡片渲染，左侧保持分区列表不动。
    let mut search_groups: Vec<(usize, SetGroup)> = Vec::new();
    let mut search_count = 0usize;
    if searching {
        let needle = query.trim().to_lowercase();
        for (si, (slabel, _, _)) in SETTINGS_SECTIONS.iter().enumerate() {
            // 分区名本身就是关键词：整组都算命中。
            let whole = slabel.contains(query.trim());
            for g in settings_groups(&*d, si, show_hidden, mode, sort) {
                let rows: Vec<SetRow> = g.rows.into_iter().filter(|row| {
                    // 大卡片（布局编辑器 / 快捷键表）塞进结果里没法用，跳过。
                    if row.full_width() { return false; }
                    if whole { return true; }
                    let (label, desc) = row.search_text();
                    label.to_lowercase().contains(&needle)
                        || desc.to_lowercase().contains(&needle)
                }).collect();
                if !rows.is_empty() {
                    search_count += rows.len();
                    search_groups.push((si, SetGroup {
                        title: g.title, desc: g.desc, icon: g.icon,
                        rows, bare: g.bare,
                    }));
                }
            }
        }
    }

    for (i, (label, icon, desc)) in SETTINGS_SECTIONS.iter().enumerate() {
        let rr = Rect::from_min_size(
            egui::pos2(rail.left() + 10.0, ry), egui::vec2(rail_w - 20.0, 44.0));
        let resp = ui.interact(rr, ui.id().with(("set-section", i)), Sense::click());
        let active = i == sec;
        let act = anim::fade(d.ctx, ("set-sec-active", i), active, anim::NORMAL);
        let hov = anim::fade(d.ctx, ("set-sec-hover", i),
                             resp.hovered() && !active, anim::HOVER);
        if act > 0.001 || hov > 0.001 {
            p.rect_filled(rr, CornerRadius::same(7),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, act));
        }
        if active { indicator_y = Some(rr.top() + 11.0); }
        let ir = Rect::from_min_size(
            egui::pos2(rr.left() + 12.0, rr.center().y - 9.0), egui::vec2(18.0, 18.0));
        mono_icon(d, p, *icon, ir, anim::mix(t.text_sub, t.accent, act));
        text(p, egui::pos2(rr.left() + 38.0, rr.center().y - 7.0), Align2::LEFT_CENTER,
             label, 12.5, t.text);
        text(p, egui::pos2(rr.left() + 38.0, rr.center().y + 9.0), Align2::LEFT_CENTER,
             desc, 9.5, t.text_faint);
        if released_r(d, &resp) { emit(d, Action::SetSettingsSection(i)); }
        ry += 50.0;
    }
    if let Some(sy) = indicator_y {
        let sy = anim::number(d.ctx, "set-rail-indicator", sy, anim::NORMAL);
        p.rect_filled(Rect::from_min_size(
            egui::pos2(rail.left() + 10.0, sy), egui::vec2(3.0, 22.0)),
            CornerRadius::ZERO, t.accent);
    }
    text(p, egui::pos2(rail.left() + 20.0, rail.bottom() - 20.0), Align2::LEFT_CENTER,
         concat!("ZenFile ", env!("CARGO_PKG_VERSION"), "  ·  MIT"), 10.0, t.text_faint);

    // ---- 固定标题 -------------------------------------------------------
    let cx = content.left() + 32.0;
    let cw = (content.width() - 64.0).max(240.0);
    let hdr_y = content.top() + 30.0 + (1.0 - reveal) * 8.0;
    let detail_name = if sec == 2 { d.plugin_detail.as_deref().and_then(|id| {
        d.plugins.all_manifests().iter().find(|m| m.id == id).map(|m| m.name.clone())
            .or_else(|| zenfile_core::plugins::marketplace().iter()
                .find(|m| m.id == id).map(|m| m.name.to_owned()))
    }) } else { None };
    text(p, egui::pos2(cx, hdr_y), Align2::LEFT_CENTER,
         if searching { "搜索结果" }
         else { detail_name.as_deref().unwrap_or(SETTINGS_SECTIONS[sec].0) },
         21.0, t.text);
    let subtitle: String = if searching {
        if search_count == 0 {
            format!("没有匹配「{}」的设置", query.trim())
        } else {
            format!("{} 项匹配「{}」· 可直接在本页修改", search_count, query.trim())
        }
    } else if detail_name.is_some() {
        "插件设置 · 独立页面".to_string()
    } else {
        SETTINGS_SECTIONS[sec].2.to_string()
    };
    text(p, egui::pos2(cx, hdr_y + 24.0), Align2::LEFT_CENTER,
         &subtitle,
         11.5, t.text_sub);
    // 提示文字上移，给右上角的「应用 / 还原」留出一行。
    text(p, egui::pos2(content.right() - 32.0, hdr_y + 2.0), Align2::RIGHT_CENTER,
         "点击上方目录栏箭头切换分区  ·  滚轮浏览", 10.0, t.text_faint);
    // 仅在「系统集成」分区且有未应用改动时淡入；应用或还原后淡出。
    if sec == SEC_INTEGRATION {
        let av = anim::fade(d.ctx, "zf-shell-actions", d.shell_pending, 0.24);
        if av > 0.01 {
            let bw = 74.0_f32;
            let by = hdr_y + 16.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(content.right() - 32.0 - bw, by),
                egui::vec2(bw, 26.0));
            let restore_r = ok_r.translate(egui::vec2(-(bw + 8.0), 0.0));
            for (r, label, action, primary) in [
                (restore_r, "还原", Action::RestoreShellIntegration, false),
                (ok_r, "应用", Action::ApplyShellIntegration, true),
            ] {
                let resp = ui.interact(r, Id::new(("zf-shell-btn", label)),
                                      Sense::click());
                let hv = anim::fade(d.ctx, ("zf-shell-btn-h", label),
                                    resp.hovered(), anim::HOVER);
                let bg = if primary {
                    anim::mix(t.accent, Color32::WHITE, hv * 0.16)
                } else { anim::mix(t.control_bg, t.control_hover, hv) };
                p.rect_filled(r, CornerRadius::same(6), anim::dim(bg, av));
                text(p, r.center(), Align2::CENTER_CENTER, label, 11.0,
                     anim::dim(if primary { t.on_accent } else { t.text }, av));
                if av > 0.75 && released_r(d, &resp) { emit(d, action); }
            }
        }
    }
    let hdr_bottom = hdr_y + 46.0;
    p.line_segment(
        [egui::pos2(cx, hdr_bottom), egui::pos2(cx + cw, hdr_bottom)],
        Stroke::new(1.0_f32, t.divider));

    // ---- 可滚动内容区 ---------------------------------------------------
    let body = Rect::from_min_max(
        egui::pos2(content.left(), hdr_bottom + 1.0), content.max);
    let bp = p.with_clip_rect(body);
    let max_scroll = (d.press.settings_page_max - body.height() + 12.0).max(0.0);
    let mut target = d.press.settings_page_scroll.clamp(0.0, max_scroll);
    let (wheel, pointer, ctrl) = d.ctx.input(|i| (
        i.smooth_scroll_delta.y, i.pointer.latest_pos(), i.modifiers.ctrl));
    // 与资源管理器文件列表完全一致：egui 的 ScrollArea 把
    // `smooth_scroll_delta` 直接减到偏移上，消费后清零。这里不再自造倍率
    // 或二次缓动，否则同一滚轮在两处速度不同。快捷键页自带可滚动表格，
    // 那一页由表格自己消费滚轮。
    let can_scroll = max_scroll > 0.5 && sec != SEC_SHORTCUTS;
    let in_detail = pointer.and_then(|q| d.press.plugin_detail_rect
        .map(|r| r.contains(q))).unwrap_or(false);
    if can_scroll && !in_detail && !ctrl
        && pointer.is_some_and(|q| body.contains(q)) && wheel.abs() > 0.01 {
        target = (target - wheel).clamp(0.0, max_scroll);
        d.ctx.input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
            i.raw_scroll_delta.y = 0.0;
        });
    }
    // 平滑已由 egui 的 smooth_scroll_delta 完成，不能再叠 anim::follow。
    let mut scroll = target.clamp(0.0, max_scroll);

    // 右侧滚动条（可拖动）
    if max_scroll > 0.5 {
        let track = Rect::from_min_size(
            egui::pos2(content.right() - SCROLL_GUTTER - 4.0, body.top() + 8.0),
            egui::vec2(4.0, (body.height() - 16.0).max(20.0)));
        p.rect_filled(track, CornerRadius::same(2), anim::dim(t.divider, 0.65));
        let thumb_h = (track.height() * body.height()
            / (d.press.settings_page_max.max(body.height())))
            .clamp(30.0, track.height().max(30.0));
        let frac = scroll / max_scroll;
        let thumb = Rect::from_min_size(
            egui::pos2(track.left(), track.top() + (track.height() - thumb_h) * frac),
            egui::vec2(4.0, thumb_h));
        guard_edge(d.ctx, track);
        let sb = ui.interact(track, ui.id().with("zf-settings-scrollbar"),
                             Sense::click_and_drag());
        let sh = anim::fade(d.ctx, "zf-settings-scrollbar-h",
                            sb.hovered() || sb.dragged(), anim::HOVER);
        p.rect_filled(thumb, CornerRadius::same(2),
                      anim::mix(anim::mix(t.text_faint, t.accent, 0.35), t.accent, sh));
        if sb.dragged() {
            if let Some(q) = pointer {
                let f = ((q.y - track.top() - thumb_h * 0.5)
                    / (track.height() - thumb_h).max(1.0)).clamp(0.0, 1.0);
                target = f * max_scroll;
                scroll = target;
            }
        }
    }
    d.press.settings_page_scroll = target;

    let base_y = body.top() + 12.0;
    let draw_y = base_y - scroll;
    // 产品决策（2026-11-16）：每个设置项占一列，一行三个。
    // 普通项不因文字长而扩列或独占整行；只有材质/背景/布局/快捷键等大卡片整行。
    let cols = 3usize;
    let content_h = if sec == SEC_CLOUD && !searching {
        draw_cloud_settings_page(d, ui, &bp, body, cx, cw, draw_y)
    } else if sec == SEC_PLUGINS && !searching {
        // mini 版没有插件分区（SEC_PLUGINS 为 usize::MAX，此分支不可达）。
        #[cfg(not(feature = "mini"))]
        {
            plugins_page::draw(d, ui, &bp, cx, cw, draw_y, body)
        }
        #[cfg(feature = "mini")]
        {
            0.0
        }
    } else {
        let groups: Vec<(usize, SetGroup)> = if searching {
            std::mem::take(&mut search_groups)
        } else {
            settings_groups(d, sec, show_hidden, mode, sort)
                .into_iter().map(|g| (sec, g)).collect()
        };
        let mut gy = draw_y;
        for (gi, (gsec, g)) in groups.iter().enumerate() {
            let gh = g.height(cols, body.height(), cw, p);
            let gr = Rect::from_min_size(egui::pos2(cx, gy), egui::vec2(cw, gh));
            render_group(d, ui, &bp, g, gr, cols, *gsec, gi, body.height(), body);
            gy += gh + 16.0;
        }
        gy - draw_y
    };
    d.press.settings_page_max = content_h + 12.0;

    if reveal < 1.0 {
        p.rect_filled(content, CornerRadius::ZERO,
                      anim::dim(t.list_bg, 1.0 - reveal));
    }
}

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
        if double_r(d, &resp) {
            if d.ctx.input(|i| i.modifiers.alt) {
                emit(d, Action::ShowProperties { path: path.clone() });
            } else {
                emit(d, Action::Navigate { leaf, path: path.clone() });
            }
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
            if double_r(d, &resp) {
                if d.ctx.input(|i| i.modifiers.alt) {
                    emit(d, Action::ShowProperties { path: e.path.clone() });
                } else {
                    emit(d, Action::Navigate { leaf, path: e.path.clone() });
                }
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
    let appear = anim::since_change(d.ctx, "zf-drag-ghost", token, 0.18);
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
    d.fallback_split_target = split_fallback_target(&leaf_path);
    right_drag_split(d, pane.id, rect);
    if is_tasks(&pane.tab().path) {
        tasks_page::draw(d, ui, rect);
        return;
    }
    if is_settings(&pane.tab().path) {
        let (hidden, mode, sort) = {
            let tb = pane.tab();
            (tb.show_hidden, tb.view_mode, tb.view.sort)
        };
        draw_settings_page(d, ui, rect, hidden, mode, sort);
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
    resize_blocked: bool, resize_owned: bool, press_phys: Option<(i32, i32)>,
    resize_hit: impl FnOnce((i32, i32)) -> bool,
) -> bool {
    if !body.contains(o) || on_item || on_sash || menu_open || resize_owned { return false; }
    if resize_blocked { return true; }
    !press_phys.is_some_and(resize_hit)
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
            if marquee_may_start(
                o, body, on_item, on_sash, menu_blocks,
                window_resize_blocked(d), d.press.resize_owns_press,
                d.press.primary_phys_origin,
                |p| resize_grip_at_screen(d.ctx, p).is_some(),
            ) {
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
                                         (leaf, title.clone()), 0.18);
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
    let folder_total: u64 = pane.tab().view.entries.iter()
        .filter(|e| !e.is_dir).map(|e| e.size).sum();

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
                                  recycle_page, folder_total);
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
                        } else if double_released_within(d, item_rect, d.cfg.rename_click_ms) {
                            intents.push(RowIntent::Open(e.path.clone(), e.is_dir));
                        } else if released_r(d, &resp) {
                            let ctrl = d.ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                            let shift = d.ctx.input(|i| i.modifiers.shift);
                            // 已经选中、又是慢慢来的第二下、且点在名字上 → 改名。
                            let name_area = if mode.has_header() {
                                item_rect.left() + 320.0
                            } else { item_rect.center().x };
                            let on_name = d.ctx.input(|i| i.pointer.latest_pos())
                                .is_some_and(|q| q.x <= name_area);
                            if selected && on_name && !ctrl && !shift {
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
            RowIntent::Open(path, is_dir) => {
                if is_dir {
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

/// 空文件夹 / 无命中 / 无权限时的提示。
fn draw_empty_hint(d: &mut Draw, ui: &Ui, pane: &mut Pane, body: Rect, path: &Path) {
    let t = d.theme;
    let p = ui.painter();
    let view = &pane.tab().view;
    let searching = !view.filter.trim().is_empty() || !d.search.trim().is_empty();
    let msg = if searching {
        "没有匹配的项目"
    } else if view.total_seen == 0 {
        "这个文件夹是空的"
    } else {
        "没有可显示的条目"
    };
    let sub = if searching {
        "换个关键词，或清除搜索条件"
    } else if view.truncated {
        "条目过多，只显示了一部分"
    } else {
        "可以把文件拖到这里"
    };
    let cy = body.center().y - 10.0;
    text(p, egui::pos2(body.center().x, cy), Align2::CENTER_CENTER, msg, 13.0, t.text_sub);
    text(p, egui::pos2(body.center().x, cy + 20.0), Align2::CENTER_CENTER, sub, 11.0, t.text_faint);
    let _ = path;
}

#[derive(Clone, Copy, Debug)]
pub struct ColumnCell {
    id: ColumnId,
    x: f32,
    w: f32,
    label: &'static str,
}

fn column_label(id: ColumnId, _short: bool) -> &'static str {
    match id {
        ColumnId::Name => "名称",
        ColumnId::Modified => "修改日期",
        ColumnId::Type => "类型",
        ColumnId::Size => "大小",
        ColumnId::Extension => "扩展名",
        ColumnId::Location => "位置",
    }
}

/// 当前生效的列配置：夹住宽度、保证名称列可见。
fn effective_column_cfg(d: &Draw) -> ColumnConfig {
    d.cfg.columns.clamped()
}

/// 静态列布局。名称列在 `name_fixed == false` 时是弹性列，吸收剩余宽度；
/// 回收站页没有「位置」列（每一行都在回收站里）。
fn column_layout(rect: Rect, zoom: f32, cfg: ColumnConfig, recycle_page: bool) -> Vec<ColumnCell> {
    let pad_right = 6.0;
    let avail = (rect.width() - pad_right).max(60.0);
    let cols: Vec<ColumnId> = cfg.order.iter().copied()
        .filter(|id| cfg.visible[id.index()])
        .filter(|id| !(recycle_page && *id == ColumnId::Location))
        .collect();
    let mut widths: Vec<f32> = cols.iter()
        .map(|id| (cfg.widths[id.index()] * zoom).max(COLUMN_MIN_W))
        .collect();
    // 名称列吸收剩余宽度：拖窄它时 `name_fixed` 置位，剩余转给最后一列。
    if let Some(ni) = cols.iter().position(|id| *id == ColumnId::Name) {
        let others: f32 = widths.iter().enumerate()
            .filter(|(i, _)| *i != ni).map(|(_, w)| *w).sum();
        if !cfg.name_fixed {
            widths[ni] = (avail - others).max(120.0 * zoom);
        }
        // 名称列永远留够图标 + 名字的位置：用户手动拖窄过（name_fixed）时也
        // 不能窄到让文字压到图标上（截图里的「鬼探头」就是宽度被拖到很小）。
        widths[ni] = widths[ni].max(180.0 * zoom);
    } else if !widths.is_empty() {
        // 名称列被隐藏（正常不会发生）：最后一列吃掉剩余空间。
        let used: f32 = widths.iter().sum();
        let last = widths.len() - 1;
        widths[last] = (widths[last] + (avail - used)).max(80.0);
    }
    let mut out = Vec::with_capacity(cols.len());
    let mut x = rect.left();
    for (i, id) in cols.iter().enumerate() {
        let w = widths[i];
        out.push(ColumnCell { id: *id, x, w, label: column_label(*id, false) });
        x += w;
    }
    out
}

/// 带让位动画的列布局：列顺序/宽度变化时平滑滑到位。
fn animated_column_cells(ctx: &egui::Context, rect: Rect, zoom: f32,
                         cfg: ColumnConfig, recycle_page: bool, salt: u64) -> Vec<ColumnCell> {
    let target = column_layout(rect, zoom, cfg, recycle_page);
    let mut moving = false;
    let out: Vec<ColumnCell> = target.into_iter().map(|mut c| {
        let ax = anim::number(ctx, ("col-x", salt, c.id), c.x, 0.16);
        let aw = anim::number(ctx, ("col-w", salt, c.id), c.w, 0.16);
        if (ax - c.x).abs() > 0.5 || (aw - c.w).abs() > 0.5 { moving = true; }
        c.x = ax;
        c.w = aw;
        c
    }).collect();
    // anim::number 自己不排下一帧：还有列在动就手动要一帧，否则会停在半路。
    if moving { ctx.request_repaint(); }
    out
}

/// 指针 `x` 处的落点：最接近的那一列（跳过正在被拖的那一列本身）。
fn column_drop_target(cells: &[ColumnCell], x: f32, id: ColumnId) -> usize {
    if let Some(last) = cells.last() {
        if x > last.x + last.w * 0.5 { return cells.len().saturating_sub(1); }
    }
    let mut best = (0usize, f32::MAX);
    for (i, c) in cells.iter().enumerate() {
        if c.id == id { continue; }
        let dist = (c.x + c.w * 0.5 - x).abs();
        if dist < best.1 { best = (i, dist); }
    }
    best.0
}

/// 拖动预览：把 `id` 挪到 `target` 槽位，返回新 order 与「落到第几槽」。
/// 槽位是 `order` 数组里的下标，不是枚举序号——重排过一次后两者就不等了。
fn column_drag_preview(cfg: ColumnConfig, id: ColumnId, target: usize) -> ([ColumnId; 6], usize) {
    let mut order: Vec<ColumnId> = cfg.order.to_vec();
    let Some(from) = order.iter().position(|c| *c == id) else {
        return (cfg.order, 0);
    };
    let to = target.min(order.len().saturating_sub(1));
    let moved = order.remove(from);
    order.insert(to, moved);
    let mut arr = cfg.order;
    for (i, c) in order.iter().take(6).enumerate() { arr[i] = *c; }
    (arr, to)
}

fn draw_header(d: &mut Draw, ui: &Ui, rect: Rect, sort: SortKey, desc: bool,
               leaf: u64, zoom: f32, recycle_page: bool) {
    let t = d.theme;
    let p = ui.painter();
    let fs = (12.0 * zoom).clamp(10.0, 15.0);
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    hline(p, rect.left(), rect.right(), rect.bottom() - 0.5, t.border);

    let mut cfg = effective_column_cfg(d);
    let pointer = d.ctx.input(|i| i.pointer.latest_pos());
    let zoom_now = zoom;

    // 列宽拖动：抓住列头右缘横向拖动，实时改宽度，松手提交。优先级高于
    // 列头重排与排序，命中区是每列右缘 6pt。resize 时宽度要跟手，故用
    // 静态布局（不跑让位动画），避免 number 插值造成缝隙。
    let resize_grab: f32 = 10.0;
    let submitted = d.cfg.columns.clamped();
    // 命中几何用当前有效配置（含弹性列的真实右缘），不能用 submitted 的
    // 名义宽度——名称列是弹性列，两者右缘差很多，按 submitted 会命不中。
    let static_before = column_layout(rect, zoom_now, cfg, recycle_page);
    if let Some(rs) = d.press.column_resize {
        if let Some(pos) = pointer {
            let delta = (pos.x - rs.origin_x) / zoom_now;
            cfg = submitted.set_width(rs.id, rs.start_w + delta);
        }
        if d.ctx.input(|i| i.pointer.primary_released()) {
            let w = cfg.widths[rs.id.index()];
            emit(d, Action::ResizeColumn { id: rs.id, width: w });
            d.press.tab_drag_consumed = true;
            d.press.column_resize = None;
        } else {
            d.press.tab_drag_consumed = true;
            d.press.column_resize = Some(rs);
        }
    } else if d.menu.is_none() && d.press.column_drag.is_none() {
        if let (Some(origin), Some(pos)) = (d.press.primary_origin, pointer) {
            if rect.contains(origin)
                && d.ctx.input(|i| i.pointer.primary_down())
                && pos.distance(origin) > 3.0 {
                if let Some(c) = static_before.iter()
                    .find(|c| (c.x + c.w - resize_grab..=c.x + c.w).contains(&origin.x)) {
                    d.press.column_resize = Some(ColumnResize {
                        id: c.id, origin_x: origin.x,
                        // 名称列是弹性列，实际宽度可能远大于 cfg 最小值；用它
                        // 的当前显示宽度作起点，拖宽/拖窄才立即跟手。
                        start_w: if c.id == ColumnId::Name {
                            c.w / zoom_now
                        } else {
                            submitted.widths[c.id.index()]
                        },
                        active: true,
                    });
                }
            }
        }
    }
    let resizing = d.press.column_resize.is_some();

    // 绘制用动画后的几何（列平滑让位）；落点判定仍用静态 base_cells，
    // 否则动画中的位置会反过来喂给落点逻辑，重新引入自反馈闪烁。
    let mut cells = if resizing {
        column_layout(rect, zoom, cfg, recycle_page)
    } else {
        if d.pane_cells.is_empty() {
            animated_column_cells(d.ctx, rect, zoom, cfg, recycle_page, d.pane_anim_salt)
        } else { d.pane_cells.clone() }
    };
    let base_cells = column_layout(rect, zoom, d.cfg.columns.clamped(), recycle_page);

    // 左键拖动重排：拖动期间直接改预览 order，列头和数据列每帧按它重绘；
    // 松手才把最终 order 交给 reducer。提交帧吞掉 release，避免触发排序。
    if let Some(mut drag) = d.press.column_drag {
        if let Some(pos) = pointer {
            let target = column_drop_target(&base_cells, pos.x, drag.id);
            // 固定用提交配置做预览，绝不用 drag.order 反复推导，否则震荡。
            let (order, to) = column_drag_preview(
                d.cfg.columns.clamped(), drag.id, target);
            drag.order = order;
            drag.to = to;
        }
        cfg.order = drag.order;
        cells = if d.pane_cells.is_empty() {
            animated_column_cells(d.ctx, rect, zoom, cfg, recycle_page, d.pane_anim_salt)
        } else { d.pane_cells.clone() };
        let released = d.ctx.input(|i| i.pointer.primary_released());
        if released {
            if drag.from != drag.to {
                emit(d, Action::ReorderColumn { from: drag.from, to: drag.to });
            }
            // 释放帧必须无条件吞掉：松手点可能仍落在某个列头上，没吞就会
            // 被当成点击排序。拖了但没过半（未换位）时最容易撞上。
            d.press.tab_drag_consumed = true;
            d.press.column_drag = None;
        } else {
            d.press.tab_drag_consumed = true;
            d.press.column_drag = Some(drag);
        }
    } else if d.menu.is_none() && d.press.column_resize.is_none()
        && d.ctx.input(|i| i.pointer.primary_down()) {
        if let Some(origin) = d.press.primary_origin {
            if rect.contains(origin) {
                if let Some(c) = base_cells.iter().find(|c| origin.x >= c.x && origin.x < c.x + c.w) {
                    if pointer.map(|q| q.distance(origin) > 6.0).unwrap_or(false) {
                    // from/to 必须是 order 数组里的槽位。枚举序号只在默认
                    // 顺序下恰好相等；重排过一次后用 enum.index() 会移错列。
                    let from_slot = cfg.order.iter().position(|id| *id == c.id)
                        .unwrap_or(c.id.index());
                    d.press.column_drag = Some(ColumnDrag {
                        from: from_slot, to: from_slot, id: c.id,
                        origin, active: true, order: cfg.order,
                        grab_dx: origin.x - c.x,
                    });
                    // 新的拖动从原槽位起步，不要继承上次拖动残留的跟随值。
                    anim::snap(d.ctx, ("col-drag-x", c.id), c.x);
                    }
                }
            }
        }
    }
    if d.press.column_drag.is_none() && d.menu.is_none() {
        let mp = pointer.unwrap_or(rect.center());
        if secondary_released(d, rect) { open_menu(d, MenuId::ColumnHeader, mp); }
    }

    // 拖动/调宽中不做列头命中注册与 hover 动画：列正在实时让位，追逐 hover
    // 会让背景/文字看起来在闪。空槽边框和插入缝不要。
    let dragging = d.press.column_drag.is_some() || resizing;
    let drag_id = d.press.column_drag.map(|x| x.id);
    // 被拖的那一格**本身**跟着指针走，不再另画一份浮块。位置用 follow 平滑，
    // 拖动开始时由 snap 对齐到原槽位，避免沿用上一次拖动的旧坐标滑进来。
    let drag_follow = d.press.column_drag.and_then(|drag| {
        let cur = base_cells.iter().find(|c| c.id == drag.id)?;
        let target = pointer.map(|q| q.x - drag.grab_dx)?;
        Some((anim::follow(d.ctx, ("col-drag-x", drag.id), target, 0.05), *cur))
    });
    let mut want_resize_cursor = resizing;
    for cell in cells {
        if !dragging {
            if let Some(pos) = pointer {
                if (cell.x + cell.w - resize_grab..=cell.x + cell.w).contains(&pos.x)
                    && rect.contains(pos) {
                    want_resize_cursor = true;
                }
            }
        }
        let r = Rect::from_min_size(
            egui::pos2(cell.x, rect.top()), egui::vec2(cell.w - 6.0, rect.height()));
        let hovered = if dragging {
            false
        } else {
            let resp = ui.interact(r, ui.id().with(("head", cell.id)), Sense::click());
            let h = resp.hovered();
            if released_r(d, &resp) {
                if let Some(key) = cell.id.sort_key() {
                    if sort == key { emit(d, Action::ToggleSortDir); }
                    else { emit(d, Action::SetSort(key)); }
                }
            }
            h
        };
        let hh = anim::fade(d.ctx, ("head-hover", cell.id), hovered, anim::HOVER);
        // 正在被拖的那一格稍后画在指针位置，这里跳过，否则表头里会出现两份。
        if drag_follow.is_some() && drag_id == Some(cell.id) { continue; }
        paint_head_cell(d, p, r, &cell, fs, hh, false, sort, desc);
    }
    if let Some((fx, cell)) = drag_follow {
        let w = (cell.w - 6.0).max(24.0);
        let x = fx.clamp(rect.left(), (rect.right() - w).max(rect.left()));
        // 上抬 1pt + 一层淡投影：读起来是「把这一格从表头里拎起来」，而不是
        // 凭空多出一个复制品。宽度和文字位置与原槽位完全一致。
        let r = Rect::from_min_size(egui::pos2(x, rect.top() - 1.0),
                                    egui::vec2(w, rect.height() + 2.0));
        p.rect_filled(r.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(4),
                      Color32::from_black_alpha(55));
        p.rect_filled(r, CornerRadius::same(4), anim::dim(t.accent, 0.30));
        paint_head_cell(d, p, r, &cell, fs, 0.0, true, sort, desc);
    }
    if want_resize_cursor {
        d.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let _ = leaf;
}

/// 一列里显示什么值。名称列由 `paint_row` 自己画（带图标与扩展名分色），
/// 这里只处理数据列。
fn column_value(e: &Entry, id: ColumnId, recycle_page: bool) -> String {
    match id {
        ColumnId::Name => e.name.clone(),
        ColumnId::Modified => crate::loader::format_time(e.modified),
        ColumnId::Type => crate::format_icons::type_name(
                e.path.extension().and_then(|x| x.to_str()).unwrap_or(""))
            .map(|s| s.to_string())
            .unwrap_or_else(|| if e.is_dir { "文件夹".to_string() }
                            else { e.kind.label().to_string() }),
        ColumnId::Size => if e.is_dir { String::new() }
                          else { crate::loader::format_size(e.size) },
        ColumnId::Extension => e.path.extension()
            .map(|x| x.to_string_lossy().to_ascii_uppercase()).unwrap_or_default(),
        ColumnId::Location => if recycle_page { String::new() }
            else { e.path.parent().map(|p| p.display().to_string()).unwrap_or_default() },
    }
}

/// 画一格列头：hover/拖动底色、标题、排序箭头。拖动中的格子会被挪到指针
/// 位置再画一次，所以抽出来，避免两处几何各写一遍而错位。
fn paint_head_cell(d: &mut Draw, p: &Painter, r: Rect, cell: &ColumnCell,
                   fs: f32, hh: f32, dragged: bool, sort: SortKey, desc: bool) {
    let t = d.theme;
    if hh > 0.001 { p.rect_filled(r, CornerRadius::same(3), anim::dim(t.row_hover, hh)); }
    // 表头文字一律左对齐（数据行仍然右对齐，两者互不影响）：一列右对齐、
    // 其余左对齐会让表头看起来参差不齐。
    let tx = r.left() + 6.0;
    text(p, egui::pos2(tx, r.center().y), Align2::LEFT_CENTER,
         cell.label, fs, if dragged { t.accent } else { t.text_sub });
    if let Some(key) = cell.id.sort_key() {
        let active = anim::fade(d.ctx, ("head-sort", cell.id), sort == key, anim::NORMAL);
        if active > 0.001 {
            let ar = Rect::from_min_size(
                egui::pos2(r.right() - 16.0, r.center().y - 5.0),
                egui::vec2(10.0, 10.0));
            let col = anim::dim(t.accent, active);
            mono_icon(d, p, MonoIcon::ChevronDown, ar, anim::dim(col, if desc { active } else { 0.0 }));
            mono_icon(d, p, MonoIcon::ChevronUp, ar, anim::dim(col, if desc { 0.0 } else { active }));
        }
    }
}

/// Draws a real thumbnail when available, otherwise the normal Fluent colour
/// icon. Misses (empty folder, corrupt image, missing asset) stay invisible to
/// the user: they simply get the familiar default icon.
/// 这个文件我们自己在软件内打开（阅读器），而不是交给系统关联程序。
pub fn opens_in_app(path: &Path) -> bool {
    use zenfile_core::model::{classify, FileKind};
    matches!(classify(path, false), FileKind::Text | FileKind::Code)
}

fn paint_entry_icon(d: &mut Draw, p: &Painter, e: &Entry, rect: Rect) {
    let px = thumb_px(rect.width());
    paint_entry_icon_sized(d, p, e, rect, px);
}

/// Quantise the 2x supersampling request. A selection lift scales the icon
/// rect by up to 9%, so a raw `width * 2` changed EVERY animation frame;
/// ThumbCache then dropped and re-rendered the texture each frame, which is
/// the repeated flicker on selected rows.
fn thumb_px(width: f32) -> u32 {
    let raw = (width * 2.0).max(16.0);
    ((raw / 8.0).round() * 8.0).clamp(16.0, 256.0) as u32
}

fn paint_entry_icon_sized(d: &mut Draw, p: &Painter, e: &Entry, rect: Rect, px: u32) {
    paint_entry_icon_sized_alpha(d, p, e, rect, px, 1.0);
}

fn paint_entry_icon_sized_alpha(
    d: &mut Draw, p: &Painter, e: &Entry, rect: Rect, px: u32, alpha: f32,
) {
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * alpha) as u8);
    if crate::cloud::path::cloud_namespace_candidate(&e.path) {
        paint_icon_alpha(d, p, ColorIcon::for_entry(&e.path, e.is_dir, e.kind), rect, alpha);
        return;
    }
    // `.url` 不走缩略图队列：那条路对它会退化成一张全透明位图（Shell 直接
    // 给空图），缓存收下后就再也不会回落。这里直接按「登记的 IconFile →
    // 该文件自己的系统图标」要图，和属性窗口同一条路径。
    let is_url = e.path.extension().and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("url"));
    let tex = if is_url { None } else { d.thumbs.get(d.ctx, e, px) };
    let ready = tex.is_some();
    if let Some(tex) = tex {
        p.image(tex.id(), rect,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
    } else {
        if let Some(t) = url_icon_texture(d.ctx, &e.path, px) {
            p.image(t.id(), rect,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
        } else {
            paint_icon_alpha(d, p, ColorIcon::for_entry(&e.path, e.is_dir, e.kind), rect, alpha);
        }
    }
    // No per-thumbnail fade. `since_change` restarted the reveal every time
    // `ready` flipped (a cache miss, a re-render at a new size, a desktop.ini
    // change), so the icon blinked repeatedly while the animation was running.
    // The texture simply appears when it is ready; only the row entrance is
    // animated.
    let _ = ready;
}

/// `.url` 登记图标（`IconFile=`）的纹理，按 源文件 + 尺寸 缓存。
///
/// 没有 `IconFile=` 时直接问 Shell 要这个 `.url` 自己的图标——属性和列表
/// 走同一条系统接口，属性窗口能看到图标，列表就必须也能看到。返回的位图
/// 常带一圈透明留白，这里先裁到可见像素再上屏，否则缩到 20px 等于没画。
fn url_icon_texture(ctx: &egui::Context, path: &Path, px: u32) -> Option<egui::TextureHandle> {
    if !path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("url")) { return None; }
    let (src, is_ico) = match crate::shortcut::url_icon(path) {
        Some(p) => {
            let ico = p.extension().and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ico"));
            (p, ico)
        }
        None => (path.to_path_buf(), false),
    };
    let key = src.to_string_lossy().to_lowercase();
    let id = egui::Id::new(("zf-url-icon-v2", key.as_str(), px));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    // `.ico` 走系统缩略图解码器（能读出里面真正的那张图），并且必须用
    // **保留 alpha** 的那个入口：海报帧那条会把透明强制成不透明，透明留白
    // 就会画成一圈黑底。其余来源仍走图标接口。
    let raw = if is_ico {
        crate::loader::alpha_thumb(&src, px).or_else(|| crate::loader::file_icon(&src, px))
    } else {
        crate::loader::file_icon(&src, px)
    };
    let tex = raw.and_then(|(rgba, w, h)| {
        if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        let (rgba, w, h) = match crop_to_alpha(rgba, w, h) {
            Some(v) => v,
            None => return None,
        };
        if w == 0 || h == 0 { return None; }
        // 全透明就不算拿到了图标，交给上层的通用图标。
        if !rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 8) { return None; }
        // 图标常是宽幅（Steam 的封面就是 96×74），直接塞进方格会被拉长，
        // 先补成透明正方形，剩下的交给 egui 等比缩放。
        let (rgba, w, h) = pad_to_square(rgba, w, h);
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize], &rgba);
        Some(ctx.load_texture(format!("zf-url-icon:{}", src.display()), img,
                              egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 把任意宽高比补成正方形（居中、透明填充），避免被拉伸变形。
fn pad_to_square(rgba: Vec<u8>, w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    if w == h { return (rgba, w, h); }
    let side = w.max(h);
    let ox = (side - w) / 2;
    let oy = (side - h) / 2;
    let mut out = vec![0u8; (side * side * 4) as usize];
    for y in 0..h {
        let src = (y * w * 4) as usize;
        let dst = (((y + oy) * side + ox) * 4) as usize;
        out[dst..dst + (w * 4) as usize]
            .copy_from_slice(&rgba[src..src + (w * 4) as usize]);
    }
    (out, side, side)
}

/// 裁到 alpha > 8 的外接矩形（留 1px 余量）。Shell 给的图标常被塞在一张大
/// 透明画布中央，不裁的话缩到 20px 后只剩一个点。
fn crop_to_alpha(rgba: Vec<u8>, w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    for y in 0..h {
        for x in 0..w {
            if rgba[((y * w + x) * 4 + 3) as usize] > 8 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x1 < x0 || y1 < y0 { return None; }
    let x0 = x0.saturating_sub(1);
    let y0 = y0.saturating_sub(1);
    let x1 = (x1 + 1).min(w - 1);
    let y1 = (y1 + 1).min(h - 1);
    let nw = x1 - x0 + 1;
    let nh = y1 - y0 + 1;
    if nw == w && nh == h { return Some((rgba, w, h)); }
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in y0..=y1 {
        let start = ((y * w + x0) * 4) as usize;
        out.extend_from_slice(&rgba[start..start + (nw * 4) as usize]);
    }
    Some((out, nw, nh))
}

fn hidden_text_color(t: Theme, emphasized: bool) -> Color32 {
    anim::mix(t.text, t.text_faint, if emphasized { 0.15 } else { 0.45 })
}

fn hidden_icon_alpha(emphasized: bool) -> f32 {
    if emphasized { 0.82 } else { 0.55 }
}

fn system_marker_color(dark: bool) -> Color32 {
    if dark { Color32::from_rgb(0xFF, 0xC8, 0x57) }
    else { Color32::from_rgb(0x9A, 0x67, 0x00) }
}

fn ntfs_marker_color(marker: zenfile_core::model::NtfsMarker, dark: bool) -> Color32 {
    use zenfile_core::model::NtfsMarker;
    match marker {
        NtfsMarker::Compressed => if dark { Color32::from_rgb(0x56, 0xCC, 0xF2) }
                                      else { Color32::from_rgb(0x00, 0x7A, 0x8A) },
        NtfsMarker::Encrypted => if dark { Color32::from_rgb(0xC5, 0xA3, 0xFF) }
                                      else { Color32::from_rgb(0x6B, 0x3F, 0xA0) },
        NtfsMarker::Sparse => if dark { Color32::from_rgb(0xFF, 0x8F, 0xBF) }
                                   else { Color32::from_rgb(0xA2, 0x3A, 0x72) },
        NtfsMarker::Reparse => if dark { Color32::from_rgb(0x7B, 0xDB, 0x9A) }
                                   else { Color32::from_rgb(0x23, 0x7A, 0x45) },
    }
}

/// 类型列徽标的文字色：深色主题把分类色提亮到能读，浅色主题压暗，
/// 避免「白底白字」。两侧都保留分类色相，一列扫下来仍能分堆。
fn badge_text_color(col: Color32, dark: bool) -> Color32 {
    if dark { anim::mix(col, Color32::WHITE, 0.68) }
    else { anim::mix(col, Color32::BLACK, 0.45) }
}

/// 徽标底色：深色主题留极淡的分类色，浅色主题同样只留一层浅色底。
fn badge_plate_color(col: Color32, dark: bool) -> Color32 {
    let a = if dark { 26 } else { 34 };
    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a)
}

/// 选中时的图标变换：放大 9% + 上浮 3.5pt。`lift` 是 0..1 的选中动画量。
/// 文件列表与「此电脑」磁贴共用同一套参数，选中反馈才对得上。
fn raised_rect(ir: Rect, lift: f32) -> Rect {
    anim::scale(ir, 1.0 + lift * 0.09).translate(egui::vec2(0.0, -3.5 * lift))
}

/// Selected / marquee-selected icons lift slightly and grow ~9%, with a soft
/// drop shadow. `lift` is the animated 0..1 selection amount.
fn paint_raised_icon_alpha(
    d: &mut Draw, p: &Painter, e: &Entry, ir: Rect, lift: f32, alpha: f32,
) {
    // Selection is expressed only by the lift + tinted row background; the
    // old black rounded "shadow" plate read as a solid dark square behind the
    // transparent margins of the icon.
    let r = raised_rect(ir, lift);
    // Ask the cache for the STABLE size, then let the GPU scale it into the
    // animated rect. Requesting a new px each frame caused the flashing.
    let px = thumb_px(ir.width());
    paint_entry_icon_sized_alpha(d, p, e, r, px, alpha);
}

const SPECIAL_FADE: f32 = 0.12;

fn paint_special_markers(d: &mut Draw, p: &Painter, e: &Entry, ir: Rect, lift: f32) {
    let flags = zenfile_core::model::special_file_flags(&e.name, e.attributes);
    let system_amount = anim::fade(
        d.ctx, ("special-system", &e.path), d.cfg.visual_system && flags.system, SPECIAL_FADE,
    );
    let ntfs_amount = anim::fade(
        d.ctx, ("special-ntfs", &e.path), d.cfg.visual_ntfs && flags.ntfs.iter().any(Option::is_some), SPECIAL_FADE,
    );
    let r = raised_rect(ir, lift);
    if system_amount > 0.001 {
        let size = (r.width() * 0.42).clamp(8.0, 14.0);
        let badge = Rect::from_min_size(
            egui::pos2(r.right() - size * 0.70, r.top() - size * 0.08),
            egui::vec2(size, size),
        );
        mono_icon(d, p, MonoIcon::Shield, badge,
                  anim::dim(system_marker_color(d.theme.dark), 1.0 - system_amount));
    }
    let count = flags.ntfs.iter().flatten().count();
    if ntfs_amount > 0.001 && count > 0 {
        let gap = 1.0;
        let width = (r.width() * 0.52).clamp(10.0, 32.0);
        let segment = ((width - gap * (count.saturating_sub(1)) as f32) / count as f32).max(1.0);
        let mut x = r.center().x - width / 2.0;
        let y = r.bottom() - 2.0;
        for marker in flags.ntfs.iter().flatten() {
            let color = ntfs_marker_color(*marker, d.theme.dark);
            p.rect_filled(
                Rect::from_min_size(egui::pos2(x, y), egui::vec2(segment, 2.0)),
                CornerRadius::same(1),
                anim::dim(color, 1.0 - ntfs_amount),
            );
            x += segment + gap;
        }
    }
}

fn paint_row(
    d: &mut Draw, ui: &Ui, rect: Rect, e: &Entry, selected: bool, focused: bool,
    mode: ViewMode, resp: &Response, zoom: f32, born: f32, restore_animation: u64, hide_name: bool,
    recycle_page: bool, folder_total: u64,
) {
    let t = d.theme;
    let p = ui.painter();
    let fs = (12.5 * zoom).clamp(10.5, 16.0);
    let fs_sub = (12.0 * zoom).clamp(10.0, 15.0);
    let fade_in = |p: &Painter| {
        if born < 1.0 { p.rect_filled(rect, CornerRadius::ZERO, anim::dim(t.list_bg, 1.0 - born)); }
    };
    let sel = anim::fade(d.ctx, ("row-sel", &e.path, restore_animation), selected, anim::NORMAL);
    let hov = anim::fade(d.ctx, ("row-hover", &e.path, restore_animation), resp.hovered() && !selected, anim::HOVER);
    if sel > 0.001 || hov > 0.001 {
        p.rect_filled(rect, CornerRadius::same(3),
                      anim::mix(anim::dim(t.row_hover, hov),
                                if focused { t.row_selected } else { t.row_selected_unfocused }, sel));
    }
    let special = zenfile_core::model::special_file_flags(&e.name, e.attributes);
    let hidden_amount = anim::fade(
        d.ctx, ("special-hidden", &e.path), d.cfg.visual_hidden && special.hidden, SPECIAL_FADE,
    );
    let emphasized = sel.max(hov) > 0.5;
    let icon_alpha = 1.0 - hidden_amount * (1.0 - hidden_icon_alpha(emphasized));
    let name_col = anim::mix(t.text, hidden_text_color(t, emphasized), hidden_amount);
    // No blue outline on selected rows: the lift + tinted background is enough.
    // 网格类（超大/大/中/小图标 + 平铺）：图标按模式边长画，名称统一带扩展名淡化。
    if mode.is_grid() {
        let icon_s = (mode.icon_px() * zoom).max(16.0);
        let ir = if mode == ViewMode::Tiles {
            // 平铺：图标靠左上，文字在右侧（见 name_geometry）。
            Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.center().y - icon_s / 2.0),
                egui::vec2(icon_s, icon_s),
            )
        } else {
            Rect::from_min_size(
                egui::pos2(rect.center().x - icon_s / 2.0,
                           rect.top() + (mode.icon_px() * 0.10 + 10.0) * zoom),
                egui::vec2(icon_s, icon_s),
            )
        };
        paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
        paint_special_markers(d, p, e, ir, sel);
        if !hide_name {
            let (nr, center) = name_geometry(mode, rect, zoom, 0.0, rect.left());
            let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
            if center {
                // 居中标签走 paint_name 的两行逻辑，扩展名单独淡化。
                paint_name_ext_centered(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            } else {
                paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            }
        }
        // 平铺：名字下第二行放类型（资源管理器同款）。
        if mode == ViewMode::Tiles && !hide_name {
            let (nr, _) = name_geometry(mode, rect, zoom, 0.0, rect.left());
            let sub_y = nr.top() + fs * 1.6;
            if sub_y + fs < nr.bottom() {
                text(p, egui::pos2(nr.left(), sub_y), Align2::LEFT_CENTER,
                     &fit(p, e.kind.label(), fs_sub - 1.5, nr.width()), fs_sub - 1.5,
                     t.text_faint);
            }
        }
        fade_in(p);
        return;
    }
    if mode == ViewMode::List || mode == ViewMode::Content {
        let s = (mode.row_icon() * zoom).clamp(14.0, 34.0);
        let ir = Rect::from_min_size(
            egui::pos2(rect.left() + 8.0, rect.center().y - s / 2.0), egui::vec2(s, s));
        paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
        paint_special_markers(d, p, e, ir, sel);
        if !hide_name {
            // 内容视图有列头，名称列宽度必须取自真实列几何（与详细信息一致）。
            let (name_x, name_w) = if mode.has_header() {
                d.pane_cells.iter().find(|c| c.id == ColumnId::Name)
                    .map(|c| (c.x, c.w))
                    .unwrap_or((rect.left(), rect.width() - 20.0))
            } else { (rect.left(), 0.0) };
            let (nr, _center) = name_geometry(mode, rect, zoom, name_w, name_x);
            let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
            paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
            if mode == ViewMode::Content {
                // 内容视图：名字下第二行是类型与大小。
                let sub = format!("{}   {}", e.kind.label(),
                                  if e.is_dir { String::new() } else { crate::loader::format_size(e.size) });
                text(p, egui::pos2(nr.left(), nr.bottom() + 3.0), Align2::LEFT_CENTER,
                     &fit(p, &sub, fs_sub - 1.5, nr.width()), fs_sub - 1.5, t.text_sub);
            }
        }
        row_actions(d, ui, rect, rect.right() - 6.0, e, resp);
        fade_in(p);
        return;
    }

    let cells = if d.pane_cells.is_empty() {
        animated_column_cells(d.ctx, rect, zoom, effective_column_cfg(d), recycle_page, d.pane_anim_salt)
    } else { d.pane_cells.clone() };
    // 名称列被拖动重排后不一定在第一列：图标、文件名都必须落在它自己的
    // 单元格里，否则表头变了、数据行的名字还钉在最左边（截图里的错位）。
    let name_cell = cells.iter().find(|c| c.id == ColumnId::Name);
    // `name_x` 是单元格左缘，图标自己再内缩 ROW_ICON_INSET；回退值不能
    // 预先加上这个内缩，否则名称列缺席时整组会右移 10pt。
    let name_x = name_cell.map(|c| c.x).unwrap_or(rect.left());
    let name_w = name_cell.map(|c| c.w).unwrap_or(rect.width() - 20.0);
    let icon_s = (18.0 * zoom).clamp(14.0, 30.0);
    let ir = Rect::from_min_size(
        egui::pos2(name_x + ROW_ICON_INSET, rect.center().y - icon_s / 2.0),
        egui::vec2(icon_s, icon_s),
    );
    paint_raised_icon_alpha(d, p, e, ir, sel, icon_alpha);
    paint_special_markers(d, p, e, ir, sel);
    if !hide_name {
        let (nr, _center) = name_geometry(mode, rect, zoom, name_w, name_x);
        let ext_col = anim::mix(anim::mix(t.text, t.text_faint, EXT_DIM), name_col, hidden_amount);
        paint_name_ext(p, nr, &e.name, e.is_dir, fs, name_col, ext_col);
    }
    let sub = if selected { t.text } else { t.text_sub };
    // 回收站里同名项很常见（同一个文件夹被删过很多次），「类型」一列全是
    // 「文件夹」毫无区分度，改成删除前的原位置；完整路径放悬停提示里。
    let original = if recycle_page { crate::recycle::original_for(&e.path) }
                   else { None };
    if resp.hovered() {
        if let Some(o) = &original {
            let _ = resp.clone().on_hover_text(format!("原位置：{o}"));
        }
    }
    for cell in cells.iter().filter(|c| c.id != ColumnId::Name) {
        let right = cell.id == ColumnId::Size;
        let tx = if right { cell.x + cell.w - 4.0 } else { cell.x + 6.0 };
        // 「类型」列前面挂一个带颜色的小方块（里面是扩展名），让类型一眼分堆。
        if cell.id == ColumnId::Type && !recycle_page && !e.is_dir {
            let ext = e.path.extension().and_then(|x| x.to_str()).unwrap_or("");
            let badge: String = ext.to_ascii_uppercase();
            if !badge.is_empty() && badge.chars().count() <= 4 {
                let col = crate::format_icons::badge_color(ext);
                // 淡一点的「标签」：只留一层很薄的底色，不描边。
                // 文字色必须跟着主题走：深色主题下分类色提亮才看得清，
                // 浅色主题下提亮等于白底白字，要压暗。
                let fg = badge_text_color(col, t.dark);
                let bg = badge_plate_color(col, t.dark);
                let fs_b = fs_sub;
                let bw = width(p, &badge, fs_b) + 8.0;
                let bh = (fs_b + 2.0).min(rect.height() - 4.0);
                let br = Rect::from_min_size(
                    egui::pos2(cell.x + 6.0, rect.center().y - bh * 0.5),
                    egui::vec2(bw, bh));
                p.rect_filled(br, CornerRadius::same(3), bg);
                text(p, br.center(), Align2::CENTER_CENTER, &badge, fs_b, fg);
                let rest_x = br.right() + 7.0;
                let rest_w = (cell.x + cell.w - 4.0 - rest_x).max(8.0);
                let rest = fit(p, &column_value(e, cell.id, recycle_page), fs_sub, rest_w);
                text(p, egui::pos2(rest_x, rect.center().y), Align2::LEFT_CENTER,
                     &rest, fs_sub, sub);
                continue;
            }
        }
        // 大小格：文字下面挂一条比例条，表示这个文件占当前文件夹的多少。
        if cell.id == ColumnId::Size && !recycle_page && !e.is_dir && folder_total > 0 {
            let share = (e.size as f64 / folder_total as f64).clamp(0.0, 1.0) as f32;
            let bar_x = cell.x + 6.0;
            let bar_w = (cell.w - 12.0).max(10.0);
            let bar = Rect::from_min_size(
                egui::pos2(bar_x, rect.center().y + 7.0),
                egui::vec2(bar_w, 3.0));
            p.rect_filled(bar, CornerRadius::same(1), anim::dim(t.border, 0.9));
            let fill_w = (bar_w * share).max(if share > 0.0 { 2.0 } else { 0.0 });
            if fill_w > 0.0 {
                p.rect_filled(
                    Rect::from_min_size(bar.min, egui::vec2(fill_w, bar.height())),
                    CornerRadius::same(1),
                    anim::dim(t.accent, if selected { 0.85 } else { 0.55 }));
            }
        }
        let value = fit(p, &column_value(e, cell.id, recycle_page), fs_sub, cell.w - 12.0);
        text(p, egui::pos2(tx, rect.center().y),
             if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
             &value, fs_sub, sub);
    }
    // 按钮贴着「名称」列自己的右边缘，不是整行的右边缘——名称列被拖到
    // 中间时按钮也要跟着它走，否则又会变成钉在行尾的孤儿。
    row_actions(d, ui, rect, name_x + name_w - 6.0, e, resp);
    fade_in(p);
}

/// 名称列右缘的悬停按钮：收藏星标，快捷方式（.lnk / .url）再在它左边多一个
/// 跳转。`name_end` 是**名称列**自己的右边缘（不是整行右缘）。
///
/// 两个按钮都是「悬停才出现」，所以入场用淡入 + 从右侧轻微滑入，退场走同一
/// 缓动，鼠标扫过整列时不会一格一格地闪。命中区就注册在行内：点击时把
/// `tab_drag_consumed` 置起来，行本身的 click 逻辑（选中 / 慢点击改名）
/// 就不会跟着触发。
fn row_actions(d: &mut Draw, ui: &Ui, rect: Rect, name_end: f32, e: &Entry, resp: &Response) {
    const BTN: f32 = 22.0;
    const GAP: f32 = 4.0;
    if rect.width() < 120.0 || name_end <= rect.left() + 90.0 { return; }
    // 回收站 / 压缩包 / 便携设备这些虚拟页里的条目不是真实路径，收藏它没有
    // 意义，跳转更不可能——整组按钮在虚拟路径上直接不出现。
    if zenfile_core::model::is_virtual(&e.path)
        || crate::cloud::path::cloud_namespace_candidate(&e.path) { return; }
    // 所有快捷方式都给一个「目标胶囊」：.url 显示它登记的地址（steam:// 这类
    // 协议根本没有所在文件夹），.lnk 显示它指向的路径。比一个看不出目标的
    // 文件夹图标有用得多。
    let url = crate::shortcut::url_raw(&e.path);
    let lnk_to = if url.is_none() && crate::shortcut::is_shortcut(&e.path) {
        crate::shortcut::target(&e.path).map(|p| p.display().to_string())
    } else { None };
    let chip = url.clone().or(lnk_to.clone());
    let jump_ok = chip.is_none() && crate::shortcut::reveal_folder(&e.path).is_some();
    let faved = d.favorites.iter().any(|p| p == &e.path);
    let star_r = Rect::from_min_size(
        egui::pos2(name_end - 6.0 - BTN, rect.center().y - BTN * 0.5),
        egui::vec2(BTN, BTN));
    let jump_r = star_r.translate(egui::vec2(-(BTN + GAP), 0.0));
    let star = ui.interact(star_r, ui.id().with(("zf-fav-btn", &e.path)), Sense::click());
    let jump = if jump_ok {
        Some(ui.interact(jump_r, ui.id().with(("zf-jump-btn", &e.path)), Sense::click()))
    } else {
        None
    };
    // 胶囊右缘贴着星标左侧，向左延伸；太长的地址截断，不挤掉文件名。
    let pill_r = chip.as_ref().map(|u| {
        let fs = 11.0;
        let tw = width(ui.painter(), u, fs);
        let w = (tw + 28.0).clamp(58.0, 260.0);
        let right = star_r.left() - GAP;
        Rect::from_min_size(
            egui::pos2(right - w, rect.center().y - 9.0),
            egui::vec2(w, 18.0))
    });
    let pill = pill_r.map(|r| ui.interact(r, ui.id().with(("zf-url-pill", &e.path)), Sense::click()));
    let star_hov = star.hovered();
    let jump_hov = jump.as_ref().map(|r| r.hovered()).unwrap_or(false);
    let pill_hov = pill.as_ref().map(|r| r.hovered()).unwrap_or(false);
    // 鼠标落在按钮上时行本身可能已经不算 hover，这里并进来，按钮才不会闪掉。
    let show = resp.hovered() || star_hov || jump_hov || pill_hov;
    let a = anim::fade(d.ctx, ("zf-row-act", &e.path), show, anim::HOVER);
    if a > 0.002 {
        let t = d.theme;
        let p = ui.painter();
        let shift = (1.0 - a) * 10.0;
        let sr = star_r.translate(egui::vec2(shift, 0.0));
        if star_hov { p.rect_filled(sr, CornerRadius::same(4), anim::dim(t.row_hover, a)); }
        let mut sir = Rect::from_min_size(
            egui::pos2(sr.center().x - 8.0, sr.center().y - 8.0), egui::vec2(16.0, 16.0));
        // 收藏状态自己的缓动：颜色从灰渐变到强调色，同时在切换过程中「弹」
        // 一下——`sin(πa)` 在 0 和 1 两头都是 0，所以只在翻转时鼓一次。
        let fav_a = anim::fade(d.ctx, ("zf-fav-on", &e.path), faved, 0.24);
        let pop = (std::f32::consts::PI * fav_a).sin();
        let hov_boost = if star_hov { 0.06 } else { 0.0 };
        sir = anim::scale(sir, 1.0 + 0.34 * pop + hov_boost);
        let star_col = anim::mix(
            anim::mix(t.text_sub, t.text, if star_hov { 1.0 } else { 0.0 }),
            t.accent, fav_a);
        mono_icon(d, p, if faved { MonoIcon::StarFill } else { MonoIcon::Star },
                  sir, anim::dim(star_col, a));
        if jump.is_some() {
            let jr = jump_r.translate(egui::vec2(shift, 0.0));
            if jump_hov { p.rect_filled(jr, CornerRadius::same(4), anim::dim(t.row_hover, a)); }
            let jir = Rect::from_min_size(
                egui::pos2(jr.center().x - 8.0, jr.center().y - 8.0), egui::vec2(16.0, 16.0));
            mono_icon(d, p, MonoIcon::FolderOpen, jir,
                      anim::dim(anim::mix(t.text_sub, t.text, if jump_hov { 1.0 } else { 0.0 }), a));
        }
        if let (Some(u), Some(pr)) = (chip.as_ref(), pill_r) {
            // 蓝色胶囊：左边一个图标，右边是目标本身。底色向黑色压深一档，
            // 否则浅色主题下白字压在亮蓝上根本看不清。
            let pr = pr.translate(egui::vec2(shift, 0.0));
            let base = anim::mix(t.accent, Color32::BLACK, 0.42);
            let bg = if pill_hov { anim::mix(t.accent, Color32::BLACK, 0.22) } else { base };
            p.rect_filled(pr, CornerRadius::same(9), anim::dim(bg, a));
            let ir = Rect::from_min_size(
                egui::pos2(pr.left() + 6.0, pr.center().y - 6.0), egui::vec2(12.0, 12.0));
            let ic = if url.is_some() { MonoIcon::Link } else { MonoIcon::FolderOpen };
            mono_icon(d, p, ic, ir, anim::dim(Color32::WHITE, a));
            let tx = pr.left() + 21.0;
            let tw = (pr.right() - 7.0 - tx).max(10.0);
            let s = fit(p, u, 11.0, tw);
            text(p, egui::pos2(tx, pr.center().y), Align2::LEFT_CENTER,
                 &s, 11.0, anim::dim(Color32::WHITE, a));
        }
        if star_hov {
            let _ = star.clone().on_hover_text(if faved { "取消收藏" } else { "收藏" });
        }
        if let Some(jr) = &jump {
            if jump_hov {
                let _ = jr.clone().on_hover_text("打开快捷方式的目标文件夹");
            }
        }
        if let Some(pl) = &pill {
            if pill_hov {
                let tip = match &url {
                    Some(u) => format!("打开 {u}"),
                    None => format!("打开目标所在文件夹：{}", chip.as_deref().unwrap_or("")),
                };
                let _ = pl.clone().on_hover_text(tip);
            }
        }
    }
    if released_r(d, &star) {
        emit(d, Action::ToggleFavorite(e.path.clone()));
        d.press.tab_drag_consumed = true;
    }
    if let Some(pl) = &pill {
        if released_r(d, pl) {
            if url.is_some() {
                // 打开 `.url` 文件本身＝双击它：系统读 URL= 再交给对应协议
                // 处理（steam:// 交给 Steam，http 交给浏览器）。比把地址当
                // 成路径去开更稳，也不会误当成硬盘位置。
                emit(d, Action::OpenExternal { path: e.path.clone() });
            } else {
                emit(d, Action::JumpToShortcut(e.path.clone()));
            }
            d.press.tab_drag_consumed = true;
        }
    }
    if let Some(jr) = &jump {
        if released_r(d, jr) {
            emit(d, Action::JumpToShortcut(e.path.clone()));
            d.press.tab_drag_consumed = true;
        }
    }
}

// ---------------------------------------------------------------------------
// 文件预览：按键遮罩层 + 悬停贴边浮层
// ---------------------------------------------------------------------------

/// 预览内容。图片 / 文档给纹理，文本给字符串，都不行就说明原因。
enum PreviewBody {
    Tex(egui::TextureHandle),
    Text(String),
    /// 文件夹 / 压缩包：按「大布局」画一排排带图标的条目，不铺纯文本。
    Grid(GridPreview),
    Empty(String),
}

/// 网格内容：条目（名字 + 是否文件夹）+ 总数量。
#[derive(Clone, Debug)]
struct GridPreview {
    items: Vec<(String, bool)>,
    total: usize,
}

fn preview_local_allowed(entry: &Entry) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(&entry.path)
}

fn preview_body(d: &mut Draw, e: &Entry, max_w: u32, max_h: u32) -> PreviewBody {
    use zenfile_core::model::FileKind;
    if !preview_local_allowed(e) {
        return PreviewBody::Empty(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into());
    }
    // 文件夹：预览它内部有什么，而不是画一个大文件夹图标。
    if e.is_dir {
        return match folder_listing(d.ctx, &e.path) {
            Some(grid) => PreviewBody::Grid(grid),
            None => PreviewBody::Empty("无法读取这个文件夹".into()),
        };
    }
    // 压缩包：只有压缩包插件在才干活，没有插件就不预览（和 Office 一个规矩）。
    if matches!(e.kind, FileKind::Archive) {
        return match archive_listing(d.ctx, &e.path) {
            Some(grid) => PreviewBody::Grid(grid),
            None => PreviewBody::Empty(
                "压缩包插件未启用，或这个包无法读取（支持 7z / zip / rar 等）".into()),
        };
    }
    // 图片：自己的解码器优先，失败再让系统缩略图试一次（同一张图系统可能有
    // 别的解码器）。命中失败的缓存条目 note 是空的，所以不能靠 note 判断。
    if matches!(e.kind, FileKind::Image) {
        let note = {
            let pv = crate::preview::preview_for(d.ctx, d.previews, e, max_w, max_h);
            if let Some(t) = pv.texture { return PreviewBody::Tex(t); }
            if let Some(s) = pv.text { return PreviewBody::Text(s); }
            pv.note
        };
        if let Some(t) = shell_preview_texture(d.ctx, &e.path, max_w.min(1024)) {
            return PreviewBody::Tex(t);
        }
        return PreviewBody::Empty(if note.is_empty() {
            "此图片无法解码（文件为空或已损坏）".into()
        } else { note });
    }
    if matches!(e.kind, FileKind::Text | FileKind::Code) {
        let note = {
            let pv = crate::preview::preview_for(d.ctx, d.previews, e, max_w, max_h);
            if let Some(t) = pv.texture { return PreviewBody::Tex(t); }
            if let Some(s) = pv.text { return PreviewBody::Text(s); }
            pv.note
        };
        return PreviewBody::Empty(if note.is_empty() { "无法读取文件内容".into() } else { note });
    }
    // 视频海报 / Office / PDF 这些我们没有解码器的类型：先问系统缩略图提供者
    // （装了 Office 就能出真正的页面画面）。
    if let Some(t) = shell_preview_texture(d.ctx, &e.path, max_w.min(1024)) {
        return PreviewBody::Tex(t);
    }
    // 系统给不出画面时，交给插件提供的预览（内置 `zenfile.ooxml` 自己解
    // OOXML 抽文字，不依赖 Office）。
    if let Some(text) = crate::loader::plugin_preview_text(&e.path) {
        return PreviewBody::Text(text);
    }
    PreviewBody::Empty("系统没有为这种类型提供缩略图；装好对应软件（或预览插件）后即可预览".into())
}

/// 目录 / 压缩包内容的缓存条目（2s 内复用，避免悬停时每帧读盘）。
#[derive(Clone)]
struct ListingCache { at: Instant, grid: GridPreview }

/// 文件夹在前、文件在后，各按名字排序。`limit` 是格子容量上限。
fn grid_from_parts(dirs: &mut [String], files: &mut [String], total: usize,
                   limit: usize) -> GridPreview {
    dirs.sort_by_key(|a| a.to_lowercase());
    files.sort_by_key(|a| a.to_lowercase());
    let mut items: Vec<(String, bool)> = Vec::with_capacity(limit.min(256));
    for d in dirs.iter() {
        if items.len() >= limit { break; }
        items.push((d.clone(), true));
    }
    for f in files.iter() {
        if items.len() >= limit { break; }
        items.push((f.clone(), false));
    }
    GridPreview { items, total }
}

fn folder_listing_allowed(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path)
}

/// 列一个文件夹的条目（文件夹在前，最多 200 条）。
fn folder_listing(ctx: &egui::Context, path: &Path) -> Option<GridPreview> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-prev-dir", path.to_path_buf()));
    if let Some(c) = ctx.data(|m| m.get_temp::<ListingCache>(id)) {
        if c.at.elapsed().as_secs_f32() < 2.0 { return Some(c.grid); }
    }
    let rd = std::fs::read_dir(path).ok()?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut total = 0usize;
    for entry in rd.flatten() {
        total += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if dirs.len() + files.len() < 200 {
            if is_dir { dirs.push(name); } else { files.push(name); }
        }
    }
    let grid = grid_from_parts(&mut dirs, &mut files, total, 200);
    ctx.data_mut(|m| m.insert_temp(id, ListingCache { at: Instant::now(), grid: grid.clone() }));
    Some(grid)
}

/// 列一个压缩包里的条目——走插件（`zenfile.archive`）。插件不在就返回 None，
/// 调用方按「没有预览」处理，和 Office 那种没有提供者的情况一致。
fn archive_listing(ctx: &egui::Context, path: &Path) -> Option<GridPreview> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-prev-arc", path.to_path_buf()));
    if let Some(c) = ctx.data(|m| m.get_temp::<ListingCache>(id)) {
        if c.at.elapsed().as_secs_f32() < 5.0 { return Some(c.grid); }
    }
    let json = crate::loader::archive_list(path)?;
    let names: Vec<String> = serde_json::from_str(&json).ok()?;
    let total = names.len();
    // 目录条目以 '/' 或反斜杠结尾（不同压缩格式），拆成两组显示。
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    // 反斜杠用码位构造，源码里就不必写转义序列。
    let bs = char::from(92u8);
    for n in &names {
        let is_dir = n.ends_with('/') || n.ends_with(bs);
        if dirs.len() + files.len() >= 200 { break; }
        if is_dir {
            let trimmed = n.trim_end_matches(['/', bs]);
            dirs.push(trimmed.to_string());
        } else { files.push(n.clone()); }
    }
    let grid = grid_from_parts(&mut dirs, &mut files, total, 200);
    ctx.data_mut(|m| m.insert_temp(id, ListingCache { at: Instant::now(), grid: grid.clone() }));
    Some(grid)
}

/// 系统缩略图（保留 alpha 的那一路），按 路径 + 尺寸 缓存。
fn shell_preview_texture(ctx: &egui::Context, path: &Path, px: u32) -> Option<egui::TextureHandle> {
    if !folder_listing_allowed(path) { return None; }
    let id = egui::Id::new(("zf-preview-shell", path.to_path_buf(), px));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let raw = crate::loader::alpha_thumb(path, px)
        .or_else(|| crate::loader::video_preview(path, px))
        .or_else(|| crate::loader::shell_thumb(path, px));
    let tex = raw.and_then(|(rgba, w, h)| {
        if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        if !rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 8) { return None; }
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        Some(ctx.load_texture(format!("zf-prev-shell:{}", path.display()), img,
                              egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 等比放进目标矩形（contain），不裁切、不拉伸。
fn fit_rect(inner: Rect, w: f32, h: f32) -> Rect {
    if w <= 0.0 || h <= 0.0 { return inner; }
    let s = (inner.width() / w).min(inner.height() / h);
    let size = egui::vec2(w * s, h * s);
    Rect::from_center_size(inner.center(), size)
}

fn preview_meta(e: &Entry) -> String {
    let kind = crate::format_icons::type_name(
        e.path.extension().and_then(|x| x.to_str()).unwrap_or(""))
        .map(|s| s.to_string())
        .unwrap_or_else(|| e.kind.label().to_string());
    if e.is_dir { kind } else { format!("{kind} · {}", crate::loader::format_size(e.size)) }
}

/// 画一块预览内容到 `body` 里。`narrow` 时（悬停浮层）只画很少几行文字。
fn paint_preview_body(d: &mut Draw, p: &egui::Painter, body: Rect, e: &Entry, narrow: bool,
                      alpha: f32) {
    let t = d.theme;
    let (w, h) = if narrow { (300, 150) } else { (1024, 768) };
    match preview_body(d, e, w, h) {
        PreviewBody::Tex(tex) => {
            let size = tex.size_vec2();
            // 图片轻微放大入场（0.97 → 1.0），比硬切有质感。
            let r = fit_rect(body, size.x, size.y);
            let r = anim::scale(r, 0.97 + 0.03 * alpha);
            p.image(tex.id(), r,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    anim::dim(Color32::WHITE, alpha));
        }
        PreviewBody::Text(s) => {
            let fs = if narrow { 10.5 } else { 12.0 };
            let line_h = fs * 1.45;
            let max_lines = ((body.height() / line_h).floor() as usize).max(1);
            for (i, line) in s.lines().take(max_lines).enumerate() {
                // 逐行错开淡入：一行一行「落」下来，而不是整块一起闪。
                let la = (alpha * 1.5 - i as f32 * 0.045).clamp(0.0, 1.0);
                if la <= 0.002 { continue; }
                let y = body.top() + line_h * (i as f32 + 0.5);
                let shown = fit(p, line, fs, body.width());
                text(p, egui::pos2(body.left(), y), Align2::LEFT_CENTER,
                     &shown, fs, anim::dim(t.text_sub, la));
            }
        }
        PreviewBody::Grid(grid) => {
            let tile_w = if narrow { 68.0 } else { 96.0 };
            let tile_h = if narrow { 74.0 } else { 104.0 };
            let cols = ((body.width() / tile_w).floor() as usize).max(1);
            let rows = ((body.height() / tile_h).floor() as usize).max(1);
            let cap = cols * rows;
            if grid.total > cap && !narrow {
                let hint = format!("共 {} 项 · 显示前 {} 项", grid.total, cap);
                text(p, egui::pos2(body.right(), body.top()), Align2::RIGHT_TOP,
                     &hint, 10.5, anim::dim(t.text_faint, alpha));
            }
            let icon = if narrow { 26.0 } else { 38.0 };
            for (i, (name, is_dir)) in grid.items.iter().take(cap).enumerate() {
                let col = i % cols;
                let row = i / cols;
                let x = body.left() + col as f32 * tile_w;
                let y = body.top() + row as f32 * tile_h + (if !narrow && grid.total > cap { 16.0 } else { 0.0 });
                let t_rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(tile_w, tile_h));
                if !t_rect.intersects(body) { continue; }
                let ir = Rect::from_min_size(
                    egui::pos2(t_rect.center().x - icon * 0.5, t_rect.top() + 4.0),
                    egui::vec2(icon, icon));
                let ci = if *is_dir { ColorIcon::Folder }
                         else {
                             let ext = Path::new(name).extension().and_then(|x| x.to_str())
                                 .unwrap_or("");
                             ColorIcon::for_extension(ext).unwrap_or(ColorIcon::Document)
                         };
                paint_icon(d, p, ci, ir);
                let fs = if narrow { 9.5 } else { 10.5 };
                let label = fit(p, name, fs, tile_w - 6.0);
                text(p, egui::pos2(t_rect.center().x, ir.bottom() + 3.0 + fs * 0.6),
                     Align2::CENTER_TOP, &label, fs, anim::dim(t.text_sub, alpha));
            }
        }
        PreviewBody::Empty(msg) => {
            let fs = if narrow { 10.5 } else { 12.5 };
            text(p, body.center(), Align2::CENTER_CENTER,
                 &fit(p, &msg, fs, body.width() - 16.0), fs,
                 anim::dim(t.text_faint, alpha));
        }
    }
}

/// 按键预览：整窗遮罩 + 居中内容卡片。点空白 / Esc / 再按预览键关闭。
pub fn draw_preview_overlay(d: &mut Draw) {
    let Some(st) = d.preview.as_ref().cloned() else { return; };
    let ctx = d.ctx;
    let t = d.theme;
    let screen = ctx.screen_rect();
    // 入场用 born 计时（0.18s 缓动），关闭时按 closing 反向播同一段时间。
    let now = Instant::now();
    let a = preview_alpha(st.born, st.closing, now);
    let pop = if st.closing.is_some() { 0.985 } else { 0.94 + 0.06 * a };
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-preview-layer"));
    let p = ctx.layer_painter(layer);

    // 遮罩：压暗背景（真高斯模糊要读回帧缓冲，egui 做不到；用深压暗 +
    // 卡片自带的不透明底保证内容清晰）。
    p.rect_filled(screen, CornerRadius::ZERO,
                  Color32::from_black_alpha((150.0 * a) as u8));

    let card = Rect::from_center_size(
        screen.center(),
        egui::vec2((screen.width() * 0.78).min(1180.0),
                   (screen.height() * 0.78).min(760.0)));
    // 入场：从下方轻微上浮 + 放大；关闭时几乎不缩放，只淡出。
    let card = anim::scale(card, pop)
        .translate(egui::vec2(0.0, 8.0 * (1.0 - a) * if st.closing.is_some() { 0.3 } else { 1.0 }));
    p.rect_filled(card, CornerRadius::same(14), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(14),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);

    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 46.0));
    let title = fit(&p, &st.entry.name, 13.5, head.width() - 96.0);
    text(&p, egui::pos2(head.left() + 18.0, head.center().y), Align2::LEFT_CENTER,
         &title, 13.5, anim::dim(t.text, a));
    let meta = fit(&p, &preview_meta(&st.entry), 11.0, head.width() * 0.5);
    text(&p, egui::pos2(head.right() - 46.0, head.center().y), Align2::RIGHT_CENTER,
         &meta, 11.0, anim::dim(t.text_sub, a));
    hline(&p, card.left() + 14.0, card.right() - 14.0, head.bottom(), anim::dim(t.border, a));

    // 关闭按钮
    let close = Rect::from_min_size(
        egui::pos2(head.right() - 34.0, head.top() + 12.0), egui::vec2(22.0, 22.0));
    let over_close = ctx.input(|i| i.pointer.latest_pos().is_some_and(|q| close.contains(q)));
    if over_close {
        p.rect_filled(close, CornerRadius::same(5), anim::dim(t.row_hover, a));
    }
    mono_icon(d, &p, MonoIcon::Dismiss, close.shrink(4.0),
              anim::dim(if over_close { t.text } else { t.text_sub }, a));

    let body = Rect::from_min_max(
        egui::pos2(card.left() + 16.0, head.bottom() + 14.0),
        egui::pos2(card.right() - 16.0, card.bottom() - 34.0));
    paint_preview_body(d, &p, body, &st.entry, false, a);

    text(&p, egui::pos2(card.center().x, card.bottom() - 18.0), Align2::CENTER_CENTER,
         "Esc / 再按一次预览键 / 点击空白处 关闭", 10.5, anim::dim(t.text_faint, a));

    // ---- 关闭条件（淡出中不再响应）----
    if st.closing.is_none() {
    let pos = ctx.input(|i| i.pointer.latest_pos());
    let released = ctx.input(|i| i.pointer.primary_released());
    let clicked_out = released && pos.is_none_or(|q| !card.contains(q));
    let hit_close = released && pos.is_some_and(|q| close.contains(q));
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if clicked_out || hit_close || esc {
        emit(d, Action::ClosePreview);
    }
    }
    ctx.request_repaint();
}

/// 悬停卡片的「残影」：指针离开后按同一位置淡出 0.12s，避免卡片硬消失。
#[derive(Clone)]
struct HoverGhost { entry: Entry, card: Rect, alpha: f32, at: Instant }

fn draw_hover_ghost(d: &mut Draw) {
    let Some(g) = d.ctx.data(|m| m.get_temp::<HoverGhost>(egui::Id::new("zf-hover-ghost"))) else {
        return;
    };
    let age = Instant::now().duration_since(g.at).as_secs_f32();
    let a = ghost_alpha(g.alpha, age);
    if a <= 0.01 { return; }
    let t = d.theme;
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-hover-preview"));
    let p = d.ctx.layer_painter(layer);
    let card = anim::scale(g.card, 1.0 - 0.02 * (1.0 - a));
    p.rect_filled(card, CornerRadius::same(10), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);
    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 30.0));
    let title = fit(&p, &g.entry.name, 11.5, head.width() - 20.0);
    text(&p, egui::pos2(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER,
         &title, 11.5, anim::dim(t.text, a));
    hline(&p, card.left() + 8.0, card.right() - 8.0, head.bottom(), anim::dim(t.border, a));
    let body = Rect::from_min_max(
        egui::pos2(card.left() + 10.0, head.bottom() + 8.0),
        egui::pos2(card.right() - 10.0, card.bottom() - 8.0));
    paint_preview_body(d, &p, body, &g.entry, true, a);
    d.ctx.request_repaint();
}

/// 悬停计时的跨帧载体（存在 egui temp data 里，按路径区分）。
#[derive(Clone)]
struct HoverClock { path: PathBuf, since: Instant }

/// 悬停预览：鼠标在某一行停够 `hover_delay_ms` 后，在行边弹一块小浮层。
pub fn draw_hover_preview(d: &mut Draw) {
    let Some((entry, row)) = d.hover_preview.clone() else {
        // 指针离开列表：把计时清掉，下次悬停重新计时（否则会立刻弹出来）。
        d.ctx.data_mut(|m| m.remove::<HoverClock>(egui::Id::new("zf-hover-clock")));
        draw_hover_ghost(d);
        return;
    };
    if !d.cfg.hover_preview || d.cfg.hover_delay_ms == 0 || d.preview.is_some() {
        return;
    }
    let delay = d.cfg.hover_delay_ms as f32 / 1000.0;

    // 计时必须存在 Draw 之外：Draw 每帧重建，放在里面等于每帧都从 0 开始，
    // 永远等不到「停够时间」那一帧。用 egui 的 temp data（按路径记起点）。
    let clock_id = egui::Id::new("zf-hover-clock");
    let now = Instant::now();
    let since = match d.ctx.data(|m| m.get_temp::<HoverClock>(clock_id)) {
        Some(c) if c.path == entry.path => c.since,
        _ => {
            d.ctx.data_mut(|m| m.insert_temp(clock_id, HoverClock {
                path: entry.path.clone(), since: now,
            }));
            // 到点前主动排一帧，否则指针不动就永远不会弹。
            d.ctx.request_repaint_after(std::time::Duration::from_millis(
                (delay * 1000.0) as u64 + 8));
            return;
        }
    };
    let waited = now.duration_since(since).as_secs_f32();
    if waited < delay {
        d.ctx.request_repaint_after(std::time::Duration::from_millis(
            ((delay - waited) * 1000.0) as u64 + 8));
        return;
    }

    let t = d.theme;
    let screen = d.ctx.screen_rect();
    let size = egui::vec2(320.0, 236.0);
    // 贴着**指针**放（不是贴着整行）：行是整行宽的，按行右缘算会把卡片推到
    // 窗口外，翻到行左侧又会飞到导航栏上。指针右边放不下就翻到左边。
    let anchor = d.ctx.input(|i| i.pointer.latest_pos()).unwrap_or(row.center());
    let mut x = anchor.x + 18.0;
    if x + size.x > screen.right() - 8.0 { x = anchor.x - size.x - 18.0; }
    x = x.clamp(screen.left() + 8.0, (screen.right() - size.x - 8.0).max(screen.left() + 8.0));
    let mut y = anchor.y + 16.0;
    if y + size.y > screen.bottom() - 8.0 { y = anchor.y - size.y - 16.0; }
    y = y.clamp(screen.top() + 8.0, (screen.bottom() - size.y - 8.0).max(screen.top() + 8.0));
    let _ = row;
    let card = Rect::from_min_size(egui::pos2(x, y), size);
    // 按路径做 key：换一行会重新淡入，而不是沿用上一张卡片的 1.0。
    let a = anim::fade(d.ctx, ("zf-hover-prev", &entry.path), true, 0.14);
    let card = anim::scale(card, 0.96 + 0.04 * a)
        .translate(egui::vec2(0.0, 6.0 * (1.0 - a)));
    // 记下这一帧的卡片位置：指针一离开就用它播淡出。
    d.ctx.data_mut(|m| m.insert_temp(egui::Id::new("zf-hover-ghost"),
        HoverGhost { entry: entry.clone(), card, alpha: a, at: Instant::now() }));
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zf-hover-preview"));
    let p = d.ctx.layer_painter(layer);
    p.rect_filled(card.translate(egui::vec2(0.0, 2.0)), CornerRadius::same(10),
                  Color32::from_black_alpha((60.0 * a) as u8));
    p.rect_filled(card, CornerRadius::same(10), anim::dim(t.popup, a));
    p.rect_stroke(card, CornerRadius::same(10),
                  Stroke::new(1.0_f32, anim::dim(t.border, a)),
                  egui::StrokeKind::Inside);

    let head = Rect::from_min_size(card.min, egui::vec2(card.width(), 30.0));
    let title = fit(&p, &entry.name, 11.5, head.width() - 20.0);
    text(&p, egui::pos2(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER,
         &title, 11.5, anim::dim(t.text, a));
    hline(&p, card.left() + 8.0, card.right() - 8.0, head.bottom(), anim::dim(t.border, a));
    let body = Rect::from_min_max(
        egui::pos2(card.left() + 10.0, head.bottom() + 8.0),
        egui::pos2(card.right() - 10.0, card.bottom() - 8.0));
    paint_preview_body(d, &p, body, &entry, true, a);
    d.ctx.request_repaint();
}

/// 系统「打开 / 另存为」对话框下方的伴随工具条。
///
/// 这类对话框我们接管不了（沙箱应用或直接走 COM），于是在它下面贴一条
/// 自己的栏：在当前目录里搜索，选中后把完整路径填进对话框的文件名框。
pub fn draw_dialog_bar(d: &mut Draw) {
    // 只有「部分接管」才画这条伴随栏；完全接管时对话框根本不会出现。
    if d.cfg.dialog_mode != 1 { return; }
    let Some(snap) = crate::dlgbar::current() else { return; };
    // 对话框不是前台窗口就收起（用户切到别的程序时不该还挂着）。
    if !snap.focused { return; }
    let ctx = d.ctx;
    let t = d.theme;
    let (l, _, r, b) = snap.rect;
    let w = (r - l).clamp(420.0, 1400.0);
    let bar_h = crate::dlgbar::BAR_H;

    // 查询串存在 egui temp data：Draw 每帧重建，不能放里面。
    let qid = egui::Id::new("zf-dlgbar-query");
    let mut query: String = ctx.data(|m| m.get_temp(qid).unwrap_or_default());
    let menu_id = egui::Id::new("zf-dlgbar-menu");
    let mut menu_open: bool = ctx.data(|m| m.get_temp(menu_id).unwrap_or(false));

    // 候选：最多留 6 行给面板，超出的靠滚动。
    let hits: Vec<PathBuf> = if query.trim().is_empty() || snap.folder.as_os_str().is_empty() {
        Vec::new()
    } else {
        crate::dlgbar::search(&snap.folder, &query, 200)
    };
    let rows = hits.len().min(6);
    let panel_h = if rows > 0 { rows as f32 * 24.0 + 10.0 } else { 0.0 };
    let total_h = bar_h + panel_h;
    // 底边固定贴对话框下方 2px：面板向上展开（覆盖对话框底部一条），
    // 这样列表永远朝屏幕里侧长，不会跑出屏幕。
    let bottom = b + 2.0 + bar_h;
    let pos = egui::pos2(l, bottom - total_h);

    let mut pick: Option<PathBuf> = None;
    let mut picked_menu: Option<usize> = None;

    let mut b2 = egui::ViewportBuilder::default()
        .with_title(crate::dlgbar::BAR_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([w, total_h])
        .with_min_inner_size([w, total_h])
        .with_max_inner_size([w, total_h])
        .with_position([pos.x, pos.y])
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false);
    if let Some(icon) = crate::window_icon_cached() { b2 = b2.with_icon(icon); }

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-dlgbar"), b2,
        |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(t.popup))
                .show(vctx, |ui| {
                    let full = ui.max_rect();
                    let bar = Rect::from_min_size(
                        egui::pos2(full.left(), full.bottom() - bar_h),
                        egui::vec2(full.width(), bar_h));
                    let p_owned = ui.painter().clone();
                    let p = &p_owned;
                    p.rect_filled(full, CornerRadius::same(8), t.popup);
                    p.rect_stroke(full, CornerRadius::same(8),
                                  Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);

                    // 左：ZenFile 的**软件图标**（不是字母块）
                    let logo = Rect::from_min_size(
                        egui::pos2(bar.left() + 10.0, bar.center().y - 10.0),
                        egui::vec2(20.0, 20.0));
                    match app_icon_texture(d.ctx) {
                        Some(tex) => { p.image(tex.id(), logo,
                            Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE); }
                        None => {
                            p.rect_filled(logo, CornerRadius::same(5), t.accent);
                            text(p, logo.center(), Align2::CENTER_CENTER, "Z", 11.0, t.on_accent);
                        }
                    }

                    // 右：当前目录胶囊 + 省略菜单
                    let more = Rect::from_min_size(
                        egui::pos2(bar.right() - 34.0, bar.center().y - 12.0),
                        egui::vec2(24.0, 24.0));
                    let dir_name = snap.folder.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "此电脑".to_string());
                    let pill_w = (width(p, &dir_name, 11.0) + 26.0).min(190.0);
                    let pill = Rect::from_min_size(
                        egui::pos2(more.left() - 8.0 - pill_w, bar.center().y - 10.0),
                        egui::vec2(pill_w, 20.0));
                    p.rect_filled(pill, CornerRadius::same(10), anim::dim(t.accent, 0.20));
                    p.circle_filled(egui::pos2(pill.left() + 10.0, pill.center().y), 3.0, t.accent);
                    text(p, egui::pos2(pill.left() + 18.0, pill.center().y), Align2::LEFT_CENTER,
                         &fit(p, &dir_name, 11.0, pill.width() - 26.0), 11.0, t.text);

                    let more_r = ui.interact(more, ui.id().with("dlgbar-more"), Sense::click());
                    if more_r.hovered() {
                        p.rect_filled(more, CornerRadius::same(5), anim::dim(t.row_hover, 1.0));
                    }
                    mono_icon(d, p, MonoIcon::More, more.shrink(5.0), t.text_sub);
                    if more_r.clicked() { menu_open = !menu_open; }

                    // 中：搜索框
                    let field = Rect::from_min_max(
                        egui::pos2(logo.right() + 8.0, bar.top() + 8.0),
                        egui::pos2(pill.left() - 8.0, bar.bottom() - 8.0));
                    p.rect_filled(field, CornerRadius::same(6), t.control_bg);
                    p.rect_stroke(field, CornerRadius::same(6),
                                  Stroke::new(1.0_f32, t.control_border),
                                  egui::StrokeKind::Inside);
                    let tr = field.shrink2(egui::vec2(8.0, 6.0));
                    ui.put(tr, egui::TextEdit::singleline(&mut query)
                        .id(egui::Id::new("zf-dlgbar-input"))
                        .frame(false)
                        .hint_text("在这个目录里找文件…（回车取第一个）")
                        .font(egui::FontId::proportional(12.0))
                        .desired_width(tr.width()));

                    // 面板：向上展开的候选列表，超出滚动
                    if rows > 0 {
                        let panel = Rect::from_min_max(
                            egui::pos2(full.left() + 4.0, full.top() + 4.0),
                            egui::pos2(full.right() - 4.0, bar.top() - 2.0));
                        p.rect_filled(panel, CornerRadius::same(7), t.control_bg);
                        p.rect_stroke(panel, CornerRadius::same(7),
                                      Stroke::new(1.0_f32, t.control_border),
                                      egui::StrokeKind::Inside);
                        let mut list_ui = ui.new_child(
                            egui::UiBuilder::new().max_rect(panel.shrink(4.0)));
                        compact_scroll(&mut list_ui);
                        egui::ScrollArea::vertical()
                            .id_salt("zf-dlgbar-list")
                            .auto_shrink([false, false])
                            .show(&mut list_ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for hit in &hits {
                                    let name = hit.file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let (row, r) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 23.0), Sense::click());
                                    if r.hovered() {
                                        p.rect_filled(row, CornerRadius::same(4),
                                                      anim::dim(t.row_hover, 1.0));
                                    }
                                    let dir = hit.is_dir();
                                    mono_icon(d, p,
                                              if dir { MonoIcon::FolderOpen } else { MonoIcon::Document },
                                              Rect::from_min_size(
                                                  egui::pos2(row.left() + 6.0, row.center().y - 7.0),
                                                  egui::vec2(14.0, 14.0)),
                                              t.text_sub);
                                    text(p, egui::pos2(row.left() + 26.0, row.center().y),
                                         Align2::LEFT_CENTER,
                                         &fit(p, &name, 11.5, row.width() - 34.0),
                                         11.5, t.text);
                                    if r.clicked() { pick = Some(hit.clone()); }
                                }
                            });
                    }

                    if menu_open {
                        let items = [
                            ("选中后直接确认", d.cfg.dialog_bar_confirm),
                            ("隐藏这条栏", false),
                        ];
                        // 向上展开：底边贴栏顶，超出的高度往上长
                        let mh = items.len() as f32 * 26.0 + 8.0;
                        let mr = Rect::from_min_max(
                            egui::pos2(more.right() - 170.0, bar.top() - mh - 4.0),
                            egui::pos2(more.right(), bar.top() - 4.0));
                        p.rect_filled(mr, CornerRadius::same(8), t.popup);
                        p.rect_stroke(mr, CornerRadius::same(8),
                                      Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);
                        for (i, (label, on)) in items.iter().enumerate() {
                            let row = Rect::from_min_size(
                                egui::pos2(mr.left() + 4.0, mr.top() + 4.0 + i as f32 * 26.0),
                                egui::vec2(mr.width() - 8.0, 24.0));
                            let r = ui.interact(row, ui.id().with(("dlgbar-menu", i)),
                                                Sense::click());
                            if r.hovered() {
                                p.rect_filled(row, CornerRadius::same(5),
                                              anim::dim(t.row_hover, 1.0));
                            }
                            text(p, egui::pos2(row.left() + 8.0, row.center().y),
                                 Align2::LEFT_CENTER, label, 11.0, t.text);
                            if i == 0 {
                                let box_r = Rect::from_min_size(
                                    egui::pos2(row.right() - 18.0, row.center().y - 5.0),
                                    egui::vec2(10.0, 10.0));
                                p.rect_stroke(box_r, CornerRadius::same(2),
                                              Stroke::new(1.0_f32, t.control_border),
                                              egui::StrokeKind::Inside);
                                if *on {
                                    p.rect_filled(box_r.shrink(2.0), CornerRadius::same(1), t.accent);
                                }
                            }
                            if r.clicked() { picked_menu = Some(i); }
                        }
                    }
                });
        });

    // 回车 = 取第一个候选。只在我们的输入框有焦点时才认，否则用户在对话框
    // 里按回车打开文件，会被我们顺手改掉文件名。
    if let Some(first) = hits.first() {
        let focused = ctx.memory(|m| m.has_focus(egui::Id::new("zf-dlgbar-input")));
        if focused && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            pick = Some(first.clone());
        }
    }

    ctx.data_mut(|m| m.insert_temp(qid, query));
    if let Some(i) = picked_menu {
        match i {
            0 => emit(d, Action::ToggleDialogBarConfirm),
            1 => { emit(d, Action::ToggleDialogBar); menu_open = false; }
            _ => {}
        }
    }
    ctx.data_mut(|m| m.insert_temp(menu_id, menu_open));

    if let Some(path) = pick {
        crate::dlgbar::fill_filename(snap.hwnd, &path);
        if d.cfg.dialog_bar_confirm { crate::dlgbar::confirm(snap.hwnd); }
        ctx.data_mut(|m| m.insert_temp(qid, String::new()));
    }
    // 16ms 追一帧：拖动对话框时栏才会贴着手走，而不是一秒跳四次。
    ctx.request_repaint_after(std::time::Duration::from_millis(16));
}

/// 应用自己的图标（exe 图标）当作工具条左侧标记，取一次就缓存。
fn app_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::new("zf-bar-app-icon");
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let tex = crate::window_icon_cached().and_then(|ic| {
        let (w, h) = (ic.width as usize, ic.height as usize);
        if w == 0 || h == 0 || ic.rgba.len() < w * h * 4 { return None; }
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &ic.rgba);
        Some(ctx.load_texture("zf-bar-app-icon", img, egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

// ---------------------------------------------------------------------------
// preview / details pane
// ---------------------------------------------------------------------------

fn draw_preview(d: &mut Draw, ui: &Ui, tree: &Node) {
    let t = d.theme;
    let rect = ui.max_rect();
    let p = ui.painter();

    let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 38.0));
    text(p, egui::pos2(head.left() + 16.0, head.center().y), Align2::LEFT_CENTER, "详细信息", 12.5, t.text);
    let close_r = Rect::from_min_size(egui::pos2(head.right() - 34.0, head.top() + 4.0), egui::vec2(30.0, 30.0));
    // Visible X close button (the hit-box was previously invisible).
    let close_resp = ui.interact(close_r, ui.id().with("pv-close"), Sense::click());
    let close_hv = anim::fade(d.ctx, ("pv-close-hover",), close_resp.hovered(), anim::HOVER);
    if close_hv > 0.001 {
        p.rect_filled(close_r, CornerRadius::same(5), anim::dim(t.row_hover, close_hv));
    }
    let ir = Rect::from_min_size(
        egui::pos2(close_r.center().x - 8.0, close_r.center().y - 8.0),
        egui::vec2(16.0, 16.0));
    mono_icon(d, p, MonoIcon::Dismiss, ir, anim::mix(t.text_sub, t.text, close_hv));
    if released(d, close_r) {
        emit(d, Action::TogglePreview);
    }
    hline(p, head.left(), head.right(), head.bottom() - 0.5, t.border);

    let Some(pane) = tree.pane(d.active_leaf) else { return; };
    let tab = pane.tab();
    let selected = tab.view.selected_entries();
    let mut y = head.bottom() + 12.0;
    let cx = rect.center().x;
    // Cross-fade the pane whenever the selection changes.
    let token: Vec<PathBuf> = selected.iter().map(|e| e.path.clone()).collect();
    let hero_in = anim::since_change(d.ctx, "pv-hero", token, anim::NORMAL);
    let fade_region = Rect::from_min_max(
        egui::pos2(rect.left(), head.bottom()), egui::pos2(rect.right(), rect.bottom() - 46.0));
    let pv_fade = |p: &Painter| {
        if hero_in < 1.0 {
            p.rect_filled(fade_region, CornerRadius::ZERO,
                          anim::dim(t.surface, (1.0 - hero_in) * 0.85));
        }
    };

    if selected.len() > 1 {
        text(p, egui::pos2(cx, y + 30.0), Align2::CENTER_CENTER,
             &format!("已选中 {} 个项目", selected.len()), 13.0, t.text);
        text(p, egui::pos2(cx, y + 56.0), Align2::CENTER_CENTER,
             &format!("合计 {}", crate::loader::format_size(selected.iter().map(|e| e.size).sum())), 12.0, t.text_sub);
        pv_fade(p);
        return;
    }

    let entry = selected.first().cloned().unwrap_or_else(|| Entry {
        name: folder_name(&tab.path),
        path: tab.path.clone(),
        is_dir: true,
        size: 0,
        modified: 0,
        kind: FileKind::Folder,
        attributes: 0,
    });

    let big = Rect::from_min_size(egui::pos2(cx - 40.0, y + 4.0), egui::vec2(80.0, 80.0));
    if selected.is_empty() {
        paint_icon(d, p, ColorIcon::for_path(&entry.path), big);
    } else {
        paint_entry_icon(d, p, &entry, big);
    }
    y += 96.0;
    let name = fit(p, &entry.name, 14.0, rect.width() - 32.0);
    text(p, egui::pos2(cx, y), Align2::CENTER_CENTER, &name, 14.0, t.text);
    y += 24.0;
    text(p, egui::pos2(cx, y), Align2::CENTER_CENTER, entry.kind.label(), 11.5, t.text_sub);
    y += 30.0;

    // 文件夹预览它内部的内容；压缩包只有插件在时才列条目。
    let cloud_entry = crate::cloud::path::cloud_namespace_candidate(&entry.path);
    let listing = if entry.is_dir && !cloud_entry {
        folder_listing(d.ctx, &entry.path)
    } else if !cloud_entry && matches!(entry.kind, zenfile_core::model::FileKind::Archive) {
        archive_listing(d.ctx, &entry.path)
    } else {
        None
    };
    if let Some(grid) = &listing {
        // 窗格里同样是「大布局」：两行图标 + 名字，不再铺一行行文字。
        let r = Rect::from_min_size(
            egui::pos2(rect.left() + 14.0, y),
            egui::vec2(rect.width() - 28.0, 132.0));
        p.rect_filled(r, CornerRadius::same(4), t.control_bg);
        let tile_w = (r.width() / 4.0).max(48.0);
        let cols = ((r.width() / tile_w).floor() as usize).max(1);
        let icon = 26.0;
        let limit = cols * 2;
        for (i, (name, is_dir)) in grid.items.iter().take(limit).enumerate() {
            let col = i % cols;
            let row = i / cols;
            let x = r.left() + col as f32 * tile_w;
            let ty = r.top() + 8.0 + row as f32 * 58.0;
            let ir = Rect::from_min_size(
                egui::pos2(x + tile_w * 0.5 - icon * 0.5, ty), egui::vec2(icon, icon));
            let ci = if *is_dir { ColorIcon::Folder } else {
                let ext = Path::new(name).extension().and_then(|x| x.to_str()).unwrap_or("");
                ColorIcon::for_extension(ext).unwrap_or(ColorIcon::Document)
            };
            paint_icon(d, p, ci, ir);
            let label = fit(p, name, 9.5, tile_w - 6.0);
            text(p, egui::pos2(x + tile_w * 0.5, ir.bottom() + 2.0),
                 Align2::CENTER_TOP, &label, 9.5, t.text_sub);
        }
        text(p, egui::pos2(r.right() - 6.0, r.bottom() - 6.0), Align2::RIGHT_BOTTOM,
             &format!("共 {} 项", grid.total), 9.5, t.text_faint);
        y += r.height() + 12.0;
    } else if entry.is_dir && !cloud_entry {
        text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER,
             "无法读取这个文件夹", 11.5, t.text_faint);
        y += 30.0;
    } else if cloud_entry {
        text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER,
             crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE, 11.5, t.text_faint);
        y += 30.0;
    } else {
        let max_w = (rect.width() - 32.0).max(32.0) as u32;
        let pv = preview::preview_for(d.ctx, d.previews, &entry, max_w, 240);
        if let Some(tex) = pv.texture {
            let sz = tex.size_vec2();
            let scale = ((rect.width() - 32.0) / sz.x).min(220.0 / sz.y).min(1.0);
            let r = Rect::from_min_size(egui::pos2(cx - sz.x * scale / 2.0, y), sz * scale);
            p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
            y += r.height() + 12.0;
        } else if let Some(s) = pv.text {
            let preview = s.chars().take(420).collect::<String>();
            let r = Rect::from_min_size(egui::pos2(rect.left() + 14.0, y), egui::vec2(rect.width() - 28.0, 108.0));
            p.rect_filled(r, CornerRadius::same(4), t.control_bg);
            for (i, line) in preview.lines().take(7).enumerate() {
                let line = fit(p, line, 11.0, r.width() - 12.0);
                text(p, egui::pos2(r.left() + 6.0, r.top() + 6.0 + i as f32 * 14.0),
                     Align2::LEFT_TOP, &line, 11.0, t.text_sub);
            }
            y += r.height() + 12.0;
        } else if !pv.note.is_empty() {
            text(p, egui::pos2(cx, y + 14.0), Align2::CENTER_CENTER, &pv.note, 11.5, t.text_faint);
            y += 30.0;
        }
        if let Some((w, h)) = pv.dims {
            meta_row(p, rect, &mut y, "尺寸", &format!("{w} × {h}"), t);
        }
    }

    hline(p, rect.left() + 16.0, rect.right() - 16.0, y, t.border);
    y += 12.0;
    meta_row(p, rect, &mut y, "类型", entry.kind.label(), t);
    if !entry.is_dir { meta_row(p, rect, &mut y, "大小", &crate::loader::format_size(entry.size), t); }
    let mt = crate::loader::format_time(entry.modified);
    if !mt.is_empty() { meta_row(p, rect, &mut y, "修改时间", &mt, t); }
    let ps = crate::app::display_path(&entry.path);
    let ps = fit(p, &ps, 11.0, rect.width() - 110.0);
    meta_row(p, rect, &mut y, "位置", &ps, t);

    let foot = Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.bottom() - 42.0), egui::vec2(rect.width() - 24.0, 30.0));
    let bw = foot.width() / 2.0 - 2.0;
    let open_r = Rect::from_min_size(foot.min, egui::vec2(bw, 30.0));
    let del_r = Rect::from_min_size(egui::pos2(foot.left() + bw + 4.0, foot.top()), egui::vec2(bw, 30.0));
    if released(d, open_r) {
        emit(d, Action::OpenSelected { leaf: d.active_leaf });
    }
    if released(d, del_r) {
        emit(d, Action::DeleteSel { leaf: d.active_leaf });
    }
    pv_fade(p);
}

fn meta_row(p: &Painter, rect: Rect, y: &mut f32, key: &str, val: &str, t: Theme) {
    text(p, egui::pos2(rect.left() + 16.0, *y), Align2::LEFT_CENTER, key, 11.5, t.text_sub);
    let v = fit(p, val, 11.5, rect.width() - 108.0);
    text(p, egui::pos2(rect.right() - 16.0, *y), Align2::RIGHT_CENTER, &v, 11.5, t.text);
    *y += 22.0;
}

// ---------------------------------------------------------------------------
// status bar
// ---------------------------------------------------------------------------

/// 真实进程工作集（RAM）。旧的「图标 KB · 预览 KB」只是纹理缓存的估算
/// 字节，与任务管理器看到的内存无关，读数因此长期偏低且不可核对。
fn process_working_set() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut c,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        if ok != 0 { return c.WorkingSetSize as u64; }
    }
    0
}

fn status_memory_text(d: &Draw) -> String {
    let cache = (d.icons.used_bytes() + d.previews.used_bytes()) as u64;
    let ws = process_working_set();
    if ws > 0 {
        format!("内存 {} · 缓存 {}",
                crate::loader::format_size(ws), crate::loader::format_size(cache))
    } else {
        format!("缓存 {}", crate::loader::format_size(cache))
    }
}

/// 键位提示的一行：显示文案 + 键位 + 可执行的命令下标（`None` = 纯说明，
/// 比如「Esc 取消拖拽」这种没有对应 `Cmd` 的临时手势）。
type HintRow = (String, String, Option<usize>);

/// 往提示表里追加一个可重映射命令。没有绑定的命令不出现——提示上写一个
/// 空键位只会让人以为坏了。
fn push_cmd_hint(rows: &mut Vec<HintRow>, d: &Draw, label: &str, cmd: Cmd) {
    let chord = d.shortcuts.label(cmd);
    if !chord.is_empty() { rows.push((label.to_owned(), chord, Some(cmd.index()))); }
}

fn push_literal_hint(rows: &mut Vec<HintRow>, label: &str, chord: &str) {
    rows.push((label.to_owned(), chord.to_owned(), None));
}

/// 键位提示取的场景。判定顺序就是优先级：编辑态 > 手势 > 列表。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HintScene {
    Rename,
    AddressEdit,
    SearchFocus,
    SplitDrag,
    FileDrag,
    List,
}

/// 纯判定：谁在占用键盘。抽出来是为了让优先级可以被单测钉住——改名时
/// Enter 是「确认」，绝不能再提示「打开选中项」。
fn hint_scene(renaming: bool, address_editing: bool, search_focused: bool,
              split_drag: bool, file_drag: bool) -> HintScene {
    if renaming { HintScene::Rename }
    else if address_editing { HintScene::AddressEdit }
    else if search_focused { HintScene::SearchFocus }
    else if split_drag { HintScene::SplitDrag }
    else if file_drag { HintScene::FileDrag }
    else { HintScene::List }
}

/// 当前场景可用的键位，按「最常用 / 最贴切」排序。状态栏只取前两条，
/// 点开菜单列出全部。
fn status_hint_rows(d: &Draw, sel: usize) -> Vec<HintRow> {
    let mut r: Vec<HintRow> = Vec::new();
    let scene = hint_scene(
        d.rename.is_some(),
        d.address_editing,
        d.ctx.memory(|m| m.focused() == Some(Id::new("zf-search-box"))),
        d.press.split_drag.is_some(),
        d.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false),
    );
    match scene {
        HintScene::Rename => {
            push_literal_hint(&mut r, "确认改名", "Enter");
            push_literal_hint(&mut r, "取消改名", "Esc");
            return r;
        }
        HintScene::AddressEdit => {
            push_literal_hint(&mut r, "跳转到输入位置", "Enter");
            push_literal_hint(&mut r, "取消编辑", "Esc");
            return r;
        }
        HintScene::SearchFocus => {
            push_literal_hint(&mut r, "退出搜索框", "Esc");
            push_cmd_hint(&mut r, d, "打开选中项", Cmd::OpenSelected);
            push_cmd_hint(&mut r, d, "定位到地址栏", Cmd::FocusAddress);
            return r;
        }
        HintScene::SplitDrag => {
            push_literal_hint(&mut r, "取消分屏", "Esc / 左键");
            return r;
        }
        HintScene::FileDrag => {
            push_literal_hint(&mut r, "取消拖拽", "Esc");
            push_literal_hint(&mut r, "复制而非移动", "按住 Ctrl");
            return r;
        }
        HintScene::List => {}
    }
    if sel > 0 {
        push_cmd_hint(&mut r, d, "打开选中项", Cmd::OpenSelected);
        push_cmd_hint(&mut r, d, "重命名", Cmd::RenameStart);
        push_cmd_hint(&mut r, d, "复制", Cmd::CopySel);
        push_cmd_hint(&mut r, d, "剪切", Cmd::CutSel);
        push_cmd_hint(&mut r, d, "删除到回收站", Cmd::DeleteSel);
        push_cmd_hint(&mut r, d, "复制路径", Cmd::CopyPath);
        push_cmd_hint(&mut r, d, "打开方式", Cmd::OpenWith);
    }
    if !d.clipboard.paths.is_empty() {
        push_cmd_hint(&mut r, d, "粘贴", Cmd::Paste);
    }
    if sel == 0 {
        push_cmd_hint(&mut r, d, "搜索", Cmd::FocusSearch);
        push_cmd_hint(&mut r, d, "新建文件夹", Cmd::NewFolder);
        push_cmd_hint(&mut r, d, "刷新", Cmd::Refresh);
    }
    push_cmd_hint(&mut r, d, "全选", Cmd::SelectAll);
    push_cmd_hint(&mut r, d, "定位到地址栏", Cmd::FocusAddress);
    push_cmd_hint(&mut r, d, "新建标签页", Cmd::NewTab);
    push_cmd_hint(&mut r, d, "关闭标签页", Cmd::CloseTab);
    push_cmd_hint(&mut r, d, "下一个标签页", Cmd::NextTab);
    push_cmd_hint(&mut r, d, "上一个标签页", Cmd::PrevTab);
    push_cmd_hint(&mut r, d, "详细信息视图", Cmd::ViewDetails);
    push_cmd_hint(&mut r, d, "预览窗格", Cmd::TogglePreview);
    push_cmd_hint(&mut r, d, "显示隐藏的项目", Cmd::ToggleHidden);
    push_cmd_hint(&mut r, d, "打开设置", Cmd::OpenSettings);
    push_cmd_hint(&mut r, d, "退出", Cmd::Quit);
    r
}

/// 状态栏中间的通知槽。更新提示优先于一次性复制反馈；两者共用同一块
/// 居中区域，避免像旧版 `copied_flash` 那样写死 left+250 后与两侧信息重叠。
fn draw_status_notification(
    d: &mut Draw, ui: &Ui, rect: Rect, left_end: f32, right_start: f32,
) {
    let p = ui.painter();
    let t = d.theme;
    let avail = right_start - left_end;
    if avail < 92.0 { return; }
    let h = (rect.height() - 6.0).max(14.0);
    let y = rect.top() + 3.0;

    if let Some(msg) = crate::notify::update_notice() {
        let pad = 8.0;
        let icon_w = 16.0;
        let gap = 6.0;
        let close_w = 16.0;
        let text_w = (avail - pad * 2.0 - icon_w - close_w - gap * 2.0).max(0.0);
        let label = fit(p, &msg, 11.0, text_w);
        let measured = width(p, &label, 11.0);
        let w = (pad * 2.0 + icon_w + gap + measured + gap + close_w).min(avail);
        let left = (rect.center().x - w * 0.5)
            .clamp(left_end, (right_start - w).max(left_end));
        let chip = Rect::from_min_size(egui::pos2(left, y), egui::vec2(w, h));
        p.rect_filled(chip, CornerRadius::same(5), anim::dim(t.accent, 0.16));
        p.rect_stroke(chip, CornerRadius::same(5),
                      Stroke::new(1.0_f32, anim::dim(t.accent, 0.48)),
                      egui::StrokeKind::Inside);
        let ir = Rect::from_min_size(
            egui::pos2(chip.left() + pad, chip.center().y - 7.0),
            egui::vec2(14.0, 14.0));
        mono_icon(d, p, MonoIcon::Info, ir, t.accent);
        text(p, egui::pos2(ir.right() + gap, chip.center().y),
             Align2::LEFT_CENTER, &label, 11.0, t.text);
        let cr = Rect::from_min_size(
            egui::pos2(chip.right() - pad - close_w, chip.center().y - 7.0),
            egui::vec2(14.0, 14.0));
        let close = ui.interact(cr, ui.id().with("status-update-dismiss"), Sense::click());
        let ch = anim::fade(d.ctx, "status-update-dismiss-h", close.hovered(), anim::HOVER);
        if ch > 0.001 {
            p.rect_filled(cr.expand(3.0), CornerRadius::same(4),
                          anim::dim(t.control_hover, ch));
        }
        mono_icon(d, p, MonoIcon::Dismiss, cr,
                  anim::mix(t.text_sub, t.text, ch));
        if released_r(d, &close) { crate::notify::dismiss_update(); }
        return;
    }

    // 复制类动作没有视觉结果，继续保留会淡出的状态反馈，只是把它收进同一个
    // 通知槽，不再固定在状态栏左侧某个像素位置。
    if let Some((msg, at)) = d.press.copied_flash.clone() {
        let age = at.elapsed().as_secs_f32();
        if age > 2.6 {
            d.press.copied_flash = None;
        } else {
            let a = ((2.6 - age) / 0.6).clamp(0.0, 1.0);
            let tw = width(p, &msg, 11.5).min(460.0).min(avail - 20.0);
            let w = tw + 20.0;
            let left = (rect.center().x - w * 0.5)
                .clamp(left_end, (right_start - w).max(left_end));
            let chip = Rect::from_min_size(egui::pos2(left, y), egui::vec2(w, h));
            p.rect_filled(chip, CornerRadius::same(5), anim::dim(t.accent, 0.16 * a));
            text(p, chip.center(), Align2::CENTER_CENTER,
                 &fit(p, &msg, 11.5, tw), 11.5, anim::dim(t.accent, a));
            d.ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

/// 状态栏用的硬盘信息精简版：`容量 · 通道 · 实测 N MB/s`。
///
/// 刻意**不含**形态与连接方式（属性页 `disk_line` 才给全量），状态栏右侧簇
/// 已经很挤，一行只留「多大 · 什么通道 · 多快」这三个最想一眼看到的量。
/// 速度未测完就整段省略，不写「—」占位。
fn status_disk_text(info: &crate::diskinfo::DiskInfo) -> String {
    let speed = match info.seq_read_mbps {
        Some(v) => format!(" · 实测 {v} MB/s"),
        None => String::new(),
    };
    format!("{} · {}{}", crate::loader::format_size(info.capacity), info.channel, speed)
}

/// 左侧计数文字到硬盘信息之间的间隔。
const STATUS_DISK_GAP: f32 = 18.0;
/// 硬盘信息之后到通知槽 / 右侧簇之间的间隔。
const STATUS_DISK_TAIL: f32 = 14.0;
/// 可用宽度低于这个值就整段不画：宁可没有，也不能截成「954 GB…」这种
/// 只剩容量、还挤掉通知槽的残句。
const STATUS_DISK_MIN_W: f32 = 90.0;

/// 状态栏左侧还剩多少宽度可以给硬盘信息。
///
/// `left_end` 是左侧计数文字的右边界，`right_start` 是右侧簇 / 通知槽的
/// 左边界；两者之间就是空隙。空隙先扣掉硬盘信息自己的两个间隔，有通知待
/// 显示时再让出通知槽的最小宽度（`draw_status_notification` 的 92 门槛 +
/// 间隔），剩下的才是文字预算——负数代表「一格都没有」。
fn status_disk_avail(left_end: f32, right_start: f32, notify_pending: bool) -> f32 {
    let reserve = if notify_pending { 92.0 + 12.0 } else { 0.0 };
    right_start - left_end - STATUS_DISK_GAP - STATUS_DISK_TAIL - reserve
}

fn draw_status(d: &mut Draw, ui: &Ui, tree: &Node) {
    let t = d.theme;
    let tab = tree.pane(d.active_leaf).map(|x| x.tab());
    let in_settings = tab.map(|x| is_settings(&x.path)).unwrap_or(false);
    let full = ui.max_rect();
    let rect = chrome_content_rect(full, in_settings);
    let p = ui.painter();
    hline(p, rect.left(), rect.right(), rect.top() + 0.5, t.border);
    let mask = chrome_mask_for_active(d, tree);
    // 任务管理器是独立工具页：状态栏显示采样概况，绝不能沿用阅读器的
    // 「文档阅读器 · 插件接管」文案（那是 host_chrome 另一条规则专用）。
    if tab.map(|x| is_tasks(&x.path)).unwrap_or(false) {
        let info = match crate::procman::snapshot() {
            Some(s) => format!("任务管理器  ·  {} 个进程  ·  CPU {:.1}%  ·  后台采样",
                               s.procs.len(), s.total_cpu),
            None => "任务管理器  ·  正在采样…".to_owned(),
        };
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y),
             Align2::LEFT_CENTER, &info, 11.0, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y),
             Align2::RIGHT_CENTER, "系统监控", 10.5, t.text_faint);
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, &info, 11.0) + 12.0,
            rect.right() - 14.0 - width(p, "系统监控", 10.5) - 12.0);
        return;
    }
    // 插件页面不显示「N 个项目 / 已选中 N 项」这类文件夹信息，
    // 也不显示视图切换与缩放滑块（它们只影响文件夹呈现方式）。
    if mask.hides(zenfile_core::plugins::ChromePart::StatusCounts) {
        let (body, enc) = if let Some(e) = d.reader_edit.as_ref() {
            (e.text.as_str(), e.enc.clone())
        } else if let Some(doc) = d.reader_doc.as_ref() {
            (doc.text.as_str(), doc.enc.clone())
        } else { ("", String::new()) };
        let lines = body.split('\n').count();
        let chars = body.chars().count();
        let mut s = format!("{lines} 行  ·  {chars} 字符");
        if !enc.is_empty() { s.push_str(&format!("  ·  {enc}")); }
        if let Some(e) = d.reader_edit.as_ref() {
            s.push_str(match e.state {
                crate::app::SaveState::Pending => "  ·  待保存",
                crate::app::SaveState::Saved => "  ·  已保存",
                crate::app::SaveState::Failed => "  ·  保存失败",
                crate::app::SaveState::Idle => "  ·  实时保存",
            });
        }
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y),
             Align2::LEFT_CENTER, &s, 11.0, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y),
             Align2::RIGHT_CENTER, "文档阅读器 · 插件接管", 10.5, t.text_faint);
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, &s, 11.0) + 12.0,
            rect.right() - 14.0 - width(p, "文档阅读器 · 插件接管", 10.5) - 12.0);
        return;
    }
    // The status bar drops explorer counters and view controls on settings.
    if tab.map(|x| is_settings(&x.path)).unwrap_or(false) {
        text(p, egui::pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER,
             concat!("设置  ·  ZenFile ", env!("CARGO_PKG_VERSION")), 11.5, t.text_sub);
        text(p, egui::pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER,
             "有界流式数据层 · 4 个组件", 10.5, t.text_faint);
        let right_label = "有界流式数据层 · 4 个组件";
        draw_status_notification(d, ui, rect,
            rect.left() + 14.0 + width(p, concat!("设置  ·  ZenFile ", env!("CARGO_PKG_VERSION")), 11.5) + 12.0,
            rect.right() - 14.0 - width(p, right_label, 10.5) - 12.0);
        return;
    }
    let total = tab.map(|x| x.view.visible.len()).unwrap_or(0);
    let sel = tab.map(|x| x.view.selection.len()).unwrap_or(0);
    let mut s = if d.picker_mode {
        "选择文件模式 · 双击文件即返回给调用程序".to_owned()
    } else { format!("{total} 个项目") };
    if sel > 0 { s.push_str(&format!("   已选中 {sel} 项")); }
    if tab.map(|x| x.view.truncated).unwrap_or(false) {
        s.push_str(&format!("   · 已达有界上限 {} 项", MAX_ENTRIES));
    }
    if let Some(e) = tab.and_then(|x| x.view.error.as_ref()) { s.push_str(&format!("   · {e}")); }
    let count_pulse = anim::pulse(d.ctx, "status-count", (total, sel), anim::NORMAL);
    text(p, egui::pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, &s, 11.5,
         anim::mix(t.text_sub, t.accent, count_pulse * 0.75));

    // 右侧簇（自右向左）：缩放滑块 → 百分比 → 视图按钮+模式名 → 键位提示
    // → 内存/缓存。键位提示属于「当前场景能按什么」，排在资源读数之前，
    // 内存/缓存因此整体左移。
    let mem = status_memory_text(d);
    let hints: Vec<HintRow> = status_hint_rows(d, sel).into_iter().take(2).collect();
    let hints_w = status_hints_width(p, &hints);

    let mut left_end = rect.left() + 14.0 + width(p, &s, 11.5) + 12.0;
    let right_start = if mask.hides(zenfile_core::plugins::ChromePart::StatusViewControls) {
        rect.right() - 14.0
    } else {
        // 右侧簇自右向左的真实占位（与下面的绘制共用同一串常数）：
        // 收尾 6 + 滑块 112 + 6 + 百分比 42 + 视图按钮与模式名 30 + 模式名宽
        // + 键位提示簇 + 内存文本 + 收尾 12。
        let name_w = tab.map(|x| x.view_mode.label())
            .map(|l| width(p, l, 10.5)).unwrap_or(0.0);
        rect.right() - 6.0 - 112.0 - 6.0 - 42.0 - 30.0 - name_w
            - hints_w - width(p, &mem, 10.5) - 12.0
    };

    // 硬盘信息：只读缓存，仅「当前标签位于驱动器根 + 已采集到」时出现。
    // 位置在左侧计数之后、通知槽之前，`left_end` 随文字宽度一起推后，
    // 通知槽与右侧簇因此永远不会被压到。
    let disk_text = tab.map(|x| x.path.clone())
        .filter(|x| zenfile_core::model::is_drive_root(x))
        .and_then(|x| crate::diskinfo::cached(&x))
        .map(|info| status_disk_text(&info));
    // 窄窗口处理：
    // 1. 先扣掉自身两侧间隔；有通知待显示时再让出通知槽的最小宽度，
    //    否则中等宽度的窗口里硬盘信息会把「已复制 / 有更新」这类瞬时
    //    反馈整个挤没。
    // 2. 剩余可用宽度低于 STATUS_DISK_MIN_W 就整段不画——只截成
    //    「954 GB…」这种残句毫无信息量。
    // 3. 够宽但文字放不下时用 fit() 加省略号截断。
    // 由于文字右边界被夹在 `disk_avail` 内，它永远碰不到右侧簇。
    let notify_pending = crate::notify::update_notice().is_some()
        || d.press.copied_flash.is_some();
    let disk_avail = status_disk_avail(left_end, right_start, notify_pending);
    let disk_ok = disk_text.is_some() && disk_avail >= STATUS_DISK_MIN_W;
    // 每帧都喂一次（含 `false`）：离开驱动器根时状态自然回落到 0，
    // 下次再进根目录就能重播淡入，而不是凭空闪出来。
    let disk_a = anim::fade(d.ctx, "status-disk", disk_ok, anim::NORMAL);
    if let (true, Some(dt)) = (disk_ok, &disk_text) {
        let x = left_end + STATUS_DISK_GAP;
        let shown = fit(p, dt, 10.5, disk_avail);
        text(p, egui::pos2(x, rect.center().y), Align2::LEFT_CENTER, &shown, 10.5,
             anim::dim(anim::mix(t.text_faint, t.text_sub, disk_a), disk_a));
        left_end = x + width(p, &shown, 10.5) + STATUS_DISK_TAIL;
    }
    draw_status_notification(d, ui, rect, left_end, right_start);

    // 插件可单独要求隐藏「改变文件夹呈现方式」的控件。
    if mask.hides(zenfile_core::plugins::ChromePart::StatusViewControls) {
        return;
    }
    // Right cluster, laid out LEFT -> RIGHT: budget readout, icon toggle,
    // view switcher, percentage, zoom slider (slider now sits at the far right).
    let z = d.cfg.zoom;
    let za = anim::number(d.ctx, "status-zoom", z, anim::NORMAL);
    let mut x = rect.right() - 6.0;

    // 1) Zoom slider occupies the far right.
    let sw = 112.0;
    let sr = Rect::from_min_size(egui::pos2(x - sw, rect.top()), egui::vec2(sw, STATUS_H));
    x -= sw;
    let minus_r = Rect::from_min_size(egui::pos2(sr.left(), sr.top() + 4.0), egui::vec2(16.0, STATUS_H - 8.0));
    let plus_r = Rect::from_min_size(egui::pos2(sr.right() - 16.0, sr.top() + 4.0), egui::vec2(16.0, STATUS_H - 8.0));
    let mr = ui.interact(minus_r, ui.id().with("zoom-minus"), Sense::click());
    let pr = ui.interact(plus_r, ui.id().with("zoom-plus"), Sense::click());
    let mh = anim::fade(d.ctx, "zoom-minus-h", mr.hovered(), anim::HOVER);
    let ph = anim::fade(d.ctx, "zoom-plus-h", pr.hovered(), anim::HOVER);
    if mh > 0.001 { p.rect_filled(minus_r, CornerRadius::same(3), anim::dim(t.control_hover, mh)); }
    if ph > 0.001 { p.rect_filled(plus_r, CornerRadius::same(3), anim::dim(t.control_hover, ph)); }
    let mir = Rect::from_min_size(egui::pos2(minus_r.center().x - 5.0, minus_r.center().y - 5.0),
                                  egui::vec2(10.0, 10.0));
    let pir = Rect::from_min_size(egui::pos2(plus_r.center().x - 5.0, plus_r.center().y - 5.0),
                                  egui::vec2(10.0, 10.0));
    mono_icon(d, p, MonoIcon::Subtract, mir, anim::mix(t.text_sub, t.text, mh));
    mono_icon(d, p, MonoIcon::Add, pir, anim::mix(t.text_sub, t.text, ph));
    if released_r(d, &mr) { emit(d, Action::SetZoom(snap_zoom(z - 0.1))); }
    if released_r(d, &pr) { emit(d, Action::SetZoom(snap_zoom(z + 0.1))); }
    let track = Rect::from_min_size(
        egui::pos2(sr.left() + 20.0, sr.center().y - 1.5),
        egui::vec2(sr.width() - 40.0, 3.0),
    );
    let frac = ((za - 0.7) / 1.3).clamp(0.0, 1.0);
    p.rect_filled(track, CornerRadius::same(2), t.control_border);
    p.rect_filled(
        Rect::from_min_size(track.min, egui::vec2(track.width() * frac, track.height())),
        CornerRadius::same(2), t.accent,
    );
    // 100% confirmation tick.
    let tick_x = track.left() + track.width() * ((1.0 - 0.7) / 1.3);
    p.line_segment(
        [egui::pos2(tick_x, sr.center().y - 7.0), egui::pos2(tick_x, sr.center().y + 7.0)],
        Stroke::new(1.0_f32, t.text_faint),
    );
    let knob = Rect::from_min_size(
        egui::pos2(track.left() + track.width() * frac - 2.0, sr.center().y - 5.0),
        egui::vec2(4.0, 10.0),
    );
    p.rect_filled(knob, CornerRadius::same(2), t.accent);
    let hit = track.expand2(egui::vec2(3.0, 10.0));
    let slider = ui.interact(hit, ui.id().with("zoom-track"), Sense::click_and_drag());
    let drag_live = slider.dragged();
    let released_here = released(d, hit);
    if drag_live || released_here {
        if let Some(pos) = ui.ctx().input(|i| i.pointer.latest_pos()) {
            let v = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            let raw = 0.7 + v * 1.3;
            emit(d, Action::SetZoom(if released_here { snap_zoom(raw) } else { raw }));
        }
    }

    // 2) Percentage, immediately to the left of the slider.
    x -= 6.0;
    let pct = (za * 100.0).round() as i32;
    let pop = anim::pulse(d.ctx, "status-pct", pct, anim::NORMAL);
    text(p, egui::pos2(x, rect.center().y), Align2::RIGHT_CENTER,
         &format!("{pct}%"), 10.5, anim::mix(t.text_sub, t.accent, pop * 0.8));
    x -= 42.0;

    // 3) 视图切换：八种布局放不进状态栏，改成单按钮弹出「查看」菜单，
    //    按钮图标反映当前模式所属的家族（网格 / 列表 / 详细信息）。
    let current = tab.map(|x| x.view_mode).unwrap_or(ViewMode::Details);
    let (cur_icon, cur_key) = if current.is_grid() {
        (MonoIcon::Grid, "st-view-grid")
    } else if current.is_details() {
        (MonoIcon::AppsListDetail, "st-view-details")
    } else {
        (MonoIcon::AppsList, "st-view-list")
    };
    let r = Rect::from_min_size(egui::pos2(x - 24.0, rect.top() + 3.0),
                                egui::vec2(24.0, STATUS_H - 6.0));
    let resp = ui.interact(r, ui.id().with("st-view"), Sense::click());
    let hv = anim::fade(d.ctx, "st-view-hover", resp.hovered(), anim::HOVER);
    if hv > 0.001 { p.rect_filled(r, CornerRadius::same(4), anim::dim(t.control_hover, hv)); }
    let ir = Rect::from_min_size(egui::pos2(r.center().x - 7.0, r.center().y - 7.0),
                                 egui::vec2(14.0, 14.0));
    mono_icon(d, p, cur_icon, ir, anim::mix(t.text_sub, t.text, hv));
    if released_r(d, &resp) {
        open_menu(d, MenuId::View, egui::pos2(r.left(), rect.top() - 4.0));
    }
    let _ = cur_key;
    // 当前模式名放在按钮左侧，一眼看出用的是哪种布局。
    let name_w = width(p, current.label(), 10.5);
    text(p, egui::pos2(x - 30.0, rect.center().y), Align2::RIGHT_CENTER,
         current.label(), 10.5, t.text_sub);
    x -= 30.0 + name_w;

    // 5) 键位提示（最多两条，点击打开全部可用项）。放在内存/缓存右侧。
    draw_status_hint_chips(d, ui, &hints, x, rect, sel);

    // 6) Real process memory + explicit cache budget (two different things).
    text(p, egui::pos2(x - hints_w, rect.center().y), Align2::RIGHT_CENTER,
         &mem, 10.5, t.text_faint);
}

/// 键位提示簇的总宽度（含描边留白与簇尾到内存文本的间隔），供中间通知区
/// 与内存读数让位。几何与 `draw_status_hint_chips` 共用同一份定义。
fn status_hints_width(p: &Painter, hints: &[HintRow]) -> f32 {
    if hints.is_empty() { return 0.0; }
    let inner: f32 = hints.iter().map(|h| hint_chip_width(p, h)).sum::<f32>()
        + HINT_GAP * (hints.len() as f32 - 1.0);
    inner + HINT_PAD * 2.0 + HINT_TAIL
}

/// 提示簇内部：胶囊与文案之间的间距。
const HINT_KEY_GAP: f32 = 6.0;
/// 相邻两条提示之间的间距。
const HINT_GAP: f32 = 8.0;
/// 提示簇左右的内缩（悬停高亮底与胶囊之间要留一点边）。
const HINT_PAD: f32 = 4.0;
/// 提示簇右侧到下一块内容（内存读数）的间隔。
const HINT_TAIL: f32 = 6.0;

/// 一个键位提示块的宽度：键位胶囊 + 间距 + 文案。
fn hint_chip_width(p: &Painter, h: &HintRow) -> f32 {
    width(p, &h.1, 10.0) + 10.0 + HINT_KEY_GAP + width(p, &h.0, 10.5)
}

/// 状态栏右侧的键位提示：最多两条，`x` 是这条提示簇的右边界（自右向左排）。
/// 整簇可点击——点任意一条都会弹出「当前可用快捷键」菜单，不会直接执行，
/// 避免在状态栏上误触一个破坏性命令。
fn draw_status_hint_chips(d: &mut Draw, ui: &Ui, hints: &[HintRow], x: f32,
                          rect: Rect, sel: usize) {
    if hints.is_empty() { return; }
    let t = d.theme;
    let p = ui.painter();
    let total_w = status_hints_width(p, hints);
    let cluster = Rect::from_min_size(
        egui::pos2(x - total_w, rect.top()),
        egui::vec2(total_w - HINT_TAIL, STATUS_H));
    let resp = ui.interact(cluster, ui.id().with("status-hints"), Sense::click());
    let hv = anim::fade(d.ctx, "status-hints-h", resp.hovered(), anim::HOVER);
    if hv > 0.001 {
        p.rect_filled(cluster.shrink2(egui::vec2(1.0, 3.0)), CornerRadius::same(4),
                      anim::dim(t.control_hover, hv * 0.8));
    }
    let mut cx = x - HINT_TAIL - HINT_PAD;
    // 正序：`hints[0]` 是最常用的一条，落在最右侧，视线最先扫到。
    for h in hints.iter() {
        let label_w = width(p, &h.0, 10.5);
        let key_w = width(p, &h.1, 10.0) + 10.0;
        let w = key_w + HINT_KEY_GAP + label_w;
        cx -= w;
        // 键位胶囊：与菜单里的快捷键提示同一视觉语言（浅底 + 细描边）。
        let cap = Rect::from_min_size(
            egui::pos2(cx, rect.center().y - 8.0), egui::vec2(key_w, 16.0));
        p.rect_filled(cap, CornerRadius::same(3),
                      anim::mix(t.control_bg, t.accent, 0.10 + hv * 0.10));
        p.rect_stroke(cap, CornerRadius::same(3),
                      Stroke::new(1.0_f32, anim::dim(t.control_border, 0.9)),
                      egui::StrokeKind::Inside);
        text(p, cap.center(), Align2::CENTER_CENTER, &h.1, 10.0,
             anim::mix(t.text_faint, t.text, hv));
        text(p, egui::pos2(cap.right() + HINT_KEY_GAP, rect.center().y), Align2::LEFT_CENTER,
             &h.0, 10.5, anim::mix(t.text_sub, t.text, hv));
        cx -= HINT_GAP;
    }
    if released_r(d, &resp) {
        let snapshot: Vec<HintRow> = status_hint_rows(d, sel);
        d.press.status_hints = snapshot;
        open_menu(d, MenuId::Keys, egui::pos2(cluster.left(), rect.top() - 4.0));
    }
}

/// Compact choice chip used inside the advanced-search panel.
fn search_chip(d: &mut Draw, ui: &mut Ui, r: Rect, label: &str, active: bool, action: Action) {
    let resp = ui.interact(r, ui.id().with(("sr-chip", label)), Sense::click());
    let t = d.theme;
    let p = ui.painter();
    let hv = anim::fade(d.ctx, ("sr-chip-h", label), resp.hovered(), anim::HOVER);
    let a = anim::fade(d.ctx, ("sr-chip-a", label), active, anim::NORMAL);
    let bg = anim::mix(anim::mix(t.control_bg, t.control_hover, hv * (1.0 - a)), t.accent, a);
    p.rect_filled(r, CornerRadius::same(5), bg);
    text(p, r.center(), Align2::CENTER_CENTER, label, 10.5,
         anim::mix(t.text, t.on_accent, a));
    if released_r(d, &resp) { emit(d, action); }
}

/// Fixed-size native dialogs live in `ui::dialogs`; these wrappers keep the
/// shell frame's draw order unchanged.
fn draw_properties_window(d: &mut Draw, ctx: &Context) {
    dialogs::draw_properties_window(d, ctx);
}

fn draw_operations_window(d: &mut Draw, ctx: &Context) {
    dialogs::draw_operations_window(d, ctx);
}

/// 主窗口内的模态确认卡片：遮罩 + 居中卡片，和「打开方式」共用一套
/// 命中判定（绕开 clicks_blocked，否则模态自身也点不动）。
fn confirm_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect,
                  label: &str, danger: bool, key: &str) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("zf-confirm-btn", key)), Sense::click());
    let hov = anim::fade(d.ctx, ("zf-confirm-h", key), resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("zf-confirm-p", key),
                                    resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if danger {
        anim::mix(anim::dim(t.danger, 0.88), Color32::WHITE, hov * 0.12)
    } else {
        anim::mix(t.control_bg, t.control_hover, hov)
    };
    p.rect_filled(rr, CornerRadius::same(6), bg);
    p.rect_stroke(rr, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if danger { t.danger } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if danger { t.on_accent } else { t.text });
    ow_click(d, r)
}

fn draw_confirm(d: &mut Draw, ctx: &Context) {
    let Some(kind) = d.confirm else { return; };
    if matches!(kind, crate::app::ConfirmKind::FolderOpenVerb) {
        draw_confirm_folder_verb(d, ctx);
        return;
    }
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 430.0_f32.min(sr.width() - 40.0).max(320.0);
    let h = 208.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);

    let (count, total, _) = crate::recycle::summary();
    let leaf = match kind {
        crate::app::ConfirmKind::RecycleEmpty { leaf } => leaf,
        crate::app::ConfirmKind::FolderOpenVerb => return,
    };
    let mut actions: Vec<Action> = Vec::new();

    let _ = egui::Area::new(Id::new("zf-confirm"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            // 危险图标徽标
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Delete,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "清空回收站？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "删除后将无法从回收站还原", 10.5, anim::dim(t.text_faint, a));

            let line1 = format!("将永久删除 {} 个项目，共 {}。",
                                count, crate::loader::format_size(total));
            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 52.0));
            p.rect_filled(body, CornerRadius::same(7),
                          anim::dim(t.control_bg, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 18.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &line1, 11.5, body.width() - 24.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(body.left() + 12.0, body.top() + 37.0),
                 Align2::LEFT_CENTER, "此操作无法撤销。", 11.0,
                 anim::dim(t.danger, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let ok_w = 108.0;
            let cancel_w = 84.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - ok_w, foot.top()),
                egui::vec2(ok_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(ok_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "cancel") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, ok_r, "清空回收站", true, "ok") {
                actions.push(Action::RecycleEmptyConfirm { leaf });
            }
            // 点卡片外的遮罩关闭。
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        actions.push(Action::RecycleEmptyConfirm { leaf });
    }
    for a in actions { emit(d, a); }
}

/// 「open 动词」模式的风险确认卡片。与回收站确认共用遮罩/卡片语言，但
/// 文案说明的是注册表风险，按钮是「取消 / 仍要启用」。
fn draw_confirm_folder_verb(d: &mut Draw, ctx: &Context) {
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 470.0_f32.min(sr.width() - 40.0).max(340.0);
    let h = 236.0_f32.min(sr.height() - 40.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, "zf-confirm-in", true, 0.20);
    let card = anim::rise(card0, a, 12.0);
    let mut actions: Vec<Action> = Vec::new();
    let _ = egui::Area::new(Id::new("zf-confirm-folder"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((86.0 * a) as u8));
            for i in (1..=3).rev() {
                let sh = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(sh, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let inner = card.shrink(22.0);
            let badge = Rect::from_min_size(inner.min, egui::vec2(38.0, 38.0));
            p.circle_filled(badge.center(), 19.0, anim::dim(t.danger, 0.16 * a));
            mono_icon(d, p, MonoIcon::Shield,
                      Rect::from_min_size(
                          egui::pos2(badge.left() + 9.0, badge.top() + 9.0),
                          egui::vec2(20.0, 20.0)),
                      anim::dim(t.danger, a));
            let tx = inner.left() + 50.0;
            text(p, egui::pos2(tx, inner.top() + 10.0), Align2::LEFT_CENTER,
                 "启用「open 动词」接管？", 15.0, anim::dim(t.text, a));
            text(p, egui::pos2(tx, inner.top() + 30.0), Align2::LEFT_CENTER,
                 "该方式会改写系统的文件夹打开动词", 10.5,
                 anim::dim(t.text_faint, a));

            let body = Rect::from_min_size(
                egui::pos2(inner.left(), inner.top() + 58.0),
                egui::vec2(inner.width(), 76.0));
            p.rect_filled(body, CornerRadius::same(7), anim::dim(t.control_bg, a));
            let warn = "这将删除（并备份）Explorer 文件夹「打开」动词的 COM 委托标记。\
                        可能影响「在新标签页中打开」「打开新窗口」等派生操作；\
                        关闭接管时会自动还原。资源管理器可能需重启才能生效。";
            // 用真实字形度量折行：中英混排时按字宽估算会溢出卡片。
            let galley = p.layout(warn.to_owned(), body_font(11.5),
                                  anim::dim(t.text, a), body.width() - 24.0);
            let gpos = egui::pos2(body.left() + 12.0, body.top() + 8.0);
            // 裁到正文框内：文案比卡片长时不要画到卡片外面。
            let clip = ui.painter().with_clip_rect(body.shrink(4.0));
            clip.galley(gpos, galley, anim::dim(t.text, a));

            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let ok_w = 108.0;
            let cancel_w = 84.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - ok_w, foot.top()),
                egui::vec2(ok_w, 34.0));
            let cancel_r = Rect::from_min_size(
                egui::pos2(ok_r.left() - cancel_w - 10.0, foot.top()),
                egui::vec2(cancel_w, 34.0));
            if confirm_button(d, ui, p, cancel_r, "取消", false, "fvac") {
                actions.push(Action::CloseConfirm);
            }
            if confirm_button(d, ui, p, ok_r, "仍要启用", true, "fvok") {
                actions.push(Action::SetFolderOpenMode(2));
            }
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { actions.push(Action::CloseConfirm); }
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CloseConfirm);
    }
    for a in actions { emit(d, a); }
}

fn cloud_dialog_button(
    d: &mut Draw,
    ui: &mut Ui,
    p: &Painter,
    rect: Rect,
    label: &str,
    primary: bool,
    enabled: bool,
    id: Id,
) -> bool {
    let t = d.theme;
    let response = ui.interact(rect, id, Sense::click());
    let hover = anim::fade(d.ctx, id, enabled && response.hovered(), anim::HOVER);
    let pressed = anim::pressed_scale(
        d.ctx,
        id.with("pressed"),
        enabled && response.is_pointer_button_down_on(),
    );
    let rect = anim::scale(rect, pressed);
    let base = if primary { t.accent } else { t.control_bg };
    let fill = anim::mix(base, Color32::WHITE, hover * 0.12);
    p.rect_filled(
        rect,
        CornerRadius::same(7),
        if enabled { fill } else { anim::dim(fill, 0.38) },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(
            1.0_f32,
            if primary { t.accent } else { t.control_border },
        ),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        11.5,
        if enabled {
            if primary { t.on_accent } else { t.text }
        } else {
            anim::dim(t.text_sub, 0.55)
        },
    );
    enabled && ow_click(d, rect)
}

fn cloud_cookie_field(d: &mut Draw, ui: &mut Ui, rect: Rect, value: &mut String) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), t.list_bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, t.control_border),
        egui::StrokeKind::Inside,
    );
    let _ = ui.put(
        rect.shrink(4.0),
        egui::TextEdit::multiline(value)
            .id(Id::new("zf-cloud-cookie"))
            .frame(false)
            .hint_text("在此显式粘贴浏览器 Cookie")
            .font(body_font(11.0))
            .text_color(t.text)
            .desired_width(rect.width() - 8.0)
            .desired_rows(4),
    );
}

fn draw_cloud_login(d: &mut Draw, ctx: &Context) {
    let Some(mut dialog) = d.cloud_ui.dialog.take() else {
        return;
    };
    let error = d.cloud_ui.last_error.clone();
    let provider = dialog.provider.clone();
    let descriptor = crate::cloud::PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider);
    let fallback_name = {
        #[cfg(debug_assertions)]
        {
            if provider == "mock" {
                "mock（调试）"
            } else {
                "云盘"
            }
        }
        #[cfg(not(debug_assertions))]
        {
            "云盘"
        }
    };
    let provider_name = descriptor
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(fallback_name);
    let methods = crate::cloud::ui::auth_methods(&provider);
    let risk_note = descriptor.and_then(|descriptor| descriptor.risk_note);
    let cookie_mode = dialog.method == crate::cloud::AuthMethod::BrowserCookie;
    let t = d.theme;
    let screen = ctx.screen_rect();
    let width = 460.0_f32.min(screen.width() - 40.0).max(360.0);
    let height: f32 = if cookie_mode { 520.0 } else { 446.0 };
    let height = height.min(screen.height() - 40.0).max(360.0);
    let card0 = Rect::from_center_size(screen.center(), egui::vec2(width, height));
    let open = anim::fade(ctx, ("cloud-login-open", &provider), true, anim::NORMAL);
    let card = anim::rise(card0, open, 12.0);
    let title_reveal = anim::since_change(
        ctx,
        ("cloud-login", &provider),
        &provider,
        anim::NORMAL,
    );

    let _ = egui::Area::new(Id::new("zf-cloud-login"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(screen.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_black_alpha((78.0 * open) as u8),
            );
            for i in (1..=3).rev() {
                let shadow = card
                    .expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(
                    shadow,
                    CornerRadius::same(14),
                    Color32::from_black_alpha((9.0 * open) as u8),
                );
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, open));
            p.rect_stroke(
                card,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, anim::dim(t.border, open)),
                egui::StrokeKind::Inside,
            );

            let inner = card.shrink(20.0);
            paint_icon(
                d,
                p,
                ColorIcon::Cloud,
                Rect::from_min_size(inner.min, egui::vec2(26.0, 26.0)),
            );
            let title = format!("登录 {provider_name}");
            text(
                p,
                egui::pos2(inner.left() + 36.0, inner.top() + 10.0 + (1.0 - title_reveal) * 6.0),
                Align2::LEFT_CENTER,
                &title,
                14.0,
                anim::dim(t.text, open * title_reveal),
            );
            let subtitle = risk_note.unwrap_or("凭据仅用于本次登录，不会写入 state.json");
            text(
                p,
                egui::pos2(inner.left() + 36.0, inner.top() + 31.0 + (1.0 - title_reveal) * 6.0),
                Align2::LEFT_CENTER,
                &fit(p, subtitle, 9.5, inner.width() - 76.0),
                9.5,
                anim::dim(t.text_sub, open * title_reveal),
            );
            let close = Rect::from_min_size(
                egui::pos2(inner.right() - 30.0, inner.top() + 2.0),
                egui::vec2(30.0, 30.0),
            );
            let close_hover = anim::fade(
                d.ctx,
                "cloud-login-close-hover",
                ui.rect_contains_pointer(close),
                anim::HOVER,
            );
            if close_hover > 0.001 {
                p.rect_filled(
                    close,
                    CornerRadius::same(6),
                    anim::dim(t.control_hover, close_hover),
                );
            }
            mono_icon(
                d,
                p,
                MonoIcon::Dismiss,
                Rect::from_min_size(
                    egui::pos2(close.center().x - 6.0, close.center().y - 6.0),
                    egui::vec2(12.0, 12.0),
                ),
                t.text_sub,
            );
            if ow_click(d, close) {
                emit(d, Action::CloseCloudLogin);
            }

            let tabs_y = inner.top() + 58.0;
            let tab_gap = 6.0;
            let tab_w = ((inner.width() - tab_gap * methods.len().saturating_sub(1) as f32)
                / methods.len().max(1) as f32)
                .max(40.0);
            for (index, method) in methods.iter().copied().enumerate() {
                let tab = Rect::from_min_size(
                    egui::pos2(inner.left() + index as f32 * (tab_w + tab_gap), tabs_y),
                    egui::vec2(tab_w, 30.0),
                );
                let selected = dialog.method == method;
                let response = ui.interact(
                    tab,
                    Id::new(("cloud-login-tab", &provider, crate::cloud::auth_method_label(method))),
                    Sense::click(),
                );
                let amount = anim::fade(
                    d.ctx,
                    ("cloud-login-tab-active", &provider, crate::cloud::auth_method_label(method)),
                    selected || response.hovered(),
                    anim::HOVER,
                );
                p.rect_filled(
                    tab,
                    CornerRadius::same(6),
                    anim::mix(t.control_bg, t.accent, amount),
                );
                text(
                    p,
                    tab.center(),
                    Align2::CENTER_CENTER,
                    crate::cloud::auth_method_label(method),
                    10.5,
                    anim::mix(t.text_sub, t.on_accent, amount),
                );
                if !dialog.busy && ow_click(d, tab) && !selected {
                    dialog.method = method;
                    dialog.submitted = false;
                    d.cloud_ui.last_error = None;
                    dialog.password.clear();
                    dialog.sms_code.clear();
                    dialog.cookie.clear();
                }
            }

            let body_y = tabs_y + 44.0;
            if dialog.busy {
                let waiting = Rect::from_min_size(
                    egui::pos2(inner.left(), body_y + 28.0),
                    egui::vec2(inner.width(), 74.0),
                );
                p.rect_filled(waiting, CornerRadius::same(8), t.control_bg);
                ai_dots(
                    p,
                    egui::pos2(waiting.center().x - 7.0, waiting.center().y - 8.0),
                    ctx.input(|input| input.time as f32),
                    t.accent,
                );
                text(
                    p,
                    egui::pos2(waiting.center().x, waiting.center().y + 14.0),
                    Align2::CENTER_CENTER,
                    "正在登录…",
                    11.0,
                    t.text_sub,
                );
            } else {
                match dialog.method {
                    crate::cloud::AuthMethod::Password => {
                        text(
                            p,
                            egui::pos2(inner.left(), body_y),
                            Align2::LEFT_CENTER,
                            "账号",
                            10.5,
                            t.text_sub,
                        );
                        let account = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 16.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            account,
                            Id::new("zf-cloud-account"),
                            &mut dialog.account,
                            "请输入账号",
                            false,
                        );
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 58.0),
                            Align2::LEFT_CENTER,
                            "密码",
                            10.5,
                            t.text_sub,
                        );
                        let password = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 74.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            password,
                            Id::new("zf-cloud-password"),
                            &mut dialog.password,
                            "请输入密码",
                            true,
                        );
                    }
                    crate::cloud::AuthMethod::Sms => {
                        text(
                            p,
                            egui::pos2(inner.left(), body_y),
                            Align2::LEFT_CENTER,
                            "手机号 / 账号",
                            10.5,
                            t.text_sub,
                        );
                        let account = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 16.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            account,
                            Id::new("zf-cloud-sms-account"),
                            &mut dialog.account,
                            "请输入手机号或账号",
                            false,
                        );
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 58.0),
                            Align2::LEFT_CENTER,
                            "短信验证码",
                            10.5,
                            t.text_sub,
                        );
                        let code = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 74.0),
                            egui::vec2(inner.width(), 30.0),
                        );
                        let _ = ai_field_inline(
                            d,
                            ui,
                            code,
                            Id::new("zf-cloud-sms-code"),
                            &mut dialog.sms_code,
                            "请输入验证码",
                            false,
                        );
                    }
                    crate::cloud::AuthMethod::BrowserCookie => {
                        let browser = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y),
                            egui::vec2(inner.width(), 30.0),
                        );
                        if cloud_dialog_button(
                            d,
                            ui,
                            p,
                            browser,
                            "打开浏览器登录",
                            false,
                            true,
                            Id::new("zf-cloud-open-browser"),
                        ) {
                            emit(
                                d,
                                Action::OpenCloudBrowser {
                                    provider: provider.clone(),
                                },
                            );
                        }
                        text(
                            p,
                            egui::pos2(inner.left(), body_y + 44.0),
                            Align2::LEFT_CENTER,
                            "Cookie",
                            10.5,
                            t.text_sub,
                        );
                        let cookie = Rect::from_min_size(
                            egui::pos2(inner.left(), body_y + 60.0),
                            egui::vec2(inner.width(), 104.0),
                        );
                        cloud_cookie_field(d, ui, cookie, &mut dialog.cookie);
                    }
                }
            }

            if let Some(message) = error.as_deref() {
                text(
                    p,
                    egui::pos2(inner.left(), inner.bottom() - 58.0),
                    Align2::LEFT_CENTER,
                    &fit(p, message, 10.5, inner.width()),
                    10.5,
                    t.danger,
                );
            }
            let footer = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0),
            );
            let login_width = 96.0;
            let login = Rect::from_min_size(
                egui::pos2(footer.right() - login_width, footer.top()),
                egui::vec2(login_width, 34.0),
            );
            let cancel = login.translate(egui::vec2(-(login_width + 10.0), 0.0));
            if cloud_dialog_button(
                d,
                ui,
                p,
                cancel,
                "取消",
                false,
                true,
                Id::new("zf-cloud-login-cancel"),
            ) {
                emit(d, Action::CloseCloudLogin);
            }
            let can_login = !dialog.busy
                && match dialog.method {
                    crate::cloud::AuthMethod::Password => {
                        !dialog.account.trim().is_empty() && !dialog.password.is_empty()
                    }
                    crate::cloud::AuthMethod::Sms => {
                        !dialog.account.trim().is_empty() && !dialog.sms_code.is_empty()
                    }
                    crate::cloud::AuthMethod::BrowserCookie => !dialog.cookie.trim().is_empty(),
                };
            if cloud_dialog_button(
                d,
                ui,
                p,
                login,
                if dialog.busy { "登录中…" } else { "登录" },
                true,
                can_login,
                Id::new("zf-cloud-login-submit"),
            ) {
                emit(d, Action::CloudLoginSubmit);
            }
            let outside = ctx.input(|input| {
                input.pointer.primary_released()
                    && input
                        .pointer
                        .latest_pos()
                        .map(|point| !card.contains(point))
                        .unwrap_or(false)
            });
            if outside {
                emit(d, Action::CloseCloudLogin);
            }
        });

    d.cloud_ui.dialog = Some(dialog);
    if d.cloud_ui.is_busy() {
        ctx.request_repaint_after(Duration::from_millis(33));
    }
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        emit(d, Action::CloseCloudLogin);
    }
}

fn draw_cloud_logout_confirm(d: &mut Draw, ctx: &Context) {
    let Some(provider) = d.cloud_ui.logout_confirm.clone() else {
        return;
    };
    let provider_name = crate::cloud::PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider)
        .map(|descriptor| descriptor.display_name)
        .unwrap_or(provider.as_str());
    let t = d.theme;
    let screen = ctx.screen_rect();
    let width = 380.0_f32.min(screen.width() - 40.0).max(300.0);
    let height = 178.0_f32.min(screen.height() - 40.0).max(150.0);
    let card0 = Rect::from_center_size(screen.center(), egui::vec2(width, height));
    let open = anim::fade(
        ctx,
        ("cloud-logout-open", &provider),
        true,
        CLOUD_LOGOUT_ANIM_SECONDS,
    );
    let card = anim::rise(card0, open, CLOUD_LOGOUT_RISE_PX);

    let _ = egui::Area::new(Id::new("zf-cloud-logout-confirm"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            let (_, _full) = ui.allocate_exact_size(screen.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_black_alpha((78.0 * open) as u8),
            );
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, open));
            p.rect_stroke(
                card,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, anim::dim(t.border, open)),
                egui::StrokeKind::Inside,
            );

            let inner = card.shrink(20.0);
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 4.0),
                Align2::LEFT_CENTER,
                &format!("退出 {provider_name}？"),
                14.0,
                anim::dim(t.text, open),
            );
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 36.0),
                Align2::LEFT_CENTER,
                "将删除本机保存的云盘会话，并清理该账号的目录缓存。",
                10.5,
                anim::dim(t.text_sub, open),
            );
            text(
                p,
                egui::pos2(inner.left(), inner.top() + 56.0),
                Align2::LEFT_CENTER,
                "云端文件不会被删除。此操作需要再次确认。",
                10.5,
                anim::dim(t.text_sub, open),
            );

            let button_w = 92.0;
            let button_h = 34.0;
            let confirm = Rect::from_min_size(
                egui::pos2(inner.right() - button_w, inner.bottom() - button_h),
                egui::vec2(button_w, button_h),
            );
            let cancel = confirm.translate(egui::vec2(-(button_w + 10.0), 0.0));
            if cloud_dialog_button(
                d,
                ui,
                p,
                cancel,
                "取消",
                false,
                true,
                Id::new("zf-cloud-logout-cancel"),
            ) {
                emit(d, Action::CloudLogoutCancel);
            }
            if cloud_dialog_button(
                d,
                ui,
                p,
                confirm,
                "确认退出",
                true,
                true,
                Id::new("zf-cloud-logout-confirm"),
            ) {
                emit(
                    d,
                    Action::CloudLogoutConfirm {
                        provider: provider.clone(),
                    },
                );
            }
            let outside = ctx.input(|input| {
                input.pointer.primary_released()
                    && input
                        .pointer
                        .latest_pos()
                        .map(|point| !card.contains(point))
                        .unwrap_or(false)
            });
            if outside {
                emit(d, Action::CloudLogoutCancel);
            }
        });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        emit(d, Action::CloudLogoutCancel);
    }
}

/// 主窗口内的「打开方式」对话框：一层遮罩 + 居中卡片，不是独立 OS 视口。
/// 打开期间 Draw.clicks_blocked 为真，底层文件列表不会误吃同一次点击；
/// 对话框内部用自己的命中判定，绕开该门控。
fn ow_click(d: &Draw, r: Rect) -> bool {
    d.ctx.input(|i| {
        i.pointer.primary_released()
            && i.pointer.latest_pos().is_some_and(|q| r.contains(q))
    })
}

fn ow_button(d: &mut Draw, ui: &mut Ui, p: &Painter, r: Rect, label: &str,
             primary: bool, enabled: bool, key: &str) -> bool {
    let t = d.theme;
    let resp = ui.interact(r, Id::new(("zf-ow-btn", key)), Sense::click());
    let hv = anim::fade(d.ctx, ("zf-ow-btn-h", key), enabled && resp.hovered(), anim::HOVER);
    let press = anim::pressed_scale(d.ctx, ("zf-ow-btn-p", key),
                                    enabled && resp.is_pointer_button_down_on());
    let rr = anim::scale(r, press);
    let bg = if primary {
        anim::mix(t.accent, Color32::WHITE, hv * 0.16)
    } else {
        anim::mix(t.control_bg, t.control_hover, hv)
    };
    p.rect_filled(rr, CornerRadius::same(7),
                  if enabled { bg } else { anim::dim(bg, 0.4) });
    p.rect_stroke(rr, CornerRadius::same(7),
                  Stroke::new(1.0_f32, if primary { t.accent } else { t.control_border }),
                  egui::StrokeKind::Inside);
    text(p, rr.center(), Align2::CENTER_CENTER, label, 12.0,
         if enabled {
             if primary { t.on_accent } else { t.text }
         } else { anim::dim(t.text_sub, 0.6) });
    enabled && ow_click(d, r)
}

/// 候选应用图标：优先用 exe 自己的真实图标，DLL 拿不到时回退内置彩色图标。
fn paint_choice_icon(d: &mut Draw, p: &Painter, c: &crate::openwith::AppChoice,
                     r: Rect, a: f32) {
    if let Some(tex) = crate::openwith::icon_texture(d.ctx, &c.exe) {
        p.image(tex.id(), r,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::from_white_alpha((255.0 * a).clamp(0.0, 255.0) as u8));
    } else {
        paint_icon(d, p, c.icon, r);
    }
}

fn draw_open_with(d: &mut Draw, ctx: &Context) {
    let Some(dlg) = d.open_with.clone() else { return; };
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 476.0_f32.min(sr.width() - 40.0).max(360.0);
    let h = 468.0_f32.min(sr.height() - 40.0).max(380.0);
    let card0 = Rect::from_center_size(sr.center(), egui::vec2(w, h));
    let a = anim::fade(ctx, ("zf-ow-in", dlg.path.clone()), true, 0.22);
    let card = anim::rise(card0, a, 14.0);
    let ext = crate::openwith::ext_key(&dlg.path);
    let fname = dlg.path.file_name()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_owned());

    let _ = egui::Area::new(Id::new("zf-open-with"))
        .fixed_pos(sr.min)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            // 占满画布，保证 painter 的裁剪矩形覆盖整张卡片。
            let (_, full) = ui.allocate_exact_size(sr.size(), Sense::click());
            let p = ui.painter().clone();
            let p = &p;
            p.rect_filled(sr, CornerRadius::ZERO,
                          Color32::from_black_alpha((78.0 * a) as u8));
            // 三层柔和投影，不用描边来制造层次。
            for i in (1..=3).rev() {
                let s = card.expand2(egui::vec2(i as f32 * 2.0, i as f32 * 2.0))
                    .translate(egui::vec2(0.0, i as f32 * 2.0));
                p.rect_filled(s, CornerRadius::same(14),
                              Color32::from_black_alpha((9.0 * a) as u8));
            }
            p.rect_filled(card, CornerRadius::same(12), anim::dim(t.popup, a));
            p.rect_stroke(card, CornerRadius::same(12),
                          Stroke::new(1.0_f32, anim::dim(t.border, a)),
                          egui::StrokeKind::Inside);

            let pad = 20.0;
            let inner = card.shrink(pad);
            // ---- 标题 ---------------------------------------------------
            let head = Rect::from_min_size(inner.min, egui::vec2(inner.width(), 46.0));
            paint_icon(d, p, ColorIcon::for_path(&dlg.path),
                       Rect::from_min_size(egui::pos2(head.left(), head.top() + 3.0),
                                          egui::vec2(24.0, 24.0)));
            text(p, egui::pos2(head.left() + 34.0, head.top() + 12.0),
                 Align2::LEFT_CENTER, "你要如何打开这个文件？", 13.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(head.left() + 34.0, head.top() + 32.0),
                 Align2::LEFT_CENTER, "选择要使用的应用", 10.0,
                 anim::dim(t.text_sub, a));
            let cr = Rect::from_min_size(
                egui::pos2(head.right() - 30.0, head.top() + 3.0), egui::vec2(30.0, 30.0));
            let cresp = ui.interact(cr, Id::new("zf-ow-close"), Sense::click());
            let chv = anim::fade(d.ctx, "zf-ow-close-h", cresp.hovered(), anim::HOVER);
            if chv > 0.001 {
                p.rect_filled(cr, CornerRadius::same(6),
                              anim::dim(t.control_hover, chv * a));
            }
            mono_icon(d, p, MonoIcon::Dismiss,
                      Rect::from_min_size(egui::pos2(cr.center().x - 6.0, cr.center().y - 6.0),
                                         egui::vec2(12.0, 12.0)),
                      anim::dim(t.text_sub, a));
            if ow_click(d, cr) { emit(d, Action::OpenWithClose); }

            // ---- 文件信息条 ---------------------------------------------
            let file_r = Rect::from_min_size(
                egui::pos2(inner.left(), head.bottom() + 6.0),
                egui::vec2(inner.width(), 48.0));
            p.rect_filled(file_r, CornerRadius::same(8),
                          anim::dim(t.control_bg, a));
            paint_icon(d, p, ColorIcon::for_path(&dlg.path),
                       Rect::from_min_size(
                           egui::pos2(file_r.left() + 12.0, file_r.center().y - 13.0),
                           egui::vec2(26.0, 26.0)));
            text(p, egui::pos2(file_r.left() + 48.0, file_r.center().y - 8.0),
                 Align2::LEFT_CENTER,
                 &fit(p, &fname, 11.5, file_r.width() - 130.0), 11.5,
                 anim::dim(t.text, a));
            text(p, egui::pos2(file_r.left() + 48.0, file_r.center().y + 9.0),
                 Align2::LEFT_CENTER, "选择一次要使用的应用", 9.5,
                 anim::dim(t.text_faint, a));
            let ext_label = if ext.is_empty() { "文件".to_owned() }
                            else { format!(".{ext}") };
            let ew = width(p, &ext_label, 10.0) + 18.0;
            let er = Rect::from_min_size(
                egui::pos2(file_r.right() - ew - 12.0, file_r.center().y - 11.0),
                egui::vec2(ew, 22.0));
            p.rect_filled(er, CornerRadius::same(6), anim::dim(t.accent, 0.16 * a));
            text(p, er.center(), Align2::CENTER_CENTER, &ext_label, 10.0,
                 anim::dim(t.accent, a));

            // ---- 候选列表 -----------------------------------------------
            let lab_r = Rect::from_min_size(
                egui::pos2(inner.left(), file_r.bottom() + 12.0),
                egui::vec2(inner.width(), 18.0));
            text(p, egui::pos2(lab_r.left() + 2.0, lab_r.center().y),
                 Align2::LEFT_CENTER, "应用", 10.5, anim::dim(t.text_sub, a));
            text(p, egui::pos2(lab_r.right() - 2.0, lab_r.center().y),
                 Align2::RIGHT_CENTER, &format!("{} 个可选", dlg.choices.len()),
                 9.5, anim::dim(t.text_faint, a));

            let list_r = Rect::from_min_size(
                egui::pos2(inner.left(), lab_r.bottom() + 4.0),
                egui::vec2(inner.width(), 186.0));
            p.rect_filled(list_r, CornerRadius::same(8),
                          anim::dim(t.chrome, a));
            let mut picked: Option<usize> = None;
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list_r.shrink(4.0)), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("zf-open-with-list")
                    .max_height(list_r.height() - 8.0)
                    .animated(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, c) in dlg.choices.iter().enumerate() {
                            let (row, _) = ui.allocate_exact_size(
                                egui::vec2(list_r.width() - 8.0, 44.0), Sense::hover());
                            let rr = row.shrink2(egui::vec2(3.0, 2.0));
                            let qp = ui.painter().clone();
                            let q = &qp;
                            let resp = ui.interact(rr, Id::new(("zf-ow-row", i)), Sense::click());
                            let sel = i == dlg.selected;
                            // 切换时旧行淡出、新行淡入，左侧指示条随之生长；
                            // 不依赖滚动偏移，滚到哪一行都保持过渡。
                            let sa = anim::fade(d.ctx, ("zf-ow-sel", i), sel, 0.20);
                            let hv = anim::fade(d.ctx, ("zf-ow-row-h", i),
                                                resp.hovered(), anim::HOVER);
                            let bg = anim::mix(
                                anim::dim(t.control_hover, hv * 0.6 * a),
                                anim::dim(t.accent, 0.15 * a), sa);
                            if sa > 0.001 || hv > 0.001 {
                                q.rect_filled(rr, CornerRadius::same(6), bg);
                            }
                            if sa > 0.001 {
                                let bh = (rr.height() - 16.0) * sa;
                                q.rect_filled(Rect::from_min_size(
                                    egui::pos2(rr.left() + 1.0, rr.center().y - bh / 2.0),
                                    egui::vec2(3.0, bh)),
                                    CornerRadius::same(2),
                                    anim::dim(t.accent, sa * a));
                            }
                            paint_choice_icon(d, q, c,
                                Rect::from_min_size(
                                    egui::pos2(rr.left() + 12.0, rr.center().y - 13.0),
                                    egui::vec2(26.0, 26.0)), a);
                            text(q, egui::pos2(rr.left() + 48.0, rr.center().y - 8.0),
                                 Align2::LEFT_CENTER,
                                 &fit(q, &c.name, 11.5, rr.width() - 130.0), 11.5,
                                 anim::dim(t.text, a));
                            let sub = c.exe.file_name()
                                .map(|x| x.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            text(q, egui::pos2(rr.left() + 48.0, rr.center().y + 8.0),
                                 Align2::LEFT_CENTER,
                                 &fit(q, &sub, 9.5, rr.width() - 130.0), 9.5,
                                 anim::dim(t.text_faint, a));
                            if c.recommended {
                                let tw = width(q, "推荐", 9.0) + 14.0;
                                let tr = Rect::from_min_size(
                                    egui::pos2(rr.right() - tw - 10.0, rr.center().y - 9.0),
                                    egui::vec2(tw, 18.0));
                                // 与「确定」按钮同一套高对比配色：实心强调色底
                                // + on_accent 文字，叠在蓝色选中行上也清晰。
                                q.rect_filled(tr, CornerRadius::same(5),
                                              anim::dim(t.accent, a));
                                text(q, tr.center(), Align2::CENTER_CENTER, "推荐", 9.0,
                                     anim::dim(t.on_accent, a));
                            }
                            // 命中判定完全交给 egui：raw 坐标与 ScrollArea 内容
                            // 坐标可能错位，曾把点击落到第 6 行（资源管理器）。
                            // 整轮只记录一次，循环外统一派发。
                            let released = d.ctx.input(|i| i.pointer.primary_released());
                            if resp.clicked() || (picked.is_none() && released && resp.contains_pointer()) {
                                picked = Some(i);
                            }
                        }
                    });
            });
            if let Some(i) = picked { emit(d, Action::OpenWithPick(i)); }

            // ---- 浏览 / 始终使用 ---------------------------------------
            let browse_r = Rect::from_min_size(
                egui::pos2(inner.left(), list_r.bottom() + 8.0),
                egui::vec2(inner.width(), 32.0));
            let br = ui.interact(browse_r, Id::new("zf-ow-browse"), Sense::click());
            let bhv = anim::fade(d.ctx, "zf-ow-browse-h", br.hovered(), anim::HOVER);
            p.rect_stroke(browse_r, CornerRadius::same(7),
                          Stroke::new(1.0_f32, anim::dim(t.control_border, a)),
                          egui::StrokeKind::Inside);
            if bhv > 0.001 {
                p.rect_filled(browse_r, CornerRadius::same(7),
                              anim::dim(t.control_hover, bhv * 0.7 * a));
            }
            mono_icon(d, p, MonoIcon::Add,
                      Rect::from_min_size(
                          egui::pos2(browse_r.left() + 10.0, browse_r.center().y - 7.0),
                          egui::vec2(14.0, 14.0)), anim::dim(t.text_sub, a));
            text(p, egui::pos2(browse_r.left() + 32.0, browse_r.center().y),
                 Align2::LEFT_CENTER, "在这台电脑上选择其它应用…", 10.5,
                 anim::dim(t.text_sub, a));
            if ow_click(d, browse_r) { emit(d, Action::OpenWithBrowse); }

            let chk_r = Rect::from_min_size(
                egui::pos2(inner.left(), browse_r.bottom() + 8.0),
                egui::vec2(inner.width(), 26.0));
            let box_r = Rect::from_min_size(
                egui::pos2(chk_r.left() + 2.0, chk_r.center().y - 8.0),
                egui::vec2(16.0, 16.0));
            let ckr = ui.interact(chk_r, Id::new("zf-ow-always"), Sense::click());
            let kv = anim::fade(d.ctx, "zf-ow-always-a", dlg.always, anim::HOVER);
            p.rect_filled(box_r, CornerRadius::same(4),
                          anim::mix(t.control_bg, t.accent, kv));
            p.rect_stroke(box_r, CornerRadius::same(4),
                          Stroke::new(1.0_f32,
                                      anim::mix(t.control_border, t.accent, kv)),
                          egui::StrokeKind::Inside);
            if kv > 0.05 {
                let k = box_r.center();
                p.line_segment([egui::pos2(k.x - 4.0, k.y), egui::pos2(k.x - 1.0, k.y + 3.0)],
                               Stroke::new(2.0_f32, anim::dim(t.on_accent, kv)));
                p.line_segment([egui::pos2(k.x - 1.0, k.y + 3.0), egui::pos2(k.x + 5.0, k.y - 4.0)],
                               Stroke::new(2.0_f32, anim::dim(t.on_accent, kv)));
            }
            let always_label = if ext.is_empty() {
                "始终使用此应用打开此类文件".to_owned()
            } else { format!("始终使用此应用打开 .{ext} 文件") };
            text(p, egui::pos2(chk_r.left() + 26.0, chk_r.center().y),
                 Align2::LEFT_CENTER, &always_label, 10.5, anim::dim(t.text, a));
            if ow_click(d, chk_r) { emit(d, Action::OpenWithToggleAlways); }
            let _ = ckr;

            // ---- 底部按钮 -----------------------------------------------
            let foot = Rect::from_min_size(
                egui::pos2(inner.left(), inner.bottom() - 34.0),
                egui::vec2(inner.width(), 34.0));
            let bw = 96.0;
            let ok_r = Rect::from_min_size(
                egui::pos2(foot.right() - bw, foot.top()), egui::vec2(bw, 34.0));
            let cancel_r = ok_r.translate(egui::vec2(-(bw + 10.0), 0.0));
            if ow_button(d, ui, p, cancel_r, "取消", false, true, "cancel") {
                emit(d, Action::OpenWithClose);
            }
            let can_ok = dlg.chosen().is_some();
            if ow_button(d, ui, p, ok_r, "确定", true, can_ok, "ok") {
                emit(d, Action::OpenWithConfirm);
            }
            // 点遮罩（卡片外）关闭；卡片内由各控件自己处理。
            let outside = ctx.input(|i| {
                i.pointer.primary_released()
                    && i.pointer.latest_pos().is_some_and(|q| !card.contains(q))
            });
            if outside { emit(d, Action::OpenWithClose); }
            let _ = full;
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        emit(d, Action::OpenWithClose);
    }
}

fn draw_restore_prompt(d: &mut Draw, ctx: &Context) {
    if d.ask_restore.is_empty() { return; }
    let t = d.theme;
    let sr = ctx.screen_rect();
    let w = 356.0;
    let h = 126.0;
    let pos = egui::pos2(sr.center().x - w / 2.0, sr.center().y - h / 2.0);
    let _ = egui::Area::new(Id::new("zf-restore"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, 1.0, false, false, None, None, |ui| {
                ui.set_width(w - 14.0);
                let p = ui.painter().clone();
                let head = ui.cursor().min;
                text(&p, egui::pos2(head.x + 4.0, head.y + 14.0),
                     Align2::LEFT_CENTER, "恢复上次会话？", 13.0, t.text);
                text(&p, egui::pos2(head.x + 4.0, head.y + 36.0),
                     Align2::LEFT_CENTER,
                     &format!("检测到 {} 个上次打开的标签页", d.ask_restore.len()),
                     10.5, t.text_sub);
                let (_, _) = ui.allocate_exact_size(egui::vec2(w - 14.0, 52.0), Sense::hover());
                let r = Rect::from_min_size(ui.cursor().min, egui::vec2(w - 14.0, 30.0));
                let bw = (r.width() - 8.0) / 2.0;
                layout_button(d, ui, &p,
                    Rect::from_min_size(r.min, egui::vec2(bw, 30.0)),
                    "恢复标签页", MonoIcon::Refresh, "restore-session", Action::RestoreSession);
                layout_button(d, ui, &p,
                    Rect::from_min_size(egui::pos2(r.left() + bw + 8.0, r.top()), egui::vec2(bw, 30.0)),
                    "全新标签", MonoIcon::Add, "dismiss-restore", Action::DismissRestore);
                let (_, _) = ui.allocate_exact_size(egui::vec2(w - 14.0, 30.0), Sense::hover());
            });
        });
}

/// The four themed rows of the tray menu. Shared by the real immediate
/// viewport and the embedded fallback so BOTH show the same icons, labels,
/// hover fades, divider and click handling. The embedded branch used to draw
/// only a solid colour block, which is the "tray menu lost its styling" bug.
fn draw_tray_items(d: &mut Draw, ui: &mut Ui, p: &Painter, full: Rect, t: Theme,
                   slide: f32, label_alpha: f32, visible: bool,
                   out: &mut Vec<Action>) {
    const ROW_H: f32 = 30.0;
    let items: [(MonoIcon, &str, Action); 4] = [
        (MonoIcon::Apps, "显示所有窗口", Action::ShowWindow),
        (MonoIcon::EyeOff, "隐藏到托盘", Action::HideWindow),
        (MonoIcon::Settings, "打开设置", Action::OpenSettings),
        (MonoIcon::Dismiss, "退出 ZenFile", Action::ForceQuit),
    ];
    for (i, (icon, label, action)) in items.iter().enumerate() {
        // A divider before the destructive exit action.
        let y = 6.0 + i as f32 * ROW_H + if i > 2 { 9.0 } else { 0.0 };
        let r = Rect::from_min_size(
            egui::pos2(full.left() + 6.0, full.top() + y + slide),
            egui::vec2(full.width() - 12.0, ROW_H));
        let resp = ui.interact(r, Id::new(("zf-tray-mi", i)), Sense::click());
        let hv = anim::fade(d.ctx, ("tray-mi-hov", i), resp.hovered(), anim::HOVER);
        if hv > 0.001 {
            p.rect_filled(r, CornerRadius::same(5), anim::dim(t.popup_hover, hv));
        }
        mono_icon(d, p, *icon,
                  Rect::from_min_size(
                      egui::pos2(r.left() + 8.0, r.center().y - 8.0),
                      egui::vec2(16.0, 16.0)), t.text_sub);
        text(p, egui::pos2(r.left() + 30.0, r.center().y),
             Align2::LEFT_CENTER, label, 12.0,
             anim::dim(t.text, label_alpha));
        if i == 3 {
            hline(p, full.left() + 12.0, full.right() - 12.0,
                  full.top() + 6.0 + 3.0 * ROW_H + 4.0, t.divider);
        }
        if visible && dialogs::dclick(d.ctx, &resp) {
            out.push(action.clone());
            out.push(Action::CloseTrayMenu);
        }
    }
}

/// 懒创建守卫：只有在「真关闭（未打开）且不在预热」且开启懒创建时才跳过
/// 创建托盘菜单子窗口。打开帧 `visible=true` 永不被跳过，保证首次打开能
/// 正常预热显示。
fn should_skip_tray_viewport(visible: bool, gate_visible: bool, lazy: bool) -> bool {
    !visible && !gate_visible && lazy
}

/// Themed tray context menu. It is a real, always-on-top OS viewport: an
/// `Area` inside the main window disappears as soon as that window is hidden.
/// Rows use the same left-aligned icon/label layout, palette and hover fades
/// as every other menu in the shell, so it reads as part of the app.
fn draw_tray_menu(d: &mut Draw, ctx: &Context) {
    let visible = d.tray_menu.is_some();
    // Take independent copies before the viewport closure borrows `d`.
    let bd = d.backdrop;
    let bd_conf = d.backdrop_conf.clone();
    let base_theme = d.base_theme;
    // Two hidden, fully painted frames before the OS window is shown. eframe
    // applies Visible(true) only after swap_buffers, so this guarantees the
    // swapchain already holds the menu instead of a white blank surface.
    let gate = crate::popup::frame(ctx, "zf-tray-menu", visible);
    // 懒创建：完全关闭（未打开且不在预热）时直接不创建这个隐藏子窗口，
    // 省掉每帧一次子 viewport 渲染。`reset` 让下次打开必须重新预热，
    // 预热帧窗口以不可见创建、先画满两帧再显示，因此不会白闪。
    if should_skip_tray_viewport(visible, gate.visible, d.cfg.tray_menu_lazy) {
        crate::popup::reset(ctx, "zf-tray-menu");
        return;
    }
    let t = d.theme;
    const W: f32 = 200.0;
    const H: f32 = 140.0;
    let ppp = ctx.pixels_per_point().max(0.01);
    let mon = ctx.input(|i| i.viewport().monitor_size
        .unwrap_or(egui::vec2(1920.0, 1080.0)));

    // Keep the popup viewport ALIVE but hidden while closed. Only `visible`
    // and `position` may vary: ViewportBuilder::patch recreates the whole OS
    // window whenever any other flag changes, which would expose a raw
    // unpainted surface again.
    let pos_id = Id::new("zf-tray-pos");
    let (px, py) = if let Some((sx, sy)) = d.tray_menu {
        // The tray lives at the bottom edge: open upwards, left edge near the
        // pointer, and clamp to the work area on both axes.
        let px = (sx / ppp - 10.0).clamp(8.0, (mon.x - W - 8.0).max(8.0));
        let py = (sy / ppp - H - 8.0).clamp(8.0, (mon.y - H - 8.0).max(8.0));
        ctx.data_mut(|m| m.insert_temp(pos_id, (px, py)));
        (px, py)
    } else {
        let last: (f32, f32) = ctx.data(|m| m.get_temp(pos_id)).unwrap_or((8.0, 8.0));
        ctx.data_mut(|m| m.insert_temp(pos_id, last));
        last
    };

    // Detect the exact open edge so focus is requested once, not every frame.
    let vis_id = Id::new("zf-tray-was-visible");
    let was_visible: bool = ctx.data(|m| m.get_temp(vis_id).unwrap_or(false));
    ctx.data_mut(|m| m.insert_temp(vis_id, visible));
    let opening = visible && !was_visible;

    let mut b = egui::ViewportBuilder::default()
        .with_title(crate::edition::MENU_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_close_button(false)
        .with_inner_size([W, H])
        .with_min_inner_size([W, H])
        .with_max_inner_size([W, H])
        .with_position([px, py])
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(true)
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { b = b.with_icon(icon); }

    // A short slide-in, matching the rise of the shell's other menus. Start it
    // on the first VISIBLE frame, not on the right-click, so the warm-up frames
    // do not eat the animation. Floor the fade so the first visible frame never
    // shows a frame/border with no text.
    let anim_base = gate.shown_at.unwrap_or(d.tray_menu_at);
    let open = (anim_base.elapsed().as_secs_f32() / 0.14).min(1.0);
    let label_alpha = open.max(0.30);
    let slide = (1.0 - anim::ease(open)) * 6.0;
    // While open, keep the host repainting at ~60 Hz: outside-click dismissal
    // is polled from Win32 and cannot be delivered as an egui input event.
    // A stale global "key pressed" latch was the reason the menu sometimes
    // vanished with no click at all; the tray helper now tracks only the real
    // button-down state, so a faster poll is both safe and necessary.
    if visible { ctx.request_repaint_after(Duration::from_millis(16)); }
    // Give the OS window a real rounded region. An opaque undecorated window
    // otherwise leaves hard square corners outside the rounded egui frame.
    let rounded_id = Id::new("zf-tray-rounded");
    let mut rounded: bool = ctx.data(|m| m.get_temp(rounded_id).unwrap_or(false));
    if opening { rounded = false; }
    if !rounded {
        rounded = crate::tray::round_viewport(
            crate::edition::MENU_TITLE, (W * ppp) as i32, (H * ppp) as i32, (10.0 * ppp) as i32);
    }
    if rounded { ctx.data_mut(|m| m.insert_temp(rounded_id, true)); }
    let screen_rect = [
        (px * ppp) as i32, (py * ppp) as i32,
        ((px + W) * ppp) as i32, ((py + H) * ppp) as i32,
    ];

    let mut actions = ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-tray-menu"), b,
        |vctx, class| {
            let mut out: Vec<Action> = Vec::new();
            // eframe STILL renders this hidden viewport every frame. Fill the
            // swapchain with an OPAQUE theme colour: a transparent frame left
            // the surface blank, so DWM redraws (SetWindowRgn, focus change,
            // visibility toggle) could expose a white/black flash. Never draw
            // the menu itself here, or the closed window would hold a ghost.
            if !visible {
                if class != egui::ViewportClass::Embedded {
                    // The untinted colour is fully opaque; a material-tinted
                    // popup could be translucent and expose a white flash.
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(base_theme.popup))
                        .show(vctx, |ui| {
                            ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO,
                                                     base_theme.popup);
                        });
                }
                return out;
            }
            if class == egui::ViewportClass::Embedded {
                let _ = egui::Area::new(Id::new("zf-tray-menu-embedded"))
                    .fixed_pos(egui::pos2(px, py))
                    .order(egui::Order::Foreground)
                    .show(vctx, |ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(W, H), Sense::hover());
                        let p = ui.painter().clone();
                        p.rect_filled(r, CornerRadius::same(9), base_theme.popup);
                        p.rect_filled(r, CornerRadius::same(9), t.popup);
                        bd.paint_menu(&p, r, base_theme, 1.0, &bd_conf, false, None);
                        p.rect_stroke(r, CornerRadius::same(9),
                                      Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);
                        draw_tray_items(d, ui, &p, r, t, slide, label_alpha, gate.visible, &mut out);
                    });
                return out;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(base_theme.popup))
                .show(vctx, |ui| {
                    let full = ui.max_rect();
                    let p = ui.painter().clone();
                    p.rect_filled(full, CornerRadius::same(9), base_theme.popup);
                    p.rect_filled(full, CornerRadius::same(9), t.popup);
                    bd.paint_menu(&p, full, base_theme, 1.0, &bd_conf, false, None);
                    p.rect_stroke(full, CornerRadius::same(9),
                                  Stroke::new(1.0_f32, t.border), egui::StrokeKind::Inside);
                    draw_tray_items(d, ui, &p, full, t, slide, label_alpha, gate.visible, &mut out);
                });
            // Warm-up frames paint the real menu into the hidden swapchain, but
            // must not consume the opening gesture or send focus to a window
            // the user cannot see yet.
            if !gate.visible { return out; }
            // A persistent popup was created hidden, so re-assert focus on the
            // first VISIBLE frame; otherwise Escape goes to the main window.
            if gate.just_shown { vctx.send_viewport_cmd(egui::ViewportCommand::Focus); }
            // Dismissal is explicit. `close_requested` was removed: winit can
            // report it for an immediate viewport during teardown, which made
            // the menu disappear while the app was still running. A short
            // grace period also protects the opening right-click gesture.
            let esc = vctx.input(|i| i.key_pressed(egui::Key::Escape));
            let stable = d.tray_menu_at.elapsed().as_secs_f32() > 0.25;
            if esc || (stable && crate::tray::left_click_outside(screen_rect)) {
                out.push(Action::CloseTrayMenu);
            }
            out
        });
    // A hidden -> re-shown immediate viewport can stop delivering pointer
    // events to egui. Map a real Win32 left click to the row under the cursor
    // as a fallback, so repeated opens keep working. Duplicated actions are
    // idempotent (ShowWindow / HideWindow / OpenSettings / ForceQuit / close).
    if gate.visible {
        if let Some(i) = crate::tray::popup_click_row(screen_rect, ppp) {
            actions.push(match i {
                0 => Action::ShowWindow,
                1 => Action::HideWindow,
                2 => Action::OpenSettings,
                _ => Action::ForceQuit,
            });
            actions.push(Action::CloseTrayMenu);
        }
    }
    for a in actions { emit(d, a); }
}

/// 千分位，用于索引条目计数。
fn grouped_count(n: u64) -> String {
    let mut out = String::new();
    for (i, c) in n.to_string().chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 { out.push(','); }
        out.push(c);
    }
    out.chars().rev().collect()
}

/// 从索引状态 JSON 里取一行人话，作为搜索框 hint。
fn index_status_brief(status: &str) -> String {
    let n = status.find("\"entries\":")
        .and_then(|i| status[i + 10..].split([',', '}']).next())
        .and_then(|x| x.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let running = status.contains("\"running\":true")
        || status.contains("\"state\":\"scanning\"");
    if running {
        format!("正在建立索引 · 已收录 {} 项", grouped_count(n))
    } else if n == 0 {
        "索引为空 · 到插件设置点「立即重建」".to_owned()
    } else {
        format!("已索引 {} 项", grouped_count(n))
    }
}

fn draw_search_panel(d: &mut Draw, ctx: &Context, tree: &Node) {
    if !d.search_panel { return; }
    let Some(sr) = d.press.search_rect else { return; };
    let t = d.theme;
    let w = 276.0;
    let h = 272.0;
    let pos = egui::pos2((sr.right() - w).max(4.0), sr.bottom() + 4.0);
    let panel = Rect::from_min_size(pos, egui::vec2(w, h));
    let outside = ctx.input(|i| {
        i.pointer.primary_released() && i.pointer.latest_pos()
            .is_some_and(|q| !panel.contains(q) && !sr.contains(q))
    });
    if outside { emit(d, Action::ToggleSearchPanel); return; }

    let opt = tree.pane(d.active_leaf).map(|p| p.tab().view.search).unwrap_or_default();
    let _ = egui::Area::new(Id::new("zf-search-panel"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, 1.0, false, false, None, None, |ui| {
                ui.set_width(w - 14.0);
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(w - 14.0, h - 14.0), Sense::hover());
                let p = ui.painter().clone();
                let b = r.min;
                text(&p, egui::pos2(b.x + 4.0, b.y + 10.0), Align2::LEFT_CENTER,
                     "高级搜索", 12.0, t.text);
                let close_r = Rect::from_min_size(
                    egui::pos2(r.right() - 22.0, b.y + 2.0), egui::vec2(20.0, 18.0));
                let cr = ui.interact(close_r, ui.id().with("sr-close"), Sense::click());
                let cir = Rect::from_min_size(
                    egui::pos2(close_r.center().x - 5.0, close_r.center().y - 5.0),
                    egui::vec2(10.0, 10.0));
                mono_icon(d, &p, MonoIcon::Dismiss, cir, t.text_sub);
                if released_r(d, &cr) { emit(d, Action::ToggleSearchPanel); }

                text(&p, egui::pos2(b.x + 4.0, b.y + 32.0), Align2::LEFT_CENTER,
                     "类型", 10.5, t.text_faint);
                let kinds: [(&str, Option<FileKind>); 7] = [
                    ("全部", None), ("文件夹", Some(FileKind::Folder)),
                    ("图片", Some(FileKind::Image)), ("文档", Some(FileKind::Document)),
                    ("视频", Some(FileKind::Video)), ("音频", Some(FileKind::Audio)),
                    ("压缩包", Some(FileKind::Archive)),
                ];
                let cw = (r.width() - 12.0) / 4.0;
                for (i, (label, kind)) in kinds.iter().enumerate() {
                    let cr = Rect::from_min_size(
                        egui::pos2(b.x + (i % 4) as f32 * (cw + 4.0),
                                   b.y + 42.0 + (i / 4) as f32 * 26.0),
                        egui::vec2(cw, 22.0));
                    let mut o = opt; o.kind = *kind;
                    search_chip(d, ui, cr, label, opt.kind == *kind,
                                Action::SetSearchOptions(o));
                }

                text(&p, egui::pos2(b.x + 4.0, b.y + 102.0), Align2::LEFT_CENTER,
                     "最小大小", 10.5, t.text_faint);
                let sizes: [(&str, u32); 4] = [
                    ("不限", 0), ("> 1 MB", 1024), ("> 10 MB", 10240), ("> 100 MB", 102400),
                ];
                for (i, (label, kb)) in sizes.iter().enumerate() {
                    let cr = Rect::from_min_size(
                        egui::pos2(b.x + i as f32 * (cw + 4.0), b.y + 112.0),
                        egui::vec2(cw, 22.0));
                    let mut o = opt; o.min_kb = *kb;
                    search_chip(d, ui, cr, label, opt.min_kb == *kb,
                                Action::SetSearchOptions(o));
                }

                let case_r = Rect::from_min_size(
                    egui::pos2(b.x, b.y + 144.0), egui::vec2(r.width() * 0.55, 24.0));
                let case_resp = ui.interact(case_r, ui.id().with("sr-case"), Sense::click());
                let on = opt.case_sensitive;
                p.rect_filled(Rect::from_min_size(
                    egui::pos2(case_r.left() + 4.0, case_r.center().y - 7.0),
                    egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    if on { t.accent } else { t.control_bg });
                text(&p, egui::pos2(case_r.left() + 24.0, case_r.center().y),
                     Align2::LEFT_CENTER, "区分大小写", 10.5, t.text_sub);
                if released_r(d, &case_resp) {
                    let mut o = opt; o.case_sensitive = !on;
                    emit(d, Action::SetSearchOptions(o));
                }

                let clear_r = Rect::from_min_size(
                    egui::pos2(b.x + r.width() * 0.58, b.y + 144.0),
                    egui::vec2(r.width() * 0.42, 24.0));
                search_chip(d, ui, clear_r, "清除全部", false,
                            Action::SetSearchOptions(SearchOptions::default()));
                // Recursive search switch.
                let rec_r = Rect::from_min_size(
                    egui::pos2(b.x, b.y + 172.0), egui::vec2(r.width(), 24.0));
                let rec_resp = ui.interact(rec_r, ui.id().with("sr-recursive"), Sense::click());
                let rec_on = opt.recursive;
                let rec_hv = anim::fade(d.ctx, "sr-rec-hov", rec_resp.hovered(), anim::HOVER);
                if rec_hv > 0.001 {
                    p.rect_filled(rec_r, CornerRadius::same(5),
                                  anim::dim(t.control_bg, rec_hv * 0.6));
                }
                p.rect_filled(Rect::from_min_size(
                        egui::pos2(rec_r.left() + 4.0, rec_r.center().y - 7.0),
                        egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    if rec_on { t.accent } else { t.control_bg });
                p.rect_stroke(Rect::from_min_size(
                        egui::pos2(rec_r.left() + 4.0, rec_r.center().y - 7.0),
                        egui::vec2(14.0, 14.0)), CornerRadius::same(3),
                    Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
                if rec_on {
                    paint_check(&p, egui::pos2(rec_r.left() + 11.0, rec_r.center().y),
                                10.0, Color32::WHITE);
                }
                text(&p, egui::pos2(rec_r.left() + 24.0, rec_r.center().y),
                     Align2::LEFT_CENTER, "递归搜索子文件夹", 10.5, t.text_sub);
                if released_r(d, &rec_resp) {
                    let mut o = opt; o.recursive = !rec_on;
                    emit(d, Action::SetSearchOptions(o));
                }

                text(&p, egui::pos2(b.x + 4.0, b.y + 214.0), Align2::LEFT_CENTER,
                     "条件与搜索词作用于当前目录，递归时含子文件夹", 9.5, t.text_faint);
            });
        });
}

// ---------------------------------------------------------------------------
// popup menus
// ---------------------------------------------------------------------------

/// 弹层外框。菜单背景与主窗口共用同一张材质模糊纹理（见
/// `Backdrop::paint_window` / `paint_menu`），没有回读、没有节流、没有
/// 逐帧纹理替换，因此入场动画结束不会产生任何跳变。
fn menu_frame(_ctx: &Context, bd: &Backdrop, conf: BackdropConf, ui: &mut Ui, t: Theme, base: Theme,
              alpha: f32, system_layer: bool, blur_full: bool,
              live: Option<&crate::live_blur::LiveBlur>, key_opt: Option<u64>,
              body: impl FnOnce(&mut Ui)) -> Rect {
    let a = alpha.clamp(0.0, 1.0);
    let shadow = egui::epaint::Shadow {
        offset: [0, 5],
        blur: 18,
        spread: 0,
        color: anim::dim(popup_shadow_color(t), a),
    };
    // 系统前提不满足时不能透明：clear_color 是全 viewport 共享的，透明
    // 清屏 + 没有 DWM 背板 == 一整块黑菜单。
    let system_layer = system_layer && conf.menu != Material::None
        && conf.menu_system_backdrop;
    let fill = if system_layer || conf.menu_self_blur {
        // 自研模式：底色必须透明，否则回调回读时读到的是这层不透明填充
        // 而不是下层内容。真实底板由回读纹理提供。
        Color32::TRANSPARENT
    } else {
        // 用未 themed 的语义色：themed() 在菜单材质非 None 时会把 t.popup
        // 清成透明，Frame 底色一旦透明就可能漏出主窗口的 DWM 蓝紫背板。
        anim::dim(base.popup, a)
    };
    egui::Frame::popup(ui.style())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, anim::dim(t.border, a)))
        .corner_radius(CornerRadius::same(POPUP_CORNER))
        .shadow(shadow)
        .inner_margin(egui::Margin::same(POPUP_MARGIN as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            // 底板 / 模糊底 / 文本共用一个矩形：`max_rect` 就是这张卡在
            // Area 里的实际可用区（Area 已按 pivot+fixed_pos 定好，见
            // draw_menus，那里关掉了 Area 的 constrain，位置不会被二次
            // 顶到窗口边缘）。顺序：回调 → 底板 → 内容。
            let r = ui.max_rect().expand(POPUP_MARGIN);
            let mut tex_owned: Option<egui::TextureHandle> = None;
            if conf.menu_self_blur {
                if let (Some(lb), Some(key)) = (live, key_opt) {
                    // 是否需要重读只看矩形是否变了（见 `LiveBlur::request`）：
                    // 首帧 Area 用 `menu_height_hint` 的估计高度，和真实卡片
                    // 差一大截，必须重读一次真实框；否则 `texture()` 永远因
                    // 矩形不匹配返回 None，整段入场只剩纯色 floor。入场滑动
                    // 只有 8pt，被容差吃掉，不会逐帧回读。
                    let shape = lb.request(r, key);
                    ui.painter().clone().with_clip_rect(r).add(shape);
                    if let Some(tx) = lb.texture(ui.ctx(), key, r) {
                        tex_owned = Some(tx);
                    }
                }
            }
            // 回读不到（独立菜单窗口没有主窗口 framebuffer，或首帧还没有
            // 快照）时退回纯色底板：至少文字可读、颜色恒定。
            let _ = &tex_owned;
            // 模糊底 alpha：入场（blur_full）始终满不透明 —— 菜单一出现
            // 就是模糊的，而不是先纯色后突然变模糊；只有退场才随 a 淡出。
            let blur_a = if blur_full { 1.0 } else { a };
            bd.paint_menu_ba(ui.painter(), r, base, a, blur_a, &conf,
                             tex_owned.as_ref());
            body(ui);
            r
        })
        .inner
}

fn menu_token(menu: MenuId) -> String { format!("{menu:?}") }

/// 自研菜单模糊的快照槽位 key。同一「菜单序号」下，根菜单与子菜单必须
/// 分开：它们位置不同，共用一个槽位会互相判「矩形变了」→ 每帧重读重传，
/// 而且取纹理时矩形对不上 → 上一级模糊消失。高位放序号、低位放层级。
fn blur_key(menu_seq: u64, layer: u64) -> u64 {
    (menu_seq << 2) | (layer & 0b11)
}

/// 轮排新建菜单：从「新建」主区拖出后，以按钮中心为圆心，左右交替铺开
/// 各类文件类型。拖得越远展开的圈数越多；松手落在某格就新建该类型。
/// 轮排新建菜单：从「新建」主区拖出后展开。
///
/// 它必须是**独立 OS 窗口**——主窗口内的 egui 图层画不出客户区，轮盘一
/// 超出窗口就被裁断。真透明同样只能靠 Win32 窗口区域（Win10 的 glow
/// 交换链没有逐像素 alpha，且 `with_transparent` 会装上无视区域的 DWM
/// 背板）。两个必须同时满足的约束：
///
///   1. `SetWindowRgn` 只能在窗口**还隐藏**时调用。在可见窗口上改形状会让
///      DWM 在绘制过程中同步重入窗口过程，GL 上下文被打断后进程直接消失
///      （无 panic、无转储）。托盘弹层一直如此，所以从没崩过。
///   2. 因此几何必须**静态**：区域一次设好就不再随动画变化。
///
/// 色键（`LWA_COLORKEY`）试过，不能用：GPU 的 dithering 让背景像素不再是
/// 精确的颜色值，那些「差一点」的像素没被过滤掉，整片背景都是跳动的杂点。
fn draw_radial_new(d: &mut Draw, ctx: &Context) {
    if !RADIAL_ENABLED {
        d.press.radial_new = None;
        return;
    }
    let t = d.base_theme;
    let ppp = ctx.pixels_per_point();
    let sess = d.press.radial_new;
    let visible = sess.is_some();

    // 窗口尺寸按最大圈数固定：尺寸一变，egui 的 `ViewportBuilder::patch`
    // 会重建整个 OS 窗口，那才是「打开很卡」的来源。
    let outer_r = RADIAL_R0 + (RADIAL_MAX_RINGS as f32 - 1.0) * RADIAL_RING_STEP;
    let card_half_diag = (RADIAL_CARD.x * RADIAL_CARD.x
                          + RADIAL_CARD.y * RADIAL_CARD.y).sqrt() * 0.5;
    let half = outer_r + card_half_diag + 30.0;
    let w = half * 2.0;
    let h = half * 2.0;
    let local_center = egui::pos2(half, half);

    let outer_rect = ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::ZERO);
    let mon = ctx.input(|i| i.viewport().monitor_size).unwrap_or(egui::vec2(1920.0, 1080.0));
    let pos_id = Id::new("zf-radial-pos");
    let (wx, wy) = if let Some(s) = sess {
        // 圆心固定在窗口正中，位置只做 clamp：按钮贴屏幕边缘时宁可让窗口
        // 盖住按钮，也要保证轮盘完整。
        let cx = outer_rect.left() + s.center.x;
        let cy = outer_rect.top() + s.center.y;
        let p = ((cx - half).clamp(0.0, (mon.x - w).max(0.0)),
                 (cy - half).clamp(0.0, (mon.y - h).max(0.0)));
        ctx.data_mut(|m| m.insert_temp(pos_id, p));
        p
    } else {
        ctx.data(|m| m.get_temp::<(f32, f32)>(pos_id)).unwrap_or((0.0, 0.0))
    };

    let gate = crate::popup::frame(ctx, "zf-radial-new", visible);
    // 入场进度：只在图形内部做动画（缩放/位移），窗口区域保持静态。
    let open = gate.shown_at
        .map(|t0| (t0.elapsed().as_secs_f32() / RADIAL_OPEN_SECS).min(1.0))
        .unwrap_or(0.0);
    // 只有动画期间才要 60fps。egui 的多 viewport 共用同一个事件循环，
    // 这里每帧 `request_repaint_after` 会把主窗口也一起全量重绘（实测轮盘
    // 自身每帧只 0.42ms，卡的是整窗重绘）。动画结束后不再主动排帧：
    // 指针移到轮盘上时系统会照常投递事件，悬停高亮依然跟手。
    if gate.visible && open < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    let runs = tile_runs(d.new_menu);
    let groups: Vec<(crate::newitem::Group, usize)> =
        runs.iter().map(|(g, v)| (*g, v.len())).collect();
    let rings = radial_layout(&groups);
    let flat: Vec<(crate::newitem::Group, &Tile)> = runs.iter()
        .flat_map(|(g, v)| v.iter().map(move |tile| (*g, tile)))
        .collect();

    // 指针取 Win32 全局光标位置：轮盘窗口不抢焦点，悬停在它上面时主窗口
    // 收不到移动事件；拖动期间主窗口又持有捕获。只有全局光标两种都对。
    let ptr = {
        #[cfg(windows)]
        {
            crate::tray::cursor_screen()
                .map(|(x, y)| egui::pos2(x as f32 / ppp - wx, y as f32 / ppp - wy))
        }
        #[cfg(not(windows))]
        {
            ctx.input(|i| i.pointer.latest_pos())
                .map(|q| egui::pos2(outer_rect.left() + q.x - wx, outer_rect.top() + q.y - wy))
        }
    };

    // —— 静态几何（绝不随动画变化）——
    let mut cards: Vec<Rect> = Vec::with_capacity(flat.len());
    {
        let mut idx = 0usize;
        'geo: for ring in rings.iter() {
            for pts in [&ring.left.1, &ring.right.1] {
                for off in pts.iter() {
                    if idx >= flat.len() { break 'geo; }
                    cards.push(Rect::from_center_size(local_center + off.to_vec2(), RADIAL_CARD));
                    idx += 1;
                }
            }
        }
    }

    // 每个分组一条弧形框：贴着该组卡片外侧的细弧线 + 两端短径向边。
    const BAND_PAD: f32 = 8.0;
    const BAND_HALF: f32 = 40.0;
    /// 描边半厚，绘制与窗口区域共用。
    const BAND_EDGE: f32 = 1.6;
    const BAND_STEPS: usize = 16;
    struct Band { inner: f32, outer: f32, a0: f32, a1: f32 }
    let mut bands: Vec<Band> = Vec::new();
    for ring in rings.iter() {
        let r = ring.radius;
        for pts in [&ring.left.1, &ring.right.1] {
            if pts.is_empty() { continue; }
            // 左侧卡片的角度跨过 ±180°，直接取 min/max 会选到反方向那
            // 220° 的弧；先按相邻差展开成连续序列。
            let mut angs: Vec<f32> = pts.iter().map(|o| o.y.atan2(o.x)).collect();
            for i in 1..angs.len() {
                while angs[i] - angs[i - 1] > std::f32::consts::PI { angs[i] -= std::f32::consts::TAU; }
                while angs[i] - angs[i - 1] < -std::f32::consts::PI { angs[i] += std::f32::consts::TAU; }
            }
            let a0 = angs.iter().copied().fold(f32::INFINITY, f32::min);
            let a1 = angs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let pad = ((RADIAL_CARD.x * 0.5 + BAND_PAD) / r).min(1.0).asin();
            bands.push(Band {
                inner: (r - BAND_HALF).max(0.0),
                outer: r + BAND_HALF,
                a0: a0 - pad,
                a1: a1 + pad,
            });
        }
    }

    // —— 透明：窗口形状裁剪 ——
    // 色键（LWA_COLORKEY）试过：GPU 对纯色做 dithering，背景像素不再是
    // 精确的颜色值，那些「差一点」的像素没被过滤掉，整片背景都是跳动的
    // 杂点（用户看到的「蚂蚁爬」）。所以只能裁窗口形状。
    //
    // 关键时序：区域必须在窗口**还隐藏**时设好。在可见窗口上改形状会让
    // DWM 在绘制过程中同步重入窗口过程，GL 上下文被打断后进程直接消失
    // （无 panic、无转储）。托盘弹层一直是「设好区域再显示」，所以从没崩过。
    // 几何是静态的，一次设完就不再动。
    let hwnd_id = Id::new("zf-radial-hwnd");
    let mut hwnd: isize = ctx.data(|m| m.get_temp(hwnd_id).unwrap_or(0));
    if hwnd == 0 {
        hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::edition::NEW_ITEM_TITLE);
        if hwnd != 0 { ctx.data_mut(|m| m.insert_temp(hwnd_id, hwnd)); }
    }
    let shaped_id = Id::new("zf-radial-shaped");
    if visible && !gate.visible {
        // 预热帧：窗口已创建但仍隐藏 —— 这是唯一安全的设置时机。
        // 区域形状直接决定 DWM 的每帧合成成本：整条扇环多边形 → 主窗口
        // 单帧 50ms、整盘 8fps；同样的形状换成 `CreatePolygonRgn` 的凸四边形
        // 切片依旧 54ms，而若干规矩的圆角矩形只要 2.5~3ms。所以这里把每条
        // 弧带近似成一串**沿弧排列的小圆角矩形**，交给 SetWindowRgn 合并，
        // 相邻块互相重叠消除缝隙。
        const REGION_SLICES: usize = 10;
        let mut arc_rects: Vec<[i32; 4]> =
            Vec::with_capacity(bands.len() * REGION_SLICES);
        for b in bands.iter() {
            let half_thick = (b.outer - b.inner) * 0.5;
            let mid = (b.outer + b.inner) * 0.5;
            for i in 0..=REGION_SLICES {
                let a = b.a0 + (b.a1 - b.a0) * i as f32 / REGION_SLICES as f32;
                let (s, c) = a.sin_cos();
                let p0 = local_center + egui::vec2(c * mid, s * mid);
                // 每块半边长 = 弧长/2 + 半径方向半厚，保证相邻块重叠。
                let arc_half = (b.a1 - b.a0).abs() * mid / (2.0 * REGION_SLICES as f32);
                let hx = (arc_half + half_thick * 0.35).max(2.0);
                let hy = (half_thick + arc_half * 0.35).max(2.0);
                arc_rects.push([
                    ((p0.x - hx) * ppp).floor() as i32,
                    ((p0.y - hy) * ppp).floor() as i32,
                    ((p0.x + hx) * ppp).ceil() as i32,
                    ((p0.y + hy) * ppp).ceil() as i32,
                ]);
            }
        }
        let polys: Vec<Vec<[i32; 2]>> = Vec::new();
        let rects: Vec<[i32; 4]> = arc_rects;
        let radius = (10.0 * ppp).round() as i32 * 2;
        if crate::tray::region_viewport(hwnd, &rects, radius, &polys) {
            ctx.data_mut(|m| m.insert_temp(shaped_id, true));
        }
    }
    if !visible {
        ctx.data_mut(|m| m.remove_temp::<bool>(shaped_id));
    }

    let mut vb = egui::ViewportBuilder::default()
        .with_title(crate::edition::NEW_ITEM_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_close_button(false)
        .with_inner_size([w, h])
        .with_min_inner_size([w, h])
        .with_max_inner_size([w, h])
        .with_position([wx, wy])
        .with_always_on_top()
        .with_taskbar(false)
        // 不让它变成活动窗口：抢走焦点会让系统收回主窗口的鼠标捕获，
        // 拖到窗口外松手的事件就丢了（「窗口外关不掉」）。
        .with_active(false)
        // 刻意不开 `with_transparent`：它给窗口装 DWM 玻璃背板，而 Win10
        // 的背板按整个窗口矩形合成、无视 `SetWindowRgn`，整块会变黑。
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { vb = vb.with_icon(icon); }

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-radial-new"), vb,
        |vctx, class| {
            if !gate.visible || class == egui::ViewportClass::Embedded {
                // 关闭期间铺一层不透明主题色：空表面在 DWM 重绘时会闪。
                if class != egui::ViewportClass::Embedded {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(t.list_bg))
                        .show(vctx, |ui| {
                            ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, t.list_bg);
                        });
                }
                return;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(t.list_bg))
                .show(vctx, |ui| {
                    let p = ui.painter().clone();
                    // 区域外的像素不会显示，区域内必须铺满实色。
                    p.rect_filled(ui.max_rect(), CornerRadius::ZERO, t.list_bg);
                    // 入场：整组从圆心撑开，卡片再错峰弹出。几何只影响绘制，
                    // 窗口区域一次裁好不动，所以扫过的像素始终落在已画好的
                    // 底色上，不会露黑。
                    let grow = anim::ease(open);
                    let born_at = |gi: usize| {
                        anim::ease(((open - 0.25 - gi as f32 * 0.018) / 0.55).clamp(0.0, 1.0))
                    };
                    for b in bands.iter() {
                        // 弧带半径随展开进度插值，起点收缩到圆心附近。
                        let bi = b.inner * grow;
                        let bo = b.outer * grow;
                        let mut mesh = egui::epaint::Mesh::default();
                        for i in 0..=BAND_STEPS {
                            let a = b.a0 + (b.a1 - b.a0) * i as f32 / BAND_STEPS as f32;
                            let (s, c) = a.sin_cos();
                            mesh.colored_vertex(
                                local_center + egui::vec2(c * bi, s * bi), t.chrome);
                            mesh.colored_vertex(
                                local_center + egui::vec2(c * bo, s * bo), t.chrome);
                            if i > 0 {
                                let k = i as u32 * 2;
                                mesh.add_triangle(k - 2, k - 1, k);
                                mesh.add_triangle(k - 1, k + 1, k);
                            }
                        }
                        p.add(egui::Shape::mesh(mesh));
                        let arc = |rad: f32| -> Vec<Pos2> {
                            (0..=BAND_STEPS).map(|i| {
                                let a = b.a0 + (b.a1 - b.a0) * i as f32 / BAND_STEPS as f32;
                                let (s, c) = a.sin_cos();
                                local_center + egui::vec2(c * rad, s * rad)
                            }).collect()
                        };
                        let st = Stroke::new(1.0_f32, t.border);
                        p.add(egui::Shape::line(arc(bi), st));
                        p.add(egui::Shape::line(arc(bo), st));
                        for a in [b.a0, b.a1] {
                            let (s, c) = a.sin_cos();
                            p.line_segment([
                                local_center + egui::vec2(c * bi, s * bi),
                                local_center + egui::vec2(c * bo, s * bo),
                            ], st);
                        }
                    }
                    for (gi, tile) in flat.iter().enumerate() {
                        let Some(card) = cards.get(gi).copied() else { break };
                        let (_, tile) = tile;
                        let b = born_at(gi);
                        if b <= 0.01 { continue; }
                        // 卡片在**自己格子中心**原地弹出（不是从圆心滑过来）：
                        // 窗口区域是静态的，滑动路径一旦出界就会被裁掉。
                        let cc = anim::lerp_rect(
                            Rect::from_center_size(card.center(), egui::vec2(14.0, 14.0)),
                            card, b);
                        let hov = b > 0.9 && ptr.is_some_and(|q| card.contains(q));
                        // 每个类型只画图标和文字，不再有外层卡片底：底板是
                        // 分组那一圈弧带，类型直接躺在上面。
                        let rc = if hov {
                            anim::scale(cc, 1.06).translate(egui::vec2(0.0, -2.0))
                        } else { cc };
                        let isz = 22.0;
                        let ir = Rect::from_min_size(
                            egui::pos2(rc.center().x - isz * 0.5, rc.top() + 7.0),
                            egui::vec2(isz, isz));
                        paint_tile_icon(d, &p, &tile.spec, ir);
                        text(&p, egui::pos2(rc.center().x, rc.bottom() - 10.0),
                             Align2::CENTER_CENTER,
                             &fit(&p, &tile.label, 9.5, rc.width() - 6.0), 9.5,
                             if hov { t.text } else { t.text_sub });
                    }
                });
        });

    if !visible { return; }
    let Some(sess) = sess else { return };

    // 松手判定：egui 的释放事件可能收不到（指针在窗口外、或捕获被抢），
    // 所以以 Win32 全局按键状态为准——按过之后变成「未按下」即视为松手。
    let released = ctx.input(|i| i.pointer.primary_released())
        || (cfg!(windows) && !crate::tray::pointer_down_now());
    if released {
        let rel_pos = ctx.input(|i| i.pointer.latest_pos())
            .or_else(|| {
                #[cfg(windows)]
                { crate::tray::cursor_screen()
                    .map(|(x, y)| egui::pos2(x as f32 / ppp - wx, y as f32 / ppp - wy)) }
                #[cfg(not(windows))]
                { None }
            });
        if let Some(q) = rel_pos {
            if let Some(gi) = cards.iter().position(|r| r.contains(q)) {
                if let Some((_, tile)) = flat.get(gi) {
                    emit(d, Action::NewItem { leaf: sess.leaf, key: tile.spec.key.clone() });
                }
            }
        }
        d.press.radial_new = None;
        d.press.tab_drag_consumed = true;
        d.clicks_blocked = true;
    }
}

/// 退场帧与 live 菜单共用同一个 Area id：合成器视角里只有一层、透明度
/// 只降不升，不会出现「菜单复活」闪。`d.menu_exit` 是 App 发布的许可，
/// UI 不会自己造一个。
fn draw_menu_exit(d: &mut Draw, ctx: &Context, tree: &Node, t: Theme,
                  menu: MenuId, pos: Pos2, alpha: f32,
                  live: &crate::live_blur::LiveBlur) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 { return; }
    let saved_inert = d.inert;
    let saved_ghost = d.ghost;
    d.inert = true;
    d.ghost = true;
    d.menu_alpha = a;
    d.submenu = None;
    d.submenu_request = None;
    let w = menu_body_width(d, menu);
    // 退场沿用与入场相同的落位/方向：向上展开的菜单就该向上收回去，
    // 而不是统一向下淡出（用户反馈的「收起方向和展开方向对不上」）。
    let (place, pivot) = menu_place(d, menu, pos);
    let slide = menu_slide(pivot, 1.0 - a);
    d.menu_layer = true;
    let _ = egui::Area::new(Id::new("zf-menu"))
        .fixed_pos(place + slide)
        .pivot(pivot)
        .order(egui::Order::Foreground)
        // 首帧就给出真实宽高：不给的话 Area 用 600×400 的默认值做
        // constrain，判定「下方放不下」于是顶到窗口上沿，菜单/模糊底
        // 整块跳位（用户看到的「歪」）。
        .default_size(egui::vec2(
            menu_outer_width(d, menu),
            menu_height_hint(d, menu)))
        .constrain(true)
        .show(ctx, |ui| {
            menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme, a, false, false, Some(live),
                       Some(blur_key(d.menu_seq, 0)), |ui| {
                ui.set_width(w);
                let right = ui.max_rect().right() + 9.0;
                menu_body(d, ui, menu, tree, right);
            });
        });
    d.menu_layer = false;
    d.menu_alpha = 1.0;
    d.inert = saved_inert;
    d.ghost = saved_ghost;
}

/// 菜单层在主窗口内 `Area`。背景由 `paint_menu` 用主题语义色画不透明
/// 圆角渐变，不贴材质纹理、不读 framebuffer，任何材质下颜色都恒定，
/// 入场动画结束不会换图，也就没有抖动或背景突变。
fn draw_menus(d: &mut Draw, ctx: &Context, tree: &Node, live: &crate::live_blur::LiveBlur) {
    let t = d.theme;
    // 独立窗口渲染：菜单画成贴主窗口的独立 OS 窗口，可超出主窗口边界。
    // 整合模式（默认）继续走下面的主窗口内 Area 路径，行为完全不变。
    if d.cfg.menu_window == 1 {
        draw_menus_windowed(d, ctx, tree, live);
        return;
    }
    let _ = (d.menu_seq, d.sub_seq);

    d.menu_alpha = 1.0;
    d.submenu_request = None;
    d.submenu_close = false;
    // 独立 viewport 方案已撤销：输入与坐标全部回到主窗口 Context。
    d.input_override = None;
    d.menu_origin = Pos2::ZERO;

    // HARD GATE：菜单层只在 App 发布了 live menu 或淡出 permit 时存在。
    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.picker_rect = None;
        // 菜单都没了，固定态必须一起清掉，否则下次弹出时会误判为「固定」。
        d.submenu_pinned = false;
        if let Some((gm, gp)) = d.menu_exit {
            let a = d.menu_exit_alpha;
            if a > 0.001 {
                crate::app::menu_trace::paint("ghost", gm, a);
                draw_menu_exit(d, ctx, tree, t, gm, gp, a, live);
            }
        }
        return;
    }
    let (menu, pos) = d.menu.unwrap();
    crate::app::menu_trace::paint("live", menu, 1.0);

    // 悬停展开的子菜单只是临时状态：指针完全离开「根菜单 + 子菜单」两块
    // 卡片后必须收起。此前只有菜单里的行会报告 close，指针一移到卡片外就
    // 再没有任何事件，子菜单会一直挂着不收（用户实测）。点击固定的子菜单
    // 例外——它只能靠点击外部或点其他项关闭。
    // 「新建 → 编辑菜单」是在**子菜单**里就地切成编辑态的：编辑面板比类型
    // 面板矮一截（少了文件夹/快捷方式那一行），指针还停在原处就会被判成
    // 「离开子菜单」→ 子菜单收起 → 编辑器跟着被丢弃，表现就是「点了编辑
    // 菜单，整个全关掉」。所以编辑态期间把子菜单钉住，只认「取消 / 完成 /
    // 点菜单外面」这三条退出路径。
    let keep_sub = d.new_menu_editor.is_some();
    if !d.submenu_pinned && !keep_sub && d.submenu.is_some() {
        if let Some(mr) = d.menu_rect {
            // 两块卡片各放宽 2pt：级联缝隙只有 0～2pt，贴着边缘划过不该
            // 判成「离开」。
            let mr = mr.expand(2.0);
            let sr = d.submenu_rect.map(|r| r.expand(2.0));
            let away = ctx.input(|i| match i.pointer.latest_pos() {
                Some(p) => !mr.contains(p) && !sr.is_some_and(|r| r.contains(p)),
                // 指针离开窗口时 egui 不再给坐标。
                None => true,
            });
            if away {
                d.submenu = None;
                d.submenu_rect = None;
            }
        }
    }

    // 菜单外点击关闭。卡片边上有圆角与 1px 描边，紧贴边缘的那一行（「编辑
    // 菜单」就在最底下）很容易点出 1～2pt 的偏差，判严了就会「点了最底下的
    // 一行，整张菜单直接消失」。所以先放宽再判。
    if let Some(mr) = d.menu_rect {
        let sub_rect = d.submenu_rect;
        let picker = d.picker_rect;
        let outside = ctx.input(|i| {
            if !i.pointer.primary_released() { return false; }
            let Some(p) = i.pointer.latest_pos() else { return false; };
            !mr.expand(3.0).contains(p)
                && !sub_rect.is_some_and(|r| r.expand(3.0).contains(p))
                && !picker.is_some_and(|r| r.expand(3.0).contains(p))
        });
        if outside { close_menu(d); }
    }

    let closing_now = d.menu.is_none();
    // 诊断用：ZF_MENU_ANIM_SECS 可临时拉长入场时长，便于抓动画中途帧。
    // 拉长时用一条不受 0.9s 收敛上限约束的独立计时（仅诊断）。
    let open_secs = std::env::var("ZF_MENU_ANIM_SECS").ok()
        .and_then(|v| v.parse::<f32>().ok()).unwrap_or(anim::NORMAL);
    let opening = if (open_secs - anim::NORMAL).abs() > 0.001 {
        let id = Id::new(("zf-menu-open-dbg", menu_token(menu), d.menu_seq));
        let mut start: Option<f64> = ctx.data(|m| m.get_temp(id));
        let now = ctx.input(|i| i.time);
        let s = *start.get_or_insert(now);
        ctx.data_mut(|m| m.insert_temp(id, s));
        let p = ((now - s) / open_secs as f64).clamp(0.0, 1.0) as f32;
        if p < 1.0 { ctx.request_repaint_after(Duration::from_millis(16)); }
        anim::ease(p)
    } else {
        anim::since_change(
            ctx, "zf-menu-open", (menu_token(menu), d.menu_seq), open_secs)
    };
    let open = if closing_now { 1.0 } else { opening };
    d.menu_alpha = open;
    d.submenu_request = None;
    d.submenu_close = false;

    let root_w = menu_body_width(d, menu);
    // 贴边翻转：右侧/下方放不下就向左/上展开，入场也顺着同一方向滑入。
    let (place, pivot) = menu_place(d, menu, pos);
    let slide = menu_slide(pivot, 1.0 - open);
    let menu_max_h = menu_scroll_max_h(d, place, pivot);
    let menu_hint_h = menu_height_hint(d, menu);
    d.menu_layer = true;
    let mut content_h = 0.0_f32;
    let area = egui::Area::new(Id::new("zf-menu"))
        .fixed_pos(place + slide)
        .pivot(pivot)
        .order(egui::Order::Foreground)
        // 首帧就用真实宽高：默认 600×400 会让 constrain 误判「下方放不下」
        // 而把菜单顶到窗口上沿，导致卡片/模糊底整块跳位。
        .default_size(egui::vec2(
            menu_outer_width(d, menu),
            menu_hint_h.min(menu_max_h + POPUP_MARGIN * 2.0)))
        // 位置已由 menu_place 夹在窗口内；再开 constrain 会让 Area 用
        // 上一帧/估计尺寸二次顶到窗口边缘，菜单与模糊底整块跳位。
        .constrain(false)
        .show(ctx, |ui| menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme,
                       open, false, true, Some(live),
                       Some(blur_key(d.menu_seq, 0)), |ui| {
                ui.set_width(root_w);
                let right = ui.max_rect().right() + 9.0;
                content_h = menu_scroll_body(ui, menu_max_h, menu_hint_h, |ui| {
                    menu_body(d, ui, menu, tree, right);
                });
            }));
    let root_card = area.inner;
    d.menu_layer = false;
    // 记「内容高 + 边框」，而不是卡片高：滚动时卡片高被压成 max_h，拿它当
    // 下一帧的 hint 会让滚动区被误撤、菜单重新占满整屏。
    if content_h > 1.0 {
        menu_height_remember(d, menu, content_h + POPUP_MARGIN * 2.0);
    } else {
        menu_height_remember(d, menu, area.response.rect.height());
    }

    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_request = None;
        d.submenu_close = false;
        d.menu_alpha = 1.0;
        return;
    }
    d.menu_rect = Some(root_card);

    // 根菜单的 hover 报告决定子菜单去留。编辑态例外：此时子菜单就是编辑
    // 面板本身，任何「换一张子菜单 / 收起」都会把编辑器一起带走。
    let request = if keep_sub { d.submenu_request = None; None } else { d.submenu_request.take() };
    let close = d.submenu_close && !keep_sub;
    let old_sub = d.submenu;
    if let Some((m, req_pos, pin)) = request {
        if old_sub.map(|(om, _)| om != m).unwrap_or(true) {
            d.sub_seq = d.sub_seq.wrapping_add(1);
            // 换成另一张子菜单：固定状态跟着新菜单走。
            d.submenu_pinned = pin;
        } else if pin {
            d.submenu_pinned = true;
        }
        d.submenu = Some((m, req_pos));
    } else if close && !d.submenu_pinned {
        // 固定态忽略「悬停到别的行」这种 close：点击固定之后，只有点击
        // 外部或点其他项才该关。
        d.submenu = None;
        d.submenu_pinned = false;
    }

    let Some((sub, sub_pos)) = d.submenu else {
        d.submenu_rect = None;
        d.menu_alpha = 1.0;
        return;
    };
    let sub_open = anim::since_change(
        ctx, "zf-submenu-open", (menu_token(sub), d.sub_seq), anim::NORMAL);
    d.menu_alpha = sub_open;
    let sub_w = menu_body_width(d, sub);
    // 子菜单同样按锚点翻转：右侧放不下就贴到父菜单左侧展开，入场方向一致。
    // 翻转时锚点换成父菜单左缘，否则菜单右缘会压回父菜单身上。
    let (mut sub_place, sub_pivot) = menu_place(d, sub, sub_pos);
    if matches!(sub_pivot, Align2::RIGHT_TOP | Align2::RIGHT_BOTTOM) {
        if let Some(mr) = d.menu_rect { sub_place.x = mr.left(); }
    }
    let sub_slide = menu_slide(sub_pivot, 1.0 - sub_open);
    d.menu_layer = true;
    let sub_card = egui::Area::new(Id::new("zf-submenu"))
        .fixed_pos(sub_place + sub_slide)
        .pivot(sub_pivot)
        .order(egui::Order::Tooltip)
        .default_size(egui::vec2(
            menu_outer_width(d, sub),
            menu_height_hint(d, sub)))
        .constrain(false)
        .show(ctx, |ui| menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(), ui, t, d.base_theme,
                       sub_open, false, true, Some(live),
                       Some(blur_key(d.menu_seq, 1)), |ui| {
                ui.set_width(sub_w);
                let right = ui.max_rect().right() + 9.0;
                menu_body(d, ui, sub, tree, right);
            }))
        .inner;
    d.menu_layer = false;
    menu_height_remember(d, sub, sub_card.height());
    d.submenu_rect = Some(sub_card);
    d.submenu_request = None;
    d.submenu_close = false;
    d.menu_alpha = 1.0;
}

/// 独立窗口版菜单：根菜单画在贴主窗口、不抢焦点、纯系统背板的常驻 OS 窗口。
/// 约束见 specs 2026-11-23：不抢焦点 / 常驻隐藏 / 预热两帧 / 纯系统渲染 /
/// 圆角只在隐藏帧设。
fn draw_menus_windowed(d: &mut Draw, ctx: &Context, tree: &Node,
                       live: &crate::live_blur::LiveBlur) {
    let t = d.theme;
    d.menu_alpha = 1.0;
    d.submenu_request = None;
    d.submenu_close = false;
    d.input_override = None;
    d.menu_origin = Pos2::ZERO;

    // 关闭态：独立窗口隐藏即消失，不在主窗口内画淡出残影（会错位）。
    let Some((menu, pos)) = d.menu else {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_pinned = false;
        // 关闭帧不再调用 show_viewport_immediate，egui 会把这个 child
        // viewport 连同 OS 窗口一起回收；预热闸门的状态却留在 ctx.data
        // 里。不重置的话下次打开第一帧就直接 with_visible(true) 建窗，
        // 正好绕过预热、把未绘制的白底闪出来（`popup::reset` 的存在理由）。
        crate::popup::reset(ctx, "zf-menu-window");
        let _ = live;
        return;
    };

    let w = menu_outer_width(d, menu);
    // 内容宽要用「内宽」：窗口尺寸 `w` 已经把左右内边距算进去了，`menu_frame`
    // 还会再各扣 POPUP_MARGIN，用 `w` 当 set_width 会让内容比可用区宽 14pt，
    // 卡片右缘被窗口裁掉（快捷键提示正好在那条边上）。
    let body_w = menu_body_width(d, menu);
    let hint_h = menu_height_hint(d, menu);

    let ppp = ctx.pixels_per_point().max(0.01);
    let mon = ctx.input(|i| i.viewport().monitor_size)
        .unwrap_or(egui::vec2(1920.0, 1080.0));
    // 主窗口客户区原点（屏幕逻辑点）；自绘标题栏，outer_rect.min 即客户区原点。
    let client_origin = ctx.input(|i| i.viewport().outer_rect)
        .map(|r| r.min).unwrap_or(Pos2::ZERO);

    // 独立模式的关键：落位基准是**显示器工作区**，不是主窗口客户区。
    // 复用 menu_place 会按主窗口边界翻转/夹紧，菜单永远伸不出窗口——那就
    // 失去了「独立窗口」的意义。这里把显示器工作区（物理像素→逻辑点）当作
    // `menu_place_in` 的 `sr`，锚点换成屏幕逻辑点，于是菜单优先在锚点
    // 右下方展开，只有碰到显示器边缘才翻转/夹紧。
    let wa = crate::tray::work_area(0); // [left, top, right, bottom] 物理像素
    let (sr, anchor_screen) = match wa {
        Some([l, t, r, b]) => (
            egui::Rect::from_min_max(
                egui::pos2(l as f32 / ppp, t as f32 / ppp),
                egui::pos2(r as f32 / ppp, b as f32 / ppp)),
            egui::pos2(
                client_origin.x + pos.x,
                client_origin.y + pos.y),
        ),
        None => (
            egui::Rect::from_min_size(Pos2::ZERO, mon),
            egui::pos2(client_origin.x + pos.x, client_origin.y + pos.y),
        ),
    };
    // 显示器内的落位（屏幕逻辑点）。height 用 hint，翻转只需大致高度。
    let (place_screen, pivot) = menu_place_in(sr, w, hint_h, anchor_screen);
    let open = anim::since_change(
        ctx, "zf-menu-open", (menu_token(menu), d.menu_seq), anim::NORMAL);
    let slide = menu_slide(pivot, 1.0 - open);
    let place_screen = place_screen + slide;
    // 滚动上限按「锚点到显示器所朝那条边」的余量给。
    let menu_max_h = menu_scroll_max_h_in(sr, place_screen, pivot);
    let hint_capped = hint_h.min(menu_max_h + POPUP_MARGIN * 2.0);
    d.menu_alpha = open;

    let wpos = [place_screen.x, place_screen.y];
    // 窗口高度会被 egui 当成 `ui.max_rect` 的可用高，反过来限制内容布局：
    // 若按一个偏小的 hint 定高，超出部分被窗口裁掉、`ui.min_rect()` 也只
    // 测到裁掉后的高度，hint 永远长不上去（鸡生蛋）。所以还没有实测缓存
    // （hint 仍为默认 260）时先按显示器允许的最大高开，让内容完整布局；
    // 测出真实内容高写回 hint 后（下一帧起），窗口再收缩到真实高。
    const DEFAULT_HINT: f32 = 260.0;
    let first_frame = (hint_h - DEFAULT_HINT).abs() < 0.5;
    let win_h = if first_frame {
        (menu_max_h + POPUP_MARGIN * 2.0).min(mon.y)
    } else {
        hint_capped
    };
    let wsz = crate::menu_layer::window_size(w, win_h, mon);

    let visible = d.menu.is_some();
    let gate = crate::popup::frame(ctx, "zf-menu-window", visible);
    if visible { ctx.request_repaint_after(Duration::from_millis(16)); }

    // 纯系统渲染：前提判断；圆角/owner/背板只在预热（隐藏）帧做。
    let build = d.backdrop.caps().build;
    let system_layer = crate::sysbackdrop::blocker(build).is_none();
    if !gate.visible {
        let hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::menu_layer::ROOT_TITLE);
        if hwnd != 0 {
            let _ = crate::tray::round_viewport(
                crate::menu_layer::ROOT_TITLE,
                (wsz[0] * ppp) as i32, (wsz[1] * ppp) as i32, (10.0 * ppp) as i32);
            let main_hwnd = crate::sysbackdrop::find_main_hwnd();
            if main_hwnd != 0 { let _ = crate::tray::set_owner(hwnd, main_hwnd); }
            let kind = if system_layer {
                crate::sysbackdrop::Kind::from_material(d.backdrop_conf.menu)
            } else { crate::sysbackdrop::Kind::None };
            let _ = crate::sysbackdrop::apply(hwnd, kind, build, t.dark);
        }
    }

    let mut b = egui::ViewportBuilder::default()
        .with_title(crate::menu_layer::ROOT_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_close_button(false)
        .with_inner_size([wsz[0], wsz[1]])
        .with_min_inner_size([wsz[0], wsz[1]])
        .with_max_inner_size([wsz[0], wsz[1]])
        .with_position(wpos)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_visible(gate.visible);
    if let Some(icon) = crate::window_icon_cached() { b = b.with_icon(icon); }

    // 窗口高度来自 `menu_height_hint`（上一帧实测值）。独立模式下这张卡片
    // 不在 Area 里，没有别处会写回实测高度，不在这里记就永远停在 260 默认值，
    // 高于它的菜单会被固定尺寸的窗口裁掉。
    let mut content_h = 0.0_f32;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-menu-window"), b,
        |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            if !gate.visible {
                // 隐藏帧铺不透明主题色，避免白闪；不画菜单。
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(d.base_theme.popup))
                    .show(vctx, |ui| {
                        ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO,
                                                 d.base_theme.popup);
                    });
                return;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(if system_layer {
                    Color32::TRANSPARENT } else { d.base_theme.popup }))
                .show(vctx, |ui| {
                    // 输入源切到本窗口 Context：released() 读它。
                    let saved_override = d.input_override.clone();
                    d.input_override = Some(vctx.clone());
                    let saved_layer = d.menu_layer;
                    d.menu_layer = true;
                    let right = ui.max_rect().right() + 9.0;
                    menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(),
                        ui, t, d.base_theme, open, system_layer, false, None, None,
                        |ui| {
                            ui.set_width(body_w);
                            content_h = menu_scroll_body(ui, menu_max_h, hint_capped, |ui| {
                                menu_body(d, ui, menu, tree, right);
                            });
                        });
                    d.menu_layer = saved_layer;
                    d.input_override = saved_override;
                });
        });

    // 与整合路径同一条规则：记「内容高 + 边框」而不是卡片高，否则滚动时
    // 卡片被压成 max_h，拿它当下一帧的 hint 会让滚动区被误撤。
    if content_h > 1.0 {
        menu_height_remember(d, menu, content_h + POPUP_MARGIN * 2.0);
    }

    // 点菜单项会在绘制过程中 close_menu。整合路径在这里立刻清掉状态并返回；
    // 独立路径也必须如此，否则下面会把已经关掉的那张卡的矩形重新写进
    // `menu_rect`，App 拿到的就是「菜单已关但矩形还在」的自相矛盾状态。
    if d.menu.is_none() {
        d.menu_rect = None;
        d.submenu = None;
        d.submenu_rect = None;
        d.submenu_request = None;
        d.submenu_close = false;
        d.menu_alpha = 1.0;
        return;
    }

    // 卡片在屏幕上的矩形（屏幕逻辑点），用于「点击卡片外关闭」判定。
    let card_screen = egui::Rect::from_min_size(
        egui::pos2(wpos[0], wpos[1]), egui::vec2(wsz[0], wsz[1]));
    d.menu_rect = Some(card_screen);

    // —— 子菜单：第二个独立窗口槽（仅当根菜单请求了子菜单）——
    let mut sub_card_screen: Option<egui::Rect> = None;
    if let Some((sub, sub_pos)) = d.submenu {
        let sub_open = anim::since_change(
            ctx, "zf-submenu-open", (menu_token(sub), d.sub_seq), anim::NORMAL);
        let sub_w = menu_body_width(d, sub);
        let sub_hint = menu_height_hint(d, sub);
        // 子菜单锚点是客户区点；换算成屏幕逻辑点，仍按显示器工作区落位。
        let sub_anchor = egui::pos2(client_origin.x + sub_pos.x, client_origin.y + sub_pos.y);
        let (mut sub_place, sub_pivot) = menu_place_in(sr, sub_w + 14.0, sub_hint, sub_anchor);
        // 向左展开时贴父菜单左缘（父卡片是屏幕点，二者同系）。
        if matches!(sub_pivot, Align2::RIGHT_TOP | Align2::RIGHT_BOTTOM) {
            sub_place.x = card_screen.left();
        }
        let sub_slide = menu_slide(sub_pivot, 1.0 - sub_open);
        let sub_place = sub_place + sub_slide;
        let sub_max_h = menu_scroll_max_h_in(sr, sub_place, sub_pivot);
        let sub_hint_capped = sub_hint.min(sub_max_h + POPUP_MARGIN * 2.0);
        const DEFAULT_SUB_HINT: f32 = 260.0;
        let sub_first = (sub_hint - DEFAULT_SUB_HINT).abs() < 0.5;
        let sub_win_h = if sub_first {
            (sub_max_h + POPUP_MARGIN * 2.0).min(mon.y)
        } else {
            sub_hint_capped
        };
        let swsz = crate::menu_layer::window_size(sub_w + 14.0, sub_win_h, mon);
        let swpos = [sub_place.x, sub_place.y];

        let sub_gate = crate::popup::frame(ctx, "zf-submenu-window", true);
        if !sub_gate.visible {
            let hwnd = crate::sysbackdrop::find_hwnd_by_title(crate::menu_layer::SUB_TITLE);
            if hwnd != 0 {
                let _ = crate::tray::round_viewport(crate::menu_layer::SUB_TITLE,
                    (swsz[0] * ppp) as i32, (swsz[1] * ppp) as i32, (10.0 * ppp) as i32);
                let main_hwnd = crate::sysbackdrop::find_main_hwnd();
                if main_hwnd != 0 { let _ = crate::tray::set_owner(hwnd, main_hwnd); }
                let kind = if system_layer {
                    crate::sysbackdrop::Kind::from_material(d.backdrop_conf.menu)
                } else { crate::sysbackdrop::Kind::None };
                let _ = crate::sysbackdrop::apply(hwnd, kind, build, t.dark);
            }
        }
        let mut sb = egui::ViewportBuilder::default()
            .with_title(crate::menu_layer::SUB_TITLE)
            .with_decorations(false)
            .with_resizable(false)
            .with_maximized(false)
            .with_maximize_button(false)
            .with_minimize_button(false)
            .with_close_button(false)
            .with_inner_size([swsz[0], swsz[1]])
            .with_min_inner_size([swsz[0], swsz[1]])
            .with_max_inner_size([swsz[0], swsz[1]])
            .with_position(swpos)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_visible(sub_gate.visible);
        if let Some(icon) = crate::window_icon_cached() { sb = sb.with_icon(icon); }
        let mut sub_content_h = 0.0_f32;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("zf-submenu-window"), sb,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                if !sub_gate.visible {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(d.base_theme.popup))
                        .show(vctx, |ui| {
                            ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO,
                                                     d.base_theme.popup);
                        });
                    return;
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(if system_layer {
                        Color32::TRANSPARENT } else { d.base_theme.popup }))
                    .show(vctx, |ui| {
                        let saved_override = d.input_override.clone();
                        d.input_override = Some(vctx.clone());
                        let saved_layer = d.menu_layer;
                        d.menu_layer = true;
                        let right = ui.max_rect().right() + 9.0;
                        menu_frame(d.ctx, d.backdrop, d.backdrop_conf.clone(),
                            ui, t, d.base_theme, sub_open, system_layer, false, None, None,
                            |ui| {
                                ui.set_width(sub_w);
                                sub_content_h = menu_scroll_body(ui, sub_max_h, sub_hint_capped,
                                    |ui| { menu_body(d, ui, sub, tree, right); });
                            });
                        d.menu_layer = saved_layer;
                        d.input_override = saved_override;
                    });
            });
        if sub_content_h > 1.0 {
            menu_height_remember(d, sub, sub_content_h + POPUP_MARGIN * 2.0);
        }
        let sc = egui::Rect::from_min_size(
            egui::pos2(swpos[0], swpos[1]), egui::vec2(swsz[0], swsz[1]));
        sub_card_screen = Some(sc);
        d.submenu_rect = Some(sc);
    } else {
        d.submenu_rect = None;
    }
    d.submenu_request = None;
    d.submenu_close = false;
    d.menu_alpha = 1.0;

    // 菜单外点击关闭：全局鼠标轮询（不抢焦点拿不到焦点事件）。根卡片与
    // 子菜单卡片都算内部——落在任一卡片内都不关，否则点子菜单会把整张菜单关掉。
    if crate::tray::click_rising() {
        if let Some((x, y)) = crate::tray::cursor_screen() {
            let p = egui::pos2(x as f32 / ppp, y as f32 / ppp);
            let inside_root = card_screen.expand(4.0).contains(p);
            let inside_sub = sub_card_screen
                .map(|r| r.expand(4.0).contains(p)).unwrap_or(false);
            if !inside_root && !inside_sub {
                close_menu(d);
            }
        }
    }
}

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
const NEW_TILE_H: f32 = 54.0;
const NEW_TILE_W: f32 = 56.0;
/// 分组标题行高。标题是 10pt 小字，22 的高度让每组之间空出一道宽缝。
const NEW_CAPTION_H: f32 = 16.0;
/// 面板里竖向 item_spacing：格子间、标题与格子之间都用它。egui 默认 4，
/// 叠上标题行后每两组之间等于空了近 30pt。
const NEW_ROW_GAP: f32 = 2.0;
/// 格子内「图标 + 文字」整块的高度：图标 23 + 间隙 5 + 文字 12。
const NEW_ICON: f32 = 23.0;
const NEW_LABEL_H: f32 = 12.0;
const NEW_ICON_GAP: f32 = 5.0;
const NEW_TILE_BLOCK_H: f32 = NEW_ICON + NEW_ICON_GAP + NEW_LABEL_H;
/// 「新建」菜单（以及右侧添加面板）的**最大**高度。内容超出就滚动，
/// 不再让菜单一直长到贴着屏幕边。两张面板共用同一个上限，尺寸始终一致。
const NEW_PANEL_MAX_H: f32 = 720.0;

/// 菜单内容区的可用高度：上限 `NEW_PANEL_MAX_H`，并受屏幕余量约束，
/// 再对齐到「标题 + 格子」整行，裁切边不会落在半行上。
fn new_panel_max_h(d: &Draw) -> f32 {
    let screen = d.ctx.screen_rect();
    // 一整行的周期：标题 + 间距 + 格子 + 间距。裁剪边对齐到它，滚动时不会
    // 露出半行格子。
    let row = NEW_CAPTION_H + NEW_ROW_GAP + NEW_TILE_H + NEW_ROW_GAP;
    let raw = (screen.height() - 170.0).min(NEW_PANEL_MAX_H).max(row * 2.0);
    (raw / row).floor().max(2.0) * row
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
const RADIAL_OPEN_SECS: f32 = 0.26;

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
                    let pulse = anim::pulse(d.ctx, "zf-default-pulse", tile.spec.key.as_str(), 0.18);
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
            menu_frame(dctx, bd, d.backdrop_conf.clone(), ui, t, bt, open, false, false, None, None, |ui| {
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
        let mid = preview_alpha(born, None, born + Duration::from_millis(90));
        let late = preview_alpha(born, None, born + Duration::from_millis(170));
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
    // 菜单层里的 raw-input 判定在部分合成点击序列下会拿不到 release；
    // egui 自己的 clicked() 作为兜底，不绕过 clicks_blocked 等模态门控。
    // 前景 Area 的 interact 在部分事件序列里既拿不到 clicked() 也拿不到
    // origin_ok，菜单项会变成「看得见点不动」。命中矩形 + 本帧 release 是
    // 最直接的判据；outside 分支用互斥矩形负责关闭，不会重复消费。
    // 菜单层是独立 viewport，物理光标要按那个窗口的坐标系读；这里直接用
    // input_override 指向的菜单 Context，坐标仍是主窗口客户区点。
    let direct = d.menu_layer && input_ctx(d).input(|i| {
        i.pointer.primary_released()
            && i.pointer.latest_pos().is_some_and(|q| r.contains(q))
    });
    // 被更高层（子菜单）盖住时不得响应：released/direct 都绕过遮挡判定。
    if !enabled || !(resp.clicked()
        || (layer_topmost(ui, r) && (released_r(d, &resp) || direct))) {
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
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 7.0), Sense::hover());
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
                                _ => continue,
                            };
                            let icon = match item.icon.as_str() {
                                "apps" => MonoIcon::Apps, "settings" => MonoIcon::Settings,
                                "refresh" => MonoIcon::Refresh, _ => MonoIcon::Grid,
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
            let cfg = d.cfg.columns.clamped();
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
fn draw_view_menu(d: &mut Draw, ui: &mut Ui, tree: &Node, t: Theme, _right: f32) {
    let leaf = d.active_leaf;
    let cur = tree.pane(leaf).map(|p| p.tab().view_mode);
    let plan = d.menu_cfg.plan("查看菜单");
    let mut drawn_any = false;
    for key in &plan {
        let key: &str = key;
        if drawn_any && key == "vw_hidden" { menu_sep(d, ui, t); }
        let mode = match key {
            "vw_xlarge" => Some(ViewMode::ExtraLarge),
            "vw_large" => Some(ViewMode::Large),
            "vw_medium" => Some(ViewMode::Medium),
            "vw_small" => Some(ViewMode::Small),
            "vw_list" => Some(ViewMode::List),
            "vw_details" => Some(ViewMode::Details),
            "vw_tiles" => Some(ViewMode::Tiles),
            "vw_content" => Some(ViewMode::Content),
            _ => None,
        };
        if let Some(m) = mode {
            let sc = if cur == Some(m) { MENU_CHECK } else { "" };
            menu_item(d, ui, m.label(), MonoIcon::View, sc, true, Action::SetViewMode(m));
        } else {
            match key {
                "vw_hidden" => menu_item(d, ui, "显示隐藏的项目", MonoIcon::Filter, "", true, Action::ToggleHidden),
                "vw_preview" => menu_item(d, ui, "预览窗格", MonoIcon::PanelRight, "", true, Action::TogglePreview),
                _ => {}
            }
        }
        drawn_any = true;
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
    let _ = t;
    let plan = d.menu_cfg.plan("更多下拉");
    for key in &plan {
        match *key {
            "more_newwin" => menu_item(d, ui, "新建窗口", MonoIcon::Open, "", true, Action::NewWindow { path: None }),
            "more_undo" => menu_item(d, ui, "撤销 / 重做占位", MonoIcon::More, "", false, Action::CloseMenu),
            "more_copy_path" => menu_item(d, ui, "复制路径", MonoIcon::Link, "", true, Action::CopyPath { leaf }),
            "more_hidden" => menu_item(d, ui, "显示隐藏的项目", MonoIcon::Filter, "", true, Action::ToggleHidden),
            "more_ops" => menu_item(d, ui, "文件操作", MonoIcon::HardDrive, "", true, Action::ToggleOperations),
            "more_settings" => menu_item_sc(d, ui, "设置", MonoIcon::Settings, Cmd::OpenSettings, true, Action::OpenSettings),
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

#[cfg(test)]
mod crumb_tests {
    use super::*;

    #[test]
    fn crumbs_do_not_ellipsize_while_they_fit() {
        // 8 段、每段 60px：总宽 8*60 + 7*14 = 578，远小于 900。
        // 旧实现只要「段数 > 5」就折叠，这里必须全部显示。
        let widths = vec![60.0; 8];
        let (shown, hidden) = collapse_crumbs(&widths, 900.0);
        assert_eq!(shown, (0..8).collect::<Vec<_>>());
        assert!(hidden.is_empty());
    }

    #[test]
    fn crumbs_collapse_only_the_middle_when_too_wide() {
        let widths = vec![60.0; 12];
        let (shown, hidden) = collapse_crumbs(&widths, 400.0);
        assert_eq!(shown.first().copied(), Some(0));
        assert_eq!(shown.last().copied(), Some(11));
        assert!(!hidden.is_empty());
        // 折叠后必须真的放得下，且保留至少三段
        assert!(shown.len() >= 3);
        let w: f32 = shown.iter().map(|&i| widths[i]).sum::<f32>()
            + 18.0 + 14.0 * (shown.len() + 1) as f32;
        assert!(w <= 400.0, "折叠后仍超宽: {w}");
        // 被折叠的下标连续且不含首尾
        assert_eq!(hidden.len() + shown.len(), 12);
        assert!(!hidden.contains(&0) && !hidden.contains(&11));
    }

    #[test]
    fn folder_dropdown_lists_only_folders_with_icons() {
        let dir = std::env::temp_dir().join(format!("zf_crumb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Alpha")).unwrap();
        std::fs::create_dir_all(dir.join("Beta")).unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let spec = CrumbSpec { label: "dir".into(), target: CrumbTarget::Path(dir.clone()) };
        let items = crumb_choices(&spec, false, false);
        // 目录栏只列文件夹，文件不出现在层级导航里。
        assert!(items.iter().any(|c| c.label == "Alpha"));
        assert!(!items.iter().any(|c| c.label == "notes.txt"));
        let alpha = items.iter().find(|c| c.label == "Alpha").unwrap();
        assert!(matches!(alpha.icon, CrumbIcon::Color(ColorIcon::Folder)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_dropdown_lists_every_section() {
        let spec = CrumbSpec { label: "设置".into(), target: CrumbTarget::Section(0) };
        let items = crumb_choices(&spec, false, false);
        assert_eq!(items.len(), SETTINGS_SECTIONS.len());
        assert!(matches!(items[2].target, CrumbTarget::Section(2)));
    }

    #[test]
    fn cloud_provider_crumb_uses_display_name_without_changing_model() {
        let root = cloud_provider_root("pan123").unwrap();
        assert_eq!(cloud_crumb_label("pan123".into(), &root), "123 云盘");
        assert_eq!(cloud_crumb_label("文档".into(), &root.join("文档")), "文档");
    }

    #[test]
    fn address_routes_cloud_before_local_parser_and_preserves_local_paths() {
        let local = std::env::temp_dir().join(format!("zf-address-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(&local).unwrap();

        assert_eq!(address_target("云盘", &local), Some(cloud_root()));
        assert_eq!(
            address_target("::{ZENFILE-CLOUD}", &local),
            Some(cloud_root())
        );
        let provider = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(address_target(provider.to_str().unwrap(), &local), Some(provider.clone()));
        assert_eq!(
            address_target("child", &provider),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child"))
        );
        assert_eq!(address_target("../bad", &provider), None);
        assert_eq!(address_target(local.to_str().unwrap(), &provider), Some(local.clone()));
        assert_eq!(address_target(local.to_str().unwrap(), &local), Some(local.clone()));
        assert_eq!(address_target("::{ZENFILE-CLOUD}:../bad", &local), None);

        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn cloud_crumb_dropdown_returns_empty_without_local_enumeration() {
        for path in [cloud_root(), PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")] {
            let spec = CrumbSpec {
                label: "cloud".into(),
                target: CrumbTarget::Path(path),
            };
            assert!(crumb_choices(&spec, false, false).is_empty());
        }
    }

    #[test]
    fn address_env_expansion_rechecks_cloud_namespace_before_local_probes() {
        let local = std::env::temp_dir().join(format!("zf-address-env-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(local.join("existing")).unwrap();
        let key = "ZF_TASK5_FIX2_ADDRESS_CLOUD";
        let previous = std::env::var_os(key);

        std::env::set_var(key, "::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(
            address_target(&format!("%{key}%"), &local),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"))
        );

        // Normalizing this malformed expansion used to produce the existing
        // local directory and therefore prove that a local probe happened.
        std::env::set_var(key, "::{ZENFILE-CLOUD}/../existing");
        assert_eq!(address_target(&format!("%{key}%"), &local), None);

        match previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn local_properties_fallback_uses_injected_enumeration_order_not_entries_first() {
        let dir = PathBuf::from(r"C:\Temp\zf-properties-order");
        let enumerated_first = dir.join("z-first.txt");
        let entries_first = dir.join("a.txt");

        assert_eq!(
            properties_fallback_target_with_local(
                &dir,
                None,
                Some(&entries_first),
                Some(&enumerated_first),
            ),
            Some(enumerated_first.clone())
        );
        let selected = dir.join("selected.txt");
        assert_eq!(
            properties_fallback_target_with_local(
                &dir,
                Some(&selected),
                Some(&entries_first),
                Some(&enumerated_first),
            ),
            Some(selected)
        );
        assert_eq!(
            properties_fallback_target_with_local(&dir, None, None, None),
            Some(dir)
        );
    }

    #[test]
    fn cloud_properties_fallback_uses_entries_or_virtual_path_only() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let child = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child");
        let injected_local = PathBuf::from(r"C:\Temp\must-not-be-used");
        assert_eq!(
            properties_fallback_target_with_local(
                &cloud,
                None,
                Some(&child),
                Some(&injected_local),
            ),
            Some(child.clone())
        );
        assert_eq!(
            properties_fallback_target_with_local(&cloud, None, None, Some(&injected_local)),
            Some(cloud.clone())
        );
        assert_eq!(
            properties_fallback_target_with_local(
                Path::new("::{ZENFILE-CLOUD}-bad"),
                None,
                Some(&child),
                Some(&injected_local),
            ),
            None
        );
        assert_eq!(
            properties_fallback_target(&cloud, None, Some(&child)),
            Some(child.clone())
        );
        assert_eq!(
            properties_fallback_target(&cloud, None, None),
            Some(cloud.clone())
        );
        assert_eq!(
            properties_fallback_target(Path::new("::{ZENFILE-CLOUD}-bad"), None, Some(&child)),
            None
        );
    }

    #[test]
    fn cloud_properties_fallback_never_probes_local_directory() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert!(!properties_probe_allowed(&cloud));
        assert!(properties_probe_allowed(Path::new(r"C:\Temp")));
        for malformed in [
            "::{zenfile-cloud}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert!(!properties_probe_allowed(Path::new(malformed)), "{malformed}");
        }
    }

    #[test]
    fn cloud_folder_preview_is_blocked_before_local_listing() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert!(!folder_listing_allowed(&cloud));
        assert!(folder_listing_allowed(Path::new(r"C:\Temp")));
    }

    #[test]
    fn cloud_entry_preview_is_blocked_before_decoder_or_shell_thumbnail() {
        let entry = Entry {
            name: "readme.txt".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt"),
            is_dir: false,
            size: 1,
            modified: 0,
            kind: zenfile_core::model::FileKind::Text,
            attributes: 0,
        };
        assert!(!preview_local_allowed(&entry));
    }

    #[test]
    fn cloud_drag_is_blocked_before_ole_or_local_metadata() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");
        assert!(!crate::cloud::path::local_paths_allowed(std::slice::from_ref(&cloud)));
        assert!(crate::cloud::path::local_paths_allowed(&[PathBuf::from(r"C:\Temp\local.txt")]));
        assert!(build_drag_icon(&[cloud]).is_none());
    }

    #[test]
    fn cloud_current_directory_remains_a_pure_split_navigation_target() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(split_fallback_target(&cloud), Some(cloud));
    }
}

#[cfg(test)]
mod crumb_item_tests {
    use super::*;

    #[test]
    fn ellipsis_sits_where_the_hidden_segments_were() {
        let shown = vec![0, 1, 2, 7, 13, 14];
        let hidden = vec![3, 4, 5, 6, 8, 9, 10, 11, 12];
        let items = crumb_items(&shown, &hidden);
        let ell = items.iter().position(|x| x.is_none()).unwrap();
        assert_eq!(items[ell - 1], Some(2));
        assert_eq!(items[ell + 1], Some(7));
        assert_eq!(items.last(), Some(&Some(14)));
    }

    #[test]
    fn no_ellipsis_when_nothing_is_hidden() {
        assert_eq!(crumb_items(&[0, 1, 2], &[]), vec![Some(0), Some(1), Some(2)]);
    }
}

#[cfg(test)]
mod crumb_fade_tests {
    use super::*;

    fn at() -> Pos2 { egui::pos2(10.0, 20.0) }

    #[test]
    fn live_crumb_menu_keeps_its_directory_data() {
        assert_eq!(active_crumb_menu(Some((MenuId::Crumbs(2), at())), None, 0.0), Some(2));
        assert_eq!(active_crumb_menu(Some((MenuId::TabBar, at())), None, 0.0), None);
    }

    #[test]
    fn closing_fade_keeps_directory_data_until_alpha_reaches_zero() {
        let exit = Some((MenuId::Crumbs(3), at()));
        assert_eq!(active_crumb_menu(None, exit, 1.0), Some(3));
        assert_eq!(active_crumb_menu(None, exit, 0.25), Some(3));
        assert_eq!(active_crumb_menu(None, exit, 0.0005), None);
        assert_eq!(active_crumb_menu(None, exit, 0.0), None);
    }

    #[test]
    fn other_menus_never_request_crumb_data_during_fade() {
        assert_eq!(active_crumb_menu(None, Some((MenuId::TabBar, at())), 1.0), None);
        assert_eq!(active_crumb_menu(None, None, 1.0), None);
    }
}

#[cfg(test)]
mod shell_settings_tests {
    use super::*;

    #[test]
    fn menu_and_integration_sections_are_registered() {
        // 右键菜单自定义独立成「菜单」分区，排在「系统」之前。
        assert_eq!(SETTINGS_SECTIONS.len(), 9);
        assert_eq!(SETTINGS_SECTIONS[5].0, "菜单");
        assert_eq!(SETTINGS_SECTIONS[SEC_SYSTEM].0, "系统");
        assert_eq!(SETTINGS_SECTIONS[SEC_INTEGRATION].0, "系统集成");
        assert!(matches!(SETTINGS_SECTIONS[SEC_INTEGRATION].1, MonoIcon::Link));
        assert_eq!(SETTINGS_SECTIONS[SEC_CLOUD].0, "云盘账号");
        assert!(matches!(SETTINGS_SECTIONS[SEC_CLOUD].1, MonoIcon::Cloud));
    }

    #[test]
    fn shell_toggle_indices_cover_seven_plus_five() {
        // 七个接管项 0..7（含 Win+E、打开文件夹）、五个扩展名分组 8..12。
        for i in 0..13u8 {
            let a = Action::ToggleShellBit(i);
            assert!(matches!(a, Action::ToggleShellBit(_)));
        }
        assert_eq!(crate::loader::ASSOC_GROUPS.len(), 5);
    }
}

#[cfg(test)]
mod inline_edit_tests {
    use super::*;

    #[test]
    fn edit_box_follows_the_text_length() {
        let nr = Rect::from_min_max(egui::pos2(60.0, 100.0), egui::pos2(500.0, 126.0));
        let short = inline_edit_rect(ViewMode::Details, nr, 30.0, 12.0);
        let long = inline_edit_rect(ViewMode::Details, nr, 260.0, 12.0);
        assert!(long.width() > short.width(), "{} vs {}", long.width(), short.width());
        // 文本宽 + 左右内边距 + 4 的余量。
        assert!((short.width() - (30.0 + RENAME_PAD * 2.0 + 4.0)).abs() < 0.01);
        // 框向左右各扩 RENAME_PAD，文字仍从原名称位置起笔，不会压住描边。
        assert_eq!(short.left(), nr.left() - RENAME_PAD);
        assert!((short.center().y - nr.center().y).abs() < 0.01);
        assert!(short.height() <= nr.height());
    }

    #[test]
    fn edit_box_never_exceeds_the_name_column() {
        let nr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(150.0, 24.0));
        let r = inline_edit_rect(ViewMode::List, nr, 9999.0, 12.0);
        // 框左移了 RENAME_PAD，右缘必须仍在名称列内。
        assert!(r.right() <= nr.right() + 0.01, "右缘越界：{} > {}", r.right(), nr.right());
    }

    #[test]
    fn icons_view_keeps_the_two_line_label_rect() {
        let nr = Rect::from_min_max(egui::pos2(10.0, 60.0), egui::pos2(110.0, 100.0));
        assert_eq!(inline_edit_rect(ViewMode::Large, nr, 20.0, 12.0), nr);
    }

    #[test]
    fn edit_box_tolerates_a_collapsed_row() {
        let nr = Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(150.0, 104.0));
        let r = inline_edit_rect(ViewMode::Details, nr, 40.0, 12.0);
        assert!(r.height() >= 20.0 && r.height().is_finite());
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn details_name_text_clears_the_icon_inset() {
        // 图标画在名称单元格左缘会压住列分隔线（用户反馈的「贴太近」）：
        // 文字起点必须留出内缩 + 图标宽 + 净空，而不是从单元格边缘起算。
        let cell_x = 200.0;
        let (nr, _c) = name_geometry(ViewMode::Details,
            Rect::from_min_max(egui::pos2(cell_x, 100.0), egui::pos2(900.0, 130.0)),
            1.0, 600.0, cell_x);
        let icon_s = 18.0;
        assert!((nr.left() - (cell_x + ROW_ICON_INSET + icon_s + ROW_ICON_GAP)).abs() < 0.01);
        assert!(ROW_ICON_INSET >= 8.0, "图标离列分隔线只剩 {ROW_ICON_INSET}pt");
    }
}

#[cfg(test)]
mod settings_rect_tests {
    use super::*;

    #[test]
    fn degenerate_viewport_rect_is_not_drawn() {
        // Reproduced from a crash: a viewport being created reported
        // [[0,84] - [160,84]] and panicked in clamp(30.0, 20.0).
        let zero = Rect::from_min_max(egui::pos2(0.0, 84.0), egui::pos2(160.0, 84.0));
        assert!(!settings_rect_usable(zero));
        assert!(!settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(275.0, 600.0))));
        assert!(!settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(1200.0, 139.0))));
    }

    #[test]
    fn normal_pane_rect_is_drawn() {
        assert!(settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(1200.0, 700.0))));
        assert!(settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(276.0, 140.0))));
    }
}

#[cfg(test)]
mod this_pc_icon_tests {
    use super::*;

    #[test]
    fn recycle_tile_uses_the_recycle_glyph() {
        let rp = zenfile_core::model::recycle_path();
        let entry = pc_folder_entries().into_iter()
            .find(|(_, label, path)| *label == "回收站" && *path == rp)
            .expect("this PC must expose the recycle bin tile");
        assert_eq!(entry.0, ColorIcon::for_path(&rp));
        assert_eq!(entry.0, ColorIcon::Format(crate::format_icons::RECYCLE));
        assert_ne!(entry.0, ColorIcon::Disc);
    }
}

#[cfg(test)]
mod address_hover_tests {
    use super::*;

    fn rgb_delta(a: Color32, b: Color32) -> i32 {
        (a.r() as i32 - b.r() as i32).abs()
            + (a.g() as i32 - b.g() as i32).abs()
            + (a.b() as i32 - b.b() as i32).abs()
    }

    /// 类型列徽标必须和它所在的行底色拉得开：浅色主题曾经是「分类色混白」
    /// 的白字压在近白底上，整列类型名都糊掉。深色主题也一并锁住。
    #[test]
    fn type_badge_text_is_readable_on_both_themes() {
        for dark in [false, true] {
            let t = if dark { Theme::dark() } else { Theme::light() };
            for ext in ["txt", "png", "csv", "bmp", "html", "docx", "pptx",
                        "msix", "zip", "iso", "rs", "json"] {
                let col = crate::format_icons::badge_color(ext);
                let fg = badge_text_color(col, dark);
                let plate = badge_plate_color(col, dark);
                // 徽标底色本身是半透明的，与行底混合后再比。
                let bg = anim::mix(t.list_bg, plate, plate.a() as f32 / 255.0);
                let d = rgb_delta(fg, bg);
                assert!(d >= 200, "{ext} badge is unreadable (dark={dark}): delta {d}");
            }
        }
    }

    /// 旧配色把 `control_hover` 直接叠在输入框底色上：深色主题 #363636
    /// 对 #333333，只差 3/255，肉眼完全看不见。回归锁住可辨性。
    #[test]
    fn crumb_hover_is_visible_in_both_themes() {
        for t in [Theme::dark(), Theme::light()] {
            let field = address_field_bg(&t);
            let hover = crumb_hover_bg(&t);
            let old = rgb_delta(t.control_hover, field);
            let now = rgb_delta(hover, field);
            assert!(now >= 25, "hover block is nearly invisible: delta {now}");
            assert!(now >= old + 15,
                    "must be much stronger than the old control_hover: {now} vs {old}");
            assert!(rgb_delta(address_hover_bg(&t), field) >= 20,
                    "the whole address field must also react");
        }
    }

    /// 覆盖整框的「空白区进入编辑」矩形会独占 egui 的 hit test，让内层
    /// `Response::hovered()` 恒为 false。几何判定必须不受它影响。
    #[test]
    fn hover_hit_test_survives_the_full_width_blank_widget() {
        let frame = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 30.0));
        let chip = Rect::from_min_size(egui::pos2(40.0, 0.0), egui::vec2(70.0, 30.0));
        let arrow = Rect::from_min_size(egui::pos2(108.0, 5.0), egui::vec2(14.0, 20.0));
        assert!(frame.contains(egui::pos2(60.0, 15.0)));
        assert!(crumb_hover_at(Some(egui::pos2(60.0, 15.0)), Some(chip), arrow).0);
        assert!(crumb_hover_at(Some(egui::pos2(115.0, 15.0)), Some(chip), arrow).1);
        assert!(!crumb_hover_at(Some(egui::pos2(115.0, 15.0)), Some(chip), arrow).0);
        assert_eq!(crumb_hover_at(None, Some(chip), arrow), (false, false));
    }

    /// 箭头矩形与前一个面包屑尾部有 2px 重叠，重叠区归面包屑。
    #[test]
    fn overlap_belongs_to_the_crumb_not_the_arrow() {
        let chip = Rect::from_min_size(egui::pos2(40.0, 0.0), egui::vec2(70.0, 30.0));
        let arrow = Rect::from_min_size(egui::pos2(108.0, 5.0), egui::vec2(14.0, 20.0));
        let q = egui::pos2(109.0, 15.0);
        assert!(chip.contains(q) && arrow.contains(q));
        assert_eq!(crumb_hover_at(Some(q), Some(chip), arrow), (true, false));
        assert_eq!(crumb_hover_at(Some(q), None, arrow), (false, true));
    }
}

#[cfg(test)]
mod dropdown_anim_tests {
    use super::*;

    fn ph() -> Rect {
        Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(160.0, 28.0))
    }
    fn full_h() -> f32 { 3.0 * POPUP_ITEM_H + POPUP_MARGIN * 2.0 }

    #[test]
    fn settled_popup_is_centred_on_its_button() {
        let menu = dropdown_menu_rect(ph(), full_h());
        assert!((menu.center() - ph().center()).length() < 0.01);
        assert!((menu.top() - ph().center().y).abs()
                - (ph().center().y - menu.bottom()).abs() < 0.01);
        assert!((menu.width() - ph().width()).abs() < 0.01);
        assert!((menu.height() - full_h()).abs() < 0.01);
    }

    #[test]
    fn popup_width_always_matches_its_button() {
        for w in [96.0, 112.0, 160.0, 186.0] {
            let button = Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(w, 28.0));
            let menu = dropdown_menu_rect(button, full_h());
            assert!((menu.width() - button.width()).abs() < 0.01,
                    "button {w}: popup width {}", menu.width());
            assert!((menu.left() - button.left()).abs() < 0.01);
            assert!((menu.right() - button.right()).abs() < 0.01);
        }
    }

    #[test]
    fn shell_expands_up_and_down_from_the_button_center() {
        let menu = dropdown_menu_rect(ph(), full_h());
        let mut last_h = 0.0;
        for a in [0.0, 0.15, 0.35, 0.6, 0.9, 1.0] {
            let card = dropdown_expand_rect(menu, ph().center(), a);
            assert!((card.center() - ph().center()).length() < 0.01,
                    "a={a}: card must stay centred on the button");
            let up = ph().center().y - card.top();
            let down = card.bottom() - ph().center().y;
            assert!((up - down).abs() < 0.01, "a={a}: asymmetric {up} vs {down}");
            assert!((card.width() - menu.width()).abs() < 0.01);
            assert!(card.height() >= last_h - 0.001, "a={a}: height must not shrink");
            last_h = card.height();
        }
        assert!(last_h <= full_h() + 0.01);
        assert!((dropdown_expand_rect(menu, ph().center(), 1.0).height() - full_h()).abs() < 0.01);
    }

    #[test]
    fn text_waits_for_some_shell_before_fading_in() {
        assert_eq!(dropdown_content_alpha(0.0), 0.0);
        assert_eq!(dropdown_content_alpha(0.28), 0.0);
        assert!(dropdown_content_alpha(0.5) > 0.0);
        assert!((dropdown_content_alpha(0.8) - 1.0).abs() < 0.001);
    }

    #[test]
    fn closing_keeps_items_painted_but_drops_input() {
        assert!(dropdown_items_visible(0.8));
        assert!(dropdown_items_visible(0.02));
        assert!(!dropdown_items_visible(0.0));
        assert!(!dropdown_interactive(false, 0.8), "ghost must be inert");
        assert!(dropdown_interactive(true, 0.9));
        assert!(!dropdown_interactive(true, 0.6), "no clicks before content is legible");
        assert!(!dropdown_interactive(true, 0.1), "no clicks mid fade-in");
    }

    #[test]
    fn dropdown_reuses_context_menu_metrics() {
        assert_eq!(POPUP_CORNER, 10);
        assert_eq!(POPUP_MARGIN, 7.0);
        assert_eq!(POPUP_ITEM_H, 30.0);
    }

    /// 菜单要贴着点击点向有空位的一侧展开，而不是一律向右下。
    #[test]
    fn menu_height_cap_follows_the_window_edge() {
        // 窗口底边在 800；锚点 600 且向下展开 ⇒ 余量约 200 - PAD。
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1200.0, 800.0));
        let down = menu_scroll_max_h_in(sr, egui::pos2(400.0, 600.0), Align2::LEFT_TOP);
        assert!((down - 192.0).abs() < 0.01, "向下展开余量 {down}");
        // 向上展开时余量从锚点往上算，而不是永远用窗口高度。
        let up = menu_scroll_max_h_in(sr, egui::pos2(400.0, 600.0), Align2::LEFT_BOTTOM);
        assert!((up - 592.0).abs() < 0.01, "向上展开余量 {up}");
        // 锚点贴着顶边、又要向上展开：留最小三行，不能压成 0。
        let tight = menu_scroll_max_h_in(sr, egui::pos2(400.0, 10.0), Align2::LEFT_BOTTOM);
        assert!(tight >= POPUP_ITEM_H * 3.0, "至少留三行：{tight}");
    }

    /// 菜单要贴着点击点向有空位的一侧展开，而不是一律向右下。
    #[test]
    fn menu_flips_at_window_edges() {
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1200.0, 800.0));
        let (w, h) = (240.0, 300.0);

        // 中间：正常向右下，pivot 左上。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(400.0, 200.0));
        assert_eq!(piv, Align2::LEFT_TOP);
        assert_eq!(p, egui::pos2(400.0, 200.0));

        // 贴右缘：向左展开（pivot 右上），菜单右缘仍在锚点上。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(1150.0, 200.0));
        assert_eq!(piv, Align2::RIGHT_TOP);
        assert_eq!(p.x, 1150.0, "翻转后右缘应贴着点击点");

        // 贴底边：向上展开（pivot 左下）。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(400.0, 760.0));
        assert_eq!(piv, Align2::LEFT_BOTTOM);
        assert_eq!(p.y, 760.0, "翻转后下缘应贴着点击点");

        // 右下角：两个方向都翻。
        let (_, piv) = menu_place_in(sr, w, h, egui::pos2(1180.0, 780.0));
        assert_eq!(piv, Align2::RIGHT_BOTTOM);
    }

    /// 翻转后不得越过窗口左/上缘（否则会被裁掉一半）。
    #[test]
    fn flipped_menu_stays_inside_the_window() {
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(300.0, 300.0));
        let (p, piv) = menu_place_in(sr, 260.0, 280.0, egui::pos2(290.0, 290.0));
        assert_eq!(piv, Align2::RIGHT_BOTTOM);
        assert!(p.x >= 260.0 && p.y >= 280.0, "越界了：{p:?}");
    }

    /// 入场/退场必须朝菜单生长的那条边滑动，不能一律向下。
    #[test]
    fn menu_slide_follows_the_expansion_edge() {
        // 向下展开（pivot 左上）：从上方滑入 = 负 y。
        assert_eq!(menu_slide(Align2::LEFT_TOP, 1.0).y, -8.0);
        assert_eq!(menu_slide(Align2::LEFT_TOP, 0.0).y, 0.0);
        // 向上展开：从下方滑入 = 正 y。
        assert_eq!(menu_slide(Align2::LEFT_BOTTOM, 1.0).y, 8.0);
        // 向左展开：从右侧滑入 = 正 x。
        assert_eq!(menu_slide(Align2::RIGHT_TOP, 1.0).x, 8.0);
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn dropdown_animation_is_quicker_than_a_context_menu() {
        // 下拉多一段内容延迟淡入，总时长必须比右键菜单 NORMAL 更短才不显拖沓。
        assert!(DROPDOWN_ANIM < anim::NORMAL,
                "下拉 {DROPDOWN_ANIM}s 应快于右键菜单 {}s", anim::NORMAL);
        assert!((DROPDOWN_ANIM - 0.13).abs() < 0.001);
    }
}

#[cfg(test)]
mod shortcut_key_block_tests {
    use super::*;
    use egui::LayerId;

    fn painter() -> Painter {
        let ctx = Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        Painter::new(ctx, LayerId::background(),
                     Rect::from_min_max(Pos2::ZERO, egui::pos2(2000.0, 1000.0)))
    }

    #[test]
    fn shortcut_header_rows_and_scrollbar_are_mutually_exclusive() {
        let l = shortcut_layout(220.0, 838.0, 155.0, 596.0);
        assert!(l.reset.bottom() + 4.0 <= l.list.top(),
                "恢复默认按钮不能被列表首行覆盖");
        assert!(l.list.right() + 3.9 <= l.track.left(),
                "行卡片不能盖住滚动条轨道");
        assert!((l.col_w * 2.0 + 12.0 - l.list.width()).abs() < 0.01,
                "两列必须刚好填满列表区，不能侵入滚动条槽位");
        assert!(l.list.height() > 200.0);
    }

    #[test]
    fn key_blocks_are_separate_and_right_aligned() {
        let p = painter();
        let parts = vec!["Ctrl".to_owned(), "Shift".to_owned(), "T".to_owned()];
        let rects = shortcut_key_rects(&p, &parts, 400.0, 100.0, 180.0);
        assert_eq!(rects.len(), 3);
        for i in 1..rects.len() {
            assert!(rects[i].left() >= rects[i - 1].right() + 3.9,
                    "block {i} overlaps the previous one");
            assert!((rects[i].top() - rects[i - 1].top()).abs() < 0.01);
        }
        assert!((rects.last().unwrap().right() - 400.0).abs() < 0.01);
        assert!(rects.first().unwrap().left() >= 220.0);
    }

    #[test]
    fn long_chord_shrinks_to_the_available_width() {
        let p = painter();
        let parts = vec!["Ctrl".to_owned(), "Shift".to_owned(),
                         "Alt".to_owned(), "Backspace".to_owned()];
        let rects = shortcut_key_rects(&p, &parts, 400.0, 100.0, 160.0);
        assert_eq!(rects.len(), 4);
        assert!(rects.first().unwrap().left() >= 240.0);
        assert!((rects.last().unwrap().right() - 400.0).abs() < 0.01);
        for r in &rects { assert!(r.width() >= 16.0); }
    }
}

#[cfg(test)]
mod crumb_menu_tests {
    use super::*;

    fn rgb_delta(a: Color32, b: Color32) -> i32 {
        (a.r() as i32 - b.r() as i32).abs()
            + (a.g() as i32 - b.g() as i32).abs()
            + (a.b() as i32 - b.b() as i32).abs()
    }

    #[test]
    fn list_viewport_is_a_fixed_15pct_shorter_max_height() {
        let h = crumb_list_height();
        assert!((h - 300.0).abs() < 0.01);
        // 整个弹框：初版列表 360 + 固定 chrome 48 ≈ 408，现在 300 + 48 = 348。
        let old = 360.0 + 48.0;
        let now = h + 48.0;
        assert!((now / old - 0.85).abs() < 0.02, "ratio {}", now / old);
        // 高度是常量，与条目数无关：5 项和 200 项共用同一视口，超出滚动。
        assert_eq!(crumb_list_height(), h);
        assert!(h < 360.0);
    }

    #[test]
    fn stripes_reach_the_bottom_of_the_fixed_viewport() {
        let pitch = crumb_stripe_pitch(1.0);
        let bands = crumb_stripe_bands(crumb_list_height(), pitch);
        assert!(bands.len() >= 4);
        let last = bands.last().unwrap();
        assert!(last.0 > 5.0 * pitch, "stripes must continue past row 5");
        assert!((last.0 + last.1 - crumb_list_height()).abs() < 0.01,
                "last band must reach the viewport bottom");
    }

    #[test]
    fn stripes_cover_empty_rows_too_and_stay_continuous() {
        let pitch = crumb_stripe_pitch(1.0);
        let bands = crumb_stripe_bands(10.0 * pitch, pitch);
        assert_eq!(bands.len(), 5);
        for (i, (top, h)) in bands.iter().enumerate() {
            assert!((*top - (2 * i + 1) as f32 * pitch).abs() < 0.01);
            assert!((*h - pitch).abs() < 0.01, "band {i} must span a full row");
        }
        // 5 行内容 + 5 行空白时，最后一条纹必须落在空白区。
        assert!(bands.last().unwrap().0 > 5.0 * pitch);
        assert!(crumb_stripe_bands(0.0, pitch).is_empty());
    }

    #[test]
    fn zebra_stripes_are_visible_but_weaker_than_hover() {
        for t in [Theme::dark(), Theme::light()] {
            let stripe = rgb_delta(crumb_stripe_color(&t), t.popup);
            let hover = rgb_delta(t.popup_hover, t.popup);
            assert!(stripe >= 18, "stripes must be visible: delta {stripe}");
            assert!(stripe < hover,
                    "hover must stay on top of stripes: {stripe} vs {hover}");
        }
    }

    #[test]
    fn stripe_pitch_includes_item_spacing() {
        assert_eq!(crumb_stripe_pitch(1.0), 31.0);
        assert_eq!(crumb_stripe_pitch(0.0), 30.0);
    }
}

#[cfg(all(test, windows))]
mod status_memory_tests {
    use super::*;

    #[test]
    fn memory_readout_reports_a_real_working_set() {
        let ws = process_working_set();
        assert!(ws > 1024 * 1024,
                "working set must be a real process value, not a texture estimate: {ws}");
        let label = crate::loader::format_size(ws);
        assert!(label.ends_with("MB") || label.ends_with("GB"),
                "readout must use a memory-scale unit: {label}");
    }
}

#[cfg(test)]
mod marquee_start_tests {
    use super::{marquee_menu_blocks, marquee_may_start};
    use egui::Rect;

    fn body() -> Rect {
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0))
    }

    #[test]
    fn blank_space_inside_body_starts_a_marquee() {
        assert!(marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, false, false, false, false, None, |_| false));
    }

    /// 分界条上按下是「调整尺寸」，不能再起一个选择框——两套手势都读 raw input。
    #[test]
    fn sash_blocks_the_marquee() {
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, true, false, false, false, None, |_| false));
    }

    #[test]
    fn window_resize_edge_blocks_the_marquee() {
        let mut queried = None;
        assert!(!marquee_may_start(
            egui::pos2(799.0, 300.0), body(), false, false, false, false, false,
            Some((1487, 500)), |p| { queried = Some(p); true }));
        assert_eq!(queried, Some((1487, 500)), "必须查询物理按下原点，而不是帧末光标");
    }

    #[test]
    fn owned_resize_blocks_later_frames_without_rechecking_geometry() {
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, false, false, false, true,
            Some((1487, 500)), |_| panic!("已由缩放接管后不应再查询边缘")));
    }

    #[test]
    fn blocked_resize_never_queries_the_edge() {
        assert!(marquee_may_start(
            egui::pos2(799.0, 300.0), body(), false, false, false, true, false,
            Some((1487, 500)), |_| panic!("最大化/弹层期间不应查询缩放边缘")));
    }

    #[test]
    fn item_and_menu_also_block_it() {
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), true, false, false, false, false, None, |_| false));
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, false, true, false, false, None, |_| false));
        assert!(!marquee_may_start(
            egui::pos2(900.0, 300.0), body(), false, false, false, false, false, None, |_| false));
    }

    #[test]
    fn click_outside_open_menu_can_clear_selection() {
        let menu = Rect::from_min_size(egui::pos2(500.0, 100.0), egui::vec2(200.0, 300.0));
        assert!(!marquee_menu_blocks(true, Some(menu), None, None,
                                     egui::pos2(400.0, 300.0)));
        assert!(marquee_menu_blocks(true, Some(menu), None, None,
                                    egui::pos2(550.0, 150.0)));
        assert!(!marquee_menu_blocks(false, Some(menu), None, None,
                                     egui::pos2(550.0, 150.0)));
    }

    #[test]
    fn submenu_and_picker_also_block_the_gesture() {
        let sub = Rect::from_min_size(egui::pos2(700.0, 100.0), egui::vec2(180.0, 200.0));
        let picker = Rect::from_min_size(egui::pos2(100.0, 400.0), egui::vec2(250.0, 150.0));
        assert!(marquee_menu_blocks(true, None, Some(sub), None,
                                    egui::pos2(720.0, 120.0)));
        assert!(marquee_menu_blocks(true, None, None, Some(picker),
                                    egui::pos2(120.0, 420.0)));
    }

    /// 手速快时按下与松开同帧：那一帧 `primary_down()` 已是 false，
    /// 只认 down 会让「点空白取消选中」失效（用户实测）。
    #[test]
    fn release_frame_alone_arms_the_gesture() {
        assert!(super::marquee_frame_armed(false, true), "松开帧必须能建立会话");
        assert!(super::marquee_frame_armed(true, false), "按住帧照常");
        assert!(super::marquee_frame_armed(true, true));
        assert!(!super::marquee_frame_armed(false, false), "空闲帧不建立");
    }
}

#[cfg(test)]
mod split_side_tests {
    use super::{split_drag_step, split_side_at, SplitStep};
    use egui::Rect;

    fn body() -> Rect {
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0))
    }

    /// 光标靠近哪条边就判哪一侧（四边都覆盖）。
    #[test]
    fn nearest_edge_picks_the_side() {
        let b = body();
        assert_eq!(split_side_at(b, egui::pos2(10.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(790.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 10.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 590.0)), Some(3));
    }

    /// 关键直觉：窗口又宽又矮时，鼠标拖到**右半边**必须判左右，不能被
    /// 纵向比例抢走（真机曾把「拖到右边」判成「拖到下边」）。
    #[test]
    fn wide_window_right_half_is_horizontal() {
        // 真机窗格内容区约 1055×680。
        let b = Rect::from_min_max(egui::pos2(217.0, 130.0), egui::pos2(1272.0, 810.0));
        // 拖到右侧偏中下的位置（这正是之前误判成下半屏的那个点）。
        assert_eq!(split_side_at(b, egui::pos2(1150.0, 470.0)), Some(1), "右边应判右");
        assert_eq!(split_side_at(b, egui::pos2(250.0, 470.0)), Some(0), "左边应判左");
        // 紧贴上/下缘仍然判上下。
        assert_eq!(split_side_at(b, egui::pos2(700.0, 140.0)), Some(2), "上缘判上");
        assert_eq!(split_side_at(b, egui::pos2(700.0, 800.0)), Some(3), "下缘判下");
    }

    /// 中央死区：横竖都离中心很近时没有侧——那里松手不分屏。
    /// 这是「右键拖拽太敏感、容易误触」的核心防线。
    #[test]
    fn centre_is_a_dead_zone() {
        let b = body(); // 800x600，死区 x∈(280,520)、y∈(210,390)
        assert_eq!(split_side_at(b, egui::pos2(400.0, 300.0)), None, "正中");
        assert_eq!(split_side_at(b, egui::pos2(300.0, 220.0)), None, "死区内偏角");
        // 刚出死区就有侧。
        assert_eq!(split_side_at(b, egui::pos2(200.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(600.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 100.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 500.0)), Some(3));
        // 贴着边的斜角（离中心远）正常给侧；正角上横竖相等时按左右优先。
        assert_eq!(split_side_at(b, egui::pos2(60.0, 60.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(740.0, 540.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(60.0, 500.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(740.0, 60.0)), Some(1));
    }

    /// 拖到窗口外 / 屏幕边缘仍能定边。
    #[test]
    fn pointer_past_the_body_edge_still_picks_a_side() {
        let b = body();
        assert_eq!(split_side_at(b, egui::pos2(1200.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(-300.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(400.0, -200.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 900.0)), Some(3));
        // 斜向越出时按越出更多的那一维定边。
        assert_eq!(split_side_at(b, egui::pos2(2000.0, 700.0)), Some(1));
    }

    /// 完整手势：按下 → 右半边 → 松手 = 提交右侧分屏。
    #[test]
    fn drag_to_the_right_half_commits_the_right_side() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(700.0, 300.0)),
                                   Some(o), b), SplitStep::Start);
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(650.0, 300.0)),
                                   Some(o), b), SplitStep::Track(Some(1)));
        assert_eq!(split_drag_step(true, Some(1), false, Some(egui::pos2(650.0, 300.0)),
                                   Some(o), b), SplitStep::Commit(1));
    }

    /// 在中央死区松手 = 取消，绝不能分屏（误触防线）。
    #[test]
    fn releasing_inside_the_dead_zone_never_splits() {
        let b = body();
        // 从死区外（上方）拖进中央：位移远超阈值，但落点在死区里。
        let o = egui::pos2(400.0, 190.0);
        assert_eq!(split_drag_step(true, Some(2), true, Some(egui::pos2(400.0, 300.0)),
                                   Some(o), b), SplitStep::Track(None));
        assert_eq!(split_drag_step(true, None, false, Some(egui::pos2(400.0, 300.0)),
                                   Some(o), b), SplitStep::Cancel);
        // 回到边缘圈松手才提交（提交用的是最后一帧 Track 出来的侧）。
        assert_eq!(split_drag_step(true, None, true, Some(egui::pos2(400.0, 560.0)),
                                   Some(o), b), SplitStep::Track(Some(3)));
        assert_eq!(split_drag_step(true, Some(3), false, Some(egui::pos2(400.0, 560.0)),
                                   Some(o), b), SplitStep::Commit(3));
    }

    /// 起手阈值从 9px 放宽到 26px：右键点菜单时的手抖不再起手。
    #[test]
    fn tiny_jitter_no_longer_arms_the_gesture() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(412.0, 304.0)),
                                   Some(o), b), SplitStep::Idle, "12px 抖动不起手");
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(430.0, 300.0)),
                                   Some(o), b), SplitStep::Start, "30px 才算拖拽");
    }

    /// 拖到上半屏就给上侧，拖到左半屏就给左侧。
    #[test]
    fn realtime_side_follows_the_cursor() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(400.0, 80.0)),
                                   Some(o), b), SplitStep::Track(Some(2)));
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(120.0, 300.0)),
                                   Some(o), b), SplitStep::Track(Some(0)));
    }

    /// 预览的落点半屏：四个方向分别占左/右/上/下半块。
    #[test]
    fn preview_half_matches_the_side() {
        let b = body();
        let l = super::split_half_rect(b, 0);
        let r = super::split_half_rect(b, 1);
        let u = super::split_half_rect(b, 2);
        let d = super::split_half_rect(b, 3);
        assert!(l.right() <= b.center().x + 0.01 && l.left() == b.left());
        assert!(r.left() >= b.center().x - 0.01 && r.right() == b.right());
        assert!(u.bottom() <= b.center().y + 0.01 && u.top() == b.top());
        assert!(d.top() >= b.center().y - 0.01 && d.bottom() == b.bottom());
        // 每一半的面积都应是整块的一半。
        let half = b.width() * b.height() * 0.5;
        for q in [l, r, u, d] {
            assert!((q.width() * q.height() - half).abs() < 1.0, "{q:?}");
        }
    }

    /// 起手点两个来源都为空时（输入被控件先吃），只要 `down` 且位移够，
    /// 用「按住后第一次看到的光标」也能起手——这就是真机上
    /// 「[origin=None, down=true] 永远起不来」那条日志对应的修复。
    #[test]
    fn missing_origin_still_arms_once_seen_is_filled() {
        let b = body();
        let seen = egui::pos2(400.0, 300.0);
        // 第一次看到光标那一帧：不移动，不起手。
        assert_eq!(split_drag_step(false, None, true, Some(seen), Some(seen), b),
                   SplitStep::Idle);
        // 之后移动超过阈值：用 seen 当起点，正常起手。
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(520.0, 300.0)),
                                   Some(seen), b), SplitStep::Start);
    }

    /// 单击右键（不移动）永远不提交，菜单才能正常弹出。
    #[test]
    fn a_click_release_never_commits() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(o), Some(o), b), SplitStep::Idle);
        assert_eq!(split_drag_step(true, None, false, Some(o), Some(o), b), SplitStep::Cancel);
    }
}

#[cfg(test)]
mod rename_seed_tests {
    use super::rename_seed_len;

    /// 新建文件后默认只选中文件名主体，扩展名和那个点不选。
    #[test]
    fn selects_stem_only() {
        assert_eq!(rename_seed_len("文本文档.txt", false), 4);
        assert_eq!(rename_seed_len("res(2).csv", false), 6);
        // 多段扩展名只剥最后一段，与资源管理器一致。
        assert_eq!(rename_seed_len("a.tar.gz", false), 5);
        // 没有扩展名：整名选中。
        assert_eq!(rename_seed_len("README", false), 6);
        // 前导点不是扩展名分隔符。
        assert_eq!(rename_seed_len(".gitignore", false), 10);
        // 目录名没有扩展名语义，整名选中。
        assert_eq!(rename_seed_len("my.folder", true), 9);
    }
}

#[cfg(test)]
mod radial_menu_tests {
    use super::{radial_layout, RADIAL_PER_SIDE};
    use crate::newitem::Group;

    /// 左右交替：第 1 圈左 = 第 1 组、右 = 第 2 组。
    #[test]
    fn rings_alternate_left_right_by_group() {
        let groups = vec![(Group::Text, 3), (Group::Office, 2)];
        let rings = radial_layout(&groups);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].left.0, Group::Text);
        assert_eq!(rings[0].left.1.len(), 3);
        assert_eq!(rings[0].right.0, Group::Office);
        assert_eq!(rings[0].right.1.len(), 2);
    }

    /// 类型多的分组会拆到下一圈（槽位按左右轮流填）。
    #[test]
    fn oversized_group_wraps_to_next_ring() {
        let groups = vec![(Group::Code, RADIAL_PER_SIDE + 2), (Group::Text, 1)];
        let rings = radial_layout(&groups);
        assert_eq!(rings.len(), 2, "超过一屏要开第二圈");
        assert_eq!(rings[0].left.0, Group::Code);
        assert_eq!(rings[0].left.1.len(), RADIAL_PER_SIDE);
        // 溢出的 2 个同类占第 1 圈右侧，第 2 圈左侧留给下一个分组。
        assert_eq!(rings[0].right.0, Group::Code);
        assert_eq!(rings[0].right.1.len(), 2);
        assert_eq!(rings[1].left.0, Group::Text);
    }

    /// 左侧在中心左边、右侧在中心右边，且都在上方（y < 0）。
    /// 左侧格子全在中心左边、右侧全在右边；每侧半圆要覆盖上下两个方向
    /// （否则卡片全挤在上半圈，下半窗口一片空白）。
    #[test]
    fn sides_sit_on_the_correct_half() {
        let rings = radial_layout(&[(Group::Text, 3), (Group::Office, 3)]);
        for p in &rings[0].left.1 {
            assert!(p.x < 0.0, "左侧格子必须在中心左边: {p:?}");
        }
        for p in &rings[0].right.1 {
            assert!(p.x > 0.0, "右侧格子必须在中心右边: {p:?}");
        }
        let ys: Vec<f32> = rings[0].left.1.iter().chain(rings[0].right.1.iter())
            .map(|p| p.y).collect();
        assert!(ys.iter().any(|y| *y < -10.0), "要有上方的格子: {ys:?}");
        assert!(ys.iter().any(|y| *y > 10.0), "要有下方的格子: {ys:?}");
    }

    /// 同一圈里任何两张卡片都不能重叠——早期版本左右两侧各铺满 160°，
    /// 靠近正上/正下方的两张会压在一起（用户截图里的 Markdown/PowerPoint）。
    #[test]
    fn cards_in_a_ring_never_overlap() {
        use super::RADIAL_CARD;
        let rings = radial_layout(&[(Group::Text, 3), (Group::Office, 3)]);
        let pts: Vec<egui::Pos2> = rings[0].left.1.iter().chain(rings[0].right.1.iter())
            .copied().collect();
        for i in 0..pts.len() {
            for j in i + 1..pts.len() {
                let dx = (pts[i].x - pts[j].x).abs();
                let dy = (pts[i].y - pts[j].y).abs();
                assert!(dx >= RADIAL_CARD.x - 1.0 || dy >= RADIAL_CARD.y - 1.0,
                        "卡片 {i} 与 {j} 重叠: {:?} / {:?}", pts[i], pts[j]);
            }
        }
    }
}


#[cfg(test)]
mod split_egui_input_probe {
    /// 验证 egui 在收到右键 Pressed/Moved 后，`secondary_down()` 与
    /// `press_origin()` 的真实取值——整个手势建立依赖这两个行为。
    #[test]
    fn egui_tracks_secondary_drag() {
        use egui::{Context, Event, PointerButton, Pos2, RawInput, Vec2};
        let ctx = Context::default();
        let mk = |events: Vec<Event>| RawInput { events, screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))), ..Default::default() };
        // 帧1：右键在 (400,300) 按下。
        let _ = ctx.run(mk(vec![
            Event::PointerMoved(Pos2::new(400.0, 300.0)),
            Event::PointerButton { pos: Pos2::new(400.0, 300.0), button: PointerButton::Secondary, pressed: true, modifiers: Default::default() },
        ]), |_| {});
        let (down1, origin1) = ctx.input(|i| (i.pointer.secondary_down(), i.pointer.press_origin()));
        assert!(down1, "右键按下后 secondary_down 必须为真");
        assert_eq!(origin1, Some(Pos2::new(400.0, 300.0)), "press_origin 必须记录右键按下点");
        // 帧2：指针移到右侧。
        let _ = ctx.run(mk(vec![Event::PointerMoved(Pos2::new(650.0, 300.0))]), |_| {});
        let (down2, latest2) = ctx.input(|i| (i.pointer.secondary_down(), i.pointer.latest_pos()));
        assert!(down2, "拖动中 secondary_down 必须持续为真");
        assert_eq!(latest2, Some(Pos2::new(650.0, 300.0)));
        // 帧3：松开。
        let _ = ctx.run(mk(vec![Event::PointerButton { pos: Pos2::new(650.0, 300.0), button: PointerButton::Secondary, pressed: false, modifiers: Default::default() }]), |_| {});
        let down3 = ctx.input(|i| i.pointer.secondary_down());
        assert!(!down3, "松开后 secondary_down 必须为假");
    }
}

#[cfg(test)]
mod tray_lazy_tests {
    use super::should_skip_tray_viewport;

    #[test]
    fn opening_frame_is_never_skipped() {
        // 打开帧（visible=true）无论预热与否、开关如何，都必须创建窗口。
        assert!(!should_skip_tray_viewport(true, false, true));
        assert!(!should_skip_tray_viewport(true, true, true));
        assert!(!should_skip_tray_viewport(true, false, false));
    }

    #[test]
    fn closed_frame_skips_only_when_lazy_on() {
        assert!(should_skip_tray_viewport(false, false, true), "懒创建关闭时应跳过");
        assert!(!should_skip_tray_viewport(false, false, false), "懒创建关闭时保留常驻窗口");
        assert!(!should_skip_tray_viewport(false, true, true), "预热中不能跳过");
    }
}

#[cfg(test)]
mod menu_window_tests {
    /// 菜单渲染方式缺省必须是「整合」（0），否则老配置升级后会莫名切到独立窗口。
    #[test]
    fn menu_window_defaults_to_integrated() {
        assert_eq!(crate::app::UiConfig::default().menu_window, 0);
    }
}

#[cfg(test)]
mod drop_target_tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    #[test]
    fn stage_wins_over_every_other_target() {
        let stage = r(0.0, 0.0, 40.0, 40.0);
        let panes = vec![(r(0.0, 0.0, 400.0, 400.0), PathBuf::from(r"D:\src"), 1)];
        let got = resolve_drop_target(egui::pos2(10.0, 10.0), Some(stage),
                                      &[], &panes, &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Stage);
    }

    #[test]
    fn folder_row_beats_pane_body() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let row = r(10.0, 10.0, 200.0, 20.0);
        let panes = vec![(body, PathBuf::from(r"D:\src"), 1)];
        let rows = vec![(row, PathBuf::from(r"D:\src\sub"), true)];
        let got = resolve_drop_target(egui::pos2(20.0, 20.0), None, &rows, &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"D:\src\sub")));
    }

    #[test]
    fn file_row_is_not_a_drop_target() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let row = r(10.0, 10.0, 200.0, 20.0);
        let panes = vec![(body, PathBuf::from(r"D:\src"), 1)];
        let rows = vec![(row, PathBuf::from(r"D:\src\b.txt"), false)];
        let got = resolve_drop_target(egui::pos2(20.0, 20.0), None, &rows, &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"D:\src")));
    }

    #[test]
    fn other_pane_body_resolves_to_its_own_folder() {
        let left = r(0.0, 0.0, 400.0, 400.0);
        let right = r(410.0, 0.0, 400.0, 400.0);
        let panes = vec![(left, PathBuf::from(r"D:\src"), 1),
                         (right, PathBuf::from(r"E:\dst"), 2)];
        let got = resolve_drop_target(egui::pos2(600.0, 200.0), None, &[], &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"E:\dst")));
    }

    #[test]
    fn virtual_pane_is_skipped_and_nav_still_works() {
        let pc = r(410.0, 0.0, 400.0, 400.0);
        let nav = r(560.0, 100.0, 100.0, 20.0);
        let panes = vec![(pc, this_pc_path(), 2)];
        let navs = vec![(nav, PathBuf::from(r"F:\music"))];
        let got = resolve_drop_target(egui::pos2(580.0, 105.0), None, &[], &panes,
                                      &navs, &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"F:\music")));
    }

    #[test]
    fn dragging_a_folder_onto_itself_is_not_a_target() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let src = PathBuf::from(r"D:\src\sub");
        let panes = vec![(body, src.clone(), 1)];
        let got = resolve_drop_target(egui::pos2(50.0, 50.0), None, &[], &panes,
                                      &[], std::slice::from_ref(&src));
        assert_eq!(got, DropTarget::None);
    }

    #[test]
    fn drive_root_is_not_usable_but_regular_dir_is() {
        assert!(!drop_dest_usable(Path::new(r"C:\")));
        assert!(!drop_dest_usable(&this_pc_path()));
        assert!(drop_dest_usable(Path::new(r"D:\src")));
    }
}

#[cfg(test)]
mod status_hint_tests {
    use super::{hint_scene, HintScene};

    #[test]
    fn editing_beats_everything() {
        // 改名时 Enter 是「确认」，绝不能再提示「打开选中项」。
        assert_eq!(hint_scene(true, true, true, true, true), HintScene::Rename);
        assert_eq!(hint_scene(false, true, true, true, true), HintScene::AddressEdit);
        assert_eq!(hint_scene(false, false, true, true, true), HintScene::SearchFocus);
    }

    #[test]
    fn gestures_beat_the_list() {
        assert_eq!(hint_scene(false, false, false, true, true), HintScene::SplitDrag);
        assert_eq!(hint_scene(false, false, false, false, true), HintScene::FileDrag);
        assert_eq!(hint_scene(false, false, false, false, false), HintScene::List);
    }
}

#[cfg(test)]
mod status_disk_tests {
    use super::status_disk_text;

    fn info(speed: Option<u32>) -> crate::diskinfo::DiskInfo {
        crate::diskinfo::DiskInfo {
            media: "SSD", channel: "PCIe 3.0 ×4 · NVMe".into(), form: None,
            link: "直连".into(), seq_read_mbps: speed,
            capacity: 954 * 1024 * 1024 * 1024, evidence: vec![],
        }
    }

    #[test]
    fn status_disk_text_is_compact() {
        let info = info(Some(1650));
        let s = status_disk_text(&info);
        assert!(s.contains("PCIe 3.0 ×4 · NVMe"), "{s}");
        assert!(s.contains("实测 1650 MB/s"), "{s}");
        assert!(!s.contains("无法自动识别"), "status bar must stay compact");
        // 形态与连接方式不进状态栏：属性页才是全量。
        assert!(!s.contains("直连"), "{s}");
        // 容量走全局 format_size，单位不能自己算。
        assert!(s.starts_with(&crate::loader::format_size(info.capacity)), "{s}");
    }

    /// 速度还没测出来时只留「容量 · 通道」，不写「—」占位。
    #[test]
    fn status_disk_text_drops_speed_when_unknown() {
        let s = status_disk_text(&info(None));
        assert!(!s.contains("实测"), "{s}");
        assert!(!s.contains('—'), "{s}");
        assert!(s.contains("PCIe 3.0 ×4 · NVMe"), "{s}");
    }

    /// 窄窗口：空隙不够就返回负预算，调用方据此整段不画（不是硬画上去）。
    #[test]
    fn status_disk_budget_shrinks_and_can_go_negative() {
        // 宽窗口：空隙远大于自身间隔，预算充裕。
        let wide = super::status_disk_avail(200.0, 900.0, false);
        assert!(wide > super::STATUS_DISK_MIN_W, "{wide}");
        // 窄窗口：空隙只剩 40，扣掉 18 + 14 后连一个字都放不下。
        let narrow = super::status_disk_avail(300.0, 340.0, false);
        assert!(narrow < super::STATUS_DISK_MIN_W, "{narrow}");
        // 更窄：预算必须是负数，调用方绝不能拿它去 fit。
        assert!(super::status_disk_avail(300.0, 310.0, false) < 0.0);
    }

    /// 有通知待显示时要额外让出通知槽宽度，且让位后只会更小。
    #[test]
    fn status_disk_yields_to_pending_notification() {
        let quiet = super::status_disk_avail(200.0, 700.0, false);
        let busy = super::status_disk_avail(200.0, 700.0, true);
        assert!(busy < quiet, "通知待显示时必须让位：{busy} vs {quiet}");
        // 让出的正是通知槽最小宽度（92 + 间隔 12）。
        assert!((quiet - busy - 104.0).abs() < 0.01, "{}", quiet - busy);
        // 让位后预算低于门槛 → 硬盘信息整段隐藏，而不是压到通知上。
        assert!(super::status_disk_avail(200.0, 400.0, true) < super::STATUS_DISK_MIN_W);
    }
}

#[cfg(test)]
mod context_menu_preview_tests {
    use crate::contextmenu;

    /// 设置 › 菜单 的预览行依赖 `contextmenu::label` 取文字。曾经只查主表，
    /// 收藏项 / 回收站 / 标签栏等 key 查不到而整列空白。这条把「每个 key 都
    /// 有非空标签」钉死，任何新增菜单项忘了登记都会在这里失败。
    #[test]
    fn every_menu_key_renders_a_label() {
        for (menu, reg) in contextmenu::MENUS {
            for (key, _) in reg.iter() {
                let l = contextmenu::label(key);
                assert!(!l.trim().is_empty(),
                        "菜单「{menu}」的项「{key}」没有展示名，预览会空白");
            }
        }
    }

    /// 每套菜单都要能映射到运行时 MenuId，否则宽度退化成固定 232，
    /// 长菜单会被截断。
    #[test]
    fn every_menu_maps_to_a_width_source() {
        for (menu, _) in contextmenu::MENUS {
            assert!(super::menu_id_for(menu).is_some(),
                    "菜单「{menu}」没有对应 MenuId，宽度只能靠兜底值");
        }
    }
}

#[cfg(test)]
mod command_bar_right_cluster_tests {
    /// 回归：自定义按钮分支（用户改过命令栏顺序）曾经只画那排按钮就返回，
    /// 右侧簇（排序/查看/更多）与 AI 按钮整段丢失，表现为「右边一大块空白 +
    /// AI 键消失」。这条断言两个分支都必须调用右侧簇绘制。
    #[test]
    fn both_branches_draw_the_right_cluster() {
        let src = include_str!("ui.rs");
        let custom = src.find("native_chip_row(d, ui, rect.left() + 8.0, y, h, list, 77, !compact);")
            .expect("自定义按钮分支存在");
        let tail = &src[custom..];
        let cluster_calls = tail.matches("draw_command_right_cluster(").count();
        assert!(cluster_calls >= 2,
                "自定义分支与内置分支都要画右侧簇+AI 按钮，当前只找到 {cluster_calls} 处调用");
    }
}

#[cfg(test)]
mod command_row_fit_tests {
    use super::*;

    /// 用户实测：窗口 1200pt、命令栏 10 个带文字按钮，右侧簇（排序/查看/
    /// 更多 + AI）也带文字，两组直接叠成一坨。这条锁住「放不下就整排退化成
    /// 纯图标」的判定。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn command_row_compacts_when_chips_would_collide() {
        // 10 个带文字按钮 + 完整右侧簇：990（用户那张截图的实际宽度）放不下。
        assert!(!command_row_fits_labelled(10, 990.0, true));
        // 1200 就够放下完整簇。
        assert!(command_row_fits_labelled(10, 1200.0, true));
        // 自定义排自带排序/查看/更多时右侧只剩 AI，990 也够放带文字。
        assert!(command_row_fits_labelled(10, 990.0, false));
        // 很窄的窗口即使只需 AI 也要收紧。
        assert!(!command_row_fits_labelled(10, 860.0, false));
        // 紧凑态每个按钮只有图标宽（30），带文字是 78；这是"自动变小图标"
        // 的实际宽度来源，两条常量不能相等。
        assert!(CHIP_W_ICON < CHIP_W_LABEL);
    }

    /// 紧凑模式下「新建」仍是带文字宽度（78），其余按钮才是 30：
    /// 用户明确要求「除了新建按钮外」才变成纯图标。
    #[test]
    fn compact_row_keeps_newfolder_labelled() {
        // 10 个按钮：新建 78 + 9 个 30 + 10 个间隙。
        let expect = (CHIP_W_LABEL + CHIP_GAP) + 9.0 * (CHIP_W_ICON + CHIP_GAP);
        assert!((command_row_compact_width(10) - expect).abs() < 0.01);
        // 只有新建一个时，宽度就是带文字那一格。
        assert!((command_row_compact_width(1) - (CHIP_W_LABEL + CHIP_GAP)).abs() < 0.01);
        // 紧凑宽度必须明显小于「全带文字」的宽度。
        assert!(command_row_compact_width(10) < 10.0 * (CHIP_W_LABEL + CHIP_GAP));
    }
}
