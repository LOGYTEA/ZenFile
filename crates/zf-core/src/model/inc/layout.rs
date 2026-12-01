// ---------------------------------------------------------------------------
// Actions: UI never mutates the tree directly; it emits intents.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuId {
    TabBar,
    /// Tabs that no longer fit in the strip; the payload is the first hidden index.
    TabOverflow(usize),
    TabContext(u64, usize),
    NewItem,
    Sort,
    View,
    More,
    /// 文件列表列头右键：勾选要显示的列（含默认隐藏的扩展名 / 所在位置）。
    ColumnHeader,
    Context(usize),
    NavPane,
    /// 收藏项右键：复用文件菜单的两行四列快捷格，并在第三行放收藏特有项。
    FavItem,
    Blank,
    /// Cascading submenus, opened by hovering a parent row (Win11 behaviour).
    SubNew,
    SubView,
    SubSort,
    /// 「打开」快捷按钮的悬停子菜单：系统 Shell 里所有「用 xxx 打开」动词。
    ShellOpenWith,
    /// 右键菜单里系统 Shell 其余归类动词的子菜单。
    ShellOther,
    /// Compact four-item context menu for a text input.
    /// Payload: 0 = address bar, 1 = search box, 2 = inline rename box.
    Text(u8),
    /// Breadcrumb chevron / ellipsis dropdown. Payload is the index into
    /// `Draw::crumb_dropdowns`, rebuilt each frame by the address bar.
    Crumbs(u8),
    /// 阅读器纯文本 / 代码页专属右键菜单。
    ReaderText,
    /// 阅读器 Markdown 页专属右键菜单（与纯文本完全分离）。
    ReaderMarkdown,
    /// Markdown 右键菜单的「插入文字」子菜单。
    ReaderInsertText,
    /// Markdown 右键菜单的「插入多媒体」子菜单。
    ReaderInsertMedia,
    /// 纯文本右键菜单的「插入」子菜单。
    ReaderInsertPlain,
    /// 「此电脑」里便携设备（MTP/PTP 手机、相机）磁贴的专属菜单。
    /// 目标路径存在 `PressState::context_path`，格式见 `device_at`。
    PortableDevice,
    /// 回收站虚拟页的条目 / 空白区右键菜单。
    Recycle,
    /// 状态栏键位提示条弹出的「当前可用快捷键」菜单。
    Keys,
}

// ---------------------------------------------------------------------------
// Layout blueprint
//
// The settings > Layout page is a real drag-and-drop editor. Every chrome
// element (bar, pane, button, blank) is a "brick" parked in one of five docks;
// the blueprint is the single source of truth. The legacy booleans below are
// DERIVED from it, so old shortcuts / toggles keep working without a second
// state machine. Fixed-size arrays keep `LayoutConfig: Copy` and bound the
// amount of persisted state regardless of how long the user rearranges parts.
// ---------------------------------------------------------------------------

pub const LAYOUT_DOCK_CAP: usize = 6;
pub const LAYOUT_DOCKS: usize = 5;
/// A bar can hold at most this many user-ordered buttons.
pub const LAYOUT_BAR_BUTTON_CAP: usize = 16;
/// Strips parked INSIDE a pane (region snapping), kept as a flat list so
/// LayoutConfig stays Copy and bounded.
pub const LAYOUT_INNER_CAP: usize = 6;
/// Bumped from 1: bars now own an ordered button list. v1 blueprints keep
/// their dock layout and only receive the stock button sets.
pub const LAYOUT_BLUEPRINT_VERSION: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutDock { Top, Bottom, Left, Right, Center }

impl LayoutDock {
    pub const ALL: [LayoutDock; LAYOUT_DOCKS] = [
        LayoutDock::Top, LayoutDock::Bottom, LayoutDock::Left,
        LayoutDock::Right, LayoutDock::Center,
    ];
    pub fn index(self) -> usize {
        match self {
            LayoutDock::Top => 0, LayoutDock::Bottom => 1, LayoutDock::Left => 2,
            LayoutDock::Right => 3, LayoutDock::Center => 4,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LayoutDock::Top => "顶部栏位", LayoutDock::Bottom => "底部栏位",
            LayoutDock::Left => "左侧窗格", LayoutDock::Right => "右侧窗格",
            LayoutDock::Center => "内容栏位",
        }
    }
}

/// Commands a user-dropped button brick can perform in the real shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutButton {
    NewFolder, Refresh, Back, Forward, Up, Copy, Paste, Delete,
    Sort, View, More, Search, Cut, Rename, Share,
}

impl LayoutButton {
    pub fn label(self) -> &'static str {
        match self {
            LayoutButton::NewFolder => "新建", LayoutButton::Refresh => "刷新",
            LayoutButton::Back => "后退", LayoutButton::Forward => "前进",
            LayoutButton::Up => "上一级", LayoutButton::Copy => "复制",
            LayoutButton::Paste => "粘贴", LayoutButton::Delete => "删除",
            LayoutButton::Sort => "排序", LayoutButton::View => "视图",
            LayoutButton::More => "更多", LayoutButton::Search => "搜索",
            LayoutButton::Cut => "剪切", LayoutButton::Rename => "重命名",
            LayoutButton::Share => "共享",
        }
    }

    /// 点开的是**菜单**而不是立刻执行命令。命令栏要在它右边画一个下拉箭头，
    /// 菜单也必须从按钮正下方展开（不是跟着鼠标）。这一份清单同时决定
    /// 箭头、宽度和展开方向，别再各写一套。
    pub fn opens_menu(self) -> bool {
        matches!(self, LayoutButton::NewFolder | LayoutButton::Sort
                     | LayoutButton::View | LayoutButton::More)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[derive(Default)]
pub enum LayoutKind {
    #[default]
    Empty,
    TitleBar,      // 标题 / 标签栏
    AddressBar,    // 地址栏
    DirectoryBar,  // 目录栏
    CommandBar,    // 文件操作栏
    NavPane,       // 导航窗格
    PreviewPane,   // 预览窗格
    Content,       // 内容区
    StatusBar,     // 状态栏
    BlankBar,      // 空白栏
    Spacer,        // 弹性空白
    Separator,     // 分隔线
    Button(LayoutButton),
}


impl LayoutKind {
    pub fn is_empty(self) -> bool { self == LayoutKind::Empty }
    pub fn is_button(self) -> bool { matches!(self, LayoutKind::Button(_)) }
    pub fn label(self) -> &'static str {
        match self {
            LayoutKind::Empty => "", LayoutKind::TitleBar => "标题栏",
            LayoutKind::AddressBar => "地址栏", LayoutKind::DirectoryBar => "目录栏",
            LayoutKind::CommandBar => "文件操作栏", LayoutKind::NavPane => "导航窗格",
            LayoutKind::PreviewPane => "预览窗格", LayoutKind::Content => "内容区",
            LayoutKind::StatusBar => "状态栏", LayoutKind::BlankBar => "空白栏",
            LayoutKind::Spacer => "弹性空白", LayoutKind::Separator => "分隔线",
            LayoutKind::Button(b) => b.label(),
        }
    }
    /// Dock a brick prefers when added by a plain click in the palette.
    pub fn home(self) -> LayoutDock {
        match self {
            LayoutKind::NavPane | LayoutKind::DirectoryBar => LayoutDock::Left,
            LayoutKind::PreviewPane => LayoutDock::Right,
            LayoutKind::Content => LayoutDock::Center,
            LayoutKind::StatusBar => LayoutDock::Bottom,
            _ => LayoutDock::Top,
        }
    }
    pub fn is_pane(self) -> bool {
        matches!(self, LayoutKind::NavPane | LayoutKind::PreviewPane
                     | LayoutKind::DirectoryBar | LayoutKind::Content)
    }
    /// A "long bar" brick. Only these can own the ordered button chips that
    /// the editor lets the user rearrange inside the bar.
    pub fn is_bar(self) -> bool {
        matches!(self, LayoutKind::TitleBar | LayoutKind::AddressBar
                     | LayoutKind::DirectoryBar | LayoutKind::CommandBar
                     | LayoutKind::StatusBar | LayoutKind::BlankBar)
    }
    /// Stock buttons shown in a freshly created bar. Kept here so the model
    /// owns the default appearance and the shell never hard-codes a second
    /// copy of the button order.
    pub fn default_buttons(self) -> &'static [LayoutButton] {
        use LayoutButton::*;
        match self {
            LayoutKind::AddressBar => &[Back, Forward, Up, Refresh, Search],
            LayoutKind::CommandBar =>
                &[NewFolder, Cut, Copy, Paste, Rename, Share, Delete, Sort, View, More],
            _ => &[],
        }
    }
}

/// A user button parked INSIDE a bar. It has its own stable id so the editor's
/// per-button position animation survives reorders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBarButton { pub btn: LayoutButton, pub id: u8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBlock {
    pub kind: LayoutKind,
    pub id: u8,
    /// Ordered, compact list of buttons inside this bar (only `is_bar()`
    /// bricks use it). `None` slots are always trailing.
    #[serde(default = "LayoutConfig::empty_buttons")]
    pub buttons: [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP],
    /// True when the user dropped this strip on the seam as a FULL-WIDTH row
    /// (above the side panes). Title / address bars are always full width.
    #[serde(default)]
    pub full: bool,
}

impl Default for LayoutBlock {
    fn default() -> Self {
        LayoutBlock {
            kind: LayoutKind::Empty, id: 0,
            buttons: [None; LAYOUT_BAR_BUTTON_CAP], full: false,
        }
    }
}

impl LayoutBlock {
    /// A row that owns the whole window width, from the left edge to the right
    /// edge. The two stock chrome rows are full width by definition; any other
    /// strip becomes one when the editor snaps it to the full-row seam.
    pub fn full_width(self) -> bool {
        self.full || matches!(self.kind, LayoutKind::TitleBar | LayoutKind::AddressBar)
    }
}

/// A strip anchored to one edge of a pane brick. `edge`: 0 top, 1 right,
/// 2 bottom, 3 left. This is the "region snapping" feature: a bar can live
/// INSIDE the content / navigation / preview pane instead of in an outer dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutInner {
    pub pane: u8,
    pub edge: u8,
    pub kind: LayoutKind,
    pub id: u8,
    /// An inner blank / status bar is a real button container too.
    #[serde(default = "LayoutConfig::empty_buttons")]
    pub buttons: [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutDockState { pub items: [LayoutBlock; LAYOUT_DOCK_CAP] }

impl Default for LayoutDockState {
    fn default() -> Self { LayoutDockState { items: [LayoutBlock::default(); LAYOUT_DOCK_CAP] } }
}

impl LayoutDockState {
    /// Compact, ordered list of real bricks (empties are always trailing).
    pub fn list(&self) -> Vec<LayoutBlock> {
        self.items.iter().copied().filter(|b| !b.kind.is_empty()).collect()
    }
    fn write(&mut self, list: &[LayoutBlock]) {
        self.items = [LayoutBlock::default(); LAYOUT_DOCK_CAP];
        for (i, b) in list.iter().take(LAYOUT_DOCK_CAP).enumerate() { self.items[i] = *b; }
    }
}

fn lb(kind: LayoutKind, id: u8) -> LayoutBlock {
    LayoutBlock { kind, id, buttons: [None; LAYOUT_BAR_BUTTON_CAP], full: false }
}

/// Persistent, user-editable shell layout. It lives in the core model so the
/// settings editor can send the whole configuration through a single Action
/// instead of a bag of loosely coupled primitives.
///
/// Widths mirror `theme::{NAV_W, PREVIEW_W}`; the core component deliberately
/// has no dependency on the shell's theme module.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutConfig {
    /// false = address row above the file-operation row; true = swapped.
    pub command_first: bool,
    /// false = navigation on the left / preview on the right; true = mirrored.
    pub swap_panes: bool,
    pub show_nav: bool,
    pub show_preview: bool,
    pub show_status: bool,
    pub nav_width: f32,
    pub preview_width: f32,
    /// Drag-and-drop blueprint. Old state files lack this field and receive
    /// the Win11 default blueprint, then `migrate_legacy()` folds in their
    /// legacy toggles.
    #[serde(default = "LayoutConfig::default_blueprint")]
    pub docks: [LayoutDockState; LAYOUT_DOCKS],
    #[serde(default = "LayoutConfig::default_next_id")]
    pub next_id: u8,
    #[serde(default)]
    pub blueprint_version: u8,
    /// Strips parked inside panes (region snapping). Empty for old saves.
    #[serde(default = "LayoutConfig::empty_inners")]
    pub inners: [Option<LayoutInner>; LAYOUT_INNER_CAP],
    /// 拖拽吸附开关。true（默认）= 靠近边缘/空位就磁吸到最近落点；
    /// false = 只在松手点明确落在某砖/条区域时才落，不做就近磁吸、不做
    /// 缝线趋势消歧——完全按用户的精确落点。
    #[serde(default = "LayoutConfig::default_snap")]
    pub snap: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        let mut s = Self {
            command_first: false, swap_panes: false,
            show_nav: true, show_preview: true, show_status: true,
            nav_width: 224.0, preview_width: 288.0,
            docks: Self::default_blueprint(),
            next_id: Self::default_next_id(),
            blueprint_version: LAYOUT_BLUEPRINT_VERSION,
            inners: Self::empty_inners(),
            snap: true,
        };
        s.sync_legacy();
        s
    }
}

impl LayoutConfig {
    fn default_snap() -> bool { true }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn drag_values_are_clamped() {
        let l = LayoutConfig { nav_width: -40.0, preview_width: 9999.0, ..Default::default() };
        let c = l.clamped();
        assert_eq!(c.nav_width, LayoutConfig::NAV_MIN);
        assert_eq!(c.preview_width, LayoutConfig::PREVIEW_MAX);
        assert!(c.show_nav && c.show_preview && c.show_status);
        assert!(!c.command_first && !c.swap_panes);
    }

    #[test]
    fn layout_survives_json_round_trip() {
        let l = LayoutConfig {
            command_first: true, swap_panes: true, show_nav: false,
            show_preview: true, show_status: false,
            nav_width: 301.5, preview_width: 402.5,
            ..Default::default()
        };
        let s = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(l, back);
    }

    #[test]
    fn snap_is_on_by_default_and_survives_round_trip() {
        assert!(LayoutConfig::default().snap, "吸附默认开启");
        let l = LayoutConfig { snap: false, ..Default::default() };
        let s = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&s).unwrap();
        assert!(!back.snap);
        // 老 state.json 缺 snap 字段 → serde 默认 true。
        let old = r#"{"command_first":false,"swap_panes":false,"show_nav":true,"show_preview":true,"show_status":true,"nav_width":224.0,"preview_width":288.0}"#;
        let parsed: LayoutConfig = serde_json::from_str(old).unwrap();
        assert!(parsed.snap, "缺字段回退默认开启吸附");
    }

    #[test]
    fn default_blueprint_is_the_win11_shell() {
        let l = LayoutConfig::default();
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "地址栏", "文件操作栏"]);
        assert_eq!(l.blocks(LayoutDock::Left)[0].kind, LayoutKind::NavPane);
        assert_eq!(l.blocks(LayoutDock::Right)[0].kind, LayoutKind::PreviewPane);
        assert_eq!(l.blocks(LayoutDock::Center)[0].kind, LayoutKind::Content);
        assert_eq!(l.blocks(LayoutDock::Bottom)[0].kind, LayoutKind::StatusBar);
        assert!(l.show_nav && l.show_preview && l.show_status);
        assert_eq!(l.block_count(), 7);
    }

    #[test]
    fn dropping_on_occupied_slot_shifts_neighbours() {
        let mut l = LayoutConfig::default();
        let id = l.add(LayoutKind::Button(LayoutButton::Refresh), LayoutDock::Top, 1).unwrap();
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "刷新", "地址栏", "文件操作栏"]);
        assert!(l.move_to(id, LayoutDock::Top, 3));
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "地址栏", "刷新", "文件操作栏"]);
    }

    #[test]
    fn full_dock_refuses_instead_of_jumping_to_another_dock() {
        let mut l = LayoutConfig::default();
        // 清空 Top 再填充到上限，避免默认 blueprint 的 Top 已有积木干扰计数。
        while let Some(b) = l.blocks(LayoutDock::Top).first().copied() { l.remove(b.id); }
        for _ in 0..LAYOUT_DOCK_CAP {
            assert!(l.add(LayoutKind::BlankBar, LayoutDock::Top, 99).is_some());
        }
        assert_eq!(l.blocks(LayoutDock::Top).len(), LAYOUT_DOCK_CAP);
        let before_top: Vec<_> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind).collect();
        let before_count = l.block_count();
        // 满后插入被拒绝：Top 不变，也不会把积木挤到别的 dock（自由停靠）。
        assert!(l.add(LayoutKind::Separator, LayoutDock::Top, 0).is_none());
        assert_eq!(l.blocks(LayoutDock::Top).len(), LAYOUT_DOCK_CAP);
        assert_eq!(l.blocks(LayoutDock::Top).iter().map(|b| b.kind).collect::<Vec<_>>(),
                   before_top);
        assert_eq!(l.block_count(), before_count, "满了不能把别的积木挤走");
    }

    #[test]
    fn removing_a_pane_updates_legacy_toggles() {
        let mut l = LayoutConfig::default();
        let id = l.blocks(LayoutDock::Left)[0].id;
        assert!(l.remove(id));
        assert!(!l.show_nav);
        let sid = l.blocks(LayoutDock::Bottom)[0].id;
        assert!(l.remove(sid));
        assert!(!l.show_status);
    }

    #[test]
    fn reordering_top_rows_swaps_command_first() {
        let mut l = LayoutConfig::default();
        assert!(!l.command_first);
        let id = l.blocks(LayoutDock::Top)[2].id;
        l.move_to(id, LayoutDock::Top, 1);
        l.sync_legacy();
        assert!(l.command_first);
    }

    #[test]
    fn region_snapping_strips_survive_clamp_and_json() {
        let mut l = LayoutConfig::default();
        let content = l.blocks(LayoutDock::Center)[0].id;
        let nav = l.blocks(LayoutDock::Left)[0].id;
        assert!(l.add_inner(content, 0, LayoutKind::CommandBar).is_some());
        assert!(l.add_inner(nav, 2, LayoutKind::BlankBar).is_some());
        assert_eq!(l.inner_strips(content, 0).len(), 1);
        assert_eq!(l.all_inners().len(), 2);
        assert_eq!(l.block_count(), LayoutConfig::default().block_count() + 2);
        let c = l.clamped();
        assert_eq!(c.all_inners().len(), 2);
        let json = serde_json::to_string(&c).unwrap();
        let back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.all_inners().len(), 2);
        // Removing the pane takes its anchored strips with it.
        let mut gone = c;
        assert!(gone.remove(content));
        assert!(gone.inner_strips(content, 0).is_empty());
        assert_eq!(gone.all_inners().len(), 1);
    }

    #[test]
    fn inner_strip_can_move_or_be_removed_by_id() {
        let mut l = LayoutConfig::default();
        let content = l.blocks(LayoutDock::Center)[0].id;
        let nav = l.blocks(LayoutDock::Left)[0].id;
        let id = l.add_inner(content, 0, LayoutKind::StatusBar).unwrap();
        assert_eq!(l.find_inner(id).unwrap().pane, content);
        assert!(l.move_inner(id, nav, 3));
        assert_eq!(l.inner_strips(nav, 3).len(), 1);
        assert!(l.inner_strips(content, 0).is_empty());
        assert!(l.remove(id));
        assert!(l.all_inners().is_empty());
    }

    #[test]
    fn migration_honours_legacy_toggles() {
        let mut l = LayoutConfig {
            show_nav: false, show_preview: true, show_status: false,
            command_first: true, swap_panes: true,
            blueprint_version: 0, ..Default::default()
        };
        l.migrate_legacy();
        assert_eq!(l.blueprint_version, LAYOUT_BLUEPRINT_VERSION);
        assert!(!l.has(LayoutKind::NavPane));
        assert!(!l.has(LayoutKind::StatusBar));
        assert!(l.has(LayoutKind::PreviewPane));
        assert!(l.command_first && l.swap_panes);
        assert_eq!(l.find_kind(LayoutKind::PreviewPane).unwrap().0, LayoutDock::Left);
    }

    #[test]
    fn normalise_deduplicates_and_clamps_ids() {
        let mut l = LayoutConfig::default();
        l.docks[LayoutDock::Top.index()].items[3] =
            lb(LayoutKind::Button(LayoutButton::Back), 1); // duplicate id
        l.next_id = 0;
        let c = l.clamped();
        let ids: Vec<u8> = c.blocks(LayoutDock::Top).iter().map(|b| b.id).collect();
        let mut uniq = ids.clone();
        uniq.sort_unstable(); uniq.dedup();
        assert_eq!(ids.len(), uniq.len());
        assert!(c.next_id > *uniq.iter().max().unwrap());
    }

    #[test]
    fn default_bars_have_ordered_buttons() {
        let l = LayoutConfig::default();
        let addr = l.blocks(LayoutDock::Top)[1];
        let cmd = l.blocks(LayoutDock::Top)[2];
        assert_eq!(addr.buttons.iter().flatten().map(|x| x.btn.label()).collect::<Vec<_>>(),
                   vec!["后退", "前进", "上一级", "刷新", "搜索"]);
        assert_eq!(cmd.buttons.iter().flatten().count(), 10);
        assert!(l.bar_buttons(addr.id).iter().map(|x| x.id).all(|id| id > 0));
    }

    #[test]
    fn bar_buttons_can_be_reordered_and_moved_between_bars() {
        let mut l = LayoutConfig::default();
        let (a, c) = (l.blocks(LayoutDock::Top)[1].id, l.blocks(LayoutDock::Top)[2].id);
        let first = l.bar_buttons(a)[0].id;
        assert!(l.move_bar_button(first, a, 3));
        assert_eq!(l.bar_buttons(a)[2].btn, LayoutButton::Back);
        assert!(l.move_bar_button(first, c, 0));
        assert_eq!(l.bar_buttons(c)[0].btn, LayoutButton::Back);
        assert_eq!(l.bar_buttons(a).len(), 4);
        assert_eq!(l.find_bar_button(first).unwrap().0, c);
    }

    #[test]
    fn removing_a_bar_button_keeps_the_rest_in_order() {
        let mut l = LayoutConfig::default();
        let a = l.blocks(LayoutDock::Top)[1].id;
        let mid = l.bar_buttons(a)[1].id;
        assert_eq!(l.remove_bar_button(mid), Some(LayoutButton::Forward));
        assert_eq!(l.bar_buttons(a).iter().map(|x| x.btn.label()).collect::<Vec<_>>(),
                   vec!["后退", "上一级", "刷新", "搜索"]);
    }

    #[test]
    fn v1_blueprint_keeps_docks_and_gets_default_bar_buttons() {
        let mut l = LayoutConfig::default();
        // Simulate a v1 file: no chips, custom dock order, old version.
        for d in LayoutDock::ALL {
            let di = d.index();
            for i in 0..LAYOUT_DOCK_CAP { l.docks[di].items[i].buttons = LayoutConfig::empty_buttons(); }
        }
        l.next_id = 8;
        l.blueprint_version = 1;
        let sep = l.add(LayoutKind::Separator, LayoutDock::Top, 0).unwrap();
        let before_top: Vec<u8> = l.blocks(LayoutDock::Top).iter().map(|b| b.id).collect();
        l.migrate_legacy();
        assert_eq!(l.blueprint_version, LAYOUT_BLUEPRINT_VERSION);
        assert_eq!(l.blocks(LayoutDock::Top).iter().map(|b| b.id).collect::<Vec<_>>(), before_top);
        assert!(l.find_id(sep).is_some());
        let addr = l.find_kind(LayoutKind::AddressBar).unwrap();
        assert_eq!(l.bar_buttons(l.blocks(addr.0)[addr.1].id).len(), 5);
    }

    #[test]
    fn full_row_and_blank_bar_buttons_survive_round_trip() {
        let mut l = LayoutConfig::default();
        // A bar snapped to the seam owns the whole window width.
        let id = l.add_full(LayoutKind::BlankBar, LayoutDock::Top, 2, true).unwrap();
        assert!(l.find_id(id).unwrap().2.full_width());
        // A blank bar is a real button container.
        assert!(l.bar_buttons(id).is_empty());
        assert!(l.insert_bar_button(id, 0, LayoutButton::Refresh).is_some());
        assert_eq!(l.bar_buttons(id).len(), 1);
        let json = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert!(back.find_id(id).unwrap().2.full_width());
        assert_eq!(back.bar_buttons(id)[0].btn, LayoutButton::Refresh);
        // A pane can never be marked as a full row.
        let pane = l.find_kind(LayoutKind::Content).unwrap();
        let pid = l.blocks(pane.0)[pane.1].id;
        l.set_full(pid, true);
        assert!(!l.clamped().find_id(pid).unwrap().2.full);
    }

    #[test]
    fn inner_blank_bar_is_a_button_container() {
        let mut l = LayoutConfig::default();
        let (dk, idx) = l.find_kind(LayoutKind::Content).unwrap();
        let pane = l.blocks(dk)[idx].id;
        let id = l.add_inner(pane, 0, LayoutKind::BlankBar).unwrap();
        assert!(l.insert_bar_button(id, 0, LayoutButton::Refresh).is_some());
        let btn_id = l.bar_buttons(id)[0].id;
        assert_eq!(l.find_bar_button(btn_id).map(|x| x.0), Some(id));
        let json = serde_json::to_string(&l).unwrap();
        let mut back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.bar_buttons(id)[0].btn, LayoutButton::Refresh);
        assert_eq!(back.remove_bar_button(btn_id), Some(LayoutButton::Refresh));
        assert!(back.bar_buttons(id).is_empty());
    }
}

impl LayoutConfig {
    pub const NAV_MIN: f32 = 160.0;
    pub const NAV_MAX: f32 = 360.0;
    pub const PREVIEW_MIN: f32 = 220.0;
    pub const PREVIEW_MAX: f32 = 480.0;

    pub fn default_next_id() -> u8 { 23 }
    pub fn empty_buttons() -> [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP] {
        [None; LAYOUT_BAR_BUTTON_CAP]
    }

    fn seeded(kind: LayoutKind, id: u8, next: &mut u8) -> LayoutBlock {
        let mut b = lb(kind, id);
        for (i, btn) in kind.default_buttons().iter().enumerate() {
            b.buttons[i] = Some(LayoutBarButton { btn: *btn, id: *next });
            *next = next.wrapping_add(1).max(1);
        }
        b
    }

    /// The stock Win11 arrangement: title / address / command on top, nav on
    /// the left, preview on the right, status at the bottom, content centred.
    /// Address and command bars carry their real buttons as an ordered list.
    pub fn default_blueprint() -> [LayoutDockState; LAYOUT_DOCKS] {
        let mut d = [LayoutDockState::default(); LAYOUT_DOCKS];
        let mut next: u8 = 8;
        d[LayoutDock::Top.index()].items[0] = Self::seeded(LayoutKind::TitleBar, 1, &mut next);
        d[LayoutDock::Top.index()].items[1] = Self::seeded(LayoutKind::AddressBar, 2, &mut next);
        d[LayoutDock::Top.index()].items[2] = Self::seeded(LayoutKind::CommandBar, 3, &mut next);
        d[LayoutDock::Left.index()].items[0] = lb(LayoutKind::NavPane, 4);
        d[LayoutDock::Right.index()].items[0] = lb(LayoutKind::PreviewPane, 5);
        d[LayoutDock::Center.index()].items[0] = lb(LayoutKind::Content, 6);
        d[LayoutDock::Bottom.index()].items[0] = lb(LayoutKind::StatusBar, 7);
        d
    }

    pub fn dock(&self, dock: LayoutDock) -> &LayoutDockState { &self.docks[dock.index()] }
    pub fn blocks(&self, dock: LayoutDock) -> Vec<LayoutBlock> { self.dock(dock).list() }
    pub fn block_count(&self) -> usize {
        LayoutDock::ALL.iter().map(|d| self.blocks(*d).len()).sum::<usize>()
            + self.all_inners().len()
    }
    pub fn has(&self, kind: LayoutKind) -> bool { self.find_kind(kind).is_some() }
    pub fn find_kind(&self, kind: LayoutKind) -> Option<(LayoutDock, usize)> {
        for d in LayoutDock::ALL {
            if let Some(i) = self.blocks(d).iter().position(|b| b.kind == kind) { return Some((d, i)); }
        }
        None
    }
    pub fn find_id(&self, id: u8) -> Option<(LayoutDock, usize, LayoutBlock)> {
        for d in LayoutDock::ALL {
            if let Some(i) = self.blocks(d).iter().position(|b| b.id == id) {
                return Some((d, i, self.blocks(d)[i]));
            }
        }
        None
    }

    // ---- region snapping: strips parked inside a pane --------------------
    pub fn empty_inners() -> [Option<LayoutInner>; LAYOUT_INNER_CAP] {
        [None; LAYOUT_INNER_CAP]
    }

    pub fn inner_strips(&self, pane: u8, edge: u8) -> Vec<LayoutInner> {
        self.inners.iter().flatten().copied()
            .filter(|x| x.pane == pane && x.edge == edge && !x.kind.is_empty())
            .collect()
    }
    pub fn all_inners(&self) -> Vec<LayoutInner> {
        self.inners.iter().flatten().copied().filter(|x| !x.kind.is_empty()).collect()
    }
    pub fn find_inner(&self, id: u8) -> Option<LayoutInner> {
        self.inners.iter().flatten().copied().find(|x| x.id == id)
    }
    /// Park a strip on a pane edge. Full lists make room by dropping the oldest
    /// strip on that same edge, so a drop is never silently ignored.
    pub fn add_inner(&mut self, pane: u8, edge: u8, kind: LayoutKind) -> Option<u8> {
        if kind.is_empty() || self.find_id(pane).is_none() { return None; }
        let id = self.fresh_id();
        let slot = self.inners.iter().position(|x| x.is_none())
            .or_else(|| self.inners.iter().position(|x| x.map(|y| y.pane == pane && y.edge == edge).unwrap_or(false)))
            .unwrap_or(LAYOUT_INNER_CAP - 1);
        self.inners[slot] = Some(LayoutInner {
            pane, edge: edge.min(3), kind, id,
            buttons: Self::empty_buttons(),
        });
        Some(id)
    }
    pub fn remove_inner(&mut self, id: u8) -> bool {
        for slot in self.inners.iter_mut() {
            if slot.map(|x| x.id == id).unwrap_or(false) { *slot = None; return true; }
        }
        false
    }
    pub fn move_inner(&mut self, id: u8, pane: u8, edge: u8) -> bool {
        let Some(x) = self.find_inner(id) else { return false; };
        if self.find_id(pane).is_none() { return false; }
        if let Some(slot) = self.inners.iter_mut().find(|s| s.map(|y| y.id == id).unwrap_or(false)) {
            *slot = Some(LayoutInner {
                pane, edge: edge.min(3), kind: x.kind, id, buttons: x.buttons,
            });
            return true;
        }
        false
    }

    /// Every id currently in use: blocks, buttons inside bars, inner strips.
    fn all_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = LayoutDock::ALL.iter()
            .flat_map(|d| self.blocks(*d))
            .flat_map(|b| {
                let mut ids = vec![b.id];
                ids.extend(b.buttons.iter().flatten().map(|x| x.id));
                ids
            }).collect();
        for x in self.all_inners() {
            v.push(x.id);
            v.extend(x.buttons.iter().flatten().map(|b| b.id));
        }
        v.sort_unstable();
        v
    }

    fn fresh_id(&mut self) -> u8 {
        let used = self.all_ids();
        for _ in 0..255 {
            let id = self.next_id.max(1);
            self.next_id = if id == 254 { 1 } else { id + 1 };
            if !used.contains(&id) { return id; }
        }
        1
    }

    fn block_mut(&mut self, id: u8) -> Option<&mut LayoutBlock> {
        let mut at: Option<(usize, usize)> = None;
        'outer: for d in 0..LAYOUT_DOCKS {
            for i in 0..LAYOUT_DOCK_CAP {
                let b = &self.docks[d].items[i];
                if !b.kind.is_empty() && b.id == id { at = Some((d, i)); break 'outer; }
            }
        }
        let (d, i) = at?;
        Some(&mut self.docks[d].items[i])
    }

    /// Ordered chips of one bar, whether it lives in a dock or is parked
    /// inside a pane by region snapping.
    pub fn bar_buttons(&self, bar_id: u8) -> Vec<LayoutBarButton> {
        if let Some((_, _, b)) = self.find_id(bar_id) {
            return b.buttons.iter().flatten().copied().collect();
        }
        self.find_inner(bar_id)
            .map(|x| x.buttons.iter().flatten().copied().collect())
            .unwrap_or_default()
    }

    pub fn find_bar_button(&self, btn_id: u8) -> Option<(u8, usize, LayoutButton)> {
        for d in LayoutDock::ALL {
            for b in self.blocks(d) {
                if let Some(i) = b.buttons.iter()
                    .position(|x| x.map(|y| y.id == btn_id).unwrap_or(false))
                {
                    return Some((b.id, i, b.buttons[i].unwrap().btn));
                }
            }
        }
        for x in self.all_inners() {
            if let Some(i) = x.buttons.iter()
                .position(|b| b.map(|y| y.id == btn_id).unwrap_or(false))
            {
                return Some((x.id, i, x.buttons[i].unwrap().btn));
            }
        }
        None
    }

    fn write_bar_buttons(&mut self, bar_id: u8, list: &[LayoutBarButton]) -> bool {
        if let Some(b) = self.block_mut(bar_id) {
            if !b.kind.is_bar() { return false; }
            b.buttons = Self::empty_buttons();
            for (i, x) in list.iter().take(LAYOUT_BAR_BUTTON_CAP).enumerate() {
                b.buttons[i] = Some(*x);
            }
            return true;
        }
        if let Some(x) = self.inners.iter_mut().flatten().find(|x| x.id == bar_id) {
            if !x.kind.is_bar() { return false; }
            x.buttons = Self::empty_buttons();
            for (i, b) in list.iter().take(LAYOUT_BAR_BUTTON_CAP).enumerate() {
                x.buttons[i] = Some(*b);
            }
            return true;
        }
        false
    }

    /// Insert a button into a bar at gap index. A full bar makes room by
    /// moving its last chip into the emptiest other bar (never silently lost).
    pub fn insert_bar_button(&mut self, bar_id: u8, gap: usize, btn: LayoutButton) -> Option<u8> {
        let id = self.fresh_id();
        self.insert_bar_button_with_id(bar_id, gap, btn, id).then_some(id)
    }

    fn insert_bar_button_with_id(
        &mut self, bar_id: u8, gap: usize, btn: LayoutButton, id: u8,
    ) -> bool {
        let mut list = self.bar_buttons(bar_id);
        if list.len() >= LAYOUT_BAR_BUTTON_CAP {
            if let Some(evicted) = list.pop() {
                let mut best: Option<(u8, usize)> = None;
                for d in LayoutDock::ALL {
                    for b in self.blocks(d) {
                        if !b.kind.is_bar() || b.id == bar_id { continue; }
                        let n = self.bar_buttons(b.id).len();
                        if n >= LAYOUT_BAR_BUTTON_CAP { continue; }
                        if best.is_none_or(|(_, m)| n < m) { best = Some((b.id, n)); }
                    }
                }
                if let Some((other, _)) = best {
                    let mut ol = self.bar_buttons(other);
                    ol.push(evicted);
                    self.write_bar_buttons(other, &ol);
                } else {
                    // No bar has room: park it as a standalone button brick.
                    self.add(LayoutKind::Button(evicted.btn), LayoutDock::Top, usize::MAX);
                }
            }
        }
        let g = gap.min(list.len());
        list.insert(g, LayoutBarButton { btn, id });
        self.write_bar_buttons(bar_id, &list)
    }

    pub fn remove_bar_button(&mut self, btn_id: u8) -> Option<LayoutButton> {
        let (bar_id, _, btn) = self.find_bar_button(btn_id)?;
        let mut list = self.bar_buttons(bar_id);
        let i = list.iter().position(|x| x.id == btn_id)?;
        list.remove(i);
        self.write_bar_buttons(bar_id, &list);
        self.sync_legacy();
        Some(btn)
    }

    /// Reorder a chip inside a bar, or move it into another bar. `gap` is a
    /// GAP index (0..=len) in the destination bar AFTER the source is removed.
    pub fn move_bar_button(&mut self, btn_id: u8, bar_id: u8, gap: usize) -> bool {
        let Some((old_bar, old_idx, btn)) = self.find_bar_button(btn_id) else { return false; };
        {
            let mut l = self.bar_buttons(old_bar);
            l.remove(old_idx);
            self.write_bar_buttons(old_bar, &l);
        }
        let adj = if old_bar == bar_id && old_idx < gap { gap.saturating_sub(1) } else { gap };
        let ok = self.insert_bar_button_with_id(bar_id, adj, btn, btn_id);
        self.sync_legacy();
        ok
    }

    /// v1 blueprints had no per-bar buttons. Give each stock bar its default
    /// chips without touching the user's dock arrangement.
    fn seed_bar_buttons(&mut self) {
        let mut next = self.next_id.max(8);
        let used = self.all_ids();
        for d in LayoutDock::ALL {
            let di = d.index();
            for i in 0..LAYOUT_DOCK_CAP {
                let b = &self.docks[di].items[i];
                if b.kind.is_empty() || !b.kind.is_bar() { continue; }
                if b.buttons.iter().any(|x| x.is_some()) { continue; }
                let defaults = b.kind.default_buttons();
                if defaults.is_empty() { continue; }
                let mut block = self.docks[di].items[i];
                for (k, btn) in defaults.iter().enumerate() {
                    while used.contains(&next) || next == 0 { next = next.wrapping_add(1).max(1); }
                    block.buttons[k] = Some(LayoutBarButton { btn: *btn, id: next });
                    next = next.wrapping_add(1).max(1);
                }
                self.docks[di].items[i] = block;
            }
        }
        self.next_id = next;
    }

    /// Insert at `index`, shifting occupants to the right. When the dock is
    /// full the last brick is re-homed into the emptiest other dock first:
    /// that is the "auto make room" behaviour of the editor.
    fn insert_raw(&mut self, dock: LayoutDock, index: usize, block: LayoutBlock) -> bool {
        let di = dock.index();
        let mut list = self.docks[di].list();
        // 自由停靠：目标 dock 已满时不再把末尾那块「挤到别的 dock」（那会让
        // 用户看到积木莫名跳走）。满了就拒绝这次插入，用户先移除再放。
        if list.len() >= LAYOUT_DOCK_CAP { return false; }
        let i = index.min(list.len());
        list.insert(i, block);
        self.docks[di].write(&list);
        true
    }

    pub fn add(&mut self, kind: LayoutKind, dock: LayoutDock, index: usize) -> Option<u8> {
        if kind.is_empty() { return None; }
        let id = self.fresh_id();
        if !self.insert_raw(dock, index, lb(kind, id)) { return None; }
        self.sync_legacy();
        Some(id)
    }

    /// Add a strip that owns the whole window width (smart full-row snapping).
    pub fn add_full(&mut self, kind: LayoutKind, dock: LayoutDock,
                    index: usize, full: bool) -> Option<u8> {
        let id = self.add(kind, dock, index)?;
        if full { self.set_full(id, true); }
        Some(id)
    }

    /// Change whether one strip spans the full window width.
    pub fn set_full(&mut self, id: u8, full: bool) -> bool {
        let Some(b) = self.block_mut(id) else { return false; };
        if b.full == full { return false; }
        b.full = full;
        true
    }

    /// Move an existing brick. `index` is a GAP index (0..=len), so dropping
    /// on an occupied slot inserts before it instead of overwriting it.
    pub fn move_to(&mut self, id: u8, dock: LayoutDock, index: usize) -> bool {
        let Some((old_dock, old_idx, block)) = self.find_id(id) else { return false; };
        // 目标 dock 已满且不是同一个 dock：拒绝，别把积木弄丢（remove 后插不进）。
        if old_dock != dock && self.blocks(dock).len() >= LAYOUT_DOCK_CAP { return false; }
        if !self.remove(id) { return false; }
        let adj = if old_dock == dock && old_idx < index { index.saturating_sub(1) } else { index };
        if !self.insert_raw(dock, adj, block) {
            // 极少见：同一 dock 重排时不会满；若真失败，把积木放回原处不丢。
            self.insert_raw(old_dock, old_idx, block);
            return false;
        }
        self.sync_legacy();
        true
    }

    pub fn remove(&mut self, id: u8) -> bool {
        for d in LayoutDock::ALL {
            let mut list = self.blocks(d);
            if let Some(i) = list.iter().position(|b| b.id == id) {
                list.remove(i);
                self.docks[d.index()].write(&list);
                // Strips anchored to a removed pane go away with it.
                for slot in self.inners.iter_mut() {
                    if slot.map(|x| x.pane == id).unwrap_or(false) { *slot = None; }
                }
                self.sync_legacy();
                return true;
            }
        }
        if self.remove_inner(id) { self.sync_legacy(); return true; }
        false
    }

    /// Toggles used by the appearance page: add / remove the pane brick rather
    /// than a detached boolean, so the editor and the toggle never disagree.
    pub fn toggle_kind(&mut self, kind: LayoutKind, dock: LayoutDock) {
        if let Some(i) = self.blocks(dock).iter().position(|b| b.kind == kind) {
            let id = self.blocks(dock)[i].id;
            self.remove(id);
        } else {
            self.add(kind, dock, usize::MAX);
        }
    }

    /// Compact every dock, repair ids, clamp widths. Never trusts a dragged or
    /// deserialised value.
    pub fn normalize(&mut self) {
        self.nav_width = self.nav_width.clamp(Self::NAV_MIN, Self::NAV_MAX);
        self.preview_width = self.preview_width.clamp(Self::PREVIEW_MIN, Self::PREVIEW_MAX);
        let mut seen: Vec<u8> = Vec::new();
        for d in LayoutDock::ALL {
            let mut out: Vec<LayoutBlock> = Vec::new();
            for mut b in self.docks[d.index()].list() {
                if b.kind.is_empty() { continue; }
                // Panes and standalone buttons can never own a full-width row.
                if b.full && !b.kind.is_bar() { b.full = false; }
                if b.id == 0 || seen.contains(&b.id) { b.id = 0; }
                if b.id == 0 {
                    for candidate in 1u8..255 {
                        if !seen.contains(&candidate) { b.id = candidate; break; }
                    }
                }
                seen.push(b.id);
                if b.kind.is_bar() {
                    for slot in b.buttons.iter_mut().flatten() {
                        if slot.id == 0 || seen.contains(&slot.id) {
                            for candidate in 1u8..255 {
                                if !seen.contains(&candidate) { slot.id = candidate; break; }
                            }
                        }
                        seen.push(slot.id);
                    }
                }
                out.push(b);
            }
            self.docks[d.index()].write(&out);
        }
        // Inner strips: drop the ones whose pane vanished, repair duplicate ids.
        let mut out: Vec<Option<LayoutInner>> = Vec::new();
        for slot in self.inners.iter() {
            let Some(mut x) = *slot else { continue; };
            if x.kind.is_empty() || x.id == 0 || seen.contains(&x.id)
                || self.find_id(x.pane).is_none() {
                if x.id == 0 || seen.contains(&x.id) {
                    for candidate in 1u8..255 {
                        if !seen.contains(&candidate) { x.id = candidate; break; }
                    }
                }
                if self.find_id(x.pane).is_none() || x.kind.is_empty() { continue; }
            }
            x.edge = x.edge.min(3);
            seen.push(x.id);
            if x.kind.is_bar() {
                for b in x.buttons.iter_mut().flatten() {
                    if b.id == 0 || seen.contains(&b.id) {
                        for candidate in 1u8..255 {
                            if !seen.contains(&candidate) { b.id = candidate; break; }
                        }
                    }
                    seen.push(b.id);
                }
            }
            out.push(Some(x));
        }
        while out.len() < LAYOUT_INNER_CAP { out.push(None); }
        out.truncate(LAYOUT_INNER_CAP);
        self.inners.copy_from_slice(&out);
        let max_id = seen.iter().copied().max().unwrap_or(7);
        if self.next_id <= max_id { self.next_id = max_id.saturating_add(1).max(1); }
        if self.next_id == 255 { self.next_id = 1; }
        self.blueprint_version = LAYOUT_BLUEPRINT_VERSION;
    }

    /// Derive the legacy booleans from the blueprint (never the other way
    /// round, except once during state-file migration).
    pub fn sync_legacy(&mut self) {
        self.show_nav = self.has(LayoutKind::NavPane);
        self.show_preview = self.has(LayoutKind::PreviewPane);
        self.show_status = self.has(LayoutKind::StatusBar);
        let top = self.blocks(LayoutDock::Top);
        if let (Some(a), Some(c)) = (
            top.iter().position(|b| b.kind == LayoutKind::AddressBar),
            top.iter().position(|b| b.kind == LayoutKind::CommandBar),
        ) {
            self.command_first = c < a;
        }
        let nav_dock = self.find_kind(LayoutKind::NavPane).map(|x| x.0);
        let pv_dock = self.find_kind(LayoutKind::PreviewPane).map(|x| x.0);
        self.swap_panes = nav_dock == Some(LayoutDock::Right)
            || pv_dock == Some(LayoutDock::Left);
    }

    /// Old state files only had booleans. Rebuild the stock blueprint, then
    /// fold those booleans into it once.
    pub fn migrate_legacy(&mut self) {
        if self.blueprint_version >= LAYOUT_BLUEPRINT_VERSION { return; }
        if self.blueprint_version == 0 {
            // Pre-blueprint state files only had booleans: rebuild the stock
            // layout once and fold those booleans into it.
            let (nav, pv, status, cmd_first, swap) =
                (self.show_nav, self.show_preview, self.show_status,
                 self.command_first, self.swap_panes);
            self.docks = Self::default_blueprint();
            self.next_id = Self::default_next_id();
            if !nav { self.toggle_kind(LayoutKind::NavPane, LayoutDock::Left); }
            if !pv { self.toggle_kind(LayoutKind::PreviewPane, LayoutDock::Right); }
            if !status { self.toggle_kind(LayoutKind::StatusBar, LayoutDock::Bottom); }
            if cmd_first {
                let id = self.blocks(LayoutDock::Top)[2].id;
                self.move_to(id, LayoutDock::Top, 1);
            }
            if swap {
                let nav_id = self.blocks(LayoutDock::Left).first().map(|b| b.id);
                let pv_id = self.blocks(LayoutDock::Right).first().map(|b| b.id);
                if let Some(id) = nav_id { self.move_to(id, LayoutDock::Right, 0); }
                if let Some(id) = pv_id { self.move_to(id, LayoutDock::Left, 0); }
            }
        } else {
            // v1 -> v2: the dock arrangement is the user's, keep it and just
            // give the stock bars their ordered default buttons.
            self.seed_bar_buttons();
        }
        self.blueprint_version = LAYOUT_BLUEPRINT_VERSION;
        self.normalize();
    }

    /// Never trust a dragged or deserialised value: both panes must stay
    /// usable and the central list must keep a meaningful width.
    pub fn clamped(mut self) -> Self {
        self.normalize();
        self.sync_legacy();
        self
    }
}

/// 文件复制策略。设置页选默认方案，操作窗口可按任务临时切换。
/// 定义在 core 里，让 shell 与 Action 枚举都能引用同一个类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[derive(Default)]
pub enum CopyPolicy {
    /// 自动：按历史实测总耗时选最快，运行中吞吐偏低时自动纠正。
    #[default]
    Auto,
    /// 单线程缓冲复制（CopyFileExW），兼容性最好。
    Single,
    /// 单线程无缓冲复制，同卷扇区对齐时实测最快。
    NoBuffer,
    /// 多线程分段复制，N 为线程数。
    Multi(u8),
}


impl CopyPolicy {
    pub fn threads(self) -> usize {
        match self { CopyPolicy::Multi(n) => n as usize, _ => 1 }
    }
    pub fn label(self) -> String {
        match self {
            CopyPolicy::Auto => "自动".into(),
            CopyPolicy::Single => "单线程".into(),
            CopyPolicy::NoBuffer => "无缓冲".into(),
            CopyPolicy::Multi(n) => format!("多线程 ×{n}"),
        }
    }
    /// 操作窗口的循环切换按钮：自动 → 单线程 → 无缓冲 → 多线程 2..上限 → 自动。
    pub fn next(self, limit: usize) -> Self {
        let limit = limit.clamp(1, 16) as u8;
        match self {
            CopyPolicy::Auto => CopyPolicy::Single,
            CopyPolicy::Single => CopyPolicy::NoBuffer,
            CopyPolicy::NoBuffer => CopyPolicy::Multi(2.min(limit)),
            CopyPolicy::Multi(n) if n < limit => CopyPolicy::Multi(n + 1),
            CopyPolicy::Multi(_) => CopyPolicy::Auto,
        }
    }
}

/// AI 能通过对话触发的文件操作。数量刻意很少：每一项都能映射到 ZenFile
/// 界面里已经存在的动作，从而复用同一套进度、回收站与权限处理。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiFileOp {
    /// 在指定目录下新建一个文件夹。
    NewFolder { dir: PathBuf, name: String },
    /// 把 `from` 改名成 `to`（同一目录内）。
    Rename { from: PathBuf, to: PathBuf },
    /// 移入回收站（可还原），不是永久删除。
    Trash { paths: Vec<PathBuf> },
    /// 切换当前窗格到某目录。
    Navigate { path: PathBuf },
}

